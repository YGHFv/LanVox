//! Original production Session owner; finite diagnostic branches remain test-only.
use super::*;
#[cfg(all(test, feature = "fd-import-fixture"))]
use crate::linux_child_escrow as escrow;
use crate::linux_child_escrow::CleanupObserver;
use crate::linux_child_lifetime::{Observation, State as ChildState};
#[cfg(all(test, feature = "fd-import-fixture"))]
use crate::linux_child_lifetime::{Plan, TestFault};
#[cfg(all(test, feature = "fd-import-fixture"))]
use crate::linux_fd_import::ImportIdentity;
use crate::linux_fd_import::{import_pair, ArmAttempt, ArmedSender, ImportQueued};
use crate::linux_portal_request::RemoteImportTicket;
#[cfg(all(test, feature = "fd-import-fixture"))]
use std::num::NonZeroU64;
#[cfg(all(test, feature = "fd-import-fixture"))]
use std::path::PathBuf;
#[cfg(all(test, feature = "fd-import-fixture"))]
use std::process::{Command, Stdio};

#[cfg(all(test, feature = "native-frame-fixture"))]
#[path = "linux_frame_factory.rs"]
mod frame_factory;
#[cfg(all(test, feature = "native-frame-fixture"))]
#[path = "production_noarm_parent.rs"]
pub(crate) mod noarm;
// Explicit diagnostic entry points; a real frame-control caller is a later
// slice. No arbitrary parent/binding/ingress start function is reexported.
#[cfg(all(test, feature = "native-frame-fixture"))]
#[allow(unused_imports)]
pub(crate) use frame_factory::{
    prepare_fixture, prepare_window, FrameError, FrameNativeConfig, FrameProgress, FrameStartError,
    FrameTerminal, PreparationError, PreparedFrame,
};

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
    // Non-authorizing terminal evidence, separate from actual async cleanup.
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub frame_terminal: Option<FrameTerminal>,
}

pub(crate) struct DiagnosticSession {
    shared: Arc<Shared>,
    owner: RetainedTask<ChildCleanup>,
    custody: CustodyObservation,
    child: watch::Receiver<Option<Observation>>,
    startup: watch::Receiver<Startup>,
    #[cfg(all(test, feature = "native-frame-fixture"))]
    frame: watch::Receiver<Option<CleanupObserver<PortalChildBundle>>>,
}
impl DiagnosticSession {
    pub(crate) fn original_cleanup_status(&self) -> OriginalCleanupStatus {
        let cleanup = match self.owner.snapshot() {
            None => return OriginalCleanupStatus::Pending,
            Some(Err(_)) => return OriginalCleanupStatus::Unconfirmed,
            Some(Ok(cleanup)) => cleanup,
        };
        if self.custody.snapshot() != CustodyState::Completed {
            return OriginalCleanupStatus::Unconfirmed;
        }
        let proof = self.shared.cleanup_proof.lock().unwrap();
        let Some((recorded, disposition)) = proof.final_child else {
            return OriginalCleanupStatus::Unconfirmed;
        };
        if recorded != cleanup
            || !Arc::ptr_eq(&proof.identity, &self.shared.receipt_identity)
            || !cleanup
                .cleanup
                .is_some_and(|cleanup| proof.confirms(&self.shared.receipt_identity, &cleanup))
        {
            return OriginalCleanupStatus::Unconfirmed;
        }
        use crate::linux_child_lifetime::{Cause, CleanupReceipt};
        let child_retired = match (disposition, cleanup.child) {
            (ChildDisposition::NotLaunched, None) => true,
            (
                ChildDisposition::OriginalOwnerReturned,
                Some(ChildState::Finished {
                    child,
                    cleanup: CleanupReceipt::ReturnedOk,
                }),
            ) => {
                child.reaped()
                    || (!child.spawned
                        && child.exit.is_none()
                        && child.wait_error.is_none()
                        && !child.kill_attempted
                        && child.kill_error.is_none()
                        && child.kill_raw_error.is_none()
                        && !child.kill_succeeded
                        && matches!(child.cause, Cause::StopRequested | Cause::SpawnFailed))
            }
            _ => false,
        };
        if child_retired {
            OriginalCleanupStatus::OriginalLifecycleComplete
        } else {
            OriginalCleanupStatus::Unconfirmed
        }
    }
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
    // Only named synchronous operations. The real observer never leaves this
    // facade; no endpoint/ingress/ticket or generic try_take is published.
    #[cfg(all(test, feature = "native-frame-fixture"))]
    fn frame_custody(&self) -> Result<CleanupObserver<PortalChildBundle>, FrameError> {
        let custody = self.frame.borrow().clone();
        custody.ok_or(FrameError::Unavailable)
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_poll(&mut self) -> Result<FrameProgress, FrameError> {
        self.frame_custody()?.poll_portal_frame()
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_connect(&mut self) -> Result<FrameProgress, FrameError> {
        self.frame_custody()?.connect_portal_frame()
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn reserve_frame_credit(&mut self) -> Result<FrameProgress, FrameError> {
        self.frame_custody()?.reserve_portal_frame_credit()
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_quiesce(&mut self) -> Result<FrameProgress, FrameError> {
        self.frame_custody()?.quiesce_portal_frame()
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_finish_stop(&mut self) -> Result<FrameProgress, FrameError> {
        self.frame_custody()?.finish_portal_frame_stop()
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
    production_frame: Option<ProductionFrameBinding>,
    admission: Arc<SessionPermit>,
    shared: Arc<Shared>,
    #[cfg(all(test, feature = "native-frame-fixture"))]
    frame: Option<frame_factory::FrameBinding>,
    // Same original bundle retains control through wait/cleanup or quarantine.
    #[cfg(all(test, feature = "native-frame-fixture"))]
    noarm: Option<Arc<Mutex<noarm::NoArmControl>>>,
}
// Opaque concrete wrappers, not generic resource accessors. Factory fields
// and original ticket/ingress never become visible to sibling escrow/callers.
#[cfg(all(test, feature = "native-frame-fixture"))]
pub(crate) struct FrameFormatSnapshot(frame_factory::FrameSnapshot);
#[cfg(all(test, feature = "native-frame-fixture"))]
impl FrameFormatSnapshot {
    pub(crate) fn apply_original_format(&self) -> Result<(), FrameError> {
        self.0.apply_original_format()
    }
}
#[cfg(all(test, feature = "native-frame-fixture"))]
pub(crate) struct FrameReservation(frame_factory::FrameReservation);
#[cfg(all(test, feature = "native-frame-fixture"))]
impl FrameReservation {
    pub(crate) fn reserve_original_buffer(&mut self) -> bool {
        self.0.reserve_original_buffer()
    }
}
#[cfg(all(test, feature = "native-frame-fixture"))]
pub(crate) enum FramePoll {
    Progress(FrameProgress),
    Format(FrameFormatSnapshot),
}
#[cfg(all(test, feature = "native-frame-fixture"))]
pub(crate) struct FrameFailureNotice {
    shared: Arc<Shared>,
    close: Option<frame_factory::FrameSnapshot>,
}
#[cfg(all(test, feature = "native-frame-fixture"))]
impl FrameFailureNotice {
    // Must only run AFTER the original Slot guard has been destroyed.
    pub(crate) fn publish(self) {
        let reason = self
            .shared
            .recorded_failure()
            .unwrap_or(EndReason::SupervisorFailed);
        self.shared.end(reason);
        self.shared.cancel.send_replace(true);
        if let Some(close) = self.close {
            close.close_original();
        }
    }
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

    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_eligibility(&self) -> Result<(), FrameError> {
        self.shared
            .probe_remote_current()
            .map_err(|_| FrameError::Unavailable)?;
        if self.frame.is_none() {
            return Err(FrameError::Unavailable);
        }
        Ok(())
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_unavailable_notice(&self) -> FrameFailureNotice {
        FrameFailureNotice {
            shared: self.shared.clone(),
            close: self
                .frame
                .as_ref()
                .map(frame_factory::FrameBinding::revoked_snapshot),
        }
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_failure_notice(&mut self) -> FrameFailureNotice {
        FrameFailureNotice {
            shared: self.shared.clone(),
            close: self.frame.as_mut().map(frame_factory::FrameBinding::fail),
        }
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_poll_owned(&mut self) -> Result<FramePoll, FrameError> {
        match self.frame.as_mut().ok_or(FrameError::Unavailable)?.poll()? {
            frame_factory::FramePoll::Progress(progress) => Ok(FramePoll::Progress(progress)),
            frame_factory::FramePoll::Format(snapshot) => {
                Ok(FramePoll::Format(FrameFormatSnapshot(snapshot)))
            }
        }
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_connect_owned(&mut self) -> Result<FrameProgress, FrameError> {
        self.frame
            .as_mut()
            .ok_or(FrameError::Unavailable)?
            .connect()
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_reservation_snapshot(
        &self,
    ) -> Result<Option<FrameReservation>, FrameError> {
        self.frame
            .as_ref()
            .ok_or(FrameError::Unavailable)?
            .prepare_reservation()
            .map(|candidate| candidate.map(FrameReservation))
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_install_credit(
        &mut self,
        candidate: &mut FrameReservation,
    ) -> Result<FrameProgress, FrameError> {
        self.frame
            .as_mut()
            .ok_or(FrameError::Unavailable)?
            .install_credit(&mut candidate.0)
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_finish_format(
        &mut self,
        snapshot: &FrameFormatSnapshot,
    ) -> Result<FrameProgress, FrameError> {
        self.frame
            .as_mut()
            .ok_or(FrameError::Unavailable)?
            .finish_format(&snapshot.0)
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_quiesce_owned(&mut self) -> Result<FrameProgress, FrameError> {
        self.frame
            .as_mut()
            .ok_or(FrameError::Unavailable)?
            .quiesce()
    }
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn frame_finish_stop_owned(&mut self) -> Result<FrameProgress, FrameError> {
        self.frame
            .as_mut()
            .ok_or(FrameError::Unavailable)?
            .finish_stop()
    }

    async fn cleanup(self, reason: EndReason) -> SessionCleanup {
        let Self {
            resources,
            production_frame,
            admission,
            shared,
            #[cfg(all(test, feature = "native-frame-fixture"))]
            frame,
            #[cfg(all(test, feature = "native-frame-fixture"))]
            noarm,
        } = self;
        let result = resources.cleanup(reason, &shared).await;
        if let Some(binding) = production_frame.as_ref() {
            let notice = if reason == EndReason::Cancelled {
                binding.original_cancelled_notice()
            } else {
                binding.original_failed_notice()
            };
            // Publish after async cleanup returned, with no custody/Session lock held.
            notice.publish();
        }
        // Keep original ingress/identity/parent endpoint through actual cleanup
        // awaits. Runtime loss retains this same captured work, not a facade.
        #[cfg(all(test, feature = "native-frame-fixture"))]
        drop(frame);
        #[cfg(all(test, feature = "native-frame-fixture"))]
        drop(noarm);
        drop(production_frame); // retain original raw/ticket/channels through actual async cleanup
        drop(admission); // after actual async cleanup, never just after try_take
        result
    }
}

// Test caller reserves BEFORE real GTK dispatcher and connector creation. The
// opaque permit cannot be forged. Same parent/portal acquisition/cleanup runs.
#[cfg(all(test, feature = "fd-import-fixture"))]
pub(crate) fn begin(
    parent: ParentLease,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    permit: SessionPermit,
    executable: PathBuf,
    fault: TestFault,
) -> DiagnosticSession {
    begin_configured(parent, connect, permit, Launch::Import(executable), fault)
}

#[cfg(all(test, feature = "native-init-fixture"))]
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

#[cfg(all(test, feature = "native-stream-fixture"))]
pub(crate) struct StreamLaunch {
    pub native: NativeLaunch,
    pub source_node: u32,
    pub marker: String,
}

enum Launch {
    Production(Box<ProductionLaunch>),
    #[cfg(all(test, feature = "fd-import-fixture"))]
    Import(PathBuf),
    #[cfg(all(test, feature = "native-init-fixture"))]
    Native(NativeLaunch),
    #[cfg(all(test, feature = "native-stream-fixture"))]
    Stream(StreamLaunch),
    #[cfg(all(test, feature = "native-frame-fixture"))]
    Frame(Box<frame_factory::FrameLaunch>),
    #[cfg(all(test, feature = "native-frame-fixture"))]
    NativeNoArm(Box<noarm::NoArmLaunch>),
}

impl Launch {
    #[cfg(all(test, feature = "native-frame-fixture"))]
    fn with_frame_publisher(
        mut self,
        publisher: watch::Sender<Option<CleanupObserver<PortalChildBundle>>>,
    ) -> Self {
        if let Self::Frame(frame) = &mut self {
            frame.publisher = Some(publisher);
        }
        self
    }
    #[cfg(all(test, feature = "native-stream-fixture"))]
    fn source_node(&self) -> Option<u32> {
        match self {
            Self::Stream(stream) => Some(stream.source_node),
            #[cfg(all(test, feature = "native-frame-fixture"))]
            Self::Frame(frame) => Some(frame.source_node),
            _ => None,
        }
    }
}

#[cfg(all(test, feature = "native-init-fixture"))]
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

#[cfg(all(test, feature = "native-stream-fixture"))]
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

#[cfg(all(test, feature = "native-init-fixture"))]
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
    #[cfg(all(test, feature = "fd-import-fixture"))] fault: TestFault,
) -> DiagnosticSession {
    let authority = parent.authority();
    assert!(
        authority.is_some(),
        "diagnostic requires original common authority"
    );
    let admission = Arc::new(permit);
    let (cancel, cancellation) = watch::channel(false);
    let receipt_identity = admission.receipt_identity.clone();
    let shared = Arc::new(Shared {
        cleanup_proof: Mutex::new(SessionProof::new(receipt_identity.clone())),
        receipt_identity,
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
    #[cfg(all(test, feature = "native-frame-fixture"))]
    let (frame_tx, frame) = watch::channel(None);
    #[cfg(all(test, feature = "native-frame-fixture"))]
    let launch = launch.with_frame_publisher(frame_tx);
    let (work, custody) = SessionCustody::with_admission(
        work.run_child(
            connect,
            launch,
            admission.clone(),
            child_tx,
            startup_tx,
            #[cfg(all(test, feature = "fd-import-fixture"))]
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
        #[cfg(all(test, feature = "native-frame-fixture"))]
        frame,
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
        #[cfg(all(test, feature = "fd-import-fixture"))] fault: TestFault,
    ) -> ChildCleanup {
        if let Err(reason) = self.acquire_remote(connect).await {
            let result = self.child_rollback(reason, Startup::NotStarted).await;
            // Launch owns the original frame binding and both control endpoints
            // throughout actual rollback awaits, before any child exists.
            drop(launch);
            return result;
        }
        #[cfg(all(test, feature = "native-stream-fixture"))]
        if let Some(source_node) = launch.source_node() {
            // Inspect the actual acquired original remote before issuing its
            // import ticket or spawning any helper. Node is correlation only;
            // original authority/currentness and escrow remain authoritative.
            let matches = self
                .resources
                .as_ref()
                .and_then(|r| r.portal.as_ref())
                .is_some_and(|portal| match portal {
                    PortalOwner::Remote(remote) => {
                        remote.stream().node == source_node
                            && source_node != 0
                            && source_node != u32::MAX
                    }
                    _ => false,
                });
            if !matches {
                let result = self
                    .child_rollback(EndReason::SupervisorFailed, Startup::SetupFailed)
                    .await;
                drop(launch);
                return result;
            }
        }

        match launch {
            Launch::Production(launch) => {
                self.run_production_acquired(*launch, admission, publish_child, publish_startup)
                    .await
            }
            #[cfg(all(test, feature = "fd-import-fixture"))]
            other => {
                self.run_finite_acquired(other, admission, publish_child, publish_startup, fault)
                    .await
            }
        }
    }

    #[cfg(all(test, feature = "fd-import-fixture"))]
    async fn run_finite_acquired(
        mut self,
        launch: Launch,
        admission: Arc<SessionPermit>,
        publish_child: watch::Sender<Option<Observation>>,
        publish_startup: watch::Sender<Startup>,
        fault: TestFault,
    ) -> ChildCleanup {
        // Diagnostic source is read ONLY from the acquired original remote.
        // Failure keeps Launch and parent/FD bundle through original rollback.
        #[cfg(all(test, feature = "native-frame-fixture"))]
        let noarm_source = if matches!(&launch, Launch::NativeNoArm(_)) {
            let source = self
                .resources
                .as_ref()
                .and_then(|r| r.portal.as_ref())
                .and_then(|portal| match portal {
                    PortalOwner::Remote(remote) => Some(remote.stream().node),
                    _ => None,
                });
            match source.filter(|source| (1..=i32::MAX as u32).contains(source)) {
                Some(source) => Some(source),
                None => {
                    let result = self
                        .child_rollback(EndReason::SupervisorFailed, Startup::SetupFailed)
                        .await;
                    drop(launch);
                    return result;
                }
            }
        } else {
            None
        };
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
                let result = self
                    .child_rollback(EndReason::SupervisorFailed, Startup::SetupFailed)
                    .await;
                drop(launch);
                return result;
            }
        };
        #[cfg(all(test, feature = "native-frame-fixture"))]
        let mut frame_binding = None;
        #[cfg(all(test, feature = "native-frame-fixture"))]
        let mut frame_publisher = None;
        #[cfg(all(test, feature = "native-frame-fixture"))]
        let mut noarm_control = None;
        let (command, deadline, announce_fixture_child) = match launch {
            Launch::Production(_) => unreachable!("handled before original finite path"),
            #[cfg(all(test, feature = "native-frame-fixture"))]
            Launch::NativeNoArm(launch) => {
                let (command, deadline, announce, original_control) = (*launch).command(
                    noarm_source.expect("acquired original noarm source"),
                    receiver,
                );
                noarm_control = Some(original_control);
                (command, deadline, announce)
            }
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
            #[cfg(all(test, feature = "native-init-fixture"))]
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
            #[cfg(all(test, feature = "native-stream-fixture"))]
            Launch::Stream(launch) => {
                let extra = [launch.source_node.to_string(), launch.marker];
                let (mut command, deadline, announce) =
                    native_command(launch.native, "native-stream", &extra);
                command.stdin(receiver.fixture_into_stdio());
                (command, deadline, announce)
            }
            #[cfg(all(test, feature = "native-frame-fixture"))]
            Launch::Frame(launch) => {
                let launch = *launch;
                let extra = [launch.source_node.to_string(), launch.marker];
                let (mut command, deadline, announce) =
                    native_command(launch.native, "native-frame", &extra);
                command.stdin(receiver.fixture_into_stdio());
                frame_binding = Some(launch.binding);
                frame_publisher = launch.publisher;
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
            production_frame: None,
            #[cfg(all(test, feature = "native-frame-fixture"))]
            frame: frame_binding,
            #[cfg(all(test, feature = "native-frame-fixture"))]
            noarm: noarm_control,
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
                return self.shared.record_child(
                    ChildCleanup {
                        startup: Startup::AdmissionFailed,
                        child: None,
                        cleanup: Some(cleanup),
                        #[cfg(all(test, feature = "native-frame-fixture"))]
                        frame_terminal: None,
                    },
                    ChildDisposition::NotLaunched,
                );
            }
        };
        #[cfg(all(test, feature = "native-frame-fixture"))]
        if let Some(publisher) = frame_publisher {
            publisher.send_replace(Some(custody.clone()));
        }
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
        #[cfg(all(test, feature = "native-frame-fixture"))]
        let mut frame_terminal = None;
        let cleanup = match custody.try_take() {
            Ok(bundle) => {
                #[cfg(all(test, feature = "native-frame-fixture"))]
                let mut bundle = bundle;
                #[cfg(all(test, feature = "native-frame-fixture"))]
                {
                    frame_terminal = bundle
                        .frame
                        .as_mut()
                        .map(|frame| frame.terminal_after_wait(child));
                }
                // Terminal diagnostic failure never skips the original cleanup.
                Some(bundle.cleanup(reason).await)
            }
            Err(_) => None, // ambiguous wait retains actual bundle and admission
        };
        self.shared.record_child(
            ChildCleanup {
                startup,
                child: Some(child),
                cleanup,
                #[cfg(all(test, feature = "native-frame-fixture"))]
                frame_terminal,
            },
            ChildDisposition::OriginalOwnerReturned,
        )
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
        self.shared.record_child(
            ChildCleanup {
                startup,
                child: None,
                cleanup: Some(cleanup),
                #[cfg(all(test, feature = "native-frame-fixture"))]
                frame_terminal: None,
            },
            ChildDisposition::NotLaunched,
        )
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
        match sender.try_original_arm() {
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

// Insert inside original Session child, not a second portal/OS child engine.
use crate::linux_child_lifetime::{
    CloseOriginal, DriverAccess, ParentError as ProductionParentError, ProductionFrameBinding,
    ProductionLaunch,
};

impl PortalChildBundle {
    pub(crate) fn production_source_node(&self) -> Result<u32, ProductionParentError> {
        self.shared
            .probe_remote_current()
            .map_err(|_| ProductionParentError::Unavailable)?;
        match self.resources.portal.as_ref() {
            Some(PortalOwner::Remote(remote)) => {
                let node = remote.stream().node;
                if node == 0 || node > i32::MAX as u32 {
                    return Err(ProductionParentError::Protocol);
                }
                Ok(node)
            }
            _ => Err(ProductionParentError::Unavailable),
        }
    }
    pub(crate) fn production_original_authority(&self) -> CaptureAuthority {
        self.shared
            .authority
            .clone()
            .expect("actual original production authority")
    }
    pub(crate) fn install_production_binding(
        &mut self,
        binding: ProductionFrameBinding,
        access: &DriverAccess,
    ) -> Result<(), ProductionParentError> {
        self.production_source_node()?;
        if self.production_frame.is_some() {
            return Err(ProductionParentError::Protocol);
        }
        binding.assert_driver(access)?;
        self.production_frame = Some(binding);
        Ok(())
    }
    pub(crate) fn production_binding_for_driver(
        &mut self,
        access: &DriverAccess,
    ) -> Result<&mut ProductionFrameBinding, ProductionParentError> {
        self.production_source_node()?;
        let binding = self
            .production_frame
            .as_mut()
            .ok_or(ProductionParentError::Unavailable)?;
        binding.assert_driver(access)?;
        Ok(binding)
    }
    pub(crate) fn production_stop_once(
        &mut self,
        access: &DriverAccess,
    ) -> Result<(), ProductionParentError> {
        // No source/capability probe: terminal Stop after revocation only. Exact
        // sealed binding identity is checked inside the concrete operation.
        self.production_frame
            .as_mut()
            .ok_or(ProductionParentError::Unavailable)?
            .stop_once(access)
    }
    pub(crate) fn production_fail(&mut self, access: &DriverAccess) -> Option<CloseOriginal> {
        // Revoked capability cannot authorize a new operation. This only emits
        // original terminal close after Slot and keeps original pending custody.
        self.production_frame
            .as_mut()
            .and_then(|binding| binding.fail(access).ok())
    }
}

pub(crate) fn begin_production(
    parent: ParentLease,
    permit: SessionPermit,
    launch: ProductionLaunch,
) -> DiagnosticSession {
    begin_configured(
        parent,
        zbus::Connection::session(),
        permit,
        Launch::Production(Box::new(launch)),
        #[cfg(all(test, feature = "fd-import-fixture"))]
        TestFault::None,
    )
}

impl Owner {
    async fn run_production_acquired(
        mut self,
        launch: ProductionLaunch,
        admission: Arc<SessionPermit>,
        publish_child: watch::Sender<Option<Observation>>,
        publish_startup: watch::Sender<Startup>,
    ) -> ChildCleanup {
        let identity = launch.import_identity();
        let ticket = match self.resources.as_mut().and_then(|r| r.portal.as_mut()) {
            Some(PortalOwner::Remote(remote)) => remote.issue_import_ticket(identity),
            _ => Err(PortalError::Cancelled),
        };
        let (ticket, sender, receiver) = match (ticket, import_pair()) {
            (Ok(ticket), Ok((sender, receiver))) => (ticket, sender, receiver),
            _ => {
                let result = self
                    .child_rollback(EndReason::SupervisorFailed, Startup::SetupFailed)
                    .await;
                drop(launch);
                return result;
            }
        };
        let bundle = PortalChildBundle {
            resources: self
                .resources
                .take()
                .expect("actual original acquired resources"),
            admission,
            shared: self.shared.clone(),
            production_frame: None,
            #[cfg(all(test, feature = "native-frame-fixture"))]
            frame: None,
            #[cfg(all(test, feature = "native-frame-fixture"))]
            noarm: None,
        };
        let (mut driver, mut custody) = match launch.install_original(bundle, receiver) {
            Ok(started) => started,
            Err(bundle) => {
                let reason = self.shared.end(EndReason::SupervisorFailed);
                let cleanup = (*bundle).cleanup(reason).await;
                return self.shared.record_child(
                    ChildCleanup {
                        startup: Startup::AdmissionFailed,
                        child: None,
                        cleanup: Some(cleanup),
                        #[cfg(all(test, feature = "native-frame-fixture"))]
                        frame_terminal: None,
                    },
                    ChildDisposition::NotLaunched,
                );
            }
        };
        let mut child = driver.observe();
        publish_child.send_replace(Some(child.clone()));
        let startup_work = inline_startup(sender, ticket, &custody, &mut child);
        let startup = tokio::select! {
            biased;
            _ = self.wait_remote() => Startup::Interrupted,
            result = tokio::time::timeout(Duration::from_secs(2), startup_work) => result.unwrap_or(Startup::TimedOut),
        };
        publish_startup.send_replace(startup);
        let observed = if startup == Startup::Queued {
            tokio::select! {
                biased;
                reason = self.wait_remote() => Some(reason),
                _ = child.finished() => None,
                _ = driver.drive() => None,
            }
        } else {
            None
        };
        let reason = self
            .shared
            .recorded_failure()
            .or(observed)
            .unwrap_or(EndReason::SupervisorFailed);
        let reason = self.shared.end(reason);
        driver.cancel();
        let child = child.finished().await;
        custody.wait().await;
        let cleanup = match custody.try_take() {
            // Original bundle/ingress/binding and admission stay through actual
            // portal actor/connection/parent cleanup, not protocol terminal.
            Ok(bundle) => Some(bundle.cleanup(reason).await),
            Err(_) => None,
        };
        drop(driver);
        self.shared.record_child(
            ChildCleanup {
                startup,
                child: Some(child),
                cleanup,
                #[cfg(all(test, feature = "native-frame-fixture"))]
                frame_terminal: None,
            },
            ChildDisposition::OriginalOwnerReturned,
        )
    }
}
