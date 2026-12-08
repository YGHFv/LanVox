//! Bounded, read-only Win32 HUD. Not a WebView or media owner.
//! The projection callback MUST use nonblocking native reads; None permanently
//! retires this operation. No owner/manager lock is held while invoking it.
#![cfg_attr(not(windows), allow(dead_code))]
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};

pub const OVERLAY_ROWS: usize = 4;
pub const OVERLAY_LINE_UNITS: usize = 96;
const MAX_WIDTH: usize = 960;
const MAX_HEIGHT: usize = 512;
const POLL: Duration = Duration::from_millis(20);
const REPAINT: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayLine {
    units: [u16; OVERLAY_LINE_UNITS],
    len: u8,
}
impl OverlayLine {
    /// Main also sanitizes. Repeat a bounded defensive boundary here, without
    /// allowing newlines, NUL, controls, surrogate halves or bidi overrides.
    pub fn new(text: &str) -> Self {
        let mut line = Self::default();
        for ch in text.chars() {
            let ch = if ch.is_control()
                || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}')
            {
                ' '
            } else {
                ch
            };
            let mut encoded = [0; 2];
            let units = ch.encode_utf16(&mut encoded);
            let start = usize::from(line.len);
            if start + units.len() > OVERLAY_LINE_UNITS {
                break;
            }
            line.units[start..start + units.len()].copy_from_slice(units);
            line.len += units.len() as u8;
        }
        line
    }
    #[cfg(test)]
    pub fn as_utf16(&self) -> &[u16] {
        &self.units[..usize::from(self.len)]
    }
}
impl Default for OverlayLine {
    fn default() -> Self {
        Self {
            units: [0; OVERLAY_LINE_UNITS],
            len: 0,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayActivity {
    Unknown,
    Muted,
    Ready,
    Held,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayProjection {
    pub rows: [OverlayLine; OVERLAY_ROWS],
    pub activity: OverlayActivity,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}
/// Native main HWND only; no serde/JS constructor. Validity is checked on owner.
#[derive(Clone, Copy, Debug)]
pub struct OverlayAnchor(isize);
#[cfg(windows)]
impl OverlayAnchor {
    pub fn from_main_window(hwnd: windows::Win32::Foundation::HWND) -> Self {
        Self(hwnd.0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OverlayPhase {
    Opening = 0,
    Ready = 1,
    Visible = 2,
    Closing = 3,
    Finished = 4,
    Failed = 5,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OverlayError {
    Unsupported = 1,
    CleanupBusy,
    Retired,
    Spawn,
    NativeInitialization,
    HotkeyConflict,
    ProjectionUnavailable,
    Layout,
    Render,
    OwnerPanic,
    NativeCleanup,
}
impl std::fmt::Display for OverlayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "native overlay: {self:?}")
    }
}
impl std::error::Error for OverlayError {}

pub struct OverlayOperation {
    retired: AtomicBool,
    attached: AtomicBool,
    wake: OnceLock<Thread>,
}
impl OverlayOperation {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            retired: AtomicBool::new(false),
            attached: AtomicBool::new(false),
            wake: OnceLock::new(),
        })
    }
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        self.wake();
    }
    pub fn is_current(&self) -> bool {
        !self.retired.load(Ordering::Acquire)
    }
    fn wake(&self) {
        if let Some(thread) = self.wake.get() {
            thread.unpark();
        }
    }
}
struct Shared {
    op: Arc<OverlayOperation>,
    lifecycle_ready: Arc<AtomicBool>,
    armed: AtomicBool,
    phase: AtomicU8,
    failure: AtomicU8,
}
impl Shared {
    fn live(&self) -> bool {
        self.op.is_current() && self.lifecycle_ready.load(Ordering::Acquire)
    }
    fn fail(&self, error: OverlayError) {
        let _ = self
            .failure
            .compare_exchange(0, error as u8, Ordering::AcqRel, Ordering::Acquire);
        self.op.retire();
    }
    fn cleanup_failed(&self) {
        registry().poisoned.store(true, Ordering::Release);
        self.fail(OverlayError::NativeCleanup);
    }
}

/// The callback always carries the original core binding. A queued bitmap may
/// outlive that binding, so checking only the operation flag is insufficient.
/// Native presentation has no atomic transaction with engine state: validate
/// at both boundaries and retire immediately when a change is observed.
fn present_current(
    shared: &Shared,
    projection: &Arc<dyn Fn() -> Option<OverlayProjection> + Send + Sync>,
    present: impl FnOnce() -> Result<(), OverlayError>,
) -> Result<(), OverlayError> {
    let validate = || {
        if !shared.live() {
            return Err(OverlayError::Retired);
        }
        if projection().is_none() {
            shared.fail(OverlayError::ProjectionUnavailable);
            return Err(OverlayError::ProjectionUnavailable);
        }
        if !shared.live() {
            return Err(OverlayError::Retired);
        }
        Ok(())
    };
    validate()?;
    present()?;
    validate()
}

/// A reservation is NOT a current-operation registry. It only proves at most
/// one native owner exists, including an orphan that has not actually joined.
#[derive(Default)]
struct Registry {
    slot: Mutex<Option<Reservation>>,
    poisoned: AtomicBool,
}
struct Reservation {
    identity: Arc<()>,
    orphan: Option<JoinHandle<()>>,
}
type FinishedOwner = (Arc<()>, JoinHandle<()>);
struct Ticket {
    registry: Arc<Registry>,
    identity: Arc<()>,
    release: bool,
}
impl Registry {
    fn take_finished(&self) -> Result<Option<FinishedOwner>, OverlayError> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        match slot.as_mut() {
            Some(entry) if entry.orphan.as_ref().is_some_and(JoinHandle::is_finished) => {
                Ok(Some((
                    entry.identity.clone(),
                    entry.orphan.take().expect("unique finished owner"),
                )))
            }
            Some(_) => Err(OverlayError::CleanupBusy),
            None => Ok(None),
        }
    }
    fn clear_exact(&self, identity: &Arc<()>) -> bool {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot
            .as_ref()
            .is_some_and(|entry| Arc::ptr_eq(&entry.identity, identity))
        {
            *slot = None;
        }
        slot.is_none() && !self.poisoned.load(Ordering::Acquire)
    }
    fn cleanup_confirmed(&self) -> bool {
        let Ok(finished) = self.take_finished() else {
            return false;
        };
        if let Some((identity, worker)) = finished {
            // Even after taking the handle the slot remains reserved. Never
            // join while holding the slot lock or invoke native callbacks here.
            if worker.join().is_err() {
                self.poisoned.store(true, Ordering::Release);
            }
            return self.clear_exact(&identity);
        }
        !self.poisoned.load(Ordering::Acquire)
    }
    fn reserve(self: &Arc<Self>) -> Result<Ticket, OverlayError> {
        if !self.cleanup_confirmed() {
            return Err(OverlayError::CleanupBusy);
        }
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() || self.poisoned.load(Ordering::Acquire) {
            return Err(OverlayError::CleanupBusy);
        }
        let identity = Arc::new(());
        *slot = Some(Reservation {
            identity: identity.clone(),
            orphan: None,
        });
        Ok(Ticket {
            registry: self.clone(),
            identity,
            release: true,
        })
    }
}
impl Ticket {
    fn quarantine(mut self, worker: JoinHandle<()>) {
        let mut slot = self.registry.slot.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = slot
            .as_mut()
            .filter(|entry| Arc::ptr_eq(&entry.identity, &self.identity))
        else {
            // An impossible ownership violation must not detach a live HWND.
            std::process::abort();
        };
        entry.orphan = Some(worker);
        self.release = false;
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        if self.release {
            self.registry.clear_exact(&self.identity);
        }
    }
}
fn registry() -> &'static Arc<Registry> {
    static REGISTRY: OnceLock<Arc<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Arc::new(Registry::default()))
}

pub struct NativeOverlayOwner {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    ticket: Option<Ticket>,
}
impl NativeOverlayOwner {
    /// Returns after reserving and spawning. No HWND/GDI operation runs on the
    /// caller. A timeout in the caller must stop and retain this owner to join.
    pub fn prepare(
        op: Arc<OverlayOperation>,
        projection: Arc<dyn Fn() -> Option<OverlayProjection> + Send + Sync>,
        lifecycle_ready: Arc<AtomicBool>,
        corner: OverlayCorner,
        anchor: OverlayAnchor,
    ) -> Result<Self, OverlayError> {
        #[cfg(not(windows))]
        {
            let _ = (projection, lifecycle_ready, corner, anchor);
            op.retire();
            Err(OverlayError::Unsupported)
        }
        #[cfg(windows)]
        {
            if !op.is_current() || !lifecycle_ready.load(Ordering::Acquire) {
                op.retire();
                return Err(OverlayError::Retired);
            }
            let ticket = match registry().reserve() {
                Ok(ticket) => ticket,
                Err(error) => {
                    op.retire();
                    return Err(error);
                }
            };
            if op.attached.swap(true, Ordering::AcqRel) {
                op.retire();
                return Err(OverlayError::Retired);
            }
            let shared = Arc::new(Shared {
                op,
                lifecycle_ready,
                armed: AtomicBool::new(false),
                phase: AtomicU8::new(OverlayPhase::Opening as u8),
                failure: AtomicU8::new(0),
            });
            let thread_shared = shared.clone();
            let worker = std::thread::Builder::new()
                .name("lanvox-overlay".into())
                .spawn(move || {
                    let _ = thread_shared.op.wake.set(std::thread::current());
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        native::run(&thread_shared, &projection, corner, anchor)
                    }));
                    match result {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => thread_shared.fail(error),
                        Err(_) => thread_shared.fail(OverlayError::OwnerPanic),
                    }
                    thread_shared.op.retire();
                    let phase = if thread_shared.failure.load(Ordering::Acquire) == 0 {
                        OverlayPhase::Finished
                    } else {
                        OverlayPhase::Failed
                    };
                    thread_shared.phase.store(phase as u8, Ordering::Release);
                })
                .map_err(|_| {
                    shared.fail(OverlayError::Spawn);
                    OverlayError::Spawn
                })?;
            Ok(Self {
                shared,
                worker: Some(worker),
                ticket: Some(ticket),
            })
        }
    }
    /// May be called during Opening. It cannot bypass native initialization or
    /// successful hotkey registration. It never waits on the owner.
    pub fn arm(&self) -> Result<(), OverlayError> {
        if !self.shared.live() {
            self.shared.op.retire();
            return Err(OverlayError::Retired);
        }
        self.shared.armed.store(true, Ordering::Release);
        self.shared.op.wake();
        Ok(())
    }
    pub fn phase(&self) -> OverlayPhase {
        let value = self.shared.phase.load(Ordering::Acquire);
        if !self.shared.live() && value < OverlayPhase::Closing as u8 {
            return OverlayPhase::Closing;
        }
        match value {
            0 => OverlayPhase::Opening,
            1 => OverlayPhase::Ready,
            2 => OverlayPhase::Visible,
            3 => OverlayPhase::Closing,
            4 => OverlayPhase::Finished,
            _ => OverlayPhase::Failed,
        }
    }
    pub fn failure(&self) -> Option<OverlayError> {
        match self.shared.failure.load(Ordering::Acquire) {
            0 => None,
            1 => Some(OverlayError::Unsupported),
            2 => Some(OverlayError::CleanupBusy),
            3 => Some(OverlayError::Retired),
            4 => Some(OverlayError::Spawn),
            5 => Some(OverlayError::NativeInitialization),
            6 => Some(OverlayError::HotkeyConflict),
            7 => Some(OverlayError::ProjectionUnavailable),
            8 => Some(OverlayError::Layout),
            9 => Some(OverlayError::Render),
            10 => Some(OverlayError::OwnerPanic),
            _ => Some(OverlayError::NativeCleanup),
        }
    }
    pub fn request_stop(&self) {
        self.shared.op.retire();
    }
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
    /// True means the unique OS thread actually joined; inspect failure() for
    /// cleanup API failure separately. No false success from a stop flag.
    pub fn join_timeout(&mut self, timeout: Duration) -> bool {
        let started = Instant::now();
        while !self.is_finished() {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return false;
            }
            std::thread::park_timeout(remaining.min(Duration::from_millis(2)));
        }
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                registry().poisoned.store(true, Ordering::Release);
                self.shared.fail(OverlayError::OwnerPanic);
            }
        }
        self.ticket.take();
        true
    }
    pub fn cleanup_confirmed() -> bool {
        registry().cleanup_confirmed()
    }
}
impl Drop for NativeOverlayOwner {
    fn drop(&mut self) {
        self.request_stop();
        // No waiting, helpers or detached handle. Finished handles are also
        // retained: only an actual join may release this reservation.
        if let Some(worker) = self.worker.take() {
            self.ticket
                .take()
                .expect("unique owner ticket")
                .quarantine(worker);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    x: i32,
    y: i32,
    width: usize,
    height: usize,
    dpi: u32,
}
fn scaled(value: i64, dpi: u32) -> Option<i64> {
    value
        .checked_mul(i64::from(dpi))?
        .checked_add(48)
        .map(|v| v / 96)
}
fn layout(work: [i32; 4], dpi: u32, corner: OverlayCorner) -> Option<Layout> {
    if !(96..=768).contains(&dpi) {
        return None;
    }
    // Clamp the complete logical layout, including its font; independently
    // clamping the bitmap would otherwise clip high-DPI rows.
    let dpi = dpi.min(307);
    let [left, top, right, bottom] = work.map(i64::from);
    let width = scaled(300, dpi)?.min(MAX_WIDTH as i64);
    let height = scaled(132, dpi)?.min(MAX_HEIGHT as i64);
    let margin = scaled(16, dpi)?;
    if right.checked_sub(left)? < width.checked_add(margin.checked_mul(2)?)?
        || bottom.checked_sub(top)? < height.checked_add(margin.checked_mul(2)?)?
    {
        return None;
    }
    let x = match corner {
        OverlayCorner::TopLeft | OverlayCorner::BottomLeft => left + margin,
        _ => right - width - margin,
    };
    let y = match corner {
        OverlayCorner::TopLeft | OverlayCorner::TopRight => top + margin,
        _ => bottom - height - margin,
    };
    Some(Layout {
        x: i32::try_from(x).ok()?,
        y: i32::try_from(y).ok()?,
        width: usize::try_from(width).ok()?,
        height: usize::try_from(height).ok()?,
        dpi,
    })
}
/// Integer source-over in premultiplied BGRA; source RGB is straight and its
/// alpha explicit. The output always satisfies B,G,R <= A.
fn over(dst: &mut [u8], rgb: [u8; 3], alpha: u8) {
    let a = u32::from(alpha);
    let inv = 255 - a;
    for (slot, channel) in dst[..3].iter_mut().zip(rgb.into_iter().rev()) {
        *slot = ((u32::from(channel) * a + u32::from(*slot) * inv + 127) / 255) as u8;
    }
    dst[3] = (a + (u32::from(dst[3]) * inv + 127) / 255) as u8;
}
fn rounded_contains(x: usize, y: usize, width: usize, height: usize, radius: usize) -> bool {
    // Pixel centers on a doubled integer grid avoid floating point/overflow.
    let r = radius.min(width / 2).min(height / 2) as i64;
    let x = x as i64 * 2 + 1;
    let y = y as i64 * 2 + 1;
    let w = width as i64 * 2;
    let h = height as i64 * 2;
    let cx = x.clamp(2 * r, w - 2 * r);
    let cy = y.clamp(2 * r, h - 2 * r);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= 4 * r * r
}
fn compose(
    mask: &[u8],
    output: &mut [u8],
    width: usize,
    height: usize,
    dpi: u32,
    activity: OverlayActivity,
) -> Result<(), OverlayError> {
    let bytes = width.checked_mul(height).and_then(|v| v.checked_mul(4));
    if width == 0
        || height == 0
        || width > MAX_WIDTH
        || height > MAX_HEIGHT
        || bytes != Some(mask.len())
        || bytes != Some(output.len())
    {
        return Err(OverlayError::Render);
    }
    let radius = scaled(10, dpi).ok_or(OverlayError::Render)? as usize;
    let stripe = scaled(3, dpi).ok_or(OverlayError::Render)? as usize;
    let accent = match activity {
        OverlayActivity::Unknown => [145, 150, 160],
        OverlayActivity::Muted => [235, 125, 125],
        OverlayActivity::Ready => [130, 185, 235],
        OverlayActivity::Held => [105, 215, 165],
    };
    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) * 4;
            let pixel = &mut output[i..i + 4];
            pixel.fill(0);
            if !rounded_contains(x, y, width, height, radius) {
                continue;
            }
            over(pixel, [22, 25, 33], 220);
            if x < stripe {
                over(pixel, accent, 235);
            }
            let coverage = mask[i].max(mask[i + 1]).max(mask[i + 2]);
            if coverage != 0 {
                over(pixel, [245, 247, 250], coverage);
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::ffi::c_void;
    use windows::core::w;
    use windows::Win32::Foundation::{
        COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{
        GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;

    const CLASS: windows::core::PCWSTR = w!("LanVox.ReadOnlyHud.Stage21");
    const CLOSE_ID: i32 = 1;
    const CLOSE_VK: u32 = 0x4f; // O, never opens/toggles or touches PTT.
    const MESSAGE_BUDGET: usize = 64;

    struct DpiScope(DPI_AWARENESS_CONTEXT);
    impl DpiScope {
        fn enter() -> Result<Self, OverlayError> {
            let previous =
                unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            if previous.0 == 0 {
                Err(OverlayError::NativeInitialization)
            } else {
                Ok(Self(previous))
            }
        }
    }
    impl Drop for DpiScope {
        fn drop(&mut self) {
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
    struct ScreenDc(HDC, Arc<Shared>);
    impl ScreenDc {
        fn acquire(shared: Arc<Shared>) -> Result<Self, OverlayError> {
            let dc = unsafe { GetDC(HWND::default()) };
            if dc.0 == 0 {
                Err(OverlayError::Render)
            } else {
                Ok(Self(dc, shared))
            }
        }
    }
    impl Drop for ScreenDc {
        fn drop(&mut self) {
            unsafe {
                if ReleaseDC(HWND::default(), self.0) == 0 {
                    self.1.cleanup_failed();
                }
            }
        }
    }
    /// All handles, the bits borrow and their selection live on this one owner
    /// thread. The previous selected object is borrowed and never deleted.
    struct Surface {
        shared: Arc<Shared>,
        dc: HDC,
        bitmap: HBITMAP,
        previous: HGDIOBJ,
        bits: *mut u8,
        bytes: usize,
    }
    impl Surface {
        fn new(shared: Arc<Shared>, screen: HDC, layout: Layout) -> Result<Self, OverlayError> {
            let bytes = layout
                .width
                .checked_mul(layout.height)
                .and_then(|n| n.checked_mul(4))
                .filter(|n| *n <= MAX_WIDTH * MAX_HEIGHT * 4)
                .ok_or(OverlayError::Render)?;
            let mut surface = Self {
                shared,
                dc: HDC::default(),
                bitmap: HBITMAP::default(),
                previous: HGDIOBJ::default(),
                bits: std::ptr::null_mut(),
                bytes,
            };
            unsafe {
                surface.dc = CreateCompatibleDC(screen);
                if surface.dc.0 == 0 {
                    return Err(OverlayError::Render);
                }
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: layout.width as i32,
                        biHeight: -(layout.height as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits = std::ptr::null_mut::<c_void>();
                surface.bitmap = CreateDIBSection(
                    screen,
                    &info,
                    DIB_RGB_COLORS,
                    &mut bits,
                    HANDLE::default(),
                    0,
                )
                .map_err(|_| OverlayError::Render)?;
                if surface.bitmap.0 == 0 || bits.is_null() {
                    return Err(OverlayError::Render);
                }
                surface.bits = bits.cast();
                surface.previous = SelectObject(surface.dc, surface.bitmap);
                if !valid_selected(surface.previous) {
                    return Err(OverlayError::Render);
                }
                surface.pixels_mut().fill(0);
            }
            Ok(surface)
        }
        fn pixels(&self) -> &[u8] {
            // Never exposed outside owner, bitmap is alive, GDI flushed first.
            unsafe { std::slice::from_raw_parts(self.bits, self.bytes) }
        }
        fn pixels_mut(&mut self) -> &mut [u8] {
            unsafe { std::slice::from_raw_parts_mut(self.bits, self.bytes) }
        }
    }
    fn valid_selected(value: HGDIOBJ) -> bool {
        value.0 != 0 && value.0 != -1
    }
    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                if valid_selected(self.previous)
                    && !valid_selected(SelectObject(self.dc, self.previous))
                {
                    self.shared.cleanup_failed();
                }
                if self.bitmap.0 != 0 && !DeleteObject(self.bitmap).as_bool() {
                    self.shared.cleanup_failed();
                }
                if self.dc.0 != 0 && !DeleteDC(self.dc).as_bool() {
                    self.shared.cleanup_failed();
                }
            }
        }
    }
    struct Font {
        handle: HFONT,
        shared: Arc<Shared>,
    }
    impl Font {
        fn new(shared: Arc<Shared>, dpi: u32) -> Result<Self, OverlayError> {
            let height = scaled(14, dpi)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or(OverlayError::Render)?;
            let handle = unsafe {
                CreateFontW(
                    -height,
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    u32::from(DEFAULT_CHARSET.0),
                    u32::from(OUT_DEFAULT_PRECIS.0),
                    u32::from(CLIP_DEFAULT_PRECIS.0),
                    u32::from(ANTIALIASED_QUALITY.0),
                    u32::from(DEFAULT_PITCH.0 | FF_DONTCARE.0),
                    w!("Segoe UI"),
                )
            };
            if handle.0 == 0 {
                Err(OverlayError::Render)
            } else {
                Ok(Self { handle, shared })
            }
        }
    }
    impl Drop for Font {
        fn drop(&mut self) {
            if !unsafe { DeleteObject(self.handle) }.as_bool() {
                self.shared.cleanup_failed();
            }
        }
    }
    struct SelectedFont {
        dc: HDC,
        previous: HGDIOBJ,
        shared: Arc<Shared>,
    }
    impl SelectedFont {
        fn new(dc: HDC, font: &Font) -> Result<Self, OverlayError> {
            let previous = unsafe { SelectObject(dc, font.handle) };
            if !valid_selected(previous) {
                return Err(OverlayError::Render);
            }
            Ok(Self {
                dc,
                previous,
                shared: font.shared.clone(),
            })
        }
    }
    impl Drop for SelectedFont {
        fn drop(&mut self) {
            if !valid_selected(unsafe { SelectObject(self.dc, self.previous) }) {
                self.shared.cleanup_failed();
            }
        }
    }
    struct Canvas {
        mask: Surface,
        output: Surface,
        font: Font,
        layout: Layout,
    }
    impl Canvas {
        fn new(shared: Arc<Shared>, layout: Layout) -> Result<Self, OverlayError> {
            let screen = ScreenDc::acquire(shared.clone())?;
            Ok(Self {
                mask: Surface::new(shared.clone(), screen.0, layout)?,
                output: Surface::new(shared.clone(), screen.0, layout)?,
                font: Font::new(shared, layout.dpi)?,
                layout,
            })
        }
        fn paint(&mut self, projection: OverlayProjection) -> Result<(), OverlayError> {
            self.mask.pixels_mut().fill(0);
            {
                let _selection = SelectedFont::new(self.mask.dc, &self.font)?;
                unsafe {
                    if SetBkMode(self.mask.dc, TRANSPARENT) == 0
                        || SetTextColor(self.mask.dc, COLORREF(0x00ffffff)).0 == 0xffffffff
                    {
                        return Err(OverlayError::Render);
                    }
                    let pad = scaled(16, self.layout.dpi).ok_or(OverlayError::Render)? as i32;
                    let row_step = scaled(27, self.layout.dpi).ok_or(OverlayError::Render)? as i32;
                    let row_height =
                        scaled(23, self.layout.dpi).ok_or(OverlayError::Render)? as i32;
                    for (index, mut line) in projection.rows.into_iter().enumerate() {
                        if line.len == 0 {
                            continue;
                        }
                        let mut rect = RECT {
                            left: pad,
                            top: pad + index as i32 * row_step,
                            right: self.layout.width as i32 - pad,
                            bottom: pad + index as i32 * row_step + row_height,
                        };
                        let len = usize::from(line.len);
                        if DrawTextW(
                            self.mask.dc,
                            &mut line.units[..len],
                            &mut rect,
                            DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        ) == 0
                        {
                            return Err(OverlayError::Render);
                        }
                    }
                }
            }
            // GDI may batch writes. Flush before reading mask bytes on CPU.
            if !unsafe { GdiFlush() }.as_bool() {
                return Err(OverlayError::Render);
            }
            compose(
                self.mask.pixels(),
                self.output.pixels_mut(),
                self.layout.width,
                self.layout.height,
                self.layout.dpi,
                projection.activity,
            )
        }
        fn present(&self, hwnd: HWND) -> Result<(), OverlayError> {
            let screen = ScreenDc::acquire(self.output.shared.clone())?;
            let dst = POINT {
                x: self.layout.x,
                y: self.layout.y,
            };
            let size = SIZE {
                cx: self.layout.width as i32,
                cy: self.layout.height as i32,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            unsafe {
                UpdateLayeredWindow(
                    hwnd,
                    screen.0,
                    Some(&dst),
                    Some(&size),
                    self.output.dc,
                    Some(&src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
            }
            .map_err(|_| OverlayError::Render)
        }
    }
    struct WindowContext {
        shared: Arc<Shared>,
    }
    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            window_proc_inner(hwnd, msg, wp, lp)
        })) {
            Ok(value) => value,
            Err(_) => {
                let pointer =
                    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowContext;
                if !pointer.is_null() {
                    unsafe {
                        (*pointer).shared.fail(OverlayError::OwnerPanic);
                    }
                }
                LRESULT(0)
            }
        }
    }
    unsafe fn window_proc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            if msg == WM_NCCREATE {
                let create = &*(lp.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowContext;
            if !pointer.is_null() {
                let shared = &(*pointer).shared;
                match msg {
                    WM_HOTKEY => {
                        let mods = lp.0 as usize & 0xffff;
                        let vk = (lp.0 as usize >> 16) & 0xffff;
                        if wp.0 == CLOSE_ID as usize
                            && vk == CLOSE_VK as usize
                            && mods == (MOD_CONTROL | MOD_ALT | MOD_SHIFT).0 as usize
                        {
                            shared.op.retire();
                        }
                        return LRESULT(0);
                    }
                    // These may be sent synchronously from PeekMessage. Handle
                    // retirement here, never only in the returned MSG switch.
                    WM_CLOSE | WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
                        shared.op.retire();
                        return LRESULT(0);
                    }
                    WM_DESTROY => {
                        shared.op.retire();
                        return LRESULT(0);
                    }
                    WM_ENDSESSION if wp.0 != 0 => {
                        shared.op.retire();
                    }
                    WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
                    WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
                    WM_ERASEBKGND => return LRESULT(1),
                    WM_PAINT => {
                        if !ValidateRect(hwnd, None).as_bool() {
                            shared.fail(OverlayError::Render);
                        }
                        return LRESULT(0);
                    }
                    WM_NCDESTROY => {
                        shared.op.retire();
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    }
                    _ => {}
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
    struct Window {
        hwnd: HWND,
        instance: HINSTANCE,
        class_registered: bool,
        key_registered: bool,
        context: Box<WindowContext>,
    }
    impl Window {
        fn new(shared: Arc<Shared>, layout: Layout) -> Result<Self, OverlayError> {
            let instance = HINSTANCE(
                unsafe { GetModuleHandleW(None) }
                    .map_err(|_| OverlayError::NativeInitialization)?
                    .0,
            );
            let mut window = Self {
                hwnd: HWND::default(),
                instance,
                class_registered: false,
                key_registered: false,
                context: Box::new(WindowContext { shared }),
            };
            unsafe {
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                // Deliberately no CS_OWNDC/CS_CLASSDC on a layered window.
                if RegisterClassW(&class) == 0 {
                    return Err(OverlayError::NativeInitialization);
                }
                window.class_registered = true;
                window.hwnd = CreateWindowExW(
                    WS_EX_LAYERED
                        | WS_EX_TOPMOST
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE
                        | WS_EX_TRANSPARENT,
                    CLASS,
                    w!(""),
                    WS_POPUP,
                    layout.x,
                    layout.y,
                    layout.width as i32,
                    layout.height as i32,
                    HWND::default(),
                    HMENU::default(),
                    instance,
                    Some((&*window.context as *const WindowContext).cast()),
                );
                if window.hwnd.0 == 0 {
                    return Err(OverlayError::NativeInitialization);
                }
                // SetWindowLongPtrW returns the previous value, which may
                // legitimately be zero. Verify the exact pointer installed
                // during WM_NCCREATE before registering a key or showing.
                let expected_context = (&*window.context as *const WindowContext) as isize;
                if GetWindowLongPtrW(window.hwnd, GWLP_USERDATA) != expected_context {
                    // Keep failure cleanup from consulting an untrusted or
                    // absent callback context; Window::drop owns the real Box.
                    SetWindowLongPtrW(window.hwnd, GWLP_USERDATA, 0);
                    return Err(OverlayError::NativeInitialization);
                }
                let required = WS_EX_LAYERED
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT;
                let actual = GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) as u32;
                if actual & required.0 != required.0 {
                    return Err(OverlayError::NativeInitialization);
                }
                RegisterHotKey(
                    window.hwnd,
                    CLOSE_ID,
                    MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                    CLOSE_VK,
                )
                .map_err(|error| {
                    if error.code().0 as u32 == 0x80070581 {
                        OverlayError::HotkeyConflict
                    } else {
                        OverlayError::NativeInitialization
                    }
                })?;
                window.key_registered = true;
            }
            Ok(window)
        }
        fn show(&self, layout: Layout) -> Result<(), OverlayError> {
            if !self.context.shared.live() {
                return Ok(());
            }
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    layout.x,
                    layout.y,
                    layout.width as i32,
                    layout.height as i32,
                    SWP_NOACTIVATE,
                )
                .map_err(|_| OverlayError::Render)?;
                if !self.context.shared.live() {
                    return Ok(());
                }
                // ShowWindow's BOOL is the *previous* visibility, not success.
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                if !self.context.shared.live() {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    return Ok(());
                }
                if !IsWindowVisible(self.hwnd).as_bool() {
                    return Err(OverlayError::Render);
                }
            }
            Ok(())
        }
    }
    impl Drop for Window {
        fn drop(&mut self) {
            self.context.shared.op.retire();
            unsafe {
                if self.hwnd.0 != 0 {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    // Unregister while the exact HWND is still valid.
                    if self.key_registered && UnregisterHotKey(self.hwnd, CLOSE_ID).is_err() {
                        self.context.shared.cleanup_failed();
                    }
                    self.key_registered = false;
                    if DestroyWindow(self.hwnd).is_err() {
                        self.context.shared.cleanup_failed();
                        // Avoid a dangling Box pointer even if native cleanup
                        // failed. The owning thread exits next, never reused.
                        SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                    }
                }
                if self.class_registered && UnregisterClassW(CLASS, self.instance).is_err() {
                    self.context.shared.cleanup_failed();
                }
            }
        }
    }
    fn anchor_work_area(anchor: OverlayAnchor) -> Result<[i32; 4], OverlayError> {
        unsafe {
            let hwnd = HWND(anchor.0);
            if !IsWindow(hwnd).as_bool() {
                return Err(OverlayError::Layout);
            }
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if monitor.0 == 0 || !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err(OverlayError::Layout);
            }
            let rect = info.rcWork;
            Ok([rect.left, rect.top, rect.right, rect.bottom])
        }
    }
    fn initial_layout(
        anchor: OverlayAnchor,
        corner: OverlayCorner,
    ) -> Result<Layout, OverlayError> {
        layout(
            anchor_work_area(anchor)?,
            unsafe { GetDpiForWindow(HWND(anchor.0)) },
            corner,
        )
        .ok_or(OverlayError::Layout)
    }
    pub(super) fn run(
        shared: &Arc<Shared>,
        projection: &Arc<dyn Fn() -> Option<OverlayProjection> + Send + Sync>,
        corner: OverlayCorner,
        anchor: OverlayAnchor,
    ) -> Result<(), OverlayError> {
        if !shared.live() {
            return Ok(());
        }
        let _dpi = DpiScope::enter()?;
        let initial = initial_layout(anchor, corner)?;
        let window = Window::new(shared.clone(), initial)?;
        // GetDpiForWindow depends on the *window's* awareness, not only the
        // calling thread. Anchor DPI is a placement hint; the hidden HUD's own
        // PMv2 DPI is authoritative for its initial canvas/font layout.
        let layout = layout(
            anchor_work_area(anchor)?,
            unsafe { GetDpiForWindow(window.hwnd) },
            corner,
        )
        .ok_or(OverlayError::Layout)?;
        // Declare canvas after window: unwind drops pixel resources before the
        // HWND/context/class, all still on this owner thread.
        let mut canvas = Canvas::new(shared.clone(), layout)?;
        if !shared.live() {
            return Ok(());
        }
        shared
            .phase
            .store(OverlayPhase::Ready as u8, Ordering::Release);
        let mut next_projection = Instant::now();
        let mut previous: Option<OverlayProjection> = None;
        let mut visible = false;
        while shared.live() {
            unsafe {
                let mut message = MSG::default();
                for _ in 0..MESSAGE_BUDGET {
                    if !PeekMessageW(&mut message, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                        break;
                    }
                    if message.message == WM_QUIT {
                        shared.op.retire();
                        break;
                    }
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                if !IsWindow(HWND(anchor.0)).as_bool() {
                    shared.op.retire();
                }
            }
            if !shared.live() {
                break;
            }
            if Instant::now() >= next_projection {
                // Contract: no blocking engine/PTT getter in this callback.
                let snapshot = projection().ok_or(OverlayError::ProjectionUnavailable)?;
                if !shared.live() {
                    break;
                }
                let armed = shared.armed.load(Ordering::Acquire);
                if armed && (!visible || previous != Some(snapshot)) {
                    canvas.paint(snapshot)?;
                    if !shared.live() {
                        break;
                    }
                    present_current(shared, projection, || canvas.present(window.hwnd))?;
                    if !visible {
                        present_current(shared, projection, || window.show(layout))?;
                        visible = true;
                        shared
                            .phase
                            .store(OverlayPhase::Visible as u8, Ordering::Release);
                    }
                    previous = Some(snapshot);
                }
                next_projection = Instant::now() + REPAINT;
            }
            std::thread::park_timeout(
                POLL.min(next_projection.saturating_duration_since(Instant::now())),
            );
        }
        shared.op.retire();
        shared
            .phase
            .store(OverlayPhase::Closing as u8, Ordering::Release);
        Ok(())
    }

    #[cfg(test)]
    mod native_tests {
        use super::*;

        struct OwnedHost {
            hwnd: HWND,
            instance: HINSTANCE,
        }
        impl OwnedHost {
            const CLASS: windows::core::PCWSTR = w!("LanVox.Hud.TestOwnedHost.Stage21");
            fn new() -> Self {
                unsafe {
                    let instance = HINSTANCE(GetModuleHandleW(None).unwrap().0);
                    let class = WNDCLASSW {
                        lpfnWndProc: Some(window_proc),
                        hInstance: instance,
                        lpszClassName: Self::CLASS,
                        ..Default::default()
                    };
                    assert_ne!(RegisterClassW(&class), 0);
                    let host = Self {
                        hwnd: CreateWindowExW(
                            WINDOW_EX_STYLE::default(),
                            Self::CLASS,
                            w!("LanVox task-owned HUD host"),
                            WS_OVERLAPPEDWINDOW,
                            50,
                            50,
                            640,
                            480,
                            HWND::default(),
                            HMENU::default(),
                            instance,
                            None,
                        ),
                        instance,
                    };
                    assert_ne!(host.hwnd.0, 0);
                    host
                }
            }
        }
        impl Drop for OwnedHost {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                    let _ = UnregisterClassW(Self::CLASS, self.instance);
                }
            }
        }

        // Run explicitly and serially: both native HUD
        // smokes intentionally share the one production owner reservation/class/key.
        // No Registry::reserve ticket may be held here: prepare must own that ticket.
        // This proves actual owner-thread initialization/show/stop/join API completion,
        // not physical hotkey delivery, click-through, DWM pixels or game compatibility.
        #[test]
        #[ignore = "explicit Windows actual HUD owner-thread show/stop/join smoke; creates own window"]
        fn owned_window_actual_owner_reaches_visible_and_joins_cleanly() {
            assert!(
                NativeOverlayOwner::cleanup_confirmed(),
                "another HUD owner or unconfirmed native cleanup prevents this explicit smoke"
            );
            let _dpi = DpiScope::enter().unwrap();
            let host = OwnedHost::new(); // Hidden task-owned anchor; never show/focus it.
            let operation = OverlayOperation::new();
            let gate = Arc::new(AtomicBool::new(true));
            let fixed = OverlayProjection {
                rows: [
                    OverlayLine::new("LanVox task-owned owner smoke"),
                    OverlayLine::new("Read-only / 自有测试窗口"),
                    OverlayLine::new("No media or desktop capture"),
                    OverlayLine::new("Ctrl+Alt+Shift+O closes"),
                ],
                activity: OverlayActivity::Unknown,
            };
            let projection: Arc<dyn Fn() -> Option<OverlayProjection> + Send + Sync> =
                Arc::new(move || Some(fixed));
            let mut owner = NativeOverlayOwner::prepare(
                operation.clone(),
                projection,
                gate,
                OverlayCorner::TopRight,
                OverlayAnchor::from_main_window(host.hwnd),
            )
            .expect("prepare reserves and spawns the real native HUD owner");
            let armed = owner.arm();
            let started = Instant::now();
            let mut visible = false;
            while armed.is_ok() && started.elapsed() < Duration::from_secs(3) {
                let phase = owner.phase();
                if phase == OverlayPhase::Visible && operation.is_current() {
                    visible = true;
                    break;
                }
                if owner.failure().is_some()
                    || owner.is_finished()
                    || matches!(
                        phase,
                        OverlayPhase::Closing | OverlayPhase::Finished | OverlayPhase::Failed
                    )
                {
                    break;
                }
                // Keep only this task-owned anchor responsive. No thread-wide pump,
                // external HWND inspection, synthesized input or screen capture.
                unsafe {
                    let mut message = MSG::default();
                    for _ in 0..32 {
                        if !PeekMessageW(&mut message, host.hwnd, 0, 0, PM_REMOVE).as_bool() {
                            break;
                        }
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                std::thread::park_timeout(Duration::from_millis(2));
            }
            let observed_phase = owner.phase();
            let observed_failure = owner.failure();
            // Clean up before reporting a failed Visible/arm assertion. On a real join
            // timeout Drop still quarantines the unique handle; it cannot detach it or
            // permit a replacement owner. Keep the host alive throughout this wait.
            owner.request_stop();
            let joined = owner.join_timeout(Duration::from_secs(2));
            let cleanup_failure = owner.failure();
            let cleanup_confirmed = NativeOverlayOwner::cleanup_confirmed();
            assert!(
                joined && owner.is_finished(),
                "real owner thread must actually join: phase={:?}, failure={cleanup_failure:?}, cleanup={cleanup_confirmed}",
                owner.phase(),
            );
            assert!(
                armed.is_ok() && visible,
                "real HUD must reach Visible within 3s: arm={armed:?}, phase={observed_phase:?}, failure={observed_failure:?}"
            );
            assert!(!operation.is_current());
            assert_eq!(
                cleanup_failure, None,
                "native cleanup must report no API failure"
            );
            assert!(
                cleanup_confirmed,
                "actual join must release the sole native reservation"
            );
        }

        /// Explicitly creates a visible task-owned HUD. Never run by default.
        /// It does not capture a desktop or synthesize keyboard/mouse input.
        /// API/style success is not proof of physical click-through, DWM pixels,
        /// actual hotkey delivery, exclusive-fullscreen or game compatibility.
        #[test]
        #[ignore = "explicit Windows owned-window HUD/ULW/hotkey cleanup smoke; creates a window"]
        fn owned_window_ulw_noactivate_close_message_and_hotkey_cleanup() {
            let _ticket = registry().reserve().unwrap();
            let _dpi = DpiScope::enter().unwrap();
            let host = OwnedHost::new();
            let foreground_before = unsafe { GetForegroundWindow() };
            let shared = Arc::new(Shared {
                op: OverlayOperation::new(),
                lifecycle_ready: Arc::new(AtomicBool::new(true)),
                armed: AtomicBool::new(true),
                phase: AtomicU8::new(OverlayPhase::Opening as u8),
                failure: AtomicU8::new(0),
            });
            let layout =
                initial_layout(OverlayAnchor(host.hwnd.0), OverlayCorner::TopRight).unwrap();
            let window = Window::new(shared.clone(), layout).unwrap();
            let mut canvas = Canvas::new(shared.clone(), layout).unwrap();
            canvas
                .paint(OverlayProjection {
                    rows: [
                        OverlayLine::new("LanVox task-owned HUD"),
                        OverlayLine::new("Read-only / 测试"),
                        OverlayLine::new("No media capture"),
                        OverlayLine::new("Ctrl+Alt+Shift+O closes"),
                    ],
                    activity: OverlayActivity::Unknown,
                })
                .unwrap();
            assert!(canvas
                .mask
                .pixels()
                .chunks_exact(4)
                .any(|pixel| pixel[..3].iter().any(|v| *v > 0)));
            assert!(canvas
                .output
                .pixels()
                .chunks_exact(4)
                .all(|pixel| pixel[..3].iter().all(|v| *v <= pixel[3])));
            canvas.present(window.hwnd).unwrap();
            window.show(layout).unwrap();
            unsafe {
                assert_eq!(
                    GetWindowLongPtrW(window.hwnd, GWLP_USERDATA),
                    (&*window.context as *const WindowContext) as isize,
                );
                let ex = GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) as u32;
                let required = WS_EX_LAYERED
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST;
                assert_eq!(ex & required.0, required.0);
                assert_eq!(GetForegroundWindow(), foreground_before);
                let conflict = RegisterHotKey(
                    host.hwnd,
                    2,
                    MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                    CLOSE_VK,
                );
                if conflict.is_ok() {
                    UnregisterHotKey(host.hwnd, 2).unwrap();
                    panic!("active HUD close combination was not exclusive");
                }
                // Validate exact-close demux using a message, not physical input.
                let bits =
                    ((CLOSE_VK as usize) << 16) | (MOD_ALT | MOD_CONTROL | MOD_SHIFT).0 as usize;
                SendMessageW(window.hwnd, WM_HOTKEY, WPARAM(2), LPARAM(bits as isize));
                assert!(shared.op.is_current());
                SendMessageW(
                    window.hwnd,
                    WM_HOTKEY,
                    WPARAM(CLOSE_ID as usize),
                    LPARAM(bits as isize),
                );
            }
            assert!(!shared.op.is_current());
            let old_hwnd = window.hwnd;
            drop(canvas);
            drop(window);
            unsafe {
                assert!(!IsWindow(old_hwnd).as_bool());
                // The exact combination is available after cleanup, without
                // pressing it. A physical-input acceptance test is separate.
                RegisterHotKey(
                    host.hwnd,
                    CLOSE_ID,
                    MOD_ALT | MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                    CLOSE_VK,
                )
                .unwrap();
                UnregisterHotKey(host.hwnd, CLOSE_ID).unwrap();
            }
            assert_eq!(shared.failure.load(Ordering::Acquire), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn presentation_fixture() -> Arc<Shared> {
        Arc::new(Shared {
            op: OverlayOperation::new(),
            lifecycle_ready: Arc::new(AtomicBool::new(true)),
            armed: AtomicBool::new(true),
            phase: AtomicU8::new(OverlayPhase::Opening as u8),
            failure: AtomicU8::new(0),
        })
    }

    #[test]
    fn queued_projection_retired_before_present_never_calls_native_action() {
        use std::sync::Barrier;
        let shared = presentation_fixture();
        let valid = Arc::new(AtomicBool::new(true));
        let barrier = Arc::new(Barrier::new(2));
        let (queued_tx, queued_rx) = mpsc::channel();
        let action_called = Arc::new(AtomicBool::new(false));
        let worker = {
            let shared = shared.clone();
            let valid = valid.clone();
            let barrier = barrier.clone();
            let action_called = action_called.clone();
            std::thread::spawn(move || {
                let projection: Arc<dyn Fn() -> Option<OverlayProjection> + Send + Sync> =
                    Arc::new(move || {
                        valid.load(Ordering::Acquire).then_some(OverlayProjection {
                            rows: [OverlayLine::default(); OVERLAY_ROWS],
                            activity: OverlayActivity::Unknown,
                        })
                    });
                let _queued_bitmap_source = projection().expect("original binding current");
                queued_tx.send(()).unwrap();
                barrier.wait();
                present_current(&shared, &projection, || {
                    action_called.store(true, Ordering::Release);
                    Ok(())
                })
            })
        };
        queued_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        valid.store(false, Ordering::Release);
        barrier.wait();
        assert_eq!(
            worker.join().unwrap(),
            Err(OverlayError::ProjectionUnavailable)
        );
        assert!(!action_called.load(Ordering::Acquire));
        assert!(!shared.op.is_current());
    }

    #[test]
    fn binding_retired_during_present_closes_before_visible_can_be_committed() {
        let shared = presentation_fixture();
        let valid = Arc::new(AtomicBool::new(true));
        let projection: Arc<dyn Fn() -> Option<OverlayProjection> + Send + Sync> = {
            let valid = valid.clone();
            Arc::new(move || {
                valid.load(Ordering::Acquire).then_some(OverlayProjection {
                    rows: [OverlayLine::default(); OVERLAY_ROWS],
                    activity: OverlayActivity::Unknown,
                })
            })
        };
        let result = present_current(&shared, &projection, || {
            valid.store(false, Ordering::Release);
            Ok(())
        });
        assert_eq!(result, Err(OverlayError::ProjectionUnavailable));
        assert!(!shared.op.is_current());
        assert_eq!(
            shared.phase.load(Ordering::Acquire),
            OverlayPhase::Opening as u8
        );
    }

    #[test]
    fn utf16_limit_never_splits_surrogates_or_uses_unbounded_storage() {
        let exactly = OverlayLine::new(&format!("{}😀tail", "a".repeat(94)));
        assert_eq!(exactly.as_utf16().len(), 96);
        assert_eq!(
            String::from_utf16(exactly.as_utf16()).unwrap(),
            format!("{}😀", "a".repeat(94))
        );
        let stops_before_pair = OverlayLine::new(&format!("{}😀tail", "a".repeat(95)));
        assert_eq!(stops_before_pair.as_utf16().len(), 95);
        assert_eq!(
            String::from_utf16(stops_before_pair.as_utf16()).unwrap(),
            "a".repeat(95)
        );
        assert!(OverlayLine::new("").as_utf16().is_empty());
        assert!(std::mem::size_of::<OverlayProjection>() < 1024);
    }

    #[test]
    fn control_and_bidi_text_cannot_add_rows_or_interpret_gdi_mnemonics() {
        let line = OverlayLine::new("房间\nA\0\t\u{202e}B\u{2066}C\u{200f}&D");
        assert_eq!(
            String::from_utf16(line.as_utf16()).unwrap(),
            "房间 A   B C &D"
        );
        assert!(!line.as_utf16().contains(&0));
        // & is retained as data; the native renderer uses DT_NOPREFIX.
        assert!(line.as_utf16().contains(&(b'&' as u16)));
    }

    #[test]
    fn layout_stays_inside_negative_monitor_work_area_at_each_scale_and_corner() {
        let work = [-3840, -720, -1280, 1440];
        for dpi in [96, 120, 144, 192, 240, 288, 384, 768] {
            for corner in [
                OverlayCorner::TopLeft,
                OverlayCorner::TopRight,
                OverlayCorner::BottomLeft,
                OverlayCorner::BottomRight,
            ] {
                let result = layout(work, dpi, corner).unwrap();
                assert!(result.width <= MAX_WIDTH && result.height <= MAX_HEIGHT);
                assert!(result.x > work[0] && result.y > work[1]);
                assert!(i64::from(result.x) + (result.width as i64) < i64::from(work[2]));
                assert!(i64::from(result.y) + (result.height as i64) < i64::from(work[3]));
                // Four scaled rows still fit after capping the entire layout.
                let bottom = scaled(16 + 3 * 27 + 23, result.dpi).unwrap();
                assert!(bottom <= result.height as i64);
            }
        }
        let tl = layout(work, 96, OverlayCorner::TopLeft).unwrap();
        let br = layout(work, 96, OverlayCorner::BottomRight).unwrap();
        assert_eq!(tl.x, -3824);
        assert_eq!(br.x + br.width as i32, -1296);
        assert_eq!(br.y + br.height as i32, 1424);
    }

    #[test]
    fn invalid_or_too_small_work_area_fails_instead_of_creating_offscreen_window() {
        for work in [
            [0, 0, 300, 132],
            [10, 0, 0, 500],
            [0, 20, 500, 0],
            [0, 0, 0, 0],
        ] {
            assert!(layout(work, 96, OverlayCorner::TopRight).is_none());
        }
        for dpi in [0, 95, 769, u32::MAX] {
            assert!(layout([0, 0, 4096, 2160], dpi, OverlayCorner::TopLeft).is_none());
        }
        let extreme = layout(
            [i32::MIN, i32::MIN, i32::MAX, i32::MAX],
            96,
            OverlayCorner::BottomRight,
        )
        .unwrap();
        assert_eq!(
            i64::from(extreme.x) + extreme.width as i64 + 16,
            i64::from(i32::MAX)
        );
    }

    #[test]
    fn renderer_has_transparent_corners_and_explicit_grayscale_glyph_alpha() {
        let width = 300;
        let height = 132;
        let mut mask = vec![0; width * height * 4];
        let mut output = vec![255; mask.len()];
        let center = (66 * width + 150) * 4;
        mask[center..center + 4].copy_from_slice(&[32, 64, 128, 0]);
        // GDI alpha bytes are not a source of glyph coverage.
        let other = (66 * width + 160) * 4;
        mask[other..other + 4].copy_from_slice(&[0, 0, 0, 255]);
        compose(
            &mask,
            &mut output,
            width,
            height,
            96,
            OverlayActivity::Unknown,
        )
        .unwrap();
        let mut expected = [0; 4];
        over(&mut expected, [22, 25, 33], 220);
        assert_eq!(output[other..other + 4], expected);
        over(&mut expected, [245, 247, 250], 128);
        assert_eq!(output[center..center + 4], expected);
        for i in [0, width - 1, (height - 1) * width, width * height - 1] {
            assert_eq!(&output[i * 4..i * 4 + 4], &[0, 0, 0, 0]);
        }
        assert!(output
            .chunks_exact(4)
            .all(|p| p[..3].iter().all(|c| *c <= p[3])));
    }

    #[test]
    fn every_coverage_and_activity_is_premultiplied_and_dimensions_are_hard_bounded() {
        for activity in [
            OverlayActivity::Unknown,
            OverlayActivity::Muted,
            OverlayActivity::Ready,
            OverlayActivity::Held,
        ] {
            for coverage in 0..=255 {
                let mask = [coverage, coverage, coverage, 255].repeat(32 * 32);
                let mut output = vec![255; mask.len()];
                compose(&mask, &mut output, 32, 32, 96, activity).unwrap();
                assert!(output
                    .chunks_exact(4)
                    .all(|p| p[..3].iter().all(|c| *c <= p[3])));
            }
        }
        assert_eq!(
            compose(
                &[],
                &mut [],
                MAX_WIDTH + 1,
                MAX_HEIGHT,
                96,
                OverlayActivity::Unknown
            ),
            Err(OverlayError::Render)
        );
        assert_eq!(
            compose(&[0; 4], &mut [0; 4], 0, 1, 96, OverlayActivity::Unknown),
            Err(OverlayError::Render)
        );
        assert_eq!(
            compose(
                &[0; 4],
                &mut [0; 4],
                usize::MAX,
                2,
                96,
                OverlayActivity::Unknown
            ),
            Err(OverlayError::Render)
        );
    }

    #[test]
    fn operation_retirement_is_permanent_and_old_close_cannot_retire_successor() {
        let old = OverlayOperation::new();
        old.retire();
        old.retire();
        assert!(!old.is_current());
        let successor = OverlayOperation::new();
        old.retire();
        assert!(successor.is_current());
        let owner = synthetic_owner(old, Arc::new(AtomicBool::new(true)));
        assert_eq!(owner.arm(), Err(OverlayError::Retired));
        assert_eq!(owner.phase(), OverlayPhase::Closing);
    }

    fn synthetic_owner(
        op: Arc<OverlayOperation>,
        lifecycle_ready: Arc<AtomicBool>,
    ) -> NativeOverlayOwner {
        NativeOverlayOwner {
            shared: Arc::new(Shared {
                op,
                lifecycle_ready,
                armed: AtomicBool::new(false),
                phase: AtomicU8::new(OverlayPhase::Opening as u8),
                failure: AtomicU8::new(0),
            }),
            worker: None,
            ticket: None,
        }
    }

    #[test]
    fn lifecycle_false_denies_arm_even_before_main_dispatcher_reaches_operation() {
        let op = OverlayOperation::new();
        let ready = Arc::new(AtomicBool::new(true));
        let owner = synthetic_owner(op.clone(), ready.clone());
        owner.arm().unwrap();
        ready.store(false, Ordering::Release);
        assert_eq!(owner.arm(), Err(OverlayError::Retired));
        assert!(!op.is_current());
        ready.store(true, Ordering::Release);
        assert_eq!(owner.arm(), Err(OverlayError::Retired));
    }

    fn wait_orphan_finished(registry: &Registry) {
        let start = Instant::now();
        loop {
            if registry
                .slot
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|slot| slot.orphan.as_ref().is_some_and(JoinHandle::is_finished))
            {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::yield_now();
        }
    }

    #[test]
    fn cleanup_query_cannot_release_live_ticket_or_detached_in_progress_owner() {
        let registry = Arc::new(Registry::default());
        assert!(registry.cleanup_confirmed());
        let ticket = registry.reserve().unwrap();
        assert!(!registry.cleanup_confirmed());
        assert!(matches!(registry.reserve(), Err(OverlayError::CleanupBusy)));
        let (tx, rx) = mpsc::channel();
        ticket.quarantine(std::thread::spawn(move || {
            rx.recv().unwrap();
        }));
        assert!(!registry.cleanup_confirmed());
        assert!(matches!(registry.reserve(), Err(OverlayError::CleanupBusy)));
        tx.send(()).unwrap();
        wait_orphan_finished(&registry);
        assert!(registry.cleanup_confirmed());
        assert!(registry.reserve().is_ok());
    }

    #[test]
    fn joined_orphan_reap_keeps_reservation_during_join_and_cannot_clear_successor() {
        let registry = Arc::new(Registry::default());
        let exited = Arc::new(AtomicBool::new(false));
        let worker_exited = exited.clone();
        registry
            .reserve()
            .unwrap()
            .quarantine(std::thread::spawn(move || {
                worker_exited.store(true, Ordering::Release);
            }));
        wait_orphan_finished(&registry);
        let (identity, worker) = registry.take_finished().unwrap().unwrap();
        let parallel = registry.clone();
        std::thread::spawn(move || {
            assert!(!parallel.cleanup_confirmed());
            assert!(matches!(parallel.reserve(), Err(OverlayError::CleanupBusy)));
        })
        .join()
        .unwrap();
        worker.join().unwrap();
        assert!(exited.load(Ordering::Acquire));
        assert!(registry.clear_exact(&identity));
        let successor = registry.reserve().unwrap();
        assert!(!registry.clear_exact(&identity));
        assert!(!registry.cleanup_confirmed());
        drop(successor);
        assert!(registry.cleanup_confirmed());
    }

    #[test]
    fn drop_retains_unique_handle_and_join_timeout_means_actual_thread_exit() {
        let registry = Arc::new(Registry::default());
        let ticket = registry.reserve().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut owner = synthetic_owner(OverlayOperation::new(), Arc::new(AtomicBool::new(true)));
        owner.ticket = Some(ticket);
        owner.worker = Some(std::thread::spawn(move || {
            rx.recv().unwrap();
        }));
        owner.request_stop();
        assert!(!owner.join_timeout(Duration::ZERO));
        assert!(!registry.cleanup_confirmed());
        drop(owner);
        assert!(!registry.cleanup_confirmed());
        tx.send(()).unwrap();
        wait_orphan_finished(&registry);
        assert!(registry.cleanup_confirmed());
    }

    #[test]
    fn native_cleanup_failure_blocks_replacement_even_after_slot_is_empty() {
        let registry = Arc::new(Registry::default());
        let ticket = registry.reserve().unwrap();
        registry.poisoned.store(true, Ordering::Release);
        drop(ticket);
        assert!(!registry.cleanup_confirmed());
        assert!(matches!(registry.reserve(), Err(OverlayError::CleanupBusy)));
    }
}
