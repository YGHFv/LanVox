use super::*;
use std::future::Future;
use std::task::{Context, Poll, Waker};
use tokio::sync::oneshot;

fn control() -> Arc<Shared> {
    let receipt_identity = Arc::new(());
    let mut proof = SessionProof::new(receipt_identity.clone());
    proof.connection_acquired = None; // control sentinel is not an original Owner
    Arc::new(Shared {
        receipt_identity,
        cleanup_proof: Mutex::new(proof),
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
            custody: CustodyObservation(watch::channel(CustodyState::Pending).1),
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
    let receipt_identity = Arc::new(());
    let mut proof = SessionProof::new(receipt_identity.clone());
    proof.connection_acquired = None; // control sentinel is not an original Owner
    let shared = Shared {
        receipt_identity,
        cleanup_proof: Mutex::new(proof),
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

// Actual production custody mechanism; private mechanical tests do not replace
// the separate real Session/GTK/portal runtime destruction qualification.
#[test]
fn custody_ready_returns_actual_output_and_drops_capture_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Witness(Arc<AtomicUsize>);
    impl Drop for Witness {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let drops = Arc::new(AtomicUsize::new(0));
    let witness = Witness(drops.clone());
    let (authority, _binding) = CaptureAuthority::pair();
    let permit = SessionPermit::reserve().unwrap();
    let (work, observation) = SessionCustody::new(
        async move {
            let _witness = witness;
            ReleaseOutcome::Unconfirmed
        },
        permit,
        Some(authority.clone()),
    );
    let mut work = Box::pin(work);
    assert_eq!(
        work.as_mut().poll(&mut Context::from_waker(Waker::noop())),
        Poll::Ready(ReleaseOutcome::Unconfirmed)
    );
    assert_eq!(observation.snapshot(), CustodyState::Completed);
    assert!(!authority.is_current());
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert!(work.permit.is_none());
    drop(work);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
#[ignore = "intentional bounded quarantine; run exact in its own process"]
fn session_custody_capacity_and_drop_matrix() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Witness {
        drops: Arc<AtomicUsize>,
        authority: CaptureAuthority,
    }
    impl Drop for Witness {
        fn drop(&mut self) {
            assert!(!self.authority.is_current());
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }
    assert_eq!(SESSION_OUTSTANDING.load(Ordering::SeqCst), 0);
    let (completed, retained_observer) = SessionCustody::new(
        std::future::ready(ReleaseOutcome::Unconfirmed),
        SessionPermit::reserve().unwrap(),
        None,
    );
    assert_eq!(SESSION_OUTSTANDING.load(Ordering::SeqCst), 1);
    let mut completed = Box::pin(completed);
    assert_eq!(
        completed
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Ready(ReleaseOutcome::Unconfirmed)
    );
    assert_eq!(retained_observer.snapshot(), CustodyState::Completed);
    assert_eq!(SESSION_OUTSTANDING.load(Ordering::SeqCst), 0);
    drop(completed);
    // Keep this observation through the full matrix; it must not own capacity.
    let drops = Arc::new(AtomicUsize::new(0));
    for index in 0..SESSION_LIMIT {
        let permit = SessionPermit::reserve().unwrap();
        let (authority, _binding) = CaptureAuthority::pair();
        let witness = Witness {
            drops: drops.clone(),
            authority: authority.clone(),
        };
        let (work, observation) = SessionCustody::new(
            async move {
                let _witness = witness;
                std::future::pending::<()>().await;
            },
            permit,
            Some(authority.clone()),
        );
        let mut work = Box::pin(work);
        if index % 2 == 1 {
            assert!(work
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending());
        }
        drop(work);
        assert!(!authority.is_current());
        assert_eq!(observation.snapshot(), CustodyState::Abandoned);
    }
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    assert_eq!(SESSION_OUTSTANDING.load(Ordering::SeqCst), SESSION_LIMIT);
    assert!(matches!(SessionPermit::reserve(), Err(ParentError::Busy)));
    assert_eq!(retained_observer.snapshot(), CustodyState::Completed);
    println!("\nsession-custody-capacity-complete:32");
}

#[test]
fn shared_admission_has_one_reservation_and_observer_does_not_keep_it() {
    let admission = Arc::new(SessionPermit::reserve().unwrap());
    let weak = Arc::downgrade(&admission);
    let bundle_reference = admission.clone();
    let (mut work, observation) =
        SessionCustody::with_admission(std::future::ready(17), admission, None);
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(Pin::new(&mut work).poll(&mut cx), Poll::Ready(17));
    assert_eq!(observation.snapshot(), CustodyState::Completed);
    assert!(weak.upgrade().is_some(), "real bundle reservation remains");
    drop(bundle_reference);
    assert!(
        weak.upgrade().is_none(),
        "observer has no admission ownership"
    );
}

// Probe scope is notification-free even when original status must end/revoke.
// These tests invoke actual Shared methods; no portal/GTK success is simulated.
#[cfg(feature = "native-frame-fixture")]
#[test]
fn frame_probe_does_not_publish_or_revoke_for_missing_original_capabilities() {
    let (authority, _binding) = CaptureAuthority::pair();
    let receipt_identity = Arc::new(());
    let mut proof = SessionProof::new(receipt_identity.clone());
    proof.connection_acquired = None; // control sentinel is not an original Owner
    let shared = Shared {
        receipt_identity,
        cleanup_proof: Mutex::new(proof),
        authority: Some(authority.clone()),
        state: Mutex::new(State {
            status: SessionStatus::RemoteReady,
            parent: None,
            portal: None,
            actor: None,
        }),
        changed: watch::channel(()).0,
        cancel: watch::channel(false).0,
    };
    let changes = shared.changed.subscribe();
    let cancellations = shared.cancel.subscribe();
    assert_eq!(
        shared.probe_remote_current(),
        Err(EndReason::SupervisorFailed)
    );
    assert_eq!(
        shared.state.lock().unwrap().status,
        SessionStatus::RemoteReady
    );
    assert!(authority.is_current());
    assert!(!changes.has_changed().unwrap());
    assert!(!cancellations.has_changed().unwrap());
    // Original publication is still required and preserves its real behavior.
    assert_eq!(
        shared.status(),
        SessionStatus::Ended(EndReason::SupervisorFailed)
    );
    assert!(!authority.is_current());
    assert!(changes.has_changed().unwrap());
    assert!(cancellations.has_changed().unwrap());
}

#[cfg(feature = "native-frame-fixture")]
#[test]
fn frame_probe_refuses_acquisition_and_preserves_original_sticky_reason() {
    let shared = control();
    let changes = shared.changed.subscribe();
    let cancellations = shared.cancel.subscribe();
    assert_eq!(
        shared.probe_remote_current(),
        Err(EndReason::SupervisorFailed)
    );
    assert_eq!(
        shared.state.lock().unwrap().status,
        SessionStatus::AcquiringParent
    );
    assert!(!changes.has_changed().unwrap());
    assert!(!cancellations.has_changed().unwrap());
    shared.end(EndReason::ConnectionFailed);
    let changes = shared.changed.subscribe();
    let cancellations = shared.cancel.subscribe();
    assert_eq!(
        shared.probe_remote_current(),
        Err(EndReason::ConnectionFailed)
    );
    assert_eq!(
        shared.state.lock().unwrap().status,
        SessionStatus::Ended(EndReason::ConnectionFailed)
    );
    assert!(!changes.has_changed().unwrap());
    assert!(!cancellations.has_changed().unwrap());
}

#[test]
fn copy_receipt_and_equal_numeric_fields_cannot_mint_original_cleanup_proof() {
    let state = control();
    let cleanup = SessionCleanup {
        reason: EndReason::Cancelled,
        portal: None,
        connection_closed: None,
        parent: ReleaseOutcome::Released,
    };
    assert!(!state.cleanup_confirmed(&cleanup));
    let identity = Arc::new(());
    let mut proof = SessionProof::new(identity.clone());
    proof.final_cleanup = Some(cleanup);
    assert!(!proof.confirms(&Arc::new(()), &cleanup));
    proof.connection_acquired = None;
    assert!(!proof.confirms(&identity, &cleanup));
}
