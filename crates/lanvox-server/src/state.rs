use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    net::{Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use lanvox_proto::{NetworkMode, RoomTicket};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, Mutex, OwnedMutexGuard, Semaphore};

use crate::{
    auth::{self, Authenticated},
    error::ApiError,
    models::{
        default_priority, default_true, Account, AdminAccountSummary, AdminOverview,
        EasyTierNodeGroup, EasyTierNodeRole, Ipv6AssistHelper, LobbyRoom, Role, RoomAnnouncements,
        RoomIpv6AssistPool, RoomMember, RoomPeerAnnouncement, ServerEvent, ServerHealth,
        ServerSession,
    },
};

const STATE_FILE: &str = "state.json";
const SCHEMA_VERSION: u32 = 1;
pub const MAX_ANNOUNCEMENT_PAYLOAD_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub server_url: String,
    /// Empty means disabled/unconfigured. This API does not launch a relay or SFU.
    pub assist_easytier_relay: String,
    pub assist_easytier_groups: Vec<EasyTierNodeGroup>,
    pub assist_tailscale_control_url: String,
    pub sfu_endpoint: String,
    /// Explicit LVSF v2 endpoint; empty disables provisioned Docker relay rooms.
    pub relay_v2_endpoint: String,
    pub token_ttl: Duration,
    /// Additional browser origins beyond Tauri and loopback development servers.
    pub allowed_origins: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_url: "http://localhost:19443".into(),
            assist_easytier_relay: String::new(),
            assist_easytier_groups: Vec::new(),
            assist_tailscale_control_url: String::new(),
            sfu_endpoint: String::new(),
            relay_v2_endpoint: String::new(),
            token_ttl: Duration::from_secs(3600),
            allowed_origins: Vec::new(),
        }
    }
}

impl ServerConfig {
    pub fn effective_seed_groups(&self) -> Vec<EasyTierNodeGroup> {
        let mut groups = self.assist_easytier_groups.clone();
        if groups.is_empty() && !self.assist_easytier_relay.is_empty() {
            groups =
                build_env_easytier_groups(&self.assist_easytier_relay, "", "").unwrap_or_default();
        }
        sort_easytier_groups(&mut groups);
        groups
    }

    fn validate(&mut self) -> io::Result<()> {
        self.server_url = self.server_url.trim().trim_end_matches('/').to_owned();
        let uri = self
            .server_url
            .parse::<axum::http::Uri>()
            .map_err(invalid_data)?;
        if !matches!(uri.scheme_str(), Some("http" | "https"))
            || uri.authority().is_none()
            || self.token_ttl < Duration::from_secs(1)
            || self.token_ttl > Duration::from_secs(86_400)
        {
            return Err(invalid_data(
                "Use an HTTP(S) server URL and a token TTL of 1-86400 seconds.",
            ));
        }
        for endpoint in [
            &self.server_url,
            &self.assist_easytier_relay,
            &self.assist_tailscale_control_url,
            &self.sfu_endpoint,
            &self.relay_v2_endpoint,
        ] {
            if endpoint.len() > 2048 || endpoint.chars().any(char::is_control) {
                return Err(invalid_data(
                    "Endpoint configuration is too long or contains control characters.",
                ));
            }
        }
        if !self.assist_easytier_relay.trim().is_empty() {
            self.assist_easytier_relay = validate_easytier_node_url(&self.assist_easytier_relay)
                .ok_or_else(|| invalid_data("Invalid EasyTier relay URL."))?;
        } else {
            self.assist_easytier_relay.clear();
        }
        if self.assist_easytier_groups.is_empty() {
            self.assist_easytier_groups =
                build_env_easytier_groups(&self.assist_easytier_relay, "", "")?;
        } else {
            self.assist_easytier_groups =
                normalize_easytier_groups(self.assist_easytier_groups.clone())
                    .map_err(|error| invalid_data(error.message))?;
        }
        if !self.relay_v2_endpoint.is_empty() {
            let authority = self
                .relay_v2_endpoint
                .parse::<axum::http::uri::Authority>()
                .map_err(|_| invalid_data("v2 relay endpoint requires host:port or [IPv6]:port"))?;
            if authority.port_u16().is_none_or(|port| port == 0)
                || authority.host().is_empty()
                || self.relay_v2_endpoint.contains('@')
                || self.relay_v2_endpoint == self.sfu_endpoint
            {
                return Err(invalid_data(
                    "v2 relay requires a distinct explicit nonzero host:port endpoint",
                ));
            }
        }
        Ok(())
    }
}

const MAX_EASYTIER_GROUPS: usize = 64;
const MAX_EASYTIER_GROUP_NODES: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EasyTierGroupInput {
    pub id: Option<String>,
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
}

impl EasyTierGroupInput {
    fn into_group(self, id: String, updated_at: u64) -> Result<EasyTierNodeGroup, ApiError> {
        normalize_easytier_group(EasyTierNodeGroup {
            id,
            name: self.name,
            region: self.region,
            description: self.description,
            role: self.role,
            enabled: self.enabled,
            priority: self.priority,
            nodes: self.nodes,
            updated_at,
        })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct EasyTierGroupPatch {
    pub name: Option<String>,
    pub region: Option<String>,
    pub description: Option<String>,
    pub role: Option<EasyTierNodeRole>,
    pub enabled: Option<bool>,
    pub priority: Option<u16>,
    pub nodes: Option<Vec<String>>,
}

/// Parse only a bounded endpoint grammar; no credentials, paths, escapes or queries.
/// A single trailing slash is accepted and removed from the canonical endpoint.
pub fn validate_easytier_node_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > 256
        || raw
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || raw.contains(['@', '?', '#'])
    {
        return None;
    }
    let (scheme, authority) = raw.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "tcp" | "udp" | "wg" | "quic" | "ws" | "wss"
    ) {
        return None;
    }
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    let (host, port) = if let Some(ipv6) = authority.strip_prefix('[') {
        let (address, port) = ipv6.split_once("]:")?;
        let address: Ipv6Addr = address.parse().ok()?;
        (format!("[{address}]"), port)
    } else {
        let (host, port) = authority.split_once(':')?;
        if host.is_empty() || host.len() > 253 {
            return None;
        }
        let host = if let Ok(address) = host.parse::<Ipv4Addr>() {
            address.to_string()
        } else {
            // DNS names are ASCII and label-bounded; percent escapes and numeric
            // IPv4 lookalikes must not acquire different meanings in client parsers.
            let dns = host.strip_suffix('.').unwrap_or(host);
            if dns.is_empty()
                || dns
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.')
                || dns.split('.').any(|label| {
                    label.is_empty()
                        || label.len() > 63
                        || label.starts_with('-')
                        || label.ends_with('-')
                        || !label
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                })
            {
                return None;
            }
            host.to_ascii_lowercase()
        };
        (host, port)
    };
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    (port != 0).then(|| format!("{scheme}://{host}:{port}"))
}

pub fn parse_easytier_node_groups_env(raw: &str) -> io::Result<Vec<EasyTierNodeGroup>> {
    let raw = raw.trim();
    let inputs: Vec<EasyTierGroupInput> = if raw.is_empty() {
        Vec::new()
    } else if raw.starts_with('[') {
        serde_json::from_str(raw).map_err(invalid_data)?
    } else {
        raw.split([';', '\n'])
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .enumerate()
            .map(|(index, segment)| {
                let (label, nodes) = segment.split_once('=').ok_or_else(|| {
                    invalid_data("EasyTier groups require Name[|Region[|Role]]=url1,url2.")
                })?;
                let fields: Vec<_> = label.split('|').map(str::trim).collect();
                if fields.len() > 3 {
                    return Err(invalid_data("Too many EasyTier group label fields."));
                }
                let role = match fields.get(2).copied().unwrap_or("both") {
                    "mesh" => EasyTierNodeRole::Mesh,
                    "relay" => EasyTierNodeRole::Relay,
                    "both" => EasyTierNodeRole::Both,
                    _ => return Err(invalid_data("EasyTier role must be mesh, relay or both.")),
                };
                Ok(EasyTierGroupInput {
                    id: None,
                    name: fields[0].to_owned(),
                    region: fields.get(1).copied().unwrap_or("").to_owned(),
                    description: String::new(),
                    role,
                    enabled: true,
                    priority: u16::try_from((index + 1) * 10).map_err(invalid_data)?,
                    nodes: nodes
                        .split(',')
                        .map(|node| node.trim().to_owned())
                        .collect(),
                })
            })
            .collect::<io::Result<_>>()?
    };
    if inputs.len() > MAX_EASYTIER_GROUPS {
        return Err(invalid_data("At most 64 EasyTier groups are allowed."));
    }
    let groups = inputs
        .into_iter()
        .enumerate()
        .map(|(index, input)| {
            input
                .into_group(format!("env-group-{}", index + 1), 0)
                .map_err(|error| invalid_data(error.message))
        })
        .collect::<io::Result<_>>()?;
    normalize_easytier_groups(groups).map_err(|error| invalid_data(error.message))
}

pub fn build_env_easytier_groups(
    single_relay: &str,
    multi_relays: &str,
    groups_raw: &str,
) -> io::Result<Vec<EasyTierNodeGroup>> {
    let mut groups = parse_easytier_node_groups_env(groups_raw)?;
    let mut seen: HashSet<_> = groups
        .iter()
        .flat_map(|group| group.nodes.clone())
        .collect();
    let mut nodes = Vec::new();
    for raw in multi_relays
        .split([',', ';', '\n'])
        .chain(std::iter::once(single_relay))
    {
        if raw.trim().is_empty() {
            continue;
        }
        let node = validate_easytier_node_url(raw)
            .ok_or_else(|| invalid_data("Invalid EasyTier relay URL."))?;
        if seen.insert(node.clone()) {
            nodes.push(node);
        }
    }
    if !nodes.is_empty() {
        groups.push(EasyTierNodeGroup {
            id: "env-default".into(),
            name: "默认 EasyTier 节点组".into(),
            region: String::new(),
            description: String::new(),
            role: EasyTierNodeRole::Both,
            enabled: true,
            priority: 100,
            nodes,
            updated_at: 0,
        });
    }
    normalize_easytier_groups(groups).map_err(|error| invalid_data(error.message))
}

fn normalize_easytier_group(mut group: EasyTierNodeGroup) -> Result<EasyTierNodeGroup, ApiError> {
    if group.id.is_empty()
        || group.id.len() > 96
        || !group
            .id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(ApiError::bad_request(
            "Group id requires 1-96 ASCII letters, digits, hyphens or underscores.",
        ));
    }
    group.name = clean_name(&group.name, 80, "Group name")?;
    for (field, value, limit) in [
        ("Region", &mut group.region, 64),
        ("Description", &mut group.description, 512),
    ] {
        *value = value.trim().to_owned();
        if value.chars().count() > limit || value.chars().any(char::is_control) {
            return Err(ApiError::bad_request(format!(
                "{field} must contain at most {limit} characters without control characters."
            )));
        }
    }
    if !(1..=MAX_EASYTIER_GROUP_NODES).contains(&group.nodes.len()) {
        return Err(ApiError::bad_request(
            "Group nodes must contain 1-64 EasyTier URLs.",
        ));
    }
    let mut seen = HashSet::new();
    let mut nodes = Vec::new();
    for node in &group.nodes {
        let node = validate_easytier_node_url(node).ok_or_else(|| {
            ApiError::bad_request(
                "Invalid EasyTier node URL; use scheme://host:port or scheme://[IPv6]:port.",
            )
        })?;
        if seen.insert(node.clone()) {
            nodes.push(node);
        }
    }
    group.nodes = nodes;
    Ok(group)
}

fn normalize_easytier_groups(
    groups: Vec<EasyTierNodeGroup>,
) -> Result<Vec<EasyTierNodeGroup>, ApiError> {
    if groups.len() > MAX_EASYTIER_GROUPS {
        return Err(ApiError::bad_request(
            "At most 64 EasyTier groups are allowed.",
        ));
    }
    let mut ids = HashSet::new();
    let mut groups = groups
        .into_iter()
        .map(|group| {
            let group = normalize_easytier_group(group)?;
            if !ids.insert(group.id.clone()) {
                return Err(ApiError::bad_request("EasyTier group ids must be unique."));
            }
            Ok(group)
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    sort_easytier_groups(&mut groups);
    Ok(groups)
}

fn sort_easytier_groups(groups: &mut [EasyTierNodeGroup]) {
    groups.sort_by(|left, right| {
        (left.priority, &left.name, &left.id).cmp(&(right.priority, &right.name, &right.id))
    });
}

fn effective_easytier_groups(database: &Database, config: &ServerConfig) -> Vec<EasyTierNodeGroup> {
    if database.easytier_groups_customized || !database.easytier_node_groups.is_empty() {
        let mut groups = database.easytier_node_groups.clone();
        sort_easytier_groups(&mut groups);
        groups
    } else {
        config.effective_seed_groups()
    }
}

fn active_easytier_nodes(groups: &[EasyTierNodeGroup], fallback_single: &str) -> Vec<String> {
    let mut sorted = groups.to_vec();
    sort_easytier_groups(&mut sorted);
    let mut seen = HashSet::new();
    let mut nodes: Vec<_> = sorted
        .iter()
        .filter(|group| group.enabled)
        .flat_map(|group| group.nodes.iter())
        .filter(|node| seen.insert((*node).clone()))
        .take(24)
        .cloned()
        .collect();
    if nodes.is_empty() && groups.is_empty() && !fallback_single.is_empty() {
        nodes.push(fallback_single.to_owned());
    }
    nodes
}

fn database_easytier_nodes(
    database: &Database,
    config: &ServerConfig,
    groups: &[EasyTierNodeGroup],
) -> Vec<String> {
    // An intentionally empty custom set must never resurrect environment defaults.
    active_easytier_nodes(
        groups,
        if database.easytier_groups_customized {
            ""
        } else {
            &config.assist_easytier_relay
        },
    )
}

#[derive(Clone)]
pub struct ServerState {
    inner: Arc<Inner>,
}

struct Inner {
    config: ServerConfig,
    data_file: PathBuf,
    database: Arc<Mutex<Database>>,
    sessions: Arc<Mutex<HashMap<[u8; 32], Session>>>,
    started_at: Instant,
    events: broadcast::Sender<ServerEvent>,
    relay_v2_provisions: crate::relay::SharedRelayProvisions,
    password_workers: Arc<Semaphore>,
}

/// Invalidations share the durable revision and transaction lock.
enum RoomUpdate {
    Room(String),
    All,
    Announcements(String),
    Ipv6Assist(String),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredAccount {
    user_id: String,
    username: String,
    display_name: String,
    role: Role,
    password_hash: String,
}

impl StoredAccount {
    fn account(&self, logged_in_at: u64) -> Account {
        Account {
            user_id: self.user_id.clone(),
            username: self.username.clone(),
            display_name: self.display_name.clone(),
            role: self.role,
            logged_in_at,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Database {
    schema_version: u32,
    /// Optional in older state files; committed event revisions survive restarts.
    #[serde(default)]
    revision: u64,
    accounts: Vec<StoredAccount>,
    rooms: Vec<LobbyRoom>,
    #[serde(default)]
    easytier_node_groups: Vec<EasyTierNodeGroup>,
    #[serde(default)]
    easytier_groups_customized: bool,
    /// Ephemeral bindings: one per remembered username, never written to disk.
    /// Keeping them under the transaction lock makes removal/publication atomic.
    #[serde(skip)]
    announcements: HashMap<String, HashMap<String, RoomPeerAnnouncement>>,
    /// Opt-in helpers share the transaction lock but never survive a restart.
    #[serde(skip)]
    ipv6_assist: HashMap<String, HashMap<String, Ipv6AssistHelper>>,
}

impl Default for Database {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            revision: 0,
            accounts: Vec::new(),
            rooms: Vec::new(),
            easytier_node_groups: Vec::new(),
            easytier_groups_customized: false,
            announcements: HashMap::new(),
            ipv6_assist: HashMap::new(),
        }
    }
}

#[derive(Clone)]
struct Session {
    user_id: String,
    logged_in_at: u64,
    expires_at: u64,
}

impl ServerState {
    /// Open one data directory per server process. Invalid files fail closed and
    /// are never silently replaced. Sessions are intentionally not persisted.
    pub async fn open(data_dir: impl AsRef<Path>, mut config: ServerConfig) -> io::Result<Self> {
        config.validate()?;
        let data_dir = data_dir.as_ref().to_owned();
        let data_file = data_dir.join(STATE_FILE);
        let load_path = data_file.clone();
        let database = tokio::task::spawn_blocking(move || {
            fs::create_dir_all(data_dir)?;
            let mut database: Database = match fs::read(&load_path) {
                Ok(bytes) => serde_json::from_slice(&bytes).map_err(invalid_data)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => Database::default(),
                Err(error) => return Err(error),
            };
            validate_database(&database)?;
            // An HTTP presence flag is not evidence of a live client after restart.
            let had_online_members = database
                .rooms
                .iter()
                .any(|room| room.members.iter().any(|m| m.online));
            for room in &mut database.rooms {
                for member in &mut room.members {
                    member.online = false;
                }
            }
            if had_online_members {
                persist_database(&load_path, &database)?;
            }
            Ok::<_, io::Error>(database)
        })
        .await
        .map_err(io::Error::other)??;
        let relay_v2_provisions = relay_provisions_for_database(
            &database,
            &config,
            crate::relay::RelayProvisionSnapshot::new(),
        )?;
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                data_file,
                database: Arc::new(Mutex::new(database)),
                sessions: Arc::new(Mutex::new(HashMap::new())),
                started_at: Instant::now(),
                events: broadcast::channel(256).0,
                relay_v2_provisions: Arc::new(std::sync::RwLock::new(relay_v2_provisions)),
                password_workers: Arc::new(Semaphore::new(2)),
            }),
        })
    }

    pub fn relay_v2_provisions(&self) -> crate::relay::SharedRelayProvisions {
        self.inner.relay_v2_provisions.clone()
    }

    // Move the transaction lock into the blocking worker. Even if the HTTP
    // request is cancelled, disk and live memory commit together in write order.
    async fn commit(
        &self,
        mut current: OwnedMutexGuard<Database>,
        mut next: Database,
        update: Option<RoomUpdate>,
    ) -> Result<(), ApiError> {
        let mut updates = Vec::new();
        if let Some(update) = update {
            next.revision = current
                .revision
                .checked_add(1)
                .ok_or_else(|| ApiError::internal("Room revision overflow."))?;
            let revision = next.revision;
            match update {
                RoomUpdate::Announcements(room_id) => {
                    updates.push(ServerEvent::AnnouncementsUpdated { revision, room_id });
                }
                RoomUpdate::Ipv6Assist(room_id) => {
                    updates.push(ServerEvent::Ipv6AssistUpdated { revision, room_id });
                }
                RoomUpdate::Room(room_id) => {
                    updates.push(ServerEvent::RoomsUpdated {
                        revision,
                        room_id: Some(room_id.clone()),
                    });
                    let count = |database: &Database| {
                        database.announcements.get(&room_id).map_or(0, HashMap::len)
                    };
                    if count(&current) != count(&next) {
                        // Removal invalidates all affected views at one atomic revision.
                        updates.push(ServerEvent::AnnouncementsUpdated {
                            revision,
                            room_id: room_id.clone(),
                        });
                    }
                    if current.ipv6_assist.get(&room_id) != next.ipv6_assist.get(&room_id) {
                        updates.push(ServerEvent::Ipv6AssistUpdated { revision, room_id });
                    }
                }
                RoomUpdate::All => {
                    updates.push(ServerEvent::RoomsUpdated {
                        revision,
                        room_id: None,
                    });
                    // Account removal invalidates opaque announcements as well as
                    // helper pools. Profile changes also refresh affected helpers.
                    // Emit in stable room order at the same durable revision.
                    for room in &next.rooms {
                        let announcement_count = |database: &Database| {
                            database
                                .announcements
                                .get(&room.room_id)
                                .map_or(0, HashMap::len)
                        };
                        if announcement_count(&current) != announcement_count(&next) {
                            updates.push(ServerEvent::AnnouncementsUpdated {
                                revision,
                                room_id: room.room_id.clone(),
                            });
                        }
                        if current.ipv6_assist.get(&room.room_id)
                            != next.ipv6_assist.get(&room.room_id)
                        {
                            updates.push(ServerEvent::Ipv6AssistUpdated {
                                revision,
                                room_id: room.room_id.clone(),
                            });
                        }
                    }
                }
            }
        }
        let mut removed_sessions = if current.accounts.iter().any(|account| {
            !next
                .accounts
                .iter()
                .any(|stored| stored.user_id == account.user_id)
        }) {
            Some(self.inner.sessions.clone().lock_owned().await)
        } else {
            None
        };
        let path = self.inner.data_file.clone();
        let events = self.inner.events.clone();
        let provisions = self.inner.relay_v2_provisions.clone();
        let config = self.inner.config.clone();
        tokio::task::spawn_blocking(move || {
            // Build first; over-capacity/invalid rooms never reach persistence.
            // The durable database lock orders all provision updates as well.
            let next_provisions =
                relay_provisions_for_database(&next, &config, provisions.read().unwrap().clone())?;
            persist_database(&path, &next)?;
            *provisions.write().unwrap() = next_provisions;
            if let Some(sessions) = &mut removed_sessions {
                sessions.retain(|_, session| {
                    next.accounts
                        .iter()
                        .any(|account| account.user_id == session.user_id)
                });
            }
            *current = next;
            // Publish while holding the transaction lock: revisions stay ordered,
            // even if the caller disconnects before this worker finishes.
            for event in updates {
                let _ = events.send(event);
            }
            Ok::<_, io::Error>(())
        })
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)
    }

    /// Subscribe and snapshot under the commit lock so no update falls in between.
    pub(crate) async fn subscribe_events(&self) -> (u64, broadcast::Receiver<ServerEvent>) {
        let current = self.inner.database.lock().await;
        (current.revision, self.inner.events.subscribe())
    }

    pub(crate) async fn register(
        &self,
        username: String,
        password: String,
        display_name: Option<String>,
    ) -> Result<ServerSession, ApiError> {
        let username = auth::canonical_username(&username)?;
        auth::validate_password(&password)?;
        let display_name = clean_name(
            display_name.as_deref().unwrap_or(&username),
            64,
            "Display name",
        )?;
        if self
            .inner
            .database
            .lock()
            .await
            .accounts
            .iter()
            .any(|a| a.username == username)
        {
            return Err(ApiError::conflict("Username is already registered."));
        }
        let permit = self
            .inner
            .password_workers
            .clone()
            .acquire_owned()
            .await
            .map_err(ApiError::internal)?;
        let password_hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            auth::hash_password(&password)
        })
        .await
        .map_err(ApiError::internal)??;
        let current = self.inner.database.clone().lock_owned().await;
        // Recheck after hashing: concurrent registrations must not create duplicates.
        if current.accounts.iter().any(|a| a.username == username) {
            return Err(ApiError::conflict("Username is already registered."));
        }
        let account = StoredAccount {
            user_id: format!("usr-{}", auth::random_hex::<16>()),
            username,
            display_name,
            role: if current.accounts.is_empty() {
                Role::Owner
            } else {
                Role::Member
            },
            password_hash,
        };
        let mut next = current.clone();
        next.accounts.push(account.clone());
        self.commit(current, next, None).await?;
        self.issue_session(account).await
    }

    pub(crate) async fn login(
        &self,
        username: String,
        password: String,
    ) -> Result<ServerSession, ApiError> {
        let username = auth::canonical_username(&username)?;
        if password.len() > 1024 {
            return Err(ApiError::unauthorized());
        }
        let account = self
            .inner
            .database
            .lock()
            .await
            .accounts
            .iter()
            .find(|a| a.username == username)
            .cloned();
        let candidate = account.clone();
        let permit = self
            .inner
            .password_workers
            .clone()
            .acquire_owned()
            .await
            .map_err(ApiError::internal)?;
        let valid = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match candidate {
                Some(account) => auth::verify_password(&password, &account.password_hash),
                // Spend comparable Argon2 work for unknown users as well.
                None => auth::hash_password(&password).map(|_| false),
            }
        })
        .await
        .map_err(ApiError::internal)??;
        let account = account
            .filter(|_| valid)
            .ok_or_else(ApiError::unauthorized)?;
        self.issue_session(account).await
    }

    async fn issue_session(&self, account: StoredAccount) -> Result<ServerSession, ApiError> {
        // Serialize issuance with account deletion, role changes and group updates.
        // Every nested acquisition uses database -> sessions lock order.
        let current = self.inner.database.lock().await;
        let account = current
            .accounts
            .iter()
            .find(|stored| stored.user_id == account.user_id)
            .ok_or_else(ApiError::unauthorized)?;
        let now = now_ms();
        let expires_at = now + self.inner.config.token_ttl.as_millis() as u64;
        let token = auth::random_hex::<32>();
        let mut sessions = self.inner.sessions.lock().await;
        sessions.retain(|_, session| session.expires_at > now);
        sessions.insert(
            auth::token_digest(&token),
            Session {
                user_id: account.user_id.clone(),
                logged_in_at: now,
                expires_at,
            },
        );
        Ok(self.session_response(account.account(now), expires_at, Some(token), &current))
    }

    pub(crate) async fn authenticate(&self, token: &str) -> Result<Authenticated, ApiError> {
        if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApiError::unauthorized());
        }
        let now = now_ms();
        let token_digest = auth::token_digest(token);
        let session = {
            let mut sessions = self.inner.sessions.lock().await;
            sessions.retain(|_, session| session.expires_at > now);
            sessions
                .get(&token_digest)
                .cloned()
                .ok_or_else(ApiError::unauthorized)?
        };
        let current = self.inner.database.lock().await;
        let account = current
            .accounts
            .iter()
            .find(|a| a.user_id == session.user_id)
            .ok_or_else(ApiError::unauthorized)?;
        Ok(Authenticated {
            account: account.account(session.logged_in_at),
            expires_at: session.expires_at,
            token_digest,
        })
    }

    pub(crate) async fn logout(&self, auth: Authenticated) -> Result<(), ApiError> {
        self.inner
            .sessions
            .lock()
            .await
            .remove(&auth.token_digest)
            .ok_or_else(ApiError::unauthorized)?;
        Ok(())
    }

    /// Existing SSE connections stop receiving data after logout or expiry.
    pub(crate) async fn session_is_active(&self, auth: &Authenticated) -> bool {
        let now = now_ms();
        self.inner
            .sessions
            .lock()
            .await
            .get(&auth.token_digest)
            .is_some_and(|session| session.expires_at > now)
    }

    pub(crate) async fn update_profile(
        &self,
        auth: Authenticated,
        display_name: String,
    ) -> Result<ServerSession, ApiError> {
        let display_name = clean_name(&display_name, 64, "Display name")?;
        let current = self.inner.database.clone().lock_owned().await;
        let mut next = current.clone();
        let account = next
            .accounts
            .iter_mut()
            .find(|account| account.user_id == auth.account.user_id)
            .ok_or_else(ApiError::unauthorized)?;
        account.display_name = display_name.clone();
        let account = account.account(auth.account.logged_in_at);
        for room in &mut next.rooms {
            for member in &mut room.members {
                if member.username == account.username {
                    member.display_name = display_name.clone();
                    if member.role == Role::Owner {
                        room.host_name = display_name.clone();
                    }
                }
            }
        }
        for helpers in next.ipv6_assist.values_mut() {
            if let Some(helper) = helpers.get_mut(&account.username) {
                helper.display_name = display_name.clone();
            }
        }
        let response = self.session_response(account, auth.expires_at, None, &next);
        self.commit(current, next, Some(RoomUpdate::All)).await?;
        Ok(response)
    }

    fn session_response(
        &self,
        account: Account,
        expires_at: u64,
        token: Option<String>,
        database: &Database,
    ) -> ServerSession {
        let config = &self.inner.config;
        let groups = effective_easytier_groups(database, config);
        let nodes = database_easytier_nodes(database, config, &groups);
        ServerSession {
            token,
            token_type: "Bearer".into(),
            expires_at,
            server_url: config.server_url.clone(),
            account,
            assist_easy_tier_relay: nodes.first().cloned().unwrap_or_default(),
            assist_easy_tier_nodes: nodes,
            easy_tier_node_groups: groups,
            assist_tailscale_control_url: config.assist_tailscale_control_url.clone(),
            sfu_endpoint: config.sfu_endpoint.clone(),
            relay_v2_endpoint: config.relay_v2_endpoint.clone(),
            lobby_rooms: database.rooms.clone(),
            simulated: false,
        }
    }

    pub(crate) async fn me(&self, auth: Authenticated) -> Result<ServerSession, ApiError> {
        let current = self.inner.database.lock().await;
        let account = current
            .accounts
            .iter()
            .find(|account| account.user_id == auth.account.user_id)
            .ok_or_else(ApiError::unauthorized)?
            .account(auth.account.logged_in_at);
        Ok(self.session_response(account, auth.expires_at, None, &current))
    }

    pub(crate) async fn rooms(&self) -> Vec<LobbyRoom> {
        self.inner.database.lock().await.rooms.clone()
    }

    pub(crate) async fn announcements(
        &self,
        auth: Authenticated,
        room_id: &str,
    ) -> Result<RoomAnnouncements, ApiError> {
        let current = self.inner.database.lock().await;
        let room = remembered_room(&current, &auth, room_id)?;
        Ok(room_announcements(room, current.announcements.get(room_id)))
    }

    pub(crate) async fn publish_announcement(
        &self,
        auth: Authenticated,
        room_id: &str,
        peer_id: String,
        payload: serde_json::Value,
    ) -> Result<RoomAnnouncements, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        let room = remembered_room(&current, &auth, room_id)?;
        if peer_id.is_empty() || peer_id.len() > 256 {
            return Err(ApiError::bad_request("peerId must contain 1-256 bytes."));
        }
        if serde_json::to_vec(&payload)
            .map_err(ApiError::internal)?
            .len()
            > MAX_ANNOUNCEMENT_PAYLOAD_BYTES
        {
            return Err(ApiError::new(
                axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Announcement payload must not exceed 4096 serialized JSON bytes.",
            ));
        }
        let announcement = RoomPeerAnnouncement {
            username: auth.account.username.clone(),
            display_name: room
                .members
                .iter()
                .find(|member| member.username == auth.account.username)
                .expect("membership checked under transaction lock")
                .display_name
                .clone(),
            peer_id,
            payload,
            updated_at: now_ms(),
        };
        let mut next = current.clone();
        next.announcements
            .entry(room_id.to_owned())
            .or_default()
            .insert(auth.account.username, announcement);
        let response = room_announcements(room, next.announcements.get(room_id));
        // Only the revision is persisted; the binding itself remains memory-only.
        self.commit(
            current,
            next,
            Some(RoomUpdate::Announcements(room_id.to_owned())),
        )
        .await?;
        Ok(response)
    }

    pub(crate) async fn ipv6_assist(
        &self,
        auth: Authenticated,
        room_id: &str,
    ) -> Result<RoomIpv6AssistPool, ApiError> {
        let current = self.inner.database.lock().await;
        let room = remembered_room(&current, &auth, room_id)?;
        Ok(room_ipv6_assist_pool(
            room,
            current.ipv6_assist.get(room_id),
        ))
    }

    pub(crate) async fn publish_ipv6_assist(
        &self,
        auth: Authenticated,
        room_id: &str,
        peer_id: String,
        ipv6_urls: Vec<String>,
        relay_capable: bool,
    ) -> Result<RoomIpv6AssistPool, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        let room = remembered_room(&current, &auth, room_id)?;
        let peer_id = peer_id.trim();
        if peer_id.is_empty() || peer_id.len() > 128 || peer_id.chars().any(char::is_control) {
            return Err(ApiError::bad_request(
                "peerId must contain 1-128 bytes after trimming, without control characters.",
            ));
        }
        // Validate the entire request before constructing or modifying any live state.
        let ipv6_urls = validate_ipv6_assist_urls(&ipv6_urls)?;
        let helper = Ipv6AssistHelper {
            username: auth.account.username.clone(),
            display_name: room
                .members
                .iter()
                .find(|member| member.username == auth.account.username)
                .expect("membership checked under transaction lock")
                .display_name
                .clone(),
            peer_id: peer_id.to_owned(),
            ipv6_urls,
            relay_capable,
            updated_at: now_ms(),
        };
        let mut next = current.clone();
        next.ipv6_assist
            .entry(room_id.to_owned())
            .or_default()
            .insert(auth.account.username, helper);
        let response = room_ipv6_assist_pool(room, next.ipv6_assist.get(room_id));
        // Only the ordered event revision is durable, never the helper record.
        self.commit(
            current,
            next,
            Some(RoomUpdate::Ipv6Assist(room_id.to_owned())),
        )
        .await?;
        Ok(response)
    }

    pub(crate) async fn withdraw_ipv6_assist(
        &self,
        auth: Authenticated,
        room_id: &str,
    ) -> Result<RoomIpv6AssistPool, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        let room = remembered_room(&current, &auth, room_id)?;
        if !current
            .ipv6_assist
            .get(room_id)
            .is_some_and(|helpers| helpers.contains_key(&auth.account.username))
        {
            return Ok(room_ipv6_assist_pool(
                room,
                current.ipv6_assist.get(room_id),
            ));
        }
        let mut next = current.clone();
        let helpers = next
            .ipv6_assist
            .get_mut(room_id)
            .expect("helper checked under transaction lock");
        helpers.remove(&auth.account.username);
        if helpers.is_empty() {
            next.ipv6_assist.remove(room_id);
        }
        let response = room_ipv6_assist_pool(room, next.ipv6_assist.get(room_id));
        self.commit(
            current,
            next,
            Some(RoomUpdate::Ipv6Assist(room_id.to_owned())),
        )
        .await?;
        Ok(response)
    }

    pub(crate) async fn create_room(
        &self,
        auth: Authenticated,
        room_name: String,
        mode: NetworkMode,
        max_members: u16,
    ) -> Result<LobbyRoom, ApiError> {
        let room_name = clean_name(&room_name, 100, "Room name")?;
        if !(1..=50).contains(&max_members) {
            return Err(ApiError::bad_request(
                "maxMembers must be between 1 and 50.",
            ));
        }
        let config = &self.inner.config;
        let mut ticket = RoomTicket::generate(mode, &room_name);
        if mode == NetworkMode::Docker {
            ticket.sfu_addr =
                (!config.relay_v2_endpoint.is_empty()).then(|| config.relay_v2_endpoint.clone());
            ticket.sfu_cert_sha256 = None;
        } else if !config.sfu_endpoint.is_empty() {
            ticket.sfu_addr = Some(config.sfu_endpoint.clone());
        }
        let current = self.inner.database.clone().lock_owned().await;
        let account = current
            .accounts
            .iter()
            .find(|account| account.user_id == auth.account.user_id)
            .ok_or_else(ApiError::unauthorized)?;
        if mode == NetworkMode::EasyTier {
            let groups = effective_easytier_groups(&current, config);
            for node in database_easytier_nodes(&current, config, &groups)
                .into_iter()
                .take(16)
            {
                if !ticket.bootstrap_peers.contains(&node) {
                    ticket.bootstrap_peers.push(node);
                }
            }
        }
        let room = LobbyRoom {
            room_id: ticket.room_id_hex(),
            room_name,
            mode,
            host_name: account.display_name.clone(),
            max_members,
            ticket_uri: ticket.to_uri().map_err(ApiError::internal)?,
            assisted_relay: match mode {
                NetworkMode::EasyTier => !ticket.bootstrap_peers.is_empty(),
                NetworkMode::Tailscale => !config.assist_tailscale_control_url.is_empty(),
                NetworkMode::Docker => !config.relay_v2_endpoint.is_empty(),
            },
            persistent: true,
            members: vec![RoomMember {
                username: account.username.clone(),
                display_name: account.display_name.clone(),
                role: Role::Owner,
                online: false,
                invited_by: None,
                joined_at: now_ms(),
            }],
        };
        let mut next = current.clone();
        next.rooms.push(room.clone());
        self.commit(current, next, Some(RoomUpdate::Room(room.room_id.clone())))
            .await?;
        Ok(room)
    }

    pub(crate) async fn delete_room(
        &self,
        auth: Authenticated,
        room_id: &str,
    ) -> Result<(), ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        let room = current
            .rooms
            .iter()
            .find(|r| r.room_id == room_id)
            .ok_or_else(|| ApiError::not_found("Room not found."))?;
        if auth.account.role != Role::Owner
            && !room
                .members
                .iter()
                .any(|m| m.username == auth.account.username && m.role == Role::Owner)
        {
            return Err(ApiError::forbidden(
                "Only the room owner or server owner can delete this room.",
            ));
        }
        let mut next = current.clone();
        next.rooms.retain(|room| room.room_id != room_id);
        next.announcements.remove(room_id);
        next.ipv6_assist.remove(room_id);
        self.commit(current, next, Some(RoomUpdate::Room(room_id.to_owned())))
            .await
    }

    pub(crate) async fn remove_member(
        &self,
        auth: Authenticated,
        room_id: &str,
        username: &str,
    ) -> Result<LobbyRoom, ApiError> {
        let username = auth::canonical_username(username)?;
        let current = self.inner.database.clone().lock_owned().await;
        let mut next = current.clone();
        let room = next
            .rooms
            .iter_mut()
            .find(|room| room.room_id == room_id)
            .ok_or_else(|| ApiError::not_found("Room not found."))?;
        let is_room_owner = room
            .members
            .iter()
            .any(|member| member.username == auth.account.username && member.role == Role::Owner);
        if !is_room_owner && username != auth.account.username {
            return Err(ApiError::forbidden(
                "Only the room owner can remove other members.",
            ));
        }
        let index = room
            .members
            .iter()
            .position(|member| member.username == username)
            .ok_or_else(|| ApiError::not_found("Remembered room member not found."))?;
        if room.members[index].role == Role::Owner {
            return Err(ApiError::bad_request(
                "The room owner cannot leave; delete the room instead.",
            ));
        }
        room.members.remove(index);
        let result = room.clone();
        if let Some(announcements) = next.announcements.get_mut(room_id) {
            announcements.remove(&username);
            if announcements.is_empty() {
                next.announcements.remove(room_id);
            }
        }
        if let Some(helpers) = next.ipv6_assist.get_mut(room_id) {
            helpers.remove(&username);
            if helpers.is_empty() {
                next.ipv6_assist.remove(room_id);
            }
        }
        self.commit(current, next, Some(RoomUpdate::Room(room_id.to_owned())))
            .await?;
        Ok(result)
    }

    pub(crate) async fn presence(
        &self,
        auth: Authenticated,
        room_id: &str,
        online: bool,
    ) -> Result<LobbyRoom, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        let mut next = current.clone();
        let room = next
            .rooms
            .iter_mut()
            .find(|r| r.room_id == room_id)
            .ok_or_else(|| ApiError::not_found("Room not found."))?;
        let index = room
            .members
            .iter()
            .position(|m| m.username == auth.account.username);
        let already_online = index.is_some_and(|i| room.members[i].online);
        if online
            && !already_online
            && room.members.iter().filter(|m| m.online).count() >= usize::from(room.max_members)
        {
            return Err(ApiError::conflict(
                "Room has reached its online member capacity.",
            ));
        }
        if let Some(index) = index {
            room.members[index].online = online;
        } else if online {
            // Read the profile under the transaction lock, not its earlier auth snapshot.
            let account = current
                .accounts
                .iter()
                .find(|account| account.user_id == auth.account.user_id)
                .ok_or_else(ApiError::unauthorized)?;
            // Authenticated lobby users can join; remember their identity thereafter.
            room.members.push(RoomMember {
                username: account.username.clone(),
                display_name: account.display_name.clone(),
                role: Role::Member,
                online,
                invited_by: None,
                joined_at: now_ms(),
            });
        } else {
            return Err(ApiError::forbidden(
                "You are not a remembered member of this room.",
            ));
        }
        let result = room.clone();
        self.commit(current, next, Some(RoomUpdate::Room(room_id.to_owned())))
            .await?;
        Ok(result)
    }

    pub(crate) async fn invite(
        &self,
        auth: Authenticated,
        room_id: &str,
        username: &str,
    ) -> Result<LobbyRoom, ApiError> {
        let username = auth::canonical_username(username)?;
        let current = self.inner.database.clone().lock_owned().await;
        let mut next = current.clone();
        let room = next
            .rooms
            .iter_mut()
            .find(|r| r.room_id == room_id)
            .ok_or_else(|| ApiError::not_found("Room not found."))?;
        if !room
            .members
            .iter()
            .any(|m| m.username == auth.account.username)
        {
            return Err(ApiError::forbidden(
                "Only remembered room members can invite other accounts.",
            ));
        }
        let target = current
            .accounts
            .iter()
            .find(|a| a.username == username)
            .ok_or_else(|| {
                ApiError::not_found("Target username is not registered on this server.")
            })?;
        if room.members.iter().any(|m| m.username == target.username) {
            return Ok(room.clone());
        }
        room.members.push(RoomMember {
            username: target.username.clone(),
            display_name: target.display_name.clone(),
            role: Role::Member,
            online: false,
            invited_by: Some(auth.account.username),
            joined_at: now_ms(),
        });
        let result = room.clone();
        self.commit(current, next, Some(RoomUpdate::Room(room_id.to_owned())))
            .await?;
        Ok(result)
    }

    pub(crate) fn allowed_origins(&self) -> Vec<String> {
        self.inner.config.allowed_origins.clone()
    }

    pub(crate) async fn health(&self) -> ServerHealth {
        let current = self.inner.database.lock().await;
        self.health_response(&current)
    }

    fn health_response(&self, database: &Database) -> ServerHealth {
        let config = &self.inner.config;
        let groups = effective_easytier_groups(database, config);
        let nodes = database_easytier_nodes(database, config, &groups);
        ServerHealth {
            status: "ok".into(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            room_count: database.rooms.len(),
            account_count: database.accounts.len(),
            assist_easy_tier_relay: nodes.first().cloned().unwrap_or_default(),
            assist_easy_tier_node_count: nodes.len(),
            easy_tier_group_count: groups.len(),
            active_easy_tier_group_count: groups.iter().filter(|group| group.enabled).count(),
            assist_tailscale_control_url: config.assist_tailscale_control_url.clone(),
            sfu_endpoint: config.sfu_endpoint.clone(),
            relay_v2_endpoint: config.relay_v2_endpoint.clone(),
            admin_web_enabled: true,
        }
    }

    pub(crate) async fn admin_overview(
        &self,
        auth: Authenticated,
    ) -> Result<AdminOverview, ApiError> {
        let current = self.inner.database.lock().await;
        require_owner(&current, &auth)?;
        let config = &self.inner.config;
        let groups = effective_easytier_groups(&current, config);
        let mut accounts: Vec<_> = current
            .accounts
            .iter()
            .map(|account| admin_account_summary(account, &current.rooms))
            .collect();
        accounts.sort_by(|left, right| left.username.cmp(&right.username));
        let members = || current.rooms.iter().flat_map(|room| &room.members);
        Ok(AdminOverview {
            health: self.health_response(&current),
            server_url: config.server_url.clone(),
            relay_v2_endpoint: config.relay_v2_endpoint.clone(),
            sfu_endpoint: config.sfu_endpoint.clone(),
            assist_tailscale_control_url: config.assist_tailscale_control_url.clone(),
            token_ttl_seconds: config.token_ttl.as_secs(),
            revision: current.revision,
            uptime_seconds: self.inner.started_at.elapsed().as_secs(),
            active_easy_tier_nodes: database_easytier_nodes(&current, config, &groups),
            easy_tier_node_groups: groups,
            env_seed_groups: config.effective_seed_groups(),
            easytier_groups_customized: current.easytier_groups_customized,
            accounts,
            rooms: current.rooms.clone(),
            online_member_count: members().filter(|member| member.online).count(),
            total_member_count: members().count(),
        })
    }

    pub(crate) async fn admin_easytier_groups(
        &self,
        auth: Authenticated,
    ) -> Result<Vec<EasyTierNodeGroup>, ApiError> {
        let current = self.inner.database.lock().await;
        require_owner(&current, &auth)?;
        Ok(effective_easytier_groups(&current, &self.inner.config))
    }

    pub(crate) async fn admin_create_easytier_group(
        &self,
        auth: Authenticated,
        input: EasyTierGroupInput,
    ) -> Result<EasyTierNodeGroup, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        require_owner(&current, &auth)?;
        let group = input.into_group(format!("group-{}", auth::random_hex::<16>()), now_ms())?;
        let mut groups = effective_easytier_groups(&current, &self.inner.config);
        groups.push(group.clone());
        let mut next = current.clone();
        next.easytier_node_groups = normalize_easytier_groups(groups)?;
        next.easytier_groups_customized = true;
        self.commit(current, next, Some(RoomUpdate::All)).await?;
        Ok(group)
    }

    pub(crate) async fn admin_patch_easytier_group(
        &self,
        auth: Authenticated,
        group_id: &str,
        patch: EasyTierGroupPatch,
    ) -> Result<EasyTierNodeGroup, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        require_owner(&current, &auth)?;
        let mut groups = effective_easytier_groups(&current, &self.inner.config);
        let group = groups
            .iter_mut()
            .find(|group| group.id == group_id)
            .ok_or_else(|| ApiError::not_found("EasyTier group not found."))?;
        if let Some(name) = patch.name {
            group.name = name;
        }
        if let Some(region) = patch.region {
            group.region = region;
        }
        if let Some(description) = patch.description {
            group.description = description;
        }
        if let Some(role) = patch.role {
            group.role = role;
        }
        if let Some(enabled) = patch.enabled {
            group.enabled = enabled;
        }
        if let Some(priority) = patch.priority {
            group.priority = priority;
        }
        if let Some(nodes) = patch.nodes {
            group.nodes = nodes;
        }
        group.updated_at = now_ms();
        *group = normalize_easytier_group(group.clone())?;
        let response = group.clone();
        sort_easytier_groups(&mut groups);
        let mut next = current.clone();
        next.easytier_node_groups = groups;
        next.easytier_groups_customized = true;
        self.commit(current, next, Some(RoomUpdate::All)).await?;
        Ok(response)
    }

    pub(crate) async fn admin_delete_easytier_group(
        &self,
        auth: Authenticated,
        group_id: &str,
    ) -> Result<(), ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        require_owner(&current, &auth)?;
        let mut groups = effective_easytier_groups(&current, &self.inner.config);
        let index = groups
            .iter()
            .position(|group| group.id == group_id)
            .ok_or_else(|| ApiError::not_found("EasyTier group not found."))?;
        groups.remove(index);
        let mut next = current.clone();
        next.easytier_node_groups = groups;
        next.easytier_groups_customized = true;
        self.commit(current, next, Some(RoomUpdate::All)).await
    }

    pub(crate) async fn admin_replace_easytier_groups(
        &self,
        auth: Authenticated,
        inputs: Vec<EasyTierGroupInput>,
    ) -> Result<Vec<EasyTierNodeGroup>, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        require_owner(&current, &auth)?;
        let updated_at = now_ms();
        let groups = inputs
            .into_iter()
            .map(|input| {
                let id = input
                    .id
                    .clone()
                    .unwrap_or_else(|| format!("group-{}", auth::random_hex::<16>()));
                input.into_group(id, updated_at)
            })
            .collect::<Result<Vec<_>, ApiError>>()?;
        let groups = normalize_easytier_groups(groups)?;
        let mut next = current.clone();
        next.easytier_node_groups = groups.clone();
        next.easytier_groups_customized = true;
        self.commit(current, next, Some(RoomUpdate::All)).await?;
        Ok(groups)
    }

    pub(crate) async fn admin_reset_easytier_groups(
        &self,
        auth: Authenticated,
    ) -> Result<Vec<EasyTierNodeGroup>, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        require_owner(&current, &auth)?;
        let mut next = current.clone();
        next.easytier_node_groups.clear();
        next.easytier_groups_customized = false;
        let groups = effective_easytier_groups(&next, &self.inner.config);
        self.commit(current, next, Some(RoomUpdate::All)).await?;
        Ok(groups)
    }

    pub(crate) async fn admin_set_account_role(
        &self,
        auth: Authenticated,
        user_id: &str,
        role: Role,
    ) -> Result<AdminAccountSummary, ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        require_owner(&current, &auth)?;
        let account = current
            .accounts
            .iter()
            .find(|account| account.user_id == user_id)
            .ok_or_else(|| ApiError::not_found("Account not found."))?;
        if account.role == Role::Owner
            && role != Role::Owner
            && current
                .accounts
                .iter()
                .filter(|account| account.role == Role::Owner)
                .count()
                <= 1
        {
            return Err(ApiError::conflict(
                "The last server owner cannot be demoted.",
            ));
        }
        let mut next = current.clone();
        let account = next
            .accounts
            .iter_mut()
            .find(|account| account.user_id == user_id)
            .expect("account checked under transaction lock");
        // Server roles are independent of each room's owner/member roles.
        account.role = role;
        let summary = admin_account_summary(account, &next.rooms);
        self.commit(current, next, Some(RoomUpdate::All)).await?;
        Ok(summary)
    }

    pub(crate) async fn admin_delete_account(
        &self,
        auth: Authenticated,
        user_id: &str,
    ) -> Result<(), ApiError> {
        let current = self.inner.database.clone().lock_owned().await;
        require_owner(&current, &auth)?;
        let account = current
            .accounts
            .iter()
            .find(|account| account.user_id == user_id)
            .ok_or_else(|| ApiError::not_found("Account not found."))?;
        if account.user_id == auth.account.user_id {
            return Err(ApiError::bad_request("You cannot delete your own account."));
        }
        if account.role == Role::Owner
            && current
                .accounts
                .iter()
                .filter(|account| account.role == Role::Owner)
                .count()
                <= 1
        {
            return Err(ApiError::conflict(
                "The last server owner cannot be deleted.",
            ));
        }
        if current.rooms.iter().any(|room| {
            room.members
                .iter()
                .any(|member| member.username == account.username && member.role == Role::Owner)
        }) {
            return Err(ApiError::conflict(
                "Delete the account's owned rooms before deleting the account.",
            ));
        }
        let mut next = current.clone();
        next.accounts.retain(|stored| stored.user_id != user_id);
        for room in &mut next.rooms {
            room.members
                .retain(|member| member.username != account.username);
            for member in &mut room.members {
                if member.invited_by.as_deref() == Some(&account.username) {
                    member.invited_by = None;
                }
            }
        }
        next.announcements.retain(|_, announcements| {
            announcements.remove(&account.username);
            !announcements.is_empty()
        });
        next.ipv6_assist.retain(|_, helpers| {
            helpers.remove(&account.username);
            !helpers.is_empty()
        });
        // commit revokes all sessions together with disk/memory, even if this
        // request is cancelled, and before waking any existing SSE streams.
        self.commit(current, next, Some(RoomUpdate::All)).await
    }
}

fn require_owner(database: &Database, auth: &Authenticated) -> Result<(), ApiError> {
    // Recheck the committed role, not just the HTTP extractor's earlier snapshot.
    let account = database
        .accounts
        .iter()
        .find(|account| account.user_id == auth.account.user_id)
        .ok_or_else(ApiError::unauthorized)?;
    if auth.account.role != Role::Owner || account.role != Role::Owner {
        return Err(ApiError::forbidden(
            "Only server owners can administer this server.",
        ));
    }
    Ok(())
}

fn admin_account_summary(account: &StoredAccount, rooms: &[LobbyRoom]) -> AdminAccountSummary {
    AdminAccountSummary {
        user_id: account.user_id.clone(),
        username: account.username.clone(),
        display_name: account.display_name.clone(),
        role: account.role,
        owned_room_count: rooms
            .iter()
            .filter(|room| {
                room.members
                    .iter()
                    .any(|member| member.username == account.username && member.role == Role::Owner)
            })
            .count(),
        member_room_count: rooms
            .iter()
            .filter(|room| {
                room.members
                    .iter()
                    .any(|member| member.username == account.username)
            })
            .count(),
    }
}

fn remembered_room<'a>(
    database: &'a Database,
    auth: &Authenticated,
    room_id: &str,
) -> Result<&'a LobbyRoom, ApiError> {
    let room = database
        .rooms
        .iter()
        .find(|room| room.room_id == room_id)
        .ok_or_else(|| ApiError::not_found("Room not found."))?;
    if !room
        .members
        .iter()
        .any(|member| member.username == auth.account.username)
    {
        return Err(ApiError::forbidden(
            "Only remembered room members can exchange announcements.",
        ));
    }
    Ok(room)
}

fn room_announcements(
    room: &LobbyRoom,
    stored: Option<&HashMap<String, RoomPeerAnnouncement>>,
) -> RoomAnnouncements {
    // Membership order is stable, and display names always reflect the live profile.
    let announcements = room
        .members
        .iter()
        .filter_map(|member| {
            let mut announcement = stored?.get(&member.username)?.clone();
            announcement.display_name = member.display_name.clone();
            Some(announcement)
        })
        .collect();
    RoomAnnouncements {
        room_id: room.room_id.clone(),
        announcements,
    }
}

fn room_ipv6_assist_pool(
    room: &LobbyRoom,
    stored: Option<&HashMap<String, Ipv6AssistHelper>>,
) -> RoomIpv6AssistPool {
    RoomIpv6AssistPool {
        room_id: room.room_id.clone(),
        // Stable membership order, independent of publication or HashMap order.
        helpers: room
            .members
            .iter()
            .filter_map(|member| stored?.get(&member.username).cloned())
            .collect(),
    }
}

fn validate_ipv6_assist_urls(urls: &[String]) -> Result<Vec<String>, ApiError> {
    if !(1..=4).contains(&urls.len()) {
        return Err(ApiError::bad_request("ipv6Urls must contain 1-4 URLs."));
    }
    let mut seen = HashSet::new();
    let mut canonical = Vec::new();
    for (index, url) in urls.iter().enumerate() {
        let url = canonical_ipv6_assist_url(url).ok_or_else(|| {
            ApiError::bad_request(format!(
                "ipv6Urls[{index}] must be udp://[<global-unicast-ipv6>]:<port> or \
                 tcp://[<global-unicast-ipv6>]:<port>, with a port in 1-65535 and no other URL components."
            ))
        })?;
        if seen.insert(url.clone()) {
            canonical.push(url);
        }
    }
    Ok(canonical)
}

fn canonical_ipv6_assist_url(url: &str) -> Option<String> {
    // Deliberately parse only this small grammar. General URL parsers may accept
    // credentials, trailing slashes, whitespace, zone IDs or escaped hostnames.
    let (scheme, authority) = url.split_once("://[")?;
    if !matches!(scheme, "udp" | "tcp") {
        return None;
    }
    let (address, port) = authority.split_once("]:")?;
    let address: Ipv6Addr = address.parse().ok()?;
    if !is_global_unicast_ipv6(address)
        || port.is_empty()
        || !port.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    (port != 0).then(|| format!("{scheme}://[{address}]:{port}"))
}

fn is_global_unicast_ipv6(address: Ipv6Addr) -> bool {
    let segments = address.segments();
    // Restrict to 2000::/3 first, excluding local, multicast, mapped IPv4, etc.
    if segments[0] & 0xe000 != 0x2000 {
        return false;
    }
    match (segments[0], segments[1]) {
        // Teredo, benchmarking, documentation, ORCHID/ORCHIDv2 and 6to4.
        (0x2001, 0 | 0x0db8) | (0x2002, _) => false,
        (0x2001, 2) if segments[2] == 0 => false,
        (0x2001, subnet) if matches!(subnet & 0xfff0, 0x0010 | 0x0020) => false,
        // The second documentation prefix, 3fff::/20 (RFC 9637).
        (0x3fff, subnet) if subnet & 0xf000 == 0 => false,
        _ => true,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn clean_name(value: &str, max_chars: usize, field: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max_chars || value.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request(format!(
            "{field} must contain 1-{max_chars} characters without control characters."
        )));
    }
    Ok(value.to_owned())
}

fn invalid_data(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn relay_provisions_for_database(
    database: &Database,
    config: &ServerConfig,
    mut snapshot: crate::relay::RelayProvisionSnapshot,
) -> io::Result<crate::relay::RelayProvisionSnapshot> {
    if config.relay_v2_endpoint.is_empty() {
        return Ok(crate::relay::RelayProvisionSnapshot::new());
    }
    let mut live = HashSet::new();
    let mut tickets = Vec::new();
    for room in &database.rooms {
        if room.mode != NetworkMode::Docker {
            continue;
        }
        let ticket = RoomTicket::from_uri(&room.ticket_uri).map_err(invalid_data)?;
        if ticket.mode != NetworkMode::Docker || ticket.room_id_hex() != room.room_id {
            return Err(invalid_data("invalid persisted v2 room identity"));
        }
        // Old Docker records may advertise the incompatible v1 listener. Keep
        // their control-plane records, but never silently migrate credentials.
        if ticket.sfu_addr.as_deref() != Some(config.relay_v2_endpoint.as_str()) {
            continue;
        }
        live.insert(ticket.room_id);
        tickets.push((ticket, room.max_members));
    }
    snapshot.retain(|id| live.contains(id));
    for (ticket, capacity) in tickets {
        snapshot.insert(&ticket, capacity)?;
    }
    Ok(snapshot)
}

fn validate_database(database: &Database) -> io::Result<()> {
    if database.schema_version != SCHEMA_VERSION {
        return Err(invalid_data("Unsupported state schema version."));
    }
    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    for account in &database.accounts {
        if auth::canonical_username(&account.username).map_err(|e| invalid_data(e.message))?
            != account.username
            || !names.insert(account.username.as_str())
            || !ids.insert(account.user_id.as_str())
            || !account.password_hash.starts_with("$argon2id$")
            || argon2::password_hash::PasswordHash::new(&account.password_hash).is_err()
        {
            return Err(invalid_data("Invalid or duplicated account in state file."));
        }
    }
    if !database.accounts.is_empty()
        && database
            .accounts
            .iter()
            .all(|account| account.role != Role::Owner)
    {
        return Err(invalid_data(
            "State file must contain at least one server owner.",
        ));
    }
    let groups = normalize_easytier_groups(database.easytier_node_groups.clone())
        .map_err(|error| invalid_data(error.message))?;
    for group in &database.easytier_node_groups {
        if !groups.contains(group) {
            return Err(invalid_data("Noncanonical EasyTier group in state file."));
        }
    }
    let mut room_ids = HashSet::new();
    for room in &database.rooms {
        let ticket = RoomTicket::from_uri(&room.ticket_uri).map_err(invalid_data)?;
        let mut members = HashSet::new();
        if !room_ids.insert(&room.room_id)
            || room.room_id != ticket.room_id_hex()
            || room.room_name != ticket.room_name
            || room.mode != ticket.mode
            || !room.persistent
            || !(1..=50).contains(&room.max_members)
            || room
                .members
                .iter()
                .filter(|m| m.role == Role::Owner)
                .count()
                != 1
            || room.members.iter().any(|m| {
                !names.contains(m.username.as_str())
                    || !members.insert(m.username.as_str())
                    || m.invited_by
                        .as_ref()
                        .is_some_and(|name| !names.contains(name.as_str()))
            })
        {
            return Err(invalid_data(
                "Invalid room, ticket, or membership in state file.",
            ));
        }
    }
    Ok(())
}

fn persist_database(path: &Path, database: &Database) -> io::Result<()> {
    persist_bytes(
        path,
        &serde_json::to_vec_pretty(database).map_err(invalid_data)?,
    )
}

fn persist_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid_data("State file needs a parent directory."))?;
    // Same-directory temporary files make replacement atomic on Unix and Windows.
    // NamedTempFile uses private (0600) permissions on Unix and cleans up on error.
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    if let Err(error) = fs::File::open(parent).and_then(|directory| directory.sync_all()) {
        // Replacement already committed: do not report a false rollback to callers.
        tracing::warn!(%error, "Could not sync state directory after atomic replacement");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relay_room(ticket: &RoomTicket) -> LobbyRoom {
        LobbyRoom {
            room_id: ticket.room_id_hex(),
            room_name: ticket.room_name.clone(),
            mode: ticket.mode,
            host_name: "owner".into(),
            max_members: 8,
            ticket_uri: ticket.to_uri().unwrap(),
            assisted_relay: true,
            persistent: true,
            members: Vec::new(),
        }
    }

    #[test]
    fn relay_provisions_admit_only_explicit_v2_tickets_and_drop_removed_rooms() {
        let config = ServerConfig {
            relay_v2_endpoint: "[::1]:29443".into(),
            ..ServerConfig::default()
        };
        let mut database = Database::default();
        let mut legacy = RoomTicket::generate(NetworkMode::Docker, "legacy");
        legacy.sfu_addr = Some("[::1]:19445".into());
        let offline = RoomTicket::generate(NetworkMode::Docker, "offline");
        let mut current = RoomTicket::generate(NetworkMode::Docker, "v2");
        current.sfu_addr = Some(config.relay_v2_endpoint.clone());
        database.rooms = vec![
            relay_room(&legacy),
            relay_room(&offline),
            relay_room(&current),
        ];
        let provision = relay_provisions_for_database(
            &database,
            &config,
            crate::relay::RelayProvisionSnapshot::new(),
        )
        .unwrap();
        assert_eq!(
            provision.len(),
            1,
            "v1/offline records must not gain v2 access implicitly"
        );
        database.rooms.pop();
        assert!(relay_provisions_for_database(&database, &config, provision)
            .unwrap()
            .is_empty());
        let configured =
            crate::relay::RelayProvisionSnapshot::from_tickets([(&current, 8)]).unwrap();
        assert!(
            relay_provisions_for_database(&database, &ServerConfig::default(), configured)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn failed_persistence_does_not_publish_relay_authorization_or_events() {
        let directory = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            relay_v2_endpoint: "127.0.0.1:29443".into(),
            ..ServerConfig::default()
        };
        let state = ServerState::open(directory.path(), config.clone())
            .await
            .unwrap();
        let current = state.inner.database.clone().lock_owned().await;
        let mut next = current.clone();
        let mut ticket = RoomTicket::generate(NetworkMode::Docker, "not committed");
        ticket.sfu_addr = Some(config.relay_v2_endpoint);
        next.rooms.push(relay_room(&ticket));
        let mut events = state.inner.events.subscribe();
        // An empty directory at the exact state-file path makes atomic file
        // replacement fail deterministically on Windows and Unix alike.
        if state.inner.data_file.exists() {
            fs::rename(
                &state.inner.data_file,
                directory.path().join("original.json"),
            )
            .unwrap();
        }
        fs::create_dir(&state.inner.data_file).unwrap();
        assert!(state
            .commit(current, next, Some(RoomUpdate::All))
            .await
            .is_err());
        assert!(state.relay_v2_provisions().read().unwrap().is_empty());
        assert!(state.inner.database.lock().await.rooms.is_empty());
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn relay_endpoint_configuration_rejects_ambiguous_or_invalid_authorities() {
        for endpoint in [
            "example.test",
            "example.test:0",
            "udp://example.test:9000",
            "user@example.test:9000",
            "[::1]",
        ] {
            let mut config = ServerConfig {
                relay_v2_endpoint: endpoint.into(),
                ..ServerConfig::default()
            };
            assert!(config.validate().is_err(), "unexpected endpoint acceptance");
        }
        let mut config = ServerConfig {
            relay_v2_endpoint: "[::1]:29443".into(),
            sfu_endpoint: "[::1]:29443".into(),
            ..ServerConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn cancelled_transactions_still_commit_disk_and_memory_in_order() {
        use std::{
            future::{poll_fn, Future},
            task::Poll,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let state = ServerState::open(directory.path(), ServerConfig::default())
                .await
                .unwrap();
            state
                .register("alice".into(), "test-password".into(), None)
                .await
                .unwrap();
            let (_, mut events) = state.subscribe_events().await;
            let current = state.inner.database.clone().lock_owned().await;
            let mut next = current.clone();
            next.accounts[0].display_name = "Committed despite cancellation".into();

            // Occupy the only blocking thread so the commit is deterministically
            // queued, then drop the HTTP caller's future before it can finish.
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, gate) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = started.send(());
                let _ = gate.recv();
            });
            ready.await.unwrap();
            let mut transaction = Box::pin(state.commit(current, next, Some(RoomUpdate::All)));
            poll_fn(|context| {
                assert!(transaction.as_mut().poll(context).is_pending());
                Poll::Ready(())
            })
            .await;
            drop(transaction);
            release.send(()).unwrap();
            blocker.await.unwrap();

            assert_eq!(
                state.inner.database.lock().await.accounts[0].display_name,
                "Committed despite cancellation"
            );
            assert!(matches!(
                events.try_recv(),
                Ok(ServerEvent::RoomsUpdated {
                    revision: 1,
                    room_id: None
                })
            ));
            drop(state);
            let loaded = ServerState::open(directory.path(), ServerConfig::default())
                .await
                .unwrap();
            assert_eq!(
                loaded.inner.database.lock().await.accounts[0].display_name,
                "Committed despite cancellation"
            );
        });
    }

    #[tokio::test]
    async fn expired_tokens_are_rejected_without_restarting() {
        let directory = tempfile::tempdir().unwrap();
        let state = ServerState::open(directory.path(), ServerConfig::default())
            .await
            .unwrap();
        let response = state
            .register("alice".into(), "test-password".into(), None)
            .await
            .unwrap();
        let token = response.token.unwrap();
        state.authenticate(&token).await.unwrap();
        state
            .inner
            .sessions
            .lock()
            .await
            .get_mut(&auth::token_digest(&token))
            .unwrap()
            .expires_at = now_ms();
        assert_eq!(
            state.authenticate(&token).await.err().unwrap().status,
            axum::http::StatusCode::UNAUTHORIZED
        );
        assert!(state.inner.sessions.lock().await.is_empty());
    }
}
