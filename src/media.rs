use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::thread;

use tiny_http::{Header, Method, Request, Response, Server};

use crate::library::Result;

struct Source {
    token: String,
    mime: &'static str,
    path: PathBuf,
    _temporary: Option<tempfile::TempPath>,
}

/// Serves only the active preview on loopback. Video requests can seek using byte ranges.
pub struct MediaServer {
    server: Arc<Server>,
    source: Arc<RwLock<Option<Source>>>,
    origin: String,
}

impl MediaServer {
    pub fn start() -> Result<Self> {
        let server: Arc<Server> =
            Arc::new(Server::http(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?);
        let origin = format!("http://{}", server.server_addr());
        let source = Arc::new(RwLock::new(None));
        for _ in 0..4 {
            let server = Arc::clone(&server);
            let source = Arc::clone(&source);
            thread::spawn(move || {
                while let Ok(request) = server.recv() {
                    let _ = respond(request, &source);
                }
            });
        }
        Ok(Self {
            server,
            source,
            origin,
        })
    }

    pub fn set(&self, path: PathBuf, temporary: Option<tempfile::TempPath>) -> Result<String> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes)?;
        let token: String = bytes
            .into_iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let url = format!("{}/{token}", self.origin);
        let mime = mime_type(&path);
        *self.source.write().unwrap() = Some(Source {
            token,
            mime,
            path,
            _temporary: temporary,
        });
        Ok(url)
    }

    pub fn clear(&self) {
        *self.source.write().unwrap() = None;
    }
}

impl Drop for MediaServer {
    fn drop(&mut self) {
        self.clear();
        for _ in 0..4 {
            self.server.unblock();
        }
    }
}

fn respond(request: Request, source: &RwLock<Option<Source>>) -> io::Result<()> {
    if request.method() != &Method::Get && request.method() != &Method::Head {
        return request.respond(Response::empty(405));
    }
    let file = {
        let source = source.read().unwrap();
        source
            .as_ref()
            .filter(|source| request.url().strip_prefix('/') == Some(&source.token))
            .and_then(|source| {
                File::open(&source.path)
                    .ok()
                    .map(|file| (file, source.mime))
            })
    };
    let Some((mut file, mime)) = file else {
        return request.respond(Response::empty(404));
    };
    let length = file.metadata()?.len();
    let range = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Range"));
    let (start, count, partial) = match range {
        Some(header) => match byte_range(header.value.as_str(), length) {
            Some((start, end)) => (start, end - start + 1, Some(end)),
            None => {
                return request.respond(
                    Response::empty(416)
                        .with_header(header_value("Content-Range", format!("bytes */{length}"))),
                );
            }
        },
        None => (0, length, None),
    };

    file.seek(SeekFrom::Start(start))?;
    let count = usize::try_from(count).map_err(io::Error::other)?;
    let mut headers = vec![
        header_value("Content-Type", mime),
        header_value("Accept-Ranges", "bytes"),
        header_value("Cache-Control", "no-store"),
        header_value("X-Content-Type-Options", "nosniff"),
    ];
    if let Some(end) = partial {
        headers.push(header_value(
            "Content-Range",
            format!("bytes {start}-{end}/{length}"),
        ));
    }
    request.respond(Response::new(
        if partial.is_some() { 206 } else { 200 }.into(),
        headers,
        file.take(count as u64),
        Some(count),
        None,
    ))
}

fn header_value(name: &str, value: impl AsRef<[u8]>) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_ref()).expect("valid HTTP header")
}

fn byte_range(value: &str, length: u64) -> Option<(u64, u64)> {
    let (start, end) = value.trim().strip_prefix("bytes=")?.split_once('-')?;
    let last = length.checked_sub(1)?;
    if start.is_empty() {
        let suffix: u64 = end.parse().ok()?;
        return (suffix != 0).then(|| (length.saturating_sub(suffix), last));
    }
    let start = start.parse().ok()?;
    let end = if end.is_empty() {
        last
    } else {
        end.parse::<u64>().ok()?.min(last)
    };
    (start <= end).then_some((start, end))
}

fn mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "webp" => "image/webp",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "avi" => "video/x-msvideo",
        "mpg" | "mpeg" => "video/mpeg",
        _ => "application/octet-stream",
    }
}

/// Extract one bounded-size still image; never transcode the full video.
pub fn video_thumbnail(
    path: &Path,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<tempfile::TempPath> {
    #[cfg(windows)]
    if let Some(preview) = crate::native_thumbnail::try_thumbnail(path, cancelled) {
        return Ok(preview);
    }

    let executable_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let executable = std::env::var_os("HAIMAGEVIEWER_FFMPEG")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|exe| exe.with_file_name(executable_name))
                .filter(|exe| exe.is_file())
        })
        .unwrap_or_else(|| PathBuf::from(executable_name));
    extract_thumbnail(&executable, path, cancelled)
}

fn extract_thumbnail(
    executable: &Path,
    path: &Path,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<tempfile::TempPath> {
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let preview = tempfile::Builder::new()
        .prefix("haimageviewer-")
        .suffix(".jpg")
        .tempfile()?
        .into_temp_path();
    let deadline = Instant::now() + Duration::from_secs(8);

    let mut last_error = String::new();
    // Seek near the beginning to avoid decoding a whole video and skip a
    // potential introductory black frame. Very short videos retry at zero.
    for seek in ["1", "0"] {
        if cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::other("Preview cancelled.").into());
        }
        let mut log = tempfile::tempfile()?;
        let mut command = Command::new(executable);
        command
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-ss",
                seek,
                "-i",
            ])
            .arg(path)
            .args([
                "-map",
                "0:V:0",
                "-an",
                "-sn",
                "-dn",
                "-frames:v",
                "1",
                "-vf",
                "scale=w='min(1280,iw)':h='min(1280,ih)':force_original_aspect_ratio=decrease",
                "-c:v",
                "mjpeg",
                "-q:v",
                "3",
                "-threads",
                "1",
                "-f",
                "image2",
                "-update",
                "1",
            ])
            .arg(&preview)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log.try_clone()?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut process = command.spawn().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::other(
                    "This video has no native playback preview. Install FFmpeg on PATH or next to the app to display a thumbnail, or use Open file.",
                )
            } else {
                error
            }
        })?;
        loop {
            if cancelled.load(Ordering::Relaxed) || Instant::now() >= deadline {
                let _ = process.kill();
                let _ = process.wait();
                return Err(io::Error::other(if cancelled.load(Ordering::Relaxed) {
                    "Preview cancelled."
                } else {
                    "Video thumbnail timed out. Use Open file to view the video."
                })
                .into());
            }
            match process.try_wait() {
                Ok(Some(status)) => {
                    if status.success() && std::fs::metadata(&preview)?.len() > 0 {
                        return Ok(preview);
                    }
                    log.rewind()?;
                    let mut error = Vec::new();
                    log.take(4096).read_to_end(&mut error)?;
                    last_error = String::from_utf8_lossy(&error).trim().to_owned();
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(30)),
                Err(error) => {
                    let _ = process.kill();
                    let _ = process.wait();
                    return Err(error.into());
                }
            }
        }
        // FFmpeg may have produced a partial image if extraction failed.
        File::create(&preview)?;
    }

    Err(io::Error::other(format!(
        "FFmpeg could not extract a video thumbnail. {last_error}"
    ))
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn thumbnail_missing_ffmpeg_and_cancelled_are_handled() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("nonexistent-ffmpeg");
        let path = directory.path().join("clip.wmv");
        let error = extract_thumbnail(&missing, &path, &AtomicBool::new(false)).unwrap_err();
        assert!(error.to_string().contains("Install FFmpeg"));
        let error = extract_thumbnail(&missing, &path, &AtomicBool::new(true)).unwrap_err();
        assert!(error.to_string().contains("cancelled"));
    }

    #[test]
    fn extracts_one_jpeg_from_long_and_subsecond_videos_when_ffmpeg_is_installed() {
        let ffmpeg = Path::new(if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        });
        if !Command::new(ffmpeg)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
        {
            eprintln!("FFmpeg not installed; skipping video fixture.");
            return;
        }

        let directory = tempfile::tempdir().unwrap();
        for (duration, size) in [("2", "1600x900"), ("0.2", "320x180")] {
            let video = directory.path().join(format!("clip-{duration}.wmv"));
            let fixture = Command::new(ffmpeg)
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("testsrc2=size={size}:rate=5"),
                    "-t",
                    duration,
                    "-c:v",
                    "wmv2",
                    "-threads",
                    "1",
                ])
                .arg(&video)
                .output()
                .unwrap();
            assert!(
                fixture.status.success(),
                "{}",
                String::from_utf8_lossy(&fixture.stderr)
            );
            let original = std::fs::read(&video).unwrap();
            let thumbnail = extract_thumbnail(ffmpeg, &video, &AtomicBool::new(false)).unwrap();
            let jpeg = std::fs::read(&thumbnail).unwrap();
            assert!(jpeg.starts_with(&[0xff, 0xd8]));
            assert!(jpeg.ends_with(&[0xff, 0xd9]));
            assert_eq!(mime_type(&thumbnail), "image/jpeg");
            assert_eq!(std::fs::read(&video).unwrap(), original);

            // The HTTP server owns the still image and retires its URL and
            // temporary file when another preview is selected.
            let path = thumbnail.to_path_buf();
            let server = MediaServer::start().unwrap();
            server.set(path.clone(), Some(thumbnail)).unwrap();
            assert!(path.exists());
            server.clear();
            assert!(!path.exists());
        }
    }
}
