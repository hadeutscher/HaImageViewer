use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const DATABASE: &str = "db.csv";
const HEADER: [&str; 3] = ["kind", "path", "tag"];
const IMAGES: &[&str] = &["jpg", "jpeg", "png", "gif", "bmp", "jfif", "webp"];
const VIDEOS: &[&str] = &[
    "mp4", "webm", "wmv", "m4v", "flv", "avi", "mov", "mpg", "mpeg",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaFile {
    pub relative: String,
    pub video: bool,
    modified: SystemTime,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Catalog {
    tags: BTreeSet<String>,
    assignments: BTreeMap<String, BTreeSet<String>>,
}

impl Catalog {
    fn read(path: &Path) -> Result<Self> {
        let mut reader = csv::Reader::from_path(path)?;
        if reader.headers()?.iter().ne(HEADER) {
            return Err(invalid(
                "Unrecognized db.csv header. Expected kind,path,tag.",
            ));
        }
        let mut catalog = Self::default();
        for record in reader.records() {
            let record = record?;
            let tag = valid_tag(&record[2])?.to_owned();
            match (&record[0], &record[1]) {
                ("tag", "") => {
                    catalog.tags.insert(tag);
                }
                ("assignment", relative) if is_relative(relative) => {
                    catalog
                        .assignments
                        .entry(relative.into())
                        .or_default()
                        .insert(tag);
                }
                _ => return Err(invalid("Invalid tag or relative path in db.csv.")),
            }
        }
        if catalog
            .assignments
            .values()
            .flatten()
            .any(|tag| !catalog.tags.contains(tag))
        {
            return Err(invalid(
                "db.csv contains an assignment to an undefined tag.",
            ));
        }
        Ok(catalog)
    }

    fn write(&self, root: &Path) -> Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(root)?;
        {
            let mut writer = csv::Writer::from_writer(temporary.as_file_mut());
            writer.write_record(HEADER)?;
            for tag in &self.tags {
                writer.write_record(["tag", "", tag])?;
            }
            for (relative, tags) in &self.assignments {
                for tag in tags {
                    writer.write_record(["assignment", relative, tag])?;
                }
            }
            writer.flush()?;
        }
        temporary.as_file().sync_all()?;
        temporary.persist(root.join(DATABASE))?;
        Ok(())
    }

    fn import_legacy(
        &mut self,
        root: &Path,
        selected_root: &Path,
        path: &Path,
        local: bool,
        files: &[MediaFile],
    ) -> Result<()> {
        let mut contents = String::new();
        match File::open(path) {
            Ok(mut file) => {
                file.read_to_string(&mut contents)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        let root_key = legacy_key(&root.to_string_lossy());
        let root_prefix = format!("{}/", root_key.trim_end_matches('/'));
        let selected_key = legacy_key(&selected_root.to_string_lossy());
        let selected_prefix = format!("{}/", selected_key.trim_end_matches('/'));
        let index: BTreeMap<_, _> = files
            .iter()
            .map(|file| (file.relative.to_lowercase(), file.relative.as_str()))
            .collect();
        for line in contents
            .trim_start_matches('\u{feff}')
            .lines()
            .filter(|line| !line.is_empty())
        {
            let mut fields = line.split(',');
            let Some(path) = fields.next() else { continue };
            let absolute = legacy_key(&path.replace("%COMMA%", ","));
            let relative = if let Some(relative) = absolute
                .strip_prefix(&root_prefix)
                .or_else(|| absolute.strip_prefix(&selected_prefix))
            {
                is_relative(relative).then(|| index.get(relative).copied().unwrap_or(relative))
            } else if local {
                // A database copied with a moved Windows library can recover paths
                // under the legacy media directory when the file still exists.
                absolute
                    .rfind("/new folder/")
                    .and_then(|start| index.get(&absolute[start + 1..]).copied())
            } else {
                None
            };
            let Some(relative) = relative else { continue };
            for field in fields {
                if let Ok(tag) = valid_tag(field) {
                    self.tags.insert(tag.into());
                    self.assignments
                        .entry(relative.into())
                        .or_default()
                        .insert(tag.into());
                }
            }
        }
        Ok(())
    }
}

pub struct Library {
    root: PathBuf,
    files: Vec<MediaFile>,
    catalog: Catalog,
    _lock: File,
}

impl Library {
    pub fn open(root: &Path, legacy_working_directory: &Path) -> Result<Self> {
        let selected_root = std::path::absolute(root)?;
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err(invalid("Choose a library folder."));
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".haimageviewer.lock"))?;
        lock.try_lock()
            .map_err(|error| invalid(format!("Could not lock this library. {error}")))?;
        let legacy_directory = fs::read_dir(&root)?
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .find(|entry| {
                entry.file_name().eq_ignore_ascii_case("New Folder")
                    && entry.file_type().is_ok_and(|kind| kind.is_dir())
            });
        let mut files = Vec::new();
        let media_directory = legacy_directory
            .as_ref()
            .map_or_else(|| root.clone(), |entry| entry.path());
        scan(&root, &media_directory, &mut files)?;
        files.sort_by(|a, b| {
            a.modified
                .cmp(&b.modified)
                .then_with(|| a.relative.cmp(&b.relative))
        });

        let catalog = match Catalog::read(&root.join(DATABASE)) {
            Ok(catalog) => catalog,
            Err(error) if error.downcast_ref::<csv::Error>().is_some_and(|error| {
                matches!(error.kind(), csv::ErrorKind::Io(error) if error.kind() == io::ErrorKind::NotFound)
            }) => {
                let mut catalog = Catalog::default();
                if legacy_directory.is_some() {
                    for entry in fs::read_dir(&root)? {
                        let entry = entry?;
                        if entry.file_type()?.is_dir()
                            && let Some(name) = entry.file_name().to_str()
                            && !name.eq_ignore_ascii_case("New Folder")
                            && !name.eq_ignore_ascii_case("Recycle")
                            && let Ok(tag) = valid_tag(name)
                        {
                            catalog.tags.insert(tag.into());
                        }
                    }
                }
                catalog.import_legacy(&root, &selected_root, &root.join("db.bin"), true, &files)?;
                if legacy_working_directory.canonicalize().ok().as_ref() != Some(&root) {
                    catalog.import_legacy(&root, &selected_root, &legacy_working_directory.join("db.bin"), false, &files)?;
                }
                catalog.write(&root)?;
                catalog
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            root,
            files,
            catalog,
            _lock: lock,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn files(&self) -> &[MediaFile] {
        &self.files
    }
    pub fn tags(&self) -> &BTreeSet<String> {
        &self.catalog.tags
    }

    pub fn tags_for(&self, relative: &str) -> Option<&BTreeSet<String>> {
        self.catalog.assignments.get(relative)
    }

    pub fn matches(&self, relative: &str, filters: &[String]) -> bool {
        let tags = self.tags_for(relative);
        filters.iter().all(|filter| {
            if filter == "!" {
                tags.is_none_or(BTreeSet::is_empty)
            } else if let Some(excluded) = filter.strip_prefix('!') {
                tags.is_none_or(|tags| !tags.contains(excluded))
            } else {
                tags.is_some_and(|tags| tags.contains(filter))
            }
        })
    }

    pub fn add_tag(&mut self, tag: &str, assign_to: Option<&str>) -> Result<()> {
        let tag = valid_tag(tag.trim())?;
        let mut catalog = self.catalog.clone();
        if !catalog.tags.insert(tag.into()) {
            return Err(invalid("That tag already exists."));
        }
        if let Some(relative) = assign_to {
            catalog
                .assignments
                .entry(relative.into())
                .or_default()
                .insert(tag.into());
        }
        self.commit(catalog)
    }

    pub fn remove_tag(&mut self, tag: &str) -> Result<()> {
        let mut catalog = self.catalog.clone();
        catalog.tags.remove(tag);
        catalog.assignments.retain(|_, tags| {
            tags.remove(tag);
            !tags.is_empty()
        });
        self.commit(catalog)
    }

    pub fn toggle(&mut self, relative: &str, tag: &str) -> Result<()> {
        if !self.catalog.tags.contains(tag)
            || !self.files.iter().any(|file| file.relative == relative)
        {
            return Err(invalid("The selected file or tag is unavailable."));
        }
        let mut catalog = self.catalog.clone();
        let tags = catalog.assignments.entry(relative.into()).or_default();
        if !tags.remove(tag) {
            tags.insert(tag.into());
        }
        if tags.is_empty() {
            catalog.assignments.remove(relative);
        }
        self.commit(catalog)
    }

    pub fn prune_missing(&mut self) -> Result<usize> {
        let mut catalog = self.catalog.clone();
        let count = catalog.assignments.len();
        let mut missing = Vec::new();
        for relative in catalog.assignments.keys() {
            if !self.root.join(relative).try_exists()? {
                missing.push(relative.clone());
            }
        }
        for relative in missing {
            catalog.assignments.remove(&relative);
        }
        let removed = count - catalog.assignments.len();
        if removed > 0 {
            self.commit(catalog)?;
        }
        Ok(removed)
    }

    pub fn recycle(&mut self, relative: &str) -> Result<()> {
        let index = self
            .files
            .iter()
            .position(|file| file.relative == relative)
            .ok_or_else(|| invalid("The selected file is unavailable."))?;
        let source = self.root.join(relative);
        let recycle = self.root.join("Recycle");
        match fs::symlink_metadata(&recycle) {
            Ok(metadata) if !metadata.file_type().is_dir() => {
                return Err(invalid("Recycle must be a folder inside the library."));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&recycle)?,
            Err(error) => return Err(error.into()),
        }
        let name = source
            .file_name()
            .ok_or_else(|| invalid("Invalid filename."))?;
        let mut target = recycle.join(name);
        let stem = source.file_stem().unwrap_or(name).to_string_lossy();
        let extension = source
            .extension()
            .map_or_else(String::new, |ext| format!(".{}", ext.to_string_lossy()));
        for number in 2.. {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
            {
                Ok(reservation) => {
                    drop(reservation);
                    if let Err(error) = fs::rename(&source, &target) {
                        let _ = fs::remove_file(&target);
                        return Err(error.into());
                    }
                    self.files.remove(index);
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    target = recycle.join(format!("{stem} ({number}){extension}"));
                }
                Err(error) => return Err(error.into()),
            }
        }
        unreachable!()
    }

    fn commit(&mut self, catalog: Catalog) -> Result<()> {
        catalog.write(&self.root)?;
        self.catalog = catalog;
        Ok(())
    }
}

fn invalid(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
    io::Error::new(io::ErrorKind::InvalidData, message.into()).into()
}

fn valid_tag(tag: &str) -> Result<&str> {
    if tag.trim().is_empty() || tag.contains(['\r', '\n', '\0']) {
        return Err(invalid("Enter a tag name without a line break."));
    }
    Ok(tag)
}

fn is_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn legacy_key(path: &str) -> String {
    let path = path.replace('\\', "/").to_lowercase();
    if let Some(unc) = path.strip_prefix("//?/unc/") {
        format!("//{unc}")
    } else {
        path.strip_prefix("//?/").unwrap_or(&path).to_owned()
    }
}

fn scan(root: &Path, directory: &Path, files: &mut Vec<MediaFile>) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() && !entry.file_name().eq_ignore_ascii_case("Recycle") {
            scan(root, &entry.path(), files)?;
        } else if kind.is_file() {
            let path = entry.path();
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let video = VIDEOS.contains(&extension.as_str());
            if !video && !IMAGES.contains(&extension.as_str()) {
                continue;
            }
            let relative = path
                .strip_prefix(root)?
                .to_string_lossy()
                .replace('\\', "/");
            if !is_relative(&relative) || path.to_str().is_none() {
                continue;
            }
            let metadata = entry.metadata()?;
            let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
            let modified = metadata
                .created()
                .map_or(modified, |created| created.min(modified));
            files.push(MediaFile {
                relative,
                video,
                modified,
            });
        }
    }
    Ok(())
}
