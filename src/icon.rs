use dioxus::desktop::Config;
use haimageviewer::library::Result;

const PNG: &[u8] = include_bytes!("../assets/icon.png");

#[cfg(not(target_os = "macos"))]
pub fn apply(config: Config) -> Result<Config> {
    use dioxus::desktop::tao::window::Icon;

    let pixels = image::load_from_memory_with_format(PNG, image::ImageFormat::Png)?.into_rgba8();
    let (width, height) = pixels.dimensions();
    Ok(config.with_icon(Icon::from_rgba(pixels.into_raw(), width, height)?))
}

#[cfg(target_os = "macos")]
pub fn apply(config: Config) -> Result<Config> {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    // Tao must initialize NSApplication before any code gets the shared instance.
    Ok(config.with_on_window(|_, _| {
        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(PNG)) else {
            eprintln!("Could not decode the HaImageViewer icon.");
            return;
        };
        // SAFETY: the application is accessed on its main thread and receives
        // a valid, non-null image.
        unsafe {
            NSApplication::sharedApplication(main_thread).setApplicationIconImage(Some(&image));
        }
    }))
}
