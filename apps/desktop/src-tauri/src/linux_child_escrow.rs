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

// No generic accessor/callback: these transactions operate only the original
// paired PortalChildBundle, behind its actual child-wait custody.
#[cfg(all(test, feature = "native-frame-fixture"))]
impl CleanupObserver<super::linux_portal_session::child::PortalChildBundle> {
    fn frame_current<'a>(
        &self,
        contents: &'a mut Contents<super::linux_portal_session::child::PortalChildBundle>,
    ) -> Result<
        &'a mut super::linux_portal_session::child::PortalChildBundle,
        super::linux_portal_session::child::FrameError,
    > {
        use super::linux_portal_session::child::FrameError;
        if contents.available
            || self.child.snapshot() != State::Running
            || !self.slot.authority.is_current()
        {
            return Err(FrameError::Unavailable);
        }
        let (bundle, _) = contents.held.as_mut().ok_or(FrameError::Unavailable)?;
        // Pure original capability probe: no watch publication under Slot.
        bundle.frame_eligibility()?;
        Ok(bundle)
    }

    fn frame_notice(
        &self,
        contents: &mut Contents<super::linux_portal_session::child::PortalChildBundle>,
        protocol_failed: bool,
    ) -> Option<super::linux_portal_session::child::FrameFailureNotice> {
        self.slot.authority.invalidate();
        contents.held.as_mut().map(|(bundle, _)| {
            if protocol_failed {
                bundle.frame_failure_notice()
            } else {
                bundle.frame_unavailable_notice()
            }
        })
    }

    // Fixed named commands only; never accepts a closure or caller resource.
    fn frame_command(
        &self,
        command: FrameCommand,
    ) -> Result<
        super::linux_portal_session::child::FrameProgress,
        super::linux_portal_session::child::FrameError,
    > {
        use super::linux_portal_session::child::FrameError;
        let mut contents = self.slot.contents.lock().map_err(|_| {
            self.slot.authority.invalidate();
            FrameError::Unavailable
        })?;
        let (result, failed) = match self.frame_current(&mut contents) {
            Ok(bundle) => (
                match command {
                    FrameCommand::Connect => bundle.frame_connect_owned(),
                    FrameCommand::Quiesce => bundle.frame_quiesce_owned(),
                    FrameCommand::FinishStop => bundle.frame_finish_stop_owned(),
                },
                true,
            ),
            Err(error) => (Err(error), false),
        };
        let notice = result
            .as_ref()
            .err()
            .and_then(|_| self.frame_notice(&mut contents, failed));
        drop(contents);
        if let Some(notice) = notice {
            notice.publish();
        }
        result
    }

    pub(super) fn connect_portal_frame(
        &self,
    ) -> Result<
        super::linux_portal_session::child::FrameProgress,
        super::linux_portal_session::child::FrameError,
    > {
        self.frame_command(FrameCommand::Connect)
    }
    pub(super) fn quiesce_portal_frame(
        &self,
    ) -> Result<
        super::linux_portal_session::child::FrameProgress,
        super::linux_portal_session::child::FrameError,
    > {
        self.frame_command(FrameCommand::Quiesce)
    }
    pub(super) fn finish_portal_frame_stop(
        &self,
    ) -> Result<
        super::linux_portal_session::child::FrameProgress,
        super::linux_portal_session::child::FrameError,
    > {
        self.frame_command(FrameCommand::FinishStop)
    }

    pub(super) fn poll_portal_frame(
        &self,
    ) -> Result<
        super::linux_portal_session::child::FrameProgress,
        super::linux_portal_session::child::FrameError,
    > {
        use super::linux_portal_session::child::{FrameError, FramePoll};
        let mut contents = self.slot.contents.lock().map_err(|_| {
            self.slot.authority.invalidate();
            FrameError::Unavailable
        })?;
        let (result, failed) = match self.frame_current(&mut contents) {
            Ok(bundle) => (bundle.frame_poll_owned(), true),
            Err(error) => (Err(error), false),
        };
        let notice = result
            .as_ref()
            .err()
            .and_then(|_| self.frame_notice(&mut contents, failed));
        drop(contents);
        if let Some(notice) = notice {
            notice.publish();
        }
        let snapshot = match result? {
            FramePoll::Progress(progress) => return Ok(progress),
            FramePoll::Format(snapshot) => snapshot,
        };
        // Actual format observer runs without Slot (can call external observer).
        let formatted = snapshot.apply_original_format();
        let mut contents = self.slot.contents.lock().map_err(|_| {
            self.slot.authority.invalidate();
            FrameError::Unavailable
        })?;
        let (result, failed) = match formatted {
            Err(error) => (Err(error), true),
            Ok(()) => match self.frame_current(&mut contents) {
                Ok(bundle) => (bundle.frame_finish_format(&snapshot), true),
                Err(error) => (Err(error), false),
            },
        };
        let notice = result
            .as_ref()
            .err()
            .and_then(|_| self.frame_notice(&mut contents, failed));
        drop(contents);
        // Strong original ingress/identity and callbacks die outside Slot.
        drop(snapshot);
        if let Some(notice) = notice {
            notice.publish();
        }
        result
    }

    pub(super) fn reserve_portal_frame_credit(
        &self,
    ) -> Result<
        super::linux_portal_session::child::FrameProgress,
        super::linux_portal_session::child::FrameError,
    > {
        use super::linux_portal_session::child::{FrameError, FrameProgress};
        let mut contents = self.slot.contents.lock().map_err(|_| {
            self.slot.authority.invalidate();
            FrameError::Unavailable
        })?;
        let (result, failed) = match self.frame_current(&mut contents) {
            Ok(bundle) => (bundle.frame_reservation_snapshot(), true),
            Err(error) => (Err(error), false),
        };
        let notice = result
            .as_ref()
            .err()
            .and_then(|_| self.frame_notice(&mut contents, failed));
        drop(contents);
        if let Some(notice) = notice {
            notice.publish();
        }
        let Some(mut candidate) = result? else {
            return Ok(FrameProgress::Pending);
        };
        // Original reserve may publish callbacks/close: always outside Slot.
        if !candidate.reserve_original_buffer() {
            return Ok(FrameProgress::Pending);
        }
        let mut contents = self.slot.contents.lock().map_err(|_| {
            self.slot.authority.invalidate();
            FrameError::Unavailable
        })?;
        let (result, failed) = match self.frame_current(&mut contents) {
            Ok(bundle) => (bundle.frame_install_credit(&mut candidate), true),
            Err(error) => (Err(error), false),
        };
        let notice = result
            .as_ref()
            .err()
            .and_then(|_| self.frame_notice(&mut contents, failed));
        drop(contents);
        // Rejected tickets and unused strong ingress never Drop under Slot.
        // A send error after installation leaves its ticket INSIDE the bundle.
        drop(candidate);
        if let Some(notice) = notice {
            notice.publish();
        }
        result
    }
}

#[cfg(all(test, feature = "native-frame-fixture"))]
enum FrameCommand {
    Connect,
    Quiesce,
    FinishStop,
}

#[cfg(all(test, feature = "fd-import-fixture"))]
#[path = "production_parent_escrow.rs"]
mod production;
#[cfg(all(test, feature = "fd-import-fixture"))]
pub(crate) use production::{FixedPortalFinalizer, PortalLiveInstall};
