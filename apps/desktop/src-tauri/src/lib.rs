use std::sync::Arc;

use lanvox_core::{LanVoxEngine, MediaTopology, NoiseSuppressionMode, RoomSnapshot};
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

struct AppState {
    engine: Arc<LanVoxEngine>,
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
    state
        .engine
        .leave_room()
        .await
        .map_err(|e| e.to_string())?;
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running LanVox desktop application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_dto_matches_frontend_contract() {
        let engine = LanVoxEngine::default();
        let dto = RoomSnapshotDto::from(engine.snapshot());
        let json = serde_json::to_value(&dto).expect("serialize dto");
        assert_eq!(json["connected"], false);
        assert_eq!(json["mode"], "easytier");
        assert_eq!(json["privilege_mode"], "UserspaceNoTun");
        assert_eq!(json["topology_mode"], "MeshDirect");
        assert_eq!(json["noise_suppression"], "RnNoise");
        assert!(json["peers"].is_array());
        assert!(json["logs"].is_array());
    }
}
