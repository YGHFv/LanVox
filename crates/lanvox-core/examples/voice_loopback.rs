//! Public-API runtime demo: two pinned QUIC voice sessions on real loopback UDP.
//! Run with `cargo run -p lanvox-core --example voice_loopback`.
//! No microphone/speaker is opened; `--devices` only enumerates CPAL devices.

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use lanvox_audio::{
    dsp::rms, list_audio_devices, AudioDeviceSelection, AudioFrame, AudioPipelineConfig,
    DeviceAudioStream, NoiseSuppressionMode, FRAME_SAMPLES,
};
use lanvox_core::{TrustedVoicePeer, VoicePeerAnnouncement, VoiceSession, VoiceSessionConfig};
use lanvox_net::adapters::StdUdpDatagramSocket;
use lanvox_proto::{
    media::MEDIA_PROTO_VERSION, MediaFlags, MediaPacketHeader, MediaPacketType, NetworkMode,
    RoomTicket, SignalingMessage,
};
use lanvox_transport::{QuicIdentity, QuicMediaEndpoint};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn trusted(
    ticket: &RoomTicket,
    peer_id: &str,
    identity: &QuicIdentity,
) -> Result<TrustedVoicePeer> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    Ok(
        VoicePeerAnnouncement::sign(ticket, peer_id, identity.fingerprint(), now)
            .verify(ticket, now, 30_000)?,
    )
}

fn config() -> VoiceSessionConfig {
    VoiceSessionConfig {
        audio: AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            // Baseline phases measure manual gain; DSP is exercised separately.
            agc_enabled: false,
            dtx_enabled: false,
            ..Default::default()
        },
        local_port: 0,
        devices: None,
    }
}

async fn observe(
    label: &str,
    source: &VoiceSession,
    sink: &VoiceSession,
    ticks: usize,
    amplitude: f32,
) {
    let input = source.channels();
    let output = sink.channels();
    // Do not include playback queued before this phase in the observation.
    while output.try_playback().is_some() {}
    let start = Instant::now();
    let mut first_audible = None;
    let mut levels = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    for _ in 0..ticks {
        tick.tick().await;
        input.push_capture(AudioFrame {
            samples: [amplitude; FRAME_SAMPLES],
        });
        while let Some(frame) = output.try_playback() {
            let level = rms(&frame.samples);
            if level > 0.01 && first_audible.is_none() {
                first_audible = Some(start.elapsed().as_millis());
            }
            levels.push(level);
        }
    }
    let tail = &levels[levels.len().saturating_sub(6)..];
    let rendered = if tail.is_empty() {
        "none".to_owned()
    } else {
        format!("{:.4}", tail.iter().sum::<f32>() / tail.len() as f32)
    };
    let telemetry = sink.telemetry();
    let received: u64 = telemetry
        .peers
        .values()
        .map(|peer| peer.jitter.received)
        .sum();
    let lost: u64 = telemetry.peers.values().map(|peer| peer.jitter.lost).sum();
    let depth: Vec<_> = telemetry
        .peers
        .values()
        .map(|peer| peer.jitter.target_depth_ms)
        .collect();
    let late: u64 = telemetry.peers.values().map(|peer| peer.jitter.late).sum();
    let source_telemetry = source.telemetry();
    println!("{label}: blocks={} tail_rms={rendered} first_audible_ms={first_audible:?} tx={} rx={received} lost={lost} late={late} target_ms={depth:?} mic_dbfs={:.1} agc_db={:.2} dtx_suppressed={}",
        levels.len(), source_telemetry.encoded_frames, source_telemetry.microphone.dbfs,
        source_telemetry.agc_gain_db, source_telemetry.dtx_suppressed_frames);
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    if std::env::args().skip(1).any(|arg| arg == "--devices") {
        for device in list_audio_devices() {
            println!("{device:?}");
        }
        return Ok(());
    }
    let alice_id = QuicIdentity::generate()?;
    let bob_id = QuicIdentity::generate()?;
    let probe_id = QuicIdentity::generate()?;
    // Only room-PSK-authenticated announcements provision certificate pins.
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, "loopback demo");
    let announcement = VoicePeerAnnouncement::sign(&ticket, "bob", bob_id.fingerprint(), 100_000);
    let mut forged = announcement.clone();
    forged.fingerprint[0] ^= 1;
    println!(
        "auth: valid={} tampered_rejected={} expired_rejected={}",
        announcement.verify(&ticket, 100_000, 30_000).is_ok(),
        forged.verify(&ticket, 100_000, 30_000).is_err(),
        announcement.verify(&ticket, 130_001, 30_000).is_err()
    );
    for cycle in 1..=2 {
        let mut alice = VoiceSession::from_socket(
            Arc::new(StdUdpDatagramSocket::bind("127.0.0.1:0".parse()?).await?),
            "alice".into(),
            &alice_id,
            vec![trusted(&ticket, "bob", &bob_id)?],
            config(),
        )?;
        let mut bob = VoiceSession::from_socket(
            Arc::new(StdUdpDatagramSocket::bind("127.0.0.1:0".parse()?).await?),
            "bob".into(),
            &bob_id,
            vec![
                trusted(&ticket, "alice", &alice_id)?,
                trusted(&ticket, "probe", &probe_id)?,
            ],
            config(),
        )?;
        let alice_addr = alice.local_addr()?;
        let bob_addr = bob.local_addr()?;
        println!("cycle={cycle} alice={alice_addr} bob={bob_addr} codec=IMA-ADPCM payload=485B hardware=off");
        if let Err(error) = alice.connect_peer("unknown", bob_addr).await {
            println!("unknown-peer: {error}");
        }
        alice.connect_peer("bob", bob_addr).await?;
        if cycle == 1 {
            // This fails during selection, before any physical stream is opened.
            let invalid_device = AudioDeviceSelection {
                input_device_id: Some("missing-device".into()),
                output_device_id: None,
            };
            match DeviceAudioStream::start(alice.channels(), invalid_device) {
                Ok(mut stream) => {
                    stream.stop();
                    println!("missing-device: unexpectedly opened");
                }
                Err(error) => println!("missing-device: {error}"),
            }
        }
        observe("forward", &alice, &bob, 30, 0.2).await;
        if cycle == 1 {
            bob.controls().set_peer_volume("alice", 50);
            observe("peer-volume-50", &alice, &bob, 12, 0.2).await;
            alice.controls().set_input_gain(200);
            observe("input-gain-200", &alice, &bob, 12, 0.2).await;
            bob.controls()
                .set_audio_state(false, true, NoiseSuppressionMode::Off);
            observe("deafen", &alice, &bob, 10, 0.2).await;
            bob.controls()
                .set_audio_state(false, false, NoiseSuppressionMode::Off);
            observe("undeafen", &alice, &bob, 10, 0.2).await;
            alice
                .controls()
                .set_audio_state(true, false, NoiseSuppressionMode::Off);
            observe("short-mute", &alice, &bob, 3, 0.2).await;
            alice
                .controls()
                .set_audio_state(false, false, NoiseSuppressionMode::Off);
            observe("short-resume", &alice, &bob, 14, 0.2).await;
            alice
                .controls()
                .set_audio_state(true, false, NoiseSuppressionMode::Off);
            observe("long-mute", &alice, &bob, 18, 0.2).await;
            alice
                .controls()
                .set_audio_state(false, false, NoiseSuppressionMode::Off);
            observe("resume", &alice, &bob, 16, 0.2).await;
            observe("reverse", &bob, &alice, 16, 0.15).await;

            alice.controls().set_input_gain(100);
            bob.controls().set_peer_volume("alice", 100);
            alice.controls().set_dsp_options(true, true);
            observe("quiet-agc", &alice, &bob, 200, 0.02).await;
            observe("short-dtx", &alice, &bob, 12, 0.0).await;
            observe("short-dtx-resume", &alice, &bob, 20, 0.02).await;
            observe("long-dtx", &alice, &bob, 100, 0.0).await;
            observe("long-dtx-resume", &alice, &bob, 100, 0.02).await;
            alice.controls().set_dsp_options(false, false);
            observe("dtx-disabled-silence", &alice, &bob, 20, 0.0).await;

            // Exercise packet rejection over the real wire, not a parser import.
            let probe = QuicMediaEndpoint::bind_udp(
                "127.0.0.1:0".parse()?,
                &probe_id,
                vec![bob_id.fingerprint()],
            )
            .await?;
            let wire = probe.connect(bob_addr).await?;
            let rtt = wire.ping().await?;
            let header = MediaPacketHeader {
                version: MEDIA_PROTO_VERSION,
                packet_type: MediaPacketType::Voice,
                flags: MediaFlags::new(MediaFlags::END_OF_FRAME),
                stream_id: 1,
                packet_seq: 0,
                frame_id: 0,
                timestamp: 0,
                frag_index: 0,
                frag_count: 1,
                payload_len: 1,
            };
            wire.enqueue_media(header, Bytes::from_static(&[255]))?;
            wire.enqueue_media(
                MediaPacketHeader {
                    packet_seq: 1,
                    payload_len: 2,
                    ..header
                },
                Bytes::from_static(&[1, 0]),
            )?;
            wire.enqueue_media(
                MediaPacketHeader {
                    packet_seq: 2,
                    frag_count: 2,
                    ..header
                },
                Bytes::from_static(&[1]),
            )?;
            observe("after-malformed-wire", &alice, &bob, 12, 0.2).await;
            println!(
                "malformed-wire: rtt_ms={:.2} probe_audio_peer={} peers={:?}",
                rtt.as_secs_f64() * 1000.0,
                bob.telemetry().peers.contains_key("probe"),
                bob.connected_peers()
            );
            wire.send_control(SignalingMessage::Hello {
                peer_id: "alice".into(),
                display_name: "spoof".into(),
                protocol_version: 1,
                member_state_v2: false,
                opus_voice_v1: false,
                opus_voice_fec_v1: false,
                game_audio_stereo_v1: false,
            })
            .await?;
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut tick = tokio::time::interval(Duration::from_millis(10));
                while bob.connected_peers().iter().any(|peer| peer == "probe") {
                    tick.tick().await;
                }
            })
            .await?;
            println!(
                "spoofed-Hello: disconnected; remaining={:?}",
                bob.connected_peers()
            );
            wire.close();
            probe.close();
            probe.wait_idle().await;
        }
        alice.stop().await;
        bob.stop().await;
        println!(
            "stopped: running=({}, {}) peers=({}, {})",
            alice.telemetry().running,
            bob.telemetry().running,
            alice.connected_peers().len(),
            bob.connected_peers().len()
        );
        if let Err(error) = alice.connect_peer("bob", bob_addr).await {
            println!("connect-after-stop: {error}");
        }
        match StdUdpDatagramSocket::bind(alice_addr).await {
            Ok(_) => println!("rebind-after-stop: released {alice_addr}"),
            Err(error) => println!("rebind-after-stop: {error}"),
        }
    }
    Ok(())
}
