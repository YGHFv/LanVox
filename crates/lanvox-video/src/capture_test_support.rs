//! Opt-in, device-free fixture for downstream capture/publication tests.
//! Production builds do not enable `capture-test-support`. The driver uses the
//! real opaque gate policy without exposing CaptureControl's grant methods.
use std::sync::{Arc, Mutex};

use crate::capture_gate::{CaptureControl, CaptureGate, CapturePoll, CaptureSample, CaptureSize};
use crate::{CapturedFrame, FrameCapturer, SyntheticCapturer, VideoError};

struct Shared {
    capture: Mutex<SyntheticCapturer>,
    timestamp: Mutex<u64>,
    resize: Mutex<()>,
    control: CaptureControl,
}

#[doc(hidden)]
pub struct SyntheticStampedCapture {
    shared: Arc<Shared>,
}

#[doc(hidden)]
#[derive(Clone)]
pub struct SyntheticCaptureDriver {
    shared: Arc<Shared>,
}

impl SyntheticStampedCapture {
    /// Starts with one real, open size epoch. Install an observer on the returned
    /// gate before exercising resize or close, exactly as the native caller does.
    pub fn new(
        size: CaptureSize,
    ) -> Result<(Self, CaptureGate, SyntheticCaptureDriver), VideoError> {
        let capture = SyntheticCapturer::new(size.width, size.height)?;
        let (control, gate) = CaptureGate::new();
        control.finish_resize(size)?;
        let shared = Arc::new(Shared {
            capture: Mutex::new(capture),
            timestamp: Mutex::new(0),
            resize: Mutex::new(()),
            control,
        });
        Ok((
            Self {
                shared: shared.clone(),
            },
            gate,
            SyntheticCaptureDriver { shared },
        ))
    }
}

impl SyntheticCaptureDriver {
    /// Includes the synchronous EpochRetired notification before opening a new
    /// epoch, even when dimensions are unchanged. Closed sources never reopen.
    pub fn resize(&self, size: CaptureSize) -> Result<(), VideoError> {
        let _resize = self.shared.resize.lock().unwrap_or_else(|p| p.into_inner());
        if !self.shared.control.begin_resize() {
            return Err(VideoError::CaptureTerminated(
                crate::CaptureCloseReason::Cancelled,
            ));
        }
        // Validate before allocating synthetic pixels. Invalid sizes close the
        // real gate, preserving native failure policy rather than faking a stamp.
        if size.validate().is_err() {
            return self.shared.control.finish_resize(size);
        }
        let next = SyntheticCapturer::new(size.width, size.height)?;
        *self
            .shared
            .capture
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = next;
        self.shared.control.finish_resize(size)
    }

    pub fn close(&self) {
        self.shared
            .control
            .close(crate::CaptureCloseReason::WindowClosed);
    }
}

impl FrameCapturer for SyntheticStampedCapture {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        match self.poll_capture()? {
            CapturePoll::Ready(sample) => Ok(sample.frame),
            CapturePoll::Pending => Err(VideoError::CapturePending),
        }
    }

    fn poll_capture(&mut self) -> Result<CapturePoll, VideoError> {
        let Some(stamp) = self.shared.control.sample_stamp() else {
            return Ok(CapturePoll::Pending);
        };
        let mut frame = self
            .shared
            .capture
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .capture_frame()?;
        let mut timestamp = self
            .shared
            .timestamp
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        frame.timestamp_us = *timestamp;
        *timestamp = timestamp.saturating_add(33_333);
        if !stamp.is_current() {
            return Ok(CapturePoll::Pending);
        }
        Ok(CapturePoll::Ready(CaptureSample {
            frame,
            stamp: Some(stamp),
            timing: None,
        }))
    }
}
