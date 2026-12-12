//! Original PortalChildBundle stores this opaque qualification-path binding.
//! Not registered. Requires reviewed checked raw cancel and actual factory.
use super::production_control_codec::{Identity, Negotiated, Record as ControlRecord, StopReason};
use super::production_control_v2::{self, Record as ControlV2Record};
use super::production_pixel_codec::{Assembly, Credit, Format, Layout};
use super::production_transport::{DataBuffer, ParentChannels};
use lanvox_video::{
    CaptureCloseReason, CaptureSize, LinuxRawBufferTicket, LinuxRawCaptureIngress, LinuxRawFormat,
    LinuxRawLayout,
};
use std::io;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug)]
pub(crate) enum ParentError {
    Unavailable,
    Protocol,
    Transport(io::Error),
    Raw,
    Allocation,
}
fn native_format(layout: Layout) -> LinuxRawFormat {
    match layout.format() {
        Format::Bgrx => LinuxRawFormat::Bgrx,
        Format::Rgbx => LinuxRawFormat::Rgbx,
    }
}

struct SourceIdentity;

/// Non-Clone sealed operation identity; only the owner-private factory creates
/// it and only the actual driver retains it. No authority/feed API or getters.
pub(crate) struct DriverAccess(Arc<SourceIdentity>);

/// Stored inside actual original bundle/Slot, no Clone or public constructor.
pub(crate) struct ProductionFrameBinding {
    ingress: LinuxRawCaptureIngress,
    identity: Arc<SourceIdentity>,
    wire_identity: Identity,
    source_node: u32,
    channels: ParentChannels,
    data_record: DataBuffer,
    accepted: Option<Negotiated>,
    formatted: bool,
    ready: bool,
    failed: bool,
    stop_attempted: bool,
    pending: Option<Pending>,
    submitted: u64,
    retired: u64,
}
struct Pending {
    ticket: Option<LinuxRawBufferTicket>,
    credit: Option<Credit>,
    assembly: Option<Assembly>,
    sent: bool,
    any_chunk: bool,
}

/// Opaque original-source snapshots only, never a feed/protocol-health token.
pub(crate) struct FormatSnapshot {
    ingress: LinuxRawCaptureIngress,
    identity: Arc<SourceIdentity>,
    accepted: Negotiated,
}
impl FormatSnapshot {
    pub(crate) fn apply_original(&self) -> Result<(), ParentError> {
        let layout = self.accepted.layout();
        self.ingress
            .format_ready(
                1,
                CaptureSize {
                    width: layout.width(),
                    height: layout.height(),
                },
                native_format(layout),
            )
            .map_err(|_| ParentError::Raw)
    }
}
pub(crate) struct Reservation {
    ingress: LinuxRawCaptureIngress,
    identity: Arc<SourceIdentity>,
    accepted: Negotiated,
    ticket: Option<LinuxRawBufferTicket>,
    reserved_at: Option<Instant>,
}
impl Reservation {
    pub(crate) fn reserve_original(&mut self) -> bool {
        if self.ticket.is_some() {
            return false;
        }
        self.ticket = self.ingress.reserve_buffer(1);
        if self.ticket.is_some() {
            self.reserved_at = Some(Instant::now());
        }
        self.ticket.is_some()
    }
}
pub(crate) struct CloseOriginal {
    ingress: LinuxRawCaptureIngress,
    reason: CaptureCloseReason,
}
impl CloseOriginal {
    pub(crate) fn publish(self) {
        self.ingress.close(self.reason);
    }
}

impl ProductionFrameBinding {
    /// Only a future same-subtree original operation factory invokes this.
    /// Both endpoints/ingress are moved from its unique preparation transaction.
    /// No source/endpoint constructor is reexported to Session/JS/caller code.
    pub(super) fn from_original_factory(
        ingress: LinuxRawCaptureIngress,
        wire_identity: Identity,
        source_node: u32,
        channels: ParentChannels,
    ) -> Result<(Self, DriverAccess), ParentError> {
        if source_node == 0 || source_node > i32::MAX as u32 {
            return Err(ParentError::Protocol);
        }
        let data_record = DataBuffer::new().map_err(ParentError::Transport)?;
        let identity = Arc::new(SourceIdentity);
        let access = DriverAccess(identity.clone());
        Ok((
            Self {
                ingress,
                identity,
                wire_identity,
                source_node,
                channels,
                data_record,
                accepted: None,
                formatted: false,
                ready: false,
                failed: false,
                stop_attempted: false,
                pending: None,
                submitted: 0,
                retired: 0,
            },
            access,
        ))
    }
    pub(crate) fn assert_driver(&self, access: &DriverAccess) -> Result<(), ParentError> {
        if !Arc::ptr_eq(&self.identity, &access.0) {
            return Err(ParentError::Unavailable);
        }
        self.current()
    }
    fn current(&self) -> Result<(), ParentError> {
        if self.failed {
            Err(ParentError::Unavailable)
        } else {
            Ok(())
        }
    }
    pub(crate) fn fail(&mut self, access: &DriverAccess) -> Result<CloseOriginal, ParentError> {
        if !Arc::ptr_eq(&self.identity, &access.0) {
            return Err(ParentError::Unavailable);
        }
        self.failed = true;
        // No pending take, ticket Drop, successful cancellation or fake wait.
        Ok(self.original_failed_notice())
    }
    // Fixed terminal notices carry no ticket, endpoint or new authority. The
    // original Session publishes only after its async cleanup, outside Slot.
    pub(crate) fn original_cancelled_notice(&self) -> CloseOriginal {
        CloseOriginal {
            ingress: self.ingress.clone(),
            reason: CaptureCloseReason::Cancelled,
        }
    }
    pub(crate) fn original_failed_notice(&self) -> CloseOriginal {
        CloseOriginal {
            ingress: self.ingress.clone(),
            reason: CaptureCloseReason::OwnerFailed,
        }
    }
    /// Terminal-only exception: original sealed identity is sufficient after
    /// revocation. No caller bytes, labels, reason, timestamp or feed callback.
    pub(crate) fn stop_once(&mut self, access: &DriverAccess) -> Result<(), ParentError> {
        if !Arc::ptr_eq(&self.identity, &access.0) || self.stop_attempted {
            return Err(ParentError::Unavailable);
        }
        self.stop_attempted = true; // latch before encode/send, including errors
        let bytes = production_control_v2::encode(
            self.wire_identity,
            ControlV2Record::Existing(ControlRecord::Stop {
                sequence: NonZeroU64::new(1).expect("one terminal Stop"),
                reason: StopReason::ContextChanged,
            }),
        )
        .map_err(|_| ParentError::Protocol)?;
        // Exactly one DONTWAIT send; WouldBlock is terminal for this attempt.
        self.channels
            .send_control(&bytes)
            .map_err(ParentError::Transport)
    }
    pub(crate) fn receive_control(
        &self,
        access: &DriverAccess,
    ) -> Result<Option<[u8; 64]>, ParentError> {
        self.assert_driver(access)?;
        #[cfg(all(test, feature = "native-frame-fixture"))]
        if super::fault::take_control_disconnect() {
            self.channels
                .qualification_disconnect_control()
                .map_err(ParentError::Transport)?;
            super::fault::actual_shutdown_succeeded();
        }
        let result = self.channels.receive_control();
        #[cfg(all(test, feature = "native-frame-fixture"))]
        if result
            .as_ref()
            .is_err_and(|error| error.kind() == io::ErrorKind::UnexpectedEof)
        {
            super::fault::original_control_eof();
        }
        result.map_err(ParentError::Transport)
    }
    pub(crate) fn send_control(
        &self,
        access: &DriverAccess,
        bytes: &[u8; 64],
    ) -> Result<bool, ParentError> {
        self.assert_driver(access)?;
        match self.channels.send_control(bytes) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(false),
            Err(error) => Err(ParentError::Transport(error)),
        }
    }
    pub(crate) fn format_snapshot(
        &self,
        access: &DriverAccess,
        accepted: Negotiated,
    ) -> Result<FormatSnapshot, ParentError> {
        self.assert_driver(access)?;
        if self.accepted.is_some()
            || self.pending.is_some()
            || accepted.nodes().source() != self.source_node
        {
            return Err(ParentError::Protocol);
        }
        Ok(FormatSnapshot {
            ingress: self.ingress.clone(),
            identity: self.identity.clone(),
            accepted,
        })
    }
    pub(crate) fn finish_format(
        &mut self,
        access: &DriverAccess,
        snapshot: &FormatSnapshot,
    ) -> Result<(), ParentError> {
        self.assert_driver(access)?;
        if self.formatted
            || self.accepted.is_some()
            || self.pending.is_some()
            || !Arc::ptr_eq(&self.identity, &snapshot.identity)
            || snapshot.accepted.nodes().source() != self.source_node
        {
            return Err(ParentError::Protocol);
        }
        self.accepted = Some(snapshot.accepted);
        self.formatted = true;
        Ok(())
    }
    pub(crate) fn mark_ready(
        &mut self,
        access: &DriverAccess,
        accepted: Negotiated,
    ) -> Result<(), ParentError> {
        self.assert_driver(access)?;
        if !self.formatted || self.ready || self.accepted != Some(accepted) {
            return Err(ParentError::Protocol);
        }
        self.ready = true;
        Ok(())
    }
    pub(crate) fn reservation_snapshot(
        &self,
        access: &DriverAccess,
    ) -> Result<Reservation, ParentError> {
        self.assert_driver(access)?;
        if !self.ready || self.pending.is_some() {
            return Err(ParentError::Protocol);
        }
        Ok(Reservation {
            ingress: self.ingress.clone(),
            identity: self.identity.clone(),
            accepted: self.accepted.ok_or(ParentError::Protocol)?,
            ticket: None,
            reserved_at: None,
        })
    }
    /// Ticket enters original custody before private publisher.begin_credit.
    pub(crate) fn stage_ticket(
        &mut self,
        access: &DriverAccess,
        reservation: &mut Reservation,
    ) -> Result<Instant, ParentError> {
        self.assert_driver(access)?;
        if !self.ready
            || self.pending.is_some()
            || !Arc::ptr_eq(&self.identity, &reservation.identity)
            || self.accepted != Some(reservation.accepted)
            || reservation.ticket.is_none()
        {
            return Err(ParentError::Protocol);
        }
        let acquired = reservation.reserved_at.ok_or(ParentError::Protocol)?;
        self.pending = Some(Pending {
            ticket: reservation.ticket.take(),
            credit: None,
            assembly: None,
            sent: false,
            any_chunk: false,
        });
        Ok(acquired)
    }
    pub(crate) fn bind_credit(
        &mut self,
        access: &DriverAccess,
        request: NonZeroU64,
    ) -> Result<(), ParentError> {
        self.assert_driver(access)?;
        if !self.ready || request.get() <= self.retired {
            return Err(ParentError::Protocol);
        }
        let layout = self.accepted.ok_or(ParentError::Protocol)?.layout();
        let pending = self.pending.as_mut().ok_or(ParentError::Protocol)?;
        if pending.ticket.is_none() || pending.credit.is_some() {
            return Err(ParentError::Protocol);
        }
        let credit = Credit::new(
            self.wire_identity.operation(),
            self.wire_identity.epoch(),
            request.get(),
            1,
        )
        .map_err(|_| ParentError::Protocol)?;
        // Allocation failure leaves the actual ticket in this original bundle.
        let assembly = Assembly::new(credit, layout).map_err(|_| ParentError::Allocation)?;
        pending.credit = Some(credit);
        pending.assembly = Some(assembly);
        Ok(())
    }
    pub(crate) fn credit_queued(
        &mut self,
        access: &DriverAccess,
        request: NonZeroU64,
    ) -> Result<(), ParentError> {
        self.assert_driver(access)?;
        let pending = self.pending.as_mut().ok_or(ParentError::Protocol)?;
        if pending.sent || pending.credit.is_none_or(|c| c.request() != request.get()) {
            return Err(ParentError::Protocol);
        }
        pending.sent = true;
        Ok(())
    }
    /// One original packet maximum. Full matching frame only consumes the ticket.
    /// Must run inside original Slot with actual capability/currentness probes.
    pub(crate) fn poll_data(
        &mut self,
        access: &DriverAccess,
    ) -> Result<Option<NonZeroU64>, ParentError> {
        self.assert_driver(access)?;
        let Some(record) = self
            .channels
            .receive_data(&mut self.data_record)
            .map_err(ParentError::Transport)?
        else {
            return Ok(None);
        };
        let pending = self.pending.as_mut().ok_or(ParentError::Protocol)?;
        if !self.ready || !pending.sent {
            return Err(ParentError::Protocol);
        }
        let credit = pending.credit.ok_or(ParentError::Protocol)?;
        if credit.request() <= self.retired {
            return Err(ParentError::Protocol);
        }
        // Set before validation; even malformed/partial data forbids NoFrame.
        pending.any_chunk = true;
        #[cfg(test)]
        super::qualification::actual_chunk();
        let Some(frame) = pending
            .assembly
            .as_mut()
            .ok_or(ParentError::Protocol)?
            .push(record)
            .map_err(|_| ParentError::Protocol)?
        else {
            // push succeeded: exact credit/layout/order and payload validated.
            // Ticket and partial assembly remain in this original bundle.
            #[cfg(all(test, feature = "native-frame-fixture"))]
            super::inflight::validated_partial(credit.request(), credit.generation());
            return Ok(None);
        };
        let ticket = pending.ticket.take().ok_or(ParentError::Protocol)?;
        let layout = frame.layout();
        let accepted = self
            .ingress
            .submit_rows(
                ticket,
                LinuxRawLayout {
                    size: CaptureSize {
                        width: layout.width(),
                        height: layout.height(),
                    },
                    format: native_format(layout),
                    row_stride: i32::try_from(layout.stride())
                        .map_err(|_| ParentError::Protocol)?,
                    chunk_offset: 0,
                    chunk_size: layout.bytes(),
                },
                frame.pixels(),
            )
            .map_err(|_| ParentError::Raw)?;
        if !accepted {
            return Err(ParentError::Raw);
        }
        // Count real ingress acceptance before any driver/policy late failure.
        #[cfg(all(test, feature = "native-frame-fixture"))]
        super::inflight::raw_accepted();
        self.submitted = self.submitted.checked_add(1).ok_or(ParentError::Protocol)?;
        let request = NonZeroU64::new(credit.request()).ok_or(ParentError::Protocol)?;
        self.retired = request.get();
        self.pending = None;
        Ok(Some(request))
    }
    pub(crate) fn cancel_no_frame(
        &mut self,
        access: &DriverAccess,
        request: NonZeroU64,
        generation: NonZeroU64,
        dequeued: u64,
        queued: u64,
        errors: u32,
    ) -> Result<(), ParentError> {
        self.assert_driver(access)?;
        let pending = self.pending.as_mut().ok_or(ParentError::Protocol)?;
        let credit = pending.credit.ok_or(ParentError::Protocol)?;
        if !self.ready
            || !pending.sent
            || pending.any_chunk
            || generation.get() != 1
            || credit.request() != request.get()
            || credit.generation() != generation.get()
            || request.get() <= self.retired
            || dequeued != self.submitted
            || queued != self.submitted
            || errors != 0
        {
            return Err(ParentError::Protocol);
        }
        // Separate sockets do not order NoFrame vs already queued data. This is
        // an instant empty observation, not a future kernel barrier. Native's
        // original same-thread no-send/disarm contract remains indispensable.
        if !self
            .channels
            .data_empty_now(&mut self.data_record)
            .map_err(ParentError::Transport)?
        {
            return Err(ParentError::Protocol);
        }
        let ticket = pending.ticket.take().ok_or(ParentError::Protocol)?;
        match self.ingress.cancel_reserved_buffer(ticket) {
            Ok(()) => {}
            Err(ticket) => {
                pending.ticket = Some(ticket); // exact original retained on ambiguity
                return Err(ParentError::Raw);
            }
        }
        self.retired = request.get();
        self.pending = None;
        Ok(())
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use lanvox_video::{
        prepare_linux_raw_capture_with_authority, CaptureAuthority, CaptureEvent, CapturePoll,
        FrameCapturer, LinuxRawCaptureOptions,
    };
    use std::sync::Mutex;

    fn check_original_close(failure_first: bool) {
        let (authority, original) = CaptureAuthority::pair();
        let (mut capturer, ingress, gate) = prepare_linux_raw_capture_with_authority(
            LinuxRawCaptureOptions {
                max_native: CaptureSize {
                    width: 2,
                    height: 2,
                },
                max_fps: 15,
            },
            original,
        )
        .unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let observed = events.clone();
        let observed_gate = gate.clone();
        let slot = ingress.slot_handle();
        gate.install_observer(Arc::new(move |event| {
            if let CaptureEvent::Closed(reason) = event {
                // Reentry must observe the original gate without any gate,
                // ingress or Slot lock held across this foreign callback.
                assert_eq!(observed_gate.terminal_reason(), Some(reason));
                slot.clear();
                observed.lock().unwrap().push(reason);
            }
        }))
        .unwrap();
        ingress
            .format_ready(
                1,
                CaptureSize {
                    width: 2,
                    height: 2,
                },
                LinuxRawFormat::Bgrx,
            )
            .unwrap();
        assert!(matches!(
            capturer.poll_capture().unwrap(),
            CapturePoll::Pending
        ));
        let ticket = ingress.reserve_buffer(1).unwrap();
        let (channels, helper) = super::super::production_transport::factory().unwrap();
        let (mut binding, access) = ProductionFrameBinding::from_original_factory(
            ingress,
            Identity::new(7, 11).unwrap(),
            9,
            channels,
        )
        .unwrap();
        binding.pending = Some(Pending {
            ticket: Some(ticket),
            credit: None,
            assembly: None,
            sent: false,
            any_chunk: false,
        });
        authority.invalidate();
        assert!(capturer.poll_capture().is_err());
        assert!(events.lock().unwrap().is_empty());
        if failure_first {
            binding.fail(&access).unwrap().publish();
        }
        binding.original_cancelled_notice().publish();
        binding.original_failed_notice().publish();
        binding.original_cancelled_notice().publish();
        let reason = if failure_first {
            CaptureCloseReason::OwnerFailed
        } else {
            CaptureCloseReason::Cancelled
        };
        assert_eq!(*events.lock().unwrap(), vec![reason]);
        assert_eq!(gate.terminal_reason(), Some(reason));
        assert!(binding.pending.as_ref().unwrap().ticket.is_some());
        drop(binding);
        assert_eq!(*events.lock().unwrap(), vec![reason]);
        drop(capturer);
        assert_eq!(*events.lock().unwrap(), vec![reason]);
        drop(helper);
    }

    #[test]
    fn original_cancel_notice_closes_once_while_capturer_and_ticket_remain_alive() {
        check_original_close(false);
    }

    #[test]
    fn original_failure_notice_remains_first_after_later_cancel() {
        check_original_close(true);
    }
}
