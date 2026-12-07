//! LVSF v2 authenticated packet relay. Virtual addresses are logical socket
//! addresses only; this module never installs an interface or terminates QUIC.
use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use lanvox_proto::relay::*;
use lanvox_proto::{NetworkMode, RoomTicket};
use rand::RngCore;
use tokio::net::{lookup_host, UdpSocket};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Instant, MissedTickBehavior};

use crate::{
    AsyncDatagramSocket, LocalEndpoint, NetError, NetworkAdapter, PeerNodeInfo, PeerTopologyEvent,
    TunnelPrivilegeMode,
};

mod receive;
use receive::{Reassembly, SnapshotAssembly};
#[cfg(test)]
mod tests;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HEARTBEAT: Duration = Duration::from_secs(3);
const ACK_DEADLINE: Duration = Duration::from_secs(9);
const LEAVE_ADMISSION_TIMEOUT: Duration = Duration::from_millis(200);
const DATA_QUEUE_CAPACITY: usize = 480;
const CONTROL_QUEUE_CAPACITY: usize = 32;
const RECEIVE_QUEUE_CAPACITY: usize = 256;

fn backend(message: &str) -> NetError {
    NetError::Backend(message.into())
}
fn wire_error(_: RelayError) -> NetError {
    backend("Invalid LVSF v2 relay message or key context")
}
fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}
fn supported_port(port: u16) -> bool {
    matches!(port, 19443 | 19444)
}
fn transient_udp(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::WouldBlock
    )
}
fn virtual_ip(ip: Ipv4Addr) -> bool {
    (u32::from(Ipv4Addr::new(100, 64, 0, 1))..=u32::from(Ipv4Addr::new(100, 127, 255, 254)))
        .contains(&u32::from(ip))
}

fn valid_relay_address(address: SocketAddr) -> bool {
    address.port() != 0
        && !address.ip().is_unspecified()
        && !address.ip().is_multicast()
        && !matches!(address.ip(), IpAddr::V4(ip) if ip.is_broadcast())
}

/// Authority validation deliberately excludes URLs, credentials and scoped IPs.
async fn resolve_sfu_address(authority: &str) -> Result<SocketAddr, NetError> {
    if authority.len() > 261 || authority.contains('%') {
        return Err(backend(
            "Docker relay requires an unscoped host:port or [IPv6]:port",
        ));
    }
    let (host, port_text) = authority
        .rsplit_once(':')
        .ok_or_else(|| backend("Docker relay requires host:port or [IPv6]:port"))?;
    let port = port_text
        .parse::<u16>()
        .ok()
        .filter(|port| {
            *port != 0 && port_text.len() <= 5 && port_text.bytes().all(|b| b.is_ascii_digit())
        })
        .ok_or_else(|| backend("Docker relay requires a nonzero numeric port"))?;
    if let Ok(address) = authority.parse::<SocketAddr>() {
        return valid_relay_address(address)
            .then_some(address)
            .ok_or_else(|| backend("Docker relay requires a unicast address"));
    }
    let labels = host.strip_suffix('.').unwrap_or(host);
    if host.len() > 253
        || labels.is_empty()
        || !labels.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(backend("Docker relay accepts only a host:port authority"));
    }
    let mut addresses: Vec<_> = lookup_host((host, port))
        .await?
        .filter(|address| valid_relay_address(*address))
        .take(32)
        .collect();
    addresses.sort_unstable_by_key(|address| (!address.is_ipv6(), *address));
    addresses.dedup();
    for address in addresses {
        let socket = match UdpSocket::bind(if address.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        })
        .await
        {
            Ok(socket) => socket,
            Err(_) => continue,
        };
        if socket.connect(address).await.is_ok()
            && socket.local_addr().is_ok_and(|a| !a.ip().is_unspecified())
        {
            return Ok(address);
        }
    }
    Err(backend(
        "Docker relay DNS returned no endpoint with a usable local route",
    ))
}

struct Joined {
    socket: UdpSocket,
    real: SocketAddr,
    header: RelayHeader,
    keys: RelayKeys,
    client_id: RelayClientId,
    own_ip: Ipv4Addr,
    revision: u64,
    peers: Vec<RelayPeer>,
    replay: RelayReplayWindow,
}

/// No spawned task exists during connect, so dropping this future closes its
/// socket/DNS operation and leaves neither an endpoint nor a heartbeat behind.
async fn join(ticket: &RoomTicket) -> Result<Joined, NetError> {
    let bootstrap = RelayKeys::bootstrap(ticket).map_err(wire_error)?;
    let real = resolve_sfu_address(
        ticket
            .sfu_addr
            .as_deref()
            .ok_or_else(|| backend("Docker room ticket is missing relay sfu_addr"))?,
    )
    .await?;
    let socket = UdpSocket::bind(if real.is_ipv6() {
        SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0)
    } else {
        SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), 0)
    })
    .await?;
    crate::adapters::configure_media_receive_buffer(&socket);
    socket.connect(real).await?;
    let mut client_id = [0; 16];
    let mut nonce = [0; 32];
    rand::thread_rng().fill_bytes(&mut client_id);
    while nonce == [0; 32] {
        rand::thread_rng().fill_bytes(&mut nonce);
    }
    let mut header = RelayHeader {
        room_id: ticket.room_id,
        epoch: [0; 16],
        client_nonce: nonce,
        sequence: 0,
        issued_at_ms: wall_ms(),
    };
    let mut cookie = None;
    let mut keys = None;
    let mut ack = None::<(Ipv4Addr, u64)>;
    let mut snapshot = SnapshotAssembly::default();
    let mut complete = None::<(u64, Vec<RelayPeer>)>;
    let mut replay = RelayReplayWindow::new();
    let mut retry = tokio::time::interval(Duration::from_millis(250));
    retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut attempts = 0;
    // Windows reports WSAEMSGSIZE instead of truncating oversized UDP. Receive
    // the full bounded UDP payload, then reject size before parsing/authentication.
    let mut buffer = [0u8; 65_536];
    loop {
        tokio::select! {
            _ = retry.tick() => {
                if attempts >= 20 { return Err(backend("Docker relay join did not complete within 5 seconds")); }
                attempts += 1;
                header.issued_at_ms = wall_ms();
                let body = if let Some((expires_at_ms,cookie)) = cookie {
                    RelayBody::JoinConfirm { client_id, expires_at_ms, cookie }
                } else { RelayBody::Join { client_id } };
                let bytes = RelayPacket { header: header.clone(), body }
                    .encode_authenticated(&bootstrap, RelayDirection::Client).map_err(wire_error)?;
                if let Err(error)=socket.send(&bytes).await {
                    if !transient_udp(&error) { return Err(error.into()); }
                }
            }
            received = socket.recv_from(&mut buffer) => {
                let (length, source) = match received {
                    Ok(received)=>received,Err(error) if transient_udp(&error)=>continue,
                    Err(error)=>return Err(error.into()),
                };
                if source != real || length > RELAY_MAX_OUTER_BYTES { continue }
                let bytes = &buffer[..length];
                let Ok((peek,kind)) = peek_relay_header(bytes) else { continue };
                if peek.room_id != ticket.room_id || peek.client_nonce != nonce
                    || validate_relay_timestamp(peek.issued_at_ms,wall_ms()).is_err() { continue }
                let packet_keys = if kind.sequence_space().is_some() {
                    let Some(keys) = keys.as_ref() else { continue }; keys
                } else { &bootstrap };
                let Ok(packet) = RelayPacket::decode_authenticated(bytes,packet_keys,RelayDirection::Server) else { continue };
                match packet.body {
                    RelayBody::Cookie { client_id: id, expires_at_ms, cookie: value }
                        if id == client_id && expires_at_ms >= packet.header.issued_at_ms
                            && expires_at_ms.saturating_sub(packet.header.issued_at_ms) <= 5_000 => {
                        if header.epoch != [0;16] && header.epoch != packet.header.epoch { continue }
                        header.epoch = packet.header.epoch;
                        keys = Some(bootstrap.session(header.epoch,nonce).map_err(wire_error)?);
                        cookie = Some((expires_at_ms,value));
                        // Send confirmation immediately; subsequent retries remain bounded.
                        retry.reset_immediately();
                    }
                    RelayBody::JoinAck { client_id: id, virtual_ip: ip, revision }
                        if id == client_id && cookie.is_some() && packet.header.epoch == header.epoch
                            && virtual_ip(ip) && revision > 0 => {
                        if ack.is_some_and(|(old,_)| old != ip) { return Err(backend("Docker relay changed its assigned address")); }
                        ack = Some((ip,revision));
                    }
                    RelayBody::JoinReject(_) if cookie.is_some() && packet.header.epoch == header.epoch => {
                        return Err(backend("Docker relay refused room admission"));
                    }
                    RelayBody::SnapshotPage { revision,index,count,peers } if packet.header.epoch == header.epoch => {
                        let mut candidate = snapshot.clone();
                        let Ok(result) = candidate.ingest(revision,index,count,peers,Instant::now()) else { continue };
                        match replay.accept(packet.header.sequence) {
                            Ok(()) => {}, Err(RelayError::SequenceGap) => return Err(backend("Docker relay control continuity lost")),
                            Err(_) => continue,
                        }
                        snapshot = candidate;
                        if let Some(peers) = result {
                            if complete.as_ref().is_none_or(|(old,_)| revision > *old) { complete = Some((revision,peers)); }
                        }
                    }
                    _ => {}
                }
                if let (Some((ip,min_revision)),Some((revision,peers))) = (ack,complete.as_ref()) {
                    if *revision >= min_revision {
                        if !peers.iter().any(|peer| peer.client_id == client_id && peer.virtual_ip == ip) {
                            return Err(backend("Docker relay membership snapshot does not contain its assigned self"));
                        }
                        return Ok(Joined { socket,real,header, keys: keys.ok_or_else(|| backend("Docker relay session missing"))?,
                            client_id,own_ip:ip,revision:*revision,peers:peers.clone(),replay });
                    }
                }
            }
        }
    }
}

struct PortBinding {
    token: u64,
    sender: mpsc::Sender<InnerDatagram>,
}
struct InnerDatagram {
    bytes: Vec<u8>,
    source: SocketAddrV4,
}
#[derive(Default)]
struct Outgoing {
    control: VecDeque<Vec<u8>>,
    data: VecDeque<Vec<Vec<u8>>>,
    data_packets: usize,
    control_sequence: u64,
    data_sequence: u64,
    datagram_id: u64,
    leaving: bool,
    leave_admission: Option<(u64, oneshot::Sender<bool>)>,
}
impl Outgoing {
    fn next_control(&mut self) -> Result<u64, NetError> {
        self.control_sequence = self
            .control_sequence
            .checked_add(1)
            .ok_or_else(|| backend("Docker relay control sequence exhausted"))?;
        Ok(self.control_sequence)
    }
    fn pop(&mut self) -> Option<Vec<Vec<u8>>> {
        if let Some(packet) = self.control.pop_front() {
            return Some(vec![packet]);
        }
        let packets = self.data.pop_front()?;
        self.data_packets -= packets.len();
        Some(packets)
    }
}

struct Shared {
    closed: AtomicBool,
    shutdown: Notify,
    outgoing_ready: Notify,
    endpoint: LocalEndpoint,
    header: RelayHeader,
    keys: RelayKeys,
    own_id: RelayClientId,
    own_ip: Ipv4Addr,
    peers: Mutex<BTreeMap<Ipv4Addr, RelayPeer>>,
    ports: Mutex<BTreeMap<u16, PortBinding>>,
    next_binding: Mutex<u64>,
    outgoing: Mutex<Outgoing>,
    events: broadcast::Sender<PeerTopologyEvent>,
}
fn peer_info(peer: &RelayPeer) -> PeerNodeInfo {
    PeerNodeInfo {
        peer_id: relay_peer_id(peer.client_id),
        virtual_addr: SocketAddrV4::new(peer.virtual_ip, 19443).into(),
        is_direct_p2p: false,
        rtt_ms: 0.0,
        route_cost: 1,
        next_hop_peer_id: None,
    }
}
impl Shared {
    fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.ports.lock().unwrap().clear();
        let mut outgoing = self.outgoing.lock().unwrap();
        outgoing.control.clear();
        outgoing.data.clear();
        outgoing.data_packets = 0;
        outgoing.leave_admission.take();
        drop(outgoing);
        let peers = std::mem::take(&mut *self.peers.lock().unwrap());
        for peer in peers.values() {
            let _ = self.events.send(PeerTopologyEvent::PeerLeft {
                peer_id: relay_peer_id(peer.client_id),
            });
        }
        self.shutdown.notify_waiters();
        self.outgoing_ready.notify_one();
    }
    fn encode_control(
        &self,
        outgoing: &mut Outgoing,
        body: RelayBody<'_>,
    ) -> Result<(u64, Vec<u8>), NetError> {
        let seq = outgoing.next_control()?;
        let mut header = self.header.clone();
        header.sequence = seq;
        header.issued_at_ms = wall_ms();
        let bytes = RelayPacket { header, body }
            .encode_authenticated(&self.keys, RelayDirection::Client)
            .map_err(wire_error)?;
        Ok((seq, bytes))
    }
    fn install(&self, peers: Vec<RelayPeer>) -> Result<(), NetError> {
        if !peers
            .iter()
            .any(|peer| peer.client_id == self.own_id && peer.virtual_ip == self.own_ip)
        {
            return Err(backend("Docker relay membership removed or changed self"));
        }
        let next: BTreeMap<_, _> = peers
            .into_iter()
            .filter(|p| p.client_id != self.own_id)
            .map(|peer| (peer.virtual_ip, peer))
            .collect();
        let mut current = self.peers.lock().unwrap();
        if self.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        for peer in current
            .values()
            .filter(|p| next.get(&p.virtual_ip) != Some(p))
        {
            let _ = self.events.send(PeerTopologyEvent::PeerLeft {
                peer_id: relay_peer_id(peer.client_id),
            });
        }
        for peer in next
            .values()
            .filter(|p| current.get(&p.virtual_ip) != Some(p))
        {
            let _ = self
                .events
                .send(PeerTopologyEvent::PeerJoined(peer_info(peer)));
        }
        *current = next;
        Ok(())
    }
}

struct DockerRelaySession {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}
struct CloseOnDrop(Arc<Shared>);
impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}
impl Drop for DockerRelaySession {
    fn drop(&mut self) {
        self.shared.close();
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

/// Compatibility name retained for existing callers; implementation is v2 only.
pub struct DockerDirectAdapter {
    events: broadcast::Sender<PeerTopologyEvent>,
    operation: AsyncMutex<()>,
    session: Mutex<Option<DockerRelaySession>>,
}
impl DockerDirectAdapter {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(128);
        Self {
            events,
            operation: AsyncMutex::new(()),
            session: Mutex::new(None),
        }
    }
    fn shared(&self) -> Result<Arc<Shared>, NetError> {
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.shared.clone())
            .filter(|s| !s.closed.load(Ordering::Acquire))
            .ok_or(NetError::NotConnected)
    }
}
impl Default for DockerDirectAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NetworkAdapter for DockerDirectAdapter {
    fn mode(&self) -> NetworkMode {
        NetworkMode::Docker
    }
    async fn connect(&self, ticket: &RoomTicket) -> Result<LocalEndpoint, NetError> {
        if ticket.mode != self.mode() {
            return Err(NetError::ModeMismatch {
                expected: self.mode(),
                actual: ticket.mode,
            });
        }
        if ticket.sfu_cert_sha256.is_some() {
            return Err(backend(
                "LVSF v2 does not support a relay server certificate requirement",
            ));
        }
        let _operation = self.operation.lock().await;
        if self
            .session
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|s| !s.shared.closed.load(Ordering::Acquire))
        {
            return Err(backend("Docker adapter is already connected"));
        }
        // Retire a failed lifecycle before a fresh identity/nonce is allocated.
        let old = self.session.lock().unwrap().take();
        if let Some(mut old) = old {
            old.shared.close();
            if let Some(worker) = old.worker.take() {
                let _ = worker.await;
            }
        }
        let joined = timeout(CONNECT_TIMEOUT, join(ticket))
            .await
            .map_err(|_| backend("Docker relay DNS/join/snapshot timed out after 5 seconds"))??;
        let endpoint = LocalEndpoint {
            peer_id: relay_peer_id(joined.client_id),
            virtual_addr: SocketAddrV4::new(joined.own_ip, 19443).into(),
            mode: self.mode(),
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: vec![format!("udp://{}", joined.real)],
        };
        let shared = Arc::new(Shared {
            closed: AtomicBool::new(false),
            shutdown: Notify::new(),
            outgoing_ready: Notify::new(),
            endpoint: endpoint.clone(),
            header: joined.header,
            keys: joined.keys,
            own_id: joined.client_id,
            own_ip: joined.own_ip,
            peers: Mutex::new(BTreeMap::new()),
            ports: Mutex::new(BTreeMap::new()),
            next_binding: Mutex::new(0),
            outgoing: Mutex::new(Outgoing::default()),
            events: self.events.clone(),
        });
        shared.install(joined.peers)?;
        let worker_shared = shared.clone();
        let worker = tokio::spawn(async move {
            let _close = CloseOnDrop(worker_shared.clone());
            run_worker(
                worker_shared.clone(),
                joined.socket,
                joined.real,
                joined.revision,
                joined.replay,
            )
            .await;
        });
        *self.session.lock().unwrap() = Some(DockerRelaySession {
            shared,
            worker: Some(worker),
        });
        Ok(endpoint)
    }
    async fn disconnect(&self) -> Result<(), NetError> {
        let _operation = self.operation.lock().await;
        let old = self.session.lock().unwrap().take();
        if let Some(mut session) = old {
            // Keep the session's Drop guard live across the bounded wait. A
            // canceled disconnect still closes logical sockets and aborts its
            // worker. This receipt proves local UDP admission only, never receipt
            // by the relay or a network acknowledgment.
            let admission = {
                let mut outgoing = session.shared.outgoing.lock().unwrap();
                outgoing.leaving = true;
                outgoing.control.clear();
                outgoing.data.clear();
                outgoing.data_packets = 0;
                if !session.shared.closed.load(Ordering::Acquire) {
                    if let Ok((sequence, leave)) = session
                        .shared
                        .encode_control(&mut outgoing, RelayBody::Leave)
                    {
                        let (sender, receiver) = oneshot::channel();
                        outgoing.leave_admission = Some((sequence, sender));
                        outgoing.control.push_front(leave);
                        Some(receiver)
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            session.shared.outgoing_ready.notify_one();
            if let Some(admission) = admission {
                let _ = timeout(LEAVE_ADMISSION_TIMEOUT, admission).await;
            }
            session.shared.close();
            if let Some(worker) = session.worker.take() {
                let _ = worker.await;
            }
        }
        Ok(())
    }
    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent> {
        self.events.subscribe()
    }
    async fn local_endpoint(&self) -> Option<LocalEndpoint> {
        self.shared().ok().map(|s| s.endpoint.clone())
    }
    async fn peer_snapshot(&self) -> Option<Vec<PeerNodeInfo>> {
        Some(
            self.shared()
                .ok()
                .map(|s| s.peers.lock().unwrap().values().map(peer_info).collect())
                .unwrap_or_default(),
        )
    }
    async fn bind_datagram_socket(
        &self,
        port: u16,
    ) -> Result<Arc<dyn AsyncDatagramSocket>, NetError> {
        let shared = self.shared()?;
        if !supported_port(port) {
            return Err(backend(
                "Docker relay supports only logical ports 19443 and 19444",
            ));
        }
        let mut bindings = shared.ports.lock().unwrap();
        if shared.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        if bindings.contains_key(&port) {
            return Err(backend("Docker relay logical port is already bound"));
        }
        let token = {
            let mut next = shared.next_binding.lock().unwrap();
            *next = next
                .checked_add(1)
                .ok_or_else(|| backend("Docker relay binding counter exhausted"))?;
            *next
        };
        let (sender, receiver) = mpsc::channel(RECEIVE_QUEUE_CAPACITY);
        bindings.insert(port, PortBinding { token, sender });
        drop(bindings);
        Ok(Arc::new(RelayDatagramSocket {
            shared,
            port,
            token,
            receiver: AsyncMutex::new(receiver),
        }))
    }
}

struct RelayDatagramSocket {
    shared: Arc<Shared>,
    port: u16,
    token: u64,
    receiver: AsyncMutex<mpsc::Receiver<InnerDatagram>>,
}
impl Drop for RelayDatagramSocket {
    fn drop(&mut self) {
        let mut ports = self.shared.ports.lock().unwrap();
        if ports.get(&self.port).is_some_and(|p| p.token == self.token) {
            ports.remove(&self.port);
        }
    }
}
#[async_trait]
impl AsyncDatagramSocket for RelayDatagramSocket {
    fn local_addr(&self) -> Result<SocketAddr, NetError> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        Ok(SocketAddrV4::new(self.shared.own_ip, self.port).into())
    }
    async fn send_to(&self, bytes: &[u8], target: SocketAddr) -> Result<usize, NetError> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        let SocketAddr::V4(target) = target else {
            return Err(backend("Docker relay requires a logical IPv4 target"));
        };
        if !supported_port(target.port()) || bytes.is_empty() || bytes.len() > RELAY_MAX_INNER_BYTES
        {
            return Err(backend(
                "Docker relay requires ports 19443/19444 and 1..1200 inner bytes",
            ));
        }
        if !self.shared.peers.lock().unwrap().contains_key(target.ip()) {
            return Err(backend("Docker relay target is not a current room member"));
        }
        let count = bytes.len().div_ceil(RELAY_FRAGMENT_BYTES);
        let mut outgoing = self.shared.outgoing.lock().unwrap();
        if self.shared.closed.load(Ordering::Acquire) || outgoing.leaving {
            return Err(NetError::NotConnected);
        }
        if outgoing.data_packets + count > DATA_QUEUE_CAPACITY {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Docker relay outgoing queue is full",
            )
            .into());
        }
        let Some(id) = outgoing.datagram_id.checked_add(1) else {
            drop(outgoing);
            self.shared.close();
            return Err(backend("Docker relay datagram IDs exhausted"));
        };
        let Some(last_seq) = outgoing.data_sequence.checked_add(count as u64) else {
            drop(outgoing);
            self.shared.close();
            return Err(backend("Docker relay data sequence exhausted"));
        };
        let mut packets = Vec::with_capacity(count);
        for (index, payload) in bytes.chunks(RELAY_FRAGMENT_BYTES).enumerate() {
            let mut header = self.shared.header.clone();
            header.sequence = outgoing.data_sequence + index as u64 + 1;
            header.issued_at_ms = wall_ms();
            packets.push(
                RelayPacket {
                    header,
                    body: RelayBody::Data(RelayData {
                        source: SocketAddrV4::new(self.shared.own_ip, self.port),
                        target,
                        datagram_id: id,
                        fragment_index: index as u8,
                        fragment_count: count as u8,
                        total_len: bytes.len() as u16,
                        payload,
                    }),
                }
                .encode_authenticated(&self.shared.keys, RelayDirection::Client)
                .map_err(wire_error)?,
            );
        }
        outgoing.datagram_id = id;
        outgoing.data_sequence = last_seq;
        outgoing.data_packets += packets.len();
        outgoing.data.push_back(packets);
        drop(outgoing);
        self.shared.outgoing_ready.notify_one();
        Ok(bytes.len())
    }
    async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
        // Closing clears every sender. A held socket/connector cannot keep a
        // receive alive after disconnect; canceled callers never own fragments.
        let mut receiver = self.receiver.lock().await;
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        let datagram = receiver.recv().await.ok_or(NetError::NotConnected)?;
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(NetError::NotConnected);
        }
        let length = datagram.bytes.len().min(buf.len());
        buf[..length].copy_from_slice(&datagram.bytes[..length]);
        Ok((length, datagram.source.into()))
    }
}

async fn run_worker(
    shared: Arc<Shared>,
    socket: UdpSocket,
    real: SocketAddr,
    mut revision: u64,
    mut control: RelayReplayWindow,
) {
    let mut data_replay = RelayReplayWindow::new();
    let mut snapshot = SnapshotAssembly::default();
    let mut reassembly = Reassembly::default();
    let mut pending = VecDeque::<(u64, Instant)>::new();
    let mut last_ack = Instant::now();
    let mut next_heartbeat = Instant::now() + HEARTBEAT;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut buffer = [0u8; 65_536];
    loop {
        // Register before checking closed to prevent a missed shutdown wakeup.
        let shutdown = shared.shutdown.notified();
        tokio::pin!(shutdown);
        shutdown.as_mut().enable();
        if shared.closed.load(Ordering::Acquire) {
            break;
        }
        tokio::select! {
            _ = &mut shutdown => break,
            _ = tick.tick() => {
                let now = Instant::now();
                if now.duration_since(last_ack) >= ACK_DEADLINE { break }
                reassembly.expire(now);snapshot.expire(now);
                if now >= next_heartbeat {
                    let result = { let mut outgoing = shared.outgoing.lock().unwrap();
                        if outgoing.control.len() >= CONTROL_QUEUE_CAPACITY { Err(backend("Docker relay control queue is full")) }
                        else { shared.encode_control(&mut outgoing,RelayBody::Keepalive { installed_revision:revision })
                            .map(|(seq,packet)| { outgoing.control.push_back(packet);seq }) }
                    };
                    let Ok(seq) = result else { break };
                    pending.push_back((seq,now));while pending.len()>4 { pending.pop_front(); }
                    shared.outgoing_ready.notify_one();next_heartbeat=now+HEARTBEAT;
                }
            }
            _ = shared.outgoing_ready.notified() => {
                // Limit a drain so incoming control and shutdown remain responsive.
                for _ in 0..16 {
                    let batch = shared.outgoing.lock().unwrap().pop();
                    let Some(batch) = batch else { break };
                    for packet in batch {
                        let shutdown = shared.shutdown.notified();tokio::pin!(shutdown);
                        shutdown.as_mut().enable();
                        if shared.closed.load(Ordering::Acquire) { return }
                        let sent = tokio::select! { biased;
                            _ = &mut shutdown => return,
                            sent = socket.send(&packet) => sent,
                        };
                        if let Ok((header,RelayKind::Leave))=peek_relay_header(&packet) {
                            let mut outgoing=shared.outgoing.lock().unwrap();
                            if outgoing.leave_admission.as_ref().is_some_and(|(sequence,_)|*sequence==header.sequence) {
                                if let Some((_,receipt))=outgoing.leave_admission.take() {
                                    let _=receipt.send(sent.as_ref().is_ok_and(|length|*length==packet.len()));
                                }
                            }
                            return;
                        }
                        if shared.closed.load(Ordering::Acquire) { return }
                        if let Err(error)=sent { if !transient_udp(&error) { return } }
                    }
                }
                let outgoing = shared.outgoing.lock().unwrap();
                if !outgoing.control.is_empty() || !outgoing.data.is_empty() { shared.outgoing_ready.notify_one(); }
            }
            received = socket.recv_from(&mut buffer) => {
                let (length,source) = match received {
                    Ok(received)=>received,Err(error) if transient_udp(&error)=>continue,Err(_)=>break,
                };
                if source != real || length > RELAY_MAX_OUTER_BYTES { continue }
                let Ok(packet) = RelayPacket::decode_authenticated(&buffer[..length],&shared.keys,RelayDirection::Server) else { continue };
                if packet.header.room_id != shared.header.room_id || packet.header.epoch != shared.header.epoch
                    || packet.header.client_nonce != shared.header.client_nonce
                    || validate_relay_timestamp(packet.header.issued_at_ms,wall_ms()).is_err() { continue }
                match packet.body {
                    RelayBody::KeepaliveAck { request_sequence } => {
                        let Some(index) = pending.iter().position(|(seq,_)|*seq == request_sequence) else { continue };
                        match control.accept(packet.header.sequence) {
                            Ok(())=>{},Err(RelayError::SequenceGap)=>break,Err(_)=>continue,
                        }
                        pending.remove(index);last_ack=Instant::now();
                    }
                    RelayBody::SnapshotPage { revision:next,index,count,peers } => {
                        if next <= revision { continue }
                        let mut candidate = snapshot.clone();
                        let Ok(result) = candidate.ingest(next,index,count,peers,Instant::now()) else { continue };
                        if result.as_ref().is_some_and(|peers| !peers.iter().any(|p|p.client_id==shared.own_id && p.virtual_ip==shared.own_ip)) { break }
                        match control.accept(packet.header.sequence) {
                            Ok(())=>{},Err(RelayError::SequenceGap)=>break,Err(_)=>continue,
                        }
                        snapshot=candidate;
                        if let Some(peers)=result {
                            if shared.install(peers).is_err() { break }
                            reassembly.retain_sources(&shared.peers.lock().unwrap());revision=next;
                        }
                    }
                    RelayBody::Data(data) => {
                        if *data.target.ip()!=shared.own_ip || !shared.peers.lock().unwrap().contains_key(data.source.ip()) { continue }
                        let now=Instant::now();
                        if !reassembly.valid(&data,now) { continue }
                        match data_replay.accept(packet.header.sequence) {
                            Ok(())=>{},Err(RelayError::SequenceGap)=>break,Err(_)=>continue,
                        }
                        if let Some(bytes)=reassembly.ingest(&data,now) {
                            if let Some(port)=shared.ports.lock().unwrap().get(&data.target.port()) {
                                let _=port.sender.try_send(InnerDatagram { bytes,source:data.source });
                            }
                        }
                    }
                    _=>{}
                }
            }
        }
    }
}
