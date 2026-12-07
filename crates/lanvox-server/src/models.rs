use lanvox_proto::NetworkMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Member,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    /// Unix time in milliseconds, matching JavaScript's Date.now().
    pub logged_in_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomMember {
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub online: bool,
    pub invited_by: Option<String>,
    pub joined_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LobbyRoom {
    pub room_id: String,
    pub room_name: String,
    pub mode: NetworkMode,
    pub host_name: String,
    /// Concurrent online capacity; remembered offline members do not occupy seats.
    pub max_members: u16,
    pub ticket_uri: String,
    pub assisted_relay: bool,
    pub persistent: bool,
    pub members: Vec<RoomMember>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSession {
    /// Only registration/login issue a token. /auth/me never renews it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub token_type: String,
    pub expires_at: u64,
    pub server_url: String,
    pub account: Account,
    pub assist_easy_tier_relay: String,
    pub assist_tailscale_control_url: String,
    pub sfu_endpoint: String,
    pub lobby_rooms: Vec<LobbyRoom>,
    pub simulated: bool,
}

/// Lightweight invalidations: clients refetch their session or room list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Connected {
        revision: u64,
    },
    RoomsUpdated {
        revision: u64,
        /// Omitted when a profile change or resynchronization affects all rooms.
        #[serde(rename = "roomId", skip_serializing_if = "Option::is_none")]
        room_id: Option<String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerHealth {
    pub status: String,
    pub room_count: usize,
    pub account_count: usize,
    pub assist_easy_tier_relay: String,
    pub assist_tailscale_control_url: String,
    pub sfu_endpoint: String,
}
