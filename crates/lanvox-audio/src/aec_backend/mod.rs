//! Private software AEC backend. No media authority or device qualification.
//! Construct on the processing worker; this owner is neither Send nor Sync.
pub(crate) mod resampler;
use std::marker::PhantomData;
#[cfg(feature = "aec-speex")]
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) const FRAME_SAMPLES: usize = 480;
#[cfg(test)]
pub(crate) const SAMPLE_RATE: u32 = 48_000;
#[cfg(test)]
pub(crate) const FILTER_SAMPLES: usize = 9_600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderChannels {
    Mono,
    Stereo,
}
impl RenderChannels {
    fn count(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }
}

pub(crate) enum Pcm16Render<'a> {
    Mono(&'a [i16; FRAME_SAMPLES]),
    /// Interleaved L/R: 480 frames, 960 samples.
    Stereo(&'a [i16; FRAME_SAMPLES * 2]),
}
impl Pcm16Render<'_> {
    fn samples(&self) -> &[i16] {
        match self {
            Self::Mono(samples) => *samples,
            Self::Stereo(samples) => *samples,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum FloatRender<'a> {
    Mono(&'a [f32; FRAME_SAMPLES]),
    Stereo(&'a [f32; FRAME_SAMPLES * 2]),
}
impl<'a> FloatRender<'a> {
    fn samples(self) -> &'a [f32] {
        match self {
            Self::Mono(samples) => samples,
            Self::Stereo(samples) => samples,
        }
    }
    fn channels(self) -> RenderChannels {
        match self {
            Self::Mono(_) => RenderChannels::Mono,
            Self::Stereo(_) => RenderChannels::Stereo,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackendError {
    #[cfg(not(feature = "aec-speex"))]
    FeatureDisabled,
    #[cfg(feature = "aec-speex")]
    Initialization,
    #[cfg(feature = "aec-speex")]
    Configuration,
    ChannelMismatch,
    #[cfg(feature = "aec-speex")]
    ProcessingContract,
}

#[cfg(feature = "aec-speex")]
mod ffi {
    use std::ffi::c_int;

    #[repr(C)]
    pub(super) struct State {
        _private: [u8; 0],
    }
    unsafe extern "C" {
        pub(super) fn lanvox_aec_create(speakers: c_int, error: *mut c_int) -> *mut State;
        pub(super) fn lanvox_aec_destroy(state: *mut State);
        pub(super) fn lanvox_aec_process(
            state: *mut State,
            near: *const i16,
            near_len: c_int,
            render: *const i16,
            render_len: c_int,
            output: *mut i16,
            output_len: c_int,
        ) -> c_int;
    }
}

/// Owns exactly one C allocation. No raw pointer escapes this module.
pub(crate) struct EchoBackend {
    #[cfg(feature = "aec-speex")]
    state: NonNull<ffi::State>,
    channels: RenderChannels,
    _worker_only: PhantomData<Rc<()>>,
}
impl EchoBackend {
    pub(crate) fn new(channels: RenderChannels) -> Result<Self, BackendError> {
        #[cfg(not(feature = "aec-speex"))]
        {
            let _ = channels;
            Err(BackendError::FeatureDisabled)
        }
        #[cfg(feature = "aec-speex")]
        {
            let mut error = 0;
            // SAFETY: fixed speakers=1/2, valid exclusive error storage. Shim
            // owns partial-construction rollback and verifies frame/rate ctl.
            let state = unsafe { ffi::lanvox_aec_create(channels.count() as i32, &mut error) };
            let Some(state) = NonNull::new(state) else {
                return Err(if error == 3 {
                    BackendError::Configuration
                } else {
                    BackendError::Initialization
                });
            };
            if error != 0 {
                // SAFETY: a successful nonnull result transfers unique ownership.
                unsafe { ffi::lanvox_aec_destroy(state.as_ptr()) };
                return Err(BackendError::Configuration);
            }
            Ok(Self {
                state,
                channels,
                _worker_only: PhantomData,
            })
        }
    }

    pub(crate) fn process(
        &mut self,
        near: &[i16; FRAME_SAMPLES],
        render: Pcm16Render<'_>,
        output: &mut [i16; FRAME_SAMPLES],
    ) -> Result<(), BackendError> {
        let render = render.samples();
        if render.len() != FRAME_SAMPLES * self.channels.count() {
            return Err(BackendError::ChannelMismatch);
        }
        #[cfg(not(feature = "aec-speex"))]
        {
            let _ = (near, output);
            Err(BackendError::FeatureDisabled)
        }
        #[cfg(feature = "aec-speex")]
        {
            // SAFETY: unique live state; typed arrays prove near/output lengths;
            // checked channel count proves render length. Rust borrows exclude
            // output/input aliasing; C retains none of these pointers.
            let result = unsafe {
                ffi::lanvox_aec_process(
                    self.state.as_ptr(),
                    near.as_ptr(),
                    FRAME_SAMPLES as i32,
                    render.as_ptr(),
                    render.len() as i32,
                    output.as_mut_ptr(),
                    FRAME_SAMPLES as i32,
                )
            };
            if result == 0 {
                Ok(())
            } else {
                Err(BackendError::ProcessingContract)
            }
        }
    }
}
impl Drop for EchoBackend {
    fn drop(&mut self) {
        #[cfg(feature = "aec-speex")]
        // SAFETY: sole owner, no Clone/Send/Sync and no outstanding C borrows.
        unsafe {
            ffi::lanvox_aec_destroy(self.state.as_ptr());
        }
    }
}

/// An adapter history identity, NOT capture/PTT/transport permission. Minted
/// only after creating a fresh C owner; never serde or manufactured from IDs.
#[derive(Clone)]
pub(crate) struct AecEpoch(Arc<()>);
impl std::fmt::Debug for AecEpoch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AecEpoch(<worker history>)")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BypassReason {
    Inactive,
    StaleEpoch,
    MissingReference,
    ChannelMismatch,
    NonFinite,
    BackendFailure,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProcessOutcome {
    Cancelled,
    Bypassed(BypassReason),
}

#[derive(Default)]
pub(crate) struct AecAdapter {
    active: Option<(AecEpoch, EchoBackend)>,
}
impl AecAdapter {
    /// Retires old history before allocating a replacement. Failure stays Off.
    /// Called only after the outer processor has authenticated paired sources.
    pub(crate) fn begin_epoch(
        &mut self,
        channels: RenderChannels,
    ) -> Result<AecEpoch, BackendError> {
        self.invalidate();
        let backend = EchoBackend::new(channels)?;
        let epoch = AecEpoch(Arc::new(()));
        self.active = Some((epoch.clone(), backend));
        Ok(epoch)
    }

    /// Destroy, never speex_echo_state_reset: upstream multichannel reset does
    /// not erase all K-channel history. This deliberately clears CURRENT worker
    /// state: only its synchronous lifecycle owner may call it. A queued event
    /// carrying an old epoch must use bypass_for_epoch, never this method.
    pub(crate) fn invalidate(&mut self) {
        self.active = None;
    }

    /// Current-only helper after this module already matched the original epoch.
    fn bypass_current(
        &mut self,
        near: &[f32; FRAME_SAMPLES],
        output: &mut [f32; FRAME_SAMPLES],
        reason: BypassReason,
    ) -> ProcessOutcome {
        self.invalidate();
        output.copy_from_slice(near);
        ProcessOutcome::Bypassed(reason)
    }

    /// Conditional discontinuity notification. A stale queued gap/retirement
    /// must not clear a successor's current C history.
    pub(crate) fn bypass_for_epoch(
        &mut self,
        epoch: &AecEpoch,
        near: &[f32; FRAME_SAMPLES],
        output: &mut [f32; FRAME_SAMPLES],
        reason: BypassReason,
    ) -> ProcessOutcome {
        output.copy_from_slice(near);
        let Some((current, _)) = &self.active else {
            return ProcessOutcome::Bypassed(BypassReason::Inactive);
        };
        if !Arc::ptr_eq(&current.0, &epoch.0) {
            return ProcessOutcome::Bypassed(BypassReason::StaleEpoch);
        }
        self.bypass_current(near, output, reason)
    }

    /// Fixed sample-paired software blocks only. This does not establish device
    /// delay/alignment or authorize using a native reference. Outer fences must
    /// be checked before AND after this worker call, prior to DSP/encoding.
    pub(crate) fn process_paired(
        &mut self,
        epoch: &AecEpoch,
        near: &[f32; FRAME_SAMPLES],
        render: Option<FloatRender<'_>>,
        output: &mut [f32; FRAME_SAMPLES],
    ) -> ProcessOutcome {
        // Every bypass preserves the original f32 bits, including -0 and NaN.
        output.copy_from_slice(near);
        let Some((current, backend)) = self.active.as_mut() else {
            return ProcessOutcome::Bypassed(BypassReason::Inactive);
        };
        if !Arc::ptr_eq(&current.0, &epoch.0) {
            // An old queued call must not erase a valid successor's history.
            return ProcessOutcome::Bypassed(BypassReason::StaleEpoch);
        }
        let Some(render) = render else {
            return self.bypass_current(near, output, BypassReason::MissingReference);
        };
        if render.channels() != backend.channels {
            return self.bypass_current(near, output, BypassReason::ChannelMismatch);
        }
        if near.iter().chain(render.samples()).any(|x| !x.is_finite()) {
            return self.bypass_current(near, output, BypassReason::NonFinite);
        }
        let near_pcm = near.map(to_pcm16);
        let mut render_pcm = [0i16; FRAME_SAMPLES * 2];
        for (out, &sample) in render_pcm.iter_mut().zip(render.samples()) {
            *out = to_pcm16(sample);
        }
        let pcm_render = match render {
            FloatRender::Mono(_) => Pcm16Render::Mono(
                render_pcm[..FRAME_SAMPLES]
                    .try_into()
                    .expect("fixed mono buffer"),
            ),
            FloatRender::Stereo(_) => Pcm16Render::Stereo(&render_pcm),
        };
        let mut cleaned = [0i16; FRAME_SAMPLES];
        if backend
            .process(&near_pcm, pcm_render, &mut cleaned)
            .is_err()
        {
            return self.bypass_current(near, output, BypassReason::BackendFailure);
        }
        for (out, sample) in output.iter_mut().zip(cleaned) {
            *out = f32::from(sample) / 32768.0;
        }
        ProcessOutcome::Cancelled
    }
}

fn to_pcm16(sample: f32) -> i16 {
    // Called only after finite checking. Symmetric scale, saturating endpoints,
    // round ties away from zero; +1=>32767, -1=>-32768, no unchecked conversion.
    (sample.clamp(-1.0, 1.0) * 32768.0)
        .round()
        .clamp(-32768.0, 32767.0) as i16
}

#[cfg(test)]
#[path = "backend_tests.rs"]
mod tests;
