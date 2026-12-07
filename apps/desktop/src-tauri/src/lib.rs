use std::sync::Arc;

use lanvox_core::{
    AudioDeviceInfo, AudioTelemetry, LanVoxEngine, MediaTopology, NoiseSuppressionMode,
    RoomSnapshot,
};
use lanvox_net::TunnelPrivilegeMode;
use lanvox_proto::NetworkMode;
use serde::Serialize;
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

struct AppState {
    engine: Arc<LanVoxEngine>,
}

fn normalize_audio_device_id(device_id: Option<String>) -> Option<String> {
    device_id.filter(|id| !id.is_empty() && id != "default")
}

impl AppState {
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let engine = Arc::new(LanVoxEngine::default());

    tauri::Builder::default()
        .manage(AppState {
            engine: engine.clone(),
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running LanVox desktop application");
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let state = AppState {
            engine: Arc::new(LanVoxEngine::default()),
        };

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
        let state = AppState {
            engine: Arc::new(LanVoxEngine::default()),
        };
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
        let state = AppState {
            engine: Arc::new(LanVoxEngine::default()),
        };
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
        let state = AppState {
            engine: Arc::new(LanVoxEngine::default()),
        };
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
