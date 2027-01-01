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
        let mime = mime_type(&path, temporary.is_some());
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

fn mime_type(path: &Path, converted: bool) -> &'static str {
    if converted {
        return "video/mp4";
    }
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

#[cfg(feature = "desktop")]
pub fn convert_video(
    path: &Path,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<tempfile::TempPath> {
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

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
    let preview = tempfile::Builder::new()
        .prefix("haimageviewer-")
        .suffix(".mp4")
        .tempfile()?
        .into_temp_path();
    let mut log = tempfile::tempfile()?;
    let mut command = Command::new(executable);
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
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
                "This video needs FFmpeg. Install it on PATH or place the FFmpeg executable next to the app.",
            )
        } else {
            error
        }
    })?;
    loop {
        if let Some(status) = process.try_wait()? {
            if status.success() {
                return Ok(preview);
            }
            log.rewind()?;
            let mut error = String::new();
            log.take(4096).read_to_string(&mut error)?;
            return Err(io::Error::other(format!(
                "FFmpeg could not convert this video. {}",
                error.trim()
            ))
            .into());
        }
        if cancelled.load(Ordering::Relaxed) {
            let _ = process.kill();
            let _ = process.wait();
            return Err(io::Error::other("Preview cancelled.").into());
        }
        thread::sleep(Duration::from_millis(100));
    }
}
