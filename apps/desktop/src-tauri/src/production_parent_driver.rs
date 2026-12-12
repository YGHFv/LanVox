#[cfg(all(test, feature = "native-frame-fixture"))]
#[path = "production_parent_fault.rs"]
pub(super) mod fault;
#[cfg(all(test, feature = "native-frame-fixture"))]
#[path = "production_parent_inflight.rs"]
pub(super) mod inflight;
#[path = "production_parent_operation.rs"]
mod operation;
#[path = "production_transport.rs"]
mod production_transport;
#[cfg(test)]
#[path = "production_qualification_probe.rs"]
pub(crate) mod qualification;
pub(crate) use operation::manager::LinuxScreenShareManager;
#[cfg(all(test, feature = "fd-import-fixture"))]
pub(crate) use operation::prepare_window;
pub(crate) use operation::ProductionLaunch;
// Owner-private trusted control parser consumed by the disabled application owner.
#[path = "production_parent_binding.rs"]
mod binding;
#[path = "production_control_codec.rs"]
mod production_control_codec;
#[path = "production_control_v2.rs"]
mod production_control_v2;
#[path = "production_pixel_codec.rs"]
mod production_pixel_codec;

use super::{
    live_policy::{LivePublisher, SuccessfulTerminal},
    Observation, Owner, State,
};
use crate::linux_child_escrow::{CleanupObserver, FixedPortalFinalizer, PortalLiveInstall};
use crate::linux_portal_session::child::PortalChildBundle;
pub(crate) use binding::{
    CloseOriginal, DriverAccess, FormatSnapshot, ParentError, ProductionFrameBinding, Reservation,
};
use lanvox_video::CaptureAuthority;
pub(crate) use production_control_codec::Negotiated;
use production_control_codec::{Direction, Identity, Nodes, Record as V1};
use production_control_v2::Record;
use std::num::NonZeroU64;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
enum Phase {
    Hello,
    Format(Nodes),
    SendingAccepted,
    Ready(Negotiated),
    Live(Negotiated),
    Failed,
}
#[derive(Clone, Copy)]
enum Sent {
    Accepted(Negotiated),
    Ping(u64),
    Credit(NonZeroU64),
}
struct Outbound {
    bytes: [u8; 64],
    sent: Sent,
}
type ActualOwner = Owner<PortalLiveInstall, FixedPortalFinalizer>;

/// Returned only through original retained Session work, never JS or UI routes.
/// Named drive/cancel/observation only; no parsed health event or publisher API.
pub(crate) struct ProductionDriver {
    actual_owner: ActualOwner,
    publisher: LivePublisher,
    custody: CleanupObserver<PortalChildBundle>,
    access: DriverAccess,
    identity: Identity,
    source_node: u32,
    phase: Phase,
    outbound: Option<Outbound>,
    next_ping: Instant,
    next_credit: Instant,
    credit_pending: bool,
    stop_attempted: AtomicBool,
}
impl ProductionDriver {
    // Only original closed launch path calls this, not an external constructor.
    pub(super) fn start_actual(
        command: Command,
        bundle: PortalChildBundle,
        authority: CaptureAuthority,
        access: DriverAccess,
        identity: Identity,
        source_node: u32,
    ) -> Result<(Self, CleanupObserver<PortalChildBundle>), Box<PortalChildBundle>> {
        let (install, shell) = PortalLiveInstall::prepare(bundle, authority.clone(), &access)
            .map_err(|failure| failure.value)?;
        let finalize: FixedPortalFinalizer = PortalLiveInstall::finish;
        let (actual_owner, publisher) =
            match Owner::start_live(command, authority, install, finalize) {
                Ok(started) => started,
                Err(failure) => {
                    return Err(Box::new(PortalLiveInstall::recover_failed_install(failure)))
                }
            };
        let custody = shell.attach(actual_owner.observe());
        let now = Instant::now();
        let driver = Self {
            actual_owner,
            publisher,
            custody: custody.clone(),
            access,
            identity,
            source_node,
            phase: Phase::Hello,
            outbound: None,
            next_ping: now,
            next_credit: now,
            credit_pending: false,
            stop_attempted: AtomicBool::new(false),
        };
        Ok((driver, custody))
    }
    pub(crate) fn observe(&self) -> Observation {
        self.actual_owner.observe()
    }
    /// Revoke first. Stop is one best-effort nonblocking terminal command;
    /// neither a busy Slot nor socket backpressure delays original hard stop.
    fn revoke_stop_and_cancel(&self) {
        self.publisher.abort();
        if !self.stop_attempted.swap(true, Ordering::AcqRel) {
            #[cfg(all(test, feature = "native-frame-fixture"))]
            inflight::stop_attempted();
            self.custody.production_stop_once(&self.access);
        }
        self.actual_owner.cancel();
    }
    pub(crate) fn cancel(&self) {
        self.revoke_stop_and_cancel();
    }
    fn fail(&mut self) {
        self.phase = Phase::Failed;
        self.revoke_stop_and_cancel();
        self.custody.production_fail(&self.access);
    }
    fn recheck(&self) -> Result<(), ParentError> {
        self.custody.production_recheck(&self.access)?;
        // No publication. Pure private old-expiry/authority/terminal check.
        self.publisher
            .ensure_current()
            .map_err(|_| ParentError::Unavailable)
    }
    fn queue(&mut self, record: V1, sent: Sent) -> Result<(), ParentError> {
        if self.outbound.is_some() {
            return Err(ParentError::Protocol);
        }
        let bytes = production_control_v2::encode(self.identity, Record::Existing(record))
            .map_err(|_| ParentError::Protocol)?;
        self.outbound = Some(Outbound { bytes, sent });
        Ok(())
    }
    fn flush(&mut self) -> Result<(), ParentError> {
        let Some(outbound) = &self.outbound else {
            return Ok(());
        };
        self.recheck()?;
        if !self
            .custody
            .production_send(&self.access, &outbound.bytes)?
        {
            return Ok(());
        }
        let outbound = self.outbound.take().expect("original bounded outbound");
        match outbound.sent {
            Sent::Accepted(accepted) => self.phase = Phase::Ready(accepted),
            Sent::Ping(sequence) => {
                self.publisher
                    .ping_queued(sequence)
                    .map_err(|_| ParentError::Protocol)?;
            }
            Sent::Credit(request) => self
                .custody
                .production_credit_queued(&self.access, request)?,
        }
        Ok(())
    }
    fn control(&mut self, record: Record) -> Result<(), ParentError> {
        self.recheck()?;
        match (self.phase, record) {
            (Phase::Hello, Record::Existing(V1::Hello(nodes)))
                if nodes.source() == self.source_node =>
            {
                self.phase = Phase::Format(nodes);
            }
            (
                Phase::Format(nodes),
                Record::Existing(V1::Format {
                    generation,
                    accepted,
                }),
            ) if generation.get() == 1 && accepted.nodes() == nodes => {
                let snapshot = self
                    .custody
                    .production_format_snapshot(&self.access, accepted)?;
                // Original raw observer callback is outside original Slot.
                snapshot.apply_original()?;
                self.recheck()?;
                self.custody
                    .production_finish_format(&self.access, &snapshot)?;
                drop(snapshot);
                self.phase = Phase::SendingAccepted;
                self.queue(
                    V1::FormatAccepted {
                        generation,
                        accepted,
                    },
                    Sent::Accepted(accepted),
                )?;
            }
            (
                Phase::Ready(expected),
                Record::Existing(V1::Ready {
                    generation,
                    accepted,
                }),
            ) if generation.get() == 1 && accepted == expected => {
                self.custody.production_ready(&self.access, accepted)?;
                self.recheck()?;
                self.publisher
                    .validated_ready()
                    .map_err(|_| ParentError::Unavailable)?;
                #[cfg(test)]
                qualification::validated_ready();
                self.phase = Phase::Live(accepted);
                let now = Instant::now();
                self.next_ping = now
                    .checked_add(Duration::from_secs(1))
                    .ok_or(ParentError::Protocol)?;
                self.next_credit = now;
            }
            (
                Phase::Live(_),
                Record::Existing(V1::Pong {
                    sequence,
                    generation,
                }),
            ) if generation.get() == 1 => {
                self.recheck()?;
                self.publisher
                    .validated_pong(sequence.get())
                    .map_err(|_| ParentError::Protocol)?;
                #[cfg(test)]
                qualification::validated_pong();
            }
            (
                Phase::Live(_),
                Record::NoFrame {
                    request,
                    generation,
                    dequeued,
                    queued,
                    errors,
                },
            ) => {
                if !self.credit_pending {
                    return Err(ParentError::Protocol);
                }
                // Old aggregate and actual original capabilities checked before
                // consuming ticket, then again after actual raw cancellation.
                self.recheck()?;
                self.custody.production_no_frame(
                    &self.access,
                    request,
                    generation,
                    dequeued,
                    queued,
                    errors,
                )?;
                self.recheck()?;
                self.publisher
                    .successful_terminal(request.get(), SuccessfulTerminal::EmptyDisarmed)
                    .map_err(|_| ParentError::Unavailable)?;
                #[cfg(test)]
                qualification::checked_empty();
                self.credit_pending = false;
            }
            _ => return Err(ParentError::Protocol),
        }
        Ok(())
    }
    fn turn(&mut self) -> Result<(), ParentError> {
        self.recheck()?;
        self.flush()?;
        for _ in 0..8 {
            let Some(bytes) = self.custody.production_control(&self.access)? else {
                break;
            };
            let record = production_control_v2::decode(&bytes, self.identity, Direction::ToParent)
                .map_err(|_| ParentError::Protocol)?;
            self.control(record)?;
            // FormatAccepted must actually queue before accepting Ready.
            self.flush()?;
        }
        // Always inspect data, including startup/no-credit/retired requests.
        // Any packet without exact original live pending is terminal.
        if let Some(request) = self.custody.production_data(&self.access)? {
            self.recheck()?;
            self.publisher
                .successful_terminal(request.get(), SuccessfulTerminal::FrameSubmitted)
                .map_err(|_| ParentError::Unavailable)?;
            #[cfg(test)]
            qualification::actual_submission();
            self.credit_pending = false;
        }
        // The original production_data call has returned and released Slot.
        #[cfg(all(test, feature = "native-frame-fixture"))]
        if inflight::pending() {
            return Ok(());
        }
        self.flush()?;
        let Phase::Live(accepted) = self.phase else {
            return Ok(());
        };
        if self.outbound.is_some() {
            return Ok(());
        }
        let now = Instant::now();
        // Outstanding Pong correlation lives in private policy. Do not begin a
        // second Ping until it has actually been acknowledged.
        if now >= self.next_ping && !self.publisher.ping_pending() {
            self.recheck()?;
            let sequence = self
                .publisher
                .begin_ping()
                .map_err(|_| ParentError::Unavailable)?;
            let sequence = NonZeroU64::new(sequence).ok_or(ParentError::Protocol)?;
            self.queue(
                V1::Ping {
                    sequence,
                    generation: NonZeroU64::new(1).unwrap(),
                },
                Sent::Ping(sequence.get()),
            )?;
            self.next_ping = now
                .checked_add(Duration::from_secs(1))
                .ok_or(ParentError::Protocol)?;
        } else if !self.credit_pending && now >= self.next_credit {
            let mut reservation = self.custody.production_reservation(&self.access)?;
            // Reserve/unused ticket Drop outside Slot; original raw API may
            // publish callbacks on failures. No cross-await borrowed ticket.
            if reservation.reserve_original() {
                self.recheck()?;
                let acquired = self
                    .custody
                    .production_stage_ticket(&self.access, &mut reservation)?;
                drop(reservation);
                self.recheck()?;
                let request = self
                    .publisher
                    .begin_credit()
                    .map_err(|_| ParentError::Unavailable)?;
                let request = NonZeroU64::new(request).ok_or(ParentError::Protocol)?;
                self.custody.production_bind_credit(&self.access, request)?;
                self.credit_pending = true;
                self.next_credit = acquired
                    .checked_add(Duration::from_nanos(1_000_000_000u64.div_ceil(15)))
                    .ok_or(ParentError::Protocol)?;
                self.queue(
                    V1::Credit {
                        request,
                        generation: NonZeroU64::new(1).unwrap(),
                        frame_bytes: u32::try_from(accepted.layout().bytes())
                            .map_err(|_| ParentError::Protocol)?,
                    },
                    Sent::Credit(request),
                )?;
            }
        }
        self.flush()
    }
    /// Actual retained Session polls inline after original import queued. This
    /// future is cancel safe: dropping publisher revokes; owner waits separately.
    pub(crate) async fn drive(&mut self) -> Result<(), ParentError> {
        let mut child = self.actual_owner.observe();
        loop {
            if child.snapshot() != State::Running {
                self.fail();
                return Err(ParentError::Unavailable);
            }
            if let Err(error) = self.turn() {
                self.fail();
                return Err(error);
            }
            // Only a successfully validated incomplete record can arm this.
            // No Slot/raw/assembly borrow crosses this test-only await.
            #[cfg(all(test, feature = "native-frame-fixture"))]
            if inflight::pending() {
                let paused = if inflight::stop_contention_enabled() {
                    if self.custody.qualification_hold_stop_slot().is_err() {
                        self.fail();
                        return Err(ParentError::Unavailable);
                    }
                    inflight::wait_stop_outside_slot().await
                } else {
                    inflight::wait_outside_slot().await
                };
                if paused.is_err() {
                    self.fail();
                    return Err(ParentError::Unavailable);
                }
            }
            tokio::select! {
                biased;
                _ = child.finished() => { self.fail(); return Err(ParentError::Unavailable); }
                _ = tokio::time::sleep(Duration::from_millis(2)) => {},
            }
        }
    }
}
impl Drop for ProductionDriver {
    fn drop(&mut self) {
        self.revoke_stop_and_cancel();
    }
}
