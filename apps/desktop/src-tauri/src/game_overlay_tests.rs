//! Real room/voice lifetimes with a controllable HUD owner. No window, hotkey,
//! screen capture or physical audio device is created by this module.
use super::*;
use lanvox_net::{LocalEndpoint, NetError, NetworkAdapter, PeerTopologyEvent, TunnelPrivilegeMode};
use lanvox_proto::{NetworkMode, RoomTicket};
use std::sync::atomic::AtomicUsize;

struct TestAdapter(tokio::sync::broadcast::Sender<PeerTopologyEvent>);
#[async_trait::async_trait]
impl NetworkAdapter for TestAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Tailscale
    }
    async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        Ok(LocalEndpoint {
            peer_id: "hud-task-local".into(),
            virtual_addr: "127.0.0.1:0".parse().unwrap(),
            mode: self.mode(),
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: vec![],
        })
    }
    async fn disconnect(&self) -> Result<(), NetError> {
        Ok(())
    }
    fn subscribe_peers(&self) -> tokio::sync::broadcast::Receiver<PeerTopologyEvent> {
        self.0.subscribe()
    }
    async fn bind_datagram_socket(
        &self,
        _: u16,
    ) -> Result<Arc<dyn lanvox_net::AsyncDatagramSocket>, NetError> {
        Ok(Arc::new(
            lanvox_net::adapters::StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await?,
        ))
    }
}

struct Fixture {
    engine: Arc<LanVoxEngine>,
    manager: Arc<OverlayManager>,
    gate: Arc<AtomicBool>,
    ticket: RoomTicket,
}
impl Fixture {
    async fn joined() -> Self {
        let engine = Arc::new(LanVoxEngine::new(
            Arc::new(TestAdapter(tokio::sync::broadcast::channel(8).0)),
            Default::default(),
        ));
        let ticket = RoomTicket::generate(NetworkMode::Tailscale, "HUD task-owned fixture");
        engine.join_room(&ticket).await.unwrap();
        let manager = OverlayManager::new(engine.clone());
        let gate = Arc::new(AtomicBool::new(true));
        manager.set_lifecycle_gate(gate.clone());
        Self {
            engine,
            manager,
            gate,
            ticket,
        }
    }
    fn context(&self) -> String {
        self.manager
            .status()
            .context_id
            .expect("joined native room context")
    }
    async fn start_virtual_voice(&self) {
        self.engine
            .start_voice_session(
                &lanvox_transport::QuicIdentity::generate().unwrap(),
                vec![lanvox_core::TrustedVoicePeer {
                    peer_id: "unused-hud-task-peer".into(),
                    fingerprint: lanvox_transport::QuicIdentity::generate()
                        .unwrap()
                        .fingerprint(),
                }],
                lanvox_core::VoiceSessionConfig {
                    local_port: 0,
                    devices: None,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    async fn finish(self) {
        self.manager.shutdown();
        assert!(self.manager.status().cleanup_confirmed);
        self.engine.leave_room().await.unwrap();
    }
}

struct FakeControl {
    operation: Mutex<Option<Arc<OverlayOperation>>>,
    phase: Mutex<OverlayPhase>,
    arm_error: Mutex<Option<OverlayError>>,
    failure: Mutex<Option<OverlayError>>,
    finished: AtomicBool,
    join_allowed: AtomicBool,
    factory_calls: AtomicUsize,
    arm_calls: AtomicUsize,
    stop_calls: AtomicUsize,
    join_calls: AtomicUsize,
    drops: AtomicUsize,
}
impl FakeControl {
    fn new(phase: OverlayPhase) -> Arc<Self> {
        Arc::new(Self {
            operation: Mutex::default(),
            phase: Mutex::new(phase),
            arm_error: Mutex::default(),
            failure: Mutex::default(),
            finished: AtomicBool::new(false),
            join_allowed: AtomicBool::new(false),
            factory_calls: AtomicUsize::new(0),
            arm_calls: AtomicUsize::new(0),
            stop_calls: AtomicUsize::new(0),
            join_calls: AtomicUsize::new(0),
            drops: AtomicUsize::new(0),
        })
    }
    fn create(
        self: &Arc<Self>,
        operation: Arc<OverlayOperation>,
        gate: Arc<AtomicBool>,
    ) -> Box<dyn HudOwner> {
        self.factory_calls.fetch_add(1, Ordering::AcqRel);
        assert!(self.operation.lock().unwrap().replace(operation).is_none());
        Box::new(FakeOwner {
            control: self.clone(),
            gate,
        })
    }
    fn operation(&self) -> Arc<OverlayOperation> {
        self.operation.lock().unwrap().as_ref().unwrap().clone()
    }
    fn allow_join(&self) {
        self.finished.store(true, Ordering::Release);
        self.join_allowed.store(true, Ordering::Release);
    }
    fn count(counter: &AtomicUsize) -> usize {
        counter.load(Ordering::Acquire)
    }
}
struct FakeOwner {
    control: Arc<FakeControl>,
    gate: Arc<AtomicBool>,
}
impl HudOwner for FakeOwner {
    fn arm(&self) -> Result<(), OverlayError> {
        self.control.arm_calls.fetch_add(1, Ordering::AcqRel);
        if !self.gate.load(Ordering::Acquire) || !self.control.operation().is_current() {
            return Err(OverlayError::Retired);
        }
        self.control.arm_error.lock().unwrap().map_or(Ok(()), Err)
    }
    fn phase(&self) -> OverlayPhase {
        *self.control.phase.lock().unwrap()
    }
    fn failure(&self) -> Option<OverlayError> {
        *self.control.failure.lock().unwrap()
    }
    fn request_stop(&self) {
        self.control.stop_calls.fetch_add(1, Ordering::AcqRel);
        self.control.operation().retire();
    }
    fn is_finished(&self) -> bool {
        self.control.finished.load(Ordering::Acquire)
    }
    fn join_finished(&mut self) -> bool {
        self.control.join_calls.fetch_add(1, Ordering::AcqRel);
        self.control.finished.load(Ordering::Acquire)
            && self.control.join_allowed.load(Ordering::Acquire)
    }
}
impl Drop for FakeOwner {
    fn drop(&mut self) {
        self.control.operation().retire();
        self.control.drops.fetch_add(1, Ordering::AcqRel);
    }
}
fn open_fake(fixture: &Fixture, context: &str, control: &Arc<FakeControl>) -> OverlayStatus {
    fixture
        .manager
        .open_with(context, |operation, binding, gate| {
            assert!(fixture
                .engine
                .try_desktop_hud_projection(&binding)
                .is_some());
            Ok(control.create(operation, gate))
        })
        .unwrap()
}
fn stop_fake(fixture: &Fixture, control: &FakeControl) {
    control.allow_join();
    fixture.manager.shutdown();
    assert!(fixture.manager.status().cleanup_confirmed);
    assert_eq!(FakeControl::count(&control.drops), 1);
}

#[tokio::test]
async fn stale_same_ticket_room_context_is_rejected_before_factory() {
    let fixture = Fixture::joined().await;
    let old_context = fixture.context();
    let old_binding = fixture.engine.try_desktop_hud_binding().unwrap();
    fixture.engine.leave_room().await.unwrap();
    fixture.engine.join_room(&fixture.ticket).await.unwrap();
    assert_ne!(
        old_binding,
        fixture.engine.try_desktop_hud_binding().unwrap()
    );
    let calls = AtomicUsize::new(0);
    let error = fixture
        .manager
        .open_with(&old_context, |_, _, _| {
            calls.fetch_add(1, Ordering::AcqRel);
            Err(OverlayError::NativeInitialization)
        })
        .unwrap_err();
    assert_eq!(error, "overlay_context_changed");
    assert_eq!(calls.load(Ordering::Acquire), 0);
    let current = fixture.manager.status();
    assert_ne!(current.context_id.as_deref(), Some(old_context.as_str()));
    assert_eq!(current.phase, Phase::Disabled);
    assert!(current.operation_id.is_none());
    fixture.finish().await;
}

#[tokio::test]
async fn actual_voice_install_rejects_room_only_context_before_factory() {
    let fixture = Fixture::joined().await;
    let old_context = fixture.context();
    let old_binding = fixture.engine.try_desktop_hud_binding().unwrap();
    assert!(
        !fixture
            .engine
            .try_desktop_hud_projection(&old_binding)
            .unwrap()
            .voice_ready
    );
    fixture.start_virtual_voice().await;
    assert!(fixture
        .engine
        .try_desktop_hud_projection(&old_binding)
        .is_none());
    let calls = AtomicUsize::new(0);
    assert_eq!(
        fixture
            .manager
            .open_with(&old_context, |_, _, _| {
                calls.fetch_add(1, Ordering::AcqRel);
                Err(OverlayError::NativeInitialization)
            })
            .unwrap_err(),
        "overlay_context_changed"
    );
    assert_eq!(calls.load(Ordering::Acquire), 0);
    assert_ne!(fixture.context(), old_context);
    assert!(fixture.manager.status().operation_id.is_none());
    fixture.finish().await;
}

#[tokio::test]
async fn exact_late_close_cannot_retire_a_successor() {
    let fixture = Fixture::joined().await;
    let first = FakeControl::new(OverlayPhase::Visible);
    let first_status = open_fake(&fixture, &fixture.context(), &first);
    assert_eq!(first_status.phase, Phase::Opening);
    assert!(first_status.reason.is_none());
    assert!(first_status.exit_key.is_none());
    assert!(!first_status.cleanup_confirmed);
    let first_id = first_status.operation_id.unwrap();
    let first_operation = first.operation();
    let visible = fixture.manager.status();
    assert_eq!(visible.phase, Phase::Visible);
    assert_eq!(visible.exit_key, Some(EXIT_KEY));
    assert!(visible.reason.is_none());
    fixture.manager.close(&first_id);
    assert!(!first_operation.is_current());
    first.allow_join();
    assert!(fixture.manager.status().cleanup_confirmed);
    assert_eq!(FakeControl::count(&first.drops), 1);

    let second = FakeControl::new(OverlayPhase::Visible);
    let second_id = open_fake(&fixture, &fixture.context(), &second)
        .operation_id
        .unwrap();
    assert_ne!(first_id, second_id);
    let late = fixture.manager.close(&first_id);
    assert_eq!(late.phase, Phase::Visible);
    assert_eq!(late.operation_id.as_deref(), Some(second_id.as_str()));
    assert!(second.operation().is_current());
    assert_eq!(FakeControl::count(&second.stop_calls), 0);
    assert_eq!(FakeControl::count(&second.factory_calls), 1);
    stop_fake(&fixture, &second);
    fixture.finish().await;
}

#[tokio::test]
async fn synchronous_lifecycle_revoke_survives_false_true_between_polls_and_rotates_context() {
    let fixture = Fixture::joined().await;
    let old_context = fixture.context();
    let first = FakeControl::new(OverlayPhase::Visible);
    open_fake(&fixture, &old_context, &first);
    let old_operation = first.operation();
    fixture.gate.store(false, Ordering::Release);
    fixture.manager.revoke("session_inactive");
    // No owner tick or status refresh has run: synchronous revoke is the gate.
    assert!(!old_operation.is_current());
    assert!(FakeControl::count(&first.stop_calls) > 0);
    fixture.gate.store(true, Ordering::Release);
    let closing = fixture.manager.status();
    assert_eq!(closing.phase, Phase::Closing);
    assert!(!closing.cleanup_confirmed);
    let calls = AtomicUsize::new(0);
    assert_eq!(
        fixture
            .manager
            .open_with(&old_context, |_, _, _| {
                calls.fetch_add(1, Ordering::AcqRel);
                Err(OverlayError::NativeInitialization)
            })
            .unwrap_err(),
        "overlay_context_changed"
    );
    assert_eq!(calls.load(Ordering::Acquire), 0);
    first.allow_join();
    let clean = fixture.manager.status();
    assert!(clean.cleanup_confirmed);
    assert!(clean.operation_id.is_none());
    let fresh_context = clean.context_id.unwrap();
    assert_ne!(old_context, fresh_context);
    assert!(!old_operation.is_current());
    let successor = FakeControl::new(OverlayPhase::Visible);
    open_fake(&fixture, &fresh_context, &successor);
    assert!(successor.operation().is_current());
    assert!(!old_operation.is_current());
    stop_fake(&fixture, &successor);
    fixture.finish().await;
}

#[tokio::test]
async fn opening_timeout_retains_owner_until_finished_and_actual_join_confirmation() {
    let fixture = Fixture::joined().await;
    let context = fixture.context();
    let control = FakeControl::new(OverlayPhase::Opening);
    let id = open_fake(&fixture, &context, &control)
        .operation_id
        .unwrap();
    {
        let mut state = fixture.manager.state.lock().unwrap();
        let now = Instant::now();
        state.slot.as_mut().unwrap().started = now - OPEN_TIMEOUT - Duration::from_millis(1);
        fixture.manager.refresh(&mut state, now);
        assert!(state.slot.as_ref().unwrap().owner.is_some());
    }
    assert!(!control.operation().is_current());
    let pending = fixture.manager.status();
    assert_eq!(pending.phase, Phase::Closing);
    assert_eq!(pending.reason, Some("opening_timeout"));
    assert_eq!(pending.operation_id.as_deref(), Some(id.as_str()));
    assert!(!pending.cleanup_confirmed);
    assert_eq!(FakeControl::count(&control.drops), 0);
    let calls = AtomicUsize::new(0);
    assert_eq!(
        fixture
            .manager
            .open_with(&context, |_, _, _| {
                calls.fetch_add(1, Ordering::AcqRel);
                Err(OverlayError::NativeInitialization)
            })
            .unwrap_err(),
        "cleanup_unconfirmed"
    );
    assert_eq!(calls.load(Ordering::Acquire), 0);
    control.finished.store(true, Ordering::Release);
    let not_joined = fixture.manager.status();
    assert!(!not_joined.cleanup_confirmed);
    assert_eq!(not_joined.phase, Phase::Closing);
    assert_eq!(FakeControl::count(&control.drops), 0);
    assert!(FakeControl::count(&control.join_calls) > 0);
    control.join_allowed.store(true, Ordering::Release);
    let completed = fixture.manager.status();
    assert!(completed.cleanup_confirmed);
    assert_eq!(completed.phase, Phase::Failed);
    assert_eq!(completed.reason, Some("opening_timeout"));
    assert!(completed.operation_id.is_none());
    assert!(completed.exit_key.is_none());
    assert_eq!(FakeControl::count(&control.drops), 1);
    fixture.finish().await;
}

#[tokio::test]
async fn status_reads_and_lifecycle_recovery_never_open_or_start_voice() {
    let fixture = Fixture::joined().await;
    let old_context = fixture.context();
    for _ in 0..8 {
        let status = fixture.manager.status();
        assert_eq!(status.phase, Phase::Disabled);
        assert!(status.cleanup_confirmed);
        assert_eq!(status.context_id.as_deref(), Some(old_context.as_str()));
        assert!(status.operation_id.is_none());
        assert!(status.exit_key.is_none());
        assert!(fixture.manager.state.lock().unwrap().slot.is_none());
    }
    assert!(fixture.engine.voice_audio_channels().await.is_none());
    fixture.gate.store(false, Ordering::Release);
    fixture.manager.revoke("session_inactive");
    assert!(fixture.manager.status().context_id.is_none());
    fixture.gate.store(true, Ordering::Release);
    let recovered = fixture.manager.status();
    assert_ne!(recovered.context_id.as_deref(), Some(old_context.as_str()));
    assert_eq!(recovered.phase, Phase::Disabled);
    assert!(recovered.operation_id.is_none());
    assert!(fixture.manager.state.lock().unwrap().slot.is_none());
    assert!(fixture.engine.voice_audio_channels().await.is_none());
    fixture.finish().await;
}

#[tokio::test]
async fn factory_failure_retires_operation_and_reports_only_the_bounded_status_schema() {
    let fixture = Fixture::joined().await;
    let context = fixture.context();
    let operation = Mutex::new(None);
    let calls = AtomicUsize::new(0);
    let status = fixture
        .manager
        .open_with(&context, |op, _, _| {
            calls.fetch_add(1, Ordering::AcqRel);
            *operation.lock().unwrap() = Some(op);
            Err(OverlayError::HotkeyConflict)
        })
        .unwrap();
    assert_eq!(calls.load(Ordering::Acquire), 1);
    assert!(!operation.lock().unwrap().as_ref().unwrap().is_current());
    assert_eq!(status.phase, Phase::Failed);
    assert!(status.cleanup_confirmed);
    assert!(status.operation_id.is_none());
    assert!(status.exit_key.is_none());
    assert_eq!(
        serde_json::to_value(&status).unwrap(),
        serde_json::json!({
            "supported": true,
            "phase": "failed",
            "context_id": context,
            "operation_id": null,
            "exit_key": null,
            "reason": "hotkey_conflict",
            "cleanup_confirmed": true,
        })
    );
    assert!(fixture
        .manager
        .state
        .lock()
        .unwrap()
        .slot
        .as_ref()
        .unwrap()
        .owner
        .is_none());
    fixture.finish().await;
}

#[tokio::test]
async fn arm_failure_keeps_the_created_owner_for_cleanup_instead_of_dropping_it() {
    let fixture = Fixture::joined().await;
    let control = FakeControl::new(OverlayPhase::Opening);
    *control.arm_error.lock().unwrap() = Some(OverlayError::Render);
    let failed = open_fake(&fixture, &fixture.context(), &control);
    assert_eq!(failed.reason, Some("render_failed"));
    assert!(!failed.cleanup_confirmed);
    assert!(!control.operation().is_current());
    assert_eq!(FakeControl::count(&control.arm_calls), 1);
    assert_eq!(FakeControl::count(&control.drops), 0);
    assert!(fixture
        .manager
        .state
        .lock()
        .unwrap()
        .slot
        .as_ref()
        .unwrap()
        .owner
        .is_some());
    control.allow_join();
    assert!(fixture.manager.status().cleanup_confirmed);
    assert_eq!(FakeControl::count(&control.drops), 1);
    fixture.finish().await;
}

#[tokio::test]
async fn shutdown_permanently_denies_reopen_even_after_cleanup_and_gate_recovery() {
    let fixture = Fixture::joined().await;
    let old_context = fixture.context();
    let control = FakeControl::new(OverlayPhase::Visible);
    open_fake(&fixture, &old_context, &control);
    fixture.manager.shutdown();
    assert!(!control.operation().is_current());
    assert!(!fixture.manager.status().cleanup_confirmed);
    control.allow_join();
    assert!(fixture.manager.status().cleanup_confirmed);
    fixture.gate.store(false, Ordering::Release);
    fixture.gate.store(true, Ordering::Release);
    let calls = AtomicUsize::new(0);
    assert_eq!(
        fixture
            .manager
            .open_with(&old_context, |_, _, _| {
                calls.fetch_add(1, Ordering::AcqRel);
                Err(OverlayError::NativeInitialization)
            })
            .unwrap_err(),
        "lifecycle_unavailable"
    );
    assert_eq!(calls.load(Ordering::Acquire), 0);
    let status = fixture.manager.status();
    assert!(status.context_id.is_none());
    assert!(status.operation_id.is_none());
    assert!(status.exit_key.is_none());
    assert!(status.cleanup_confirmed);
    assert!(!control.operation().is_current());
    fixture.finish().await;
}
