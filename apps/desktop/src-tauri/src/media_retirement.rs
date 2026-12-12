//! Actual original-owner retirement used by the private Linux coordinator.
//! Its receipt covers media only, independently of original portal cleanup.
use super::{EncoderPresence, EncoderWorkerTerminal, ScreenShareSession, StreamPublication};
use lanvox_core::{LocalStreamLease, LocalStreamRetirement, LocalStreamRetirementError};
use lanvox_video::VideoTelemetry;
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EncoderJoin {
    NeverSpawned,
    Returned,
    CaughtPanic,
    UncaughtPanic,
    Missing,
    ReaperFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ForwarderJoin {
    Returned,
    Cancelled,
    Panicked,
    Missing,
    Failed,
}

fn join_encoder(worker: std::thread::JoinHandle<EncoderWorkerTerminal>) -> EncoderJoin {
    match worker.join() {
        Ok(EncoderWorkerTerminal::Returned) => EncoderJoin::Returned,
        Ok(EncoderWorkerTerminal::CaughtPanic) => EncoderJoin::CaughtPanic,
        Err(_) => EncoderJoin::UncaughtPanic,
    }
}

async fn join_forwarder(worker: Option<tokio::task::JoinHandle<()>>) -> ForwarderJoin {
    match worker {
        Some(worker) => match worker.await {
            Ok(()) => ForwarderJoin::Returned,
            Err(error) if error.is_cancelled() => ForwarderJoin::Cancelled,
            Err(error) if error.is_panic() => ForwarderJoin::Panicked,
            Err(_) => ForwarderJoin::Failed,
        },
        None => ForwarderJoin::Missing,
    }
}

struct OriginalPublication {
    publication: Arc<StreamPublication>,
    lease: LocalStreamLease,
    fact: LocalStreamRetirement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PublicationFailure {
    Missing,
    Poisoned,
    Core(LocalStreamRetirementError),
    IdentityMismatch,
}

pub(super) struct MediaRetirementOutcome {
    encoder: EncoderJoin,
    forwarder: ForwarderJoin,
    telemetry: VideoTelemetry,
    original: Result<OriginalPublication, PublicationFailure>,
}

impl MediaRetirementOutcome {
    #[cfg(test)]
    pub(super) fn encoder(&self) -> EncoderJoin {
        self.encoder
    }

    #[cfg(test)]
    pub(super) fn forwarder(&self) -> ForwarderJoin {
        self.forwarder
    }

    pub(super) fn telemetry(&self) -> &VideoTelemetry {
        &self.telemetry
    }

    #[cfg(test)]
    pub(super) fn publication_failure(&self) -> Option<PublicationFailure> {
        self.original.as_ref().err().copied()
    }

    pub(super) fn joins_settled(&self) -> bool {
        matches!(
            self.encoder,
            EncoderJoin::NeverSpawned
                | EncoderJoin::Returned
                | EncoderJoin::CaughtPanic
                | EncoderJoin::UncaughtPanic
        ) && matches!(
            self.forwarder,
            ForwarderJoin::Returned | ForwarderJoin::Cancelled | ForwarderJoin::Panicked
        )
    }

    pub(super) fn panicked(&self) -> bool {
        matches!(
            self.encoder,
            EncoderJoin::CaughtPanic | EncoderJoin::UncaughtPanic
        ) || self.forwarder == ForwarderJoin::Panicked
    }

    /// Local publication absence and media joins only, not portal/child cleanup.
    /// A settled panic is preserved separately by panicked().
    pub(super) fn confirms(&self, publication: &Arc<StreamPublication>) -> bool {
        let Ok(original) = &self.original else {
            return false;
        };
        if !self.joins_settled() || !Arc::ptr_eq(&original.publication, publication) {
            return false;
        }
        // Never recover poison into evidence. Drop the app lock before core use.
        let lease = match publication.lease.lock() {
            Ok(lease) => lease.clone(),
            Err(_) => return false,
        };
        original.fact.confirms(&publication.engine, &original.lease)
            && original.fact.confirms(&publication.engine, &lease)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ObservationFailure {
    ReaperLost,
}

/// An observation handle, never an owner of either original abort/join handle.
#[derive(Clone)]
pub(super) struct RetainedMediaRetirement {
    result: watch::Receiver<Option<Arc<MediaRetirementOutcome>>>,
}

impl RetainedMediaRetirement {
    pub(super) fn snapshot(
        &self,
    ) -> Option<Result<Arc<MediaRetirementOutcome>, ObservationFailure>> {
        // Closure first prevents None+close from racing a final send+close.
        let closed = self.result.has_changed().is_err();
        let value = self.result.borrow().clone();
        value
            .map(Ok)
            .or_else(|| closed.then_some(Err(ObservationFailure::ReaperLost)))
    }

    #[cfg(test)]
    pub(super) async fn wait(&mut self) -> Result<Arc<MediaRetirementOutcome>, ObservationFailure> {
        loop {
            if let Some(result) = self.snapshot() {
                return result;
            }
            if self.result.changed().await.is_err() {
                return self
                    .snapshot()
                    .unwrap_or(Err(ObservationFailure::ReaperLost));
            }
        }
    }
}

impl ScreenShareSession {
    /// The error returns the sole original stopped bundle, retaining its joins.
    /// Future manager wiring must call this after taking it out of its lock.
    pub(super) fn begin_retirement(
        mut self,
    ) -> Result<RetainedMediaRetirement, Box<ScreenShareSession>> {
        self.request_stop();
        let runtime = match tokio::runtime::Handle::try_current() {
            Ok(runtime) => runtime,
            Err(_) => return Err(Box::new(self)),
        };
        let publication = self
            .forwarder
            .as_ref()
            .and_then(|forwarder| forwarder.publication.clone());
        // stop serialized against all existing replacement paths. They require
        // the original lease to remain current, which stop has invalidated.
        let target = publication
            .as_ref()
            .ok_or(PublicationFailure::Missing)
            .and_then(|publication| {
                publication
                    .lease
                    .lock()
                    .map(|lease| lease.clone())
                    .map_err(|_| PublicationFailure::Poisoned)
            });
        let never_spawned = self.encoder_presence == EncoderPresence::NotSpawned;
        let encoder = self
            .worker
            .take()
            .map(|worker| runtime.spawn_blocking(move || join_encoder(worker)));
        let forwarder = self
            .forwarder
            .as_mut()
            .and_then(|forwarder| forwarder.worker.take());
        let (publish, result) = watch::channel(None);
        // Dropping this detached task's JoinHandle cannot cancel it. Its future
        // retains the original session until both original joins are observed.
        runtime.spawn(async move {
            let encoder_join = async move {
                match encoder {
                    Some(worker) => worker.await.unwrap_or(EncoderJoin::ReaperFailed),
                    None if never_spawned => EncoderJoin::NeverSpawned,
                    None => EncoderJoin::Missing,
                }
            };
            let forwarder_join = join_forwarder(forwarder);
            let (encoder, forwarder) = tokio::join!(encoder_join, forwarder_join);
            let original = target.and_then(|lease| {
                let publication = publication.ok_or(PublicationFailure::Missing)?;
                // No app mutex or manager lock is held across the core stop.
                let fact = publication
                    .engine
                    .stop_local_stream_with_retirement(&lease)
                    .map_err(PublicationFailure::Core)?;
                if !fact.confirms(&publication.engine, &lease) {
                    return Err(PublicationFailure::IdentityMismatch);
                }
                Ok(OriginalPublication {
                    publication,
                    lease,
                    fact,
                })
            });
            // Missing/failed joins cannot become evidence through telemetry.
            let mut telemetry = self.stop();
            if matches!(
                encoder,
                EncoderJoin::CaughtPanic | EncoderJoin::UncaughtPanic
            ) {
                telemetry.last_error = Some("screen-share worker panicked".into());
            }
            // Release the original capturer/raw proxy before exposing any receipt.
            drop(self);
            publish.send_replace(Some(Arc::new(MediaRetirementOutcome {
                encoder,
                forwarder,
                telemetry,
                original,
            })));
        });
        Ok(RetainedMediaRetirement { result })
    }
}

#[cfg(test)]
mod join_mapping_tests {
    use super::*;

    // These map real JoinHandle results only. They cannot create a report or
    // stand in for the original Session/Forwarder tests in the sibling module.
    #[test]
    fn encoder_join_preserves_caught_and_uncaught_panic() {
        assert_eq!(
            join_encoder(std::thread::spawn(|| EncoderWorkerTerminal::Returned)),
            EncoderJoin::Returned
        );
        assert_eq!(
            join_encoder(std::thread::spawn(|| EncoderWorkerTerminal::CaughtPanic)),
            EncoderJoin::CaughtPanic
        );
        assert_eq!(
            join_encoder(std::thread::spawn(|| panic!("encoder join mapping"))),
            EncoderJoin::UncaughtPanic
        );
    }

    #[tokio::test]
    async fn forwarder_await_distinguishes_return_cancel_panic_and_missing() {
        assert_eq!(
            join_forwarder(Some(tokio::spawn(async {}))).await,
            ForwarderJoin::Returned
        );
        let cancelled = tokio::spawn(std::future::pending::<()>());
        cancelled.abort();
        assert_eq!(
            join_forwarder(Some(cancelled)).await,
            ForwarderJoin::Cancelled
        );
        assert_eq!(
            join_forwarder(Some(tokio::spawn(async {
                panic!("forwarder join mapping")
            })))
            .await,
            ForwarderJoin::Panicked
        );
        assert_eq!(join_forwarder(None).await, ForwarderJoin::Missing);
    }
}
