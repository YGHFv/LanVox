//! Opaque source and size identities shared by capture, encoding and publication.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;

use crate::{CapturedFrame, VideoError, MAX_FRAME_DIMENSION, MAX_FRAME_PIXELS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureSize {
    pub width: u32,
    pub height: u32,
}
impl CaptureSize {
    pub(crate) fn validate(self) -> Result<(), VideoError> {
        if self.width == 0
            || self.height == 0
            || self.width > MAX_FRAME_DIMENSION
            || self.height > MAX_FRAME_DIMENSION
            || u64::from(self.width) * u64::from(self.height) > MAX_FRAME_PIXELS
        {
            return Err(VideoError::InvalidConfig(
                "capture dimensions exceed allocation limit",
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureCloseReason {
    WindowClosed,
    IdentityChanged,
    AccessDenied,
    DeviceLost,
    OwnerFailed,
    Cancelled,
    InvalidSize,
    EpochExhausted,
}
/// Operation-local monotonic admission authority. This is not a cleanup receipt.
/// Clones can only inspect or invalidate the same original capability.
#[derive(Clone, Debug)]
pub struct CaptureAuthority {
    revoked: Arc<AtomicBool>,
}

/// A non-Clone, single-source binding created together with its authority.
/// Abandoning an unused binding fails closed without locks or callbacks.
///
/// ```compile_fail
/// let (_, binding) = lanvox_video::CaptureAuthority::pair();
/// let another = binding.clone();
/// ```
///
/// ```compile_fail
/// let (_, binding) = lanvox_video::CaptureAuthority::pair();
/// let _ = lanvox_video::CaptureGate::new_with_authority(binding);
/// let _ = lanvox_video::CaptureGate::new_with_authority(binding);
/// ```
#[derive(Debug)]
pub struct CaptureAuthorityBinding {
    authority: Option<CaptureAuthority>,
}

impl CaptureAuthority {
    pub fn pair() -> (Self, CaptureAuthorityBinding) {
        let authority = Self {
            revoked: Arc::new(AtomicBool::new(false)),
        };
        let binding = CaptureAuthorityBinding {
            authority: Some(authority.clone()),
        };
        (authority, binding)
    }

    pub fn is_current(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
    }

    /// Atomic-only; never invokes observers or waits for an owner to terminate.
    pub fn invalidate(&self) {
        self.revoked.store(true, Ordering::Release);
    }
}

impl CaptureAuthorityBinding {
    fn into_authority(mut self) -> CaptureAuthority {
        self.authority
            .take()
            .expect("unconsumed private authority binding")
    }
}

impl Drop for CaptureAuthorityBinding {
    fn drop(&mut self) {
        if let Some(authority) = &self.authority {
            authority.invalidate();
        }
    }
}

#[derive(Debug)]
struct SourceIdentity {
    closed: AtomicBool,
    authority: Option<CaptureAuthority>,
}
impl SourceIdentity {
    fn is_current(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
            && self
                .authority
                .as_ref()
                .is_none_or(CaptureAuthority::is_current)
    }
}
#[derive(Debug)]
struct Epoch {
    open: AtomicBool,
    size: CaptureSize,
}
#[derive(Clone, Debug)]
pub struct CaptureStamp {
    source: Arc<SourceIdentity>,
    epoch: Arc<Epoch>,
}
impl PartialEq for CaptureStamp {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && Arc::ptr_eq(&self.epoch, &other.epoch)
    }
}
impl Eq for CaptureStamp {}
impl CaptureStamp {
    pub fn is_current(&self) -> bool {
        self.source.is_current() && self.epoch.open.load(Ordering::Acquire)
    }
    pub fn native_size(&self) -> CaptureSize {
        self.epoch.size
    }
}
#[derive(Clone, Debug)]
pub enum CaptureEvent {
    EpochRetired(CaptureStamp),
    Closed(CaptureCloseReason),
}
pub type CaptureObserver = Arc<dyn Fn(CaptureEvent) + Send + Sync + 'static>;
enum CloseNotification {
    Idle,
    Running(ThreadId),
    Done,
}
struct State {
    epoch: Option<CaptureStamp>,
    #[cfg(any(
        windows,
        target_os = "android",
        target_os = "linux",
        test,
        feature = "capture-test-support"
    ))]
    counter: u64,
    reason: Option<CaptureCloseReason>,
    observer: Option<CaptureObserver>,
    close_notification: CloseNotification,
}
struct Shared {
    source: Arc<SourceIdentity>,
    state: Mutex<State>,
    close_completed: Condvar,
}
#[derive(Clone)]
pub struct CaptureGate {
    shared: Arc<Shared>,
}
#[derive(Clone)]
pub struct CaptureControl {
    #[cfg(any(
        windows,
        target_os = "android",
        target_os = "linux",
        test,
        feature = "capture-test-support"
    ))]
    shared: Arc<Shared>,
}
pub struct CaptureSample {
    pub frame: CapturedFrame,
    pub stamp: Option<CaptureStamp>,
    /// Observations from this exact acquisition; never a replacement stamp.
    pub timing: Option<crate::capture_timing::CaptureTiming>,
}
pub enum CapturePoll {
    Pending,
    Ready(CaptureSample),
}

impl CaptureGate {
    pub fn new() -> (CaptureControl, Self) {
        Self::from_authority(None)
    }

    /// Bind before any stamp is issued. The binding cannot be cloned or replaced.
    /// Concurrent invalidation may follow a successful return; every stamp still
    /// consults the original authority, including before and after producer copy.
    pub fn new_with_authority(
        binding: CaptureAuthorityBinding,
    ) -> Result<(CaptureControl, Self), VideoError> {
        let authority = binding.into_authority();
        if !authority.is_current() {
            return Err(VideoError::CaptureTerminated(
                CaptureCloseReason::OwnerFailed,
            ));
        }
        Ok(Self::from_authority(Some(authority)))
    }

    fn from_authority(authority: Option<CaptureAuthority>) -> (CaptureControl, Self) {
        let shared = Arc::new(Shared {
            source: Arc::new(SourceIdentity {
                closed: AtomicBool::new(false),
                authority,
            }),
            state: Mutex::new(State {
                epoch: None,
                #[cfg(any(
                    windows,
                    target_os = "android",
                    target_os = "linux",
                    test,
                    feature = "capture-test-support"
                ))]
                counter: 0,
                reason: None,
                observer: None,
                close_notification: CloseNotification::Idle,
            }),
            close_completed: Condvar::new(),
        });
        (
            CaptureControl {
                #[cfg(any(
                    windows,
                    target_os = "android",
                    target_os = "linux",
                    test,
                    feature = "capture-test-support"
                ))]
                shared: shared.clone(),
            },
            Self { shared },
        )
    }
    pub fn install_observer(&self, observer: CaptureObserver) -> Result<(), VideoError> {
        let reason = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.observer.is_some() {
                return Err(VideoError::InvalidConfig(
                    "capture observer already installed",
                ));
            }
            state.observer = Some(observer);
            state.reason
        };
        if let Some(reason) = reason {
            self.shared.close(reason);
        }
        Ok(())
    }
    pub fn has_observer(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .observer
            .is_some()
    }
    pub fn terminal_reason(&self) -> Option<CaptureCloseReason> {
        if self.shared.source.is_current() {
            return None;
        }
        // External atomic revocation may precede structured reason publication.
        // This conservative fallback is not latched or sent to observers here.
        Some(
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reason
                .unwrap_or(CaptureCloseReason::OwnerFailed),
        )
    }
    pub fn is_current(&self, stamp: &CaptureStamp) -> bool {
        Arc::ptr_eq(&self.shared.source, &stamp.source) && stamp.is_current()
    }
    pub fn cancel(&self) {
        self.shared.close(CaptureCloseReason::Cancelled);
    }
}
#[cfg(any(
    windows,
    target_os = "android",
    target_os = "linux",
    test,
    feature = "capture-test-support"
))]
impl CaptureControl {
    pub(crate) fn sample_stamp(&self) -> Option<CaptureStamp> {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .epoch
            .as_ref()
            .filter(|stamp| stamp.is_current())
            .cloned()
    }
    pub(crate) fn begin_resize(&self) -> bool {
        let (retired, observer) = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if !self.shared.source.is_current() {
                return false;
            }
            let retired = state.epoch.take();
            if let Some(stamp) = &retired {
                stamp.epoch.open.store(false, Ordering::Release);
            }
            (retired, state.observer.clone())
        };
        if let (Some(stamp), Some(observer)) = (retired, observer) {
            self.shared
                .notify(observer, CaptureEvent::EpochRetired(stamp));
        }
        self.shared.source.is_current()
    }
    pub(crate) fn finish_resize(&self, size: CaptureSize) -> Result<(), VideoError> {
        if size.validate().is_err() {
            self.close(CaptureCloseReason::InvalidSize);
            return Err(VideoError::CaptureTerminated(
                CaptureCloseReason::InvalidSize,
            ));
        }
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.shared.source.is_current() {
            return Err(VideoError::CaptureTerminated(
                state.reason.unwrap_or(CaptureCloseReason::OwnerFailed),
            ));
        }
        if state.epoch.is_some() {
            return Err(VideoError::InvalidConfig(
                "capture epoch must retire before replacement",
            ));
        }
        let Some(counter) = state.counter.checked_add(1) else {
            drop(state);
            self.close(CaptureCloseReason::EpochExhausted);
            return Err(VideoError::CaptureTerminated(
                CaptureCloseReason::EpochExhausted,
            ));
        };
        state.counter = counter;
        state.epoch = Some(CaptureStamp {
            source: self.shared.source.clone(),
            epoch: Arc::new(Epoch {
                open: AtomicBool::new(true),
                size,
            }),
        });
        Ok(())
    }
    pub(crate) fn close(&self, reason: CaptureCloseReason) {
        self.shared.close(reason);
    }
}
impl Shared {
    fn close(&self, reason: CaptureCloseReason) {
        // Revoke before acquiring any lock or calling foreign observer code.
        if let Some(authority) = &self.source.authority {
            authority.invalidate();
        }
        self.source.closed.store(true, Ordering::Release);
        let current = std::thread::current().id();
        let (observer, reason) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.reason.is_none() {
                state.reason = Some(reason);
                if let Some(stamp) = state.epoch.take() {
                    stamp.epoch.open.store(false, Ordering::Release);
                }
            }
            loop {
                match &state.close_notification {
                    CloseNotification::Done => return,
                    // An observer may synchronously cancel its own source. Its outer
                    // invocation still owns completion; waiting here would self-deadlock.
                    CloseNotification::Running(thread) if *thread == current => return,
                    CloseNotification::Running(_) => {
                        state = self
                            .close_completed
                            .wait(state)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                    CloseNotification::Idle => {
                        let Some(observer) = state.observer.clone() else {
                            // Late installation must still deliver the terminal event.
                            return;
                        };
                        state.close_notification = CloseNotification::Running(current);
                        break (observer, state.reason.unwrap_or(reason));
                    }
                }
            }
        };
        // No gate lock crosses the observer, and panic cannot strand other closers.
        let _ = catch_unwind(AssertUnwindSafe(|| observer(CaptureEvent::Closed(reason))));
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.close_notification = CloseNotification::Done;
        self.close_completed.notify_all();
    }
    #[cfg(any(
        windows,
        target_os = "android",
        target_os = "linux",
        test,
        feature = "capture-test-support"
    ))]
    fn notify(&self, observer: CaptureObserver, event: CaptureEvent) {
        if catch_unwind(AssertUnwindSafe(|| observer(event))).is_err() {
            self.close(CaptureCloseReason::OwnerFailed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authority_binding_is_single_source_and_old_revocation_cannot_close_replacement() {
        let (original, binding) = CaptureAuthority::pair();
        let (control, gate) = CaptureGate::new_with_authority(binding).unwrap();
        let (replacement, binding) = CaptureAuthority::pair();
        let (next_control, next_gate) = CaptureGate::new_with_authority(binding).unwrap();
        let (default_control, default_gate) = CaptureGate::new();
        let size = CaptureSize {
            width: 2,
            height: 2,
        };
        for control in [&control, &next_control, &default_control] {
            control.finish_resize(size).unwrap();
        }
        let old_stamp = control.sample_stamp().unwrap();
        let new_stamp = next_control.sample_stamp().unwrap();
        let default_stamp = default_control.sample_stamp().unwrap();
        assert!(!next_gate.is_current(&old_stamp));
        assert!(!gate.is_current(&new_stamp));
        original.clone().invalidate();
        original.invalidate(); // Idempotent; there is no reset or rebinding method.
        assert!(!old_stamp.is_current());
        assert!(replacement.is_current());
        assert!(next_gate.is_current(&new_stamp));
        assert!(default_gate.is_current(&default_stamp));
        assert!(!control.begin_resize());
        assert!(control.finish_resize(size).is_err());
        assert!(control.sample_stamp().is_none());
    }

    #[test]
    fn authority_invalidation_is_atomic_only_and_reason_is_published_separately() {
        let (authority, binding) = CaptureAuthority::pair();
        let (control, gate) = CaptureGate::new_with_authority(binding).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = events.clone();
        let observed_authority = authority.clone();
        gate.install_observer(Arc::new(move |event| {
            assert!(!observed_authority.is_current());
            recorded.lock().unwrap().push(event);
        }))
        .unwrap();
        control
            .finish_resize(CaptureSize {
                width: 2,
                height: 2,
            })
            .unwrap();
        let stamp = control.sample_stamp().unwrap();
        {
            let state = gate.shared.state.lock().unwrap();
            // The actual invalidation path can run with the gate lock held.
            // It neither waits for this lock nor invokes the installed observer.
            authority.invalidate();
            assert!(!stamp.is_current());
            assert!(state.reason.is_none());
            assert!(events.lock().unwrap().is_empty());
        }
        assert_eq!(
            gate.terminal_reason(),
            Some(CaptureCloseReason::OwnerFailed)
        );
        control.close(CaptureCloseReason::DeviceLost);
        gate.cancel();
        assert_eq!(gate.terminal_reason(), Some(CaptureCloseReason::DeviceLost));
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            CaptureEvent::Closed(CaptureCloseReason::DeviceLost)
        ));
    }

    #[test]
    fn unused_binding_and_gate_close_revoke_but_observer_handle_drop_does_not() {
        let (authority, binding) = CaptureAuthority::pair();
        drop(authority.clone());
        assert!(authority.is_current());
        drop(binding);
        assert!(!authority.is_current());

        let (authority, binding) = CaptureAuthority::pair();
        authority.invalidate();
        assert!(matches!(
            CaptureGate::new_with_authority(binding),
            Err(VideoError::CaptureTerminated(
                CaptureCloseReason::OwnerFailed
            ))
        ));

        let (authority, binding) = CaptureAuthority::pair();
        let (_, gate) = CaptureGate::new_with_authority(binding).unwrap();
        gate.cancel();
        assert!(!authority.is_current());
        assert_eq!(gate.terminal_reason(), Some(CaptureCloseReason::Cancelled));
    }

    #[test]
    fn epochs_retire_before_notification_and_closed_never_reopens() {
        let (control, gate) = CaptureGate::new();
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = events.clone();
        gate.install_observer(Arc::new(move |event| {
            if let CaptureEvent::EpochRetired(stamp) = &event {
                assert!(!stamp.is_current());
            }
            recorded.lock().unwrap().push(event);
        }))
        .unwrap();
        control
            .finish_resize(CaptureSize {
                width: 2,
                height: 2,
            })
            .unwrap();
        let old = control.sample_stamp().unwrap();
        assert!(control.begin_resize());
        assert!(!old.is_current());
        control
            .finish_resize(CaptureSize {
                width: 2,
                height: 2,
            })
            .unwrap();
        let next = control.sample_stamp().unwrap();
        assert_ne!(old, next);
        gate.cancel();
        assert!(!next.is_current());
        assert!(!control.begin_resize());
        assert!(control
            .finish_resize(CaptureSize {
                width: 1,
                height: 1
            })
            .is_err());
        assert_eq!(events.lock().unwrap().len(), 2);
    }
    #[test]
    fn late_observer_replays_closed_without_gate_lock_and_is_single_install() {
        let (_, gate) = CaptureGate::new();
        gate.cancel();
        let callback_gate = gate.clone();
        gate.install_observer(Arc::new(move |event| {
            assert!(matches!(
                event,
                CaptureEvent::Closed(CaptureCloseReason::Cancelled)
            ));
            assert_eq!(
                callback_gate.terminal_reason(),
                Some(CaptureCloseReason::Cancelled)
            );
        }))
        .unwrap();
        assert!(gate.install_observer(Arc::new(|_| {})).is_err());
    }
    #[test]
    fn concurrent_observer_install_and_close_delivers_once() {
        for _ in 0..32 {
            let (_, gate) = CaptureGate::new();
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let closing = gate.clone();
            let start = barrier.clone();
            let closer = std::thread::spawn(move || {
                start.wait();
                closing.cancel();
            });
            barrier.wait();
            let observed = calls.clone();
            gate.install_observer(Arc::new(move |event| {
                assert!(matches!(event, CaptureEvent::Closed(_)));
                observed.fetch_add(1, Ordering::AcqRel);
            }))
            .unwrap();
            closer.join().unwrap();
            assert_eq!(calls.load(Ordering::Acquire), 1);
        }
    }
    #[test]
    fn concurrent_close_waits_for_reentrant_observer_including_late_install_and_panic() {
        for late in [false, true] {
            for panics in [false, true] {
                let (_, gate) = CaptureGate::new();
                let callback_gate = gate.clone();
                let release = Arc::new(std::sync::Barrier::new(2));
                let callback_release = release.clone();
                let (entered_tx, entered_rx) = std::sync::mpsc::channel();
                let observer: CaptureObserver = Arc::new(move |_| {
                    callback_gate.cancel(); // Same-thread recursion must not wait.
                    entered_tx.send(()).unwrap();
                    callback_release.wait();
                    assert!(!panics, "injected terminal observer failure");
                });
                let first = gate.clone();
                let first = if late {
                    gate.cancel();
                    std::thread::spawn(move || first.install_observer(observer).unwrap())
                } else {
                    gate.install_observer(observer).unwrap();
                    std::thread::spawn(move || first.cancel())
                };
                entered_rx.recv().unwrap();
                let (returned_tx, returned_rx) = std::sync::mpsc::channel();
                let second = gate.clone();
                let second = std::thread::spawn(move || {
                    second.cancel();
                    returned_tx.send(()).unwrap();
                });
                assert!(returned_rx
                    .recv_timeout(std::time::Duration::from_millis(20))
                    .is_err());
                release.wait();
                first.join().unwrap();
                returned_rx.recv().unwrap();
                second.join().unwrap();
                gate.cancel(); // Completion persists after the first two callers exit.
            }
        }
    }
    #[test]
    fn observer_panic_closes_source_and_overflow_cannot_wrap() {
        let (control, gate) = CaptureGate::new();
        gate.install_observer(Arc::new(|_| panic!("injected observer failure")))
            .unwrap();
        control
            .finish_resize(CaptureSize {
                width: 1,
                height: 1,
            })
            .unwrap();
        assert!(!control.begin_resize());
        assert_eq!(
            gate.terminal_reason(),
            Some(CaptureCloseReason::OwnerFailed)
        );
        let (control, gate) = CaptureGate::new();
        gate.shared.state.lock().unwrap().counter = u64::MAX;
        assert!(control
            .finish_resize(CaptureSize {
                width: 1,
                height: 1
            })
            .is_err());
        assert_eq!(
            gate.terminal_reason(),
            Some(CaptureCloseReason::EpochExhausted)
        );
    }
}
