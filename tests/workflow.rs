use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;

use haimageviewer::media::MediaServer;
use haimageviewer::{controls::parse_filter_lines, library::Library};

#[test]
fn migrates_moved_windows_library_and_round_trips_tags_and_relative_paths() {
    let location = tempfile::tempdir().unwrap();
    let root = location.path().join("Pictures");
    fs::create_dir_all(root.join("New folder")).unwrap();
    fs::create_dir(root.join("Unused")).unwrap();
    fs::create_dir(root.join("Recycle")).unwrap();
    fs::write(root.join("New folder/Paris,01.JPG"), b"preview").unwrap();
    let legacy = "\u{feff}C:\\Old Library\\New Folder\\Paris%COMMA%01.JPG,Travel,Favorites\r\n";
    fs::write(root.join("db.bin"), legacy).unwrap();

    let mut library = Library::open(&root, location.path()).unwrap();
    let path = library.files()[0].relative.clone();
    assert_eq!(path, "New folder/Paris,01.JPG");
    assert!(library.tags().contains("Unused"));
    assert!(!library.tags().contains("Recycle"));
    assert!(library.matches(&path, &["Travel".into(), "!Unused".into()]));
    assert!(!library.matches(&path, &["!".into()]));
    library
        .add_tag("Landscape, \"trees\"", Some(&path))
        .unwrap();
    library.add_tag("Fresh", None).unwrap();
    library.toggle(&path, "Favorites").unwrap();
    library.remove_tag("Travel").unwrap();
    drop(library);

    let csv = fs::read_to_string(root.join("db.csv")).unwrap();
    assert!(csv.contains("\"New folder/Paris,01.JPG\""));
    assert!(!csv.contains("C:"));
    assert_eq!(fs::read_to_string(root.join("db.bin")).unwrap(), legacy);

    let moved = location.path().join("Portable");
    fs::rename(&root, &moved).unwrap();
    let library = Library::open(&moved, location.path()).unwrap();
    assert!(library.tags().contains("Fresh"));
    assert!(!library.tags().contains("Travel"));
    assert_eq!(
        library.tags_for(&path).unwrap().iter().collect::<Vec<_>>(),
        vec!["Landscape, \"trees\""]
    );
}

#[test]
fn imports_only_current_library_rows_from_global_legacy_database() {
    let location = tempfile::tempdir().unwrap();
    let root = location.path().join("Library");
    fs::create_dir_all(root.join("New Folder")).unwrap();
    let clip = root.join("New Folder/Clip.WMV");
    fs::write(&clip, b"video").unwrap();
    fs::write(
        location.path().join("db.bin"),
        format!(
            "{},Review\r\nD:\\Another Library\\New Folder\\Clip.WMV,Other\r\n",
            clip.display(),
        ),
    )
    .unwrap();
    let library = Library::open(&root, location.path()).unwrap();
    assert!(library.files()[0].video);
    assert!(library.matches("New Folder/Clip.WMV", &["Review".into()]));
    assert!(!library.tags().contains("Other"));
}

#[test]
fn keeps_recycle_collisions_and_empty_libraries_safe() {
    let location = tempfile::tempdir().unwrap();
    let root = location.path();
    fs::create_dir(root.join("Recycle")).unwrap();
    fs::write(root.join("Solo.webp"), b"current").unwrap();
    fs::write(root.join("Recycle/Solo.webp"), b"previous").unwrap();
    let mut library = Library::open(root, root).unwrap();
    assert!(Library::open(root, root).is_err());
    library.add_tag("Keep", Some("Solo.webp")).unwrap();
    library.recycle("Solo.webp").unwrap();
    assert!(library.files().is_empty());
    assert_eq!(
        fs::read(root.join("Recycle/Solo.webp")).unwrap(),
        b"previous"
    );
    assert_eq!(
        fs::read(root.join("Recycle/Solo (2).webp")).unwrap(),
        b"current"
    );
    assert_eq!(library.prune_missing().unwrap(), 1);
    assert!(library.tags().contains("Keep"));
}

#[test]
fn rejects_bad_database_without_replacing_it() {
    let location = tempfile::tempdir().unwrap();
    let root = location.path();
    let invalid = "kind,path,tag\ntag,,Review\nassignment,../outside.png,Review\n";
    fs::write(root.join("db.csv"), invalid).unwrap();
    assert!(Library::open(root, root).is_err());
    assert_eq!(fs::read_to_string(root.join("db.csv")).unwrap(), invalid);
}

#[test]
fn streams_only_the_active_preview_and_supports_seeking() {
    let location = tempfile::tempdir().unwrap();
    let file = location.path().join("clip.mp4");
    fs::write(&file, b"0123456789").unwrap();
    let server = MediaServer::start().unwrap();
    let url = server.set(file, None).unwrap();

    let response = request(&url, "GET", "Range: bytes=3-5\r\n");
    assert!(response.starts_with("HTTP/1.1 206"));
    assert!(response.contains("Content-Range: bytes 3-5/10"));
    assert!(response.ends_with("\r\n\r\n345"));
    assert!(request(&url, "GET", "Range: bytes=-2\r\n").ends_with("\r\n\r\n89"));
    assert!(request(&url, "GET", "Range: bytes=10-\r\n").starts_with("HTTP/1.1 416"));
    let head = request(&url, "HEAD", "");
    assert!(head.contains("Content-Length: 10"));
    assert!(head.ends_with("\r\n\r\n"));
    server.clear();
    assert!(request(&url, "GET", "").starts_with("HTTP/1.1 404"));
}

fn request(url: &str, method: &str, headers: &str) -> String {
    let (address, path) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut connection = TcpStream::connect(address).unwrap();
    connection
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(
        connection,
        "{method} /{path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n{headers}\r\n"
    )
    .unwrap();
    let mut response = String::new();
    connection.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn edited_cli_style_filters_keep_include_exclude_and_untagged_semantics() {
    let location = tempfile::tempdir().unwrap();
    let root = location.path();
    for file in ["a.jpg", "b.jpg", "c.jpg"] {
        fs::write(root.join(file), b"preview").unwrap();
    }
    let mut library = Library::open(root, root).unwrap();
    library.add_tag("Trips, 2025", Some("a.jpg")).unwrap();
    library.toggle("b.jpg", "Trips, 2025").unwrap();
    library.add_tag("Archive", Some("b.jpg")).unwrap();
    let filters = parse_filter_lines("Trips, 2025\n!Archive");
    assert!(library.matches("a.jpg", &filters));
    assert!(!library.matches("b.jpg", &filters));
    assert!(!library.matches("c.jpg", &filters));
    let filters = parse_filter_lines("!");
    assert!(!library.matches("a.jpg", &filters));
    assert!(library.matches("c.jpg", &filters));
    assert!(library.matches("a.jpg", &parse_filter_lines("")));
}
