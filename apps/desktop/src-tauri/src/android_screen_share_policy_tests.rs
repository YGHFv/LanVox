// Child of android_screen_share::native. Java scheduling only is controlled;
// actual core room/voice/stream, manager and ingress, with devices=None.
use super::*;
use lanvox_net::{adapters::StdUdpDatagramSocket, AsyncDatagramSocket, LocalEndpoint,
    NetError, NetworkAdapter, PeerNodeInfo, PeerTopologyEvent, TunnelPrivilegeMode};
use lanvox_proto::{NetworkMode, RoomTicket};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::AtomicUsize;

struct LocalAdapter { events: tokio::sync::broadcast::Sender<PeerTopologyEvent> }
#[async_trait::async_trait]
impl NetworkAdapter for LocalAdapter {
    fn mode(&self) -> NetworkMode { NetworkMode::Tailscale }
    async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        Ok(LocalEndpoint { peer_id: "projection-policy-local".into(),
            virtual_addr: (Ipv4Addr::LOCALHOST, 19443).into(), mode: self.mode(),
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun, listen_urls: vec![] })
    }
    async fn disconnect(&self) -> Result<(), NetError> { Ok(()) }
    fn subscribe_peers(&self) -> tokio::sync::broadcast::Receiver<PeerTopologyEvent> { self.events.subscribe() }
    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> { Some(vec![]) }
    async fn bind_datagram_socket(&self, port: u16) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        Ok(Arc::new(StdUdpDatagramSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await?))
    }
}
#[derive(Default)]
struct JavaScheduling { fail: AtomicBool, returned: AtomicUsize, stops: AtomicUsize }
impl NativeProjection for JavaScheduling {
    fn prepare(&self, _: String, _: AndroidScreenShareConfig) -> NativeTask<'_, Result<(), ()>> {
        Box::pin(async move {
            let result = if self.fail.load(Ordering::Acquire) { Err(()) } else { Ok(()) };
            self.returned.fetch_add(1, Ordering::AcqRel);
            result
        })
    }
    fn stop(&self, _: String) -> NativeTask<'_, ()> {
        Box::pin(async move { self.stops.fetch_add(1, Ordering::AcqRel); })
    }
}
struct Fixture {
    manager: Arc<AndroidScreenShareManager>, engine: Arc<LanVoxEngine>, java: Arc<JavaScheduling>,
}
impl Fixture {
    async fn new() -> Self {
        let engine = Arc::new(LanVoxEngine::new(Arc::new(LocalAdapter {
            events: tokio::sync::broadcast::channel(16).0,
        }), Default::default()));
        engine.join_room(&RoomTicket::generate(NetworkMode::Tailscale, "projection policy")).await.unwrap();
        let identity = lanvox_transport::QuicIdentity::generate().unwrap();
        let other = lanvox_transport::QuicIdentity::generate().unwrap();
        engine.start_voice_session(&identity, vec![lanvox_core::TrustedVoicePeer {
            peer_id: "unused-projection-policy-peer".into(), fingerprint: other.fingerprint(),
        }], lanvox_core::VoiceSessionConfig { local_port: 0, devices: None, ..Default::default() }).await.unwrap();
        let manager = AndroidScreenShareManager::new(engine.clone(), Arc::new(Mutex::new(ScreenShareManager::default())));
        let java = Arc::new(JavaScheduling::default());
        // Omit setup's repeating timer; drive actual supervise at exact barriers.
        assert!(manager.native.set(java.clone()).is_ok());
        // The real voice task can briefly hold the core write lock. Status uses
        // try_read and conservatively reports unavailable until it is released.
        progress(|| manager.status().can_start).await;
        Self { manager, engine, java }
    }
    fn config(&self) -> AndroidScreenShareConfig {
        AndroidScreenShareConfig { context_id: self.manager.status().context_id.unwrap(),
            max_width: 160, max_height: 90, target_fps: 15 }
    }
    fn start(&self) -> String { self.manager.start(self.config()).unwrap().operation_id.unwrap() }
    async fn finish(&self, id: &str) {
        self.manager.stop(id);
        self.manager.closed(id); // explicit original Java owner/picker completion witness
        supervise_until(&self.manager, || {
            let status = self.manager.status();
            status.cleanup_confirmed && status.phase == "stopped"
        }).await;
        self.engine.leave_room().await.unwrap();
    }
}
async fn progress(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate() { tokio::task::yield_now().await; }
    }).await.expect("actual scheduling did not complete within bound");
}
async fn supervise_until(manager: &AndroidScreenShareManager, mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate() {
            manager.supervise().await;
            if !predicate() { tokio::task::yield_now().await; }
        }
    }).await.expect("native cleanup/join did not complete within bound");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_owner_blocks_start_status_until_original_owner_is_cleared() {
    let f = Fixture::new().await;
    let config = f.config();
    f.manager.screen.lock().unwrap().android_operation = Some("other-owner".into());
    assert!(!f.manager.status().can_start);
    assert_eq!(f.manager.start(config).err().as_deref(), Some("cleanup_unconfirmed"));
    f.manager.screen.lock().unwrap().android_operation = None;
    assert!(f.manager.status().can_start);
    f.engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_stop_requires_java_ack_and_finishes_stopped_without_failure_reason() {
    let f = Fixture::new().await;
    let id = f.start();
    let stopped = f.manager.stop(&id);
    assert_eq!(stopped.phase, "stopping"); assert_eq!(stopped.reason, None);
    // Kotlin may observe the revoked root before its queued stop executes.
    // Its watchdog and a late preparation rejection must not turn stop into failure.
    f.manager.operation(&id).unwrap().revoke(Some("context_changed"));
    f.manager.operation(&id).unwrap().revoke(Some("owner_failed"));
    f.manager.supervise().await;
    let pending = f.manager.status();
    assert!(!pending.cleanup_confirmed && !pending.can_start);
    assert!(f.manager.start(f.config()).is_err());
    progress(|| f.java.stops.load(Ordering::Acquire) == 1).await;
    f.manager.closed(&id);
    supervise_until(&f.manager, || {
        let status = f.manager.status();
        status.cleanup_confirmed && status.phase == "stopped"
    }).await;
    let done = f.manager.status();
    assert_eq!(done.phase, "stopped"); assert_eq!(done.reason, None);
    assert!(done.cleanup_confirmed && done.can_start);
    assert!(f.manager.screen.lock().unwrap().android_operation.is_none());
    f.engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_stop_preserves_failure_already_recorded_for_original_operation() {
    let f = Fixture::new().await;
    let id = f.start();
    f.manager.operation(&id).unwrap().revoke(Some("surface_failed"));
    f.manager.stop(&id);
    f.manager.operation(&id).unwrap().revoke(Some("context_changed"));
    f.manager.closed(&id);
    supervise_until(&f.manager, || {
        let status = f.manager.status();
        status.cleanup_confirmed && status.phase == "failed"
    }).await;
    let status = f.manager.status();
    assert_eq!(status.phase, "failed");
    assert_eq!(status.reason.as_deref(), Some("surface_failed"));
    f.engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notification_stop_freezes_cause_before_late_owner_callback() {
    let f = Fixture::new().await;
    let id = f.start();
    f.manager.revoke_id(&id, 9);
    f.manager.revoke_id(&id, 2);
    f.manager.closed(&id);
    supervise_until(&f.manager, || {
        let status = f.manager.status();
        status.cleanup_confirmed && status.phase == "stopped"
    }).await;
    assert_eq!(f.manager.status().reason, None);
    f.engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_capture_error_cannot_fail_a_new_consent_reservation() {
    let f = Fixture::new().await;
    f.manager.screen.lock().unwrap().last_telemetry.last_error = Some("old capture failure".into());
    let id = f.start(); f.manager.supervise().await;
    let status = f.manager.status();
    assert_eq!(status.phase, "consent_pending"); assert_eq!(status.reason, None);
    assert_eq!(status.publication, "waiting_idr");
    assert!(!status.cleanup_confirmed && !status.can_start);
    assert!(f.manager.operation(&id).unwrap().root.fence().is_current());
    f.finish(&id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_reservations_have_one_owner_and_successor_has_fresh_id() {
    let f = Fixture::new().await;
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let config = f.config();
    let mut tasks = vec![];
    for _ in 0..2 {
        let (manager, config, barrier) = (f.manager.clone(), config.clone(), barrier.clone());
        tasks.push(tokio::task::spawn_blocking(move || { barrier.wait(); manager.start(config) }));
    }
    barrier.wait();
    let mut successes = vec![];
    let mut rejected = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(status) => successes.push(status.operation_id.unwrap()),
            Err(reason) => { assert_eq!(reason, "cleanup_unconfirmed"); rejected += 1; }
        }
    }
    assert_eq!(successes.len(), 1); assert_eq!(rejected, 1);
    let old = &successes[0];
    f.manager.stop(old);
    f.manager.closed(old);
    supervise_until(&f.manager, || f.manager.status().can_start).await;
    let next = f.start();
    assert_ne!(&next, old); assert_eq!(next.len(), 32);
    assert!(next.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    f.finish(&next).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduling_error_is_not_java_cleanup_ack_and_cannot_allow_restart() {
    let f = Fixture::new().await;
    f.java.fail.store(true, Ordering::Release);
    let id = f.start();
    let op = f.manager.operation(&id).unwrap();
    progress(|| op.state.lock().unwrap().reason == Some("owner_failed")).await;
    assert_eq!(f.java.returned.load(Ordering::Acquire), 1);
    f.manager.supervise().await;
    let status = f.manager.status();
    assert!(!status.cleanup_confirmed && !status.can_start);
    assert!(!op.java_closed.load(Ordering::Acquire));
    assert_eq!(status.reason.as_deref(), Some("owner_failed"));
    assert!(matches!(f.manager.start(f.config()), Err(reason) if reason == "cleanup_unconfirmed"));
    for _ in 0..3 { f.manager.supervise().await; assert!(!f.manager.status().cleanup_confirmed); }
    f.manager.closed(&id);
    supervise_until(&f.manager, || f.manager.status().can_start).await;
    assert!(f.manager.status().cleanup_confirmed && f.manager.status().can_start);
    f.engine.leave_room().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_old_owner_closed_and_stop_cannot_clear_successor() {
    let f = Fixture::new().await;
    let old = f.start();
    f.manager.stop(&old);
    f.manager.closed(&old);
    supervise_until(&f.manager, || f.manager.status().can_start).await;
    let next = f.start();
    f.manager.closed(&old); f.manager.stop(&old); f.manager.drop_ticket(&old, 1);
    f.manager.supervise().await;
    let status = f.manager.status();
    assert_eq!(status.operation_id.as_deref(), Some(next.as_str()));
    assert_eq!(status.phase, "consent_pending"); assert_eq!(status.reason, None);
    assert!(!status.cleanup_confirmed && !status.can_start);
    assert!(f.manager.operation(&next).unwrap().root.fence().is_current());
    assert_eq!(f.manager.screen.lock().unwrap().android_operation.as_deref(), Some(next.as_str()));
    f.finish(&next).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exact_nonce_wrong_generation_consumes_original_and_wrong_nonce_preserves_it() {
    let f = Fixture::new().await;
    let id = f.start();
    assert!(f.manager.ready(&id, 1, 160, 90).unwrap());
    let nonce = f.manager.reserve(&id, 1).unwrap().unwrap();
    assert!(f.manager.consume(&id, 1, nonce + 1).unwrap().is_none());
    assert!(f.manager.reserve(&id, 1).unwrap().is_none());
    assert!(f.manager.consume(&id, 2, nonce).is_err());
    let next = f.manager.reserve(&id, 1).unwrap().unwrap();
    assert_ne!(nonce, next);
    f.manager.drop_ticket(&id, nonce);
    assert!(f.manager.reserve(&id, 1).unwrap().is_none());
    let ticket = f.manager.consume(&id, 1, next).unwrap().unwrap();
    let layout = AndroidRgbaLayout { size: CaptureSize { width: 160, height: 90 },
        row_stride: 160 * 4, pixel_stride: 4, offset: 0 };
    // Manager returns failure to the JNI boundary; boundary revocation itself
    // is tested separately by android_projection_jni_tests, not faked here.
    assert!(f.manager.submit(&id, ticket, layout, &[0; 8], 1_000_000).is_err());
    // The production ingress deliberately uses a non-blocking state lock from
    // the JNI callback. A submission may report a dropped frame; production
    // then closes that Image, and a later callback supplies a new Image and a
    // fresh single-use ticket. Model those later frames with the same synthetic
    // pixels here, keeping the policy assertion independent from scheduling
    // while retaining a bounded wait for an actually accepted frame.
    let accepted = tokio::time::timeout(Duration::from_secs(3), async {
        for attempt in 0..128_u64 {
            let Some(valid_nonce) = f.manager.reserve(&id, 1).unwrap() else {
                tokio::task::yield_now().await;
                continue;
            };
            let valid = f.manager.consume(&id, 1, valid_nonce).unwrap().unwrap();
            let timestamp = 2_000_000 + attempt * 100_000_000;
            match f.manager.submit(&id, valid, layout, &vec![127; 160 * 90 * 4], timestamp) {
                Ok(true) => return true,
                Ok(false) => tokio::task::yield_now().await,
                Err(error) => panic!("valid Android frame rejected: {error:?}"),
            }
        }
        false
    })
    .await
    .expect("valid Android frame submission timed out");
    assert!(accepted, "valid Android frame was never accepted");
    f.finish(&id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resize_preserves_old_ticket_until_drop_and_never_rebinds_it_to_new_epoch() {
    async fn reserve_current(f: &Fixture, id: &str, generation: u64) -> u64 {
        let mut reserved = None;
        // The real encoder polls the same ingress state. A nonblocking reserve
        // may return None while it holds that lock; require eventual success
        // within the existing bound without changing operation or generation.
        progress(|| {
            let op = f.manager.operation(id).expect("original operation disappeared");
            assert!(f.manager.current(&op));
            assert!(op.gate.terminal_reason().is_none());
            assert_eq!(op.state.lock().unwrap().generation, generation);
            reserved = f.manager.reserve(id, generation).expect("current reservation failed");
            reserved.is_some()
        }).await;
        reserved.expect("current generation ticket was never reserved")
    }
    let f = Fixture::new().await;
    let id = f.start();
    assert!(f.manager.ready(&id, 1, 160, 90).unwrap());
    let nonce = reserve_current(&f, &id, 1).await;
    let next = f.manager.resize(&id, 1).unwrap().unwrap();
    assert_eq!(next, 2);
    assert!(!f.manager.status().telemetry.preview_valid);
    assert!(f.manager.ready(&id, next, 90, 90).unwrap());
    assert!(f.manager.reserve(&id, next).unwrap().is_none());
    let old = f.manager.consume(&id, 1, nonce).unwrap().unwrap();
    assert!(!f.manager.submit(&id, old, AndroidRgbaLayout {
        size: CaptureSize { width: 160, height: 90 }, row_stride: 160 * 4,
        pixel_stride: 4, offset: 0,
    }, &vec![255; 160 * 90 * 4], 1_000_000).unwrap());
    assert!(f.manager.reserve(&id, 1).unwrap().is_none());
    let fresh = reserve_current(&f, &id, next).await;
    assert_ne!(fresh, nonce);
    f.manager.drop_ticket(&id, nonce);
    assert!(f.manager.reserve(&id, next).unwrap().is_none());
    f.manager.drop_ticket(&id, fresh);
    assert_eq!(f.manager.status().surface_generation.as_deref(), Some("2"));
    f.finish(&id).await;
}
