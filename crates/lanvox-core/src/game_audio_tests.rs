//! Mounted inside voice_session::tests to exercise the real pinned QUIC helpers.
use super::*;
use crate::game_audio::RemoteGameAudioPolicies;
use lanvox_proto::{GameAudioPayloadRef, MemberStreamState, StreamMetadata};

fn game_metadata(enabled: bool) -> StreamMetadata {
    StreamMetadata {
        stream_id: 2,
        codec: "lanvox-screen".into(),
        width: 320,
        height: 180,
        fps: 30,
        max_bitrate_kbps: 2000,
        has_game_audio: enabled,
    }
}

fn declaration(generation: u64) -> MemberStreamState {
    MemberStreamState {
        metadata: game_metadata(true),
        stream_generation: generation,
        first_frame_id: 0,
    }
}

#[test]
fn authenticated_game_policy_retires_exact_sources_and_requires_current_connection() {
    let mut policies = RemoteGameAudioPolicies::default();
    let old_connection = Arc::new(AtomicBool::new(false));
    let next_connection = Arc::new(AtomicBool::new(false));
    let packet = GameAudioPayloadRef {
        member_session_id: [1; 16],
        share_generation: 7,
        opus: &[1],
    };
    // A declaration alone, or an unnegotiated/legacy connection, cannot admit.
    policies.apply("a", [1; 16], Some(&declaration(7)));
    assert!(policies.admit("a", &packet, &old_connection).is_none());
    policies.negotiate("a", &old_connection, false);
    assert!(policies.admit("a", &packet, &old_connection).is_none());
    policies.negotiate("a", &old_connection, true);
    let old = policies.admit("a", &packet, &old_connection).unwrap();
    assert!(old.same_source(&policies.admit("a", &packet, &old_connection).unwrap()));
    assert!(policies.admit("a", &packet, &next_connection).is_none());
    let forged_session = GameAudioPayloadRef {
        member_session_id: [9; 16],
        ..packet
    };
    let forged_generation = GameAudioPayloadRef {
        share_generation: 8,
        ..packet
    };
    assert!(policies
        .admit("a", &forged_session, &old_connection)
        .is_none());
    assert!(policies
        .admit("a", &forged_generation, &old_connection)
        .is_none());

    policies.negotiate("a", &next_connection, true);
    assert!(!old.is_current());
    assert!(policies.admit("a", &packet, &old_connection).is_none());
    let next = policies.admit("a", &packet, &next_connection).unwrap();
    assert!(!old.same_source(&next));
    // A delayed old connection's Hello/cleanup must not retire its successor.
    old_connection.store(true, Ordering::Release);
    policies.negotiate("a", &old_connection, false);
    assert!(next.is_current());
    assert!(policies.admit("a", &packet, &next_connection).is_some());
    policies.apply("a", [1; 16], None);
    assert!(!next.is_current());
    policies.apply("a", [1; 16], Some(&declaration(7)));
    assert!(policies.admit("a", &packet, &next_connection).is_none());
    policies.apply("a", [1; 16], Some(&declaration(8)));
    let renewed = policies
        .admit("a", &forged_generation, &next_connection)
        .unwrap();
    next_connection.store(true, Ordering::Release);
    assert!(!renewed.is_current());
    assert!(policies
        .admit("a", &forged_generation, &next_connection)
        .is_none());
}

#[test]
fn authenticated_game_policy_never_reintroduces_a_retired_member_session() {
    let mut policies = RemoteGameAudioPolicies::default();
    let connection = Arc::new(AtomicBool::new(false));
    policies.negotiate("a", &connection, true);
    policies.apply("a", [1; 16], Some(&declaration(9)));
    let packet = |session, generation| GameAudioPayloadRef {
        member_session_id: session,
        share_generation: generation,
        opus: &[1],
    };
    let first = policies
        .admit("a", &packet([1; 16], 9), &connection)
        .unwrap();
    policies.apply("a", [2; 16], Some(&declaration(1)));
    assert!(!first.is_current());
    let second = policies
        .admit("a", &packet([2; 16], 1), &connection)
        .unwrap();
    policies.apply("a", [1; 16], Some(&declaration(10)));
    assert!(policies
        .admit("a", &packet([1; 16], 10), &connection)
        .is_none());
    // Rejecting the replay may fail closed for the current source; it must
    // never make the previous identity current again.
    assert!(!first.is_current());
    policies.apply("a", [2; 16], Some(&declaration(2)));
    let current = policies
        .admit("a", &packet([2; 16], 2), &connection)
        .unwrap();
    assert!(!second.same_source(&current));
    drop(policies);
    assert!(!current.is_current());
}

#[test]
fn authenticated_game_policy_records_sessions_without_streams_before_replay() {
    let mut policies = RemoteGameAudioPolicies::default();
    let connection = Arc::new(AtomicBool::new(false));
    policies.negotiate("a", &connection, true);
    policies.apply("a", [1; 16], Some(&declaration(1)));
    let packet = |session, generation| GameAudioPayloadRef {
        member_session_id: session,
        share_generation: generation,
        opus: &[1],
    };
    let old = policies
        .admit("a", &packet([1; 16], 1), &connection)
        .unwrap();
    policies.apply("a", [2; 16], None);
    assert!(!old.is_current());
    policies.apply("a", [1; 16], Some(&declaration(2)));
    assert!(policies
        .admit("a", &packet([1; 16], 2), &connection)
        .is_none());
    policies.apply("a", [2; 16], Some(&declaration(1)));
    assert!(policies
        .admit("a", &packet([2; 16], 1), &connection)
        .is_some());
}

#[test]
fn authenticated_game_policy_history_exhaustion_stays_closed_and_peer_capacity_preserves_existing()
{
    let mut policies = RemoteGameAudioPolicies::default();
    let connection = Arc::new(AtomicBool::new(false));
    policies.negotiate("history", &connection, true);
    let packet = |session, generation| GameAudioPayloadRef {
        member_session_id: [session; 16],
        share_generation: generation,
        opus: &[1],
    };
    let mut previous: Option<lanvox_audio::GameAudioReceiveSource> = None;
    for session in 0..=64_u8 {
        policies.apply("history", [session; 16], Some(&declaration(1)));
        if let Some(source) = previous.take() {
            assert!(!source.is_current());
        }
        previous = Some(
            policies
                .admit("history", &packet(session, 1), &connection)
                .unwrap(),
        );
    }
    policies.apply("history", [65; 16], Some(&declaration(1)));
    assert!(!previous.unwrap().is_current());
    assert!(policies
        .admit("history", &packet(65, 1), &connection)
        .is_none());
    policies.apply("history", [64; 16], Some(&declaration(2)));
    assert!(policies
        .admit("history", &packet(64, 2), &connection)
        .is_none());
    policies.negotiate("history", &connection, true);
    policies.apply("history", [66; 16], Some(&declaration(1)));
    assert!(policies
        .admit("history", &packet(66, 1), &connection)
        .is_none());

    let mut bounded = RemoteGameAudioPolicies::default();
    for index in 0..64 {
        let peer = format!("peer-{index}");
        bounded.negotiate(&peer, &connection, true);
        bounded.apply(&peer, [1; 16], Some(&declaration(1)));
        assert!(bounded.admit(&peer, &packet(1, 1), &connection).is_some());
    }
    // Exercise both entry paths for an extra authenticated peer. Neither may
    // evict an existing policy or allocate an unbounded new source.
    bounded.apply("overflow", [1; 16], Some(&declaration(1)));
    bounded.negotiate("overflow", &connection, true);
    assert!(bounded
        .admit("overflow", &packet(1, 1), &connection)
        .is_none());
    bounded.negotiate("overflow-first-hello", &connection, true);
    bounded.apply("overflow-first-hello", [1; 16], Some(&declaration(1)));
    assert!(bounded
        .admit("overflow-first-hello", &packet(1, 1), &connection)
        .is_none());
    assert!(bounded
        .admit("peer-0", &packet(1, 1), &connection)
        .is_some());
    assert!(bounded
        .admit("peer-63", &packet(1, 1), &connection)
        .is_some());
}

#[cfg(feature = "opus-game-audio")]
mod native_ready {
    use super::*;
    use lanvox_audio::{
        AuthorizedGameAudio, GameAudioOpusCodec, GameAudioSourceGate, StereoAudioFrame,
    };
    use lanvox_transport::{MediaSendAuthority, MediaSendFence};

    async fn engine_with_room(name: &str) -> (Arc<crate::LanVoxEngine>, RoomTicket) {
        let engine = Arc::new(crate::LanVoxEngine::new(
            UdpAdapter::new(name),
            crate::EngineConfig::default(),
        ));
        let ticket = RoomTicket::generate(NetworkMode::EasyTier, "game authority");
        engine.join_room(&ticket).await.unwrap();
        (engine, ticket)
    }

    async fn start_actual_voice(engine: &crate::LanVoxEngine) -> String {
        engine
            .start_voice_session(
                &QuicIdentity::generate().unwrap(),
                vec![trusted(
                    "unused-task-peer",
                    &QuicIdentity::generate().unwrap(),
                )],
                config(),
            )
            .await
            .unwrap();
        assert!(engine.game_audio_available());
        engine.game_audio_client_context().1.unwrap()
    }

    fn game_source(root: &MediaSendAuthority) -> (GameAudioSourceGate, MediaSendFence) {
        let fence = root.child().unwrap().fence();
        let gate = GameAudioSourceGate::new();
        let revoked = fence.clone();
        gate.install_observer(Arc::new(move || revoked.retire()))
            .unwrap();
        (gate, fence)
    }

    fn first_pcm(gate: &GameAudioSourceGate) -> AuthorizedGameAudio {
        let frame = StereoAudioFrame {
            samples: std::array::from_fn(|n| {
                let t = n as f32 / 48_000.0;
                [
                    0.2 * (std::f32::consts::TAU * 800.0 * t).sin(),
                    0.2 * (std::f32::consts::TAU * 1200.0 * t).sin(),
                ]
            }),
        };
        GameAudioOpusCodec::new(128)
            .unwrap()
            .encode(&gate.stamp().unwrap().frame(frame, 0).unwrap())
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn actual_game_commit_lease_retirement_binds_original_engine_and_exact_successor() {
        fn publication(engine: &crate::LanVoxEngine) -> (lanvox_proto::LocalMemberState, u64) {
            let state = engine.state.read().unwrap();
            let value = state.local_member_tx.as_ref().unwrap().borrow().clone();
            value
        }

        let (engine, _) = engine_with_room("retirement-game-owner").await;
        let voice = start_actual_voice(&engine).await;
        let root = MediaSendAuthority::new();
        let video = root.child().unwrap().fence();
        let original = engine.begin_local_stream_guarded(video.clone()).unwrap();
        let mut encoder = lanvox_video::h264::H264ScreenEncoder::new(&Default::default()).unwrap();
        let frame = SyntheticCapturer::new(320, 180)
            .unwrap()
            .capture_frame()
            .unwrap();
        let old_idr = encoder.encode(&frame, true).unwrap();
        assert!(old_idr.keyframe);
        assert!(engine.publish_local_stream(&original, game_metadata(false), old_idr.frame_id));
        let (gate, game) = game_source(&root);
        let preparation = engine
            .prepare_game_audio(&original, gate.clone(), game.clone(), &voice)
            .unwrap();
        let first = first_pcm(&gate);
        let idr = encoder.encode(&frame, true).unwrap();
        assert!(idr.keyframe && idr.frame_id > old_idr.frame_id);
        let next_video = root.child().unwrap().fence();
        let (next, game_lease) = engine
            .replace_stream_with_game_audio_ready(
                &preparation,
                Some(next_video.clone()),
                gate.clone(),
                game.clone(),
                game_metadata(true),
                idr.frame_id,
                &first,
            )
            .unwrap();
        assert!(!video.is_current());
        assert!(engine.is_local_stream_current(&next) && game_lease.is_current());
        assert!(next_video.is_current() && game.is_current() && gate.is_current());

        // The old share's actual absence fact cannot confirm this committed
        // successor, even though both came from the same original engine.
        let before = publication(&engine);
        let old_fact = engine.stop_local_stream_with_retirement(&original).unwrap();
        assert!(old_fact.confirms(&engine, &original));
        assert!(!old_fact.confirms(&engine, &next));
        assert_eq!(publication(&engine), before);
        assert!(engine.is_local_stream_current(&next) && game_lease.is_current());
        assert!(next_video.is_current() && game.is_current() && gate.is_current());

        // A real second engine must reject before retiring even the foreign
        // caller's exact game/video fences. Its own current share also survives.
        let (foreign, _) = engine_with_room("retirement-game-foreign").await;
        let foreign_root = MediaSendAuthority::new();
        let foreign_video = foreign_root.child().unwrap().fence();
        let foreign_share = foreign
            .begin_local_stream_guarded(foreign_video.clone())
            .unwrap();
        let foreign_before = publication(&foreign);
        assert!(matches!(
            foreign.stop_local_stream_with_retirement(&next),
            Err(crate::LocalStreamRetirementError::ForeignLease)
        ));
        assert_eq!(publication(&engine), before);
        assert_eq!(publication(&foreign), foreign_before);
        assert!(engine.is_local_stream_current(&next) && game_lease.is_current());
        assert!(next_video.is_current() && game.is_current() && gate.is_current());
        assert!(foreign_video.is_current() && foreign.is_local_stream_current(&foreign_share));

        // This exercises the second production factory's actual owner field.
        // Exact original stop clears its real game-enabled local publication.
        let fact = engine.stop_local_stream_with_retirement(&next).unwrap();
        assert!(fact.confirms(&engine, &next));
        assert!(fact.confirms(&engine, &next.clone()));
        assert!(!fact.confirms(&engine, &original));
        assert!(!fact.confirms(&foreign, &next));
        assert!(!fact.confirms(&foreign, &foreign_share));
        assert!(!engine.is_local_stream_current(&next));
        assert!(!next_video.is_current() && !game.is_current() && !gate.is_current());
        assert!(!game_lease.is_current());
        assert!(engine
            .snapshot()
            .room_state
            .members
            .values()
            .all(|member| member.active_stream.is_none()));
        assert!(!engine.stop_local_stream_fail_closed(&next));
        assert!(engine
            .stop_local_stream_with_retirement(&next)
            .unwrap()
            .confirms(&engine, &next));
        assert!(foreign_video.is_current() && foreign.is_local_stream_current(&foreign_share));
        engine.leave_room().await.unwrap();
        foreign.leave_room().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_first_pcm_and_fresh_h264_idr_commit_metadata_and_exact_share_together() {
        let (engine, _) = engine_with_room("game-owner").await;
        let root = MediaSendAuthority::new();
        let video = root.child().unwrap().fence();
        let share = engine.begin_local_stream_guarded(video.clone()).unwrap();
        assert!(!engine.publish_local_stream(&share, game_metadata(true), 0));
        let (gate, game) = game_source(&root);
        assert!(engine
            .prepare_game_audio(&share, gate.clone(), game.clone(), "no-voice")
            .is_none());
        let voice = start_actual_voice(&engine).await;
        assert!(engine
            .prepare_game_audio(&share, gate.clone(), game.clone(), &voice)
            .is_none());

        let mut encoder = lanvox_video::h264::H264ScreenEncoder::new(&Default::default()).unwrap();
        let frame = SyntheticCapturer::new(320, 180)
            .unwrap()
            .capture_frame()
            .unwrap();
        let old_idr = encoder.encode(&frame, true).unwrap();
        assert!(old_idr.keyframe);
        assert!(engine.publish_local_stream(&share, game_metadata(false), old_idr.frame_id));
        assert!(engine
            .prepare_game_audio(&share, gate.clone(), game.clone(), "wrong-voice")
            .is_none());
        assert!(engine
            .prepare_game_audio(
                &share,
                GameAudioSourceGate::new(),
                root.child().unwrap().fence(),
                &voice
            )
            .is_none());
        assert!(engine
            .prepare_game_audio(&share, gate.clone(), video.clone(), &voice)
            .is_none());
        let other_root = MediaSendAuthority::new();
        assert!(engine
            .prepare_game_audio(
                &share,
                gate.clone(),
                other_root.child().unwrap().fence(),
                &voice
            )
            .is_none());
        let preparation = engine
            .prepare_game_audio(&share, gate.clone(), game.clone(), &voice)
            .unwrap();
        assert!(engine.game_audio_preparation_is_current(&preparation));
        let first = first_pcm(&gate);
        let idr = encoder.encode(&frame, true).unwrap();
        assert!(idr.keyframe && idr.frame_id > old_idr.frame_id);
        let fresh_video = root.child().unwrap().fence();
        let (next, lease) = engine
            .replace_stream_with_game_audio_ready(
                &preparation,
                Some(fresh_video.clone()),
                gate.clone(),
                game.clone(),
                game_metadata(true),
                idr.frame_id,
                &first,
            )
            .unwrap();
        assert!(!engine.is_local_stream_current(&share));
        assert!(!video.is_current());
        assert!(engine.is_local_stream_current(&next) && lease.is_current());
        assert!(lease.share_generation() > share.stream_generation);
        {
            let state = engine.state.read().unwrap();
            let active = state
                .local_member_tx
                .as_ref()
                .unwrap()
                .borrow()
                .0
                .active_stream
                .clone()
                .unwrap();
            assert_eq!(active.metadata, game_metadata(true));
            assert_eq!(active.stream_generation, lease.share_generation());
            assert_eq!(active.first_frame_id, idr.frame_id);
        }
        engine.update_audio_state(true, true, NoiseSuppressionMode::Off);
        assert!(
            lease.is_current(),
            "voice mute/deafen do not revoke game sending"
        );
        engine.stop_voice_session().await;
        assert!(!lease.is_current() && !gate.is_current() && !game.is_current());
        assert_eq!(engine.send_game_audio_for_stream(&lease, &first).await, 0);
        engine.leave_room().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closed_preparation_slot_can_retry_but_old_voice_share_and_room_cannot_follow() {
        let (engine, ticket) = engine_with_room("game-retry").await;
        let voice = start_actual_voice(&engine).await;
        let root = MediaSendAuthority::new();
        let share = engine
            .begin_local_stream_guarded(root.child().unwrap().fence())
            .unwrap();
        assert!(engine.publish_local_stream(&share, game_metadata(false), 0));
        let (gate, game) = game_source(&root);
        let stale = engine
            .prepare_game_audio(&share, gate.clone(), game.clone(), &voice)
            .unwrap();
        gate.close();
        assert!(!engine.game_audio_preparation_is_current(&stale));
        let (retry_gate, retry_fence) = game_source(&root);
        let retry = engine
            .prepare_game_audio(&share, retry_gate.clone(), retry_fence.clone(), &voice)
            .unwrap();
        assert!(engine.game_audio_preparation_is_current(&retry));
        let retry_first = first_pcm(&retry_gate);
        engine.stop_voice_session().await;
        let successor_voice = start_actual_voice(&engine).await;
        assert_ne!(voice, successor_voice);
        assert!(!engine.game_audio_preparation_is_current(&retry));
        assert!(engine
            .replace_stream_with_game_audio_ready(
                &retry,
                Some(root.child().unwrap().fence()),
                retry_gate.clone(),
                retry_fence,
                game_metadata(true),
                1,
                &retry_first
            )
            .is_none());

        let (next_gate, next_game) = game_source(&root);
        let pending = engine
            .prepare_game_audio(&share, next_gate.clone(), next_game, &successor_voice)
            .unwrap();
        let replacement = engine
            .replace_local_stream_guarded(&share, root.child().unwrap().fence())
            .unwrap();
        assert!(!next_gate.is_current() && !engine.game_audio_preparation_is_current(&pending));
        assert!(engine.publish_local_stream(&replacement, game_metadata(false), 1));
        engine.leave_room().await.unwrap();
        engine.join_room(&ticket).await.unwrap();
        assert!(
            engine
                .begin_local_stream_guarded(root.child().unwrap().fence())
                .is_none(),
            "a source cannot rebind even after rejoining the same ticket"
        );
        assert!(!engine.game_audio_preparation_is_current(&stale));
        assert!(!engine.game_audio_preparation_is_current(&pending));
        engine.leave_room().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn actual_voice_retirement_before_observer_completion_rejects_a_commit() {
        let (engine, _) = engine_with_room("game-retirement").await;
        let voice = start_actual_voice(&engine).await;
        let root = MediaSendAuthority::new();
        let share = engine
            .begin_local_stream_guarded(root.child().unwrap().fence())
            .unwrap();
        assert!(engine.publish_local_stream(&share, game_metadata(false), 0));
        let gate = GameAudioSourceGate::new();
        let game = root.child().unwrap().fence();
        let callback_fence = game.clone();
        let (entered_tx, entered) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release) = std::sync::mpsc::sync_channel(1);
        let release = Mutex::new(release);
        gate.install_observer(Arc::new(move || {
            callback_fence.retire();
            entered_tx.send(()).unwrap();
            release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        }))
        .unwrap();
        let preparation = engine
            .prepare_game_audio(&share, gate.clone(), game.clone(), &voice)
            .unwrap();
        let first = first_pcm(&gate);
        let lifetime = engine
            .state
            .read()
            .unwrap()
            .game_voice
            .as_ref()
            .unwrap()
            .clone();
        let retiring = std::thread::spawn(move || lifetime.retire());
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!gate.is_current() && !game.is_current());
        assert!(!engine.game_audio_preparation_is_current(&preparation));
        let fresh_video = root.child().unwrap().fence();
        let attempted_video = fresh_video.clone();
        let commit_engine = engine.clone();
        let committing = std::thread::spawn(move || {
            commit_engine.replace_stream_with_game_audio_ready(
                &preparation,
                Some(fresh_video),
                gate,
                game,
                game_metadata(true),
                1,
                &first,
            )
        });
        // This fence becomes closed in the failed transaction's cleanup, before
        // it waits for the already-running source observer. Thus the barrier
        // proves the actual failed-commit path ran while retirement was paused.
        tokio::time::timeout(Duration::from_secs(3), async {
            while attempted_video.is_current() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            engine
                .state
                .read()
                .unwrap()
                .local_member_tx
                .as_ref()
                .unwrap()
                .borrow()
                .0
                .active_stream
                .as_ref()
                .unwrap()
                .metadata,
            game_metadata(false)
        );
        release_tx.send(()).unwrap();
        retiring.join().unwrap();
        assert!(committing.join().unwrap().is_none());
        engine.leave_room().await.unwrap();
    }

    fn spectral_energy(frame: &StereoAudioFrame, channel: usize, hz: f32) -> f32 {
        let (sin, cos) =
            frame
                .samples
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(sin, cos), (n, pair)| {
                    let angle = std::f32::consts::TAU * hz * n as f32 / 48_000.0;
                    (
                        sin + pair[channel] * angle.sin(),
                        cos + pair[channel] * angle.cos(),
                    )
                });
        sin * sin + cos * cos
    }

    fn stereo_tones(left: f32, right: f32) -> StereoAudioFrame {
        StereoAudioFrame {
            samples: std::array::from_fn(|n| {
                let t = n as f32 / 48_000.0;
                [
                    0.2 * (std::f32::consts::TAU * left * t).sin(),
                    0.2 * (std::f32::consts::TAU * right * t).sin(),
                ]
            }),
        }
    }

    fn stereo_and_voice_present(frame: &StereoAudioFrame, left: f32, right: f32) -> bool {
        spectral_energy(frame, 0, left) > 100.0
            && spectral_energy(frame, 1, right) > 100.0
            && spectral_energy(frame, 0, left) > spectral_energy(frame, 1, left) * 8.0
            && spectral_energy(frame, 1, right) > spectral_energy(frame, 0, right) * 8.0
            && spectral_energy(frame, 0, 400.0) > 100.0
            && spectral_energy(frame, 1, 400.0) > 100.0
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pinned_real_quic_roundtrips_independent_stereo_game_tracks_alongside_voice() {
        tokio::time::timeout(Duration::from_secs(12), async {
            let aid = QuicIdentity::generate().unwrap();
            let bid = QuicIdentity::generate().unwrap();
            let (abridge, _atx, _arx) = member_bridge([3; 16], None);
            let (bbridge, _btx, _brx) = member_bridge([4; 16], None);
            // The room owner supplies authenticated session/share policy; the
            // real QUIC Hello supplies capability/current-connection authority.
            abridge.remote_game_audio.lock().unwrap().apply("b", [2; 16], Some(&declaration(1)));
            bbridge.remote_game_audio.lock().unwrap().apply("a", [1; 16], Some(&declaration(1)));
            let mut a = start_member_voice("a", &aid, trusted("b", &bid), abridge).await;
            let mut b = start_member_voice("b", &bid, trusted("a", &aid), bbridge.clone()).await;
            a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
            wait_connected(&a, &b).await;
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let ready = a.connections.lock().unwrap().get("b").is_some_and(|p| p.game_audio.load(Ordering::Acquire))
                        && b.connections.lock().unwrap().get("a").is_some_and(|p| p.game_audio.load(Ordering::Acquire));
                    if ready { break; }
                    tokio::task::yield_now().await;
                }
            }).await.unwrap();
            let ac = a.channels();
            let bc = b.channels();
            ac.controls().select_game_audio_peer(Some("b".into()));
            bc.controls().select_game_audio_peer(Some("a".into()));
            let aroot = MediaSendAuthority::new();
            let broot = MediaSendAuthority::new();
            let afence = aroot.child().unwrap().fence();
            let bfence = broot.child().unwrap().fence();
            let agate = GameAudioSourceGate::new();
            let bgate = GameAudioSourceGate::new();
            let mut ae = GameAudioOpusCodec::new(128).unwrap();
            let mut be = GameAudioOpusCodec::new(128).unwrap();
            let mut good_a = 0;
            let mut good_b = 0;
            let mut admitted_a = 0;
            let mut admitted_b = 0;
            let progress = tokio::time::timeout(Duration::from_secs(5), async {
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut index = 0u32;
                while good_a < 3 || good_b < 3 {
                    tick.tick().await;
                    let ap = ae.encode(&agate.stamp().unwrap().frame(stereo_tones(800.0, 1200.0), index.wrapping_mul(960)).unwrap()).unwrap();
                    let bp = be.encode(&bgate.stamp().unwrap().frame(stereo_tones(1600.0, 2000.0), index.wrapping_mul(960)).unwrap()).unwrap();
                    let wire = |frame: &AuthorizedGameAudio, session| GameAudioPayloadRef {
                        member_session_id: session, share_generation: 1, opus: &frame.frame().payload,
                    }.encode(frame.frame().frame_id, frame.frame().timestamp).unwrap();
                    let (header, payload) = wire(&ap, [1; 16]);
                    assert!(payload.len() <= 1024 && header.stream_id == 3);
                    admitted_a += a.send_game_audio_fenced(header, payload, &afence);
                    let (header, payload) = wire(&bp, [2; 16]);
                    admitted_b += b.send_game_audio_fenced(header, payload, &bfence);
                    ac.push_capture(voice_waveform(0.12));
                    bc.push_capture(voice_waveform(0.12));
                    while let Some(frame) = ac.try_render() {
                        good_a += usize::from(stereo_and_voice_present(&frame, 1600.0, 2000.0));
                    }
                    while let Some(frame) = bc.try_render() {
                        good_b += usize::from(stereo_and_voice_present(&frame, 800.0, 1200.0));
                    }
                    index = index.wrapping_add(1);
                }
            }).await;
            assert!(progress.is_ok(), "both independent L/R tones and centered voice must render, good={good_a}/{good_b}, admitted={admitted_a}/{admitted_b}, stats={:?}/{:?}, voice={:?}/{:?}", ac.game_audio_peer_stats(), bc.game_audio_peer_stats(), a.telemetry(), b.telemetry());
            for channels in [&ac, &bc] {
                let stats = channels.game_audio_peer_stats();
                assert_eq!(stats.len(), 1);
                assert!(stats[0].received_packets >= 3 && stats[0].decoded_frames >= 3 && stats[0].rendered_frames >= 3);
            }
            assert!(a.telemetry().peers["b"].jitter.received >= 3);
            assert!(b.telemetry().peers["a"].jitter.received >= 3);
            let peer = b.connections.lock().unwrap().get("a").unwrap().finished.clone();
            let scope = GameAudioPayloadRef { member_session_id: [1; 16], share_generation: 1, opus: &[1] };
            let old = bbridge.remote_game_audio.lock().unwrap().admit("a", &scope, &peer).unwrap();
            bbridge.remote_game_audio.lock().unwrap().apply("a", [1; 16], None);
            assert!(!old.is_current());
            assert!(bbridge.remote_game_audio.lock().unwrap().admit("a", &scope, &peer).is_none());
            a.stop().await;
            b.stop().await;
        }).await.expect("bounded real QUIC stereo game/voice regression");
    }
}

#[cfg(feature = "opus-game-audio")]
mod quic_boundaries {
    use super::*;
    use lanvox_audio::{
        AuthorizedGameAudio, GameAudioOpusCodec, GameAudioSourceGate, StereoAudioFrame,
    };
    use lanvox_transport::{MediaSendAuthority, MediaSendFence};

    fn tones(left: f32, right: f32) -> StereoAudioFrame {
        StereoAudioFrame {
            samples: std::array::from_fn(|n| {
                let t = n as f32 / 48_000.0;
                [
                    0.2 * (std::f32::consts::TAU * left * t).sin(),
                    0.2 * (std::f32::consts::TAU * right * t).sin(),
                ]
            }),
        }
    }
    fn energy(frame: &StereoAudioFrame, channel: usize, hz: f32) -> f32 {
        let (s, c) = frame
            .samples
            .iter()
            .enumerate()
            .fold((0.0, 0.0), |(s, c), (n, pair)| {
                let p = std::f32::consts::TAU * hz * n as f32 / 48_000.0;
                (s + pair[channel] * p.sin(), c + pair[channel] * p.cos())
            });
        s * s + c * c
    }
    fn audible(frame: &StereoAudioFrame, left: f32, right: f32) -> bool {
        energy(frame, 0, left) > 100.0
            && energy(frame, 1, right) > 100.0
            && energy(frame, 0, left) > energy(frame, 1, left) * 8.0
            && energy(frame, 1, right) > energy(frame, 0, right) * 8.0
    }
    struct Source {
        gate: GameAudioSourceGate,
        codec: GameAudioOpusCodec,
        root: MediaSendAuthority,
        fence: MediaSendFence,
        index: u32,
    }
    impl Source {
        fn new() -> Self {
            let root = MediaSendAuthority::new();
            let fence = root.child().unwrap().fence();
            Self {
                gate: GameAudioSourceGate::new(),
                codec: GameAudioOpusCodec::new(128).unwrap(),
                root,
                fence,
                index: 0,
            }
        }
        fn frame(&mut self, left: f32, right: f32) -> AuthorizedGameAudio {
            let frame = self
                .codec
                .encode(
                    &self
                        .gate
                        .stamp()
                        .unwrap()
                        .frame(tones(left, right), self.index.wrapping_mul(960))
                        .unwrap(),
                )
                .unwrap();
            self.index = self.index.wrapping_add(1);
            frame
        }
        fn send(
            &mut self,
            voice: &VoiceSession,
            session: [u8; 16],
            generation: u64,
            left: f32,
            right: f32,
        ) -> usize {
            let packet = self.frame(left, right);
            let (header, body) = wire(&packet, session, generation);
            voice.send_game_audio_fenced(header, body, &self.fence)
        }
    }
    fn wire(
        frame: &AuthorizedGameAudio,
        session: [u8; 16],
        generation: u64,
    ) -> (MediaPacketHeader, Vec<u8>) {
        GameAudioPayloadRef {
            member_session_id: session,
            share_generation: generation,
            opus: &frame.frame().payload,
        }
        .encode(frame.frame().frame_id, frame.frame().timestamp)
        .unwrap()
    }
    fn hello(member: bool, game: bool) -> SignalingMessage {
        SignalingMessage::Hello {
            peer_id: "b".into(),
            display_name: String::new(),
            protocol_version: 1,
            member_state_v2: member,
            opus_voice_v1: false,
            opus_voice_fec_v1: false,
            game_audio_stereo_v1: game,
        }
    }
    async fn game_ready(a: &VoiceSession, peer: &str) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if a.connections
                    .lock()
                    .unwrap()
                    .get(peer)
                    .is_some_and(|p| p.game_audio.load(Ordering::Acquire))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actual authenticated game Hello");
    }
    async fn render_progress(
        source: &mut Source,
        sender: &VoiceSession,
        receiver: &VoiceSession,
        session: [u8; 16],
        generation: u64,
        left: f32,
        right: f32,
    ) {
        let sink = receiver.channels();
        let before = sink
            .game_audio_peer_stats()
            .iter()
            .map(|p| p.received_packets)
            .sum::<u64>();
        let mut good = 0;
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                sender.channels().push_capture(voice_waveform(0.12));
                source.send(sender, session, generation, left, right);
                while let Some(frame) = sink.try_render() {
                    good += usize::from(audible(&frame, left, right));
                }
                if good >= 3
                    && sink
                        .game_audio_peer_stats()
                        .iter()
                        .map(|p| p.received_packets)
                        .sum::<u64>()
                        .saturating_sub(before)
                        >= 3
                {
                    break;
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "actual stereo PCM did not progress: good={good}, stats={:?}",
                sink.game_audio_peer_stats()
            )
        });
    }
    async fn pair() -> (VoiceSession, VoiceSession, MemberSyncBridge) {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let (ab, _at, _ar) = member_bridge([31; 16], None);
        let (bb, _bt, _br) = member_bridge([32; 16], None);
        ab.remote_game_audio
            .lock()
            .unwrap()
            .apply("b", [2; 16], Some(&declaration(1)));
        bb.remote_game_audio
            .lock()
            .unwrap()
            .apply("a", [1; 16], Some(&declaration(1)));
        let a = start_member_voice("a", &aid, trusted("b", &bid), ab).await;
        let b = start_member_voice("b", &bid, trusted("a", &aid), bb.clone()).await;
        a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
        wait_connected(&a, &b).await;
        game_ready(&a, "b").await;
        game_ready(&b, "a").await;
        a.channels()
            .controls()
            .select_game_audio_peer(Some("b".into()));
        b.channels()
            .controls()
            .select_game_audio_peer(Some("a".into()));
        (a, b, bb)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_legacy_and_late_hello_never_relabel_early_game_and_conflicts_close() {
        tokio::time::timeout(Duration::from_secs(15), async {
            let aid = QuicIdentity::generate().unwrap();
            let bid = QuicIdentity::generate().unwrap();
            let (bridge, _tx, _rx) = member_bridge([4; 16], None);
            bridge
                .remote_game_audio
                .lock()
                .unwrap()
                .apply("b", [2; 16], Some(&declaration(1)));
            let mut a = start_member_voice("a", &aid, trusted("b", &bid), bridge).await;
            let (endpoint, raw) = raw_voice_peer(&a, &aid, &bid).await;
            a.channels()
                .controls()
                .select_game_audio_peer(Some("b".into()));
            let mut source = Source::new();
            // Before Hello, inject real Opus with high IDs and distinct tones.
            // If it were saved and relabeled after authorization, it would
            // poison the low-ID fresh source's jitter floor or leak old tones.
            for id in 9000..9006 {
                let packet = source.frame(2400.0, 2800.0);
                let (mut header, body) = wire(&packet, [2; 16], 1);
                header.frame_id = id;
                header.packet_seq = id as u16;
                raw.enqueue_media(header, Bytes::from(body)).unwrap();
            }
            // Drain sender admission, then place an independent voice marker
            // after those datagrams on the same loopback QUIC connection.
            // Actual voice receipt proves the media reader ran before Hello;
            // a control-stream response alone would not establish that order.
            tokio::time::timeout(Duration::from_secs(3), async {
                while raw.media_send_observation().unwrap().pending_packets != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let marker = EncodedAudioFrame {
                sequence: 0,
                timestamp: 0,
                codec: CodecKind::ImaAdpcm,
                payload: lanvox_audio::ImaAdpcmCodec::default()
                    .encode(&voice_waveform(0.2))
                    .unwrap(),
            };
            let (header, payload) = voice_wire_frame(&marker);
            raw.enqueue_media(header, payload).unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while a
                    .telemetry()
                    .peers
                    .get("b")
                    .is_none_or(|p| p.jitter.received < 1)
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(a.channels().game_audio_peer_stats().is_empty());
            raw.send_control(hello(true, true)).await.unwrap();
            game_ready(&a, "b").await;
            // This is a fresh capture source, so encoder prediction cannot
            // carry the deliberately injected earlier tones into fresh PCM.
            source = Source::new();
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            let mut good = 0;
            tokio::time::timeout(Duration::from_secs(3), async {
                while good < 3 {
                    tick.tick().await;
                    let packet = source.frame(800.0, 1200.0);
                    let (header, body) = wire(&packet, [2; 16], 1);
                    raw.enqueue_media(header, Bytes::from(body)).unwrap();
                    while let Some(frame) = a.channels().try_render() {
                        assert!(
                            energy(&frame, 0, 2400.0) < 10.0 && energy(&frame, 1, 2800.0) < 10.0,
                            "pre-Hello source cannot play after grant"
                        );
                        good += usize::from(audible(&frame, 800.0, 1200.0));
                    }
                }
            })
            .await
            .unwrap();
            raw.send_control(hello(true, false)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while !a.connected_peers().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            a.disconnect_peer("b");
            let legacy = endpoint.connect(a.local_addr().unwrap()).await.unwrap();
            legacy.recv_control().await.unwrap();
            legacy.send_control(hello(false, false)).await.unwrap();
            wait_codec(&a, "b", VoiceCodecNegotiation::Legacy).await;
            let packet = source.frame(800.0, 1200.0);
            let (header, body) = wire(&packet, [1; 16], 1);
            assert_eq!(a.send_game_audio_fenced(header, body, &source.fence), 0);
            capture_voice_ticks(&a.channels(), 5).await;
            let voice = next_voice_codec(&legacy, CodecKind::ImaAdpcm).await;
            let pcm = lanvox_audio::ImaAdpcmCodec::default()
                .decode(&voice.payload)
                .unwrap();
            assert!(rms(&pcm.samples) > 0.1);
            // Drain every already received datagram; the sender rejected the
            // only game attempt, and legacy voice truly crossed the wire.
            while let Ok(Ok((header, _))) =
                tokio::time::timeout(Duration::from_millis(30), legacy.recv_media()).await
            {
                assert_ne!(header.packet_type, MediaPacketType::GameAudio);
            }
            legacy.send_control(hello(false, true)).await.unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while !a.connected_peers().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            a.stop().await;
            endpoint.close();
        })
        .await
        .expect("bounded old-peer and late-Hello game regression");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_quic_policy_rotation_discards_queued_pcm_and_old_cleanup_preserves_new_source() {
        let (mut a, mut b, bridge) = pair().await;
        let mut old = Source::new();
        render_progress(&mut old, &a, &b, [1; 16], 1, 800.0, 1200.0).await;
        let channels = b.channels();
        let finished = b
            .connections
            .lock()
            .unwrap()
            .get("a")
            .unwrap()
            .finished
            .clone();
        let scope = GameAudioPayloadRef {
            member_session_id: [1; 16],
            share_generation: 1,
            opus: &[1],
        };
        let old_token = bridge
            .remote_game_audio
            .lock()
            .unwrap()
            .admit("a", &scope, &finished)
            .unwrap();
        let before = channels.game_audio_peer_stats()[0].decoded_frames;
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            while channels.game_audio_peer_stats()[0].decoded_frames <= before {
                tick.tick().await;
                old.send(&a, [1; 16], 1, 800.0, 1200.0);
            }
        })
        .await
        .unwrap(); // leave real decoded old PCM queued, unconsumed
        bridge
            .remote_game_audio
            .lock()
            .unwrap()
            .apply("a", [1; 16], Some(&declaration(2)));
        assert!(!old_token.is_current());
        while let Some(frame) = channels.try_render() {
            assert!(energy(&frame, 0, 800.0) < 1.0 && energy(&frame, 1, 1200.0) < 1.0);
        }
        let mut next = Source::new();
        render_progress(&mut next, &a, &b, [1; 16], 2, 1600.0, 2000.0).await;
        let new_scope = GameAudioPayloadRef {
            share_generation: 2,
            ..scope
        };
        let new_token = bridge
            .remote_game_audio
            .lock()
            .unwrap()
            .admit("a", &new_scope, &finished)
            .unwrap();
        channels.remove_game_remote_from("a", &old_token);
        assert!(new_token.is_current());
        let old_packet = old.frame(800.0, 1200.0);
        assert!(!channels.push_game_remote_from(
            "a",
            old_packet.frame().clone(),
            Instant::now(),
            &old_token
        ));
        render_progress(&mut next, &a, &b, [1; 16], 2, 1600.0, 2000.0).await;
        bridge
            .remote_game_audio
            .lock()
            .unwrap()
            .apply("a", [1; 16], None);
        assert!(!new_token.is_current());
        assert!(bridge
            .remote_game_audio
            .lock()
            .unwrap()
            .admit("a", &new_scope, &finished)
            .is_none());
        a.stop().await;
        b.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_quic_ptt_manual_mute_and_local_deafen_leave_game_uplink_and_remote_pcm_live() {
        let aid = QuicIdentity::generate().unwrap();
        let bid = QuicIdentity::generate().unwrap();
        let (ab, _at, _ar) = member_bridge([41; 16], None);
        let (bb, _bt, _br) = member_bridge([42; 16], None);
        ab.remote_game_audio
            .lock()
            .unwrap()
            .apply("b", [2; 16], Some(&declaration(1)));
        bb.remote_game_audio
            .lock()
            .unwrap()
            .apply("a", [1; 16], Some(&declaration(1)));
        let (gate, mut ptt) = lanvox_audio::AudioTransmitGate::new_closed(Instant::now());
        ptt.begin_continuous().unwrap();
        let controls = AudioControls::new(&config().audio).with_transmit_gate(gate);
        let mut a = VoiceSession::start_with_controls_and_member_sync(
            UdpAdapter::new("a"),
            "a".into(),
            &aid,
            vec![trusted("b", &bid)],
            config(),
            controls,
            Some(ab),
        )
        .await
        .unwrap();
        let mut b = start_member_voice("b", &bid, trusted("a", &aid), bb).await;
        a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
        wait_connected(&a, &b).await;
        game_ready(&a, "b").await;
        game_ready(&b, "a").await;
        a.channels()
            .controls()
            .select_game_audio_peer(Some("b".into()));
        b.channels()
            .controls()
            .select_game_audio_peer(Some("a".into()));
        let mut game = Source::new();
        let mut reverse = Source::new();
        render_progress(&mut game, &a, &b, [1; 16], 1, 800.0, 1200.0).await;
        // Closed actual microphone gate models native PTT release, independent
        // of manual preferences. Game source+transport authority remains live.
        ptt.close();
        // Let any telemetry from an encode that completed just before release
        // settle through real game progress before taking the closed baseline.
        render_progress(&mut game, &a, &b, [1; 16], 1, 800.0, 1200.0).await;
        let encoded = a.telemetry().encoded_frames;
        render_progress(&mut game, &a, &b, [1; 16], 1, 800.0, 1200.0).await;
        assert_eq!(a.telemetry().encoded_frames, encoded);
        a.controls()
            .set_audio_state(true, false, NoiseSuppressionMode::Off);
        ptt.begin_continuous().unwrap();
        render_progress(&mut game, &a, &b, [1; 16], 1, 800.0, 1200.0).await;
        assert_eq!(
            a.telemetry().encoded_frames,
            encoded,
            "manual mute works even with the PTT gate open"
        );
        a.controls()
            .set_audio_state(true, true, NoiseSuppressionMode::Off);
        let ac = a.channels();
        let bc = b.channels();
        let before = bc.game_audio_peer_stats()[0].decoded_frames;
        let mut heard = 0;
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            while heard < 3
                || bc.game_audio_peer_stats()[0]
                    .decoded_frames
                    .saturating_sub(before)
                    < 3
            {
                tick.tick().await;
                game.send(&a, [1; 16], 1, 800.0, 1200.0);
                reverse.send(&b, [2; 16], 1, 1600.0, 2000.0);
                ac.push_capture(voice_waveform(0.2));
                assert!(
                    ac.try_render().is_none(),
                    "deafened final consumer emits no PCM"
                );
                while let Some(frame) = bc.try_render() {
                    heard += usize::from(audible(&frame, 800.0, 1200.0));
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(a.telemetry().encoded_frames, encoded);
        assert!(game.fence.is_current() && game.gate.is_current());
        a.controls()
            .set_audio_state(true, false, NoiseSuppressionMode::Off);
        render_progress(&mut reverse, &b, &a, [2; 16], 1, 1600.0, 2000.0).await;
        a.stop().await;
        b.stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_game_quinn_pressure_cancels_fenced_application_queue_then_voice_and_control_progress(
    ) {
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
        struct Release(Arc<GatedSocket>);
        impl Drop for Release {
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
            let _release = Release(backend.clone());
            let (ab, _at, _ar) = member_bridge([51; 16], None);
            let (bb, _bt, _br) = member_bridge([52; 16], None);
            bb.remote_game_audio
                .lock()
                .unwrap()
                .apply("a", [1; 16], Some(&declaration(1)));
            let mut a = VoiceSession::from_socket_with_controls_and_member_sync(
                backend.clone(),
                "a".into(),
                &aid,
                vec![trusted("b", &bid)],
                config(),
                AudioControls::new(&config().audio),
                Some(ab),
            )
            .unwrap();
            let mut b = start_member_voice("b", &bid, trusted("a", &aid), bb).await;
            a.connect_peer("b", b.local_addr().unwrap()).await.unwrap();
            wait_connected(&a, &b).await;
            game_ready(&a, "b").await;
            b.channels()
                .controls()
                .select_game_audio_peer(Some("a".into()));
            let transport = a
                .connections
                .lock()
                .unwrap()
                .get("b")
                .unwrap()
                .transport
                .clone();
            transport.ping().await.unwrap();
            let mut source = Source::new();
            render_progress(&mut source, &a, &b, [1; 16], 1, 800.0, 1200.0).await;
            a.controls()
                .set_audio_state(true, false, NoiseSuppressionMode::Off);
            tokio::time::timeout(Duration::from_secs(3), async {
                while transport.media_send_observation().unwrap().pending_packets != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("prior voice and game admission drained before pressure batch");
            backend.blocked.store(true, Ordering::Release);
            let packet = source.frame(800.0, 1200.0);
            let (header, body) = wire(&packet, [1; 16], 1);
            let bytes = body.len() + lanvox_proto::MEDIA_HEADER_LEN;
            // Every queued payload is actual valid stereo Opus/stream3. A
            // repeated encoded block is enough to saturate the send buffer;
            // the remote jitter need not render duplicated media.
            transport
                .enqueue_media_batch_fenced(
                    (0..1024)
                        .map(|id| {
                            let mut h = header;
                            h.frame_id = id;
                            h.packet_seq = id as u16;
                            (h, Bytes::copy_from_slice(&body))
                        })
                        .collect(),
                    source.fence.clone(),
                )
                .unwrap();
            backend.entered.notified().await;
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let state = transport.media_send_observation().unwrap();
                    if state.pending_packets > 0
                        && state.pending_packets < 1024
                        && state.quic_datagram_buffer_available < bytes
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("actual Quinn send buffer has a pending game future");
            source.root.revoke();
            tokio::time::timeout(Duration::from_secs(3), async {
                while transport.media_send_observation().unwrap().pending_packets != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("fence cancellation drains game while backend remains blocked");
            assert!(backend.blocked.load(Ordering::Acquire));
            assert!(!transport.retransmit(3, header.packet_seq).unwrap());
            assert_eq!(
                transport
                    .retransmit_nacks(&[(3, 0), (3, 1), (3, 500)])
                    .unwrap(),
                0
            );
            let packet = source.frame(800.0, 1200.0);
            let (header, body) = wire(&packet, [1; 16], 1);
            assert_eq!(a.send_game_audio_fenced(header, body, &source.fence), 0);
            backend.blocked.store(false, Ordering::Release);
            backend.release.notify_one();
            transport
                .send_control(SignalingMessage::RequestKeyFrame { stream_id: 2 })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while !b.take_video_keyframe_request() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("control survives retired game queue");
            // Already Quinn-accepted game may still arrive. Local receiver mute
            // removes it from this independent voice PCM assertion.
            b.channels().controls().set_game_audio_muted("a", true);
            a.controls()
                .set_audio_state(false, false, NoiseSuppressionMode::Off);
            let ac = a.channels();
            let bc = b.channels();
            let mut good = 0;
            tokio::time::timeout(Duration::from_secs(3), async {
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                while good < 3 {
                    tick.tick().await;
                    ac.push_capture(voice_waveform(0.2));
                    while let Some(frame) = bc.try_playback() {
                        good += usize::from((rms(&frame.samples) - 0.2).abs() < 0.035);
                    }
                }
            })
            .await
            .expect("actual voice PCM survives stream3 cancellation");
            a.controls()
                .set_audio_state(true, false, NoiseSuppressionMode::Off);
            tokio::time::timeout(Duration::from_secs(3), async {
                while transport.media_send_observation().unwrap().pending_packets != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("independent voice queue drains after actual PCM progress");
            a.stop().await;
            b.stop().await;
        })
        .await
        .expect("bounded real game send cancellation");
    }
}
