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
    listen_urls: Vec<String>,
    connected_tickets: RwLock<Vec<RoomTicket>>,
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
async fn real_easy_tier_rooms_preserve_session_when_incompatible_docker_switch_is_rejected() {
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
    // Reject the incompatible production backend before shutting down an
    // existing healthy overlay, while its remote peer is still present.
    let before_rejected_switch = host.snapshot();
    let error = host
        .create_room(
            "Docker room".into(),
            NetworkMode::Docker,
            "Alice".into(),
            vec![],
            Some("127.0.0.1:19443".into()),
        )
        .await
        .expect_err("LVSF relay cannot be used as a QUIC room endpoint");
    assert!(
        matches!(error, CoreError::Net(NetError::Backend(ref message))
        if message.contains("LVSF") && message.contains("QUIC"))
    );
    let preserved = host.snapshot();
    assert_eq!(preserved, before_rejected_switch);
    assert_eq!(
        preserved.local_endpoint.as_ref().unwrap().mode,
        NetworkMode::EasyTier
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
