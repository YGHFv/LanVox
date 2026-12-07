use serde::{Deserialize, Serialize};

/// Windows 10 20H1+ Process Loopback 防回声内录模式
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SystemAudioCaptureMode {
    Disabled,
    /// 仅采集指定游戏进程树声音（杜绝微信提示音与队友语音回声）
    IncludeProcessTree { pid: u32 },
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
    pub enable_opus_fec: bool,
    pub enable_opus_dtx: bool,
    pub noise_suppression: NoiseSuppressionMode,
    pub system_capture: SystemAudioCaptureMode,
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
            enable_opus_fec: true,
            enable_opus_dtx: true,
            noise_suppression: NoiseSuppressionMode::RnNoise,
            system_capture: SystemAudioCaptureMode::ExcludeSelfProcessTree,
        }
    }
}
