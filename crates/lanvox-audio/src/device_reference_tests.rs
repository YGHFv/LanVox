//! No-device tests of the actual final-buffer/ring and instrumented input framer.
//! Frozen original framer below supplies a separate PCM/phase baseline.
use super::*;
use crate::render_reference::{PairFailure, ReferenceConsumer};
use crate::{AudioPipelineConfig, LoopbackAudioHarness};

fn format(rate: u32, lanes: u16) -> NativeDuplexFormat {
    NativeDuplexFormat {
        input_rate_hz: rate,
        input_channels: 1,
        output_rate_hz: rate,
        output_channels: lanes,
    }
}
struct BaselineFramer {
    frame: AudioFrame,
    stamp: Option<crate::pipeline::CaptureStamp>,
    cursor: usize,
    previous: f32,
    index: u64,
    next_output: f64,
    step: f64,
}

fn assert_pcm_state(actual: &InputFramer, baseline: &BaselineFramer) {
    assert_eq!(actual.cursor, baseline.cursor);
    assert_eq!(actual.index, baseline.index);
    assert_eq!(actual.previous.to_bits(), baseline.previous.to_bits());
    assert_eq!(actual.next_output.to_bits(), baseline.next_output.to_bits());
    assert_eq!(actual.step.to_bits(), baseline.step.to_bits());
    assert_eq!(
        actual.frame.samples.map(f32::to_bits),
        baseline.frame.samples.map(f32::to_bits)
    );
}

#[derive(Clone, Copy, Debug)]
enum Interruption {
    Gap,
    Retire,
    PositionOverflow,
    FullUnaligned,
}

#[test]
fn reference_failures_never_change_near_frames_or_linear_resampler_phase() {
    for rate in [44_100, 48_000] {
        for fault in [
            Interruption::Gap,
            Interruption::Retire,
            Interruption::PositionOverflow,
            Interruption::FullUnaligned,
        ] {
            let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
            let endpoints = ReferenceBinding::new_unaligned(format(rate, 2)).unwrap();
            let mut writer = endpoints.writer;
            let binding = endpoints.binding;
            let mut input = InputFramer::with_reference(rate, Some(endpoints.input));
            let mut baseline = BaselineFramer::new(rate);
            let mut actual_frames = Vec::new();
            let mut baseline_frames = Vec::new();
            let mut saw_context = false;
            let mut saw_missing = false;
            let mut consumer = ReferenceConsumer::new();
            // Long enough to fill the ring many times and to expose cumulative
            // 44.1k phase resets; no processor or physical device is running.
            for n in 0..rate as usize / 2 {
                if n == 400
                    || (matches!(fault, Interruption::FullUnaligned) && n >= 2000 && n % 300 == 0)
                {
                    match fault {
                        Interruption::Gap | Interruption::FullUnaligned => {
                            // 65 chunks, one push beyond the actual 64-slot ring.
                            let samples = [0.17f32; 240 * 2];
                            for _ in 0..65 {
                                if let Some(reservation) = writer.begin_callback(240) {
                                    writer.record_final(reservation, &samples, 2);
                                }
                            }
                        }
                        Interruption::Retire => binding.retire(),
                        Interruption::PositionOverflow => input
                            .reference
                            .as_mut()
                            .unwrap()
                            .force_position_overflow_for_test(),
                    }
                }
                let sample = if n % 991 == 0 {
                    f32::NAN
                } else {
                    ((n * 17 % 1009) as f32 - 504.0) / 700.0
                };
                input.push_with(sample, &host.channels, |frame, stamp, context| {
                    actual_frames.push(frame.samples.map(f32::to_bits));
                    if let Some(context) = context {
                        saw_context = true;
                        assert_eq!(context.binding_id(), binding.id());
                        assert!(matches!(
                            consumer.pair(&binding, &context, &stamp),
                            Err(PairFailure::Unaligned)
                        ));
                    } else {
                        saw_missing = true;
                    }
                });
                baseline.push(sample, &host.channels, &mut |frame| {
                    baseline_frames.push(frame.samples.map(f32::to_bits))
                });
                assert_pcm_state(&input, &baseline);
            }
            assert!(
                actual_frames.len() >= 20,
                "nonempty evidence {rate} {fault:?}"
            );
            assert_eq!(actual_frames, baseline_frames, "{rate} {fault:?}");
            assert!(
                saw_missing,
                "injected metadata loss must be observed {fault:?}"
            );
            if matches!(fault, Interruption::Gap | Interruption::FullUnaligned) {
                assert!(
                    saw_context,
                    "metadata must recover at a later whole near-frame boundary"
                );
                assert!(binding.is_current());
            } else {
                assert!(!binding.is_current());
            }
        }
    }
}

#[test]
fn inactive_and_permission_changes_keep_original_pcm_reset_but_advance_native_position() {
    for rate in [44_100, 48_000] {
        let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
        let endpoints = ReferenceBinding::new_unaligned(format(rate, 2)).unwrap();
        let mut actual = InputFramer::with_reference(rate, Some(endpoints.input));
        let mut baseline = BaselineFramer::new(rate);
        let mut frames = Vec::new();
        let mut expected = Vec::new();
        for n in 0..4000 {
            if n == 300 {
                actual.inactive(137);
                baseline.clear();
                assert_pcm_state(&actual, &baseline);
            }
            if n == 1700 {
                host.controls
                    .set_audio_state(true, false, crate::NoiseSuppressionMode::Off);
            }
            if n == 1800 {
                host.controls
                    .set_audio_state(false, false, crate::NoiseSuppressionMode::Off);
            }
            actual.push_with(0.23, &host.channels, |frame, _, _| {
                frames.push(frame.samples.map(f32::to_bits))
            });
            baseline.push(0.23, &host.channels, &mut |frame| {
                expected.push(frame.samples.map(f32::to_bits))
            });
            assert_pcm_state(&actual, &baseline);
        }
        assert_eq!(frames, expected);
        assert!(!frames.is_empty());
        assert_eq!(
            actual
                .reference
                .as_mut()
                .unwrap()
                .next_frame()
                .unwrap()
                .index(),
            4137
        );
    }
}

fn seeded_cursor(channels: &AudioChannels) -> OutputCursor {
    OutputCursor {
        frame: crate::StereoAudioFrame {
            samples: [[0.6, 0.2]; FRAME_SAMPLES],
        },
        sources: vec![],
        game: None,
        revision: Some(channels.controls().playback_revision()),
        cursor: 0,
        phase: 0.25,
        a: [0.4, -0.2],
        b: [0.6, 0.2],
        primed: true,
    }
}

fn verify_format<T>()
where
    T: SizedSample + FromSample<f32> + std::fmt::Debug,
    f32: FromSample<T>,
{
    let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
    for rate in [44_100, 48_000] {
        for lanes in [1u16, 2, 4] {
            let endpoints = ReferenceBinding::new_unaligned(format(rate, lanes)).unwrap();
            let mut writer = endpoints.writer;
            let count = usize::from(lanes);
            for flags in [[true, false], [false, false], [true, true]] {
                let mut cursor = seeded_cursor(&host.channels);
                let sentinel = T::from_sample(0.73);
                let mut storage = [sentinel; 5];
                let data = &mut storage[..count + usize::from(count > 1)];
                render_output_buffer(
                    data,
                    &host.channels,
                    &mut cursor,
                    lanes,
                    rate,
                    flags,
                    Some(&mut writer),
                );
                let native = endpoints.binding.take_test_chunks();
                assert_eq!(native.len(), 1);
                assert_eq!(native[0].1, 1);
                let left = 0.4f32 + 0.25 * (0.6 - 0.4);
                let right = -0.2f32 + 0.25 * (0.2 - -0.2);
                let expected = if flags != [true, false] {
                    [T::from_sample(0.0); 2]
                } else if count == 1 {
                    [T::from_sample((left + right) * 0.5); 2]
                } else {
                    [T::from_sample(left), T::from_sample(right)]
                };
                assert_eq!(data[0], expected[0]);
                let expected_pcm = if count == 1 {
                    vec![f32::from_sample(expected[0])]
                } else {
                    assert_eq!(data[1], expected[1]);
                    expected.map(f32::from_sample).to_vec()
                };
                assert_eq!(
                    native[0].2, expected_pcm,
                    "must consume production ring after actual T quantization"
                );
                if count > 2 {
                    assert!(data[2..count].iter().all(|&s| s == T::from_sample(0.0)));
                }
                if count > 1 {
                    assert_eq!(
                        data[count],
                        if flags == [true, false] {
                            sentinel
                        } else {
                            T::from_sample(0.0)
                        }
                    );
                }
                if flags != [true, false] {
                    assert!(!cursor.primed);
                }
            }
        }
    }
}

#[test]
fn all_ten_formats_record_real_quantized_final_buffer_without_fabricating_tail_frames() {
    verify_format::<f32>();
    verify_format::<f64>();
    verify_format::<i8>();
    verify_format::<i16>();
    verify_format::<i32>();
    verify_format::<i64>();
    verify_format::<u8>();
    verify_format::<u16>();
    verify_format::<u32>();
    verify_format::<u64>();
}

#[test]
fn full_and_retired_reference_do_not_change_any_final_output_sample() {
    let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
    for rate in [44_100, 48_000] {
        let endpoints = ReferenceBinding::new_unaligned(format(rate, 2)).unwrap();
        let mut writer = endpoints.writer;
        for n in 0..90 {
            if n == 80 {
                endpoints.binding.retire();
            }
            let mut a = [0.31f32; 514];
            let mut b = a;
            render_output_buffer(
                &mut a,
                &host.channels,
                &mut seeded_cursor(&host.channels),
                2,
                rate,
                [true, false],
                Some(&mut writer),
            );
            fill_output_data(
                &mut b,
                &host.channels,
                &mut seeded_cursor(&host.channels),
                2,
                rate,
                true,
                false,
            );
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
    }
}

#[test]
fn ordinary_underflow_is_recorded_as_actual_converted_silence() {
    let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
    let endpoints = ReferenceBinding::new_unaligned(format(48_000, 2)).unwrap();
    let mut writer = endpoints.writer;
    let mut data = [i16::MAX; 962];
    render_output_buffer(
        &mut data,
        &host.channels,
        &mut OutputCursor::default(),
        2,
        48_000,
        [true, false],
        Some(&mut writer),
    );
    assert_eq!(data, [0; 962]);
    let chunks = endpoints.binding.take_test_chunks();
    assert_eq!(chunks.iter().map(|chunk| chunk.1).sum::<usize>(), 481);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0].0, 0);
    assert_eq!(chunks[1].0, 240);
    assert_eq!(chunks[2].0, 480);
    assert!(chunks
        .iter()
        .all(|chunk| chunk.2.iter().all(|&sample| sample.to_bits() == 0)));
}

#[test]
fn failed_pending_and_old_stop_retire_only_their_exact_binding() {
    use crate::render_reference::ReferenceInstallSlot;
    let old = ReferenceBinding::new_unaligned(format(48_000, 2)).unwrap();
    let successor = ReferenceBinding::new_unaligned(format(48_000, 2)).unwrap();
    let slot = ReferenceInstallSlot::new();
    assert!(slot.install(old.binding.clone()));
    let mut stream = DeviceAudioStream::virtual_stream_with_reference(
        Arc::new(AtomicBool::new(true)),
        old.binding.clone(),
    );
    {
        // Model the actual prepare guard: pending is not installed and its
        // failure retires before native streams unwind; old remains available.
        let pending = ReferenceBinding::new_unaligned(format(48_000, 2)).unwrap();
        let guard = PendingReference(Some(pending.binding.clone()));
        let _ = guard.failed(AudioError::Device("pending open failed".into()));
        assert!(!pending.binding.is_current());
        assert!(old.binding.is_current());
        assert!(slot.resolve(old.binding.id()).is_some());
        assert_eq!(stream.reference_binding().unwrap().id(), old.binding.id());
    }
    stream.stop();
    assert!(!old.binding.is_current());
    assert!(stream.reference_binding().is_none());
    assert_eq!(stream.reference_id(), Some(old.binding.id()));
    assert!(slot.install(successor.binding.clone()));
    stream.activate();
    stream.stop();
    slot.clear_exact(old.binding.id());
    assert!(successor.binding.is_current());
    assert!(slot.resolve(successor.binding.id()).is_some());
    assert!(slot.resolve(old.binding.id()).is_none());
    assert!(ReferenceBinding::new_unaligned(format(96_000, 2)).is_none());
}

#[test]
fn standalone_stop_uses_original_id_after_error_hides_binding_getter() {
    let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
    let old = ReferenceBinding::new_unaligned(format(48_000, 2)).unwrap();
    let successor = ReferenceBinding::new_unaligned(format(48_000, 2)).unwrap();
    assert!(host.channels.install_reference_binding(old.binding.clone()));
    let mut stream = DeviceAudioStream::virtual_stream_with_reference(
        Arc::new(AtomicBool::new(true)),
        old.binding.clone(),
    );
    stream.installed_channels = Some(host.channels.clone());
    // Model the fixed original error callback, then install another exact ID.
    old.binding.retire();
    assert!(stream.reference_binding().is_none());
    assert_eq!(stream.reference_id(), Some(old.binding.id()));
    assert!(host
        .channels
        .install_reference_binding(successor.binding.clone()));
    stream.stop();
    stream.stop();
    assert!(successor.binding.is_current());
    host.channels
        .clear_reference_binding(successor.binding.id());
    assert!(!successor.binding.is_current());
}

impl BaselineFramer {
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
    fn push(&mut self, sample: f32, channels: &AudioChannels, emit: &mut impl FnMut(AudioFrame)) {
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
                emit(std::mem::take(&mut self.frame));
                self.cursor = 0;
            }
            self.next_output += self.step;
        }
        self.previous = sample;
        self.index += 1;
    }
}
