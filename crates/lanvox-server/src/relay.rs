//! Provisioned LVSF v2 packet routing. Inner datagrams stay opaque, including
//! peer-to-peer QUIC; room capability is not individual HTTP account identity.
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use hmac::{Hmac, Mac};
use lanvox_proto::{
    peek_relay_header, validate_relay_timestamp, NetworkMode, RelayBody, RelayDirection,
    RelayError, RelayHeader, RelayKeys, RelayPacket, RelayPeer, RelayRejectCode, RelayReplayWindow,
    RelaySequenceSpace, RoomTicket,
};
use sha2::Sha256;
use tokio::{net::UdpSocket, sync::oneshot, task::JoinHandle};

const MAX_ROOMS: usize = 256;
const MAX_LIVE_RETIRED: usize = 128;
const IDLE_MS: u64 = 15_000;
const RETIRED_MS: u64 = 60_001;
const COOKIE_MS: u64 = 5_000;
const OUTGOING_CAPACITY: usize = 512;
const CONTROL_RESERVE: usize = 32;
const FIRST_V4: u32 = u32::from_be_bytes([100, 64, 0, 1]);
const LAST_V4: u32 = u32::from_be_bytes([100, 127, 255, 254]);

pub type SharedRelayProvisions = Arc<RwLock<RelayProvisionSnapshot>>;

// No Debug/serde: these values contain relay-domain credentials.
struct Provision {
    root: [u8; 32],
    epoch: [u8; 16],
    max_peers: usize,
}

#[derive(Clone, Default)]
pub struct RelayProvisionSnapshot {
    rooms: BTreeMap<[u8; 16], Arc<Provision>>,
}

impl RelayProvisionSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_tickets<'a>(
        tickets: impl IntoIterator<Item = (&'a RoomTicket, u16)>,
    ) -> io::Result<Self> {
        let mut snapshot = Self::new();
        for (ticket, capacity) in tickets {
            snapshot.insert(ticket, capacity)?;
        }
        Ok(snapshot)
    }

    /// Same room/key preserves epoch. Capacity updates do not invalidate live
    /// bindings. A changed relay root invalidates every prior epoch immediately.
    pub fn insert(&mut self, ticket: &RoomTicket, max_peers: u16) -> io::Result<()> {
        if ticket.mode != NetworkMode::Docker || max_peers == 0 || ticket.sfu_cert_sha256.is_some()
        {
            return Err(invalid(
                "v2 provisioning requires a Docker room, nonzero capacity and no server TLS pin",
            ));
        }
        if !self.rooms.contains_key(&ticket.room_id) && self.rooms.len() >= MAX_ROOMS {
            return Err(invalid("v2 provision capacity exceeds 256 rooms"));
        }
        let root = RelayKeys::bootstrap(ticket)
            .map_err(|_| invalid("invalid relay room key"))?
            .relay_root();
        let max_peers = usize::from(max_peers).min(64);
        if let Some(old) = self.rooms.get(&ticket.room_id) {
            if old.root == root {
                if old.max_peers != max_peers {
                    self.rooms.insert(
                        ticket.room_id,
                        Arc::new(Provision {
                            root,
                            epoch: old.epoch,
                            max_peers,
                        }),
                    );
                }
                return Ok(());
            }
        }
        let mut epoch: [u8; 16] = rand::random();
        while epoch == [0; 16] {
            epoch = rand::random();
        }
        self.rooms.insert(
            ticket.room_id,
            Arc::new(Provision {
                root,
                epoch,
                max_peers,
            }),
        );
        Ok(())
    }

    pub fn remove(&mut self, room_id: &[u8; 16]) {
        self.rooms.remove(room_id);
    }

    pub fn len(&self) -> usize {
        self.rooms.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rooms.is_empty()
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&[u8; 16]) -> bool) {
        self.rooms.retain(|id, _| keep(id));
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

struct Bucket {
    tokens: u64,
    updated: u64,
    limit: u64,
}
impl Bucket {
    fn new(limit: u64, now: u64) -> Self {
        Self {
            tokens: limit * 1000,
            updated: now,
            limit,
        }
    }
    fn allow(&mut self, amount: u64, now: u64) -> bool {
        // Preserve fractional tokens, including repeated sub-token intervals.
        self.tokens = self
            .tokens
            .saturating_add(now.saturating_sub(self.updated).saturating_mul(self.limit))
            .min(self.limit * 1000);
        self.updated = now;
        let amount = amount.saturating_mul(1000);
        if self.tokens < amount {
            return false;
        }
        self.tokens -= amount;
        true
    }
}

struct Peer {
    id: [u8; 16],
    nonce: [u8; 32],
    address: SocketAddr,
    ip: Ipv4Addr,
    last_seen: u64,
    control_rx: RelayReplayWindow,
    data_rx: RelayReplayWindow,
    control_tx: u64,
    data_tx: u64,
    data_budget: Bucket,
    packet_budget: Bucket,
    control_budget: Bucket,
}
impl Peer {
    fn next_sequence(&mut self, space: RelaySequenceSpace) -> Option<u64> {
        let slot = match space {
            RelaySequenceSpace::Control => &mut self.control_tx,
            RelaySequenceSpace::Data => &mut self.data_tx,
        };
        *slot = slot.checked_add(1)?;
        Some(*slot)
    }
}

struct Room {
    epoch: [u8; 16],
    revision: u64,
    next_ip: u32,
    failed: bool,
    peers: BTreeMap<[u8; 32], Peer>,
    retired: BTreeMap<[u8; 32], u64>,
    data_budget: Bucket,
    packet_budget: Bucket,
    control_budget: Bucket,
}
impl Room {
    fn new(epoch: [u8; 16], now: u64) -> Self {
        Self {
            epoch,
            revision: 0,
            next_ip: FIRST_V4,
            failed: false,
            peers: BTreeMap::new(),
            retired: BTreeMap::new(),
            data_budget: Bucket::new(8 * 1024 * 1024, now),
            packet_budget: Bucket::new(16_384, now),
            control_budget: Bucket::new(256, now),
        }
    }
    fn bump(&mut self) -> bool {
        match self.revision.checked_add(1) {
            Some(next) => {
                self.revision = next;
                true
            }
            None => {
                self.failed = true;
                false
            }
        }
    }
    fn retire(&mut self, nonce: &[u8; 32], now: u64) -> bool {
        if self.peers.remove(nonce).is_none() {
            return false;
        }
        // Admission reserved this tombstone; no eviction of unexpired entries.
        self.retired.insert(*nonce, now.saturating_add(RETIRED_MS));
        self.bump()
    }
}

// A queued datagram remains authorized by this exact source assignment, not
// merely by its recipient. IPs are never reused within an epoch, including
// after a nonce's retirement tombstone expires and that nonce joins again.
struct SourceAssignment {
    nonce: [u8; 32],
    client_id: [u8; 16],
    virtual_ip: Ipv4Addr,
    address: SocketAddr,
}

struct Outgoing {
    room_id: [u8; 16],
    epoch: [u8; 16],
    root: [u8; 32],
    target: SocketAddr,
    nonce: [u8; 32],
    established: bool,
    source: Option<SourceAssignment>,
    bytes: Vec<u8>,
}

struct Machine {
    rooms: BTreeMap<[u8; 16], Room>,
    cookie_secret: [u8; 32],
    bootstrap_budget: Bucket,
    control: VecDeque<Outgoing>,
    data: VecDeque<Outgoing>,
}
impl Machine {
    fn new(cookie_secret: [u8; 32]) -> Self {
        Self {
            rooms: BTreeMap::new(),
            cookie_secret,
            bootstrap_budget: Bucket::new(256, 0),
            control: VecDeque::new(),
            data: VecDeque::new(),
        }
    }

    fn cookie_mac(
        &self,
        source: SocketAddr,
        header: &RelayHeader,
        id: [u8; 16],
        expiry: u64,
    ) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.cookie_secret)
            .expect("HMAC accepts a fixed 32-byte key");
        mac.update(b"lanvox/relay/v2/source-cookie");
        match source {
            SocketAddr::V4(v4) => {
                mac.update(&[4]);
                mac.update(&v4.ip().octets());
                mac.update(&v4.port().to_be_bytes());
            }
            SocketAddr::V6(v6) => {
                mac.update(&[6]);
                mac.update(&v6.ip().octets());
                mac.update(&v6.port().to_be_bytes());
                mac.update(&v6.scope_id().to_be_bytes());
            }
        }
        mac.update(&header.room_id);
        mac.update(&header.epoch);
        mac.update(&id);
        mac.update(&header.client_nonce);
        mac.update(&expiry.to_be_bytes());
        mac
    }

    fn enqueue(&mut self, output: Outgoing, control: bool) {
        if control {
            if self.control.len() + self.data.len() >= OUTGOING_CAPACITY
                && self.data.pop_back().is_none()
            {
                return;
            }
            self.control.push_back(output);
        } else if self.control.len() + self.data.len() < OUTGOING_CAPACITY - CONTROL_RESERVE {
            self.data.push_back(output);
        }
    }

    fn bootstrap_reply(
        &mut self,
        provision: &Provision,
        request: &RelayHeader,
        target: SocketAddr,
        body: RelayBody<'_>,
        wall: u64,
    ) {
        let header = RelayHeader {
            room_id: request.room_id,
            epoch: provision.epoch,
            client_nonce: request.client_nonce,
            sequence: 0,
            issued_at_ms: wall,
        };
        let keys = RelayKeys::from_relay_root(header.room_id, provision.root);
        if let Ok(bytes) =
            (RelayPacket { header, body }).encode_authenticated(&keys, RelayDirection::Server)
        {
            self.enqueue(
                Outgoing {
                    room_id: request.room_id,
                    epoch: provision.epoch,
                    root: provision.root,
                    target,
                    nonce: request.client_nonce,
                    established: false,
                    source: None,
                    bytes,
                },
                true,
            );
        }
    }

    fn send(
        &mut self,
        room_id: [u8; 16],
        provision: &Provision,
        nonce: [u8; 32],
        body: RelayBody<'_>,
        wall: u64,
    ) {
        let Some(space) = body.kind().sequence_space() else {
            return;
        };
        let Some(room) = self
            .rooms
            .get_mut(&room_id)
            .filter(|room| room.epoch == provision.epoch && !room.failed)
        else {
            return;
        };
        let source = if let RelayBody::Data(data) = &body {
            let Some(peer) = room
                .peers
                .values()
                .find(|peer| peer.ip == *data.source.ip())
            else {
                return;
            };
            Some(SourceAssignment {
                nonce: peer.nonce,
                client_id: peer.id,
                virtual_ip: peer.ip,
                address: peer.address,
            })
        } else {
            None
        };
        let Some(peer) = room.peers.get_mut(&nonce) else {
            return;
        };
        let Some(sequence) = peer.next_sequence(space) else {
            room.failed = true;
            return;
        };
        let header = RelayHeader {
            room_id,
            epoch: room.epoch,
            client_nonce: nonce,
            sequence,
            issued_at_ms: wall,
        };
        let keys = RelayKeys::from_relay_root(room_id, provision.root).session(room.epoch, nonce);
        let target = peer.address;
        if let Ok(keys) = keys {
            if let Ok(bytes) =
                (RelayPacket { header, body }).encode_authenticated(&keys, RelayDirection::Server)
            {
                self.enqueue(
                    Outgoing {
                        room_id,
                        epoch: provision.epoch,
                        root: provision.root,
                        target,
                        nonce,
                        established: true,
                        source,
                        bytes,
                    },
                    space == RelaySequenceSpace::Control,
                );
            }
        }
    }

    fn snapshot_to(
        &mut self,
        room_id: [u8; 16],
        provision: &Provision,
        recipients: &[[u8; 32]],
        wall: u64,
    ) {
        let Some(room) = self.rooms.get(&room_id) else {
            return;
        };
        let revision = room.revision;
        let mut peers: Vec<_> = room
            .peers
            .values()
            .map(|peer| RelayPeer {
                client_id: peer.id,
                virtual_ip: peer.ip,
            })
            .collect();
        peers.sort_unstable_by_key(|peer| peer.client_id);
        let count = peers.len().div_ceil(32).max(1) as u8;
        for nonce in recipients {
            for index in 0..count {
                let start = usize::from(index) * 32;
                let page = peers[start..peers.len().min(start + 32)].to_vec();
                self.send(
                    room_id,
                    provision,
                    *nonce,
                    RelayBody::SnapshotPage {
                        revision,
                        index,
                        count,
                        peers: page,
                    },
                    wall,
                );
            }
        }
    }

    fn snapshot_all(&mut self, room_id: [u8; 16], provision: &Provision, wall: u64) {
        let recipients: Vec<_> = self
            .rooms
            .get(&room_id)
            .map(|room| room.peers.keys().copied().collect())
            .unwrap_or_default();
        self.snapshot_to(room_id, provision, &recipients, wall);
    }

    fn expire(&mut self, provisions: &RelayProvisionSnapshot, wall: u64, now: u64) {
        self.rooms.retain(|id, room| {
            provisions
                .rooms
                .get(id)
                .is_some_and(|p| p.epoch == room.epoch)
        });
        let mut changed = Vec::new();
        for (id, room) in &mut self.rooms {
            room.retired.retain(|_, until| *until > now);
            let expired: Vec<_> = room
                .peers
                .iter()
                .filter(|(_, peer)| now.saturating_sub(peer.last_seen) >= IDLE_MS)
                .map(|(nonce, _)| *nonce)
                .collect();
            let mut updated = false;
            for nonce in expired {
                updated |= room.retire(&nonce, now);
            }
            if updated {
                changed.push(*id);
            }
        }
        for id in changed {
            if let Some(provision) = provisions.rooms.get(&id) {
                self.snapshot_all(id, provision, wall);
            }
        }
    }

    fn receive(
        &mut self,
        bytes: &[u8],
        source: SocketAddr,
        provisions: &RelayProvisionSnapshot,
        wall: u64,
        now: u64,
    ) {
        let Ok((header, kind)) = peek_relay_header(bytes) else {
            return;
        };
        let Some(provision) = provisions.rooms.get(&header.room_id) else {
            return;
        };
        let bootstrap = RelayKeys::from_relay_root(header.room_id, provision.root);
        let keys = if kind.sequence_space().is_some() {
            if header.epoch != provision.epoch {
                return;
            }
            let Ok(keys) = bootstrap.session(header.epoch, header.client_nonce) else {
                return;
            };
            keys
        } else {
            bootstrap
        };
        let Ok(packet) = RelayPacket::decode_authenticated(bytes, &keys, RelayDirection::Client)
        else {
            return;
        };
        if validate_relay_timestamp(packet.header.issued_at_ms, wall).is_err() {
            return;
        }
        match packet.body {
            RelayBody::Join { client_id } => {
                if !self.bootstrap_budget.allow(1, now) {
                    return;
                }
                let mut header = packet.header;
                header.epoch = provision.epoch;
                let Some(expires_at_ms) = wall.checked_add(COOKIE_MS) else {
                    return;
                };
                let cookie = self
                    .cookie_mac(source, &header, client_id, expires_at_ms)
                    .finalize()
                    .into_bytes()
                    .into();
                self.bootstrap_reply(
                    provision,
                    &header,
                    source,
                    RelayBody::Cookie {
                        client_id,
                        expires_at_ms,
                        cookie,
                    },
                    wall,
                );
            }
            RelayBody::JoinConfirm {
                client_id,
                expires_at_ms,
                cookie,
            } => {
                if packet.header.epoch != provision.epoch
                    || expires_at_ms < wall
                    || expires_at_ms.saturating_sub(wall) > COOKIE_MS
                    || self
                        .cookie_mac(source, &packet.header, client_id, expires_at_ms)
                        .verify_slice(&cookie)
                        .is_err()
                    || !self.bootstrap_budget.allow(1, now)
                {
                    return;
                }
                if self
                    .rooms
                    .get(&header.room_id)
                    .is_some_and(|room| room.epoch != provision.epoch)
                {
                    self.rooms.remove(&header.room_id);
                }
                let room = self
                    .rooms
                    .entry(header.room_id)
                    .or_insert_with(|| Room::new(provision.epoch, now));
                room.retired.retain(|_, until| *until > now);
                let rejection = if room.failed {
                    Some(RelayRejectCode::ProvisionChanged)
                } else if room.retired.contains_key(&header.client_nonce) {
                    Some(RelayRejectCode::Conflict)
                } else if let Some(peer) = room.peers.get(&header.client_nonce) {
                    (peer.id != client_id || peer.address != source)
                        .then_some(RelayRejectCode::Conflict)
                } else if room.peers.values().any(|peer| peer.id == client_id) {
                    Some(RelayRejectCode::Conflict)
                } else if room.peers.len() >= provision.max_peers
                    || room.peers.len() + room.retired.len() >= MAX_LIVE_RETIRED
                    || room.next_ip > LAST_V4
                {
                    Some(RelayRejectCode::Full)
                } else {
                    None
                };
                if let Some(reason) = rejection {
                    self.bootstrap_reply(
                        provision,
                        &header,
                        source,
                        RelayBody::JoinReject(reason),
                        wall,
                    );
                    return;
                }
                let inserted = !room.peers.contains_key(&header.client_nonce);
                if inserted {
                    if !room.bump() {
                        return;
                    }
                    let ip = Ipv4Addr::from(room.next_ip);
                    room.next_ip += 1;
                    room.peers.insert(
                        header.client_nonce,
                        Peer {
                            id: client_id,
                            nonce: header.client_nonce,
                            address: source,
                            ip,
                            last_seen: now,
                            control_rx: RelayReplayWindow::new(),
                            data_rx: RelayReplayWindow::new(),
                            control_tx: 0,
                            data_tx: 0,
                            data_budget: Bucket::new(2 * 1024 * 1024, now),
                            packet_budget: Bucket::new(4096, now),
                            control_budget: Bucket::new(32, now),
                        },
                    );
                }
                let peer = &room.peers[&header.client_nonce];
                let body = RelayBody::JoinAck {
                    client_id,
                    virtual_ip: peer.ip,
                    revision: room.revision,
                };
                self.bootstrap_reply(provision, &header, source, body, wall);
                if inserted {
                    self.snapshot_all(header.room_id, provision, wall);
                } else {
                    self.snapshot_to(header.room_id, provision, &[header.client_nonce], wall);
                }
            }
            body => {
                let Some(room) = self
                    .rooms
                    .get_mut(&header.room_id)
                    .filter(|room| room.epoch == provision.epoch && !room.failed)
                else {
                    return;
                };
                let Some(peer) = room.peers.get(&header.client_nonce).filter(|peer| {
                    peer.address == source && now.saturating_sub(peer.last_seen) < IDLE_MS
                }) else {
                    return;
                };
                let destination = match &body {
                    RelayBody::Data(data) => {
                        if *data.source.ip() != peer.ip {
                            return;
                        }
                        let Some(target) = room.peers.values().find(|target| {
                            target.ip == *data.target.ip()
                                && target.nonce != peer.nonce
                                && now.saturating_sub(target.last_seen) < IDLE_MS
                        }) else {
                            return;
                        };
                        Some(target.nonce)
                    }
                    RelayBody::Keepalive { .. } | RelayBody::Leave => None,
                    _ => return,
                };
                let peer = room
                    .peers
                    .get_mut(&header.client_nonce)
                    .expect("binding checked");
                let is_data = kind.sequence_space() == Some(RelaySequenceSpace::Data);
                let replay = if is_data {
                    &mut peer.data_rx
                } else {
                    &mut peer.control_rx
                };
                match replay.accept(header.sequence) {
                    Ok(()) => {}
                    Err(RelayError::SequenceGap) => {
                        room.retire(&header.client_nonce, now);
                        self.snapshot_all(header.room_id, provision, wall);
                        return;
                    }
                    Err(_) => return,
                }
                peer.last_seen = now;
                if is_data {
                    if !peer.packet_budget.allow(1, now)
                        || !room.packet_budget.allow(1, now)
                        || !peer.data_budget.allow(bytes.len() as u64, now)
                        || !room.data_budget.allow(bytes.len() as u64, now)
                    {
                        return;
                    }
                } else if !peer.control_budget.allow(1, now) || !room.control_budget.allow(1, now) {
                    return;
                }
                match body {
                    RelayBody::Data(data) => self.send(
                        header.room_id,
                        provision,
                        destination.expect("data destination checked"),
                        RelayBody::Data(data),
                        wall,
                    ),
                    RelayBody::Keepalive { installed_revision } => {
                        let revision = room.revision;
                        self.send(
                            header.room_id,
                            provision,
                            header.client_nonce,
                            RelayBody::KeepaliveAck {
                                request_sequence: header.sequence,
                            },
                            wall,
                        );
                        if installed_revision != revision {
                            self.snapshot_to(
                                header.room_id,
                                provision,
                                &[header.client_nonce],
                                wall,
                            );
                        }
                    }
                    RelayBody::Leave => {
                        room.retire(&header.client_nonce, now);
                        self.snapshot_all(header.room_id, provision, wall);
                    }
                    _ => {}
                }
            }
        }
    }

    fn output_current(
        &self,
        output: &Outgoing,
        provisions: &RelayProvisionSnapshot,
        now: u64,
    ) -> bool {
        provisions
            .rooms
            .get(&output.room_id)
            .is_some_and(|p| p.epoch == output.epoch && p.root == output.root)
            && (!output.established
                || self
                    .rooms
                    .get(&output.room_id)
                    .filter(|room| !room.failed && room.epoch == output.epoch)
                    .and_then(|room| room.peers.get(&output.nonce))
                    .is_some_and(|peer| peer.address == output.target))
            && output.source.as_ref().is_none_or(|source| {
                self.rooms
                    .get(&output.room_id)
                    .filter(|room| !room.failed && room.epoch == output.epoch)
                    .and_then(|room| room.peers.get(&source.nonce))
                    .is_some_and(|peer| {
                        peer.id == source.client_id
                            && peer.ip == source.virtual_ip
                            && peer.address == source.address
                            && now.saturating_sub(peer.last_seen) < IDLE_MS
                    })
            })
    }

    fn flush_output(
        &mut self,
        socket: &UdpSocket,
        provisions: &SharedRelayProvisions,
        now: impl Fn() -> u64,
    ) {
        // A bad/unreachable recipient never occupies the receive loop. Reserved
        // control queue is drained first. Source, recipient and provisioning are
        // rechecked under the same read guard as nonblocking kernel admission.
        for _ in 0..64 {
            let control = !self.control.is_empty();
            let Some(output) = self.control.pop_front().or_else(|| self.data.pop_front()) else {
                break;
            };
            let current = provisions.read().unwrap();
            if self.output_current(&output, &current, now()) {
                if let Err(error) = socket.try_send_to(&output.bytes, output.target) {
                    if error.kind() == io::ErrorKind::WouldBlock {
                        if control {
                            self.control.push_front(output);
                        } else {
                            self.data.push_front(output);
                        }
                        break;
                    }
                }
            }
        }
    }
}

pub struct RelayV2Server {
    local_addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<io::Result<()>>>,
}
impl RelayV2Server {
    pub async fn bind(address: SocketAddr, provisions: SharedRelayProvisions) -> io::Result<Self> {
        let socket = UdpSocket::bind(address).await?;
        // Restarting a listener resets replay memory. Install a fresh epoch
        // before reading any datagrams so recorded established packets fail.
        for provision in provisions.write().unwrap().rooms.values_mut() {
            let mut epoch = rand::random();
            while epoch == [0; 16] {
                epoch = rand::random();
            }
            *provision = Arc::new(Provision {
                root: provision.root,
                epoch,
                max_peers: provision.max_peers,
            });
        }
        let local_addr = socket.local_addr()?;
        let (shutdown, receiver) = oneshot::channel();
        let task = tokio::spawn(run(socket, provisions, receiver));
        Ok(Self {
            local_addr,
            shutdown: Some(shutdown),
            task: Some(task),
        })
    }
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
    pub async fn shutdown(&mut self) -> io::Result<()> {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
        if let Some(task) = self.task.take() {
            task.await.map_err(io::Error::other)??;
        }
        Ok(())
    }
}
impl Drop for RelayV2Server {
    fn drop(&mut self) {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn run(
    socket: UdpSocket,
    provisions: SharedRelayProvisions,
    mut shutdown: oneshot::Receiver<()>,
) -> io::Result<()> {
    let mut machine = Machine::new(rand::random());
    let started = Instant::now();
    // Receive entire UDP packets before codec length validation, including on
    // Windows where a short buffer can produce WSAEMSGSIZE rather than truncation.
    let mut buffer = vec![0; 65_536];
    let mut expiry = tokio::time::interval(Duration::from_millis(250));
    expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => return Ok(()),
            _ = expiry.tick() => {
                let current = provisions.read().unwrap();
                machine.expire(&current, wall_ms(), started.elapsed().as_millis() as u64);
            }
            ready = socket.writable(), if !machine.control.is_empty() || !machine.data.is_empty() => {
                ready?;
            }
            received = socket.recv_from(&mut buffer) => {
                match received {
                    Ok((length, source)) => {
                        let current = provisions.read().unwrap();
                        machine.receive(&buffer[..length], source, &current, wall_ms(), started.elapsed().as_millis() as u64);
                    }
                    Err(error) if matches!(error.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused | io::ErrorKind::Interrupted) => {},
                    Err(error) => return Err(error),
                }
            }
        }
        machine.flush_output(&socket, &provisions, || {
            started.elapsed().as_millis() as u64
        });
    }
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
