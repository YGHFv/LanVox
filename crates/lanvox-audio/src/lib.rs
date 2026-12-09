//! 48 kHz, mono, 20 ms voice engine. Hardware callbacks are isolated from DSP,
//! codec and network work by bounded queues. Capture AGC and VAD-driven DTX are
//! runtime-switchable. Opus in-band FEC is available when enabled by the voice
//! session. Windows process-loopback supplies an independently authorized stereo
//! track. Software AEC requires an explicitly qualified reference; native
//! devices remain unaligned. Native Opus DTX is not implemented.

// Construct and use the optional C owners on the processing worker only.
// Reference identity/continuity never grants capture or transport permission.
#[cfg(feature = "aec-speex")]
mod aec_backend;
#[cfg(all(test, feature = "aec-speex"))]
mod aec_test_fixture;
mod clock;
pub mod codec;
pub mod device;
pub mod dsp;
pub mod game_audio;
mod game_jitter;
pub mod jitter;
pub mod process_loopback;
mod render;
mod render_reference;
pub use process_loopback::{
    prepare_process_loopback, process_loopback_cleanup_confirmed, LoopbackCaptureMode,
    LoopbackError, LoopbackOwner, LoopbackPcmReceiver, LoopbackPhase, LoopbackSelection,
    LoopbackStatus,
};
pub mod mixer;
pub mod pipeline;
pub mod transmit;
pub use game_audio::{
    AuthorizedGameAudio, EncodedGameAudioFrame, GameAudioOpusCodec, GameAudioPeerStats,
    GameAudioReceiveController, GameAudioReceiveSource, GameAudioSourceGate, GameAudioSourceStamp,
    StampedGameAudioFrame, StereoAudioFrame,
};
pub use transmit::{AudioTransmitController, AudioTransmitGate, AudioTransmitStamp};

pub use clock::{AudioCallbackClockSnapshot, AudioClockRelation, AudioDeviceClockSnapshot};
pub use codec::{
    AudioFrame, CodecKind, EncodedAudioFrame, EncodedAudioVariants, ImaAdpcmCodec, OpusCodec,
    Pcm16Codec, VoiceCodec, MAX_OPUS_PAYLOAD_BYTES,
};
pub use device::{list_audio_devices, AudioDeviceInfo, AudioDeviceSelection, DeviceAudioStream};
pub use pipeline::{
    AudioChannels, AudioControls, AudioOperationGate, AudioReceiveSource, AudioRuntime,
    AudioTelemetry, AuthorizedEncodedAudio, LoopbackAudioHarness,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const SAMPLE_RATE_HZ: u32 = 48_000;
pub const FRAME_DURATION_MS: u16 = 20;
pub const FRAME_SAMPLES: usize = 960;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("invalid audio frame: {0}")]
    InvalidFrame(&'static str),
    #[error("unsupported codec marker: {0}")]
    UnsupportedCodec(u8),
    #[error("audio codec error: {0}")]
    Codec(&'static str),
    /// A valid packet has no redundant frame; use PLC without a decode error.
    #[error("audio packet has no in-band redundancy")]
    NoRedundancy,
    #[error("this voice pipeline requires 48 kHz / 20 ms frames")]
    UnsupportedConfiguration,
    #[error("audio device error: {0}")]
    Device(String),
    #[error("audio worker error: {0}")]
    Worker(#[from] std::io::Error),
}

/// Windows 10 20H1+ Process Loopback 防回声内录模式
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SystemAudioCaptureMode {
    Disabled,
    /// 仅采集指定游戏进程树声音（杜绝微信提示音与队友语音回声）
    IncludeProcessTree {
        pid: u32,
    },
    /// 采集除 LanVox 自身进程外的全部系统声音（全桌面共享无回声）
    ExcludeSelfProcessTree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoiseSuppressionMode {
    Off,
    /// 轻量级 RNNoise（CPU < 0.5%）
    RnNoise,
    /// 强力 AI 降噪 DeepFilterNet3（过滤机械键盘声、风扇声）
    DeepFilterNet3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioPipelineConfig {
    pub sample_rate_hz: u32,
    pub frame_duration_ms: u16,
    pub voice_bitrate_kbps: u32,
    pub game_audio_bitrate_kbps: u32,
    pub enable_aec: bool,
    pub enable_agc: bool,
    /// Runtime capture AGC (independent of legacy encoder-specific options).
    #[serde(default = "enabled_by_default")]
    pub agc_enabled: bool,
    /// Suppress voice packets while the VAD is not speaking.
    #[serde(default = "enabled_by_default")]
    pub dtx_enabled: bool,
    /// Enable Opus in-band FEC for authenticated connections that negotiate it.
    pub enable_opus_fec: bool,
    /// Legacy preference only: native Opus DTX stays off; use capture dtx_enabled.
    pub enable_opus_dtx: bool,
    pub noise_suppression: NoiseSuppressionMode,
    pub system_capture: SystemAudioCaptureMode,
}

fn enabled_by_default() -> bool {
    true
}

impl Default for AudioPipelineConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: 48_000,
            frame_duration_ms: 20,
            voice_bitrate_kbps: 48,
            game_audio_bitrate_kbps: 128,
            enable_aec: true,
            enable_agc: true,
            agc_enabled: true,
            dtx_enabled: true,
            enable_opus_fec: true,
            enable_opus_dtx: true,
            noise_suppression: NoiseSuppressionMode::RnNoise,
            system_capture: SystemAudioCaptureMode::Disabled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_config_defaults_new_dsp_options_on_and_preserves_explicit_false() {
        let mut json = serde_json::to_value(AudioPipelineConfig::default()).unwrap();
        let fields = json.as_object_mut().unwrap();
        fields.remove("agc_enabled");
        fields.remove("dtx_enabled");
        let legacy: AudioPipelineConfig = serde_json::from_value(json).unwrap();
        assert!(legacy.agc_enabled && legacy.dtx_enabled);
        let disabled = AudioPipelineConfig {
            agc_enabled: false,
            dtx_enabled: false,
            ..Default::default()
        };
        let decoded: AudioPipelineConfig =
            serde_json::from_str(&serde_json::to_string(&disabled).unwrap()).unwrap();
        assert!(!decoded.agc_enabled && !decoded.dtx_enabled);
    }
}
