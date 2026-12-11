//! X11 parent leases for a future ScreenCast integration. No portal is invoked.
//!
//! GTK/GDK references live exclusively in the GTK thread's registry. The Send
//! handle retains the original Tauri window dispatcher, never a window label.
//! Wayland is deliberately unavailable until export/unexport is qualified.
#![allow(dead_code)]

use super::linux_capture_authority::{self as authority, AuthorityGuard};
use gtk::prelude::*;
use lanvox_video::CaptureAuthority;
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

const OWNER_LIMIT: usize = 32;
const MAIN_THREAD_TIMEOUT: Duration = Duration::from_secs(5);
static NEXT_OPERATION: AtomicU64 = AtomicU64::new(1);
static OUTSTANDING: AtomicUsize = AtomicUsize::new(0);

struct OperationPermit;

impl Drop for OperationPermit {
    fn drop(&mut self) {
        OUTSTANDING.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ParentError {
    Cancelled,
    TimedOut,
    Unavailable,
    UnsupportedBackend,
    SurfaceInvalidated,
    Busy,
    DispatchRejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReleaseOutcome {
    /// Our observers and references were released on the GTK owner thread.
    Released,
    /// The original native surface was already destroyed or replaced.
    WindowGone,
    /// UI dispatch/release was not acknowledged. This is not successful cleanup.
    Unconfirmed,
}

/// Opaque and intentionally not Debug: native parent identifiers are not logs.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct ParentIdentifier {
    operation: u64,
    // A fresh acquisition epoch, never inferred from a recyclable XID/pointer.
    surface_generation: u64,
    value: String,
}

impl ParentIdentifier {
    pub fn as_str(&self) -> &str {
        &self.value
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Queued,
    Owned,
    Released,
}

struct State {
    phase: Phase,
    revoked: bool,
    error: Option<ParentError>,
    parent: Option<ParentIdentifier>,
    release: Option<ReleaseOutcome>,
    release_dispatched: bool,
}

struct Control {
    authority: Option<CaptureAuthority>,
    state: Mutex<State>,
    changed: watch::Sender<()>,
    // Retained by an accepted acquisition closure or GTK registry even if the
    // caller disappears. A stalled UI cannot accumulate unlimited operations.
    _permit: OperationPermit,
}

impl Control {
    fn new() -> Result<Arc<Self>, ParentError> {
        Self::new_with_authority(None)
    }

    fn new_with_authority(authority: Option<CaptureAuthority>) -> Result<Arc<Self>, ParentError> {
        OUTSTANDING
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < OWNER_LIMIT).then_some(count + 1)
            })
            .map_err(|_| ParentError::Busy)?;
        Ok(Arc::new(Self {
            authority,
            state: Mutex::new(State {
                phase: Phase::Queued,
                revoked: false,
                error: None,
                parent: None,
                release: None,
                release_dispatched: false,
            }),
            changed: watch::channel(()).0,
            _permit: OperationPermit,
        }))
    }

    fn revoke(&self, reason: ParentError) {
        authority::invalidate(&self.authority);
        {
            let mut state = self.state.lock().unwrap();
            state.revoked = true;
            state.error.get_or_insert(reason);
            state.parent = None;
        }
        self.changed.send_replace(());
    }

    fn revoked(&self) -> bool {
        !authority::current(&self.authority) || self.state.lock().unwrap().revoked
    }

    fn install(&self, parent: ParentIdentifier) -> bool {
        let accepted = {
            let mut state = self.state.lock().unwrap();
            debug_assert_eq!(state.phase, Phase::Queued);
            state.phase = Phase::Owned;
            if state.revoked || !authority::current(&self.authority) {
                false
            } else {
                state.parent = Some(parent);
                true
            }
        };
        self.changed.send_replace(());
        accepted
    }

    fn finish_empty(&self, error: ParentError) {
        self.revoke(error);
        self.finish_release(ReleaseOutcome::Released);
    }

    fn finish_release(&self, outcome: ReleaseOutcome) {
        authority::invalidate(&self.authority);
        debug_assert_ne!(outcome, ReleaseOutcome::Unconfirmed);
        {
            let mut state = self.state.lock().unwrap();
            state.phase = Phase::Released;
            state.revoked = true;
            state.parent = None;
            state.release = Some(outcome);
        }
        self.changed.send_replace(());
    }

    fn claim_dispatch(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.phase == Phase::Released || state.release_dispatched {
            return false;
        }
        state.release_dispatched = true;
        true
    }

    fn rejected_dispatch(&self) {
        // No closure was accepted: a later explicit stop/Drop may try again.
        self.state.lock().unwrap().release_dispatched = false;
    }

    fn parent(&self) -> Result<Option<ParentIdentifier>, ParentError> {
        let state = self.state.lock().unwrap();
        if state.revoked || !authority::current(&self.authority) {
            return Err(state.error.unwrap_or(ParentError::Cancelled));
        }
        Ok(state.parent.clone())
    }

    fn current(&self, parent: &ParentIdentifier) -> bool {
        let state = self.state.lock().unwrap();
        authority::current(&self.authority)
            && !state.revoked
            && state.parent.as_ref() == Some(parent)
    }
}

/// The production registry also supplies the pure ownership test seam. Entries
/// are removed by exact monotonic operation, never by a label or reusable XID.
struct OwnerTable<K, V> {
    entries: HashMap<u64, (K, V)>,
}

impl<K: PartialEq, V> OwnerTable<K, V> {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn insert(&mut self, id: u64, key: K, value: V) -> Result<(), (K, V)> {
        if self.entries.len() >= OWNER_LIMIT
            || self.entries.contains_key(&id)
            || self.entries.values().any(|(owned, _)| *owned == key)
        {
            return Err((key, value));
        }
        self.entries.insert(id, (key, value));
        Ok(())
    }

    fn remove(&mut self, id: u64) -> Option<(K, V)> {
        self.entries.remove(&id)
    }
}

struct NativeEntry {
    window: gtk::ApplicationWindow,
    control: Arc<Control>,
    observers: Vec<gtk::glib::SignalHandlerId>,
    cleanup_idle: Option<gtk::glib::SourceId>,
}

thread_local! {
    static OWNERS: RefCell<OwnerTable<gtk::gdk::Window, NativeEntry>> =
        RefCell::new(OwnerTable::new());
}

enum ParentCommand {
    Acquire { id: u64, control: Arc<Control> },
    Release { id: u64 },
}

// The production dispatcher captures the exact original Tauri window. Neither
// this capability nor commands carry GTK objects across threads. The constructor
// accepting it remains private, so product callers cannot substitute a window.
type ParentDispatcher = Arc<dyn Fn(ParentCommand) -> Result<(), ParentError> + Send + Sync>;

/// Retain this lease through the portal session's entire cleanup. A copied
/// identifier is valid only while `is_current` succeeds for this same lease.
pub(super) struct ParentLease {
    dispatch: ParentDispatcher,
    id: u64,
    control: Arc<Control>,
}

/// Observation capability for one exact acquisition. It cannot release GTK
/// resources or extend the validity of a revoked parent. Retains the bounded
/// operation permit until all observers are dropped, but no native GTK objects.
#[derive(Clone)]
pub(super) struct ParentAuthorization {
    control: Arc<Control>,
    parent: ParentIdentifier,
}

impl ParentAuthorization {
    fn new(control: Arc<Control>, parent: ParentIdentifier) -> Option<Self> {
        control.current(&parent).then_some(Self { control, parent })
    }

    pub fn is_current(&self) -> bool {
        self.control.current(&self.parent)
    }

    // Cause observation only: common revocation must not invent a parent error.
    pub fn original_failure(&self) -> Option<ParentError> {
        let state = self.control.state.lock().unwrap();
        (state.revoked || state.parent.as_ref() != Some(&self.parent))
            .then_some(state.error.unwrap_or(ParentError::SurfaceInvalidated))
    }

    // The composite owner waits on the original lifecycle, not the shared token.
    // A portal revocation must never wake this branch as a fake parent failure.
    pub async fn original_invalidated(&self) {
        let mut changes = self.control.changed.subscribe();
        while self.original_failure().is_none() {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    /// Observation only: dropping this future or capability does not revoke
    /// the owning ParentLease. Subscribe before checking authoritative state.
    pub async fn invalidated(&self) {
        let mut changes = self.control.changed.subscribe();
        while self.is_current() {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }
}

struct AcquisitionWait<'a, F: Fn()> {
    control: &'a Control,
    release: F,
    completed: bool,
}

impl<F: Fn()> AcquisitionWait<'_, F> {
    fn complete(
        mut self,
        result: Result<ParentIdentifier, ParentError>,
    ) -> Result<ParentIdentifier, ParentError> {
        if let Err(error) = result {
            self.control.revoke(error);
            (self.release)();
        }
        self.completed = true;
        result
    }
}

impl<F: Fn()> Drop for AcquisitionWait<'_, F> {
    fn drop(&mut self) {
        if !self.completed {
            self.control.revoke(ParentError::Cancelled);
            (self.release)();
        }
    }
}

fn await_parent_owned<'a>(
    control: &'a Control,
    release: impl Fn() + 'a,
    timeout: Duration,
) -> impl Future<Output = Result<ParentIdentifier, ParentError>> + 'a {
    // Construct before returning: even an unpolled future owns cancellation.
    let wait = AcquisitionWait {
        control,
        release,
        completed: false,
    };
    async move {
        let mut changes = control.changed.subscribe();
        let result = tokio::time::timeout(timeout, async {
            loop {
                if let Some(parent) = control.parent()? {
                    return Ok(parent);
                }
                changes
                    .changed()
                    .await
                    .map_err(|_| ParentError::Unavailable)?;
            }
        })
        .await
        .unwrap_or(Err(ParentError::TimedOut));
        // Consume the whole guard; field capture would drop it before polling.
        wait.complete(result)
    }
}

impl ParentLease {
    pub fn begin(original: tauri::WebviewWindow) -> Result<Self, ParentError> {
        Self::begin_with_authority(original, None)
    }

    pub fn begin_with_authority(
        original: tauri::WebviewWindow,
        authority: Option<CaptureAuthority>,
    ) -> Result<Self, ParentError> {
        let dispatch: ParentDispatcher = Arc::new(move |command| {
            let owner_window = original.clone();
            original
                .run_on_main_thread(move || match command {
                    ParentCommand::Acquire { id, control } => {
                        acquire_native(owner_window, id, control);
                    }
                    ParentCommand::Release { id } => release_native(id),
                })
                .map_err(|_| ParentError::DispatchRejected)
        });
        Self::begin_dispatched_with_authority(dispatch, authority)
    }
}

impl ParentLease {
    fn begin_dispatched(dispatch: ParentDispatcher) -> Result<Self, ParentError> {
        Self::begin_dispatched_with_authority(dispatch, None)
    }

    fn begin_dispatched_with_authority(
        dispatch: ParentDispatcher,
        authority: Option<CaptureAuthority>,
    ) -> Result<Self, ParentError> {
        let guard = AuthorityGuard::new(authority.clone());
        if !authority::current(&authority) {
            return Err(ParentError::Cancelled);
        }
        let id = NEXT_OPERATION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| ParentError::Unavailable)?;
        let control = Control::new_with_authority(authority)?;
        // No state lock or TLS borrow across dispatch: the production window
        // dispatcher may execute inline. Admission occurs before dispatch.
        dispatch(ParentCommand::Acquire {
            id,
            control: control.clone(),
        })?;
        guard.disarm();
        Ok(Self {
            dispatch,
            id,
            control,
        })
    }

    pub fn authority(&self) -> Option<CaptureAuthority> {
        self.control.authority.clone()
    }

    pub fn await_parent(&self) -> impl Future<Output = Result<ParentIdentifier, ParentError>> + '_ {
        await_parent_owned(
            &self.control,
            || {
                self.dispatch_release();
            },
            MAIN_THREAD_TIMEOUT,
        )
    }

    pub fn is_current(&self, parent: &ParentIdentifier) -> bool {
        parent.operation == self.id && self.control.current(parent)
    }

    pub fn authorization(&self, parent: &ParentIdentifier) -> Option<ParentAuthorization> {
        if parent.operation != self.id {
            return None;
        }
        ParentAuthorization::new(self.control.clone(), parent.clone())
    }

    pub fn revoke(&self) {
        self.control.revoke(ParentError::Cancelled);
        self.dispatch_release();
    }

    fn dispatch_release(&self) -> bool {
        if !self.control.claim_dispatch() {
            return true;
        }
        let id = self.id;
        if (self.dispatch)(ParentCommand::Release { id }).is_err() {
            self.control.rejected_dispatch();
            return false;
        }
        true
    }

    pub async fn stop_and_wait(self) -> ReleaseOutcome {
        self.control.revoke(ParentError::Cancelled);
        if !self.dispatch_release() {
            return ReleaseOutcome::Unconfirmed;
        }
        let mut changes = self.control.changed.subscribe();
        tokio::time::timeout(MAIN_THREAD_TIMEOUT, async {
            loop {
                if let Some(outcome) = self.control.state.lock().unwrap().release {
                    return outcome;
                }
                if changes.changed().await.is_err() {
                    return ReleaseOutcome::Unconfirmed;
                }
            }
        })
        .await
        .unwrap_or(ReleaseOutcome::Unconfirmed)
    }
}

impl Drop for ParentLease {
    fn drop(&mut self) {
        self.revoke();
    }
}

fn x11_identifier(id: u64, xid: std::ffi::c_ulong) -> Result<ParentIdentifier, ParentError> {
    if xid == 0 {
        return Err(ParentError::Unavailable);
    }
    Ok(ParentIdentifier {
        operation: id,
        surface_generation: id,
        value: format!("x11:{xid:x}"),
    })
}

fn same_native(window: &gtk::ApplicationWindow, surface: &gtk::gdk::Window) -> bool {
    window.is_realized() && !surface.is_destroyed() && window.window().as_ref() == Some(surface)
}

fn acquire_native(original: tauri::WebviewWindow, id: u64, control: Arc<Control>) {
    if !gtk::is_initialized_main_thread() {
        control.finish_empty(ParentError::Unavailable);
        return;
    }
    if control.revoked() {
        control.finish_empty(ParentError::Cancelled);
        return;
    }
    let Ok(window) = original.gtk_window() else {
        control.finish_empty(ParentError::Unavailable);
        return;
    };
    acquire_native_window(window, id, control);
}

fn acquire_native_window(window: gtk::ApplicationWindow, id: u64, control: Arc<Control>) {
    // This seam is shared by the original Tauri getter above and the explicit
    // private-Xvfb test. All actual GTK acquisition/release remains production.
    if !gtk::is_initialized_main_thread() {
        control.finish_empty(ParentError::Unavailable);
        return;
    }
    if control.revoked() {
        drop(window);
        control.finish_empty(ParentError::Cancelled);
        return;
    }
    let Some(surface) = window.window() else {
        drop(window);
        control.finish_empty(ParentError::Unavailable);
        return;
    };
    if !window.is_mapped() || !same_native(&window, &surface) {
        drop(surface);
        drop(window);
        control.finish_empty(ParentError::Unavailable);
        return;
    }
    let Ok(x11) = surface.clone().downcast::<gdkx11::X11Window>() else {
        drop(surface);
        drop(window);
        control.finish_empty(ParentError::UnsupportedBackend);
        return;
    };
    let parent = x11_identifier(id, x11.xid());
    drop(x11);
    let Ok(parent) = parent else {
        drop(surface);
        drop(window);
        control.finish_empty(ParentError::Unavailable);
        return;
    };
    let mut observers = Vec::new();
    for install in [0, 1, 2] {
        let state = control.clone();
        let invalidated = move |_: &gtk::ApplicationWindow| {
            // Immediate revocation precedes deferred removal of our observers.
            state.revoke(ParentError::SurfaceInvalidated);
            defer_release(id);
        };
        observers.push(match install {
            0 => window.connect_destroy(invalidated),
            1 => window.connect_unrealize(invalidated),
            _ => window.connect_unmap(invalidated),
        });
    }
    let entry = NativeEntry {
        window,
        control: control.clone(),
        observers,
        cleanup_idle: None,
    };
    // Connect lifecycle observers before publishing; getters below do not run a
    // nested event loop. No registry borrow crosses GTK calls or notification.
    if !entry.window.is_mapped() || !same_native(&entry.window, &surface) {
        control.revoke(ParentError::SurfaceInvalidated);
        release_detached(surface, entry);
        return;
    }
    let inserted = OWNERS.with(|owners| owners.borrow_mut().insert(id, surface, entry));
    if let Err((surface, mut entry)) = inserted {
        disconnect_observers(&entry.window, &mut entry.observers);
        drop(surface);
        drop(entry);
        control.finish_empty(ParentError::Busy);
        return;
    }
    if !control.install(parent) {
        release_native(id);
    }
}

fn defer_release(id: u64) {
    let needed = OWNERS.with(|owners| {
        owners
            .borrow()
            .entries
            .get(&id)
            .is_some_and(|(_, entry)| entry.cleanup_idle.is_none())
    });
    if !needed {
        return;
    }
    // Do not disconnect a lifecycle observer while executing its callback.
    let idle = gtk::glib::idle_add_local_once(move || {
        OWNERS.with(|owners| {
            if let Some((_, entry)) = owners.borrow_mut().entries.get_mut(&id) {
                let _ = entry.cleanup_idle.take();
            }
        });
        release_native(id);
    });
    OWNERS.with(|owners| {
        if let Some((_, entry)) = owners.borrow_mut().entries.get_mut(&id) {
            entry.cleanup_idle = Some(idle);
        }
    });
}

fn release_detached(surface: gtk::gdk::Window, mut entry: NativeEntry) {
    let outcome = if same_native(&entry.window, &surface) {
        ReleaseOutcome::Released
    } else {
        entry.control.revoke(ParentError::SurfaceInvalidated);
        ReleaseOutcome::WindowGone
    };
    if let Some(idle) = entry.cleanup_idle.take() {
        idle.remove();
    }
    disconnect_observers(&entry.window, &mut entry.observers);
    let control = entry.control.clone();
    drop(surface);
    drop(entry);
    control.finish_release(outcome);
}

fn disconnect_observers(
    window: &gtk::ApplicationWindow,
    observers: &mut Vec<gtk::glib::SignalHandlerId>,
) {
    use gtk::glib::translate::ToGlibPtr;
    for observer in observers.drain(..) {
        // GtkWidget destruction can already dispose its signal handlers. The
        // original typed object remains owned on its GTK thread; check the exact
        // original handler before disconnecting instead of warning on a stale ID.
        let connected = unsafe {
            gtk::glib::gobject_ffi::g_signal_handler_is_connected(
                window.upcast_ref::<gtk::glib::Object>().to_glib_none().0,
                observer.as_raw(),
            ) != 0
        };
        if connected {
            window.disconnect(observer);
        }
    }
}

fn release_native(id: u64) {
    if !gtk::is_initialized_main_thread() {
        return; // Keep registry quarantine; never pretend arbitrary-thread release.
    }
    let entry = OWNERS.with(|owners| owners.borrow_mut().remove(id));
    if let Some((surface, entry)) = entry {
        release_detached(surface, entry);
    }
    // An absent entry can still have an acquisition closure queued. Only that
    // closure may acknowledge zero-resource cancellation once it actually runs.
}

/// Call during controlled shutdown while the GTK event loop can still run.
/// Process exit alone is not an acknowledged in-process lease release.
pub(super) fn release_all_on_main_thread() -> Result<(), ParentError> {
    if !gtk::is_initialized_main_thread() {
        return Err(ParentError::Unavailable);
    }
    let entries = OWNERS.with(|owners| {
        std::mem::take(&mut owners.borrow_mut().entries)
            .into_values()
            .collect::<Vec<_>>()
    });
    for (surface, entry) in entries {
        entry.control.revoke(ParentError::Cancelled);
        release_detached(surface, entry);
    }
    Ok(())
}

// Test-only adapter: GTK objects never enter the Send dispatcher or owner task.
// Both commands execute the same native helpers used by the Tauri closure.
#[cfg(test)]
pub(super) mod combined_fixture {
    use super::*;
    use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};

    pub(crate) struct TestParentOwner {
        _application: gtk::Application,
        window: gtk::ApplicationWindow,
        receiver: Receiver<ParentCommand>,
        id: u64,
        expected: String,
        releases: usize,
    }

    impl TestParentOwner {
        pub(crate) fn assert_confinement() {
            // No GTK initialization or anonymous application registration here.
            // Wry qualification owns its own application on the original bus.
            tests::assert_private_x11_fixture();
        }

        pub(crate) fn application() -> gtk::Application {
            // Validate owned bus, Xvfb, paths, env and process identities before
            // any GTK initialization or connection to native services.
            Self::assert_confinement();
            gtk::init().expect("Private combined GTK initialization");
            assert!(gtk::is_initialized_main_thread());
            assert!(gtk::gdk::Display::default()
                .unwrap()
                .downcast::<gdkx11::X11Display>()
                .is_ok());
            let application = gtk::Application::new(None, gtk::gio::ApplicationFlags::NON_UNIQUE);
            application
                .register(None::<&gtk::gio::Cancellable>)
                .unwrap();
            assert!(application.is_registered());
            application
        }

        pub(crate) fn begin(application: &gtk::Application) -> (Self, ParentLease) {
            Self::begin_with_authority(application, None)
        }

        pub(crate) fn begin_with_authority(
            application: &gtk::Application,
            authority: Option<CaptureAuthority>,
        ) -> (Self, ParentLease) {
            tests::assert_private_x11_fixture();
            assert!(gtk::is_initialized_main_thread());
            assert!(gtk::gdk::Display::default()
                .unwrap()
                .downcast::<gdkx11::X11Display>()
                .is_ok());
            assert!(application.is_registered());
            assert!(
                application.windows().is_empty(),
                "previous case left a window"
            );
            let window = gtk::ApplicationWindow::new(application);
            window.set_title("LanVox combined parent fixture");
            window.set_default_size(160, 96);
            window.show_all();
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !window.is_mapped() || window.window().is_none() {
                assert!(std::time::Instant::now() < deadline, "GTK map deadline");
                gtk::glib::MainContext::default().iteration(false);
                std::thread::yield_now();
            }
            let xid = window
                .window()
                .unwrap()
                .downcast::<gdkx11::X11Window>()
                .unwrap()
                .xid();
            assert_ne!(xid, 0);
            let (sender, receiver) = sync_channel(2);
            let dispatch: ParentDispatcher = Arc::new(move |command| {
                sender
                    .try_send(command)
                    .map_err(|_| ParentError::Unavailable)
            });
            let lease = ParentLease::begin_dispatched_with_authority(dispatch, authority).unwrap();
            let id = lease.id;
            (
                Self {
                    _application: application.clone(),
                    window,
                    receiver,
                    id,
                    expected: format!("x11:{xid:x}"),
                    releases: 0,
                },
                lease,
            )
        }

        pub(crate) fn expected_parent(&self) -> &str {
            &self.expected
        }

        pub(crate) fn registered(&self) -> bool {
            assert!(gtk::is_initialized_main_thread());
            OWNERS.with(|owners| owners.borrow().entries.contains_key(&self.id))
        }

        pub(crate) fn release_commands(&self) -> usize {
            self.releases
        }

        pub(crate) fn pump(&mut self) {
            assert!(gtk::is_initialized_main_thread());
            // At most Acquire + Release for this exact operation; bounded even
            // if GTK has recurring idle sources. No GTK reference enters a spawned task.
            for _ in 0..2 {
                match self.receiver.try_recv() {
                    Ok(ParentCommand::Acquire { id, control }) => {
                        assert_eq!(id, self.id);
                        acquire_native_window(self.window.clone(), id, control);
                    }
                    Ok(ParentCommand::Release { id }) => {
                        assert_eq!(id, self.id);
                        self.releases += 1;
                        release_native(id);
                    }
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
            let context = gtk::glib::MainContext::default();
            for _ in 0..32 {
                if !context.pending() {
                    break;
                }
                context.iteration(false);
            }
        }

        pub(crate) fn unmap(&self) {
            assert!(gtk::is_initialized_main_thread());
            assert!(self.registered());
            self.window.hide(); // Actual lifecycle callback synchronously revokes.
            assert!(!self.window.is_mapped());
        }

        pub(crate) fn finish(mut self) {
            self.pump();
            assert!(
                !self.registered(),
                "joined session must release original GTK registry entry"
            );
            self.window.close();
            self.pump();
            assert!(
                self._application.windows().is_empty(),
                "case window was not closed"
            );
        }
    }
}

#[cfg(test)]
#[path = "linux_portal_parent_tests.rs"]
mod tests;
