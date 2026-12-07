use super::*;

use crate::voice_auth::{VoicePeerAnnouncement, VOICE_PEER_AUTH_MAX_SKEW_MS};
use async_trait::async_trait;
use lanvox_audio::{dsp::rms, AudioFrame, NoiseSuppressionMode, FRAME_SAMPLES};
use lanvox_net::{
    adapters::StdUdpDatagramSocket, LocalEndpoint, NetError, PeerTopologyEvent, TunnelPrivilegeMode,
};
use lanvox_proto::{NetworkMode, RoomTicket};
use lanvox_video::{
    FrameCapturer, LanVoxScreenCodec, SyntheticCapturer, VideoEncoder, VideoPacketizer,
};
use std::sync::atomic::AtomicUsize;
use tokio::sync::broadcast;

struct UdpAdapter {
    id: String,
    ip: std::net::Ipv4Addr,
    events: broadcast::Sender<PeerTopologyEvent>,
    binds: AtomicUsize,
    disconnects: AtomicUsize,
}

impl UdpAdapter {
    fn new(id: &str) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
            ip: std::net::Ipv4Addr::LOCALHOST,
            events: broadcast::channel(16).0,
            binds: AtomicUsize::new(0),
            disconnects: AtomicUsize::new(0),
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
        Ok(Arc::new(
            StdUdpDatagramSocket::bind(SocketAddr::from((self.ip, port))).await?,
        ))
    }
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
        source.push_capture(AudioFrame {
            samples: [amplitude; FRAME_SAMPLES],
        });
        while let Some(frame) = sink.try_playback() {
            levels.push(rms(&frame.samples));
        }
    }
    levels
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
async fn room_presence_authenticates_names_and_starts_bidirectional_voice_automatically() {
    let mut aa = UdpAdapter::new("auto-alice");
    let mut ba = UdpAdapter::new("auto-bob");
    Arc::get_mut(&mut aa).unwrap().ip = "127.0.0.2".parse().unwrap();
    Arc::get_mut(&mut ba).unwrap().ip = "127.0.0.3".parse().unwrap();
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
    assert!(
        a.send_video_packets(packetizer.packetize(&key).unwrap())
            .await
            > 0
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while b.remote_video_preview("auto-alice").await.is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let _lost = encoder.encode(&frame, false).unwrap();
    let next = encoder.encode(&frame, false).unwrap();
    a.send_video_packets(packetizer.packetize(&next).unwrap())
        .await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !a.take_video_keyframe_request().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("receiver requests H.264 recovery over authenticated QUIC");
    let recovered = encoder.encode(&frame, true).unwrap();
    a.send_video_packets(packetizer.packetize(&recovered).unwrap())
        .await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while b.list_remote_video_peers().await[0].frames_decoded < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("video recovers after a lost reference frame");
    a.leave_room().await.unwrap();
    b.leave_room().await.unwrap();
    assert!(!a.audio_telemetry().running && !b.audio_telemetry().running);
    for ip in [aa.ip, ba.ip] {
        for port in [19443, 19444] {
            let _socket = tokio::net::UdpSocket::bind(SocketAddr::from((ip, port)))
                .await
                .unwrap();
        }
    }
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
    let normal = pump(&a, &b, 18, 0.2).await;
    assert!((last_mean(&normal) - 0.2).abs() < 0.035, "{normal:?}");
    assert!(bob.telemetry().peers["alice"].jitter.received >= 8);
    assert_eq!(bob.telemetry().peers["alice"].decode_errors, 0);

    bob.controls().set_peer_volume("alice", 0);
    let zero = pump(&a, &b, 9, 0.2).await;
    assert_eq!(last_mean(&zero), 0.0);
    bob.controls().set_peer_volume("alice", 200);
    let doubled = pump(&a, &b, 10, 0.2).await;
    assert!((last_mean(&doubled) - 0.4).abs() < 0.04, "{doubled:?}");
    alice.controls().set_input_gain(50);
    let gained = pump(&a, &b, 12, 0.2).await;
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
    assert!(
        last_mean(&pump(&a, &b, 12, 0.2).await) > 0.1,
        "talkspurt resumes"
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
async fn engine_extension_syncs_existing_audio_api_and_leaves_cleanly() {
    let alice_adapter = UdpAdapter::new("alice");
    let bob_adapter = UdpAdapter::new("bob");
    let alice = crate::LanVoxEngine::new(alice_adapter.clone(), crate::EngineConfig::default());
    let bob = crate::LanVoxEngine::new(bob_adapter.clone(), crate::EngineConfig::default());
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
    assert!((last_mean(&pump(&a, &b, 18, 0.2).await) - 0.2).abs() < 0.04);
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
        let (levels, ()) = tokio::join!(pump(&a_channels, &b_channels, 10, 0.2), async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut tick = tokio::time::interval(Duration::from_millis(5));
                while b.remote_video_preview("alice").as_ref() != Some(&frame) {
                    tick.tick().await;
                }
            })
            .await
            .expect("QUIC video fragments decode the exact RGBA frame and timestamp");
        });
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
