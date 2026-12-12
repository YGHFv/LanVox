use super::*;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::AtomicU8;

struct Keepalive {
    _socket: UnixStream,
    authority: CaptureAuthority,
    dropped: Arc<AtomicU8>,
}
impl Drop for Keepalive {
    fn drop(&mut self) {
        // Do not panic in Drop: report ordering to the assertion after unwind.
        self.dropped.store(
            if self.authority.is_current() { 2 } else { 1 },
            Ordering::SeqCst,
        );
    }
}
type Finalizer = Box<dyn FnOnce(Keepalive, ChildReceipt) -> Result<(), ()> + Send>;
type TestOwner = Owner<Keepalive, Finalizer>;

type FixtureStart = (
    TestOwner,
    UnixStream,
    UnixStream,
    Arc<AtomicU8>,
    CaptureAuthority,
    lanvox_video::CaptureAuthorityBinding,
);

fn fixture_path() -> PathBuf {
    let path = PathBuf::from(
        std::env::var_os("LANVOX_LIFECYCLE_FIXTURE_BIN").expect("explicit built fixture path"),
    );
    assert!(path.is_absolute());
    let metadata = std::fs::symlink_metadata(&path).unwrap();
    assert!(metadata.is_file() && !metadata.file_type().is_symlink());
    path
}

fn eof(mut peer: UnixStream) {
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut total = 0;
    loop {
        let mut bytes = [0; 16];
        let n = peer.read(&mut bytes).unwrap();
        if n == 0 {
            return;
        }
        total += n;
        assert!(
            total <= 5,
            "only the child's ARMED fixture marker is allowed"
        );
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn finish(observation: &mut Observation) -> (ChildReceipt, CleanupReceipt) {
    let state = runtime().block_on(async {
        tokio::time::timeout(Duration::from_secs(4), observation.finished())
            .await
            .unwrap()
    });
    match state {
        State::Finished { child, cleanup } => (child, cleanup),
        _ => panic!("missing actual terminal receipt"),
    }
}

fn start(
    mode: &str,
    fault: TestFault,
    deadline: Duration,
    cleanup: impl FnOnce(Keepalive, ChildReceipt) -> Result<(), ()> + Send + 'static,
) -> FixtureStart {
    let (peer, child_endpoint) = UnixStream::pair().unwrap();
    let (keepalive, keepalive_peer) = UnixStream::pair().unwrap();
    let (authority, binding) = CaptureAuthority::pair();
    let dropped = Arc::new(AtomicU8::new(0));
    let keepalive = Keepalive {
        _socket: keepalive,
        authority: authority.clone(),
        dropped: dropped.clone(),
    };
    let mut command = Command::new(if mode == "spawn-failure" {
        fixture_path().with_file_name("missing-lanvox-fixture")
    } else {
        fixture_path()
    });
    command
        .args([mode, &std::process::id().to_string()])
        .env_clear()
        .stdin(Stdio::from(OwnedFd::from(child_endpoint)))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let finalizer: Finalizer = Box::new(cleanup);
    let owner = match Owner::start(
        Plan {
            command,
            deadline,
            fault,
            #[cfg(feature = "owner-lifecycle-fixture")]
            announce_fixture_child: None,
        },
        authority.clone(),
        keepalive,
        finalizer,
    ) {
        Ok(owner) => owner,
        Err(_) => panic!("fixture owner admission failed"),
    };
    (owner, peer, keepalive_peer, dropped, authority, binding)
}

fn armed(peer: &mut UnixStream) {
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut bytes = [0; 5];
    peer.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"ARMED");
}

fn release(value: Keepalive, receipt: ChildReceipt) -> Result<(), ()> {
    assert!(receipt.reaped() || !receipt.spawned);
    drop(value);
    Ok(())
}

#[test]
#[ignore = "requires feature owner-lifecycle-fixture and an explicitly built Linux fixture executable; serial only"]
fn actual_child_lifecycle_matrix() {
    assert_eq!(
        OWNERS.load(Ordering::Relaxed),
        0,
        "run in isolated serial test process"
    );
    // Actual natural exit and actual spawn failure have different receipts.
    for mode in ["exit", "spawn-failure"] {
        let (owner, peer, keepalive_peer, dropped, authority, _binding) =
            start(mode, TestFault::None, Duration::from_secs(2), release);
        let (child, cleanup) = finish(&mut owner.observe());
        assert_eq!(cleanup, CleanupReceipt::ReturnedOk);
        assert_eq!(child.spawned, mode == "exit");
        assert_eq!(child.reaped(), mode == "exit");
        if mode == "exit" {
            assert!(child.exit.unwrap().success());
        } else {
            assert_eq!(child.cause, Cause::SpawnFailed);
        }
        assert!(!authority.is_current());
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        eof(peer);
        eof(keepalive_peer);
        drop(owner);
    }
    // Drop before first poll of public stop still runs fixed finalization.
    let (owner, mut peer, keepalive_peer, dropped, authority, _binding) =
        start("hold", TestFault::None, Duration::from_secs(3), release);
    armed(&mut peer);
    let mut observation = owner.observe();
    drop(owner.stop_and_wait());
    assert!(!authority.is_current());
    let (child, cleanup) = finish(&mut observation);
    assert!(child.reaped() && child.kill_attempted);
    assert_eq!(cleanup, CleanupReceipt::ReturnedOk);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    eof(peer);
    eof(keepalive_peer);

    // Runtime is destroyed with an unpolled future holding the public owner.
    let (owner, mut peer, keepalive_peer, dropped, authority, _binding) =
        start("hold", TestFault::None, Duration::from_secs(3), release);
    armed(&mut peer);
    let mut observation = owner.observe();
    let rt = runtime();
    rt.spawn(async move {
        std::future::pending::<()>().await;
        drop(owner);
    });
    drop(rt);
    assert!(!authority.is_current());
    let (child, cleanup) = finish(&mut observation);
    assert!(child.reaped());
    assert_eq!(cleanup, CleanupReceipt::ReturnedOk);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    eof(peer);
    eof(keepalive_peer);

    // ChildFinished is distinct from a fixed finalizer's actual return. Public
    // observers disappear during the blocked callback; T is still retained.
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (owner, peer, keepalive_peer, dropped, authority, _binding) = start(
        "exit",
        TestFault::None,
        Duration::from_secs(2),
        move |value, child| {
            assert!(child.reaped());
            entered_tx.send(()).unwrap();
            release_rx
                .recv_timeout(Duration::from_secs(2))
                .map_err(|_| ())?;
            drop(value);
            Ok(())
        },
    );
    let observation = owner.observe();
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(observation.snapshot(), State::ChildFinished(_)));
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    assert!(!authority.is_current());
    let (fresh, _fresh_binding) = CaptureAuthority::pair();
    drop(observation);
    drop(owner); // no receiver survives the final send
    release_tx.send(()).unwrap();
    eof(keepalive_peer);
    eof(peer);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert!(fresh.is_current());

    // The real creator loop panics outside locks after spawn. ChildGuard must
    // kill/wait before the fixed finalizer sees T; no receipt is fabricated.
    let (owner, peer, keepalive_peer, dropped, _, _binding) = start(
        "hold",
        TestFault::PanicAfterSpawn,
        Duration::from_secs(2),
        release,
    );
    let (child, cleanup) = finish(&mut owner.observe());
    assert_eq!(child.cause, Cause::OwnerPanicked);
    assert!(child.reaped());
    assert_eq!(cleanup, CleanupReceipt::ReturnedOk);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    eof(peer);
    eof(keepalive_peer);
    drop(owner);

    // Cleanup error/panic are not success, even though child wait succeeded.
    for panic_cleanup in [false, true] {
        let (owner, peer, keepalive_peer, dropped, _, _binding) = start(
            "exit",
            TestFault::None,
            Duration::from_secs(2),
            move |value, child| {
                assert!(child.reaped());
                if panic_cleanup {
                    panic!("controlled fixed finalizer panic");
                }
                drop(value);
                Err(())
            },
        );
        let (child, cleanup) = finish(&mut owner.observe());
        assert!(child.reaped());
        assert_eq!(
            cleanup,
            if panic_cleanup {
                CleanupReceipt::Panicked
            } else {
                CleanupReceipt::ReturnedError
            }
        );
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        eof(peer);
        eof(keepalive_peer);
        drop(owner);
    }
    // Deadline is an actual SIGKILL + wait path, never a timeout-as-success.
    let (owner, peer, keepalive_peer, _, _, _binding) =
        start("hold", TestFault::None, Duration::from_millis(100), release);
    let (child, cleanup) = finish(&mut owner.observe());
    assert_eq!(child.cause, Cause::Deadline);
    assert!(child.reaped() && child.kill_attempted);
    assert_eq!(cleanup, CleanupReceipt::ReturnedOk);
    eof(peer);
    eof(keepalive_peer);
    drop(owner);

    // LAST: actual ECHILD from exact competing fixture wait. No guessed retry
    // kill of a possibly recycled integer. T and the global permit quarantine.
    let (owner, peer, mut keepalive_peer, dropped, _, _binding) = start(
        "exit",
        TestFault::StealExactWait,
        Duration::from_secs(2),
        |_, _| panic!("unconfirmed wait called finalizer"),
    );
    let (child, cleanup) = finish(&mut owner.observe());
    assert!(child.spawned && !child.reaped());
    assert_eq!(child.wait_error, Some(libc::ECHILD));
    assert!(!child.kill_attempted);
    assert_eq!(cleanup, CleanupReceipt::Quarantined);
    drop(owner);
    eof(peer);
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    keepalive_peer
        .set_read_timeout(Some(Duration::from_millis(30)))
        .unwrap();
    assert!(
        keepalive_peer.read(&mut [0]).is_err(),
        "quarantined resource must remain held"
    );
    let deadline = Instant::now() + Duration::from_secs(1);
    while (QUARANTINED.load(Ordering::Relaxed) != 1 || OWNERS.load(Ordering::Relaxed) != 1)
        && Instant::now() < deadline
    {
        std::thread::yield_now();
    }
    assert_eq!(QUARANTINED.load(Ordering::Relaxed), 1);
    assert_eq!(
        OWNERS.load(Ordering::Relaxed),
        1,
        "the real global permit remains quarantined"
    );
}
