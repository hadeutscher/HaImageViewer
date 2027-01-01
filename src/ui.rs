use std::path::{Path, PathBuf};

use dioxus::desktop::{
    WindowEvent,
    tao::{event::Event, window::Fullscreen},
    use_window, use_wry_event_handler,
};
use dioxus::prelude::*;
use haimageviewer::{
    controls::{shortcut, shortcut_index},
    library::Result,
};

use crate::viewer::{Options, Preview, Viewer, playback_error};

const STYLES: &str = include_str!("style.css");

pub fn app() -> Element {
    let options = use_context::<Options>();
    let mut viewer = use_signal(|| Viewer::new(options));
    let mut tag_panel = use_signal(|| true);
    let mut managing = use_signal(|| false);
    let mut new_tag = use_signal(String::new);
    let mut pending_removal = use_signal(|| None::<String>);
    let mut picking = use_signal(|| false);
    let mut editing_filters = use_signal(|| false);
    let mut filter_input = use_signal(String::new);
    let mut fullscreen = use_signal(|| false);
    let mut fullscreen_tags = use_signal(|| false);
    let desktop = use_window();
    let native_window = desktop.window.clone();
    let placement_window = native_window.clone();
    let placement = use_hook(move || {
        let mut placement = crate::window_position::WindowPlacement::new();
        placement.restore(&placement_window);
        std::rc::Rc::new(std::cell::RefCell::new(placement))
    });
    let event_window = native_window.clone();
    let event_placement = placement.clone();
    use_wry_event_handler(move |event, _| {
        if let Event::WindowEvent {
            window_id, event, ..
        } = event
            && *window_id == event_window.id()
        {
            match event {
                WindowEvent::Moved(_) | WindowEvent::Resized(_) | WindowEvent::Focused(true) => {
                    let is_fullscreen = event_window.fullscreen().is_some();
                    if *fullscreen.peek() != is_fullscreen {
                        fullscreen.set(is_fullscreen);
                    }
                    event_placement.borrow_mut().remember(&event_window);
                }
                WindowEvent::CloseRequested => {
                    let mut placement = event_placement.borrow_mut();
                    placement.remember(&event_window);
                    placement.save();
                }
                _ => {}
            }
        }
    });
    let fullscreen_window = native_window.clone();
    let toggle_fullscreen = use_callback(move |()| {
        let is_fullscreen = fullscreen_window.fullscreen().is_some();
        if !is_fullscreen {
            placement.borrow_mut().remember(&fullscreen_window);
            fullscreen_tags.set(false);
        }
        fullscreen_window.set_fullscreen(
            (!is_fullscreen).then(|| Fullscreen::Borderless(fullscreen_window.current_monitor())),
        );
        fullscreen.set(!is_fullscreen);
        let _ = document::eval("document.querySelector('main')?.focus()");
    });

    let show_tags = if fullscreen() {
        fullscreen_tags()
    } else {
        tag_panel()
    };
    let state = viewer.read();
    let has_library = state.library.is_some();
    let library_name = state.library.as_ref().map(|library| {
        library
            .root()
            .file_name()
            .unwrap_or_else(|| library.root().as_os_str())
            .to_string_lossy()
            .into_owned()
    });
    let library_path = state
        .library
        .as_ref()
        .map(|library| library.root().display().to_string());
    let relative = state.current().map(|file| file.relative.clone());
    let filename = relative
        .as_deref()
        .and_then(|path| Path::new(path).file_name())
        .map(|name| name.to_string_lossy().into_owned());
    let video = state.current().is_some_and(|file| file.video);
    let selected = relative.is_some();
    let tags: Vec<_> = state
        .library
        .as_ref()
        .map(|library| {
            let assigned = relative
                .as_ref()
                .and_then(|relative| library.tags_for(relative));
            library
                .tags()
                .iter()
                .enumerate()
                .map(|(index, tag)| {
                    (
                        tag.clone(),
                        assigned.is_some_and(|tags| tags.contains(tag)),
                        shortcut(index),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let assigned = tags.iter().filter(|(_, assigned, _)| *assigned).count();
    let position = if selected { state.position + 1 } else { 0 };
    let total = state.visible.len();
    let filter = state.filter.clone();
    let has_filters = state.has_filters();
    let command_filters = state.command_filters().to_vec();
    let command_filter_count = command_filters.len();
    let error = state.error.clone();
    let preview = render_preview(&state.preview, viewer, video);
    drop(state);

    let choose_folder = use_callback(move |()| {
        if *picking.peek() {
            return;
        }
        picking.set(true);
        let desktop = desktop.clone();
        spawn(async move {
            if let Some(folder) = pick_library_folder(&desktop.window).await {
                let mut state = viewer.write();
                let result = state.open(&folder, true);
                if result.is_ok() {
                    managing.set(false);
                    new_tag.set(String::new());
                    pending_removal.set(None);
                }
                state.report(result);
            }
            picking.set(false);
            // Keyboard shortcuts are handled by the viewer inside the webview.
            let _ = desktop.webview.focus();
            focus_viewer();
        });
    });

    rsx! {
        style { {STYLES} }
        main {
            class: if fullscreen() { "app fullscreen" } else if tag_panel() { "app" } else { "app tags-hidden" },
            tabindex: "0",
            onmounted: move |event| async move { let _ = event.data().set_focus(true).await; },
            onkeydown: move |event| {
                if editing_filters() {
                    if event.key() == Key::Escape {
                        event.prevent_default();
                        editing_filters.set(false);
                        close_filter_dialog();
                    }
                    return;
                }
                if pending_removal.read().is_some() {
                    if event.key() == Key::Escape {
                        pending_removal.set(None);
                    }
                    return;
                }
                if event.is_composing() { return; }
                let modifiers = event.modifiers();
                if modifiers.alt() || modifiers.meta() { return; }
                let key = event.key();
                // A Ctrl-modified digit can have an unidentified logical key on
                // some keyboard layouts. Use the DOM physical code for that chord.
                if modifiers.ctrl() && !modifiers.shift() && !event.is_auto_repeating() {
                    let code = event.code().to_string();
                    if let Some(digit) = code.strip_prefix("Digit").or_else(|| code.strip_prefix("Numpad"))
                        && let Some(index) = shortcut_index(digit, true)
                    {
                        event.prevent_default();
                        toggle_tag_at(viewer, index);
                        return;
                    }
                }
                match key {
                    Key::F11 if !event.is_auto_repeating() => {
                        event.prevent_default();
                        toggle_fullscreen.call(());
                    }
                    Key::Escape if fullscreen() => {
                        event.prevent_default();
                        toggle_fullscreen.call(());
                    }
                    Key::ArrowLeft | Key::ArrowRight => {
                        event.prevent_default();
                        let direction = if key == Key::ArrowLeft { -1 } else { 1 };
                        viewer.write().navigate(direction * if modifiers.ctrl() { 10 } else { 1 });
                    }
                    Key::Delete if !modifiers.ctrl() => {
                        event.prevent_default();
                        if !event.is_auto_repeating() { apply(viewer, Viewer::recycle); }
                    }
                    Key::Character(character) if !event.is_auto_repeating() && !modifiers.shift()
                        && ((modifiers.ctrl() && character.eq_ignore_ascii_case("h"))
                            || (!modifiers.ctrl() && character.eq_ignore_ascii_case("t"))) => {
                        event.prevent_default();
                        if fullscreen() { fullscreen_tags.toggle(); } else { tag_panel.toggle(); }
                        focus_viewer();
                    }
                    Key::Character(character) if !modifiers.shift() && !event.is_auto_repeating() => {
                        let index = shortcut_index(&character, modifiers.ctrl());
                        if let Some(index) = index {
                            event.prevent_default();
                            toggle_tag_at(viewer, index);
                        }
                    }
                    _ => {}
                }
            },
            header { class: "topbar",
                div { class: "brand", "HaImageViewer" }
                if let Some(name) = library_name {
                    span { class: "library-name", title: library_path.unwrap_or_default(), "{name}" }
                }
                div { class: "top-actions",
                    button {
                        class: "button secondary",
                        onclick: move |_| choose_folder.call(()),
                        disabled: picking(),
                        "Open folder"
                    }
                    if has_library {
                        button {
                            class: "button secondary",
                            title: "Edit combined command-line filters",
                            onclick: move |_| {
                                filter_input.set(viewer.read().command_filters().join("\n"));
                                editing_filters.set(true);
                            },
                            if command_filter_count == 0 { "Advanced filters" } else { "Advanced filters ({command_filter_count})" }
                        }
                        button {
                            class: "button secondary",
                            title: "Show or hide tags (T or Ctrl+H)",
                            "aria-pressed": tag_panel(),
                            onclick: move |_| { tag_panel.toggle(); focus_viewer(); },
                            if tag_panel() { "Hide tags" } else { "Show tags" }
                        }
                    }
                    button {
                        class: "button secondary",
                        title: "Fullscreen (F11)",
                        "aria-label": "Enter fullscreen",
                        onclick: move |_| toggle_fullscreen.call(()),
                        "⛶"
                    }
                }
            }
            if fullscreen() {
                button {
                    class: "button secondary fullscreen-exit",
                    title: "Exit fullscreen (Esc or F11)",
                    onclick: move |_| toggle_fullscreen.call(()),
                    "Exit fullscreen"
                }
            }
            if let Some(error) = error {
                div { class: "error-banner", role: "alert",
                    span { "{error}" }
                    button {
                        class: "button icon", "aria-label": "Dismiss error",
                        onclick: move |_| viewer.write().error = None,
                        "×"
                    }
                }
            }
            div { class: "workspace",
                section { class: "viewer", "aria-label": "Media viewer",
                    div { class: "stage",
                        if selected {
                            {preview}
                        } else if has_library {
                            div { class: "empty",
                                h1 { if has_filters { "No matching media" } else { "This folder has no media" } }
                                if has_filters {
                                    button { class: "button secondary", onclick: move |_| viewer.write().clear_filters(),
                                        "Clear filters"
                                    }
                                }
                            }
                        } else {
                            div { class: "empty",
                                h1 { "Open a media folder" }
                                p { "Browse photos and videos and tag them as you go." }
                                button {
                                    class: "button primary", disabled: picking(), onclick: move |_| choose_folder.call(()),
                                    "Choose folder"
                                }
                            }
                        }
                    }
                    if has_library {
                        footer { class: "media-toolbar",
                            div { class: "navigation",
                                button {
                                    class: "button icon", title: "Previous file (←)", "aria-label": "Previous file",
                                    disabled: total < 2, onclick: move |_| viewer.write().navigate(-1), "←"
                                }
                                output { class: "counter", "{position} / {total}" }
                                button {
                                    class: "button icon", title: "Next file (→)", "aria-label": "Next file",
                                    disabled: total < 2, onclick: move |_| viewer.write().navigate(1), "→"
                                }
                            }
                            if let Some(filename) = filename {
                                span { class: "filename", title: relative.clone().unwrap_or_default(), "{filename}" }
                            }
                            if selected {
                                div { class: "file-actions",
                                    button {
                                        class: "button plain", title: "Open in the default system app",
                                        onclick: move |_| {
                                            let _ = document::eval("document.getElementById('current-video')?.pause()");
                                            apply(viewer, |state| {
                                                if let Some(path) = state.current_path() { open::that(path)?; }
                                                Ok(())
                                            });
                                        },
                                        "Open file"
                                    }
                                    button {
                                        class: "button plain danger", title: "Move to the library's Recycle folder (Delete)",
                                        onclick: move |_| apply(viewer, Viewer::recycle), "Recycle"
                                    }
                                }
                            }
                        }
                    }
                }
                if show_tags && has_library {
                    aside { class: "tags", "aria-label": "Tags",
                        div { class: "tags-heading",
                            div {
                                h2 { "Tags" }
                                if selected { p { "aria-live": "polite", "{assigned} assigned to this file" } }
                            }
                            button {
                                class: "button secondary", "aria-pressed": managing(),
                                onclick: move |_| { managing.toggle(); pending_removal.set(None); },
                                if managing() { "Done" } else { "Manage" }
                            }
                        }
                        form {
                            class: "new-tag",
                            onsubmit: move |event| {
                                event.prevent_default();
                                if new_tag.read().trim().is_empty() { return; }
                                let mut state = viewer.write();
                                let result = state.add_tag(&new_tag.read());
                                if result.is_ok() { new_tag.set(String::new()); }
                                state.report(result);
                            },
                            input {
                                id: "new-tag", "aria-label": "New tag name", placeholder: "New tag name",
                                autocomplete: "off", value: "{new_tag}",
                                oninput: move |event| new_tag.set(event.value()),
                                onkeydown: move |event| event.stop_propagation(),
                            }
                            button {
                                class: "button primary", r#type: "submit", disabled: new_tag.read().trim().is_empty(),
                                if selected { "Add & apply" } else { "Add tag" }
                            }
                        }
                        div { class: "tag-list",
                            if tags.is_empty() {
                                p { class: "muted", "Create a tag to categorize your media." }
                            }
                            for (tag, checked, number) in tags.iter().cloned() {
                                div { class: "tag-row", key: "{tag}",
                                    {
                                        let toggle_tag = tag.clone();
                                        rsx! {
                                            button {
                                                class: if checked { "tag assigned" } else { "tag" },
                                                disabled: !selected,
                                                "aria-pressed": checked,
                                                onclick: move |_| apply(viewer, |state| state.toggle(&toggle_tag)),
                                                span { class: "tag-mark", "aria-hidden": "true", if checked { "✓" } else { "·" } }
                                                span { class: "tag-label", "{tag}" }
                                                if let Some(number) = number {
                                                    kbd { "{number}" }
                                                }
                                            }
                                        }
                                    }
                                    if managing() {
                                        button {
                                            class: "button icon remove-tag danger", "aria-label": "Remove {tag}",
                                            title: "Remove {tag} from this library",
                                            onclick: move |_| pending_removal.set(Some(tag.clone())),
                                            "×"
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "filter",
                            label { r#for: "filter-files", "Show files" }
                            select {
                                id: "filter-files", value: "{filter}",
                                onchange: move |event| viewer.write().set_filter(event.value()),
                                onkeydown: move |event| event.stop_propagation(),
                                option { value: "", selected: filter.is_empty(), "All files" }
                                option { value: "untagged", selected: filter == "untagged", "Untagged" }
                                for (tag, _, _) in &tags {
                                    option { value: "tag:{tag}", selected: filter == format!("tag:{tag}"), "{tag}" }
                                }
                            }
                            if !command_filters.is_empty() {
                                div { class: "active-command-filters", title: "All of these conditions must match",
                                    for (index, term) in command_filters.into_iter().enumerate() {
                                        span { key: "{index}", class: "filter-chip", "{term}" }
                                    }
                                }
                            }
                            if has_filters {
                                button { class: "button plain", onclick: move |_| viewer.write().clear_filters(), "Clear filters" }
                            }
                        }
                    }
                }
            }
            if editing_filters() {
                dialog {
                    id: "advanced-filter-dialog", class: "confirm", "aria-label": "Advanced filters",
                    onmounted: move |_| {
                        let _ = document::eval("document.getElementById('advanced-filter-dialog')?.showModal()");
                    },
                    oncancel: move |event| {
                        event.prevent_default();
                        editing_filters.set(false);
                        close_filter_dialog();
                    },
                    h2 { "Advanced filters" }
                    p { "One condition per line. Use a tag to include it, !tag to exclude it, or ! for untagged. All conditions must match, together with Show files." }
                    form {
                        onsubmit: move |event| {
                            event.prevent_default();
                            viewer.write().set_command_filters(&filter_input.read());
                            editing_filters.set(false);
                        close_filter_dialog();
                        },
                        textarea {
                            class: "filter-input", "aria-label": "Filter conditions",
                            rows: "6", autofocus: true, value: "{filter_input}",
                            placeholder: "Favorites\n!Archived",
                            oninput: move |event| filter_input.set(event.value()),
                            onkeydown: move |event| {
                                if event.key() == Key::Escape {
                                    event.prevent_default();
                                    editing_filters.set(false);
                        close_filter_dialog();
                                }
                                event.stop_propagation();
                            },
                        }
                        div { class: "confirm-actions",
                            button { class: "button secondary", r#type: "button", onclick: move |_| filter_input.set(String::new()), "Clear" }
                            button { class: "button secondary", r#type: "button", onclick: move |_| { editing_filters.set(false); close_filter_dialog(); }, "Cancel" }
                            button { class: "button primary", r#type: "submit", "Apply" }
                        }
                    }
                }
            }
            if let Some(tag) = pending_removal() {
                dialog {
                    id: "remove-tag-dialog", class: "confirm", "aria-label": "Remove tag",
                    onmounted: move |_| {
                        let _ = document::eval("document.getElementById('remove-tag-dialog')?.showModal()");
                    },
                    h2 { "Remove “{tag}”?" }
                    p { "This removes the tag from every file in this library." }
                    div { class: "confirm-actions",
                        button { class: "button secondary", autofocus: true, onclick: move |_| pending_removal.set(None), "Cancel" }
                        button {
                            class: "button danger-fill",
                            onclick: move |_| {
                                apply(viewer, |state| state.remove_tag(&tag));
                                pending_removal.set(None);
                            },
                            "Remove tag"
                        }
                    }
                }
            }
        }
    }
}

/// Called from a spawned Dioxus task, not the synchronous WebView event callback.
/// On Windows, keep the owned native modal dialog on its owner's STA thread.
/// RFD's async Windows backend shows it on a new thread, which can hang while
/// activating/disabling the WebView2 parent on a subsequent invocation.
async fn pick_library_folder(window: &dioxus::desktop::tao::window::Window) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        rfd::FileDialog::new()
            .set_title("Open media library")
            .set_parent(window)
            .pick_folder()
    }
    #[cfg(not(windows))]
    {
        rfd::AsyncFileDialog::new()
            .set_title("Open media library")
            .set_parent(window)
            .pick_folder()
            .await
            .map(|folder| folder.path().to_owned())
    }
}

fn focus_viewer() {
    let _ = document::eval("document.querySelector('main')?.focus()");
}

fn close_filter_dialog() {
    let _ = document::eval(
        "document.getElementById('advanced-filter-dialog')?.close(); document.querySelector('main')?.focus()",
    );
}

fn toggle_tag_at(viewer: Signal<Viewer>, index: usize) {
    let tag = viewer
        .read()
        .library
        .as_ref()
        .and_then(|library| library.tags().iter().nth(index))
        .cloned();
    if let Some(tag) = tag {
        apply(viewer, |state| state.toggle(&tag));
    }
}

fn apply(mut viewer: Signal<Viewer>, action: impl FnOnce(&mut Viewer) -> Result<()>) {
    let mut state = viewer.write();
    let result = action(&mut state);
    state.report(result);
}

fn render_preview(preview: &Preview, viewer: Signal<Viewer>, is_video: bool) -> Element {
    match preview {
        Preview::Empty => rsx! {},
        Preview::ExtractingThumbnail => rsx! {
            div { class: "empty", role: "status",
                h2 { "Extracting video thumbnail" }
                p { "You can keep tagging or move to another file." }
            }
        },
        Preview::Failed(error) => rsx! {
            div { class: "empty", role: "status",
                h2 { "Preview unavailable" }
                p { "{error}" }
            }
        },
        Preview::Ready { url, thumbnail } if !is_video || *thumbnail => {
            let alt = if *thumbnail {
                "Video thumbnail (open file for playback)"
            } else {
                "Current media preview"
            };
            let url = url.clone();
            rsx! {
                img { key: "{url}", class: "media", src: "{url}", alt: "{alt}", title: "{alt}",
                    onerror: move |_| playback_error(viewer, &url, false),
                }
            }
        }
        Preview::Ready { url, .. } => {
            let failed_url = url.clone();
            let url = url.clone();
            rsx! {
                video {
                    key: "{url}", id: "current-video", class: "media", src: "{url}",
                    controls: true, autoplay: true, muted: true, r#loop: true, preload: "metadata",
                    onloadedmetadata: move |_| {
                        let _ = document::eval(&format!(
                            "const video = document.getElementById('current-video'); \
                            if (video?.src === '{url}' && Number.isFinite(video.duration)) {{ \
                                video.currentTime = video.duration / 2; \
                                video.play().catch(() => {{}}); \
                            }}"
                        ));
                    },
                    onerror: move |_| playback_error(viewer, &failed_url, true),
                }
            }
        }
    }
}
