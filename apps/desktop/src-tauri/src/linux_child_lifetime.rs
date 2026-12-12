//! Child owner with finite diagnostics and a private continuous lifecycle policy.
#![allow(dead_code)]
use lanvox_video::CaptureAuthority;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[path = "linux_child_live_policy.rs"]
mod live_policy; // private: only actual owner and its trusted driver descendants

#[path = "production_parent_driver.rs"]
mod production_driver;
pub(crate) use production_driver::{
    CloseOriginal, DriverAccess, FormatSnapshot, Negotiated, ParentError, ProductionFrameBinding,
    ProductionLaunch, Reservation,
};

#[cfg(all(test, feature = "fd-import-fixture"))]
pub(crate) use production_driver::qualification::install_positive_probe as production_qualification_install;

#[cfg(all(test, feature = "native-frame-fixture"))]
pub(crate) use production_driver::fault::install_control_disconnect as production_fault_install;

#[cfg(all(test, feature = "native-frame-fixture"))]
pub(crate) use production_driver::inflight::install_inflight_revoke as production_inflight_install;

#[cfg(all(test, feature = "native-frame-fixture"))]
pub(crate) use production_driver::inflight::{
    install_stop_contention as production_stop_contention_install, stop_binding_entered,
    stop_holder_state, stop_slot_busy, stop_slot_poisoned,
};

#[cfg(all(test, feature = "fd-import-fixture"))]
pub(crate) use production_driver::prepare_window as prepare_production_window;
pub(crate) use production_driver::LinuxScreenShareManager;

const OWNER_LIMIT: usize = 32;
static OWNERS: AtomicUsize = AtomicUsize::new(0);
static QUARANTINED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    Exited,
    StopRequested,
    AuthorityRevoked,
    Deadline,
    SpawnFailed,
    WaitFailed,
    OwnerPanicked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChildReceipt {
    pub cause: Cause,
    pub exit: Option<ExitStatus>,
    /// Raw OS errors are evidence only; never used to guess descriptor ownership.
    pub kill_error: Option<std::io::ErrorKind>,
    pub kill_raw_error: Option<i32>,
    pub wait_error: Option<i32>,
    pub kill_attempted: bool,
    pub kill_succeeded: bool,
    pub spawned: bool,
}
impl ChildReceipt {
    pub(crate) fn reaped(self) -> bool {
        self.spawned && self.exit.is_some() && self.wait_error.is_none()
    }
    fn no_child(cause: Cause) -> Self {
        Self {
            cause,
            exit: None,
            kill_error: None,
            kill_raw_error: None,
            wait_error: None,
            kill_attempted: false,
            kill_succeeded: false,
            spawned: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CleanupReceipt {
    ReturnedOk,
    ReturnedError,
    Panicked,
    Quarantined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Starting,
    Running,
    ChildFinished(ChildReceipt),
    Finished {
        child: ChildReceipt,
        cleanup: CleanupReceipt,
    },
    ObserverLost,
}

/// No pre_exec hooks are installed here. Only a trusted internal adapter may
/// construct a plan; the experiment fixture uses a fresh executable child.
pub(crate) struct Plan {
    pub command: Command,
    pub deadline: Duration,
    #[cfg(feature = "owner-lifecycle-fixture")]
    pub announce_fixture_child: Option<std::sync::mpsc::SyncSender<u32>>,
    #[cfg(test)]
    pub(super) fault: TestFault,
}
// Private execution projection. Public diagnostic Plan remains unchanged.
enum RunPolicy {
    Finite(Duration),
    Live(live_policy::LiveWatch),
}
struct Execution {
    command: Command,
    policy: RunPolicy,
    #[cfg(feature = "owner-lifecycle-fixture")]
    announce_fixture_child: Option<std::sync::mpsc::SyncSender<u32>>,
    #[cfg(test)]
    fault: TestFault,
}
impl From<Plan> for Execution {
    fn from(plan: Plan) -> Self {
        Self {
            command: plan.command,
            policy: RunPolicy::Finite(plan.deadline),
            #[cfg(feature = "owner-lifecycle-fixture")]
            announce_fixture_child: plan.announce_fixture_child,
            #[cfg(test)]
            fault: plan.fault,
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) enum TestFault {
    None,
    PanicAfterSpawn,
    StealExactWait,
}

pub(crate) struct StartFailure<T, F> {
    pub keepalive: T,
    pub finalize: F,
}

struct Shared<T, F> {
    authority: CaptureAuthority,
    stop: AtomicBool,
    spawned: AtomicBool,
    // Only the creator thread writes actual wait evidence. Mutex poison is
    // recovered here solely for its own fixed receipt slot, never source leases.
    child: Mutex<Option<ChildReceipt>>,
    owners: Mutex<Option<(T, F)>>,
}

impl<T, F> Drop for Shared<T, F> {
    fn drop(&mut self) {
        self.authority.invalidate();
        // Normal paths ALWAYS take T into the preinstalled finalizer. Remaining
        // T means a spawned child could not be proved reaped. Quarantine both
        // the owned resources and the real global permit, bounded across T types.
        if let Some(owners) = self
            .owners
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            std::mem::forget(owners);
            QUARANTINED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        OWNERS.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone)]
pub(crate) struct Observation {
    state: watch::Receiver<State>,
}
impl Observation {
    pub(crate) fn snapshot(&self) -> State {
        let closed = self.state.has_changed().is_err();
        let state = *self.state.borrow();
        if closed && !matches!(state, State::Finished { .. }) {
            State::ObserverLost
        } else {
            state
        }
    }
    pub(crate) async fn changed(&mut self) -> State {
        if matches!(
            self.snapshot(),
            State::Finished { .. } | State::ObserverLost
        ) {
            return self.snapshot();
        }
        let _ = self.state.changed().await;
        self.snapshot()
    }
    pub(crate) async fn finished(&mut self) -> State {
        loop {
            let state = self.snapshot();
            if matches!(state, State::Finished { .. } | State::ObserverLost) {
                return state;
            }
            self.changed().await;
        }
    }
}

pub(crate) struct Owner<T, F> {
    shared: Arc<Shared<T, F>>,
    observation: Observation,
}

impl<T: Send + 'static, F: FnOnce(T, ChildReceipt) -> Result<(), ()> + Send + 'static> Owner<T, F> {
    /// A fixed finalizer owns T after actual wait, regardless of receiver Drop.
    /// No public receipt contains T, so failed delivery cannot bare-drop T.
    /// Returning Ok is an adapter's explicit cleanup receipt, not inferred from
    /// callback invocation. Portal/parent async finalization is NOT implemented.
    pub(crate) fn start(
        plan: Plan,
        authority: CaptureAuthority,
        keepalive: T,
        finalize: F,
    ) -> Result<Self, StartFailure<T, F>> {
        Self::install(plan.into(), authority, keepalive, finalize)
    }

    // Private actual-owner entry for its trusted production-driver descendant.
    // Caller constructs the retained driver future with publisher already owned;
    // never hand publisher to a public operation/escrow/JS facade.
    fn start_live(
        command: Command,
        authority: CaptureAuthority,
        keepalive: T,
        finalize: F,
    ) -> Result<(Self, live_policy::LivePublisher), StartFailure<T, F>> {
        let (watch, publisher) = live_policy::live_pair(authority.clone());
        let execution = Execution {
            command,
            policy: RunPolicy::Live(watch),
            #[cfg(feature = "owner-lifecycle-fixture")]
            announce_fixture_child: {
                #[cfg(all(test, feature = "fd-import-fixture"))]
                {
                    production_driver::qualification::announce_sender()
                }
                #[cfg(not(all(test, feature = "fd-import-fixture")))]
                {
                    None
                }
            },
            #[cfg(test)]
            fault: TestFault::None,
        };
        let owner = Self::install(execution, authority, keepalive, finalize)?;
        Ok((owner, publisher))
    }

    fn install(
        plan: Execution,
        authority: CaptureAuthority,
        keepalive: T,
        finalize: F,
    ) -> Result<Self, StartFailure<T, F>> {
        if !authority.is_current()
            || matches!(&plan.policy, RunPolicy::Finite(deadline)
                if deadline.is_zero() || *deadline > Duration::from_secs(10))
            || OWNERS
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    (n < OWNER_LIMIT).then_some(n + 1)
                })
                .is_err()
        {
            authority.invalidate();
            return Err(StartFailure {
                keepalive,
                finalize,
            });
        }
        let shared = Arc::new(Shared {
            authority,
            stop: AtomicBool::new(false),
            spawned: AtomicBool::new(false),
            child: Mutex::new(None),
            owners: Mutex::new(Some((keepalive, finalize))),
        });
        let (sender, state) = watch::channel(State::Starting);
        let worker = shared.clone();
        let created = std::thread::Builder::new()
            .name("lanvox-child-owner".into())
            .spawn(move || {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run(&worker, &sender, plan)
                }));
                worker.authority.invalidate();
                let receipt = worker
                    .child
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .copied()
                    .or_else(|| run.ok())
                    .unwrap_or_else(|| {
                        let mut receipt = ChildReceipt::no_child(Cause::OwnerPanicked);
                        if worker.spawned.load(Ordering::Acquire) {
                            receipt.spawned = true;
                            receipt.wait_error = Some(-1);
                        }
                        receipt
                    });
                // ChildGuard has finished unwinding before we can take T. A panic
                // after successful spawn cannot downgrade this to "no child".
                let safe = receipt.reaped() || !worker.spawned.load(Ordering::Acquire);
                sender.send_replace(State::ChildFinished(receipt));
                let cleanup = if safe {
                    let (keepalive, finalize) = worker
                        .owners
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .expect("fixed original finalizer");
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        finalize(keepalive, receipt)
                    })) {
                        Ok(Ok(())) => CleanupReceipt::ReturnedOk,
                        Ok(Err(())) => CleanupReceipt::ReturnedError,
                        Err(_) => CleanupReceipt::Panicked,
                    }
                } else {
                    CleanupReceipt::Quarantined
                };
                sender.send_replace(State::Finished {
                    child: receipt,
                    cleanup,
                });
            });
        if created.is_err() {
            shared.authority.invalidate();
            let (keepalive, finalize) = shared
                .owners
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .expect("unstarted owners");
            return Err(StartFailure {
                keepalive,
                finalize,
            });
        }
        // The OS child has an independent creator/wait owner. This intentionally
        // self-owned thread is not reported as joined. Receipt means child wait
        // and separately finalizer return; no Tokio runtime is needed to finish.
        drop(created);
        Ok(Self {
            shared,
            observation: Observation { state },
        })
    }

    pub(crate) fn observe(&self) -> Observation {
        self.observation.clone()
    }
    pub(crate) fn cancel(&self) {
        self.shared.authority.invalidate();
        self.shared.stop.store(true, Ordering::Release);
    }
    pub(crate) async fn stop_and_wait(mut self) -> State {
        self.cancel();
        self.observation.finished().await
    }
}

impl<T, F> Drop for Owner<T, F> {
    fn drop(&mut self) {
        self.shared.authority.invalidate();
        self.shared.stop.store(true, Ordering::Release);
    }
}

struct ChildGuard<'a, T, F> {
    child: Child,
    shared: &'a Shared<T, F>,
    reaped: bool,
    wait_failed: bool,
}
impl<T, F> ChildGuard<'_, T, F> {
    fn finish(&mut self, cause: Cause, kill: bool) -> ChildReceipt {
        self.shared.authority.invalidate();
        let kill_result = kill.then(|| self.child.kill());
        let kill_error = kill_result
            .as_ref()
            .and_then(|result| result.as_ref().err())
            .map(std::io::Error::kind);
        let kill_raw_error = kill_result
            .as_ref()
            .and_then(|result| result.as_ref().err())
            .and_then(|error| error.raw_os_error());
        let kill_succeeded = matches!(kill_result, Some(Ok(())));
        let (exit, wait_error) = match self.child.wait() {
            Ok(status) => (Some(status), None),
            Err(error) => (None, error.raw_os_error().or(Some(-1))),
        };
        self.reaped = exit.is_some();
        self.wait_failed = wait_error.is_some();
        let receipt = ChildReceipt {
            cause,
            exit,
            kill_error,
            kill_raw_error,
            wait_error,
            kill_attempted: kill,
            kill_succeeded,
            spawned: true,
        };
        *self.shared.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(receipt);
        receipt
    }
}
impl<T, F> Drop for ChildGuard<'_, T, F> {
    fn drop(&mut self) {
        if !self.reaped && !self.wait_failed {
            // No T, finalizer or permit is a field of this guard. Shared remains
            // owned by the creator closure until this kill/wait attempt returns.
            self.finish(
                if std::thread::panicking() {
                    Cause::OwnerPanicked
                } else {
                    Cause::WaitFailed
                },
                true,
            );
        }
    }
}

/// A fixture-only handle retaining the real app-library child owner while a
/// standalone diagnostic coordinates its private child process.
#[cfg(feature = "owner-lifecycle-fixture")]
#[doc(hidden)]
pub struct FixtureOwner {
    _owner: Owner<(), FixtureFinalize>,
    announced: std::sync::mpsc::Receiver<u32>,
}

/// The existing fixture-specific finalizer contract. Both run only after the
/// actual Owner wait; Reaped additionally requires a real reaped child receipt.
#[cfg(feature = "owner-lifecycle-fixture")]
#[derive(Clone, Copy)]
#[doc(hidden)]
pub enum FixtureFinalizerPolicy {
    OwnerFinished,
    ReapedChild,
}

#[cfg(feature = "owner-lifecycle-fixture")]
type FixtureFinalize = fn((), ChildReceipt) -> Result<(), ()>;

#[cfg(feature = "owner-lifecycle-fixture")]
fn finalize_fixture_owner(_: (), _: ChildReceipt) -> Result<(), ()> {
    Ok(())
}

#[cfg(feature = "owner-lifecycle-fixture")]
fn finalize_reaped_fixture_child(_: (), receipt: ChildReceipt) -> Result<(), ()> {
    if receipt.reaped() {
        Ok(())
    } else {
        Err(())
    }
}

#[cfg(feature = "owner-lifecycle-fixture")]
impl FixtureOwner {
    /// Wait for the exact child created by the retained original owner.
    #[doc(hidden)]
    pub fn announced_child(&self) -> std::io::Result<u32> {
        self.announced
            .recv_timeout(Duration::from_secs(2))
            .map_err(|error| match error {
                std::sync::mpsc::RecvTimeoutError::Timeout => {
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "fixture child announcement timed out",
                    )
                }
                std::sync::mpsc::RecvTimeoutError::Disconnected => {
                    std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "fixture child announcement channel disconnected",
                    )
                }
            })
    }
}

/// Start the actual library-root Owner for a private standalone fixture.
/// This API exists only when the explicit fixture feature is enabled.
#[cfg(feature = "owner-lifecycle-fixture")]
#[doc(hidden)]
pub fn start_fixture_owner(
    command: Command,
    authority: CaptureAuthority,
    finalizer_policy: FixtureFinalizerPolicy,
) -> std::io::Result<FixtureOwner> {
    let (announce, announced) = std::sync::mpsc::sync_channel(1);
    let finalize: FixtureFinalize = match finalizer_policy {
        FixtureFinalizerPolicy::OwnerFinished => finalize_fixture_owner,
        FixtureFinalizerPolicy::ReapedChild => finalize_reaped_fixture_child,
    };
    let owner = Owner::start(
        Plan {
            command,
            deadline: Duration::from_secs(7),
            announce_fixture_child: Some(announce),
            #[cfg(test)]
            fault: TestFault::None,
        },
        authority,
        (),
        finalize,
    )
    .map_err(|_| std::io::Error::other("fixture owner start failed"))?;
    Ok(FixtureOwner {
        _owner: owner,
        announced,
    })
}

fn run<T, F>(
    shared: &Shared<T, F>,
    sender: &watch::Sender<State>,
    mut plan: Execution,
) -> ChildReceipt {
    if shared.stop.load(Ordering::Acquire) || !shared.authority.is_current() {
        return ChildReceipt::no_child(Cause::StopRequested);
    }
    // Cancellation can still race spawn: the successful child always enters
    // this same owned wait scope and is reclaimed, not a zero-spawn guarantee.
    let spawned = plan.command.spawn();
    drop(plan.command); // Includes any parent-held inherited stdin endpoint.
    let Ok(child) = spawned else {
        return ChildReceipt::no_child(Cause::SpawnFailed);
    };
    let mut child = ChildGuard {
        child,
        shared,
        reaped: false,
        wait_failed: false,
    };
    shared.spawned.store(true, Ordering::Release);
    #[cfg(feature = "owner-lifecycle-fixture")]
    if let Some(announce) = plan.announce_fixture_child {
        let _ = announce.send(child.child.id());
    }
    sender.send_replace(State::Running);
    #[cfg(test)]
    match plan.fault {
        TestFault::PanicAfterSpawn => panic!("controlled child owner panic outside locks"),
        TestFault::StealExactWait => {
            // Fault fixture only: reap this exact owned child behind Child's
            // back, forcing the REAL subsequent waitpid to fail with ECHILD.
            // No waitpid(-1), process scan, foreign PID or simulated success.
            let mut status = 0;
            let got = unsafe { libc::waitpid(child.child.id() as libc::pid_t, &mut status, 0) };
            assert_eq!(got, child.child.id() as libc::pid_t);
        }
        TestFault::None => {}
    }
    let (deadline, live) = match plan.policy {
        RunPolicy::Finite(duration) => (Some(Instant::now() + duration), None),
        RunPolicy::Live(watch) => (None, Some(watch)),
    };
    loop {
        match child.child.try_wait() {
            Ok(Some(_)) => return child.finish(Cause::Exited, false),
            Err(error) => {
                // Once wait ownership is lost, this numeric PID can be reused.
                // Never kill/re-wait it or use a validity probe to infer owner.
                child.wait_failed = true;
                let receipt = ChildReceipt {
                    cause: Cause::WaitFailed,
                    exit: None,
                    kill_error: None,
                    kill_raw_error: None,
                    wait_error: error.raw_os_error().or(Some(-1)),
                    kill_attempted: false,
                    kill_succeeded: false,
                    spawned: true,
                };
                *shared.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(receipt);
                return receipt;
            }
            Ok(None) => {}
        }
        let cause = if shared.stop.load(Ordering::Acquire) {
            Some(Cause::StopRequested)
        } else if !shared.authority.is_current() {
            Some(Cause::AuthorityRevoked)
        } else if deadline.is_some_and(|end| Instant::now() >= end)
            || live.as_ref().is_some_and(live_policy::LiveWatch::expired)
        {
            Some(Cause::Deadline)
        } else {
            None
        };
        if let Some(cause) = cause {
            return child.finish(cause, true);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
#[path = "linux_child_lifetime_tests.rs"]
mod tests;
