//! Private retained join helper; no abort handle is exported.
#![allow(dead_code)]
use std::future::Future;
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkerFailure {
    WorkerJoinFailed,
    ReaperLost,
}

#[derive(Clone)]
pub(super) struct RetainedTask<T: Clone> {
    result: watch::Receiver<Option<Result<T, WorkerFailure>>>,
}

impl<T: Clone + Send + Sync + 'static> RetainedTask<T> {
    /// Requires a live Tokio runtime. The reaper owns and actually awaits the
    /// worker JoinHandle even when all public result waiters are dropped.
    pub fn spawn(work: impl Future<Output = T> + Send + 'static) -> Self {
        let worker = tokio::spawn(work);
        let (sender, result) = watch::channel(None);
        tokio::spawn(async move {
            let joined = worker.await.map_err(|_| WorkerFailure::WorkerJoinFailed);
            sender.send_replace(Some(joined));
        });
        Self { result }
    }

    pub fn snapshot(&self) -> Option<Result<T, WorkerFailure>> {
        // Observe sender closure before taking the value: reading None first
        // could race a final send+close and misreport ReaperLost.
        let closed = self.result.has_changed().is_err();
        let value = self.result.borrow().clone();
        value.or_else(|| closed.then_some(Err(WorkerFailure::ReaperLost)))
    }

    /// Cancel-safe observation; neither this future nor this handle owns abort.
    pub async fn wait(&mut self) -> Result<T, WorkerFailure> {
        loop {
            if let Some(value) = self.snapshot() {
                return value;
            }
            if self.result.changed().await.is_err() {
                return self.snapshot().unwrap_or(Err(WorkerFailure::ReaperLost));
            }
        }
    }
}

#[cfg(test)]
#[path = "linux_retained_task_tests.rs"]
mod tests;
