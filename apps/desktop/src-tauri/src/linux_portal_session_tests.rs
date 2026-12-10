use super::*;
use std::future::Future;
use std::task::{Context, Poll, Waker};
use tokio::sync::oneshot;

fn control() -> Arc<Shared> {
    Arc::new(Shared {
        authority: None,
        state: Mutex::new(State {
            status: SessionStatus::AcquiringParent,
            parent: None,
            portal: None,
            actor: None,
        }),
        changed: watch::channel(()).0,
        cancel: watch::channel(false).0,
    })
}

#[test]
fn cancel_closes_gate_before_notifying_and_first_observed_reason_is_sticky() {
    let state = control();
    let mut cancellation = state.cancel.subscribe();
    state.end(EndReason::ConnectionFailed);
    state.cancel();
    assert_eq!(
        state.status(),
        SessionStatus::Ended(EndReason::ConnectionFailed)
    );
    assert!(*cancellation.borrow_and_update());
    state.advance(SessionStatus::RemoteReady);
    assert_eq!(
        state.status(),
        SessionStatus::Ended(EndReason::ConnectionFailed)
    );
}

#[test]
fn a_phase_label_without_original_capabilities_never_authorizes() {
    let state = control();
    state.advance(SessionStatus::RemoteReady);
    assert_eq!(
        state.status(),
        SessionStatus::Ended(EndReason::SupervisorFailed)
    );
}

// This checks the actual public handle/retainer seam. It does not stand in for
// ParentLease/GTK/portal cleanup: the sentinel receipt explicitly says unconfirmed.
fn handle_with_blocked_worker() -> (
    OwnedPortalSession,
    oneshot::Sender<()>,
    oneshot::Receiver<()>,
    Arc<Shared>,
) {
    let shared = control();
    let mut cancellation = shared.cancel.subscribe();
    let (release_tx, release_rx) = oneshot::channel();
    let (finished_tx, finished_rx) = oneshot::channel();
    let owner = RetainedTask::spawn(async move {
        cancelled(&mut cancellation).await;
        release_rx.await.unwrap();
        finished_tx.send(()).unwrap();
        SessionCleanup {
            reason: EndReason::Cancelled,
            portal: None,
            connection_closed: None,
            parent: ReleaseOutcome::Unconfirmed,
        }
    });
    let changes = shared.changed.subscribe();
    (
        OwnedPortalSession {
            shared: shared.clone(),
            owner,
            changes,
        },
        release_tx,
        finished_rx,
        shared,
    )
}

#[tokio::test]
async fn dropping_unpolled_consuming_stop_requests_cancel_without_aborting_worker() {
    let (handle, release, finished, state) = handle_with_blocked_worker();
    drop(handle.stop_and_wait());
    assert_eq!(state.status(), SessionStatus::Ended(EndReason::Cancelled));
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), finished)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn dropping_pending_stop_leaves_retained_cleanup_running() {
    let (handle, release, finished, state) = handle_with_blocked_worker();
    let mut stop = Box::pin(handle.stop_and_wait());
    assert!(matches!(
        stop.as_mut().poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
    drop(stop);
    assert_eq!(state.status(), SessionStatus::Ended(EndReason::Cancelled));
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), finished)
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn authoritative_terminal_reason_precedes_actor_completion_fallback() {
    for reason in [PortalError::SessionClosed, PortalError::OwnerChanged] {
        assert_eq!(
            portal_failure(PortalStatus::Ended(reason), false, false, false),
            Some(EndReason::Portal(reason))
        );
    }
    assert_eq!(
        portal_failure(PortalStatus::Pending, true, false, false),
        Some(EndReason::PortalActorTerminated)
    );
}

#[tokio::test]
async fn cleanup_observer_survives_cancelled_consuming_stop() {
    let (handle, release, finished, _) = handle_with_blocked_worker();
    let mut receipt = handle.observe_cleanup();
    drop(handle.stop_and_wait());
    assert!(receipt.snapshot().is_none());
    release.send(()).unwrap();
    finished.await.unwrap();
    // Only the retained join receipt, not the preceding event, is authoritative.
    let outcome = tokio::time::timeout(Duration::from_secs(2), receipt.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(outcome.parent, ReleaseOutcome::Unconfirmed);
    assert!(outcome.portal.is_none());
}

#[test]
fn common_revocation_fails_closed_without_latching_an_invented_cause() {
    let (authority, _binding) = CaptureAuthority::pair();
    let shared = Shared {
        authority: Some(authority.clone()),
        state: Mutex::new(State {
            status: SessionStatus::AcquiringParent,
            parent: None,
            portal: None,
            actor: None,
        }),
        changed: watch::channel(()).0,
        cancel: watch::channel(false).0,
    };
    authority.invalidate();
    assert_eq!(
        shared.status(),
        SessionStatus::Ended(EndReason::SupervisorFailed)
    );
    assert_eq!(
        shared.state.lock().unwrap().status,
        SessionStatus::AcquiringParent
    );
    shared.end(EndReason::Portal(PortalError::SessionClosed));
    assert_eq!(
        shared.status(),
        SessionStatus::Ended(EndReason::Portal(PortalError::SessionClosed))
    );
}
