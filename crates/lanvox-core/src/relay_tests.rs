//! End-to-end Docker relay validation uses real UDP and inner pinned QUIC.
use super::*;
use lanvox_audio::{dsp::rms, AudioFrame};
use lanvox_net::adapters::DockerDirectAdapter;
use lanvox_server::relay::{RelayProvisionSnapshot, RelayV2Server};
use lanvox_video::{
    FrameCapturer, LanVoxScreenCodec, SyntheticCapturer, VideoEncoder, VideoPacketizer,
};

async fn observe(stage: &str, mut predicate: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !predicate().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("relay integration stage {stage} exceeded local budget"));
}

async fn relay_roundtrip(address: &str) {
    let mut ticket = RoomTicket::generate(NetworkMode::Docker, "real relay engines");
    let provisions = Arc::new(RwLock::new(
        RelayProvisionSnapshot::from_tickets([(&ticket, 4)]).unwrap(),
    ));
    let mut relay = RelayV2Server::bind(address.parse().unwrap(), provisions)
        .await
        .unwrap();
    ticket.sfu_addr = Some(relay.local_addr().to_string());
    let adapter_a = Arc::new(DockerDirectAdapter::new());
    let adapter_b = Arc::new(DockerDirectAdapter::new());
    let alice = Arc::new(LanVoxEngine::new(
        adapter_a.clone(),
        EngineConfig::default(),
    ));
    let bob = Arc::new(LanVoxEngine::new(
        adapter_b.clone(),
        EngineConfig::default(),
    ));
    let task_alice = alice.clone();
    let task_bob = bob.clone();
    // Async predicates borrow media state across awaits. Keep this observation
    // task local while engine and relay workers still use the threaded runtime.
    let local = tokio::task::LocalSet::new();
    let flow_adapter = adapter_a.clone();
    let mut flow = local.spawn_local(async move {
        let alice = task_alice;
        let bob = task_bob;
        let uri = ticket.to_uri().unwrap();
        let a = alice
            .join_room_uri(&uri, "Alice relay".into())
            .await
            .unwrap();
        let b = bob.join_room_uri(&uri, "Bob relay".into()).await.unwrap();
        let selected = Some(SelectedMediaPath {
            topology: SelectedMediaTopology::Mesh,
            carrier: MediaCarrier::DockerRelayV2,
        });
        for snapshot in [&a, &b] {
            assert_eq!(snapshot.selected_media_path, selected);
            assert_eq!(
                snapshot.room_state.active_topology,
                MediaTopology::MeshDirect
            );
            assert_eq!(
                snapshot.topology.topology,
                MediaTopology::MeshDirect,
                "packet-relay endpoint is not a codec-SFU capability"
            );
        }
        let aid = a.local_endpoint.unwrap().peer_id;
        let bid = b.local_endpoint.unwrap().peer_id;
        assert_ne!(aid, bid, "same room clients have independent identities");
        for engine in [&alice, &bob] {
            engine.update_audio_state(false, false, NoiseSuppressionMode::Off);
            engine.set_audio_dsp_options(false, false);
            engine.start_room_presence().await.unwrap();
        }
        observe("member presence", async || {
            let a = alice.snapshot();
            let b = bob.snapshot();
            a.member_sync_status.get(&bid) == Some(&MemberSyncStatus::Fresh)
                && b.member_sync_status.get(&aid) == Some(&MemberSyncStatus::Fresh)
        })
        .await;
        assert_eq!(
            alice.snapshot().room_state.members[&bid].display_name,
            "Bob relay"
        );
        for engine in [&alice, &bob] {
            engine
                .start_room_voice(VoiceSessionConfig {
                    audio: AudioPipelineConfig {
                        noise_suppression: NoiseSuppressionMode::Off,
                        agc_enabled: false,
                        dtx_enabled: false,
                        ..Default::default()
                    },
                    local_port: 19443,
                    devices: None,
                })
                .await
                .unwrap();
        }
        observe("inner QUIC connections", async || {
            let a = alice.voice_audio_channels().await;
            let b = bob.voice_audio_channels().await;
            a.is_some()
                && b.is_some()
                && alice
                    .session
                    .lock()
                    .await
                    .as_ref()
                    .unwrap()
                    .voice
                    .as_ref()
                    .unwrap()
                    .connected_peers()
                    .contains(&bid)
                && bob
                    .session
                    .lock()
                    .await
                    .as_ref()
                    .unwrap()
                    .voice
                    .as_ref()
                    .unwrap()
                    .connected_peers()
                    .contains(&aid)
        })
        .await;
        let ac = alice.voice_audio_channels().await.unwrap();
        let bc = bob.voice_audio_channels().await.unwrap();
        let (mut heard_a, mut heard_b) = (false, false);
        for _ in 0..30 {
            ac.push_capture(AudioFrame {
                samples: std::array::from_fn(|n| {
                    (n as f32 * std::f32::consts::TAU * 400.0 / 48_000.0).sin() * 0.2
                }),
            });
            bc.push_capture(AudioFrame {
                samples: std::array::from_fn(|n| {
                    (n as f32 * std::f32::consts::TAU * 400.0 / 48_000.0).sin() * 0.3
                }),
            });
            while let Some(frame) = ac.try_playback() {
                heard_a |= rms(&frame.samples) > 0.05;
            }
            while let Some(frame) = bc.try_playback() {
                heard_b |= rms(&frame.samples) > 0.05;
            }
            if heard_a && heard_b {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            heard_a && heard_b,
            "both inner QUIC audio paths must render real samples"
        );
        alice.update_audio_state(true, true, NoiseSuppressionMode::Off);
        observe("member mute/deafen", async || {
            let b = bob.snapshot();
            b.room_state.members[&aid].is_muted && b.room_state.members[&aid].is_deafened
        })
        .await;
        let metadata = lanvox_proto::StreamMetadata {
            stream_id: 2,
            codec: "lanvox-screen".into(),
            width: 32,
            height: 32,
            fps: 30,
            max_bitrate_kbps: 2000,
            has_game_audio: false,
        };
        for (source, sink, id) in [(&alice, &bob, &aid), (&bob, &alice, &bid)] {
            let lease = source.begin_local_stream().unwrap();
            let mut encoder = LanVoxScreenCodec::new().with_frame_timeline(lease.frame_timeline());
            let frame = SyntheticCapturer::new(32, 32)
                .unwrap()
                .capture_frame()
                .unwrap();
            let key = encoder.encode(&frame, true).unwrap();
            let packets = VideoPacketizer::with_max_payload_bytes(2, 1100)
                .unwrap()
                .packetize(&key)
                .unwrap();
            assert!(source.publish_local_stream(&lease, metadata.clone(), key.frame_id));
            observe("stream metadata", async || {
                sink.snapshot().room_state.members[id]
                    .active_stream
                    .as_ref()
                    == Some(&metadata)
            })
            .await;
            // The sender is best-effort: a contended connection lock or a
            // full QoS queue can admit zero. Retry only zero within the existing
            // stage budget; stop on the sole successful atomic frame admission.
            observe("whole video frame admission", async || {
                assert!(source.is_local_stream_current(&lease));
                let admitted = source
                    .send_video_packets_for_stream(&lease, packets.clone())
                    .await;
                if admitted == 0 {
                    return false;
                }
                assert_eq!(admitted, packets.len(), "one peer admits the whole frame");
                true
            })
            .await;
            observe("decoded frame", async || {
                sink.remote_video_preview(id).await.is_some()
            })
            .await;
            let decoded = sink.remote_video_preview(id).await.unwrap();
            assert_eq!(decoded.rgba, frame.rgba);
            assert!(source.stop_local_stream(&lease));
            observe("stream stopped", async || {
                sink.snapshot().room_state.members[id]
                    .active_stream
                    .is_none()
                    && sink.remote_video_preview(id).await.is_none()
            })
            .await;
            // Exercise receiver policy independently of sender lease rejection.
            source.send_video_packets(packets).await;
            tokio::time::sleep(Duration::from_millis(80)).await;
            assert!(sink.remote_video_preview(id).await.is_none());
        }
        alice.stop_voice_session().await;
        assert_eq!(
            alice.snapshot().selected_media_path,
            selected,
            "stopping media retains the committed room policy"
        );
        alice.leave_room().await.unwrap();
        assert!(alice.snapshot().selected_media_path.is_none());
        observe("peer leave", async || {
            !bob.snapshot().peers.iter().any(|peer| peer.peer_id == aid)
        })
        .await;
        assert!(flow_adapter.local_endpoint().await.is_none());
    });
    let result = local
        .run_until(tokio::time::timeout(Duration::from_secs(15), &mut flow))
        .await;
    if result.is_err() {
        flow.abort();
        let _ = local.run_until(flow).await;
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        alice.leave_room().await.unwrap();
        bob.leave_room().await.unwrap();
        relay.shutdown().await.unwrap();
    })
    .await
    .expect("relay integration cleanup within five seconds");
    assert!(adapter_a.local_endpoint().await.is_none());
    assert!(adapter_b.local_endpoint().await.is_none());
    assert!(alice.snapshot().selected_media_path.is_none());
    assert!(bob.snapshot().selected_media_path.is_none());
    result
        .expect("two engine relay flow within 15 second local budget")
        .expect("relay flow assertions");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn docker_relay_ipv4_real_engines_authenticate_voice_video_and_stream_stop() {
    relay_roundtrip("127.0.0.1:0").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn docker_relay_ipv6_real_engines_authenticate_voice_video_and_stream_stop() {
    relay_roundtrip("[::1]:0").await;
}
