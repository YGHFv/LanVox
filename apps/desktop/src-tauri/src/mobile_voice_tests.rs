use super::*;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use tokio::sync::mpsc;

#[derive(Clone)]
struct Lease {
    id: u64,
    generation: u64,
    alive: Arc<std::sync::atomic::AtomicBool>,
}
struct FakeCore {
    next: AtomicU64,
    current: Mutex<Option<Lease>>,
    starts: Mutex<Vec<u64>>,
    stops: Mutex<Vec<u64>>,
    status: watch::Sender<u64>,
}
impl FakeCore {
    fn new() -> Arc<Self> {
        let (status, _) = watch::channel(0);
        Arc::new(Self {
            next: AtomicU64::new(0),
            current: Mutex::new(None),
            starts: Mutex::new(vec![]),
            stops: Mutex::new(vec![]),
            status,
        })
    }
    fn changed(&self) {
        self.status.send_modify(|value| *value += 1);
    }
}
impl VoiceBackend for FakeCore {
    type Lease = Lease;
    type Generation = u64;
    type Status = u64;
    fn reserve(&self, generation: u64) -> Task<'_, Result<Lease, String>> {
        Box::pin(async move {
            let lease = Lease {
                id: self.next.fetch_add(1, Ordering::SeqCst) + 1,
                generation,
                alive: Arc::new(true.into()),
            };
            if let Some(old) = self.current.lock().unwrap().replace(lease.clone()) {
                old.alive.store(false, Ordering::SeqCst);
            }
            self.changed();
            Ok(lease)
        })
    }
    fn id(&self, lease: &Lease) -> NativeVoiceId {
        NativeVoiceId {
            generation: format!("{:032x}", lease.generation),
            operation: lease.id.to_string(),
        }
    }
    fn current(&self, lease: &Lease) -> bool {
        lease.alive.load(Ordering::SeqCst)
            && self
                .current
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|current| current.id == lease.id)
    }
    fn revoke(&self, lease: &Lease, _: VoiceInterruptionReason) {
        if lease.alive.swap(false, Ordering::SeqCst) {
            self.changed();
        }
    }
    fn presence(&self, _: &Lease) -> Task<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn start(&self, lease: &Lease) -> Task<'_, Result<(), String>> {
        let lease = lease.clone();
        Box::pin(async move {
            if !self.current(&lease) {
                return Err("stale".into());
            }
            self.starts.lock().unwrap().push(lease.id);
            Ok(())
        })
    }
    fn stop(&self, lease: &Lease) -> Task<'_, ()> {
        let id = lease.id;
        Box::pin(async move {
            self.stops.lock().unwrap().push(id);
        })
    }
    fn statuses(&self) -> watch::Receiver<u64> {
        self.status.subscribe()
    }
}
struct Prepared {
    id: NativeVoiceId,
    ready: oneshot::Sender<()>,
}
struct FakeNative {
    prepares: mpsc::Sender<Prepared>,
    stops: Mutex<Vec<NativeVoiceId>>,
    live_waiters: Arc<AtomicUsize>,
    fail_stop: std::sync::atomic::AtomicBool,
}
struct Waiter(Arc<AtomicUsize>);
impl Drop for Waiter {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
impl NativeVoice for FakeNative {
    fn prepare(&self, id: NativeVoiceId) -> Task<'_, Result<(), String>> {
        Box::pin(async move {
            self.live_waiters.fetch_add(1, Ordering::SeqCst);
            let _waiter = Waiter(self.live_waiters.clone());
            let (ready, receiver) = oneshot::channel();
            self.prepares
                .send(Prepared { id, ready })
                .await
                .map_err(|_| "fake_closed")?;
            receiver.await.map_err(|_| "fake_canceled".into())
        })
    }
    fn stop(&self, id: NativeVoiceId) -> Task<'_, Result<(), String>> {
        Box::pin(async move {
            self.stops.lock().unwrap().push(id);
            if self.fail_stop.load(Ordering::SeqCst) {
                Err("fake_failed".into())
            } else {
                Ok(())
            }
        })
    }
}
fn fixture() -> (
    Arc<VoiceSupervisor<FakeCore>>,
    Arc<FakeCore>,
    Arc<FakeNative>,
    mpsc::Receiver<Prepared>,
) {
    let core = FakeCore::new();
    let (prepares, receiver) = mpsc::channel(16);
    let native = Arc::new(FakeNative {
        prepares,
        stops: Mutex::new(vec![]),
        live_waiters: Arc::default(),
        fail_stop: false.into(),
    });
    let supervisor = VoiceSupervisor::new(core.clone(), native.clone());
    (supervisor, core, native, receiver)
}
async fn next(receiver: &mut mpsc::Receiver<Prepared>) -> Prepared {
    tokio::time::timeout(Duration::from_secs(2), receiver.recv())
        .await
        .unwrap()
        .unwrap()
}
async fn settled(predicate: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !predicate() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
fn event(id: &NativeVoiceId, reason: &str) -> serde_json::Value {
    serde_json::json!({"generation":id.generation,"operation":id.operation,"kind":"interrupted","reason":reason})
}

#[tokio::test]
async fn leave_cancels_permission_waiter_and_dispatches_exact_stop() {
    let (owner, core, native, mut receives) = fixture();
    let start = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(1).await }
    });
    let prepared = next(&mut receives).await;
    let transition = owner.transition();
    assert!(!core
        .current
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .alive
        .load(Ordering::SeqCst));
    assert!(owner.start(2).await.is_err());
    assert!(start.await.unwrap().is_err());
    settled(|| native.stops.lock().unwrap().contains(&prepared.id)).await;
    assert!(prepared.ready.send(()).is_err());
    assert_eq!(native.live_waiters.load(Ordering::SeqCst), 0);
    assert!(core.starts.lock().unwrap().is_empty());
    drop(transition);
    owner.shutdown();
}

#[tokio::test]
async fn caller_drop_retires_native_work_without_a_js_callback() {
    let (owner, core, native, mut receives) = fixture();
    let start = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(7).await }
    });
    let prepared = next(&mut receives).await;
    start.abort();
    let _ = start.await;
    settled(|| native.stops.lock().unwrap().contains(&prepared.id)).await;
    assert!(prepared.ready.send(()).is_err());
    assert!(core.starts.lock().unwrap().is_empty());
    owner.shutdown();
}

#[tokio::test]
async fn replacement_and_late_native_events_do_not_stop_new_operation() {
    let (owner, core, native, mut receives) = fixture();
    let first = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(1).await }
    });
    let old = next(&mut receives).await;
    let second = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(1).await }
    });
    let new = next(&mut receives).await;
    assert!(first.await.unwrap().is_err());
    assert!(old.ready.send(()).is_err());
    new.ready.send(()).unwrap();
    second.await.unwrap().unwrap();
    owner.native_event(event(&old.id, "service_destroyed"));
    assert!(core
        .current
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .alive
        .load(Ordering::SeqCst));
    assert!(!native.stops.lock().unwrap().contains(&new.id));
    owner.native_event(event(&new.id, "focus_transient"));
    // Revocation is synchronous, not dependent on the worker being scheduled.
    assert!(!core
        .current
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .alive
        .load(Ordering::SeqCst));
    settled(|| native.stops.lock().unwrap().contains(&new.id)).await;
    assert_eq!(*core.starts.lock().unwrap(), vec![2]);
    owner.shutdown();
}

#[tokio::test]
async fn malformed_event_cannot_revoke_and_core_failure_cleans_native_owner() {
    let (owner, core, native, mut receives) = fixture();
    let start = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(3).await }
    });
    let prepared = next(&mut receives).await;
    prepared.ready.send(()).unwrap();
    start.await.unwrap().unwrap();
    for payload in [
        event(&prepared.id, "gain"),
        serde_json::json!({"generation":prepared.id.generation,"operation":"01","kind":"interrupted","reason":"focus_loss"}),
    ] {
        owner.native_event(payload);
    }
    let lease = core.current.lock().unwrap().clone().unwrap();
    assert!(core.current(&lease));
    core.revoke(&lease, VoiceInterruptionReason::DeviceError);
    settled(|| native.stops.lock().unwrap().contains(&prepared.id)).await;
    owner.shutdown();
}

#[tokio::test]
async fn native_cleanup_failure_prevents_uncertain_replacement() {
    let (owner, _core, native, mut receives) = fixture();
    let first = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(1).await }
    });
    let old = next(&mut receives).await;
    native.fail_stop.store(true, Ordering::SeqCst);
    owner.cancel(VoiceInterruptionReason::Canceled);
    assert!(first.await.unwrap().is_err());
    settled(|| native.stops.lock().unwrap().contains(&old.id)).await;
    settled(|| owner.state.lock().unwrap().closed).await;
    assert!(owner.start(2).await.is_err());
    owner.shutdown();
}

#[tokio::test]
async fn rust_channel_callback_revokes_before_return_and_coalesces_event_burst() {
    let (owner, core, native, mut receives) = fixture();
    let start = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(4).await }
    });
    let prepared = next(&mut receives).await;
    prepared.ready.send(()).unwrap();
    start.await.unwrap().unwrap();
    let weak = Arc::downgrade(&owner);
    let channel = tauri::ipc::Channel::<serde_json::Value>::new(move |body| {
        if let Some(owner) = weak.upgrade() {
            owner.native_body(body);
        }
        Ok(())
    });
    channel
        .send(serde_json::json!({"padding":"x".repeat(600)}))
        .unwrap();
    assert!(core
        .current
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .alive
        .load(Ordering::SeqCst));
    for _ in 0..1024 {
        channel.send(event(&prepared.id, "focus_duck")).unwrap();
    }
    assert!(!core
        .current
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .alive
        .load(Ordering::SeqCst));
    settled(|| native.stops.lock().unwrap().contains(&prepared.id)).await;
    assert_eq!(native.live_waiters.load(Ordering::SeqCst), 0);
    assert!(owner.state.lock().unwrap().desired.is_none());
    // The same process channel accepts an explicit replacement, never auto-resume.
    let resumed = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(5).await }
    });
    let fresh = next(&mut receives).await;
    fresh.ready.send(()).unwrap();
    resumed.await.unwrap().unwrap();
    channel.send(event(&prepared.id, "focus_loss")).unwrap();
    assert!(core
        .current
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .alive
        .load(Ordering::SeqCst));
    owner.shutdown();
}

#[tokio::test]
async fn shutdown_revokes_and_dispatches_scoped_stop_synchronously() {
    let (owner, core, native, mut receives) = fixture();
    let start = tokio::spawn({
        let owner = owner.clone();
        async move { owner.start(1).await }
    });
    let prepared = next(&mut receives).await;
    owner.shutdown();
    assert!(native.stops.lock().unwrap().contains(&prepared.id));
    assert!(!core
        .current
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .alive
        .load(Ordering::SeqCst));
    assert!(owner.start(2).await.is_err());
    assert!(start.await.unwrap().is_err());
}
