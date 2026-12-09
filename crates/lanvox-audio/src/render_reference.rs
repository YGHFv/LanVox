//! Binding-local copies of final native PCM. These identities grant no media access.
//! Device callbacks never touch the installation lock or construct a resampler.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_queue::ArrayQueue;

#[cfg(feature = "aec-speex")]
use crate::aec_backend::resampler::NativeRenderResampler;
use crate::pipeline::CaptureStamp;

pub(crate) const REFERENCE_CHUNK_FRAMES: usize = 240;
pub(crate) const REFERENCE_CHUNKS: usize = 64;
const CAPTURE_FRAMES: usize = 960;
const CONVERTED_FRAMES: usize = 512;
static NEXT_BINDING: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReferenceBindingId(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NativeDuplexFormat {
    pub input_rate_hz: u32,
    pub input_channels: u16,
    pub output_rate_hz: u32,
    pub output_channels: u16,
}
impl NativeDuplexFormat {
    fn valid(self) -> bool {
        [44_100, 48_000].contains(&self.input_rate_hz)
            && [44_100, 48_000].contains(&self.output_rate_hz)
            && self.input_channels > 0
            && self.output_channels > 0
    }
    fn layout(self) -> ReferenceLayout {
        if self.output_channels == 1 {
            ReferenceLayout::Mono
        } else {
            ReferenceLayout::Stereo
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReferenceLayout {
    Mono,
    Stereo,
}
impl ReferenceLayout {
    pub(crate) fn channels(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }
}

// No production constructor can establish acoustic alignment.
#[derive(Clone, Copy)]
enum Qualification {
    Unaligned,
    #[cfg(test)]
    Known(SoftwarePairingMap),
}
impl Qualification {
    fn target(
        self,
        format: NativeDuplexFormat,
        context: &NativeCaptureContext,
    ) -> Result<u64, PairFailure> {
        match self {
            Self::Unaligned => {
                let _ = (format, context);
                Err(PairFailure::Unaligned)
            }
            #[cfg(test)]
            Self::Known(map) => target_position(map, format, context),
        }
    }
    #[cfg(feature = "aec-speex")]
    fn resample_origin(
        self,
        start: u64,
        input_latency: u32,
        output_latency: u32,
    ) -> Result<u64, PairFailure> {
        match self {
            Self::Unaligned => {
                let _ = (start, input_latency, output_latency);
                Err(PairFailure::Unaligned)
            }
            #[cfg(test)]
            Self::Known(SoftwarePairingMap::Resampled {
                render_native_origin,
                render_48k_origin,
                latency_native_frames,
                latency_48k_frames,
                ..
            }) if start == render_native_origin
                && input_latency == latency_native_frames
                && output_latency == latency_48k_frames =>
            {
                Ok(render_48k_origin)
            }
            #[cfg(test)]
            Self::Known(_) => Err(PairFailure::InvalidPosition),
        }
    }
}
/// Explicit software-host coordinates, never a native timestamp estimate.
#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) enum SoftwarePairingMap {
    Native48k {
        capture_origin: u64,
        render_origin: u64,
    },
    Resampled {
        capture_native_origin: u64,
        capture_48k_origin: u64,
        #[cfg_attr(not(feature = "aec-speex"), allow(dead_code))]
        render_native_origin: u64,
        render_48k_origin: u64,
        paired_render_48k_origin: u64,
        #[cfg_attr(not(feature = "aec-speex"), allow(dead_code))]
        latency_native_frames: u32,
        latency_48k_frames: u32,
    },
}

struct ReferenceChunk {
    start: u64,
    frames: usize,
    sequence: u64,
    gap: u64,
    samples: [f32; REFERENCE_CHUNK_FRAMES * 2],
}
pub(crate) struct ReferenceBinding {
    id: ReferenceBindingId,
    format: NativeDuplexFormat,
    qualification: Qualification,
    retired: AtomicBool,
    reserved_end: AtomicU64,
    gap: AtomicU64,
    consumed: AtomicBool,
    chunks: ArrayQueue<ReferenceChunk>,
}
pub(crate) struct ReferenceEndpoints {
    pub binding: Arc<ReferenceBinding>,
    pub writer: ReferenceWriter,
    pub input: NativeInputCursor,
}
impl ReferenceBinding {
    pub(crate) fn new_unaligned(format: NativeDuplexFormat) -> Option<ReferenceEndpoints> {
        Self::create(format, Qualification::Unaligned)
    }
    #[cfg(test)]
    pub(crate) fn new_known_paired(
        format: NativeDuplexFormat,
        map: SoftwarePairingMap,
    ) -> Option<ReferenceEndpoints> {
        Self::create(format, Qualification::Known(map))
    }
    fn create(
        format: NativeDuplexFormat,
        qualification: Qualification,
    ) -> Option<ReferenceEndpoints> {
        if !format.valid() {
            return None;
        }
        let identity = NEXT_BINDING
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .ok()?;
        let binding = Arc::new(Self {
            id: ReferenceBindingId(identity),
            format,
            qualification,
            retired: AtomicBool::new(false),
            reserved_end: AtomicU64::new(0),
            gap: AtomicU64::new(0),
            consumed: AtomicBool::new(false),
            chunks: ArrayQueue::new(REFERENCE_CHUNKS),
        });
        Some(ReferenceEndpoints {
            writer: ReferenceWriter {
                binding: binding.clone(),
                end: 0,
                reservation: 0,
                pending: None,
                sequence: 0,
            },
            input: NativeInputCursor {
                binding: binding.clone(),
                next: 0,
                run: 0,
                stamp: None,
            },
            binding,
        })
    }
    pub(crate) fn id(&self) -> ReferenceBindingId {
        self.id
    }
    pub(crate) fn layout(&self) -> ReferenceLayout {
        self.format.layout()
    }
    pub(crate) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }
    pub(crate) fn is_current(&self) -> bool {
        !self.retired.load(Ordering::Acquire)
    }
    /// Test-only raw final-buffer evidence; never creates alignment or a grant.
    /// Must not run concurrently with a consumer. Bounded to this ring capacity.
    #[cfg(test)]
    pub(crate) fn take_test_chunks(&self) -> Vec<(u64, usize, Vec<f32>)> {
        assert!(!self.consumed.load(Ordering::Acquire));
        let mut chunks = Vec::new();
        for _ in 0..REFERENCE_CHUNKS {
            let Some(chunk) = self.chunks.pop() else {
                break;
            };
            chunks.push((
                chunk.start,
                chunk.frames,
                chunk.samples[..chunk.frames * self.layout().channels()].to_vec(),
            ));
        }
        chunks
    }
    fn advance_gap(&self) {
        if self
            .gap
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .is_err()
        {
            self.retire();
        }
    }
}

pub(crate) struct ReferenceWriter {
    binding: Arc<ReferenceBinding>,
    end: u64,
    reservation: u64,
    pending: Option<(u64, u64, u64)>,
    sequence: u64,
}
pub(crate) struct OutputReservation {
    binding: ReferenceBindingId,
    serial: u64,
    start: u64,
    end: u64,
}
impl ReferenceWriter {
    /// Reserve before filling the native buffer, so new capture epochs exclude
    /// the entirety of an already in-flight callback, including its late suffix.
    pub(crate) fn begin_callback(&mut self, complete_frames: usize) -> Option<OutputReservation> {
        if !self.binding.is_current() {
            return None;
        }
        let next = u64::try_from(complete_frames)
            .ok()
            .and_then(|n| self.end.checked_add(n));
        let serial = self.reservation.checked_add(1);
        let (Some(end), Some(serial)) = (next, serial) else {
            self.binding.retire();
            return None;
        };
        if self.pending.is_some() {
            self.binding.retire();
            return None;
        }
        let start = self.end;
        self.end = end;
        self.reservation = serial;
        self.pending = Some((serial, start, end));
        self.binding.reserved_end.store(end, Ordering::Release);
        Some(OutputReservation {
            binding: self.binding.id,
            serial,
            start,
            end,
        })
    }
    /// Copies the actual post-conversion buffer; never sanitizes or rewrites it.
    pub(crate) fn record_final<T>(
        &mut self,
        reservation: OutputReservation,
        data: &[T],
        native_channels: u16,
    ) where
        T: cpal::Sample,
        f32: cpal::FromSample<T>,
    {
        if !self.binding.is_current() {
            return;
        }
        let count = usize::from(native_channels);
        let valid = reservation.binding == self.binding.id
            && self.pending == Some((reservation.serial, reservation.start, reservation.end))
            && native_channels == self.binding.format.output_channels
            && count > 0
            && u64::try_from(data.len() / count).ok() == Some(reservation.end - reservation.start);
        if !valid {
            self.binding.retire();
            return;
        }
        self.pending = None;
        let lanes = self.binding.layout().channels();
        let frames = data.len() / count;
        let mut offset = 0;
        while offset < frames {
            if !self.binding.is_current() {
                return;
            }
            let Some(sequence) = self.sequence.checked_add(1) else {
                self.binding.retire();
                return;
            };
            self.sequence = sequence;
            let length = (frames - offset).min(REFERENCE_CHUNK_FRAMES);
            let mut chunk = ReferenceChunk {
                start: reservation.start + offset as u64,
                frames: length,
                sequence,
                gap: self.binding.gap.load(Ordering::Acquire),
                samples: [0.0; REFERENCE_CHUNK_FRAMES * 2],
            };
            for i in 0..length {
                for lane in 0..lanes {
                    chunk.samples[i * lanes + lane] = <f32 as cpal::FromSample<T>>::from_sample_(
                        data[(offset + i) * count + lane],
                    );
                }
            }
            if self.binding.chunks.push(chunk).is_err() {
                self.binding.advance_gap();
            }
            offset += length;
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct NativeFramePosition {
    id: ReferenceBindingId,
    index: u64,
}
impl NativeFramePosition {
    pub(crate) fn index(self) -> u64 {
        self.index
    }
}
#[derive(Clone, Copy)]
pub(crate) struct NativeSupport {
    pub first: u64,
    pub last: u64,
}
#[derive(Clone, Copy)]
pub(crate) struct LinearCaptureSpan {
    pub native_origin: u64,
    pub produced_48k_start: u64,
    pub produced_48k_end: u64,
    pub support: NativeSupport,
    pub first_phase: f64,
    pub last_phase: f64,
}
#[derive(Clone, Copy)]
pub(crate) struct NativeCaptureContext {
    id: ReferenceBindingId,
    run: u64,
    floor: u64,
    gap: u64,
    span: LinearCaptureSpan,
}
impl NativeCaptureContext {
    pub(crate) fn binding_id(&self) -> ReferenceBindingId {
        self.id
    }
    /// Main resets C history when this changes, independently of original stamp.
    #[cfg(any(test, feature = "aec-speex"))]
    pub(crate) fn same_segment(&self, other: &Self) -> bool {
        self.id == other.id
            && self.run == other.run
            && self.gap == other.gap
            && self.floor == other.floor
    }
}
pub(crate) struct NativeInputCursor {
    binding: Arc<ReferenceBinding>,
    next: u64,
    run: u64,
    stamp: Option<CaptureStamp>,
}
pub(crate) struct CaptureSegment {
    id: ReferenceBindingId,
    run: u64,
    floor: u64,
    gap: u64,
    stamp: CaptureStamp,
    invalid: bool,
}
impl NativeInputCursor {
    #[cfg(test)]
    pub(crate) fn force_position_overflow_for_test(&mut self) {
        self.next = u64::MAX;
    }
    /// Advance for every complete input frame, including inactive/muted input.
    /// A failure only disables metadata: callers must still run the original PCM.
    pub(crate) fn next_frame(&mut self) -> Option<NativeFramePosition> {
        let Some(next) = self.next.checked_add(1) else {
            self.binding.retire();
            return None;
        };
        let position = NativeFramePosition {
            id: self.binding.id,
            index: self.next,
        };
        self.next = next;
        self.binding.is_current().then_some(position)
    }
    pub(crate) fn begin_segment(
        &mut self,
        stamp: &CaptureStamp,
        origin: NativeFramePosition,
    ) -> CaptureSegment {
        let next_run = self.run.checked_add(1);
        let invalid = next_run.is_none()
            || origin.id != self.binding.id
            || origin.index >= self.next
            || !self.binding.is_current();
        if invalid {
            self.binding.retire();
        }
        self.run = next_run.unwrap_or(self.run);
        self.stamp = Some(stamp.clone());
        CaptureSegment {
            id: self.binding.id,
            run: self.run,
            floor: self.binding.reserved_end.load(Ordering::Acquire),
            gap: self.binding.gap.load(Ordering::Acquire),
            stamp: stamp.clone(),
            invalid,
        }
    }
}
impl CaptureSegment {
    pub(crate) fn invalidate(&mut self) {
        self.invalid = true;
    }
    pub(crate) fn context_for_frame(
        &self,
        input: &NativeInputCursor,
        span: LinearCaptureSpan,
    ) -> Option<NativeCaptureContext> {
        let valid = !self.invalid
            && input.binding.is_current()
            && self.id == input.binding.id
            && self.run == input.run
            && input
                .stamp
                .as_ref()
                .is_some_and(|stamp| stamp.same(&self.stamp))
            && self.gap == input.binding.gap.load(Ordering::Acquire)
            && span.produced_48k_end.checked_sub(span.produced_48k_start)
                == Some(CAPTURE_FRAMES as u64)
            && span.native_origin <= span.support.first
            && span.support.first <= span.support.last
            && span.support.last < input.next
            && span.first_phase.is_finite()
            && span.last_phase.is_finite()
            && span.first_phase >= 0.0
            && span.last_phase >= span.first_phase
            && span.last_phase < (1u64 << 52) as f64;
        valid.then_some(NativeCaptureContext {
            id: self.id,
            run: self.run,
            floor: self.floor,
            gap: self.gap,
            span,
        })
    }
}

/// Only control and worker paths may lock this runtime-local installation slot.
#[derive(Default)]
pub(crate) struct ReferenceInstallSlot {
    binding: Mutex<Option<Arc<ReferenceBinding>>>,
}
impl ReferenceInstallSlot {
    pub(crate) fn new() -> Self {
        Self::default()
    }
    pub(crate) fn install(&self, binding: Arc<ReferenceBinding>) -> bool {
        let Ok(mut slot) = self.binding.lock() else {
            binding.retire();
            return false;
        };
        if !binding.is_current() {
            return false;
        }
        if slot.as_ref().is_some_and(|old| old.id == binding.id) {
            return true;
        }
        if let Some(old) = slot.as_ref() {
            old.retire();
        }
        *slot = Some(binding.clone());
        // A concurrent device error may have retired the pending binding.
        binding.is_current()
    }
    pub(crate) fn clear_exact(&self, id: ReferenceBindingId) {
        let Ok(mut slot) = self.binding.lock() else {
            return;
        };
        if slot.as_ref().is_some_and(|binding| binding.id == id) {
            if let Some(binding) = slot.take() {
                binding.retire();
            }
        }
    }
    pub(crate) fn resolve(&self, id: ReferenceBindingId) -> Option<Arc<ReferenceBinding>> {
        let slot = self.binding.lock().ok()?;
        slot.as_ref()
            .filter(|binding| binding.id == id && binding.is_current())
            .cloned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PairFailure {
    BindingMismatch,
    Retired,
    Unaligned,
    Discontinuity,
    Gap,
    MissingReference,
    InvalidPosition,
    BackendUnavailable,
    ConsumerBusy,
}
#[expect(
    clippy::large_enum_variant,
    reason = "fixed worker scratch avoids allocating a Box for each paired 20 ms frame"
)]
// Feature-off production only drains Unaligned data; typed paired PCM remains
// compiled for the shared consumer and is read by feature-on or software tests.
#[cfg_attr(not(any(test, feature = "aec-speex")), allow(dead_code))]
pub(crate) enum Render20ms {
    Mono([f32; CAPTURE_FRAMES]),
    Stereo([f32; CAPTURE_FRAMES * 2]),
}
#[cfg_attr(not(any(test, feature = "aec-speex")), allow(dead_code))]
pub(crate) struct PairedRender20ms {
    id: ReferenceBindingId,
    gap: u64,
    render: Render20ms,
}
#[cfg_attr(not(any(test, feature = "aec-speex")), allow(dead_code))]
impl PairedRender20ms {
    pub(crate) fn render(&self) -> &Render20ms {
        &self.render
    }
    pub(crate) fn reference_is_current(&self, binding: &ReferenceBinding) -> bool {
        self.id == binding.id
            && binding.is_current()
            && self.gap == binding.gap.load(Ordering::Acquire)
    }
}
struct ConvertedChunk {
    start: u64,
    frames: usize,
    samples: [f32; CONVERTED_FRAMES * 2],
}
pub(crate) struct ReferenceConsumer {
    binding: Option<Arc<ReferenceBinding>>,
    stamp: Option<CaptureStamp>,
    run: Option<u64>,
    next_capture: Option<u64>,
    gap: Option<u64>,
    next_native: Option<u64>,
    next_sequence: Option<u64>,
    pending: Option<ReferenceChunk>,
    pending_offset: usize,
    converted: Option<ConvertedChunk>,
    converted_offset: usize,
    resampled_position: Option<u64>,
    #[cfg(feature = "aec-speex")]
    resampler: Option<NativeRenderResampler>,
}
impl ReferenceConsumer {
    pub(crate) fn new() -> Self {
        Self {
            binding: None,
            stamp: None,
            run: None,
            next_capture: None,
            gap: None,
            next_native: None,
            next_sequence: None,
            pending: None,
            pending_offset: 0,
            converted: None,
            converted_offset: 0,
            resampled_position: None,
            #[cfg(feature = "aec-speex")]
            resampler: None,
        }
    }
    pub(crate) fn reset(&mut self) {
        if let Some(binding) = self.binding.take() {
            binding.consumed.store(false, Ordering::Release);
        }
        self.stamp = None;
        self.run = None;
        self.next_capture = None;
        self.gap = None;
        self.next_native = None;
        self.next_sequence = None;
        self.pending = None;
        self.pending_offset = 0;
        self.converted = None;
        self.converted_offset = 0;
        self.resampled_position = None;
        #[cfg(feature = "aec-speex")]
        {
            self.resampler = None;
        }
    }
    pub(crate) fn pair(
        &mut self,
        binding: &Arc<ReferenceBinding>,
        context: &NativeCaptureContext,
        stamp: &CaptureStamp,
    ) -> Result<PairedRender20ms, PairFailure> {
        let result = self.pair_inner(binding, context, stamp);
        if result.is_err() {
            self.reset();
        }
        result
    }
    fn pair_inner(
        &mut self,
        binding: &Arc<ReferenceBinding>,
        context: &NativeCaptureContext,
        stamp: &CaptureStamp,
    ) -> Result<PairedRender20ms, PairFailure> {
        if binding.id != context.id {
            return Err(PairFailure::BindingMismatch);
        }
        if !binding.is_current() {
            return Err(PairFailure::Retired);
        }
        let changed = self
            .binding
            .as_ref()
            .is_some_and(|old| old.id != binding.id)
            || self.stamp.as_ref().is_some_and(|old| !old.same(stamp))
            || self.run.is_some_and(|run| run != context.run);
        if changed {
            self.reset();
        }
        if self.binding.is_none() {
            binding
                .consumed
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| PairFailure::ConsumerBusy)?;
            self.binding = Some(binding.clone());
            self.stamp = Some(stamp.clone());
            self.run = Some(context.run);
            self.gap = Some(context.gap);
        }
        if matches!(binding.qualification, Qualification::Unaligned) {
            // Even stale metadata caused by a full ring must permit bounded
            // disposal of this exact binding's unused reference history.
            for _ in 0..REFERENCE_CHUNKS {
                if binding.chunks.pop().is_none() {
                    break;
                }
            }
            return Err(PairFailure::Unaligned);
        }
        if context.gap != binding.gap.load(Ordering::Acquire) || self.gap != Some(context.gap) {
            return Err(PairFailure::Gap);
        }
        if self
            .next_capture
            .is_some_and(|end| end != context.span.produced_48k_start)
        {
            return Err(PairFailure::Discontinuity);
        }
        let target = binding.qualification.target(binding.format, context)?;
        let lanes = binding.layout().channels();
        let mut samples = [0.0; CAPTURE_FRAMES * 2];
        let mut written = 0;
        // At most 64 native pops and 128 conversion/copy steps, regardless of a
        // producer racing this tick. No wait or drain-until-quiet loop.
        let mut pop_budget = REFERENCE_CHUNKS;
        for _ in 0..REFERENCE_CHUNKS * 2 {
            if written == CAPTURE_FRAMES {
                break;
            }
            if self.converted.is_none() {
                self.convert_next(binding, context, &mut pop_budget)?;
            }
            let chunk = self
                .converted
                .as_ref()
                .ok_or(PairFailure::MissingReference)?;
            let current = chunk
                .start
                .checked_add(self.converted_offset as u64)
                .ok_or(PairFailure::InvalidPosition)?;
            let desired = target
                .checked_add(written as u64)
                .ok_or(PairFailure::InvalidPosition)?;
            if current > desired {
                return Err(PairFailure::MissingReference);
            }
            if current < desired {
                let skip = usize::try_from(desired - current)
                    .unwrap_or(usize::MAX)
                    .min(chunk.frames - self.converted_offset);
                self.converted_offset += skip;
            } else {
                let take = (CAPTURE_FRAMES - written).min(chunk.frames - self.converted_offset);
                let from = self.converted_offset * lanes;
                samples[written * lanes..(written + take) * lanes]
                    .copy_from_slice(&chunk.samples[from..from + take * lanes]);
                self.converted_offset += take;
                written += take;
            }
            if self.converted_offset == chunk.frames {
                self.converted = None;
                self.converted_offset = 0;
            }
        }
        if written != CAPTURE_FRAMES {
            return Err(PairFailure::MissingReference);
        }
        if !binding.is_current() {
            return Err(PairFailure::Retired);
        }
        if context.gap != binding.gap.load(Ordering::Acquire) {
            return Err(PairFailure::Gap);
        }
        self.next_capture = Some(context.span.produced_48k_end);
        let render = match binding.layout() {
            ReferenceLayout::Mono => Render20ms::Mono(
                samples[..CAPTURE_FRAMES]
                    .try_into()
                    .expect("fixed mono storage"),
            ),
            ReferenceLayout::Stereo => Render20ms::Stereo(samples),
        };
        Ok(PairedRender20ms {
            id: context.id,
            gap: context.gap,
            render,
        })
    }
    fn pop_native(
        &mut self,
        binding: &ReferenceBinding,
        context: &NativeCaptureContext,
        budget: &mut usize,
    ) -> Result<(), PairFailure> {
        while *budget > 0 {
            *budget -= 1;
            let chunk = binding.chunks.pop().ok_or(PairFailure::MissingReference)?;
            // Never salvage a suffix from a callback reserved before this epoch.
            if chunk.start < context.floor {
                continue;
            }
            if chunk.gap < context.gap {
                continue;
            }
            if chunk.gap != context.gap {
                return Err(PairFailure::Gap);
            }
            if self.next_native.is_some_and(|end| end != chunk.start)
                || self
                    .next_sequence
                    .is_some_and(|sequence| sequence != chunk.sequence)
            {
                return Err(PairFailure::Gap);
            }
            let end = chunk
                .start
                .checked_add(chunk.frames as u64)
                .ok_or(PairFailure::InvalidPosition)?;
            self.next_native = Some(end);
            self.next_sequence = chunk.sequence.checked_add(1);
            if self.next_sequence.is_none() {
                return Err(PairFailure::InvalidPosition);
            }
            if chunk.samples[..chunk.frames * binding.layout().channels()]
                .iter()
                .any(|sample| !sample.is_finite())
            {
                return Err(PairFailure::InvalidPosition);
            }
            self.pending = Some(chunk);
            self.pending_offset = 0;
            return Ok(());
        }
        Err(PairFailure::MissingReference)
    }
    fn convert_next(
        &mut self,
        binding: &ReferenceBinding,
        context: &NativeCaptureContext,
        budget: &mut usize,
    ) -> Result<(), PairFailure> {
        if self.pending.is_none() {
            self.pop_native(binding, context, budget)?;
        }
        let chunk = self.pending.as_ref().ok_or(PairFailure::MissingReference)?;
        if binding.format.output_rate_hz == 48_000 {
            let mut output = ConvertedChunk {
                start: chunk.start,
                frames: chunk.frames,
                samples: [0.0; CONVERTED_FRAMES * 2],
            };
            let len = chunk.frames * binding.layout().channels();
            output.samples[..len].copy_from_slice(&chunk.samples[..len]);
            self.pending = None;
            self.pending_offset = 0;
            self.converted = Some(output);
            return Ok(());
        }
        self.convert_resampled(binding)
    }
    #[cfg(not(feature = "aec-speex"))]
    fn convert_resampled(&mut self, _: &ReferenceBinding) -> Result<(), PairFailure> {
        Err(PairFailure::BackendUnavailable)
    }
    #[cfg(feature = "aec-speex")]
    fn convert_resampled(&mut self, binding: &ReferenceBinding) -> Result<(), PairFailure> {
        let channels = binding.layout().channels();
        if self.resampler.is_none() {
            let resampler =
                NativeRenderResampler::new(binding.format.output_rate_hz, channels as u32)
                    .map_err(|_| PairFailure::BackendUnavailable)?;
            let latency = resampler.latency();
            let pending = self.pending.as_ref().ok_or(PairFailure::MissingReference)?;
            let position = binding.qualification.resample_origin(
                pending.start,
                latency.input_frames,
                latency.output_frames,
            )?;
            self.resampled_position = Some(position);
            self.resampler = Some(resampler);
        }
        let chunk = self.pending.as_ref().ok_or(PairFailure::MissingReference)?;
        let start = self
            .resampled_position
            .ok_or(PairFailure::InvalidPosition)?;
        let mut output = ConvertedChunk {
            start,
            frames: 0,
            samples: [0.0; CONVERTED_FRAMES * 2],
        };
        let progress = self
            .resampler
            .as_mut()
            .ok_or(PairFailure::BackendUnavailable)?
            .process(
                &chunk.samples[self.pending_offset * channels..chunk.frames * channels],
                &mut output.samples[..CONVERTED_FRAMES * channels],
            )
            .map_err(|_| PairFailure::InvalidPosition)?;
        if progress.input_frames > chunk.frames - self.pending_offset
            || progress.output_frames > CONVERTED_FRAMES
            || (progress.input_frames == 0 && progress.output_frames == 0)
        {
            return Err(PairFailure::InvalidPosition);
        }
        self.pending_offset += progress.input_frames;
        output.frames = progress.output_frames;
        self.resampled_position = start.checked_add(progress.output_frames as u64);
        if self.resampled_position.is_none() {
            return Err(PairFailure::InvalidPosition);
        }
        if self.pending_offset == chunk.frames {
            self.pending = None;
            self.pending_offset = 0;
        }
        // Zero output with actual consumption is progress; the bounded caller
        // takes the next native chunk. No fabricated samples or skip_zeros.
        self.converted = Some(output);
        Ok(())
    }
}
impl Drop for ReferenceConsumer {
    fn drop(&mut self) {
        self.reset();
    }
}

#[cfg(test)]
fn target_position(
    map: SoftwarePairingMap,
    format: NativeDuplexFormat,
    context: &NativeCaptureContext,
) -> Result<u64, PairFailure> {
    match map {
        SoftwarePairingMap::Native48k {
            capture_origin,
            render_origin,
        } => {
            if format.input_rate_hz != 48_000
                || format.output_rate_hz != 48_000
                || context.span.first_phase.fract() != 0.0
                || context.span.last_phase - context.span.first_phase != 959.0
            {
                return Err(PairFailure::InvalidPosition);
            }
            let first = context
                .span
                .native_origin
                .checked_add(context.span.first_phase as u64)
                .ok_or(PairFailure::InvalidPosition)?;
            render_origin
                .checked_add(
                    first
                        .checked_sub(capture_origin)
                        .ok_or(PairFailure::InvalidPosition)?,
                )
                .ok_or(PairFailure::InvalidPosition)
        }
        SoftwarePairingMap::Resampled {
            capture_native_origin,
            capture_48k_origin,
            render_48k_origin,
            paired_render_48k_origin,
            latency_48k_frames,
            ..
        } => {
            if context.span.native_origin != capture_native_origin
                || format.output_rate_hz != 44_100
            {
                return Err(PairFailure::InvalidPosition);
            }
            // The raw resampler output starts at render_48k_origin. The known
            // host must explicitly account for startup delay before the first
            // pair; checking the getter alone would not remove that latency.
            let first_valid = render_48k_origin
                .checked_add(u64::from(latency_48k_frames))
                .ok_or(PairFailure::InvalidPosition)?;
            if paired_render_48k_origin < first_valid {
                return Err(PairFailure::InvalidPosition);
            }
            paired_render_48k_origin
                .checked_add(
                    context
                        .span
                        .produced_48k_start
                        .checked_sub(capture_48k_origin)
                        .ok_or(PairFailure::InvalidPosition)?,
                )
                .ok_or(PairFailure::InvalidPosition)
        }
    }
}

#[cfg(test)]
#[path = "render_reference_tests.rs"]
mod tests;
