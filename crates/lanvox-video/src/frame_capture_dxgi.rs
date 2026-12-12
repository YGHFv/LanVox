//! Desktop duplication for monitors and contained visible windows; GDI fallback.
//! Immediate contexts are exclusively owned and only accessed through &mut self.
use std::time::{Duration, Instant};
use windows::{
    core::Interface,
    Win32::{
        Foundation::{HMODULE, HWND, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindow},
    },
};

use super::{fit_dimensions, rgba_len, CapturedFrame, FrameCapturer};
use crate::capture_timing::{
    qpc_frequency, qpc_now_100ns, raw_qpc_to_100ns, CaptureTimeOrigin, CaptureTimeQuality,
    CaptureTiming, CaptureTimingTracker,
};
use crate::{CapturePoll, CaptureSample};
use crate::{CaptureSource, VideoError};

pub struct WindowsFrameCapturer {
    source: CaptureSource,
    fallback: super::windows::WindowsFrameCapturer,
    desktop: Option<Desktop>,
    retry_at: Instant,
    started: Instant,
    max_width: u32,
    max_height: u32,
}

impl WindowsFrameCapturer {
    /// The backend used by the most recent successful capture.
    pub fn backend_name(&self) -> &'static str {
        if self.desktop.is_some() {
            "DXGI"
        } else {
            "GDI"
        }
    }
    pub fn new(source: CaptureSource, max_width: u32, max_height: u32) -> Result<Self, VideoError> {
        let fallback =
            super::windows::WindowsFrameCapturer::new(source.clone(), max_width, max_height)?;
        Ok(Self {
            source,
            fallback,
            desktop: None,
            retry_at: Instant::now(),
            started: Instant::now(),
            max_width,
            max_height,
        })
    }
    fn capture_sample(&mut self) -> Result<CaptureSample, VideoError> {
        if self.desktop.is_none() && Instant::now() >= self.retry_at {
            self.retry_at = Instant::now() + Duration::from_secs(5);
            match Desktop::for_source(&self.source) {
                Ok(desktop) => self.desktop = Some(desktop),
                Err(error) => {
                    tracing::debug!(%error, "Desktop duplication unavailable; using GDI")
                }
            }
        }
        let timestamp = self.started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
        if let Some(desktop) = &mut self.desktop {
            match desktop.capture(&self.source, self.max_width, self.max_height, timestamp) {
                Ok(frame) => return Ok(frame),
                Err(error) => {
                    tracing::debug!(%error, "Desktop duplication lost; using GDI and retrying");
                    self.desktop = None;
                    self.retry_at = Instant::now() + Duration::from_secs(5);
                }
            }
        }
        let mut sample = self.fallback.capture_sample()?;
        sample.frame.timestamp_us = timestamp;
        Ok(sample)
    }
}

impl FrameCapturer for WindowsFrameCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        self.capture_sample().map(|sample| sample.frame)
    }

    fn poll_capture(&mut self) -> Result<CapturePoll, VideoError> {
        self.capture_sample().map(CapturePoll::Ready)
    }
}

struct Desktop {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    size: (u32, u32),
    previous: Option<CapturedFrame>,
    previous_region: Option<Region>,
    previous_timing: Option<CaptureTiming>,
    timing: CaptureTimingTracker,
    qpc_frequency: Option<i64>,
    bounds: RECT,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Region {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

fn reused_timing(
    tracker: &mut CaptureTimingTracker,
    previous: Option<CaptureTiming>,
    acquired_qpc_100ns: Option<u64>,
    ready_qpc_100ns: Option<u64>,
) -> CaptureTiming {
    // Never rehabilitate a rejected source clock merely by cloning its image.
    // A fresh nonzero LastPresentTime must establish native quality again.
    let source = previous
        .filter(|timing| {
            timing.origin == CaptureTimeOrigin::DxgiDesktopUpdate
                && matches!(
                    timing.quality,
                    CaptureTimeQuality::Native | CaptureTimeQuality::ReusedImage
                )
        })
        .and_then(|timing| timing.source_qpc_100ns);
    let mut timing = tracker.observe(
        CaptureTimeOrigin::DxgiDesktopUpdate,
        source,
        acquired_qpc_100ns,
        ready_qpc_100ns,
    );
    if timing.quality == CaptureTimeQuality::Native {
        timing.quality = CaptureTimeQuality::ReusedImage;
    }
    timing
}

fn window_bounds(hwnd: u64) -> Result<RECT, VideoError> {
    let hwnd = HWND(hwnd as isize);
    let mut bounds = RECT::default();
    // SAFETY: user32 validates the borrowed HWND; bounds is writable storage.
    unsafe {
        if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return Err(failed("window is unavailable"));
        }
        GetWindowRect(hwnd, &mut bounds).map_err(failed)?;
    }
    Ok(bounds)
}

fn contained_region(bounds: RECT, window: RECT) -> Option<Region> {
    if window.left < bounds.left
        || window.top < bounds.top
        || window.right > bounds.right
        || window.bottom > bounds.bottom
        || window.right <= window.left
        || window.bottom <= window.top
    {
        return None;
    }
    Some(Region {
        x: u32::try_from(i64::from(window.left) - i64::from(bounds.left)).ok()?,
        y: u32::try_from(i64::from(window.top) - i64::from(bounds.top)).ok()?,
        width: u32::try_from(i64::from(window.right) - i64::from(window.left)).ok()?,
        height: u32::try_from(i64::from(window.bottom) - i64::from(window.top)).ok()?,
    })
}

fn failed(error: impl std::fmt::Display) -> VideoError {
    VideoError::CaptureFailed(format!("DXGI: {error}"))
}

impl Desktop {
    fn for_source(source: &CaptureSource) -> Result<Self, VideoError> {
        match source {
            CaptureSource::AndroidProjection { .. } | CaptureSource::LinuxPortal { .. } => {
                Err(VideoError::UnsupportedPlatform)
            }
            CaptureSource::Monitor {
                adapter_index,
                output_index,
            } => Self::new(*adapter_index, *output_index),
            CaptureSource::Window { hwnd, .. } => {
                let window = window_bounds(*hwnd)?;
                for monitor in crate::list_capture_sources() {
                    if let CaptureSource::Monitor {
                        adapter_index,
                        output_index,
                    } = monitor.source
                    {
                        if let Some((x, y, w, h)) =
                            crate::capture::monitor_capture_bounds(adapter_index, output_index)
                        {
                            let bounds = RECT {
                                left: x,
                                top: y,
                                right: x.saturating_add(w as i32),
                                bottom: y.saturating_add(h as i32),
                            };
                            if contained_region(bounds, window).is_some() {
                                return Self::new(adapter_index, output_index);
                            }
                        }
                    }
                }
                Err(failed(
                    "window spans outputs or is outside the visible desktop",
                ))
            }
        }
    }
    fn new(adapter_index: u32, output_index: u32) -> Result<Self, VideoError> {
        // SAFETY: COM methods receive owned live interfaces and initialized out storage.
        // The device and its immediate context are never used concurrently.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(failed)?;
            let adapter = factory.EnumAdapters1(adapter_index).map_err(failed)?;
            let output = adapter.EnumOutputs(output_index).map_err(failed)?;
            let mut desc = DXGI_OUTPUT_DESC::default();
            output.GetDesc(&mut desc).map_err(failed)?;
            if !desc.AttachedToDesktop.as_bool() || desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
                return Err(failed("detached or rotated output"));
            }
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(failed)?;
            let device = device.ok_or_else(|| failed("missing device"))?;
            let context = context.ok_or_else(|| failed("missing context"))?;
            let duplication = output
                .cast::<IDXGIOutput1>()
                .map_err(failed)?
                .DuplicateOutput(&device)
                .map_err(failed)?;
            Ok(Self {
                device,
                context,
                duplication,
                staging: None,
                size: (0, 0),
                previous: None,
                previous_region: None,
                previous_timing: None,
                timing: CaptureTimingTracker::default(),
                qpc_frequency: qpc_frequency(),
                bounds: desc.DesktopCoordinates,
            })
        }
    }

    fn capture(
        &mut self,
        source: &CaptureSource,
        max_width: u32,
        max_height: u32,
        timestamp: u64,
    ) -> Result<CaptureSample, VideoError> {
        let region = match source {
            CaptureSource::AndroidProjection { .. } | CaptureSource::LinuxPortal { .. } => {
                return Err(VideoError::UnsupportedPlatform)
            }
            CaptureSource::Window { hwnd, .. } => {
                contained_region(self.bounds, window_bounds(*hwnd)?)
                    .ok_or_else(|| failed("window moved outside duplicated output"))?
            }
            CaptureSource::Monitor { .. } => contained_region(self.bounds, self.bounds)
                .ok_or_else(|| failed("invalid output bounds"))?,
        };
        if self
            .previous_region
            .is_some_and(|previous| previous != region)
        {
            self.timing.reset();
            self.previous_timing = None;
        }
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: out parameters are initialized; a successful acquisition is
        // paired with ReleaseFrame by the guard even on an early error.
        let timeout = if self.previous.is_none() { 100 } else { 0 };
        let acquired = unsafe {
            self.duplication
                .AcquireNextFrame(timeout, &mut info, &mut resource)
        };
        let acquired_qpc_100ns = qpc_now_100ns();
        if let Err(error) = acquired {
            if error.code() == DXGI_ERROR_WAIT_TIMEOUT {
                if let Some(previous) = self
                    .previous
                    .as_ref()
                    .filter(|_| self.previous_region == Some(region))
                {
                    let mut frame = previous.clone();
                    frame.timestamp_us = timestamp;
                    let timing = reused_timing(
                        &mut self.timing,
                        self.previous_timing,
                        acquired_qpc_100ns,
                        qpc_now_100ns(),
                    );
                    self.previous_timing = Some(timing);
                    return Ok(CaptureSample {
                        frame,
                        stamp: None,
                        timing: Some(timing),
                    });
                }
            }
            return Err(failed(error));
        }
        let _frame = AcquiredFrame(&self.duplication);
        let texture: ID3D11Texture2D = resource
            .ok_or_else(|| failed("missing texture"))?
            .cast()
            .map_err(failed)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: texture is live and desc is writable storage.
        unsafe { texture.GetDesc(&mut desc) };
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM || desc.SampleDesc.Count != 1 {
            return Err(failed("unsupported desktop pixel format"));
        }
        // Bound GPU staging as well as the final CPU frame.
        rgba_len(desc.Width, desc.Height)?;
        if self.size != (desc.Width, desc.Height) {
            self.timing.reset();
            self.previous_timing = None;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging = None;
            // SAFETY: validated dimensions, no initial data, owned out parameter.
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging)) }
                .map_err(failed)?;
            self.staging = staging;
            self.size = (desc.Width, desc.Height);
        }
        let staging = self
            .staging
            .as_ref()
            .ok_or_else(|| failed("missing staging texture"))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: equal-size, equal-format resources on the same device. Mapping
        // synchronizes the GPU copy; Unmap is paired by the guard below.
        unsafe {
            self.context.CopyResource(staging, &texture);
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(failed)?;
        }
        let _mapped = MappedTexture(&self.context, staging);
        let length = (mapped.RowPitch as usize)
            .checked_mul(desc.Height as usize)
            .ok_or_else(|| failed("row pitch overflow"))?;
        if mapped.pData.is_null() || mapped.RowPitch < desc.Width * 4 || length > 128 * 1024 * 1024
        {
            return Err(failed("invalid mapped desktop layout"));
        }
        // SAFETY: a successful Map exposes RowPitch * Height readable bytes
        // until Unmap. The layout and maximum extent have been checked above.
        let pixels = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), length) };
        let (width, height) = fit_dimensions(region.width, region.height, max_width, max_height)?;
        let rgba = fit_bgra(
            pixels,
            mapped.RowPitch as usize,
            (desc.Width, desc.Height),
            region,
            (width, height),
        )?;
        let frame = CapturedFrame::new(width, height, timestamp, rgba)?;
        let ready_qpc_100ns = qpc_now_100ns();
        let timing = if info.LastPresentTime == 0 {
            // A pointer-only update has no new desktop image timestamp. Only
            // inherit source time for the exact image region we retained.
            reused_timing(
                &mut self.timing,
                self.previous_timing
                    .filter(|_| self.previous.is_some() && self.previous_region == Some(region)),
                acquired_qpc_100ns,
                ready_qpc_100ns,
            )
        } else {
            self.timing.observe(
                CaptureTimeOrigin::DxgiDesktopUpdate,
                self.qpc_frequency
                    .and_then(|frequency| raw_qpc_to_100ns(info.LastPresentTime, frequency)),
                acquired_qpc_100ns,
                ready_qpc_100ns,
            )
        };
        self.previous = Some(frame.clone());
        self.previous_region = Some(region);
        self.previous_timing = Some(timing);
        Ok(CaptureSample {
            frame,
            stamp: None,
            timing: Some(timing),
        })
    }
}

struct AcquiredFrame<'a>(&'a IDXGIOutputDuplication);
impl Drop for AcquiredFrame<'_> {
    fn drop(&mut self) {
        // SAFETY: this guard is created only after a successful AcquireNextFrame.
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}
struct MappedTexture<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
impl Drop for MappedTexture<'_> {
    fn drop(&mut self) {
        // SAFETY: the guard owns the only outstanding map of this subresource.
        unsafe { self.0.Unmap(self.1, 0) };
    }
}

fn fit_bgra(
    pixels: &[u8],
    pitch: usize,
    source: (u32, u32),
    region: Region,
    target: (u32, u32),
) -> Result<Vec<u8>, VideoError> {
    let (source_width, source_height) = source;
    let (width, height) = target;
    let len = rgba_len(width, height)?;
    if source_width == 0
        || source_height == 0
        || pitch < source_width as usize * 4
        || pitch
            .checked_mul(source_height as usize)
            .is_none_or(|len| len > pixels.len())
        || region.width == 0
        || region.height == 0
        || u64::from(region.x) + u64::from(region.width) > u64::from(source_width)
        || u64::from(region.y) + u64::from(region.height) > u64::from(source_height)
    {
        return Err(failed("invalid source layout"));
    }
    let mut rgba = vec![0; len];
    let columns: Vec<usize> = (0..width)
        .map(|x| {
            (region.x as usize
                + (u64::from(x) * u64::from(region.width) / u64::from(width)) as usize)
                * 4
        })
        .collect();
    for y in 0..height {
        let row = (region.y as usize
            + (u64::from(y) * u64::from(region.height) / u64::from(height)) as usize)
            * pitch;
        for (x, column) in columns.iter().enumerate() {
            let source = row + column;
            let target = (y as usize * width as usize + x) * 4;
            rgba[target..target + 4].copy_from_slice(&[
                pixels[source + 2],
                pixels[source + 1],
                pixels[source],
                255,
            ]);
        }
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reused_desktop_image_preserves_source_and_observes_new_acquisition() {
        let mut tracker = CaptureTimingTracker::default();
        let original = tracker.observe(
            CaptureTimeOrigin::DxgiDesktopUpdate,
            Some(100),
            Some(110),
            Some(120),
        );
        let repeated = reused_timing(&mut tracker, Some(original), Some(210), Some(220));
        assert_eq!(repeated.quality, CaptureTimeQuality::ReusedImage);
        assert_eq!(repeated.source_qpc_100ns, Some(100));
        assert_eq!(repeated.acquired_qpc_100ns, Some(210));
        assert_eq!(repeated.ready_qpc_100ns, Some(220));
        let regressed = reused_timing(&mut tracker, Some(repeated), Some(200), Some(230));
        assert_eq!(regressed.quality, CaptureTimeQuality::Regressed);
        assert_eq!(regressed.acquired_qpc_100ns, Some(200));
        let rejected_source = reused_timing(&mut tracker, Some(regressed), Some(240), Some(250));
        assert_eq!(rejected_source.quality, CaptureTimeQuality::Unavailable);
        assert_eq!(rejected_source.source_qpc_100ns, None);
        tracker.reset();
        let replaced_region = reused_timing(&mut tracker, None, Some(240), Some(250));
        assert_eq!(replaced_region.quality, CaptureTimeQuality::Unavailable);
        assert_eq!(replaced_region.source_qpc_100ns, None);
        let failed_clock = reused_timing(&mut tracker, Some(original), None, Some(260));
        assert_eq!(failed_clock.quality, CaptureTimeQuality::Unavailable);
        assert_eq!(failed_clock.source_qpc_100ns, Some(100));
        let missing_clock = reused_timing(&mut tracker, Some(failed_clock), Some(270), Some(280));
        assert_eq!(missing_clock.quality, CaptureTimeQuality::Unavailable);
        assert_eq!(missing_clock.source_qpc_100ns, None);
        let wrong_backend = crate::capture_timing::CaptureTiming {
            origin: CaptureTimeOrigin::WgcCompositor,
            ..original
        };
        let mismatched = reused_timing(&mut tracker, Some(wrong_backend), Some(290), Some(300));
        assert_eq!(mismatched.quality, CaptureTimeQuality::Unavailable);
        assert_eq!(mismatched.source_qpc_100ns, None);
        let fresh = tracker.observe(
            CaptureTimeOrigin::DxgiDesktopUpdate,
            Some(310),
            Some(320),
            Some(330),
        );
        assert_eq!(fresh.quality, CaptureTimeQuality::Native);
        assert_eq!(
            reused_timing(&mut tracker, Some(fresh), Some(340), Some(350)).quality,
            CaptureTimeQuality::ReusedImage
        );
    }
    #[test]
    fn window_regions_handle_negative_origins_and_reject_cross_output_bounds() {
        let output = RECT {
            left: -1920,
            top: -100,
            right: 0,
            bottom: 980,
        };
        let window = RECT {
            left: -1800,
            top: 0,
            right: -800,
            bottom: 600,
        };
        let region = contained_region(output, window).unwrap();
        assert_eq!(
            (region.x, region.y, region.width, region.height),
            (120, 100, 1000, 600)
        );
        assert!(contained_region(output, RECT { right: 1, ..window }).is_none());
        assert!(contained_region(
            output,
            RECT {
                bottom: window.top,
                ..window
            }
        )
        .is_none());
    }
    #[test]
    fn padded_bgra_rows_fit_without_reading_padding() {
        let pixels = [
            1, 2, 3, 0, 4, 5, 6, 0, 99, 99, 99, 99, 7, 8, 9, 0, 10, 11, 12, 0, 99, 99, 99, 99,
        ];
        let whole = Region {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        };
        assert_eq!(
            fit_bgra(&pixels, 12, (2, 2), whole, (1, 2)).unwrap(),
            [3, 2, 1, 255, 9, 8, 7, 255]
        );
        assert!(fit_bgra(&pixels[..23], 12, (2, 2), whole, (1, 2)).is_err());
        assert!(fit_bgra(&pixels, 7, (2, 2), whole, (1, 2)).is_err());
        assert!(fit_bgra(&pixels, 12, (0, 2), whole, (1, 2)).is_err());
        let crop = Region {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        };
        assert_eq!(
            fit_bgra(&pixels, 12, (2, 2), crop, (1, 1)).unwrap(),
            [12, 11, 10, 255]
        );
        assert!(fit_bgra(&pixels, 12, (2, 2), Region { x: 2, ..crop }, (1, 1)).is_err());
    }
}
