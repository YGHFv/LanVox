use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lanvox_core::{
    AudioDeviceInfo, AudioTelemetry, LanVoxEngine, MediaTopology, NoiseSuppressionMode,
    RoomSnapshot,
};
use lanvox_net::TunnelPrivilegeMode;
use lanvox_proto::NetworkMode;
use lanvox_video::{
    resize_rgba_to_fit, CaptureSourceDescriptor, CapturedFrame, FrameCapturer, ScreenSharePipeline,
    VideoCodec, VideoEncoderConfig, VideoTelemetry, WindowsFrameCapturer,
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, State};

#[derive(Debug, Clone, Serialize)]
pub struct PeerNodeDto {
    pub peer_id: String,
    pub virtual_addr: String,
    pub is_direct_p2p: bool,
    pub rtt_ms: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineLogDto {
    pub timestamp_ms: u64,
    pub level: String,
    pub message: String,
}

/// 与 `apps/desktop/src/lib/lanvoxApi.ts` 对齐的扁平房间状态 DTO
#[derive(Debug, Clone, Serialize)]
pub struct RoomSnapshotDto {
    pub connected: bool,
    pub room_name: Option<String>,
    pub ticket_uri: Option<String>,
    pub mode: NetworkMode,
    pub privilege_mode: String,
    pub local_peer_id: Option<String>,
    pub local_virtual_addr: Option<String>,
    pub listen_urls: Vec<String>,
    pub topology_mode: String,
    pub topology_reason: String,
    pub peers: Vec<PeerNodeDto>,
    pub muted: bool,
    pub deafened: bool,
    pub noise_suppression: NoiseSuppressionMode,
    pub logs: Vec<EngineLogDto>,
}

impl From<RoomSnapshot> for RoomSnapshotDto {
    fn from(s: RoomSnapshot) -> Self {
        let mode = s
            .local_endpoint
            .as_ref()
            .map(|e| e.mode)
            .or_else(|| s.ticket.as_ref().map(|t| t.mode))
            .unwrap_or(NetworkMode::EasyTier);

        let privilege_mode = format!(
            "{:?}",
            s.local_endpoint
                .as_ref()
                .map(|e| e.privilege_mode)
                .unwrap_or(TunnelPrivilegeMode::UserspaceNoTun)
        );

        let topology_mode = match &s.topology.topology {
            MediaTopology::MeshDirect => "MeshDirect".to_string(),
            MediaTopology::SuperNodeRelay { .. } => "SuperNodeRelay".to_string(),
            MediaTopology::DockerSfu { .. } => "DockerSfu".to_string(),
        };

        Self {
            connected: s.local_endpoint.is_some(),
            room_name: s.ticket.as_ref().map(|t| t.room_name.clone()),
            ticket_uri: s.ticket_uri,
            mode,
            privilege_mode,
            local_peer_id: s.local_endpoint.as_ref().map(|e| e.peer_id.clone()),
            local_virtual_addr: s
                .local_endpoint
                .as_ref()
                .map(|e| e.virtual_addr.to_string()),
            listen_urls: s
                .local_endpoint
                .as_ref()
                .map(|e| e.listen_urls.clone())
                .unwrap_or_default(),
            topology_mode,
            topology_reason: s.topology.reason,
            peers: s
                .peers
                .into_iter()
                .map(|p| PeerNodeDto {
                    peer_id: p.peer_id,
                    virtual_addr: p.virtual_addr.to_string(),
                    is_direct_p2p: p.is_direct_p2p,
                    rtt_ms: p.rtt_ms,
                })
                .collect(),
            muted: s.audio.muted,
            deafened: s.audio.deafened,
            noise_suppression: s.audio.noise_suppression,
            logs: s
                .logs
                .into_iter()
                .map(|l| EngineLogDto {
                    timestamp_ms: l.timestamp_ms,
                    level: l.level.to_uppercase(),
                    message: l.message,
                })
                .collect(),
        }
    }
}

/// Read-only capabilities of this build, rather than device permissions.
#[derive(Debug, Clone, Serialize)]
pub struct PlatformInfoDto {
    pub os: &'static str,
    pub arch: &'static str,
    pub is_mobile: bool,
    pub supports_tun_mode: bool,
}

#[tauri::command]
fn get_platform_info() -> PlatformInfoDto {
    PlatformInfoDto {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        is_mobile: cfg!(mobile),
        // The current EasyTier adapter rejects TUN/firewall mode on every OS.
        supports_tun_mode: false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VideoPreviewFrameDto {
    width: u32,
    height: u32,
    timestamp_us: u64,
    rgba_base64: String,
}

/// Standard RFC 4648 alphabet and padding, without a dependency or line wrapping.
fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or_default();
        let third = chunk.get(2).copied().unwrap_or_default();
        encoded.push(char::from(ALPHABET[usize::from(first >> 2)]));
        encoded.push(char::from(
            ALPHABET[usize::from(((first & 3) << 4) | (second >> 4))],
        ));
        encoded.push(if chunk.len() > 1 {
            char::from(ALPHABET[usize::from(((second & 15) << 2) | (third >> 6))])
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            char::from(ALPHABET[usize::from(third & 63)])
        } else {
            '='
        });
    }
    encoded
}

fn screen_share_encoder_config(
    max_width: u16,
    max_height: u16,
    target_fps: u8,
) -> VideoEncoderConfig {
    VideoEncoderConfig {
        preferred_codecs: vec![VideoCodec::LanVoxScreen],
        width: max_width.clamp(160, 1920),
        height: max_height.clamp(90, 1080),
        target_fps: target_fps.clamp(1, 60),
        max_bitrate_kbps: 8_000,
        max_b_frames: 0,
        intra_refresh: true,
        hdr_to_sdr_tonemap: false,
    }
}

struct ScreenShareWorkerState {
    pipeline: ScreenSharePipeline,
    // Cache only the fitted frame. IPC clones the Arc and encodes outside locks.
    preview: Option<Arc<CapturedFrame>>,
}

struct ScreenShareSession {
    shared: Arc<Mutex<ScreenShareWorkerState>>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ScreenShareSession {
    fn start(pipeline: ScreenSharePipeline) -> Result<(Self, VideoTelemetry), String> {
        let initial_telemetry = pipeline.telemetry();
        let mut session = Self {
            shared: Arc::new(Mutex::new(ScreenShareWorkerState {
                pipeline,
                preview: None,
            })),
            stop_flag: Arc::new(AtomicBool::new(false)),
            worker: None,
        };
        let shared = Arc::clone(&session.shared);
        let stop_flag = Arc::clone(&session.stop_flag);
        session.worker = Some(
            thread::Builder::new()
                .name("lanvox-screen-share".into())
                .spawn(move || {
                    while !stop_flag.load(Ordering::Relaxed) {
                        let delay = {
                            let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
                            // Errors are retained by the pipeline's telemetry. Do not
                            // retain outbound packet batches in this local preview worker.
                            if matches!(shared.pipeline.poll_outbound(), Ok(Some(_))) {
                                shared.preview = shared
                                    .pipeline
                                    .latest_preview_frame()
                                    .and_then(|frame| resize_rgba_to_fit(frame, 640, 360).ok())
                                    .map(Arc::new);
                            }
                            shared
                                .pipeline
                                .time_until_next_frame(Instant::now())
                                .min(Duration::from_millis(50))
                        };
                        // Never hold a mutex while waiting. Unpark makes stop
                        // immediate even at 1 FPS; the cap also bounds idle waits.
                        thread::park_timeout(delay);
                    }
                })
                .map_err(|e| e.to_string())?,
        );
        Ok((session, initial_telemetry))
    }

    fn telemetry(&self) -> VideoTelemetry {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pipeline
            .telemetry()
    }

    fn preview(&self) -> Option<Arc<CapturedFrame>> {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .preview
            .clone()
    }

    fn stop(&mut self) -> VideoTelemetry {
        self.stop_flag.store(true, Ordering::Relaxed);
        // Join without holding shared: an in-flight capture must finish first.
        let panicked = self.worker.take().is_some_and(|worker| {
            worker.thread().unpark();
            worker.join().is_err()
        });
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        shared.pipeline.stop();
        shared.preview = None;
        let mut telemetry = shared.pipeline.telemetry();
        if panicked {
            telemetry.last_error = Some("screen-share worker panicked".into());
        }
        telemetry
    }
}

impl Drop for ScreenShareSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct ScreenShareManager {
    session: Option<ScreenShareSession>,
}

impl ScreenShareManager {
    /// Shared production/test injection point; always joins the previous worker.
    fn start_with_capturer(
        &mut self,
        descriptor: &CaptureSourceDescriptor,
        capturer: Box<dyn FrameCapturer>,
        config: VideoEncoderConfig,
    ) -> Result<VideoTelemetry, String> {
        self.stop();
        let mut pipeline =
            ScreenSharePipeline::new(capturer, config, 2).map_err(|e| e.to_string())?;
        pipeline.set_source(descriptor);
        pipeline.start();
        let (session, telemetry) = ScreenShareSession::start(pipeline)?;
        self.session = Some(session);
        Ok(telemetry)
    }

    fn stop(&mut self) -> VideoTelemetry {
        self.session
            .take()
            .map(|mut session| session.stop())
            .unwrap_or_default()
    }

    fn telemetry(&self) -> VideoTelemetry {
        self.session
            .as_ref()
            .map(ScreenShareSession::telemetry)
            .unwrap_or_default()
    }

    fn preview(&self) -> Option<Arc<CapturedFrame>> {
        self.session.as_ref().and_then(ScreenShareSession::preview)
    }
}

#[derive(Default)]
struct AppState {
    engine: Arc<LanVoxEngine>,
    screen_share: Mutex<ScreenShareManager>,
}

fn normalize_audio_device_id(device_id: Option<String>) -> Option<String> {
    device_id.filter(|id| !id.is_empty() && id != "default")
}

impl AppState {
    fn start_screen_share(
        &self,
        source_id: &str,
        max_width: u16,
        max_height: u16,
        target_fps: u8,
    ) -> Result<VideoTelemetry, String> {
        // Serialize the whole replacement, including lookup/capturer failures,
        // so concurrent starts cannot leave an older worker running.
        let mut manager = self.screen_share.lock().unwrap_or_else(|e| e.into_inner());
        manager.stop();
        let descriptor = lanvox_video::list_capture_sources()
            .into_iter()
            .find(|source| source.id == source_id)
            .ok_or_else(|| format!("capture source not found: {source_id}"))?;
        let config = screen_share_encoder_config(max_width, max_height, target_fps);
        let capturer = WindowsFrameCapturer::new(
            descriptor.source.clone(),
            u32::from(config.width),
            u32::from(config.height),
        )
        .map_err(|e| e.to_string())?;
        manager.start_with_capturer(&descriptor, Box::new(capturer), config)
    }

    fn stop_screen_share(&self) -> VideoTelemetry {
        self.screen_share
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop()
    }

    fn get_video_telemetry(&self) -> VideoTelemetry {
        self.screen_share
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .telemetry()
    }

    fn get_video_preview_frame(&self) -> Option<VideoPreviewFrameDto> {
        let frame = self
            .screen_share
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .preview()?;
        Some(VideoPreviewFrameDto {
            width: frame.width,
            height: frame.height,
            timestamp_us: frame.timestamp_us,
            rgba_base64: encode_base64(&frame.rgba),
        })
    }

    fn set_audio_dsp_options(&self, agc_enabled: bool, dtx_enabled: bool) {
        self.engine
            .set_audio_dsp_options(agc_enabled, dtx_enabled);
    }

    fn select_audio_devices(
        &self,
        input_device_id: Option<String>,
        output_device_id: Option<String>,
    ) {
        self.engine.select_audio_devices(
            normalize_audio_device_id(input_device_id),
            normalize_audio_device_id(output_device_id),
        );
    }

    fn set_input_gain(&self, gain_percent: u16) -> u16 {
        let applied = gain_percent.min(200);
        self.engine.set_input_gain(applied);
        applied
    }

    fn set_peer_volume(&self, peer_id: &str, volume_percent: u16) -> u16 {
        let applied = volume_percent.min(200);
        self.engine.set_peer_volume(peer_id, applied);
        applied
    }
}

#[tauri::command]
async fn create_room(
    state: State<'_, AppState>,
    room_name: String,
    mode: NetworkMode,
    display_name: String,
    bootstrap_peers: Vec<String>,
    sfu_addr: Option<String>,
) -> Result<RoomSnapshotDto, String> {
    state
        .engine
        .create_room(room_name, mode, display_name, bootstrap_peers, sfu_addr)
        .await
        .map(RoomSnapshotDto::from)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn join_room(
    state: State<'_, AppState>,
    ticket_uri: String,
    display_name: String,
) -> Result<RoomSnapshotDto, String> {
    state
        .engine
        .join_room_uri(&ticket_uri, display_name)
        .await
        .map(RoomSnapshotDto::from)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn leave_room(state: State<'_, AppState>) -> Result<RoomSnapshotDto, String> {
    state.engine.leave_room().await.map_err(|e| e.to_string())?;
    Ok(RoomSnapshotDto::from(state.engine.snapshot()))
}

#[tauri::command]
fn get_room_snapshot(state: State<'_, AppState>) -> RoomSnapshotDto {
    RoomSnapshotDto::from(state.engine.snapshot())
}

#[tauri::command]
fn update_audio_state(
    state: State<'_, AppState>,
    muted: bool,
    deafened: bool,
    noise_suppression: NoiseSuppressionMode,
) -> RoomSnapshotDto {
    let effective_muted = muted || deafened;
    RoomSnapshotDto::from(state.engine.update_audio_state(
        effective_muted,
        deafened,
        noise_suppression,
    ))
}

#[tauri::command]
fn list_audio_devices(state: State<'_, AppState>) -> Vec<AudioDeviceInfo> {
    state.engine.list_audio_devices()
}

#[tauri::command]
fn set_audio_dsp_options(state: State<'_, AppState>, agc_enabled: bool, dtx_enabled: bool) {
    state.set_audio_dsp_options(agc_enabled, dtx_enabled);
}

#[tauri::command]
fn select_audio_devices(
    state: State<'_, AppState>,
    input_device_id: Option<String>,
    output_device_id: Option<String>,
) {
    state.select_audio_devices(input_device_id, output_device_id);
}

#[tauri::command]
fn list_capture_sources() -> Vec<lanvox_video::CaptureSourceDescriptor> {
    lanvox_video::list_capture_sources()
}

#[tauri::command]
fn probe_video_capabilities() -> lanvox_video::VideoCapabilities {
    lanvox_video::probe_video_capabilities()
}

#[tauri::command]
fn set_input_gain(state: State<'_, AppState>, gain_percent: u16) -> u16 {
    state.set_input_gain(gain_percent)
}

#[tauri::command]
fn set_peer_volume(state: State<'_, AppState>, peer_id: String, volume_percent: u16) -> u16 {
    state.set_peer_volume(&peer_id, volume_percent)
}

#[tauri::command]
fn get_audio_telemetry(state: State<'_, AppState>) -> AudioTelemetry {
    state.engine.audio_telemetry()
}

#[tauri::command]
fn start_screen_share(
    state: State<'_, AppState>,
    source_id: String,
    max_width: u16,
    max_height: u16,
    target_fps: u8,
) -> Result<VideoTelemetry, String> {
    state.start_screen_share(&source_id, max_width, max_height, target_fps)
}

#[tauri::command]
fn stop_screen_share(state: State<'_, AppState>) -> VideoTelemetry {
    state.stop_screen_share()
}

#[tauri::command]
fn get_video_telemetry(state: State<'_, AppState>) -> VideoTelemetry {
    state.get_video_telemetry()
}

#[tauri::command]
fn get_video_preview_frame(state: State<'_, AppState>) -> Option<VideoPreviewFrameDto> {
    state.get_video_preview_frame()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let engine = Arc::new(LanVoxEngine::default());

    tauri::Builder::default()
        .manage(AppState {
            engine: engine.clone(),
            screen_share: Mutex::default(),
        })
        .setup(move |app| {
            let handle = app.app_handle().clone();
            let mut rx = engine.subscribe_snapshots();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(snapshot) => {
                            let dto = RoomSnapshotDto::from(snapshot);
                            let _ = handle.emit("lanvox://room-snapshot", dto);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            create_room,
            join_room,
            leave_room,
            get_room_snapshot,
            update_audio_state,
            get_platform_info,
            list_audio_devices,
            set_audio_dsp_options,
            select_audio_devices,
            list_capture_sources,
            probe_video_capabilities,
            set_input_gain,
            set_peer_volume,
            get_audio_telemetry,
            start_screen_share,
            stop_screen_share,
            get_video_telemetry,
            get_video_preview_frame,
        ])
        .build(tauri::generate_context!())
        .expect("error while building LanVox desktop application")
        .run(|app, event| {
            // Tauri exits the process directly, bypassing managed-state Drop.
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<AppState>().stop_screen_share();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_video::{CaptureSource, CaptureSourceKind, SyntheticCapturer, VideoError};
    use std::sync::mpsc;

    fn decode_test_base64(encoded: &str) -> Vec<u8> {
        fn digit(byte: u8) -> u8 {
            match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => 0,
                _ => panic!("invalid base64 digit"),
            }
        }
        assert_eq!(encoded.len() % 4, 0);
        let mut decoded = Vec::new();
        for chunk in encoded.as_bytes().chunks_exact(4) {
            let (a, b, c, d) = (
                digit(chunk[0]),
                digit(chunk[1]),
                digit(chunk[2]),
                digit(chunk[3]),
            );
            decoded.push((a << 2) | (b >> 4));
            if chunk[2] != b'=' {
                decoded.push((b << 4) | (c >> 2));
            }
            if chunk[3] != b'=' {
                decoded.push((c << 6) | d);
            }
        }
        decoded
    }

    struct ObservedSyntheticCapturer {
        inner: SyntheticCapturer,
        captured: mpsc::SyncSender<String>,
        dropped: mpsc::Sender<()>,
    }

    impl FrameCapturer for ObservedSyntheticCapturer {
        fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
            let frame = self.inner.capture_frame()?;
            // Nonblocking and bounded: teardown never depends on the receiver.
            let _ = self
                .captured
                .try_send(thread::current().name().unwrap_or_default().to_owned());
            Ok(frame)
        }
    }

    impl Drop for ObservedSyntheticCapturer {
        fn drop(&mut self) {
            let _ = self.dropped.send(());
        }
    }

    struct CaptureSignals {
        captured: mpsc::Receiver<String>,
        dropped: mpsc::Receiver<()>,
    }

    impl CaptureSignals {
        fn wait_for_frame(&self) {
            // Capture notifies while the pipeline lock is held. The subsequent
            // IPC getter acquires that same lock after preview publication.
            assert_eq!(
                self.captured
                    .recv_timeout(Duration::from_secs(5))
                    .expect("synthetic worker captured a frame"),
                "lanvox-screen-share"
            );
        }

        fn assert_dropped(&self) {
            self.dropped
                .try_recv()
                .expect("capturer released synchronously after worker join");
        }
    }

    fn start_synthetic_share(
        state: &AppState,
        id: &str,
        width: u16,
        height: u16,
        fps: u8,
    ) -> (VideoTelemetry, CaptureSignals) {
        let (captured_tx, captured_rx) = mpsc::sync_channel(1);
        let (dropped_tx, dropped_rx) = mpsc::channel();
        let descriptor = CaptureSourceDescriptor {
            id: id.into(),
            title: "Synthetic screen".into(),
            kind: CaptureSourceKind::Window,
            width: u32::from(width),
            height: u32::from(height),
            is_primary: false,
            source: CaptureSource::Window {
                hwnd: 1,
                title: "Synthetic screen".into(),
            },
        };
        let capturer = ObservedSyntheticCapturer {
            inner: SyntheticCapturer::new(u32::from(width), u32::from(height)).unwrap(),
            captured: captured_tx,
            dropped: dropped_tx,
        };
        let telemetry = state
            .screen_share
            .lock()
            .unwrap()
            .start_with_capturer(
                &descriptor,
                Box::new(capturer),
                screen_share_encoder_config(width, height, fps),
            )
            .expect("start synthetic share");
        (
            telemetry,
            CaptureSignals {
                captured: captured_rx,
                dropped: dropped_rx,
            },
        )
    }

    #[test]
    fn base64_matches_rfc4648_vectors_and_standard_binary_alphabet() {
        let cases: &[(&[u8], &str)] = &[
            (b"", ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (&[0xff], "/w=="),
            (&[0xff, 0xee], "/+4="),
            (&[0xfb, 0xff, 0xff], "+///"),
        ];
        for &(input, expected) in cases {
            assert_eq!(encode_base64(input), expected);
            assert_eq!(decode_test_base64(expected), input);
        }
    }

    #[test]
    fn base64_round_trips_all_bytes_and_tail_lengths() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        for length in 0..=bytes.len() {
            let encoded = encode_base64(&bytes[..length]);
            assert_eq!(encoded.len(), length.div_ceil(3) * 4);
            assert_eq!(decode_test_base64(&encoded), bytes[..length]);
        }
    }

    #[test]
    fn screen_share_config_clamps_limits_and_uses_screen_codec() {
        for (width, height, fps, expected) in [
            (0, 0, 0, (160, 90, 1)),
            (159, 89, u8::MAX, (160, 90, 60)),
            (160, 90, 1, (160, 90, 1)),
            (800, 450, 30, (800, 450, 30)),
            (1920, 1080, 60, (1920, 1080, 60)),
            (u16::MAX, u16::MAX, u8::MAX, (1920, 1080, 60)),
        ] {
            let config = screen_share_encoder_config(width, height, fps);
            assert_eq!((config.width, config.height, config.target_fps), expected);
            assert_eq!(config.preferred_codecs, [VideoCodec::LanVoxScreen]);
            assert_eq!(config.max_bitrate_kbps, 8_000);
            assert_eq!(config.max_b_frames, 0);
            assert!(config.intra_refresh);
            assert!(!config.hdr_to_sdr_tonemap);
        }
    }

    #[test]
    fn video_preview_dto_serializes_and_deserializes_frontend_contract() {
        let frame = VideoPreviewFrameDto {
            width: 1,
            height: 1,
            timestamp_us: 123,
            rgba_base64: encode_base64(&[0, 1, 2, 255]),
        };
        let expected = serde_json::json!({
            "width": 1,
            "height": 1,
            "timestamp_us": 123,
            "rgba_base64": "AAEC/w==",
        });
        assert_eq!(serde_json::to_value(frame.clone()).unwrap(), expected);
        let restored: VideoPreviewFrameDto = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), expected);
    }

    #[test]
    fn idle_screen_share_commands_return_defaults_and_no_preview() {
        let state = AppState::default();
        assert_eq!(state.get_video_telemetry(), VideoTelemetry::default());
        assert!(state.get_video_preview_frame().is_none());
        assert_eq!(state.stop_screen_share(), VideoTelemetry::default());
    }

    #[test]
    fn synthetic_screen_share_lifecycle_captures_downscales_and_stops_cleanly() {
        let state = AppState::default();
        let (initial, signals) = start_synthetic_share(&state, "synthetic:lifecycle", 800, 450, 1);
        assert!(initial.active);
        assert_eq!(initial.source_id.as_deref(), Some("synthetic:lifecycle"));
        assert_eq!(initial.source_title.as_deref(), Some("Synthetic screen"));
        assert_eq!(initial.target_fps, 1);
        assert_eq!(initial.encoded_frames, 0);
        signals.wait_for_frame();

        let telemetry = state.get_video_telemetry();
        assert!(telemetry.active);
        assert_eq!((telemetry.width, telemetry.height), (800, 450));
        assert!(telemetry.encoded_frames >= 1);
        assert!(telemetry.packets_sent > 0);
        assert!(telemetry.keyframes_sent > 0);
        assert!(telemetry.last_error.is_none());
        let preview = state.get_video_preview_frame().expect("captured preview");
        assert_eq!((preview.width, preview.height), (640, 360));
        let rgba = decode_test_base64(&preview.rgba_base64);
        assert_eq!(rgba.len(), (preview.width * preview.height * 4) as usize);
        assert!(rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));

        let stopped = state.stop_screen_share();
        assert!(!stopped.active);
        assert_eq!(stopped.source_id, initial.source_id);
        assert!(stopped.encoded_frames >= telemetry.encoded_frames);
        assert_eq!(stopped.actual_fps, 0.0);
        assert_eq!(stopped.bitrate_kbps, 0);
        signals.assert_dropped();
        assert!(state.get_video_preview_frame().is_none());
        assert_eq!(state.get_video_telemetry(), VideoTelemetry::default());
        assert_eq!(state.stop_screen_share(), VideoTelemetry::default());
    }

    #[test]
    fn replacing_screen_share_joins_previous_worker_and_clears_old_preview() {
        let state = AppState::default();
        let (_, first) = start_synthetic_share(&state, "synthetic:first", 800, 450, 1);
        first.wait_for_frame();
        let (_, second) = start_synthetic_share(&state, "synthetic:second", 160, 90, 1);
        first.assert_dropped();
        second.wait_for_frame();
        assert_eq!(
            state.get_video_telemetry().source_id.as_deref(),
            Some("synthetic:second")
        );
        let preview = state.get_video_preview_frame().unwrap();
        assert_eq!((preview.width, preview.height), (160, 90));
        assert_eq!(decode_test_base64(&preview.rgba_base64).len(), 160 * 90 * 4);
        state.stop_screen_share();
        second.assert_dropped();
    }

    #[test]
    fn missing_capture_source_stops_existing_worker_before_returning_error() {
        let state = AppState::default();
        let (_, signals) = start_synthetic_share(&state, "synthetic:old", 160, 90, 1);
        signals.wait_for_frame();
        assert_eq!(
            state
                .start_screen_share("missing:synthetic-source", 800, 450, 30)
                .unwrap_err(),
            "capture source not found: missing:synthetic-source"
        );
        signals.assert_dropped();
        assert_eq!(state.get_video_telemetry(), VideoTelemetry::default());
        assert!(state.get_video_preview_frame().is_none());
    }

    #[test]
    fn dropping_app_state_joins_active_screen_share_worker() {
        let state = AppState::default();
        let (_, signals) = start_synthetic_share(&state, "synthetic:drop", 160, 90, 1);
        signals.wait_for_frame();
        drop(state);
        signals.assert_dropped();
    }

    struct FailedCapturer(mpsc::SyncSender<()>);

    impl FrameCapturer for FailedCapturer {
        fn capture_frame(&mut self) -> Result<CapturedFrame, VideoError> {
            let _ = self.0.try_send(());
            Err(VideoError::CaptureFailed("injected capture failure".into()))
        }
    }

    #[test]
    fn worker_reports_capture_errors_without_publishing_preview() {
        let state = AppState::default();
        let (captured_tx, captured_rx) = mpsc::sync_channel(1);
        let descriptor = CaptureSourceDescriptor {
            id: "synthetic:failure".into(),
            title: "Failed screen".into(),
            kind: CaptureSourceKind::Window,
            width: 160,
            height: 90,
            is_primary: false,
            source: CaptureSource::Window {
                hwnd: 1,
                title: "Failed screen".into(),
            },
        };
        state
            .screen_share
            .lock()
            .unwrap()
            .start_with_capturer(
                &descriptor,
                Box::new(FailedCapturer(captured_tx)),
                screen_share_encoder_config(160, 90, 1),
            )
            .unwrap();
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let telemetry = state.get_video_telemetry();
        assert_eq!(telemetry.encoded_frames, 0);
        assert!(telemetry.dropped_frames >= 1);
        assert_eq!(
            telemetry.last_error.as_deref(),
            Some("screen capture failed: injected capture failure")
        );
        assert!(state.get_video_preview_frame().is_none());
        assert!(!state.stop_screen_share().active);
    }

    #[test]
    fn audio_devices_serialize_frontend_contract() {
        let devices = [
            AudioDeviceInfo {
                id: "input:0:Microphone".into(),
                name: "Microphone".into(),
                is_default: true,
                is_input: true,
            },
            AudioDeviceInfo {
                id: "output:1:Headphones".into(),
                name: "Headphones".into(),
                is_default: false,
                is_input: false,
            },
        ];
        assert_eq!(
            serde_json::to_value(devices).expect("serialize audio devices"),
            serde_json::json!([
                {
                    "id": "input:0:Microphone",
                    "name": "Microphone",
                    "is_default": true,
                    "is_input": true,
                },
                {
                    "id": "output:1:Headphones",
                    "name": "Headphones",
                    "is_default": false,
                    "is_input": false,
                },
            ])
        );
    }

    #[test]
    fn idle_audio_telemetry_serializes_frontend_contract() {
        let engine = LanVoxEngine::default();
        assert_eq!(
            serde_json::to_value(engine.audio_telemetry()).expect("serialize idle telemetry"),
            serde_json::json!({
                "microphone": { "rms": 0.0, "dbfs": -120.0, "speaking": false },
                "peers": {},
                "encoded_frames": 0,
                "dtx_suppressed_frames": 0,
                "agc_gain_db": 0.0,
                "dropped_outgoing": 0,
                "running": false,
                "last_device_error": null,
            })
        );
    }

    #[test]
    fn audio_telemetry_serializes_peers_and_device_errors() {
        let expected = serde_json::json!({
            "microphone": { "rms": 0.25, "dbfs": -12.0, "speaking": true },
            "peers": {
                "peer-a": {
                    "jitter": {
                        "received": 12,
                        "lost": 1,
                        "out_of_order": 2,
                        "duplicates": 3,
                        "late": 4,
                        "discarded": 5,
                        "concealed": 6,
                        "buffered_frames": 3,
                        "current_depth_ms": 60,
                        "target_depth_ms": 40,
                        "jitter_ms": 2.5,
                    },
                    "loss_ratio": 0.25,
                    "volume_percent": 150,
                    "decode_errors": 2,
                },
            },
            "encoded_frames": 42,
            "dtx_suppressed_frames": 7,
            "agc_gain_db": -3.5,
            "dropped_outgoing": 3,
            "running": true,
            "last_device_error": "device disconnected",
        });
        let telemetry: AudioTelemetry =
            serde_json::from_value(expected.clone()).expect("parse populated audio telemetry");
        assert_eq!(
            serde_json::to_value(telemetry).expect("serialize populated audio telemetry"),
            expected
        );
    }

    #[test]
    fn audio_device_selection_normalizes_defaults_and_preserves_ids() {
        let state = AppState::default();

        state.select_audio_devices(Some("default".into()), Some(String::new()));
        assert_eq!(state.engine.selected_audio_devices(), (None, None));

        state.select_audio_devices(
            Some("input:usb-microphone".into()),
            Some("output:usb-headphones".into()),
        );
        assert_eq!(
            state.engine.selected_audio_devices(),
            (
                Some("input:usb-microphone".into()),
                Some("output:usb-headphones".into()),
            )
        );
        let snapshot = state.engine.snapshot();
        assert!(snapshot.local_endpoint.is_none());
        assert!(snapshot.ticket.is_none());
    }

    #[test]
    fn audio_dsp_options_delegate_without_starting_a_room() {
        let state = AppState::default();
        state.set_audio_dsp_options(false, false);

        let snapshot = state.engine.snapshot();
        assert!(!snapshot.audio.agc_enabled);
        assert!(!snapshot.audio.dtx_enabled);
        assert!(snapshot.local_endpoint.is_none());
        assert!(snapshot.ticket.is_none());
    }

    #[test]
    fn video_capabilities_and_capture_sources_serialize_frontend_contract() {
        let capabilities = serde_json::to_value(probe_video_capabilities())
            .expect("serialize video capabilities");
        let mut capability_fields: Vec<_> = capabilities
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        capability_fields.sort_unstable();
        assert_eq!(
            capability_fields,
            [
                "capture_backends",
                "encoder_backends",
                "max_fps",
                "os",
                "supported_codecs",
                "supports_process_loopback",
                "supports_wgc",
            ]
        );

        let source = lanvox_video::CaptureSourceDescriptor {
            id: "window:1".into(),
            kind: lanvox_video::CaptureSourceKind::Window,
            title: "Test window".into(),
            width: 1280,
            height: 720,
            is_primary: false,
            source: lanvox_video::CaptureSource::Window {
                hwnd: 1,
                title: "Test window".into(),
            },
        };
        let source_json = serde_json::to_value(source).expect("serialize capture source");
        let mut source_fields: Vec<_> = source_json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        source_fields.sort_unstable();
        assert_eq!(
            source_fields,
            ["height", "id", "is_primary", "kind", "source", "title", "width"]
        );
    }

    #[test]
    fn input_gain_clamps_and_delegates_without_starting_a_room() {
        // Use the same setter as the IPC command, without a Tauri app or network session.
        let state = AppState::default();
        let before = state.engine.snapshot();
        for (requested, expected) in [
            (0, 0),
            (1, 1),
            (100, 100),
            (199, 199),
            (200, 200),
            (201, 200),
            (u16::MAX, 200),
        ] {
            assert_eq!(state.set_input_gain(requested), expected);
        }
        assert!(before.local_endpoint.is_none());
        assert!(before.ticket.is_none());
        assert_eq!(state.engine.snapshot(), before);
        assert_eq!(state.engine.audio_telemetry(), AudioTelemetry::default());
    }

    #[test]
    fn peer_volume_clamps_and_delegates_without_starting_a_room() {
        let state = AppState::default();
        let before = state.engine.snapshot();
        for peer_id in ["peer-a", "peer-b"] {
            for (requested, expected) in [
                (0, 0),
                (1, 1),
                (100, 100),
                (199, 199),
                (200, 200),
                (201, 200),
                (u16::MAX, 200),
            ] {
                assert_eq!(state.set_peer_volume(peer_id, requested), expected);
            }
        }
        assert!(before.local_endpoint.is_none());
        assert!(before.ticket.is_none());
        assert_eq!(state.engine.snapshot(), before);
        assert_eq!(state.engine.audio_telemetry(), AudioTelemetry::default());
    }

    #[test]
    fn platform_info_matches_compilation_target() {
        let info = get_platform_info();
        assert_eq!(info.os, std::env::consts::OS);
        assert_eq!(info.arch, std::env::consts::ARCH);
        assert_eq!(
            info.is_mobile,
            cfg!(any(target_os = "android", target_os = "ios"))
        );
        assert!(!info.supports_tun_mode);
    }

    #[test]
    fn platform_info_serializes_frontend_contract() {
        let json = serde_json::to_value(get_platform_info()).expect("serialize platform info");
        assert_eq!(
            json,
            serde_json::json!({
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "is_mobile": cfg!(mobile),
                "supports_tun_mode": false,
            })
        );
    }

    #[test]
    fn config_allows_narrow_windows_and_self_hosted_servers() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("parse Tauri config");
        let window = &config["app"]["windows"][0];
        assert_eq!(window["minWidth"], 380);
        assert_eq!(window["minHeight"], 600);
        assert!(window["width"].as_u64().unwrap() >= 380);
        assert!(window["height"].as_u64().unwrap() >= 600);

        let csp = config["app"]["security"]["csp"].as_str().unwrap();
        let connect_src = csp
            .split(';')
            .find_map(|directive| directive.trim().strip_prefix("connect-src "))
            .expect("connect-src directive");
        let sources: Vec<_> = connect_src.split_whitespace().collect();
        for source in [
            "'self'",
            "ipc:",
            "http://ipc.localhost",
            "http:",
            "https:",
            "ws:",
            "wss:",
        ] {
            assert!(
                sources.contains(&source),
                "missing connect source: {source}"
            );
        }
    }

    #[test]
    fn snapshot_dto_matches_frontend_contract() {
        let engine = LanVoxEngine::default();
        let dto = RoomSnapshotDto::from(engine.snapshot());
        let json = serde_json::to_value(&dto).expect("serialize dto");
        let mut fields: Vec<_> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "connected",
                "deafened",
                "listen_urls",
                "local_peer_id",
                "local_virtual_addr",
                "logs",
                "mode",
                "muted",
                "noise_suppression",
                "peers",
                "privilege_mode",
                "room_name",
                "ticket_uri",
                "topology_mode",
                "topology_reason",
            ]
        );
        assert_eq!(json["connected"], false);
        assert_eq!(json["mode"], "easytier");
        assert_eq!(json["privilege_mode"], "UserspaceNoTun");
        assert_eq!(json["topology_mode"], "MeshDirect");
        assert_eq!(json["noise_suppression"], "RnNoise");
        assert!(json["peers"].is_array());
        assert!(json["logs"].is_array());
    }
}
