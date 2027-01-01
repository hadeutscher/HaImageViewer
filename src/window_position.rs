use std::path::PathBuf;

use dioxus::desktop::tao::{dpi::PhysicalPosition, window::Window};
use haimageviewer::controls::{reachable, read_position, save_position};

/// Persist the normal window's outer position in per-user application settings,
/// independent of the current media library or launch directory.
pub struct WindowPlacement {
    path: Option<PathBuf>,
    position: Option<PhysicalPosition<i32>>,
}

fn settings_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    Some(base?.join("HaImageViewer/window-position"))
}

impl WindowPlacement {
    pub fn new() -> Self {
        let path = settings_path();
        let position = path
            .as_deref()
            .and_then(read_position)
            .map(|(x, y)| PhysicalPosition::new(x, y));
        Self { path, position }
    }

    pub fn restore(&mut self, window: &Window) {
        if let Some(position) = self.position {
            let width = window.outer_size().width;
            if window.available_monitors().any(|monitor| {
                let origin = monitor.position();
                let size = monitor.size();
                reachable(
                    position.x,
                    position.y,
                    width,
                    (origin.x, origin.y, size.width, size.height),
                )
            }) {
                window.set_outer_position(position);
                return;
            }
        }
        self.position = None;
    }

    pub fn remember(&mut self, window: &Window) {
        if window.fullscreen().is_none()
            && !window.is_maximized()
            && !window.is_minimized()
            && let Ok(position) = window.outer_position()
        {
            self.position = Some(position);
        }
    }

    pub fn save(&self) {
        let (Some(path), Some(position)) = (&self.path, self.position) else {
            return;
        };
        let result = save_position(path, (position.x, position.y));
        if let Err(error) = result {
            eprintln!("Could not save HaImageViewer window position: {error}");
        }
    }
}

impl Drop for WindowPlacement {
    fn drop(&mut self) {
        self.save();
    }
}
