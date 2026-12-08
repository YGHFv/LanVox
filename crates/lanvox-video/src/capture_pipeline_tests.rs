use super::*;
use crate::capture_gate::{CaptureControl, CaptureGate, CapturePoll, CaptureSample, CaptureSize};
use std::sync::{Arc, Mutex};

struct StampedCapture {
    control: CaptureControl,
    pending: Arc<Mutex<bool>>,
    source: crate::SyntheticCapturer,
}
impl FrameCapturer for StampedCapture {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        unreachable!("pipeline must use poll_capture")
    }
    fn poll_capture(&mut self) -> Result<CapturePoll, VideoError> {
        if *self.pending.lock().unwrap() {
            return Ok(CapturePoll::Pending);
        }
        let stamp = self.control.sample_stamp();
        Ok(CapturePoll::Ready(CaptureSample {
            frame: self.source.capture_frame()?,
            stamp,
        }))
    }
}

fn pipeline() -> (
    ScreenSharePipeline,
    CaptureControl,
    CaptureGate,
    Arc<Mutex<bool>>,
) {
    let (control, gate) = CaptureGate::new();
    control
        .finish_resize(CaptureSize {
            width: 2,
            height: 2,
        })
        .unwrap();
    let pending = Arc::new(Mutex::new(false));
    let mut pipeline = ScreenSharePipeline::new(
        Box::new(StampedCapture {
            control: control.clone(),
            pending: pending.clone(),
            source: crate::SyntheticCapturer::new(2, 2).unwrap(),
        }),
        VideoEncoderConfig {
            width: 2,
            height: 2,
            target_fps: 20,
            ..Default::default()
        },
        2,
    )
    .unwrap();
    pipeline.set_capture_gate(gate.clone(), true);
    (pipeline, control, gate, pending)
}

#[test]
fn pending_has_no_error_and_same_size_epoch_requires_keyframe_and_new_stamp() {
    let (mut pipeline, control, _gate, pending) = pipeline();
    let now = Instant::now();
    let packets = pipeline.poll_outbound_at(now).unwrap().unwrap();
    assert!(packets[0].header.flags.is_key_frame());
    let old = pipeline.last_outbound_capture_stamp().unwrap();
    control.begin_resize();
    *pending.lock().unwrap() = true;
    assert!(pipeline.latest_preview_frame().is_none());
    assert_eq!(pipeline.telemetry().capture_state, "resize_pending");
    assert!(pipeline
        .poll_outbound_at(now + Duration::from_secs(3))
        .unwrap()
        .is_none());
    assert!(pipeline.telemetry().last_error.is_none());
    assert!(pipeline.last_outbound_frame_info().is_none());
    control
        .finish_resize(CaptureSize {
            width: 2,
            height: 2,
        })
        .unwrap();
    *pending.lock().unwrap() = false;
    let packets = pipeline
        .poll_outbound_at(now + Duration::from_secs(4))
        .unwrap()
        .unwrap();
    let next = pipeline.last_outbound_capture_stamp().unwrap();
    assert_ne!(old, next);
    assert!(!old.is_current());
    assert!(packets[0].header.flags.is_key_frame());
    assert!(pipeline.last_outbound_frame_info().unwrap().frame_id > 0);
}

#[test]
fn terminal_is_processed_before_pacing_and_queue_pressure_skip() {
    let (mut pipeline, _control, gate, _) = pipeline();
    let now = Instant::now();
    pipeline.poll_outbound_at(now).unwrap().unwrap();
    gate.cancel();
    assert!(pipeline.latest_preview_frame().is_none());
    assert!(!pipeline.skip_outbound_frame_at(now));
    assert!(!pipeline.telemetry().active);
    assert!(matches!(
        pipeline.poll_outbound_at(now),
        Err(VideoError::CaptureTerminated(_))
    ));
    assert!(pipeline.last_outbound_capture_stamp().is_none());
}

struct CloseDuringEncode {
    codec: crate::LanVoxScreenCodec,
    gate: CaptureGate,
}
impl crate::VideoEncoder for CloseDuringEncode {
    fn codec(&self) -> VideoCodec {
        VideoCodec::LanVoxScreen
    }
    fn encode(
        &mut self,
        frame: &CapturedFrame,
        force: bool,
    ) -> Result<crate::EncodedVideoFrame, VideoError> {
        let result = self.codec.encode(frame, force);
        self.gate.cancel();
        result
    }
}

#[test]
fn closed_during_encode_never_commits_packet_or_preview() {
    let (control, gate) = CaptureGate::new();
    control
        .finish_resize(CaptureSize {
            width: 2,
            height: 2,
        })
        .unwrap();
    let mut pipeline = ScreenSharePipeline::with_components(
        Box::new(StampedCapture {
            control,
            pending: Arc::new(Mutex::new(false)),
            source: crate::SyntheticCapturer::new(2, 2).unwrap(),
        }),
        Box::new(CloseDuringEncode {
            codec: crate::LanVoxScreenCodec::new(),
            gate: gate.clone(),
        }),
        Box::new(crate::LanVoxScreenCodec::new()),
        VideoEncoderConfig {
            width: 2,
            height: 2,
            ..Default::default()
        },
        2,
    )
    .unwrap();
    pipeline.set_capture_gate(gate, true);
    assert!(pipeline.poll_outbound().unwrap().is_none());
    assert!(pipeline.latest_preview_frame().is_none());
    assert!(pipeline.last_outbound_frame_info().is_none());
    assert_eq!(pipeline.telemetry().packets_sent, 0);
}
