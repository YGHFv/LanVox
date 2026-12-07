//! Local capture/encode timing; no frames are saved or transmitted.
use lanvox_video::{
    h264::H264ScreenEncoder, list_capture_sources, CaptureSourceKind, FrameCapturer, VideoEncoder,
    VideoEncoderConfig, WindowsFrameCapturer,
};
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn SetThreadDpiAwarenessContext(context: isize) -> isize;
        }
        // SAFETY: -4 is the documented PER_MONITOR_AWARE_V2 pseudo-handle.
        // Match the Tauri application's DPI context on this standalone thread.
        unsafe {
            SetThreadDpiAwarenessContext(-4);
        }
    }
    let source = list_capture_sources()
        .into_iter()
        .find(|s| s.kind == CaptureSourceKind::Monitor && s.is_primary)
        .ok_or("no primary monitor")?;
    let config = VideoEncoderConfig::default();
    let mut capture = WindowsFrameCapturer::new(source.source, 1920, 1080)?;
    let mut encoder = H264ScreenEncoder::new(&config)?;
    let mut captures = Duration::ZERO;
    let mut encodes = Duration::ZERO;
    let mut max_payload = 0;
    let mut dimensions = (0, 0);
    let started = Instant::now();
    for index in 0..120 {
        let before = Instant::now();
        let frame = capture.capture_frame()?;
        captures += before.elapsed();
        dimensions = (frame.width, frame.height);
        let before = Instant::now();
        let encoded = encoder.encode(&frame, index == 0)?;
        encodes += before.elapsed();
        max_payload = max_payload.max(encoded.payload.len());
    }
    println!("{}x{}; 120 frames; capture {:.2} ms/frame; encode {:.2} ms/frame; throughput {:.1} FPS; largest payload {} bytes",
        dimensions.0, dimensions.1, captures.as_secs_f64()*1000.0/120.0,
        encodes.as_secs_f64()*1000.0/120.0, 120.0/started.elapsed().as_secs_f64(), max_payload);
    #[cfg(windows)]
    println!("capture backend: {}", capture.backend_name());
    Ok(())
}
