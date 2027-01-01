use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use dioxus::prelude::*;
use haimageviewer::media::{MediaServer, video_thumbnail};
use haimageviewer::{
    controls::parse_filter_lines,
    library::{Library, MediaFile, Result},
};

#[derive(Clone)]
pub struct Options {
    pub working_directory: PathBuf,
    pub root: Option<PathBuf>,
    pub filters: Vec<String>,
}

pub enum Preview {
    Empty,
    Ready { url: String, thumbnail: bool },
    ExtractingThumbnail,
    Failed(String),
}

pub struct Viewer {
    pub library: Option<Library>,
    pub filter: String,
    pub visible: Vec<usize>,
    pub position: usize,
    pub preview: Preview,
    pub error: Option<String>,
    working_directory: PathBuf,
    command_filters: Vec<String>,
    server: Option<MediaServer>,
    thumbnail_job: Option<Arc<AtomicBool>>,
}

impl Viewer {
    pub fn new(options: Options) -> Self {
        let (server, error) = match MediaServer::start() {
            Ok(server) => (Some(server), None),
            Err(error) => (
                None,
                Some(format!("Could not start media previews. {error}")),
            ),
        };
        let mut viewer = Self {
            library: None,
            filter: String::new(),
            visible: Vec::new(),
            position: 0,
            preview: Preview::Empty,
            error,
            working_directory: options.working_directory,
            command_filters: options.filters,
            server,
            thumbnail_job: None,
        };
        if let Some(root) = options.root {
            let result = viewer.open(&root, false);
            viewer.report(result);
        }
        viewer
    }

    pub fn open(&mut self, root: &Path, clear_filters: bool) -> Result<()> {
        if self
            .library
            .as_ref()
            .is_some_and(|library| root.canonicalize().is_ok_and(|path| path == library.root()))
        {
            return Ok(());
        }
        let library = Library::open(root, &self.working_directory)?;
        self.library = Some(library);
        self.filter.clear();
        if clear_filters {
            self.command_filters.clear();
        }
        self.refresh(None, usize::MAX);
        self.activate();
        Ok(())
    }

    pub fn current(&self) -> Option<&MediaFile> {
        self.library
            .as_ref()?
            .files()
            .get(*self.visible.get(self.position)?)
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        Some(
            self.library
                .as_ref()?
                .root()
                .join(&self.current()?.relative),
        )
    }

    pub fn has_filters(&self) -> bool {
        !self.filter.is_empty() || !self.command_filters.is_empty()
    }

    pub fn command_filters(&self) -> &[String] {
        &self.command_filters
    }

    /// Each line is one CLI argument; spaces and punctuation inside a tag are literal.
    pub fn set_command_filters(&mut self, input: &str) {
        self.command_filters = parse_filter_lines(input);
        self.set_filter(self.filter.clone());
    }

    pub fn clear_filters(&mut self) {
        self.command_filters.clear();
        self.set_filter(String::new());
    }

    pub fn set_filter(&mut self, filter: String) {
        let selected = self.current().map(|file| file.relative.clone());
        self.filter = filter;
        self.refresh(selected.as_deref(), usize::MAX);
        if selected.as_deref() != self.current().map(|file| file.relative.as_str()) {
            self.activate();
        }
    }

    pub fn navigate(&mut self, step: isize) {
        if self.visible.len() > 1 {
            let next =
                (self.position as isize + step).rem_euclid(self.visible.len() as isize) as usize;
            if next != self.position {
                self.position = next;
                self.activate();
            }
        }
    }

    pub fn toggle(&mut self, tag: &str) -> Result<()> {
        if let Some(relative) = self.current().map(|file| file.relative.clone())
            && let Some(library) = self.library.as_mut()
        {
            library.toggle(&relative, tag)?;
            self.update_selection(Some(relative));
        }
        Ok(())
    }

    pub fn add_tag(&mut self, tag: &str) -> Result<()> {
        let selected = self.current().map(|file| file.relative.clone());
        if let Some(library) = self.library.as_mut() {
            library.add_tag(tag, selected.as_deref())?;
            self.update_selection(selected);
        }
        Ok(())
    }

    pub fn remove_tag(&mut self, tag: &str) -> Result<()> {
        let selected = self.current().map(|file| file.relative.clone());
        if let Some(library) = self.library.as_mut() {
            library.remove_tag(tag)?;
            if self.filter == format!("tag:{tag}") {
                self.filter.clear();
            }
            self.update_selection(selected);
        }
        Ok(())
    }

    pub fn recycle(&mut self) -> Result<()> {
        if let Some(relative) = self.current().map(|file| file.relative.clone())
            && let Some(library) = self.library.as_mut()
        {
            library.recycle(&relative)?;
            self.update_selection(Some(relative));
        }
        Ok(())
    }

    pub fn report(&mut self, result: Result<()>) {
        self.error = result.err().map(|error| error.to_string());
    }

    fn refresh(&mut self, selected: Option<&str>, fallback: usize) {
        let Some(library) = self.library.as_ref() else {
            return;
        };
        let mut filters = self.command_filters.clone();
        let selected_tag = self.filter.strip_prefix("tag:");
        if self.filter == "untagged" {
            filters.push("!".into());
        }
        self.visible = library
            .files()
            .iter()
            .enumerate()
            .filter(|(_, file)| {
                library.matches(&file.relative, &filters)
                    && selected_tag.is_none_or(|tag| {
                        library
                            .tags_for(&file.relative)
                            .is_some_and(|tags| tags.contains(tag))
                    })
            })
            .map(|(index, _)| index)
            .collect();
        self.position = selected
            .and_then(|relative| {
                self.visible
                    .iter()
                    .position(|&index| library.files()[index].relative == relative)
            })
            .unwrap_or_else(|| fallback.min(self.visible.len().saturating_sub(1)));
    }

    fn update_selection(&mut self, selected: Option<String>) {
        self.refresh(selected.as_deref(), self.position);
        if selected.as_deref() != self.current().map(|file| file.relative.as_str()) {
            self.activate();
        }
    }

    fn activate(&mut self) {
        if let Some(cancelled) = self.thumbnail_job.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
        if let Some(server) = self.server.as_ref() {
            server.clear();
        }
        self.preview = match self.current_path() {
            Some(path) => self.publish(path, None),
            None => Preview::Empty,
        };
    }

    fn publish(&self, path: PathBuf, temporary: Option<tempfile::TempPath>) -> Preview {
        let thumbnail = temporary.is_some();
        match self
            .server
            .as_ref()
            .map(|server| server.set(path, temporary))
        {
            Some(Ok(url)) => Preview::Ready { url, thumbnail },
            Some(Err(error)) => Preview::Failed(error.to_string()),
            None => Preview::Failed("The media preview server is unavailable.".into()),
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(cancelled) = self.thumbnail_job.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}

pub fn playback_error(mut viewer: Signal<Viewer>, failed_url: &str, video: bool) {
    let (path, cancelled) = {
        let mut state = viewer.write();
        let Preview::Ready { url, thumbnail } = &state.preview else {
            return;
        };
        if url != failed_url {
            return;
        }
        if !video || *thumbnail {
            state.preview = Preview::Failed(if *thumbnail {
                "The video thumbnail could not be loaded.".into()
            } else {
                "This image could not be loaded.".into()
            });
            return;
        }
        let Some(path) = state.current_path() else {
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        state.thumbnail_job = Some(Arc::clone(&cancelled));
        if let Some(server) = state.server.as_ref() {
            server.clear();
        }
        state.preview = Preview::ExtractingThumbnail;
        (path, cancelled)
    };
    let worker_flag = Arc::clone(&cancelled);
    let (send, receive) = futures_channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = send.send(video_thumbnail(&path, &worker_flag));
    });
    spawn(async move {
        let result = receive.await;
        let mut state = viewer.write();
        if !state
            .thumbnail_job
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &cancelled))
        {
            return;
        }
        state.thumbnail_job = None;
        state.preview = match result {
            Ok(Ok(preview)) => state.publish(preview.to_path_buf(), Some(preview)),
            Ok(Err(error)) => Preview::Failed(error.to_string()),
            Err(_) => Preview::Failed("Video thumbnail extraction stopped unexpectedly.".into()),
        };
    });
}
