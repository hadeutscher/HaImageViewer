use std::path::Path;

use dioxus::prelude::*;
use haimageviewer::library::Result;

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
    let error = state.error.clone();
    let preview = render_preview(&state.preview, viewer, video);
    drop(state);

    let mut choose_folder = move || {
        if picking() {
            return;
        }
        picking.set(true);
        spawn(async move {
            if let Some(folder) = rfd::AsyncFileDialog::new()
                .set_title("Open media library")
                .pick_folder()
                .await
            {
                let mut state = viewer.write();
                let result = state.open(folder.path(), true);
                if result.is_ok() {
                    managing.set(false);
                    new_tag.set(String::new());
                    pending_removal.set(None);
                }
                state.report(result);
            }
            picking.set(false);
        });
    };

    rsx! {
        style { {STYLES} }
        main {
            class: if tag_panel() { "app" } else { "app tags-hidden" },
            tabindex: "0",
            onmounted: move |event| async move { let _ = event.data().set_focus(true).await; },
            onkeydown: move |event| {
                if pending_removal.read().is_some() {
                    if event.key() == Key::Escape {
                        pending_removal.set(None);
                    }
                    return;
                }
                let modifiers = event.modifiers();
                if modifiers.alt() || modifiers.meta() { return; }
                let key = event.key();
                match key {
                    Key::ArrowLeft | Key::ArrowRight => {
                        event.prevent_default();
                        let direction = if key == Key::ArrowLeft { -1 } else { 1 };
                        viewer.write().navigate(direction * if modifiers.ctrl() { 10 } else { 1 });
                    }
                    Key::Delete if !modifiers.ctrl() => {
                        event.prevent_default();
                        if !event.is_auto_repeating() { apply(viewer, Viewer::recycle); }
                    }
                    Key::Character(character) if modifiers.ctrl() && character.eq_ignore_ascii_case("h") => {
                        event.prevent_default();
                        tag_panel.toggle();
                    }
                    Key::Character(character) if !modifiers.ctrl() && !event.is_auto_repeating() => {
                        let index = character.as_bytes().first().filter(|_| character.len() == 1)
                            .filter(|digit| digit.is_ascii_digit()).map(|digit| (usize::from(*digit - b'0') + 9) % 10);
                        if let Some(index) = index {
                            let tag = viewer.read().library.as_ref()
                                .and_then(|library| library.tags().iter().nth(index)).cloned();
                            if let Some(tag) = tag {
                                event.prevent_default();
                                apply(viewer, |state| state.toggle(&tag));
                            }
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
                        onclick: move |_| choose_folder(),
                        disabled: picking(),
                        "Open folder"
                    }
                    if has_library {
                        button {
                            class: "button secondary",
                            title: "Show or hide tags (Ctrl+H)",
                            "aria-pressed": tag_panel(),
                            onclick: move |_| tag_panel.toggle(),
                            if tag_panel() { "Hide tags" } else { "Show tags" }
                        }
                    }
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
                                    class: "button primary", disabled: picking(), onclick: move |_| choose_folder(),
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
                if tag_panel() && has_library {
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
                            if has_filters {
                                button { class: "button plain", onclick: move |_| viewer.write().clear_filters(), "Clear filters" }
                            }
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

fn apply(mut viewer: Signal<Viewer>, action: impl FnOnce(&mut Viewer) -> Result<()>) {
    let mut state = viewer.write();
    let result = action(&mut state);
    state.report(result);
}

fn shortcut(index: usize) -> Option<usize> {
    (index < 10).then_some((index + 1) % 10)
}

fn render_preview(preview: &Preview, viewer: Signal<Viewer>, is_video: bool) -> Element {
    match preview {
        Preview::Empty => rsx! {},
        Preview::Converting => rsx! {
            div { class: "empty", role: "status",
                h2 { "Preparing video preview" }
                p { "You can keep tagging or move to another file." }
            }
        },
        Preview::Failed(error) => rsx! {
            div { class: "empty", role: "status",
                h2 { "Preview unavailable" }
                p { "{error}" }
            }
        },
        Preview::Ready { url, .. } if !is_video => {
            let url = url.clone();
            rsx! {
                img { key: "{url}", class: "media", src: "{url}", alt: "Current media preview",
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
