use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use lanvox_net::{AsyncDatagramSocket, TunnelPrivilegeMode};
use tokio::time::timeout;

struct TestAdapter {
    mode: NetworkMode,
    events: broadcast::Sender<PeerTopologyEvent>,
    endpoint: RwLock<Option<LocalEndpoint>>,
    cached_peers: RwLock<Vec<PeerNodeInfo>>,
    connect_peer: Option<PeerNodeInfo>,
    fail_connect: AtomicBool,
    disconnected: AtomicUsize,
}

impl TestAdapter {
    fn new(mode: NetworkMode, capacity: usize) -> Self {
        let (events, _) = broadcast::channel(capacity);
        Self {
            mode,
            events,
            endpoint: RwLock::new(None),
            cached_peers: RwLock::new(Vec::new()),
            connect_peer: None,
            fail_connect: AtomicBool::new(false),
            disconnected: AtomicUsize::new(0),
        }
    }

    fn emit(&self, event: PeerTopologyEvent) {
        let mut peers = self.cached_peers.write().unwrap();
        match &event {
            PeerTopologyEvent::PeerJoined(peer) | PeerTopologyEvent::PeerUpdated(peer) => {
                peers.retain(|p| p.peer_id != peer.peer_id);
                peers.push(peer.clone());
            }
            PeerTopologyEvent::PeerLeft { peer_id } => peers.retain(|p| p.peer_id != *peer_id),
        }
        let _ = self.events.send(event);
    }
}

#[async_trait]
impl NetworkAdapter for TestAdapter {
    fn mode(&self) -> NetworkMode {
        self.mode
    }
    async fn connect(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        if self.fail_connect.load(Ordering::Relaxed) {
            return Err(NetError::Backend("test startup failure".into()));
        }
        assert_eq!(ticket.mode, self.mode);
        let endpoint = LocalEndpoint {
            peer_id: "local-test".into(),
            virtual_addr: "10.144.0.1:19443".parse().unwrap(),
            mode: self.mode,
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: vec!["tcp://0.0.0.0:45678".into()],
        };
        *self.endpoint.write().unwrap() = Some(endpoint.clone());
        if let Some(peer) = &self.connect_peer {
            self.emit(PeerTopologyEvent::PeerJoined(peer.clone()));
        }
        Ok(endpoint)
    }
    async fn disconnect(&self) -> Result<(), NetError> {
        self.disconnected.fetch_add(1, Ordering::Relaxed);
        *self.endpoint.write().unwrap() = None;
        self.cached_peers.write().unwrap().clear();
        Ok(())
    }
    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events.subscribe()
    }
    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
        Some(self.cached_peers.read().unwrap().clone())
    }
    async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        self.endpoint.read().unwrap().clone()
    }
    async fn bind_datagram_socket(&self, _: u16) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        Err(NetError::NotConnected)
    }
}

fn peer(id: &str, rtt: f32) -> PeerNodeInfo {
    PeerNodeInfo {
        peer_id: id.into(),
        virtual_addr: "10.144.0.2:19443".parse().unwrap(),
        is_direct_p2p: true,
        rtt_ms: rtt,
        route_cost: 1,
        next_hop_peer_id: None,
    }
}

async fn wait_snapshot(
    rx: &mut broadcast::Receiver<RoomSnapshot>,
    condition: impl Fn(&RoomSnapshot) -> bool,
) -> RoomSnapshot {
    timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(snapshot) if condition(&snapshot) => return snapshot,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(error) => panic!("snapshot channel closed: {error}"),
            }
        }
    })
    .await
    .expect("expected live snapshot")
}

#[tokio::test]
async fn snapshots_follow_peer_events_audio_and_room_lifecycle() {
    let mut backend = TestAdapter::new(NetworkMode::EasyTier, 64);
    backend.connect_peer = Some(peer("early-peer", 10.0));
    let adapter = Arc::new(backend);
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    let mut snapshots = engine.subscribe_snapshots();
    let joined = engine
        .create_room(
            "Squad".into(),
            NetworkMode::EasyTier,
            "Alice".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    assert_eq!(joined.ticket.as_ref().unwrap().room_name, "Squad");
    assert_eq!(
        RoomTicket::from_uri(joined.ticket_uri.as_deref().unwrap()).unwrap(),
        joined.ticket.clone().unwrap()
    );
    assert_eq!(
        joined.room_state.members["local-test"].display_name,
        "Alice"
    );
    assert_eq!(
        joined.peers,
        vec![peer("early-peer", 10.0)],
        "subscribe before startup and seed backend snapshot"
    );
    wait_snapshot(&mut snapshots, |s| s.ticket.is_some()).await;
    let mut updated = peer("early-peer", 27.5);
    updated.is_direct_p2p = false;
    updated.route_cost = 2;
    updated.next_hop_peer_id = Some("relay".into());
    adapter.emit(PeerTopologyEvent::PeerUpdated(updated.clone()));
    let live = wait_snapshot(&mut snapshots, |s| s.peers == vec![updated.clone()]).await;
    assert_eq!(live.room_state.members["early-peer"].metrics.rtt_ms, 27.5);
    assert!(!live.room_state.members["early-peer"].metrics.is_direct_p2p);
    let audio = engine.update_audio_state(true, true, NoiseSuppressionMode::DeepFilterNet3);
    assert!(audio.audio.muted && audio.audio.deafened);
    assert_eq!(
        audio.audio.noise_suppression,
        NoiseSuppressionMode::DeepFilterNet3
    );
    assert!(audio.room_state.members["local-test"].is_muted);
    assert_eq!(audio.room_state.members["local-test"].state_version, 2);
    let serialized = serde_json::to_string(&audio).unwrap();
    assert_eq!(
        serde_json::from_str::<RoomSnapshot>(&serialized).unwrap(),
        audio
    );
    wait_snapshot(&mut snapshots, |s| s.audio.muted && s.audio.deafened).await;
    adapter.emit(PeerTopologyEvent::PeerLeft {
        peer_id: "early-peer".into(),
    });
    let left = wait_snapshot(&mut snapshots, |s| s.ticket.is_some() && s.peers.is_empty()).await;
    assert_eq!(left.room_state.members.len(), 1);
    engine.leave_room().await.unwrap();
    let idle = wait_snapshot(&mut snapshots, |s| s.ticket.is_none()).await;
    assert!(
        idle.local_endpoint.is_none()
            && idle.peers.is_empty()
            && idle.room_state.members.is_empty()
    );
    assert!(idle.audio.muted, "audio preference survives leaving");
    assert_eq!(adapter.disconnected.load(Ordering::Relaxed), 1);
    adapter.emit(PeerTopologyEvent::PeerJoined(peer("stale", 1.0)));
    tokio::task::yield_now().await;
    assert!(
        engine.snapshot().peers.is_empty(),
        "old listener is stopped before leave returns"
    );
    engine.leave_room().await.unwrap();
    assert_eq!(adapter.disconnected.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_single_engine_switches_adapter_modes_and_rejects_bad_invites() {
    let easytier = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 64));
    let tailscale = Arc::new(TestAdapter::new(NetworkMode::Tailscale, 64));
    let docker = Arc::new(TestAdapter::new(NetworkMode::Docker, 64));
    let backends = (easytier.clone(), tailscale.clone(), docker.clone());
    let engine = LanVoxEngine::with_adapter_factory(EngineConfig::default(), move |mode| {
        let adapter: Arc<dyn NetworkAdapter> = match mode {
            NetworkMode::EasyTier => backends.0.clone(),
            NetworkMode::Tailscale => backends.1.clone(),
            NetworkMode::Docker => backends.2.clone(),
        };
        Ok(adapter)
    });
    engine
        .create_room(
            "First".into(),
            NetworkMode::EasyTier,
            "Alice".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    assert!(engine
        .join_room_uri("not-an-invite", "Alice".into())
        .await
        .is_err());
    assert_eq!(engine.snapshot().ticket.unwrap().room_name, "First");
    assert_eq!(easytier.disconnected.load(Ordering::Relaxed), 0);
    let ticket = RoomTicket::generate(NetworkMode::Tailscale, "Second");
    engine
        .join_room_uri(&ticket.to_uri().unwrap(), "Bob".into())
        .await
        .unwrap();
    assert_eq!(
        engine.snapshot().local_endpoint.unwrap().mode,
        NetworkMode::Tailscale
    );
    assert_eq!(easytier.disconnected.load(Ordering::Relaxed), 1);
    let snapshot = engine
        .create_room(
            "Third".into(),
            NetworkMode::Docker,
            "Carol".into(),
            vec![],
            Some("sfu.test:19443".into()),
        )
        .await
        .unwrap();
    assert_eq!(
        snapshot.topology.topology,
        MediaTopology::DockerSfu {
            sfu_addr: "sfu.test:19443".into()
        }
    );
    assert_eq!(tailscale.disconnected.load(Ordering::Relaxed), 1);
    engine.leave_room().await.unwrap();
    assert_eq!(docker.disconnected.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn failed_startup_cleans_session_and_broadcasts_failure() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    adapter.fail_connect.store(true, Ordering::Relaxed);
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    let mut snapshots = engine.subscribe_snapshots();
    assert!(engine
        .create_room(
            "Fail".into(),
            NetworkMode::EasyTier,
            "Alice".into(),
            vec![],
            None
        )
        .await
        .is_err());
    let failed = wait_snapshot(&mut snapshots, |s| {
        s.logs.last().is_some_and(|l| l.level == "error")
    })
    .await;
    assert!(failed.ticket.is_none() && failed.local_endpoint.is_none());
    assert_eq!(adapter.disconnected.load(Ordering::Relaxed), 1);
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn lagged_peer_receiver_resynchronizes_and_detects_endpoint_changes() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 1));
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    engine
        .create_room(
            "Lag".into(),
            NetworkMode::EasyTier,
            "Alice".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    let mut snapshots = engine.subscribe_snapshots();
    for n in 0..20 {
        adapter.emit(PeerTopologyEvent::PeerJoined(peer(
            &format!("peer-{n}"),
            n as f32,
        )));
    }
    let recovered = wait_snapshot(&mut snapshots, |s| s.peers.len() == 20).await;
    assert!(recovered
        .logs
        .iter()
        .any(|l| l.message.contains("resynchronized")));
    adapter
        .endpoint
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .virtual_addr = "10.144.1.99:19443".parse().unwrap();
    let moved = wait_snapshot(&mut snapshots, |s| {
        s.local_endpoint
            .as_ref()
            .is_some_and(|e| e.virtual_addr.ip().to_string() == "10.144.1.99")
    })
    .await;
    assert_eq!(moved.peers.len(), 20);
    engine.leave_room().await.unwrap();
}

#[test]
fn audio_snapshots_and_log_history_are_bounded() {
    let engine = LanVoxEngine::default();
    for n in 0..150 {
        engine.update_audio_state(n % 2 == 0, false, NoiseSuppressionMode::RnNoise);
    }
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.logs.len(), 100);
    assert!(snapshot
        .logs
        .iter()
        .all(|l| !l.message.contains("engine ready")));
    assert!(snapshot.ticket.is_none());
    let before = snapshot.logs;
    engine.update_audio_state(false, false, NoiseSuppressionMode::RnNoise);
    assert_eq!(
        engine.snapshot().logs,
        before,
        "no redundant snapshot/log for unchanged audio"
    );
}

#[test]
fn member_states_still_use_lww_versions() {
    let mut room = RoomState::default();
    let member = PeerMemberState {
        peer_id: "p".into(),
        display_name: "P".into(),
        is_muted: false,
        is_deafened: false,
        is_speaking: false,
        active_stream: None,
        metrics: PeerLinkMetrics::default(),
        state_version: 2,
    };
    assert!(room.merge_member_state(member.clone()));
    let mut stale = member.clone();
    stale.state_version = 1;
    assert!(!room.merge_member_state(stale));
    assert!(!room.merge_member_state(member.clone()));
    let mut newer = member;
    newer.state_version = 3;
    newer.is_muted = true;
    assert!(room.merge_member_state(newer));
    assert!(room.members["p"].is_muted);
}

#[tokio::test]
async fn real_easy_tier_rooms_push_live_snapshots_and_switch_to_docker() {
    let host = LanVoxEngine::default();
    let guest = LanVoxEngine::default();
    let mut host_events = host.subscribe_snapshots();
    let created = host
        .create_room(
            "Real room".into(),
            NetworkMode::EasyTier,
            "Alice".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    let endpoint = created.local_endpoint.as_ref().unwrap();
    assert_eq!(
        created.room_state.members[&endpoint.peer_id].display_name,
        "Alice"
    );
    let listener = endpoint
        .listen_urls
        .iter()
        .find(|url| url.starts_with("tcp://[::1]:"))
        .unwrap();
    let mut ticket = created.ticket.unwrap();
    ticket.bootstrap_peers = vec![listener.clone()];
    let joined = guest
        .join_room_uri(&ticket.to_uri().unwrap(), "Bob".into())
        .await
        .unwrap();
    let guest_id = joined.local_endpoint.unwrap().peer_id;
    let live = timeout(Duration::from_secs(40), async {
        loop {
            if let Ok(snapshot) = host_events.recv().await {
                if snapshot.peers.iter().any(|p| p.peer_id == guest_id) {
                    break snapshot;
                }
            }
        }
    })
    .await
    .expect("real overlay peer pushes room snapshot");
    assert!(
        live.peers
            .iter()
            .find(|p| p.peer_id == guest_id)
            .unwrap()
            .is_direct_p2p
    );
    assert!(live.room_state.members.contains_key(&guest_id));
    guest.leave_room().await.unwrap();
    timeout(Duration::from_secs(40), async {
        loop {
            if let Ok(snapshot) = host_events.recv().await {
                if snapshot.ticket.is_some()
                    && snapshot.peers.is_empty()
                    && snapshot
                        .logs
                        .iter()
                        .any(|l| l.message.starts_with("Peer left:"))
                {
                    break;
                }
            }
        }
    })
    .await
    .expect("real overlay departure pushes room snapshot");
    let switched = host
        .create_room(
            "Docker room".into(),
            NetworkMode::Docker,
            "Alice".into(),
            vec![],
            Some("127.0.0.1:19443".into()),
        )
        .await
        .unwrap();
    assert_eq!(switched.local_endpoint.unwrap().mode, NetworkMode::Docker);
    assert!(switched.peers.is_empty());
    assert_eq!(switched.room_state.members.len(), 1);
    host.leave_room().await.unwrap();
}
