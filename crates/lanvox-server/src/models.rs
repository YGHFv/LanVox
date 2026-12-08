use lanvox_proto::NetworkMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Member,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EasyTierNodeRole {
    Mesh,
    Relay,
    #[default]
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EasyTierNodeGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub role: EasyTierNodeRole,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_priority")]
    pub priority: u16,
    pub nodes: Vec<String>,
    #[serde(default)]
    pub updated_at: u64,
}

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn default_priority() -> u16 {
    100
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
    #[serde(default)]
    pub assist_easy_tier_nodes: Vec<String>,
    #[serde(default)]
    pub easy_tier_node_groups: Vec<EasyTierNodeGroup>,
    pub assist_tailscale_control_url: String,
    pub sfu_endpoint: String,
    /// Authenticated packet relay, independent from the legacy SFU listener.
    pub relay_v2_endpoint: String,
    pub lobby_rooms: Vec<LobbyRoom>,
    pub simulated: bool,
}

/// An opaque, client-verified voice binding published by an authenticated member.
/// The server authenticates the publisher, not the payload's certificate or MAC.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomPeerAnnouncement {
    pub username: String,
    pub display_name: String,
    pub peer_id: String,
    pub payload: serde_json::Value,
    /// Server publication time in Unix milliseconds.
    pub updated_at: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomAnnouncements {
    pub room_id: String,
    pub announcements: Vec<RoomPeerAnnouncement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ipv6AssistHelper {
    pub username: String,
    pub display_name: String,
    pub peer_id: String,
    pub ipv6_urls: Vec<String>,
    pub relay_capable: bool,
    /// Server publication time in Unix milliseconds.
    pub updated_at: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomIpv6AssistPool {
    pub room_id: String,
    pub helpers: Vec<Ipv6AssistHelper>,
}

/// Lightweight invalidations: clients refetch their session, rooms or room pools.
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
    AnnouncementsUpdated {
        revision: u64,
        #[serde(rename = "roomId")]
        room_id: String,
    },
    Ipv6AssistUpdated {
        revision: u64,
        #[serde(rename = "roomId")]
        room_id: String,
    },
}

impl ServerEvent {
    pub(crate) fn event_name(&self) -> &'static str {
        match self {
            Self::Connected { .. } => "connected",
            Self::RoomsUpdated { .. } => "rooms_updated",
            Self::AnnouncementsUpdated { .. } => "announcements_updated",
            Self::Ipv6AssistUpdated { .. } => "ipv6_assist_updated",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerHealth {
    pub status: String,
    pub version: String,
    pub room_count: usize,
    pub account_count: usize,
    pub assist_easy_tier_relay: String,
    pub assist_easy_tier_node_count: usize,
    pub easy_tier_group_count: usize,
    pub active_easy_tier_group_count: usize,
    pub assist_tailscale_control_url: String,
    pub sfu_endpoint: String,
    pub relay_v2_endpoint: String,
    pub admin_web_enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminAccountSummary {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub owned_room_count: usize,
    pub member_room_count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminOverview {
    pub health: ServerHealth,
    pub server_url: String,
    pub relay_v2_endpoint: String,
    pub sfu_endpoint: String,
    pub assist_tailscale_control_url: String,
    pub token_ttl_seconds: u64,
    pub revision: u64,
    pub uptime_seconds: u64,
    pub active_easy_tier_nodes: Vec<String>,
    pub easy_tier_node_groups: Vec<EasyTierNodeGroup>,
    pub env_seed_groups: Vec<EasyTierNodeGroup>,
    pub easytier_groups_customized: bool,
    pub accounts: Vec<AdminAccountSummary>,
    pub rooms: Vec<LobbyRoom>,
    pub online_member_count: usize,
    pub total_member_count: usize,
}
