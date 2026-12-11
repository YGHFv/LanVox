//! Diagnostic-gated child-safe custody; not portal or async cleanup completion.
#![allow(dead_code)]

use super::linux_child_lifetime::{CleanupReceipt, Observation, Owner, Plan, State};
use lanvox_video::CaptureAuthority;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const LIMIT: usize = 32;
// One real limit across every T, independent of the lifetime engine's limit.
static ADMITTED: AtomicUsize = AtomicUsize::new(0);

struct Permit;

impl Permit {
    fn acquire() -> Option<Self> {
        ADMITTED
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < LIMIT).then_some(count + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        ADMITTED.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Contents<T> {
    held: Option<(T, Permit)>,
    available: bool,
}

struct Slot<T> {
    authority: CaptureAuthority,
    contents: Mutex<Contents<T>>,
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        self.authority.invalidate();
        // No cleanup receiver survives. A successful child wait does not permit
        // bare-dropping a resource whose caller-specific cleanup never ran.
        // This exceptional quarantine keeps its *real* admission permit. It
        // cannot grow past LIMIT, and exhausts admission until process exit.
        let contents = self.contents.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(held) = contents.held.take() {
            std::mem::forget(held);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CustodyStatus {
    Pending,
    Available,
    Taken,
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TakeError {
    NotAvailable,
    AlreadyTaken,
    Unconfirmed,
}

pub(super) struct StartFailure<T> {
    pub value: T,
}

/// Holds the real Owner through its private cancellation closure. Dropping it
/// requests stop; actual child wait remains owned by the engine's OS thread.
pub(super) struct ChildControl {
    cancel: Box<dyn Fn() + Send>,
    authority: CaptureAuthority,
    observation: Observation,
}

impl ChildControl {
    pub fn cancel(&self) {
        self.authority.invalidate();
        (self.cancel)();
    }

    pub fn observe_child(&self) -> Observation {
        self.observation.clone()
    }

    /// Construct before spawning/capturing an async future. The guard contains
    /// only the original authority, no T, success sender or terminal proof.
    /// Engine run checks that authority independently of any Tokio runtime.
    pub fn cancellation_guard(&self) -> CustodyCancellationGuard {
        CustodyCancellationGuard {
            authority: self.authority.clone(),
        }
    }

    pub async fn stop_and_wait(mut self) -> State {
        self.cancel();
        self.observation.finished().await
    }
}

impl Drop for ChildControl {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) struct CustodyCancellationGuard {
    authority: CaptureAuthority,
}

impl Drop for CustodyCancellationGuard {
    fn drop(&mut self) {
        self.authority.invalidate();
    }
}

pub(super) struct CleanupObserver<T> {
    slot: Arc<Slot<T>>,
    child: Observation,
}

impl<T> Clone for CleanupObserver<T> {
    fn clone(&self) -> Self {
        Self {
            slot: self.slot.clone(),
            child: self.child.clone(),
        }
    }
}

impl<T> CleanupObserver<T> {
    pub fn snapshot(&self) -> CustodyStatus {
        let Ok(contents) = self.slot.contents.lock() else {
            return CustodyStatus::Unconfirmed;
        };
        if contents.held.is_none() {
            return CustodyStatus::Taken;
        }
        match self.child.snapshot() {
            State::Finished {
                cleanup: CleanupReceipt::ReturnedOk,
                ..
            } if contents.available => CustodyStatus::Available,
            State::Finished { .. } | State::ObserverLost => CustodyStatus::Unconfirmed,
            _ => CustodyStatus::Pending,
        }
    }

    pub async fn wait(&mut self) -> CustodyStatus {
        self.child.finished().await;
        self.snapshot()
    }

    /// Exactly one child-safe handoff. Releases this escrow's permit while the
    /// slot is locked. The caller now owns T and *all* subsequent cleanup duties.
    /// This does not claim async cleanup completed or retain an empty permit.
    pub fn try_take(&self) -> Result<T, TakeError> {
        let mut contents = self
            .slot
            .contents
            .lock()
            .map_err(|_| TakeError::Unconfirmed)?;
        if contents.held.is_none() {
            return Err(TakeError::AlreadyTaken);
        }
        match self.child.snapshot() {
            State::Finished {
                cleanup: CleanupReceipt::ReturnedOk,
                ..
            } if contents.available => {
                let (value, permit) = contents.held.take().expect("checked populated slot");
                drop(permit);
                Ok(value)
            }
            State::Finished { .. } | State::ObserverLost => Err(TakeError::Unconfirmed),
            _ => Err(TakeError::NotAvailable),
        }
    }
}

/// The ONLY completion authority is this fixed closure installed into actual
/// Owner::start. Neither receipts supplied by callers nor replayable booleans
/// can mark a slot available. Every call captures its own unique slot.
pub(super) fn start<T: Send + 'static>(
    plan: Plan,
    value: T,
    authority: CaptureAuthority,
) -> Result<(ChildControl, CleanupObserver<T>), StartFailure<T>> {
    if !authority.is_current() {
        authority.invalidate();
        return Err(StartFailure { value });
    }
    let Some(permit) = Permit::acquire() else {
        authority.invalidate();
        return Err(StartFailure { value });
    };
    let slot = Arc::new(Slot {
        authority: authority.clone(),
        contents: Mutex::new(Contents {
            held: Some((value, permit)),
            available: false,
        }),
    });
    let owner = Owner::start(plan, authority.clone(), slot.clone(), |custody, receipt| {
        // The unchanged engine calls this only after its actual wait scope or
        // proven no-spawn. Checking again is fail-closed, not public validation.
        if receipt.spawned && !receipt.reaped() {
            return Err(());
        }
        let mut contents = custody.contents.lock().map_err(|_| ())?;
        contents.available = true;
        // ReturnedOk here means custody publication, NOT resource cleanup.
        Ok(())
    });
    let owner = match owner {
        Ok(owner) => owner,
        Err(failure) => {
            // Engine returned before installing an OS owner. No private
            // finalizer ran; preserve the exact caller resource on admission or
            // thread-creation failure and release the unused escrow permit.
            drop(failure);
            let mut contents = slot.contents.lock().expect("unpublished slot");
            let (value, permit) = contents.held.take().expect("unstarted resource");
            drop(permit);
            return Err(StartFailure { value });
        }
    };
    let child = owner.observe();
    let control = ChildControl {
        cancel: Box::new(move || owner.cancel()),
        authority,
        observation: child.clone(),
    };
    Ok((control, CleanupObserver { slot, child }))
}

#[cfg(test)]
#[path = "linux_child_escrow_tests.rs"]
mod tests;

// Concrete diagnostic operation, never a callback or generic mutable accessor.
#[cfg(all(test, feature = "fd-import-fixture"))]
impl CleanupObserver<super::linux_portal_session::child::PortalChildBundle> {
    pub(super) fn queue_portal_import(
        &self,
        ticket: super::linux_portal_request::RemoteImportTicket,
        sender: super::linux_fd_import::ArmedSender,
    ) -> Result<super::linux_fd_import::ImportQueued, super::linux_portal_session::child::QueueError>
    {
        use super::linux_portal_session::child::QueueError;
        let mut contents = self
            .slot
            .contents
            .lock()
            .map_err(|_| QueueError::CustodyUnavailable)?;
        if contents.available
            || self.child.snapshot() != State::Running
            || !self.slot.authority.is_current()
        {
            return Err(QueueError::SessionNotReady);
        }
        let (bundle, _) = contents
            .held
            .as_mut()
            .ok_or(QueueError::CustodyUnavailable)?;
        // Slot -> Shared -> original parent/portal locks; no inverse acquisition
        // exists in finalizer/take/Drop. One nonblocking send, no await/callback.
        bundle.queue_import(ticket, sender)
    }
}
