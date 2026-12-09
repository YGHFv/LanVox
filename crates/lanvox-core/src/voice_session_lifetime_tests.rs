//! Task-owned QUIC and pure lifetime tests; config devices=None throughout.
use super::*;
use crate::game_audio::{GameVoiceLifetime, NativeScreenSource};
use lanvox_transport::MediaSendAuthority;

fn registered_source(lifetime: &GameVoiceLifetime) -> (MediaSendAuthority, Arc<Notify>) {
    let root = MediaSendAuthority::new();
    let completed = Arc::new(Notify::new());
    let notification = completed.clone();
    assert!(
        lifetime.attach_native_screen_source(Arc::new(NativeScreenSource::new(
            root.fence(),
            Arc::new(move || notification.notify_one()),
        )))
    );
    (root, completed)
}

#[tokio::test(flavor = "current_thread")]
async fn abort_before_first_poll_drops_original_guard_without_retiring_successor() {
    let lifetime = GameVoiceLifetime::new(Arc::new(AtomicBool::new(true)));
    let (root, _) = registered_source(&lifetime);
    let successor = GameVoiceLifetime::new(Arc::new(AtomicBool::new(true)));
    let (successor_root, _) = registered_source(&successor);
    let polls = Arc::new(AtomicUsize::new(0));
    let seen = polls.clone();
    // No .await/yield between spawn and abort on this single runtime thread.
    // Construction outside the future is essential for unpolled cancellation.
    let guard = SessionWorkerLifetime(lifetime.clone());
    let task = tokio::spawn(async move {
        let _guard = guard;
        seen.fetch_add(1, Ordering::AcqRel);
        std::future::pending::<()>().await;
    });
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(polls.load(Ordering::Acquire), 0);
    assert!(!lifetime.is_current() && !root.fence().is_current());
    assert!(successor.is_current() && successor_root.fence().is_current());
}

#[tokio::test]
async fn natural_endpoint_close_retires_actual_source_and_old_stop_cannot_close_successor() {
    let local = QuicIdentity::generate().unwrap();
    let remote = QuicIdentity::generate().unwrap();
    let mut old = VoiceSession::start(
        UdpAdapter::new("old-task-endpoint"),
        "old-task-endpoint".into(),
        &local,
        vec![trusted("unused-peer", &remote)],
        config(),
    )
    .await
    .unwrap();
    let mut successor = VoiceSession::start(
        UdpAdapter::new("next-task-endpoint"),
        "next-task-endpoint".into(),
        &local,
        vec![trusted("unused-peer", &remote)],
        config(),
    )
    .await
    .unwrap();
    let root = MediaSendAuthority::new();
    let retired = Arc::new(Notify::new());
    let child = root.child().unwrap().fence();
    let (successor_root, _) = registered_source(&successor.game_lifetime);
    let (_, gate) = lanvox_video::CaptureGate::new();
    let original_gate = gate.clone();
    // Use the same exact registered source hook shape as main's narrow bridge.
    let root_fence = root.fence();
    gate.install_observer(Arc::new(move |_| root_fence.retire()))
        .unwrap();
    let closed = retired.clone();
    assert!(old
        .game_lifetime
        .attach_native_screen_source(Arc::new(NativeScreenSource::new(
            root.fence(),
            Arc::new(move || {
                original_gate.cancel();
                closed.notify_one();
            }),
        ))));
    // The actual endpoint/acceptor termination is the production guard under test.
    old.endpoint.as_ref().unwrap().close_io();
    tokio::time::timeout(Duration::from_secs(3), retired.notified())
        .await
        .expect("actual endpoint accept loop exit must synchronously retire original root");
    assert!(gate.terminal_reason().is_some());
    assert!(!old.game_lifetime.is_current());
    assert!(!root.fence().is_current() && !child.is_current());
    assert!(
        !old.stopped.load(Ordering::Acquire),
        "natural worker exit, not explicit close"
    );
    assert!(successor.game_lifetime.is_current() && successor_root.fence().is_current());
    old.stop().await;
    assert!(successor.game_lifetime.is_current() && successor_root.fence().is_current());
    successor.stop().await;
}

#[tokio::test]
async fn normal_peer_connector_and_peer_receiver_exit_do_not_retire_session_lifetime() {
    let ai = QuicIdentity::generate().unwrap();
    let bi = QuicIdentity::generate().unwrap();
    let mut a = VoiceSession::start(
        UdpAdapter::new("a-peer-scope"),
        "a-peer-scope".into(),
        &ai,
        vec![trusted("b-peer-scope", &bi)],
        config(),
    )
    .await
    .unwrap();
    let mut b = VoiceSession::start(
        UdpAdapter::new("b-peer-scope"),
        "b-peer-scope".into(),
        &bi,
        vec![trusted("a-peer-scope", &ai)],
        config(),
    )
    .await
    .unwrap();
    let (root, _) = registered_source(&a.game_lifetime);
    a.connect_peer("b-peer-scope", b.local_addr().unwrap())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while b.connected_peers().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(a.game_lifetime.is_current() && root.fence().is_current());
    // Close only this peer's transport and observe its real receiver returning,
    // rather than treating disconnect_peer's early finished flag as completion.
    a.connections
        .lock()
        .unwrap()
        .get("b-peer-scope")
        .unwrap()
        .transport
        .close();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !a
            .connections
            .lock()
            .unwrap()
            .get("b-peer-scope")
            .unwrap()
            .receiver
            .is_finished()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    a.disconnect_peer("b-peer-scope");
    assert!(a.game_lifetime.is_current() && root.fence().is_current());
    assert!(b.game_lifetime.is_current());
    a.stop().await;
    b.stop().await;
}

#[tokio::test]
async fn blocking_worker_abort_retains_original_authority_until_actual_closure_exit() {
    let lifetime = GameVoiceLifetime::new(Arc::new(AtomicBool::new(true)));
    let (root, _) = registered_source(&lifetime);
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let guard = SessionWorkerLifetime(lifetime.clone());
    let task = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        entered.send(()).unwrap();
        released.recv_timeout(Duration::from_secs(3)).unwrap();
    });
    tokio::time::timeout(Duration::from_secs(3), started)
        .await
        .unwrap()
        .unwrap();
    task.abort(); // Cannot terminate an already-running blocking closure.
    assert!(lifetime.is_current() && root.fence().is_current());
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert!(!lifetime.is_current() && !root.fence().is_current());
}
