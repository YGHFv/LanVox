//! Tightly packed RGBA capture and allocation-bounded, nearest-neighbor resizing.

#[cfg(not(windows))]
use crate::CaptureSource;
use crate::VideoError;

/// A frame is limited to 4K's pixel count (also permits wide desktop layouts).
pub const MAX_FRAME_PIXELS: u64 = 3840 * 2160;
pub const MAX_FRAME_DIMENSION: u32 = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    /// Microseconds on the capturer's monotonic timeline, not wall-clock time.
    pub timestamp_us: u64,
    /// Top-down, tightly packed RGBA8888; no row padding or premultiplication.
    pub rgba: Vec<u8>,
}

impl CapturedFrame {
    pub fn new(
        width: u32,
        height: u32,
        timestamp_us: u64,
        rgba: Vec<u8>,
    ) -> Result<Self, VideoError> {
        let frame = Self {
            width,
            height,
            timestamp_us,
            rgba,
        };
        frame.validate()?;
        Ok(frame)
    }

    /// Validate even frames built using public fields before indexing their data.
    pub fn validate(&self) -> Result<(), VideoError> {
        if self.rgba.len() != rgba_len(self.width, self.height)? {
            return Err(VideoError::InvalidFrame(
                "RGBA length does not match dimensions",
            ));
        }
        Ok(())
    }
}

pub trait FrameCapturer: Send {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError>;

    fn poll_capture(&mut self) -> Result<crate::CapturePoll, VideoError> {
        self.capture_frame().map(|frame| {
            crate::CapturePoll::Ready(crate::CaptureSample {
                frame,
                stamp: None,
                timing: None,
            })
        })
    }
}

pub(crate) fn rgba_len(width: u32, height: u32) -> Result<usize, VideoError> {
    if width == 0 || height == 0 {
        return Err(VideoError::InvalidFrame("dimensions must be nonzero"));
    }
    if width > MAX_FRAME_DIMENSION
        || height > MAX_FRAME_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_FRAME_PIXELS
    {
        return Err(VideoError::InvalidFrame(
            "dimensions exceed the frame allocation limit",
        ));
    }
    usize::try_from(u64::from(width) * u64::from(height) * 4)
        .map_err(|_| VideoError::InvalidFrame("RGBA allocation size overflow"))
}

/// Source dimensions may exceed the allocation ceiling: only the fitted result
/// is allocated, which matters for large native desktops captured through GDI.
pub(crate) fn fit_dimensions(
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
) -> Result<(u32, u32), VideoError> {
    rgba_len(max_width, max_height)?;
    if width == 0 || height == 0 {
        return Err(VideoError::InvalidFrame(
            "source dimensions must be nonzero",
        ));
    }
    let mut fitted_width = width.min(max_width);
    let mut fitted_height =
        (u64::from(height) * u64::from(fitted_width) / u64::from(width)).max(1) as u32;
    if fitted_height > max_height {
        fitted_height = max_height;
        fitted_width =
            (u64::from(width) * u64::from(fitted_height) / u64::from(height)).max(1) as u32;
    }
    rgba_len(fitted_width, fitted_height)?;
    Ok((fitted_width, fitted_height))
}

/// Fits inside the target rectangle, preserves aspect ratio to integer-pixel
/// precision, never upscales, and preserves the original timestamp and alpha.
pub fn resize_rgba_to_fit(
    frame: &CapturedFrame,
    max_width: u32,
    max_height: u32,
) -> Result<CapturedFrame, VideoError> {
    frame.validate()?;
    let (width, height) = fit_dimensions(frame.width, frame.height, max_width, max_height)?;
    if (width, height) == (frame.width, frame.height) {
        return Ok(frame.clone());
    }
    let mut rgba = vec![0; rgba_len(width, height)?];
    let source_width = frame.width as usize;
    for y in 0..height {
        let source_y = (u64::from(y) * u64::from(frame.height) / u64::from(height)) as usize;
        for x in 0..width {
            let source_x = (u64::from(x) * u64::from(frame.width) / u64::from(width)) as usize;
            let source = (source_y * source_width + source_x) * 4;
            let target = (y as usize * width as usize + x as usize) * 4;
            rgba[target..target + 4].copy_from_slice(&frame.rgba[source..source + 4]);
        }
    }
    CapturedFrame::new(width, height, frame.timestamp_us, rgba)
}

/// Hardware-free, deterministic screen-like tiles, with one moving highlight.
/// Consecutive frames change only a small region instead of simulating noise.
#[derive(Debug)]
pub struct SyntheticCapturer {
    width: u32,
    height: u32,
    fps: u8,
    frame_index: u64,
}

impl SyntheticCapturer {
    pub fn new(width: u32, height: u32) -> Result<Self, VideoError> {
        Self::with_fps(width, height, 30)
    }

    pub fn with_fps(width: u32, height: u32, fps: u8) -> Result<Self, VideoError> {
        rgba_len(width, height)?;
        if fps == 0 {
            return Err(VideoError::InvalidConfig("synthetic FPS must be nonzero"));
        }
        Ok(Self {
            width,
            height,
            fps,
            frame_index: 0,
        })
    }
}

impl FrameCapturer for SyntheticCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        let tiles_across = self.width.div_ceil(16);
        let tile_count = u64::from(tiles_across) * u64::from(self.height.div_ceil(16));
        let highlighted = self.frame_index % tile_count;
        let mut rgba = vec![0; rgba_len(self.width, self.height)?];
        for y in 0..self.height {
            for x in 0..self.width {
                let tile_x = x / 16;
                let tile_y = y / 16;
                let tile = u64::from(tile_y) * u64::from(tiles_across) + u64::from(tile_x);
                let pixel = if tile == highlighted {
                    [255, self.frame_index as u8, 127, 255]
                } else {
                    [
                        (tile_x as u8).wrapping_mul(31),
                        (tile_y as u8).wrapping_mul(47),
                        ((tile_x ^ tile_y) as u8).wrapping_mul(13),
                        255,
                    ]
                };
                let offset = (y as usize * self.width as usize + x as usize) * 4;
                rgba[offset..offset + 4].copy_from_slice(&pixel);
            }
        }
        let timestamp_us = (u128::from(self.frame_index) * 1_000_000 / u128::from(self.fps))
            .min(u128::from(u64::MAX)) as u64;
        self.frame_index = self.frame_index.wrapping_add(1);
        CapturedFrame::new(self.width, self.height, timestamp_us, rgba)
    }
}

#[cfg(windows)]
#[path = "frame_capture_dxgi.rs"]
mod dxgi;
#[cfg(windows)]
#[path = "frame_capture_windows.rs"]
mod windows;
#[cfg(windows)]
pub use dxgi::WindowsFrameCapturer;

#[cfg(not(windows))]
#[derive(Debug)]
pub struct WindowsFrameCapturer;

#[cfg(not(windows))]
impl WindowsFrameCapturer {
    pub fn new(
        _source: CaptureSource,
        _max_width: u32,
        _max_height: u32,
    ) -> Result<Self, VideoError> {
        Err(VideoError::UnsupportedPlatform)
    }
}

#[cfg(not(windows))]
impl FrameCapturer for WindowsFrameCapturer {
    fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
        Err(VideoError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_frames_are_deterministic_valid_and_time_ordered() {
        fn assert_send<T: Send>() {}
        assert_send::<SyntheticCapturer>();
        assert_send::<WindowsFrameCapturer>();
        let mut first = SyntheticCapturer::with_fps(65, 33, 50).unwrap();
        let mut second = SyntheticCapturer::with_fps(65, 33, 50).unwrap();
        let mut previous = None;
        for index in 0..10 {
            let frame = first.capture_frame().unwrap();
            assert_eq!(frame, second.capture_frame().unwrap());
            assert_eq!(frame.timestamp_us, index * 20_000);
            assert_eq!(frame.rgba.len(), 65 * 33 * 4);
            assert!(frame.rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
            if let Some(previous) = previous.replace(frame.clone()) {
                assert_ne!(frame.rgba, previous.rgba);
            }
        }
    }

    #[test]
    fn nearest_neighbor_is_exact_and_does_not_upscale() {
        let frame = CapturedFrame::new(4, 2, 123, (0..32).collect()).unwrap();
        let smaller = resize_rgba_to_fit(&frame, 2, 2).unwrap();
        assert_eq!((smaller.width, smaller.height), (2, 1));
        assert_eq!(smaller.rgba, [0, 1, 2, 3, 8, 9, 10, 11]);
        assert_eq!(smaller.timestamp_us, 123);
        assert_eq!(resize_rgba_to_fit(&frame, 640, 360).unwrap(), frame);
        assert_eq!(fit_dimensions(1920, 1080, 640, 360).unwrap(), (640, 360));
        assert_eq!(fit_dimensions(1080, 1920, 640, 360).unwrap(), (202, 360));
    }

    #[test]
    fn resize_handles_extreme_aspects_and_checks_all_bounds() {
        for (width, height) in [(1, 8192), (8192, 1), (17, 19), (1, 1)] {
            let frame = SyntheticCapturer::new(width, height)
                .unwrap()
                .capture_frame()
                .unwrap();
            for (max_width, max_height) in [(1, 1), (640, 360), (7, 11)] {
                let resized = resize_rgba_to_fit(&frame, max_width, max_height).unwrap();
                resized.validate().unwrap();
                assert!(resized.width <= max_width && resized.width <= width);
                assert!(resized.height <= max_height && resized.height <= height);
            }
        }
        for (width, height) in [(0, 1), (1, 0), (u32::MAX, 2), (8192, 8192)] {
            assert!(SyntheticCapturer::new(width, height).is_err());
            assert!(rgba_len(width, height).is_err());
        }
        assert!(SyntheticCapturer::with_fps(1, 1, 0).is_err());
        let mut invalid = CapturedFrame {
            width: 1,
            height: 1,
            timestamp_us: 0,
            rgba: vec![0; 3],
        };
        assert!(resize_rgba_to_fit(&invalid, 1, 1).is_err());
        invalid.rgba.push(0);
        assert!(resize_rgba_to_fit(&invalid, 0, 1).is_err());
        assert_eq!(fit_dimensions(u32::MAX, 1, 640, 360).unwrap(), (640, 1));
    }

    #[cfg(not(windows))]
    #[test]
    fn windows_construction_is_explicitly_unsupported_elsewhere() {
        assert!(matches!(
            WindowsFrameCapturer::new(
                CaptureSource::Monitor {
                    adapter_index: 0,
                    output_index: 0,
                },
                640,
                360,
            ),
            Err(VideoError::UnsupportedPlatform)
        ));
    }
}
