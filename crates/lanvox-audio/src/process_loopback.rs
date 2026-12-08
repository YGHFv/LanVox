//! Bounded, opt-in process-tree loopback. No device-wide fallback is permitted.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(any(windows, test))]
mod framing;
#[cfg(windows)]
mod native;
mod registry;
use registry::Ticket;

#[cfg(windows)]
const QUEUE_CAPACITY: usize = 6;
const OWNER_TICK: Duration = Duration::from_millis(20);
#[cfg(windows)]
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopbackError {
    UnsupportedPlatform,
    Disabled,
    Busy,
    AccessDenied,
    TargetExited,
    IdentityChanged,
    UnsupportedFormat,
    DeviceLost,
    ActivationFailed,
    Timeout,
    OwnerFailed,
    Cancelled,
    ObserverRequired,
}
impl std::fmt::Display for LoopbackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for LoopbackError {}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopbackPhase {
    Disabled,
    Preparing,
    ActivationPending,
    ReadyNoPackets,
    Live,
    Stopping,
    Stopped,
    Failed,
    CleanupUnconfirmed,
}
#[derive(Clone, Debug)]
pub struct LoopbackStatus {
    pub phase: LoopbackPhase,
    pub reason: Option<LoopbackError>,
    pub cleanup_confirmed: bool,
    pub can_retry: bool,
    pub dropped_blocks: u64,
}
/// Native-issued pin. It is intentionally neither serializable nor constructible by PID.
#[derive(Clone)]
pub struct LoopbackSelection {
    #[cfg(windows)]
    pin: Arc<native::ProcessPin>,
}
impl LoopbackSelection {
    /// Resolve only the exact native process identity supplied by the actual
    /// video capture owner. Callers must not deserialize these values from JS.
    /// A mismatch disables application audio without substituting another app.
    pub fn from_window_matching(
        hwnd: u64,
        process_id: u32,
        thread_id: u32,
        creation_time: u64,
    ) -> Result<Self, LoopbackError> {
        let selection = Self::from_window(hwnd)?;
        if !selection.matches_window_identity(hwnd, process_id, thread_id, creation_time) {
            return Err(LoopbackError::IdentityChanged);
        }
        Ok(selection)
    }

    /// Checks both the pinned tuple and its current native validity. No process
    /// identity is refreshed or replaced by this comparison.
    pub fn matches_window_identity(
        &self,
        hwnd: u64,
        process_id: u32,
        thread_id: u32,
        creation_time: u64,
    ) -> bool {
        #[cfg(windows)]
        {
            self.pin
                .matches_window_identity(hwnd, process_id, thread_id, creation_time)
        }
        #[cfg(not(windows))]
        {
            let _ = (hwnd, process_id, thread_id, creation_time);
            false
        }
    }

    /// Resolve a window chosen by the local native UI into a stable process handle.
    pub fn from_window(hwnd: u64) -> Result<Self, LoopbackError> {
        #[cfg(windows)]
        {
            Ok(Self {
                pin: Arc::new(native::ProcessPin::from_window(hwnd)?),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = hwnd;
            Err(LoopbackError::UnsupportedPlatform)
        }
    }
}
#[derive(Clone, Default)]
pub enum LoopbackCaptureMode {
    #[default]
    Disabled,
    IncludeTree(LoopbackSelection),
    /// Explicit broad choice; target is fixed to this LanVox process.
    ExcludeLanVoxTree,
}

use crate::game_audio::{GameAudioSourceGate, StampedGameAudioFrame};
struct Shared {
    gate: GameAudioSourceGate,
    pcm: Mutex<VecDeque<StampedGameAudioFrame>>,
    state: Mutex<LoopbackStatus>,
    armed: AtomicBool,
    done: AtomicBool,
    signal: Mutex<()>,
    wake: Condvar,
}
impl Shared {
    fn notify(&self) {
        self.wake.notify_all();
    }
    fn wait(&self) {
        let guard = self.signal.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self
            .wake
            .wait_timeout(guard, OWNER_TICK)
            .unwrap_or_else(|e| e.into_inner());
    }
    #[cfg(windows)]
    fn phase(&self, phase: LoopbackPhase) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.reason.is_none() {
            state.phase = phase;
        }
    }
    fn stop(&self, reason: LoopbackError) {
        // Fixed observer revokes root/child synchronously before returning.
        self.gate.close();
        self.pcm.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.reason.is_none() {
            state.reason = Some(reason);
        }
        if !self.done.load(Ordering::Acquire) {
            state.phase = LoopbackPhase::CleanupUnconfirmed;
        }
        drop(state);
        self.notify();
    }
    #[cfg(windows)]
    fn push(&self, frame: StampedGameAudioFrame) {
        let mut pcm = self.pcm.lock().unwrap_or_else(|e| e.into_inner());
        if !self.gate.stamp().is_some_and(|stamp| {
            stamp.same_source(frame.source_stamp()) && frame.source_stamp().is_current()
        }) {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if pcm.len() == QUEUE_CAPACITY {
            pcm.pop_front();
            state.dropped_blocks = state.dropped_blocks.saturating_add(1);
        }
        pcm.push_back(frame);
        if state.reason.is_none() {
            state.phase = LoopbackPhase::Live;
        }
    }
}
pub struct LoopbackPcmReceiver {
    shared: Arc<Shared>,
}
impl LoopbackPcmReceiver {
    pub fn try_recv(&self) -> Option<StampedGameAudioFrame> {
        let mut pcm = self.shared.pcm.lock().unwrap_or_else(|e| e.into_inner());
        if !self.shared.gate.is_current() {
            pcm.clear();
            return None;
        }
        pcm.pop_front()
            .filter(|frame| frame.source_stamp().is_current())
    }
    pub fn clear(&self) {
        self.shared
            .pcm
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}
impl Drop for LoopbackPcmReceiver {
    fn drop(&mut self) {
        self.shared.stop(LoopbackError::Cancelled);
    }
}
pub struct LoopbackOwner {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    ticket: Option<Ticket>,
}
impl LoopbackOwner {
    pub fn arm(&self) -> Result<(), LoopbackError> {
        if !self.shared.gate.has_observer() {
            self.shared.stop(LoopbackError::ObserverRequired);
            return Err(LoopbackError::ObserverRequired);
        }
        if !self.shared.gate.is_current() {
            return Err(LoopbackError::Cancelled);
        }
        self.shared.armed.store(true, Ordering::Release);
        self.shared.notify();
        Ok(())
    }
    pub fn request_stop(&self) {
        self.shared.stop(LoopbackError::Cancelled);
    }
    pub fn status(&self) -> LoopbackStatus {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !self.shared.gate.is_current() && !state.cleanup_confirmed {
            state.phase = LoopbackPhase::CleanupUnconfirmed;
        }
        state
    }
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn join_timeout(&mut self, timeout: Duration) -> bool {
        self.request_stop();
        let start = Instant::now();
        while !self.is_finished() {
            if start.elapsed() >= timeout {
                return false;
            }
            self.shared.wait();
        }
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                tracing::error!("process loopback owner panicked");
            }
        }
        self.ticket.take();
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cleanup_confirmed = true;
        state.can_retry = true;
        state.phase = if state.reason.is_none_or(|v| v == LoopbackError::Cancelled) {
            LoopbackPhase::Stopped
        } else {
            LoopbackPhase::Failed
        };
        true
    }
}
impl Drop for LoopbackOwner {
    fn drop(&mut self) {
        self.request_stop();
        if let (Some(worker), Some(ticket)) = (self.worker.take(), self.ticket.take()) {
            ticket.quarantine(worker);
        }
    }
}
/// Whether the process-wide native owner slot is actually released. This may
/// reap and join an already finished quarantined owner; it never stops or
/// releases a live reservation, and never activates audio. A true result is a
/// snapshot, not a reservation: a subsequent prepare must still handle Busy.
pub fn process_loopback_cleanup_confirmed() -> bool {
    #[cfg(windows)]
    {
        registry::production_registry().cleanup_confirmed()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Returns promptly retaining unique cleanup ownership. Activation starts only
/// after arm; this function never grants consent through a persisted preference.
pub fn prepare_process_loopback(
    mode: LoopbackCaptureMode,
    gate: GameAudioSourceGate,
) -> Result<(LoopbackPcmReceiver, LoopbackOwner), LoopbackError> {
    if matches!(mode, LoopbackCaptureMode::Disabled) {
        return Err(LoopbackError::Disabled);
    }
    #[cfg(not(windows))]
    {
        let _ = (mode, gate);
        Err(LoopbackError::UnsupportedPlatform)
    }
    #[cfg(windows)]
    {
        let ticket = registry::production_registry().reserve()?;
        let shared = Arc::new(Shared {
            gate,
            pcm: Mutex::new(VecDeque::with_capacity(QUEUE_CAPACITY)),
            state: Mutex::new(LoopbackStatus {
                phase: LoopbackPhase::Preparing,
                reason: None,
                cleanup_confirmed: false,
                can_retry: false,
                dropped_blocks: 0,
            }),
            armed: AtomicBool::new(false),
            done: AtomicBool::new(false),
            signal: Mutex::new(()),
            wake: Condvar::new(),
        });
        let thread_shared = shared.clone();
        let worker = std::thread::Builder::new()
            .name("lanvox-process-loopback".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    native::run(&thread_shared, mode)
                }));
                match result {
                    Ok(Ok(())) => thread_shared.stop(LoopbackError::Cancelled),
                    Ok(Err(reason)) => thread_shared.stop(reason),
                    Err(_) => thread_shared.stop(LoopbackError::OwnerFailed),
                }
                thread_shared.done.store(true, Ordering::Release);
                thread_shared.notify();
            })
            .map_err(|_| LoopbackError::OwnerFailed)?;
        Ok((
            LoopbackPcmReceiver {
                shared: shared.clone(),
            },
            LoopbackOwner {
                shared,
                worker: Some(worker),
                ticket: Some(ticket),
            },
        ))
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            gate: GameAudioSourceGate::new(),
            pcm: Mutex::new(VecDeque::new()),
            state: Mutex::new(LoopbackStatus {
                phase: LoopbackPhase::Preparing,
                reason: None,
                cleanup_confirmed: false,
                can_retry: false,
                dropped_blocks: 0,
            }),
            armed: AtomicBool::new(false),
            done: AtomicBool::new(false),
            signal: Mutex::new(()),
            wake: Condvar::new(),
        })
    }
    #[test]
    fn stop_retires_queued_pcm_before_return_and_timeout_retains_exact_worker() {
        let shared = shared();
        let stamp = shared.gate.stamp().unwrap();
        shared.pcm.lock().unwrap().push_back(
            stamp
                .frame(crate::game_audio::StereoAudioFrame::default(), 0)
                .unwrap(),
        );
        let receiver = LoopbackPcmReceiver {
            shared: shared.clone(),
        };
        let ticket = Arc::new(registry::Registry::default()).reserve().unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            wait.recv().unwrap();
        });
        let mut owner = LoopbackOwner {
            shared,
            worker: Some(worker),
            ticket: Some(ticket),
        };
        assert!(!owner.join_timeout(Duration::ZERO));
        assert!(!stamp.is_current());
        assert!(receiver.try_recv().is_none());
        assert!(!owner.status().can_retry && !owner.status().cleanup_confirmed);
        release.send(()).unwrap();
        assert!(owner.join_timeout(Duration::from_secs(1)));
        assert!(owner.join_timeout(Duration::ZERO));
        assert!(owner.status().cleanup_confirmed);
    }
    #[test]
    fn unarmed_owner_requires_fixed_observer_and_default_never_activates() {
        assert!(matches!(
            LoopbackCaptureMode::default(),
            LoopbackCaptureMode::Disabled
        ));
        assert!(matches!(
            prepare_process_loopback(LoopbackCaptureMode::Disabled, GameAudioSourceGate::new()),
            Err(LoopbackError::Disabled)
        ));
        let owner = LoopbackOwner {
            shared: shared(),
            worker: None,
            ticket: None,
        };
        assert_eq!(owner.arm(), Err(LoopbackError::ObserverRequired));
        assert!(!owner.shared.gate.is_current());
    }
    #[cfg(windows)]
    #[test]
    fn pcm_queue_is_six_blocks_and_retirement_cannot_refill() {
        let shared = shared();
        let stamp = shared.gate.stamp().unwrap();
        for i in 0..8 {
            shared.push(
                stamp
                    .frame(crate::game_audio::StereoAudioFrame::default(), i)
                    .unwrap(),
            );
        }
        assert_eq!(shared.pcm.lock().unwrap().len(), 6);
        assert_eq!(shared.state.lock().unwrap().dropped_blocks, 2);
        let old = stamp
            .frame(crate::game_audio::StereoAudioFrame::default(), 10)
            .unwrap();
        shared.stop(LoopbackError::Cancelled);
        shared.push(old);
        assert!(shared.pcm.lock().unwrap().is_empty());
    }
}
