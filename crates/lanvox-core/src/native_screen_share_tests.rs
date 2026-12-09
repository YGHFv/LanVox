//! Reuses actual room/TestAdapter and task-owned native voice; devices=None.
use super::*;
use crate::game_audio::{GameVoiceLifetime, NativeScreenSource};
use lanvox_transport::{MediaSendAuthority, MediaSendFence};
use std::sync::mpsc;

async fn fixture(name: &str) -> (Arc<LanVoxEngine>, RoomTicket) {
    let engine = Arc::new(LanVoxEngine::new(
        Arc::new(TestAdapter::new(NetworkMode::EasyTier, 16)),
        EngineConfig::default(),
    ));
    let ticket = RoomTicket::generate(NetworkMode::EasyTier, name);
    engine.join_room(&ticket).await.unwrap();
    (engine, ticket)
}
async fn start_voice(engine: &LanVoxEngine) {
    let local = lanvox_transport::QuicIdentity::generate().unwrap();
    let remote = lanvox_transport::QuicIdentity::generate().unwrap();
    engine
        .start_voice_session(
            &local,
            vec![TrustedVoicePeer {
                peer_id: "unused-native-screen-task-peer".into(),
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
fn source() -> (MediaSendAuthority, MediaSendFence) {
    let root = MediaSendAuthority::new();
    let video = root.child().unwrap().fence();
    (root, video)
}

#[tokio::test]
async fn actual_media_binding_rejects_foreign_engine_stale_voice_and_same_ticket_rejoin() {
    let (engine, ticket) = fixture("native source").await;
    assert!(engine.try_native_screen_share_binding().is_none());
    start_voice(&engine).await;
    let original = engine.try_native_screen_share_binding().unwrap();
    assert!(original.is_current(&engine));
    assert_eq!(original.context_id().len(), 32);
    assert_eq!(format!("{original:?}"), "NativeScreenShareBinding(<local>)");
    let (foreign, _) = fixture("other engine").await;
    start_voice(&foreign).await;
    let (root, video) = source();
    assert!(foreign
        .begin_local_stream_for_context(&original, root.fence(), video, Arc::new(|| {}))
        .is_none());
    assert!(!original.is_current(&foreign));
    engine.stop_voice_session().await;
    start_voice(&engine).await;
    assert!(!original.is_current(&engine));
    let current = engine.try_native_screen_share_binding().unwrap();
    assert_ne!(original, current);
    let (root, video) = source();
    assert!(engine
        .begin_local_stream_for_context(&original, root.fence(), video, Arc::new(|| {}))
        .is_none());
    engine.leave_room().await.unwrap();
    engine.join_room(&ticket).await.unwrap();
    start_voice(&engine).await;
    assert!(!current.is_current(&engine));
    foreign.leave_room().await.unwrap();
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn original_root_children_and_synchronous_capture_close_follow_real_media_retirement() {
    let (engine, _) = fixture("root source").await;
    start_voice(&engine).await;
    let binding = engine.try_native_screen_share_binding().unwrap();
    let (root, video) = source();
    let retransmit = root.child().unwrap().fence();
    let (_, gate) = lanvox_video::CaptureGate::new();
    let root_fence = root.fence();
    gate.install_observer(Arc::new(move |_| root_fence.retire()))
        .unwrap();
    let close_gate = gate.clone();
    let closed = Arc::new(AtomicUsize::new(0));
    let observed = closed.clone();
    let lease = engine
        .begin_local_stream_for_context(
            &binding,
            root.fence(),
            video.clone(),
            Arc::new(move || {
                close_gate.cancel();
                observed.fetch_add(1, Ordering::AcqRel);
            }),
        )
        .unwrap();
    assert!(engine.is_local_stream_current(&lease));
    // Actual installed control lifetime retirement is synchronous without waiting
    // for status polling or an async core stop/join.
    engine
        .voice_audio_channels()
        .await
        .unwrap()
        .controls()
        .retire_transmit();
    assert!(!root.fence().is_current());
    assert!(!video.is_current() && !retransmit.is_current());
    assert!(gate.terminal_reason().is_some());
    assert!(closed.load(Ordering::Acquire) >= 1);
    assert!(!binding.is_current(&engine));
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn malformed_roots_and_duplicate_source_do_not_replace_existing_lease() {
    let (engine, _) = fixture("malformed root").await;
    start_voice(&engine).await;
    let binding = engine.try_native_screen_share_binding().unwrap();
    let (root, video) = source();
    let (wrong, wrong_child) = source();
    let retired_child = wrong_child.clone();
    assert!(engine
        .begin_local_stream_for_context(&binding, root.fence(), wrong_child, Arc::new(|| {}))
        .is_none());
    assert!(engine
        .begin_local_stream_for_context(&binding, video.clone(), video.clone(), Arc::new(|| {}))
        .is_none());
    assert!(engine
        .begin_local_stream_for_context(&binding, root.fence(), root.fence(), Arc::new(|| {}))
        .is_none());
    wrong.revoke();
    assert!(engine
        .begin_local_stream_for_context(&binding, wrong.fence(), retired_child, Arc::new(|| {}))
        .is_none());
    let lease = engine
        .begin_local_stream_for_context(&binding, root.fence(), video.clone(), Arc::new(|| {}))
        .unwrap();
    let duplicate = root.child().unwrap().fence();
    assert!(engine
        .begin_local_stream_for_context(&binding, root.fence(), duplicate, Arc::new(|| {}))
        .is_none());
    assert!(engine.is_local_stream_current(&lease));
    let (new_root, new_child) = source();
    assert!(engine
        .begin_local_stream_for_context(&binding, new_root.fence(), new_child, Arc::new(|| {}))
        .is_none());
    assert!(engine.is_local_stream_current(&lease));
    // After exact source closure, a fresh root may be explicitly reserved.
    root.revoke();
    assert!(engine.stop_local_stream_fail_closed(&lease));
    let (next_root, next_child) = source();
    let next = engine
        .begin_local_stream_for_context(
            &binding,
            next_root.fence(),
            next_child.clone(),
            Arc::new(|| {}),
        )
        .unwrap();
    assert!(!engine.stop_local_stream_fail_closed(&lease));
    assert!(next_child.is_current());
    assert!(engine.is_local_stream_current(&next));
    engine.leave_room().await.unwrap();
}

#[tokio::test]
async fn reservation_rechecks_actual_media_under_same_state_lock_after_waiting() {
    let (engine, _) = fixture("atomic reservation").await;
    start_voice(&engine).await;
    let binding = engine.try_native_screen_share_binding().unwrap();
    let lifetime = engine.state.read().unwrap().game_voice.clone().unwrap();
    let (root, video) = source();
    let (attempting, attempted) = mpsc::sync_channel(1);
    let original_generation = {
        let state = engine.state.write().unwrap();
        let original_generation = state.local_stream_generation;
        let task_engine = engine.clone();
        let reserver = std::thread::spawn(move || {
            attempting.send(()).unwrap();
            task_engine.begin_local_stream_for_context(
                &binding,
                root.fence(),
                video,
                Arc::new(|| {}),
            )
        });
        attempted.recv_timeout(Duration::from_secs(2)).unwrap();
        // Models synchronous native media retirement independent of the state lock.
        lifetime.retire();
        drop(state);
        assert!(reserver.join().unwrap().is_none());
        original_generation
    };
    assert_eq!(
        engine.state.read().unwrap().local_stream_generation,
        original_generation
    );
    engine.leave_room().await.unwrap();
}

#[test]
fn lifetime_attach_and_retire_share_atomic_registration_and_hold_no_slot_across_hook() {
    let lifetime = GameVoiceLifetime::new(Arc::new(AtomicBool::new(true)));
    let root = MediaSendAuthority::new();
    let callback_lifetime = Arc::downgrade(&lifetime);
    let callback_root = root.fence();
    let done = Arc::new(AtomicBool::new(false));
    let observed = done.clone();
    let source = Arc::new(NativeScreenSource::new(
        root.fence(),
        Arc::new(move || {
            assert!(!callback_root.is_current());
            let callback_lifetime = callback_lifetime.upgrade().unwrap();
            assert!(!callback_lifetime.is_current());
            // Reenter registration: failclosed, and no lifetime-slot mutex held.
            let other = MediaSendAuthority::new();
            assert!(!callback_lifetime.attach_native_screen_source(Arc::new(
                NativeScreenSource::new(other.fence(), Arc::new(|| {}))
            )));
            observed.store(true, Ordering::Release);
        }),
    ));
    assert!(lifetime.attach_native_screen_source(source));
    lifetime.retire();
    assert!(done.load(Ordering::Acquire));
    let fresh = MediaSendAuthority::new();
    assert!(
        !lifetime.attach_native_screen_source(Arc::new(NativeScreenSource::new(
            fresh.fence(),
            Arc::new(|| {})
        )))
    );
}

#[test]
fn concurrent_retirement_never_returns_before_its_own_synchronous_hook_finishes() {
    let lifetime = GameVoiceLifetime::new(Arc::new(AtomicBool::new(true)));
    let root = MediaSendAuthority::new();
    let (at_hook, entered) = mpsc::channel();
    let release = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let from_hook = release.clone();
    assert!(
        lifetime.attach_native_screen_source(Arc::new(NativeScreenSource::new(
            root.fence(),
            Arc::new(move || {
                at_hook.send(()).unwrap();
                let (lock, wake) = &*from_hook;
                let (released, _) = wake
                    .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(2), |released| {
                        !*released
                    })
                    .unwrap();
                assert!(*released, "test must release both retirement callbacks");
            })
        )))
    );
    let (done, completed) = mpsc::channel();
    let mut workers = Vec::new();
    for _ in 0..2 {
        let lifetime = lifetime.clone();
        let done = done.clone();
        workers.push(std::thread::spawn(move || {
            lifetime.retire();
            done.send(()).unwrap();
        }));
    }
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    entered.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(!root.fence().is_current());
    assert!(completed.try_recv().is_err());
    *release.0.lock().unwrap() = true;
    release.1.notify_all();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(completed.try_iter().count(), 2);
}

#[test]
fn panic_in_narrow_hook_cannot_escape_or_preserve_root_authority() {
    let lifetime = GameVoiceLifetime::new(Arc::new(AtomicBool::new(true)));
    let root = MediaSendAuthority::new();
    let child = root.child().unwrap().fence();
    assert!(
        lifetime.attach_native_screen_source(Arc::new(NativeScreenSource::new(
            root.fence(),
            Arc::new(|| panic!("synthetic hook failure"))
        )))
    );
    lifetime.retire();
    assert!(!root.fence().is_current() && !child.is_current());
    assert!(!lifetime.is_current());
}

#[tokio::test]
async fn busy_getter_is_unavailable_and_binding_current_waits_without_minting_successor() {
    let (engine, _) = fixture("read context").await;
    start_voice(&engine).await;
    let binding = engine.try_native_screen_share_binding().unwrap();
    let token = binding.context_id().to_owned();
    {
        let state = engine.state.write().unwrap();
        assert!(engine.try_native_screen_share_binding().is_none());
        assert_eq!(binding.context_id(), token);
        drop(state);
    }
    assert!(binding.is_current(&engine));
    assert_eq!(binding.context_id(), token);
    let state = engine.state.write().unwrap();
    let checking_engine = engine.clone();
    let checking_binding = binding.clone();
    let (started, starting) = mpsc::sync_channel(1);
    let check = std::thread::spawn(move || {
        started.send(()).unwrap();
        checking_binding.is_current(&checking_engine)
    });
    starting.recv_timeout(Duration::from_secs(2)).unwrap();
    drop(state);
    assert!(check.join().unwrap());
    engine.leave_room().await.unwrap();
}
