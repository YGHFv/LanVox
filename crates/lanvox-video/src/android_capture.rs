//! Bounded Android RGBA ingress. Consent, JNI and native resources remain owned
//! by the application; no byte pointer, reusable stamp or permission is exposed.
use std::sync::{Arc, Mutex, Weak};

use crate::capture_gate::CaptureControl;
use crate::{
    CaptureCloseReason, CaptureGate, CapturePoll, CaptureSample, CaptureSize, CaptureStamp,
    CapturedFrame, FrameCapturer, VideoError,
};

const MAX_DIMENSION: u32 = 1280;
const MAX_PIXELS: u64 = 921_600;

#[derive(Clone, Copy, Debug)]
pub struct AndroidCaptureOptions {
    pub max_output: CaptureSize,
    pub max_fps: u8,
}
impl AndroidCaptureOptions {
    fn validate_size(self, size: CaptureSize) -> Result<(), VideoError> {
        size.validate()?;
        if size.width > self.max_output.width
            || size.height > self.max_output.height
            || size.width > MAX_DIMENSION
            || size.height > MAX_DIMENSION
            || u64::from(size.width) * u64::from(size.height) > MAX_PIXELS
        {
            return Err(VideoError::InvalidFrame(
                "Android surface exceeds negotiated bounds",
            ));
        }
        Ok(())
    }
    fn validate(self) -> Result<(), VideoError> {
        self.validate_size(self.max_output)?;
        if !(1..=30).contains(&self.max_fps) {
            return Err(VideoError::InvalidConfig(
                "Android capture FPS must be 1..30",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AndroidRgbaLayout {
    pub size: CaptureSize,
    pub row_stride: usize,
    pub pixel_stride: usize,
    /// Offset within the already-validated direct buffer slice. JNI must bound
    /// this slice by the Java buffer limit and real direct-buffer capacity.
    pub offset: usize,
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
    size: Option<CaptureSize>,
    serial: u64,
    inflight: Option<u64>,
    last_timestamp_ns: Option<u64>,
    latest: Option<CaptureSample>,
}
struct Shared {
    options: AndroidCaptureOptions,
    control: CaptureControl,
    gate: CaptureGate,
    state: Mutex<State>,
}
impl Shared {
    fn clear(&self) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest
            .take();
    }
    fn close(&self, reason: CaptureCloseReason) {
        // Synchronous original observer/root revocation, outside ingress locks.
        self.control.close(reason);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.phase = Phase::Closed;
        state.size = None;
        state.latest = None;
        // The original ticket remains occupied until actual copy/Drop finishes.
    }
}

#[derive(Clone)]
pub struct AndroidCaptureIngress {
    shared: Arc<Shared>,
}
pub struct AndroidFrameCapturer {
    shared: Arc<Shared>,
}
#[derive(Clone)]
pub struct AndroidCaptureSlot {
    shared: Weak<Shared>,
}
impl AndroidCaptureSlot {
    pub fn clear(&self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.clear();
        }
    }
}

/// Single use and deliberately not Clone. The exact original stamp is acquired
/// before ImageReader.acquireLatestImage; submit never samples a newer stamp.
pub struct AndroidImageTicket {
    shared: Weak<Shared>,
    stamp: CaptureStamp,
    generation: u64,
    serial: u64,
}
impl Drop for AndroidImageTicket {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.inflight == Some(self.serial) {
                state.inflight = None;
            }
        }
    }
}

pub fn prepare_android_capture(
    options: AndroidCaptureOptions,
) -> Result<(AndroidFrameCapturer, AndroidCaptureIngress, CaptureGate), VideoError> {
    options.validate()?;
    let (control, gate) = CaptureGate::new();
    let shared = Arc::new(Shared {
        options,
        control,
        gate: gate.clone(),
        state: Mutex::new(State {
            generation: 1,
            phase: Phase::Waiting,
            size: None,
            serial: 0,
            inflight: None,
            last_timestamp_ns: None,
            latest: None,
        }),
    });
    Ok((
        AndroidFrameCapturer {
            shared: shared.clone(),
        },
        AndroidCaptureIngress { shared },
        gate,
    ))
}

impl AndroidCaptureIngress {
    pub fn slot_handle(&self) -> AndroidCaptureSlot {
        AndroidCaptureSlot {
            shared: Arc::downgrade(&self.shared),
        }
    }
    pub fn surface_ready(&self, generation: u64, size: CaptureSize) -> Result<(), VideoError> {
        self.shared.options.validate_size(size)?;
        if !self.shared.gate.has_observer() {
            return Err(VideoError::InvalidConfig(
                "Android capture requires source observer",
            ));
        }
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if generation != state.generation
                || state.phase != Phase::Waiting
                || self.shared.gate.terminal_reason().is_some()
            {
                return Err(VideoError::InvalidConfig(
                    "Android surface generation is not waiting",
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
            state.size = Some(size);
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
    pub fn reserve_image(&self, generation: u64) -> Option<AndroidImageTicket> {
        let mut state = self.shared.state.try_lock().ok()?;
        if state.phase != Phase::Ready || state.generation != generation || state.inflight.is_some()
        {
            return None;
        }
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
        Some(AndroidImageTicket {
            shared: Arc::downgrade(&self.shared),
            stamp,
            generation,
            serial,
        })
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
            state.size = None;
            state.latest = None;
            next
        };
        // Original epoch retires before calling the observer; no ingress mutex
        // crosses the observer. New reserve/ready cannot race its completion.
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

    pub fn submit_rgba_rows(
        &self,
        ticket: AndroidImageTicket,
        layout: AndroidRgbaLayout,
        bytes: &[u8],
        timestamp_ns: u64,
    ) -> Result<bool, VideoError> {
        self.submit_with(ticket, layout, bytes, timestamp_ns, || {})
    }
    fn submit_with(
        &self,
        ticket: AndroidImageTicket,
        layout: AndroidRgbaLayout,
        bytes: &[u8],
        timestamp_ns: u64,
        after_copy: impl FnOnce(),
    ) -> Result<bool, VideoError> {
        // A foreign ticket must not release this ingress's occupied reservation.
        if !Weak::ptr_eq(&ticket.shared, &Arc::downgrade(&self.shared)) {
            return Ok(false);
        }
        {
            let Ok(state) = self.shared.state.try_lock() else {
                return Ok(false);
            };
            if !self.ticket_current(&ticket, &state) {
                return Ok(false);
            }
            if layout.size != ticket.stamp.native_size() {
                return Err(VideoError::InvalidFrame(
                    "Android image does not match surface epoch",
                ));
            }
            if timestamp_ns == 0
                || state
                    .last_timestamp_ns
                    .is_some_and(|last| timestamp_ns <= last)
            {
                return Err(VideoError::InvalidFrame(
                    "Android image timestamp is not increasing",
                ));
            }
            if state.last_timestamp_ns.is_some_and(|last| {
                timestamp_ns - last
                    < 1_000_000_000u64.div_ceil(u64::from(self.shared.options.max_fps))
            }) {
                return Ok(false);
            }
        }
        validate_layout(layout, bytes.len())?;
        let width = layout.size.width as usize;
        let height = layout.size.height as usize;
        let row_bytes = width * 4; // validated bounded dimensions
        let mut rgba = vec![0; row_bytes * height];
        // The caller retains the live Image throughout this call; no pointer is
        // stored. At most one ticket/copy remains occupied even across resize.
        for y in 0..height {
            let source = layout.offset + y * layout.row_stride;
            rgba[y * row_bytes..(y + 1) * row_bytes]
                .copy_from_slice(&bytes[source..source + row_bytes]);
        }
        let sample = CaptureSample {
            frame: CapturedFrame::new(
                layout.size.width,
                layout.size.height,
                timestamp_ns / 1_000,
                rgba,
            )?,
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
        state.last_timestamp_ns = Some(timestamp_ns);
        state.latest = Some(sample); // latest1, previous allocation drops here
        Ok(true)
    }
    fn ticket_current(&self, ticket: &AndroidImageTicket, state: &State) -> bool {
        state.phase == Phase::Ready
            && state.generation == ticket.generation
            && state.inflight == Some(ticket.serial)
            && state.size == Some(ticket.stamp.native_size())
            && self.shared.gate.is_current(&ticket.stamp)
    }
}

fn validate_layout(layout: AndroidRgbaLayout, capacity: usize) -> Result<(), VideoError> {
    let invalid = || VideoError::InvalidFrame("invalid Android RGBA row layout");
    layout.size.validate()?;
    if layout.size.width > MAX_DIMENSION
        || layout.size.height > MAX_DIMENSION
        || u64::from(layout.size.width) * u64::from(layout.size.height) > MAX_PIXELS
        || layout.pixel_stride != 4
    {
        return Err(invalid());
    }
    let row_bytes = (layout.size.width as usize)
        .checked_mul(4)
        .ok_or_else(invalid)?;
    if layout.row_stride < row_bytes {
        return Err(invalid());
    }
    let end = (layout.size.height as usize - 1)
        .checked_mul(layout.row_stride)
        .and_then(|n| n.checked_add(row_bytes))
        .and_then(|n| n.checked_add(layout.offset))
        .ok_or_else(invalid)?;
    if end > capacity {
        return Err(invalid());
    }
    Ok(())
}

impl FrameCapturer for AndroidFrameCapturer {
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
impl Drop for AndroidFrameCapturer {
    fn drop(&mut self) {
        self.shared.close(CaptureCloseReason::Cancelled);
    }
}

#[cfg(test)]
#[path = "android_capture_tests.rs"]
mod tests;
