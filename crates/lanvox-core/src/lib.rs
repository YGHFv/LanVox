pub mod topology;

use std::collections::BTreeMap;
use std::sync::Arc;

use lanvox_audio::AudioPipelineConfig;
use lanvox_net::{LocalEndpoint, NetError, NetworkAdapter};
use lanvox_proto::{PeerMemberState, RoomTicket};
use lanvox_transport::TransportConfig;
use lanvox_video::VideoEncoderConfig;
use thiserror::Error;
use tokio::sync::RwLock;
use tracing::info;

pub use topology::{MediaTopology, TopologyDecision, TopologyPlanner};

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("network error: {0}")]
    Net(#[from] NetError),
    #[error("not currently in a room")]
    NotInRoom,
}

#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    pub audio: AudioPipelineConfig,
    pub video: VideoEncoderConfig,
    pub transport: TransportConfig,
}

#[derive(Debug, Default)]
pub struct RoomState {
    pub members: BTreeMap<String, PeerMemberState>,
    pub active_topology: MediaTopology,
}

impl RoomState {
    /// 基于 LWW 逻辑时钟合并去中心化成员状态（防乱序覆盖）
    pub fn merge_member_state(&mut self, incoming: PeerMemberState) -> bool {
        match self.members.get(&incoming.peer_id) {
            Some(existing) if existing.state_version >= incoming.state_version => false,
            _ => {
                self.members.insert(incoming.peer_id.clone(), incoming);
                true
            }
        }
    }
}

pub struct LanVoxEngine {
    adapter: Arc<dyn NetworkAdapter>,
    config: EngineConfig,
    endpoint: RwLock<Option<LocalEndpoint>>,
    room_state: RwLock<RoomState>,
}

impl LanVoxEngine {
    pub fn new(adapter: Arc<dyn NetworkAdapter>, config: EngineConfig) -> Self {
        Self {
            adapter,
            config,
            endpoint: RwLock::new(None),
            room_state: RwLock::new(RoomState::default()),
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub async fn join_room(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, CoreError> {
        let ep = self.adapter.connect(ticket).await?;
        info!(
            room = %ticket.room_name,
            peer_id = %ep.peer_id,
            mode = ?ep.mode,
            "joined LanVox room"
        );
        *self.endpoint.write().await = Some(ep.clone());
        Ok(ep)
    }

    pub async fn leave_room(&self) -> Result<(), CoreError> {
        self.adapter.disconnect().await?;
        *self.endpoint.write().await = None;
        self.room_state.write().await.members.clear();
        Ok(())
    }

    pub async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        self.endpoint.read().await.clone()
    }
}
