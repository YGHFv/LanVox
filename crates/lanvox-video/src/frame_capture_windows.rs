//! Minimal GDI capture. Handles never outlive a call or cross threads. GDI is a
//! visible-desktop fallback: protected, minimized, GPU-only or occluded windows
//! may be unavailable/black. Unlike PrintWindow, BitBlt/StretchBlt do not invoke
//! an untrusted application's window procedure, which can block indefinitely.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::Instant;

use super::{fit_dimensions, rgba_len, CapturedFrame, FrameCapturer};
use crate::{capture::monitor_capture_bounds, CaptureSource, VideoError};

type Handle = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pixels_per_meter: i32,
    y_pixels_per_meter: i32,
    colors_used: u32,
    colors_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[link(name = "user32")]
extern "system" {
    fn IsWindow(window: Handle) -> i32;
    fn IsIconic(window: Handle) -> i32;
    fn GetWindowRect(window: Handle, rect: *mut Rect) -> i32;
    fn GetDC(window: Handle) -> Handle;
    fn GetWindowDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn DeleteDC(dc: Handle) -> i32;
    fn CreateDIBSection(
        dc: Handle,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: Handle,
        offset: u32,
    ) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn BitBlt(
        target: Handle,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        source: Handle,
        source_x: i32,
        source_y: i32,
        operation: u32,
    ) -> i32;
    fn StretchBlt(
        target: Handle,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        source: Handle,
        source_x: i32,
        source_y: i32,
        source_width: i32,
        source_height: i32,
        operation: u32,
    ) -> i32;
    fn SetStretchBltMode(dc: Handle, mode: i32) -> i32;
    fn GdiFlush() -> i32;
}

fn capture_error(operation: &str) -> VideoError {
    VideoError::CaptureFailed(format!("{operation}: {}", std::io::Error::last_os_error()))
}

struct SourceDc {
    owner: Handle,
    dc: Handle,
}

impl SourceDc {
    fn acquire(window: Option<Handle>) -> Result<Self, VideoError> {
        let owner = window.unwrap_or(ptr::null_mut());
        // SAFETY: user32 validates the HWND. A null HWND requests the desktop DC;
        // the acquired DC is released on this same thread by the guard below.
        let dc = unsafe {
            match window {
                Some(window) => GetWindowDC(window),
                None => GetDC(ptr::null_mut()),
            }
        };
        if dc.is_null() {
            return Err(capture_error("GetDC/GetWindowDC"));
        }
        Ok(Self { owner, dc })
    }
}

impl Drop for SourceDc {
    fn drop(&mut self) {
        // SAFETY: This guard owns this exact (HWND, HDC) acquisition, on this thread.
        unsafe { ReleaseDC(self.owner, self.dc) };
    }
}

struct MemoryDc(Handle);

impl MemoryDc {
    fn new(source: Handle) -> Result<Self, VideoError> {
        // SAFETY: source is a live source DC, or null (a screen-compatible DC).
        let dc = unsafe { CreateCompatibleDC(source) };
        if dc.is_null() {
            return Err(capture_error("CreateCompatibleDC"));
        }
        Ok(Self(dc))
    }
}

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: This guard owns one created memory DC. Selections borrow it, so
        // their guards restore the original object before this destructor runs.
        unsafe { DeleteDC(self.0) };
    }
}

struct Dib {
    bitmap: Handle,
    bits: NonNull<u8>,
    len: usize,
}

impl Dib {
    fn new(dc: &MemoryDc, width: u32, height: u32) -> Result<Self, VideoError> {
        let len = rgba_len(width, height)?;
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width: width as i32,
                height: -(height as i32), // Top-down, no vertical copy/reversal.
                planes: 1,
                bit_count: 32,
                compression: 0, // BI_RGB; 32-bit rows need no extra padding.
                size_image: len as u32,
                x_pixels_per_meter: 0,
                y_pixels_per_meter: 0,
                colors_used: 0,
                colors_important: 0,
            },
            colors: [0],
        };
        let mut bits = ptr::null_mut();
        // SAFETY: BITMAPINFO's layout and size are correct, dimensions/byte count
        // are bounded, and bits is writable out storage. No file mapping is used.
        let bitmap = unsafe { CreateDIBSection(dc.0, &info, 0, &mut bits, ptr::null_mut(), 0) };
        if bitmap.is_null() {
            return Err(capture_error("CreateDIBSection"));
        }
        let Some(bits) = NonNull::new(bits.cast::<u8>()) else {
            // SAFETY: Creation returned an owned bitmap but unusable bits. It was
            // never selected into any DC, so deleting it here cannot invalidate a DC.
            unsafe { DeleteObject(bitmap) };
            return Err(VideoError::CaptureFailed("DIB has no pixel storage".into()));
        };
        // SAFETY: This newly allocated, unselected DIB owns len writable bytes.
        // Initialize clipped/unwritten pixels too, before any CPU-side reads.
        unsafe { ptr::write_bytes(bits.as_ptr(), 0, len) };
        Ok(Self { bitmap, bits, len })
    }

    fn copy_rgba(&self) -> Vec<u8> {
        // SAFETY: A successful 32-bit DIB allocation owns exactly len pixel bytes.
        // The caller flushed GDI; no other thread has its handles or bits pointer.
        let bgra = unsafe { std::slice::from_raw_parts(self.bits.as_ptr(), self.len) };
        let mut rgba = Vec::with_capacity(self.len);
        for pixel in bgra.chunks_exact(4) {
            // BI_RGB's reserved alpha is not defined by GDI; export opaque RGBA.
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
        rgba
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: Selections borrow this DIB and are restored before its deletion.
        unsafe { DeleteObject(self.bitmap) };
    }
}

struct SelectedBitmap<'a> {
    dc: &'a MemoryDc,
    _dib: &'a Dib,
    previous: Handle,
}

impl<'a> SelectedBitmap<'a> {
    fn new(dc: &'a MemoryDc, dib: &'a Dib) -> Result<Self, VideoError> {
        // SAFETY: Both objects are live on this thread; the DIB is not selected
        // elsewhere. The returned previous object belongs to the DC, not to us.
        let previous = unsafe { SelectObject(dc.0, dib.bitmap) };
        if previous.is_null() || previous as isize == -1 {
            return Err(capture_error("SelectObject"));
        }
        Ok(Self {
            dc,
            _dib: dib,
            previous,
        })
    }
}

impl Drop for SelectedBitmap<'_> {
    fn drop(&mut self) {
        // SAFETY: The DC and previous bitmap remain live, and the borrowed DIB
        // cannot be deleted until this guard has restored the DC's original bitmap.
        unsafe { SelectObject(self.dc.0, self.previous) };
    }
}

struct SourceGeometry {
    window: Option<Handle>,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

fn source_geometry(source: &CaptureSource) -> Result<SourceGeometry, VideoError> {
    let geometry = match source {
        CaptureSource::Window { hwnd, .. } => {
            let hwnd = usize::try_from(*hwnd)
                .map_err(|_| VideoError::CaptureFailed("HWND does not fit this platform".into()))?
                as Handle;
            // SAFETY: These APIs validate opaque HWND values, including stale or
            // invalid ones; Rust never dereferences an HWND supplied by a caller.
            if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
                return Err(VideoError::CaptureFailed(
                    "capture window no longer exists".into(),
                ));
            }
            // SAFETY: The same HWND is revalidated by user32; minimized capture is
            // deliberately rejected rather than exporting an unrelated/empty surface.
            if unsafe { IsIconic(hwnd) } != 0 {
                return Err(VideoError::CaptureFailed(
                    "capture window is minimized".into(),
                ));
            }
            let mut rect = Rect::default();
            // SAFETY: rect is correctly laid-out, initialized writable RECT storage.
            if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
                return Err(capture_error("GetWindowRect"));
            }
            let width = u32::try_from(i64::from(rect.right) - i64::from(rect.left))
                .map_err(|_| VideoError::CaptureFailed("invalid window width".into()))?;
            let height = u32::try_from(i64::from(rect.bottom) - i64::from(rect.top))
                .map_err(|_| VideoError::CaptureFailed("invalid window height".into()))?;
            SourceGeometry {
                window: Some(hwnd),
                x: 0,
                y: 0,
                width,
                height,
            }
        }
        CaptureSource::Monitor {
            adapter_index,
            output_index,
        } => {
            let (x, y, width, height) = monitor_capture_bounds(*adapter_index, *output_index)
                .ok_or_else(|| VideoError::CaptureFailed("DXGI monitor is not attached".into()))?;
            SourceGeometry {
                window: None,
                x,
                y,
                width,
                height,
            }
        }
    };
    if geometry.width == 0
        || geometry.height == 0
        || geometry.width > i32::MAX as u32
        || geometry.height > i32::MAX as u32
    {
        return Err(VideoError::CaptureFailed(
            "invalid native source dimensions".into(),
        ));
    }
    Ok(geometry)
}

/// Only source identity, dimensions, and a monotonic clock persist between calls.
/// No unsafe `Send` implementation is needed: all thread-affine GDI objects are
/// acquired, used and released inside `capture_frame` on the calling thread.
#[derive(Debug)]
pub struct WindowsFrameCapturer {
    source: CaptureSource,
    max_width: u32,
    max_height: u32,
    started: Instant,
}

impl WindowsFrameCapturer {
    pub fn new(source: CaptureSource, max_width: u32, max_height: u32) -> Result<Self, VideoError> {
        rgba_len(max_width, max_height)?;
        source_geometry(&source)?;
        Ok(Self {
            source,
            max_width,
            max_height,
            started: Instant::now(),
        })
    }
}

impl FrameCapturer for WindowsFrameCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        let source = source_geometry(&self.source)?;
        let (width, height) =
            fit_dimensions(source.width, source.height, self.max_width, self.max_height)?;
        let source_dc = SourceDc::acquire(source.window)?;
        let memory_dc = MemoryDc::new(source_dc.dc)?;
        let dib = Dib::new(&memory_dc, width, height)?;
        let _selection = SelectedBitmap::new(&memory_dc, &dib)?;
        const COPY: u32 = 0x00CC0020 | 0x40000000; // SRCCOPY | CAPTUREBLT
        let copied = if (width, height) == (source.width, source.height) {
            // SAFETY: Both DCs and their selected surfaces are live; all extents
            // fit i32 and the destination is exactly the bounded DIB allocation.
            unsafe {
                BitBlt(
                    memory_dc.0,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    source_dc.dc,
                    source.x,
                    source.y,
                    COPY,
                )
            }
        } else {
            // SAFETY: memory_dc is live; COLORONCOLOR is nearest-neighbor scaling.
            if unsafe { SetStretchBltMode(memory_dc.0, 3) } == 0 {
                return Err(capture_error("SetStretchBltMode"));
            }
            // SAFETY: Same bounded destination and validated source DC/extents as
            // BitBlt. Native-size intermediate frame allocations are avoided.
            unsafe {
                StretchBlt(
                    memory_dc.0,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    source_dc.dc,
                    source.x,
                    source.y,
                    source.width as i32,
                    source.height as i32,
                    COPY,
                )
            }
        };
        if copied == 0 {
            return Err(capture_error("BitBlt/StretchBlt"));
        }
        // SAFETY: Flush this thread's pending GDI writes before CPU reads of DIB
        // memory. No GDI operation uses the DIB again before it is deselected.
        if unsafe { GdiFlush() } == 0 {
            return Err(capture_error("GdiFlush"));
        }
        let timestamp_us = self.started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
        CapturedFrame::new(width, height, timestamp_us, dib.copy_rgba())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // Keep these actual-handle lifetime tests from reusing each other's handles.
    static GDI_TEST: Mutex<()> = Mutex::new(());

    #[link(name = "gdi32")]
    extern "system" {
        fn GetMapMode(dc: Handle) -> i32;
        fn GetCurrentObject(dc: Handle, object_type: u32) -> Handle;
        fn GetObjectW(object: Handle, bytes: i32, buffer: *mut c_void) -> i32;
    }

    fn bitmap_description_bytes(bitmap: Handle) -> i32 {
        // GetObjectType can still report type bits for a deleted handle, and a
        // null-buffer GetObjectW query only asks for the type's description size.
        // Request actual object data to test whether the bitmap still exists.
        let mut description = [0_usize; 32];
        // SAFETY: The buffer is aligned and larger than BITMAP and DIBSECTION on
        // both Windows pointer widths. The OS validates even deleted handles.
        unsafe {
            GetObjectW(
                bitmap,
                std::mem::size_of_val(&description) as i32,
                description.as_mut_ptr().cast(),
            )
        }
    }

    #[test]
    fn dib_abi_and_selection_guards_restore_and_delete_objects() {
        let _lock = GDI_TEST.lock().unwrap();
        assert_eq!(std::mem::size_of::<BitmapInfoHeader>(), 40);
        assert_eq!(std::mem::size_of::<BitmapInfo>(), 44);
        assert_eq!(std::mem::size_of::<Rect>(), 16);
        let dc = MemoryDc::new(ptr::null_mut()).unwrap();
        // SAFETY: Test-owned live DC; mapping modes are nonzero on valid DCs.
        assert_ne!(unsafe { GetMapMode(dc.0) }, 0);
        // SAFETY: Test-owned, live DC; OBJ_BITMAP asks for its selected bitmap.
        let original = unsafe { GetCurrentObject(dc.0, 7) };
        let bitmap;
        {
            let dib = Dib::new(&dc, 3, 2).unwrap();
            bitmap = dib.bitmap;
            assert_eq!(dib.len, 24);
            assert_ne!(bitmap_description_bytes(bitmap), 0);
            {
                let _selected = SelectedBitmap::new(&dc, &dib).unwrap();
                // SAFETY: Live test-owned memory DC.
                assert_eq!(unsafe { GetCurrentObject(dc.0, 7) }, bitmap);
            }
            // SAFETY: Selection guard restored the same live DC.
            assert_eq!(unsafe { GetCurrentObject(dc.0, 7) }, original);
        }
        assert_eq!(bitmap_description_bytes(bitmap), 0);
        let raw_dc = dc.0;
        drop(dc);
        // SAFETY: GetMapMode validates the now-deleted DC handle.
        assert_eq!(unsafe { GetMapMode(raw_dc) }, 0);
    }

    #[test]
    fn every_allocated_gdi_object_is_released_on_early_errors_and_unwind() {
        let _lock = GDI_TEST.lock().unwrap();
        fn fail_at(
            stage: usize,
            dc_handle: &mut Handle,
            bitmap_handle: &mut Handle,
        ) -> Result<(), VideoError> {
            let dc = MemoryDc::new(ptr::null_mut())?;
            *dc_handle = dc.0;
            // SAFETY: This is a live test-owned memory DC.
            assert_ne!(unsafe { GetMapMode(dc.0) }, 0);
            if stage == 0 {
                return Err(VideoError::InvalidConfig("injected DC error"));
            }
            let dib = Dib::new(&dc, 8, 8)?;
            *bitmap_handle = dib.bitmap;
            assert_ne!(bitmap_description_bytes(dib.bitmap), 0);
            if stage == 1 {
                return Err(VideoError::InvalidConfig("injected DIB error"));
            }
            let _selection = SelectedBitmap::new(&dc, &dib)?;
            if stage == 2 {
                return Err(VideoError::InvalidConfig("injected copy error"));
            }
            panic!("injected panic after selection");
        }
        for stage in 0..4 {
            let mut dc_handle = ptr::null_mut();
            let mut bitmap_handle = ptr::null_mut();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                fail_at(stage, &mut dc_handle, &mut bitmap_handle)
            }));
            assert!(result.is_err() || result.unwrap().is_err());
            assert!(!dc_handle.is_null());
            // SAFETY: GetMapMode validates even deleted opaque DC handles.
            assert_eq!(unsafe { GetMapMode(dc_handle) }, 0);
            if !bitmap_handle.is_null() {
                assert_eq!(bitmap_description_bytes(bitmap_handle), 0);
            }
        }
        let dc = MemoryDc::new(ptr::null_mut()).unwrap();
        assert!(Dib::new(&dc, 0, 8).is_err());
        assert!(Dib::new(&dc, u32::MAX, 8).is_err());
    }

    #[test]
    fn dib_bgra_conversion_preserves_top_down_rows_and_exports_opaque_alpha() {
        let _lock = GDI_TEST.lock().unwrap();
        let dc = MemoryDc::new(ptr::null_mut()).unwrap();
        let dib = Dib::new(&dc, 2, 2).unwrap();
        let bgra = [3_u8, 2, 1, 0, 6, 5, 4, 17, 9, 8, 7, 128, 12, 11, 10, 255];
        // SAFETY: The unselected test-owned DIB owns exactly these 16 writable
        // bytes. No GDI operations or other threads access its pixel storage.
        unsafe { ptr::copy_nonoverlapping(bgra.as_ptr(), dib.bits.as_ptr(), bgra.len()) };
        assert_eq!(
            dib.copy_rgba(),
            [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );
    }

    #[test]
    #[ignore = "requires an attached monitor and accessible Windows desktop"]
    fn live_monitor_capture_fits_bounds_and_roundtrips_exact_pixels() {
        use crate::{LanVoxScreenCodec, VideoDecoder, VideoEncoder};

        let _lock = GDI_TEST.lock().unwrap();
        let source = crate::list_capture_sources()
            .into_iter()
            .find(|source| matches!(source.source, CaptureSource::Monitor { .. }))
            .expect("an attached DXGI monitor is required");
        let mut capturer = WindowsFrameCapturer::new(source.source, 640, 360).unwrap();
        let mut codec = LanVoxScreenCodec::new();
        let mut previous_timestamp = 0;
        for _ in 0..2 {
            let frame = capturer.capture_frame().unwrap();
            frame.validate().unwrap();
            assert!(frame.width <= 640 && frame.height <= 360);
            assert!(frame.timestamp_us >= previous_timestamp);
            assert!(frame.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
            previous_timestamp = frame.timestamp_us;
            let encoded = codec.encode(&frame, false).unwrap();
            assert_eq!(codec.decode(&encoded).unwrap(), frame);
        }
    }

    #[test]
    fn invalid_stale_sources_and_unbounded_destinations_fail_without_handles() {
        for hwnd in [0, u64::MAX] {
            let source = CaptureSource::Window {
                hwnd,
                title: "gone".into(),
            };
            for _ in 0..8 {
                assert!(WindowsFrameCapturer::new(source.clone(), 640, 360).is_err());
            }
        }
        let source = CaptureSource::Monitor {
            adapter_index: u32::MAX,
            output_index: u32::MAX,
        };
        assert!(WindowsFrameCapturer::new(source.clone(), 640, 360).is_err());
        assert!(WindowsFrameCapturer::new(source.clone(), 0, 360).is_err());
        assert!(WindowsFrameCapturer::new(source, u32::MAX, u32::MAX).is_err());
    }
}
