use super::super::linux_child_lifetime::{Cause, ChildReceipt, TestFault};
use super::*;
use lanvox_video::CaptureAuthorityBinding;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicU8;
use std::time::{Duration, Instant};

struct Witness {
    _resource: UnixStream,
    authority: CaptureAuthority,
    dropped: Arc<AtomicU8>,
    drop_count: Arc<AtomicUsize>,
}

impl Drop for Witness {
    fn drop(&mut self) {
        self.drop_count.fetch_add(1, Ordering::SeqCst);
        self.dropped.store(
            if self.authority.is_current() { 2 } else { 1 },
            Ordering::SeqCst,
        );
    }
}

struct Fixture {
    plan: Plan,
    witness: Witness,
    channel: UnixStream,
    resource_peer: UnixStream,
    authority: CaptureAuthority,
    _binding: CaptureAuthorityBinding,
    dropped: Arc<AtomicU8>,
    drop_count: Arc<AtomicUsize>,
}

fn fixture(mode: &str, fault: TestFault) -> Fixture {
    let path = PathBuf::from(
        std::env::var_os("LANVOX_LIFECYCLE_FIXTURE_BIN").expect("explicit built fixture"),
    );
    assert!(path.is_absolute());
    let metadata = std::fs::symlink_metadata(&path).unwrap();
    assert!(metadata.is_file() && !metadata.file_type().is_symlink());
    let (channel, endpoint) = UnixStream::pair().unwrap();
    let (resource, resource_peer) = UnixStream::pair().unwrap();
    let (authority, binding) = CaptureAuthority::pair();
    let dropped = Arc::new(AtomicU8::new(0));
    let drop_count = Arc::new(AtomicUsize::new(0));
    let mut command = Command::new(if mode == "spawn-failure" {
        path.with_file_name("missing-lanvox-escrow-fixture")
    } else {
        path
    });
    command
        .args([mode, &std::process::id().to_string()])
        .env_clear()
        .stdin(Stdio::from(OwnedFd::from(endpoint)))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Fixture {
        plan: Plan {
            command,
            deadline: Duration::from_secs(5),
            #[cfg(feature = "owner-lifecycle-fixture")]
            announce_fixture_child: None,
            fault,
        },
        witness: Witness {
            _resource: resource,
            authority: authority.clone(),
            dropped: dropped.clone(),
            drop_count: drop_count.clone(),
        },
        channel,
        resource_peer,
        authority,
        _binding: binding,
        dropped,
        drop_count,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn finish(observation: &mut Observation) -> (ChildReceipt, CleanupReceipt) {
    let result = runtime().block_on(async {
        tokio::time::timeout(Duration::from_secs(4), observation.finished())
            .await
            .unwrap()
    });
    let State::Finished { child, cleanup } = result else {
        panic!("missing actual child wait/finalizer receipt")
    };
    (child, cleanup)
}

fn armed(channel: &mut UnixStream) {
    channel
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut token = [0; 5];
    channel.read_exact(&mut token).unwrap();
    assert_eq!(&token, b"ARMED");
}

fn eof(channel: &mut UnixStream) {
    channel
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert_eq!(channel.read(&mut [0]).unwrap(), 0);
}

fn held(channel: &mut UnixStream) {
    channel
        .set_read_timeout(Some(Duration::from_millis(30)))
        .unwrap();
    let error = channel.read(&mut [0]).unwrap_err();
    assert!(matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ));
}

fn admitted(expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while ADMITTED.load(Ordering::Acquire) != expected && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(ADMITTED.load(Ordering::Acquire), expected);
}

fn launch<T: Send + 'static>(
    plan: Plan,
    value: T,
    authority: CaptureAuthority,
) -> (ChildControl, CleanupObserver<T>) {
    match start(plan, value, authority) {
        Ok(started) => started,
        Err(_) => panic!("unexpected escrow admission failure"),
    }
}

#[test]
#[ignore = "requires explicitly built lifecycle fixture; independent serial test process"]
fn actual_child_escrow_matrix() {
    admitted(0);
    // Real engine admission failure returns the exact resource, not a success.
    let mut f = fixture("hold", TestFault::None);
    f.plan.deadline = Duration::ZERO;
    let failure = match start(f.plan, f.witness, f.authority.clone()) {
        Err(failure) => failure,
        Ok(_) => panic!("zero-deadline engine admission accepted"),
    };
    assert!(!f.authority.is_current());
    assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
    admitted(0);
    drop(failure.value);
    eof(&mut f.resource_peer);
    eof(&mut f.channel);
    assert_eq!(f.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 1);
    println!("\nescrow-case-complete:admission-return");

    for mode in ["exit", "spawn-failure"] {
        let mut f = fixture(mode, TestFault::None);
        let (control, observer) = launch(f.plan, f.witness, f.authority.clone());
        if mode == "exit" {
            armed(&mut f.channel);
        }
        let (child, publication) = finish(&mut control.observe_child());
        assert_eq!(publication, CleanupReceipt::ReturnedOk);
        assert_eq!(child.spawned, mode == "exit");
        assert_eq!(child.reaped(), mode == "exit");
        if mode == "spawn-failure" {
            assert_eq!(child.cause, Cause::SpawnFailed);
        } else {
            assert_eq!(child.cause, Cause::Exited);
            assert!(child.exit.unwrap().success());
        }
        assert_eq!(observer.snapshot(), CustodyStatus::Available);
        assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
        assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
        admitted(1);
        let clone = observer.clone();
        let value = observer
            .try_take()
            .unwrap_or_else(|_| panic!("missing handoff"));
        admitted(0); // Slot may remain observed, but empty slot holds no permit.
        assert!(matches!(clone.try_take(), Err(TakeError::AlreadyTaken)));
        assert_eq!(clone.snapshot(), CustodyStatus::Taken);
        drop(value);
        assert_eq!(f.dropped.load(Ordering::SeqCst), 1);
        assert_eq!(f.drop_count.load(Ordering::SeqCst), 1);
        eof(&mut f.resource_peer);
        eof(&mut f.channel);
        drop(control);
        println!("\nescrow-case-complete:{mode}");
    }

    // Two real observers race only after the actual child wait. T is not Clone.
    let mut f = fixture("exit", TestFault::None);
    let (control, observer) = launch(f.plan, f.witness, f.authority.clone());
    armed(&mut f.channel);
    assert!(finish(&mut control.observe_child()).0.reaped());
    assert_eq!(observer.snapshot(), CustodyStatus::Available);
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let racers: Vec<_> = (0..2)
        .map(|_| {
            let observer = observer.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                match observer.try_take() {
                    Ok(value) => {
                        drop(value);
                        true
                    }
                    Err(TakeError::AlreadyTaken) => false,
                    Err(other) => panic!("unexpected handoff race result: {other:?}"),
                }
            })
        })
        .collect();
    barrier.wait();
    let winners = racers
        .into_iter()
        .map(|racer| usize::from(racer.join().unwrap()))
        .sum::<usize>();
    assert_eq!(winners, 1);
    assert_eq!(f.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 1);
    assert_eq!(observer.snapshot(), CustodyStatus::Taken);
    eof(&mut f.resource_peer);
    eof(&mut f.channel);
    drop(control);
    admitted(0);
    println!("\nescrow-case-complete:concurrent-take");

    // Actual public stop future never polled; cloned observations still finish.
    let mut f = fixture("hold", TestFault::None);
    let (control, observer) = launch(f.plan, f.witness, f.authority.clone());
    armed(&mut f.channel);
    assert!(matches!(observer.try_take(), Err(TakeError::NotAvailable)));
    let mut child_observation = control.observe_child();
    drop(control.stop_and_wait());
    assert!(!f.authority.is_current());
    let (child, publication) = finish(&mut child_observation);
    assert!(child.reaped() && child.kill_succeeded);
    // Public cancel revokes authority before setting the engine stop flag;
    // its creator thread may observe either terminal cause in that interval.
    assert!(matches!(
        child.cause,
        Cause::StopRequested | Cause::AuthorityRevoked
    ));
    assert_eq!(publication, CleanupReceipt::ReturnedOk);
    assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
    drop(
        observer
            .try_take()
            .unwrap_or_else(|_| panic!("missing handoff")),
    );
    assert_eq!(f.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 1);
    eof(&mut f.resource_peer);
    eof(&mut f.channel);
    admitted(0);
    println!("\nescrow-case-complete:unpolled-stop");

    for polled in [false, true] {
        let mut f = fixture("hold", TestFault::None);
        let (control, observer) = launch(f.plan, f.witness, f.authority.clone());
        armed(&mut f.channel);
        let guard = control.cancellation_guard(); // Construct before first poll.
        let rt = runtime();
        let (entered, received) = tokio::sync::oneshot::channel();
        rt.spawn(async move {
            let _ = entered.send(());
            std::future::pending::<()>().await;
            drop(guard);
        });
        if polled {
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(2), received)
                    .await
                    .unwrap()
                    .unwrap();
            });
        }
        drop(rt);
        // Keep ChildControl alive: only the captured production guard revoked.
        assert!(!f.authority.is_current());
        let (child, publication) = finish(&mut control.observe_child());
        assert!(child.reaped() && child.kill_succeeded);
        assert_eq!(child.cause, Cause::AuthorityRevoked);
        assert_eq!(publication, CleanupReceipt::ReturnedOk);
        assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
        assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
        drop(
            observer
                .try_take()
                .unwrap_or_else(|_| panic!("missing handoff")),
        );
        assert_eq!(f.dropped.load(Ordering::SeqCst), 1);
        assert_eq!(f.drop_count.load(Ordering::SeqCst), 1);
        eof(&mut f.resource_peer);
        eof(&mut f.channel);
        drop(control);
        admitted(0);
        println!(
            "\nescrow-case-complete:runtime-{}",
            if polled { "pending" } else { "unpolled" }
        );
    }

    // Real lock-free engine panic unwinds ChildGuard before publishing custody.
    let mut f = fixture("hold", TestFault::PanicAfterSpawn);
    let (control, observer) = launch(f.plan, f.witness, f.authority.clone());
    let (child, publication) = finish(&mut control.observe_child());
    assert_eq!(child.cause, Cause::OwnerPanicked);
    assert!(child.reaped());
    assert_eq!(publication, CleanupReceipt::ReturnedOk);
    assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
    drop(
        observer
            .try_take()
            .unwrap_or_else(|_| panic!("missing handoff")),
    );
    assert_eq!(f.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 1);
    eof(&mut f.resource_peer);
    drop(control);
    admitted(0);
    println!("\nescrow-case-complete:owner-panic");

    // Last observer disappears on either side of actual terminal publication.
    // This deliberately quarantines T+permit, never counts handoff as cleanup.
    for after in [false, true] {
        let mut f = fixture("hold", TestFault::None);
        let (control, observer) = launch(f.plan, f.witness, f.authority.clone());
        armed(&mut f.channel);
        let mut child_observation = control.observe_child();
        if after {
            control.cancel();
            assert!(finish(&mut child_observation).0.reaped());
            assert_eq!(observer.snapshot(), CustodyStatus::Available);
            drop(observer);
        } else {
            drop(observer);
            control.cancel();
            assert!(finish(&mut child_observation).0.reaped());
        }
        drop(control);
        eof(&mut f.channel);
        held(&mut f.resource_peer);
        assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
        assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
        admitted(if after { 2 } else { 1 });
        println!(
            "\nescrow-case-complete:observer-lost-{}",
            if after { "after" } else { "before" }
        );
    }

    // Real competing exact fixture wait forces ECHILD. The unchanged engine
    // never calls our fixed finalizer; forgotten keepalive may keep Slot alive.
    let mut f = fixture("exit", TestFault::StealExactWait);
    let (control, mut observer) = launch(f.plan, f.witness, f.authority.clone());
    armed(&mut f.channel);
    let (child, publication) = finish(&mut control.observe_child());
    assert!(child.spawned && !child.reaped());
    assert_eq!(child.cause, Cause::WaitFailed);
    assert!(!child.kill_attempted);
    assert_eq!(child.wait_error, Some(libc::ECHILD));
    assert_eq!(publication, CleanupReceipt::Quarantined);
    assert_eq!(observer.snapshot(), CustodyStatus::Unconfirmed);
    assert_eq!(
        runtime().block_on(observer.wait()),
        CustodyStatus::Unconfirmed
    );
    assert!(matches!(observer.try_take(), Err(TakeError::Unconfirmed)));
    drop(observer);
    drop(control);
    eof(&mut f.channel);
    held(&mut f.resource_peer);
    assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
    admitted(3);
    println!("\nescrow-case-complete:ambiguous-wait");

    // LAST: exhaust the actual global escrow capacity, alternating two T types.
    // No mocked limit/receipt. Each slot reaches actual engine spawn-failure,
    // then loses its cleanup receiver without handing out the resource.
    for index in 3..LIMIT {
        let mut f = fixture("spawn-failure", TestFault::None);
        if index % 2 == 0 {
            let (control, observer) = launch(f.plan, f.witness, f.authority.clone());
            let (child, publication) = finish(&mut control.observe_child());
            assert!(!child.spawned && child.cause == Cause::SpawnFailed);
            assert_eq!(publication, CleanupReceipt::ReturnedOk);
            drop(observer);
            drop(control);
        } else {
            let (control, observer) = launch(f.plan, (f.witness, index), f.authority.clone());
            let (child, publication) = finish(&mut control.observe_child());
            assert!(!child.spawned && child.cause == Cause::SpawnFailed);
            assert_eq!(publication, CleanupReceipt::ReturnedOk);
            drop(observer);
            drop(control);
        }
        held(&mut f.resource_peer);
        assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
        assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
        admitted(index + 1);
    }
    let mut f = fixture("hold", TestFault::None);
    let failure = match start(f.plan, (f.witness, "third-type"), f.authority.clone()) {
        Err(failure) => failure,
        Ok(_) => panic!("global escrow capacity exceeded"),
    };
    assert!(!f.authority.is_current());
    assert_eq!(f.dropped.load(Ordering::SeqCst), 0);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 0);
    admitted(LIMIT);
    drop(failure.value);
    eof(&mut f.resource_peer);
    eof(&mut f.channel);
    assert_eq!(f.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(f.drop_count.load(Ordering::SeqCst), 1);
    println!("\nescrow-case-complete:global-capacity");
}
