use super::*;

use async_trait::async_trait;
use lanvox_audio::{dsp::rms, AudioFrame, NoiseSuppressionMode, FRAME_SAMPLES};
use lanvox_net::{
    adapters::StdUdpDatagramSocket, LocalEndpoint, NetError, PeerTopologyEvent, TunnelPrivilegeMode,
};
use lanvox_proto::{NetworkMode, RoomTicket};
use std::sync::atomic::AtomicUsize;
use tokio::sync::broadcast;

struct UdpAdapter {
    id: String,
    events: broadcast::Sender<PeerTopologyEvent>,
    binds: AtomicUsize,
    disconnects: AtomicUsize,
}

impl UdpAdapter {
    fn new(id: &str) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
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
            virtual_addr: "127.0.0.1:0".parse().unwrap(),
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
            StdUdpDatagramSocket::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?,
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
    levels[levels.len() - 3..].iter().sum::<f32>() / 3.0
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
