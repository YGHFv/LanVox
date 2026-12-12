//! One fixed partial-frame barrier in a fresh qualification process.
//! No authority, endpoint, callback, timestamp, health or ticket leaves custody.
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

static ACTIVE: OnceLock<Arc<Barrier>> = OnceLock::new();
struct Barrier {
    phase: AtomicU8, // 1 armed, 2 validated, 3 driver outside Slot/held, 4 released
    request: AtomicU64,
    generation: AtomicU64,
    raw_accepted: AtomicU64,
    stop_attempts: AtomicU64,
}
pub(crate) struct InflightRevoke(Arc<Barrier>);
#[derive(Clone, Copy, Debug)]
pub(crate) struct InflightSnapshot {
    pub held: bool,
    pub request: u64,
    pub generation: u64,
    pub raw_accepted: u64,
    pub stop_attempts: u64,
}
pub(crate) fn install_inflight_revoke() -> InflightRevoke {
    let barrier = Arc::new(Barrier {
        phase: AtomicU8::new(1),
        request: AtomicU64::new(0),
        generation: AtomicU64::new(0),
        raw_accepted: AtomicU64::new(0),
        stop_attempts: AtomicU64::new(0),
    });
    assert!(
        ACTIVE.set(barrier.clone()).is_ok(),
        "one fresh inflight process"
    );
    InflightRevoke(barrier)
}
impl InflightRevoke {
    pub(crate) fn snapshot(&self) -> InflightSnapshot {
        let held = self.0.phase.load(SeqCst) == 3;
        InflightSnapshot {
            held,
            request: self.0.request.load(SeqCst),
            generation: self.0.generation.load(SeqCst),
            raw_accepted: self.0.raw_accepted.load(SeqCst),
            stop_attempts: self.0.stop_attempts.load(SeqCst),
        }
    }
    pub(crate) fn release_after_original_revoke(&self) {
        assert!(self.0.phase.compare_exchange(3, 4, SeqCst, SeqCst).is_ok());
    }
}
impl Drop for InflightRevoke {
    fn drop(&mut self) {
        // Assertion unwind cannot strand a test barrier. This is no authority.
        self.0.phase.store(4, SeqCst);
    }
}
pub(super) fn validated_partial(request: u64, generation: u64) {
    if let Some(barrier) = ACTIVE.get() {
        if barrier.phase.load(SeqCst) == 1 {
            assert!(request != 0 && generation == 1);
            barrier.request.store(request, SeqCst);
            barrier.generation.store(generation, SeqCst);
            assert!(barrier.phase.compare_exchange(1, 2, SeqCst, SeqCst).is_ok());
        }
    }
}
pub(super) fn held() -> bool {
    ACTIVE
        .get()
        .is_some_and(|barrier| barrier.phase.load(SeqCst) == 3)
}
pub(super) fn pending() -> bool {
    ACTIVE
        .get()
        .is_some_and(|barrier| matches!(barrier.phase.load(SeqCst), 2 | 3))
}
pub(super) async fn wait_outside_slot() -> Result<(), ()> {
    // Only drive after turn (and therefore production_data/Slot) returned.
    let barrier = ACTIVE.get().ok_or(())?;
    barrier
        .phase
        .compare_exchange(2, 3, SeqCst, SeqCst)
        .map_err(|_| ())?;
    tokio::time::timeout(Duration::from_secs(3), async {
        while held() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .map_err(|_| ())
}
pub(super) fn raw_accepted() {
    if let Some(barrier) = ACTIVE.get() {
        assert!(barrier
            .raw_accepted
            .fetch_update(SeqCst, SeqCst, |n| n.checked_add(1))
            .is_ok());
    }
}
pub(super) fn stop_attempted() {
    if let Some(barrier) = ACTIVE.get() {
        assert_eq!(barrier.stop_attempts.fetch_add(1, SeqCst), 0);
    }
}

// Fixed scheduling state only; all types stay cfg(test,native-frame-fixture).
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Instant;

static STOP_HOLDER: OnceLock<Arc<StopHolderState>> = OnceLock::new();
pub(crate) struct StopContention {
    partial: InflightRevoke,
    holder: Arc<StopHolderState>,
}
pub(crate) struct StopHolderState {
    started: AtomicBool,
    acquired: AtomicBool,
    release: AtomicBool,
    released: AtomicBool,
    rescue: AtomicBool,
    busy: AtomicU64,
    busy_running: AtomicU64,
    busy_revoked: AtomicU64,
    poisoned: AtomicU64,
    binding_entered: AtomicU64,
    thread: Mutex<Option<JoinHandle<()>>>,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct StopContentionSnapshot {
    pub acquired: bool,
    pub released: bool,
    pub rescue: bool,
    pub busy: u64,
    pub busy_running: u64,
    pub busy_revoked: u64,
    pub poisoned: u64,
    pub binding_entered: u64,
}
pub(crate) fn install_stop_contention() -> StopContention {
    let partial = install_inflight_revoke();
    let holder = Arc::new(StopHolderState {
        started: AtomicBool::new(false),
        acquired: AtomicBool::new(false),
        release: AtomicBool::new(false),
        released: AtomicBool::new(false),
        rescue: AtomicBool::new(false),
        busy: AtomicU64::new(0),
        busy_running: AtomicU64::new(0),
        busy_revoked: AtomicU64::new(0),
        poisoned: AtomicU64::new(0),
        binding_entered: AtomicU64::new(0),
        thread: Mutex::new(None),
    });
    assert!(
        STOP_HOLDER.set(holder.clone()).is_ok(),
        "one fresh Stop process"
    );
    StopContention { partial, holder }
}
impl StopContention {
    pub(crate) fn snapshot(&self) -> InflightSnapshot {
        self.partial.snapshot()
    }
    pub(crate) fn contention(&self) -> StopContentionSnapshot {
        self.holder.snapshot()
    }
    pub(crate) async fn release_after_actual_child_finished(&self) {
        let state = self.contention();
        assert!(state.acquired && !state.released && !state.rescue);
        assert_eq!(
            (state.busy, state.busy_running, state.busy_revoked),
            (1, 1, 1)
        );
        assert_eq!((state.poisoned, state.binding_entered), (0, 0));
        assert!(!self.holder.release.swap(true, SeqCst));
        self.partial.release_after_original_revoke();
        // No blocking join on the current-thread runtime until OS exit observed.
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            assert!(Instant::now() < until, "holder exit budget");
            let finished = self
                .holder
                .thread
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .is_finished();
            if finished {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        self.holder
            .thread
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .join()
            .unwrap();
        let state = self.contention();
        assert!(state.released && !state.rescue);
    }
}
impl Drop for StopContention {
    fn drop(&mut self) {
        // Rescue never qualifies. Holder uses no Tokio/GTK callback to exit.
        if !self.holder.released.load(SeqCst) {
            self.holder.rescue.store(true, SeqCst);
        }
        self.holder.release.store(true, SeqCst);
        if let Some(thread) = self.holder.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
    }
}
impl StopHolderState {
    pub(crate) fn snapshot(&self) -> StopContentionSnapshot {
        StopContentionSnapshot {
            acquired: self.acquired.load(SeqCst),
            released: self.released.load(SeqCst),
            rescue: self.rescue.load(SeqCst),
            busy: self.busy.load(SeqCst),
            busy_running: self.busy_running.load(SeqCst),
            busy_revoked: self.busy_revoked.load(SeqCst),
            poisoned: self.poisoned.load(SeqCst),
            binding_entered: self.binding_entered.load(SeqCst),
        }
    }
    pub(crate) fn begin(&self) -> bool {
        !self.release.load(SeqCst) && !self.started.swap(true, SeqCst)
    }
    pub(crate) fn install_thread(&self, thread: JoinHandle<()>) {
        assert!(self.thread.lock().unwrap().replace(thread).is_none());
    }
    pub(crate) fn release_requested(&self) -> bool {
        self.release.load(SeqCst)
    }
    pub(crate) fn acquired(&self) {
        self.acquired.store(true, SeqCst);
    }
    pub(crate) fn released(&self) {
        self.released.store(true, SeqCst);
    }
    pub(crate) fn rescue(&self) {
        self.rescue.store(true, SeqCst);
        self.release.store(true, SeqCst);
    }
}
pub(crate) fn stop_holder_state() -> Option<Arc<StopHolderState>> {
    STOP_HOLDER.get().cloned()
}
pub(crate) fn stop_slot_busy(running: bool, revoked: bool) {
    if let Some(holder) = STOP_HOLDER.get() {
        holder.busy.fetch_add(1, SeqCst);
        holder.busy_running.fetch_add(u64::from(running), SeqCst);
        holder.busy_revoked.fetch_add(u64::from(revoked), SeqCst);
    }
}
pub(crate) fn stop_slot_poisoned() {
    if let Some(holder) = STOP_HOLDER.get() {
        holder.poisoned.fetch_add(1, SeqCst);
    }
}
pub(crate) fn stop_binding_entered() {
    if let Some(holder) = STOP_HOLDER.get() {
        holder.binding_entered.fetch_add(1, SeqCst);
    }
}
pub(super) fn stop_contention_enabled() -> bool {
    STOP_HOLDER.get().is_some()
}
pub(super) async fn wait_holder_acquired() -> Result<(), ()> {
    let Some(holder) = STOP_HOLDER.get() else {
        return Ok(());
    };
    // Existing outside-Slot 3s timeout covers this wait too; no fresh budget.
    loop {
        let state = holder.snapshot();
        if state.rescue || state.released {
            return Err(());
        }
        if state.acquired {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}
pub(super) async fn wait_stop_outside_slot() -> Result<(), ()> {
    let barrier = ACTIVE.get().ok_or(())?;
    // Same 3s bound includes acquisition, no fresh barrier/health/credit budget.
    tokio::time::timeout(Duration::from_secs(3), async {
        wait_holder_acquired().await?;
        barrier
            .phase
            .compare_exchange(2, 3, SeqCst, SeqCst)
            .map_err(|_| ())?;
        while held() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| ())?
}
