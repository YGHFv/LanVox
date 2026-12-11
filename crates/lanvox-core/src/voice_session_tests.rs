use super::*;

#[path = "voice_session_lifetime_tests.rs"]
mod session_lifetime_tests;

use crate::voice_auth::{VoicePeerAnnouncement, VOICE_PEER_AUTH_MAX_SKEW_MS};
use async_trait::async_trait;
#[cfg(feature = "opus-voice")]
use lanvox_audio::OpusCodec;
#[cfg(any(feature = "opus-voice", feature = "opus-game-audio"))]
use lanvox_audio::VoiceCodec;
use lanvox_audio::{dsp::rms, AudioFrame, NoiseSuppressionMode};
use lanvox_net::{
    adapters::StdUdpDatagramSocket, LocalEndpoint, NetError, PeerTopologyEvent, TunnelPrivilegeMode,
};
use lanvox_proto::{NetworkMode, RoomTicket};
use lanvox_video::{
    FrameCapturer, LanVoxScreenCodec, SyntheticCapturer, VideoEncoder, VideoPacketizer,
};
use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;
use tokio::sync::broadcast;

struct UdpAdapter {
    id: String,
    ip: std::net::Ipv4Addr,
    events: broadcast::Sender<PeerTopologyEvent>,
    binds: AtomicUsize,
    media_binds: AtomicUsize,
    disconnects: AtomicUsize,
    routes: Option<VoiceTestRoutes>,
    response_gate: Option<Arc<FirstMemberResponseGate>>,
}

struct FirstMemberResponseGate {
    released: tokio::sync::watch::Sender<bool>,
    held: AtomicUsize,
    delivered: AtomicUsize,
}

impl FirstMemberResponseGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            released: tokio::sync::watch::channel(false).0,
            held: AtomicUsize::new(0),
            delivered: AtomicUsize::new(0),
        })
    }
}

// Gate only real v2 Response packets at receive. State, Challenge, and legacy
// announcements continue flowing, so media can start before first confirmation.
// Keep bytes across recv cancellation; never block a presence send on its own
// response or depend on dropping a challenge and waiting for a protocol retry.
struct FirstMemberResponseSocket {
    inner: Arc<dyn AsyncDatagramSocket>,
    gate: Arc<FirstMemberResponseGate>,
    pending: Mutex<VecDeque<(Vec<u8>, SocketAddr)>>,
}

#[async_trait]
impl AsyncDatagramSocket for FirstMemberResponseSocket {
    fn local_addr(&self) -> Result<SocketAddr, NetError> {
        self.inner.local_addr()
    }

    async fn send_to(&self, bytes: &[u8], target: SocketAddr) -> Result<usize, NetError> {
        self.inner.send_to(bytes, target).await
    }

    async fn recv_from(&self, bytes: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
        let mut released = self.gate.released.subscribe();
        loop {
            let is_released = *released.borrow_and_update();
            if is_released {
                if let Some((packet, source)) = self.pending.lock().unwrap().pop_front() {
                    assert!(packet.len() <= bytes.len());
                    bytes[..packet.len()].copy_from_slice(&packet);
                    self.gate.delivered.fetch_add(1, Ordering::Relaxed);
                    return Ok((packet.len(), source));
                }
                return self.inner.recv_from(bytes).await;
            }
            tokio::select! {
                result = released.changed() => {
                    result.expect("fixture owns the durable response release sender");
                }
                result = self.inner.recv_from(bytes) => {
                    let (length, source) = result?;
                    let response = lanvox_proto::MemberPacket::decode(&bytes[..length])
                        .is_ok_and(|packet| matches!(packet.message, lanvox_proto::MemberMessage::Response { .. }));
                    if response {
                        let mut pending = self.pending.lock().unwrap();
                        assert!(pending.len() < 16, "bounded fixture response queue");
                        pending.push_back((bytes[..length].to_vec(), source));
                        self.gate.held.fetch_add(1, Ordering::Relaxed);
                    } else {
                        return Ok((length, source));
                    }
                }
            }
        }
    }
}

// Managed room voice requires logical 19443/19444 ports. Give each actual
// socket an ephemeral loopback address so an old endpoint's delayed packets
// cannot enter a replacement incarnation that reused the same physical tuple.
type VoiceTestRoutes = Arc<std::sync::RwLock<BTreeMap<SocketAddr, SocketAddr>>>;

struct RoutedVoiceTestSocket {
    socket: tokio::net::UdpSocket,
    logical: SocketAddr,
    routes: VoiceTestRoutes,
    discarded: AtomicUsize,
    retired_source_seen: tokio::sync::Notify,
}

impl Drop for RoutedVoiceTestSocket {
    fn drop(&mut self) {
        let mut routes = self.routes.write().unwrap();
        if routes.get(&self.logical).copied() == self.socket.local_addr().ok() {
            routes.remove(&self.logical);
        }
    }
}

#[async_trait]
impl AsyncDatagramSocket for RoutedVoiceTestSocket {
    fn local_addr(&self) -> Result<SocketAddr, NetError> {
        Ok(self.logical)
    }
    async fn send_to(&self, bytes: &[u8], target: SocketAddr) -> Result<usize, NetError> {
        let physical = self.routes.read().unwrap().get(&target).copied();
        // An advertised destination can precede its bind. Preserve UDP loss
        // semantics instead of poisoning a live endpoint with NotConnected.
        let Some(physical) = physical else {
            return Ok(bytes.len());
        };
        Ok(self.socket.send_to(bytes, physical).await?)
    }
    async fn recv_from(&self, bytes: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
        loop {
            let (length, source) = self.socket.recv_from(bytes).await?;
            let logical = self
                .routes
                .read()
                .unwrap()
                .iter()
                .find_map(|(logical, physical)| (*physical == source).then_some(*logical));
            if let Some(logical) = logical {
                return Ok((length, logical));
            }
            self.discarded.fetch_add(1, Ordering::Relaxed);
            self.retired_source_seen.notify_one();
        }
    }
}

async fn routed_voice_test_socket(
    logical: SocketAddr,
    routes: VoiceTestRoutes,
) -> Result<Arc<RoutedVoiceTestSocket>, NetError> {
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    routes
        .write()
        .unwrap()
        .insert(logical, socket.local_addr()?);
    Ok(Arc::new(RoutedVoiceTestSocket {
        socket,
        logical,
        routes,
        discarded: AtomicUsize::new(0),
        retired_source_seen: tokio::sync::Notify::new(),
    }))
}

impl UdpAdapter {
    fn new(id: &str) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
            ip: std::net::Ipv4Addr::LOCALHOST,
            events: broadcast::channel(16).0,
            binds: AtomicUsize::new(0),
            media_binds: AtomicUsize::new(0),
            disconnects: AtomicUsize::new(0),
            routes: None,
            response_gate: None,
        })
    }
}

#[async_trait]
impl NetworkAdapter for UdpAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::EasyTier
    }
    async fn connect(&self, _: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        Ok(LocalEndpoint {
            peer_id: self.id.clone(),
            virtual_addr: SocketAddr::from((self.ip, 19443)),
            mode: self.mode(),
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: vec![],
        })
    }
    async fn disconnect(&self) -> Result<(), NetError> {
        self.disconnects.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events.subscribe()
    }
    async fn bind_datagram_socket(
        &self,
        port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        self.binds.fetch_add(1, Ordering::Relaxed);
        if port == 19443 {
            self.media_binds.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(routes) = &self.routes {
            let socket =
                routed_voice_test_socket(SocketAddr::from((self.ip, port)), routes.clone()).await?;
            if let Some(gate) = self.response_gate.as_ref().filter(|_| port == 19444) {
                return Ok(Arc::new(FirstMemberResponseSocket {
                    inner: socket,
                    gate: gate.clone(),
                    pending: Mutex::new(VecDeque::new()),
                }));
            }
            return Ok(socket);
        }
        Ok(Arc::new(
            StdUdpDatagramSocket::bind(SocketAddr::from((self.ip, port))).await?,
        ))
    }
}

#[tokio::test]
async fn managed_voice_fixture_drops_unbound_destinations_and_retired_physical_sources() {
    let routes = VoiceTestRoutes::default();
    let alice = "10.91.0.1:19443".parse().unwrap();
    let bob = "10.91.0.2:19443".parse().unwrap();
    let old = routed_voice_test_socket(alice, routes.clone())
        .await
        .unwrap();
    assert_eq!(old.send_to(b"unbound", bob).await.unwrap(), 7);
    let receiver = routed_voice_test_socket(bob, routes.clone()).await.unwrap();
    let current = routed_voice_test_socket(alice, routes.clone())
        .await
        .unwrap();
    assert_ne!(
        old.socket.local_addr().unwrap(),
        current.socket.local_addr().unwrap()
    );
    old.socket
        .send_to(b"retired", receiver.socket.local_addr().unwrap())
        .await
        .unwrap();
    drop(old);
    let receiving = receiver.clone();
    let receive = tokio::spawn(async move {
        let mut bytes = [0; 32];
        let (length, source) = receiving.recv_from(&mut bytes).await.unwrap();
        (bytes[..length].to_vec(), source)
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        receiver.retired_source_seen.notified(),
    )
    .await
    .expect("retired datagram is observed and discarded before current delivery");
    // Dropping the old socket must not remove the replacement's logical route.
    assert_eq!(current.send_to(b"current", bob).await.unwrap(), 7);
    let (bytes, source) = tokio::time::timeout(Duration::from_secs(2), receive)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((bytes.as_slice(), source), (&b"current"[..], alice));
    assert_eq!(receiver.discarded.load(Ordering::Relaxed), 1);
    drop(current);
    assert!(!routes.read().unwrap().contains_key(&alice));
}

fn config() -> VoiceSessionConfig {
    VoiceSessionConfig {
        audio: AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            dtx_enabled: false,
            ..Default::default()
        },
        local_port: 0,
        devices: None,
    }
}

fn trusted(id: &str, identity: &QuicIdentity) -> TrustedVoicePeer {
    TrustedVoicePeer {
        peer_id: id.into(),
        fingerprint: identity.fingerprint(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn feedback_real_quic_admission_and_connection_fences_survive_reconnect_and_retire() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let mut a = VoiceSession::start(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("b", &bid)],
            config(),
        )
        .await
        .unwrap();
        let mut b = VoiceSession::start(
            UdpAdapter::new("b"),
            "b".into(),
            &bid,
            vec![trusted("a", &aid)],
            config(),
        )
        .await
        .unwrap();
        a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
        wait_connected(&a, &b).await;
        let first = a.media_observations();
        let first_token = first.peers[0]
            .observation
            .as_ref()
            .unwrap()
            .connection
            .clone();
        let ((count, unknown), fence) = a
            .with_current_media_observations(first, |peers, unknown| {
                (peers.unwrap().len(), unknown)
            });
        assert_eq!(count, 1);
        assert!(!unknown);
        assert!(fence.is_current());

        let frame = SyntheticCapturer::new(16, 16)
            .unwrap()
            .capture_frame()
            .unwrap();
        let packets = VideoPacketizer::new(2)
            .packetize(&LanVoxScreenCodec::new().encode(&frame, true).unwrap())
            .unwrap();
        let packet_count = packets.len() as u64;
        assert_eq!(a.send_video_packets(&packets), packets.len());
        wait_preview(&b, "a", &frame).await;
        let observed = a.media_observations();
        let raw = observed.peers[0].observation.as_ref().unwrap();
        assert!(raw.video_quic_accepted_packets >= packet_count);
        assert!(raw.video_quic_accepted_bytes > 0);
        assert!(raw.quic_sent_packets > 0 && raw.quic_tx_udp_bytes > 0);
        // Authenticated connection replacement invalidates both collected but
        // uncommitted samples and already issued feedback authority.
        a.disconnect_peer("b");
        assert!(!fence.is_current());
        a.with_current_media_observations(observed, |peers, unknown| {
            assert!(peers.is_none());
            assert!(unknown);
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !b.connected_peers().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
        wait_connected(&a, &b).await;
        let replacement = a.media_observations();
        assert_ne!(
            replacement.peers[0]
                .observation
                .as_ref()
                .unwrap()
                .connection,
            first_token
        );
        let (_, replacement_fence) =
            a.with_current_media_observations(replacement, |peers, unknown| {
                assert_eq!(peers.unwrap().len(), 1);
                assert!(!unknown);
            });
        assert!(replacement_fence.is_current());
        a.retire_member_connection("b");
        assert!(!replacement_fence.is_current());
        assert!(a.media_observations().peers.is_empty());
        assert!(matches!(
            a.connect_peer("b", b.local_addr().unwrap()).await,
            Err(VoiceSessionError::Trust("peer pin has been retired"))
        ));
        a.stop().await;
        b.stop().await;
    })
    .await
    .expect("bounded real QUIC feedback fence regression");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leased_feedback_real_quic_closes_authority_when_voice_stops() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let a = crate::LanVoxEngine::new(UdpAdapter::new("a"), crate::EngineConfig::default());
        let b = crate::LanVoxEngine::new(UdpAdapter::new("b"), crate::EngineConfig::default());
        let ticket = RoomTicket::generate(NetworkMode::EasyTier, "feedback lease");
        a.join_room(&ticket).await.unwrap();
        b.join_room(&ticket).await.unwrap();
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        a.start_voice_session(&aid, vec![trusted("b", &bid)], config())
            .await
            .unwrap();
        let remote = b
            .start_voice_session(&bid, vec![trusted("a", &aid)], config())
            .await
            .unwrap();
        a.connect_voice_peer("b", remote).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let room = b.session.lock().await;
                let ready = room
                    .as_ref()
                    .unwrap()
                    .voice
                    .as_ref()
                    .unwrap()
                    .connected_peers()
                    == ["a"];
                drop(room);
                if ready {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let lease = a.begin_local_stream().unwrap();
        assert!(a.video_feedback_for_stream(&lease).await.is_none());
        assert!(a.publish_local_stream(
            &lease,
            lanvox_proto::StreamMetadata {
                stream_id: 2,
                codec: "lanvox-screen".into(),
                width: 16,
                height: 16,
                fps: 30,
                max_bitrate_kbps: 1000,
                has_game_audio: false,
            },
            0
        ));
        let feedback = a.video_feedback_for_stream(&lease).await.unwrap();
        assert!(a.is_video_feedback_current(&feedback));
        assert_eq!(
            feedback.feedback().status,
            lanvox_video::VideoNetworkStatus::Unknown
        );
        a.stop_voice_session().await;
        assert!(
            a.is_local_stream_current(&lease),
            "voice stop alone does not replace the local share lease"
        );
        assert!(
            !a.is_video_feedback_current(&feedback),
            "same lease cannot authorize a closed QUIC connection's old feedback"
        );
        a.leave_room().await.unwrap();
        b.leave_room().await.unwrap();
    })
    .await
    .expect("bounded leased real QUIC feedback regression");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_quic_queue_pressure_reduces_the_capturing_pipeline_target() {
    struct GatedSocket {
        inner: StdUdpDatagramSocket,
        blocked: AtomicBool,
        entered: Notify,
        release: Notify,
    }
    #[async_trait]
    impl AsyncDatagramSocket for GatedSocket {
        fn local_addr(&self) -> Result<SocketAddr, NetError> {
            self.inner.local_addr()
        }
        async fn send_to(&self, bytes: &[u8], target: SocketAddr) -> Result<usize, NetError> {
            while self.blocked.load(Ordering::Acquire) {
                self.entered.notify_one();
                self.release.notified().await;
            }
            self.inner.send_to(bytes, target).await
        }
        async fn recv_from(&self, bytes: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
            self.inner.recv_from(bytes).await
        }
    }
    struct ReleaseGate(Arc<GatedSocket>);
    impl Drop for ReleaseGate {
        fn drop(&mut self) {
            self.0.blocked.store(false, Ordering::Release);
            self.0.release.notify_one();
        }
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let backend = Arc::new(GatedSocket {
            inner: StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap(),
            blocked: AtomicBool::new(false),
            entered: Notify::new(),
            release: Notify::new(),
        });
        let _release_gate = ReleaseGate(backend.clone());
        let a = crate::LanVoxEngine::new(UdpAdapter::new("a"), crate::EngineConfig::default());
        a.join_room(&RoomTicket::generate(
            NetworkMode::EasyTier,
            "pressure loop",
        ))
        .await
        .unwrap();
        let voice = VoiceSession::from_socket(
            backend.clone(),
            "a".into(),
            &aid,
            vec![trusted("b", &bid)],
            config(),
        )
        .unwrap();
        let mut b = VoiceSession::start(
            UdpAdapter::new("b"),
            "b".into(),
            &bid,
            vec![trusted("a", &aid)],
            config(),
        )
        .await
        .unwrap();
        voice
            .connect_peer("b", b.local_addr().unwrap())
            .await
            .unwrap();
        wait_connected(&voice, &b).await;
        a.session.lock().await.as_mut().unwrap().voice = Some(voice);

        let lease = a.begin_local_stream().unwrap();
        let ceiling = 10000;
        let mut pipeline = lanvox_video::ScreenSharePipeline::with_components(
            Box::new(SyntheticCapturer::new(320, 180).unwrap()),
            Box::new(LanVoxScreenCodec::new().with_frame_timeline(lease.frame_timeline())),
            Box::new(LanVoxScreenCodec::new()),
            lanvox_video::VideoEncoderConfig {
                width: 320,
                height: 180,
                target_fps: 20,
                max_bitrate_kbps: ceiling,
                ..Default::default()
            },
            2,
        )
        .unwrap();
        pipeline.start();
        pipeline.set_max_payload_bytes(1100).unwrap();
        let packets = pipeline.poll_outbound().unwrap().unwrap();
        let info = pipeline.last_outbound_frame_info().unwrap();
        let preview = pipeline.latest_preview_frame().unwrap().clone();
        assert!(a.publish_local_stream(
            &lease,
            lanvox_proto::StreamMetadata {
                stream_id: 2,
                codec: "lanvox-screen".into(),
                width: info.width as u16,
                height: info.height as u16,
                fps: 20,
                max_bitrate_kbps: ceiling,
                has_game_audio: false,
            },
            info.frame_id
        ));
        // The core API reports admitted packet deliveries across live peers.
        // A contended connections.try_lock can transiently report zero. Retry
        // within a fixed budget; a successful single-peer batch is atomic and
        // the receiver below must also decode the complete real frame.
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let admitted = a
                    .send_video_packets_for_stream(&lease, packets.clone())
                    .await;
                if admitted > 0 {
                    assert_eq!(admitted, packets.len());
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("real QUIC admits the first encoded frame");
        wait_preview(&b, "a", &preview).await;
        let first = a.video_feedback_for_stream(&lease).await.unwrap();
        assert_eq!(
            first.feedback().status,
            lanvox_video::VideoNetworkStatus::Unknown
        );
        backend.blocked.store(true, Ordering::Release);
        // Valid packets from the actual synthetic encoded frame; duplicates
        // exercise the real bounded sender queue, without inventing counters.
        let largest = packets
            .iter()
            .max_by_key(|packet| packet.payload.len())
            .unwrap();
        let batch = vec![largest.clone(); 1024];
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if a.send_video_packets_for_stream(&lease, batch.clone()).await == 0 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("bounded production sender queue rejects an entire real video batch");
        tokio::time::timeout(Duration::from_secs(2), backend.entered.notified())
            .await
            .expect("backend gate is actually holding a QUIC UDP send");
        let mut pressure = None;
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(260)).await;
            if let Some(feedback) = a.video_feedback_for_stream(&lease).await {
                if matches!(
                    feedback.feedback().status,
                    lanvox_video::VideoNetworkStatus::Congested { .. }
                ) {
                    pressure = Some(feedback);
                    break;
                }
            }
        }
        let pressure =
            pressure.expect("real queue full/aged backlog yields one aggregated pressure decision");
        assert!(a.is_video_feedback_current(&pressure));
        let before = pipeline.target_bitrate_kbps();
        pipeline
            .apply_network_feedback_at(*pressure.feedback(), Instant::now())
            .unwrap();
        assert!(pipeline.target_bitrate_kbps() < before);
        assert_eq!(
            pipeline.user_max_bitrate_kbps(),
            ceiling,
            "network strategy does not alter the user's ceiling"
        );
        backend.blocked.store(false, Ordering::Release);
        backend.release.notify_one();
        a.leave_room().await.unwrap();
        b.stop().await;
    })
    .await
    .expect("bounded synthetic capture + real QUIC + leased aggregate + pipeline feedback loop");
}

async fn wait_connected(a: &VoiceSession, b: &VoiceSession) {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut tick = tokio::time::interval(Duration::from_millis(5));
        while a.connected_peers().is_empty() || b.connected_peers().is_empty() {
            tick.tick().await;
        }
    })
    .await
    .expect("both pinned QUIC endpoints registered");
}

async fn pump(
    source: &AudioChannels,
    sink: &AudioChannels,
    frames: usize,
    amplitude: f32,
) -> Vec<f32> {
    let mut levels = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    for _ in 0..frames {
        tick.tick().await;
        source.push_capture(voice_waveform(amplitude));
        while let Some(frame) = sink.try_playback() {
            levels.push(rms(&frame.samples));
        }
    }
    levels
}

// Producer ticks, QUIC delivery and the two OS audio workers have independent
// clocks. Observe three consecutive actual PCM blocks within the acoustic
// tolerance, plus new packet progress, instead of a fixed batch's possibly
// concealed tail after a scheduler delay. Callers receive from peer "alice".
async fn pump_until_rms(
    source: &AudioChannels,
    sink: &AudioChannels,
    receiver_telemetry: impl Fn() -> lanvox_audio::AudioTelemetry,
    expected: f32,
    tolerance: f32,
) -> Vec<f32> {
    while sink.try_playback().is_some() {}
    let received_before = receiver_telemetry()
        .peers
        .get("alice")
        .map_or(0, |peer| peer.jitter.received);
    let mut levels = Vec::new();
    let progress = tokio::time::timeout(Duration::from_secs(3), async {
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            source.push_capture(voice_waveform(0.2));
            while let Some(frame) = sink.try_playback() {
                levels.push(rms(&frame.samples));
            }
            let tail = &levels[levels.len().saturating_sub(3)..];
            let acoustic = tail.len() == 3
                && tail.iter().all(|level| {
                    if tolerance == 0.0 {
                        *level == expected
                    } else {
                        (*level - expected).abs() < tolerance
                    }
                });
            if acoustic
                && receiver_telemetry()
                    .peers
                    .get("alice")
                    .is_some_and(|peer| peer.jitter.received.saturating_sub(received_before) >= 8)
            {
                break;
            }
        }
    })
    .await;
    assert!(progress.is_ok(), "actual PCM must reach RMS {expected} within tolerance {tolerance} after at least 8 newly received packets: received_before={received_before}, levels={levels:?}, receiver={:?}", receiver_telemetry());
    levels
}

fn voice_waveform(rms_amplitude: f32) -> AudioFrame {
    // Eight complete 400 Hz cycles per 20 ms block. Unlike DC this exercises
    // speech codecs' high-pass filters without changing the gain/RMS contract.
    AudioFrame {
        samples: std::array::from_fn(|i| {
            (i as f32 * 400.0 * std::f32::consts::TAU / 48_000.0).sin()
                * rms_amplitude
                * std::f32::consts::SQRT_2
        }),
    }
}

fn last_mean(levels: &[f32]) -> f32 {
    assert!(
        levels.len() >= 3,
        "expected rendered blocks, got {levels:?}"
    );
    let mut tail: Vec<f32> = levels[levels.len() - 3..].to_vec();
    tail.sort_by(|a, b| a.total_cmp(b));
    tail[1]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_member_confirmation_rebuilds_running_room_voice_and_retires_held_connectors() {
    let mut aa = UdpAdapter::new("confirm-alice");
    let mut ba = UdpAdapter::new("confirm-bob");
    let routes = VoiceTestRoutes::default();
    let ag = FirstMemberResponseGate::new();
    let bg = FirstMemberResponseGate::new();
    for (adapter, ip, gate) in [
        (&mut aa, "127.0.0.2", ag.clone()),
        (&mut ba, "127.0.0.3", bg.clone()),
    ] {
        let adapter = Arc::get_mut(adapter).unwrap();
        adapter.ip = ip.parse().unwrap();
        adapter.routes = Some(routes.clone());
        adapter.response_gate = Some(gate);
    }
    let a = Arc::new(crate::LanVoxEngine::new(aa.clone(), Default::default()));
    let b = Arc::new(crate::LanVoxEngine::new(ba.clone(), Default::default()));
    let result = tokio::time::timeout(Duration::from_secs(12), async {
        let ticket = RoomTicket::generate(NetworkMode::EasyTier, "first confirmation");
        let uri = ticket.to_uri().unwrap();
        a.join_room_uri(&uri, "Confirmed Alice".into()).await.unwrap();
        b.join_room_uri(&uri, "Confirmed Bob".into()).await.unwrap();
        for (adapter, peer) in [(&aa, &ba), (&ba, &aa)] {
            adapter
                .events
                .send(PeerTopologyEvent::PeerJoined(lanvox_net::PeerNodeInfo {
                    peer_id: peer.id.clone(),
                    virtual_addr: SocketAddr::from((peer.ip, 19443)),
                    is_direct_p2p: true,
                    rtt_ms: 1.0,
                    route_cost: 1,
                    next_hop_peer_id: None,
                }))
                .unwrap();
        }
        // Deliberately start media immediately, before v2 confirms either peer.
        // Only the actual challenge Response is held; legacy authenticated pins
        // must be enough to create the first real immutable QUIC endpoints.
        for engine in [&a, &b] {
            engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
            engine.set_audio_dsp_options(false, false);
            engine
                .start_room_voice(VoiceSessionConfig {
                    local_port: 19443,
                    ..config()
                })
                .await
                .unwrap();
        }
        let (old_a, old_b) = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let first = aa.media_binds.load(Ordering::Relaxed) == 1
                    && ba.media_binds.load(Ordering::Relaxed) == 1
                    && ag.held.load(Ordering::Relaxed) > 0
                    && bg.held.load(Ordering::Relaxed) > 0;
                if first {
                    let ac = a.session.lock().await.as_ref().unwrap().voice.as_ref()
                        .map(|voice| voice.peer_connector().unwrap());
                    let bc = b.session.lock().await.as_ref().unwrap().voice.as_ref()
                        .map(|voice| voice.peer_connector().unwrap());
                    if let (Some(ac), Some(bc)) = (ac, bc) {
                        break (ac, bc);
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|error| panic!(
            "both first media instances must exist with genuine Responses held before challenge expiry: {error}; A={:?}; B={:?}",
            room_voice_fixture_messages(&a), room_voice_fixture_messages(&b)));
        assert_eq!(ag.delivered.load(Ordering::Relaxed), 0);
        assert_eq!(bg.delivered.load(Ordering::Relaxed), 0);
        assert!(!old_a.stopped.load(Ordering::Acquire));
        assert!(!old_b.stopped.load(Ordering::Acquire));

        // Release the original authenticated bytes, without re-signing, replay,
        // sleeps, another config write, or bypassing the production run loop.
        ag.released.send_replace(true);
        bg.released.send_replace(true);
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                if aa.media_binds.load(Ordering::Relaxed) == 2
                    && ba.media_binds.load(Ordering::Relaxed) == 2
                    && a.voice_codec_status().await.iter().any(|peer| peer.peer_id == ba.id)
                    && b.voice_codec_status().await.iter().any(|peer| peer.peer_id == aa.id)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|error| panic!(
            "first confirmation must replace both real QUIC endpoints and reconnect: {error}; media binds A={}, B={}; A={:?}; B={:?}",
            aa.media_binds.load(Ordering::Relaxed), ba.media_binds.load(Ordering::Relaxed),
            room_voice_fixture_messages(&a), room_voice_fixture_messages(&b)));
        assert!(ag.delivered.load(Ordering::Relaxed) > 0);
        assert!(bg.delivered.load(Ordering::Relaxed) > 0);
        assert_eq!(a.snapshot().room_state.members[&ba.id].display_name, "Confirmed Bob");
        assert_eq!(b.snapshot().room_state.members[&aa.id].display_name, "Confirmed Alice");
        assert!(matches!(old_a.connect_peer(&ba.id, SocketAddr::from((ba.ip, 19443))).await,
            Err(VoiceSessionError::Stopped)));
        assert!(matches!(old_b.connect_peer(&aa.id, SocketAddr::from((aa.ip, 19443))).await,
            Err(VoiceSessionError::Stopped)));
        // Held old connectors must neither block shutdown's socket release nor
        // close the replacement when dropped after it is already connected.
        drop(old_a);
        drop(old_b);
        let ac = a.voice_audio_channels().await.unwrap();
        let bc = b.voice_audio_channels().await.unwrap();
        assert!(last_mean(&pump(&ac, &bc, 18, 0.2).await) > 0.1);
        assert!(last_mean(&pump(&bc, &ac, 18, 0.2).await) > 0.1);
        assert_eq!(aa.media_binds.load(Ordering::Relaxed), 2);
        assert_eq!(ba.media_binds.load(Ordering::Relaxed), 2);
        a.leave_room().await.unwrap();
        b.leave_room().await.unwrap();
        assert!(!a.audio_telemetry().running && !b.audio_telemetry().running);
        assert_eq!(aa.disconnects.load(Ordering::Relaxed), 1);
        assert_eq!(ba.disconnects.load(Ordering::Relaxed), 1);
        assert!(routes.read().unwrap().is_empty());
    })
    .await;
    assert!(result.is_ok(),
        "bounded first-confirmation rebuild: media binds A={}, B={}, held A={}, B={}, delivered A={}, B={}; A messages={:?}; B messages={:?}",
        aa.media_binds.load(Ordering::Relaxed), ba.media_binds.load(Ordering::Relaxed),
        ag.held.load(Ordering::Relaxed), bg.held.load(Ordering::Relaxed),
        ag.delivered.load(Ordering::Relaxed), bg.delivered.load(Ordering::Relaxed),
        room_voice_fixture_messages(&a), room_voice_fixture_messages(&b));
}

fn room_voice_fixture_messages(engine: &crate::LanVoxEngine) -> Vec<String> {
    engine
        .snapshot()
        .logs
        .into_iter()
        .map(|entry| entry.message)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn room_presence_authenticates_names_and_starts_bidirectional_voice_automatically() {
    let mut aa = UdpAdapter::new("auto-alice");
    let mut ba = UdpAdapter::new("auto-bob");
    Arc::get_mut(&mut aa).unwrap().ip = "127.0.0.2".parse().unwrap();
    Arc::get_mut(&mut ba).unwrap().ip = "127.0.0.3".parse().unwrap();
    let routes = VoiceTestRoutes::default();
    Arc::get_mut(&mut aa).unwrap().routes = Some(routes.clone());
    Arc::get_mut(&mut ba).unwrap().routes = Some(routes.clone());
    let a = Arc::new(crate::LanVoxEngine::new(
        aa.clone(),
        crate::EngineConfig::default(),
    ));
    let b = Arc::new(crate::LanVoxEngine::new(
        ba.clone(),
        crate::EngineConfig::default(),
    ));
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "automatic voice");
    let uri = ticket.to_uri().unwrap();
    a.join_room_uri(&uri, "电脑 Alice".into()).await.unwrap();
    b.join_room_uri(&uri, "手机 Bob".into()).await.unwrap();
    for (adapter, id, ip) in [(&aa, "auto-bob", ba.ip), (&ba, "auto-alice", aa.ip)] {
        adapter
            .events
            .send(PeerTopologyEvent::PeerJoined(lanvox_net::PeerNodeInfo {
                peer_id: id.into(),
                virtual_addr: SocketAddr::from((ip, 19443)),
                is_direct_p2p: true,
                rtt_ms: 1.0,
                route_cost: 1,
                next_hop_peer_id: None,
            }))
            .unwrap();
    }
    a.start_room_presence().await.unwrap();
    b.start_room_presence().await.unwrap();
    tokio::time::timeout(Duration::from_secs(6), async {
        while a
            .snapshot()
            .room_state
            .members
            .get("auto-bob")
            .map(|m| m.display_name.as_str())
            != Some("手机 Bob")
            || b.snapshot()
                .room_state
                .members
                .get("auto-alice")
                .map(|m| m.display_name.as_str())
                != Some("电脑 Alice")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("names synchronize without opening microphones");
    assert!(!a.audio_telemetry().running && !b.audio_telemetry().running);
    for engine in [&a, &b] {
        engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
        engine.set_audio_dsp_options(false, false);
        engine
            .start_room_voice(VoiceSessionConfig {
                local_port: 19443,
                ..config()
            })
            .await
            .unwrap();
    }
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let ac = a
                .session
                .lock()
                .await
                .as_ref()
                .and_then(|r| r.voice.as_ref())
                .is_some_and(|v| !v.connected_peers().is_empty());
            let bc = b
                .session
                .lock()
                .await
                .as_ref()
                .and_then(|r| r.voice.as_ref())
                .is_some_and(|v| !v.connected_peers().is_empty());
            if ac && bc {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|e| {
        panic!(
            "automatic QUIC: {e}; A={:?}; B={:?}; audio A={:?}, B={:?}",
            a.snapshot().logs,
            b.snapshot().logs,
            a.audio_telemetry().last_device_error,
            b.audio_telemetry().last_device_error
        )
    });
    let ac = a.voice_audio_channels().await.unwrap();
    let bc = b.voice_audio_channels().await.unwrap();
    assert!(last_mean(&pump(&ac, &bc, 18, 0.2).await) > 0.1);
    assert!(last_mean(&pump(&bc, &ac, 18, 0.2).await) > 0.1);
    let mut encoder = lanvox_video::h264::H264ScreenEncoder::new(&Default::default()).unwrap();
    let frame = SyntheticCapturer::new(320, 180)
        .unwrap()
        .capture_frame()
        .unwrap();
    let mut packetizer =
        VideoPacketizer::with_max_payload_bytes(VIDEO_MEDIA_STREAM_ID as u8, 1100).unwrap();
    let key = encoder.encode(&frame, true).unwrap();
    let expected_initial =
        lanvox_video::VideoDecoder::decode(&mut LanVoxScreenCodec::new(), &key).unwrap();
    let lease = a.begin_local_stream().unwrap();
    let metadata = lanvox_proto::StreamMetadata {
        stream_id: VIDEO_MEDIA_STREAM_ID as u8,
        codec: "lanvox-screen".into(),
        width: 320,
        height: 180,
        fps: 30,
        max_bitrate_kbps: 2000,
        has_game_audio: false,
    };
    assert!(a.publish_local_stream(&lease, metadata.clone(), key.frame_id));
    tokio::time::timeout(Duration::from_secs(3), async {
        while b
            .snapshot()
            .room_state
            .members
            .get("auto-alice")
            .and_then(|member| member.active_stream.as_ref())
            != Some(&metadata)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actual first-frame declaration reaches the remote policy");
    assert!(
        a.send_video_packets_for_stream(&lease, packetizer.packetize(&key).unwrap())
            .await
            > 0
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while b.remote_video_preview("auto-alice").await.as_ref() != Some(&expected_initial) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let _lost = encoder.encode(&frame, false).unwrap();
    let next = encoder.encode(&frame, false).unwrap();
    let next_packets = packetizer.packetize(&next).unwrap();
    let next_count = next_packets.len();
    assert_eq!(
        a.send_video_packets_for_stream(&lease, next_packets).await,
        next_count,
        "all deliberate reference-gap packets must enter the current stream queue"
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while !a.take_video_keyframe_request().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("receiver requests H.264 recovery over authenticated QUIC");
    // Decoder counters belong to a connection, which automatic cross-dial
    // convergence may replace. Prove recovery by the actual new picture, not
    // by assuming that the first decoder's cumulative count survives.
    let mut recovery_frame = frame.clone();
    recovery_frame.timestamp_us += 100_000;
    for pixel in recovery_frame.rgba.chunks_exact_mut(4) {
        pixel[0] = 255 - pixel[0];
        pixel[1] = 255 - pixel[1];
        pixel[2] = 255 - pixel[2];
    }
    let recovered = encoder.encode(&recovery_frame, true).unwrap();
    assert!(recovered.keyframe);
    let expected_recovery =
        lanvox_video::VideoDecoder::decode(&mut LanVoxScreenCodec::new(), &recovered).unwrap();
    assert_ne!(
        expected_initial.timestamp_us,
        expected_recovery.timestamp_us
    );
    assert_ne!(expected_initial.rgba, expected_recovery.rgba);
    let recovery_packets = packetizer.packetize(&recovered).unwrap();
    let recovery_count = recovery_packets.len();
    let admitted = a
        .send_video_packets_for_stream(&lease, recovery_packets)
        .await;
    assert_eq!(
        admitted,
        recovery_count,
        "recovery admission: frame={}, keyframe={}, current={}, A={:?}, B={:?}",
        recovered.frame_id,
        recovered.keyframe,
        a.is_local_stream_current(&lease),
        room_voice_fixture_messages(&a),
        room_voice_fixture_messages(&b)
    );
    let recovery_result = tokio::time::timeout(Duration::from_secs(3), async {
        while b.remote_video_preview("auto-alice").await.as_ref() != Some(&expected_recovery) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(recovery_result.is_ok(),
        "video recovers after a lost reference frame: frame={}, keyframe={}, admitted={admitted}/{recovery_count}, current={}, stats={:?}, A binds={}, B binds={}, A={:?}, B={:?}",
        recovered.frame_id, recovered.keyframe, a.is_local_stream_current(&lease),
        b.list_remote_video_peers().await, aa.media_binds.load(Ordering::Relaxed),
        ba.media_binds.load(Ordering::Relaxed), room_voice_fixture_messages(&a),
        room_voice_fixture_messages(&b));
    assert!(a.stop_local_stream(&lease));
    tokio::time::timeout(Duration::from_secs(3), async {
        while b.remote_video_preview("auto-alice").await.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("authenticated stop clears remote decoder and preview");
    a.leave_room().await.unwrap();
    b.leave_room().await.unwrap();
    assert!(!a.audio_telemetry().running && !b.audio_telemetry().running);
    assert!(
        routes.read().unwrap().is_empty(),
        "all physical media/presence sockets actually released"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_quic_voice_roundtrip_controls_and_shutdown_without_soundcard() {
    let alice_adapter = UdpAdapter::new("alice");
    let bob_adapter = UdpAdapter::new("bob");
    let alice_id = QuicIdentity::generate().unwrap();
    let bob_id = QuicIdentity::generate().unwrap();
    let mut alice = VoiceSession::start(
        alice_adapter.clone(),
        "alice".into(),
        &alice_id,
        vec![trusted("bob", &bob_id)],
        config(),
    )
    .await
    .unwrap();
    let mut bob = VoiceSession::start(
        bob_adapter.clone(),
        "bob".into(),
        &bob_id,
        vec![trusted("alice", &alice_id)],
        config(),
    )
    .await
    .unwrap();
    assert!(matches!(
        alice
            .connect_peer("untrusted", bob.local_addr().unwrap())
            .await,
        Err(VoiceSessionError::Trust(_))
    ));
    alice
        .connect_peer("bob", bob.local_addr().unwrap())
        .await
        .unwrap();
    wait_connected(&alice, &bob).await;
    assert_eq!(alice_adapter.binds.load(Ordering::Relaxed), 1);
    let a = alice.channels();
    let b = bob.channels();
    let normal = pump_until_rms(&a, &b, || bob.telemetry(), 0.2, 0.035).await;
    assert!((last_mean(&normal) - 0.2).abs() < 0.035, "{normal:?}");
    let expected = if a.opus_available() && b.opus_available() {
        VoiceCodecNegotiation::OpusV1
    } else {
        VoiceCodecNegotiation::Legacy
    };
    assert_eq!(alice.voice_codec_status()[0].negotiation, expected);
    assert_eq!(bob.voice_codec_status()[0].negotiation, expected);
    assert!(bob.telemetry().peers["alice"].jitter.received >= 8);
    assert_eq!(bob.telemetry().peers["alice"].decode_errors, 0);

    bob.controls().set_peer_volume("alice", 0);
    let zero = pump_until_rms(&a, &b, || bob.telemetry(), 0.0, 0.0).await;
    assert_eq!(last_mean(&zero), 0.0);
    bob.controls().set_peer_volume("alice", 200);
    let doubled = pump_until_rms(&a, &b, || bob.telemetry(), 0.4, 0.04).await;
    assert!((last_mean(&doubled) - 0.4).abs() < 0.04, "{doubled:?}");
    alice.controls().set_input_gain(50);
    let gained = pump_until_rms(&a, &b, || bob.telemetry(), 0.2, 0.04).await;
    assert!((last_mean(&gained) - 0.2).abs() < 0.04, "{gained:?}");

    bob.controls()
        .set_audio_state(false, true, NoiseSuppressionMode::Off);
    let before = bob.telemetry().peers["alice"].jitter.received;
    assert!(
        pump(&a, &b, 8, 0.2).await.is_empty(),
        "deafen also gates queued playback"
    );
    assert!(
        bob.telemetry().peers["alice"].jitter.received > before,
        "deafen still drains packets"
    );
    bob.controls()
        .set_audio_state(false, false, NoiseSuppressionMode::Off);
    assert!(last_mean(&pump(&a, &b, 8, 0.2).await) > 0.1);

    alice
        .controls()
        .set_audio_state(true, false, NoiseSuppressionMode::Off);
    pump(&a, &b, 5, 0.2).await; // drain packets already sent before mute
    let before = alice.telemetry().encoded_frames;
    let received = bob.telemetry().peers["alice"].jitter.received;
    assert_eq!(
        last_mean(&pump(&a, &b, 12, 0.2).await),
        0.0,
        "PLC decays then becomes idle"
    );
    assert_eq!(
        alice.telemetry().encoded_frames,
        before,
        "mute prevents encoding/sending"
    );
    assert_eq!(bob.telemetry().peers["alice"].jitter.received, received);
    assert!(!alice.telemetry().microphone.speaking);
    alice
        .controls()
        .set_audio_state(false, false, NoiseSuppressionMode::Off);
    // Resuming capture is asynchronous across the encoder, QUIC and playout
    // workers. Keep feeding at the real cadence until rendered audio recovers,
    // rather than inspecting silence after a fixed, scheduler-sensitive batch.
    let mut resumed_levels = Vec::with_capacity(3);
    let resumed = tokio::time::timeout(Duration::from_secs(3), async {
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            a.push_capture(voice_waveform(0.2));
            while let Some(frame) = b.try_playback() {
                if resumed_levels.len() == 3 {
                    resumed_levels.remove(0);
                }
                resumed_levels.push(rms(&frame.samples));
            }
            if resumed_levels.len() == 3 && last_mean(&resumed_levels) > 0.1 {
                break;
            }
        }
    })
    .await;
    assert!(
        resumed.is_ok(),
        "talkspurt resumes: rendered RMS={resumed_levels:?}, alice codec={:?}, \
         bob codec={:?}, alice media={:?}, bob media={:?}",
        alice.voice_codec_status(),
        bob.voice_codec_status(),
        alice.telemetry(),
        bob.telemetry()
    );
    assert!(
        last_mean(&pump(&b, &a, 12, 0.15).await) > 0.1,
        "same QUIC session is bidirectional"
    );

    alice.stop().await;
    bob.stop().await;
    assert!(!alice.telemetry().running && !bob.telemetry().running);
    assert!(alice.connected_peers().is_empty() && bob.connected_peers().is_empty());
    assert!(matches!(
        alice.connect_peer("bob", bob.local_addr().unwrap()).await,
        Err(VoiceSessionError::Stopped)
    ));
    // A stopped object may remain alive: it must not retain its socket binding.
    let rebound_alice = StdUdpDatagramSocket::bind(alice.local_addr().unwrap())
        .await
        .unwrap();
    let _rebound_bob = StdUdpDatagramSocket::bind(bob.local_addr().unwrap())
        .await
        .unwrap();
    let mut restarted = VoiceSession::from_socket(
        Arc::new(rebound_alice),
        "alice".into(),
        &alice_id,
        vec![trusted("bob", &bob_id)],
        config(),
    )
    .unwrap();
    restarted.stop().await;
    restarted.stop().await; // idempotent stop
    assert_eq!(
        alice_adapter.disconnects.load(Ordering::Relaxed),
        0,
        "standalone voice does not own overlay lifecycle"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_releases_real_quic_sockets_while_both_dial_connectors_remain_alive() {
    let alice_id = QuicIdentity::generate().unwrap();
    let bob_id = QuicIdentity::generate().unwrap();
    let mut alice = VoiceSession::start(
        UdpAdapter::new("alice"),
        "alice".into(),
        &alice_id,
        vec![trusted("bob", &bob_id)],
        config(),
    )
    .await
    .unwrap();
    let mut bob = VoiceSession::start(
        UdpAdapter::new("bob"),
        "bob".into(),
        &bob_id,
        vec![trusted("alice", &alice_id)],
        config(),
    )
    .await
    .unwrap();
    let alice_addr = alice.local_addr().unwrap();
    let bob_addr = bob.local_addr().unwrap();
    let alice_connector = alice.peer_connector().unwrap();
    let bob_connector = bob.peer_connector().unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        alice_connector.connect_peer("bob", bob_addr).await.unwrap();
        wait_connected(&alice, &bob).await;
        // Establish actual PCM and fresh packet progress before exercising stop.
        // The encoder, QUIC and playout workers run on independent clocks.
        let levels = pump_until_rms(
            &alice.channels(),
            &bob.channels(),
            || bob.telemetry(),
            0.2,
            0.035,
        )
        .await;
        assert!(last_mean(&levels) > 0.1);
        tokio::join!(alice.stop(), bob.stop());
        // Both retained connectors still own Arc<QuicMediaEndpoint>. Actual
        // backend release must therefore be independent of endpoint final Drop.
        let _alice_rebound = StdUdpDatagramSocket::bind(alice_addr).await.unwrap();
        let _bob_rebound = StdUdpDatagramSocket::bind(bob_addr).await.unwrap();
        assert!(matches!(
            alice_connector.connect_peer("bob", bob_addr).await,
            Err(VoiceSessionError::Stopped)
        ));
        assert!(matches!(
            bob_connector.connect_peer("alice", alice_addr).await,
            Err(VoiceSessionError::Stopped)
        ));
    })
    .await;
    alice.stop().await;
    bob.stop().await;
    result.expect("bounded real QUIC shutdown with retained connectors and immediate rebind");
}

#[tokio::test]
async fn canceled_voice_stop_retains_join_and_backend_ack_for_repeat_stop() {
    let identity = QuicIdentity::generate().unwrap();
    let remote = QuicIdentity::generate().unwrap();
    let backend = Arc::new(
        StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap(),
    );
    let addr = backend.local_addr().unwrap();
    let weak = Arc::downgrade(&backend);
    let mut voice = VoiceSession::from_socket(
        backend,
        "cancel-stop".into(),
        &identity,
        vec![trusted("remote", &remote)],
        config(),
    )
    .unwrap();
    let connector = voice.peer_connector().unwrap();
    // Current-thread runtime: these spawned async workers have not polled yet.
    // First poll executes close/abort synchronously, then suspends on a join.
    let mut stopping = Box::pin(voice.stop());
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(std::future::Future::poll(stopping.as_mut(), &mut cx).is_pending());
    drop(stopping);
    assert!(voice.stopped.load(Ordering::Acquire));
    assert!(
        voice.endpoint.is_some(),
        "canceled stop retains the release acknowledgment"
    );
    assert!(
        !voice.tasks.is_empty(),
        "canceled stop retains unfinished joins"
    );
    tokio::time::timeout(Duration::from_secs(2), voice.stop())
        .await
        .expect("repeat stop completes actual backend release");
    assert!(voice.endpoint.is_none() && voice.tasks.is_empty());
    assert!(weak.upgrade().is_none());
    let _rebound = StdUdpDatagramSocket::bind(addr).await.unwrap();
    assert!(matches!(
        connector.connect_peer("remote", addr).await,
        Err(VoiceSessionError::Stopped)
    ));
    voice.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_extension_syncs_existing_audio_api_and_leaves_cleanly() {
    let alice_adapter = UdpAdapter::new("alice");
    let bob_adapter = UdpAdapter::new("bob");
    let alice = crate::LanVoxEngine::new(alice_adapter.clone(), crate::EngineConfig::default());
    let bob = crate::LanVoxEngine::new(bob_adapter.clone(), crate::EngineConfig::default());
    assert!(alice.voice_codec_status().await.is_empty());
    let aid = QuicIdentity::generate().unwrap();
    let bid = QuicIdentity::generate().unwrap();
    assert!(matches!(
        alice.start_voice_session(&aid, vec![], config()).await,
        Err(crate::CoreError::NotInRoom)
    ));
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "voice integration");
    alice.join_room(&ticket).await.unwrap();
    bob.join_room(&ticket).await.unwrap();
    alice.update_audio_state(false, false, NoiseSuppressionMode::Off);
    bob.update_audio_state(false, false, NoiseSuppressionMode::Off);
    // This test measures exact manual gain/volume, independently of AGC/DTX.
    alice.set_audio_dsp_options(false, false);
    bob.set_audio_dsp_options(false, false);
    alice.set_input_gain(200);
    bob.set_peer_volume("alice", 50);
    alice
        .start_voice_session(&aid, vec![trusted("bob", &bid)], config())
        .await
        .unwrap();
    let baddr = bob
        .start_voice_session(&bid, vec![trusted("alice", &aid)], config())
        .await
        .unwrap();
    alice.connect_voice_peer("bob", baddr).await.unwrap();
    let a = alice.voice_audio_channels().await.unwrap();
    let b = bob.voice_audio_channels().await.unwrap();
    let gained = pump_until_rms(&a, &b, || bob.audio_telemetry(), 0.2, 0.04).await;
    assert!((last_mean(&gained) - 0.2).abs() < 0.04, "{gained:?}");
    let status = alice.voice_codec_status().await;
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].peer_id, "bob");
    assert_eq!(
        status[0].codec,
        if a.opus_available() {
            VoiceCodecKind::Opus
        } else {
            VoiceCodecKind::ImaAdpcm
        }
    );
    alice.update_audio_state(true, false, NoiseSuppressionMode::DeepFilterNet3);
    pump(&a, &b, 5, 0.2).await;
    let count = alice.audio_telemetry().encoded_frames;
    pump(&a, &b, 6, 0.2).await;
    assert_eq!(alice.audio_telemetry().encoded_frames, count);
    assert!(a.controls().is_muted());
    bob.update_audio_state(false, true, NoiseSuppressionMode::RnNoise);
    assert!(b.controls().is_deafened());
    assert!(pump(&a, &b, 3, 0.2).await.is_empty());
    alice.leave_room().await.unwrap();
    bob.leave_room().await.unwrap();
    assert!(!alice.audio_telemetry().running && !bob.audio_telemetry().running);
    assert!(alice.voice_audio_channels().await.is_none());
    assert!(alice.voice_codec_status().await.is_empty());
    assert_eq!(alice_adapter.disconnects.load(Ordering::Relaxed), 1);
    assert_eq!(bob_adapter.disconnects.load(Ordering::Relaxed), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_cross_dials_converge_to_one_bidirectional_session() {
    let aid = QuicIdentity::generate().unwrap();
    let bid = QuicIdentity::generate().unwrap();
    let mut a = VoiceSession::start(
        UdpAdapter::new("a"),
        "a".into(),
        &aid,
        vec![trusted("b", &bid)],
        config(),
    )
    .await
    .unwrap();
    let mut b = VoiceSession::start(
        UdpAdapter::new("b"),
        "b".into(),
        &bid,
        vec![trusted("a", &aid)],
        config(),
    )
    .await
    .unwrap();
    let (outgoing_a, outgoing_b) = tokio::join!(
        a.connect_peer("b", b.local_addr().unwrap()),
        b.connect_peer("a", a.local_addr().unwrap())
    );
    outgoing_a.unwrap();
    outgoing_b.unwrap();
    wait_connected(&a, &b).await;
    assert!(last_mean(&pump(&a.channels(), &b.channels(), 15, 0.2).await) > 0.1);
    assert!(last_mean(&pump(&b.channels(), &a.channels(), 15, 0.2).await) > 0.1);
    assert_eq!(a.connected_peers(), vec!["b"]);
    assert_eq!(b.connected_peers(), vec!["a"]);
    a.stop().await;
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn room_psk_authenticated_quic_decodes_exact_remote_video_alongside_voice() {
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "video and voice");
    let aid = QuicIdentity::generate().unwrap();
    let bid = QuicIdentity::generate().unwrap();
    // All new socket binds are explicitly loopback + ephemeral port.
    let a_socket = Arc::new(
        StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap(),
    );
    let b_socket = Arc::new(
        StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap(),
    );
    let a_announcement = VoicePeerAnnouncement::sign_with_address(
        &ticket,
        "alice",
        a_socket.local_addr().unwrap(),
        aid.fingerprint(),
        100_000,
    );
    let b_announcement = VoicePeerAnnouncement::sign_with_address(
        &ticket,
        "bob",
        b_socket.local_addr().unwrap(),
        bid.fingerprint(),
        100_000,
    );
    let mut forged = a_announcement.clone();
    forged.fingerprint[0] ^= 1;
    assert!(forged
        .verify(&ticket, 100_000, VOICE_PEER_AUTH_MAX_SKEW_MS)
        .is_err());
    let mut a = VoiceSession::from_socket(
        a_socket,
        "alice".into(),
        &aid,
        vec![b_announcement
            .verify(&ticket, 100_000, VOICE_PEER_AUTH_MAX_SKEW_MS)
            .unwrap()],
        config(),
    )
    .unwrap();
    let mut b = VoiceSession::from_socket(
        b_socket,
        "bob".into(),
        &bid,
        vec![a_announcement
            .verify(&ticket, 100_000, VOICE_PEER_AUTH_MAX_SKEW_MS)
            .unwrap()],
        config(),
    )
    .unwrap();
    assert_eq!(a.local_fingerprint(), aid.fingerprint());
    assert_eq!(b.local_fingerprint(), bid.fingerprint());
    assert!(b.list_remote_video_peers().is_empty());
    assert!(b.remote_video_preview("alice").is_none());
    a.connect_peer("bob", b_announcement.voice_addr.unwrap())
        .await
        .unwrap();
    wait_connected(&a, &b).await;
    let mut capture = SyntheticCapturer::new(65, 33).unwrap();
    let mut encoder = LanVoxScreenCodec::new();
    let mut packetizer =
        VideoPacketizer::with_max_payload_bytes(VIDEO_MEDIA_STREAM_ID as u8, 64).unwrap();
    let mut packet_count = 0;
    for index in 0..3 {
        let frame = capture.capture_frame().unwrap();
        let encoded = encoder.encode(&frame, false).unwrap();
        assert_eq!(encoded.keyframe, index == 0);
        let mut packets = packetizer.packetize(&encoded).unwrap();
        // The keyframe must exercise fragmentation; compressed deltas may fit
        // in a single packet and still exercise duplicate suppression.
        if encoded.keyframe {
            assert!(packets.len() > 1);
        }
        assert!(packets.iter().all(|packet| packet.header.stream_id == 2
            && packet.header.packet_type == MediaPacketType::Video));
        // Reorder and duplicate on the real datagram path, as a LAN can do.
        packets.reverse();
        packets.push(packets[0].clone());
        packet_count += packets.len() as u64;
        assert_eq!(a.send_video_packets(&packets), packets.len());
        let a_channels = a.channels();
        let b_channels = b.channels();
        let mut levels = Vec::new();
        let received_before = b
            .telemetry()
            .peers
            .get("alice")
            .map_or(0, |peer| peer.jitter.received);
        // A producer tick is not evidence that the OS audio worker, jitter
        // startup and codec have rendered another block. Keep feeding the real
        // path until its actual PCM tail satisfies the unchanged amplitude
        // contract, sharing the existing five-second video budget.
        let progress = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                async {
                    let mut tick = tokio::time::interval(Duration::from_millis(20));
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    loop {
                        tick.tick().await;
                        a_channels.push_capture(voice_waveform(0.2));
                        while let Some(rendered) = b_channels.try_playback() {
                            levels.push(rms(&rendered.samples));
                        }
                        let tail = &levels[levels.len().saturating_sub(5)..];
                        if tail.len() >= 3
                            && tail
                                .iter()
                                .filter(|&&level| (level - 0.2).abs() < 0.04)
                                .count()
                                >= 3
                            && b.telemetry().peers.get("alice").is_some_and(|peer| {
                                peer.jitter.received.saturating_sub(received_before) >= 5
                            })
                        {
                            break;
                        }
                    }
                },
                async {
                    let mut tick = tokio::time::interval(Duration::from_millis(5));
                    while b.remote_video_preview("alice").as_ref() != Some(&frame) {
                        tick.tick().await;
                    }
                }
            );
        })
        .await;
        assert!(progress.is_ok(), "real QUIC exact video and stable voice playback must both progress within five seconds: levels={levels:?}, audio={:?}", b.telemetry());
        let tail = &levels[levels.len().saturating_sub(5)..];
        let played_ok = tail
            .iter()
            .filter(|&&level| (level - 0.2).abs() < 0.04)
            .count();
        assert!(
            tail.len() >= 3 && played_ok >= 3,
            "voice stream 1 still plays: {levels:?}"
        );
        let stats = b.list_remote_video_peers();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].peer_id, "alice");
        assert_eq!((stats[0].width, stats[0].height), (65, 33));
        assert_eq!(stats[0].frames_decoded, index + 1);
        assert_eq!(stats[0].packets_received, packet_count);
        assert_eq!(stats[0].dropped_frames, 0);
        assert!(!stats[0].keyframe_requested);
    }
    assert!(b.telemetry().peers["alice"].jitter.received >= 15);
    assert_eq!(b.telemetry().peers["alice"].decode_errors, 0);
    // Reverse direction, with the same stream/frame IDs and an independent codec.
    let mut reverse_encoder = LanVoxScreenCodec::new();
    let reverse = SyntheticCapturer::new(17, 19)
        .unwrap()
        .capture_frame()
        .unwrap();
    let packets = VideoPacketizer::with_max_payload_bytes(2, 512)
        .unwrap()
        .packetize(&reverse_encoder.encode(&reverse, true).unwrap())
        .unwrap();
    assert_eq!(b.send_video_packets(&packets), packets.len());
    tokio::time::timeout(Duration::from_secs(5), async {
        while a.remote_video_preview("bob").as_ref() != Some(&reverse) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    b.disconnect_peer("alice");
    assert!(b.list_remote_video_peers().is_empty());
    assert!(b.remote_video_preview("alice").is_none());
    a.stop().await;
    b.stop().await;
    assert!(a.list_remote_video_peers().is_empty());
    assert_eq!(a.send_video_packets(&packets), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_registers_only_current_room_remote_announcements_and_transports_video() {
    let a = crate::LanVoxEngine::new(UdpAdapter::new("alice"), crate::EngineConfig::default());
    let b = crate::LanVoxEngine::new(UdpAdapter::new("bob"), crate::EngineConfig::default());
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "engine media");
    let aid = QuicIdentity::generate().unwrap();
    let bid = QuicIdentity::generate().unwrap();
    let now = crate::now_ms();
    let a_pin = VoicePeerAnnouncement::sign(&ticket, "alice", aid.fingerprint(), now);
    let b_pin = VoicePeerAnnouncement::sign(&ticket, "bob", bid.fingerprint(), now);
    assert!(a.local_voice_announcement().await.is_none());
    assert_eq!(
        a.register_remote_voice_announcements(vec![b_pin.clone()])
            .await,
        0
    );
    assert_eq!(a.send_video_packets(vec![]).await, 0);
    assert!(a.list_remote_video_peers().await.is_empty());
    assert!(a.remote_video_preview("bob").await.is_none());
    a.join_room(&ticket).await.unwrap();
    b.join_room(&ticket).await.unwrap();
    assert!(
        a.local_voice_announcement().await.is_none(),
        "room discovery does not implicitly start voice"
    );
    let mut invalid_mac = b_pin.clone();
    invalid_mac.mac[0] ^= 1;
    let stale = VoicePeerAnnouncement::sign(
        &ticket,
        "stale",
        [7; 32],
        now - VOICE_PEER_AUTH_MAX_SKEW_MS - 1,
    );
    let future = VoicePeerAnnouncement::sign(&ticket, "future", [8; 32], u64::MAX);
    let conflicting = VoicePeerAnnouncement::sign(&ticket, "duplicate-pin", bid.fingerprint(), now);
    let mut wrong_ticket = ticket.clone();
    wrong_ticket.master_secret[0] ^= 1;
    let wrong_room = VoicePeerAnnouncement::sign(&wrong_ticket, "wrong-room", [9; 32], now);
    assert_eq!(
        a.register_remote_voice_announcements(vec![
            a_pin.clone(),
            invalid_mac,
            stale,
            future,
            wrong_room,
            b_pin.clone(),
            b_pin,
            conflicting
        ])
        .await,
        1
    );
    assert_eq!(b.register_remote_voice_announcements(vec![a_pin]).await, 1);
    // Verified cache supplies the pins automatically at explicit startup.
    let a_addr = a.start_voice_session(&aid, vec![], config()).await.unwrap();
    let b_addr = b.start_voice_session(&bid, vec![], config()).await.unwrap();
    let a_announcement = a.local_voice_announcement().await.unwrap();
    let b_announcement = b.local_voice_announcement().await.unwrap();
    assert_eq!(a_announcement.voice_addr, Some(a_addr));
    assert_eq!(b_announcement.voice_addr, Some(b_addr));
    assert_eq!(a_announcement.fingerprint, aid.fingerprint());
    assert_eq!(b_announcement.fingerprint, bid.fingerprint());
    assert!(a_announcement
        .verify(&ticket, crate::now_ms(), VOICE_PEER_AUTH_MAX_SKEW_MS)
        .is_ok());
    assert_eq!(
        a.register_remote_voice_announcements(vec![a_announcement.clone(), b_announcement])
            .await,
        1
    );
    assert_eq!(
        b.register_remote_voice_announcements(vec![a_announcement])
            .await,
        1
    );
    // An authenticated announcement must not alias the local TLS identity.
    let self_pin =
        VoicePeerAnnouncement::sign(&ticket, "self-alias", aid.fingerprint(), crate::now_ms());
    assert_eq!(
        a.register_remote_voice_announcements(vec![self_pin]).await,
        0
    );
    a.connect_voice_peer("bob", b_addr).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let room = b.session.lock().await;
            if room
                .as_ref()
                .unwrap()
                .voice
                .as_ref()
                .unwrap()
                .connected_peers()
                == ["alice"]
            {
                break;
            }
            drop(room);
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let frame = SyntheticCapturer::new(33, 17)
        .unwrap()
        .capture_frame()
        .unwrap();
    let packets = VideoPacketizer::with_max_payload_bytes(0, 256)
        .unwrap()
        .packetize(&LanVoxScreenCodec::new().encode(&frame, true).unwrap())
        .unwrap();
    assert_eq!(a.send_video_packets(packets.clone()).await, packets.len());
    tokio::time::timeout(Duration::from_secs(5), async {
        while b.remote_video_preview("alice").await.as_ref() != Some(&frame) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("engine exposes exact remotely decoded frame");
    let stats = b.list_remote_video_peers().await;
    assert_eq!(stats[0].peer_id, "alice");
    assert_eq!(stats[0].frames_decoded, 1);
    assert_eq!(stats[0].packets_received, packets.len() as u64);
    a.stop_voice_session().await;
    assert!(a.local_voice_announcement().await.is_none());
    assert_eq!(a.send_video_packets(packets).await, 0);
    a.leave_room().await.unwrap();
    b.leave_room().await.unwrap();
    assert!(b.list_remote_video_peers().await.is_empty());
    assert!(b.remote_video_preview("alice").await.is_none());
    assert_eq!(b.register_remote_voice_announcements(vec![]).await, 0);
    let other_ticket = RoomTicket::generate(NetworkMode::EasyTier, "other room");
    a.join_room(&other_ticket).await.unwrap();
    assert_eq!(
        a.register_remote_voice_announcements(vec![VoicePeerAnnouncement::sign(
            &ticket,
            "bob",
            bid.fingerprint(),
            crate::now_ms()
        )])
        .await,
        0
    );
    assert!(a
        .session
        .lock()
        .await
        .as_ref()
        .unwrap()
        .voice_announcements
        .is_empty());
    a.leave_room().await.unwrap();
}

#[test]
fn video_uses_the_lower_priority_queue_even_when_enqueued_before_voice() {
    let frame = SyntheticCapturer::new(1, 1)
        .unwrap()
        .capture_frame()
        .unwrap();
    let video = VideoPacketizer::new(2)
        .packetize(&LanVoxScreenCodec::new().encode(&frame, true).unwrap())
        .unwrap()
        .remove(0);
    let mut voice_header = video.header;
    voice_header.packet_type = MediaPacketType::Voice;
    voice_header.stream_id = VOICE_STREAM_ID;
    let mut queue = lanvox_transport::PrioritySendQueue::default();
    queue.push(video.header, Bytes::from(video.payload));
    queue.push(voice_header, Bytes::from_static(b"voice"));
    assert_eq!(queue.pop_next().unwrap().0.stream_id, 1);
    assert_eq!(queue.pop_next().unwrap().0.stream_id, 2);
}

#[test]
fn rejects_unknown_codec_and_fragmented_or_malformed_voice() {
    let mut header = MediaPacketHeader {
        version: MEDIA_PROTO_VERSION,
        packet_type: MediaPacketType::Voice,
        flags: MediaFlags::default(),
        stream_id: VOICE_STREAM_ID,
        packet_seq: 7,
        frame_id: 7,
        timestamp: 6720,
        frag_index: 0,
        frag_count: 1,
        payload_len: 485,
    };
    let mut payload = vec![0; 485];
    payload[0] = CodecKind::ImaAdpcm as u8;
    assert_eq!(parse_voice_packet(&header, &payload).unwrap().sequence, 7);
    payload[0] = 255;
    assert!(parse_voice_packet(&header, &payload).is_none());
    payload[0] = 1;
    header.frag_count = 2;
    assert!(parse_voice_packet(&header, &payload).is_none());
    header.frag_count = 1;
    header.payload_len = 0;
    assert!(parse_voice_packet(&header, &payload).is_none());
    assert!(parse_voice_packet(&header, &[]).is_none());
}

fn member_bridge(
    generation: [u8; 16],
    initial: Option<Vec<u8>>,
) -> (
    MemberSyncBridge,
    watch::Sender<Option<Vec<u8>>>,
    mpsc::Receiver<AuthenticatedMemberUpdate>,
) {
    let (latest_tx, latest) = watch::channel(initial);
    let (incoming, receiver) = mpsc::channel(crate::member_bridge::MEMBER_UPDATE_QUEUE_CAPACITY);
    (
        MemberSyncBridge {
            generation,
            latest,
            incoming,
            remote_video: Arc::new(Mutex::new(RemoteVideoRegistry::new())),
            remote_game_audio: Arc::new(Mutex::new(
                crate::game_audio::RemoteGameAudioPolicies::default(),
            )),
        },
        latest_tx,
        receiver,
    )
}

async fn start_member_voice(
    id: &str,
    identity: &QuicIdentity,
    peer: TrustedVoicePeer,
    bridge: MemberSyncBridge,
) -> VoiceSession {
    let config = config();
    let controls = AudioControls::new(&config.audio);
    VoiceSession::start_with_controls_and_member_sync(
        UdpAdapter::new(id),
        id.into(),
        identity,
        vec![peer],
        config,
        controls,
        Some(bridge),
    )
    .await
    .unwrap()
}

fn member_hello(id: &str, capable: bool) -> SignalingMessage {
    SignalingMessage::Hello {
        peer_id: id.into(),
        display_name: "not an authenticated identity".into(),
        protocol_version: 1,
        member_state_v2: capable,
        opus_voice_v1: false,
        opus_voice_fec_v1: false,
        game_audio_stereo_v1: false,
    }
}

async fn wait_preview(voice: &VoiceSession, peer: &str, frame: &CapturedFrame) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while voice.remote_video_preview(peer).as_ref() != Some(frame) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("expected frame decoded through the receive worker");
}

fn queue_with_fence(
    voice: &VoiceSession,
    peer: &str,
    packets: &[VideoPacket],
    fence: &VideoReceiveFence,
    finished: &Arc<AtomicBool>,
) {
    for packet in packets {
        voice
            .media
            .as_ref()
            .unwrap()
            .video_tx
            .try_send(InboundVideo {
                peer_id: peer.into(),
                packet: packet.clone(),
                stream_fence: fence.clone(),
                finished: finished.clone(),
            })
            .unwrap_or_else(|_| panic!("bounded synthetic frame fits receive queue"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn video_fence_real_quic_stop_queued_packets_and_rebuild_preserve_policy() {
    // Real QUIC video admission is best-effort: a current connection can
    // return zero while its registry/queue is briefly unavailable. Await actual
    // whole-frame admission, keeping every fence and decoded-frame assertion.
    async fn queue_video(voice: &VoiceSession, packets: &[VideoPacket]) {
        assert!(!packets.is_empty());
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let admitted = voice.send_video_packets(packets);
                if admitted == packets.len() {
                    break;
                }
                assert_eq!(admitted, 0, "one peer admits the complete frame atomically");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("actual whole-frame QUIC queue admission");
    }

    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let (bridge, _tx, _rx) = member_bridge([8; 16], None);
        let registry = bridge.remote_video.clone();
        let mut a = VoiceSession::start(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("b", &bid)],
            config(),
        )
        .await
        .unwrap();
        let mut b = start_member_voice("b", &bid, trusted("a", &aid), bridge.clone()).await;
        a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
        wait_connected(&a, &b).await;
        let mut capturer = SyntheticCapturer::new(32, 32).unwrap();
        let mut encoder = LanVoxScreenCodec::new();
        let mut packetizer = VideoPacketizer::with_max_payload_bytes(2, 1100).unwrap();
        let first = capturer.capture_frame().unwrap();
        let encoded = encoder.encode(&first, true).unwrap();
        let old_packets = packetizer.packetize(&encoded).unwrap();
        registry
            .lock()
            .unwrap()
            .set_stream_policy(
                "a",
                Some(lanvox_video::VideoStreamFence {
                    session_id: [9; 16],
                    stream_generation: 1,
                    first_frame_id: encoded.frame_id,
                }),
            )
            .unwrap();
        {
            let _registry_guard = a.connections.lock().unwrap();
            assert_eq!(a.send_video_packets(&old_packets), 0);
        }
        queue_video(&a, &old_packets).await;
        wait_preview(&b, "a", &first).await;
        let old_fence = registry
            .lock()
            .unwrap()
            .capture_receive_fence("a", &old_packets[0])
            .unwrap();
        let connection = b.connections.lock().unwrap()["a"].finished.clone();

        registry
            .lock()
            .unwrap()
            .set_stream_policy("a", None)
            .unwrap();
        assert!(b.remote_video_preview("a").is_none());
        // Recreate packets already queued before stop, with the old stream token
        // and a still-current connection. Connection fencing alone cannot help.
        queue_with_fence(&b, "a", &old_packets, &old_fence, &connection);
        queue_video(&a, &old_packets).await;
        assert!(registry
            .lock()
            .unwrap()
            .capture_receive_fence("a", &old_packets[0])
            .is_none());

        // A marker queued after the old packets proves the worker drained them,
        // without using a fixed sleep to assume decoder scheduling completed.
        let marker = SyntheticCapturer::new(17, 19)
            .unwrap()
            .capture_frame()
            .unwrap();
        let marker_packets = VideoPacketizer::new(2)
            .packetize(&LanVoxScreenCodec::new().encode(&marker, true).unwrap())
            .unwrap();
        let marker_fence = registry
            .lock()
            .unwrap()
            .capture_receive_fence("queue-marker", &marker_packets[0])
            .unwrap();
        queue_with_fence(
            &b,
            "queue-marker",
            &marker_packets,
            &marker_fence,
            &connection,
        );
        wait_preview(&b, "queue-marker", &marker).await;
        assert!(
            b.remote_video_preview("a").is_none(),
            "old queued packets cannot revive stopped preview"
        );
        registry.lock().unwrap().remove_peer("queue-marker");

        // The room's tombstone survives a media endpoint restart. Keep the old
        // object alive until the replacement has decoded to exercise double Drop.
        b.stop().await;
        let mut replacement = start_member_voice("b", &bid, trusted("a", &aid), bridge).await;
        a.disconnect_peer("b");
        a.connect_peer("b", replacement.local_addr().unwrap())
            .await
            .unwrap();
        wait_connected(&a, &replacement).await;
        assert!(registry
            .lock()
            .unwrap()
            .capture_receive_fence("a", &old_packets[0])
            .is_none());
        queue_video(&a, &old_packets).await;

        let next = capturer.capture_frame().unwrap();
        let next_encoded = encoder.encode(&next, true).unwrap();
        let new_packets = packetizer.packetize(&next_encoded).unwrap();
        registry
            .lock()
            .unwrap()
            .set_stream_policy(
                "a",
                Some(lanvox_video::VideoStreamFence {
                    session_id: [9; 16],
                    stream_generation: 2,
                    first_frame_id: next_encoded.frame_id,
                }),
            )
            .unwrap();
        // Even after a new declaration, delayed old datagrams are below its floor.
        queue_video(&a, &old_packets).await;
        queue_video(&a, &new_packets).await;
        wait_preview(&replacement, "a", &next).await;
        assert_eq!(replacement.list_remote_video_peers()[0].frames_decoded, 1);
        b.stop().await;
        drop(b);
        assert_eq!(replacement.remote_video_preview("a"), Some(next));
        a.stop().await;
        replacement.stop().await;
    })
    .await
    .expect("bounded QUIC stop/rebuild regression");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn video_fence_real_quic_legacy_upgrade_rejects_old_queue_and_waits_for_keyframe() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let (bridge, _tx, _rx) = member_bridge([3; 16], None);
        let registry = bridge.remote_video.clone();
        let mut a = VoiceSession::start(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("b", &bid)],
            config(),
        )
        .await
        .unwrap();
        let mut b = start_member_voice("b", &bid, trusted("a", &aid), bridge).await;
        a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
        wait_connected(&a, &b).await;
        let mut capturer = SyntheticCapturer::new(32, 32).unwrap();
        let mut encoder = LanVoxScreenCodec::new();
        let mut packetizer = VideoPacketizer::with_max_payload_bytes(2, 1100).unwrap();
        let legacy = capturer.capture_frame().unwrap();
        let old_packets = packetizer
            .packetize(&encoder.encode(&legacy, true).unwrap())
            .unwrap();
        assert_eq!(a.send_video_packets(&old_packets), old_packets.len());
        wait_preview(&b, "a", &legacy).await;
        let legacy_fence = registry
            .lock()
            .unwrap()
            .capture_receive_fence("a", &old_packets[0])
            .unwrap();
        let connection = b.connections.lock().unwrap()["a"].finished.clone();
        // Confirmed V2 with no declaration upgrades the legacy path to stopped.
        registry
            .lock()
            .unwrap()
            .set_stream_policy("a", None)
            .unwrap();
        assert!(!registry
            .lock()
            .unwrap()
            .is_receive_fence_current("a", &legacy_fence));
        queue_with_fence(&b, "a", &old_packets, &legacy_fence, &connection);
        let delta_frame = capturer.capture_frame().unwrap();
        let delta = encoder.encode(&delta_frame, false).unwrap();
        let delta_packets = packetizer.packetize(&delta).unwrap();
        assert!(registry
            .lock()
            .unwrap()
            .capture_receive_fence("a", &delta_packets[0])
            .is_none());
        assert_eq!(a.send_video_packets(&delta_packets), delta_packets.len());

        registry
            .lock()
            .unwrap()
            .set_stream_policy(
                "a",
                Some(lanvox_video::VideoStreamFence {
                    session_id: [4; 16],
                    stream_generation: 1,
                    first_frame_id: delta.frame_id,
                }),
            )
            .unwrap();
        assert_eq!(a.send_video_packets(&delta_packets), delta_packets.len());
        tokio::time::timeout(Duration::from_secs(3), async {
            while !b
                .list_remote_video_peers()
                .iter()
                .any(|peer| peer.peer_id == "a" && peer.keyframe_requested)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a delta without its reference requests a current-generation keyframe");
        assert!(b.remote_video_preview("a").is_none());
        tokio::time::timeout(Duration::from_secs(3), async {
            while !a.take_video_keyframe_request() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("PLI crosses the real authenticated control stream");
        let recovered = capturer.capture_frame().unwrap();
        let key = packetizer
            .packetize(&encoder.encode(&recovered, true).unwrap())
            .unwrap();
        assert_eq!(a.send_video_packets(&key), key.len());
        wait_preview(&b, "a", &recovered).await;
        assert_eq!(b.list_remote_video_peers()[0].frames_decoded, 1);
        assert!(!b.list_remote_video_peers()[0].keyframe_requested);
        a.stop().await;
        b.stop().await;
    })
    .await
    .expect("bounded legacy upgrade regression");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_bridge_held_connector_does_not_block_decoder_shutdown() {
    let identity = QuicIdentity::generate().unwrap();
    let remote = QuicIdentity::generate().unwrap();
    let mut voice = VoiceSession::start(
        UdpAdapter::new("held-connector"),
        "held-connector".into(),
        &identity,
        vec![trusted("synthetic-peer", &remote)],
        config(),
    )
    .await
    .unwrap();
    let connector = voice.peer_connector().unwrap();
    // Prove the blocking worker started: abort-before-start would hide the
    // original deadlock. Then leave its receive queue idle with video_tx held.
    let frame = SyntheticCapturer::new(16, 16)
        .unwrap()
        .capture_frame()
        .unwrap();
    let packets = VideoPacketizer::new(VIDEO_MEDIA_STREAM_ID as u8)
        .packetize(&LanVoxScreenCodec::new().encode(&frame, true).unwrap())
        .unwrap();
    for packet in packets {
        let stream_fence = connector
            .media
            .video
            .lock()
            .unwrap()
            .capture_receive_fence("synthetic-peer", &packet)
            .unwrap();
        connector
            .media
            .video_tx
            .try_send(InboundVideo {
                peer_id: "synthetic-peer".into(),
                packet,
                stream_fence,
                finished: Arc::new(AtomicBool::new(false)),
            })
            .unwrap_or_else(|_| panic!("bounded test frame fits receive queue"));
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while voice.remote_video_preview("synthetic-peer").is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("decoder is running before stop");
    tokio::time::timeout(Duration::from_secs(2), voice.stop())
        .await
        .expect("held sender cannot keep the decoder receive wait alive");
    assert!(
        connector.media.video_tx.is_closed(),
        "stop joined the decoder and dropped its receiver"
    );
    assert!(voice.remote_video_preview("synthetic-peer").is_none());
    assert!(matches!(
        connector
            .connect_peer("any", voice.local_addr().unwrap())
            .await,
        Err(VoiceSessionError::Stopped)
    ));
    // Connector remains alive throughout stop and the worker-closed assertion.
    drop(connector);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_bridge_real_quic_sends_initial_and_latest_and_retires_old_pin() {
    let aid = QuicIdentity::generate().unwrap();
    let bid = QuicIdentity::generate().unwrap();
    let (abridge, atx, mut arx) = member_bridge([1; 16], Some(vec![1, 2]));
    let (bbridge, _btx, mut brx) = member_bridge([2; 16], Some(vec![3, 4]));
    let mut a = start_member_voice("a", &aid, trusted("b", &bid), abridge).await;
    let mut b = start_member_voice("b", &bid, trusted("a", &aid), bbridge).await;
    // First choose the nonpreferred direction, then replace it below with the
    // deterministic winning direction. Old queued events must not survive.
    b.connect_peer("a", a.local_addr().unwrap()).await.unwrap();
    wait_connected(&a, &b).await;
    let from_a = tokio::time::timeout(Duration::from_secs(3), brx.recv())
        .await
        .unwrap()
        .unwrap();
    let from_b = tokio::time::timeout(Duration::from_secs(3), arx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (from_a.peer_id.as_str(), from_a.fingerprint, &from_a.packet),
        ("a", aid.fingerprint(), &vec![1, 2])
    );
    assert_eq!(from_a.generation, [2; 16]);
    assert!(from_a.is_current([2; 16]));
    assert_eq!(from_b.packet, vec![3, 4]);
    let old_sender = b.connections.lock().unwrap()["a"]
        .member_sender
        .abort_handle();
    a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
    let replacement = tokio::time::timeout(Duration::from_secs(3), brx.recv())
        .await
        .unwrap()
        .unwrap();
    let reverse_replacement = tokio::time::timeout(Duration::from_secs(3), arx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(!from_a.is_current([2; 16]) && !from_b.is_current([1; 16]));
    assert!(replacement.is_current([2; 16]) && reverse_replacement.is_current([1; 16]));
    tokio::time::timeout(Duration::from_secs(3), async {
        while !old_sender.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    atx.send_replace(Some(vec![7; MEMBER_PACKET_LIMIT]));
    let latest = tokio::time::timeout(Duration::from_secs(3), brx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.packet, vec![7; MEMBER_PACKET_LIMIT]);
    let sender_abort = b.connections.lock().unwrap()["a"]
        .member_sender
        .abort_handle();
    b.retire_member_connection("a");
    assert!(!replacement.is_current([2; 16]) && !latest.is_current([2; 16]));
    assert!(b.connected_peers().is_empty());
    assert!(b.list_remote_video_peers().is_empty());
    assert!(matches!(
        b.connect_peer("a", a.local_addr().unwrap()).await,
        Err(VoiceSessionError::Trust(_))
    ));
    tokio::time::timeout(Duration::from_secs(3), async {
        while !sender_abort.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // The immutable endpoint may complete TLS again, but the retired allowlist
    // entry cannot register another worker or revive the queued old event.
    a.disconnect_peer("b");
    // Closing immediately after accepting TLS can race setup completion on a.
    let _ = a.connect_peer("b", b.local_addr().unwrap()).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !a.connected_peers().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(b.connected_peers().is_empty());
    assert!(!from_a.is_current([2; 16]));
    a.stop().await;
    b.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_bridge_legacy_no_hello_and_false_capability_preserve_media_without_new_enum() {
    for advertised in [None, Some(false)] {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let (bridge, _tx, mut rx) = member_bridge([1; 16], Some(vec![42]));
        let mut a = start_member_voice("a", &aid, trusted("b", &bid), bridge).await;
        let endpoint = QuicMediaEndpoint::bind_udp(
            "127.0.0.1:0".parse().unwrap(),
            &bid,
            vec![aid.fingerprint()],
        )
        .await
        .unwrap();
        let raw = endpoint.connect(a.local_addr().unwrap()).await.unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(3), raw.recv_control())
                .await
                .unwrap()
                .unwrap(),
            SignalingMessage::Hello {
                member_state_v2: true,
                protocol_version: 1,
                ..
            }
        ));
        if let Some(capable) = advertised {
            raw.send_control(member_hello("b", capable)).await.unwrap();
        }
        raw.send_control(SignalingMessage::MemberStateUpdateV2(vec![9]))
            .await
            .unwrap();
        // Send a real voice datagram with no member-state capability. QUIC pin
        // authentication remains sufficient for the existing media path.
        let mut payload = vec![0; CodecKind::ImaAdpcm.payload_len() + 1];
        payload[0] = CodecKind::ImaAdpcm as u8;
        raw.enqueue_media(
            MediaPacketHeader {
                version: MEDIA_PROTO_VERSION,
                packet_type: MediaPacketType::Voice,
                flags: MediaFlags::new(MediaFlags::END_OF_FRAME),
                stream_id: VOICE_STREAM_ID,
                packet_seq: 1,
                frame_id: 1,
                timestamp: 960,
                frag_index: 0,
                frag_count: 1,
                payload_len: payload.len() as u16,
            },
            Bytes::from(payload),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while a
                .telemetry()
                .peers
                .get("b")
                .is_none_or(|peer| peer.jitter.received == 0)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("legacy media remains active");
        assert!(
            tokio::time::timeout(Duration::from_millis(150), raw.recv_control())
                .await
                .is_err(),
            "no V2 enum sent to an unadvertised peer"
        );
        assert!(
            rx.try_recv().is_err(),
            "unadvertised state was not forwarded"
        );
        raw.close();
        a.stop().await;
        endpoint.close();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_bridge_checks_capability_size_identity_and_invalidates_queued_events_on_exit() {
    let aid = QuicIdentity::generate().unwrap();
    let bid = QuicIdentity::generate().unwrap();
    let (bridge, _tx, mut rx) = member_bridge([5; 16], Some(vec![6]));
    let mut a = start_member_voice("a", &aid, trusted("b", &bid), bridge).await;
    let endpoint = QuicMediaEndpoint::bind_udp(
        "127.0.0.1:0".parse().unwrap(),
        &bid,
        vec![aid.fingerprint()],
    )
    .await
    .unwrap();
    let raw = endpoint.connect(a.local_addr().unwrap()).await.unwrap();
    let _hello = tokio::time::timeout(Duration::from_secs(3), raw.recv_control())
        .await
        .unwrap()
        .unwrap();
    raw.send_control(member_hello("b", true)).await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), raw.recv_control())
            .await
            .unwrap()
            .unwrap(),
        SignalingMessage::MemberStateUpdateV2(vec![6])
    );
    raw.send_control(SignalingMessage::MemberStateUpdateV2(vec![
        0;
        MEMBER_PACKET_LIMIT
            + 1
    ]))
    .await
    .unwrap();
    raw.send_control(SignalingMessage::MemberStateUpdateV2(
        vec![1; MEMBER_PACKET_LIMIT],
    ))
    .await
    .unwrap();
    let accepted = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(accepted.packet.len(), MEMBER_PACKET_LIMIT);
    assert_eq!(accepted.peer_id, "b");
    assert_eq!(accepted.fingerprint, bid.fingerprint());
    assert!(rx.try_recv().is_err());
    // An unconsumed room queue must stay bounded and must not block the
    // connection receiver from processing a later shutdown-causing control.
    for _ in 0..crate::member_bridge::MEMBER_UPDATE_QUEUE_CAPACITY + 32 {
        raw.send_control(SignalingMessage::MemberStateUpdateV2(vec![8]))
            .await
            .unwrap();
    }
    raw.send_control(member_hello("b", false)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while accepted.is_current([5; 16]) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("contradictory Hello closes connection and invalidates queued state");
    assert_eq!(rx.len(), crate::member_bridge::MEMBER_UPDATE_QUEUE_CAPACITY);
    while let Ok(queued) = rx.try_recv() {
        assert!(!queued.is_current([5; 16]));
    }
    // A new authenticated TLS connection still cannot self-assert another peer.
    a.disconnect_peer("b");
    let other = endpoint.connect(a.local_addr().unwrap()).await.unwrap();
    let _hello = tokio::time::timeout(Duration::from_secs(3), other.recv_control())
        .await
        .unwrap()
        .unwrap();
    other
        .send_control(member_hello("forged-peer", true))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(3), other.recv_control())
            .await
            .unwrap()
            .is_err()
    );
    assert!(rx.try_recv().is_err());
    a.stop().await;
    endpoint.close();
}

fn codec_hello(id: &str, opus_voice_v1: bool) -> SignalingMessage {
    SignalingMessage::Hello {
        peer_id: id.into(),
        display_name: String::new(),
        protocol_version: 1,
        member_state_v2: false,
        opus_voice_v1,
        opus_voice_fec_v1: false,
        game_audio_stereo_v1: false,
    }
}

fn codec_hello_fec(id: &str, opus_voice_v1: bool, opus_voice_fec_v1: bool) -> SignalingMessage {
    SignalingMessage::Hello {
        peer_id: id.into(),
        display_name: String::new(),
        protocol_version: 1,
        member_state_v2: false,
        opus_voice_v1,
        opus_voice_fec_v1,
        game_audio_stereo_v1: false,
    }
}

async fn raw_voice_peer(
    voice: &VoiceSession,
    local: &QuicIdentity,
    remote: &QuicIdentity,
) -> (QuicMediaEndpoint, QuicPeerSession) {
    let endpoint = QuicMediaEndpoint::bind_udp(
        "127.0.0.1:0".parse().unwrap(),
        remote,
        vec![local.fingerprint()],
    )
    .await
    .unwrap();
    let peer = endpoint.connect(voice.local_addr().unwrap()).await.unwrap();
    let hello = tokio::time::timeout(Duration::from_secs(3), peer.recv_control())
        .await
        .unwrap()
        .unwrap();
    let local_fec = voice
        .media
        .as_ref()
        .expect("active voice session owns receive media")
        .opus_fec_enabled;
    assert!(
        matches!(hello, SignalingMessage::Hello { protocol_version: 1, opus_voice_v1, opus_voice_fec_v1, .. }
        if opus_voice_v1 == voice.channels().opus_available()
            && opus_voice_fec_v1 == local_fec)
    );
    (endpoint, peer)
}

async fn wait_codec(voice: &VoiceSession, id: &str, expected: VoiceCodecNegotiation) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if voice
                .voice_codec_status()
                .iter()
                .any(|status| status.peer_id == id && status.negotiation == expected)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("expected per-connection codec negotiation");
}

async fn capture_voice_ticks(channels: &AudioChannels, count: usize) {
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    for _ in 0..count {
        tick.tick().await;
        channels.push_capture(voice_waveform(0.2));
    }
}

async fn next_voice_codec(peer: &QuicPeerSession, expected: CodecKind) -> EncodedAudioFrame {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (header, payload) = peer.recv_media().await.unwrap();
            if let Some(frame) = parse_voice_packet(&header, &payload) {
                if frame.codec == expected {
                    break frame;
                }
            }
        }
    })
    .await
    .expect("expected actual codec marker and validated payload on QUIC")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codec_pending_and_legacy_are_connection_scoped_and_conflicting_hello_closes() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let mut voice = VoiceSession::start(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("b", &bid)],
            config(),
        )
        .await
        .unwrap();
        let (endpoint, raw) = raw_voice_peer(&voice, &aid, &bid).await;
        wait_codec(&voice, "b", VoiceCodecNegotiation::Pending).await;
        capture_voice_ticks(&voice.channels(), 4).await;
        let frame = next_voice_codec(&raw, CodecKind::ImaAdpcm).await;
        assert_eq!(frame.codec, CodecKind::ImaAdpcm);
        raw.send_control(codec_hello("b", false)).await.unwrap();
        wait_codec(&voice, "b", VoiceCodecNegotiation::Legacy).await;
        raw.send_control(codec_hello("b", false)).await.unwrap(); // identical duplicate
                                                                  // Reliable stream ordering makes this conflicting Hello follow the duplicate.
        raw.send_control(codec_hello("b", true)).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !voice.voice_codec_status().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("changing only Opus capability closes the authenticated connection");
        voice.disconnect_peer("b");
        let replacement = endpoint.connect(voice.local_addr().unwrap()).await.unwrap();
        replacement.recv_control().await.unwrap();
        wait_codec(&voice, "b", VoiceCodecNegotiation::Pending).await;
        assert_eq!(
            voice.voice_codec_status()[0].codec,
            VoiceCodecKind::ImaAdpcm
        );
        // A forged Hello must not install another peer's codec choice.
        replacement
            .send_control(codec_hello("someone-else", true))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !voice.voice_codec_status().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        voice.stop().await;
        endpoint.close();
    })
    .await
    .expect("bounded real QUIC legacy/contradiction/reconnect negotiation");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codec_fec_hello_is_independent_immutable_and_requires_opus() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let mut voice = VoiceSession::start(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("b", &bid)],
            config(),
        )
        .await
        .unwrap();
        let (endpoint, invalid) = raw_voice_peer(&voice, &aid, &bid).await;
        invalid
            .send_control(codec_hello_fec("b", false, true))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !voice.voice_codec_status().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("FEC capability without Opus capability is rejected");

        let no_fec = endpoint.connect(voice.local_addr().unwrap()).await.unwrap();
        no_fec.recv_control().await.unwrap();
        no_fec.send_control(codec_hello("b", true)).await.unwrap();
        let expected_codec = if voice.channels().opus_available() {
            VoiceCodecNegotiation::OpusV1
        } else {
            VoiceCodecNegotiation::Legacy
        };
        wait_codec(&voice, "b", expected_codec).await;
        no_fec
            .send_control(codec_hello_fec("b", true, true))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !voice.voice_codec_status().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("changing only FEC capability closes this connection");
        voice.stop().await;
        endpoint.close();
    })
    .await
    .expect("bounded QUIC FEC capability validation and conflict handling");
}

#[cfg(feature = "opus-voice")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codec_local_fec_capability_requires_the_session_setting() {
    let aid = QuicIdentity::generate().unwrap();
    let bid = QuicIdentity::generate().unwrap();
    let mut cfg = config();
    cfg.audio.enable_opus_fec = false;
    let mut voice = VoiceSession::start(
        UdpAdapter::new("a"),
        "a".into(),
        &aid,
        vec![trusted("b", &bid)],
        cfg,
    )
    .await
    .unwrap();
    assert!(voice.channels().opus_available());
    let (endpoint, raw) = raw_voice_peer(&voice, &aid, &bid).await;
    raw.send_control(codec_hello_fec("b", true, true))
        .await
        .unwrap();
    wait_codec(&voice, "b", VoiceCodecNegotiation::OpusV1).await;
    voice.stop().await;
    endpoint.close();
}

#[cfg(feature = "opus-voice")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codec_quic_fec_recovers_only_for_authenticated_fec_eligible_packets() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let fec_id = QuicIdentity::generate().unwrap();
        let no_fec_id = QuicIdentity::generate().unwrap();
        let mut voice = VoiceSession::start(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("fec", &fec_id), trusted("no-fec", &no_fec_id)],
            config(),
        )
        .await
        .unwrap();
        assert!(voice.channels().opus_available());
        let (fec_endpoint, fec_peer) = raw_voice_peer(&voice, &aid, &fec_id).await;
        let (plain_endpoint, plain_peer) = raw_voice_peer(&voice, &aid, &no_fec_id).await;
        fec_peer
            .send_control(codec_hello_fec("fec", true, true))
            .await
            .unwrap();
        plain_peer
            .send_control(codec_hello("no-fec", true))
            .await
            .unwrap();
        wait_codec(&voice, "fec", VoiceCodecNegotiation::OpusV1).await;
        wait_codec(&voice, "no-fec", VoiceCodecNegotiation::OpusV1).await;

        // Encode all three consecutive packets with the real FEC-enabled native
        // encoder, omit packet N=1 on the wire, and use N+1=2 as lookahead.
        let mut encoder = OpusCodec::new_with_fec(48, true).unwrap();
        let packets: Vec<_> = (0..3_u16)
            .map(|sequence| EncodedAudioFrame {
                sequence,
                timestamp: u32::from(sequence) * 960,
                codec: CodecKind::Opus,
                payload: encoder.encode(&voice_waveform(0.2)).unwrap(),
            })
            .collect();
        for frame in [&packets[0], &packets[2]] {
            let (header, payload) = voice_wire_frame(frame);
            fec_peer.enqueue_media(header, payload.clone()).unwrap();
            plain_peer.enqueue_media(header, payload).unwrap();
        }
        // Connections reach playout independently. Keep each event's first
        // snapshot: waiting for the other peer must not turn a successful FEC
        // observation into the finite fixture's later, ordinary tail PLC.
        let (recovered, plain) = tokio::time::timeout(Duration::from_secs(4), async {
            let mut recovered = None;
            let mut plain = None;
            loop {
                let telemetry = voice.telemetry();
                if recovered.is_none() {
                    recovered = telemetry
                        .peers
                        .get("fec")
                        .filter(|peer| peer.fec_recovered >= 1)
                        .cloned();
                }
                if plain.is_none() {
                    plain = telemetry
                        .peers
                        .get("no-fec")
                        .filter(|peer| peer.jitter.concealed >= 1)
                        .cloned();
                }
                if let (Some(recovered), Some(plain)) = (&recovered, &plain) {
                    break (recovered.clone(), plain.clone());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both authenticated peers reach their independent FEC and PLC outcomes");
        assert_eq!(recovered.fec_recovered, 1);
        assert_eq!(recovered.jitter.concealed, 0);
        assert_eq!(plain.fec_recovered, 0);
        assert!(
            plain.jitter.concealed >= 1,
            "no-FEC packets use ordinary PLC"
        );
        voice.stop().await;
        fec_endpoint.close();
        plain_endpoint.close();
    })
    .await
    .expect("bounded real QUIC Opus FEC recovery and per-packet eligibility");
}

#[cfg(feature = "opus-voice")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codec_three_real_quic_peers_select_legacy_opus_and_late_hello_independently() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let identities: Vec<_> = (0..3).map(|_| QuicIdentity::generate().unwrap()).collect();
        let ids = ["legacy", "modern", "late"];
        let mut voice = VoiceSession::start(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            ids.iter()
                .zip(&identities)
                .map(|(id, identity)| trusted(id, identity))
                .collect(),
            config(),
        )
        .await
        .unwrap();
        assert!(
            voice.channels().opus_available(),
            "test requires actual native Opus init"
        );
        let (legacy_endpoint, legacy) = raw_voice_peer(&voice, &aid, &identities[0]).await;
        let (modern_endpoint, modern) = raw_voice_peer(&voice, &aid, &identities[1]).await;
        let (late_endpoint, late) = raw_voice_peer(&voice, &aid, &identities[2]).await;
        legacy
            .send_control(codec_hello("legacy", false))
            .await
            .unwrap();
        modern
            .send_control(codec_hello_fec("modern", true, true))
            .await
            .unwrap();
        wait_codec(&voice, "legacy", VoiceCodecNegotiation::Legacy).await;
        wait_codec(&voice, "modern", VoiceCodecNegotiation::OpusV1).await;
        wait_codec(&voice, "late", VoiceCodecNegotiation::Pending).await;
        capture_voice_ticks(&voice.channels(), 8).await;
        let legacy_frame = next_voice_codec(&legacy, CodecKind::ImaAdpcm).await;
        let modern_frame = next_voice_codec(&modern, CodecKind::Opus).await;
        let late_frame = next_voice_codec(&late, CodecKind::ImaAdpcm).await;
        assert_eq!(
            (legacy_frame.sequence, legacy_frame.timestamp),
            (modern_frame.sequence, modern_frame.timestamp)
        );
        assert_eq!(
            (late_frame.sequence, late_frame.timestamp),
            (modern_frame.sequence, modern_frame.timestamp)
        );
        let mut decoder = CodecKind::Opus.create().unwrap();
        let decoded = decoder.decode(&modern_frame.payload).unwrap();
        assert!(decoded.samples.iter().all(|sample| sample.is_finite()));
        assert!(
            rms(&decoded.samples) > 0.07,
            "actual native decoded waveform, not a relabeled legacy body"
        );
        late.send_control(codec_hello_fec("late", true, true))
            .await
            .unwrap();
        wait_codec(&voice, "late", VoiceCodecNegotiation::OpusV1).await;
        capture_voice_ticks(&voice.channels(), 6).await;
        next_voice_codec(&late, CodecKind::Opus).await;
        assert_eq!(
            voice
                .voice_codec_status()
                .iter()
                .find(|s| s.peer_id == "legacy")
                .unwrap()
                .codec,
            VoiceCodecKind::ImaAdpcm
        );
        voice.stop().await;
        for endpoint in [legacy_endpoint, modern_endpoint, late_endpoint] {
            endpoint.close();
        }
    })
    .await
    .expect("bounded mixed three-peer QUIC variant fanout and late upgrade");
}

#[cfg(feature = "opus-voice")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codec_early_opus_is_dropped_and_reconnect_retires_old_audio_source() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let mut voice = VoiceSession::start(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("b", &bid)],
            config(),
        )
        .await
        .unwrap();
        let (endpoint, raw) = raw_voice_peer(&voice, &aid, &bid).await;
        let mut encoder = CodecKind::Opus.create().unwrap();
        let frame = EncodedAudioFrame {
            sequence: 0,
            timestamp: 0,
            codec: CodecKind::Opus,
            payload: encoder.encode(&voice_waveform(0.2)).unwrap(),
        };
        let (header, payload) = voice_wire_frame(&frame);
        raw.enqueue_media(header, payload).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            !voice.telemetry().peers.contains_key("b"),
            "pre-Hello Opus never reaches audio jitter"
        );
        raw.send_control(codec_hello("b", true)).await.unwrap();
        wait_codec(&voice, "b", VoiceCodecNegotiation::OpusV1).await;
        let old_source = voice.connections.lock().unwrap()["b"].source.clone();
        for sequence in 1..=5 {
            let frame = EncodedAudioFrame {
                sequence,
                timestamp: u32::from(sequence) * 960,
                codec: CodecKind::Opus,
                payload: encoder.encode(&voice_waveform(0.2)).unwrap(),
            };
            let (header, payload) = voice_wire_frame(&frame);
            raw.enqueue_media(header, payload).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            while voice
                .telemetry()
                .peers
                .get("b")
                .is_none_or(|p| p.jitter.received < 3)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("post-Hello native Opus admitted");
        voice.disconnect_peer("b");
        let replacement = endpoint.connect(voice.local_addr().unwrap()).await.unwrap();
        replacement.recv_control().await.unwrap();
        wait_codec(&voice, "b", VoiceCodecNegotiation::Pending).await;
        let mut legacy_encoder = CodecKind::ImaAdpcm.create().unwrap();
        let new_frame = EncodedAudioFrame {
            sequence: 1,
            timestamp: 960,
            codec: CodecKind::ImaAdpcm,
            payload: legacy_encoder.encode(&voice_waveform(0.2)).unwrap(),
        };
        assert!(!voice.channels().push_remote_from(
            "b",
            new_frame.clone(),
            Instant::now(),
            &old_source
        ));
        assert!(!voice.channels().push_remote_fec_from(
            "b",
            new_frame.clone(),
            Instant::now(),
            &old_source
        ));
        let (header, payload) = voice_wire_frame(&new_frame);
        replacement.enqueue_media(header, payload).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while voice
                .telemetry()
                .peers
                .get("b")
                .is_none_or(|p| p.jitter.received != 1)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("replacement gets its own audio sequence and decoder state");
        // A delayed old cleanup cannot retire the replacement's decoder.
        voice.channels().remove_peer_from("b", &old_source);
        let new_frame = EncodedAudioFrame {
            sequence: 2,
            timestamp: 1920,
            ..new_frame
        };
        let (header, payload) = voice_wire_frame(&new_frame);
        replacement.enqueue_media(header, payload).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while voice
                .telemetry()
                .peers
                .get("b")
                .is_none_or(|p| p.jitter.received < 2)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("old source cleanup does not remove replacement audio");
        voice.stop().await;
        endpoint.close();
    })
    .await
    .expect("bounded real QUIC early datagram and source-instance isolation");
}

#[cfg(not(feature = "opus-voice"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codec_feature_disabled_does_not_negotiate_remote_opus() {
    let aid = QuicIdentity::generate().unwrap();
    let bid = QuicIdentity::generate().unwrap();
    let mut voice = VoiceSession::start(
        UdpAdapter::new("a"),
        "a".into(),
        &aid,
        vec![trusted("b", &bid)],
        config(),
    )
    .await
    .unwrap();
    assert!(!voice.channels().opus_available());
    let (endpoint, raw) = raw_voice_peer(&voice, &aid, &bid).await;
    raw.send_control(codec_hello("b", true)).await.unwrap();
    wait_codec(&voice, "b", VoiceCodecNegotiation::Legacy).await;
    capture_voice_ticks(&voice.channels(), 4).await;
    next_voice_codec(&raw, CodecKind::ImaAdpcm).await;
    voice.stop().await;
    endpoint.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codec_operation_revocation_blocks_both_variants_without_closing_presence_bridge() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let cid = QuicIdentity::generate().unwrap();
        let cfg = config();
        let desired = AudioControls::new(&cfg.audio);
        let gate = lanvox_audio::AudioOperationGate::new();
        assert!(gate.enable());
        let (bridge, latest, _incoming) = member_bridge([61; 16], None);
        let mut voice = VoiceSession::start_with_controls_and_member_sync(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("legacy", &bid), trusted("modern", &cid)],
            cfg,
            desired.for_operation(gate.clone()),
            Some(bridge),
        )
        .await
        .unwrap();
        let (legacy_endpoint, legacy) = raw_voice_peer(&voice, &aid, &bid).await;
        let (modern_endpoint, modern) = raw_voice_peer(&voice, &aid, &cid).await;
        legacy
            .send_control(codec_hello("legacy", false))
            .await
            .unwrap();
        let mut hello = codec_hello_fec("modern", true, true);
        if let SignalingMessage::Hello {
            member_state_v2, ..
        } = &mut hello
        {
            *member_state_v2 = true;
        }
        modern.send_control(hello).await.unwrap();
        let modern_codec = if voice.channels().opus_available() {
            CodecKind::Opus
        } else {
            CodecKind::ImaAdpcm
        };
        wait_codec(
            &voice,
            "modern",
            if modern_codec == CodecKind::Opus {
                VoiceCodecNegotiation::OpusV1
            } else {
                VoiceCodecNegotiation::Legacy
            },
        )
        .await;
        capture_voice_ticks(&voice.channels(), 6).await;
        next_voice_codec(&legacy, CodecKind::ImaAdpcm).await;
        next_voice_codec(&modern, modern_codec).await;
        assert!(gate.revoke());
        desired.set_audio_state(false, false, NoiseSuppressionMode::Off);
        // Datagrams already admitted before revoke may still arrive. Drain
        // until quiet, then test fresh captures against both sending choices.
        for peer in [&legacy, &modern] {
            while matches!(
                tokio::time::timeout(Duration::from_millis(80), peer.recv_media()).await,
                Ok(Ok(_))
            ) {}
        }
        let encoded = voice.telemetry().encoded_frames;
        capture_voice_ticks(&voice.channels(), 8).await;
        assert_eq!(voice.telemetry().encoded_frames, encoded);
        assert!(
            tokio::time::timeout(Duration::from_millis(120), legacy.recv_media())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(120), modern.recv_media())
                .await
                .is_err()
        );
        // Signed member-state remains separate from media permission.
        latest.send_replace(Some(vec![7, 8, 9]));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), modern.recv_control())
                .await
                .unwrap()
                .unwrap(),
            SignalingMessage::MemberStateUpdateV2(vec![7, 8, 9])
        );
        assert_eq!(voice.voice_codec_status().len(), 2);
        voice.stop().await;
        legacy_endpoint.close();
        modern_endpoint.close();
    })
    .await
    .expect("bounded operation gate applies to both codecs and preserves signed control");
}

#[test]
fn codec_status_serialization_has_only_the_three_valid_choices() {
    for (negotiation, codec, expected_negotiation, expected_codec) in [
        (
            VoiceCodecNegotiation::Pending,
            VoiceCodecKind::ImaAdpcm,
            "pending",
            "ima_adpcm",
        ),
        (
            VoiceCodecNegotiation::Legacy,
            VoiceCodecKind::ImaAdpcm,
            "legacy",
            "ima_adpcm",
        ),
        (
            VoiceCodecNegotiation::OpusV1,
            VoiceCodecKind::Opus,
            "opus_v1",
            "opus",
        ),
    ] {
        assert_eq!(negotiation.codec(), codec);
        let value = serde_json::to_value(VoiceCodecStatus {
            peer_id: "peer".into(),
            codec,
            negotiation,
        })
        .unwrap();
        assert_eq!(value["codec"], expected_codec);
        assert_eq!(value["negotiation"], expected_negotiation);
    }
}
#[path = "game_audio_tests.rs"]
mod game_audio_tests;

#[cfg(target_os = "linux")]
#[path = "linux_raw_quic_tests.rs"]
mod linux_raw_quic_tests;
