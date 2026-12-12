//! ScreenCast protocol precursor. No connection is made until a caller supplies
//! a dedicated connection; this module is not wired to desktop commands.
// The private adapter is deliberately compiled on Linux before manager integration.
#![allow(dead_code)]

use std::collections::HashMap;
use std::future::{poll_fn, Future};
use std::num::NonZeroUsize;
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use zbus::export::futures_core::Stream;
use zbus::{
    Connection, MatchRule, Message, MessageStream, ObjectPath, OwnedObjectPath, OwnedVariant,
    Variant,
};

use super::linux_capture_authority::{self as authority, AuthorityFuture, AuthorityGuard};
use super::linux_retained_task::RetainedTask;
use lanvox_video::CaptureAuthority;

#[path = "linux_portal_cleanup_evidence.rs"]
mod cleanup_evidence;
#[path = "linux_portal_cleanup_proof.rs"]
mod cleanup_proof;
use cleanup_evidence::{
    CleanupEvidence, CloseAttempt, CloseStatus, MethodEvidence, ResponseEvidence, SessionEvidence,
};
use cleanup_proof::CallKey;
pub(crate) use cleanup_proof::CleanupProof;

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";
const DBUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const MAX_BODY: usize = 65536;
const METHOD_TIMEOUT: Duration = Duration::from_secs(15);
const INTERACTION_TIMEOUT: Duration = Duration::from_secs(300);
static NEXT_OPERATION: AtomicU64 = AtomicU64::new(1);
type Results = HashMap<String, OwnedVariant>;
type MethodTask = JoinHandle<Result<Message, PortalError>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PortalError {
    Cancelled,
    Unavailable,
    Protocol,
    SessionClosed,
    OwnerChanged,
    Disconnected,
    TimedOut,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PortalStream {
    pub node: u32,
    pub serial: Option<u64>,
    /// Compositor coordinates, never a negotiated native pixel size.
    pub compositor_size: Option<(i32, i32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PortalStatus {
    Pending,
    Ready(PortalStream),
    Ended(PortalError),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CleanupOutcome {
    pub session_closed: bool,
    pub request_closed: bool,
    pub client_disconnected: bool,
    /// Local dispatched method future completed; not proof of remote closure.
    pub method_settled: bool,
    /// Original Owner observations only. None is unknown, not no resources.
    /// Compact projection only; original sealed proof is required to classify.
    pub evidence: Option<CleanupEvidence>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Acquisition {
    Descriptor,
    Remote,
}

// One unpublished application resource, never cloned into status snapshots.
struct RemoteResource {
    operation: u64,
    stream: PortalStream,
    fd: OwnedFd,
}

struct Shared {
    changed: watch::Sender<()>,
    status: PortalStatus,
    revoked: bool,
    remote: Option<RemoteResource>,
}

/// Dropping this handle requests cancellation; the retained owner task continues
/// bounded cleanup. Only stop_and_wait acknowledges the joined local owner.
pub(super) struct OwnedScreenCast {
    authority: Option<CaptureAuthority>,
    id: u64,
    acquisition: Acquisition,
    shared: Arc<Mutex<Shared>>,
    cancel: watch::Sender<bool>,
    task: Option<JoinHandle<CleanupOutcome>>,
    completion: ActorCompletion,
    cleanup_proof: CleanupProof,
}

impl OwnedScreenCast {
    /// The connection must be dedicated to this operation. Teardown closes it,
    /// including any caller-retained clones. Parent export lifetime stays outside.
    pub fn start(connection: Connection, parent: String) -> Result<Self, PortalError> {
        Self::start_with(connection, parent, Acquisition::Descriptor)
    }

    /// Ready is published only after OpenPipeWireRemote returns an owned FD.
    /// This does not connect to PipeWire or establish native capture readiness.
    pub fn start_remote(connection: Connection, parent: String) -> Result<Self, PortalError> {
        Self::start_with(connection, parent, Acquisition::Remote)
    }

    pub fn start_remote_with_authority(
        connection: Connection,
        parent: String,
        authority: Option<CaptureAuthority>,
    ) -> Result<Self, PortalError> {
        Self::start_with_authority(connection, parent, Acquisition::Remote, authority)
    }

    fn start_with(
        connection: Connection,
        parent: String,
        acquisition: Acquisition,
    ) -> Result<Self, PortalError> {
        Self::start_with_authority(connection, parent, acquisition, None)
    }

    fn start_with_authority(
        connection: Connection,
        parent: String,
        acquisition: Acquisition,
        authority: Option<CaptureAuthority>,
    ) -> Result<Self, PortalError> {
        let guard = AuthorityGuard::new(authority.clone());
        if !authority::current(&authority) {
            return Err(PortalError::Cancelled);
        }
        if parent.len() > 512
            || !(parent.starts_with("x11:") || parent.starts_with("wayland:"))
            || parent
                .split_once(':')
                .is_none_or(|(_, value)| value.is_empty())
            || parent.contains('\0')
        {
            return Err(PortalError::Protocol);
        }
        let id = NEXT_OPERATION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| PortalError::Unavailable)?;
        let shared = Arc::new(Mutex::new(Shared {
            changed: watch::channel(()).0,
            status: PortalStatus::Pending,
            revoked: false,
            remote: None,
        }));
        let (cancel, receiver) = watch::channel(false);
        let state = shared.clone();
        let actor_authority = authority.clone();
        let cleanup_proof = CleanupProof::new(id);
        let actor_proof = cleanup_proof.clone();
        let (task, completion) = spawn_observed_actor_with_authority(
            async move {
                let mut owner = Owner::new_with_authority(
                    connection,
                    receiver,
                    state,
                    id,
                    acquisition,
                    actor_authority,
                );
                owner.cleanup_proof = actor_proof;
                let result = owner.run(parent).await;
                if let Err(reason) = result {
                    owner.revoke(reason);
                }
                owner.cleanup().await
            },
            authority.clone(),
        );
        guard.disarm();
        Ok(Self {
            authority,
            id,
            acquisition,
            shared,
            cancel,
            task: Some(task),
            completion,
            cleanup_proof,
        })
    }

    pub(super) fn cleanup_proof(&self) -> CleanupProof {
        self.cleanup_proof.clone()
    }

    pub fn observe_completion(&self) -> ActorCompletion {
        self.completion.clone()
    }

    pub fn observe(&self) -> PortalObservation {
        PortalObservation::new_with_authority(self.shared.clone(), self.authority.clone())
    }

    pub fn status(&self) -> PortalStatus {
        self.shared.lock().unwrap().status.clone()
    }
    pub fn is_current(&self) -> bool {
        !self.shared.lock().unwrap().revoked && authority::current(&self.authority)
    }
    pub fn cancel(&self) {
        authority::invalidate(&self.authority);
        let mut state = self.shared.lock().unwrap();
        // Synchronous cancellation owns only an unclaimed slot. A transferred
        // FD belongs to its recipient, which must stop/drop its native owner.
        drop(state.remote.take());
        if !state.revoked {
            state.revoked = true;
            state.status = PortalStatus::Ended(PortalError::Cancelled);
        }
        state.changed.send_replace(());
        self.cancel.send_replace(true);
    }

    /// Consumes this operation, including on failure/Pending. Poll status first.
    /// Success transfers both the one owned descriptor and its original lease.
    pub fn try_into_remote(self) -> Result<OwnedPortalRemote, PortalError> {
        self.try_into_remote_retained().map_err(|(owner, error)| {
            drop(owner);
            error
        })
    }

    /// A supervisor must retain the original join handle even on a racing
    /// cancellation/Closed failure. No descriptor is exposed on either branch.
    pub fn try_into_remote_retained(self) -> Result<OwnedPortalRemote, (Self, PortalError)> {
        match self.take_remote_resource() {
            Ok(resource) => Ok(OwnedPortalRemote {
                fd: Some(resource.fd),
                stream: resource.stream,
                lease: Some(self),
                import: RemoteImportState::new(),
            }),
            Err(error) => Err((self, error)),
        }
    }

    fn take_remote_resource(&self) -> Result<RemoteResource, PortalError> {
        let mut state = self.shared.lock().unwrap();
        if let PortalStatus::Ended(reason) = &state.status {
            return Err(*reason);
        }
        if !authority::current(&self.authority) || state.revoked || *self.cancel.borrow() {
            return Err(PortalError::Cancelled);
        }
        if self.acquisition != Acquisition::Remote {
            return Err(PortalError::Protocol);
        }
        let PortalStatus::Ready(stream) = &state.status else {
            return Err(PortalError::Unavailable);
        };
        let resource = state.remote.as_ref().ok_or(PortalError::Protocol)?;
        if resource.operation != self.id || &resource.stream != stream {
            return Err(PortalError::Protocol);
        }
        state.remote.take().ok_or(PortalError::Protocol)
    }

    /// Requires the live Tokio runtime used by this operation. Revokes before
    /// returning; dropping or cancelling a receipt waiter cannot abort cleanup.
    pub fn retained_stop(self) -> RetainedTask<PortalJoinOutcome> {
        self.cancel();
        let authority = self.authority.clone();
        RetainedTask::spawn_with_authority(self.stop_and_wait_joined(), authority)
    }

    pub(super) async fn stop_and_wait_joined(mut self) -> PortalJoinOutcome {
        self.cancel();
        match self.task.take().expect("owned cleanup task").await {
            Ok(outcome) => PortalJoinOutcome::Joined(outcome),
            Err(_) => PortalJoinOutcome::ActorFailed,
        }
    }

    pub async fn stop_and_wait(self) -> CleanupOutcome {
        match self.stop_and_wait_joined().await {
            PortalJoinOutcome::Joined(outcome) => outcome,
            PortalJoinOutcome::ActorFailed => CleanupOutcome::default(),
        }
    }
}
impl Drop for OwnedScreenCast {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Used by the real actor and ordinary lifecycle tests; there is no alternate
/// test-only completion implementation.
fn spawn_observed_actor(
    work: impl Future<Output = CleanupOutcome> + Send + 'static,
) -> (JoinHandle<CleanupOutcome>, ActorCompletion) {
    spawn_observed_actor_with_authority(work, None)
}

fn spawn_observed_actor_with_authority(
    work: impl Future<Output = CleanupOutcome> + Send + 'static,
    authority: Option<CaptureAuthority>,
) -> (JoinHandle<CleanupOutcome>, ActorCompletion) {
    let (sender, changes) = watch::channel(());
    let task = tokio::spawn(AuthorityFuture::new(authority, work, sender));
    (task, ActorCompletion { changes })
}

/// Closure of this actor-owned sender is a termination observation only.
/// It may be observed during unwinding/cancellation, before task join. It never
/// acknowledges cleanup; only stop_and_wait_joined awaits the actual handle.
#[derive(Clone)]
pub(super) struct ActorCompletion {
    changes: watch::Receiver<()>,
}

impl ActorCompletion {
    pub fn is_running(&self) -> bool {
        self.changes.has_changed().is_ok()
    }

    pub async fn terminated(&mut self) {
        while self.changes.changed().await.is_ok() {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PortalJoinOutcome {
    Joined(CleanupOutcome),
    /// The handle was awaited and returned JoinError; no cleanup is asserted.
    ActorFailed,
}

/// State observation without cancellation or descriptor access. Subscribe first,
/// then inspect status; changes can coalesce and do not extend authorization.
#[derive(Clone)]
pub(super) struct PortalObservation {
    authority: Option<CaptureAuthority>,
    shared: Arc<Mutex<Shared>>,
    changes: watch::Receiver<()>,
}

impl PortalObservation {
    fn new(shared: Arc<Mutex<Shared>>) -> Self {
        Self::new_with_authority(shared, None)
    }

    fn new_with_authority(shared: Arc<Mutex<Shared>>, authority: Option<CaptureAuthority>) -> Self {
        let changes = shared.lock().unwrap().changed.subscribe();
        Self {
            shared,
            changes,
            authority,
        }
    }

    pub fn status(&self) -> PortalStatus {
        self.shared.lock().unwrap().status.clone()
    }

    pub fn is_current(&self) -> bool {
        !self.shared.lock().unwrap().revoked && authority::current(&self.authority)
    }

    // Original portal reason/admission only, for composite reason precedence.
    // This never authorizes a frame or transfers a descriptor.
    pub fn original_current(&self) -> bool {
        !self.shared.lock().unwrap().revoked
    }

    /// Always re-read authoritative state after notification; hold no watch
    /// read guard while acquiring Shared. This is not a cleanup/join receipt.
    /// Read status before waiting and stop on Ended: a new subscriber to an
    /// already terminal operation has no future transition to wait for. This
    /// observer retains Shared's sender, so closure cannot signal actor panic.
    pub async fn changed(&mut self) -> PortalStatus {
        let _ = self.changes.changed().await;
        self.status()
    }
}

/// A single FD coupled to its portal session lease. Neither Clone nor a bare-FD
/// escape is provided. A future native owner must consume this entire wrapper.
pub(super) struct OwnedPortalRemote {
    fd: Option<OwnedFd>,
    stream: PortalStream,
    lease: Option<OwnedScreenCast>,
    import: RemoteImportState,
}

struct RemoteImportState {
    identity: Arc<()>,
    issued: bool,
    attempted: bool,
    correlation: Option<super::linux_fd_import::ImportIdentity>,
}
impl RemoteImportState {
    fn new() -> Self {
        Self {
            identity: Arc::new(()),
            issued: false,
            attempted: false,
            correlation: None,
        }
    }
}

// Correlation and original remote identity only; never owns a descriptor.
pub(super) struct RemoteImportTicket {
    identity: Arc<()>,
    correlation: super::linux_fd_import::ImportIdentity,
}
impl OwnedPortalRemote {
    pub(super) fn cleanup_proof(&self) -> CleanupProof {
        self.lease
            .as_ref()
            .expect("original remote lease")
            .cleanup_proof()
    }
    pub(super) fn issue_import_ticket(
        &mut self,
        correlation: super::linux_fd_import::ImportIdentity,
    ) -> Result<RemoteImportTicket, PortalError> {
        if self.import.issued || !self.is_current() || !self.observe_completion().is_running() {
            return Err(PortalError::Cancelled);
        }
        self.import.issued = true;
        self.import.correlation = Some(correlation);
        Ok(RemoteImportTicket {
            identity: self.import.identity.clone(),
            correlation,
        })
    }

    pub(super) fn queue_import(
        &mut self,
        ticket: RemoteImportTicket,
        sender: super::linux_fd_import::ArmedSender,
    ) -> Result<super::linux_fd_import::ImportQueued, super::linux_fd_import::ImportError> {
        use super::linux_fd_import::ImportError;
        use std::os::fd::AsFd;
        if !self.import.issued || self.import.attempted {
            return Err(ImportError::InvalidRecord);
        }
        // Every attempt is consumed, including a wrong identity or revocation.
        self.import.attempted = true;
        if !Arc::ptr_eq(&self.import.identity, &ticket.identity)
            || self.import.correlation != Some(ticket.correlation)
            || !self.is_current()
            || !self.observe_completion().is_running()
        {
            return Err(ImportError::InvalidRecord);
        }
        let resource = self.fd.as_ref().ok_or(ImportError::InvalidDescriptors)?;
        sender.queue_borrowed(ticket.correlation, resource.as_fd())
    }
}

impl OwnedPortalRemote {
    pub fn observe_completion(&self) -> ActorCompletion {
        self.lease
            .as_ref()
            .expect("owned portal lease")
            .observe_completion()
    }

    /// Drops the owned FD and revokes before spawning retained cleanup. Keep a
    /// receipt clone to retry waiting after cancellation. Requires live Tokio.
    pub fn retained_stop(mut self) -> RetainedTask<PortalJoinOutcome> {
        self.cancel();
        let authority = self
            .lease
            .as_ref()
            .and_then(|lease| lease.authority.clone());
        RetainedTask::spawn_with_authority(self.stop_and_wait_joined(), authority)
    }

    pub(super) async fn stop_and_wait_joined(mut self) -> PortalJoinOutcome {
        self.cancel();
        self.lease
            .take()
            .expect("owned portal lease")
            .stop_and_wait_joined()
            .await
    }

    pub fn observe(&self) -> PortalObservation {
        self.lease.as_ref().expect("owned portal lease").observe()
    }

    pub fn stream(&self) -> &PortalStream {
        &self.stream
    }

    pub fn status(&self) -> PortalStatus {
        self.lease.as_ref().expect("owned portal lease").status()
    }

    pub fn is_current(&self) -> bool {
        self.lease.as_ref().is_some_and(OwnedScreenCast::is_current)
    }

    pub fn cancel(&mut self) {
        if let Some(lease) = &self.lease {
            authority::invalidate(&lease.authority);
        }
        drop(self.fd.take());
        if let Some(lease) = &self.lease {
            lease.cancel();
        }
    }

    /// Drops this wrapper's FD before waiting for the local portal actor.
    /// The outcome is not an acknowledgement of a native PipeWire thread join.
    pub async fn stop_and_wait(mut self) -> CleanupOutcome {
        self.cancel();
        self.lease
            .take()
            .expect("owned portal lease")
            .stop_and_wait()
            .await
    }
}

impl Drop for OwnedPortalRemote {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct Owner {
    authority: Option<CaptureAuthority>,
    connection: Connection,
    cancel: watch::Receiver<bool>,
    shared: Arc<Mutex<Shared>>,
    id: u64,
    acquisition: Acquisition,
    unique_owner: Option<String>,
    signals: Option<MessageStream>,
    changes: Option<MessageStream>,
    session: Option<OwnedObjectPath>,
    request: Option<OwnedObjectPath>,
    response: Option<(u32, Results)>,
    response_seen: bool,
    session_closed: bool,
    method: Option<MethodTask>,
    owner_setup_changed: bool,
    reason: Option<PortalError>,
    version: u32,
    evidence: CleanupEvidence,
    cleanup_proof: CleanupProof,
    request_stage: Option<usize>,
    method_stage: Option<usize>,
    response_evidence_envelope: bool,
}

impl Drop for Owner {
    fn drop(&mut self) {
        authority::invalidate(&self.authority);
    }
}

impl Owner {
    fn new(
        connection: Connection,
        cancel: watch::Receiver<bool>,
        shared: Arc<Mutex<Shared>>,
        id: u64,
        acquisition: Acquisition,
    ) -> Self {
        Self::new_with_authority(connection, cancel, shared, id, acquisition, None)
    }

    fn new_with_authority(
        connection: Connection,
        cancel: watch::Receiver<bool>,
        shared: Arc<Mutex<Shared>>,
        id: u64,
        acquisition: Acquisition,
        authority: Option<CaptureAuthority>,
    ) -> Self {
        Self {
            authority,
            connection,
            cancel,
            shared,
            id,
            acquisition,
            unique_owner: None,
            signals: None,
            changes: None,
            session: None,
            request: None,
            response: None,
            response_seen: false,
            session_closed: false,
            method: None,
            owner_setup_changed: false,
            reason: None,
            version: 0,
            evidence: CleanupEvidence::initial(id),
            cleanup_proof: CleanupProof::new(id),
            request_stage: None,
            method_stage: None,
            response_evidence_envelope: false,
        }
    }
    fn record_method_join(
        &mut self,
        stage: usize,
        result: &Result<Result<Message, PortalError>, tokio::task::JoinError>,
    ) {
        self.evidence.methods[stage] = match result {
            Ok(Ok(_)) => MethodEvidence::JoinedReturn,
            Ok(Err(_)) => MethodEvidence::JoinedFailure,
            Err(_) => MethodEvidence::JoinFailed,
        };
    }
    fn revoke(&mut self, reason: PortalError) {
        self.evidence.protocol_conflict |= reason == PortalError::Protocol;
        authority::invalidate(&self.authority);
        self.reason.get_or_insert(reason);
        let mut state = self.shared.lock().unwrap();
        drop(state.remote.take());
        if !state.revoked {
            state.revoked = true;
            state.status = PortalStatus::Ended(reason);
        }
        state.changed.send_replace(());
    }
    fn cancelled(&self) -> bool {
        // Release the watch read guard before taking Shared: cancel() holds
        // Shared while updating the watch value, so reverse nesting can block.
        let cancelled = *self.cancel.borrow();
        !authority::current(&self.authority) || cancelled || self.shared.lock().unwrap().revoked
    }

    async fn run(&mut self, parent: String) -> Result<(), PortalError> {
        if self.cancelled() {
            return Err(PortalError::Cancelled);
        }
        // Register owner changes before resolving the well-known name.
        let changes = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(DBUS)
            .path(DBUS_PATH)
            .interface(DBUS)
            .member("NameOwnerChanged")
            .arg(0, SERVICE)
            .build()
            .map_err(|_| PortalError::Protocol)?;
        let connection = self.connection.clone();
        self.changes = Some(
            self.drive(
                async move {
                    MessageStream::for_match_rule(changes, &connection, NonZeroUsize::new(16)).await
                },
                METHOD_TIMEOUT,
                true,
            )
            .await?
            .map_err(|_| PortalError::Unavailable)?,
        );
        let owner = self.resolve_owner().await?;
        if self.owner_setup_changed {
            return Err(PortalError::OwnerChanged);
        }
        self.unique_owner = Some(owner.clone());
        let signals = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(owner.as_str())
            .path_namespace(DESKTOP)
            .build()
            .map_err(|_| PortalError::Protocol)?;
        let connection = self.connection.clone();
        self.signals = Some(
            self.drive(
                async move {
                    MessageStream::for_match_rule(signals, &connection, NonZeroUsize::new(16)).await
                },
                METHOD_TIMEOUT,
                true,
            )
            .await?
            .map_err(|_| PortalError::Unavailable)?,
        );
        if self.resolve_owner().await? != owner {
            return Err(PortalError::OwnerChanged);
        }
        self.version = self.property("version").await?;
        if self.version < 1 {
            return Err(PortalError::Unavailable);
        }
        let types = self.property("AvailableSourceTypes").await? & 3;
        if types == 0 {
            return Err(PortalError::Unavailable);
        }
        let cursor = if self.version >= 2 {
            let modes = self.property("AvailableCursorModes").await?;
            if modes & 2 != 0 {
                Some(2u32)
            } else if modes & 1 != 0 {
                Some(1)
            } else {
                return Err(PortalError::Unavailable);
            }
        } else {
            None
        };
        let sender = self
            .connection
            .unique_name()
            .ok_or(PortalError::Protocol)?
            .to_string();
        let session_token = format!("lvx_{}_session", self.id);
        self.session = Some(owned_path(&sender, "session", &session_token)?);
        let token = format!("lvx_{}_create", self.id);
        let create = HashMap::from([
            ("handle_token", string_value(&token)),
            ("session_handle_token", string_value(&session_token)),
        ]);
        let results = self.request("CreateSession", &token, (create,)).await?;
        if session_result(&results)? != *self.session.as_ref().unwrap() {
            return Err(PortalError::Protocol);
        }
        self.evidence.session = SessionEvidence::Granted;
        let session = self.session.as_ref().unwrap().clone();
        let token = format!("lvx_{}_select", self.id);
        let mut options = HashMap::from([
            ("handle_token", string_value(&token)),
            ("types", OwnedVariant::from(types)),
            ("multiple", OwnedVariant::from(false)),
        ]);
        if let Some(cursor) = cursor {
            options.insert("cursor_mode", OwnedVariant::from(cursor));
        }
        if self.version >= 4 {
            options.insert("persist_mode", OwnedVariant::from(0u32));
        }
        self.request("SelectSources", &token, (session.clone(), options))
            .await?;
        let token = format!("lvx_{}_start", self.id);
        let options = HashMap::from([("handle_token", string_value(&token))]);
        let results = self
            .request("Start", &token, (session, parent, options))
            .await?;
        let stream = stream_result(results, self.version)?;
        self.drain_queued()?;
        let remote = if self.acquisition == Acquisition::Remote {
            Some(self.open_remote().await?)
        } else {
            None
        };
        self.publish_ready(stream, remote)?;
        // Keep Closed/owner/disconnect subscriptions alive throughout the lease.
        loop {
            self.one_event(None, true).await?;
        }
    }

    fn publish_ready(
        &mut self,
        stream: PortalStream,
        remote: Option<OwnedFd>,
    ) -> Result<(), PortalError> {
        let publication = AuthorityGuard::new(self.authority.clone());
        if remote.is_some() {
            // Open's Message has dropped. Apply queued invalidations again
            // before installing the sole application resource slot.
            self.drain_queued()?;
        }
        let mut state = self.shared.lock().unwrap();
        if !authority::current(&self.authority) || state.revoked || *self.cancel.borrow() {
            return Err(PortalError::Cancelled);
        }
        if state.remote.is_some() {
            return Err(PortalError::Protocol);
        }
        state.remote = remote.map(|fd| RemoteResource {
            operation: self.id,
            stream: stream.clone(),
            fd,
        });
        state.status = PortalStatus::Ready(stream);
        state.changed.send_replace(());
        publication.disarm();
        Ok(())
    }

    async fn open_remote(&mut self) -> Result<OwnedFd, PortalError> {
        self.drain_queued()?;
        if self.cancelled() {
            return Err(self.reason.unwrap_or(PortalError::Cancelled));
        }
        if self.method.is_some() {
            return Err(PortalError::Protocol);
        }
        let connection = self.connection.clone();
        let owner = self.unique_owner.clone().ok_or(PortalError::Protocol)?;
        let session = self.session.clone().ok_or(PortalError::Protocol)?;
        let options: HashMap<String, OwnedVariant> = HashMap::new();
        // Ordinary method: no handle_token/Response or new Request path. Keep
        // Start's response_seen/request so duplicates still revoke the lease.
        self.evidence.methods[3] = MethodEvidence::InFlight;
        self.method_stage = Some(3);
        let trace = Some((self.cleanup_proof.clone(), CallKey::Method(3)));
        self.method = Some(tokio::spawn(async move {
            raw_call_tracked(
                &connection,
                &owner,
                DESKTOP,
                SCREENCAST,
                "OpenPipeWireRemote",
                &(session, options),
                trace,
            )
            .await
        }));
        let mut task = self.method.take().unwrap();
        let reply = match self.drive(&mut task, METHOD_TIMEOUT, true).await {
            Ok(reply) => {
                self.record_method_join(3, &reply);
                reply.map_err(|_| PortalError::Disconnected)??
            }
            Err(error) => {
                // Cancellation cannot discard an uncertain Open dispatch. The
                // existing cleanup waits for and drops any late reply/FD.
                self.method = Some(task);
                return Err(error);
            }
        };
        if let Err(error) = self.check_reply(&reply) {
            self.revoke(error);
            return Err(error);
        }
        let result = remote_fd_with_authority(reply, self.authority.clone());
        if result.is_ok() {
            self.evidence.methods[3] = MethodEvidence::ValidatedReturn;
        }
        result
    }

    async fn resolve_owner(&mut self) -> Result<String, PortalError> {
        let connection = self.connection.clone();
        let reply = self
            .drive(
                async move {
                    raw_call(
                        &connection,
                        DBUS,
                        DBUS_PATH,
                        DBUS,
                        "GetNameOwner",
                        &(SERVICE,),
                    )
                    .await
                },
                METHOD_TIMEOUT,
                true,
            )
            .await??;
        if reply.header().sender().map(|s| s.as_str()) != Some(DBUS)
            || reply.body().len() > MAX_BODY
        {
            return Err(PortalError::Protocol);
        }
        let name: String = reply
            .body()
            .deserialize()
            .map_err(|_| PortalError::Protocol)?;
        if !name.starts_with(':') {
            return Err(PortalError::Protocol);
        }
        Ok(name)
    }

    async fn property(&mut self, name: &'static str) -> Result<u32, PortalError> {
        let connection = self.connection.clone();
        let owner = self.unique_owner.clone().unwrap();
        let reply = self
            .drive(
                async move {
                    raw_call(
                        &connection,
                        &owner,
                        DESKTOP,
                        "org.freedesktop.DBus.Properties",
                        "Get",
                        &(SCREENCAST, name),
                    )
                    .await
                },
                METHOD_TIMEOUT,
                true,
            )
            .await??;
        self.check_reply(&reply)?;
        let value: OwnedVariant = reply
            .body()
            .deserialize()
            .map_err(|_| PortalError::Protocol)?;
        value
            .downcast_ref::<u32>()
            .map_err(|_| PortalError::Protocol)
    }

    fn check_reply(&self, reply: &Message) -> Result<(), PortalError> {
        if reply.header().sender().map(|s| s.as_str()) != self.unique_owner.as_deref()
            || reply.body().len() > MAX_BODY
        {
            return Err(PortalError::Protocol);
        }
        Ok(())
    }

    async fn request<B>(
        &mut self,
        member: &'static str,
        token: &str,
        body: B,
    ) -> Result<Results, PortalError>
    where
        B: serde::Serialize + zbus::DynamicType + Send + Sync + 'static,
    {
        if self.cancelled() {
            return Err(PortalError::Cancelled);
        }
        let stage = match member {
            "CreateSession" => 0,
            "SelectSources" => 1,
            "Start" => 2,
            _ => return Err(PortalError::Protocol),
        };
        self.request = Some(owned_path(
            self.connection.unique_name().unwrap().as_str(),
            "request",
            token,
        )?);
        self.response = None;
        self.response_seen = false;
        self.response_evidence_envelope = false;
        self.request_stage = Some(stage);
        self.method_stage = Some(stage);
        // Before spawn: a task not yet polled is still possibly dispatched.
        self.evidence.requests[stage].dispatched = true;
        self.evidence.methods[stage] = MethodEvidence::InFlight;
        if stage == 0 {
            self.evidence.session = SessionEvidence::MayExist;
        }
        self.cleanup_proof.register(
            stage,
            self.request.as_ref().unwrap().as_str(),
            self.session.as_ref().unwrap().as_str(),
        );
        let trace = Some((self.cleanup_proof.clone(), CallKey::Method(stage)));
        let connection = self.connection.clone();
        let owner = self.unique_owner.clone().unwrap();
        self.method = Some(tokio::spawn(async move {
            raw_call_tracked(
                &connection,
                &owner,
                DESKTOP,
                SCREENCAST,
                member,
                &body,
                trace,
            )
            .await
        }));
        let mut task = self.method.take().unwrap();
        let result = self.drive(&mut task, METHOD_TIMEOUT, true).await;
        let reply = match result {
            Ok(reply) => {
                self.record_method_join(stage, &reply);
                reply.map_err(|_| PortalError::Disconnected)??
            }
            Err(error) => {
                self.method = Some(task);
                return Err(error);
            }
        };
        self.check_reply(&reply)?;
        let path: OwnedObjectPath = reply
            .body()
            .deserialize()
            .map_err(|_| PortalError::Protocol)?;
        if Some(&path) != self.request.as_ref() {
            return Err(PortalError::Protocol);
        }
        self.evidence.methods[stage] = MethodEvidence::ValidatedReturn;
        while self.response.is_none() {
            // drive returns on a matching Response as well as the supplied future.
            self.wait_response().await?;
        }
        self.drain_queued()?;
        if self.cancelled() {
            return Err(PortalError::Cancelled);
        }
        let (code, results) = self.response.take().unwrap();
        self.evidence.protocol_conflict |= !self.response_evidence_envelope;
        self.evidence.requests[stage].response = match (self.response_evidence_envelope, code) {
            (true, 0) => ResponseEvidence::Success,
            (true, 1) => ResponseEvidence::Cancelled,
            (true, 2) => ResponseEvidence::EndedOtherwise,
            _ => ResponseEvidence::Invalid,
        };
        if stage == 0 && self.response_evidence_envelope && matches!(code, 1 | 2) {
            if results.contains_key("session_handle") {
                // Even malformed disclosed resources prohibit no-grant evidence.
                self.evidence.protocol_conflict = true;
            } else {
                self.evidence.session = if code == 1 {
                    SessionEvidence::ProtocolNoGrantCancelled
                } else {
                    SessionEvidence::ProtocolNoGrantEndedOtherwise
                };
            }
        }
        match code {
            0 => Ok(results),
            1 => Err(PortalError::Cancelled),
            2 => Err(PortalError::Unavailable),
            _ => Err(PortalError::Protocol),
        }
    }

    async fn wait_response(&mut self) -> Result<(), PortalError> {
        let deadline = tokio::time::Instant::now() + INTERACTION_TIMEOUT;
        while self.response.is_none() {
            self.one_event(Some(deadline), true).await?;
        }
        Ok(())
    }

    async fn drive<F: Future>(
        &mut self,
        future: F,
        timeout: Duration,
        cancellable: bool,
    ) -> Result<F::Output, PortalError> {
        tokio::pin!(future);
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if cancellable && self.cancelled() {
                return Err(self.reason.unwrap_or(PortalError::Cancelled));
            }
            tokio::select! {
                biased;
                event = self.one_event(Some(deadline), cancellable) => {
                    if let Err(error) = event {
                        if cancellable || matches!(error, PortalError::Disconnected | PortalError::TimedOut) { return Err(error); }
                        self.revoke(error); // keep draining while Close is in flight
                    }
                }
                result = &mut future => return Ok(result),
            }
        }
    }

    async fn one_event(
        &mut self,
        deadline: Option<tokio::time::Instant>,
        cancellable: bool,
    ) -> Result<(), PortalError> {
        tokio::select! {
            biased;
            _ = self.cancel.changed(), if cancellable => Err(self.reason.unwrap_or(PortalError::Cancelled)),
            _ = self.connection.closed() => Err(PortalError::Disconnected),
            _ = async { match deadline { Some(deadline) => tokio::time::sleep_until(deadline).await, None => std::future::pending().await } } => Err(PortalError::TimedOut),
            message = next_message(&mut self.changes) => {
                let message = message.ok_or(PortalError::Disconnected)?.map_err(|_| PortalError::Disconnected)?;
                self.owner_changed(message, cancellable)?;
                Ok(())
            }
            message = next_message(&mut self.signals) => {
                let message = message.ok_or(PortalError::Disconnected)?.map_err(|_| PortalError::Disconnected)?;
                self.signal(message, cancellable)
            }
        }
    }

    fn owner_changed(&mut self, message: Message, cancellable: bool) -> Result<(), PortalError> {
        let header = message.header();
        if header.message_type() != zbus::message::Type::Signal
            || header.sender().map(|s| s.as_str()) != Some(DBUS)
            || header.path().map(|p| p.as_str()) != Some(DBUS_PATH)
            || header.interface().map(|i| i.as_str()) != Some(DBUS)
            || header.member().map(|m| m.as_str()) != Some("NameOwnerChanged")
        {
            return Ok(());
        }
        if message.body().len() > MAX_BODY {
            return Err(PortalError::Protocol);
        }
        let (name, old, _new): (String, String, String) = message
            .body()
            .deserialize()
            .map_err(|_| PortalError::Protocol)?;
        if name == SERVICE {
            if self.unique_owner.is_none() {
                self.owner_setup_changed = true;
            } else if self
                .unique_owner
                .as_deref()
                .is_some_and(|owner| old == owner)
            {
                self.revoke(PortalError::OwnerChanged);
                if cancellable {
                    return Err(PortalError::OwnerChanged);
                }
            }
        }
        Ok(())
    }

    fn drain_queued(&mut self) -> Result<(), PortalError> {
        // Apply already-received invalidations before publishing Ready. Future
        // bus messages still revoke asynchronously; is_current is a live lease.
        for _ in 0..64 {
            let change = poll_now(&mut self.changes);
            let signal = poll_now(&mut self.signals);
            if change.is_none() && signal.is_none() {
                return Ok(());
            }
            if let Some(message) = change {
                self.owner_changed(message?, true)?;
            }
            if let Some(message) = signal {
                self.signal(message?, true)?;
            }
        }
        Err(PortalError::Protocol) // bounded drain; provider flood fails closed
    }

    fn signal(&mut self, message: Message, cancellable: bool) -> Result<(), PortalError> {
        let header = message.header();
        if header.message_type() != zbus::message::Type::Signal
            || header.sender().map(|s| s.as_str()) != self.unique_owner.as_deref()
        {
            return Ok(());
        }
        let path = header.path().map(|p| p.as_str());
        if header.interface().map(|i| i.as_str()) == Some(REQUEST)
            && header.member().map(|m| m.as_str()) == Some("Response")
        {
            if let Some(stage) = path.and_then(|path| self.cleanup_proof.request_stage(path)) {
                let result = self.cleanup_proof.response(
                    stage,
                    &message,
                    self.connection
                        .unique_name()
                        .ok_or(PortalError::Protocol)?
                        .as_str(),
                    self.unique_owner.as_deref().ok_or(PortalError::Protocol)?,
                );
                if path != self.request.as_ref().map(|p| p.as_str()) {
                    // Historical original paths remain live protocol evidence.
                    // A second Response must not disappear when current changes.
                    return result;
                }
                // Preserve legacy current-path behavior; malformed strict proof
                // still latches conflict and cannot authorize the classifier.
            }
        }
        if path == self.session.as_ref().map(|p| p.as_str())
            && header.interface().map(|i| i.as_str()) == Some(SESSION)
            && header.member().map(|m| m.as_str()) == Some("Closed")
        {
            if message.body().len() > MAX_BODY {
                return Err(PortalError::Protocol);
            }
            let (details,): (Results,) = message
                .body()
                .deserialize()
                .map_err(|_| PortalError::Protocol)?;
            validate_results(&details)?;
            self.session_closed = true;
            self.evidence.session_closed_signal |=
                self.connection.unique_name().is_some_and(|client| {
                    header.destination().map(|name| name.as_str()) == Some(client.as_str())
                }) && message.data().fds().is_empty()
                    && message.body().validate().is_ok();
            self.revoke(PortalError::SessionClosed);
            if cancellable {
                return Err(PortalError::SessionClosed);
            }
        } else if path == self.request.as_ref().map(|p| p.as_str())
            && header.interface().map(|i| i.as_str()) == Some(REQUEST)
            && header.member().map(|m| m.as_str()) == Some("Response")
        {
            if message.body().len() > MAX_BODY {
                return Err(PortalError::Protocol);
            }
            let response: (u32, Results) = message
                .body()
                .deserialize()
                .map_err(|_| PortalError::Protocol)?;
            validate_results(&response.1)?;
            if self.response_seen {
                return Err(PortalError::Protocol);
            }
            self.response_evidence_envelope = self.connection.unique_name().is_some_and(|client| {
                header.destination().map(|name| name.as_str()) == Some(client.as_str())
            }) && message.data().fds().is_empty()
                && message.body().validate().is_ok();
            self.response_seen = true;
            self.response = Some(response);
        }
        Ok(())
    }

    async fn close_object(&mut self, path: OwnedObjectPath, interface: &'static str) -> bool {
        let after_local_join = self.evidence.all_dispatched_locally_joined();
        let key = if interface == REQUEST {
            self.cleanup_proof
                .request_stage(path.as_str())
                .map(CallKey::RequestClose)
        } else if interface == SESSION {
            Some(CallKey::SessionClose)
        } else {
            None
        };
        let trace = key.map(|key| (self.cleanup_proof.clone(), key));
        let result = if let Some(owner) = self.unique_owner.clone() {
            let connection = self.connection.clone();
            self.drive(
                async move {
                    raw_call_tracked(
                        &connection,
                        &owner,
                        path.as_str(),
                        interface,
                        "Close",
                        &(),
                        trace,
                    )
                    .await
                },
                METHOD_TIMEOUT,
                false,
            )
            .await
        } else {
            Err(PortalError::Unavailable)
        };
        let (legacy_ack, strict_ack) = match result {
            Ok(Ok(reply)) => {
                // Legacy meaning and calculation retained independently.
                let legacy =
                    self.check_reply(&reply).is_ok() && reply.body().deserialize::<()>().is_ok();
                let strict = legacy
                    && reply.header().message_type() == zbus::message::Type::MethodReturn
                    && reply.body().is_empty()
                    && reply.body().signature() == &zbus::Signature::Unit
                    && reply.body().validate().is_ok()
                    && reply.header().unix_fds().unwrap_or(0) == 0
                    && reply.data().fds().is_empty();
                (legacy, strict)
            }
            _ => (false, false),
        };
        let attempt = CloseAttempt {
            status: if strict_ack {
                CloseStatus::Acknowledged
            } else {
                CloseStatus::Unconfirmed
            },
            after_local_join,
        };
        if interface == REQUEST {
            if let Some(stage) = self.request_stage {
                self.evidence.requests[stage].close.record(attempt);
            }
        } else if interface == SESSION {
            self.evidence.session_close.record(attempt);
        }
        legacy_ack
    }

    async fn cleanup(&mut self) -> CleanupOutcome {
        authority::invalidate(&self.authority);
        // Defensive disposal even if cleanup entered after earlier revocation.
        drop(self.shared.lock().unwrap().remote.take());
        let mut outcome = CleanupOutcome {
            method_settled: self.method.is_none(),
            ..Default::default()
        };
        if let Some(request) = self.request.clone() {
            outcome.request_closed = self.close_object(request, REQUEST).await;
        }
        if let Some(mut method) = self.method.take() {
            // Preserve the dispatched call through cancellation, drain signals
            // while waiting, then repeat Close after late object registration.
            let joined = self.drive(&mut method, METHOD_TIMEOUT, false).await;
            outcome.method_settled = joined.is_ok(); // original diagnostic meaning
            if let Some(stage) = self.method_stage {
                match &joined {
                    Ok(result) => self.record_method_join(stage, result),
                    Err(_) => self.evidence.methods[stage] = MethodEvidence::Unconfirmed,
                }
            }
            if !outcome.method_settled {
                method.abort();
                let _ = tokio::time::timeout(METHOD_TIMEOUT, method).await;
            }
            if let Some(request) = self.request.clone() {
                outcome.request_closed = self.close_object(request, REQUEST).await;
            }
        }
        outcome.session_closed = self.session_closed;
        if let Some(session) = self.session.clone() {
            outcome.session_closed |= self.close_object(session, SESSION).await;
        }
        outcome.session_closed |= self.session_closed;
        // Close is transport acknowledgement only. Never promote this to remote
        // Session.Close acknowledgement; a misbehaving provider can retain UI.
        let connection = self.connection.clone();
        let closed = self
            .drive(
                async move { connection.close().await },
                METHOD_TIMEOUT,
                false,
            )
            .await;
        outcome.client_disconnected = matches!(closed, Ok(Ok(()))) || self.connection.is_closed();
        // AsyncDrop awaits RemoveMatch on the same writer. Bound that
        // local cleanup as well; timing out still drops the stream's rule
        // ownership, but never claims a remote RemoveMatch acknowledgement.
        if let Some(stream) = self.signals.take() {
            let _ = tokio::time::timeout(METHOD_TIMEOUT, zbus::AsyncDrop::async_drop(stream)).await;
        }
        if let Some(stream) = self.changes.take() {
            let _ = tokio::time::timeout(METHOD_TIMEOUT, zbus::AsyncDrop::async_drop(stream)).await;
        }
        outcome.evidence = Some(self.evidence);
        self.cleanup_proof.finish(outcome);
        outcome
    }
}

/// The raw exchange has already checked sender, serial and client destination.
/// Consume the Message so its original ancillary references cannot escape here.
fn remote_fd(reply: Message) -> Result<OwnedFd, PortalError> {
    remote_fd_with_authority(reply, None)
}

fn remote_fd_with_authority(
    reply: Message,
    authority: Option<CaptureAuthority>,
) -> Result<OwnedFd, PortalError> {
    // On parse failure this local drops before the Message argument and its
    // ancillary references. Successful duplication/transfer keeps admission open.
    let parsing = AuthorityGuard::new(authority);
    let fd = {
        let body = reply.body();
        if reply.header().message_type() != zbus::message::Type::MethodReturn
            || body.signature() != &zbus::Signature::Fd
            || body.len() != 4
            || reply.header().unix_fds() != Some(1)
            || reply.data().fds().len() != 1
        {
            return Err(PortalError::Protocol);
        }
        body.validate().map_err(|_| PortalError::Protocol)?;
        let fd: zbus::OwnedFd = body.deserialize().map_err(|_| PortalError::Protocol)?;
        // zbus deserialize duplicates fallibly; conversion to std only moves.
        OwnedFd::from(fd)
    };
    parsing.disarm();
    drop(reply);
    Ok(fd)
}

/// Raw method exchange on the dedicated connection. The caller must drive this
/// future with a deadline, and retain mutating exchanges through cancellation.
/// No task or match-rule removal is detached when this future is dropped.
async fn raw_call<B>(
    connection: &Connection,
    expected_sender: &str,
    path: &str,
    interface: &str,
    member: &str,
    body: &B,
) -> Result<Message, PortalError>
where
    B: serde::Serialize + zbus::DynamicType + Sync,
{
    raw_call_tracked(
        connection,
        expected_sender,
        path,
        interface,
        member,
        body,
        None,
    )
    .await
}

fn finish_exchange(
    trace: Option<&(CleanupProof, CallKey)>,
    result: Result<Message, PortalError>,
) -> Result<Message, PortalError> {
    if let (Some((proof, key)), Ok(reply)) = (trace, &result) {
        proof.returned(*key, reply);
    }
    result
}

// Same original raw engine; trace is private metadata, never a second receiver.
async fn raw_call_tracked<B>(
    connection: &Connection,
    expected_sender: &str,
    path: &str,
    interface: &str,
    member: &str,
    body: &B,
    trace: Option<(CleanupProof, CallKey)>,
) -> Result<Message, PortalError>
where
    B: serde::Serialize + zbus::DynamicType + Sync,
{
    let destination = connection.unique_name().ok_or(PortalError::Unavailable)?;
    let call = Message::method_call(path, member)
        .sender(destination)
        .destination(expected_sender)
        .interface(interface)
        .build(body)
        .map_err(|_| PortalError::Protocol)?;
    if let Some((proof, key)) = &trace {
        proof.call_started(*key, &call, expected_sender, destination.as_str());
    }
    // This synchronous subscription precedes send. It uses zbus's bounded
    // unfiltered broadcast receiver, not AddMatch or pending_method_calls.
    // A rule-free stream drops locally without enqueueing RemoveMatch tasks.
    let mut replies = MessageStream::from(connection);
    let send = connection.send(&call);
    tokio::pin!(send);
    let mut sent = false;
    let mut reply = None;
    let mut reply_deadline = None;
    loop {
        tokio::select! {
            _ = connection.closed() => return Err(PortalError::Disconnected),
            _ = async {
                match reply_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            } => return Err(PortalError::Unavailable),
            result = &mut send, if !sent => {
                result.map_err(|_| PortalError::Unavailable)?;
                sent = true;
                if let Some(reply) = reply.take() {
                    return finish_exchange(trace.as_ref(), reply);
                }
                // Match call_method: the configured timeout starts after send,
                // so it cannot interrupt a partial write. Owner.drive still
                // supplies the independent bound for sending and cleanup.
                reply_deadline = connection.method_timeout()
                    .map(|timeout| tokio::time::Instant::now() + timeout);
            }
            message = poll_fn(|cx| Pin::new(&mut replies).poll_next(cx)) => {
                let message = message
                    .ok_or(PortalError::Disconnected)?
                    .map_err(|_| PortalError::Disconnected)?;
                if let Some(result) = raw_reply_envelope(
                    &message, &call, expected_sender, destination.as_str(),
                ) {
                    // Finish the in-flight send even if a reply arrived before
                    // send completed; never cancel a writer upon an early reply.
                    if sent {
                        return finish_exchange(trace.as_ref(), result.map(|()| message));
                    }
                    if reply.is_none() {
                        reply = Some(result.map(|()| message));
                    }
                }
            }
        }
    }
}

/// None means unrelated or foreign: it must not settle the original call.
/// Some validates the envelope only; callers decode a successful return body.
fn raw_reply_envelope(
    reply: &Message,
    call: &Message,
    expected_sender: &str,
    destination: &str,
) -> Option<Result<(), PortalError>> {
    let header = reply.header();
    let kind = header.message_type();
    if !matches!(
        kind,
        zbus::message::Type::MethodReturn | zbus::message::Type::Error
    ) || header.reply_serial() != Some(call.primary_header().serial_num())
        || header.destination().map(|name| name.as_str()) != Some(destination)
    {
        return None;
    }
    let sender = header.sender().map(|name| name.as_str());
    let original_sender = sender == Some(expected_sender);
    let routing_error = kind == zbus::message::Type::Error && sender == Some(DBUS);
    if !original_sender && !routing_error {
        return None;
    }
    // Check before any application body interpretation, including Error. zbus
    // itself converts Errors in its socket reader; its internal parsing is not
    // controlled by this adapter. Do not call Error::from or read error text here.
    if reply.body().len() > MAX_BODY {
        return Some(Err(PortalError::Protocol));
    }
    if kind == zbus::message::Type::Error {
        return Some(Err(if header.error_name().is_some() {
            PortalError::Unavailable
        } else {
            PortalError::Protocol
        }));
    }
    Some(Ok(()))
}

async fn next_message(stream: &mut Option<MessageStream>) -> Option<zbus::Result<Message>> {
    match stream {
        Some(stream) => poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await,
        None => std::future::pending().await,
    }
}

fn owned_path(sender: &str, kind: &str, token: &str) -> Result<OwnedObjectPath, PortalError> {
    if !sender.starts_with(':')
        || !matches!(kind, "request" | "session")
        || token.is_empty()
        || token.len() > 96
        || !token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return Err(PortalError::Protocol);
    }
    let sender = sender[1..].replace('.', "_");
    OwnedObjectPath::try_from(format!("{DESKTOP}/{kind}/{sender}/{token}"))
        .map_err(|_| PortalError::Protocol)
}
fn validate_results(results: &Results) -> Result<(), PortalError> {
    // Entire wire bodies are capped before deserialization. Unknown extension
    // values retain that aggregate bound; only interpreted fields have tighter
    // semantic limits. No recursive clone of untrusted FD variants is needed.
    if results.len() > 32 || results.keys().any(|key| key.len() > 512) {
        return Err(PortalError::Protocol);
    }
    Ok(())
}
fn session_result(results: &Results) -> Result<OwnedObjectPath, PortalError> {
    let value = results.get("session_handle").ok_or(PortalError::Protocol)?;
    if let Ok(path) = value.downcast_ref::<&str>() {
        if path.len() > 512 {
            return Err(PortalError::Protocol);
        }
        return OwnedObjectPath::try_from(path.to_owned()).map_err(|_| PortalError::Protocol);
    }
    let path = value
        .downcast_ref::<&ObjectPath<'_>>()
        .map_err(|_| PortalError::Protocol)?;
    if path.as_str().len() > 512 {
        return Err(PortalError::Protocol);
    }
    Ok(path.to_owned().into())
}
fn stream_result(mut results: Results, version: u32) -> Result<PortalStream, PortalError> {
    let streams = results.remove("streams").ok_or(PortalError::Protocol)?;
    let array = zbus::Array::try_from(streams).map_err(|_| PortalError::Protocol)?;
    if array.len() != 1 {
        return Err(PortalError::Protocol);
    }
    let Variant::Structure(structure) = &array.inner()[0] else {
        return Err(PortalError::Protocol);
    };
    if structure.fields().len() != 2 {
        return Err(PortalError::Protocol);
    }
    let node = structure.fields()[0]
        .downcast_ref::<u32>()
        .map_err(|_| PortalError::Protocol)?;
    let properties =
        OwnedVariant::try_from(&structure.fields()[1]).map_err(|_| PortalError::Protocol)?;
    let properties = Results::try_from(properties).map_err(|_| PortalError::Protocol)?;
    validate_results(&properties)?;
    if node == 0 {
        return Err(PortalError::Protocol);
    }
    let serial = properties
        .get("pipewire-serial")
        .map(|v| v.downcast_ref::<u64>().map_err(|_| PortalError::Protocol))
        .transpose()?;
    if serial.is_some() && version < 6 {
        return Err(PortalError::Protocol);
    }
    let compositor_size = if let Some(value) = properties.get("size") {
        let structure =
            <&zbus::Structure<'_>>::try_from(value).map_err(|_| PortalError::Protocol)?;
        if structure.fields().len() != 2 {
            return Err(PortalError::Protocol);
        }
        Some((
            structure.fields()[0]
                .downcast_ref::<i32>()
                .map_err(|_| PortalError::Protocol)?,
            structure.fields()[1]
                .downcast_ref::<i32>()
                .map_err(|_| PortalError::Protocol)?,
        ))
    } else {
        None
    };
    Ok(PortalStream {
        node,
        serial,
        compositor_size,
    })
}

fn string_value(text: &str) -> OwnedVariant {
    zbus::Str::from(text.to_owned()).into()
}

fn poll_now(stream: &mut Option<MessageStream>) -> Option<Result<Message, PortalError>> {
    let mut future = Box::pin(next_message(stream));
    // poll_fn supplies the actual task context when drained asynchronously;
    // use a no-op waker here only to inspect already queued messages.
    struct Noop;
    impl std::task::Wake for Noop {
        fn wake(self: Arc<Self>) {}
    }
    let waker = std::task::Waker::from(Arc::new(Noop));
    let mut context = std::task::Context::from_waker(&waker);
    match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(Some(Ok(message))) => Some(Ok(message)),
        std::task::Poll::Ready(_) => Some(Err(PortalError::Disconnected)),
        std::task::Poll::Pending => None,
    }
}

#[cfg(test)]
#[path = "linux_portal_request_tests.rs"]
mod tests;
