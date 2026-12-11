//! Actual Session owner diagnostic branch. Compiled only with test + fixture.
//! No production helper, native client, or independently spawned cleanup work.
use super::*;
use crate::linux_child_escrow::{self as escrow, CleanupObserver};
use crate::linux_child_lifetime::{Observation, Plan, State as ChildState, TestFault};
use crate::linux_fd_import::{import_pair, ArmAttempt, ArmedSender, ImportIdentity, ImportQueued};
use crate::linux_portal_request::RemoteImportTicket;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Startup {
    NotStarted,
    SetupFailed,
    AdmissionFailed,
    Interrupted,
    TimedOut,
    InvalidArmed,
    QueueFailed,
    Queued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChildCleanup {
    pub startup: Startup,
    pub child: Option<ChildState>,
    // None explicitly means local asynchronous cleanup did not start.
    pub cleanup: Option<SessionCleanup>,
}

pub(crate) struct DiagnosticSession {
    shared: Arc<Shared>,
    owner: RetainedTask<ChildCleanup>,
    custody: CustodyObservation,
    child: watch::Receiver<Option<Observation>>,
    startup: watch::Receiver<Startup>,
}
impl DiagnosticSession {
    pub(crate) fn cancel(&self) {
        self.shared.cancel();
    }
    pub(crate) fn observe_cleanup(&self) -> RetainedTask<ChildCleanup> {
        self.owner.clone()
    }
    pub(crate) fn observe_custody(&self) -> CustodyObservation {
        self.custody.clone()
    }
    pub(crate) fn child(&self) -> Option<Observation> {
        self.child.borrow().clone()
    }
    pub(crate) fn startup(&self) -> Startup {
        *self.startup.borrow()
    }
    pub(crate) async fn stop_and_wait(mut self) -> Result<ChildCleanup, WorkerFailure> {
        self.cancel();
        self.owner.wait().await
    }
}
impl Drop for DiagnosticSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

// Actual resources, NOT a public Session facade. One real Session reservation is
// shared with the outer Pending custodian, never with external observations.
pub(crate) struct PortalChildBundle {
    resources: SessionResources,
    admission: Arc<SessionPermit>,
    shared: Arc<Shared>,
}
#[derive(Debug)]
pub(crate) enum QueueError {
    CustodyUnavailable,
    SessionNotReady,
    Import(crate::linux_fd_import::ImportError),
}

impl PortalChildBundle {
    pub(crate) fn queue_import(
        &mut self,
        ticket: RemoteImportTicket,
        sender: ArmedSender,
    ) -> Result<ImportQueued, QueueError> {
        if self.shared.status() != SessionStatus::RemoteReady {
            return Err(QueueError::SessionNotReady);
        }
        match self.resources.portal.as_mut() {
            Some(PortalOwner::Remote(remote)) => remote
                .queue_import(ticket, sender)
                .map_err(QueueError::Import),
            _ => Err(QueueError::CustodyUnavailable),
        }
    }

    async fn cleanup(self, reason: EndReason) -> SessionCleanup {
        let Self {
            resources,
            admission,
            shared,
        } = self;
        let result = resources.cleanup(reason, &shared).await;
        drop(admission); // after actual async cleanup, never just after try_take
        result
    }
}

// Test caller reserves BEFORE real GTK dispatcher and connector creation. The
// opaque permit cannot be forged. Same parent/portal acquisition/cleanup runs.
pub(crate) fn begin(
    parent: ParentLease,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    permit: SessionPermit,
    executable: PathBuf,
    fault: TestFault,
) -> DiagnosticSession {
    begin_configured(parent, connect, permit, Launch::Import(executable), fault)
}

#[cfg(feature = "native-init-fixture")]
pub(crate) struct NativeLaunch {
    pub executable: PathBuf,
    pub control: std::os::fd::OwnedFd,
    pub home: PathBuf,
    pub runtime: PathBuf,
    pub config_home: PathBuf,
    pub config_file: PathBuf,
    pub early: bool,
    pub announce: std::sync::mpsc::SyncSender<u32>,
    pub stderr: std::fs::File,
}

#[cfg(feature = "native-stream-fixture")]
pub(crate) struct StreamLaunch {
    pub native: NativeLaunch,
    pub source_node: u32,
    pub marker: String,
}

enum Launch {
    Import(PathBuf),
    #[cfg(feature = "native-init-fixture")]
    Native(NativeLaunch),
    #[cfg(feature = "native-stream-fixture")]
    Stream(StreamLaunch),
}

#[cfg(feature = "native-init-fixture")]
pub(crate) fn begin_native(
    parent: ParentLease,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    permit: SessionPermit,
    launch: NativeLaunch,
) -> DiagnosticSession {
    begin_configured(
        parent,
        connect,
        permit,
        Launch::Native(launch),
        TestFault::None,
    )
}

#[cfg(feature = "native-stream-fixture")]
pub(crate) fn begin_stream(
    parent: ParentLease,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    permit: SessionPermit,
    launch: StreamLaunch,
) -> DiagnosticSession {
    begin_configured(
        parent,
        connect,
        permit,
        Launch::Stream(launch),
        TestFault::None,
    )
}

#[cfg(feature = "native-init-fixture")]
fn native_command(
    launch: NativeLaunch,
    mode: &str,
    extra: &[String],
) -> (Command, Duration, Option<std::sync::mpsc::SyncSender<u32>>) {
    let mut command = Command::new(launch.executable);
    command
        .args([mode, &std::process::id().to_string(), "7", "11"])
        .args(extra)
        .env_clear()
        .env("HOME", launch.home)
        .env("XDG_RUNTIME_DIR", launch.runtime)
        .env("XDG_CONFIG_HOME", launch.config_home)
        .env("PIPEWIRE_CONFIG_NAME", launch.config_file)
        .env("PIPEWIRE_DEBUG", "0")
        .stdout(Stdio::from(launch.control))
        .stderr(Stdio::from(launch.stderr));
    (command, Duration::from_secs(10), Some(launch.announce))
}

fn begin_configured(
    parent: ParentLease,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    permit: SessionPermit,
    launch: Launch,
    fault: TestFault,
) -> DiagnosticSession {
    let authority = parent.authority();
    assert!(
        authority.is_some(),
        "diagnostic requires original common authority"
    );
    let admission = Arc::new(permit);
    let (cancel, cancellation) = watch::channel(false);
    let shared = Arc::new(Shared {
        authority: authority.clone(),
        state: Mutex::new(State {
            status: SessionStatus::AcquiringParent,
            parent: None,
            portal: None,
            actor: None,
        }),
        changed: watch::channel(()).0,
        cancel,
    });
    let work = Owner {
        _authority_guard: AuthorityGuard::new(authority.clone()),
        resources: Some(SessionResources {
            parent,
            portal: None,
            connection: None,
        }),
        shared: shared.clone(),
        cancel: cancellation,
    };
    let (child_tx, child) = watch::channel(None);
    let (startup_tx, startup) = watch::channel(Startup::NotStarted);
    let (work, custody) = SessionCustody::with_admission(
        work.run_child(
            connect,
            launch,
            admission.clone(),
            child_tx,
            startup_tx,
            fault,
        ),
        admission,
        authority.clone(),
    );
    let owner = RetainedTask::spawn_with_authority(work, authority);
    DiagnosticSession {
        shared,
        owner,
        custody,
        child,
        startup,
    }
}

impl Owner {
    async fn run_child(
        mut self,
        connect: impl Future<Output = zbus::Result<Connection>>,
        launch: Launch,
        admission: Arc<SessionPermit>,
        publish_child: watch::Sender<Option<Observation>>,
        publish_startup: watch::Sender<Startup>,
        fault: TestFault,
    ) -> ChildCleanup {
        if let Err(reason) = self.acquire_remote(connect).await {
            return self.child_rollback(reason, Startup::NotStarted).await;
        }
        #[cfg(feature = "native-stream-fixture")]
        if let Launch::Stream(stream) = &launch {
            // Inspect the actual acquired original remote before issuing its
            // import ticket or spawning any helper. Node is correlation only;
            // original authority/currentness and escrow remain authoritative.
            let matches = self
                .resources
                .as_ref()
                .and_then(|r| r.portal.as_ref())
                .is_some_and(|portal| match portal {
                    PortalOwner::Remote(remote) => {
                        remote.stream().node == stream.source_node
                            && stream.source_node != 0
                            && stream.source_node != u32::MAX
                    }
                    _ => false,
                });
            if !matches {
                return self
                    .child_rollback(EndReason::SupervisorFailed, Startup::SetupFailed)
                    .await;
            }
        }
        // Setup is synchronous: original Owner retains all resources until the
        // fixed escrow installation either succeeds or returns the exact bundle.
        let identity =
            ImportIdentity::new(NonZeroU64::new(7).unwrap(), NonZeroU64::new(11).unwrap());
        let ticket = match self.resources.as_mut().and_then(|r| r.portal.as_mut()) {
            Some(PortalOwner::Remote(remote)) => remote.issue_import_ticket(identity),
            _ => Err(PortalError::Cancelled),
        };
        let (ticket, sender, receiver) = match (ticket, import_pair()) {
            (Ok(ticket), Ok((sender, receiver))) => (ticket, sender, receiver),
            _ => {
                return self
                    .child_rollback(EndReason::SupervisorFailed, Startup::SetupFailed)
                    .await
            }
        };
        let (command, deadline, announce_fixture_child) = match launch {
            Launch::Import(executable) => {
                let mut command = Command::new(executable);
                let mode = if matches!(fault, TestFault::StealExactWait) {
                    "exchange"
                } else {
                    "hold-received"
                };
                command
                    .args([mode, &std::process::id().to_string(), "7", "11"])
                    .env_clear()
                    .stdin(receiver.fixture_into_stdio())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                (command, Duration::from_secs(6), None)
            }
            #[cfg(feature = "native-init-fixture")]
            Launch::Native(launch) => {
                let mode = if launch.early {
                    "native-missing"
                } else {
                    "native-object"
                };
                let (mut command, deadline, announce) = native_command(launch, mode, &[]);
                command.stdin(receiver.fixture_into_stdio());
                (command, deadline, announce)
            }
            #[cfg(feature = "native-stream-fixture")]
            Launch::Stream(launch) => {
                let extra = [launch.source_node.to_string(), launch.marker];
                let (mut command, deadline, announce) =
                    native_command(launch.native, "native-stream", &extra);
                command.stdin(receiver.fixture_into_stdio());
                (command, deadline, announce)
            }
        };
        let plan = Plan {
            command,
            deadline,
            announce_fixture_child,
            fault,
        };
        let bundle = PortalChildBundle {
            resources: self.resources.take().expect("actual acquired resources"),
            admission,
            shared: self.shared.clone(),
        };
        let authority = self
            .shared
            .authority
            .clone()
            .expect("diagnostic common authority");
        let (control, mut custody) = match escrow::start(plan, bundle, authority) {
            Ok(started) => started,
            Err(failure) => {
                let reason = self.shared.end(
                    self.shared
                        .recorded_failure()
                        .unwrap_or(EndReason::SupervisorFailed),
                );
                let cleanup = failure.value.cleanup(reason).await;
                return ChildCleanup {
                    startup: Startup::AdmissionFailed,
                    child: None,
                    cleanup: Some(cleanup),
                };
            }
        };
        let mut child = control.observe_child();
        publish_child.send_replace(Some(child.clone()));
        // Independent revoke lives in the preconstructed outer SessionCustody.
        // A forgotten inner guard alone would NOT cancel this real OS owner.
        let startup_work = inline_startup(sender, ticket, &custody, &mut child);
        let startup = tokio::select! {
            biased;
            _ = self.wait_remote() => Startup::Interrupted,
            result = tokio::time::timeout(Duration::from_secs(2), startup_work) => result.unwrap_or(Startup::TimedOut),
        };
        publish_startup.send_replace(startup);
        let observed_reason = if startup == Startup::Queued {
            tokio::select! {
                biased;
                reason = self.wait_remote() => Some(reason),
                _ = child.finished() => None,
            }
        } else {
            None
        };
        let reason = self
            .shared
            .recorded_failure()
            .or(observed_reason)
            .unwrap_or(EndReason::SupervisorFailed);
        let reason = self
            .shared
            .end(self.shared.recorded_failure().unwrap_or(reason));
        control.cancel();
        // Actual engine wait, then fixed-finalizer custody, never fabricated proof.
        let child = child.finished().await;
        custody.wait().await;
        let cleanup = match custody.try_take() {
            Ok(bundle) => Some(bundle.cleanup(reason).await),
            Err(_) => None, // ambiguous wait retains actual bundle and admission
        };
        ChildCleanup {
            startup,
            child: Some(child),
            cleanup,
        }
    }

    async fn child_rollback(mut self, reason: EndReason, startup: Startup) -> ChildCleanup {
        let reason = self
            .shared
            .end(self.shared.recorded_failure().unwrap_or(reason));
        let cleanup = self
            .resources
            .take()
            .expect("rollback resources")
            .cleanup(reason, &self.shared)
            .await;
        ChildCleanup {
            startup,
            child: None,
            cleanup: Some(cleanup),
        }
    }
}

async fn inline_startup(
    mut sender: crate::linux_fd_import::ImportSender,
    ticket: RemoteImportTicket,
    custody: &CleanupObserver<PortalChildBundle>,
    child: &mut Observation,
) -> Startup {
    loop {
        match child.snapshot() {
            ChildState::Starting => {
                child.changed().await;
            }
            ChildState::Running => break,
            _ => return Startup::Interrupted,
        }
    }
    loop {
        match sender.try_arm() {
            Ok(ArmAttempt::Armed(sender)) => {
                return match custody.queue_portal_import(ticket, sender) {
                    Ok(_) => Startup::Queued,
                    Err(_) => Startup::QueueFailed,
                }
            }
            Ok(ArmAttempt::Pending(pending)) => sender = pending,
            Err(_) => return Startup::InvalidArmed,
        }
        tokio::select! {
            _ = child.finished() => return Startup::Interrupted,
            _ = tokio::time::sleep(Duration::from_millis(2)) => {},
        }
    }
}

// Only an isolated diagnostic process may compare exact global counts.
pub(crate) fn admitted_sessions() -> usize {
    SESSION_OUTSTANDING.load(Ordering::Acquire)
}
