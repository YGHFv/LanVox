use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use lanvox_proto::{NetworkMode, RoomTicket};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedMutexGuard, Semaphore};

use crate::{
    auth::{self, Authenticated},
    error::ApiError,
    models::{Account, LobbyRoom, Role, RoomMember, ServerHealth, ServerSession},
};

const STATE_FILE: &str = "state.json";
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub server_url: String,
    /// Empty means disabled/unconfigured. This API does not launch a relay or SFU.
    pub assist_easytier_relay: String,
    pub assist_tailscale_control_url: String,
    pub sfu_endpoint: String,
    pub token_ttl: Duration,
    /// Additional browser origins beyond Tauri and loopback development servers.
    pub allowed_origins: Vec<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_url: "http://localhost:19443".into(),
            assist_easytier_relay: String::new(),
            assist_tailscale_control_url: String::new(),
            sfu_endpoint: String::new(),
            token_ttl: Duration::from_secs(3600),
            allowed_origins: Vec::new(),
        }
    }
}

impl ServerConfig {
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
        ] {
            if endpoint.len() > 2048 || endpoint.chars().any(char::is_control) {
                return Err(invalid_data(
                    "Endpoint configuration is too long or contains control characters.",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct ServerState {
    inner: Arc<Inner>,
}

struct Inner {
    config: ServerConfig,
    data_file: PathBuf,
    database: Arc<Mutex<Database>>,
    sessions: Mutex<HashMap<[u8; 32], Session>>,
    password_workers: Arc<Semaphore>,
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
    accounts: Vec<StoredAccount>,
    rooms: Vec<LobbyRoom>,
}

impl Default for Database {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            accounts: Vec::new(),
            rooms: Vec::new(),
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
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                data_file,
                database: Arc::new(Mutex::new(database)),
                sessions: Mutex::new(HashMap::new()),
                password_workers: Arc::new(Semaphore::new(2)),
            }),
        })
    }

    // Move the transaction lock into the blocking worker. Even if the HTTP
    // request is cancelled, disk and live memory commit together in write order.
    async fn commit(
        &self,
        mut current: OwnedMutexGuard<Database>,
        next: Database,
    ) -> Result<(), ApiError> {
        let path = self.inner.data_file.clone();
        tokio::task::spawn_blocking(move || {
            persist_database(&path, &next)?;
            *current = next;
            Ok::<_, io::Error>(())
        })
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)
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
        let rooms = next.rooms.clone();
        self.commit(current, next).await?;
        Ok(self.issue_session(account, rooms).await)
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
        let rooms = self.inner.database.lock().await.rooms.clone();
        Ok(self.issue_session(account, rooms).await)
    }

    async fn issue_session(&self, account: StoredAccount, rooms: Vec<LobbyRoom>) -> ServerSession {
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
        self.session_response(account.account(now), expires_at, Some(token), rooms)
    }

    pub(crate) async fn authenticate(&self, token: &str) -> Result<Authenticated, ApiError> {
        if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ApiError::unauthorized());
        }
        let now = now_ms();
        let session = {
            let mut sessions = self.inner.sessions.lock().await;
            sessions.retain(|_, session| session.expires_at > now);
            sessions
                .get(&auth::token_digest(token))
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
        })
    }

    fn session_response(
        &self,
        account: Account,
        expires_at: u64,
        token: Option<String>,
        lobby_rooms: Vec<LobbyRoom>,
    ) -> ServerSession {
        let config = &self.inner.config;
        ServerSession {
            token,
            token_type: "Bearer".into(),
            expires_at,
            server_url: config.server_url.clone(),
            account,
            assist_easy_tier_relay: config.assist_easytier_relay.clone(),
            assist_tailscale_control_url: config.assist_tailscale_control_url.clone(),
            sfu_endpoint: config.sfu_endpoint.clone(),
            lobby_rooms,
            simulated: false,
        }
    }

    pub(crate) async fn me(&self, auth: Authenticated) -> ServerSession {
        self.session_response(auth.account, auth.expires_at, None, self.rooms().await)
    }

    pub(crate) async fn rooms(&self) -> Vec<LobbyRoom> {
        self.inner.database.lock().await.rooms.clone()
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
        if mode == NetworkMode::EasyTier && !config.assist_easytier_relay.is_empty() {
            ticket
                .bootstrap_peers
                .push(config.assist_easytier_relay.clone());
        }
        if !config.sfu_endpoint.is_empty() {
            ticket.sfu_addr = Some(config.sfu_endpoint.clone());
        }
        let room = LobbyRoom {
            room_id: ticket.room_id_hex(),
            room_name,
            mode,
            host_name: auth.account.display_name.clone(),
            max_members,
            ticket_uri: ticket.to_uri().map_err(ApiError::internal)?,
            assisted_relay: match mode {
                NetworkMode::EasyTier => !config.assist_easytier_relay.is_empty(),
                NetworkMode::Tailscale => !config.assist_tailscale_control_url.is_empty(),
                NetworkMode::Docker => !config.sfu_endpoint.is_empty(),
            },
            persistent: true,
            members: vec![RoomMember {
                username: auth.account.username,
                display_name: auth.account.display_name,
                role: Role::Owner,
                online: false,
                invited_by: None,
                joined_at: now_ms(),
            }],
        };
        let current = self.inner.database.clone().lock_owned().await;
        let mut next = current.clone();
        next.rooms.push(room.clone());
        self.commit(current, next).await?;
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
        self.commit(current, next).await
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
            // Authenticated lobby users can join; remember their identity thereafter.
            room.members.push(RoomMember {
                username: auth.account.username,
                display_name: auth.account.display_name,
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
        self.commit(current, next).await?;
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
        self.commit(current, next).await?;
        Ok(result)
    }

    pub(crate) fn allowed_origins(&self) -> Vec<String> {
        self.inner.config.allowed_origins.clone()
    }

    pub(crate) async fn health(&self) -> ServerHealth {
        let current = self.inner.database.lock().await;
        let config = &self.inner.config;
        ServerHealth {
            status: "ok".into(),
            room_count: current.rooms.len(),
            account_count: current.accounts.len(),
            assist_easy_tier_relay: config.assist_easytier_relay.clone(),
            assist_tailscale_control_url: config.assist_tailscale_control_url.clone(),
            sfu_endpoint: config.sfu_endpoint.clone(),
        }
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
            .filter(|a| a.role == Role::Owner)
            .count()
            != 1
    {
        return Err(invalid_data(
            "State file must contain exactly one server owner.",
        ));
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
            let mut transaction = Box::pin(state.commit(current, next));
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
