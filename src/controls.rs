//! Pure helpers for tag hotkeys, filter editing and desktop window restoration.
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

/// One line is one CLI argument; spaces and punctuation in tag names are literal.
pub fn parse_filter_lines(input: &str) -> Vec<String> {
    input
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowPosition {
    pub position: (i32, i32),
    pub maximized: bool,
}

pub fn read_position(path: &Path) -> Option<WindowPosition> {
    let contents = fs::read_to_string(path).ok()?;
    let mut fields = contents.split_whitespace();
    let x = fields.next()?.parse().ok()?;
    let y = fields.next()?.parse().ok()?;
    let maximized = match fields.next() {
        None | Some("normal") => false,
        Some("maximized") => true,
        Some(_) => return None,
    };
    fields.next().is_none().then_some(WindowPosition {
        position: (x, y),
        maximized,
    })
}

pub fn save_position(path: &Path, placement: WindowPosition) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "No parent settings directory")
    })?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let (x, y) = placement.position;
    let state = if placement.maximized {
        "maximized"
    } else {
        "normal"
    };
    writeln!(temporary, "{x} {y} {state}")?;
    temporary.persist(path)?;
    Ok(())
}

/// Is there sufficient title-bar area on this monitor to recover the window?
pub fn reachable(x: i32, y: i32, width: u32, monitor: (i32, i32, u32, u32)) -> bool {
    let (x, y, width) = (i64::from(x), i64::from(y), i64::from(width));
    let (mx, my, mw, mh) = (
        i64::from(monitor.0),
        i64::from(monitor.1),
        i64::from(monitor.2),
        i64::from(monitor.3),
    );
    let horizontal = (x + width).min(mx + mw) - x.max(mx);
    horizontal >= 64 && y >= my && y + 32 <= my + mh
}

pub fn shortcut(index: usize) -> Option<String> {
    let digit = (index + 1) % 10;
    match index {
        0..=9 => Some(digit.to_string()),
        10..=19 => Some(format!("Ctrl+{digit}")),
        _ => None,
    }
}

pub fn shortcut_index(character: &str, control: bool) -> Option<usize> {
    let [digit] = character.as_bytes() else {
        return None;
    };
    digit
        .is_ascii_digit()
        .then(|| (usize::from(*digit - b'0') + 9) % 10 + if control { 10 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filter_lines_preserve_cli_argument_boundaries() {
        assert_eq!(
            parse_filter_lines("Trips, 2025\r\n!Archived\r\n!\r\n\r\n"),
            ["Trips, 2025", "!Archived", "!"]
        );
        assert!(parse_filter_lines("").is_empty());
        assert_eq!(parse_filter_lines("a b\n!c d"), ["a b", "!c d"]);
    }

    #[test]
    fn reachable_on_secondary_monitor_but_not_disconnected_monitor() {
        assert!(reachable(-800, 40, 1280, (-1920, 0, 1920, 1080)));
        assert!(!reachable(-1500, 40, 1280, (0, 0, 1920, 1080)));
        assert!(!reachable(100, -300, 1280, (0, 0, 1920, 1080)));
        assert!(!reachable(i32::MAX, i32::MAX, u32::MAX, (0, 0, 1920, 1080)));
    }

    #[test]
    fn settings_round_trip_and_corrupt_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings").join("window-position");
        assert_eq!(read_position(&path), None);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "-400 200").unwrap();
        assert_eq!(
            read_position(&path),
            Some(WindowPosition {
                position: (-400, 200),
                maximized: false
            })
        );
        let maximized = WindowPosition {
            position: (-320, 150),
            maximized: true,
        };
        save_position(&path, maximized).unwrap();
        assert_eq!(read_position(&path), Some(maximized));
        let normal = WindowPosition {
            position: (150, 200),
            maximized: false,
        };
        save_position(&path, normal).unwrap();
        assert_eq!(read_position(&path), Some(normal));
        fs::write(&path, "broken 0").unwrap();
        assert_eq!(read_position(&path), None);
    }

    #[test]
    fn twenty_tag_shortcuts_match_display_labels() {
        for index in 0..20 {
            let label = shortcut(index).unwrap();
            let (control, key) = label
                .strip_prefix("Ctrl+")
                .map_or((false, label.as_str()), |key| (true, key));
            assert_eq!(shortcut_index(key, control), Some(index));
        }
        assert_eq!(shortcut(20), None);
        assert_eq!(shortcut_index("x", true), None);
        assert_eq!(shortcut_index("10", false), None);
    }
}
