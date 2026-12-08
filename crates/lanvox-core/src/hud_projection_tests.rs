//! Mount as a child of crate::tests, reusing its existing TestAdapter fixture.
//! Actual voice uses task-owned loopback QUIC and devices=None, never CPAL I/O.
use super::*;
use std::sync::mpsc;

use crate::hud_projection::DesktopHudProjection;

async fn hud_engine(name: &str, with_peer: bool) -> (Arc<LanVoxEngine>, RoomTicket) {
    let mut backend = TestAdapter::new(NetworkMode::EasyTier, 16);
    if with_peer {
        backend.connect_peer = Some(peer("hud-remote", 8.0));
    }
    let engine = Arc::new(LanVoxEngine::new(
        Arc::new(backend),
        EngineConfig::default(),
    ));
    assert!(engine.try_desktop_hud_binding().is_none());
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, name);
    engine.join_room(&ticket).await.unwrap();
    (engine, ticket)
}

async fn start_hud_voice(engine: &LanVoxEngine) {
    let local = lanvox_transport::QuicIdentity::generate().unwrap();
    let remote = lanvox_transport::QuicIdentity::generate().unwrap();
    engine
        .start_voice_session(
            &local,
            vec![TrustedVoicePeer {
                peer_id: "unused-hud-task-peer".into(),
                fingerprint: remote.fingerprint(),
            }],
            VoiceSessionConfig {
                local_port: 0,
                devices: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn hud_projection_is_bounded_sanitized_and_has_only_display_fields() {
    let name = format!("小队\n\u{202e}\0{}", "😀".repeat(80));
    let (engine, _) = hud_engine(&name, true).await;
    let binding = engine.try_desktop_hud_binding().unwrap();
    assert_eq!(format!("{binding:?}"), "DesktopHudBinding(<local>)");
    let DesktopHudProjection {
        room_name,
        member_count,
        muted,
        deafened,
        voice_ready,
        ptt_held,
    } = engine.try_desktop_hud_projection(&binding).unwrap();
    assert_eq!(room_name, format!("小队   {}", "😀".repeat(59)));
    assert_eq!(room_name.chars().count(), 64);
    assert_eq!(member_count, 2);
    assert!(!muted && !deafened && !voice_ready && !ptt_held);
    // room_state membership and the ticket are never cloned into the projection.
    {
        let original = engine.state.read().unwrap();
        assert_eq!(original.ticket.as_ref().unwrap().room_name, name);
    }
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn real_same_ticket_rejoin_retires_the_original_hud_binding() {
    let (engine, ticket) = hud_engine("same ticket", false).await;
    let old = engine.try_desktop_hud_binding().unwrap();
    assert!(engine.try_desktop_hud_projection(&old).is_some());
    let generation = engine.room_generation().unwrap();
    engine.leave_room().await.unwrap();
    assert!(engine.try_desktop_hud_binding().is_none());
    assert!(engine.try_desktop_hud_projection(&old).is_none());
    engine.join_room(&ticket).await.unwrap();
    assert_ne!(engine.room_generation().unwrap(), generation);
    let current = engine.try_desktop_hud_binding().unwrap();
    assert_ne!(old, current);
    assert!(engine.try_desktop_hud_projection(&old).is_none());
    assert_eq!(
        engine
            .try_desktop_hud_projection(&current)
            .unwrap()
            .room_name,
        "same ticket"
    );
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn actual_voice_install_stop_restart_and_atomic_retirement_never_rebind_a_hud() {
    let (engine, _) = hud_engine("actual voice", false).await;
    let no_voice = engine.try_desktop_hud_binding().unwrap();
    assert!(
        !engine
            .try_desktop_hud_projection(&no_voice)
            .unwrap()
            .voice_ready
    );
    start_hud_voice(&engine).await;
    assert!(engine.try_desktop_hud_projection(&no_voice).is_none());
    let actual = engine.try_desktop_hud_binding().unwrap();
    assert!(
        engine
            .try_desktop_hud_projection(&actual)
            .unwrap()
            .voice_ready
    );
    // This is the installed voice's real control lifetime, independent of the
    // optional game Opus feature and without starting any game capture source.
    let channels = engine.voice_audio_channels().await.unwrap();
    channels.controls().retire_transmit();
    assert!(engine.state.read().unwrap().game_voice.is_some());
    assert!(engine.try_desktop_hud_projection(&actual).is_none());
    assert!(engine.try_desktop_hud_binding().is_none());
    engine.stop_voice_session().await;
    let stopped = engine.try_desktop_hud_binding().unwrap();
    assert!(
        !engine
            .try_desktop_hud_projection(&stopped)
            .unwrap()
            .voice_ready
    );
    assert!(engine.try_desktop_hud_projection(&actual).is_none());
    start_hud_voice(&engine).await;
    let replacement = engine.try_desktop_hud_binding().unwrap();
    assert_ne!(actual, replacement);
    assert!(engine.try_desktop_hud_projection(&stopped).is_none());
    assert!(engine.try_desktop_hud_projection(&actual).is_none());
    assert!(
        engine
            .try_desktop_hud_projection(&replacement)
            .unwrap()
            .voice_ready
    );
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn no_voice_binding_never_revives_after_a_complete_unobserved_actual_voice_cycle() {
    let (engine, _) = hud_engine("no voice ABA", false).await;
    let original = engine.try_desktop_hud_binding().unwrap();
    assert!(
        !engine
            .try_desktop_hud_projection(&original)
            .unwrap()
            .voice_ready
    );
    // Deliberately do not query the old binding while the real voice is Some.
    // Pointer identity of Option<Arc<_>> alone cannot distinguish None -> None.
    start_hud_voice(&engine).await;
    engine.stop_voice_session().await;
    assert!(engine.state.read().unwrap().game_voice.is_none());
    assert!(engine.try_desktop_hud_projection(&original).is_none());
    let fresh = engine.try_desktop_hud_binding().unwrap();
    assert_ne!(original, fresh);
    assert!(
        !engine
            .try_desktop_hud_projection(&fresh)
            .unwrap()
            .voice_ready
    );
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn hud_queries_use_read_lock_and_return_none_under_real_write_contention() {
    let (engine, _) = hud_engine("contention", false).await;
    let binding = engine.try_desktop_hud_binding().unwrap();
    {
        let _read = engine.state.read().unwrap();
        assert!(engine.try_desktop_hud_binding().is_some());
        assert!(engine.try_desktop_hud_projection(&binding).is_some());
    }
    {
        let write = engine.state.write().unwrap();
        let (sent, received) = mpsc::sync_channel(1);
        let getter = engine.clone();
        let worker = std::thread::spawn(move || {
            sent.send((
                getter.try_desktop_hud_binding().is_none(),
                getter.try_desktop_hud_projection(&binding).is_none(),
            ))
            .unwrap();
        });
        let result = received.recv_timeout(Duration::from_secs(2));
        drop(write); // Permit cleanup even if a future regression blocks the getter.
        worker.join().unwrap();
        assert_eq!(result.unwrap(), (true, true));
    }
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn hud_readout_does_not_refresh_snapshots_or_change_manual_audio_preferences() {
    let (engine, _) = hud_engine("read only", false).await;
    engine.configure_ptt(true, true);
    engine.update_audio_state(true, true, NoiseSuppressionMode::Off);
    let binding = engine.try_desktop_hud_binding().unwrap();
    let (audio_before, logs_before, manual_before) = {
        let state = engine.state.read().unwrap();
        (
            state.audio.clone(),
            state.logs.len(),
            state.ptt.manual_muted,
        )
    };
    let mut events = engine.subscribe_snapshots();
    for _ in 0..4 {
        let projection = engine.try_desktop_hud_projection(&binding).unwrap();
        assert!(projection.muted && projection.deafened);
        assert!(!projection.voice_ready && !projection.ptt_held);
    }
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    {
        let state = engine.state.read().unwrap();
        assert_eq!(state.audio, audio_before);
        assert_eq!(state.logs.len(), logs_before);
        assert_eq!(state.ptt.manual_muted, manual_before);
    }
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn existing_ptt_deadline_closes_hud_held_without_a_projection_refresh() {
    let (engine, _) = hud_engine("ptt", false).await;
    start_hud_voice(&engine).await;
    engine.configure_ptt(true, true);
    let native = engine.global_ptt_binding().unwrap();
    let hold = engine.try_begin_global_hold(&native).unwrap();
    let hud = engine.try_desktop_hud_binding().unwrap();
    // Deterministically invoke the existing terminal expiry reader; no sleep or
    // hold-renew test helper is introduced into the production API.
    {
        let state = engine.state.read().unwrap();
        assert!(state
            .ptt
            .gate
            .capture_stamp_at(Instant::now() + Duration::from_millis(101))
            .is_none());
    }
    let mut events = engine.subscribe_snapshots();
    let projection = engine.try_desktop_hud_projection(&hud).unwrap();
    assert!(projection.voice_ready && projection.muted);
    assert!(!projection.ptt_held);
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    assert!(!engine.renew_global_hold(&native, &hold));
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn hud_bindings_cannot_cross_engine_even_with_matching_test_room_generation() {
    let (one, ticket) = hud_engine("owner", false).await;
    let backend = Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16));
    let two = LanVoxEngine::new(backend, EngineConfig::default());
    two.join_room(&ticket).await.unwrap();
    // Test-only collision fixture after both real joins. No public constructor
    // or grant hook is added for users to construct a binding identity.
    two.state.write().unwrap().room_generation = one.state.read().unwrap().room_generation;
    let bound_to_one = one.try_desktop_hud_binding().unwrap();
    let bound_to_two = two.try_desktop_hud_binding().unwrap();
    assert_ne!(bound_to_one, bound_to_two);
    assert!(two.try_desktop_hud_projection(&bound_to_one).is_none());
    assert!(one.try_desktop_hud_projection(&bound_to_two).is_none());
    one.leave_room().await.unwrap();
    two.leave_room().await.unwrap();
}

#[tokio::test]
async fn poisoned_state_is_not_recovered_by_hud_observation() {
    let (engine, _) = hud_engine("poison", false).await;
    let binding = engine.try_desktop_hud_binding().unwrap();
    // Stop tasks before poisoning: the assertion concerns the HUD getters, not
    // the existing room event loop's independent poison behavior.
    engine.leave_room().await.unwrap();
    let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = engine.state.write().unwrap();
        panic!("injected HUD state transaction panic");
    }));
    assert!(poisoned.is_err());
    assert!(engine.try_desktop_hud_binding().is_none());
    assert!(engine.try_desktop_hud_projection(&binding).is_none());
    assert!(engine.state.is_poisoned());
}
