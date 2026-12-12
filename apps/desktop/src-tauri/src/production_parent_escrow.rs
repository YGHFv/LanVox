use super::*;
// Intended include inside original linux_child_escrow, no module registration.
// Original Slot/Permit/Contents remain the only custody engine.
use crate::linux_child_lifetime::ChildReceipt;
use crate::linux_child_lifetime::{
    DriverAccess, FormatSnapshot, ParentError, ProductionFrameBinding, Reservation,
};
use crate::linux_portal_session::child::PortalChildBundle;
use std::num::NonZeroU64;
use std::time::Instant;

/// Unique install owner; no Clone and no arbitrary value/take getter.
pub(crate) struct PortalLiveInstall {
    slot: Arc<Slot<PortalChildBundle>>,
}
/// Only observation capability. Cannot finalize, rollback or return resources.
pub(crate) struct PortalLiveObservation {
    slot: Arc<Slot<PortalChildBundle>>,
}
pub(crate) type FixedPortalFinalizer = fn(PortalLiveInstall, ChildReceipt) -> Result<(), ()>;
impl PortalLiveInstall {
    pub(crate) fn prepare(
        mut value: PortalChildBundle,
        authority: CaptureAuthority,
        access: &DriverAccess,
    ) -> Result<(Self, PortalLiveObservation), StartFailure<Box<PortalChildBundle>>> {
        if !authority.is_current() || value.production_binding_for_driver(access).is_err() {
            authority.invalidate();
            return Err(StartFailure {
                value: Box::new(value),
            });
        }
        let Some(permit) = Permit::acquire() else {
            authority.invalidate();
            return Err(StartFailure {
                value: Box::new(value),
            });
        };
        let slot = Arc::new(Slot {
            authority,
            contents: Mutex::new(Contents {
                held: Some((value, permit)),
                available: false,
            }),
        });
        Ok((Self { slot: slot.clone() }, PortalLiveObservation { slot }))
    }
    pub(crate) fn finish(self, receipt: ChildReceipt) -> Result<(), ()> {
        if receipt.spawned && !receipt.reaped() {
            return Err(());
        }
        let mut contents = self.slot.contents.lock().map_err(|_| ())?;
        contents.available = true;
        Ok(())
    }
    /// Only actual failed Owner installation returns this typed failure. Original
    /// installer returns Err before any child can spawn; no caller no-child flag.
    pub(crate) fn recover_failed_install(
        failure: crate::linux_child_lifetime::StartFailure<Self, FixedPortalFinalizer>,
    ) -> PortalChildBundle {
        let crate::linux_child_lifetime::StartFailure {
            keepalive,
            finalize: _,
        } = failure;
        let mut contents = keepalive
            .slot
            .contents
            .lock()
            .expect("unpublished original slot");
        assert!(!contents.available, "failed installation never finalized");
        let (value, permit) = contents.held.take().expect("unique unstarted resource");
        drop(permit);
        value
    }
}
impl PortalLiveObservation {
    pub(crate) fn attach(self, child: Observation) -> CleanupObserver<PortalChildBundle> {
        CleanupObserver {
            slot: self.slot,
            child,
        }
    }
}

impl CleanupObserver<PortalChildBundle> {
    fn production_current<'a>(
        &self,
        contents: &'a mut Contents<PortalChildBundle>,
        access: &DriverAccess,
    ) -> Result<&'a mut ProductionFrameBinding, ParentError> {
        if contents.available
            || self.child.snapshot() != State::Running
            || !self.slot.authority.is_current()
        {
            return Err(ParentError::Unavailable);
        }
        let (bundle, _) = contents.held.as_mut().ok_or(ParentError::Unavailable)?;
        // Same original Shared->parent/portal/actor probe before each operation.
        bundle.production_binding_for_driver(access)
    }
    /// Terminal-only named operation. Never use production_current here:
    /// original authority was already revoked, and cannot authorize new work.
    pub(crate) fn production_stop_once(&self, access: &DriverAccess) {
        let mut contents = match self.slot.contents.try_lock() {
            Ok(contents) => contents,
            Err(std::sync::TryLockError::WouldBlock) => {
                #[cfg(all(test, feature = "native-frame-fixture"))]
                crate::linux_child_lifetime::stop_slot_busy(
                    self.child.snapshot() == State::Running,
                    !self.slot.authority.is_current(),
                );
                return;
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                #[cfg(all(test, feature = "native-frame-fixture"))]
                crate::linux_child_lifetime::stop_slot_poisoned();
                return;
            }
        };
        if contents.available || self.child.snapshot() != State::Running {
            return;
        }
        let Some((bundle, _)) = contents.held.as_mut() else {
            return;
        };
        // Original Slot still owns this exact bundle. A failed/late send never
        // retires its ticket or finalizes resources. Caller proceeds to kill/wait.
        #[cfg(all(test, feature = "native-frame-fixture"))]
        crate::linux_child_lifetime::stop_binding_entered();
        let _ = bundle.production_stop_once(access);
    }
    /// Fixed test holder of this original Slot; no FD/binding/ticket escapes.
    #[cfg(all(test, feature = "native-frame-fixture"))]
    pub(crate) fn qualification_hold_stop_slot(&self) -> Result<(), ()> {
        let state = crate::linux_child_lifetime::stop_holder_state().ok_or(())?;
        if !state.begin() {
            return Err(());
        }
        let original = self.clone();
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("lanvox-stop-slot-holder".into())
            .spawn(move || {
                let until = Instant::now() + std::time::Duration::from_secs(3);
                // The OS holder alone contends for this lock. Runtime never blocks.
                let contents = loop {
                    if shared.release_requested() || Instant::now() >= until {
                        shared.rescue();
                        return;
                    }
                    match original.slot.contents.try_lock() {
                        Ok(contents) => break contents,
                        Err(std::sync::TryLockError::WouldBlock) => {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        Err(std::sync::TryLockError::Poisoned(_)) => {
                            shared.rescue();
                            return;
                        }
                    }
                };
                if contents.available
                    || contents.held.is_none()
                    || !original.slot.authority.is_current()
                    || original.child.snapshot() != State::Running
                {
                    shared.rescue();
                    return;
                }
                shared.acquired();
                while !shared.release_requested() {
                    if Instant::now() >= until {
                        shared.rescue();
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                drop(contents);
                shared.released();
            })
            .map_err(|_| {
                state.rescue();
            })?;
        // Unique handle retained independently of the cancellable drive borrow.
        state.install_thread(thread);
        Ok(())
    }
    pub(crate) fn production_recheck(&self, access: &DriverAccess) -> Result<(), ParentError> {
        let mut contents = self.slot.contents.lock().map_err(|_| {
            self.slot.authority.invalidate();
            ParentError::Unavailable
        })?;
        self.production_current(&mut contents, access).map(|_| ())
    }
    pub(crate) fn production_fail(&self, access: &DriverAccess) {
        self.slot.authority.invalidate();
        let notice = self.slot.contents.lock().ok().and_then(|mut contents| {
            contents
                .held
                .as_mut()
                .and_then(|(bundle, _)| bundle.production_fail(access))
        });
        // Actual close/observer publication only after Slot guard dies.
        if let Some(notice) = notice {
            notice.publish();
        }
    }
}

// Syntax generation only: every expansion is a concrete named operation over
// original bundle. No callback/accessor is accepted at runtime.
macro_rules! production_operation {
    ($name:ident($($arg:ident: $ty:ty),*) -> $result:ty => $binding:ident) => {
        impl CleanupObserver<PortalChildBundle> {
            pub(crate) fn $name(&self, access: &DriverAccess, $($arg: $ty),*) -> Result<$result, ParentError> {
                let mut contents = self.slot.contents.lock().map_err(|_| {
                    self.slot.authority.invalidate();
                    ParentError::Unavailable
                })?;
                let result = self.production_current(&mut contents, access)
                    .and_then(|binding| binding.$binding(access, $($arg),*));
                drop(contents);
                if result.is_err() { self.production_fail(access); }
                result
            }
        }
    };
}
production_operation!(production_control() -> Option<[u8; 64]> => receive_control);
production_operation!(production_send(bytes: &[u8; 64]) -> bool => send_control);
production_operation!(production_format_snapshot(accepted: crate::linux_child_lifetime::Negotiated) -> FormatSnapshot => format_snapshot);
production_operation!(production_finish_format(snapshot: &FormatSnapshot) -> () => finish_format);
production_operation!(production_ready(accepted: crate::linux_child_lifetime::Negotiated) -> () => mark_ready);
production_operation!(production_reservation() -> Reservation => reservation_snapshot);
production_operation!(production_stage_ticket(reservation: &mut Reservation) -> Instant => stage_ticket);
production_operation!(production_bind_credit(request: NonZeroU64) -> () => bind_credit);
production_operation!(production_credit_queued(request: NonZeroU64) -> () => credit_queued);
production_operation!(production_data() -> Option<NonZeroU64> => poll_data);
production_operation!(production_no_frame(request: NonZeroU64, generation: NonZeroU64, dequeued: u64, queued: u64, errors: u32) -> () => cancel_no_frame);
