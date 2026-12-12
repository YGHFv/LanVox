//! Bounded borrowed raw bytes to stamped owned RGBA. This primitive owns no
//! portal/PipeWire resources and does not enable system screen sending.
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::{
    CaptureAuthorityBinding, CaptureCloseReason, CaptureControl, CaptureGate, CapturePoll,
    CaptureSample, CaptureSize, CaptureStamp, CapturedFrame, FrameCapturer, VideoError,
};

#[derive(Clone, Copy, Debug)]
pub struct LinuxRawCaptureOptions {
    pub max_native: CaptureSize,
    pub max_fps: u8,
}
impl LinuxRawCaptureOptions {
    fn validate_size(self, size: CaptureSize) -> Result<(), VideoError> {
        size.validate()?;
        if size.width > self.max_native.width || size.height > self.max_native.height {
            return Err(VideoError::InvalidFrame(
                "Linux raw size exceeds negotiated rectangle",
            ));
        }
        Ok(())
    }
    fn validate(self) -> Result<(), VideoError> {
        self.max_native.validate()?;
        if !(1..=30).contains(&self.max_fps) {
            return Err(VideoError::InvalidConfig("Linux raw FPS must be 1..30"));
        }
        Ok(())
    }
}

/// All alpha-bearing input is unpremultiplied. Other native pixel formats,
/// multiplane data and DMA-BUF-only mappings must be rejected by the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxRawFormat {
    Rgba,
    Bgra,
    Rgbx,
    Bgrx,
}

#[derive(Clone, Copy, Debug)]
pub struct LinuxRawLayout {
    pub size: CaptureSize,
    pub format: LinuxRawFormat,
    pub row_stride: i32,
    pub chunk_offset: usize,
    pub chunk_size: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Waiting,
    Transition,
    Ready,
    Closed,
}
struct State {
    generation: u64,
    phase: Phase,
    negotiated: Option<(CaptureSize, LinuxRawFormat)>,
    serial: u64,
    inflight: Option<u64>,
    accepted: Option<(Instant, u64)>,
    latest: Option<CaptureSample>,
}
struct Shared {
    options: LinuxRawCaptureOptions,
    origin: Instant,
    control: CaptureControl,
    gate: CaptureGate,
    state: Mutex<State>,
}
impl Shared {
    fn clear(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).latest = None;
    }
    fn close(&self, reason: CaptureCloseReason) {
        // Revocation and observer invocation precede ingress locks. An observer
        // may reenter clear/close; no foreign callback crosses our state lock.
        self.control.close(reason);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.phase = Phase::Closed;
        state.negotiated = None;
        state.latest = None;
        // Actual ticket/copy completion, not transition, releases inflight.
    }
}

#[derive(Clone)]
pub struct LinuxRawCaptureIngress {
    shared: Arc<Shared>,
}
pub struct LinuxRawFrameCapturer {
    shared: Arc<Shared>,
}
impl LinuxRawFrameCapturer {
    /// Weak clearing handle only; never ingress, layout, reserve or submit authority.
    pub fn slot_handle(&self) -> LinuxRawCaptureSlot {
        LinuxRawCaptureSlot {
            shared: Arc::downgrade(&self.shared),
        }
    }
    /// Read-only original negotiated layout. This grants no ingress or ticket.
    /// A terminal gate or poisoned state never produces an observation.
    pub fn format_observation(&self) -> Option<(u64, CaptureSize)> {
        if self.shared.gate.terminal_reason().is_some() {
            return None;
        }
        let state = self.shared.state.lock().ok()?;
        if state.phase != Phase::Ready {
            return None;
        }
        Some((state.generation, state.negotiated?.0))
    }
}
#[derive(Clone)]
pub struct LinuxRawCaptureSlot {
    shared: Weak<Shared>,
}
impl LinuxRawCaptureSlot {
    pub fn clear(&self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.clear();
        }
    }
}

/// Non-Clone, immutable exact-epoch reservation, acquired before native dequeue.
/// No borrowed buffer or externally supplied timestamp survives submit_rows.
pub struct LinuxRawBufferTicket {
    shared: Weak<Shared>,
    stamp: CaptureStamp,
    generation: u64,
    format: LinuxRawFormat,
    serial: u64,
    acquired: Instant,
}
impl Drop for LinuxRawBufferTicket {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.inflight == Some(self.serial) {
                state.inflight = None;
            }
        }
    }
}

pub fn prepare_linux_raw_capture(
    options: LinuxRawCaptureOptions,
) -> Result<(LinuxRawFrameCapturer, LinuxRawCaptureIngress, CaptureGate), VideoError> {
    prepare_linux_raw_capture_inner(options, None)
}

/// Install the original one-shot operation binding before any format or ticket.
/// Invalid options consume/drop the binding and therefore revoke that operation.
pub fn prepare_linux_raw_capture_with_authority(
    options: LinuxRawCaptureOptions,
    binding: CaptureAuthorityBinding,
) -> Result<(LinuxRawFrameCapturer, LinuxRawCaptureIngress, CaptureGate), VideoError> {
    prepare_linux_raw_capture_inner(options, Some(binding))
}

fn prepare_linux_raw_capture_inner(
    options: LinuxRawCaptureOptions,
    binding: Option<CaptureAuthorityBinding>,
) -> Result<(LinuxRawFrameCapturer, LinuxRawCaptureIngress, CaptureGate), VideoError> {
    options.validate()?;
    let (control, gate) = match binding {
        Some(binding) => CaptureGate::new_with_authority(binding)?,
        None => CaptureGate::new(),
    };
    let shared = Arc::new(Shared {
        options,
        origin: Instant::now(),
        control,
        gate: gate.clone(),
        state: Mutex::new(State {
            generation: 1,
            phase: Phase::Waiting,
            negotiated: None,
            serial: 0,
            inflight: None,
            accepted: None,
            latest: None,
        }),
    });
    Ok((
        LinuxRawFrameCapturer {
            shared: shared.clone(),
        },
        LinuxRawCaptureIngress { shared },
        gate,
    ))
}

impl LinuxRawCaptureIngress {
    pub fn slot_handle(&self) -> LinuxRawCaptureSlot {
        LinuxRawCaptureSlot {
            shared: Arc::downgrade(&self.shared),
        }
    }
    pub fn format_ready(
        &self,
        generation: u64,
        size: CaptureSize,
        format: LinuxRawFormat,
    ) -> Result<(), VideoError> {
        self.shared.options.validate_size(size)?;
        if !self.shared.gate.has_observer() {
            return Err(VideoError::InvalidConfig(
                "Linux raw capture requires observer",
            ));
        }
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.generation != generation
                || state.phase != Phase::Waiting
                || self.shared.gate.terminal_reason().is_some()
            {
                return Err(VideoError::InvalidConfig(
                    "Linux raw generation is not waiting",
                ));
            }
            state.phase = Phase::Transition;
        }
        let result = self.shared.control.finish_resize(size);
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if result.is_ok()
            && state.generation == generation
            && state.phase == Phase::Transition
            && self.shared.gate.terminal_reason().is_none()
        {
            state.negotiated = Some((size, format));
            state.phase = Phase::Ready;
            Ok(())
        } else {
            drop(state);
            self.shared.close(CaptureCloseReason::OwnerFailed);
            result.and(Err(VideoError::CaptureTerminated(
                CaptureCloseReason::OwnerFailed,
            )))
        }
    }
    pub fn reserve_buffer(&self, generation: u64) -> Option<LinuxRawBufferTicket> {
        self.reserve_at(generation, Instant::now())
    }
    fn reserve_at(&self, generation: u64, acquired: Instant) -> Option<LinuxRawBufferTicket> {
        let mut state = self.shared.state.try_lock().ok()?;
        if state.phase != Phase::Ready || state.generation != generation || state.inflight.is_some()
        {
            return None;
        }
        let (_, format) = state.negotiated?;
        let stamp = self.shared.control.sample_stamp()?;
        if !self.shared.gate.is_current(&stamp) {
            return None;
        }
        let Some(serial) = state.serial.checked_add(1) else {
            drop(state);
            self.shared.close(CaptureCloseReason::EpochExhausted);
            return None;
        };
        state.serial = serial;
        state.inflight = Some(serial);
        Some(LinuxRawBufferTicket {
            shared: Arc::downgrade(&self.shared),
            stamp,
            generation,
            format,
            serial,
            acquired,
        })
    }
    /// Retire this ingress's exact current reservation without publishing pixels.
    /// The concrete adapter must first prove the native credit was disarmed
    /// before any dequeue or data send. This method proves only raw retirement,
    /// not that native fact, helper exit, cleanup or continued capture authority.
    /// On any mismatch, contention or poison, return the same original ticket
    /// untouched so the adapter can retain it in custody until actual teardown.
    pub fn cancel_reserved_buffer(
        &self,
        mut ticket: LinuxRawBufferTicket,
    ) -> Result<(), LinuxRawBufferTicket> {
        if !Weak::ptr_eq(&ticket.shared, &Arc::downgrade(&self.shared)) {
            return Err(ticket);
        }
        let Ok(mut state) = self.shared.state.try_lock() else {
            return Err(ticket);
        };
        if !self.ticket_current(&ticket, &state) {
            return Err(ticket);
        }
        state.inflight = None;
        // Disarm this uniquely owned ticket's Drop while still in the exact
        // reservation scope; no second raw lock or capability clone is needed.
        ticket.shared = Weak::new();
        drop(state);
        drop(ticket);
        Ok(())
    }
    pub fn begin_resize(&self, expected_generation: u64) -> Option<u64> {
        let next = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.generation != expected_generation || state.phase != Phase::Ready {
                return None;
            }
            let Some(next) = state.generation.checked_add(1) else {
                drop(state);
                self.shared.close(CaptureCloseReason::EpochExhausted);
                return None;
            };
            state.phase = Phase::Transition;
            state.negotiated = None;
            state.latest = None;
            next
        };
        if !self.shared.control.begin_resize() {
            return None;
        }
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != Phase::Transition || self.shared.gate.terminal_reason().is_some() {
            return None;
        }
        state.generation = next;
        state.phase = Phase::Waiting;
        Some(next)
    }
    pub fn close(&self, reason: CaptureCloseReason) {
        self.shared.close(reason);
    }
    pub fn submit_rows(
        &self,
        ticket: LinuxRawBufferTicket,
        layout: LinuxRawLayout,
        bytes: &[u8],
    ) -> Result<bool, VideoError> {
        self.submit_with(ticket, layout, bytes, || {})
    }
    fn ticket_current(&self, ticket: &LinuxRawBufferTicket, state: &State) -> bool {
        state.phase == Phase::Ready
            && state.generation == ticket.generation
            && state.inflight == Some(ticket.serial)
            && state.negotiated == Some((ticket.stamp.native_size(), ticket.format))
            && self.shared.gate.is_current(&ticket.stamp)
    }
    fn submit_with(
        &self,
        ticket: LinuxRawBufferTicket,
        layout: LinuxRawLayout,
        bytes: &[u8],
        after_copy: impl FnOnce(),
    ) -> Result<bool, VideoError> {
        if !Weak::ptr_eq(&ticket.shared, &Arc::downgrade(&self.shared)) {
            return Ok(false);
        }
        let timestamp_us = ticket
            .acquired
            .checked_duration_since(self.shared.origin)
            .and_then(|elapsed| u64::try_from(elapsed.as_micros()).ok())
            .ok_or(VideoError::InvalidFrame(
                "Linux raw timestamp reversed or overflowed",
            ))?;
        {
            let Ok(state) = self.shared.state.try_lock() else {
                return Ok(false);
            };
            if !self.ticket_current(&ticket, &state) {
                return Ok(false);
            }
            if layout.size != ticket.stamp.native_size() || layout.format != ticket.format {
                return Err(VideoError::InvalidFrame(
                    "Linux raw layout does not match negotiated epoch",
                ));
            }
            if let Some((last, last_us)) = state.accepted {
                if timestamp_us <= last_us {
                    return Ok(false);
                }
                let period = Duration::from_nanos(
                    1_000_000_000u64.div_ceil(u64::from(self.shared.options.max_fps)),
                );
                if ticket
                    .acquired
                    .checked_duration_since(last)
                    .is_none_or(|elapsed| elapsed < period)
                {
                    return Ok(false);
                }
            }
        }
        let (row_bytes, stride, length) = validate_layout(layout, bytes.len())?;
        let mut rgba = vec![0; length];
        // One occupied ticket spans the synchronous copy and final admission.
        // The adapter keeps the underlying mapping alive until this returns.
        for (y, destination) in rgba.chunks_exact_mut(row_bytes).enumerate() {
            let offset = layout.chunk_offset + y * stride;
            let source = &bytes[offset..offset + row_bytes];
            for (input, output) in source.chunks_exact(4).zip(destination.chunks_exact_mut(4)) {
                let (red, blue) = match layout.format {
                    LinuxRawFormat::Rgba | LinuxRawFormat::Rgbx => (input[0], input[2]),
                    LinuxRawFormat::Bgra | LinuxRawFormat::Bgrx => (input[2], input[0]),
                };
                output.copy_from_slice(&[
                    red,
                    input[1],
                    blue,
                    match layout.format {
                        LinuxRawFormat::Rgba | LinuxRawFormat::Bgra => input[3],
                        LinuxRawFormat::Rgbx | LinuxRawFormat::Bgrx => 255,
                    },
                ]);
            }
        }
        let sample = CaptureSample {
            frame: CapturedFrame::new(layout.size.width, layout.size.height, timestamp_us, rgba)?,
            stamp: Some(ticket.stamp.clone()),
            timing: None,
        };
        after_copy();
        let Ok(mut state) = self.shared.state.try_lock() else {
            return Ok(false);
        };
        if !self.ticket_current(&ticket, &state) {
            return Ok(false);
        }
        state.accepted = Some((ticket.acquired, timestamp_us));
        state.latest = Some(sample);
        Ok(true)
    }
}

fn validate_layout(
    layout: LinuxRawLayout,
    capacity: usize,
) -> Result<(usize, usize, usize), VideoError> {
    let invalid = || VideoError::InvalidFrame("invalid Linux raw chunk layout");
    let length = crate::frame_capture::rgba_len(layout.size.width, layout.size.height)?;
    let row_bytes = (layout.size.width as usize)
        .checked_mul(4)
        .ok_or_else(invalid)?;
    let stride = usize::try_from(layout.row_stride).map_err(|_| invalid())?;
    if stride == 0 || stride < row_bytes {
        return Err(invalid());
    }
    let footprint = (layout.size.height as usize - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(row_bytes))
        .ok_or_else(invalid)?;
    let end = layout
        .chunk_offset
        .checked_add(layout.chunk_size)
        .ok_or_else(invalid)?;
    if footprint > layout.chunk_size || end > capacity {
        return Err(invalid());
    }
    layout
        .chunk_offset
        .checked_add(footprint)
        .ok_or_else(invalid)?;
    Ok((row_bytes, stride, length))
}

impl FrameCapturer for LinuxRawFrameCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        match self.poll_capture()? {
            CapturePoll::Pending => Err(VideoError::CapturePending),
            CapturePoll::Ready(sample) => Ok(sample.frame),
        }
    }
    fn poll_capture(&mut self) -> Result<CapturePoll, VideoError> {
        if let Some(reason) = self.shared.gate.terminal_reason() {
            self.shared.clear();
            return Err(VideoError::CaptureTerminated(reason));
        }
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(match state.latest.take() {
            Some(sample)
                if state.phase == Phase::Ready
                    && sample
                        .stamp
                        .as_ref()
                        .is_some_and(|stamp| self.shared.gate.is_current(stamp)) =>
            {
                CapturePoll::Ready(sample)
            }
            _ => CapturePoll::Pending,
        })
    }
}
impl Drop for LinuxRawFrameCapturer {
    fn drop(&mut self) {
        self.shared.close(CaptureCloseReason::Cancelled);
    }
}

#[cfg(test)]
#[path = "linux_raw_capture_tests.rs"]
mod tests;
