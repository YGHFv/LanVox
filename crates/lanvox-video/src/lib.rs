//! Screen-share discovery, packetization, and congestion-control foundations.
//! Capture and encoding engines are deliberately separate from these utilities.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod capture;
pub mod pacing;
pub mod packetizer;
pub mod probe;

pub use capture::{list_capture_sources, CaptureSourceDescriptor, CaptureSourceKind};
pub use pacing::{BitrateController, BitrateDecision, FramePacer};
pub use packetizer::{
    EncodedVideoFrame, VideoDepacketizer, VideoDepacketizerConfig, VideoPacket, VideoPacketizer,
    DEFAULT_VIDEO_MAX_PAYLOAD_BYTES, MAX_IN_FLIGHT_VIDEO_FRAMES,
};
pub use probe::{probe_video_capabilities, VideoCapabilities};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum VideoError {
    #[error("encoded video frame is empty")]
    EmptyFrame,
    #[error("video frame needs {fragments} fragments; at most 255 are supported")]
    TooManyFragments { fragments: usize },
    #[error("invalid video configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("invalid video packet: {0}")]
    InvalidPacket(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    Av1,
    Hevc,
    H264,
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
    /// 优先：按游戏窗口 HWND 使用 WGC 采集
    Window { hwnd: u64, title: String },
    /// 兜底：整块显示器使用 DXGI Desktop Duplication 采集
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
            preferred_codecs: vec![VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264],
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
