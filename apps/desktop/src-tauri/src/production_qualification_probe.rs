//! cfg(test) child of the sealed actual production driver. Read-only evidence.
use super::production_control_codec::Identity;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Instant;

static ACTIVE: OnceLock<Arc<Probe>> = OnceLock::new();
struct Probe {
    origin: Instant,
    operation: AtomicU64,
    epoch: AtomicU64,
    helper: AtomicU32,
    announce: mpsc::SyncSender<u32>,
    announced: Mutex<mpsc::Receiver<u32>>,
    ready_at_ms: AtomicU64,
    ready: AtomicU64,
    pong: AtomicU64,
    empty: AtomicU64,
    chunk: AtomicU64,
    submitted: AtomicU64,
}
#[derive(Clone)]
pub(crate) struct QualificationObservation(Arc<Probe>);
#[derive(Clone, Copy, Debug)]
pub(crate) struct QualificationSnapshot {
    pub operation: u64,
    pub epoch: u64,
    pub helper: u32,
    pub elapsed_since_ready_ms: u64,
    pub ready: u64,
    pub pong: u64,
    pub empty: u64,
    pub chunk: u64,
    pub submitted: u64,
}
/// Fresh isolated test process only. No production operation is constructed here.
pub(crate) fn install_positive_probe() -> QualificationObservation {
    let (announce, announced) = mpsc::sync_channel(1);
    let probe = Arc::new(Probe {
        origin: Instant::now(),
        operation: AtomicU64::new(0),
        epoch: AtomicU64::new(0),
        helper: AtomicU32::new(0),
        announce,
        announced: Mutex::new(announced),
        ready_at_ms: AtomicU64::new(0),
        ready: AtomicU64::new(0),
        pong: AtomicU64::new(0),
        empty: AtomicU64::new(0),
        chunk: AtomicU64::new(0),
        submitted: AtomicU64::new(0),
    });
    assert!(
        ACTIVE.set(probe.clone()).is_ok(),
        "one actual operation per fresh test process"
    );
    QualificationObservation(probe)
}
pub(super) fn allocated(identity: Identity) {
    if let Some(probe) = ACTIVE.get() {
        assert!(probe
            .operation
            .compare_exchange(0, identity.operation(), SeqCst, SeqCst)
            .is_ok());
        probe.epoch.store(identity.epoch(), SeqCst);
    }
}
pub(in crate::linux_child_lifetime) fn announce_sender() -> Option<mpsc::SyncSender<u32>> {
    ACTIVE.get().map(|probe| probe.announce.clone())
}
fn increment(counter: &AtomicU64) {
    assert!(counter
        .fetch_update(SeqCst, SeqCst, |value| value.checked_add(1))
        .is_ok());
}
pub(super) fn validated_ready() {
    if let Some(probe) = ACTIVE.get() {
        probe.ready_at_ms.store(
            u64::try_from(probe.origin.elapsed().as_millis()).unwrap(),
            SeqCst,
        );
        increment(&probe.ready);
    }
}
pub(super) fn validated_pong() {
    if let Some(probe) = ACTIVE.get() {
        increment(&probe.pong);
    }
}
pub(super) fn checked_empty() {
    if let Some(probe) = ACTIVE.get() {
        increment(&probe.empty);
    }
}
pub(super) fn actual_chunk() {
    if let Some(probe) = ACTIVE.get() {
        increment(&probe.chunk);
    }
}
pub(super) fn actual_submission() {
    if let Some(probe) = ACTIVE.get() {
        increment(&probe.submitted);
    }
}
impl QualificationObservation {
    pub(crate) fn snapshot(&self) -> QualificationSnapshot {
        if let Ok(pid) = self.0.announced.lock().unwrap().try_recv() {
            assert!(pid > 1 && pid != std::process::id());
            assert_eq!(self.0.helper.swap(pid, SeqCst), 0);
        }
        let ready = self.0.ready.load(SeqCst);
        let elapsed = u64::try_from(self.0.origin.elapsed().as_millis()).unwrap();
        QualificationSnapshot {
            operation: self.0.operation.load(SeqCst),
            epoch: self.0.epoch.load(SeqCst),
            helper: self.0.helper.load(SeqCst),
            elapsed_since_ready_ms: if ready == 0 {
                0
            } else {
                elapsed.saturating_sub(self.0.ready_at_ms.load(SeqCst))
            },
            ready,
            pong: self.0.pong.load(SeqCst),
            empty: self.0.empty.load(SeqCst),
            chunk: self.0.chunk.load(SeqCst),
            submitted: self.0.submitted.load(SeqCst),
        }
    }
}
