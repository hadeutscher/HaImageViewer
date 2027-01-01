#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod icon;
mod ui;
mod viewer;
mod window_position;

use std::path::PathBuf;

use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use haimageviewer::library::{Library, Result};
use viewer::Options;

fn main() {
    if let Err(error) = run() {
        eprintln!("HaImageViewer: {error}");
        rfd::MessageDialog::new()
            .set_title("HaImageViewer")
            .set_description(error.to_string())
            .set_level(rfd::MessageLevel::Error)
            .show();
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let working_directory = std::env::current_dir()?;
    let mut args = std::env::args_os().skip(1);
    let root = args.next();
    if root.as_deref().is_some_and(|arg| arg == "delete-missing") {
        let root = args
            .next()
            .map_or_else(|| working_directory.clone(), PathBuf::from);
        let count = Library::open(&root, &working_directory)?.prune_missing()?;
        println!("Removed {count} missing file assignments.");
        return Ok(());
    }
    if root
        .as_deref()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!(
            "HaImageViewer [FOLDER [TAG | !TAG | !]...]\nHaImageViewer delete-missing [FOLDER]"
        );
        return Ok(());
    }
    let options = Options {
        working_directory,
        root: root.map(PathBuf::from),
        filters: args
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect(),
    };
    let config = Config::new().with_window(
        WindowBuilder::new()
            .with_title("HaImageViewer")
            .with_inner_size(LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(LogicalSize::new(670.0, 500.0)),
    );
    #[cfg(not(target_os = "macos"))]
    let config = config.with_menu(None);
    #[cfg(target_os = "macos")]
    let config = config.with_menu(macos_menu()?);

    dioxus::LaunchBuilder::desktop()
        .with_context(options)
        .with_cfg(icon::apply(config)?)
        .launch(ui::app);
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_menu() -> Result<dioxus::desktop::muda::Menu> {
    use dioxus::desktop::muda::{Menu, PredefinedMenuItem, Submenu};

    let menu = Menu::new();
    let app = Submenu::new("HaImageViewer", true);
    app.append(&PredefinedMenuItem::quit(None))?;

    // AppKit routes these shortcuts through the global menu to WebKit's text fields.
    let edit = Submenu::new("Edit", true);
    edit.append_items(&[
        &PredefinedMenuItem::undo(None),
        &PredefinedMenuItem::redo(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::cut(None),
        &PredefinedMenuItem::copy(None),
        &PredefinedMenuItem::paste(None),
        &PredefinedMenuItem::select_all(None),
    ])?;
    menu.append_items(&[&app, &edit])?;
    Ok(menu)
}
