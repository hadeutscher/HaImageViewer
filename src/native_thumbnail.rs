//! Windows Explorer thumbnails, isolated from the UI thread and from other platforms.
use std::io;

const MAX_SIDE: i32 = 1280;
const BMP_HEADER_SIZE: u32 = 54;

/// Windows BI_RGB stores 24-bit BGR pixels with each row padded to 4 bytes.
fn pixel_buffer_len(width: i32, height: i32) -> io::Result<usize> {
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return Err(io::Error::other("Unexpected native thumbnail dimensions."));
    }
    Ok(pixel_stride(width) * height as usize)
}

fn pixel_stride(width: i32) -> usize {
    (width as usize * 3 + 3) & !3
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
use windows::Win32::{
    Graphics::Gdi::HBITMAP,
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
};

#[cfg(windows)]
struct ComApartment(std::marker::PhantomData<std::rc::Rc<()>>);

#[cfg(windows)]
impl ComApartment {
    fn initialize() -> windows::core::Result<Self> {
        // SAFETY: callers keep the guard and all COM objects on this thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self(std::marker::PhantomData))
    }
}

#[cfg(windows)]
impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: the guard is created only after a successful initialization.
        unsafe { CoUninitialize() }
    }
}

#[cfg(windows)]
struct Bitmap(HBITMAP);

#[cfg(windows)]
impl Drop for Bitmap {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::DeleteObject;

        // SAFETY: this guard owns the bitmap, and it was never selected into a DC.
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

#[cfg(windows)]
fn windows_thumbnail(path: &std::path::Path) -> crate::library::Result<tempfile::TempPath> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{
            Foundation::SIZE,
            UI::Shell::{
                IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName,
                SIIGBF_THUMBNAILONLY,
            },
        },
        core::{Interface, PCWSTR},
    };

    // Use ordinary Win32 paths where possible and reject embedded terminators.
    let mut path: Vec<u16> = dunce::simplified(path).as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Path contains a NUL.").into());
    }
    path.push(0);

    let apartment = ComApartment::initialize()?;
    // SAFETY: the path is NUL-terminated and lives through this call. COM is
    // initialized on this worker and no bind context is needed.
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)? };
    let factory: IShellItemImageFactory = item.cast()?;
    // SAFETY: the interface is live in this apartment. On success GetImage
    // transfers ownership of the returned bitmap to the caller.
    let handle = unsafe {
        factory.GetImage(
            SIZE {
                cx: MAX_SIDE,
                cy: MAX_SIDE,
            },
            SIIGBF_THUMBNAILONLY,
        )?
    };
    if handle.is_invalid() {
        return Err(io::Error::other("Windows returned an invalid thumbnail handle.").into());
    }
    write_bitmap(&Bitmap(handle), &apartment)
}

#[cfg(windows)]
fn write_bitmap(
    bitmap: &Bitmap,
    _apartment: &ComApartment,
) -> crate::library::Result<tempfile::TempPath> {
    use std::{io::Write, mem::size_of, ptr};
    use windows::Win32::{
        Graphics::{
            Gdi::{BITMAP, GetObjectW, HPALETTE},
            Imaging::{
                CLSID_WICImagingFactory, GUID_WICPixelFormat24bppBGR, IWICImagingFactory,
                WICBitmapDitherTypeNone, WICBitmapIgnoreAlpha, WICBitmapPaletteTypeCustom,
            },
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    };

    // Bound dimensions before WIC copies the bitmap.
    let mut details = BITMAP::default();
    // SAFETY: the owned bitmap is valid and details is writable for exactly
    // the size passed to GetObjectW.
    let size = unsafe {
        GetObjectW(
            bitmap.0.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut details).cast()),
        )
    };
    if size != size_of::<BITMAP>() as i32 {
        return Err(io::Error::other("Could not inspect native thumbnail.").into());
    }
    let (width, height) = (details.bmWidth, details.bmHeight);
    let mut pixels = vec![0; pixel_buffer_len(width, height)?];

    // SAFETY: COM is initialized on this thread. The input bitmap remains
    // alive throughout conversion, and WIC accepts a null palette for it.
    let converter = unsafe {
        let imaging: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let source =
            imaging.CreateBitmapFromHBITMAP(bitmap.0, HPALETTE::default(), WICBitmapIgnoreAlpha)?;
        let converter = imaging.CreateFormatConverter()?;
        converter.Initialize(
            &source,
            &GUID_WICPixelFormat24bppBGR,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        converter
    };
    // SAFETY: a null rectangle requests the whole image. The output is an
    // exclusive slice with the full padded stride and one row per source row.
    // The binding passes the slice length separately to WIC.
    unsafe { converter.CopyPixels(ptr::null(), pixel_stride(width) as u32, &mut pixels)? };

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
    #[cfg(windows)]
    #[test]
    fn wic_copies_a_native_bitmap_with_padded_rows() {
        use windows::Win32::Graphics::Gdi::CreateBitmap;

        let apartment = ComApartment::initialize().unwrap();
        let black_pixels = [0u8; 16];
        // SAFETY: two 32-bit pixels per row and two rows require 16 initialized bytes.
        let handle = unsafe { CreateBitmap(2, 2, 1, 32, Some(black_pixels.as_ptr().cast())) };
        assert!(!handle.is_invalid());
        let preview = write_bitmap(&Bitmap(handle), &apartment).unwrap();
        let contents = std::fs::read(&preview).unwrap();
        assert_eq!(&contents[..54], bitmap_header(2, 2).unwrap());
        assert_eq!(&contents[54..], &[0; 16]);
    }
}
