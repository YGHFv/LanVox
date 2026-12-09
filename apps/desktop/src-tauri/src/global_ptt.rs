//! Native hold-to-talk owner. A hotkey notification is only a press candidate;
//! actual transmission is authorized by the core's short-lived stamped gate.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
#[cfg(any(windows, test))]
use std::time::Instant;

use lanvox_core::LanVoxEngine;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

const CONFIG_TIMEOUT: Duration = Duration::from_millis(500);
#[cfg(any(windows, test))]
const WATCHDOG: Duration = Duration::from_millis(20);
#[cfg(any(windows, test))]
const HOLD_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PttScope {
    Local,
    WindowsGlobal,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PttConfig {
    pub enabled: bool,
    pub scope: PttScope,
    pub key: String,
}

impl PttConfig {
    fn global(&self) -> bool {
        self.enabled && self.scope == PttScope::WindowsGlobal
    }

    fn validate(&self) -> Result<Hotkey, String> {
        Hotkey::parse(&self.key).ok_or_else(|| "unsupported_ptt_key".to_owned())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PttStatusDto {
    pub supported: bool,
    pub enabled: bool,
    pub scope: PttScope,
    pub requested_key: String,
    pub active_key: Option<String>,
    pub registration: &'static str,
    pub hold: &'static str,
    pub reason: Option<&'static str>,
    pub manual_muted: bool,
    pub effective_muted: bool,
    pub revision: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hotkey(#[cfg_attr(not(windows), allow(dead_code))] u32);

impl Hotkey {
    fn parse(value: &str) -> Option<Self> {
        let suffix = value.strip_prefix("Ctrl+Shift+F")?;
        let number: u32 = suffix.parse().ok()?;
        // Canonical finite vocabulary; reject whitespace, zero padding, F12,
        // alternate modifiers and arbitrary virtual-key values.
        ((1..=11).contains(&number) && suffix == number.to_string())
            .then_some(Self(0x70 + number - 1))
    }
}

struct PendingConfig {
    #[cfg(windows)]
    revision: u64,
    #[cfg(windows)]
    config: PttConfig,
    reply: oneshot::Sender<Result<(), &'static str>>,
}

struct State {
    revision: u64,
    cancelled: bool,
    status: PttStatusDto,
    pending: Option<PendingConfig>,
}

struct Shared {
    engine: Arc<LanVoxEngine>,
    state: Mutex<State>,
    closed: AtomicBool,
    owner_started: AtomicBool,
    lifecycle_ready: Arc<AtomicBool>,
    lifecycle_observer: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(windows)]
    owner_running: AtomicBool,
    #[cfg(windows)]
    wake: Mutex<Option<Arc<native::WakeEvent>>>,
}

impl Shared {
    /// This callback must only revoke authority, never grant or restore it.
    /// Clone before calling so no observer/manager lock crosses the callback.
    fn invalidate_lifecycle(&self) {
        let observer = {
            let observer = self
                .lifecycle_observer
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.lifecycle_ready.store(false, Ordering::Release);
            observer.clone()
        };
        if let Some(observer) = observer {
            // Window procedures cannot unwind across the Win32 ABI.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| observer())).is_err() {
                self.closed.store(true, Ordering::Release);
                self.engine.close_ptt();
                self.wake();
            }
        }
    }

    #[cfg(windows)]
    fn update_lifecycle(&self, available: bool) {
        if available {
            // Serialize readiness with invalidation so a stale desktop poll
            // cannot reopen the gate after shutdown has already revoked it.
            let _observer = self
                .lifecycle_observer
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.closed.load(Ordering::Acquire) {
                self.lifecycle_ready.store(true, Ordering::Release);
            }
        } else if self.lifecycle_ready.load(Ordering::Acquire) {
            self.invalidate_lifecycle();
        }
    }

    fn wake(&self) {
        #[cfg(windows)]
        if let Some(event) = self.wake.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            event.signal();
        }
    }

    #[cfg(any(windows, test))]
    fn update(&self, revision: u64, update: impl FnOnce(&mut PttStatusDto)) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.revision == revision && !state.cancelled && !self.closed.load(Ordering::Acquire) {
            update(&mut state.status);
        }
    }

    fn cancel(&self, revision: u64) {
        // The comparison and revocation are atomic in core. An abandoned
        // configure call must never revoke a later, already accepted request.
        if self.engine.cancel_ptt_configuration(revision) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.revision == revision {
                state.cancelled = true;
                state.status.registration = "failed";
                state.status.hold = "blocked";
                state.status.active_key = None;
                state.status.reason = Some("configuration_cancelled");
            }
            drop(state);
            self.wake();
        }
    }
}

struct ConfigurationGuard {
    shared: Arc<Shared>,
    revision: u64,
    completed: bool,
}

impl Drop for ConfigurationGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.shared.cancel(self.revision);
        }
    }
}

/// One manager per application. Creating it does not allocate a window or
/// start a worker; a global configuration or lifecycle observer starts the
/// same owner. Lifecycle monitoring alone never registers a hotkey.
pub struct GlobalPttManager {
    shared: Arc<Shared>,
    owner: Mutex<Option<JoinHandle<()>>>,
    joined: tokio::sync::watch::Sender<Option<bool>>,
}

impl GlobalPttManager {
    pub fn new(engine: Arc<LanVoxEngine>) -> Arc<Self> {
        let status = engine.ptt_status();
        Arc::new(Self {
            shared: Arc::new(Shared {
                engine,
                state: Mutex::new(State {
                    revision: status.revision,
                    cancelled: false,
                    status: PttStatusDto {
                        supported: cfg!(windows),
                        enabled: false,
                        scope: PttScope::Local,
                        requested_key: ["Ctrl", "Shift", "F8"].join("+"),
                        active_key: None,
                        registration: "disabled",
                        hold: "blocked",
                        reason: Some("uninitialized"),
                        manual_muted: status.manual_muted,
                        effective_muted: status.effective_muted,
                        revision: status.revision.to_string(),
                    },
                    pending: None,
                }),
                closed: AtomicBool::new(false),
                owner_started: AtomicBool::new(false),
                lifecycle_ready: Arc::new(AtomicBool::new(false)),
                lifecycle_observer: Mutex::new(None),
                #[cfg(windows)]
                owner_running: AtomicBool::new(false),
                #[cfg(windows)]
                wake: Mutex::new(None),
            }),
            owner: Mutex::new(None),
            joined: tokio::sync::watch::channel(None).0,
        })
    }

    /// Attach once before enabling game capture. Capture must check the returned
    /// gate under its reservation lock: Ok means the owner was spawned, while
    /// true means its HWND/session registration and input desktop are available.
    /// Capture remains closed on initialization failure, owner exit or shutdown.
    /// Use a Weak capture-manager reference in the observer to avoid a cycle.
    pub fn install_lifecycle_observer(
        &self,
        observer: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Arc<AtomicBool>, &'static str> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err("shutdown");
        }
        {
            let mut installed = self
                .shared
                .lifecycle_observer
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if installed.is_some() {
                return Err("lifecycle_observer_already_installed");
            }
            *installed = Some(observer);
        }
        #[cfg(windows)]
        {
            if let Err(reason) = self.ensure_owner() {
                self.shared.invalidate_lifecycle();
                return Err(reason);
            }
            Ok(self.shared.lifecycle_ready.clone())
        }
        #[cfg(not(windows))]
        {
            self.shared.invalidate_lifecycle();
            Err("platform_unsupported")
        }
    }

    pub async fn configure(&self, config: PttConfig) -> Result<PttStatusDto, String> {
        config.validate()?;
        if self.shared.closed.load(Ordering::Acquire) {
            return Err("ptt_closed".to_owned());
        }
        // First close the previous hold, including audio already waiting in
        // internal queues, before asynchronous hotkey work starts.
        let revision = self
            .shared
            .engine
            .configure_ptt(config.enabled, config.scope == PttScope::WindowsGlobal);
        let mut guard = ConfigurationGuard {
            shared: self.shared.clone(),
            revision,
            completed: false,
        };
        let (reply, receiver) = oneshot::channel();
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if revision <= state.revision || self.shared.closed.load(Ordering::Acquire) {
                return Err("ptt_configuration_superseded".to_owned());
            }
            state.revision = revision;
            state.cancelled = false;
            state.status.enabled = config.enabled;
            state.status.scope = config.scope;
            state.status.requested_key.clone_from(&config.key);
            state.status.active_key = None;
            state.status.registration = if config.global() {
                "registering"
            } else {
                "disabled"
            };
            state.status.hold = if config.global() {
                "waiting_release"
            } else {
                "idle"
            };
            state.status.reason = None;
            state.status.revision = revision.to_string();
            if let Some(old) = state.pending.take() {
                let _ = old.reply.send(Err("ptt_configuration_superseded"));
            }
            state.pending = Some(PendingConfig {
                #[cfg(windows)]
                revision,
                #[cfg(windows)]
                config: config.clone(),
                reply,
            });
        }

        #[cfg(not(windows))]
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.revision == revision {
                if config.global() {
                    state.status.registration = "unsupported";
                    state.status.hold = "blocked";
                    state.status.reason = Some("platform_unsupported");
                }
                if let Some(pending) = state.pending.take() {
                    let _ = pending.reply.send(Ok(()));
                }
            }
        }
        #[cfg(windows)]
        {
            if config.global() {
                if let Err(reason) = self.ensure_owner() {
                    self.shared.update(revision, |status| {
                        status.registration = "failed";
                        status.hold = "blocked";
                        status.reason = Some(reason);
                    });
                    let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.revision == revision {
                        if let Some(pending) = state.pending.take() {
                            let _ = pending.reply.send(Ok(()));
                        }
                    }
                }
            } else if !self.shared.owner_running.load(Ordering::Acquire) {
                let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.revision == revision {
                    if let Some(pending) = state.pending.take() {
                        let _ = pending.reply.send(Ok(()));
                    }
                }
            }
            self.shared.wake();
        }
        match tokio::time::timeout(CONFIG_TIMEOUT, receiver).await {
            Ok(Ok(Ok(()))) => {
                guard.completed = true;
                Ok(self.status())
            }
            Ok(Ok(Err(reason))) => Err(reason.to_owned()),
            Ok(Err(_)) => Err("ptt_owner_stopped".to_owned()),
            Err(_) => Err("ptt_configuration_timeout".to_owned()),
        }
    }

    pub fn status(&self) -> PttStatusDto {
        let mut status = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .clone();
        let core = self.shared.engine.ptt_status();
        status.manual_muted = core.manual_muted;
        status.effective_muted = core.effective_muted;
        // Never project a stale owner's boolean as an effective hold. Expiry
        // is checked in core even when the owner has stopped being scheduled.
        if status.hold == "held" && !core.held {
            status.hold = "waiting_release";
            status.reason = Some(if core.voice_ready {
                "hold_expired"
            } else {
                "voice_not_ready"
            });
        }
        if status.revision != core.revision.to_string() {
            status.active_key = None;
            status.registration = "registering";
            status.hold = "blocked";
            status.reason = Some("configuration_pending");
        }
        status
    }

    /// Synchronously revoke transmission; window/registration cleanup happens
    /// on the one owner thread. No UI-thread join or message dispatch occurs.
    pub fn shutdown(&self) {
        self.shared.engine.close_ptt();
        if !self.shared.closed.swap(true, Ordering::AcqRel) {
            self.shared.invalidate_lifecycle();
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.status.hold = "blocked";
            state.status.registration = "disabled";
            state.status.active_key = None;
            state.status.reason = Some("shutdown");
            if let Some(pending) = state.pending.take() {
                let _ = pending.reply.send(Err("ptt_closed"));
            }
            drop(state);
            self.shared.wake();
        }
    }

    pub async fn join(&self) -> bool {
        self.shutdown();
        let mut result = self.joined.subscribe();
        let owner = self.owner.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(owner) = owner {
            let joined = self.joined.clone();
            // Exactly one helper joins the one OS owner. Concurrent/repeated
            // waiters observe the same persistent completion result.
            drop(tokio::task::spawn_blocking(move || {
                let _ = joined.send_replace(Some(owner.join().is_ok()));
            }));
        } else if !self.shared.owner_started.load(Ordering::Acquire) {
            let _ = self.joined.send_replace(Some(true));
        }
        tokio::time::timeout(CONFIG_TIMEOUT, async {
            loop {
                if let Some(value) = *result.borrow_and_update() {
                    return value;
                }
                if result.changed().await.is_err() {
                    return false;
                }
            }
        })
        .await
        .unwrap_or(false)
    }

    #[cfg(windows)]
    fn ensure_owner(&self) -> Result<(), &'static str> {
        let mut owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        if self.shared.closed.load(Ordering::Acquire) {
            return Err("shutdown");
        }
        if self.shared.owner_started.load(Ordering::Acquire) {
            return if self.shared.owner_running.load(Ordering::Acquire) {
                Ok(())
            } else {
                Err("owner_failed")
            };
        }
        let wake = Arc::new(native::WakeEvent::new().map_err(|_| "owner_event_failed")?);
        *self.shared.wake.lock().unwrap_or_else(|e| e.into_inner()) = Some(wake.clone());
        self.shared.owner_started.store(true, Ordering::Release);
        self.shared.owner_running.store(true, Ordering::Release);
        let shared = self.shared.clone();
        match std::thread::Builder::new()
            .name("lanvox-global-ptt".to_owned())
            .spawn(move || native::run(shared, wake))
        {
            Ok(thread) => {
                *owner = Some(thread);
                Ok(())
            }
            Err(_) => {
                self.shared.owner_running.store(false, Ordering::Release);
                let _ = self.joined.send_replace(Some(false));
                Err("owner_thread_failed")
            }
        }
    }
}

impl Drop for GlobalPttManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Key policy is separate from Win32 and core so missed-release, stale-message
/// and suspended-owner boundaries can be exercised deterministically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(windows, test))]
enum Phase {
    WaitingRelease,
    Armed,
    Held,
}

#[derive(Clone, Copy, Default)]
#[cfg(any(windows, test))]
struct KeyState {
    key: bool,
    ctrl: bool,
    shift: bool,
    extra_modifier: bool,
    desktop_ok: bool,
}

#[cfg(any(windows, test))]
impl KeyState {
    fn all_up(self) -> bool {
        !self.key && !self.ctrl && !self.shift && !self.extra_modifier
    }
    fn exact_down(self) -> bool {
        self.key && self.ctrl && self.shift && !self.extra_modifier && self.desktop_ok
    }
}

#[cfg(any(windows, test))]
struct HoldPolicy {
    phase: Phase,
    last_poll: Instant,
    blocked: bool,
}

#[cfg(any(windows, test))]
impl HoldPolicy {
    fn new(now: Instant) -> Self {
        Self {
            phase: Phase::WaitingRelease,
            last_poll: now,
            blocked: false,
        }
    }
    fn reset(&mut self, now: Instant) {
        self.phase = Phase::WaitingRelease;
        self.last_poll = now;
    }
    fn tick(&mut self, keys: KeyState, now: Instant, binding_ready: bool) -> bool {
        let gap = now.checked_duration_since(self.last_poll);
        self.last_poll = now;
        if gap.is_none_or(|gap| gap >= HOLD_TIMEOUT)
            || self.blocked
            || !keys.desktop_ok
            || !binding_ready
        {
            self.phase = Phase::WaitingRelease;
            return false;
        }
        match self.phase {
            Phase::WaitingRelease if keys.all_up() => self.phase = Phase::Armed,
            Phase::Held if !keys.exact_down() => {
                self.phase = Phase::WaitingRelease;
                return false;
            }
            _ => {}
        }
        self.phase == Phase::Held
    }
    fn candidate(&mut self, keys: KeyState) -> bool {
        if self.phase == Phase::Armed && !self.blocked && keys.exact_down() {
            // A rejected core grant also consumes this press. Polling cannot
            // grant later when a voice instance or room appears.
            self.phase = Phase::WaitingRelease;
            true
        } else {
            false
        }
    }
    fn granted(&mut self) {
        self.phase = Phase::Held;
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use lanvox_core::{GlobalPttBinding, GlobalPttHold};
    use std::sync::atomic::{AtomicU32, AtomicU64};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::RemoteDesktop::{
        WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
        DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME,
    };
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, SetEvent};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
        VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;

    const CLASS: PCWSTR = w!("LanVoxGlobalPttOwner");
    const HOTKEY_MODIFIERS: u32 = 0x0006;
    const MESSAGE_BUDGET: usize = 32;

    pub(super) struct WakeEvent(HANDLE);
    // The kernel event is owned once, supports cross-thread SetEvent, and is
    // closed only after both manager and worker release their Arc.
    unsafe impl Send for WakeEvent {}
    unsafe impl Sync for WakeEvent {}
    impl WakeEvent {
        pub(super) fn new() -> windows::core::Result<Self> {
            unsafe { CreateEventW(None, false, false, PCWSTR::null()).map(Self) }
        }
        pub(super) fn signal(&self) {
            unsafe {
                let _ = SetEvent(self.0);
            }
        }
    }
    impl Drop for WakeEvent {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    struct NativeEvents {
        shared: Arc<Shared>,
        flags: AtomicU32,
        changes: AtomicU64,
    }

    impl NativeEvents {
        fn handle(&self, message: u32, value: usize) {
            const SESSION: u32 = 1;
            const POWER: u32 = 2;
            // Broadcast/session notifications can be sent synchronously from
            // PeekMessage and never appear as a returned MSG. The window
            // procedure is therefore the actual revocation boundary.
            self.shared.engine.interrupt_global_ptt();
            match message {
                WM_WTSSESSION_CHANGE => match value {
                    1 | 3 | 5 | 8 | 10 => {
                        self.flags.fetch_and(!SESSION, Ordering::AcqRel);
                    }
                    9 => {} // remote-control changes do not unlock a session
                    _ => {
                        self.flags.fetch_or(SESSION, Ordering::AcqRel);
                    }
                },
                WM_POWERBROADCAST => match value as u32 {
                    PBT_APMSUSPEND | PBT_APMSTANDBY | PBT_APMQUERYSUSPEND | PBT_APMQUERYSTANDBY => {
                        self.flags.fetch_or(POWER, Ordering::AcqRel);
                    }
                    PBT_APMRESUMEAUTOMATIC
                    | PBT_APMRESUMECRITICAL
                    | PBT_APMRESUMESTANDBY
                    | PBT_APMRESUMESUSPEND
                    | PBT_APMQUERYSUSPENDFAILED
                    | PBT_APMQUERYSTANDBYFAILED => {
                        self.flags.fetch_and(!POWER, Ordering::AcqRel);
                    }
                    _ => {}
                },
                _ => return,
            }
            if self.flags.load(Ordering::Acquire) != 0 {
                self.shared.invalidate_lifecycle();
            }
            if self.changes.fetch_add(1, Ordering::AcqRel) == u64::MAX {
                // A wrapped history must not look like no event happened.
                self.shared.closed.store(true, Ordering::Release);
                self.shared.invalidate_lifecycle();
                self.shared.engine.close_ptt();
            }
        }
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            if msg == WM_NCCREATE {
                let create = &*(lp.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            let events = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const NativeEvents;
            if !events.is_null() && matches!(msg, WM_WTSSESSION_CHANGE | WM_POWERBROADCAST) {
                // Resources owns this box through DestroyWindow on this same
                // owner thread; no manager lock is held while dispatching.
                (*events).handle(msg, wp.0);
            }
            if msg == WM_NCDESTROY {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }

    struct Resources {
        hwnd: HWND,
        instance: HINSTANCE,
        registered_class: bool,
        registered_session: bool,
        hotkey_id: Option<i32>,
        events: Box<NativeEvents>,
    }
    impl Resources {
        fn new(shared: Arc<Shared>) -> Result<Self, &'static str> {
            unsafe {
                let instance =
                    HINSTANCE(GetModuleHandleW(None).map_err(|_| "module_unavailable")?.0);
                let mut resources = Self {
                    hwnd: HWND::default(),
                    instance,
                    registered_class: false,
                    registered_session: false,
                    hotkey_id: None,
                    events: Box::new(NativeEvents {
                        shared,
                        flags: AtomicU32::new(0),
                        changes: AtomicU64::new(0),
                    }),
                };
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                if RegisterClassW(&class) == 0 {
                    return Err("window_class_failed");
                }
                resources.registered_class = true;
                resources.hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    CLASS,
                    w!(""),
                    WINDOW_STYLE::default(),
                    0,
                    0,
                    0,
                    0,
                    HWND::default(),
                    HMENU::default(),
                    instance,
                    Some((&*resources.events as *const NativeEvents).cast()),
                );
                if resources.hwnd.0 == 0 {
                    return Err("window_creation_failed");
                }
                WTSRegisterSessionNotification(resources.hwnd, NOTIFY_FOR_THIS_SESSION)
                    .map_err(|_| "session_notification_failed")?;
                resources.registered_session = true;
                Ok(resources)
            }
        }
        fn unregister(&mut self) -> Result<(), &'static str> {
            if let Some(id) = self.hotkey_id.take() {
                unsafe {
                    UnregisterHotKey(self.hwnd, id).map_err(|_| "hotkey_unregister_failed")?;
                }
            }
            // Drain only our hotkey messages before assigning a never-reused ID.
            unsafe {
                let mut message = MSG::default();
                for _ in 0..MESSAGE_BUDGET {
                    if !PeekMessageW(&mut message, self.hwnd, WM_HOTKEY, WM_HOTKEY, PM_REMOVE)
                        .as_bool()
                    {
                        break;
                    }
                }
            }
            Ok(())
        }
        fn register(&mut self, id: i32, key: Hotkey) -> Result<(), &'static str> {
            unsafe {
                RegisterHotKey(self.hwnd, id, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, key.0)
                    .map_err(|error| {
                        if error.code().0 as u32 == 0x80070581 {
                            "hotkey_conflict"
                        } else {
                            "hotkey_registration_failed"
                        }
                    })?;
            }
            self.hotkey_id = Some(id);
            Ok(())
        }
    }
    impl Drop for Resources {
        fn drop(&mut self) {
            let _ = self.unregister();
            unsafe {
                if self.registered_session {
                    let _ = WTSUnRegisterSessionNotification(self.hwnd);
                }
                if self.hwnd.0 != 0 {
                    let _ = DestroyWindow(self.hwnd);
                }
                if self.registered_class {
                    let _ = UnregisterClassW(CLASS, self.instance);
                }
            }
        }
    }

    fn desktop_name(handle: HANDLE) -> Option<Vec<u16>> {
        let mut name = [0u16; 256];
        let mut needed = 0u32;
        unsafe {
            GetUserObjectInformationW(
                handle,
                UOI_NAME,
                Some(name.as_mut_ptr().cast()),
                std::mem::size_of_val(&name) as u32,
                Some(&mut needed),
            )
            .ok()?;
        }
        if needed < 2 || needed as usize > std::mem::size_of_val(&name) {
            return None;
        }
        let end = name.iter().position(|c| *c == 0)?;
        Some(name[..end].to_vec())
    }

    fn same_desktop() -> bool {
        unsafe {
            let Ok(input) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
            else {
                return false;
            };
            let input_name = desktop_name(HANDLE(input.0));
            let own_name = GetThreadDesktop(GetCurrentThreadId())
                .ok()
                .and_then(|desktop| desktop_name(HANDLE(desktop.0)));
            let _ = CloseDesktop(input);
            input_name.is_some() && input_name == own_name
        }
    }

    fn key_state(key: Hotkey) -> KeyState {
        unsafe {
            let down = |vk: i32| GetAsyncKeyState(vk) < 0;
            KeyState {
                key: down(key.0 as i32),
                ctrl: down(VK_CONTROL.0 as i32),
                shift: down(VK_SHIFT.0 as i32),
                extra_modifier: down(VK_MENU.0 as i32)
                    || down(VK_LWIN.0 as i32)
                    || down(VK_RWIN.0 as i32),
                desktop_ok: same_desktop(),
            }
        }
    }

    struct WorkerGuard {
        shared: Arc<Shared>,
        hold: Option<GlobalPttHold>,
    }
    impl WorkerGuard {
        fn release(&mut self) {
            if let Some(hold) = self.hold.take() {
                self.shared.engine.end_global_hold(&hold);
            }
        }
    }
    impl Drop for WorkerGuard {
        fn drop(&mut self) {
            self.shared.invalidate_lifecycle();
            self.release();
            self.shared.owner_running.store(false, Ordering::Release);
            let revision = self
                .shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .revision;
            if !self.shared.closed.load(Ordering::Acquire) {
                self.shared.engine.cancel_ptt_configuration(revision);
                self.shared.update(revision, |status| {
                    status.registration = "failed";
                    status.hold = "blocked";
                    status.active_key = None;
                    status.reason = Some("owner_stopped");
                });
                let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pending) = state.pending.take() {
                    let _ = pending.reply.send(Err("ptt_owner_stopped"));
                }
            }
        }
    }

    pub(super) fn run(shared: Arc<Shared>, wake: Arc<WakeEvent>) {
        let guard = WorkerGuard {
            shared: shared.clone(),
            hold: None,
        };
        let Ok(mut resources) = Resources::new(shared.clone()) else {
            return;
        };
        // Rebind after resources so this hold guard drops first during unwind:
        // revoke audio before any window/unregistration cleanup can block.
        let mut guard = guard;
        let mut revision = 0;
        let mut key = None;
        let mut next_hotkey_id = 1i32;
        let mut binding: Option<GlobalPttBinding> = None;
        let mut policy = HoldPolicy::new(Instant::now());
        let mut armed_message_floor = unsafe { GetTickCount() };
        let mut observed_events = 0;
        loop {
            if shared.closed.load(Ordering::Acquire) {
                break;
            }
            // Independent of PTT configuration: even key=None must observe
            // desktop loss and prevent new process-audio capture reservations.
            shared.update_lifecycle(
                resources.events.flags.load(Ordering::Acquire) == 0 && same_desktop(),
            );
            let pending = shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .take();
            if let Some(pending) = pending {
                guard.release();
                binding = None;
                key = None;
                policy.reset(Instant::now());
                if let Err(reason) = resources.unregister() {
                    let _ = pending.reply.send(Err(reason));
                    break;
                }
                revision = pending.revision;
                if pending.reply.is_closed() || shared.engine.ptt_status().revision != revision {
                    let _ = pending.reply.send(Err("ptt_configuration_superseded"));
                    continue;
                }
                if pending.config.global() {
                    if next_hotkey_id > 0xbfff {
                        shared.update(revision, |status| {
                            status.registration = "failed";
                            status.hold = "blocked";
                            status.reason = Some("hotkey_ids_exhausted");
                        });
                    } else {
                        let id = next_hotkey_id;
                        next_hotkey_id += 1;
                        let desired_key = pending
                            .config
                            .validate()
                            .expect("validated before admission");
                        match resources.register(id, desired_key) {
                            Ok(()) => {
                                key = Some(desired_key);
                                shared.update(revision, |status| {
                                    status.registration = "registered";
                                    status.active_key = Some(pending.config.key.clone());
                                    status.hold = "waiting_release";
                                    status.reason = None;
                                });
                            }
                            Err(reason) => shared.update(revision, |status| {
                                status.registration = if reason == "hotkey_conflict" {
                                    "conflict"
                                } else {
                                    "failed"
                                };
                                status.hold = "blocked";
                                status.reason = Some(reason);
                            }),
                        }
                    }
                } else {
                    shared.update(revision, |status| {
                        status.registration = "disabled";
                        status.hold = "idle";
                        status.reason = None;
                    });
                }
                let _ = pending.reply.send(Ok(()));
            }

            let now = Instant::now();
            let cancelled = {
                let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                state.revision == revision && state.cancelled
            };
            if cancelled && key.is_some() {
                guard.release();
                binding = None;
                key = None;
                policy.reset(now);
                if resources.unregister().is_err() {
                    break;
                }
            }
            let next_binding = shared
                .engine
                .global_ptt_binding()
                .filter(|value| value.revision() == revision);
            if next_binding != binding {
                guard.release();
                binding = next_binding;
                policy.reset(now);
            }
            let keys = key.map(key_state).unwrap_or_default();
            observe_events(
                &resources.events,
                &mut observed_events,
                &mut policy,
                &mut guard,
            );
            let previous_phase = policy.phase;
            let keep = policy.tick(keys, now, binding.is_some());
            if policy.phase == Phase::Armed && (previous_phase != Phase::Armed || keys.all_up()) {
                // MSG.time is the system tick count at event generation. A
                // queued pre-baseline notification cannot stand in for a new
                // physical press. Equal-tick ambiguity fails closed.
                armed_message_floor = unsafe { GetTickCount() };
            }
            if let Some(hold) = guard.hold.as_ref() {
                if !keep
                    || !shared
                        .engine
                        .renew_global_hold(binding.as_ref().expect("held binding"), hold)
                {
                    guard.release();
                    policy.reset(now);
                }
            }

            // Bounded message work: a busy queue cannot starve the key-up,
            // desktop, deadline, configuration or shutdown checks above.
            for _ in 0..MESSAGE_BUDGET {
                let mut message = MSG::default();
                if !unsafe {
                    PeekMessageW(&mut message, HWND::default(), 0, 0, PM_REMOVE).as_bool()
                } {
                    break;
                }
                observe_events(
                    &resources.events,
                    &mut observed_events,
                    &mut policy,
                    &mut guard,
                );
                match message.message {
                    WM_HOTKEY => {
                        if let Some(active_key) =
                            key.filter(|_| resources.hotkey_id == Some(message.wParam.0 as i32))
                        {
                            let value = message.lParam.0 as u32;
                            let matches =
                                value & 0xffff == HOTKEY_MODIFIERS && value >> 16 == active_key.0;
                            let keys = key_state(active_key);
                            let candidate_now = Instant::now();
                            if candidate_now
                                .checked_duration_since(policy.last_poll)
                                .is_none_or(|gap| gap >= HOLD_TIMEOUT)
                            {
                                guard.release();
                                policy.reset(candidate_now);
                            }
                            let since_baseline = message.time.wrapping_sub(armed_message_floor);
                            let fresh = since_baseline > 0 && since_baseline < 0x8000_0000;
                            let uninterrupted = resources.events.changes.load(Ordering::Acquire)
                                == observed_events
                                && resources.events.flags.load(Ordering::Acquire) == 0;
                            if matches && fresh && uninterrupted && policy.candidate(keys) {
                                if let Some(active_binding) = binding.as_ref() {
                                    if let Some(hold) =
                                        shared.engine.try_begin_global_hold(active_binding)
                                    {
                                        guard.hold = Some(hold);
                                        policy.granted();
                                    }
                                }
                            }
                        }
                    }
                    WM_QUIT => {
                        shared.closed.store(true, Ordering::Release);
                        shared.invalidate_lifecycle();
                        shared.engine.close_ptt();
                    }
                    _ => {}
                }
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            observe_events(
                &resources.events,
                &mut observed_events,
                &mut policy,
                &mut guard,
            );
            if key.is_some() {
                shared.update(revision, |status| {
                    status.hold = match policy.phase {
                        Phase::Held => "held",
                        Phase::WaitingRelease => "waiting_release",
                        Phase::Armed => "idle",
                    };
                    status.reason = if policy.blocked {
                        Some("session_blocked")
                    } else if binding.is_none() {
                        Some("voice_not_ready")
                    } else {
                        None
                    };
                });
            }
            unsafe {
                MsgWaitForMultipleObjectsEx(
                    Some(&[wake.0]),
                    WATCHDOG.as_millis() as u32,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
            }
        }
    }

    fn observe_events(
        events: &NativeEvents,
        observed: &mut u64,
        policy: &mut HoldPolicy,
        guard: &mut WorkerGuard,
    ) {
        let current = events.changes.load(Ordering::Acquire);
        if current != *observed {
            guard.release();
            policy.reset(Instant::now());
            *observed = current;
        }
        policy.blocked = events.flags.load(Ordering::Acquire) != 0;
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn lifecycle_notifications_revoke_without_hotkey_or_native_window() {
            let manager = GlobalPttManager::new(Arc::new(LanVoxEngine::default()));
            let revocations = Arc::new(AtomicU64::new(0));
            let count = revocations.clone();
            let ready = manager.shared.lifecycle_ready.clone();
            *manager.shared.lifecycle_observer.lock().unwrap() = Some(Arc::new(move || {
                assert!(!ready.load(Ordering::Acquire));
                count.fetch_add(1, Ordering::AcqRel);
            }));
            let events = NativeEvents {
                shared: manager.shared.clone(),
                flags: AtomicU32::new(0),
                changes: AtomicU64::new(0),
            };
            manager.shared.update_lifecycle(true);
            events.handle(WM_WTSSESSION_CHANGE, 7); // lock
            assert!(!manager.shared.lifecycle_ready.load(Ordering::Acquire));
            assert_eq!(revocations.load(Ordering::Acquire), 1);
            events.handle(WM_POWERBROADCAST, PBT_APMSUSPEND as usize);
            events.handle(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC as usize);
            assert_eq!(events.flags.load(Ordering::Acquire), 1);
            events.handle(WM_WTSSESSION_CHANGE, 8); // unlock
            assert_eq!(events.flags.load(Ordering::Acquire), 0);
            assert!(!manager.shared.lifecycle_ready.load(Ordering::Acquire));
            assert!(!manager.shared.owner_started.load(Ordering::Acquire));
            manager.shared.update_lifecycle(true); // independent desktop check
            manager.shutdown();
            manager.shared.update_lifecycle(true);
            assert!(!manager.shared.lifecycle_ready.load(Ordering::Acquire));
        }

        #[tokio::test]
        #[ignore = "requires an interactive Windows desktop; registers synthetic test shortcut only"]
        async fn native_manager_cancellation_unregisters_and_join_is_shared() {
            let engine = Arc::new(LanVoxEngine::default());
            engine.initialize_ptt_closed();
            let manager = GlobalPttManager::new(engine);
            let request = PttConfig {
                enabled: true,
                scope: PttScope::WindowsGlobal,
                key: ["Ctrl", "Shift", "F11"].join("+"),
            };
            let status = manager.configure(request.clone()).await.unwrap();
            assert_eq!(status.registration, "registered");
            assert!(status.effective_muted, "no voice must remain closed");
            let revision = status.revision.parse().unwrap();
            manager.shared.cancel(revision);
            assert_eq!(manager.status().reason, Some("configuration_cancelled"));
            let deadline = Instant::now() + CONFIG_TIMEOUT;
            loop {
                let recovered = unsafe {
                    RegisterHotKey(
                        HWND::default(),
                        0x4a04,
                        MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                        0x7a,
                    )
                };
                if recovered.is_ok() {
                    unsafe {
                        UnregisterHotKey(HWND::default(), 0x4a04).unwrap();
                    }
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "cancelled registration was retained"
                );
                tokio::time::sleep(WATCHDOG).await;
            }
            let status = manager.configure(request).await.unwrap();
            assert_eq!(status.registration, "registered");
            let (first, second) = tokio::join!(manager.join(), manager.join());
            assert!(first && second);
            assert!(!manager.shared.owner_running.load(Ordering::Acquire));
            assert!(manager.join().await);
            unsafe {
                RegisterHotKey(
                    HWND::default(),
                    0x4a05,
                    MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                    0x7a,
                )
                .unwrap();
                UnregisterHotKey(HWND::default(), 0x4a05).unwrap();
            }
        }

        #[test]
        #[ignore = "requires an interactive Windows desktop; registers synthetic test shortcut only"]
        fn native_hotkey_conflict_and_owner_cleanup() {
            // No SendInput, key injection, audio device, network or system
            // settings. A separate owner thread proves registration ownership.
            let key = Hotkey::parse(&["Ctrl", "Shift", "F11"].join("+")).unwrap();
            let engine = Arc::new(LanVoxEngine::default());
            engine.initialize_ptt_closed();
            let manager = GlobalPttManager::new(engine);
            let mut owner =
                Resources::new(manager.shared.clone()).expect("interactive hidden owner");
            // Exercise sent (not posted) delivery through the actual WndProc.
            // These are messages to our private test HWND, not OS session or
            // power operations; they do not lock, suspend or reconfigure it.
            unsafe {
                SendMessageW(owner.hwnd, WM_WTSSESSION_CHANGE, WPARAM(7), LPARAM(0));
            }
            assert_eq!(owner.events.flags.load(Ordering::Acquire), 1);
            assert_eq!(owner.events.changes.load(Ordering::Acquire), 1);
            unsafe {
                SendMessageW(
                    owner.hwnd,
                    WM_POWERBROADCAST,
                    WPARAM(PBT_APMSUSPEND as usize),
                    LPARAM(0),
                );
                SendMessageW(
                    owner.hwnd,
                    WM_POWERBROADCAST,
                    WPARAM(PBT_APMRESUMEAUTOMATIC as usize),
                    LPARAM(0),
                );
            }
            assert_eq!(
                owner.events.flags.load(Ordering::Acquire),
                1,
                "power resume must not clear session lock"
            );
            unsafe {
                SendMessageW(owner.hwnd, WM_WTSSESSION_CHANGE, WPARAM(8), LPARAM(0));
            }
            assert_eq!(owner.events.flags.load(Ordering::Acquire), 0);
            assert_eq!(owner.events.changes.load(Ordering::Acquire), 4);
            owner
                .register(0x4a01, key)
                .expect("test shortcut must initially be free");
            let contested = std::thread::spawn(move || unsafe {
                RegisterHotKey(
                    HWND::default(),
                    0x4a02,
                    MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                    key.0,
                )
            })
            .join()
            .unwrap();
            assert!(contested.is_err());
            owner.unregister().unwrap();
            let recovered = std::thread::spawn(move || unsafe {
                RegisterHotKey(
                    HWND::default(),
                    0x4a03,
                    MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                    key.0,
                )
                .unwrap();
                UnregisterHotKey(HWND::default(), 0x4a03).unwrap();
            });
            recovered.join().unwrap();
            drop(owner);
            // The class and HWND must also have been freed on the owner thread.
            drop(Resources::new(manager.shared.clone()).unwrap());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn released() -> KeyState {
        KeyState {
            desktop_ok: true,
            ..Default::default()
        }
    }
    fn pressed() -> KeyState {
        KeyState {
            key: true,
            ctrl: true,
            shift: true,
            extra_modifier: false,
            desktop_ok: true,
        }
    }

    #[test]
    fn finite_canonical_key_vocabulary() {
        for index in 1..=11 {
            assert!(Hotkey::parse(&format!("Ctrl+Shift+F{index}")).is_some());
        }
        for value in [
            "F8",
            "Ctrl+Shift+F12",
            "Ctrl+Shift+F0",
            "Ctrl+Shift+F01",
            "ctrl+Shift+F8",
            "Ctrl+Shift+F8 ",
            "Ctrl+Alt+F8",
            "Ctrl+Shift+F+8",
            "Ctrl+Shift+F8\n",
        ] {
            assert!(Hotkey::parse(value).is_none(), "{value:?}");
        }
    }

    #[test]
    fn register_while_held_requires_all_released_and_fresh_candidate() {
        let start = Instant::now();
        let mut policy = HoldPolicy::new(start);
        assert!(!policy.tick(pressed(), start, true));
        assert!(!policy.candidate(pressed()));
        assert!(!policy.tick(released(), start + WATCHDOG, true));
        assert!(policy.candidate(pressed()));
        policy.granted();
        assert!(policy.tick(pressed(), start + WATCHDOG * 2, true));
        let mut modifier_up = pressed();
        modifier_up.ctrl = false;
        assert!(!policy.tick(modifier_up, start + WATCHDOG * 3, true));
        assert!(!policy.candidate(pressed()));
        assert!(!policy.tick(released(), start + WATCHDOG * 4, true));
        assert!(policy.candidate(pressed()));
        policy.granted();
        policy.reset(start + WATCHDOG * 5);
        assert!(!policy.tick(pressed(), start + WATCHDOG * 6, true));
        assert!(!policy.candidate(pressed()));
        policy.tick(released(), start + WATCHDOG * 7, true);
        assert!(policy.candidate(pressed()));
    }

    #[test]
    fn expiry_desktop_session_and_voice_rebind_cannot_poll_the_gate_open() {
        let start = Instant::now();
        for interruption in 0..4 {
            let mut policy = HoldPolicy::new(start);
            policy.tick(released(), start, true);
            assert!(policy.candidate(pressed()));
            policy.granted();
            let mut keys = pressed();
            let now = if interruption == 0 {
                start + HOLD_TIMEOUT
            } else {
                start + WATCHDOG
            };
            if interruption == 1 {
                keys.desktop_ok = false;
            }
            if interruption == 2 {
                policy.blocked = true;
            }
            assert!(!policy.tick(keys, now, interruption != 3));
            policy.blocked = false;
            assert!(!policy.tick(pressed(), now + WATCHDOG, true));
            assert!(!policy.candidate(pressed()));
            policy.tick(released(), now + WATCHDOG * 2, true);
            assert!(policy.candidate(pressed()));
        }
    }

    #[test]
    fn no_binding_or_extra_modifier_consumes_press_without_late_grant() {
        let start = Instant::now();
        let mut policy = HoldPolicy::new(start);
        policy.tick(released(), start, false);
        assert!(!policy.candidate(pressed()));
        policy.tick(pressed(), start + WATCHDOG, true);
        assert!(!policy.candidate(pressed()));
        policy.tick(released(), start + WATCHDOG * 2, true);
        let mut extra = pressed();
        extra.extra_modifier = true;
        assert!(!policy.candidate(extra));
        assert!(policy.candidate(pressed()));
        // Core rejection consumed the event; no retry while held.
        assert!(!policy.candidate(pressed()));
    }

    #[tokio::test]
    async fn local_configuration_is_lazy_and_invalid_input_preserves_authority() {
        let engine = Arc::new(LanVoxEngine::default());
        engine.initialize_ptt_closed();
        let manager = GlobalPttManager::new(engine.clone());
        let revocations = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = revocations.clone();
        *manager.shared.lifecycle_observer.lock().unwrap() = Some(Arc::new(move || {
            count.fetch_add(1, Ordering::AcqRel);
        }));
        assert!(manager.status().effective_muted);
        let key = ["Ctrl", "Shift", "F8"].join("+");
        let status = manager
            .configure(PttConfig {
                enabled: false,
                scope: PttScope::Local,
                key,
            })
            .await
            .unwrap();
        assert_eq!(status.registration, "disabled");
        assert!(!manager.shared.owner_started.load(Ordering::Acquire));
        let revision = engine.ptt_status().revision;
        assert!(manager
            .configure(PttConfig {
                enabled: true,
                scope: PttScope::WindowsGlobal,
                key: "F8".to_owned()
            })
            .await
            .is_err());
        assert_eq!(engine.ptt_status().revision, revision);
        assert_eq!(revocations.load(Ordering::Acquire), 0);
        manager.shutdown();
        assert_eq!(revocations.load(Ordering::Acquire), 1);
        assert!(engine.ptt_status().effective_muted);
        assert!(manager.join().await);
        assert!(manager.join().await);
    }

    #[test]
    fn abandoned_configuration_only_revokes_its_own_revision() {
        let engine = Arc::new(LanVoxEngine::default());
        engine.initialize_ptt_closed();
        let manager = GlobalPttManager::new(engine.clone());
        let old_revision = engine.configure_ptt(true, true);
        let old = ConfigurationGuard {
            shared: manager.shared.clone(),
            revision: old_revision,
            completed: false,
        };
        let current_revision = engine.configure_ptt(false, false);
        drop(old);
        assert_eq!(engine.ptt_status().revision, current_revision);
        assert!(!engine.ptt_status().effective_muted);
        {
            let mut state = manager.shared.state.lock().unwrap();
            state.revision = current_revision;
            state.status.revision = current_revision.to_string();
        }
        let current = ConfigurationGuard {
            shared: manager.shared.clone(),
            revision: current_revision,
            completed: false,
        };
        drop(current);
        assert!(engine.ptt_status().effective_muted);
        assert_eq!(engine.ptt_status().revision, current_revision);
        // A worker projection that was already prepared before cancellation
        // must not erase the durable cancellation signal or restore UI state.
        manager.shared.update(current_revision, |status| {
            status.reason = Some("voice_not_ready");
            status.registration = "registered";
        });
        assert_eq!(manager.status().reason, Some("configuration_cancelled"));
        assert_eq!(manager.status().registration, "failed");
    }
}
