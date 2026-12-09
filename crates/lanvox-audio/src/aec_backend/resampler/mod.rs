//! Private worker-owned SpeexDSP resampler. No clock alignment or media grant.
use std::marker::PhantomData;
#[cfg(feature = "aec-speex")]
use std::ptr::NonNull;
use std::rc::Rc;

pub(crate) const MAX_INPUT_FRAMES: usize = 960;
pub(crate) const MAX_OUTPUT_FRAMES: usize = 1_920;
#[cfg(feature = "aec-speex")]
const MAX_CHANNELS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResampleProgress {
    pub input_frames: usize,
    pub output_frames: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResampleLatency {
    /// Delay in frames at the configured native input rate.
    pub input_frames: u32,
    /// Delay in frames at 48 kHz, returned by Speex (includes its rounding).
    pub output_frames: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResampleError {
    #[cfg(not(feature = "aec-speex"))]
    BackendUnavailable,
    UnsupportedInputRate,
    UnsupportedChannels,
    InputLength,
    OutputLength,
    InputTooLarge,
    OutputTooLarge,
    NonFiniteInput,
    #[cfg(feature = "aec-speex")]
    Initialization,
    #[cfg(feature = "aec-speex")]
    Configuration,
    #[cfg(feature = "aec-speex")]
    Invalidated,
    #[cfg(feature = "aec-speex")]
    Processing(i32),
    #[cfg(feature = "aec-speex")]
    ProgressContract,
    #[cfg(feature = "aec-speex")]
    NonFiniteOutput,
}

#[cfg(feature = "aec-speex")]
mod ffi {
    use std::ffi::c_int;
    #[repr(C)]
    pub(super) struct State {
        _private: [u8; 0],
    }
    unsafe extern "C" {
        pub(super) fn lanvox_resampler_create(
            input_rate: u32,
            channels: u32,
            error: *mut c_int,
        ) -> *mut State;
        pub(super) fn lanvox_resampler_destroy(state: *mut State);
        pub(super) fn lanvox_resampler_process(
            state: *mut State,
            input: *const f32,
            input_samples: c_int,
            output: *mut f32,
            output_samples: c_int,
            input_frames: *mut u32,
            output_frames: *mut u32,
        ) -> c_int;
        pub(super) fn lanvox_resampler_latency(
            state: *const State,
            input_frames: *mut u32,
            output_frames: *mut u32,
        ) -> c_int;
    }
}

/// Construct/use/drop on one worker. No Clone, Send, Sync, reset or skip-zeros.
/// Drop/recreate on every discontinuity, epoch or native-format change.
pub(crate) struct NativeRenderResampler {
    #[cfg(feature = "aec-speex")]
    state: Option<NonNull<ffi::State>>,
    channels: usize,
    latency: ResampleLatency,
    // Fixed construction-time storage; process does not allocate Rust buffers.
    #[cfg(feature = "aec-speex")]
    scratch: [f32; MAX_OUTPUT_FRAMES * MAX_CHANNELS],
    _worker_only: PhantomData<Rc<()>>,
}
impl NativeRenderResampler {
    pub(crate) fn new(input_rate: u32, channels: u32) -> Result<Self, ResampleError> {
        if !matches!(input_rate, 44_100 | 48_000) {
            return Err(ResampleError::UnsupportedInputRate);
        }
        if !matches!(channels, 1 | 2) {
            return Err(ResampleError::UnsupportedChannels);
        }
        #[cfg(not(feature = "aec-speex"))]
        {
            Err(ResampleError::BackendUnavailable)
        }
        #[cfg(feature = "aec-speex")]
        {
            let mut error = 0;
            // SAFETY: fixed validated parameters and writable scalar result.
            let raw = unsafe { ffi::lanvox_resampler_create(input_rate, channels, &mut error) };
            let Some(state) = NonNull::new(raw) else {
                return Err(if error == -3 {
                    ResampleError::Configuration
                } else {
                    ResampleError::Initialization
                });
            };
            let mut latency = ResampleLatency {
                input_frames: 0,
                output_frames: 0,
            };
            // SAFETY: constructor returned unique live state; scalar output pointers.
            let latency_result = unsafe {
                ffi::lanvox_resampler_latency(
                    state.as_ptr(),
                    &mut latency.input_frames,
                    &mut latency.output_frames,
                )
            };
            if error != 0 || latency_result != 0 {
                // SAFETY: no other owner, exactly one destroy on this failure path.
                unsafe { ffi::lanvox_resampler_destroy(state.as_ptr()) };
                return Err(ResampleError::Configuration);
            }
            Ok(Self {
                state: Some(state),
                channels: channels as usize,
                latency,
                scratch: [0.0; MAX_OUTPUT_FRAMES * MAX_CHANNELS],
                _worker_only: PhantomData,
            })
        }
    }

    pub(crate) fn latency(&self) -> ResampleLatency {
        self.latency
    }

    /// Uses actual C progress; caller must retain the unconsumed input suffix.
    /// Successful output modifies ONLY the produced prefix. No implicit flush.
    /// Validation errors leave state/output intact. A C/contract error destroys
    /// state permanently and leaves caller output intact; drop/recreate to retry.
    pub(crate) fn process(
        &mut self,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<ResampleProgress, ResampleError> {
        if !input.len().is_multiple_of(self.channels) {
            return Err(ResampleError::InputLength);
        }
        if !output.len().is_multiple_of(self.channels) {
            return Err(ResampleError::OutputLength);
        }
        let input_frames = input.len() / self.channels;
        let output_frames = output.len() / self.channels;
        if input_frames > MAX_INPUT_FRAMES {
            return Err(ResampleError::InputTooLarge);
        }
        if output_frames > MAX_OUTPUT_FRAMES {
            return Err(ResampleError::OutputTooLarge);
        }
        if !input.iter().all(|sample| sample.is_finite()) {
            return Err(ResampleError::NonFiniteInput);
        }
        #[cfg(not(feature = "aec-speex"))]
        {
            Err(ResampleError::BackendUnavailable)
        }
        #[cfg(feature = "aec-speex")]
        {
            let state = self.state.ok_or(ResampleError::Invalidated)?;
            if input_frames == 0 || output_frames == 0 {
                return Ok(ResampleProgress {
                    input_frames: 0,
                    output_frames: 0,
                });
            }
            let mut consumed = 0;
            let mut produced = 0;
            // SAFETY: unique live owner, disjoint input/private scratch, checked
            // lengths <= 1920/3840 samples, writable bounded scalar progress.
            let result = unsafe {
                ffi::lanvox_resampler_process(
                    state.as_ptr(),
                    input.as_ptr(),
                    input.len() as i32,
                    self.scratch.as_mut_ptr(),
                    output.len() as i32,
                    &mut consumed,
                    &mut produced,
                )
            };
            let progress = ResampleProgress {
                input_frames: consumed as usize,
                output_frames: produced as usize,
            };
            let failure = if result != 0 {
                Some(ResampleError::Processing(result))
            } else if progress.input_frames > input_frames || progress.output_frames > output_frames
            {
                Some(ResampleError::ProgressContract)
            } else if !self.scratch[..progress.output_frames * self.channels]
                .iter()
                .all(|sample| sample.is_finite())
            {
                Some(ResampleError::NonFiniteOutput)
            } else {
                None
            };
            if let Some(error) = failure {
                self.destroy();
                return Err(error);
            }
            let samples = progress.output_frames * self.channels;
            output[..samples].copy_from_slice(&self.scratch[..samples]);
            Ok(progress)
        }
    }

    #[cfg(feature = "aec-speex")]
    fn destroy(&mut self) {
        if let Some(state) = self.state.take() {
            // SAFETY: take removes the only owning pointer before destruction.
            unsafe { ffi::lanvox_resampler_destroy(state.as_ptr()) };
        }
    }
}
impl Drop for NativeRenderResampler {
    fn drop(&mut self) {
        #[cfg(feature = "aec-speex")]
        self.destroy();
    }
}

#[cfg(test)]
#[path = "resampler_tests.rs"]
mod tests;
