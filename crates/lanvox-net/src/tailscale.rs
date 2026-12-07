//! Tailscale tsnet control IPC, version 1: one persistent TCP connection to a
//! numeric loopback address, one UTF-8 JSON object per line, at most 64KiB/line.
//! Each control request has exactly one response, in order. Media uses a separate
//! authenticated loopback TCP connection and bounded length-prefixed binary frames.
//! `Connect` -> `Connected`, `Peers` -> `PeerList`, `Disconnect` -> `Disconnected`;
//! any request may instead return `Error`. Closing TCP must release that client's
//! sidecar room session, including interrupted/failed handshakes. No room secret
//! is sent. Discovery is not authentication of a peer's media certificate.
//!
//! The control URL is an explicit override or the first HTTP(S) bootstrap entry.
//! `virtual_addr` is the sidecar's advertised media address, NOT a host TUN IP.
//! A tsnet UDP data bridge is a separate protocol; this control adapter must not
//! silently substitute localhost UDP for an unreachable userspace Tailnet IP.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use lanvox_proto::{NetworkMode, RoomTicket};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, oneshot, Mutex, Notify};
use tokio::task::JoinHandle;
use tokio::time::{interval_at, timeout, Instant, MissedTickBehavior};

use crate::adapters::StdUdpDatagramSocket;
use crate::{
    AsyncDatagramSocket, LocalEndpoint, NetError, NetworkAdapter, PeerNodeInfo, PeerTopologyEvent,
    TunnelPrivilegeMode,
};

const MAX_FRAME: usize = 64 * 1024;
const MAX_PEERS: usize = 256;
const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const PEER_POLL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SidecarRequest {
    Connect {
        /// Lowercase hex encoding of the ticket's 16-byte room ID.
        room_id: String,
        room_name: String,
        control_url: Option<String>,
    },
    Disconnect,
    Peers,
    BindDatagram {
        token: String,
        local_port: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SidecarResponse {
    Connected {
        peer_id: String,
        virtual_addr: SocketAddr,
        #[serde(default)]
        listen_urls: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        datagram_token: Option<String>,
    },
    DatagramBound {
        virtual_addr: SocketAddr,
    },
    Disconnected,
    PeerList {
        peers: Vec<PeerNodeInfo>,
    },
    Error {
        message: String,
    },
}

#[derive(Default)]
struct CachedState {
    endpoint: Option<LocalEndpoint>,
    peers: BTreeMap<String, PeerNodeInfo>,
}

impl CachedState {
    fn update_peers(
        &mut self,
        next: BTreeMap<String, PeerNodeInfo>,
        tx: &broadcast::Sender<PeerTopologyEvent>,
    ) {
        for (id, peer) in &next {
            let event = match self.peers.get(id) {
                None => Some(PeerTopologyEvent::PeerJoined(peer.clone())),
                Some(old) if old != peer => Some(PeerTopologyEvent::PeerUpdated(peer.clone())),
                Some(_) => None,
            };
            if let Some(event) = event {
                let _ = tx.send(event);
            }
        }
        for id in self.peers.keys().filter(|id| !next.contains_key(*id)) {
            let _ = tx.send(PeerTopologyEvent::PeerLeft {
                peer_id: id.clone(),
            });
        }
        self.peers = next;
    }

    fn clear(&mut self, tx: &broadcast::Sender<PeerTopologyEvent>) {
        self.endpoint = None;
        self.update_peers(BTreeMap::new(), tx);
    }
}

struct Session {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<Result<(), NetError>>>,
    state: Arc<RwLock<CachedState>>,
    events: broadcast::Sender<PeerTopologyEvent>,
    datagram_token: Option<String>,
    lifecycle: Arc<DatagramLifecycle>,
}

impl Session {
    async fn shutdown(mut self) -> Result<(), NetError> {
        self.lifecycle.close();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        // Retain ownership across the await: cancelling disconnect must abort the
        // worker, close TCP and clear this session, not detach a stale poller.
        if let Some(task) = self.task.as_mut() {
            task.await
                .map_err(|e| NetError::Backend(format!("tsnet IPC worker failed: {e}")))??;
        }
        self.task = None;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.lifecycle.close();
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.state.write().unwrap().clear(&self.events);
    }
}

/// Real, bounded JSON-over-TCP control client for a locally running tsnet sidecar.
/// No sidecar process is auto-launched and no synthetic connected state is used.
pub struct TailscaleSidecarAdapter {
    sidecar_ipc_addr: String,
    control_url: Option<String>,
    session: Mutex<Option<Session>>,
    // Each connection owns its own cache. An old worker can never clear a newly
    // connected room after a cancelled shutdown or an asynchronous socket error.
    state: RwLock<Arc<RwLock<CachedState>>>,
    events_tx: broadcast::Sender<PeerTopologyEvent>,
}

impl TailscaleSidecarAdapter {
    pub fn new(sidecar_ipc_addr: impl Into<String>) -> Self {
        let (events_tx, _) = broadcast::channel(64);
        Self {
            sidecar_ipc_addr: sidecar_ipc_addr.into(),
            control_url: None,
            session: Mutex::new(None),
            state: RwLock::new(Arc::new(RwLock::new(CachedState::default()))),
            events_tx,
        }
    }

    pub fn with_control_url(mut self, control_url: impl Into<String>) -> Self {
        self.control_url = Some(control_url.into());
        self
    }

    fn cached_state(&self) -> Arc<RwLock<CachedState>> {
        self.state.read().unwrap().clone()
    }
}

#[async_trait]
impl NetworkAdapter for TailscaleSidecarAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Tailscale
    }

    async fn connect(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        if ticket.mode != self.mode() {
            return Err(NetError::ModeMismatch {
                expected: self.mode(),
                actual: ticket.mode,
            });
        }
        let address: SocketAddr = self.sidecar_ipc_addr.parse().map_err(|e| {
            NetError::Backend(format!(
                "invalid tsnet sidecar IPC address; expected 127.0.0.1:port: {e}"
            ))
        })?;
        if !address.ip().is_loopback() || address.port() == 0 {
            return Err(NetError::Backend(
                "tsnet sidecar IPC must use a loopback IP and nonzero port".into(),
            ));
        }
        let mut session = self.session.lock().await;
        if session
            .as_ref()
            .is_some_and(|s| s.task.as_ref().is_some_and(|t| !t.is_finished()))
        {
            return Err(NetError::Backend(
                "Tailscale adapter is already connected; disconnect first".into(),
            ));
        }
        if let Some(old) = session.take() {
            // The worker already cleared the cached state on connection loss.
            let _ = old.shutdown().await;
        }
        let socket = timeout(IPC_TIMEOUT, TcpStream::connect(address)).await;
        let socket = match socket {
            Ok(Ok(socket)) => socket,
            result => {
                let reason = match result {
                    Ok(Err(error)) => error.to_string(),
                    Err(_) => "connection timed out".into(),
                    Ok(Ok(_)) => unreachable!(),
                };
                return Err(NetError::Backend(format!(
                    "Tailscale tsnet sidecar is not reachable at {} ({reason}); start lanvox-tsnet with JSON-over-TCP IPC on this loopback address",
                    self.sidecar_ipc_addr
                )));
            }
        };
        socket.set_nodelay(true)?;
        let mut ipc = BufReader::new(socket);
        let control_url = self.control_url.clone().or_else(|| {
            ticket
                .bootstrap_peers
                .iter()
                .find(|url| url.starts_with("http://") || url.starts_with("https://"))
                .cloned()
        });
        let response = exchange(
            &mut ipc,
            &SidecarRequest::Connect {
                room_id: ticket.room_id_hex(),
                room_name: ticket.room_name.clone(),
                control_url,
            },
        )
        .await?;
        let SidecarResponse::Connected {
            peer_id,
            virtual_addr,
            listen_urls,
            datagram_token,
        } = response
        else {
            return Err(unexpected("Connected", &response));
        };
        if peer_id.is_empty()
            || !valid_media_addr(virtual_addr)
            || datagram_token.as_ref().is_some_and(|token| {
                token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return Err(NetError::Backend(
                "tsnet Connected contains an invalid peer ID or media address".into(),
            ));
        }
        let endpoint = LocalEndpoint {
            peer_id,
            virtual_addr,
            listen_urls,
            mode: self.mode(),
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
        };
        let peers = request_peers(&mut ipc, &endpoint.peer_id).await?;
        let state = Arc::new(RwLock::new(CachedState {
            endpoint: Some(endpoint.clone()),
            peers: BTreeMap::new(),
        }));
        *self.state.write().unwrap() = state.clone();
        state.write().unwrap().update_peers(peers, &self.events_tx);
        let (stop, stopped) = oneshot::channel();
        let worker_state = state.clone();
        let events = self.events_tx.clone();
        let peer_id = endpoint.peer_id.clone();
        let lifecycle = Arc::new(DatagramLifecycle::default());
        let worker_lifecycle = lifecycle.clone();
        let task = tokio::spawn(async move {
            let result = watch_peers(&mut ipc, &peer_id, stopped, &worker_state, &events).await;
            worker_lifecycle.close();
            worker_state.write().unwrap().clear(&events);
            // Dropping this TCP stream also releases sidecar resources on errors.
            result
        });
        *session = Some(Session {
            stop: Some(stop),
            task: Some(task),
            state,
            events: self.events_tx.clone(),
            datagram_token,
            lifecycle,
        });
        Ok(endpoint)
    }

    async fn disconnect(&self) -> Result<(), NetError> {
        // Serialize shutdown with connect, so an old worker cannot clear a new room.
        let mut session = self.session.lock().await;
        if let Some(old) = session.take() {
            old.shutdown().await?;
        }
        Ok(())
    }

    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events_tx.subscribe()
    }

    async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        self.cached_state().read().unwrap().endpoint.clone()
    }

    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
        Some(
            self.cached_state()
                .read()
                .unwrap()
                .peers
                .values()
                .cloned()
                .collect(),
        )
    }

    async fn bind_datagram_socket(
        &self,
        local_port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        let session = self.session.lock().await;
        let session = session.as_ref().ok_or(NetError::NotConnected)?;
        if let Some(token) = &session.datagram_token {
            return Ok(Arc::new(
                SidecarDatagramSocket::bind(
                    &self.sidecar_ipc_addr,
                    token,
                    local_port,
                    session.lifecycle.clone(),
                )
                .await?,
            ));
        }
        let endpoint = self
            .cached_state()
            .read()
            .unwrap()
            .endpoint
            .clone()
            .ok_or(NetError::NotConnected)?;
        if !endpoint.virtual_addr.ip().is_loopback() {
            return Err(NetError::Backend(
                "tsnet media requires a userspace datagram bridge; a Tailnet IP cannot be bound on the host without TUN".into(),
            ));
        }
        // Supports sidecars that explicitly expose a local UDP media bridge.
        Ok(Arc::new(
            StdUdpDatagramSocket::bind(SocketAddr::new(endpoint.virtual_addr.ip(), local_port))
                .await?,
        ))
    }
}

async fn watch_peers(
    ipc: &mut BufReader<TcpStream>,
    peer_id: &str,
    mut stopped: oneshot::Receiver<()>,
    state: &RwLock<CachedState>,
    tx: &broadcast::Sender<PeerTopologyEvent>,
) -> Result<(), NetError> {
    let mut poll = interval_at(Instant::now() + PEER_POLL, PEER_POLL);
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => {
                let response = exchange(ipc, &SidecarRequest::Disconnect).await?;
                if response != SidecarResponse::Disconnected {
                    return Err(unexpected("Disconnected", &response));
                }
                ipc.get_mut().shutdown().await?;
                return Ok(());
            }
            _ = poll.tick() => {
                let peers = request_peers(ipc, peer_id).await?;
                let mut state = state.write().unwrap();
                // Drop/cancel can run concurrently with this final response.
                if state.endpoint.is_none() {
                    return Ok(());
                }
                state.update_peers(peers, tx);
            }
        }
    }
}

fn valid_media_addr(address: SocketAddr) -> bool {
    address.port() != 0 && !address.ip().is_unspecified() && !address.ip().is_multicast()
}

fn unexpected(expected: &str, response: &SidecarResponse) -> NetError {
    if let SidecarResponse::Error { message } = response {
        NetError::Backend(format!("tsnet sidecar rejected request: {message}"))
    } else {
        NetError::Backend(format!("tsnet sidecar protocol error: expected {expected}"))
    }
}

async fn request_peers(
    ipc: &mut BufReader<TcpStream>,
    local_id: &str,
) -> Result<BTreeMap<String, PeerNodeInfo>, NetError> {
    let response = exchange(ipc, &SidecarRequest::Peers).await?;
    let SidecarResponse::PeerList { peers } = response else {
        return Err(unexpected("PeerList", &response));
    };
    if peers.len() > MAX_PEERS {
        return Err(NetError::Backend("tsnet PeerList exceeds 256 peers".into()));
    }
    let mut next = BTreeMap::new();
    for peer in peers {
        if peer.peer_id.is_empty()
            || !valid_media_addr(peer.virtual_addr)
            || !peer.rtt_ms.is_finite()
            || peer.rtt_ms < 0.0
        {
            return Err(NetError::Backend(
                "tsnet PeerList contains invalid peer metadata".into(),
            ));
        }
        if peer.peer_id != local_id && next.insert(peer.peer_id.clone(), peer).is_some() {
            return Err(NetError::Backend(
                "tsnet PeerList contains duplicate peer IDs".into(),
            ));
        }
    }
    Ok(next)
}

async fn read_line<R: AsyncBufRead + Unpin>(ipc: &mut R) -> Result<Vec<u8>, NetError> {
    let mut frame = Vec::new();
    loop {
        let chunk = ipc.fill_buf().await?;
        if chunk.is_empty() {
            return Err(NetError::Backend(
                "tsnet sidecar closed IPC before a complete JSON line".into(),
            ));
        }
        let end = chunk.iter().position(|b| *b == b'\n');
        let len = end.map_or(chunk.len(), |n| n + 1);
        if frame.len() + len > MAX_FRAME {
            return Err(NetError::Backend(
                "tsnet sidecar IPC line exceeds 64KiB".into(),
            ));
        }
        frame.extend_from_slice(&chunk[..len]);
        ipc.consume(len);
        if end.is_some() {
            return Ok(frame);
        }
    }
}

async fn exchange(
    ipc: &mut BufReader<TcpStream>,
    request: &SidecarRequest,
) -> Result<SidecarResponse, NetError> {
    let deadline = if matches!(request, SidecarRequest::Connect { .. }) {
        Duration::from_secs(35)
    } else {
        IPC_TIMEOUT
    };
    timeout(deadline, async {
        let mut data = serde_json::to_vec(request).map_err(|e| NetError::Backend(e.to_string()))?;
        data.push(b'\n');
        if data.len() > MAX_FRAME {
            return Err(NetError::Backend(
                "tsnet sidecar request exceeds 64KiB".into(),
            ));
        }
        ipc.get_mut().write_all(&data).await?;
        serde_json::from_slice(&read_line(ipc).await?)
            .map_err(|e| NetError::Backend(format!("invalid tsnet sidecar JSON response: {e}")))
    })
    .await
    .map_err(|_| {
        NetError::Backend(format!(
            "tsnet sidecar IPC request timed out after {}s",
            deadline.as_secs()
        ))
    })?
}

const MAX_DATAGRAM_BYTES: usize = 65_507;
const MAX_BINARY_FRAME: usize = MAX_DATAGRAM_BYTES + 20;

#[derive(Default)]
struct DatagramLifecycle {
    closed: AtomicBool,
    changed: Notify,
}

impl DatagramLifecycle {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.changed.notify_waiters();
    }
    fn check(&self) -> Result<(), NetError> {
        if self.closed.load(Ordering::Acquire) {
            Err(NetError::NotConnected)
        } else {
            Ok(())
        }
    }
}

struct SidecarDatagramSocket {
    address: SocketAddr,
    reader: Mutex<BufReader<OwnedReadHalf>>,
    writer: Mutex<OwnedWriteHalf>,
    lifecycle: Arc<DatagramLifecycle>,
    room_lifecycle: Arc<DatagramLifecycle>,
}

// TCP read/write_all is not cancellation-safe mid-frame. If an operation is
// dropped after starting I/O, invalidate the session rather than interpret the
// remaining bytes as a new datagram header on its next use.
struct IpcFrameOperation<'a> {
    lifecycle: &'a DatagramLifecycle,
    complete: bool,
}

impl Drop for IpcFrameOperation<'_> {
    fn drop(&mut self) {
        if !self.complete {
            self.lifecycle.close();
        }
    }
}

impl SidecarDatagramSocket {
    async fn bind(
        ipc_address: &str,
        token: &str,
        local_port: u16,
        lifecycle: Arc<DatagramLifecycle>,
    ) -> Result<Self, NetError> {
        lifecycle.check()?;
        timeout(IPC_TIMEOUT, async {
            let socket = TcpStream::connect(ipc_address).await?;
            socket.set_nodelay(true)?;
            let (reader, mut writer) = socket.into_split();
            let mut reader = BufReader::new(reader);
            let mut request = serde_json::to_vec(&SidecarRequest::BindDatagram {
                token: token.into(),
                local_port,
            })
            .map_err(|e| NetError::Backend(e.to_string()))?;
            request.push(b'\n');
            writer.write_all(&request).await?;
            let response: SidecarResponse = serde_json::from_slice(&read_line(&mut reader).await?)
                .map_err(|_| NetError::Backend("invalid tsnet datagram bind response".into()))?;
            let SidecarResponse::DatagramBound { virtual_addr } = response else {
                return Err(unexpected("DatagramBound", &response));
            };
            if !valid_media_addr(virtual_addr)
                || (local_port != 0 && virtual_addr.port() != local_port)
            {
                return Err(NetError::Backend(
                    "invalid tsnet bound datagram address".into(),
                ));
            }
            lifecycle.check()?;
            Ok(Self {
                address: virtual_addr,
                reader: Mutex::new(reader),
                writer: Mutex::new(writer),
                lifecycle: Arc::new(DatagramLifecycle::default()),
                room_lifecycle: lifecycle,
            })
        })
        .await
        .map_err(|_| NetError::Backend("tsnet datagram bind timed out".into()))?
    }
}

// Binary v1: u32 BE body length; version=1, family=4/6, u16 BE port,
// address octets (4/16), then untouched UDP bytes. No JSON/base64 media copies.
fn encode_datagram(address: SocketAddr, payload: &[u8]) -> Result<Vec<u8>, NetError> {
    if !valid_media_addr(address)
        || payload.len() > MAX_DATAGRAM_BYTES
        || matches!(address, SocketAddr::V6(a) if a.scope_id() != 0)
    {
        return Err(NetError::Backend(
            "invalid tsnet datagram destination or size".into(),
        ));
    }
    let mut body = Vec::with_capacity(20 + payload.len());
    body.extend_from_slice(&[1, if address.is_ipv4() { 4 } else { 6 }]);
    body.extend_from_slice(&address.port().to_be_bytes());
    match address.ip() {
        IpAddr::V4(ip) => body.extend_from_slice(&ip.octets()),
        IpAddr::V6(ip) => body.extend_from_slice(&ip.octets()),
    }
    body.extend_from_slice(payload);
    Ok(body)
}

fn decode_datagram(body: &[u8]) -> Result<(SocketAddr, &[u8]), NetError> {
    let invalid = || NetError::Backend("invalid tsnet binary datagram frame".into());
    if body.len() < 8 || body.len() > MAX_BINARY_FRAME || body[0] != 1 {
        return Err(invalid());
    }
    let port = u16::from_be_bytes([body[2], body[3]]);
    let (ip, offset) = match body[1] {
        4 => (
            IpAddr::V4(Ipv4Addr::from(
                <[u8; 4]>::try_from(&body[4..8]).map_err(|_| invalid())?,
            )),
            8,
        ),
        6 if body.len() >= 20 => (
            IpAddr::V6(Ipv6Addr::from(
                <[u8; 16]>::try_from(&body[4..20]).map_err(|_| invalid())?,
            )),
            20,
        ),
        _ => return Err(invalid()),
    };
    let address = SocketAddr::new(ip, port);
    if !valid_media_addr(address) || body.len() - offset > MAX_DATAGRAM_BYTES {
        return Err(invalid());
    }
    Ok((address, &body[offset..]))
}

#[async_trait]
impl AsyncDatagramSocket for SidecarDatagramSocket {
    fn local_addr(&self) -> Result<SocketAddr, NetError> {
        self.room_lifecycle.check()?;
        self.lifecycle.check()?;
        Ok(self.address)
    }

    async fn send_to(&self, payload: &[u8], destination: SocketAddr) -> Result<usize, NetError> {
        let body = encode_datagram(destination, payload)?;
        let changed = self.lifecycle.changed.notified();
        let room_changed = self.room_lifecycle.changed.notified();
        tokio::pin!(changed);
        tokio::pin!(room_changed);
        changed.as_mut().enable();
        room_changed.as_mut().enable();
        self.room_lifecycle.check()?;
        self.lifecycle.check()?;
        tokio::select! {
            biased;
            _ = &mut changed => Err(NetError::NotConnected),
            _ = &mut room_changed => Err(NetError::NotConnected),
            result = async {
                let mut writer = self.writer.lock().await;
                // write is cancellation-safe until it returns a byte count.
                // Only a partially emitted frame invalidates this socket.
                let header = (body.len() as u32).to_be_bytes();
                let written = writer.write(&header).await?;
                if written == 0 { return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into()); }
                let mut operation = IpcFrameOperation { lifecycle: &self.lifecycle, complete: false };
                writer.write_all(&header[written..]).await?;
                writer.write_all(&body).await?;
                operation.complete = true;
                Ok::<_, NetError>(payload.len())
            } => {
                if result.is_err() { self.lifecycle.close(); }
                result
            }
        }
    }

    async fn recv_from(&self, buffer: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
        let changed = self.lifecycle.changed.notified();
        let room_changed = self.room_lifecycle.changed.notified();
        tokio::pin!(changed);
        tokio::pin!(room_changed);
        changed.as_mut().enable();
        room_changed.as_mut().enable();
        self.room_lifecycle.check()?;
        self.lifecycle.check()?;
        tokio::select! {
            biased;
            _ = &mut changed => Err(NetError::NotConnected),
            _ = &mut room_changed => Err(NetError::NotConnected),
            result = async {
                let mut reader = self.reader.lock().await;
                // An idle recv is routinely cancelled by select! (presence
                // ticks, for example). read consumes nothing when cancelled.
                let mut header = [0u8; 4];
                if reader.read(&mut header[..1]).await? == 0 {
                    return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
                }
                let mut operation = IpcFrameOperation { lifecycle: &self.lifecycle, complete: false };
                reader.read_exact(&mut header[1..]).await?;
                let size = u32::from_be_bytes(header) as usize;
                if !(8..=MAX_BINARY_FRAME).contains(&size) { return Err(NetError::Backend("tsnet binary frame length exceeds bounds".into())); }
                let mut body = vec![0; size];
                reader.read_exact(&mut body).await?;
                operation.complete = true;
                let (source, payload) = decode_datagram(&body)?;
                if payload.len() > buffer.len() { return Err(NetError::Backend("tsnet receive buffer is too small for datagram".into())); }
                buffer[..payload.len()].copy_from_slice(payload);
                Ok((payload.len(), source))
            } => {
                if result.is_err() { self.lifecycle.close(); }
                result
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    #[test]
    fn binary_datagrams_match_go_wire_layout_and_reject_invalid_metadata() {
        for (literal, family, offset) in [
            ("100.64.0.2:19443", 4, 8),
            ("[fd7a:115c:a1e0::2]:19444", 6, 20),
        ] {
            let address: SocketAddr = literal.parse().unwrap();
            let body = encode_datagram(address, &[0, 1, 10, 255]).unwrap();
            assert_eq!(
                &body[..4],
                &[1, family, (address.port() >> 8) as u8, address.port() as u8]
            );
            assert_eq!(&body[offset..], &[0, 1, 10, 255]);
            assert_eq!(
                decode_datagram(&body).unwrap(),
                (address, &[0, 1, 10, 255][..])
            );
        }
        for address in [
            "0.0.0.0:1",
            "[::]:1",
            "[ff02::1]:1",
            "100.64.0.2:0",
            "[fe80::1%12]:1",
        ] {
            assert!(encode_datagram(address.parse().unwrap(), b"payload").is_err());
        }
        assert!(encode_datagram(
            "100.64.0.2:1".parse().unwrap(),
            &vec![0; MAX_DATAGRAM_BYTES + 1]
        )
        .is_err());
        for body in [
            vec![],
            vec![1, 6, 0, 1, 1, 2, 3, 4],
            vec![2, 4, 0, 1, 1, 2, 3, 4],
            vec![1, 4, 0, 0, 1, 2, 3, 4],
        ] {
            assert!(decode_datagram(&body).is_err());
        }
    }

    #[tokio::test]
    async fn cancelled_datagram_frame_is_isolated_from_other_room_sockets() {
        timeout(Duration::from_secs(5), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let ipc_address = listener.local_addr().unwrap().to_string();
            let token = "ab".repeat(32);
            let (partial_written, partial_ready) = oneshot::channel();
            let server = tokio::spawn(async move {
                let mut partial_written = Some(partial_written);
                let mut workers = tokio::task::JoinSet::new();
                for index in 0..2 {
                    let (socket, _) = listener.accept().await.unwrap();
                    let ready = if index == 0 {
                        partial_written.take()
                    } else {
                        None
                    };
                    workers.spawn(async move {
                        let mut ipc = BufReader::new(socket);
                        let SidecarRequest::BindDatagram { local_port, .. } =
                            request(&mut ipc).await
                        else {
                            panic!("expected media bind")
                        };
                        respond(
                            &mut ipc,
                            SidecarResponse::DatagramBound {
                                virtual_addr: SocketAddr::new(
                                    "fd7a:115c:a1e0::1".parse().unwrap(),
                                    local_port,
                                ),
                            },
                        )
                        .await;
                        if let Some(ready) = ready {
                            // Leave a frame incomplete after its first byte.
                            ipc.get_mut().write_all(&[0]).await.unwrap();
                            ready.send(()).unwrap();
                        } else {
                            let size = ipc.read_u32().await.unwrap() as usize;
                            let mut body = vec![0; size];
                            ipc.read_exact(&mut body).await.unwrap();
                            ipc.get_mut().write_u32(size as u32).await.unwrap();
                            ipc.get_mut().write_all(&body).await.unwrap();
                        }
                        let _ = ipc.read(&mut [0]).await;
                    });
                }
                while let Some(result) = workers.join_next().await {
                    result.unwrap();
                }
            });
            let room = Arc::new(DatagramLifecycle::default());
            let media = SidecarDatagramSocket::bind(&ipc_address, &token, 19443, room.clone())
                .await
                .unwrap();
            partial_ready.await.unwrap();
            let signal = SidecarDatagramSocket::bind(&ipc_address, &token, 19444, room.clone())
                .await
                .unwrap();
            let mut buffer = [0; 64];
            assert!(
                timeout(Duration::from_millis(30), media.recv_from(&mut buffer))
                    .await
                    .is_err()
            );
            assert!(
                media.local_addr().is_err(),
                "cancelled partial frame must invalidate its socket"
            );
            assert!(
                room.check().is_ok(),
                "partial media frame must not close the room"
            );
            // Cancelling a receive before any frame bytes arrive is harmless.
            assert!(
                timeout(Duration::from_millis(30), signal.recv_from(&mut buffer))
                    .await
                    .is_err()
            );
            assert!(signal.local_addr().is_ok());
            let destination = "[fd7a:115c:a1e0::2]:19444".parse().unwrap();
            signal
                .send_to(b"presence remains active", destination)
                .await
                .unwrap();
            let (length, source) = signal.recv_from(&mut buffer).await.unwrap();
            assert_eq!(&buffer[..length], b"presence remains active");
            assert_eq!(source, destination);
            drop(media);
            drop(signal);
            server.await.unwrap();
        })
        .await
        .expect("isolated media cancellation deadline");
    }

    #[tokio::test]
    async fn room_shutdown_wakes_both_independent_datagram_sockets() {
        timeout(Duration::from_secs(5), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let ipc_address = listener.local_addr().unwrap().to_string();
            let server = tokio::spawn(async move {
                let mut workers = tokio::task::JoinSet::new();
                for _ in 0..2 {
                    let (socket, _) = listener.accept().await.unwrap();
                    workers.spawn(async move {
                        let mut ipc = BufReader::new(socket);
                        let SidecarRequest::BindDatagram { local_port, .. } =
                            request(&mut ipc).await
                        else {
                            panic!("expected media bind")
                        };
                        respond(
                            &mut ipc,
                            SidecarResponse::DatagramBound {
                                virtual_addr: SocketAddr::new(
                                    "fd7a:115c:a1e0::1".parse().unwrap(),
                                    local_port,
                                ),
                            },
                        )
                        .await;
                        let _ = ipc.read(&mut [0]).await;
                    });
                }
                while let Some(result) = workers.join_next().await {
                    result.unwrap();
                }
            });
            let room = Arc::new(DatagramLifecycle::default());
            let token = "ab".repeat(32);
            let mut receivers = Vec::new();
            for port in [19443, 19444] {
                let socket = Arc::new(
                    SidecarDatagramSocket::bind(&ipc_address, &token, port, room.clone())
                        .await
                        .unwrap(),
                );
                receivers.push(tokio::spawn(
                    async move { socket.recv_from(&mut [0; 64]).await },
                ));
            }
            tokio::task::yield_now().await;
            room.close();
            for receiver in receivers {
                assert!(receiver.await.unwrap().is_err());
            }
            server.await.unwrap();
        })
        .await
        .expect("room shutdown broadcasts to both sockets");
    }

    #[tokio::test]
    async fn binary_bridge_exchanges_datagrams_and_shutdown_wakes_pending_receive() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ipc_address = listener.local_addr().unwrap().to_string();
        let token = "ab".repeat(32);
        let expected_token = token.clone();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ipc = BufReader::new(socket);
            assert_eq!(
                request(&mut ipc).await,
                SidecarRequest::BindDatagram {
                    token: expected_token,
                    local_port: 19443
                }
            );
            respond(
                &mut ipc,
                SidecarResponse::DatagramBound {
                    virtual_addr: "[fd7a:115c:a1e0::1]:19443".parse().unwrap(),
                },
            )
            .await;
            let size = ipc.read_u32().await.unwrap() as usize;
            let mut body = vec![0; size];
            ipc.read_exact(&mut body).await.unwrap();
            let (address, payload) = decode_datagram(&body).unwrap();
            assert_eq!(address, "[fd7a:115c:a1e0::2]:19444".parse().unwrap());
            assert_eq!(payload, b"QUIC datagram");
            let reply = encode_datagram(address, b"reply").unwrap();
            ipc.get_mut().write_u32(reply.len() as u32).await.unwrap();
            ipc.get_mut().write_all(&reply).await.unwrap();
            let _ = ipc.read(&mut [0]).await;
        });
        let lifecycle = Arc::new(DatagramLifecycle::default());
        let socket = Arc::new(
            SidecarDatagramSocket::bind(&ipc_address, &token, 19443, lifecycle.clone())
                .await
                .unwrap(),
        );
        let destination = "[fd7a:115c:a1e0::2]:19444".parse().unwrap();
        assert_eq!(
            socket.send_to(b"QUIC datagram", destination).await.unwrap(),
            13
        );
        let mut buffer = [0u8; 64];
        let (length, source) = timeout(Duration::from_secs(2), socket.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..length], b"reply");
        assert_eq!(source, destination);
        let pending = tokio::spawn({
            let socket = socket.clone();
            async move { socket.recv_from(&mut [0u8; 64]).await }
        });
        tokio::task::yield_now().await;
        lifecycle.close();
        assert!(timeout(Duration::from_secs(1), pending)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        assert!(socket.local_addr().is_err());
        assert!(socket.send_to(b"closed", destination).await.is_err());
        drop(socket);
        timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
    }

    async fn request(ipc: &mut BufReader<TcpStream>) -> SidecarRequest {
        serde_json::from_slice(&read_line(ipc).await.unwrap()).unwrap()
    }

    async fn respond(ipc: &mut BufReader<TcpStream>, response: SidecarResponse) {
        let mut json = serde_json::to_vec(&response).unwrap();
        json.push(b'\n');
        ipc.get_mut().write_all(&json).await.unwrap();
    }

    fn peer(rtt_ms: f32) -> PeerNodeInfo {
        PeerNodeInfo {
            peer_id: "remote".into(),
            virtual_addr: "100.64.0.2:19443".parse().unwrap(),
            is_direct_p2p: true,
            rtt_ms,
            route_cost: 1,
            next_hop_peer_id: None,
        }
    }

    #[tokio::test]
    async fn real_loopback_handshake_peer_deltas_disconnect_and_reconnect() {
        timeout(Duration::from_secs(10), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let adapter = TailscaleSidecarAdapter::new(listener.local_addr().unwrap().to_string());
            let mut events = adapter.subscribe_peers();
            let mut ticket = RoomTicket::generate(NetworkMode::Tailscale, "real IPC");
            ticket.bootstrap_peers = vec!["https://headscale.example".into()];
            let expected_ticket = ticket.clone();
            let server = tokio::spawn(async move {
                for _ in 0..2 {
                    let (socket, address) = listener.accept().await.unwrap();
                    assert!(address.ip().is_loopback());
                    let mut ipc = BufReader::new(socket);
                    assert_eq!(
                        request(&mut ipc).await,
                        SidecarRequest::Connect {
                            room_id: expected_ticket.room_id_hex(),
                            room_name: "real IPC".into(),
                            control_url: Some("https://headscale.example".into()),
                        }
                    );
                    respond(
                        &mut ipc,
                        SidecarResponse::Connected {
                            peer_id: "local".into(),
                            virtual_addr: "100.64.0.1:19443".parse().unwrap(),
                            listen_urls: vec!["tsnet://100.64.0.1:19443".into()],
                            datagram_token: None,
                        },
                    )
                    .await;
                    let mut polls = 0;
                    loop {
                        match request(&mut ipc).await {
                            SidecarRequest::Peers => {
                                let peers = match polls {
                                    0 | 1 => vec![peer(10.0)],
                                    2 => vec![peer(20.0)],
                                    _ => vec![],
                                };
                                polls += 1;
                                respond(&mut ipc, SidecarResponse::PeerList { peers }).await;
                            }
                            SidecarRequest::Disconnect => {
                                respond(&mut ipc, SidecarResponse::Disconnected).await;
                                assert_eq!(ipc.read(&mut [0; 1]).await.unwrap(), 0);
                                break;
                            }
                            other => panic!("unexpected request {other:?}"),
                        }
                    }
                }
            });
            for _ in 0..2 {
                let endpoint = adapter.connect(&ticket).await.unwrap();
                assert_eq!(endpoint.peer_id, "local");
                assert_eq!(endpoint.listen_urls, vec!["tsnet://100.64.0.1:19443"]);
                assert_eq!(adapter.local_endpoint().await, Some(endpoint));
                assert_eq!(adapter.peer_snapshot().await, Some(vec![peer(10.0)]));
                assert_eq!(
                    events.recv().await.unwrap(),
                    PeerTopologyEvent::PeerJoined(peer(10.0))
                );
                assert!(adapter.connect(&ticket).await.is_err());
                assert!(matches!(
                    adapter.bind_datagram_socket(0).await,
                    Err(NetError::Backend(_))
                ));
                assert_eq!(
                    events.recv().await.unwrap(),
                    PeerTopologyEvent::PeerUpdated(peer(20.0))
                );
                assert_eq!(
                    events.recv().await.unwrap(),
                    PeerTopologyEvent::PeerLeft {
                        peer_id: "remote".into()
                    }
                );
                assert!(adapter.peer_snapshot().await.unwrap().is_empty());
                adapter.disconnect().await.unwrap();
                adapter.disconnect().await.unwrap();
                assert!(adapter.local_endpoint().await.is_none());
                assert!(matches!(
                    adapter.bind_datagram_socket(0).await,
                    Err(NetError::NotConnected)
                ));
            }
            server.await.unwrap();
        })
        .await
        .expect("bounded sidecar lifecycle");
    }

    #[tokio::test]
    async fn unreachable_and_non_loopback_sidecars_fail_actionably() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let ticket = RoomTicket::generate(NetworkMode::Tailscale, "unreachable");
        let adapter = TailscaleSidecarAdapter::new(address.to_string());
        let Err(NetError::Backend(message)) = adapter.connect(&ticket).await else {
            panic!("must fail without sidecar")
        };
        assert!(
            message.contains("not reachable")
                && message.contains(&address.to_string())
                && message.contains("start lanvox-tsnet")
        );
        assert!(adapter.local_endpoint().await.is_none());
        assert!(TailscaleSidecarAdapter::new("192.0.2.1:19444")
            .connect(&ticket)
            .await
            .is_err());
        assert!(TailscaleSidecarAdapter::new("bad-address")
            .connect(&ticket)
            .await
            .is_err());
        assert!(matches!(
            adapter
                .connect(&RoomTicket::generate(NetworkMode::Docker, "wrong"))
                .await,
            Err(NetError::ModeMismatch { .. })
        ));
    }

    #[tokio::test]
    async fn failed_handshakes_close_ipc_without_publishing_fake_peers() {
        timeout(Duration::from_secs(10), async {
            for bad in [
                b"not JSON\n".to_vec(),
                b"{\"type\":\"error\",\"message\":\"login required\"}\n".to_vec(),
                vec![b'x'; MAX_FRAME + 1],
            ] {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let adapter =
                    TailscaleSidecarAdapter::new(listener.local_addr().unwrap().to_string());
                let mut events = adapter.subscribe_peers();
                let server = tokio::spawn(async move {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut ipc = BufReader::new(socket);
                    assert!(matches!(
                        request(&mut ipc).await,
                        SidecarRequest::Connect { .. }
                    ));
                    ipc.get_mut().write_all(&bad).await.unwrap();
                    assert_eq!(ipc.read(&mut [0; 1]).await.unwrap(), 0);
                });
                assert!(matches!(
                    adapter
                        .connect(&RoomTicket::generate(NetworkMode::Tailscale, "bad"))
                        .await,
                    Err(NetError::Backend(_))
                ));
                assert!(adapter.local_endpoint().await.is_none());
                assert!(events.try_recv().is_err());
                adapter.disconnect().await.unwrap();
                server.await.unwrap();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cancelled_handshake_and_disconnect_close_ipc_and_allow_clean_reconnect() {
        timeout(Duration::from_secs(8), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let adapter = Arc::new(TailscaleSidecarAdapter::new(
                listener.local_addr().unwrap().to_string(),
            ));
            let ticket = RoomTicket::generate(NetworkMode::Tailscale, "cancel");
            let mut events = adapter.subscribe_peers();
            let (handshaking, handshake_started) = oneshot::channel();
            let (disconnecting, disconnect_started) = oneshot::channel();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut ipc = BufReader::new(socket);
                assert!(matches!(
                    request(&mut ipc).await,
                    SidecarRequest::Connect { .. }
                ));
                handshaking.send(()).unwrap();
                assert_eq!(ipc.read(&mut [0; 1]).await.unwrap(), 0);
                let mut disconnecting = Some(disconnecting);
                for rtt in [10.0, 30.0] {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut ipc = BufReader::new(socket);
                    assert!(matches!(
                        request(&mut ipc).await,
                        SidecarRequest::Connect { .. }
                    ));
                    respond(
                        &mut ipc,
                        SidecarResponse::Connected {
                            peer_id: "local".into(),
                            virtual_addr: "100.64.0.1:19443".parse().unwrap(),
                            listen_urls: vec![],
                            datagram_token: None,
                        },
                    )
                    .await;
                    loop {
                        match request(&mut ipc).await {
                            SidecarRequest::Peers => {
                                respond(
                                    &mut ipc,
                                    SidecarResponse::PeerList {
                                        peers: vec![peer(rtt)],
                                    },
                                )
                                .await
                            }
                            SidecarRequest::Disconnect => {
                                if let Some(disconnecting) = disconnecting.take() {
                                    // Deliberately withhold the response until the caller cancels.
                                    disconnecting.send(()).unwrap();
                                } else {
                                    respond(&mut ipc, SidecarResponse::Disconnected).await;
                                }
                                assert_eq!(ipc.read(&mut [0; 1]).await.unwrap(), 0);
                                break;
                            }
                            other => panic!("unexpected request {other:?}"),
                        }
                    }
                }
            });
            let connecting = {
                let adapter = adapter.clone();
                let ticket = ticket.clone();
                tokio::spawn(async move { adapter.connect(&ticket).await })
            };
            handshake_started.await.unwrap();
            connecting.abort();
            assert!(connecting.await.unwrap_err().is_cancelled());
            assert!(adapter.local_endpoint().await.is_none());
            assert!(events.try_recv().is_err());

            adapter.connect(&ticket).await.unwrap();
            assert_eq!(
                events.recv().await.unwrap(),
                PeerTopologyEvent::PeerJoined(peer(10.0))
            );
            let disconnect = {
                let adapter = adapter.clone();
                tokio::spawn(async move { adapter.disconnect().await })
            };
            disconnect_started.await.unwrap();
            disconnect.abort();
            assert!(disconnect.await.unwrap_err().is_cancelled());
            assert_eq!(
                events.recv().await.unwrap(),
                PeerTopologyEvent::PeerLeft {
                    peer_id: "remote".into()
                }
            );
            assert!(adapter.local_endpoint().await.is_none());
            assert!(adapter.peer_snapshot().await.unwrap().is_empty());

            adapter.connect(&ticket).await.unwrap();
            assert_eq!(
                events.recv().await.unwrap(),
                PeerTopologyEvent::PeerJoined(peer(30.0))
            );
            assert_eq!(adapter.peer_snapshot().await, Some(vec![peer(30.0)]));
            adapter.disconnect().await.unwrap();
            assert_eq!(
                events.recv().await.unwrap(),
                PeerTopologyEvent::PeerLeft {
                    peer_id: "remote".into()
                }
            );
            assert!(events.try_recv().is_err());
            server.await.unwrap();
        })
        .await
        .expect("cancelled IPC must close without detached workers");
    }

    #[tokio::test]
    async fn dropping_adapter_closes_live_ipc_and_publishes_departures() {
        timeout(Duration::from_secs(4), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let adapter = TailscaleSidecarAdapter::new(listener.local_addr().unwrap().to_string());
            let mut events = adapter.subscribe_peers();
            let server = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let mut ipc = BufReader::new(socket);
                request(&mut ipc).await;
                respond(
                    &mut ipc,
                    SidecarResponse::Connected {
                        peer_id: "local".into(),
                        virtual_addr: "100.64.0.1:19443".parse().unwrap(),
                        listen_urls: vec![],
                        datagram_token: None,
                    },
                )
                .await;
                assert_eq!(request(&mut ipc).await, SidecarRequest::Peers);
                respond(
                    &mut ipc,
                    SidecarResponse::PeerList {
                        peers: vec![peer(10.0)],
                    },
                )
                .await;
                assert_eq!(ipc.read(&mut [0; 1]).await.unwrap(), 0);
            });
            adapter
                .connect(&RoomTicket::generate(NetworkMode::Tailscale, "drop"))
                .await
                .unwrap();
            assert!(matches!(
                events.recv().await.unwrap(),
                PeerTopologyEvent::PeerJoined(_)
            ));
            drop(adapter);
            assert_eq!(
                events.recv().await.unwrap(),
                PeerTopologyEvent::PeerLeft {
                    peer_id: "remote".into()
                }
            );
            server.await.unwrap();
        })
        .await
        .expect("drop must abort the IPC worker");
    }

    #[tokio::test]
    async fn lost_ipc_clears_live_endpoint_and_emits_departures() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let adapter = TailscaleSidecarAdapter::new(listener.local_addr().unwrap().to_string());
        let mut events = adapter.subscribe_peers();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ipc = BufReader::new(socket);
            request(&mut ipc).await;
            respond(
                &mut ipc,
                SidecarResponse::Connected {
                    peer_id: "local".into(),
                    virtual_addr: "100.64.0.1:19443".parse().unwrap(),
                    listen_urls: vec![],
                    datagram_token: None,
                },
            )
            .await;
            assert_eq!(request(&mut ipc).await, SidecarRequest::Peers);
            respond(
                &mut ipc,
                SidecarResponse::PeerList {
                    peers: vec![peer(10.0)],
                },
            )
            .await;
        });
        adapter
            .connect(&RoomTicket::generate(NetworkMode::Tailscale, "loss"))
            .await
            .unwrap();
        assert!(matches!(
            events.recv().await.unwrap(),
            PeerTopologyEvent::PeerJoined(_)
        ));
        server.await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(4), events.recv())
                .await
                .unwrap()
                .unwrap(),
            PeerTopologyEvent::PeerLeft {
                peer_id: "remote".into()
            }
        );
        assert!(adapter.local_endpoint().await.is_none());
        assert!(adapter.peer_snapshot().await.unwrap().is_empty());
        assert!(adapter.disconnect().await.is_err());
        adapter.disconnect().await.unwrap();
    }
}
