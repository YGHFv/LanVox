//! Live, bounded screen capture, screen coding, and media packetization.
//! Hardware encoders can replace the software codec through the codec traits.

#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(any(target_os = "android", test, feature = "capture-test-support"))]
pub mod android_capture;
pub mod capture;
pub mod capture_gate;
#[cfg(feature = "capture-test-support")]
#[doc(hidden)]
pub mod capture_test_support;
pub mod capture_timing;
pub mod codec;
pub mod frame_capture;
pub mod frame_capture_wgc;
pub mod h264;
#[cfg(any(target_os = "linux", test))]
pub mod linux_raw_capture;
pub mod native_render;
pub mod pacing;
pub mod packetizer;
pub mod probe;
pub mod registry;
pub mod session;
pub mod timeline;

#[cfg(any(target_os = "android", test, feature = "capture-test-support"))]
pub use android_capture::{
    prepare_android_capture, AndroidCaptureIngress, AndroidCaptureOptions, AndroidCaptureSlot,
    AndroidFrameCapturer, AndroidImageTicket, AndroidRgbaLayout,
};
pub use capture::{list_capture_sources, CaptureSourceDescriptor, CaptureSourceKind};
pub use capture_gate::{
    CaptureAuthority, CaptureAuthorityBinding, CaptureCloseReason, CaptureControl, CaptureEvent,
    CaptureGate, CaptureObserver, CapturePoll, CaptureSample, CaptureSize, CaptureStamp,
};
pub use codec::{LanVoxScreenCodec, VideoDecoder, VideoEncoder, MAX_SCREEN_CODEC_PAYLOAD_BYTES};
pub use frame_capture::{
    resize_rgba_to_fit, CapturedFrame, FrameCapturer, SyntheticCapturer, WindowsFrameCapturer,
    MAX_FRAME_DIMENSION, MAX_FRAME_PIXELS,
};
pub use frame_capture_wgc::{
    prepare_wgc_capture, CapturePolicy, WgcCaptureOptions, WgcCaptureOwner, WgcCaptureProxy,
    WgcCaptureSlot, WindowProcessIdentity,
};
#[cfg(any(target_os = "linux", test))]
pub use linux_raw_capture::{
    prepare_linux_raw_capture, prepare_linux_raw_capture_with_authority, LinuxRawBufferTicket,
    LinuxRawCaptureIngress, LinuxRawCaptureOptions, LinuxRawCaptureSlot, LinuxRawFormat,
    LinuxRawFrameCapturer, LinuxRawLayout,
};
#[cfg(windows)]
pub use native_render::NativeRenderSurface;
pub use native_render::{NativeFit, NativeSurfaceLayout, NativeSurfaceStatus};
pub use pacing::{BitrateController, BitrateDecision, FramePacer};
pub use packetizer::{
    EncodedVideoFrame, VideoDepacketizer, VideoDepacketizerConfig, VideoPacket, VideoPacketizer,
    DEFAULT_VIDEO_MAX_PAYLOAD_BYTES, MAX_IN_FLIGHT_VIDEO_FRAMES,
};
pub use probe::{probe_video_capabilities, VideoCapabilities};
pub use registry::{
    frame_at_or_after, RemotePeerVideoStats, RemoteVideoRegistry, VideoReceiveFence,
    VideoStreamFence, DEFAULT_MAX_REMOTE_STREAMS,
};
pub use session::{
    OutboundFrameInfo, ScreenSharePipeline, VideoNetworkFeedback, VideoNetworkStatus,
    VideoTelemetry,
};
pub use timeline::FrameTimeline;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum VideoError {
    #[error("encoded video frame is empty")]
    EmptyFrame,
    /// Normal rate-control admission: no frame ID or decoder reference advanced.
    /// Callers should wait for the next capture slot, without requesting an IDR.
    #[error("video frame skipped by encoder rate control")]
    FrameSkipped,
    #[error("screen capture is waiting for a frame")]
    CapturePending,
    #[error("screen capture terminated: {0:?}")]
    CaptureTerminated(CaptureCloseReason),
    #[error("video frame needs {fragments} fragments; at most 255 are supported")]
    TooManyFragments { fragments: usize },
    #[error("invalid video configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("invalid video packet: {0}")]
    InvalidPacket(&'static str),
    #[error("invalid RGBA frame: {0}")]
    InvalidFrame(&'static str),
    #[error("invalid encoded video frame: {0}")]
    InvalidEncodedFrame(&'static str),
    #[error("a video keyframe is required to recover the decoder reference")]
    KeyframeRequired,
    #[error("screen capture failed: {0}")]
    CaptureFailed(String),
    #[error("Windows screen capture is unavailable on this platform")]
    UnsupportedPlatform,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    Av1,
    Hevc,
    H264,
    /// Versioned LVSC lossless tiles or LVH4 H.264 with capture metadata.
    LanVoxScreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HardwareEncoderBackend {
    Nvenc,
    Amf,
    Qsv,
    MediaFoundation,
    SoftwareFallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureSource {
    /// Opaque operation telemetry, never a persisted source or MediaProjection grant.
    AndroidProjection { operation_id: String },
    /// Opaque operation telemetry; never a discovery ID or portal permission.
    LinuxPortal { operation_id: String },
    /// Native HWND. Strict production window sharing uses WGC without desktop fallback.
    Window { hwnd: u64, title: String },
    /// DXGI adapter/output identity; desktop duplication with GDI fallback.
    Monitor {
        adapter_index: u32,
        output_index: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoEncoderConfig {
    pub preferred_codecs: Vec<VideoCodec>,
    pub width: u16,
    pub height: u16,
    pub target_fps: u8,
    pub max_bitrate_kbps: u32,
    /// 超低延迟强制零 B 帧
    pub max_b_frames: u8,
    /// 启用帧内刷新，消除周期性大 I 帧引起的 UDP 抖动
    pub intra_refresh: bool,
    /// HDR 游戏画面实时 Tone-Mapping 转为 SDR BT.709
    pub hdr_to_sdr_tonemap: bool,
}

impl Default for VideoEncoderConfig {
    fn default() -> Self {
        Self {
            preferred_codecs: vec![
                VideoCodec::Av1,
                VideoCodec::Hevc,
                VideoCodec::H264,
                VideoCodec::LanVoxScreen,
            ],
            width: 1920,
            height: 1080,
            target_fps: 60,
            max_bitrate_kbps: 10_000,
            max_b_frames: 0,
            intra_refresh: true,
            hdr_to_sdr_tonemap: true,
        }
    }
}
