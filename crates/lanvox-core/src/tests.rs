use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use lanvox_net::{AsyncDatagramSocket, TunnelPrivilegeMode};
use tokio::time::timeout;

#[path = "hud_projection_tests.rs"]
mod desktop_hud_projection_tests;
#[path = "local_stream_retirement_tests.rs"]
mod local_stream_retirement_tests;
#[path = "native_screen_share_tests.rs"]
mod native_screen_share_tests;

struct TestAdapter {
    mode: NetworkMode,
    events: broadcast::Sender<PeerTopologyEvent>,
    endpoint: RwLock<Option<LocalEndpoint>>,
    cached_peers: RwLock<Vec<PeerNodeInfo>>,
    connect_peer: Option<PeerNodeInfo>,
    fail_connect: AtomicBool,
    disconnected: AtomicUsize,
    listen_urls: Vec<String>,
    connected_tickets: RwLock<Vec<RoomTicket>>,
    pause_disconnect_once: AtomicBool,
    disconnect_started: tokio::sync::Notify,
}

#[tokio::test]
async fn unreachable_voice_dial_does_not_hold_room_session_lock() {
    let mut backend = TestAdapter::new(NetworkMode::EasyTier, 16);
    backend.listen_urls.clear();
    let engine = Arc::new(LanVoxEngine::new(
        Arc::new(backend),
        EngineConfig::default(),
    ));
    engine
        .create_room(
            "retry".into(),
            NetworkMode::EasyTier,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    let identity = lanvox_transport::QuicIdentity::generate().unwrap();
    engine
        .start_voice_session(
            &identity,
            vec![TrustedVoicePeer {
                peer_id: "remote".into(),
                fingerprint: [7; 32],
            }],
            VoiceSessionConfig {
                local_port: 0,
                ..VoiceSessionConfig::default()
            },
        )
        .await
        .unwrap();
    // Keep this UDP port open without replying so there is no ICMP refusal and
    // the QUIC handshake stays pending while the lock assertion runs.
    let sink = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let remote = sink.local_addr().unwrap();
    let dial_engine = engine.clone();
    let dial = tokio::spawn(async move { dial_engine.connect_voice_peer("remote", remote).await });
    let mut initial = [0_u8; 2048];
    timeout(Duration::from_secs(3), sink.recv_from(&mut initial))
        .await
        .expect("QUIC initial is sent before checking the room mutex")
        .unwrap();
    assert!(
        !dial.is_finished(),
        "black-hole peer should still be handshaking"
    );
    let guard = timeout(Duration::from_millis(250), engine.session.lock())
        .await
        .expect("pending peer dial must not block room controls or leave");
    drop(guard);
    engine.leave_room().await.unwrap();
    assert!(
        timeout(Duration::from_secs(3), dial)
            .await
            .unwrap()
            .unwrap()
            .is_err(),
        "shutdown invalidates an owned dialer"
    );
}

#[test]
fn host_hint_budget_keeps_public_ipv6_and_lan_candidates_with_many_relays() {
    let configured: Vec<_> = (1..=24)
        .map(|port| format!("tcp://relay.example:{port}"))
        .collect();
    let public: Vec<_> = (1..=8)
        .map(|port| format!("udp://[240e::1]:{port}"))
        .collect();
    let lan: Vec<_> = (1..=8)
        .map(|port| format!("tcp://192.168.1.2:{port}"))
        .collect();
    let merged = merge_host_bootstrap_candidates(&configured, &public, &lan);
    assert_eq!(merged.len(), 24);
    assert!(
        public.iter().all(|candidate| merged.contains(candidate)),
        "configured relays must not crowd out public IPv6"
    );
    assert!(
        lan.iter().all(|candidate| merged.contains(candidate)),
        "both local families keep a fair budget"
    );
    assert!(merged.contains(&configured[0]));
}

#[tokio::test]
async fn only_creator_refreshes_local_invite_hints_and_probe_updates_its_uri() {
    // This synthetic non-EasyTier adapter isolates the shared host-ticket
    // refresh path from EasyTier's real OS LAN enumeration. LAN/GUA candidate
    // fairness is tested separately with deterministic inputs above.
    let mut backend = TestAdapter::new(NetworkMode::Tailscale, 16);
    backend.listen_urls = vec!["tcp://[240e::1]:4001".into()];
    let adapter = Arc::new(backend);
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    let created = engine
        .create_room(
            "host".into(),
            NetworkMode::Tailscale,
            "local".into(),
            vec!["tcp://relay.example:1000".into()],
            None,
        )
        .await
        .unwrap();
    let credentials = created.ticket.unwrap();
    assert!(credentials
        .bootstrap_peers
        .contains(&"tcp://[240e::1]:4001".into()));
    adapter
        .endpoint
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .listen_urls = vec!["udp://[::]:4002".into()];
    // Setting a capability snapshot uses the exact same path as a native probe.
    engine.apply_ipv6_capabilities(Ipv6Capabilities {
        has_public_ipv6: true,
        global_ipv6_addrs: vec!["240e::2".into()],
        can_assist_peers: true,
    });
    LanVoxEngine::refresh_adapter(
        adapter.as_ref(),
        &engine.state,
        &engine.snapshots_tx,
        8_000,
        false,
        None,
    )
    .await;
    let updated = engine.snapshot();
    let ticket = updated.ticket.as_ref().unwrap();
    assert_eq!(ticket.room_id, credentials.room_id);
    assert_eq!(ticket.master_secret, credentials.master_secret);
    assert_eq!(
        ticket.bootstrap_peers,
        ["tcp://relay.example:1000", "udp://[240e::2]:4002"]
    );
    assert_eq!(
        RoomTicket::from_uri(updated.ticket_uri.as_deref().unwrap()).unwrap(),
        *ticket
    );
    engine.set_ipv6_assist_enabled(false).await;
    assert_eq!(
        engine.snapshot().ticket.unwrap().bootstrap_peers,
        ["tcp://relay.example:1000"]
    );
    engine.set_ipv6_assist_enabled(true).await;
    assert_eq!(
        engine.snapshot().ticket.unwrap().bootstrap_peers,
        ticket.bootstrap_peers
    );
    let probed = engine.probe_ipv6_capabilities().await;
    let after_probe = engine.snapshot();
    let expected = lanvox_net::merge_bootstrap_peers_with_ipv6_assist(
        &["tcp://relay.example:1000".into()],
        &lanvox_net::synthesize_ipv6_assist_urls(
            &["udp://[::]:4002".into()],
            &probed
                .global_ipv6_addrs
                .iter()
                .map(|value| value.parse().unwrap())
                .collect::<Vec<_>>(),
        ),
    );
    assert_eq!(
        after_probe.ticket.as_ref().unwrap().bootstrap_peers,
        expected
    );
    assert_eq!(
        RoomTicket::from_uri(after_probe.ticket_uri.as_deref().unwrap()).unwrap(),
        after_probe.ticket.unwrap()
    );
    // Rejoin as a guest: local interface updates and advertising preferences
    // must never replace the remote creator's endpoint in a received ticket.
    engine.join_room(&credentials).await.unwrap();
    engine.apply_ipv6_capabilities(Ipv6Capabilities {
        has_public_ipv6: true,
        global_ipv6_addrs: vec!["240e::3".into()],
        can_assist_peers: true,
    });
    adapter
        .endpoint
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .listen_urls = vec!["tcp://[240e::4]:4004".into()];
    LanVoxEngine::refresh_adapter(
        adapter.as_ref(),
        &engine.state,
        &engine.snapshots_tx,
        8_000,
        false,
        None,
    )
    .await;
    engine.set_ipv6_assist_enabled(false).await;
    assert_eq!(engine.snapshot().ticket, Some(credentials));
    engine.leave_room().await.unwrap();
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
            listen_urls: vec!["tcp://0.0.0.0:45678".into()],
            connected_tickets: RwLock::new(Vec::new()),
            pause_disconnect_once: AtomicBool::new(false),
            disconnect_started: tokio::sync::Notify::new(),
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
        self.connected_tickets.write().unwrap().push(ticket.clone());
        let endpoint = LocalEndpoint {
            peer_id: "local-test".into(),
            virtual_addr: "10.144.0.1:19443".parse().unwrap(),
            mode: self.mode,
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: self.listen_urls.clone(),
        };
        *self.endpoint.write().unwrap() = Some(endpoint.clone());
        if let Some(peer) = &self.connect_peer {
            self.emit(PeerTopologyEvent::PeerJoined(peer.clone()));
        }
        Ok(endpoint)
    }
    async fn disconnect(&self) -> Result<(), NetError> {
        self.disconnected.fetch_add(1, Ordering::Relaxed);
        if self.pause_disconnect_once.swap(false, Ordering::AcqRel) {
            self.disconnect_started.notify_one();
            // Cancellation drops this future. A cleanup retry then proceeds.
            std::future::pending::<()>().await;
        }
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
    async fn bind_datagram_socket(
        &self,
        port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        Ok(Arc::new(
            lanvox_net::adapters::StdUdpDatagramSocket::bind(([127, 0, 0, 1], port).into()).await?,
        ))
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

fn selected_mesh(carrier: MediaCarrier) -> Option<SelectedMediaPath> {
    Some(SelectedMediaPath {
        topology: SelectedMediaTopology::Mesh,
        carrier,
    })
}

#[test]
fn selected_media_path_serialization_and_legacy_snapshot_default_are_stable() {
    for (carrier, name) in [
        (MediaCarrier::EasyTierOverlay, "easytier_overlay"),
        (MediaCarrier::TailnetOverlay, "tailnet_overlay"),
        (MediaCarrier::DockerRelayV2, "docker_relay_v2"),
    ] {
        let value = serde_json::to_value(selected_mesh(carrier)).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "topology": "mesh", "carrier": name })
        );
        assert_eq!(
            serde_json::from_value::<Option<SelectedMediaPath>>(value).unwrap(),
            selected_mesh(carrier)
        );
    }
    let engine = LanVoxEngine::new(
        Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16)),
        EngineConfig::default(),
    );
    let snapshot = engine.snapshot();
    assert!(snapshot.selected_media_path.is_none());
    let mut legacy = serde_json::to_value(&snapshot).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("selected_media_path");
    assert_eq!(
        serde_json::from_value::<RoomSnapshot>(legacy).unwrap(),
        snapshot
    );
}

#[tokio::test]
async fn supernode_recommendation_and_ticket_relay_never_change_selected_mesh() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    let joined = engine
        .create_room(
            "estimated topology".into(),
            NetworkMode::EasyTier,
            "host".into(),
            vec![],
            Some("packet-relay.example:5001".into()),
        )
        .await
        .unwrap();
    assert_eq!(
        joined.topology.topology,
        MediaTopology::MeshDirect,
        "ticket endpoint does not advertise a codec-SFU capability"
    );
    assert_eq!(
        joined.selected_media_path,
        selected_mesh(MediaCarrier::EasyTierOverlay)
    );
    let mut events = engine.subscribe_snapshots();
    for id in ["viewer-a", "viewer-b", "viewer-c", "viewer-d"] {
        adapter.emit(PeerTopologyEvent::PeerJoined(peer(id, 12.0)));
    }
    let planned = wait_snapshot(&mut events, |snapshot| snapshot.peers.len() == 4).await;
    assert_eq!(planned.room_state.members.len(), 5);
    assert!(matches!(
        planned.topology.topology,
        MediaTopology::SuperNodeRelay { .. }
    ));
    assert_eq!(
        planned.selected_media_path,
        selected_mesh(MediaCarrier::EasyTierOverlay)
    );
    assert_eq!(
        planned.room_state.active_topology,
        MediaTopology::MeshDirect
    );
    // Selecting a policy does not assert media authentication or audio I/O.
    assert!(engine.voice_audio_channels().await.is_none());
    engine.stop_voice_session().await;
    assert_eq!(
        engine.snapshot().selected_media_path,
        planned.selected_media_path
    );
    engine.leave_room().await.unwrap();
    assert!(engine.snapshot().selected_media_path.is_none());
}

#[tokio::test]
async fn cancelled_prepared_docker_switch_cleans_retained_adapters_and_room_state() {
    let old = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    let prepared = Arc::new(TestAdapter::new(NetworkMode::Docker, 16));
    let factory_old = old.clone();
    let factory_prepared = prepared.clone();
    let engine = Arc::new(LanVoxEngine::with_adapter_factory(
        EngineConfig::default(),
        move |mode| {
            Ok(if mode == NetworkMode::Docker {
                factory_prepared.clone()
            } else {
                factory_old.clone()
            })
        },
    ));
    engine
        .create_room(
            "healthy".into(),
            NetworkMode::EasyTier,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    let lease = engine.begin_local_stream().unwrap();
    old.pause_disconnect_once.store(true, Ordering::Release);
    let switch_engine = engine.clone();
    let switch = tokio::spawn(async move {
        switch_engine
            .create_room(
                "prepared".into(),
                NetworkMode::Docker,
                "local".into(),
                vec![],
                None,
            )
            .await
    });
    timeout(Duration::from_secs(2), old.disconnect_started.notified())
        .await
        .expect("old shutdown reached cancellation point");
    assert!(
        prepared.local_endpoint().await.is_some(),
        "relay admission precedes old shutdown"
    );
    assert!(
        engine.snapshot().local_endpoint.is_none(),
        "shutdown publishes disconnected state before awaiting cleanup"
    );
    assert!(
        engine.snapshot().selected_media_path.is_none(),
        "prepared adapter admission is not a committed room path"
    );
    switch.abort();
    assert!(switch.await.unwrap_err().is_cancelled());
    timeout(Duration::from_secs(2), async {
        while old.local_endpoint().await.is_some() || prepared.local_endpoint().await.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("retained adapter Arcs do not retain cancelled connections");
    assert!(engine.session.lock().await.is_none());
    let cleared = engine.snapshot();
    assert!(cleared.ticket.is_none() && cleared.ticket_uri.is_none());
    assert!(cleared.local_endpoint.is_none() && cleared.peers.is_empty());
    assert!(cleared.selected_media_path.is_none());
    assert!(cleared.room_state.members.is_empty() && cleared.member_sync_status.is_empty());
    assert!(!engine.is_local_stream_current(&lease));
    assert!(
        old.disconnected.load(Ordering::Acquire) >= 2,
        "cancelled disconnect is retried"
    );
    assert_eq!(prepared.disconnected.load(Ordering::Acquire), 1);
    // The cancellation must release the room mutex and permit an explicit rejoin.
    engine
        .create_room(
            "recovered".into(),
            NetworkMode::EasyTier,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn docker_endpoint_loss_clears_snapshot_and_shuts_down_the_matching_session() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::Docker, 16));
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    engine
        .create_room(
            "relay".into(),
            NetworkMode::Docker,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        engine.snapshot().selected_media_path,
        selected_mesh(MediaCarrier::DockerRelayV2)
    );
    let lease = engine.begin_local_stream().unwrap();
    let mut events = engine.subscribe_snapshots();
    adapter.emit(PeerTopologyEvent::PeerJoined(peer("remote", 5.0)));
    wait_snapshot(&mut events, |snapshot| !snapshot.peers.is_empty()).await;
    *adapter.endpoint.write().unwrap() = None;
    let snapshot = wait_snapshot(&mut events, |snapshot| snapshot.ticket.is_none()).await;
    assert!(snapshot.local_endpoint.is_none() && snapshot.ticket_uri.is_none());
    assert!(snapshot.selected_media_path.is_none());
    assert!(snapshot.peers.is_empty() && snapshot.room_state.members.is_empty());
    assert!(snapshot.member_sync_status.is_empty());
    assert!(!engine.is_local_stream_current(&lease));
    timeout(Duration::from_secs(2), async {
        while engine.session.lock().await.is_some()
            || adapter.disconnected.load(Ordering::Acquire) == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("lost relay retires its owned room session");
    let disconnected_logs = engine
        .snapshot()
        .logs
        .iter()
        .filter(|log| log.message.starts_with("Docker relay disconnected"))
        .count();
    assert_eq!(disconnected_logs, 1);
    adapter.emit(PeerTopologyEvent::PeerJoined(peer("late", 10.0)));
    tokio::task::yield_now().await;
    assert!(
        engine.snapshot().room_state.members.is_empty(),
        "late overlay events cannot restore a disconnected room"
    );
    assert!(engine.snapshot().selected_media_path.is_none());
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn unspecified_non_docker_endpoint_and_old_generation_cannot_clear_or_restore_a_room() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::Tailscale, 16));
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    engine
        .create_room(
            "optional endpoint".into(),
            NetworkMode::Tailscale,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    let previous = engine.snapshot();
    let generation = engine.state.read().unwrap().room_generation.unwrap();
    *adapter.endpoint.write().unwrap() = None;
    assert!(
        !LanVoxEngine::refresh_adapter(
            adapter.as_ref(),
            &engine.state,
            &engine.snapshots_tx,
            8_000,
            false,
            Some(generation)
        )
        .await
    );
    assert_eq!(engine.snapshot().ticket, previous.ticket);
    assert_eq!(engine.snapshot().local_endpoint, previous.local_endpoint);
    assert_eq!(
        engine.snapshot().selected_media_path,
        previous.selected_media_path
    );
    engine.leave_room().await.unwrap();
    *adapter.endpoint.write().unwrap() = previous.local_endpoint;
    assert!(
        !LanVoxEngine::refresh_adapter(
            adapter.as_ref(),
            &engine.state,
            &engine.snapshots_tx,
            8_000,
            false,
            Some(generation)
        )
        .await
    );
    assert!(
        engine.snapshot().local_endpoint.is_none(),
        "an old refresh cannot resurrect a departed endpoint"
    );
    assert!(engine.snapshot().selected_media_path.is_none());
    adapter.disconnect().await.unwrap();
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
    assert_eq!(live.room_state.members["early-peer"].state_version, 0);
    assert!(!live.room_state.members["early-peer"].metrics.is_direct_p2p);
    let audio = engine.update_audio_state(true, true, NoiseSuppressionMode::DeepFilterNet3);
    assert!(audio.audio.muted && audio.audio.deafened);
    assert_eq!(
        audio.audio.noise_suppression,
        NoiseSuppressionMode::DeepFilterNet3
    );
    assert!(audio.room_state.members["local-test"].is_muted);
    assert_eq!(audio.room_state.members["local-test"].state_version, 2);
    let suppression_only = engine.update_audio_state(true, true, NoiseSuppressionMode::Off);
    assert_eq!(
        suppression_only.room_state.members["local-test"].state_version,
        2
    );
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
    assert_eq!(
        engine.snapshot().selected_media_path,
        selected_mesh(MediaCarrier::EasyTierOverlay)
    );
    assert!(engine
        .join_room_uri("not-an-invite", "Alice".into())
        .await
        .is_err());
    assert_eq!(engine.snapshot().ticket.unwrap().room_name, "First");
    assert_eq!(
        engine.snapshot().selected_media_path,
        selected_mesh(MediaCarrier::EasyTierOverlay)
    );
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
    assert_eq!(
        engine.snapshot().selected_media_path,
        selected_mesh(MediaCarrier::TailnetOverlay)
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
    assert_eq!(snapshot.topology.topology, MediaTopology::MeshDirect);
    assert_eq!(
        snapshot.room_state.active_topology,
        MediaTopology::MeshDirect
    );
    assert_eq!(
        snapshot.selected_media_path,
        selected_mesh(MediaCarrier::DockerRelayV2)
    );
    assert_eq!(tailscale.disconnected.load(Ordering::Relaxed), 1);
    engine.leave_room().await.unwrap();
    assert!(engine.snapshot().selected_media_path.is_none());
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
    assert!(failed.selected_media_path.is_none());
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
fn engine_dsp_preferences_update_existing_and_new_audio_processors() {
    use lanvox_audio::{pipeline::AudioProcessor, AudioFrame, FRAME_SAMPLES};
    use std::time::Instant;

    let engine = LanVoxEngine::with_default_adapters(EngineConfig {
        audio: AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            dtx_enabled: true,
            ..Default::default()
        },
        ..Default::default()
    });
    assert!(!engine.snapshot().audio.agc_enabled);
    assert!(engine.snapshot().audio.dtx_enabled);
    let mut processor =
        AudioProcessor::new(&engine.config.audio, engine.audio_controls.clone()).unwrap();
    let channels = processor.channels();
    let start = Instant::now();
    channels.push_capture(AudioFrame::default());
    processor.process_tick(start);
    assert!(channels.try_encoded().is_none());
    engine.set_audio_dsp_options(false, false);
    channels.push_capture(AudioFrame::default());
    processor.process_tick(start + Duration::from_millis(20));
    assert_eq!(channels.try_encoded().unwrap().sequence, 1);
    engine.set_audio_dsp_options(true, true);
    for n in 0..240 {
        channels.push_capture(AudioFrame {
            samples: [0.02; FRAME_SAMPLES],
        });
        processor.process_tick(start + Duration::from_millis(40 + n * 20));
        assert!(channels.try_encoded().is_some());
    }
    assert!(engine.audio_telemetry().agc_gain_db > 15.0);
    engine.set_audio_dsp_options(false, false);
    let mut next =
        AudioProcessor::new(&engine.config.audio, engine.audio_controls.clone()).unwrap();
    let next_channels = next.channels();
    next_channels.push_capture(AudioFrame::default());
    next.process_tick(start + Duration::from_secs(5));
    assert!(
        next_channels.try_encoded().is_some(),
        "new processor shares retained controls"
    );
    assert_eq!(engine.audio_telemetry().agc_gain_db, 0.0);
    assert!(!engine.snapshot().audio.agc_enabled && !engine.snapshot().audio.dtx_enabled);
}

#[tokio::test]
async fn audio_device_preferences_preserve_virtual_hosts_and_survive_room_changes() {
    use lanvox_audio::AudioDeviceSelection;

    let adapter = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    let engine = LanVoxEngine::new(adapter, EngineConfig::default());
    assert_eq!(engine.selected_audio_devices(), (None, None));
    let hardware_config = || VoiceSessionConfig {
        devices: Some(AudioDeviceSelection {
            input_device_id: Some("per-launch-input".into()),
            output_device_id: Some("per-launch-output".into()),
        }),
        ..Default::default()
    };
    let mut untouched = hardware_config();
    engine
        .state
        .read()
        .unwrap()
        .apply_audio_preferences(&mut untouched);
    assert_eq!(
        untouched.devices.unwrap().input_device_id.as_deref(),
        Some("per-launch-input")
    );
    engine.select_audio_devices(Some("saved-input".into()), Some("saved-output".into()));
    engine.set_audio_dsp_options(false, true);
    let mut events = engine.subscribe_snapshots();
    engine.set_audio_dsp_options(false, true);
    engine.select_audio_devices(Some("saved-input".into()), Some("saved-output".into()));
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    for name in ["first", "second"] {
        let ticket = RoomTicket::generate(NetworkMode::EasyTier, name);
        engine.join_room(&ticket).await.unwrap();
        let mut config = hardware_config();
        engine
            .state
            .read()
            .unwrap()
            .apply_audio_preferences(&mut config);
        assert!(!config.audio.agc_enabled && config.audio.dtx_enabled);
        let devices = config.devices.unwrap();
        assert_eq!(devices.input_device_id.as_deref(), Some("saved-input"));
        assert_eq!(devices.output_device_id.as_deref(), Some("saved-output"));
        let mut virtual_host = VoiceSessionConfig::default();
        engine
            .state
            .read()
            .unwrap()
            .apply_audio_preferences(&mut virtual_host);
        assert!(
            virtual_host.devices.is_none(),
            "saved IDs must never enable CPAL"
        );
        engine.leave_room().await.unwrap();
        assert_eq!(
            engine.selected_audio_devices(),
            (Some("saved-input".into()), Some("saved-output".into()))
        );
    }
    engine.select_audio_devices(None, None);
    let mut defaults = hardware_config();
    engine
        .state
        .read()
        .unwrap()
        .apply_audio_preferences(&mut defaults);
    let devices = defaults.devices.unwrap();
    assert!(devices.input_device_id.is_none() && devices.output_device_id.is_none());
    assert_eq!(engine.selected_audio_devices(), (None, None));
}

#[tokio::test]
async fn selecting_devices_preserves_live_virtual_voice_and_saves_hardware_preferences() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    let engine = LanVoxEngine::new(adapter, EngineConfig::default());
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "virtual voice");
    engine.join_room(&ticket).await.unwrap();
    engine.set_audio_dsp_options(false, false);
    let identity = lanvox_transport::QuicIdentity::generate().unwrap();
    let remote_identity = lanvox_transport::QuicIdentity::generate().unwrap();
    let address = engine
        .start_voice_session(
            &identity,
            vec![TrustedVoicePeer {
                peer_id: "remote".into(),
                fingerprint: remote_identity.fingerprint(),
            }],
            VoiceSessionConfig {
                local_port: 0,
                devices: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let channels = engine.voice_audio_channels().await.unwrap();
    // These IDs are rejected before native host access if a regression ever
    // tries to open hardware, so the test cannot depend on a physical soundcard.
    let selection = AudioDeviceSelection {
        input_device_id: Some("saved-input".into()),
        output_device_id: Some("saved-output".into()),
    };
    engine.select_audio_devices(
        selection.input_device_id.clone(),
        selection.output_device_id.clone(),
    );
    {
        let room = engine.session.lock().await;
        let voice = room.as_ref().unwrap().voice.as_ref().unwrap();
        assert_eq!(voice.local_addr().unwrap(), address);
        assert_eq!(voice.active_device_selection(), None);
        voice.rebind_audio_devices(selection.clone()).unwrap();
        assert_eq!(voice.active_device_selection(), None);
        assert!(voice.telemetry().last_device_error.is_none());
    }
    assert_eq!(engine.snapshot().ticket, Some(ticket));
    let audio = engine.snapshot().audio;
    assert_eq!(audio.input_device_id, selection.input_device_id);
    assert_eq!(audio.output_device_id, selection.output_device_id);
    let mut future_hardware = VoiceSessionConfig {
        devices: Some(AudioDeviceSelection::default()),
        ..Default::default()
    };
    engine
        .state
        .read()
        .unwrap()
        .apply_audio_preferences(&mut future_hardware);
    assert_eq!(future_hardware.devices, Some(selection.clone()));
    // The original queues still feed the original, running processor.
    channels.push_capture(lanvox_audio::AudioFrame::default());
    timeout(Duration::from_secs(3), async {
        while engine.audio_telemetry().encoded_frames == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("virtual audio continues processing after selecting devices");
    assert!(engine.voice_audio_channels().await.is_some());
    engine.leave_room().await.unwrap();
    assert!(!channels.controls().telemetry().running);
    assert_eq!(
        engine.selected_audio_devices(),
        (selection.input_device_id, selection.output_device_id)
    );
}

#[test]
fn legacy_audio_snapshot_defaults_new_preferences_and_roundtrips_explicit_values() {
    let mut json = serde_json::to_value(LocalAudioUiState::default()).unwrap();
    let fields = json.as_object_mut().unwrap();
    for field in [
        "agc_enabled",
        "dtx_enabled",
        "input_device_id",
        "output_device_id",
    ] {
        fields.remove(field);
    }
    let legacy: LocalAudioUiState = serde_json::from_value(json).unwrap();
    assert!(legacy.agc_enabled && legacy.dtx_enabled);
    assert!(legacy.input_device_id.is_none() && legacy.output_device_id.is_none());
    let engine = LanVoxEngine::default();
    engine.set_audio_dsp_options(false, false);
    engine.select_audio_devices(Some("input".into()), None);
    let snapshot = engine.snapshot();
    let decoded: RoomSnapshot =
        serde_json::from_slice(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
    assert_eq!(decoded, snapshot);
}

#[tokio::test]
async fn authenticated_voice_registration_uses_only_the_current_room_credentials() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    let engine = LanVoxEngine::new(adapter, EngineConfig::default());
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "room");
    let announcement = VoicePeerAnnouncement::sign(&ticket, "remote", [0x81; 32], 100_000);
    assert!(matches!(
        engine.register_authenticated_voice_peer(&announcement, 100_000),
        Err(CoreError::NotInRoom)
    ));
    engine.join_room(&ticket).await.unwrap();
    let before = engine.snapshot();
    let trusted = engine
        .register_authenticated_voice_peer(&announcement, 100_000)
        .unwrap();
    assert_eq!(trusted.peer_id, "remote");
    assert_eq!(trusted.fingerprint, [0x81; 32]);
    let mut forged = announcement.clone();
    forged.fingerprint[0] ^= 1;
    assert!(matches!(
        engine.register_authenticated_voice_peer(&forged, 100_000),
        Err(CoreError::Voice(VoiceSessionError::Trust(_)))
    ));
    assert!(engine
        .register_authenticated_voice_peer(&announcement, 130_001)
        .is_err());
    assert!(engine
        .register_authenticated_voice_peer(&announcement, 69_999)
        .is_err());
    assert_eq!(
        engine.snapshot(),
        before,
        "authentication must not trust discovery or mutate room state"
    );
    let mut other = ticket.clone();
    other.master_secret[0] ^= 1;
    engine.join_room(&other).await.unwrap();
    assert!(engine
        .register_authenticated_voice_peer(&announcement, 100_000)
        .is_err());
    engine.leave_room().await.unwrap();
    assert!(matches!(
        engine.register_authenticated_voice_peer(&announcement, 100_000),
        Err(CoreError::NotInRoom)
    ));
}

#[tokio::test]
async fn ipv6_assist_status_tracks_preferences_capabilities_and_refreshed_listeners() {
    let mut backend = TestAdapter::new(NetworkMode::EasyTier, 16);
    // Synthetic listener metadata only; this adapter does not bind these URLs.
    backend.listen_urls = vec!["tcp://[::]:45678".into(), "udp://127.0.0.1:1234".into()];
    let adapter = Arc::new(backend);
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    let initial = engine.ipv6_assist_status().await;
    assert!(initial.assist_enabled);
    assert!(!initial.local_has_public_ipv6);
    assert!(initial.local_assist_urls.is_empty());
    assert_eq!(initial.active_helper_count, 0);
    let caps = engine.probe_ipv6_capabilities().await;
    assert_eq!(engine.state.read().unwrap().cached_ipv6_caps, caps);
    assert_eq!(
        engine.ipv6_assist_status().await.local_has_public_ipv6,
        caps.has_public_ipv6
    );
    // Deterministic capability fixture, independent of the test host's network.
    engine.state.write().unwrap().cached_ipv6_caps = Ipv6Capabilities {
        has_public_ipv6: true,
        global_ipv6_addrs: vec!["240e::1234".into(), "invalid".into(), "fd00::1".into()],
        can_assist_peers: true,
    };
    assert!(engine
        .ipv6_assist_status()
        .await
        .local_assist_urls
        .is_empty());
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "IPv6 status");
    engine.join_room(&ticket).await.unwrap();
    let status = engine.ipv6_assist_status().await;
    assert_eq!(status.local_assist_urls, ["tcp://[240e::1234]:45678"]);
    assert_eq!(
        serde_json::from_str::<Ipv6AssistStatus>(&serde_json::to_string(&status).unwrap()).unwrap(),
        status
    );
    let disabled = engine.set_ipv6_assist_enabled(false).await;
    assert!(!disabled.assist_enabled && disabled.local_has_public_ipv6);
    assert!(disabled.local_assist_urls.is_empty());
    let logs = engine.snapshot().logs;
    engine.set_ipv6_assist_enabled(false).await;
    assert_eq!(
        engine.snapshot().logs,
        logs,
        "unchanged policy does not log again"
    );
    assert!(logs
        .iter()
        .any(|entry| entry.message.contains("enabled=false")));
    assert_eq!(engine.set_ipv6_assist_enabled(true).await, status);
    adapter
        .endpoint
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .listen_urls = vec!["udp://[::]:34567".into()];
    LanVoxEngine::refresh_adapter(
        adapter.as_ref(),
        &engine.state,
        &engine.snapshots_tx,
        8_000,
        false,
        None,
    )
    .await;
    assert_eq!(
        engine.ipv6_assist_status().await.local_assist_urls,
        ["udp://[240e::1234]:34567"]
    );
    engine.leave_room().await.unwrap();
    let idle = engine.ipv6_assist_status().await;
    assert!(idle.local_has_public_ipv6 && idle.assist_enabled);
    assert!(idle.local_assist_urls.is_empty());
    assert_eq!(idle.active_helper_count, 0);
}

#[tokio::test]
async fn join_with_configured_nodes_keeps_room_identity_and_filters_member_hints() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    let engine = LanVoxEngine::new(adapter, EngineConfig::default());
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "persistent");
    let joined = engine
        .join_room_with_bootstrap_sources(
            &ticket.to_uri().unwrap(),
            "Alice",
            vec![
                "tcp://node.example:11010".into(),
                "udp://192.0.2.1:11010".into(),
            ],
            vec![
                "tcp://untrusted.example:1234".into(),
                "udp://[240e::2]:4567".into(),
            ],
            false,
        )
        .await
        .unwrap();
    let enriched = joined.ticket.unwrap();
    assert_eq!(enriched.room_id, ticket.room_id);
    assert_eq!(enriched.master_secret, ticket.master_secret);
    assert_eq!(
        enriched.bootstrap_peers,
        [
            "tcp://node.example:11010",
            "udp://192.0.2.1:11010",
            "udp://[240e::2]:4567"
        ]
    );
    assert_eq!(engine.ipv6_assist_status().await.active_helper_count, 1);
}

#[tokio::test]
async fn join_with_extra_bootstrap_connects_the_enriched_ticket_and_counts_only_admitted_helpers() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    let mut ticket = RoomTicket::generate(NetworkMode::EasyTier, "assisted join");
    ticket.bootstrap_peers = vec!["tcp://127.0.0.1:1234".into(), "udp://[240e::1]:4567".into()];
    let uri = ticket.to_uri().unwrap();
    let extras = [
        "udp://[240e::1]:4567", // Already in the invite.
        " UDP://[240E::2]:04567 ",
        "udp://[240e::2]:4567", // Duplicate extra.
        "tcp://[2606:4700::1111]:1234",
        "tcp://[::1]:1234",
        "udp://[2001:db8::1]:1234",
        "bad URL",
    ]
    .map(String::from)
    .to_vec();
    let joined = engine
        .join_room_with_extra_bootstrap(&uri, "Alice", extras)
        .await
        .unwrap();
    let enriched = joined.ticket.as_ref().unwrap();
    assert_eq!(
        enriched.bootstrap_peers,
        [
            "tcp://127.0.0.1:1234",
            "udp://[240e::1]:4567",
            "udp://[240e::2]:4567",
            "tcp://[2606:4700::1111]:1234",
        ]
    );
    assert_eq!(
        adapter.connected_tickets.read().unwrap().last(),
        Some(enriched)
    );
    assert_eq!(
        RoomTicket::from_uri(joined.ticket_uri.as_deref().unwrap()).unwrap(),
        *enriched
    );
    assert_eq!(enriched.master_secret, ticket.master_secret);
    assert_eq!(enriched.room_id, ticket.room_id);
    assert_eq!(
        joined.room_state.members["local-test"].display_name,
        "Alice"
    );
    assert_eq!(engine.ipv6_assist_status().await.active_helper_count, 2);
    // Disabling local advertising does not disable use of a remote helper.
    assert_eq!(
        engine
            .set_ipv6_assist_enabled(false)
            .await
            .active_helper_count,
        2
    );
    assert!(engine
        .join_room_with_extra_bootstrap("invalid", "Bob", vec![])
        .await
        .is_err());
    assert_eq!(engine.snapshot().ticket.as_ref(), Some(enriched));
    assert_eq!(engine.ipv6_assist_status().await.active_helper_count, 2);
    engine
        .join_room_with_extra_bootstrap(&uri, "Bob", vec!["udp://[240e::3]:4567".into()])
        .await
        .unwrap();
    assert_eq!(engine.ipv6_assist_status().await.active_helper_count, 1);
    engine.join_room_uri(&uri, "Bob".into()).await.unwrap();
    assert_eq!(engine.ipv6_assist_status().await.active_helper_count, 0);
    ticket.bootstrap_peers = (1..=24)
        .map(|port| format!("tcp://127.0.0.1:{port}"))
        .collect();
    engine
        .join_room_with_extra_bootstrap(
            &ticket.to_uri().unwrap(),
            "Bob",
            vec!["udp://[240e::2]:4567".into()],
        )
        .await
        .unwrap();
    assert_eq!(
        engine.ipv6_assist_status().await.active_helper_count,
        0,
        "full invite admits no extra URLs"
    );
    adapter.fail_connect.store(true, Ordering::Relaxed);
    assert!(engine
        .join_room_with_extra_bootstrap(&uri, "Bob", vec!["udp://[240e::2]:4567".into()])
        .await
        .is_err());
    assert_eq!(engine.ipv6_assist_status().await.active_helper_count, 0);
    assert!(engine.snapshot().ticket.is_none());
}

#[tokio::test]
async fn room_creation_embeds_public_ipv6_listeners_only_when_assistance_is_enabled() {
    let mut backend = TestAdapter::new(NetworkMode::EasyTier, 16);
    // Fabricated metadata, never bound. A concrete public listener is already
    // sufficient for synthesis even on a host with no public IPv6 interface.
    backend.listen_urls = vec!["tcp://[240e::1234]:45678".into(), "tcp://[::1]:2345".into()];
    let adapter = Arc::new(backend);
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    let created = engine
        .create_room(
            "public host".into(),
            NetworkMode::EasyTier,
            "Alice".into(),
            vec!["tcp://127.0.0.1:1234".into()],
            None,
        )
        .await
        .unwrap();
    let ticket = created.ticket.as_ref().unwrap();
    assert_eq!(
        ticket.bootstrap_peers,
        ["tcp://127.0.0.1:1234", "tcp://[240e::1234]:45678"]
    );
    assert_eq!(
        RoomTicket::from_uri(created.ticket_uri.as_deref().unwrap()).unwrap(),
        *ticket
    );
    assert_eq!(
        adapter.connected_tickets.read().unwrap()[0].bootstrap_peers,
        ["tcp://127.0.0.1:1234"],
        "listeners are embedded only after successful connect"
    );
    assert!(created
        .logs
        .iter()
        .any(|entry| entry.message.contains("Embedded host listener addresses")));
    assert_eq!(
        engine.ipv6_assist_status().await.local_assist_urls,
        ["tcp://[240e::1234]:45678"]
    );
    assert_eq!(
        engine.ipv6_assist_status().await.active_helper_count,
        0,
        "local listener is not a remote helper"
    );
    engine.set_ipv6_assist_enabled(false).await;
    let disabled = engine
        .create_room(
            "private host".into(),
            NetworkMode::EasyTier,
            "Alice".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    assert!(disabled.ticket.unwrap().bootstrap_peers.is_empty());
    assert!(engine
        .ipv6_assist_status()
        .await
        .local_assist_urls
        .is_empty());
    engine.leave_room().await.unwrap();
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
async fn join_with_shared_server_ticket_discovers_both_real_easytier_peers() {
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "Hosted room");
    let uri = ticket.to_uri().unwrap();
    let host = LanVoxEngine::default();
    let guest = LanVoxEngine::default();
    let created = host
        .join_room_with_bootstrap_sources(&uri, "Alice", vec![], vec![], true)
        .await
        .unwrap();
    let endpoint = created.local_endpoint.unwrap();
    let listener = endpoint
        .listen_urls
        .iter()
        .find(|url| url.starts_with("tcp://[::1]:"))
        .unwrap();
    let joined = guest
        .join_room_with_bootstrap_sources(&uri, "Bob", vec![listener.clone()], vec![], false)
        .await
        .unwrap();
    assert_ne!(joined.ticket_uri.as_deref(), Some(uri.as_str()));
    let guest_id = joined.local_endpoint.unwrap().peer_id;
    let discovered = timeout(Duration::from_secs(40), async {
        loop {
            if host.snapshot().room_state.members.contains_key(&guest_id)
                && guest
                    .snapshot()
                    .room_state
                    .members
                    .contains_key(&endpoint.peer_id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    guest.leave_room().await.unwrap();
    host.leave_room().await.unwrap();
    discovered.expect("both peers must discover each other from the same server ticket");
}

#[tokio::test]
async fn real_easy_tier_rooms_preserve_session_when_unprovisioned_docker_admission_fails() {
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
    // A real listener with no provisioned rooms must silently drop this unknown
    // room's authenticated join, while the healthy overlay remains active.
    let mut relay = lanvox_server::relay::RelayV2Server::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::new(RwLock::new(
            lanvox_server::relay::RelayProvisionSnapshot::new(),
        )),
    )
    .await
    .unwrap();
    let before_rejected_switch = host.snapshot();
    let before_generation = host.state.read().unwrap().room_generation;
    let admission = host
        .create_room(
            "Docker room".into(),
            NetworkMode::Docker,
            "Alice".into(),
            vec![],
            Some(relay.local_addr().to_string()),
        )
        .await;
    relay.shutdown().await.unwrap();
    let error = admission.expect_err("unknown room cannot obtain relay admission");
    assert!(
        matches!(error, CoreError::Net(NetError::Backend(ref message))
        if message == "Docker relay DNS/join/snapshot timed out after 5 seconds")
    );
    let preserved = host.snapshot();
    assert_eq!(
        host.state.read().unwrap().room_generation,
        before_generation
    );
    let before_ticket = before_rejected_switch.ticket.as_ref().unwrap();
    let after_ticket = preserved.ticket.as_ref().unwrap();
    assert_eq!(after_ticket.room_id, before_ticket.room_id);
    assert_eq!(after_ticket.master_secret, before_ticket.master_secret);
    assert_eq!(
        preserved.local_endpoint.as_ref().unwrap().peer_id,
        before_rejected_switch
            .local_endpoint
            .as_ref()
            .unwrap()
            .peer_id
    );
    assert_eq!(
        preserved.local_endpoint.as_ref().unwrap().mode,
        NetworkMode::EasyTier
    );
    assert_eq!(
        preserved.selected_media_path,
        before_rejected_switch.selected_media_path
    );
    assert_eq!(
        preserved.selected_media_path,
        selected_mesh(MediaCarrier::EasyTierOverlay)
    );
    assert!(preserved.peers.iter().any(|peer| peer.peer_id == guest_id));
    assert!(preserved.room_state.members.contains_key(&guest_id));
    assert!(!preserved.room_state.members.contains_key("docker-sfu"));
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
    host.leave_room().await.unwrap();
}

// A real localhost UDP transport with isolated ephemeral OS ports and explicit
// logical overlay identities. It never opens audio or depends on host adapters.
type PresenceTestRoutes = Arc<RwLock<BTreeMap<std::net::SocketAddr, std::net::SocketAddr>>>;

struct PresenceTestSocket {
    socket: tokio::net::UdpSocket,
    logical: std::net::SocketAddr,
    routes: PresenceTestRoutes,
    block_v2: AtomicBool,
    drop_next_state: AtomicBool,
    dropped: AtomicUsize,
}

#[async_trait]
impl AsyncDatagramSocket for PresenceTestSocket {
    fn local_addr(&self) -> Result<std::net::SocketAddr, NetError> {
        Ok(self.logical)
    }
    async fn send_to(&self, bytes: &[u8], target: std::net::SocketAddr) -> Result<usize, NetError> {
        let is_state = matches!(
            lanvox_proto::MemberPacket::decode(bytes).map(|p| p.message),
            Ok(lanvox_proto::MemberMessage::State(_))
        );
        if lanvox_proto::is_v2_packet(bytes)
            && (self.block_v2.load(Ordering::Relaxed)
                || (is_state && self.drop_next_state.swap(false, Ordering::Relaxed)))
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return Ok(bytes.len());
        }
        let physical = self.routes.read().unwrap().get(&target).copied();
        // An advertised remote media port may not have bound yet. UDP loses
        // that datagram; it does not disconnect the sender's local adapter.
        // NotConnected would permanently poison DatagramIo's shared endpoint.
        let Some(physical) = physical else {
            return Ok(bytes.len());
        };
        Ok(self.socket.send_to(bytes, physical).await?)
    }
    async fn recv_from(&self, bytes: &mut [u8]) -> Result<(usize, std::net::SocketAddr), NetError> {
        loop {
            let (length, physical) = self.socket.recv_from(bytes).await?;
            let logical = self
                .routes
                .read()
                .unwrap()
                .iter()
                .find_map(|(logical, address)| (*address == physical).then_some(*logical));
            if let Some(logical) = logical {
                return Ok((length, logical));
            }
            // Delayed packets from a retired physical socket do not describe
            // the replacement logical connection and are discarded.
        }
    }
}

struct PresenceTestAdapter {
    endpoint: LocalEndpoint,
    socket: Arc<PresenceTestSocket>,
    peers: RwLock<Vec<PeerNodeInfo>>,
    events: broadcast::Sender<PeerTopologyEvent>,
    connected: AtomicBool,
    allow_media: AtomicBool,
    pause_media_bind_once: AtomicBool,
    media_bind_started: tokio::sync::Notify,
    media_bind_release: tokio::sync::Notify,
}
impl PresenceTestAdapter {
    async fn new(id: &str, octet: u8, routes: PresenceTestRoutes) -> Arc<Self> {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ip: std::net::IpAddr = std::net::Ipv4Addr::new(10, 90, 0, octet).into();
        routes.write().unwrap().insert(
            std::net::SocketAddr::new(ip, 19444),
            socket.local_addr().unwrap(),
        );
        let (events, _) = broadcast::channel(32);
        Arc::new(Self {
            endpoint: LocalEndpoint {
                peer_id: id.into(),
                virtual_addr: std::net::SocketAddr::new(ip, 19443),
                mode: NetworkMode::Tailscale,
                privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
                listen_urls: vec![],
            },
            socket: Arc::new(PresenceTestSocket {
                socket,
                logical: std::net::SocketAddr::new(ip, 19444),
                routes,
                block_v2: AtomicBool::new(false),
                drop_next_state: AtomicBool::new(false),
                dropped: AtomicUsize::new(0),
            }),
            peers: RwLock::new(vec![]),
            events,
            connected: AtomicBool::new(false),
            allow_media: AtomicBool::new(false),
            pause_media_bind_once: AtomicBool::new(false),
            media_bind_started: tokio::sync::Notify::new(),
            media_bind_release: tokio::sync::Notify::new(),
        })
    }
    fn peer(&self) -> PeerNodeInfo {
        PeerNodeInfo {
            peer_id: self.endpoint.peer_id.clone(),
            virtual_addr: self.endpoint.virtual_addr,
            is_direct_p2p: true,
            rtt_ms: 7.5,
            route_cost: 1,
            next_hop_peer_id: None,
        }
    }
    fn add(&self, peer: PeerNodeInfo) {
        self.peers.write().unwrap().push(peer.clone());
        let _ = self.events.send(PeerTopologyEvent::PeerJoined(peer));
    }
    fn remove(&self, id: &str) {
        self.peers
            .write()
            .unwrap()
            .retain(|peer| peer.peer_id != id);
        let _ = self
            .events
            .send(PeerTopologyEvent::PeerLeft { peer_id: id.into() });
    }
}
#[async_trait]
impl NetworkAdapter for PresenceTestAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Tailscale
    }
    async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        self.connected.store(true, Ordering::Relaxed);
        Ok(self.endpoint.clone())
    }
    async fn disconnect(&self) -> Result<(), NetError> {
        self.connected.store(false, Ordering::Relaxed);
        Ok(())
    }
    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events.subscribe()
    }
    async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        self.connected
            .load(Ordering::Relaxed)
            .then(|| self.endpoint.clone())
    }
    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
        Some(self.peers.read().unwrap().clone())
    }
    async fn bind_datagram_socket(
        &self,
        port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        if port == 19444 {
            return Ok(self.socket.clone());
        }
        assert!(
            port == 19443 && self.allow_media.load(Ordering::Relaxed),
            "presence-only test must never create a media socket"
        );
        if self.pause_media_bind_once.swap(false, Ordering::AcqRel) {
            self.media_bind_started.notify_one();
            self.media_bind_release.notified().await;
        }
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        self.socket
            .routes
            .write()
            .unwrap()
            .insert(self.endpoint.virtual_addr, socket.local_addr()?);
        Ok(Arc::new(PresenceTestSocket {
            socket,
            logical: self.endpoint.virtual_addr,
            routes: self.socket.routes.clone(),
            block_v2: AtomicBool::new(false),
            drop_next_state: AtomicBool::new(false),
            dropped: AtomicUsize::new(0),
        }))
    }
}

#[tokio::test]
async fn presence_fixture_unbound_remote_port_drops_only_that_datagram() {
    let routes = Arc::new(RwLock::new(BTreeMap::new()));
    let alice = PresenceTestAdapter::new("alice", 1, routes.clone()).await;
    let bob = PresenceTestAdapter::new("bob", 2, routes).await;
    alice.allow_media.store(true, Ordering::Release);
    bob.allow_media.store(true, Ordering::Release);
    let a = alice.bind_datagram_socket(19443).await.unwrap();
    assert_eq!(
        a.send_to(b"before bind", bob.endpoint.virtual_addr)
            .await
            .unwrap(),
        b"before bind".len(),
        "an unopened remote UDP port cannot disconnect the local adapter"
    );
    let b = bob.bind_datagram_socket(19443).await.unwrap();
    for (sender, receiver, target, source) in [
        (
            &a,
            &b,
            bob.endpoint.virtual_addr,
            alice.endpoint.virtual_addr,
        ),
        (
            &b,
            &a,
            alice.endpoint.virtual_addr,
            bob.endpoint.virtual_addr,
        ),
    ] {
        sender.send_to(b"after bind", target).await.unwrap();
        let mut bytes = [0; 32];
        let (length, from) = timeout(Duration::from_secs(1), receiver.recv_from(&mut bytes))
            .await
            .expect("same sockets receive after remote bind")
            .unwrap();
        assert_eq!(&bytes[..length], b"after bind");
        assert_eq!(from, source);
    }
}

async fn observe_presence(engine: &LanVoxEngine, condition: impl Fn(&RoomSnapshot) -> bool) {
    let mut changes = engine.subscribe_snapshots();
    loop {
        if condition(&engine.snapshot()) {
            return;
        }
        let _ = changes.recv().await;
    }
}

async fn lifecycle_engine() -> (Arc<LanVoxEngine>, Arc<PresenceTestAdapter>) {
    let routes = Arc::new(RwLock::new(BTreeMap::new()));
    let adapter = PresenceTestAdapter::new("lifecycle", 1, routes).await;
    let engine = Arc::new(LanVoxEngine::new(adapter.clone(), EngineConfig::default()));
    engine
        .create_room(
            "lifecycle".into(),
            NetworkMode::Tailscale,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    (engine, adapter)
}

#[tokio::test]
async fn voice_leases_are_monotonic_and_exact_stop_preserves_new_config_and_presence() {
    let (engine, _) = lifecycle_engine().await;
    let generation = engine.room_generation().unwrap();
    let registry = engine.state.read().unwrap().remote_video.clone();
    let share = engine.begin_local_stream().unwrap();
    let mut changes = engine.subscribe_room_voice_status();
    assert!(changes.borrow().is_none());
    let first = engine.reserve_room_voice(generation).await.unwrap();
    changes.changed().await.unwrap();
    assert_eq!(
        changes.borrow().as_ref().unwrap().phase,
        RoomVoicePhase::PreparingNative
    );
    assert!(!first.gate.is_enabled());
    engine
        .start_room_voice_for_lease(&first, VoiceSessionConfig::default())
        .await
        .unwrap();
    assert_eq!(
        engine.room_voice_status().unwrap().phase,
        RoomVoicePhase::WaitingForPeer
    );
    assert!(
        !engine.audio_telemetry().running,
        "no peers never constructs audio devices or a worker"
    );
    let second = engine.reserve_room_voice(generation).await.unwrap();
    assert!(second.operation() > first.operation());
    assert!(first.gate.is_revoked());
    assert!(!engine.room_voice_is_current(&first));
    engine
        .start_room_voice_for_lease(&second, VoiceSessionConfig::default())
        .await
        .unwrap();
    engine.stop_room_voice_for_lease(&first).await;
    assert!(engine.room_voice_is_current(&second));
    assert_eq!(
        engine.room_voice_status().unwrap().operation,
        second.operation().to_string()
    );
    {
        let guard = engine.session.lock().await;
        let room = guard.as_ref().unwrap();
        assert_eq!(
            room.voice_config
                .as_ref()
                .unwrap()
                .borrow()
                .as_ref()
                .unwrap()
                .lease
                .as_ref(),
            Some(&second)
        );
        assert!(room.voice.is_none());
        assert!(!room.voice_discovery.as_ref().unwrap().is_finished());
        assert!(Arc::ptr_eq(
            &registry,
            &room.member_bridge.as_ref().unwrap().remote_video
        ));
    }
    assert!(engine.is_local_stream_current(&share));
    assert!(engine.revoke_room_voice(&second, VoiceInterruptionReason::FocusTransient));
    assert!(!engine.revoke_room_voice(&second, VoiceInterruptionReason::FocusLoss));
    engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(!second.gate.enable());
    assert!(engine
        .start_room_voice_for_lease(&second, VoiceSessionConfig::default())
        .await
        .is_err());
    engine.stop_room_voice_for_lease(&second).await;
    assert_eq!(
        engine.room_voice_status().unwrap().phase,
        RoomVoicePhase::Interrupted
    );
    assert_eq!(engine.room_generation(), Some(generation));
    let retained = engine.snapshot();
    assert!(retained.ticket.is_some());
    let endpoint = retained.local_endpoint.as_ref().unwrap();
    assert!(retained.room_state.members.contains_key(&endpoint.peer_id));
    assert!(!engine
        .session
        .lock()
        .await
        .as_ref()
        .unwrap()
        .voice_discovery
        .as_ref()
        .unwrap()
        .is_finished());
    engine.leave_room().await.unwrap();
    assert!(engine.room_voice_status().is_none());
}

#[tokio::test]
async fn old_generation_voice_lease_cannot_reserve_start_or_stop_a_rejoined_room() {
    let (engine, _) = lifecycle_engine().await;
    let old_generation = engine.room_generation().unwrap();
    let ticket = engine.snapshot().ticket.unwrap();
    let old = engine.reserve_room_voice(old_generation).await.unwrap();
    engine.leave_room().await.unwrap();
    assert!(old.gate.is_revoked());
    engine.join_room(&ticket).await.unwrap();
    let generation = engine.room_generation().unwrap();
    assert_ne!(
        generation, old_generation,
        "same room ticket still gets fresh local authority"
    );
    assert!(engine.reserve_room_voice(old_generation).await.is_err());
    let current = engine.reserve_room_voice(generation).await.unwrap();
    engine
        .start_room_voice_for_lease(&current, VoiceSessionConfig::default())
        .await
        .unwrap();
    assert!(engine
        .start_room_voice_for_lease(&old, VoiceSessionConfig::default())
        .await
        .is_err());
    assert!(!engine.revoke_room_voice(&old, VoiceInterruptionReason::ServiceDestroyed));
    engine.stop_room_voice_for_lease(&old).await;
    assert!(engine.room_voice_is_current(&current));
    assert_eq!(
        engine.room_voice_status().unwrap().operation,
        current.operation().to_string()
    );
    assert_eq!(current.generation_hex().len(), 32);
    let status = serde_json::to_value(engine.room_voice_status().unwrap()).unwrap();
    assert_eq!(status["phase"], "waiting_for_peer");
    assert_eq!(status["operation"], current.operation().to_string());
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn revoked_voice_constructor_never_commits_or_opens_its_audio_gate() {
    let (engine, adapter) = lifecycle_engine().await;
    adapter.allow_media.store(true, Ordering::Release);
    adapter.pause_media_bind_once.store(true, Ordering::Release);
    let lease = engine
        .reserve_room_voice(engine.room_generation().unwrap())
        .await
        .unwrap();
    let constructing_engine = engine.clone();
    let constructing_lease = lease.clone();
    let startup = tokio::spawn(async move {
        let identity = lanvox_transport::QuicIdentity::generate().unwrap();
        constructing_engine
            .start_voice_session_in_generation(
                &identity,
                vec![],
                VoiceSessionConfig::default(),
                Some(constructing_lease.generation.0),
                Some(&constructing_lease),
            )
            .await
    });
    timeout(
        Duration::from_secs(2),
        adapter.media_bind_started.notified(),
    )
    .await
    .unwrap();
    assert_eq!(
        engine.room_voice_status().unwrap().phase,
        RoomVoicePhase::StartingMedia
    );
    assert!(engine.revoke_room_voice(&lease, VoiceInterruptionReason::NotificationStop));
    engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
    adapter.media_bind_release.notify_one();
    assert!(timeout(Duration::from_secs(3), startup)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert!(engine
        .session
        .lock()
        .await
        .as_ref()
        .unwrap()
        .voice
        .is_none());
    assert!(!engine.audio_telemetry().running);
    assert!(!lease.gate.enable());
    assert_eq!(
        engine.room_voice_status().unwrap().reason,
        Some(VoiceInterruptionReason::NotificationStop)
    );
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn leave_revokes_constructing_voice_before_waiting_for_the_session_lock() {
    let (engine, adapter) = lifecycle_engine().await;
    adapter.allow_media.store(true, Ordering::Release);
    adapter.pause_media_bind_once.store(true, Ordering::Release);
    let lease = engine
        .reserve_room_voice(engine.room_generation().unwrap())
        .await
        .unwrap();
    let start_engine = engine.clone();
    let start_lease = lease.clone();
    let startup = tokio::spawn(async move {
        let identity = lanvox_transport::QuicIdentity::generate().unwrap();
        start_engine
            .start_voice_session_in_generation(
                &identity,
                vec![],
                VoiceSessionConfig::default(),
                Some(start_lease.generation.0),
                Some(&start_lease),
            )
            .await
    });
    timeout(
        Duration::from_secs(2),
        adapter.media_bind_started.notified(),
    )
    .await
    .unwrap();
    let leave_engine = engine.clone();
    let leave = tokio::spawn(async move { leave_engine.leave_room().await });
    timeout(Duration::from_secs(2), async {
        while !lease.gate.is_revoked() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        !leave.is_finished(),
        "constructor still owns session, but permission is already gone"
    );
    adapter.media_bind_release.notify_one();
    assert!(timeout(Duration::from_secs(3), startup)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    timeout(Duration::from_secs(3), leave)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(engine.room_voice_status().is_none());
    assert!(engine.room_generation().is_none());
    assert!(!engine.audio_telemetry().running);
}

#[tokio::test]
async fn leased_constructor_failure_is_terminal_but_new_operation_can_run() {
    let (engine, adapter) = lifecycle_engine().await;
    adapter.allow_media.store(true, Ordering::Release);
    engine.start_room_presence().await.unwrap();
    let first = engine
        .reserve_room_voice(engine.room_generation().unwrap())
        .await
        .unwrap();
    let identity = lanvox_transport::QuicIdentity::generate().unwrap();
    let remote_identity = lanvox_transport::QuicIdentity::generate().unwrap();
    let pins = vec![TrustedVoicePeer {
        peer_id: "remote".into(),
        fingerprint: remote_identity.fingerprint(),
    }];
    let mut invalid = VoiceSessionConfig::default();
    invalid.audio.sample_rate_hz = 123;
    assert!(matches!(
        engine
            .start_voice_session_in_generation(
                &identity,
                pins.clone(),
                invalid,
                Some(first.generation.0),
                Some(&first)
            )
            .await,
        Err(CoreError::Voice(VoiceSessionError::Audio(
            lanvox_audio::AudioError::UnsupportedConfiguration
        )))
    ));
    assert_eq!(
        engine.room_voice_status().unwrap().phase,
        RoomVoicePhase::Failed
    );
    assert!(first.gate.is_revoked());
    let next = engine
        .reserve_room_voice(engine.room_generation().unwrap())
        .await
        .unwrap();
    engine
        .start_voice_session_in_generation(
            &identity,
            pins,
            VoiceSessionConfig::default(),
            Some(next.generation.0),
            Some(&next),
        )
        .await
        .unwrap();
    assert_eq!(
        engine.room_voice_status().unwrap().phase,
        RoomVoicePhase::MediaRunning
    );
    let channels = engine.voice_audio_channels().await.unwrap();
    assert!(channels.controls().media_permitted());
    engine.stop_room_voice_for_lease(&first).await;
    assert!(channels.controls().media_permitted());
    assert!(engine.revoke_room_voice(&next, VoiceInterruptionReason::DeviceError));
    engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(channels.try_encoded().is_none() && channels.try_playback().is_none());
    engine.stop_room_voice_for_lease(&next).await;
    assert!(engine.voice_audio_channels().await.is_none());
    let retained = engine.snapshot();
    assert!(retained.ticket.is_some());
    let endpoint = retained.local_endpoint.as_ref().unwrap();
    assert!(retained.room_state.members.contains_key(&endpoint.peer_id));
    assert!(!engine
        .session
        .lock()
        .await
        .as_ref()
        .unwrap()
        .voice_discovery
        .as_ref()
        .unwrap()
        .is_finished());
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn leased_voice_waits_for_peer_then_runs_real_quic_and_revokes_without_stopping_presence() {
    let routes = Arc::new(RwLock::new(BTreeMap::new()));
    let a = PresenceTestAdapter::new("alice", 1, routes.clone()).await;
    let b = PresenceTestAdapter::new("bob", 2, routes).await;
    a.add(b.peer());
    b.add(a.peer());
    a.allow_media.store(true, Ordering::Release);
    b.allow_media.store(true, Ordering::Release);
    let alice = Arc::new(LanVoxEngine::new(a, EngineConfig::default()));
    let bob = Arc::new(LanVoxEngine::new(b, EngineConfig::default()));
    // Runtime preferences deliberately override VoiceSessionConfig. Keep this
    // constant-amplitude virtual fixture independent of the VAD's DC rejection.
    alice.set_audio_dsp_options(false, false);
    bob.set_audio_dsp_options(false, false);
    let stage = Arc::new(std::sync::Mutex::new("create and join"));
    let body_stage = stage.clone();
    let aa = alice.clone();
    let bb = bob.clone();
    let mut body = tokio::spawn(async move {
        let ticket = aa
            .create_room(
                "leased".into(),
                NetworkMode::Tailscale,
                "Alice".into(),
                vec![],
                None,
            )
            .await
            .unwrap()
            .ticket
            .unwrap();
        bb.join_room(&ticket).await.unwrap();
        aa.start_room_presence().await.unwrap();
        bb.start_room_presence().await.unwrap();
        let lease = aa
            .reserve_room_voice(aa.room_generation().unwrap())
            .await
            .unwrap();
        let config = VoiceSessionConfig {
            audio: AudioPipelineConfig {
                noise_suppression: NoiseSuppressionMode::Off,
                dtx_enabled: false,
                ..Default::default()
            },
            ..Default::default()
        };
        aa.start_room_voice_for_lease(&lease, config.clone())
            .await
            .unwrap();
        *body_stage.lock().unwrap() = "authenticated presence without media";
        timeout(
            Duration::from_secs(3),
            observe_presence(&bb, |snapshot| {
                snapshot.member_sync_status.get("alice") == Some(&MemberSyncStatus::Fresh)
            }),
        )
        .await
        .expect("signed presence arrives before either peer opens media");
        assert_eq!(
            aa.room_voice_status().unwrap().phase,
            RoomVoicePhase::WaitingForPeer
        );
        assert!(
            aa.voice_audio_channels().await.is_none(),
            "presence alone opens no media runtime"
        );
        let other = bb
            .reserve_room_voice(bb.room_generation().unwrap())
            .await
            .unwrap();
        bb.start_room_voice_for_lease(&other, config).await.unwrap();
        *body_stage.lock().unwrap() = "leased QUIC construction and connection";
        let mut last_connected = Vec::new();
        let connected = timeout(Duration::from_secs(5), async {
            loop {
                let connected = aa
                    .session
                    .lock()
                    .await
                    .as_ref()
                    .and_then(|room| room.voice.as_ref())
                    .map(|voice| voice.connected_peers())
                    .unwrap_or_default();
                let alice_connected = connected == ["bob"];
                last_connected = connected;
                if alice_connected
                    && bb
                        .room_voice_status()
                        .is_some_and(|status| status.phase == RoomVoicePhase::MediaRunning)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        if connected.is_err() {
            for engine in [&aa, &bb] {
                eprintln!("leased QUIC recent network diagnostics:");
                for entry in engine.snapshot().logs.iter().rev().take(8) {
                    eprintln!("{}", entry.message);
                }
            }
        }
        assert!(connected.is_ok(), "leased QUIC did not connect: peers={last_connected:?}, alice={:?}, bob={:?}, alice_audio={:?}, bob_audio={:?}", aa.room_voice_status(), bb.room_voice_status(), aa.audio_telemetry(), bb.audio_telemetry());
        assert_eq!(
            aa.room_voice_status().unwrap().phase,
            RoomVoicePhase::MediaRunning
        );
        let channels = aa.voice_audio_channels().await.unwrap();
        *body_stage.lock().unwrap() = "real encoded voice reaches Bob jitter buffer";
        let received = timeout(Duration::from_secs(3), async {
            loop {
                channels.push_capture(lanvox_audio::AudioFrame {
                    samples: [0.2; lanvox_audio::FRAME_SAMPLES],
                });
                if bb.audio_telemetry().peers.contains_key("alice") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(
            received.is_ok(),
            "leased audio did not arrive: alice={:?}, bob={:?}, alice_audio={:?}, bob_audio={:?}",
            aa.room_voice_status(),
            bb.room_voice_status(),
            aa.audio_telemetry(),
            bb.audio_telemetry()
        );
        let generation = aa.room_generation();
        assert!(aa.revoke_room_voice(&lease, VoiceInterruptionReason::FocusLoss));
        aa.update_audio_state(false, false, NoiseSuppressionMode::Off);
        assert!(channels.try_encoded().is_none() && channels.try_playback().is_none());
        *body_stage.lock().unwrap() = "exact-operation media teardown";
        timeout(Duration::from_secs(4), aa.stop_room_voice_for_lease(&lease))
            .await
            .expect("exact-operation media teardown is bounded");
        assert!(aa.voice_audio_channels().await.is_none());
        assert_eq!(aa.room_generation(), generation);
        let retained = aa.snapshot();
        assert_eq!(retained.ticket.as_ref().unwrap().room_id, ticket.room_id);
        assert_eq!(retained.local_endpoint.as_ref().unwrap().peer_id, "alice");
        assert!(retained.room_state.members.contains_key("alice"));
        assert!(retained.room_state.members.contains_key("bob"));
        assert!(retained.peers.iter().any(|peer| peer.peer_id == "bob"));
        assert!(!aa
            .session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .voice_discovery
            .as_ref()
            .unwrap()
            .is_finished());
        // The member-state channel remains authoritative after media shutdown.
        aa.update_audio_state(true, true, NoiseSuppressionMode::Off);
        *body_stage.lock().unwrap() = "signed state after media stop";
        timeout(
            Duration::from_secs(3),
            observe_presence(&bb, |snapshot| {
                snapshot
                    .room_state
                    .members
                    .get("alice")
                    .is_some_and(|member| member.is_muted && member.is_deafened)
            }),
        )
        .await
        .expect("mute and deafen remain synchronized after exact media stop");
        assert_eq!(
            aa.room_voice_status().unwrap().phase,
            RoomVoicePhase::Interrupted
        );
        assert!(!lease.gate.enable());
    });
    let outcome = timeout(Duration::from_secs(15), &mut body).await;
    let diagnostic = format!(
        "stage={}, alice={:?}, bob={:?}, alice_audio={:?}, bob_audio={:?}",
        *stage.lock().unwrap(),
        alice.room_voice_status(),
        bob.room_voice_status(),
        alice.audio_telemetry(),
        bob.audio_telemetry()
    );
    if outcome.is_err() {
        body.abort();
        let _ = body.await;
    }
    // Always release sockets/workers, including an assertion failure or timeout.
    alice.leave_room().await.unwrap();
    bob.leave_room().await.unwrap();
    outcome
        .unwrap_or_else(|_| panic!("leased QUIC lifecycle exceeded 15 seconds: {diagnostic}"))
        .unwrap();
}

#[tokio::test]
async fn authenticated_presence_syncs_without_media_and_recovers_dropped_full_state() {
    let routes = Arc::new(RwLock::new(BTreeMap::new()));
    let a = PresenceTestAdapter::new("alice", 1, routes.clone()).await;
    let b = PresenceTestAdapter::new("bob", 2, routes.clone()).await;
    let c = PresenceTestAdapter::new("carol", 3, routes).await;
    a.add(b.peer());
    b.add(a.peer());
    let alice = Arc::new(LanVoxEngine::new(a.clone(), EngineConfig::default()));
    let bob = Arc::new(LanVoxEngine::new(b.clone(), EngineConfig::default()));
    let carol = Arc::new(LanVoxEngine::new(c.clone(), EngineConfig::default()));
    let aa = alice.clone();
    let bb = bob.clone();
    let cc = carol.clone();
    let mut body = tokio::spawn(async move {
        let ticket = aa
            .create_room(
                "state".into(),
                NetworkMode::Tailscale,
                "Alice".into(),
                vec![],
                None,
            )
            .await
            .unwrap()
            .ticket
            .unwrap();
        bb.join_room(&ticket).await.unwrap();
        aa.start_room_presence().await.unwrap();
        bb.start_room_presence().await.unwrap();
        observe_presence(&aa, |s| {
            s.member_sync_status.get("bob") == Some(&MemberSyncStatus::Fresh)
        })
        .await;
        observe_presence(&bb, |s| {
            s.member_sync_status.get("alice") == Some(&MemberSyncStatus::Fresh)
        })
        .await;
        assert!(aa.voice_audio_channels().await.is_none());
        assert!(bb.voice_audio_channels().await.is_none());
        let fingerprint = aa
            .session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .presence_identity
            .fingerprint();
        aa.stop_voice_session().await;
        aa.start_room_presence().await.unwrap();
        assert_eq!(
            aa.session
                .lock()
                .await
                .as_ref()
                .unwrap()
                .presence_identity
                .fingerprint(),
            fingerprint
        );
        a.socket.drop_next_state.store(true, Ordering::Relaxed);
        aa.update_audio_state(true, true, NoiseSuppressionMode::Off);
        observe_presence(&bb, |s| {
            s.room_state.members["alice"].is_muted && s.room_state.members["alice"].is_deafened
        })
        .await;
        assert_eq!(a.socket.dropped.load(Ordering::Relaxed), 1);
        assert_eq!(
            bb.snapshot().room_state.members["alice"].metrics.rtt_ms,
            7.5
        );
        assert_eq!(bb.snapshot().room_state.members["alice"].state_version, 2);
        // A valid legacy nickname must not supersede confirmed v2 state.
        let legacy = VoicePeerAnnouncement::sign(&ticket, "alice", fingerprint, now_ms())
            .with_display_name(&ticket, "Old nickname".into());
        a.socket
            .send_to(&serde_json::to_vec(&legacy).unwrap(), b.socket.logical)
            .await
            .unwrap();
        bb.update_audio_state(true, false, NoiseSuppressionMode::Off);
        observe_presence(&aa, |s| s.room_state.members["bob"].is_muted).await;
        assert_eq!(
            bb.snapshot().room_state.members["alice"].display_name,
            "Alice"
        );
        a.add(c.peer());
        b.add(c.peer());
        c.add(a.peer());
        c.add(b.peer());
        cc.join_room(&ticket).await.unwrap();
        cc.start_room_presence().await.unwrap();
        observe_presence(&cc, |s| {
            s.member_sync_status.get("alice") == Some(&MemberSyncStatus::Fresh)
                && s.room_state.members["alice"].is_deafened
        })
        .await;
        assert!(cc.voice_audio_channels().await.is_none());
    });
    let result = timeout(Duration::from_secs(15), &mut body).await;
    if result.is_err() {
        body.abort();
        let _ = body.await;
    }
    for engine in [&alice, &bob, &carol] {
        engine.leave_room().await.unwrap();
        assert!(engine.session.lock().await.is_none());
    }
    assert!(
        matches!(result, Ok(Ok(()))),
        "presence body failed: {result:?}"
    );
}

#[tokio::test]
async fn presence_stale_rejoin_and_old_room_generation_are_isolated() {
    let routes = Arc::new(RwLock::new(BTreeMap::new()));
    let a = PresenceTestAdapter::new("alice", 1, routes.clone()).await;
    let b = PresenceTestAdapter::new("bob", 2, routes).await;
    a.add(b.peer());
    b.add(a.peer());
    let alice = Arc::new(LanVoxEngine::new(a.clone(), EngineConfig::default()));
    let bob = Arc::new(LanVoxEngine::new(b.clone(), EngineConfig::default()));
    let aa = alice.clone();
    let bb = bob.clone();
    let mut body = tokio::spawn(async move {
        let ticket = aa
            .create_room(
                "stale".into(),
                NetworkMode::Tailscale,
                "Alice".into(),
                vec![],
                None,
            )
            .await
            .unwrap()
            .ticket
            .unwrap();
        bb.join_room(&ticket).await.unwrap();
        aa.start_room_presence().await.unwrap();
        bb.start_room_presence().await.unwrap();
        observe_presence(&aa, |s| {
            s.member_sync_status.get("bob") == Some(&MemberSyncStatus::Fresh)
        })
        .await;
        let old_generation = aa.session.lock().await.as_ref().unwrap().generation;
        let bob_session = bb.session.lock().await.as_ref().unwrap().member_session_id;
        b.socket.block_v2.store(true, Ordering::Relaxed);
        observe_presence(&aa, |s| {
            s.member_sync_status.get("bob") == Some(&MemberSyncStatus::Stale)
        })
        .await;
        b.socket.block_v2.store(false, Ordering::Relaxed);
        observe_presence(&aa, |s| {
            s.member_sync_status.get("bob") == Some(&MemberSyncStatus::Fresh)
        })
        .await;
        // Same overlay ID, fresh member session, revision resets only after challenge.
        bb.leave_room().await.unwrap();
        bb.join_room(&ticket).await.unwrap();
        bb.start_room_presence().await.unwrap();
        assert_ne!(
            bb.session.lock().await.as_ref().unwrap().member_session_id,
            bob_session
        );
        bb.update_audio_state(true, false, NoiseSuppressionMode::Off);
        observe_presence(&aa, |s| s.room_state.members["bob"].is_muted).await;
        a.remove("bob");
        observe_presence(&aa, |s| {
            !s.room_state.members.contains_key("bob") && !s.member_sync_status.contains_key("bob")
        })
        .await;
        aa.leave_room().await.unwrap();
        aa.join_room(&ticket).await.unwrap();
        let before = aa.snapshot();
        let socket: Arc<dyn AsyncDatagramSocket> = a.socket.clone();
        crate::room_voice::process_sync_actions(
            &aa,
            &socket,
            old_generation,
            &[],
            vec![crate::member_sync::MemberSyncAction::Stale {
                peer_id: "alice".into(),
            }],
        )
        .await;
        assert_eq!(
            aa.snapshot(),
            before,
            "old generation must not publish into rejoined room"
        );
    });
    let result = timeout(Duration::from_secs(15), &mut body).await;
    if result.is_err() {
        body.abort();
        let _ = body.await;
    }
    alice.leave_room().await.unwrap();
    bob.leave_room().await.unwrap();
    assert!(
        matches!(result, Ok(Ok(()))),
        "presence body failed: {result:?}"
    );
}

#[tokio::test]
async fn invalid_member_names_preserve_healthy_room_and_valid_utf8_boundary_joins() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::Tailscale, 16));
    let engine = LanVoxEngine::new(adapter.clone(), EngineConfig::default());
    let healthy = engine
        .create_room(
            "healthy".into(),
            NetworkMode::Tailscale,
            "Alice".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    let invitation = healthy.ticket_uri.clone().unwrap();
    let before = engine.snapshot();
    for invalid in [
        String::new(),
        "bad\nname".into(),
        "a".repeat(257),
        "界".repeat(86),
    ] {
        let error = engine
            .create_room(
                "invalid".into(),
                NetworkMode::Tailscale,
                invalid.clone(),
                vec![],
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            CoreError::Voice(VoiceSessionError::Trust("invalid member display name"))
        ));
        assert_eq!(engine.snapshot(), before);
        let error = engine
            .join_room_uri(&invitation, invalid)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            CoreError::Voice(VoiceSessionError::Trust("invalid member display name"))
        ));
        assert_eq!(engine.snapshot(), before);
    }
    assert_eq!(
        adapter.disconnected.load(Ordering::Relaxed),
        0,
        "invalid switch must not stop healthy room"
    );
    // Limits count encoded UTF-8 bytes, not scalar values or UI characters.
    let valid = format!("{}a", "界".repeat(85));
    assert_eq!(valid.len(), 256);
    let joined = engine
        .join_room_uri(&invitation, valid.clone())
        .await
        .unwrap();
    assert_eq!(joined.room_state.members["local-test"].display_name, valid);
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn measured_link_metrics_and_local_dsp_never_advance_member_owned_revision() {
    let adapter = Arc::new(TestAdapter::new(NetworkMode::Tailscale, 16));
    let engine = LanVoxEngine::new(adapter, EngineConfig::default());
    engine
        .create_room(
            "ownership".into(),
            NetworkMode::Tailscale,
            "Alice".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    {
        let mut state = engine.state.write().unwrap();
        state.update_peer(peer("remote", 5.0));
        let remote = state.room_state.members.get_mut("remote").unwrap();
        remote.state_version = 5;
        remote.is_muted = true;
        remote.is_deafened = true;
        for rtt in [1.0, 20.0, 500.0] {
            let mut measured = peer("remote", rtt);
            measured.is_direct_p2p = rtt < 100.0;
            state.update_peer(measured);
            let remote = &state.room_state.members["remote"];
            assert_eq!(remote.state_version, 5);
            assert!(remote.is_muted && remote.is_deafened);
            assert_eq!(remote.metrics.rtt_ms, rtt);
            assert_eq!(remote.metrics.is_direct_p2p, rtt < 100.0);
        }
    }
    let original = engine.snapshot().room_state.members["local-test"].state_version;
    let mode = if engine.snapshot().audio.noise_suppression == NoiseSuppressionMode::Off {
        NoiseSuppressionMode::DeepFilterNet3
    } else {
        NoiseSuppressionMode::Off
    };
    engine.update_audio_state(false, false, mode);
    engine.set_audio_dsp_options(false, false);
    engine.set_input_gain(120);
    engine.set_peer_volume("remote", 50);
    assert_eq!(
        engine.snapshot().room_state.members["local-test"].state_version,
        original
    );
    engine.update_audio_state(true, false, mode);
    assert_eq!(
        engine.snapshot().room_state.members["local-test"].state_version,
        original + 1
    );
    engine.update_audio_state(true, false, mode);
    assert_eq!(
        engine.snapshot().room_state.members["local-test"].state_version,
        original + 1
    );
    engine.leave_room().await.unwrap();
}

async fn observe_engine_voice_pair(a: &LanVoxEngine, b: &LanVoxEngine) {
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    let began = Instant::now();
    let mut reported = false;
    loop {
        let a_ready = a
            .session
            .lock()
            .await
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .is_some_and(|voice| !voice.connected_peers().is_empty());
        let b_ready = b
            .session
            .lock()
            .await
            .as_ref()
            .and_then(|room| room.voice.as_ref())
            .is_some_and(|voice| !voice.connected_peers().is_empty());
        if a_ready && b_ready {
            return;
        }
        if !reported && began.elapsed() > Duration::from_secs(3) {
            reported = true;
            eprintln!("voice pair pending: a={a_ready} b={b_ready}");
            for engine in [a, b] {
                for log in engine.snapshot().logs.iter().rev().take(8) {
                    eprintln!("{}", log.message);
                }
            }
        }
        tick.tick().await;
    }
}

fn stream_test_metadata() -> StreamMetadata {
    StreamMetadata {
        stream_id: 2,
        codec: "lanvox-screen".into(),
        width: 16,
        height: 16,
        fps: 30,
        max_bitrate_kbps: 1000,
        has_game_audio: false,
    }
}

#[tokio::test]
async fn video_feedback_requires_published_lease_and_rejects_stale_or_replaced_envelopes() {
    let engine = LanVoxEngine::new(
        Arc::new(TestAdapter::new(NetworkMode::Tailscale, 16)),
        EngineConfig::default(),
    );
    engine
        .create_room(
            "feedback".into(),
            NetworkMode::Tailscale,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    let pending = engine.begin_local_stream().unwrap();
    assert!(engine.video_feedback_for_stream(&pending).await.is_none());
    assert!(engine.publish_local_stream(&pending, stream_test_metadata(), 0));
    // A share with no authenticated media connection reports Unknown; absence
    // of voice/video activity never implies available bandwidth.
    let first = engine.video_feedback_for_stream(&pending).await.unwrap();
    assert_eq!(first.sequence(), 1);
    assert_eq!(
        first.feedback().status,
        lanvox_video::VideoNetworkStatus::Unknown
    );
    assert!(engine.is_video_feedback_current(&first.clone()));
    assert!(
        engine.video_feedback_for_stream(&pending).await.is_none(),
        "reading twice cannot create another decision"
    );
    let mut expired = first.clone();
    expired.feedback.observed_at = Instant::now() - Duration::from_secs(2);
    assert!(!engine.is_video_feedback_current(&expired));
    let replacement = engine.replace_local_stream(&pending).unwrap();
    assert!(!engine.is_video_feedback_current(&first));
    assert!(engine.video_feedback_for_stream(&pending).await.is_none());
    assert!(engine
        .video_feedback_for_stream(&replacement)
        .await
        .is_none());
    // Replacing a share advances the shared frame timeline; the first coded
    // frame in this lease is therefore one, rather than the old lease's zero.
    assert!(engine.publish_local_stream(&replacement, stream_test_metadata(), 1));
    let next = engine
        .video_feedback_for_stream(&replacement)
        .await
        .unwrap();
    assert_eq!(
        next.sequence(),
        1,
        "a replacement starts its own bounded tracker"
    );
    assert!(engine.is_video_feedback_current(&next));
    assert!(engine.stop_local_stream(&replacement));
    assert!(!engine.is_video_feedback_current(&next));
    assert!(engine
        .video_feedback_for_stream(&replacement)
        .await
        .is_none());
    engine.leave_room().await.unwrap();
    assert!(!engine.is_video_feedback_current(&first));
}

fn stream_test_packets(timeline: lanvox_video::FrameTimeline) -> Vec<VideoPacket> {
    use lanvox_video::VideoEncoder;
    let frame = CapturedFrame::new(16, 16, 0, vec![127; 16 * 16 * 4]).unwrap();
    let encoded = lanvox_video::LanVoxScreenCodec::new()
        .with_frame_timeline(timeline)
        .encode(&frame, true)
        .unwrap();
    lanvox_video::VideoPacketizer::new(2)
        .packetize(&encoded)
        .unwrap()
}

#[tokio::test]
async fn guarded_stream_resize_preserves_identity_but_never_publishes_closed_child() {
    let (engine, _) = lifecycle_engine().await;
    let root = lanvox_transport::MediaSendAuthority::new();
    assert!(engine.begin_local_stream_guarded(root.fence()).is_none());
    let child = root.child().unwrap();
    let pending = engine.begin_local_stream().unwrap();
    let first = engine
        .replace_local_stream_guarded(&pending, child.fence())
        .unwrap();
    let packets = stream_test_packets(first.frame_timeline());
    let metadata = stream_test_metadata();
    assert!(engine.publish_local_stream(&first, metadata.clone(), packets[0].header.frame_id));
    assert!(engine
        .state
        .read()
        .unwrap()
        .stream_packets_are_current(&first, &packets));
    assert!(engine
        .replace_local_stream_guarded(&first, child.fence())
        .is_none());
    assert!(engine.replace_local_stream(&first).is_none());
    let other = lanvox_transport::MediaSendAuthority::new();
    assert!(engine
        .replace_local_stream_guarded(&first, other.child().unwrap().fence())
        .is_none());
    child.revoke(); // Native resize retires before entering core.
    assert!(engine.suspend_local_stream_for_resize(&first));
    assert!(engine.is_local_stream_current(&first));
    assert!(!engine.publish_local_stream(&first, metadata.clone(), packets[0].header.frame_id));
    assert!(!engine
        .state
        .read()
        .unwrap()
        .stream_packets_are_current(&first, &packets));
    assert!(engine
        .snapshot()
        .room_state
        .members
        .values()
        .all(|member| member.active_stream.is_none()));
    let fresh = root.child().unwrap();
    let second = engine
        .replace_local_stream_guarded(&first, fresh.fence())
        .unwrap();
    let new_packets = stream_test_packets(second.frame_timeline());
    assert!(engine.publish_local_stream(&second, metadata, new_packets[0].header.frame_id));
    assert!(!engine.stop_local_stream_fail_closed(&first));
    assert!(fresh.fence().is_current());
    root.revoke();
    assert!(!engine
        .state
        .read()
        .unwrap()
        .stream_packets_are_current(&second, &new_packets));
    assert!(engine.stop_local_stream_fail_closed(&second));
    assert!(!engine.is_local_stream_current(&second));
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn guarded_queued_send_cannot_cross_synchronous_stop_or_room_replacement() {
    let (engine, _) = lifecycle_engine().await;
    let root = lanvox_transport::MediaSendAuthority::new();
    let child = root.child().unwrap();
    let lease = engine.begin_local_stream_guarded(child.fence()).unwrap();
    let packets = stream_test_packets(lease.frame_timeline());
    assert!(engine.publish_local_stream(
        &lease,
        stream_test_metadata(),
        packets[0].header.frame_id
    ));
    let session = engine.session.lock().await;
    let sending = engine.clone();
    let old = lease.clone();
    let queued =
        tokio::spawn(async move { sending.send_video_packets_for_stream(&old, packets).await });
    assert!(engine.stop_local_stream_fail_closed(&lease));
    assert!(!child.fence().is_current());
    let successor_root = lanvox_transport::MediaSendAuthority::new();
    let successor = successor_root.child().unwrap();
    let current = engine
        .begin_local_stream_guarded(successor.fence())
        .unwrap();
    assert!(!engine.stop_local_stream_fail_closed(&lease));
    assert!(successor.fence().is_current());
    drop(session);
    assert_eq!(queued.await.unwrap(), 0);
    engine.leave_room().await.unwrap();
    assert!(
        !successor.fence().is_current(),
        "room teardown retires its child"
    );
    assert!(engine
        .replace_local_stream_guarded(&current, successor_root.child().unwrap().fence())
        .is_none());
}

#[tokio::test]
async fn capture_source_root_cannot_bind_again_after_leave_and_rejoin_same_room() {
    let (engine, _) = lifecycle_engine().await;
    let root = lanvox_transport::MediaSendAuthority::new();
    let first = engine
        .begin_local_stream_guarded(root.child().unwrap().fence())
        .unwrap();
    let old_room = first.room_generation;
    engine.leave_room().await.unwrap();
    engine
        .create_room(
            "same room".into(),
            NetworkMode::Tailscale,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    assert_ne!(engine.room_generation().unwrap().0, old_room);
    let fresh_child = root.child().unwrap(); // Source is open, but pinned to its original room.
    assert!(engine
        .begin_local_stream_guarded(fresh_child.fence())
        .is_none());
    let new_pending = engine.begin_local_stream().unwrap();
    assert!(engine
        .replace_local_stream_guarded(&new_pending, fresh_child.fence())
        .is_none());
    assert!(engine.is_local_stream_current(&new_pending));
    let new_root = lanvox_transport::MediaSendAuthority::new();
    assert!(engine
        .replace_local_stream_guarded(&new_pending, new_root.child().unwrap().fence())
        .is_some());
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn guarded_stop_recovers_poison_without_claiming_presence_was_cleared() {
    let (engine, _) = lifecycle_engine().await;
    let root = lanvox_transport::MediaSendAuthority::new();
    let child = root.child().unwrap();
    let lease = engine.begin_local_stream_guarded(child.fence()).unwrap();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _state = engine.state.write().unwrap();
        panic!("injected stream publication transaction panic");
    }))
    .is_err());
    assert!(!engine.stop_local_stream_fail_closed(&lease));
    assert!(!child.fence().is_current());
    assert!(!engine.suspend_local_stream_for_resize(&lease));
    // Restore only the test lock to permit normal room cleanup. Production
    // intentionally retains poison and cannot reopen this authority.
    engine.state.clear_poison();
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn local_stream_leases_publish_once_and_isolate_stop_replacement_and_rooms() {
    let engine = Arc::new(LanVoxEngine::new(
        Arc::new(TestAdapter::new(NetworkMode::Tailscale, 16)),
        EngineConfig::default(),
    ));
    assert!(engine.begin_local_stream().is_none());
    let current = engine.clone();
    let mut body = tokio::spawn(async move {
        let ticket = current
            .create_room(
                "streams".into(),
                NetworkMode::Tailscale,
                "local".into(),
                vec![],
                None,
            )
            .await
            .unwrap()
            .ticket
            .unwrap();
        let metadata = stream_test_metadata();
        let first = current.begin_local_stream().unwrap();
        let first_packets = stream_test_packets(first.frame_timeline());
        assert_eq!(first_packets[0].header.frame_id, 0);
        assert!(!current
            .state
            .read()
            .unwrap()
            .stream_packets_are_current(&first, &first_packets));
        assert!(current.is_local_stream_current(&first));
        assert_eq!(
            current.snapshot().room_state.members["local-test"].state_version,
            1
        );
        assert!(current.snapshot().room_state.members["local-test"]
            .active_stream
            .is_none());
        let mut invalid = metadata.clone();
        invalid.width = 0;
        assert!(!current.publish_local_stream(&first, invalid, 10));
        assert!(current.publish_local_stream(&first, metadata.clone(), 10));
        assert!(current.publish_local_stream(&first, metadata.clone(), 10));
        assert!(!current.publish_local_stream(&first, metadata.clone(), 11));
        assert_eq!(
            current.snapshot().room_state.members["local-test"].state_version,
            2
        );
        let mut packets = first_packets.clone();
        for packet in &mut packets {
            packet.header.frame_id = 10;
        }
        assert!(current
            .state
            .read()
            .unwrap()
            .stream_packets_are_current(&first, &packets));
        for packet in &mut packets {
            packet.header.frame_id = 9;
        }
        assert!(!current
            .state
            .read()
            .unwrap()
            .stream_packets_are_current(&first, &packets));
        for packet in &mut packets {
            packet.header.frame_id = 10_u32.wrapping_add(1 << 31);
        }
        assert!(!current
            .state
            .read()
            .unwrap()
            .stream_packets_are_current(&first, &packets));
        current.update_audio_state(true, false, NoiseSuppressionMode::Off);
        assert_eq!(
            current.snapshot().room_state.members["local-test"].active_stream,
            Some(metadata.clone())
        );
        let second = current.replace_local_stream(&first).unwrap();
        assert_eq!(first.room_generation, second.room_generation);
        assert!(second.stream_generation > first.stream_generation);
        let after_replacement = current.snapshot();
        let next_generation = current.state.read().unwrap().local_stream_generation;
        assert!(current.replace_local_stream(&first).is_none());
        assert_eq!(current.snapshot(), after_replacement);
        assert_eq!(
            current.state.read().unwrap().local_stream_generation,
            next_generation
        );
        assert!(current.is_local_stream_current(&second));
        assert_eq!(
            stream_test_packets(second.frame_timeline())[0]
                .header
                .frame_id,
            1
        );
        assert!(!current
            .state
            .read()
            .unwrap()
            .stream_packets_are_current(&first, &first_packets));
        assert!(!current.is_local_stream_current(&first));
        assert!(!current.stop_local_stream(&first));
        assert!(!current.publish_local_stream(&first, metadata.clone(), 12));
        assert_eq!(
            current.snapshot().room_state.members["local-test"].state_version,
            4
        );
        assert!(!current.publish_local_stream(&second, metadata.clone(), 10));
        assert!(!current.publish_local_stream(
            &second,
            metadata.clone(),
            10_u32.wrapping_add(1 << 31)
        ));
        assert!(current.publish_local_stream(&second, metadata.clone(), 11));
        assert!(current.stop_local_stream(&second));
        assert!(!current.stop_local_stream(&second));
        assert!(current.replace_local_stream(&second).is_none());
        assert!(!current.is_local_stream_current(&second));
        assert_eq!(
            current.snapshot().room_state.members["local-test"].state_version,
            6
        );
        let pending = current.begin_local_stream().unwrap();
        assert!(current.stop_local_stream(&pending));
        assert_eq!(
            current.snapshot().room_state.members["local-test"].state_version,
            6
        );
        let old_room = current.begin_local_stream().unwrap();
        // Race a queued callback against leave/rejoin while it is waiting on
        // the session lock. Authority must be checked after acquiring it.
        let guard = current.session.lock().await;
        let queued_engine = current.clone();
        let queued_lease = old_room.clone();
        let queued = tokio::spawn(async move {
            queued_engine
                .send_video_packets_for_stream(&queued_lease, first_packets)
                .await
        });
        current.state.write().unwrap().room_generation = None;
        drop(guard);
        assert_eq!(queued.await.unwrap(), 0);
        current.leave_room().await.unwrap();
        assert!(current.replace_local_stream(&old_room).is_none());
        current.join_room(&ticket).await.unwrap();
        let new_room = current.begin_local_stream().unwrap();
        assert_eq!(
            stream_test_packets(new_room.frame_timeline())[0]
                .header
                .frame_id,
            0
        );
        assert!(!current.is_local_stream_current(&old_room));
        assert!(!current.stop_local_stream(&old_room));
        assert!(!current.publish_local_stream(&old_room, metadata.clone(), 12));
        assert!(current.publish_local_stream(&new_room, metadata, 0));
        let new_room_snapshot = current.snapshot();
        let new_room_generation = current.state.read().unwrap().local_stream_generation;
        assert!(current.replace_local_stream(&old_room).is_none());
        assert!(current.replace_local_stream(&first).is_none());
        assert_eq!(current.snapshot(), new_room_snapshot);
        assert_eq!(
            current.state.read().unwrap().local_stream_generation,
            new_room_generation
        );
        assert!(current.is_local_stream_current(&new_room));
        assert_eq!(
            current.snapshot().room_state.members["local-test"].state_version,
            2
        );
    });
    let result = timeout(Duration::from_secs(5), &mut body).await;
    if result.is_err() {
        body.abort();
        let _ = body.await;
    }
    engine.leave_room().await.unwrap();
    assert!(
        matches!(result, Ok(Ok(()))),
        "local stream lifecycle failed: {result:?}"
    );
}

#[tokio::test]
async fn authenticated_stream_declarations_fence_queued_frames_without_audio_devices() {
    let routes = Arc::new(RwLock::new(BTreeMap::new()));
    let a = PresenceTestAdapter::new("alice", 1, routes.clone()).await;
    let b = PresenceTestAdapter::new("bob", 2, routes).await;
    a.add(b.peer());
    b.add(a.peer());
    let alice = Arc::new(LanVoxEngine::new(a.clone(), EngineConfig::default()));
    let bob = Arc::new(LanVoxEngine::new(b.clone(), EngineConfig::default()));
    let aa = alice.clone();
    let bb = bob.clone();
    let mut body = tokio::spawn(async move {
        let ticket = aa
            .create_room(
                "shared stream".into(),
                NetworkMode::Tailscale,
                "Alice".into(),
                vec![],
                None,
            )
            .await
            .unwrap()
            .ticket
            .unwrap();
        bb.join_room(&ticket).await.unwrap();
        aa.start_room_presence().await.unwrap();
        bb.start_room_presence().await.unwrap();
        observe_presence(&bb, |snapshot| {
            snapshot.member_sync_status.get("alice") == Some(&MemberSyncStatus::Fresh)
        })
        .await;
        let registry = bb.state.read().unwrap().remote_video.clone();
        assert!(Arc::ptr_eq(
            &registry,
            &bb.session
                .lock()
                .await
                .as_ref()
                .unwrap()
                .member_bridge
                .as_ref()
                .unwrap()
                .remote_video
        ));
        let first = aa.begin_local_stream().unwrap();
        let packets = stream_test_packets(first.frame_timeline());
        assert!(
            registry
                .lock()
                .unwrap()
                .capture_receive_fence("alice", &packets[0])
                .is_none(),
            "confirmed idle never falls back to legacy"
        );
        let metadata = stream_test_metadata();
        assert!(aa.publish_local_stream(&first, metadata.clone(), packets[0].header.frame_id));
        observe_presence(&bb, |snapshot| {
            snapshot.room_state.members["alice"].active_stream.as_ref() == Some(&metadata)
        })
        .await;
        let old_token = registry
            .lock()
            .unwrap()
            .capture_receive_fence("alice", &packets[0])
            .unwrap();
        for packet in &packets {
            registry
                .lock()
                .unwrap()
                .receive_packet_fenced("alice", packet.clone(), &old_token)
                .unwrap();
        }
        assert!(registry.lock().unwrap().latest_frame("alice").is_some());
        // A freshness timeout clears the declaration display but does not
        // fabricate a signed stop or change the authenticated video authority.
        let generation = bb.session.lock().await.as_ref().unwrap().generation;
        let socket: Arc<dyn AsyncDatagramSocket> = b.socket.clone();
        crate::room_voice::process_sync_actions(
            &bb,
            &socket,
            generation,
            &bb.snapshot().peers,
            vec![crate::member_sync::MemberSyncAction::Stale {
                peer_id: "alice".into(),
            }],
        )
        .await;
        assert!(registry
            .lock()
            .unwrap()
            .is_receive_fence_current("alice", &old_token));
        assert!(aa.stop_local_stream(&first));
        observe_presence(&bb, |snapshot| {
            snapshot.room_state.members["alice"].active_stream.is_none()
                && snapshot.room_state.members["alice"].state_version == 3
        })
        .await;
        assert!(registry.lock().unwrap().latest_frame("alice").is_none());
        assert!(!registry
            .lock()
            .unwrap()
            .is_receive_fence_current("alice", &old_token));
        assert!(!registry
            .lock()
            .unwrap()
            .receive_packet_fenced("alice", packets[0].clone(), &old_token)
            .unwrap());
        assert!(registry
            .lock()
            .unwrap()
            .capture_receive_fence("alice", &packets[0])
            .is_none());
        let second = aa.begin_local_stream().unwrap();
        let replacement = stream_test_packets(second.frame_timeline());
        assert!(replacement[0].header.frame_id > packets[0].header.frame_id);
        assert!(aa.publish_local_stream(&second, metadata.clone(), replacement[0].header.frame_id));
        observe_presence(&bb, |snapshot| {
            snapshot.room_state.members["alice"].active_stream.as_ref() == Some(&metadata)
                && snapshot.room_state.members["alice"].state_version == 4
        })
        .await;
        assert!(registry
            .lock()
            .unwrap()
            .capture_receive_fence("alice", &packets[0])
            .is_none());
        let token = registry
            .lock()
            .unwrap()
            .capture_receive_fence("alice", &replacement[0])
            .unwrap();
        for packet in replacement {
            registry
                .lock()
                .unwrap()
                .receive_packet_fenced("alice", packet, &token)
                .unwrap();
        }
        assert!(registry.lock().unwrap().latest_frame("alice").is_some());
        let identity = {
            let room = aa.session.lock().await;
            let room = room.as_ref().unwrap();
            lanvox_proto::MemberIdentity {
                peer_id: "alice".into(),
                session_id: room.member_session_id,
                fingerprint: room.presence_identity.fingerprint(),
            }
        };
        // Signed member fields remain usable if its video description is
        // unsupported or exceeds the decoder's pixel ceiling.
        for (revision, mut unsupported) in [(5, metadata.clone()), (6, metadata.clone())] {
            if revision == 5 {
                unsupported.codec = "unknown".into();
            } else {
                unsupported.width = 8192;
                unsupported.height = 8192;
            }
            crate::room_voice::process_sync_actions(
                &bb,
                &socket,
                generation,
                &bb.snapshot().peers,
                vec![crate::member_sync::MemberSyncAction::Apply {
                    identity: identity.clone(),
                    state_revision: revision,
                    state: lanvox_proto::LocalMemberState {
                        display_name: "Still Alice".into(),
                        is_muted: true,
                        is_deafened: false,
                        active_stream: Some(lanvox_proto::MemberStreamState {
                            metadata: unsupported,
                            stream_generation: second.stream_generation,
                            first_frame_id: 1,
                        }),
                    },
                    new_session: false,
                }],
            )
            .await;
            let member = &bb.snapshot().room_state.members["alice"];
            assert_eq!(member.display_name, "Still Alice");
            assert!(member.is_muted && member.active_stream.is_none());
            assert_eq!(member.state_version, revision);
            assert!(registry.lock().unwrap().latest_frame("alice").is_none());
            assert!(!registry
                .lock()
                .unwrap()
                .is_receive_fence_current("alice", &token));
        }
        assert!(
            aa.voice_audio_channels().await.is_none() && bb.voice_audio_channels().await.is_none()
        );
    });
    let result = timeout(Duration::from_secs(15), &mut body).await;
    if result.is_err() {
        body.abort();
        let _ = body.await;
    }
    let mut cleaned_up = true;
    for engine in [&alice, &bob] {
        cleaned_up &= matches!(
            timeout(Duration::from_secs(4), engine.leave_room()).await,
            Ok(Ok(()))
        );
    }
    assert!(cleaned_up, "both no-audio stream rooms shut down");
    assert!(
        matches!(result, Ok(Ok(()))),
        "signed stream integration failed: {result:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_voice_transitions_to_managed_video_authority_without_legacy_bypass() {
    let routes = Arc::new(RwLock::new(BTreeMap::new()));
    let a = PresenceTestAdapter::new("alice", 1, routes.clone()).await;
    let b = PresenceTestAdapter::new("bob", 2, routes).await;
    a.allow_media.store(true, Ordering::Relaxed);
    b.allow_media.store(true, Ordering::Relaxed);
    a.add(b.peer());
    b.add(a.peer());
    let alice = Arc::new(LanVoxEngine::new(a.clone(), EngineConfig::default()));
    let bob = Arc::new(LanVoxEngine::new(b.clone(), EngineConfig::default()));
    let aa = alice.clone();
    let bb = bob.clone();
    let mut body = tokio::spawn(async move {
        let ticket = aa
            .create_room(
                "voice transition".into(),
                NetworkMode::Tailscale,
                "Alice".into(),
                vec![],
                None,
            )
            .await
            .unwrap()
            .ticket
            .unwrap();
        bb.join_room(&ticket).await.unwrap();
        let a_identity = aa
            .session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .presence_identity
            .clone();
        let b_identity = bb
            .session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .presence_identity
            .clone();
        for (engine, identity, peer_id, remote) in [
            (&aa, &a_identity, "bob", &b_identity),
            (&bb, &b_identity, "alice", &a_identity),
        ] {
            engine
                .start_voice_session(
                    identity,
                    vec![TrustedVoicePeer {
                        peer_id: peer_id.into(),
                        fingerprint: remote.fingerprint(),
                    }],
                    VoiceSessionConfig::default(),
                )
                .await
                .unwrap();
        }
        aa.connect_voice_peer("bob", b.endpoint.virtual_addr)
            .await
            .unwrap();
        observe_engine_voice_pair(&aa, &bb).await;
        let old_packets = stream_test_packets(lanvox_video::FrameTimeline::new());
        assert!(aa.send_video_packets(old_packets.clone()).await > 0);
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        while bb.remote_video_preview("alice").await.is_none() {
            tick.tick().await;
        }
        // Retain the old connector, including its queue sender, while switching
        // modes. Presence startup must close the old endpoint/worker itself.
        let old_connector = bb
            .session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .voice
            .as_ref()
            .unwrap()
            .peer_connector()
            .unwrap();
        for engine in [&aa, &bb] {
            timeout(Duration::from_secs(5), engine.start_room_presence())
                .await
                .expect("standalone teardown is bounded")
                .unwrap();
            assert!(
                engine.voice_audio_channels().await.is_none(),
                "presence alone does not reopen device/media I/O"
            );
        }
        assert!(timeout(
            Duration::from_millis(500),
            old_connector.connect_peer("alice", a.endpoint.virtual_addr)
        )
        .await
        .expect("old connector is stopped immediately")
        .is_err());
        for (engine, peer) in [(&aa, "bob"), (&bb, "alice")] {
            observe_presence(engine, |snapshot| {
                snapshot.member_sync_status.get(peer) == Some(&MemberSyncStatus::Fresh)
            })
            .await;
        }
        let registry = bb.state.read().unwrap().remote_video.clone();
        assert!(registry
            .lock()
            .unwrap()
            .capture_receive_fence("alice", &old_packets[0])
            .is_none());
        for engine in [&aa, &bb] {
            engine
                .start_room_voice(VoiceSessionConfig::default())
                .await
                .unwrap();
        }
        observe_engine_voice_pair(&aa, &bb).await;
        // Even the legacy public send entry cannot bypass a confirmed idle
        // policy on the replacement receiver's shared registry.
        assert!(aa.send_video_packets(old_packets.clone()).await > 0);
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            assert!(bb.remote_video_preview("alice").await.is_none());
            tick.tick().await;
        }
        let lease = aa.begin_local_stream().unwrap();
        let packets = stream_test_packets(lease.frame_timeline());
        let metadata = stream_test_metadata();
        assert!(aa.publish_local_stream(&lease, metadata.clone(), packets[0].header.frame_id));
        observe_presence(&bb, |snapshot| {
            snapshot.room_state.members["alice"].active_stream.as_ref() == Some(&metadata)
        })
        .await;
        assert!(
            aa.send_video_packets_for_stream(&lease, packets.clone())
                .await
                > 0
        );
        while bb.remote_video_preview("alice").await.is_none() {
            tick.tick().await;
        }
        assert!(
            registry.lock().unwrap().latest_frame("alice").is_some(),
            "managed decoder uses the authority registry"
        );
        assert!(aa.stop_local_stream(&lease));
        observe_presence(&bb, |snapshot| {
            snapshot.room_state.members["alice"].active_stream.is_none()
                && snapshot.room_state.members["alice"].state_version == 3
        })
        .await;
        assert!(bb.remote_video_preview("alice").await.is_none());
        assert!(registry
            .lock()
            .unwrap()
            .capture_receive_fence("alice", &packets[0])
            .is_none());
        assert!(aa.send_video_packets(packets).await > 0);
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            assert!(bb.remote_video_preview("alice").await.is_none());
            tick.tick().await;
        }
    });
    let result = timeout(Duration::from_secs(15), &mut body).await;
    if result.is_err() {
        body.abort();
        let _ = body.await;
    }
    let mut cleaned_up = true;
    for engine in [&alice, &bob] {
        cleaned_up &= matches!(
            timeout(Duration::from_secs(4), engine.leave_room()).await,
            Ok(Ok(()))
        );
    }
    assert!(cleaned_up, "both transition rooms shut down within budget");
    assert!(
        matches!(result, Ok(Ok(()))),
        "standalone-to-managed transition failed: {result:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_member_state_crosses_real_quic_and_retires_old_member_sessions() {
    use crate::member_bridge::AuthenticatedMemberUpdate;
    use crate::member_sync::MemberSync;
    use lanvox_proto::{LocalMemberState, MemberIdentity};
    let routes = Arc::new(RwLock::new(BTreeMap::new()));
    let a = PresenceTestAdapter::new("alice", 1, routes.clone()).await;
    let b = PresenceTestAdapter::new("bob", 2, routes).await;
    a.allow_media.store(true, Ordering::Relaxed);
    b.allow_media.store(true, Ordering::Relaxed);
    a.add(b.peer());
    b.add(a.peer());
    let alice = Arc::new(LanVoxEngine::new(a.clone(), EngineConfig::default()));
    let bob = Arc::new(LanVoxEngine::new(b.clone(), EngineConfig::default()));
    let aa = alice.clone();
    let bb = bob.clone();
    let mut body = tokio::spawn(async move {
        let began = Instant::now();
        eprintln!("member QUIC stage: join {:?}", began.elapsed());
        let ticket = aa
            .create_room(
                "quic state".into(),
                NetworkMode::Tailscale,
                "Alice".into(),
                vec![],
                None,
            )
            .await
            .unwrap()
            .ticket
            .unwrap();
        bb.join_room_uri(&ticket.to_uri().unwrap(), "Bob".into())
            .await
            .unwrap();
        aa.start_room_presence().await.unwrap();
        bb.start_room_presence().await.unwrap();
        for (engine, peer_id) in [(&aa, "bob"), (&bb, "alice")] {
            observe_presence(engine, |snapshot| {
                snapshot.member_sync_status.get(peer_id) == Some(&MemberSyncStatus::Fresh)
            })
            .await;
        }
        eprintln!(
            "member QUIC stage: UDP confirmed; starting media {:?}",
            began.elapsed()
        );
        for engine in [&aa, &bb] {
            engine
                .start_room_voice(VoiceSessionConfig::default())
                .await
                .unwrap();
        }
        observe_engine_voice_pair(&aa, &bb).await;
        eprintln!(
            "member QUIC stage: initial media connected {:?}",
            began.elapsed()
        );
        // Once UDP challenge has established membership, deny all v2 UDP traffic.
        // Legacy pin discovery remains available; any new state must use QUIC.
        a.socket.block_v2.store(true, Ordering::Relaxed);
        b.socket.block_v2.store(true, Ordering::Relaxed);
        aa.update_audio_state(true, true, NoiseSuppressionMode::Off);
        timeout(
            Duration::from_millis(500),
            observe_presence(&bb, |snapshot| {
                let member = &snapshot.room_state.members["alice"];
                member.is_muted && member.is_deafened && member.state_version == 2
            }),
        )
        .await
        .expect("local QUIC state converges without UDP state");
        bb.update_audio_state(true, false, NoiseSuppressionMode::Off);
        timeout(
            Duration::from_millis(500),
            observe_presence(&aa, |snapshot| snapshot.room_state.members["bob"].is_muted),
        )
        .await
        .expect("local QUIC state is bidirectional");
        assert!(a.socket.dropped.load(Ordering::Relaxed) > 0);
        // Even a correctly room-signed fresh packet cannot bypass TLS/room/lease
        // binding by being put into the bounded bridge with the wrong context.
        let (alice_identity, generation) = {
            let room = aa.session.lock().await;
            let room = room.as_ref().unwrap();
            (
                MemberIdentity {
                    peer_id: "alice".into(),
                    session_id: room.member_session_id,
                    fingerprint: room.presence_identity.fingerprint(),
                },
                room.generation,
            )
        };
        let mut forged = MemberSync::new(
            &ticket,
            alice_identity.clone(),
            LocalMemberState {
                display_name: "Injected".into(),
                is_muted: true,
                is_deafened: true,
                active_stream: None,
            },
        )
        .unwrap();
        forged
            .update_local_at_revision(
                LocalMemberState {
                    display_name: "Injected".into(),
                    is_muted: true,
                    is_deafened: true,
                    active_stream: None,
                },
                999,
            )
            .unwrap();
        let mut packet = Vec::new();
        for _ in 0..100 {
            packet = forged.full_state(now_ms()).unwrap();
        }
        let bridge = bb
            .session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .member_bridge
            .clone()
            .unwrap();
        for (peer_id, fingerprint, event_generation, finished) in [
            ("alice", [0; 32], bridge.generation, false),
            (
                "unknown",
                alice_identity.fingerprint,
                bridge.generation,
                false,
            ),
            ("alice", alice_identity.fingerprint, [0; 16], false),
            ("alice", alice_identity.fingerprint, bridge.generation, true),
        ] {
            bridge
                .incoming
                .send(AuthenticatedMemberUpdate {
                    generation: event_generation,
                    peer_id: peer_id.into(),
                    fingerprint,
                    packet: packet.clone(),
                    finished: Arc::new(AtomicBool::new(finished)),
                })
                .await
                .unwrap();
        }
        aa.update_audio_state(false, false, NoiseSuppressionMode::Off);
        timeout(
            Duration::from_millis(500),
            observe_presence(&bb, |snapshot| {
                let member = &snapshot.room_state.members["alice"];
                member.display_name == "Alice"
                    && !member.is_muted
                    && !member.is_deafened
                    && member.state_version == 3
            }),
        )
        .await
        .expect("invalid bridge contexts cannot advance remote revision");
        // Both directions of the real QUIC bridge carry full share authority,
        // while v2 UDP remains blocked. No capture device is involved.
        let stream = aa.begin_local_stream().unwrap();
        let metadata = stream_test_metadata();
        assert!(aa.publish_local_stream(&stream, metadata.clone(), 10));
        timeout(
            Duration::from_millis(500),
            observe_presence(&bb, |snapshot| {
                snapshot.room_state.members["alice"].active_stream.as_ref() == Some(&metadata)
            }),
        )
        .await
        .expect("real QUIC carries a signed share declaration");
        assert!(aa.stop_local_stream(&stream));
        timeout(
            Duration::from_millis(500),
            observe_presence(&bb, |snapshot| {
                snapshot.room_state.members["alice"].active_stream.is_none()
                    && snapshot.room_state.members["alice"].state_version == 5
            }),
        )
        .await
        .expect("real QUIC carries an explicit share stop");
        eprintln!(
            "member QUIC stage: bridge authentication passed; rejoining Bob {:?}",
            began.elapsed()
        );
        assert_eq!(
            aa.session.lock().await.as_ref().unwrap().generation,
            generation
        );
        let old_connector = aa
            .session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .voice
            .as_ref()
            .unwrap()
            .peer_connector()
            .unwrap();
        let old_bob_fingerprint = bb
            .session
            .lock()
            .await
            .as_ref()
            .unwrap()
            .presence_identity
            .fingerprint();
        a.socket.block_v2.store(false, Ordering::Relaxed);
        b.socket.block_v2.store(false, Ordering::Relaxed);
        bb.leave_room().await.unwrap();
        bb.join_room_uri(&ticket.to_uri().unwrap(), "New Bob".into())
            .await
            .unwrap();
        bb.start_room_voice(VoiceSessionConfig::default())
            .await
            .unwrap();
        eprintln!(
            "member QUIC stage: Bob rejoined; awaiting new session {:?}",
            began.elapsed()
        );
        observe_presence(&aa, |snapshot| {
            snapshot.room_state.members["bob"].display_name == "New Bob"
        })
        .await;
        eprintln!(
            "member QUIC stage: new session accepted {:?}",
            began.elapsed()
        );
        assert_ne!(
            bb.session
                .lock()
                .await
                .as_ref()
                .unwrap()
                .presence_identity
                .fingerprint(),
            old_bob_fingerprint
        );
        eprintln!(
            "member QUIC stage: replacement identity read {:?}",
            began.elapsed()
        );
        assert!(timeout(
            Duration::from_millis(500),
            old_connector.connect_peer("bob", b.endpoint.virtual_addr)
        )
        .await
        .expect("retired dial must fail promptly")
        .is_err());
        eprintln!("member QUIC stage: old dial rejected {:?}", began.elapsed());
        observe_engine_voice_pair(&aa, &bb).await;
        eprintln!(
            "member QUIC stage: replacement media connected {:?}",
            began.elapsed()
        );
        a.socket.block_v2.store(true, Ordering::Relaxed);
        b.socket.block_v2.store(true, Ordering::Relaxed);
        bb.update_audio_state(false, true, NoiseSuppressionMode::Off);
        timeout(
            Duration::from_millis(500),
            observe_presence(&aa, |snapshot| {
                let member = &snapshot.room_state.members["bob"];
                member.display_name == "New Bob" && member.is_deafened
            }),
        )
        .await
        .expect("replacement member QUIC resumes with its confirmed pin");
    });
    let result = timeout(Duration::from_secs(15), &mut body).await;
    if result.is_err() {
        body.abort();
        let _ = body.await;
    }
    let mut cleaned_up = true;
    for engine in [&alice, &bob] {
        cleaned_up &= matches!(
            timeout(Duration::from_secs(4), engine.leave_room()).await,
            Ok(Ok(()))
        );
    }
    assert!(
        cleaned_up,
        "both rooms must shut down within their cleanup budget"
    );
    assert!(alice.session.lock().await.is_none() && bob.session.lock().await.is_none());
    assert!(
        matches!(result, Ok(Ok(()))),
        "real QUIC member state body failed: {result:?}"
    );
}

#[test]
fn native_ptt_configuration_cancellation_is_revision_fenced_and_shutdown_is_permanent() {
    let engine = LanVoxEngine::new(
        Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16)),
        EngineConfig::default(),
    );
    engine.initialize_ptt_closed();
    assert!(engine.snapshot().audio.muted);
    engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(
        engine.snapshot().audio.muted,
        "old frontend audio updates cannot bypass startup closed"
    );
    let first = engine.configure_ptt(true, true);
    let next = engine.configure_ptt(false, false);
    assert!(next > first);
    assert!(!engine.cancel_ptt_configuration(first));
    assert!(!engine.ptt_status().effective_muted);
    assert!(engine.cancel_ptt_configuration(next));
    assert!(engine.ptt_status().effective_muted);
    assert!(!engine.ptt_status().manual_muted);
    engine.configure_ptt(false, false);
    assert!(!engine.snapshot().audio.muted);
    engine.close_ptt();
    engine.configure_ptt(false, false);
    assert!(
        engine.ptt_status().effective_muted,
        "exit permanently retires the writer"
    );
}

#[tokio::test]
async fn native_ptt_actual_voice_incarnation_manual_state_and_old_hold_are_fenced() {
    let mut backend = TestAdapter::new(NetworkMode::EasyTier, 16);
    backend.listen_urls.clear();
    let engine = LanVoxEngine::new(Arc::new(backend), EngineConfig::default());
    engine.initialize_ptt_closed();
    engine.configure_ptt(true, true);
    engine
        .create_room(
            "ptt".into(),
            NetworkMode::EasyTier,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    assert!(
        engine.global_ptt_binding().is_none(),
        "presence alone is not a voice runtime"
    );
    let identity = lanvox_transport::QuicIdentity::generate().unwrap();
    let start = || VoiceSessionConfig {
        local_port: 0,
        ..Default::default()
    };
    let pins = || {
        vec![TrustedVoicePeer {
            peer_id: "remote".into(),
            fingerprint: [7; 32],
        }]
    };
    engine
        .start_voice_session(&identity, pins(), start())
        .await
        .unwrap();
    let first = engine.global_ptt_binding().unwrap();
    let old_hold = engine.try_begin_global_hold(&first).unwrap();
    assert!(engine.ptt_status().held);
    assert!(!engine.snapshot().audio.muted);
    engine.interrupt_global_ptt();
    assert!(!engine.renew_global_hold(&first, &old_hold));
    assert!(engine.snapshot().audio.muted);
    let hold = engine.try_begin_global_hold(&first).unwrap();
    engine.update_audio_state(true, false, NoiseSuppressionMode::Off);
    assert!(engine.ptt_status().manual_muted);
    assert!(!engine.renew_global_hold(&first, &hold));
    assert!(engine.try_begin_global_hold(&first).is_none());
    engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(!engine.ptt_status().manual_muted);
    assert!(
        engine.snapshot().audio.muted,
        "manual unmute never authorizes an old hold"
    );
    let before_restart = engine.global_ptt_binding().unwrap();
    let before_hold = engine.try_begin_global_hold(&before_restart).unwrap();
    engine.stop_voice_session().await;
    assert!(engine.global_ptt_binding().is_none());
    engine
        .start_voice_session(&identity, pins(), start())
        .await
        .unwrap();
    let after_restart = engine.global_ptt_binding().unwrap();
    assert_ne!(
        before_restart, after_restart,
        "same room and lease=None still creates a new actual incarnation"
    );
    assert!(engine.try_begin_global_hold(&before_restart).is_none());
    assert!(!engine.renew_global_hold(&before_restart, &before_hold));
    let new = engine.try_begin_global_hold(&after_restart).unwrap();
    engine.end_global_hold(&before_hold);
    assert!(
        engine.renew_global_hold(&after_restart, &new),
        "old cleanup cannot close replacement hold"
    );
    engine.update_audio_state(false, true, NoiseSuppressionMode::Off);
    assert!(!engine.ptt_status().held && engine.ptt_status().effective_muted);
    engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(engine.ptt_status().effective_muted);
    engine.configure_ptt(false, false);
    assert!(!engine.ptt_status().effective_muted && !engine.ptt_status().manual_muted);
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn native_ptt_startup_and_global_gate_stop_actual_encoder_without_soundcard() {
    let engine = LanVoxEngine::new(
        Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16)),
        EngineConfig::default(),
    );
    engine.initialize_ptt_closed();
    engine.set_audio_dsp_options(false, false);
    engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
    engine
        .create_room(
            "ptt-codec".into(),
            NetworkMode::EasyTier,
            "local".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    let identity = lanvox_transport::QuicIdentity::generate().unwrap();
    engine
        .start_voice_session(
            &identity,
            vec![TrustedVoicePeer {
                peer_id: "remote".into(),
                fingerprint: [7; 32],
            }],
            VoiceSessionConfig {
                local_port: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let channels = engine.voice_audio_channels().await.unwrap();
    let tone = || lanvox_audio::AudioFrame {
        samples: std::array::from_fn(|n| {
            (n as f32 * std::f32::consts::TAU * 400.0 / 48_000.0).sin() * 0.3
        }),
    };
    for _ in 0..4 {
        channels.push_capture(tone());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(engine.audio_telemetry().encoded_frames, 0);
    engine.configure_ptt(true, true);
    engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
    for _ in 0..3 {
        channels.push_capture(tone());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(engine.audio_telemetry().encoded_frames, 0);
    let binding = engine.global_ptt_binding().unwrap();
    let hold = engine.try_begin_global_hold(&binding).unwrap();
    // Await the sole authorized frame's published completion before closing
    // the gate. Repeated input here can leave a pre-close encode in flight;
    // end_global_hold revokes permission but does not join the audio worker.
    channels.push_capture(tone());
    timeout(Duration::from_millis(80), async {
        while engine.audio_telemetry().encoded_frames == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("actual runtime encoder advances under native hold");
    assert_eq!(engine.audio_telemetry().encoded_frames, 1);
    engine.end_global_hold(&hold);
    let encoded = engine.audio_telemetry().encoded_frames;
    for _ in 0..4 {
        channels.push_capture(tone());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(engine.audio_telemetry().encoded_frames, encoded);
    assert!(engine.snapshot().audio.muted);
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn native_ptt_stop_revokes_desktop_startup_waiting_for_session_lock() {
    let (engine, adapter) = lifecycle_engine().await;
    adapter.allow_media.store(true, Ordering::Release);
    engine.configure_ptt(true, true);
    let session_barrier = engine.session.lock().await;
    let previous_attempt = engine.state.read().unwrap().ptt.current_attempt_for_test();
    let startup_engine = engine.clone();
    let startup = tokio::spawn(async move {
        let identity = lanvox_transport::QuicIdentity::generate().unwrap();
        startup_engine
            .start_voice_session(
                &identity,
                vec![TrustedVoicePeer {
                    peer_id: "remote".into(),
                    fingerprint: [7; 32],
                }],
                VoiceSessionConfig::default(),
            )
            .await
    });
    let pending_attempt = timeout(Duration::from_secs(2), async {
        loop {
            let attempt = engine.state.read().unwrap().ptt.current_attempt_for_test();
            if attempt != previous_attempt {
                break attempt;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("startup registers its attempt before waiting for session");
    assert!(!startup.is_finished());
    let stop_engine = engine.clone();
    let stop = tokio::spawn(async move { stop_engine.stop_voice_session().await });
    timeout(Duration::from_secs(2), async {
        loop {
            if !engine
                .state
                .read()
                .unwrap()
                .ptt
                .attempt_is_current(pending_attempt)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("stop revokes startup while both tasks wait for session");
    assert!(!stop.is_finished());
    drop(session_barrier);
    assert!(
        timeout(Duration::from_secs(3), startup)
            .await
            .unwrap()
            .unwrap()
            .is_err(),
        "startup cannot register a newer attempt after stop while taking session"
    );
    timeout(Duration::from_secs(3), stop)
        .await
        .unwrap()
        .unwrap();
    assert!(engine.global_ptt_binding().is_none());
    assert!(engine.voice_audio_channels().await.is_none());
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn native_ptt_stop_revokes_desktop_constructor_attempt_before_session_lock() {
    let (engine, adapter) = lifecycle_engine().await;
    adapter.allow_media.store(true, Ordering::Release);
    adapter.pause_media_bind_once.store(true, Ordering::Release);
    engine.configure_ptt(true, true);
    let startup_engine = engine.clone();
    let startup = tokio::spawn(async move {
        let identity = lanvox_transport::QuicIdentity::generate().unwrap();
        startup_engine
            .start_voice_session(
                &identity,
                vec![TrustedVoicePeer {
                    peer_id: "remote".into(),
                    fingerprint: [7; 32],
                }],
                VoiceSessionConfig::default(),
            )
            .await
    });
    timeout(
        Duration::from_secs(2),
        adapter.media_bind_started.notified(),
    )
    .await
    .unwrap();
    let pending_attempt = engine.state.read().unwrap().ptt.current_attempt_for_test();
    let stop_engine = engine.clone();
    let stop = tokio::spawn(async move { stop_engine.stop_voice_session().await });
    // Observe the real synchronous revocation, while the constructor still
    // holds session. A single yield is not evidence that the stop task ran.
    timeout(Duration::from_secs(2), async {
        loop {
            let current = engine
                .state
                .read()
                .unwrap()
                .ptt
                .attempt_is_current(pending_attempt);
            if !current {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("stop invalidates the exact pending attempt before acquiring session");
    assert!(!stop.is_finished());
    adapter.media_bind_release.notify_one();
    assert!(
        timeout(Duration::from_secs(3), startup)
            .await
            .unwrap()
            .unwrap()
            .is_err(),
        "lease=None constructor cannot install a fresh native binding after stop"
    );
    timeout(Duration::from_secs(3), stop)
        .await
        .unwrap()
        .unwrap();
    assert!(engine.global_ptt_binding().is_none());
    engine.leave_room().await.unwrap();
}
