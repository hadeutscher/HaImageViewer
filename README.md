# HaImageViewer

HaImageViewer is a desktop viewer for Windows and macOS. Use it to browse a folder of photos and
videos and tag each file as you go. Dioxus Desktop uses Microsoft Edge WebView2
on Windows and WKWebView on macOS.

## Build and run on Windows

Install the Rust stable MSVC toolchain, the Visual Studio C++ Build Tools with
a Windows SDK, and the WebView2 Runtime if it is missing. Run from the checkout:

```powershell
cargo run --locked
cargo run --locked -- "D:\Media\My Library"
cargo build --locked --release
```

The release executable is `target\release\haimageviewer.exe`. An installed
WebView2 Runtime is required on the machine running it.

### Media and keyboard controls

- **Open folder** loads a library and starts at its newest file. Libraries
  containing a `New Folder` directory keep using it for media. Other libraries
  are scanned from the selected root, including subfolders. `Recycle` is excluded.
- **Left / Right** browse with wraparound. **Ctrl+Left / Right** jump ten files.
  **1–9, 0** toggle the first ten tags; **Ctrl+1–9, Ctrl+0** toggle the next ten.
  **T** or **Ctrl+H** hides or shows the tag panel. **F11** enters or leaves
  native fullscreen, with **Esc** or the Exit fullscreen button to leave it.
  The last normal window position is restored on the next launch if its
  monitor is still available.
- Click a tag to assign or unassign it. **Add & apply** creates a library tag and
  assigns it to the current file. With no file selected, **Add tag** creates an
  unassigned tag. Use **Manage** to remove a tag and its assignments.
- **Show files** filters by a tag or by untagged files. For command-line
  filtering, append tag names after the folder. Prefix a tag with `!` to
  exclude it, or pass `!` by itself for untagged files. Multiple command-line
  filters are combined. Open **Advanced filters** to see and edit these
  conditions, one CLI-style argument per line (spaces in tag names are literal).
  They combine with the simple Show files dropdown; Apply takes effect immediately.
- **Open file** opens the selected file in the system's default app.
  **Recycle** or **Delete** moves it into the library's `Recycle` folder.
  Existing files in that folder are kept.

JPEG/JFIF, PNG, GIF, BMP, and WebP previews display inline. Video previews start
at the midpoint and loop. They start muted and have playback, seek, and volume
controls. If the platform webview rejects a video container or codec, the
viewer displays a single temporary thumbnail rather than converting the
video. Windows first tries the same native thumbnail provider as File Explorer
(no FFmpeg required); if it cannot supply a thumbnail within three seconds,
or on macOS, the viewer extracts one JPEG frame with optional **FFmpeg**.
The thumbnail is at most 1280 pixels on each side; use **Open file** for playback
in your default player. Install FFmpeg on PATH or
next to the viewer executable (`ffmpeg.exe` on Windows, `ffmpeg` on macOS), or
point `HAIMAGEVIEWER_FFMPEG` at the executable. Extraction leaves the source
file intact. When you move to another file, the viewer abandons stale native
requests and cancels FFmpeg, which also has an eight-second timeout. The viewer
removes the temporary image when it is no longer in use.

## CSV storage and first launch migration

Each library owns a UTF-8 `db.csv` at its root. The first time the Rust viewer
opens a library, it imports its legacy category folders and matching assignments
from `db.bin` in the library root and in the directory used to launch the app.
The old `db.bin` files are kept. If a legacy library already moved to a different
drive or location, place a copy of its old `db.bin` in the selected library root
before opening it for the first time. The importer can match the old
`New Folder/…` suffix to files in that library. It leaves global database rows
for other libraries alone.

The new format uses standard CSV quoting. Tag definitions and assignments are
separate rows, so unassigned tags persist and commas in new tags and paths
round-trip. Paths use forward slashes relative to the selected library root.

```csv
kind,path,tag
tag,,Favorites
tag,,"Trips, 2025"
assignment,New Folder/photo.jpg,Favorites
```

Copy or move `db.csv` with the media folders to keep tags when
relocating a library. Import runs only when `db.csv` is absent. Use
`cargo run --locked -- delete-missing "D:\Media\My Library"` to remove
assignments whose media files are missing.

## Build and run on Apple Silicon

Install Rust stable and the Xcode Command Line Tools. From the checkout, run
`cargo run --locked` or build with `cargo build --locked --release`. For the
release archive, extract it and run `./haimageviewer` from Terminal. You can
pass a folder as the first argument on either platform.

## Releases

The cargo-dist workflow builds a Windows ARM64 ZIP on `windows-11-arm` and
an Apple Silicon tarball on `macos-15`. Both jobs run the core tests before
packaging. An annotated version tag matching Cargo.toml triggers the workflow
and publishes the archives and SHA-256 checksums to GitHub Releases. These
archives are unsigned.

```text
dist generate --check
dist plan --tag v0.1.1
```

## Checks

```text
cargo test --locked --no-default-features
cargo check --locked --target x86_64-pc-windows-msvc
```

The first command exercises migration, CSV storage, recycling, and HTTP range
requests without a desktop runtime. Add the Windows Rust target before running
the second command from another OS.
