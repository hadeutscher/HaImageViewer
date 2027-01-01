use std::path::PathBuf;

use dioxus::desktop::tao::{dpi::PhysicalPosition, window::Window};
use haimageviewer::controls::{WindowPosition, reachable, read_position, save_position};

/// Persist the window's position and maximized state in per-user settings,
/// independent of the current media library or launch directory.
pub struct WindowPlacement {
    path: Option<PathBuf>,
    position: Option<WindowPosition>,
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
        let position = path.as_deref().and_then(read_position);
        Self { path, position }
    }

    pub fn restore(&mut self, window: &Window) {
        let Some(placement) = self.position else {
            return;
        };
        let (x, y) = placement.position;
        let width = window.outer_size().width;
        if window.available_monitors().any(|monitor| {
            let origin = monitor.position();
            let size = monitor.size();
            reachable(x, y, width, (origin.x, origin.y, size.width, size.height))
        }) {
            window.set_outer_position(PhysicalPosition::new(x, y));
        } else {
            self.position = None;
        }
        if placement.maximized {
            window.set_maximized(true);
        }
    }

    pub fn remember(&mut self, window: &Window) {
        if window.fullscreen().is_some() || window.is_minimized() {
            return;
        }
        let maximized = window.is_maximized();
        let outer_position = || window.outer_position().ok().map(|point| (point.x, point.y));
        let position = if maximized {
            let normal = self.position.map(|placement| placement.position);
            if let Some(monitor) = window.current_monitor() {
                let origin = monitor.position();
                let size = monitor.size();
                let bounds = (origin.x, origin.y, size.width, size.height);
                // Keep the normal anchor on this monitor. If the maximized
                // window was moved to another monitor, use its origin.
                normal
                    .filter(|&(x, y)| reachable(x, y, 64, bounds))
                    .or(Some((origin.x, origin.y)))
            } else {
                normal.or_else(outer_position)
            }
        } else {
            outer_position()
        };
        if let Some(position) = position {
            self.position = Some(WindowPosition {
                position,
                maximized,
            });
        }
    }

    pub fn save(&self) {
        let (Some(path), Some(position)) = (&self.path, self.position) else {
            return;
        };
        let result = save_position(path, position);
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
