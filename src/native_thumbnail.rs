//! Windows Explorer thumbnails, isolated from the UI thread and from other platforms.
use std::io;

const MAX_SIDE: i32 = 1280;
const BMP_HEADER_SIZE: u32 = 54;

/// Windows BI_RGB stores 24-bit BGR pixels with each row padded to 4 bytes.
fn pixel_buffer_len(width: i32, height: i32) -> io::Result<usize> {
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return Err(io::Error::other("Unexpected native thumbnail dimensions."));
    }
    let stride = (width as usize * 3 + 3) & !3;
    Ok(stride * height as usize)
}

fn bitmap_header(width: i32, height: i32) -> io::Result<Vec<u8>> {
    let image_size = pixel_buffer_len(width, height)? as u32;
    let mut header = Vec::with_capacity(BMP_HEADER_SIZE as usize);
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&(BMP_HEADER_SIZE + image_size).to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes()); // reserved
    header.extend_from_slice(&BMP_HEADER_SIZE.to_le_bytes());
    header.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER size
    header.extend_from_slice(&width.to_le_bytes());
    header.extend_from_slice(&(-height).to_le_bytes()); // top-down rows
    header.extend_from_slice(&1u16.to_le_bytes()); // planes
    header.extend_from_slice(&24u16.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    header.extend_from_slice(&image_size.to_le_bytes());
    header.extend_from_slice(&[0; 16]);
    Ok(header)
}

#[cfg(windows)]
pub(crate) fn try_thumbnail(
    path: &std::path::Path,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Option<tempfile::TempPath> {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    };
    use std::time::{Duration, Instant};

    // Explorer can block inside a third-party thumbnail provider. It cannot be
    // killed safely while in COM, so abandon its result after the deadline and
    // allow at most one outstanding native worker across all selected files.
    static BUSY: AtomicBool = AtomicBool::new(false);
    if cancelled.load(Ordering::Relaxed)
        || BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
    {
        return None;
    }
    struct BusyGuard;
    impl Drop for BusyGuard {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::Release);
        }
    }

    let busy = BusyGuard;
    let path = path.to_owned();
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new()
        .name("windows-thumbnail".into())
        .spawn(move || {
            let _busy = busy;
            let _ = send.send(windows_thumbnail(&path));
        })
        .ok()?;

    let deadline = Instant::now() + Duration::from_secs(3);
    while !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline {
        match receive.recv_timeout(Duration::from_millis(30)) {
            Ok(result) => return result.ok(),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    None
}

#[cfg(windows)]
fn windows_thumbnail(path: &std::path::Path) -> crate::library::Result<tempfile::TempPath> {
    use std::{io::Write, mem::size_of, os::windows::ffi::OsStrExt};
    use windows::{
        Win32::{
            Foundation::SIZE,
            Graphics::Gdi::{
                BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS,
                DeleteDC, DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC,
            },
            System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            UI::Shell::{
                IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName,
                SIIGBF_THUMBNAILONLY,
            },
        },
        core::{Interface, PCWSTR},
    };

    struct ComApartment;
    impl Drop for ComApartment {
        fn drop(&mut self) {
            // SAFETY: one matching successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() }
        }
    }
    struct Bitmap(HBITMAP);
    impl Drop for Bitmap {
        fn drop(&mut self) {
            // SAFETY: GetImage transfers ownership; the bitmap isn't selected in a DC.
            unsafe {
                let _ = DeleteObject(self.0.into());
            }
        }
    }
    struct DeviceContext(HDC);
    impl Drop for DeviceContext {
        fn drop(&mut self) {
            // SAFETY: the non-null memory DC was created by CreateCompatibleDC and is owned here.
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }

    // Library roots are canonicalized and usually have a verbatim path prefix;
    // simplify only when it is safe to present a regular Win32 path to Explorer.
    let path: Vec<u16> = dunce::simplified(path)
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: initialize COM on our dedicated thread, then release it with RAII.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let _apartment = ComApartment;
    // SAFETY: path is NUL-terminated and lives through the call. The returned COM
    // interface owns its reference; no stream or bind context is needed.
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)? };
    let factory: IShellItemImageFactory = item.cast()?;
    // SAFETY: GetImage returns an owned HBITMAP; THUMBNAILONLY rejects file icons.
    let bitmap = Bitmap(unsafe {
        factory.GetImage(
            SIZE {
                cx: MAX_SIDE,
                cy: MAX_SIDE,
            },
            SIIGBF_THUMBNAILONLY,
        )?
    });
    let mut details = BITMAP::default();
    // SAFETY: correctly sized, initialized writable BITMAP structure; bitmap is valid.
    if unsafe {
        GetObjectW(
            bitmap.0.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut details).cast()),
        )
    } != size_of::<BITMAP>() as i32
    {
        return Err(io::Error::other("Could not inspect native thumbnail.").into());
    }
    let (width, height) = (details.bmWidth, details.bmHeight);
    let mut pixels = vec![0; pixel_buffer_len(width, height)?];
    // SAFETY: a null device creates a memory DC compatible with the display.
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.is_invalid() {
        return Err(io::Error::other("Could not allocate thumbnail device context.").into());
    }
    let dc = DeviceContext(dc);
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 24,
            biCompression: BI_RGB.0,
            biSizeImage: pixels.len() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: BI_RGB 24-bit needs no color table, dimensions are positive and
    // bounded, pixels has enough bytes for every aligned row, and the bitmap
    // isn't selected into a DC. Reject partial copies.
    let rows = unsafe {
        GetDIBits(
            dc.0,
            bitmap.0,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    if rows != height {
        return Err(io::Error::other("Could not read native thumbnail pixels.").into());
    }

    let mut file = tempfile::Builder::new()
        .prefix("haimageviewer-")
        .suffix(".bmp")
        .tempfile()?;
    file.write_all(&bitmap_header(width, height)?)?;
    file.write_all(&pixels)?;
    Ok(file.into_temp_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_header_is_bounded_top_down_and_row_aligned() {
        assert_eq!(pixel_buffer_len(1, 2).unwrap(), 8);
        assert_eq!(pixel_buffer_len(1280, 1280).unwrap(), 4_915_200);
        assert!(pixel_buffer_len(1281, 1).is_err());
        assert!(pixel_buffer_len(-1, i32::MAX).is_err());
        let header = bitmap_header(1, 2).unwrap();
        assert_eq!(header.len(), 54);
        assert_eq!(&header[..2], b"BM");
        assert_eq!(u32::from_le_bytes(header[2..6].try_into().unwrap()), 62);
        assert_eq!(i32::from_le_bytes(header[22..26].try_into().unwrap()), -2);
        assert_eq!(u16::from_le_bytes(header[28..30].try_into().unwrap()), 24);
    }
}
