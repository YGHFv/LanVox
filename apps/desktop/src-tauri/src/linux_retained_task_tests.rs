use super::*;
use std::future::Future;
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use tokio::sync::oneshot;

#[tokio::test]
async fn dropping_wait_future_does_not_drop_worker_join() {
    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let mut task = RetainedTask::spawn(async move {
        entered_tx.send(()).unwrap();
        release_rx.await.unwrap();
        7_u32
    });
    entered_rx.await.unwrap();
    let mut wait = Box::pin(task.wait());
    assert!(matches!(
        wait.as_mut().poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
    drop(wait);
    assert!(task.snapshot().is_none());
    release_tx.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), task.wait())
            .await
            .unwrap(),
        Ok(7)
    );
}

#[tokio::test]
async fn dropping_last_public_handle_still_runs_worker() {
    let (release_tx, release_rx) = oneshot::channel();
    let (finished_tx, finished_rx) = oneshot::channel();
    let task = RetainedTask::spawn(async move {
        release_rx.await.unwrap();
        finished_tx.send(()).unwrap();
    });
    drop(task);
    release_tx.send(()).unwrap();
    // A worker-body event proves continued execution, not a join receipt.
    tokio::time::timeout(Duration::from_secs(2), finished_rx)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn actual_worker_panic_is_a_join_failure_not_success() {
    let mut task = RetainedTask::<()>::spawn(async { panic!("controlled owner panic") });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), task.wait())
            .await
            .unwrap(),
        Err(WorkerFailure::WorkerJoinFailed)
    );
}

#[test]
fn terminal_snapshot_reads_published_value_after_sender_close() {
    // Synthetic channel values check only snapshot semantics, not worker join.
    let (sender, result) = watch::channel(None);
    let observer = RetainedTask::<u32> { result };
    sender.send_replace(Some(Ok(12)));
    drop(sender);
    assert_eq!(observer.snapshot(), Some(Ok(12)));
}

#[test]
fn missing_terminal_value_after_sender_close_is_reaper_lost() {
    let (sender, result) = watch::channel(None);
    let observer = RetainedTask::<u32> { result };
    drop(sender);
    assert_eq!(observer.snapshot(), Some(Err(WorkerFailure::ReaperLost)));
}

#[tokio::test]
async fn cloned_result_observer_receives_actual_join_after_original_drop() {
    let (release_tx, release_rx) = oneshot::channel();
    let original = RetainedTask::spawn(async move {
        release_rx.await.unwrap();
        18_u32
    });
    let mut observer = original.clone();
    drop(original);
    assert!(observer.snapshot().is_none());
    release_tx.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), observer.wait())
            .await
            .unwrap(),
        Ok(18)
    );
}

#[tokio::test]
async fn bound_real_worker_join_receipt_follows_revocation() {
    let (authority, _binding) = lanvox_video::CaptureAuthority::pair();
    let mut task = RetainedTask::spawn_with_authority(async { 21_u32 }, Some(authority.clone()));
    assert_eq!(task.wait().await, Ok(21));
    assert!(!authority.is_current());
}

#[tokio::test]
async fn bound_controlled_panic_reports_join_error_and_revokes() {
    let (authority, _binding) = lanvox_video::CaptureAuthority::pair();
    let mut task = RetainedTask::<()>::spawn_with_authority(
        async { panic!("controlled outside-lock panic") },
        Some(authority.clone()),
    );
    assert_eq!(task.wait().await, Err(WorkerFailure::WorkerJoinFailed));
    assert!(!authority.is_current());
}

#[test]
fn runtime_destruction_revokes_before_missing_receipt_is_observable() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (authority, _binding) = lanvox_video::CaptureAuthority::pair();
    let task = {
        let _runtime = runtime.enter();
        RetainedTask::<()>::spawn_with_authority(std::future::pending(), Some(authority.clone()))
    };
    // No first poll for either task. Runtime shutdown is not a successful join.
    assert!(authority.is_current());
    drop(runtime);
    assert_eq!(task.snapshot(), Some(Err(WorkerFailure::ReaperLost)));
    assert!(!authority.is_current());
}
