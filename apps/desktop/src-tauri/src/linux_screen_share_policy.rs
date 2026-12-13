//! One operation-only policy; original native adapter supplies lifecycle facts.
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) struct Key {
    sequence: u64,
    original: Arc<()>,
}
impl Key {
    pub(crate) fn sequence(&self) -> u64 {
        self.sequence
    }
    pub(super) fn matches(&self, other: &Self) -> bool {
        self.sequence == other.sequence && Arc::ptr_eq(&self.original, &other.original)
    }
}

/// Unique resolution of the original prepare task; never reconstructed from DTOs.
#[derive(Debug)]
pub(crate) struct PreparationLease(Key);
impl PreparationLease {
    pub(crate) fn callback_key(&self) -> Key {
        self.0.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Preparing,
    WaitingFormat,
    WaitingFrame,
    Active,
    Stopping,
    Blocked,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cleanup {
    NoOperation,
    /// Exact original preparation returned before any Session dispatch.
    NotStarted,
    Pending,
    Confirmed,
    Unconfirmed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    UserStopped,
    PreparationFailed,
    CaptureFailed,
    OriginalEnded,
    CleanupUnconfirmed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) sequence: Option<u64>,
    pub(crate) phase: Phase,
    pub(crate) cleanup: Cleanup,
    pub(crate) reason: Option<Reason>,
    pub(crate) publication_committed: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BeginError {
    Occupied,
    Exhausted,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OriginalCleanup {
    Pending,
    Confirmed,
    Unconfirmed,
}

/// Private native adapter only. No arbitrary callback supplies completion facts.
mod sealed {
    pub trait Sealed {}
}
pub(crate) trait OriginalLifecycle: sealed::Sealed {
    /// One-way revoke media/gate and cancel original operation. Must not join/await.
    fn request_stop(&mut self);
    /// From this exact operation AND actual media retirement, without waiting.
    fn cleanup_snapshot(&self) -> OriginalCleanup;
}

#[derive(Debug)]
#[must_use = "Rejected attachment retains the original operation and preparation lease; return both to their original coordinator"]
pub(crate) struct RejectedAttachment<O> {
    lease: PreparationLease,
    operation: O,
}
impl<O> RejectedAttachment<O> {
    pub(crate) fn into_original(self) -> (PreparationLease, O) {
        (self.lease, self.operation)
    }
}

struct Slot<O: OriginalLifecycle> {
    key: Key,
    operation: Option<O>,
    phase: Phase,
    reason: Option<Reason>,
    stop_requested: bool,
}
impl<O: OriginalLifecycle> Slot<O> {
    fn stop_once(&mut self) {
        if self.stop_requested {
            return;
        }
        if let Some(operation) = self.operation.as_mut() {
            self.stop_requested = true;
            operation.request_stop();
        }
    }
}

/// Owns one original operation; never exposes a resource take or force-clear API.
pub(crate) struct Manager<O: OriginalLifecycle> {
    next_sequence: Option<u64>,
    slot: Option<Slot<O>>,
    last: Snapshot,
}
impl<O: OriginalLifecycle> Default for Manager<O> {
    fn default() -> Self {
        Self {
            next_sequence: Some(1),
            slot: None,
            last: Snapshot {
                sequence: None,
                phase: Phase::Idle,
                cleanup: Cleanup::NoOperation,
                reason: None,
                publication_committed: false,
            },
        }
    }
}
impl<O: OriginalLifecycle> Manager<O> {
    pub(crate) fn begin(&mut self) -> Result<PreparationLease, BeginError> {
        if self.slot.is_some() {
            return Err(BeginError::Occupied);
        }
        let sequence = self.next_sequence.ok_or(BeginError::Exhausted)?;
        self.next_sequence = sequence.checked_add(1);
        let key = Key {
            sequence,
            original: Arc::new(()),
        };
        self.slot = Some(Slot {
            key: key.clone(),
            operation: None,
            phase: Phase::Preparing,
            reason: None,
            stop_requested: false,
        });
        Ok(PreparationLease(key))
    }

    /// Err returns BOTH original values. Caller retains responsibility for them.
    pub(crate) fn attach(
        &mut self,
        lease: PreparationLease,
        operation: O,
    ) -> Result<Phase, RejectedAttachment<O>> {
        let Some(slot) = self.slot.as_mut() else {
            return Err(RejectedAttachment { lease, operation });
        };
        if !slot.key.matches(&lease.0) || slot.operation.is_some() {
            return Err(RejectedAttachment { lease, operation });
        }
        slot.operation = Some(operation);
        if slot.phase == Phase::Preparing {
            slot.phase = Phase::WaitingFormat;
        } else {
            // A stop/failure raced original creation; retain and cancel the late owner.
            slot.stop_once();
        }
        Ok(slot.phase)
    }

    /// Native preparation task only: no operation created, all unstarted resources disposed.
    /// This explicitly DOES NOT report successful original cleanup.
    pub(crate) fn finish_unstarted(
        &mut self,
        lease: PreparationLease,
    ) -> Result<(), PreparationLease> {
        let Some(slot) = self.slot.as_ref() else {
            return Err(lease);
        };
        if !slot.key.matches(&lease.0) || slot.operation.is_some() || slot.phase == Phase::Blocked {
            return Err(lease);
        }
        self.last = Snapshot {
            sequence: Some(slot.key.sequence),
            phase: Phase::Idle,
            cleanup: Cleanup::NotStarted,
            publication_committed: false,
            reason: Some(if slot.reason == Some(Reason::UserStopped) {
                Reason::UserStopped
            } else {
                Reason::PreparationFailed
            }),
        };
        self.slot = None;
        Ok(())
    }

    pub(crate) fn stop(&mut self, key: &Key) -> bool {
        self.request_stop(key, Reason::UserStopped)
    }
    pub(crate) fn fail(&mut self, key: &Key) -> bool {
        self.request_stop(key, Reason::CaptureFailed)
    }
    fn request_stop(&mut self, key: &Key, reason: Reason) -> bool {
        let Some(slot) = self.slot.as_mut() else {
            return false;
        };
        if !slot.key.matches(key) || matches!(slot.phase, Phase::Stopping | Phase::Blocked) {
            return false;
        }
        slot.phase = Phase::Stopping;
        slot.reason = Some(reason);
        slot.stop_once();
        true
    }

    // A retained coordinator Error can only restrict the slot. Its local join
    // never supplies remote, child, raw or media cleanup success.
    pub(super) fn original_coordinator_failed(&mut self, key: &Key) {
        let Some(slot) = self.slot.as_mut() else {
            return;
        };
        if !slot.key.matches(key) {
            return;
        }
        slot.stop_once();
        slot.phase = Phase::Blocked;
        slot.reason = Some(Reason::CleanupUnconfirmed);
    }

    /// No external completion event/boolean. Poll only this held original port.
    pub(crate) fn poll_cleanup(&mut self, key: &Key) -> bool {
        let Some(slot) = self.slot.as_mut() else {
            return false;
        };
        if !slot.key.matches(key) || slot.phase == Phase::Blocked {
            return false;
        }
        let Some(operation) = slot.operation.as_ref() else {
            return false;
        };
        let observed = operation.cleanup_snapshot();
        if observed == OriginalCleanup::Pending {
            return false;
        }
        if slot.phase != Phase::Stopping {
            slot.phase = Phase::Stopping;
            slot.reason = Some(Reason::OriginalEnded);
        }
        // Always revoke publication before retirement, even after spontaneous exit.
        slot.stop_once();
        if observed == OriginalCleanup::Unconfirmed {
            slot.phase = Phase::Blocked;
            slot.reason = Some(Reason::CleanupUnconfirmed);
            return false;
        }
        // The stop port may reveal a media retirement still pending. Re-read from
        // the exact held bundle; never reuse an optimistic pre-revocation snapshot.
        match slot
            .operation
            .as_ref()
            .expect("held original")
            .cleanup_snapshot()
        {
            OriginalCleanup::Pending => false,
            OriginalCleanup::Unconfirmed => {
                slot.phase = Phase::Blocked;
                slot.reason = Some(Reason::CleanupUnconfirmed);
                false
            }
            OriginalCleanup::Confirmed => {
                self.last = Snapshot {
                    sequence: Some(slot.key.sequence),
                    phase: Phase::Idle,
                    cleanup: Cleanup::Confirmed,
                    reason: slot.reason,
                    publication_committed: false,
                };
                self.slot = None;
                true
            }
        }
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        self.slot.as_ref().map_or(self.last, |slot| Snapshot {
            sequence: Some(slot.key.sequence),
            phase: slot.phase,
            cleanup: if slot.phase == Phase::Blocked {
                Cleanup::Unconfirmed
            } else {
                Cleanup::Pending
            },
            reason: slot.reason,
            publication_committed: slot.phase == Phase::Active,
        })
    }
}
impl<O: OriginalLifecycle> Drop for Manager<O> {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.as_mut() {
            slot.stop_once();
        }
    }
}

#[cfg(test)]
#[path = "linux_screen_share_policy_tests.rs"]
mod tests;

// Concrete original bundle only; DTOs, JS and tests outside this module cannot
// implement the sealed lifecycle or supply a cleanup-success boolean.
mod original_adapter {
    use super::super::OperationBundle;
    #[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
    use super::Arc;
    use super::{sealed, Key, Manager, OriginalCleanup, OriginalLifecycle, Phase};
    // Reads only the same concrete bundle's cached original-media observation.
    // Stop/Blocked are terminal against late format/IDR progress.
    impl Manager<OperationBundle> {
        #[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
        pub(in super::super) fn qualification_observe(
            &self,
            key: &Key,
        ) -> Option<OriginalObservation> {
            let slot = self.slot.as_ref()?;
            if !slot.key.matches(key) {
                return None;
            }
            let operation = slot.operation.as_ref()?;
            Some(OriginalObservation {
                cleanup: operation.cleanup.clone(),
                custody: operation.original.qualification_custody(),
                child: operation.original.qualification_child(),
                media: operation.media.clone(),
            })
        }

        pub(in super::super) fn original_media_progress(&mut self, key: &Key) {
            let Some(slot) = self.slot.as_mut() else {
                return;
            };
            if !slot.key.matches(key)
                || !matches!(
                    slot.phase,
                    Phase::WaitingFormat | Phase::WaitingFrame | Phase::Active
                )
            {
                return;
            }
            let Some(operation) = slot.operation.as_ref() else {
                return;
            };
            slot.phase = match operation.media.progress() {
                2 => Phase::Active,
                1 => Phase::WaitingFrame,
                _ => Phase::WaitingFormat,
            };
        }
    }

    #[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
    pub(in super::super) struct OriginalObservation {
        pub(in super::super) cleanup: crate::linux_retained_task::RetainedTask<
            crate::linux_portal_session::child::ChildCleanup,
        >,
        pub(in super::super) custody: crate::linux_portal_session::CustodyObservation,
        pub(in super::super) child: Option<crate::linux_child_lifetime::Observation>,
        pub(in super::super) media: Arc<super::super::media::OriginalMedia>,
    }
    impl sealed::Sealed for OperationBundle {}
    impl OriginalLifecycle for OperationBundle {
        fn request_stop(&mut self) {
            self.request_original_stop();
        }
        fn cleanup_snapshot(&self) -> OriginalCleanup {
            self.original_snapshot()
        }
    }
}

#[cfg(all(test, target_os = "linux", feature = "native-frame-fixture"))]
pub(super) use original_adapter::OriginalObservation;
