//! Windows CPU-frame rendering into a passive child HWND. This is a GDI path,
//! not D3D, hardware decoding, or zero-copy rendering. No pixels enter WebView.
//! All HWND/GDI operations and the message pump live on the owning OS thread.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeFit {
    #[default]
    Contain,
    Cover,
}

/// Physical client coordinates of the dedicated viewer's picture rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeSurfaceLayout {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub visible: bool,
    pub fit: NativeFit,
}

impl NativeSurfaceLayout {
    pub fn validate(&self) -> Result<(), String> {
        if self.x.abs_diff(0) > 32_768
            || self.y.abs_diff(0) > 32_768
            || self.width > 16_384
            || self.height > 16_384
        {
            return Err("native viewer bounds exceed the supported client area".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NativeSurfaceStatus {
    pub active: bool,
    pub visible: bool,
    pub has_frame: bool,
    pub frames_presented: u64,
    pub last_frame_timestamp_us: Option<u64>,
    pub last_error: Option<String>,
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlitRect {
    src_x: i32,
    src_y: i32,
    src_width: i32,
    src_height: i32,
    dst_x: i32,
    dst_y: i32,
    dst_width: i32,
    dst_height: i32,
}

#[cfg(any(windows, test))]
fn blit_rect(sw: u32, sh: u32, dw: u32, dh: u32, fit: NativeFit) -> Option<BlitRect> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return None;
    }
    let (mut source_width, mut source_height) = (sw, sh);
    let (mut target_width, mut target_height) = (dw, dh);
    match fit {
        NativeFit::Contain => {
            if u64::from(sw) * u64::from(dh) > u64::from(sh) * u64::from(dw) {
                target_height = (u64::from(sh) * u64::from(dw) / u64::from(sw)).max(1) as u32;
            } else {
                target_width = (u64::from(sw) * u64::from(dh) / u64::from(sh)).max(1) as u32;
            }
        }
        NativeFit::Cover => {
            if u64::from(sw) * u64::from(dh) > u64::from(sh) * u64::from(dw) {
                source_width = (u64::from(sh) * u64::from(dw) / u64::from(dh)).max(1) as u32;
            } else {
                source_height = (u64::from(sw) * u64::from(dh) / u64::from(dw)).max(1) as u32;
            }
        }
    }
    Some(BlitRect {
        src_x: ((sw - source_width) / 2) as i32,
        src_y: ((sh - source_height) / 2) as i32,
        src_width: source_width as i32,
        src_height: source_height as i32,
        dst_x: ((dw - target_width) / 2) as i32,
        dst_y: ((dh - target_height) / 2) as i32,
        dst_width: target_width as i32,
        dst_height: target_height as i32,
    })
}

#[cfg(any(windows, test))]
fn rgba_to_bgra(rgba: &[u8], bgra: &mut Vec<u8>) {
    bgra.resize(rgba.len(), 0);
    for (rgba, bgra) in rgba.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
        bgra.copy_from_slice(&[rgba[2], rgba[1], rgba[0], 255]);
    }
}

#[cfg(windows)]
mod windows_surface {
    use super::*;
    use crate::CapturedFrame;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex, OnceLock};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use windows::core::w;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, FillRect, GetDC, GetStockObject, ReleaseDC, SetStretchBltMode,
        StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLACK_BRUSH, COLORONCOLOR,
        DIB_RGB_COLORS, GDI_ERROR, HBRUSH, PAINTSTRUCT, SRCCOPY,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetAncestor,
        GetClientRect, GetMessageW, IsIconic, IsWindow, PostMessageW, PostQuitMessage,
        RegisterClassW, SetWindowPos, ShowWindow, TranslateMessage, CS_OWNDC, GA_ROOT, HMENU,
        HWND_TOP, MSG, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_DESTROY,
        WM_ERASEBKGND, WM_PAINT, WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_DISABLED,
        WS_EX_NOACTIVATE, WS_EX_NOPARENTNOTIFY,
    };

    const WAKE: u32 = WM_APP + 37;

    type FrameValidity = Arc<dyn Fn() -> bool + Send + Sync>;

    fn frame_valid(validity: &Option<FrameValidity>) -> bool {
        validity.as_ref().is_none_or(|check| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check())).unwrap_or(false)
        })
    }

    struct SurfaceFrame {
        frame: Arc<CapturedFrame>,
        validity: Option<FrameValidity>,
    }

    struct Pending {
        layout: NativeSurfaceLayout,
        // None = unchanged, Some(None) = clear, Some(Some(frame)) = replace.
        frame: Option<Option<SurfaceFrame>>,
    }

    struct Shared {
        pending: Mutex<Pending>,
        status: Mutex<NativeSurfaceStatus>,
        hwnd: AtomicIsize,
        wake_pending: AtomicBool,
        stop: AtomicBool,
    }

    impl Shared {
        fn wake(&self) -> Result<(), String> {
            let handle = self.hwnd.load(Ordering::Acquire);
            if handle == 0 || self.stop.load(Ordering::Acquire) {
                return Err("native viewer is closed".into());
            }
            if !self.wake_pending.swap(true, Ordering::AcqRel) {
                // SAFETY: PostMessage only queues work; the owner validates its
                // own window and releases every native resource on that thread.
                if let Err(error) =
                    unsafe { PostMessageW(HWND(handle), WAKE, WPARAM(0), LPARAM(0)) }
                {
                    self.wake_pending.store(false, Ordering::Release);
                    return Err(error.to_string());
                }
            }
            Ok(())
        }
    }

    pub struct NativeRenderSurface {
        shared: Arc<Shared>,
        worker: Mutex<Option<JoinHandle<()>>>,
    }

    impl NativeRenderSurface {
        /// Call from a blocking worker: initialization waits for the owner
        /// thread, and Drop joins it. Never execute while holding a frame lock.
        pub fn new(parent_hwnd: isize, layout: NativeSurfaceLayout) -> Result<Self, String> {
            layout.validate()?;
            let shared = Arc::new(Shared {
                pending: Mutex::new(Pending {
                    layout,
                    frame: None,
                }),
                status: Mutex::new(NativeSurfaceStatus::default()),
                hwnd: AtomicIsize::new(0),
                wake_pending: AtomicBool::new(false),
                stop: AtomicBool::new(false),
            });
            let (ready, receiver) = mpsc::sync_channel(1);
            let owner = Arc::clone(&shared);
            let worker = thread::Builder::new()
                .name("lanvox-native-viewer".into())
                .spawn(move || {
                    let result = run_surface(parent_hwnd, &owner, ready);
                    let mut status = owner.status.lock().unwrap_or_else(|e| e.into_inner());
                    status.active = false;
                    status.visible = false;
                    if let Err(error) = result {
                        status.last_error = Some(error);
                    }
                    owner.hwnd.store(0, Ordering::Release);
                })
                .map_err(|error| error.to_string())?;
            let surface = Self {
                shared,
                worker: Mutex::new(Some(worker)),
            };
            match receiver.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => Ok(surface),
                Ok(Err(error)) => Err(error),
                Err(error) => Err(format!("native viewer initialization failed: {error}")),
            }
        }

        pub fn update_layout(&self, layout: NativeSurfaceLayout) -> Result<(), String> {
            layout.validate()?;
            self.shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .layout = layout;
            self.shared.wake()
        }

        pub fn submit_frame(&self, frame: Arc<CapturedFrame>) -> Result<(), String> {
            self.submit_frame_inner(frame, None)
        }

        /// The original source validity follows pending pixels through conversion
        /// and every paint. It must be cheap and must not acquire renderer locks.
        pub fn submit_frame_checked(
            &self,
            frame: Arc<CapturedFrame>,
            validity: Arc<dyn Fn() -> bool + Send + Sync>,
        ) -> Result<(), String> {
            self.submit_frame_inner(frame, Some(validity))
        }

        fn submit_frame_inner(
            &self,
            frame: Arc<CapturedFrame>,
            validity: Option<FrameValidity>,
        ) -> Result<(), String> {
            frame.validate().map_err(|error| error.to_string())?;
            if !frame_valid(&validity) {
                return self.clear_frame();
            }
            self.shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .frame = Some(Some(SurfaceFrame { frame, validity }));
            self.shared.wake()
        }

        pub fn clear_frame(&self) -> Result<(), String> {
            self.shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .frame = Some(None);
            self.shared.wake()
        }

        pub fn status(&self) -> NativeSurfaceStatus {
            self.shared
                .status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }

        pub fn close(&self) {
            // Bypass wake coalescing: a close request must wake an idle pump.
            self.shared.stop.store(true, Ordering::Release);
            let hwnd = self.shared.hwnd.load(Ordering::Acquire);
            if hwnd != 0 {
                let _ = unsafe { PostMessageW(HWND(hwnd), WAKE, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    impl Drop for NativeRenderSurface {
        fn drop(&mut self) {
            self.close();
            if let Some(worker) = self
                .worker
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = worker.join();
            }
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_DESTROY => {
                unsafe {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }

    fn register_class() -> Result<HINSTANCE, String> {
        static CLASS: OnceLock<Result<isize, String>> = OnceLock::new();
        CLASS
            .get_or_init(|| {
                let module =
                    unsafe { GetModuleHandleW(None) }.map_err(|error| error.to_string())?;
                let instance = HINSTANCE(module.0);
                let class = WNDCLASSW {
                    style: CS_OWNDC,
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: w!("LanVoxCpuRgbaViewer"),
                    ..Default::default()
                };
                if unsafe { RegisterClassW(&class) } == 0 {
                    return Err(windows::core::Error::from_win32().to_string());
                }
                Ok(instance.0)
            })
            .clone()
            .map(HINSTANCE)
    }

    fn run_surface(
        parent: isize,
        shared: &Shared,
        ready: mpsc::SyncSender<Result<(), String>>,
    ) -> Result<(), String> {
        let initialize = || {
            let parent = HWND(parent);
            if !unsafe { IsWindow(parent) }.as_bool() {
                return Err("native viewer parent window is invalid".into());
            }
            let instance = register_class()?;
            let hwnd = unsafe {
                CreateWindowExW(
                    // The child owns a different message queue. Suppress
                    // synchronous parent notifications during creation/teardown.
                    WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY,
                    w!("LanVoxCpuRgbaViewer"),
                    w!("LanVox native CPU viewer"),
                    WS_CHILD | WS_CLIPSIBLINGS | WS_DISABLED,
                    0,
                    0,
                    1,
                    1,
                    parent,
                    HMENU::default(),
                    instance,
                    None,
                )
            };
            if hwnd.0 == 0 {
                return Err(windows::core::Error::from_win32().to_string());
            }
            Ok(hwnd)
        };
        let hwnd = match initialize() {
            Ok(hwnd) => hwnd,
            Err(error) => {
                let _ = ready.send(Err(error.clone()));
                return Err(error);
            }
        };
        shared.hwnd.store(hwnd.0, Ordering::Release);
        shared
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active = true;
        let _ = ready.send(Ok(()));
        let result = pump(hwnd, shared);
        // A parent close may already have destroyed the child. Never destroy it
        // from another thread, and never close/destroy the supplied parent.
        if unsafe { IsWindow(hwnd) }.as_bool() {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        result
    }

    struct Pixels {
        width: u32,
        height: u32,
        timestamp_us: u64,
        bgra: Vec<u8>,
        validity: Option<FrameValidity>,
    }

    fn pump(hwnd: HWND, shared: &Shared) -> Result<(), String> {
        let mut pixels: Option<Pixels> = None;
        let mut layout = shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .layout;
        let mut placed_bounds = None;
        let mut shown = false;
        let mut message = MSG::default();
        loop {
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            let received = unsafe { GetMessageW(&mut message, None, 0, 0) }.0;
            if received == 0 {
                break;
            }
            if received == -1 {
                return Err(windows::core::Error::from_win32().to_string());
            }
            if message.hwnd == hwnd && message.message == WAKE {
                shared.wake_pending.store(false, Ordering::Release);
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                let (next_layout, frame) = {
                    let mut pending = shared.pending.lock().unwrap_or_else(|e| e.into_inner());
                    (pending.layout, pending.frame.take())
                };
                layout = next_layout;
                if let Some(frame) = frame {
                    match frame {
                        Some(surface) if frame_valid(&surface.validity) => {
                            let frame = surface.frame;
                            let mut converted = pixels.take().unwrap_or(Pixels {
                                width: 0,
                                height: 0,
                                timestamp_us: 0,
                                bgra: Vec::new(),
                                validity: None,
                            });
                            rgba_to_bgra(&frame.rgba, &mut converted.bgra);
                            converted.width = frame.width;
                            converted.height = frame.height;
                            converted.timestamp_us = frame.timestamp_us;
                            converted.validity = surface.validity;
                            pixels = Some(converted);
                        }
                        _ => {
                            pixels = None;
                        }
                    }
                }
                if pixels
                    .as_ref()
                    .is_some_and(|pixels| !frame_valid(&pixels.validity))
                {
                    pixels = None;
                }
                let visible = layout.visible
                    && layout.width > 0
                    && layout.height > 0
                    && pixels.is_some()
                    && !unsafe { IsIconic(GetAncestor(hwnd, GA_ROOT)) }.as_bool();
                let bounds = (layout.x, layout.y, layout.width, layout.height);
                unsafe {
                    if placed_bounds != Some(bounds) {
                        SetWindowPos(
                            hwnd,
                            HWND_TOP,
                            layout.x,
                            layout.y,
                            layout.width as i32,
                            layout.height as i32,
                            SWP_NOACTIVATE,
                        )
                        .map_err(|error| error.to_string())?;
                        placed_bounds = Some(bounds);
                    }
                    if shown != visible {
                        let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
                        shown = visible;
                    }
                    let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
                    status.visible = visible;
                    status.has_frame = pixels.is_some();
                    if pixels.is_none() {
                        status.last_frame_timestamp_us = None;
                    }
                }
                if visible {
                    // WM_PAINT is low priority. Present here too so sustained
                    // frame wakes cannot starve painting on a slower CPU.
                    let dc = unsafe { GetDC(hwnd) };
                    let painted = paint_pixels(hwnd, dc, pixels.as_ref(), layout.fit);
                    let _ = unsafe { ReleaseDC(hwnd, dc) };
                    if painted? {
                        record_presented(shared, pixels.as_ref());
                    }
                }
            } else if message.hwnd == hwnd && message.message == WM_PAINT {
                if pixels
                    .as_ref()
                    .is_some_and(|pixels| !frame_valid(&pixels.validity))
                {
                    pixels = None;
                    let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
                    status.has_frame = false;
                    status.last_frame_timestamp_us = None;
                }
                let mut paint = PAINTSTRUCT::default();
                let dc = unsafe { BeginPaint(hwnd, &mut paint) };
                let result = paint_pixels(hwnd, dc, pixels.as_ref(), layout.fit);
                let _ = unsafe { EndPaint(hwnd, &paint) };
                if result? {
                    record_presented(shared, pixels.as_ref());
                }
            } else {
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
        Ok(())
    }

    fn record_presented(shared: &Shared, pixels: Option<&Pixels>) {
        if let Some(pixels) = pixels {
            let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
            if status.last_frame_timestamp_us != Some(pixels.timestamp_us) {
                status.frames_presented = status.frames_presented.saturating_add(1);
            }
            status.last_frame_timestamp_us = Some(pixels.timestamp_us);
        }
    }

    fn paint_pixels(
        hwnd: HWND,
        dc: windows::Win32::Graphics::Gdi::HDC,
        pixels: Option<&Pixels>,
        fit: NativeFit,
    ) -> Result<bool, String> {
        let mut client = RECT::default();
        unsafe { GetClientRect(hwnd, &mut client) }.map_err(|error| error.to_string())?;
        if dc.0 == 0 {
            return Err("native viewer paint DC is unavailable".into());
        }
        let black = HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0);
        unsafe {
            FillRect(dc, &client, black);
        }
        let Some(frame) = pixels.filter(|frame| frame_valid(&frame.validity)) else {
            return Ok(false);
        };
        let Some(rect) = blit_rect(
            frame.width,
            frame.height,
            client.right.max(0) as u32,
            client.bottom.max(0) as u32,
            fit,
        ) else {
            return Ok(false);
        };
        let bitmap = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: frame.width as i32,
                biHeight: -(frame.height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let lines = unsafe {
            SetStretchBltMode(dc, COLORONCOLOR);
            StretchDIBits(
                dc,
                rect.dst_x,
                rect.dst_y,
                rect.dst_width,
                rect.dst_height,
                rect.src_x,
                rect.src_y,
                rect.src_width,
                rect.src_height,
                Some(frame.bgra.as_ptr().cast()),
                &bitmap,
                DIB_RGB_COLORS,
                SRCCOPY,
            )
        };
        if lines == GDI_ERROR {
            return Err("native GDI frame presentation failed".into());
        }
        // A completely clipped/minimized surface may legally paint zero lines.
        Ok(lines > 0)
    }
}

#[cfg(windows)]
pub use windows_surface::NativeRenderSurface;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdi_conversion_swaps_red_blue_and_reuses_a_bounded_pixel_buffer() {
        let mut pixels = Vec::new();
        rgba_to_bgra(&[255, 0, 0, 7, 0, 0, 255, 255], &mut pixels);
        assert_eq!(pixels, [0, 0, 255, 255, 255, 0, 0, 255]);
        rgba_to_bgra(&[1, 2, 3, 4], &mut pixels);
        assert_eq!(pixels, [3, 2, 1, 255]);
    }

    #[test]
    fn contain_preserves_aspect_and_centers_letterboxing() {
        let rect = blit_rect(1920, 1080, 800, 600, NativeFit::Contain).unwrap();
        assert_eq!(
            (rect.src_x, rect.src_y, rect.src_width, rect.src_height),
            (0, 0, 1920, 1080)
        );
        assert_eq!(
            (rect.dst_x, rect.dst_y, rect.dst_width, rect.dst_height),
            (0, 75, 800, 450)
        );
    }

    #[test]
    fn cover_crops_source_and_never_allocates_a_scaled_frame() {
        let rect = blit_rect(1920, 1080, 800, 600, NativeFit::Cover).unwrap();
        assert_eq!(
            (rect.src_x, rect.src_y, rect.src_width, rect.src_height),
            (240, 0, 1440, 1080)
        );
        assert_eq!(
            (rect.dst_x, rect.dst_y, rect.dst_width, rect.dst_height),
            (0, 0, 800, 600)
        );
        assert!(blit_rect(1, 1, 0, 600, NativeFit::Cover).is_none());
    }

    #[test]
    fn pathological_client_bounds_are_rejected_before_native_calls() {
        let mut layout = NativeSurfaceLayout {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            visible: true,
            fit: NativeFit::Contain,
        };
        assert!(layout.validate().is_ok());
        layout.x = i32::MIN;
        assert!(layout.validate().is_err());
        layout.x = 0;
        layout.height = u32::MAX;
        assert!(layout.validate().is_err());
    }

    #[cfg(windows)]
    mod windows_smoke {
        use super::*;
        use crate::CapturedFrame;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc, OnceLock};
        use std::thread::{self, JoinHandle};
        use std::time::{Duration, Instant};
        use windows::core::w;
        use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW,
            IsWindow, IsWindowVisible, PeekMessageW, RegisterClassW, ShowWindow, TranslateMessage,
            CS_OWNDC, HMENU, MSG, PM_REMOVE, SW_SHOWNOACTIVATE, WM_QUIT, WNDCLASSW,
            WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        };

        const WAIT: Duration = Duration::from_secs(3);

        unsafe extern "system" fn parent_proc(
            hwnd: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }

        /// Only creates and destroys this test's window, on its own owner thread.
        /// The atomic stop and bounded pump avoid synchronous cross-thread close.
        struct ParentWindow {
            hwnd: isize,
            stop: Arc<AtomicBool>,
            worker: Option<JoinHandle<()>>,
        }

        impl ParentWindow {
            fn new() -> Result<Self, String> {
                let stop = Arc::new(AtomicBool::new(false));
                let owner_stop = Arc::clone(&stop);
                let (ready, receive) = mpsc::sync_channel(1);
                let worker = thread::Builder::new()
                    .name("lanvox-smoke-parent".into())
                    .spawn(move || {
                        static CLASS: OnceLock<Result<isize, String>> = OnceLock::new();
                        let instance = CLASS
                            .get_or_init(|| {
                                let module = unsafe { GetModuleHandleW(None) }
                                    .map_err(|error| error.to_string())?;
                                let class = WNDCLASSW {
                                    style: CS_OWNDC,
                                    lpfnWndProc: Some(parent_proc),
                                    hInstance: HINSTANCE(module.0),
                                    lpszClassName: w!("LanVoxNativeSmokeParent"),
                                    ..Default::default()
                                };
                                if unsafe { RegisterClassW(&class) } == 0 {
                                    return Err(windows::core::Error::from_win32().to_string());
                                }
                                Ok(module.0)
                            })
                            .clone();
                        let instance = match instance {
                            Ok(instance) => HINSTANCE(instance),
                            Err(error) => {
                                let _ = ready.send(Err(error));
                                return;
                            }
                        };
                        let hwnd = unsafe {
                            CreateWindowExW(
                                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                                w!("LanVoxNativeSmokeParent"),
                                w!("LanVox synthetic pixel smoke"),
                                WS_POPUP | WS_CLIPCHILDREN,
                                100,
                                100,
                                240,
                                240,
                                HWND::default(),
                                HMENU::default(),
                                instance,
                                None,
                            )
                        };
                        if hwnd.0 == 0 {
                            let _ = ready.send(Err(windows::core::Error::from_win32().to_string()));
                            return;
                        }
                        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                        if ready.send(Ok(hwnd.0)).is_err() {
                            let _ = unsafe { DestroyWindow(hwnd) };
                            return;
                        }
                        // Independent fail-safe even if the assertion thread panics.
                        let deadline = Instant::now() + Duration::from_secs(45);
                        let mut message = MSG::default();
                        'pump: while !owner_stop.load(Ordering::Acquire)
                            && Instant::now() < deadline
                        {
                            for _ in 0..64 {
                                if !unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }
                                    .as_bool()
                                {
                                    break;
                                }
                                if message.message == WM_QUIT {
                                    break 'pump;
                                }
                                unsafe {
                                    let _ = TranslateMessage(&message);
                                    DispatchMessageW(&message);
                                }
                            }
                            thread::sleep(Duration::from_millis(2));
                        }
                        if unsafe { IsWindow(hwnd) }.as_bool() {
                            let _ = unsafe { DestroyWindow(hwnd) };
                        }
                    })
                    .map_err(|error| error.to_string())?;
                let mut parent = Self {
                    hwnd: 0,
                    stop,
                    worker: Some(worker),
                };
                parent.hwnd = receive
                    .recv_timeout(WAIT)
                    .map_err(|error| format!("test parent initialization timed out: {error}"))??;
                Ok(parent)
            }

            fn shutdown(&mut self) -> bool {
                self.stop.store(true, Ordering::Release);
                let deadline = Instant::now() + WAIT;
                while self
                    .worker
                    .as_ref()
                    .is_some_and(|worker| !worker.is_finished())
                    && Instant::now() < deadline
                {
                    thread::sleep(Duration::from_millis(5));
                }
                if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
                    return self
                        .worker
                        .take()
                        .is_some_and(|worker| worker.join().is_ok());
                }
                self.worker.is_none()
            }
        }

        impl Drop for ParentWindow {
            fn drop(&mut self) {
                let _ = self.shutdown();
            }
        }

        /// Drop itself joins production's renderer. Do that off the assertion
        /// thread, with a timeout; failure must not hang the complete test suite.
        struct SurfaceGuard(Option<NativeRenderSurface>);
        impl SurfaceGuard {
            fn surface(&self) -> &NativeRenderSurface {
                self.0.as_ref().unwrap()
            }
            fn shutdown(&mut self) -> Result<(), String> {
                let Some(surface) = self.0.take() else {
                    return Ok(());
                };
                surface.close();
                let (finished, receive) = mpsc::sync_channel(1);
                let worker = thread::spawn(move || {
                    drop(surface);
                    let _ = finished.send(());
                });
                receive.recv_timeout(WAIT).map_err(|error| {
                    format!("renderer close/Drop did not join its owner thread: {error}")
                })?;
                worker
                    .join()
                    .map_err(|_| "renderer Drop worker panicked".to_string())
            }
        }
        impl Drop for SurfaceGuard {
            fn drop(&mut self) {
                let _ = self.shutdown();
            }
        }

        fn wait_until(description: &str, mut predicate: impl FnMut() -> bool) {
            let deadline = Instant::now() + WAIT;
            loop {
                if predicate() {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for {description}"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }

        /// Never requests the desktop DC or enumerates another application's
        /// windows: hwnd is a direct child of our newly created test parent.
        fn read_pixels(hwnd: HWND, points: &[(i32, i32)]) -> Vec<u32> {
            let dc = unsafe { GetDC(hwnd) };
            if dc.0 == 0 {
                return vec![u32::MAX; points.len()];
            }
            let pixels = points
                .iter()
                .map(|&(x, y)| unsafe { GetPixel(dc, x, y) }.0)
                .collect();
            let _ = unsafe { ReleaseDC(hwnd, dc) };
            pixels
        }

        #[test]
        #[ignore = "Windows interactive GDI pixel smoke; run explicitly without network or rooms"]
        fn native_surface_pixels_fit_clear_and_owner_thread_release() {
            let mut parent = ParentWindow::new().expect("create test-only parent and message pump");
            let layout = NativeSurfaceLayout {
                x: 0,
                y: 0,
                width: 240,
                height: 240,
                visible: true,
                fit: NativeFit::Contain,
            };
            // Initialization is bounded here too, including a production Drop
            // triggered by an initialization error. The parent guard still exits.
            let parent_hwnd = parent.hwnd;
            let (ready, receive) = mpsc::sync_channel(1);
            let initializer = thread::spawn(move || {
                let _ = ready.send(NativeRenderSurface::new(parent_hwnd, layout));
            });
            let mut surface = SurfaceGuard(Some(
                receive
                    .recv_timeout(WAIT + WAIT)
                    .expect("native child initialization must finish within six seconds")
                    .expect("initialize native child"),
            ));
            initializer.join().expect("initializer thread exits");
            let child = unsafe {
                FindWindowExW(
                    HWND(parent.hwnd),
                    HWND::default(),
                    w!("LanVoxCpuRgbaViewer"),
                    None,
                )
            };
            assert_ne!(child.0, 0, "find only the test parent's renderer child");
            // 300x100 vertical red/green/blue bars. Square contain draws a
            // 240x80 strip at y=80; square cover crops exactly the green third.
            let mut rgba = Vec::with_capacity(300 * 100 * 4);
            for _ in 0..100 {
                for x in 0..300 {
                    rgba.extend_from_slice(match x {
                        0..=99 => &[255, 0, 0, 17],
                        100..=199 => &[0, 255, 0, 85],
                        _ => &[0, 0, 255, 153],
                    });
                }
            }
            surface
                .surface()
                .submit_frame(Arc::new(CapturedFrame::new(300, 100, 123, rgba).unwrap()))
                .expect("submit RGB synthetic frame");
            // COLORREF is 0x00BBGGRR, independent of the DIB's byte order.
            let points = [(40, 120), (120, 120), (200, 120), (120, 20), (120, 220)];
            let contain = [0x0000ff, 0x00ff00, 0xff0000, 0, 0];
            wait_until(
                "actual red/green/blue pixels and contain black bars",
                || read_pixels(child, &points) == contain,
            );
            assert!(surface.surface().status().last_error.is_none());
            surface
                .surface()
                .update_layout(NativeSurfaceLayout {
                    fit: NativeFit::Cover,
                    ..layout
                })
                .expect("switch to cover on the same child");
            wait_until(
                "actual cover crop filling every sampled point with green",
                || read_pixels(child, &points) == [0x00ff00; 5],
            );
            surface
                .surface()
                .clear_frame()
                .expect("clear synthetic frame");
            wait_until(
                "clear removes pixels and hides the real child window",
                || {
                    let status = surface.surface().status();
                    !status.has_frame
                        && !status.visible
                        && !unsafe { IsWindowVisible(child) }.as_bool()
                },
            );
            surface
                .shutdown()
                .expect("close and Drop release renderer owner thread");
            assert!(
                !unsafe { IsWindow(child) }.as_bool(),
                "child HWND must be destroyed after Drop"
            );
            assert!(
                parent.shutdown(),
                "test parent owner thread must exit and join"
            );
            assert!(
                !unsafe { IsWindow(HWND(parent.hwnd)) }.as_bool(),
                "test parent HWND must be destroyed"
            );
        }
    }
}
