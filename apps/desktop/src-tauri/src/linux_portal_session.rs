//! C7 private parent + portal lifetime owner. No native client, UI or sender.
//! RemoteReady is a held portal descriptor, never product CaptureReady.
#![allow(dead_code)]

use super::linux_capture_authority::{self as authority, AuthorityGuard};
use lanvox_video::{CaptureAuthority, CaptureAuthorityBinding};
use std::future::Future;
use std::sync::{Arc, Mutex};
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

struct Shared {
    authority: Option<CaptureAuthority>,
    state: Mutex<State>,
    changed: watch::Sender<()>,
    cancel: watch::Sender<bool>,
}

impl Shared {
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

    /// Checks the original capabilities directly. Notifications only schedule
    /// cleanup; a delayed supervisor does not extend authorization.
    fn status(&self) -> SessionStatus {
        let mut state = self.state.lock().unwrap();
        if matches!(state.status, SessionStatus::Ended(_)) {
            return state.status;
        }
        let incomplete_remote = state.status == SessionStatus::RemoteReady
            && (state.parent.is_none() || state.portal.is_none() || state.actor.is_none());
        let failure = if incomplete_remote {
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
        };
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
}

/// Keep an observation before consuming stop if a cancelled waiter must be
/// retried. Cloning this capability cannot cancel, release, or abort the owner.
#[derive(Clone)]
pub(super) struct SessionCompletion {
    owner: RetainedTask<SessionCleanup>,
}

impl SessionCompletion {
    pub fn snapshot(&self) -> Option<Result<SessionCleanup, WorkerFailure>> {
        self.owner.snapshot()
    }

    pub async fn wait(&mut self) -> Result<SessionCleanup, WorkerFailure> {
        self.owner.wait().await
    }
}

impl OwnedPortalSession {
    pub fn observe_cleanup(&self) -> SessionCompletion {
        SessionCompletion {
            owner: self.owner.clone(),
        }
    }

    pub fn begin(original: tauri::WebviewWindow) -> Result<Self, ParentError> {
        tokio::runtime::Handle::try_current().map_err(|_| ParentError::Unavailable)?;
        // Enforce the existing 32-parent bound before spawning any task.
        let parent = ParentLease::begin(original)?;
        Ok(Self::from_parent(parent, Connection::session()))
    }

    /// Creates the common one-way authority before original-window dispatch.
    /// The binding must be consumed by the real raw source; abandoning it revokes.
    pub fn begin_authorized(
        original: tauri::WebviewWindow,
    ) -> Result<(Self, CaptureAuthorityBinding), ParentError> {
        tokio::runtime::Handle::try_current().map_err(|_| ParentError::Unavailable)?;
        let (authority, binding) = CaptureAuthority::pair();
        let parent = ParentLease::begin_with_authority(original, Some(authority))?;
        Ok((Self::from_parent(parent, Connection::session()), binding))
    }

    // A connector future creates exactly one dedicated connection. The same
    // production owner is used for a future private-address integration fixture.
    fn from_parent(
        parent: ParentLease,
        connect: impl Future<Output = zbus::Result<Connection>> + Send + 'static,
    ) -> Self {
        let authority = parent.authority();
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
        let owner_state = shared.clone();
        // Construct the owner guard before spawn, not inside its first poll.
        let work = Owner {
            _authority_guard: AuthorityGuard::new(authority.clone()),
            parent,
            shared: owner_state,
            cancel: cancellation,
            portal: None,
            connection: None,
        };
        let owner = RetainedTask::spawn_with_authority(work.run(connect), authority);
        let changes = shared.changed.subscribe();
        Self {
            shared,
            owner,
            changes,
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
        let mut receipt = match self {
            Self::Acquiring(owner) => owner.retained_stop(),
            Self::Remote(owner) => owner.retained_stop(),
        };
        receipt.wait().await
    }
}

struct Owner {
    // First field drops before any original owner/connection on unwinding.
    _authority_guard: AuthorityGuard,
    parent: ParentLease,
    shared: Arc<Shared>,
    cancel: watch::Receiver<bool>,
    portal: Option<PortalOwner>,
    connection: Option<Connection>,
}

impl Owner {
    async fn run(
        mut self,
        connect: impl Future<Output = zbus::Result<Connection>>,
    ) -> SessionCleanup {
        let reason = self.acquire_and_wait(connect).await;
        // An actor completion/cancellation wake can race a concrete terminal
        // publication. Prefer the authoritative reason before latching fallback.
        let reason = self.shared.recorded_failure().unwrap_or(reason);
        let reason = self.shared.end(reason);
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
            let mut state = self.shared.state.lock().unwrap();
            state.parent = None;
            state.portal = None;
            state.actor = None;
        }
        SessionCleanup {
            reason,
            portal,
            connection_closed,
            parent,
        }
    }

    async fn acquire_and_wait(
        &mut self,
        connect: impl Future<Output = zbus::Result<Connection>>,
    ) -> EndReason {
        let identifier = tokio::select! {
            biased;
            _ = cancelled(&mut self.cancel) => return EndReason::Cancelled,
            result = self.parent.await_parent() => match result {
                Ok(identifier) => identifier,
                Err(error) => return EndReason::Parent(error),
            },
        };
        let Some(authorization) = self.parent.authorization(&identifier) else {
            return EndReason::Parent(ParentError::SurfaceInvalidated);
        };
        self.shared.state.lock().unwrap().parent = Some(authorization.clone());
        self.shared.advance(SessionStatus::Connecting);
        let connection = tokio::select! {
            biased;
            _ = cancelled(&mut self.cancel) => return EndReason::Cancelled,
            _ = authorization.original_invalidated() => return EndReason::Parent(ParentError::SurfaceInvalidated),
            result = tokio::time::timeout(CONNECT_TIMEOUT, connect) => match result {
                Ok(Ok(connection)) => connection,
                Ok(Err(_)) => return EndReason::ConnectionFailed,
                Err(_) => return EndReason::ConnectionTimedOut,
            },
        };
        self.connection = Some(connection.clone());
        if let Some(reason) = self.shared.recorded_failure() {
            return reason;
        }
        let operation = match OwnedScreenCast::start_remote_with_authority(
            connection,
            identifier.as_str().to_owned(),
            self.shared.authority.clone(),
        ) {
            Ok(operation) => operation,
            Err(error) => return EndReason::Portal(error),
        };
        let mut observation = operation.observe();
        let mut completion = operation.observe_completion();
        {
            let mut state = self.shared.state.lock().unwrap();
            state.portal = Some(observation.clone());
            state.actor = Some(completion.clone());
        }
        self.portal = Some(PortalOwner::Acquiring(operation));
        self.shared.advance(SessionStatus::AcquiringRemote);
        loop {
            if let Some(reason) = self.shared.recorded_failure() {
                return reason;
            }
            match observation.status() {
                PortalStatus::Ended(error) => return EndReason::Portal(error),
                PortalStatus::Ready(_)
                    if matches!(self.portal, Some(PortalOwner::Acquiring(_))) =>
                {
                    // Recheck immediately before transfer and again after it.
                    if let Some(reason) = self.shared.recorded_failure() {
                        return reason;
                    }
                    let Some(PortalOwner::Acquiring(operation)) = self.portal.take() else {
                        unreachable!()
                    };
                    match operation.try_into_remote_retained() {
                        Ok(remote) => self.portal = Some(PortalOwner::Remote(remote)),
                        Err((operation, error)) => {
                            self.portal = Some(PortalOwner::Acquiring(operation));
                            return EndReason::Portal(error);
                        }
                    }
                    if let Some(reason) = self.shared.recorded_failure() {
                        return reason;
                    }
                    self.shared.advance(SessionStatus::RemoteReady);
                }
                _ => {}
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
) -> OwnedPortalSession {
    OwnedPortalSession::from_parent(parent, connect)
}

#[cfg(test)]
#[path = "linux_portal_session_tests.rs"]
mod tests;
