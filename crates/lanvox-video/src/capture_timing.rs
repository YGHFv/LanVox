//! Local capture observations. QPC values compare only on the same host; none
//! of these values is a media timestamp, a permission, or display feedback.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureTimeOrigin {
    WgcCompositor,
    DxgiDesktopUpdate,
    GdiAcquisition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureTimeQuality {
    Native,
    ReusedImage,
    AcquisitionOnly,
    Unavailable,
    Regressed,
}

/// Kept with the original capture sample, never serialized onto the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureTiming {
    pub origin: CaptureTimeOrigin,
    pub quality: CaptureTimeQuality,
    pub source_qpc_100ns: Option<u64>,
    pub acquired_qpc_100ns: Option<u64>,
    pub ready_qpc_100ns: Option<u64>,
}

impl CaptureTiming {
    /// CPU readback/copy interval, not GPU rendering or network latency.
    pub fn readback_duration(&self) -> Option<std::time::Duration> {
        if matches!(
            self.quality,
            CaptureTimeQuality::Unavailable | CaptureTimeQuality::Regressed
        ) {
            return None;
        }
        duration_100ns(self.acquired_qpc_100ns?, self.ready_qpc_100ns?)
    }

    /// Age of the native source image when acquired. A reused image's age is
    /// explicitly not a new-frame queue measurement. GDI has no source clock.
    pub fn source_age(&self) -> Option<std::time::Duration> {
        if !matches!(
            self.quality,
            CaptureTimeQuality::Native | CaptureTimeQuality::ReusedImage
        ) {
            return None;
        }
        duration_100ns(self.source_qpc_100ns?, self.acquired_qpc_100ns?)
    }
}

fn duration_100ns(start: u64, end: u64) -> Option<std::time::Duration> {
    let ticks = end.checked_sub(start)?;
    Some(std::time::Duration::new(
        ticks / 10_000_000,
        ((ticks % 10_000_000) * 100) as u32,
    ))
}

/// Explicitly reset on capture epoch/output/region replacement. A regression
/// remains visible in the sample; it is never hidden by monotonic clamping.
#[derive(Debug, Default)]
#[cfg(any(windows, test))]
pub(crate) struct CaptureTimingTracker {
    previous_source: Option<u64>,
    previous_acquired: Option<u64>,
    previous_origin: Option<CaptureTimeOrigin>,
}

#[cfg(any(windows, test))]
impl CaptureTimingTracker {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn observe(
        &mut self,
        origin: CaptureTimeOrigin,
        source: Option<u64>,
        acquired: Option<u64>,
        ready: Option<u64>,
    ) -> CaptureTiming {
        if self.previous_origin != Some(origin) {
            self.reset();
        }
        let regressed = source
            .zip(self.previous_source)
            .is_some_and(|(now, old)| now < old)
            || acquired
                .zip(self.previous_acquired)
                .is_some_and(|(now, old)| now < old)
            || source
                .zip(acquired)
                .is_some_and(|(source, acquired)| source > acquired)
            || acquired
                .zip(ready)
                .is_some_and(|(acquired, ready)| acquired > ready);
        let quality = if regressed {
            CaptureTimeQuality::Regressed
        } else if acquired.is_none() || ready.is_none() {
            CaptureTimeQuality::Unavailable
        } else if origin == CaptureTimeOrigin::GdiAcquisition {
            CaptureTimeQuality::AcquisitionOnly
        } else if source.is_some() {
            CaptureTimeQuality::Native
        } else {
            CaptureTimeQuality::Unavailable
        };
        // A missing observation is a gap, not a new epoch. Keep the last known
        // anchors so a later regression cannot hide behind a failed QPC read.
        if source.is_some() {
            self.previous_source = source;
        }
        if acquired.is_some() {
            self.previous_acquired = acquired;
        }
        self.previous_origin = Some(origin);
        CaptureTiming {
            origin,
            quality,
            source_qpc_100ns: source,
            acquired_qpc_100ns: acquired,
            ready_qpc_100ns: ready,
        }
    }
}

#[cfg(any(windows, test))]
pub(crate) fn raw_qpc_to_100ns(raw: i64, frequency: i64) -> Option<u64> {
    if raw < 0 || frequency <= 0 {
        return None;
    }
    u64::try_from((raw as u128) * 10_000_000 / (frequency as u128)).ok()
}

#[cfg(windows)]
pub(crate) fn qpc_frequency() -> Option<i64> {
    use std::sync::OnceLock;
    static FREQUENCY: OnceLock<Option<i64>> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut frequency = 0;
        // SAFETY: a valid writable i64 is provided to the native counter API.
        unsafe { windows::Win32::System::Performance::QueryPerformanceFrequency(&mut frequency) }
            .ok()?;
        (frequency > 0).then_some(frequency)
    })
}

#[cfg(windows)]
pub(crate) fn qpc_now_100ns() -> Option<u64> {
    let frequency = qpc_frequency()?;
    let mut counter = 0;
    // SAFETY: a valid writable i64 is provided to the native counter API.
    unsafe { windows::Win32::System::Performance::QueryPerformanceCounter(&mut counter) }.ok()?;
    raw_qpc_to_100ns(counter, frequency)
}

#[cfg(test)]
#[path = "capture_timing_tests.rs"]
mod tests;
