//! One dedicated MTA owns all WGC/D3D resources; consumers see CPU data only.
//! WindowStrict never falls back to a crop of the desktop. BGRA8 readback is SDR.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(windows)]
use crate::capture_gate::CaptureControl;
use crate::capture_gate::{CaptureGate, CapturePoll, CaptureSample, CaptureSize};
#[cfg(any(windows, test))]
use crate::CaptureCloseReason;
use crate::{CaptureSourceDescriptor, FrameCapturer, VideoError};

const HANDSHAKE: Duration = Duration::from_millis(500);
#[cfg(windows)]
const OWNER_TICK: Duration = Duration::from_millis(20);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapturePolicy {
    MonitorCompatible,
    WindowStrict,
}
/// Native snapshot of the exact window pin used by this WGC owner. This is
/// intentionally not serializable or constructible from client-provided IDs.
/// HWND reuse within the same process/thread is outside this identity boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowProcessIdentity {
    hwnd: u64,
    pid: u32,
    tid: u32,
    creation_time: u64,
}
impl WindowProcessIdentity {
    pub fn hwnd(&self) -> u64 {
        self.hwnd
    }
    pub fn process_id(&self) -> u32 {
        self.pid
    }
    pub fn thread_id(&self) -> u32 {
        self.tid
    }
    pub fn creation_time(&self) -> u64 {
        self.creation_time
    }
}
#[derive(Clone, Copy, Debug)]
pub struct WgcCaptureOptions {
    pub max_output: CaptureSize,
    pub max_native_pixels: u64,
}
impl WgcCaptureOptions {
    fn validate(self) -> Result<(), VideoError> {
        self.max_output.validate()?;
        if self.max_native_pixels == 0 || self.max_native_pixels > crate::MAX_FRAME_PIXELS {
            return Err(VideoError::InvalidConfig(
                "WGC native pixel budget must be within 4K",
            ));
        }
        Ok(())
    }
}
#[cfg(any(windows, test))]
fn content_size(
    width: i32,
    height: i32,
    options: WgcCaptureOptions,
) -> Result<Option<CaptureSize>, VideoError> {
    let invalid = || VideoError::CaptureTerminated(CaptureCloseReason::InvalidSize);
    if width < 0 || height < 0 {
        return Err(invalid());
    }
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let size = CaptureSize {
        width: width as u32,
        height: height as u32,
    };
    if size.validate().is_err()
        || u64::from(size.width) * u64::from(size.height) > options.max_native_pixels
    {
        return Err(invalid());
    }
    Ok(Some(size))
}
struct Mailbox {
    latest: Mutex<Option<CaptureSample>>,
    gate: CaptureGate,
    armed: AtomicBool,
    wake: Condvar,
    signal: Mutex<bool>,
    done: (Mutex<Option<bool>>, Condvar),
    prepared: (Mutex<Option<Result<(), String>>>, Condvar),
    window_identity: Option<WindowProcessIdentity>,
}
impl Mailbox {
    fn wake(&self) {
        *self.signal.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake.notify_all();
    }
    #[cfg(windows)]
    fn wait(&self) {
        let signal = self.signal.lock().unwrap_or_else(|e| e.into_inner());
        let (mut signal, _) = self
            .wake
            .wait_timeout_while(signal, OWNER_TICK, |ready| !*ready)
            .unwrap_or_else(|e| e.into_inner());
        *signal = false;
    }
    fn clear(&self) {
        self.latest.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}
#[derive(Clone)]
pub struct WgcCaptureSlot {
    shared: Weak<Mailbox>,
}
impl WgcCaptureSlot {
    pub fn clear(&self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.clear();
        }
    }
}
pub struct WgcCaptureProxy {
    shared: Arc<Mailbox>,
}
impl WgcCaptureProxy {
    pub fn slot_handle(&self) -> WgcCaptureSlot {
        WgcCaptureSlot {
            shared: Arc::downgrade(&self.shared),
        }
    }
}
impl FrameCapturer for WgcCaptureProxy {
    fn capture_frame(&mut self) -> Result<crate::CapturedFrame, VideoError> {
        match self.poll_capture()? {
            CapturePoll::Pending => Err(VideoError::CapturePending),
            CapturePoll::Ready(sample) => Ok(sample.frame),
        }
    }
    fn poll_capture(&mut self) -> Result<CapturePoll, VideoError> {
        if let Some(reason) = self.shared.gate.terminal_reason() {
            self.shared.clear();
            return Err(VideoError::CaptureTerminated(reason));
        }
        let sample = self
            .shared
            .latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        Ok(match sample {
            Some(sample)
                if sample
                    .stamp
                    .as_ref()
                    .is_some_and(|stamp| self.shared.gate.is_current(stamp)) =>
            {
                CapturePoll::Ready(sample)
            }
            _ => CapturePoll::Pending,
        })
    }
}
impl Drop for WgcCaptureProxy {
    fn drop(&mut self) {
        self.shared.gate.cancel();
        self.shared.clear();
        self.shared.wake();
    }
}
// One process reservation survives unjoined Owner drops. Reaping is lazy and
// only joins an already-finished thread; no callback or join holds this mutex.
#[cfg(any(windows, test))]
#[derive(Default)]
struct OwnerRegistry {
    entry: Mutex<Option<OwnerEntry>>,
}
#[cfg(any(windows, test))]
struct OwnerEntry {
    identity: Arc<()>,
    orphan: Option<JoinHandle<()>>,
}
#[cfg(any(windows, test))]
struct OwnerTicket {
    registry: Arc<OwnerRegistry>,
    identity: Arc<()>,
    release_on_drop: bool,
}
#[cfg(any(windows, test))]
impl OwnerRegistry {
    fn reserve(self: &Arc<Self>) -> Result<OwnerTicket, VideoError> {
        let finished = {
            let mut entry = self.entry.lock().unwrap_or_else(|e| e.into_inner());
            match entry.as_mut() {
                Some(owner) if owner.orphan.as_ref().is_some_and(JoinHandle::is_finished) => {
                    Some((owner.identity.clone(), owner.orphan.take().unwrap()))
                }
                Some(_) => {
                    return Err(VideoError::CaptureFailed(
                        "previous WGC owner cleanup is unconfirmed".into(),
                    ))
                }
                None => None,
            }
        };
        if let Some((identity, worker)) = finished {
            if worker.join().is_err() {
                tracing::error!("quarantined WGC owner exited after a panic");
            }
            let mut entry = self.entry.lock().unwrap_or_else(|e| e.into_inner());
            if entry
                .as_ref()
                .is_some_and(|owner| Arc::ptr_eq(&owner.identity, &identity))
            {
                *entry = None;
            }
        }
        let mut entry = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        if entry.is_some() {
            return Err(VideoError::CaptureFailed(
                "another WGC owner is reserved".into(),
            ));
        }
        let identity = Arc::new(());
        *entry = Some(OwnerEntry {
            identity: identity.clone(),
            orphan: None,
        });
        Ok(OwnerTicket {
            registry: self.clone(),
            identity,
            release_on_drop: true,
        })
    }
}
#[cfg(any(windows, test))]
impl OwnerTicket {
    fn quarantine(mut self, worker: JoinHandle<()>) {
        let mut entry = self
            .registry
            .entry
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // This ticket is the sole owner of its reservation until transfer here.
        if let Some(owner) = entry
            .as_mut()
            .filter(|owner| Arc::ptr_eq(&owner.identity, &self.identity))
        {
            owner.orphan = Some(worker);
            self.release_on_drop = false;
        }
    }
}
#[cfg(any(windows, test))]
impl Drop for OwnerTicket {
    fn drop(&mut self) {
        if self.release_on_drop {
            let mut entry = self
                .registry
                .entry
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if entry
                .as_ref()
                .is_some_and(|owner| Arc::ptr_eq(&owner.identity, &self.identity))
            {
                *entry = None;
            }
        }
    }
}
#[cfg(windows)]
fn production_registry() -> &'static Arc<OwnerRegistry> {
    static REGISTRY: std::sync::OnceLock<Arc<OwnerRegistry>> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Arc::new(OwnerRegistry::default()))
}
pub struct WgcCaptureOwner {
    shared: Arc<Mailbox>,
    worker: Option<JoinHandle<()>>,
    #[cfg(any(windows, test))]
    ticket: Option<OwnerTicket>,
}
impl WgcCaptureOwner {
    /// Comes from the owner's original native pin, never a later HWND lookup.
    pub fn window_process_identity(&self) -> Option<WindowProcessIdentity> {
        self.shared.window_identity
    }

    pub fn arm(&self) -> Result<(), VideoError> {
        if !self.shared.gate.has_observer() {
            self.request_stop();
            return Err(VideoError::InvalidConfig(
                "install capture observer before arm",
            ));
        }
        if let Some(reason) = self.shared.gate.terminal_reason() {
            return Err(VideoError::CaptureTerminated(reason));
        }
        let prepared = self
            .shared
            .prepared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (prepared, _) = self
            .shared
            .prepared
            .1
            .wait_timeout_while(prepared, HANDSHAKE, |ready| ready.is_none())
            .unwrap_or_else(|e| e.into_inner());
        let result = match prepared.as_ref() {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => Err(VideoError::CaptureFailed(error.clone())),
            None => Err(VideoError::CaptureFailed(
                "WGC preparation deadline expired; owner cleanup unconfirmed".into(),
            )),
        };
        drop(prepared);
        if let Err(error) = result {
            self.request_stop();
            return Err(error);
        }
        if let Some(reason) = self.shared.gate.terminal_reason() {
            return Err(VideoError::CaptureTerminated(reason));
        }
        self.shared.armed.store(true, Ordering::Release);
        self.shared.wake();
        Ok(())
    }
    /// Actual OS-thread completion, not merely a stop request or a timeout.
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn request_stop(&self) {
        self.shared.gate.cancel();
        self.shared.clear();
        self.shared.wake();
    }
    pub fn join_timeout(&mut self, timeout: Duration) -> bool {
        self.request_stop();
        let started = Instant::now();
        loop {
            if self.is_finished() {
                let result = *self.shared.done.0.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(worker) = self.worker.take() {
                    if worker.join().is_err() || result != Some(true) {
                        tracing::error!("WGC owner exited after a panic; thread cleanup completed");
                    }
                }
                #[cfg(any(windows, test))]
                self.ticket.take();
                return true;
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return false;
            }
            let done = self.shared.done.0.lock().unwrap_or_else(|e| e.into_inner());
            let _ = self
                .shared
                .done
                .1
                .wait_timeout(done, remaining.min(Duration::from_millis(1)))
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}
impl Drop for WgcCaptureOwner {
    fn drop(&mut self) {
        self.request_stop();
        #[cfg(any(windows, test))]
        if let (Some(worker), Some(ticket)) = (self.worker.take(), self.ticket.take()) {
            ticket.quarantine(worker);
        }
    }
}

pub fn prepare_wgc_capture(
    descriptor: &CaptureSourceDescriptor,
    options: WgcCaptureOptions,
) -> Result<(WgcCaptureProxy, CaptureGate, WgcCaptureOwner), VideoError> {
    options.validate()?;
    #[cfg(not(windows))]
    {
        let _ = descriptor;
        Err(VideoError::UnsupportedPlatform)
    }
    #[cfg(windows)]
    {
        let crate::CaptureSource::Window { hwnd, .. } = &descriptor.source else {
            return Err(VideoError::InvalidConfig(
                "WGC strict capture requires a window",
            ));
        };
        let ticket = production_registry().reserve()?;
        let pin = native::WindowPin::read(*hwnd)?;
        let window_identity = pin.identity();
        let (control, gate) = CaptureGate::new();
        let shared = Arc::new(Mailbox {
            latest: Mutex::new(None),
            gate: gate.clone(),
            armed: AtomicBool::new(false),
            wake: Condvar::new(),
            signal: Mutex::new(false),
            done: (Mutex::new(None), Condvar::new()),
            prepared: (Mutex::new(None), Condvar::new()),
            window_identity: Some(window_identity),
        });
        let owner_shared = shared.clone();
        let worker = std::thread::Builder::new()
            .name("lanvox-wgc-owner".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    native::run(&owner_shared, &control, pin, options)
                }));
                if result.is_err() {
                    control.close(CaptureCloseReason::OwnerFailed);
                }
                {
                    let mut ready = owner_shared
                        .prepared
                        .0
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if ready.is_none() {
                        *ready = Some(Err("WGC owner stopped before preparation".into()));
                    }
                    owner_shared.prepared.1.notify_all();
                }
                owner_shared.clear();
                *owner_shared
                    .done
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(result.is_ok());
                owner_shared.done.1.notify_all();
            })
            .map_err(|error| VideoError::CaptureFailed(format!("WGC owner: {error}")))?;
        let owner = WgcCaptureOwner {
            shared: shared.clone(),
            worker: Some(worker),
            ticket: Some(ticket),
        };
        Ok((WgcCaptureProxy { shared }, gate, owner))
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use crate::capture_timing::{qpc_now_100ns, CaptureTimeOrigin, CaptureTimingTracker};
    use crate::CapturedFrame;
    use windows::core::{factory, IInspectable, Interface};
    use windows::Foundation::{EventRegistrationToken, TypedEventHandler};
    use windows::Graphics::Capture::{
        Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
        GraphicsCaptureSession,
    };
    use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
    use windows::Graphics::SizeInt32;
    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HMODULE, HWND};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::{Common::*, IDXGIDevice, DXGI_ERROR_WAS_STILL_DRAWING};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::System::WinRT::Direct3D11::{
        CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
    };
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};

    fn failed(error: impl std::fmt::Display) -> VideoError {
        VideoError::CaptureFailed(format!("WGC: {error}"))
    }
    fn native_failure(error: windows::core::Error) -> VideoError {
        match error.code().0 as u32 {
            0x80070005 => VideoError::CaptureTerminated(CaptureCloseReason::AccessDenied),
            0x887a0005..=0x887a0007 => {
                VideoError::CaptureTerminated(CaptureCloseReason::DeviceLost)
            }
            _ => failed(error),
        }
    }
    struct ProcessHandle(HANDLE);
    // Query-only kernel handles may move between threads; this single wrapper
    // owns final CloseHandle and no COM interface is shared with the consumer.
    unsafe impl Send for ProcessHandle {}
    impl Drop for ProcessHandle {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
    pub(super) struct WindowPin {
        hwnd: isize,
        pid: u32,
        tid: u32,
        created: u64,
        _process: ProcessHandle,
    }
    impl WindowPin {
        pub(super) fn read(value: u64) -> Result<Self, VideoError> {
            let value = isize::try_from(value).map_err(|_| failed("invalid window handle"))?;
            let hwnd = HWND(value);
            unsafe {
                if !IsWindow(hwnd).as_bool() {
                    return Err(failed("window unavailable"));
                }
                let mut pid = 0;
                let tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == 0 || tid == 0 {
                    return Err(failed("window process unavailable"));
                }
                let process = ProcessHandle(
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                        .map_err(native_failure)?,
                );
                let (mut created, mut exited, mut kernel, mut user) = (
                    FILETIME::default(),
                    FILETIME::default(),
                    FILETIME::default(),
                    FILETIME::default(),
                );
                GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user)
                    .map_err(native_failure)?;
                // Join the process creation read with the same current window
                // tuple. Never publish a pin assembled from different HWND owners.
                let mut checked_pid = 0;
                let checked_tid = GetWindowThreadProcessId(hwnd, Some(&mut checked_pid));
                if !IsWindow(hwnd).as_bool() || checked_pid != pid || checked_tid != tid {
                    return Err(failed("window identity changed during pinning"));
                }
                Ok(Self {
                    hwnd: value,
                    pid,
                    tid,
                    created: (u64::from(created.dwHighDateTime) << 32)
                        | u64::from(created.dwLowDateTime),
                    _process: process,
                })
            }
        }
        pub(super) fn identity(&self) -> WindowProcessIdentity {
            WindowProcessIdentity {
                hwnd: self.hwnd as u64,
                pid: self.pid,
                tid: self.tid,
                creation_time: self.created,
            }
        }
        fn validate(&self) -> bool {
            Self::read(self.hwnd as u64).is_ok_and(|next| {
                next.pid == self.pid && next.tid == self.tid && next.created == self.created
            })
        }
    }
    struct Apartment;
    impl Apartment {
        fn new() -> Result<Self, VideoError> {
            unsafe {
                RoInitialize(RO_INIT_MULTITHREADED).map_err(native_failure)?;
            }
            Ok(Self)
        }
    }
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                RoUninitialize();
            }
        }
    }
    struct Device {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        projected: IDirect3DDevice,
    }
    impl Device {
        fn new(warp: bool) -> Result<Self, VideoError> {
            let (mut device, mut context) = (None, None);
            unsafe {
                D3D11CreateDevice(
                    None,
                    if warp {
                        D3D_DRIVER_TYPE_WARP
                    } else {
                        D3D_DRIVER_TYPE_HARDWARE
                    },
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .map_err(native_failure)?;
            }
            let device = device.ok_or_else(|| failed("missing D3D device"))?;
            let context = context.ok_or_else(|| failed("missing D3D context"))?;
            let dxgi: IDXGIDevice = device.cast().map_err(native_failure)?;
            let projected = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
                .map_err(native_failure)?
                .cast()
                .map_err(native_failure)?;
            Ok(Self {
                device,
                context,
                projected,
            })
        }
    }
    struct Resources {
        session: Option<GraphicsCaptureSession>,
        pool: Direct3D11CaptureFramePool,
        item: GraphicsCaptureItem,
        closed: Option<EventRegistrationToken>,
        arrived: Option<EventRegistrationToken>,
        device: Device,
        staging: Option<ID3D11Texture2D>,
        size: CaptureSize,
    }
    impl Drop for Resources {
        fn drop(&mut self) {
            if let Some(token) = self.arrived.take() {
                let _ = self.pool.RemoveFrameArrived(token);
            }
            if let Some(token) = self.closed.take() {
                let _ = self.item.RemoveClosed(token);
            }
            if let Some(session) = self.session.take() {
                let _ = session.Close();
            }
            let _ = self.pool.Close();
        }
    }
    fn native_size(size: SizeInt32, options: WgcCaptureOptions) -> Result<CaptureSize, VideoError> {
        content_size(size.Width, size.Height, options)?.ok_or(VideoError::CaptureTerminated(
            CaptureCloseReason::InvalidSize,
        ))
    }
    fn win_size(size: CaptureSize) -> SizeInt32 {
        SizeInt32 {
            Width: size.width as i32,
            Height: size.height as i32,
        }
    }
    impl Resources {
        fn prepare(
            shared: &Arc<Mailbox>,
            control: &CaptureControl,
            pin: &WindowPin,
            options: WgcCaptureOptions,
        ) -> Result<Self, VideoError> {
            if !GraphicsCaptureSession::IsSupported().map_err(native_failure)? {
                return Err(failed("WGC is unsupported by this system"));
            }
            if !pin.validate() {
                return Err(VideoError::CaptureTerminated(
                    CaptureCloseReason::IdentityChanged,
                ));
            }
            let interop: IGraphicsCaptureItemInterop =
                factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .map_err(native_failure)?;
            let item: GraphicsCaptureItem =
                unsafe { interop.CreateForWindow(HWND(pin.hwnd)) }.map_err(native_failure)?;
            if !pin.validate() {
                return Err(VideoError::CaptureTerminated(
                    CaptureCloseReason::IdentityChanged,
                ));
            }
            let size = native_size(item.Size().map_err(native_failure)?, options)?;
            let device = Device::new(false)?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &device.projected,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                win_size(size),
            )
            .map_err(native_failure)?;
            let mut resources = Self {
                session: None,
                pool,
                item,
                closed: None,
                arrived: None,
                device,
                staging: None,
                size,
            };
            let close_control = control.clone();
            let close_shared = shared.clone();
            resources.closed = Some(
                resources
                    .item
                    .Closed(
                        &TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(
                            move |_, _| {
                                // control.close catches observer panics; no COM calls on callback.
                                close_control.close(CaptureCloseReason::WindowClosed);
                                close_shared.clear();
                                close_shared.wake();
                                Ok(())
                            },
                        ),
                    )
                    .map_err(native_failure)?,
            );
            let arrival = shared.clone();
            resources.arrived = Some(
                resources
                    .pool
                    .FrameArrived(
                        &TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
                            move |_, _| {
                                arrival.wake();
                                Ok(())
                            },
                        ),
                    )
                    .map_err(native_failure)?,
            );
            resources.session = Some(
                resources
                    .pool
                    .CreateCaptureSession(&resources.item)
                    .map_err(native_failure)?,
            );
            Ok(resources)
        }
        fn next_frame(&self) -> Result<Option<Direct3D11CaptureFrame>, VideoError> {
            // The generated 0.54 projection converts a successful null result to
            // Error::empty, losing the distinction from native failure. Preserve
            // the documented optional ABI result and propagate every HRESULT.
            unsafe {
                let mut raw = std::ptr::null_mut();
                (Interface::vtable(&self.pool).TryGetNextFrame)(
                    Interface::as_raw(&self.pool),
                    &mut raw,
                )
                .ok()
                .map_err(native_failure)?;
                Ok(if raw.is_null() {
                    None
                } else {
                    Some(Direct3D11CaptureFrame::from_raw(raw))
                })
            }
        }
    }
    struct CloseBeforeCleanup<'a>(&'a CaptureControl);
    impl Drop for CloseBeforeCleanup<'_> {
        fn drop(&mut self) {
            self.0.close(CaptureCloseReason::OwnerFailed);
        }
    }
    struct Frame(Direct3D11CaptureFrame);
    impl Drop for Frame {
        fn drop(&mut self) {
            let _ = self.0.Close();
        }
    }
    struct Mapped<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
    impl Drop for Mapped<'_> {
        fn drop(&mut self) {
            unsafe {
                self.0.Unmap(self.1, 0);
            }
        }
    }
    impl Resources {
        fn readback(
            &mut self,
            frame: &Direct3D11CaptureFrame,
            options: WgcCaptureOptions,
            timestamp_us: u64,
            stamp: &crate::CaptureStamp,
        ) -> Result<Option<CapturedFrame>, VideoError> {
            if !stamp.is_current() {
                return Ok(None);
            }
            let surface = frame.Surface().map_err(native_failure)?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(native_failure)?;
            let texture: ID3D11Texture2D =
                unsafe { access.GetInterface() }.map_err(native_failure)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe {
                texture.GetDesc(&mut desc);
            }
            if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
                || desc.SampleDesc.Count != 1
                || desc.Width < self.size.width
                || desc.Height < self.size.height
            {
                return Err(failed("unsupported WGC texture layout"));
            }
            native_size(
                SizeInt32 {
                    Width: i32::try_from(desc.Width).map_err(|_| {
                        VideoError::CaptureTerminated(CaptureCloseReason::InvalidSize)
                    })?,
                    Height: i32::try_from(desc.Height).map_err(|_| {
                        VideoError::CaptureTerminated(CaptureCloseReason::InvalidSize)
                    })?,
                },
                options,
            )?;
            if self.staging.is_none() {
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.MiscFlags = 0;
                let mut staging = None;
                unsafe {
                    self.device
                        .device
                        .CreateTexture2D(&desc, None, Some(&mut staging))
                }
                .map_err(native_failure)?;
                self.staging = staging;
            }
            let staging = self
                .staging
                .as_ref()
                .ok_or_else(|| failed("missing staging texture"))?;
            let mut staging_desc = D3D11_TEXTURE2D_DESC::default();
            unsafe {
                staging.GetDesc(&mut staging_desc);
            }
            if staging_desc.Width != desc.Width || staging_desc.Height != desc.Height {
                return Err(failed(
                    "texture dimensions changed without epoch retirement",
                ));
            }
            unsafe {
                self.device.context.CopyResource(staging, &texture);
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            let mut ready = false;
            for _ in 0..20 {
                if !stamp.is_current() {
                    return Ok(None);
                }
                match unsafe {
                    self.device.context.Map(
                        staging,
                        0,
                        D3D11_MAP_READ,
                        D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                        Some(&mut mapped),
                    )
                } {
                    Ok(()) => {
                        ready = true;
                        break;
                    }
                    Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                        std::thread::park_timeout(Duration::from_millis(1));
                    }
                    Err(error) => return Err(native_failure(error)),
                }
            }
            if !ready {
                return Ok(None);
            }
            let _mapped = Mapped(&self.device.context, staging);
            let length = (mapped.RowPitch as usize)
                .checked_mul(desc.Height as usize)
                .ok_or_else(|| failed("row pitch overflow"))?;
            if mapped.pData.is_null()
                || mapped.RowPitch < desc.Width.saturating_mul(4)
                || length > 128 * 1024 * 1024
            {
                return Err(failed("invalid mapped texture layout"));
            }
            // Successful Map owns this checked span until _mapped unmaps it.
            let pixels = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), length) };
            let (width, height) = crate::frame_capture::fit_dimensions(
                self.size.width,
                self.size.height,
                options.max_output.width,
                options.max_output.height,
            )?;
            let mut rgba = vec![0; crate::frame_capture::rgba_len(width, height)?];
            for y in 0..height {
                let source_y = u64::from(y) * u64::from(self.size.height) / u64::from(height);
                for x in 0..width {
                    let source_x = u64::from(x) * u64::from(self.size.width) / u64::from(width);
                    let source =
                        source_y as usize * mapped.RowPitch as usize + source_x as usize * 4;
                    let target = (y as usize * width as usize + x as usize) * 4;
                    rgba[target..target + 4].copy_from_slice(&[
                        pixels[source + 2],
                        pixels[source + 1],
                        pixels[source],
                        255,
                    ]);
                }
            }
            CapturedFrame::new(width, height, timestamp_us, rgba).map(Some)
        }
    }
    fn run_inner(
        shared: &Arc<Mailbox>,
        control: &CaptureControl,
        pin: WindowPin,
        options: WgcCaptureOptions,
    ) -> Result<(), VideoError> {
        let _apartment = Apartment::new()?;
        let mut resources = Resources::prepare(shared, control, &pin, options)?;
        // Drops before resources even on unwind: revoke before COM cleanup.
        let _close_before_cleanup = CloseBeforeCleanup(control);
        let outcome = (|| {
            *shared.prepared.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(()));
            shared.prepared.1.notify_all();
            while !shared.armed.load(Ordering::Acquire) {
                if shared.gate.terminal_reason().is_some() {
                    return Ok(());
                }
                shared.wait();
            }
            if shared.gate.terminal_reason().is_some() {
                return Ok(());
            }
            if !pin.validate() {
                return Err(VideoError::CaptureTerminated(
                    CaptureCloseReason::IdentityChanged,
                ));
            }
            resources
                .session
                .as_ref()
                .ok_or_else(|| failed("missing capture session"))?
                .StartCapture()
                .map_err(native_failure)?;
            let started = Instant::now();
            let mut timing = CaptureTimingTracker::default();
            let mut timing_epoch = None;
            while shared.gate.terminal_reason().is_none() {
                if !pin.validate() {
                    return Err(VideoError::CaptureTerminated(
                        CaptureCloseReason::IdentityChanged,
                    ));
                }
                // Acquire identity BEFORE acquiring a frame. Initial/resize probe
                // frames have no stamp and are discarded, never relabeled later.
                let stamp = control.sample_stamp();
                let Some(acquired) = resources.next_frame()? else {
                    shared.wait();
                    continue;
                };
                let acquired_qpc_100ns = qpc_now_100ns();
                let frame = Frame(acquired);
                // SystemRelativeTime is already QPC expressed in 100ns units,
                // not raw performance-counter ticks. Observation failure must
                // never interrupt an otherwise valid capture.
                let source_qpc_100ns = frame
                    .0
                    .SystemRelativeTime()
                    .ok()
                    .and_then(|time| u64::try_from(time.Duration).ok());
                let content = frame.0.ContentSize().map_err(native_failure)?;
                let Some(size) = content_size(content.Width, content.Height, options)? else {
                    control.begin_resize();
                    shared.clear();
                    drop(frame);
                    shared.wait();
                    continue;
                };
                if size != resources.size {
                    // Observer revokes old publication synchronously before any
                    // pool/resource change. Never retain a borrowed frame in Recreate.
                    control.begin_resize();
                    shared.clear();
                    drop(frame);
                    resources.staging = None;
                    resources
                        .pool
                        .Recreate(
                            &resources.device.projected,
                            DirectXPixelFormat::B8G8R8A8UIntNormalized,
                            2,
                            win_size(size),
                        )
                        .map_err(native_failure)?;
                    resources.size = size;
                    continue;
                }
                let Some(stamp) = stamp else {
                    drop(frame);
                    control.finish_resize(size)?;
                    continue;
                };
                if !shared.gate.is_current(&stamp) {
                    continue;
                }
                let timestamp_us = started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
                let sampled = resources.readback(&frame.0, options, timestamp_us, &stamp)?;
                let ready_qpc_100ns = qpc_now_100ns();
                drop(frame);
                if !shared.gate.is_current(&stamp) {
                    continue;
                }
                if let Some(frame) = sampled {
                    if timing_epoch.as_ref() != Some(&stamp) {
                        timing.reset();
                        timing_epoch = Some(stamp.clone());
                    }
                    let observed = timing.observe(
                        CaptureTimeOrigin::WgcCompositor,
                        source_qpc_100ns,
                        acquired_qpc_100ns,
                        ready_qpc_100ns,
                    );
                    let mut latest = shared.latest.lock().unwrap_or_else(|e| e.into_inner());
                    if shared.gate.is_current(&stamp) {
                        *latest = Some(CaptureSample {
                            frame,
                            stamp: Some(stamp),
                            timing: Some(observed),
                        });
                    }
                }
                shared.wait();
            }
            Ok(())
        })();
        if let Err(error) = &outcome {
            let reason = match error {
                VideoError::CaptureTerminated(reason) => *reason,
                _ => CaptureCloseReason::OwnerFailed,
            };
            control.close(reason);
        }
        outcome
    }
    pub(super) fn run(
        shared: &Arc<Mailbox>,
        control: &CaptureControl,
        pin: WindowPin,
        options: WgcCaptureOptions,
    ) {
        if let Err(error) = run_inner(shared, control, pin, options) {
            let reason = match &error {
                VideoError::CaptureTerminated(reason) => *reason,
                _ => CaptureCloseReason::OwnerFailed,
            };
            control.close(reason);
            shared.clear();
            let mut ready = shared.prepared.0.lock().unwrap_or_else(|e| e.into_inner());
            if ready.is_none() {
                *ready = Some(Err(error.to_string()));
            }
            shared.prepared.1.notify_all();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn native_hresult_preserves_finite_terminal_classification() {
            for (code, reason) in [
                (0x80070005u32, CaptureCloseReason::AccessDenied),
                (0x887a0005, CaptureCloseReason::DeviceLost),
                (0x887a0006, CaptureCloseReason::DeviceLost),
                (0x887a0007, CaptureCloseReason::DeviceLost),
            ] {
                let error = windows::core::Error::from_hresult(windows::core::HRESULT(code as i32));
                assert!(
                    matches!(native_failure(error), VideoError::CaptureTerminated(actual) if actual == reason)
                );
            }
        }
        #[test]
        #[ignore = "explicit Windows WARP/WinRT resource smoke; no screen capture or StartCapture"]
        fn warp_texture_bridge_and_pool_lifecycle_without_capture() {
            let _apartment = Apartment::new().unwrap();
            let _supported = GraphicsCaptureSession::IsSupported().unwrap();
            let _: IGraphicsCaptureItemInterop =
                factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().unwrap();
            let device = Device::new(true).unwrap();
            let pixels: [u8; 16] = [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255];
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 2,
                Height: 2,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let initial = D3D11_SUBRESOURCE_DATA {
                pSysMem: pixels.as_ptr().cast(),
                SysMemPitch: 8,
                SysMemSlicePitch: 16,
            };
            let mut texture = None;
            unsafe {
                device
                    .device
                    .CreateTexture2D(&desc, Some(&initial), Some(&mut texture))
            }
            .unwrap();
            let texture = texture.unwrap();
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                device
                    .context
                    .Map(&texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            }
            .unwrap();
            let guard = Mapped(&device.context, &texture);
            assert!(mapped.RowPitch >= 8 && !mapped.pData.is_null());
            unsafe {
                assert_eq!(
                    std::slice::from_raw_parts(mapped.pData.cast::<u8>(), 8),
                    &pixels[..8]
                );
            }
            drop(guard);
            // Round-trip an owned GPU surface through the actual WinRT bridge.
            let gpu_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_DEFAULT,
                CPUAccessFlags: 0,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..desc
            };
            let mut gpu = None;
            unsafe {
                device
                    .device
                    .CreateTexture2D(&gpu_desc, Some(&initial), Some(&mut gpu))
            }
            .unwrap();
            let gpu = gpu.unwrap();
            let dxgi_surface: windows::Win32::Graphics::Dxgi::IDXGISurface = gpu.cast().unwrap();
            let projected: windows::Graphics::DirectX::Direct3D11::IDirect3DSurface = unsafe {
                windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11SurfaceFromDXGISurface(
                    &dxgi_surface,
                )
            }
            .unwrap()
            .cast()
            .unwrap();
            let access: IDirect3DDxgiInterfaceAccess = projected.cast().unwrap();
            let roundtrip: ID3D11Texture2D = unsafe { access.GetInterface() }.unwrap();
            unsafe {
                device.context.CopyResource(&texture, &roundtrip);
            }
            unsafe {
                device
                    .context
                    .Map(&texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            }
            .unwrap();
            let guard = Mapped(&device.context, &texture);
            for row in 0..2usize {
                unsafe {
                    assert_eq!(
                        std::slice::from_raw_parts(
                            mapped
                                .pData
                                .cast::<u8>()
                                .add(row * mapped.RowPitch as usize),
                            8
                        ),
                        &pixels[row * 8..row * 8 + 8]
                    );
                }
            }
            drop(guard);
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &device.projected,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                SizeInt32 {
                    Width: 2,
                    Height: 2,
                },
            )
            .unwrap();
            pool.Recreate(
                &device.projected,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                SizeInt32 {
                    Width: 4,
                    Height: 4,
                },
            )
            .unwrap();
            pool.Close().unwrap();
        }
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use crate::capture_gate::CaptureControl;
    fn mailbox() -> (CaptureControl, Arc<Mailbox>) {
        let (control, gate) = CaptureGate::new();
        let shared = Arc::new(Mailbox {
            latest: Mutex::new(None),
            gate,
            armed: AtomicBool::new(false),
            wake: Condvar::new(),
            signal: Mutex::new(false),
            done: (Mutex::new(None), Condvar::new()),
            prepared: (Mutex::new(Some(Ok(()))), Condvar::new()),
            window_identity: None,
        });
        (control, shared)
    }
    #[test]
    fn content_size_only_zero_is_pending_and_invalid_dimensions_are_terminal() {
        let options = WgcCaptureOptions {
            max_output: CaptureSize {
                width: 2,
                height: 2,
            },
            max_native_pixels: 16,
        };
        for (width, height) in [(0, 1), (1, 0), (0, 0)] {
            assert!(content_size(width, height, options).unwrap().is_none());
        }
        for (width, height) in [(-1, 1), (0, -1), (-1, 0), (5, 4), (i32::MAX, 1)] {
            assert!(matches!(
                content_size(width, height, options),
                Err(VideoError::CaptureTerminated(
                    CaptureCloseReason::InvalidSize
                ))
            ));
        }
        assert_eq!(
            content_size(4, 4, options).unwrap(),
            Some(CaptureSize {
                width: 4,
                height: 4
            })
        );
    }
    #[test]
    fn proxy_moves_latest_once_and_rejects_retired_samples() {
        let (control, shared) = mailbox();
        control
            .finish_resize(CaptureSize {
                width: 1,
                height: 1,
            })
            .unwrap();
        let stamp = control.sample_stamp().unwrap();
        let mut proxy = WgcCaptureProxy {
            shared: shared.clone(),
        };
        let slot = proxy.slot_handle();
        let sample = || CaptureSample {
            frame: crate::CapturedFrame::new(1, 1, 7, vec![1, 2, 3, 255]).unwrap(),
            stamp: Some(stamp.clone()),
            timing: Some(crate::capture_timing::CaptureTiming {
                origin: crate::capture_timing::CaptureTimeOrigin::WgcCompositor,
                quality: crate::capture_timing::CaptureTimeQuality::Native,
                source_qpc_100ns: Some(100),
                acquired_qpc_100ns: Some(110),
                ready_qpc_100ns: Some(120),
            }),
        };
        *shared.latest.lock().unwrap() = Some(sample());
        let CapturePoll::Ready(observed) = proxy.poll_capture().unwrap() else {
            panic!("latest sample must be available");
        };
        assert_eq!(observed.frame.timestamp_us, 7);
        assert_eq!(observed.stamp.as_ref(), Some(&stamp));
        assert_eq!(observed.timing, sample().timing);
        assert!(matches!(
            proxy.poll_capture().unwrap(),
            CapturePoll::Pending
        ));
        *shared.latest.lock().unwrap() = Some(sample());
        control.begin_resize();
        assert!(matches!(
            proxy.poll_capture().unwrap(),
            CapturePoll::Pending
        ));
        *shared.latest.lock().unwrap() = Some(sample());
        slot.clear();
        assert!(shared.latest.lock().unwrap().is_none());
        shared.gate.cancel();
        assert!(matches!(
            proxy.poll_capture(),
            Err(VideoError::CaptureTerminated(CaptureCloseReason::Cancelled))
        ));
        drop(proxy);
        drop(shared);
        slot.clear(); // weak slot handle cannot retain the whole capture lifetime
    }
    #[test]
    fn arm_requires_observer_and_timeout_does_not_lose_actual_owner() {
        let (_, shared) = mailbox();
        let owner = WgcCaptureOwner {
            shared,
            worker: None,
            ticket: None,
        };
        assert!(owner.arm().is_err());
        assert!(owner.shared.gate.terminal_reason().is_some());

        let (_, shared) = mailbox();
        shared.gate.install_observer(Arc::new(|_| {})).unwrap();
        let worker_shared = shared.clone();
        let (release, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            wait.recv().unwrap();
            *worker_shared.done.0.lock().unwrap() = Some(false); // panic-equivalent result
            worker_shared.done.1.notify_all();
        });
        let mut owner = WgcCaptureOwner {
            shared,
            worker: Some(worker),
            ticket: None,
        };
        owner.arm().unwrap();
        assert!(!owner.join_timeout(Duration::ZERO));
        assert!(owner.worker.is_some());
        release.send(()).unwrap();
        assert!(owner.join_timeout(Duration::from_secs(1)));
        assert!(owner.is_finished());
        assert!(owner.join_timeout(Duration::ZERO));
    }
    #[test]
    fn dropped_owner_is_quarantined_until_actual_thread_exit_and_reap() {
        // A private registry prevents synthetic workers from occupying the native slot.
        let registry = Arc::new(OwnerRegistry::default());
        let ticket = registry.reserve().unwrap();
        let (_, shared) = mailbox();
        let (release, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || wait.recv().unwrap());
        let owner = WgcCaptureOwner {
            shared,
            worker: Some(worker),
            ticket: Some(ticket),
        };
        assert!(registry.reserve().is_err());
        drop(owner);
        assert!(registry
            .entry
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .orphan
            .is_some());
        assert!(registry.reserve().is_err());
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let ticket = loop {
            match registry.reserve() {
                Ok(ticket) => break ticket,
                Err(_) if Instant::now() < deadline => std::thread::yield_now(),
                Err(error) => panic!("quarantined worker did not exit: {error}"),
            }
        };
        assert!(registry.reserve().is_err());
        drop(ticket);
        assert!(registry.reserve().is_ok());

        let (_, shared) = mailbox();
        *shared.done.0.lock().unwrap() = Some(true);
        let mut owner = WgcCaptureOwner {
            shared,
            worker: Some(std::thread::spawn(|| {})),
            ticket: Some(registry.reserve().unwrap()),
        };
        assert!(registry.reserve().is_err());
        assert!(owner.join_timeout(Duration::from_secs(1)));
        assert!(registry.reserve().is_ok());
    }
}
