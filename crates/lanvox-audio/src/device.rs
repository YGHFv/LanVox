//! CPAL I/O. Windows uses CPAL's default WASAPI host, without the ASIO SDK.
//! Stream ownership stays on one dedicated OS thread (CPAL Stream is !Send on
//! some platforms). Callbacks only convert/resample samples and touch queues.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use serde::{Deserialize, Serialize};

use crate::clock::{BindingClock, ClockEvent, ClockTimestamp, ClockWriter};
use crate::{
    AudioChannels, AudioError, AudioFrame, AudioReceiveSource, FRAME_SAMPLES, SAMPLE_RATE_HZ,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    /// Direction + enumeration index + device name. Valid for the current host
    /// device list; rediscover after hotplug (CPAL 0.15 has no portable stable ID).
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_input: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioDeviceSelection {
    pub input_device_id: Option<String>,
    pub output_device_id: Option<String>,
}

impl AudioDeviceSelection {
    // Reject impossible IDs before touching a native host or opening default
    // devices. IDs must come from list_audio_devices, not arbitrary device names.
    fn validate(&self) -> Result<(), AudioError> {
        for (id, direction) in [
            (self.input_device_id.as_deref(), "input"),
            (self.output_device_id.as_deref(), "output"),
        ] {
            if let Some(id) = id {
                let valid = id
                    .strip_prefix(direction)
                    .and_then(|rest| rest.strip_prefix(':'))
                    .and_then(|rest| rest.split_once(':'))
                    .is_some_and(|(index, name)| {
                        index.parse::<usize>().is_ok() && !name.is_empty()
                    });
                if !valid {
                    return Err(AudioError::Device(format!(
                        "selected device no longer exists: {id}"
                    )));
                }
            }
        }
        Ok(())
    }
}

fn device_id(index: usize, name: &str, input: bool) -> String {
    format!("{}:{index}:{name}", if input { "input" } else { "output" })
}

pub fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let mut result = Vec::new();
    for input in [true, false] {
        let default_name = (if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        })
        .and_then(|device| device.name().ok());
        let devices = if input {
            host.input_devices()
        } else {
            host.output_devices()
        };
        let Ok(devices) = devices else {
            continue;
        };
        let mut marked_default = false;
        for (index, device) in devices.enumerate() {
            let name = device
                .name()
                .unwrap_or_else(|_| format!("Audio device {index}"));
            let is_default = !marked_default && default_name.as_deref() == Some(&name);
            marked_default |= is_default;
            result.push(AudioDeviceInfo {
                id: device_id(index, &name, input),
                name,
                is_default,
                is_input: input,
            });
        }
    }
    result
}

fn select_device(
    host: &cpal::Host,
    id: Option<&str>,
    input: bool,
) -> Result<cpal::Device, AudioError> {
    if let Some(id) = id {
        let devices = if input {
            host.input_devices()
        } else {
            host.output_devices()
        }
        .map_err(device_error)?;
        for (index, device) in devices.enumerate() {
            let name = device
                .name()
                .unwrap_or_else(|_| format!("Audio device {index}"));
            if device_id(index, &name, input) == id {
                return Ok(device);
            }
        }
        Err(AudioError::Device(format!(
            "selected device no longer exists: {id}"
        )))
    } else {
        (if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        })
        .ok_or_else(|| {
            AudioError::Device(format!(
                "no default {} device",
                if input { "input" } else { "output" }
            ))
        })
    }
}

fn device_error(error: impl std::fmt::Display) -> AudioError {
    AudioError::Device(error.to_string())
}

fn stream_config(
    device: &cpal::Device,
    input: bool,
) -> Result<cpal::SupportedStreamConfig, AudioError> {
    // Prefer native 48 kHz. Fall back to the device default with an explicit
    // streaming linear resampler (never reinterpret 44.1 kHz as 48 kHz).
    let configs: Box<dyn Iterator<Item = cpal::SupportedStreamConfigRange>> = if input {
        Box::new(device.supported_input_configs().map_err(device_error)?)
    } else {
        Box::new(device.supported_output_configs().map_err(device_error)?)
    };
    let mut best = None;
    let mut score = 0;
    for range in configs {
        if range.min_sample_rate().0 <= SAMPLE_RATE_HZ
            && range.max_sample_rate().0 >= SAMPLE_RATE_HZ
        {
            let format_score = match range.sample_format() {
                SampleFormat::F32 => 3,
                SampleFormat::I16 => 2,
                _ => 1,
            };
            let candidate_score = format_score * 10
                + if range.channels() == 1 {
                    2
                } else if range.channels() == 2 {
                    1
                } else {
                    0
                };
            if candidate_score > score {
                score = candidate_score;
                best = Some(range.with_sample_rate(cpal::SampleRate(SAMPLE_RATE_HZ)));
            }
        }
    }
    best.map(Ok).unwrap_or_else(|| {
        if input {
            device.default_input_config()
        } else {
            device.default_output_config()
        }
        .map_err(device_error)
    })
}

struct InputFramer {
    frame: AudioFrame,
    stamp: Option<crate::pipeline::CaptureStamp>,
    cursor: usize,
    previous: f32,
    index: u64,
    next_output: f64,
    step: f64,
}

impl InputFramer {
    fn new(rate: u32) -> Self {
        Self {
            frame: AudioFrame::default(),
            stamp: None,
            cursor: 0,
            previous: 0.0,
            index: 0,
            next_output: 0.0,
            step: f64::from(rate) / f64::from(SAMPLE_RATE_HZ),
        }
    }
    fn clear(&mut self) {
        self.frame = AudioFrame::default();
        self.stamp = None;
        self.cursor = 0;
        self.previous = 0.0;
        self.index = 0;
        self.next_output = 0.0;
    }
    fn push(&mut self, sample: f32, channels: &AudioChannels) {
        let Some(stamp) = channels.controls().capture_stamp() else {
            self.clear();
            return;
        };
        if self.stamp.as_ref().is_none_or(|old| !old.same(&stamp)) {
            self.clear();
            self.stamp = Some(stamp.clone());
        }
        let sample = if sample.is_finite() { sample } else { 0.0 };
        if self.index == 0 {
            self.previous = sample;
        }
        while self.next_output <= self.index as f64 {
            let fraction = (self.next_output - (self.index as f64 - 1.0)).clamp(0.0, 1.0) as f32;
            self.frame.samples[self.cursor] = self.previous + fraction * (sample - self.previous);
            self.cursor += 1;
            if self.cursor == FRAME_SAMPLES {
                channels.push_capture_stamped(std::mem::take(&mut self.frame), stamp.clone());
                self.cursor = 0;
            }
            self.next_output += self.step;
        }
        self.previous = sample;
        self.index += 1;
    }
}

struct OutputCursor {
    frame: crate::StereoAudioFrame,
    sources: Vec<AudioReceiveSource>,
    game: Option<crate::GameAudioReceiveSource>,
    revision: Option<u64>,
    cursor: usize,
    phase: f64,
    a: [f32; 2],
    b: [f32; 2],
    primed: bool,
}
impl Default for OutputCursor {
    fn default() -> Self {
        Self {
            frame: crate::StereoAudioFrame::default(),
            sources: Vec::new(),
            game: None,
            revision: None,
            cursor: FRAME_SAMPLES,
            phase: 0.0,
            a: [0.0; 2],
            b: [0.0; 2],
            primed: false,
        }
    }
}
impl OutputCursor {
    fn sources_live(&self, channels: &AudioChannels) -> bool {
        !channels.controls().is_deafened()
            && self
                .revision
                .is_none_or(|r| r == channels.controls().playback_revision())
            && self.sources.iter().all(|s| !s.is_finished())
            && self
                .game
                .as_ref()
                .is_none_or(crate::GameAudioReceiveSource::is_current)
    }
    fn clear(&mut self) {
        *self = Self::default();
    }
    fn source(&mut self, channels: &AudioChannels) -> [f32; 2] {
        if !self.sources_live(channels) {
            self.clear();
            return [0.0; 2];
        }
        if self.cursor >= FRAME_SAMPLES {
            let Some(block) = channels.try_render_guarded() else {
                return [0.0; 2];
            };
            self.frame = block.frame;
            // Interpolation a can still refer to the preceding block. Preserve
            // its fences until clear; connection retirement bounds this union.
            for source in block.sources {
                if !self.sources.iter().any(|s| s.same(&source)) {
                    self.sources.push(source);
                }
            }
            if let Some(game) = block.game {
                if self
                    .game
                    .as_ref()
                    .is_some_and(|old| !old.same_source(&game))
                {
                    self.clear();
                    return [0.0; 2];
                }
                self.game = Some(game);
            }
            self.revision = Some(block.revision);
            self.cursor = 0;
        }
        let value = self.frame.samples[self.cursor];
        self.cursor += 1;
        if self.sources_live(channels) {
            value
        } else {
            self.clear();
            [0.0; 2]
        }
    }
    fn next(&mut self, channels: &AudioChannels, step: f64) -> [f32; 2] {
        if !self.sources_live(channels) {
            self.clear();
            return [0.0; 2];
        }
        if !self.primed {
            self.a = self.source(channels);
            self.b = self.source(channels);
            self.primed = true;
        }
        if !self.sources_live(channels) {
            self.clear();
            return [0.0; 2];
        }
        let value =
            std::array::from_fn(|c| self.a[c] + self.phase as f32 * (self.b[c] - self.a[c]));
        let revision = self.revision;
        self.phase += step;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            self.a = self.b;
            self.b = self.source(channels);
        }
        if self.revision == revision && self.sources_live(channels) {
            value
        } else {
            self.clear();
            [0.0; 2]
        }
    }
}

fn input_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: AudioChannels,
    active: Arc<AtomicBool>,
    mut clock: ClockWriter,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let count = usize::from(config.channels);
    let channel_count = config.channels;
    let sample_rate_hz = config.sample_rate.0;
    let mut framer = InputFramer::new(config.sample_rate.0);
    let errors = channels.controls().clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], info: &cpal::InputCallbackInfo| {
                let entered = Instant::now();
                let callback_active = active.load(Ordering::Acquire);
                let deafened = channels.controls().is_deafened();
                if !callback_active {
                    framer.clear();
                } else {
                    for frame in data.chunks_exact(count) {
                        let sample =
                            frame.iter().map(|&x| f32::from_sample(x)).sum::<f32>() / count as f32;
                        framer.push(sample, &channels);
                    }
                }
                clock.record(ClockEvent {
                    entered,
                    exited: Instant::now(),
                    timestamp: ClockTimestamp::Input(info.timestamp()),
                    sample_count: data.len(),
                    channels: channel_count,
                    sample_rate_hz,
                    active: callback_active,
                    deafened,
                });
            },
            move |error| errors.record_device_error(error.to_string()),
            None,
        )
        .map_err(device_error)
}

fn output_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: AudioChannels,
    active: Arc<AtomicBool>,
    mut clock: ClockWriter,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample + FromSample<f32>,
{
    let count = usize::from(config.channels);
    let channel_count = config.channels;
    let sample_rate_hz = config.sample_rate.0;
    let step = f64::from(SAMPLE_RATE_HZ) / f64::from(config.sample_rate.0);
    let mut cursor = OutputCursor::default();
    let errors = channels.controls().clone();
    device
        .build_output_stream(
            config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                let entered = Instant::now();
                let callback_active = active.load(Ordering::Acquire);
                let deafened = channels.controls().is_deafened();
                if !callback_active {
                    cursor.clear();
                    data.fill(T::from_sample(0.0));
                } else if deafened {
                    while channels.try_playback().is_some() {}
                    cursor = OutputCursor::default();
                    data.fill(T::from_sample(0.0));
                } else {
                    for frame in data.chunks_exact_mut(count) {
                        let value = cursor.next(&channels, step);
                        if count == 1 {
                            frame[0] = T::from_sample((value[0] + value[1]) * 0.5);
                        } else {
                            frame.fill(T::from_sample(0.0));
                            frame[0] = T::from_sample(value[0]);
                            frame[1] = T::from_sample(value[1]);
                        }
                    }
                }
                clock.record(ClockEvent {
                    entered,
                    exited: Instant::now(),
                    timestamp: ClockTimestamp::Output(info.timestamp()),
                    sample_count: data.len(),
                    channels: channel_count,
                    sample_rate_hz,
                    active: callback_active,
                    deafened,
                });
            },
            move |error| errors.record_device_error(error.to_string()),
            None,
        )
        .map_err(device_error)
}

fn build_stream(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    channels: AudioChannels,
    input: bool,
    active: Arc<AtomicBool>,
    clock: ClockWriter,
) -> Result<cpal::Stream, AudioError> {
    let format = config.sample_format();
    let config = config.config();
    if config.channels == 0 || config.sample_rate.0 == 0 {
        return Err(AudioError::Device(
            "invalid device stream configuration".into(),
        ));
    }
    macro_rules! build {
        ($ty:ty) => {
            if input {
                input_stream::<$ty>(device, &config, channels, active, clock)
            } else {
                output_stream::<$ty>(device, &config, channels, active, clock)
            }
        };
    }
    match format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::I64 => build!(i64),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U32 => build!(u32),
        SampleFormat::U64 => build!(u64),
        _ => Err(AudioError::Device(format!(
            "unsupported sample format {format:?}"
        ))),
    }
}

pub struct DeviceAudioStream {
    stop: Option<mpsc::Sender<()>>,
    owner: Option<JoinHandle<()>>,
    active: Arc<AtomicBool>,
    clock: Arc<BindingClock>,
}

impl DeviceAudioStream {
    pub fn start(
        channels: AudioChannels,
        selection: AudioDeviceSelection,
    ) -> Result<Self, AudioError> {
        let stream = Self::prepare(channels, selection)?;
        stream.activate();
        Ok(stream)
    }

    /// Build and start native streams behind an inactive callback gate. Until
    /// activate(), capture is ignored and playback is silent without consuming
    /// pipeline queues. This allows failure-safe handoff from an existing pair.
    pub(crate) fn prepare(
        channels: AudioChannels,
        selection: AudioDeviceSelection,
    ) -> Result<Self, AudioError> {
        selection.validate()?;
        let (clock, input_clock, output_clock) = BindingClock::new();
        let active = Arc::new(AtomicBool::new(false));
        let callback_active = active.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (stop, stopped) = mpsc::channel();
        let owner = thread::Builder::new()
            .name("lanvox-devices".into())
            .spawn(move || {
                let open = || -> Result<(cpal::Stream, cpal::Stream), AudioError> {
                    let host = cpal::default_host();
                    let input = select_device(&host, selection.input_device_id.as_deref(), true)?;
                    let output =
                        select_device(&host, selection.output_device_id.as_deref(), false)?;
                    let input_config = stream_config(&input, true)?;
                    let output_config = stream_config(&output, false)?;
                    let capture = build_stream(
                        &input,
                        input_config,
                        channels.clone(),
                        true,
                        callback_active.clone(),
                        input_clock,
                    )?;
                    let playback = build_stream(
                        &output,
                        output_config,
                        channels,
                        false,
                        callback_active,
                        output_clock,
                    )?;
                    capture.play().map_err(device_error)?;
                    playback.play().map_err(device_error)?;
                    Ok((capture, playback))
                };
                match open() {
                    Ok(streams) => {
                        let _ = ready_tx.send(Ok(()));
                        let _ = stopped.recv();
                        drop(streams);
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                }
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop: Some(stop),
                owner: Some(owner),
                active,
                clock,
            }),
            Ok(Err(error)) => {
                clock.retire();
                let _ = owner.join();
                Err(error)
            }
            Err(error) => {
                clock.retire();
                let _ = owner.join();
                Err(AudioError::Device(error.to_string()))
            }
        }
    }

    pub(crate) fn activate(&self) {
        self.active.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn virtual_stream(active: Arc<AtomicBool>) -> Self {
        // Exercises runtime ownership and handoff without opening native devices.
        Self::virtual_stream_with_clock(active).0
    }

    #[cfg(test)]
    pub(crate) fn virtual_stream_with_clock(
        active: Arc<AtomicBool>,
    ) -> (Self, ClockWriter, ClockWriter) {
        let (clock, input, output) = BindingClock::new();
        (
            Self {
                stop: None,
                owner: None,
                active,
                clock,
            },
            input,
            output,
        )
    }

    /// Local callback observations only; called outside the data callbacks.
    pub fn clock_snapshot(&self) -> Option<crate::AudioDeviceClockSnapshot> {
        self.clock.snapshot()
    }

    pub fn stop(&mut self) {
        self.clock.retire();
        self.active.store(false, Ordering::Release);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}

impl Drop for DeviceAudioStream {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioPipelineConfig, LoopbackAudioHarness};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn virtual_device_clocks_are_fresh_and_retirement_cannot_be_reactivated() {
        let mut old = DeviceAudioStream::virtual_stream(Arc::new(AtomicBool::new(true)));
        let next = DeviceAudioStream::virtual_stream(Arc::new(AtomicBool::new(false)));
        assert!(!Arc::ptr_eq(&old.clock, &next.clock));
        let pending = next.clock_snapshot().unwrap();
        assert_eq!(pending.input.observed_callbacks, 0);
        assert_eq!(pending.output.observed_callbacks, 0);
        assert_eq!(pending.input.last_callback_work_ns, None);
        assert_eq!(pending.output.last_callback_interval_ns, None);
        old.stop();
        assert!(old.clock_snapshot().is_none());
        // activate preserves existing audio semantics, but never reopens an old
        // diagnostic binding or changes the replacement's independent clock.
        old.activate();
        assert!(old.clock_snapshot().is_none());
        assert_eq!(next.clock_snapshot(), Some(pending));
        next.activate();
        assert!(next.clock_snapshot().is_some());
        old.stop();
        assert!(next.clock_snapshot().is_some());
    }

    #[test]
    fn device_enumeration_is_safe_without_hardware() {
        let devices = list_audio_devices();
        let mut ids = std::collections::BTreeSet::new();
        for device in devices {
            assert!(!device.name.is_empty());
            assert!(ids.insert(device.id));
        }
    }

    #[test]
    fn resamples_44100_capture_to_twenty_ms_48000_frames() {
        let harness = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
        let mut framer = InputFramer::new(44_100);
        for _ in 0..883 {
            framer.push(0.25, &harness.channels);
        }
        // A full frame was queued, while the partial next frame stays local.
        assert!(framer.cursor <= 2);
        assert!(framer.frame.samples[..framer.cursor]
            .iter()
            .all(|x| (*x - 0.25).abs() < 1e-6));
    }

    #[test]
    fn capture_partial_and_resampler_pcm_do_not_cross_mute_or_hold_epoch() {
        for rate in [44_100, 48_000] {
            let config = AudioPipelineConfig {
                noise_suppression: crate::NoiseSuppressionMode::Off,
                agc_enabled: false,
                dtx_enabled: false,
                ..Default::default()
            };
            let (gate, mut writer) =
                crate::AudioTransmitGate::new_closed(std::time::Instant::now());
            let controls = crate::AudioControls::new(&config).with_transmit_gate(gate);
            let processor =
                crate::pipeline::AudioProcessor::new(&config, controls.clone()).unwrap();
            let channels = processor.channels();
            let mut framer = InputFramer::new(rate);
            let first = writer.begin_continuous().unwrap();
            for _ in 0..300 {
                framer.push(0.75, &channels);
            }
            assert!(framer.cursor > 0);
            writer.end_hold(&first);
            // A callback during closed time must discard all partial and
            // interpolation history, including the prior .previous sample.
            for _ in 0..100 {
                framer.push(-0.8, &channels);
            }
            assert_eq!(framer.cursor, 0);
            writer.begin_continuous().unwrap();
            framer.push(0.2, &channels);
            assert!(framer.frame.samples[..framer.cursor]
                .iter()
                .all(|s| (*s - 0.2).abs() < 1e-6));
            for _ in 0..200 {
                framer.push(0.2, &channels);
            }
            // Even without a closed callback, an epoch change clears history.
            writer.begin_continuous().unwrap();
            framer.push(-0.15, &channels);
            assert!(framer.cursor <= 2);
            assert!(framer.frame.samples[..framer.cursor]
                .iter()
                .all(|s| (*s + 0.15).abs() < 1e-6));
            controls.set_audio_state(true, false, crate::NoiseSuppressionMode::Off);
            controls.set_audio_state(false, false, crate::NoiseSuppressionMode::Off);
            framer.push(0.33, &channels);
            assert!(framer.cursor <= 2);
            assert!(framer.frame.samples[..framer.cursor]
                .iter()
                .all(|s| (*s - 0.33).abs() < 1e-6));
        }
    }

    #[test]
    fn output_cursor_clears_resampler_state_when_source_retires() {
        let channels = LoopbackAudioHarness::new(AudioPipelineConfig::default())
            .unwrap()
            .channels;
        let finished = Arc::new(AtomicBool::new(false));
        let source = AudioReceiveSource::new(finished.clone());
        let mut cursor = OutputCursor {
            frame: crate::StereoAudioFrame {
                samples: [[0.75; 2]; FRAME_SAMPLES],
            },
            game: None,
            revision: Some(channels.controls().playback_revision()),
            sources: vec![source],
            cursor: 0,
            phase: 0.25,
            a: [0.75; 2],
            b: [0.75; 2],
            primed: true,
        };
        assert!(cursor.next(&channels, 1.0)[0].abs() > 0.1);
        finished.store(true, Ordering::Release);
        assert_eq!(cursor.next(&channels, 1.0), [0.0; 2]);
        assert!(cursor.sources.is_empty());
        assert_eq!(cursor.cursor, FRAME_SAMPLES);
        assert_eq!(cursor.phase, 0.0);
        assert_eq!(cursor.a, [0.0; 2]);
        assert_eq!(cursor.b, [0.0; 2]);
        assert!(!cursor.primed);
    }

    #[test]
    fn inactive_output_callback_clears_retired_cursor_before_reactivation() {
        let finished = Arc::new(AtomicBool::new(false));
        let source = AudioReceiveSource::new(finished.clone());
        let mut cursor = OutputCursor {
            frame: crate::StereoAudioFrame {
                samples: [[0.4; 2]; FRAME_SAMPLES],
            },
            game: None,
            revision: None,
            sources: vec![source],
            cursor: 3,
            phase: 0.5,
            a: [0.4; 2],
            b: [0.4; 2],
            primed: true,
        };
        finished.store(true, Ordering::Release);
        // This models the callback's inactive branch: it must clear the
        // resampler even before a later active callback gets a chance to read.
        cursor.clear();
        assert!(cursor.sources.is_empty());
        assert_eq!(cursor.frame.samples[0], [0.0; 2]);
        assert_eq!(cursor.cursor, FRAME_SAMPLES);
        assert_eq!(cursor.phase, 0.0);
        assert!(!cursor.primed);
    }
    #[test]
    fn stereo_cursor_retires_game_and_short_deafen_pulse_clears_interpolation() {
        let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
        let (writer, game) = crate::GameAudioReceiveSource::new(Arc::new(AtomicBool::new(false)));
        let mut cursor = OutputCursor {
            frame: crate::StereoAudioFrame {
                samples: [[0.6, -0.2]; FRAME_SAMPLES],
            },
            sources: vec![],
            game: Some(game),
            revision: Some(host.controls.playback_revision()),
            cursor: 1,
            phase: 0.25,
            a: [0.6, -0.2],
            b: [0.6, -0.2],
            primed: true,
        };
        assert_eq!(cursor.next(&host.channels, 1.0), [0.6, -0.2]);
        host.controls
            .set_audio_state(false, true, crate::NoiseSuppressionMode::Off);
        host.controls
            .set_audio_state(false, false, crate::NoiseSuppressionMode::Off);
        assert_eq!(cursor.next(&host.channels, 1.0), [0.0; 2]);
        assert!(!cursor.primed);
        cursor.game = Some(crate::GameAudioReceiveSource::new(Arc::new(AtomicBool::new(false))).1);
        cursor.revision = Some(host.controls.playback_revision());
        cursor.frame.samples = [[0.4, 0.1]; FRAME_SAMPLES];
        cursor.cursor = 0;
        // An old source revocation cannot close this successor.
        writer.revoke();
        assert_eq!(cursor.next(&host.channels, 1.0), [0.4, 0.1]);
        cursor.game.as_ref().unwrap().retire();
        assert_eq!(cursor.next(&host.channels, 1.0), [0.0; 2]);
        assert_eq!(cursor.a, [0.0; 2]);
        assert_eq!(cursor.b, [0.0; 2]);
    }
}
