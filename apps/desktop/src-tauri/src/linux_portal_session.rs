//! C7 private parent + portal lifetime owner. No native client, UI or sender.
//! RemoteReady is a held portal descriptor, never product CaptureReady.
#![allow(dead_code)]

use super::linux_capture_authority::{self as authority, AuthorityGuard};
use lanvox_video::{CaptureAuthority, CaptureAuthorityBinding};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::watch;
use zbus::Connection;

use super::linux_portal_parent::{ParentAuthorization, ParentError, ParentLease, ReleaseOutcome};
use super::linux_portal_request::{
    ActorCompletion, OwnedPortalRemote, OwnedScreenCast, PortalError, PortalJoinOutcome,
    PortalObservation, PortalStatus,
};
use super::linux_retained_task::{RetainedTask, WorkerFailure};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

const SESSION_LIMIT: usize = 32;
static SESSION_OUTSTANDING: AtomicUsize = AtomicUsize::new(0);

// Independent from parent admission: also bounds incomplete cleanup futures.
pub(super) struct SessionPermit {
    receipt_identity: Arc<()>,
}
impl SessionPermit {
    pub(crate) fn reserve() -> Result<Self, ParentError> {
        SESSION_OUTSTANDING
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < SESSION_LIMIT).then_some(count + 1)
            })
            .map_err(|_| ParentError::Busy)?;
        Ok(Self {
            receipt_identity: Arc::new(()),
        })
    }
}
impl Drop for SessionPermit {
    fn drop(&mut self) {
        SESSION_OUTSTANDING.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CustodyState {
    Pending,
    Completed,
    // Actual local retention decision, never an actor join or cleanup receipt.
    Abandoned,
}

#[derive(Clone)]
pub(super) struct CustodyObservation(watch::Receiver<CustodyState>);
impl CustodyObservation {
    pub fn snapshot(&self) -> CustodyState {
        *self.0.borrow()
    }
}

// Only the actual Session owner is wrapped in production. Cancellation while
// Pending is protected; arbitrary panic-stack unwinding is not recoverable.
struct SessionCustody<F> {
    work: Option<Pin<Box<F>>>,
    permit: Option<Arc<SessionPermit>>,
    authority: Option<CaptureAuthority>,
    outcome: watch::Sender<CustodyState>,
}
impl<F> SessionCustody<F> {
    fn new(
        work: F,
        permit: SessionPermit,
        authority: Option<CaptureAuthority>,
    ) -> (Self, CustodyObservation) {
        Self::with_admission(work, Arc::new(permit), authority)
    }

    fn with_admission(
        work: F,
        permit: Arc<SessionPermit>,
        authority: Option<CaptureAuthority>,
    ) -> (Self, CustodyObservation) {
        let (outcome, observation) = watch::channel(CustodyState::Pending);
        (
            Self {
                work: Some(Box::pin(work)),
                permit: Some(permit),
                authority,
                outcome,
            },
            CustodyObservation(observation),
        )
    }
}
impl<F: Future> Future for SessionCustody<F> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        match this
            .work
            .as_mut()
            .expect("Session owner polled after completion")
            .as_mut()
            .poll(cx)
        {
            Poll::Pending => Poll::Pending,
            Poll::Ready(output) => {
                authority::invalidate(&this.authority);
                drop(this.work.take());
                drop(this.permit.take());
                this.outcome.send_replace(CustodyState::Completed);
                Poll::Ready(output)
            }
        }
    }
}
impl<F> Drop for SessionCustody<F> {
    fn drop(&mut self) {
        authority::invalidate(&self.authority);
        if let Some(work) = self.work.take() {
            // Heap pin is moved, never F. Keep the actual future and capacity
            // together; no retained publisher can leave the observer Pending.
            std::mem::forget((work, self.permit.take().expect("Session custody permit")));
            self.outcome.send_replace(CustodyState::Abandoned);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EndReason {
    Cancelled,
    Parent(ParentError),
    Portal(PortalError),
    PortalActorTerminated,
    ConnectionFailed,
    ConnectionTimedOut,
    SupervisorFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionStatus {
    AcquiringParent,
    Connecting,
    AcquiringRemote,
    RemoteReady,
    Ended(EndReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SessionCleanup {
    pub reason: EndReason,
    /// None means no portal owner was started; never a successful portal join.
    pub portal: Option<Result<PortalJoinOutcome, WorkerFailure>>,
    /// Independent dedicated connection close; not remote Session.Close ack.
    pub connection_closed: Option<bool>,
    pub parent: ReleaseOutcome,
}

struct State {
    status: SessionStatus,
    parent: Option<ParentAuthorization>,
    portal: Option<PortalObservation>,
    actor: Option<ActorCompletion>,
}

/// Does not include media join or any future manager settlement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OriginalCleanupStatus {
    Pending,
    OriginalLifecycleComplete,
    Unconfirmed,
}

// Only original reservation/owner paths construct or write this ledger. It is
// bound by Arc identity, not numeric portal/operation correlation or receipt text.
struct SessionProof {
    identity: Arc<()>,
    connection_acquired: Option<bool>,
    portal: Option<super::linux_portal_request::CleanupProof>,
    final_cleanup: Option<SessionCleanup>,
    final_child: Option<(child::ChildCleanup, ChildDisposition)>,
}
impl SessionProof {
    fn new(identity: Arc<()>) -> Self {
        Self {
            identity,
            connection_acquired: Some(false),
            portal: None,
            final_cleanup: None,
            final_child: None,
        }
    }
    fn confirms(&self, identity: &Arc<()>, cleanup: &SessionCleanup) -> bool {
        if !Arc::ptr_eq(identity, &self.identity)
            || self.final_cleanup.as_ref() != Some(cleanup)
            || !matches!(
                cleanup.parent,
                ReleaseOutcome::Released | ReleaseOutcome::WindowGone
            )
        {
            return false;
        }
        let connection = match self.connection_acquired {
            Some(false) => cleanup.connection_closed.is_none() && self.portal.is_none(),
            Some(true) => cleanup.connection_closed == Some(true),
            None => false,
        };
        connection
            && match (&self.portal, cleanup.portal) {
                (None, None) => true, // true original never-started phase
                (Some(proof), Some(Ok(PortalJoinOutcome::Joined(outcome)))) => {
                    proof.confirms(&outcome)
                }
                _ => false,
            }
    }
}

#[derive(Clone, Copy)]
enum ChildDisposition {
    NotLaunched,
    OriginalOwnerReturned,
}

struct Shared {
    receipt_identity: Arc<()>,
    cleanup_proof: Mutex<SessionProof>,
    authority: Option<CaptureAuthority>,
    state: Mutex<State>,
    changed: watch::Sender<()>,
    cancel: watch::Sender<bool>,
}

impl Shared {
    fn cleanup_confirmed(&self, cleanup: &SessionCleanup) -> bool {
        self.cleanup_proof
            .lock()
            .unwrap()
            .confirms(&self.receipt_identity, cleanup)
    }
    fn record_child(
        &self,
        cleanup: child::ChildCleanup,
        disposition: ChildDisposition,
    ) -> child::ChildCleanup {
        let mut proof = self.cleanup_proof.lock().unwrap();
        assert!(
            proof.final_child.is_none(),
            "original child completed twice"
        );
        proof.final_child = Some((cleanup, disposition));
        cleanup
    }
    fn end(&self, reason: EndReason) -> EndReason {
        authority::invalidate(&self.authority);
        let reason = {
            let mut state = self.state.lock().unwrap();
            match state.status {
                SessionStatus::Ended(first) => first,
                _ => {
                    state.status = SessionStatus::Ended(reason);
                    reason
                }
            }
        };
        self.changed.send_replace(());
        reason
    }

    // Read actual original capabilities only. No notification, mutation,
    // resource transfer or common-authority fallback belongs in this helper.
    fn original_capability_failure(state: &State) -> Option<EndReason> {
        let incomplete_remote = state.status == SessionStatus::RemoteReady
            && (state.parent.is_none() || state.portal.is_none() || state.actor.is_none());
        if incomplete_remote {
            Some(EndReason::SupervisorFailed)
        } else if let Some(reason) = state
            .parent
            .as_ref()
            .and_then(ParentAuthorization::original_failure)
        {
            Some(EndReason::Parent(reason))
        } else if let Some(portal) = &state.portal {
            // Normal actor exit follows its terminal status. Preserve that
            // concrete portal reason before using completion as a fallback.
            portal_failure(
                portal.status(),
                portal.original_current(),
                state.actor.as_ref().is_none_or(ActorCompletion::is_running),
                state.status == SessionStatus::RemoteReady,
            )
        } else if state
            .actor
            .as_ref()
            .is_some_and(|actor| !actor.is_running())
        {
            Some(EndReason::PortalActorTerminated)
        } else {
            None
        }
    }

    // Used only by concrete diagnostic frame transactions under original
    // escrow custody. Rechecked on every scope; this is never a cached token.
    fn probe_remote_current(&self) -> Result<(), EndReason> {
        let state = self.state.lock().unwrap();
        if let SessionStatus::Ended(reason) = state.status {
            return Err(reason);
        }
        if let Some(reason) = Self::original_capability_failure(&state) {
            return Err(reason);
        }
        if state.status != SessionStatus::RemoteReady || !authority::current(&self.authority) {
            return Err(EndReason::SupervisorFailed);
        }
        Ok(())
    }

    /// Checks the original capabilities directly. Notifications only schedule
    /// cleanup; a delayed supervisor does not extend authorization.
    fn status(&self) -> SessionStatus {
        let mut state = self.state.lock().unwrap();
        if matches!(state.status, SessionStatus::Ended(_)) {
            return state.status;
        }
        let failure = Self::original_capability_failure(&state);
        if let Some(reason) = failure {
            authority::invalidate(&self.authority);
            state.status = SessionStatus::Ended(reason);
        }
        // An atomic common revocation does not identify which owner failed.
        // Fail closed without latching a fabricated cause ahead of its publisher.
        let status = if failure.is_none() && !authority::current(&self.authority) {
            SessionStatus::Ended(EndReason::SupervisorFailed)
        } else {
            state.status
        };
        drop(state);
        if failure.is_some() {
            self.changed.send_replace(());
            self.cancel.send_replace(true);
        }
        status
    }

    // Cleanup cause selection ignores the non-latching common-token fallback.
    // Only original observations or an explicit end publication name the cause.
    fn recorded_failure(&self) -> Option<EndReason> {
        let _ = self.status();
        match self.state.lock().unwrap().status {
            SessionStatus::Ended(reason) => Some(reason),
            _ => None,
        }
    }

    fn advance(&self, next: SessionStatus) {
        let mut state = self.state.lock().unwrap();
        if !matches!(state.status, SessionStatus::Ended(_)) {
            state.status = next;
        }
        drop(state);
        self.changed.send_replace(());
    }

    fn cancel(&self) {
        authority::invalidate(&self.authority);
        // Preserve a previously authoritative terminal reason before cancellation.
        let _ = self.status();
        // Close the composite gate before waking the retained cleanup owner.
        self.end(EndReason::Cancelled);
        self.cancel.send_replace(true);
    }
}

// This is the production precedence decision, shared with ordinary tests.
// Mutex poisoning is deliberately not repaired here. Existing portal cancel/Drop
// unwrap behavior can be process-fatal; this owner does not promise arbitrary
// panic recovery or successful cleanup after a poisoned mutex.
fn portal_failure(
    status: PortalStatus,
    current: bool,
    actor_running: bool,
    remote_ready: bool,
) -> Option<EndReason> {
    match status {
        PortalStatus::Ended(error) => Some(EndReason::Portal(error)),
        _ if !actor_running => Some(EndReason::PortalActorTerminated),
        _ if !current => Some(EndReason::Portal(PortalError::Cancelled)),
        PortalStatus::Pending if remote_ready => Some(EndReason::SupervisorFailed),
        _ => None,
    }
}

pub(super) struct OwnedPortalSession {
    shared: Arc<Shared>,
    owner: RetainedTask<SessionCleanup>,
    changes: watch::Receiver<()>,
    custody: CustodyObservation,
}

/// Keep an observation before consuming stop if a cancelled waiter must be
/// retried. Cloning this capability cannot cancel, release, or abort the owner.
#[derive(Clone)]
pub(super) struct SessionCompletion {
    shared: Arc<Shared>,
    custody: CustodyObservation,
    owner: RetainedTask<SessionCleanup>,
}

impl SessionCompletion {
    pub fn original_cleanup_status(&self) -> OriginalCleanupStatus {
        match self.owner.snapshot() {
            None => OriginalCleanupStatus::Pending,
            Some(Ok(cleanup))
                if self.custody.snapshot() == CustodyState::Completed
                    && self.shared.cleanup_confirmed(&cleanup) =>
            {
                OriginalCleanupStatus::OriginalLifecycleComplete
            }
            Some(_) => OriginalCleanupStatus::Unconfirmed,
        }
    }
    pub fn snapshot(&self) -> Option<Result<SessionCleanup, WorkerFailure>> {
        self.owner.snapshot()
    }

    pub async fn wait(&mut self) -> Result<SessionCleanup, WorkerFailure> {
        self.owner.wait().await
    }
}

impl OwnedPortalSession {
    pub fn observe_custody(&self) -> CustodyObservation {
        self.custody.clone()
    }

    pub fn observe_cleanup(&self) -> SessionCompletion {
        SessionCompletion {
            shared: self.shared.clone(),
            custody: self.custody.clone(),
            owner: self.owner.clone(),
        }
    }

    pub fn begin(original: tauri::WebviewWindow) -> Result<Self, ParentError> {
        tokio::runtime::Handle::try_current().map_err(|_| ParentError::Unavailable)?;
        let permit = SessionPermit::reserve()?;
        // Enforce the existing 32-parent bound before spawning any task.
        let parent = ParentLease::begin(original)?;
        Ok(Self::from_parent(parent, Connection::session(), permit))
    }

    /// Creates the common one-way authority before original-window dispatch.
    /// The binding must be consumed by the real raw source; abandoning it revokes.
    pub fn begin_authorized(
        original: tauri::WebviewWindow,
    ) -> Result<(Self, CaptureAuthorityBinding), ParentError> {
        tokio::runtime::Handle::try_current().map_err(|_| ParentError::Unavailable)?;
        let permit = SessionPermit::reserve()?;
        let (authority, binding) = CaptureAuthority::pair();
        let parent = ParentLease::begin_with_authority(original, Some(authority))?;
        Ok((
            Self::from_parent(parent, Connection::session(), permit),
            binding,
        ))
    }

    // A connector future creates exactly one dedicated connection. The same
    // production owner is used for a future private-address integration fixture.
    fn from_parent(
        parent: ParentLease,
        connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
        permit: SessionPermit,
    ) -> Self {
        let authority = parent.authority();
        let (cancel, cancellation) = watch::channel(false);
        let receipt_identity = permit.receipt_identity.clone();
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
        let owner_state = shared.clone();
        // Construct the owner guard before spawn, not inside its first poll.
        let work = Owner {
            _authority_guard: AuthorityGuard::new(authority.clone()),
            resources: Some(SessionResources {
                parent,
                portal: None,
                connection: None,
            }),
            shared: owner_state,
            cancel: cancellation,
        };
        let (work, custody) = SessionCustody::new(work.run(connect), permit, authority.clone());
        let owner = RetainedTask::spawn_with_authority(work, authority);
        let changes = shared.changed.subscribe();
        Self {
            shared,
            owner,
            changes,
            custody,
        }
    }

    pub fn status(&self) -> SessionStatus {
        if matches!(self.owner.snapshot(), Some(Err(_))) {
            self.shared.end(EndReason::SupervisorFailed);
        }
        self.shared.status()
    }

    /// Wake for state transitions or a joined worker failure. A completion
    /// receipt remains separate; repeated status notifications may coalesce.
    pub async fn changed(&mut self) -> SessionStatus {
        if let status @ SessionStatus::Ended(_) = self.status() {
            return status;
        }
        tokio::select! {
            _ = self.changes.changed() => {},
            _ = self.owner.wait() => {},
        }
        self.status()
    }

    pub fn is_remote_current(&self) -> bool {
        self.status() == SessionStatus::RemoteReady
    }

    pub fn cancel(&self) {
        self.shared.cancel();
    }

    /// No timeout is manufactured into success. Dropping this wait, including
    /// before its first poll, requests cancellation but cannot abort the owner.
    pub async fn stop_and_wait(mut self) -> Result<SessionCleanup, WorkerFailure> {
        self.cancel();
        self.owner.wait().await
    }
}

impl Drop for OwnedPortalSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

enum PortalOwner {
    Acquiring(OwnedScreenCast),
    Remote(OwnedPortalRemote),
}

impl PortalOwner {
    async fn stop_and_wait(self) -> Result<PortalJoinOutcome, WorkerFailure> {
        // Keep the real wrapper in this directly nested future, not in a
        // second independently destructible Tokio retained worker.
        Ok(match self {
            Self::Acquiring(owner) => owner.stop_and_wait_joined().await,
            Self::Remote(owner) => owner.stop_and_wait_joined().await,
        })
    }
}

struct SessionResources {
    parent: ParentLease,
    portal: Option<PortalOwner>,
    connection: Option<Connection>,
}
impl SessionResources {
    async fn cleanup(mut self, reason: EndReason, shared: &Shared) -> SessionCleanup {
        let portal = match self.portal.take() {
            Some(owner) => Some(owner.stop_and_wait().await),
            None => None,
        };
        // Parent remains owned throughout portal join and connection teardown.
        let connection_closed = match self.connection.take() {
            Some(connection) => {
                if connection.is_closed() {
                    Some(true)
                } else {
                    let witness = connection.clone();
                    let close = tokio::time::timeout(CONNECT_TIMEOUT, connection.close()).await;
                    Some(matches!(close, Ok(Ok(()))) || witness.is_closed())
                }
            }
            None => None,
        };
        let parent = self.parent.stop_and_wait().await;
        // Observers retain no GTK resource, but drop their permits after cleanup.
        {
            let mut state = shared.state.lock().unwrap();
            state.parent = None;
            state.portal = None;
            state.actor = None;
        }
        let cleanup = SessionCleanup {
            reason,
            portal,
            connection_closed,
            parent,
        };
        let mut proof = shared.cleanup_proof.lock().unwrap();
        assert!(
            proof.final_cleanup.replace(cleanup).is_none(),
            "original Session completed twice"
        );
        cleanup
    }
}

struct Owner {
    // First field revokes before any original resource on ordinary unwinding.
    _authority_guard: AuthorityGuard,
    resources: Option<SessionResources>,
    shared: Arc<Shared>,
    cancel: watch::Receiver<bool>,
}
impl Owner {
    async fn run(
        mut self,
        connect: impl Future<Output = zbus::Result<Connection>>,
    ) -> SessionCleanup {
        let reason = match self.acquire_remote(connect).await {
            Ok(()) => self.wait_remote().await,
            Err(reason) => reason,
        };
        let reason = self.shared.recorded_failure().unwrap_or(reason);
        let reason = self.shared.end(reason);
        self.resources
            .take()
            .expect("owned session resources")
            .cleanup(reason, &self.shared)
            .await
    }

    async fn acquire_remote(
        &mut self,
        connect: impl Future<Output = zbus::Result<Connection>>,
    ) -> Result<(), EndReason> {
        let identifier = tokio::select! {
            biased;
            _ = cancelled(&mut self.cancel) => return Err(EndReason::Cancelled),
            result = self.resources.as_mut().expect("owned acquisition resources").parent.await_parent() => match result {
                Ok(identifier) => identifier,
                Err(error) => return Err(EndReason::Parent(error)),
            },
        };
        let Some(authorization) = self
            .resources
            .as_mut()
            .expect("owned acquisition resources")
            .parent
            .authorization(&identifier)
        else {
            return Err(EndReason::Parent(ParentError::SurfaceInvalidated));
        };
        self.shared.state.lock().unwrap().parent = Some(authorization.clone());
        self.shared.advance(SessionStatus::Connecting);
        let connection = tokio::select! {
            biased;
            _ = cancelled(&mut self.cancel) => return Err(EndReason::Cancelled),
            _ = authorization.original_invalidated() => return Err(EndReason::Parent(ParentError::SurfaceInvalidated)),
            result = tokio::time::timeout(CONNECT_TIMEOUT, connect) => match result {
                Ok(Ok(connection)) => connection,
                Ok(Err(_)) => return Err(EndReason::ConnectionFailed),
                Err(_) => return Err(EndReason::ConnectionTimedOut),
            },
        };
        self.resources
            .as_mut()
            .expect("owned acquisition resources")
            .connection = Some(connection.clone());
        self.shared
            .cleanup_proof
            .lock()
            .unwrap()
            .connection_acquired = Some(true);
        if let Some(reason) = self.shared.recorded_failure() {
            return Err(reason);
        }
        let operation = match OwnedScreenCast::start_remote_with_authority(
            connection,
            identifier.as_str().to_owned(),
            self.shared.authority.clone(),
        ) {
            Ok(operation) => operation,
            Err(error) => return Err(EndReason::Portal(error)),
        };
        self.shared.cleanup_proof.lock().unwrap().portal = Some(operation.cleanup_proof());
        let mut observation = operation.observe();
        let mut completion = operation.observe_completion();
        {
            let mut state = self.shared.state.lock().unwrap();
            state.portal = Some(observation.clone());
            state.actor = Some(completion.clone());
        }
        self.resources
            .as_mut()
            .expect("owned acquisition resources")
            .portal = Some(PortalOwner::Acquiring(operation));
        self.shared.advance(SessionStatus::AcquiringRemote);
        loop {
            if let Some(reason) = self.shared.recorded_failure() {
                return Err(reason);
            }
            match observation.status() {
                PortalStatus::Ended(error) => return Err(EndReason::Portal(error)),
                PortalStatus::Ready(_)
                    if matches!(
                        self.resources
                            .as_mut()
                            .expect("owned acquisition resources")
                            .portal,
                        Some(PortalOwner::Acquiring(_))
                    ) =>
                {
                    // Recheck immediately before transfer and again after it.
                    if let Some(reason) = self.shared.recorded_failure() {
                        return Err(reason);
                    }
                    let Some(PortalOwner::Acquiring(operation)) = self
                        .resources
                        .as_mut()
                        .expect("owned acquisition resources")
                        .portal
                        .take()
                    else {
                        unreachable!()
                    };
                    match operation.try_into_remote_retained() {
                        Ok(remote) => {
                            self.resources
                                .as_mut()
                                .expect("owned acquisition resources")
                                .portal = Some(PortalOwner::Remote(remote))
                        }
                        Err((operation, error)) => {
                            self.resources
                                .as_mut()
                                .expect("owned acquisition resources")
                                .portal = Some(PortalOwner::Acquiring(operation));
                            return Err(EndReason::Portal(error));
                        }
                    }
                    if let Some(reason) = self.shared.recorded_failure() {
                        return Err(reason);
                    }
                    self.shared.advance(SessionStatus::RemoteReady);
                    return Ok(());
                }
                _ => {}
            }
            tokio::select! {
                biased;
                _ = cancelled(&mut self.cancel) => return Err(EndReason::Cancelled),
                _ = authorization.original_invalidated() => return Err(EndReason::Parent(ParentError::SurfaceInvalidated)),
                _ = completion.terminated() => return Err(self.shared.recorded_failure().unwrap_or(EndReason::PortalActorTerminated)),
                _ = observation.changed() => {},
            }
        }
    }

    async fn wait_remote(&mut self) -> EndReason {
        let (authorization, mut observation, mut completion) = {
            let state = self.shared.state.lock().unwrap();
            (
                state.parent.clone().expect("acquired original parent"),
                state.portal.clone().expect("acquired original portal"),
                state.actor.clone().expect("acquired original actor"),
            )
        };
        loop {
            if let Some(reason) = self.shared.recorded_failure() {
                return reason;
            }
            tokio::select! {
                biased;
                _ = cancelled(&mut self.cancel) => return EndReason::Cancelled,
                _ = authorization.original_invalidated() => return EndReason::Parent(ParentError::SurfaceInvalidated),
                _ = completion.terminated() => return self.shared.recorded_failure().unwrap_or(EndReason::PortalActorTerminated),
                _ = observation.changed() => {},
            }
        }
    }
}

async fn cancelled(receiver: &mut watch::Receiver<bool>) {
    loop {
        let value = *receiver.borrow_and_update();
        if value || receiver.changed().await.is_err() {
            return;
        }
    }
}

// Real owner/connector seam; no test-created readiness or mirror capability.
#[cfg(test)]
pub(super) fn begin_with_test_parent(
    parent: ParentLease,
    connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    permit: SessionPermit,
) -> OwnedPortalSession {
    OwnedPortalSession::from_parent(parent, connect, permit)
}

#[cfg(test)]
pub(super) fn reserve_test_session() -> Result<SessionPermit, ParentError> {
    SessionPermit::reserve()
}

#[cfg(test)]
#[path = "linux_portal_session_tests.rs"]
mod tests;

#[path = "linux_portal_session_child.rs"]
pub(super) mod child;
