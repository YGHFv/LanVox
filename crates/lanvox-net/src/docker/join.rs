//! One bounded admission attempt: stateless candidate probes, then one binding.
use super::*;
use rand::RngCore;
use std::net::{IpAddr, Ipv6Addr};
use tokio::net::lookup_host;
use tokio::time::timeout_at;

const MAX_CANDIDATES: usize = 32;
const COOKIE_PROBE_SLICE: Duration = Duration::from_millis(600);
const MAX_PROBE_SENDS: usize = 16;
const MAX_BOOTSTRAP_SENDS: usize = 20;
const RETRY: Duration = Duration::from_millis(250);

fn valid_relay_address(address: SocketAddr) -> bool {
    address.port() != 0
        && !address.ip().is_unspecified()
        && !address.ip().is_multicast()
        && !matches!(address.ip(), IpAddr::V4(ip) if ip.is_broadcast())
}

/// Bound raw resolver intake before validation/deduplication. Only retained
/// answers can participate; a family outside that prefix is not promised.
pub(super) fn order_candidates(addresses: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut unique = Vec::with_capacity(MAX_CANDIDATES);
    for address in addresses.into_iter().take(MAX_CANDIDATES) {
        if valid_relay_address(address) && !unique.contains(&address) {
            unique.push(address);
        }
    }
    let (v6, v4): (Vec<_>, Vec<_>) = unique.into_iter().partition(SocketAddr::is_ipv6);
    let mut ordered = Vec::with_capacity(v6.len() + v4.len());
    for index in 0..v6.len().max(v4.len()) {
        if let Some(address) = v6.get(index) {
            ordered.push(*address);
        }
        if let Some(address) = v4.get(index) {
            ordered.push(*address);
        }
    }
    ordered
}

/// Authority validation deliberately excludes URLs, credentials and scoped IPs.
async fn resolve_candidates(authority: &str) -> Result<Vec<SocketAddr>, NetError> {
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
            .then_some(vec![address])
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
    Ok(order_candidates(lookup_host((host, port)).await?))
}

pub(super) struct Joined {
    pub(super) socket: UdpSocket,
    pub(super) real: SocketAddr,
    pub(super) header: RelayHeader,
    pub(super) keys: RelayKeys,
    pub(super) client_id: RelayClientId,
    pub(super) own_ip: Ipv4Addr,
    pub(super) revision: u64,
    pub(super) peers: Vec<RelayPeer>,
    pub(super) replay: RelayReplayWindow,
}

struct CookieCandidate {
    socket: UdpSocket,
    real: SocketAddr,
    header: RelayHeader,
    expires_at_ms: u64,
    cookie: [u8; 32],
}

#[derive(Default)]
struct SendBudget {
    probes: usize,
    total: usize,
}
impl SendBudget {
    fn probe(&mut self) -> bool {
        if self.probes >= MAX_PROBE_SENDS {
            return false;
        }
        self.probes += 1;
        self.total += 1;
        true
    }
    fn confirm(&mut self) -> bool {
        if self.total >= MAX_BOOTSTRAP_SENDS {
            return false;
        }
        self.total += 1;
        true
    }
}

pub(super) async fn join(ticket: &RoomTicket) -> Result<Joined, NetError> {
    let authority = ticket
        .sfu_addr
        .as_deref()
        .ok_or_else(|| backend("Docker room ticket is missing relay sfu_addr"))?;
    join_with_resolver(ticket, resolve_candidates(authority)).await
}

/// The sole global timeout owns DNS and every socket/future. Dropping it cannot
/// leave a handshake or heartbeat task behind. OS resolver work may finish in
/// its own blocking pool; it has no adapter/socket to publish into.
pub(super) async fn join_with_resolver(
    ticket: &RoomTicket,
    resolver: impl std::future::Future<Output = Result<Vec<SocketAddr>, NetError>>,
) -> Result<Joined, NetError> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    timeout_at(deadline, async {
        let bootstrap = RelayKeys::bootstrap(ticket).map_err(wire_error)?;
        let candidates = order_candidates(resolver.await?);
        if candidates.is_empty() {
            return Err(backend("Docker relay DNS returned no usable candidates"));
        }
        let mut client_id = [0; 16];
        let mut nonce = [0; 32];
        rand::thread_rng().fill_bytes(&mut client_id);
        while nonce == [0; 32] {
            rand::thread_rng().fill_bytes(&mut nonce);
        }
        let mut budget = SendBudget::default();
        let mut probe_timed_out = false;
        for (index, real) in candidates.iter().copied().enumerate() {
            if budget.probes == MAX_PROBE_SENDS {
                return Err(backend("Docker relay Cookie probe send budget exhausted"));
            }
            let probe_deadline = if index + 1 == candidates.len() {
                deadline
            } else {
                deadline.min(Instant::now() + COOKIE_PROBE_SLICE)
            };
            let probing = probe_cookie(
                ticket.room_id,
                client_id,
                nonce,
                real,
                &bootstrap,
                &mut budget,
            );
            match timeout_at(probe_deadline, probing).await {
                Ok(Ok(candidate)) => {
                    // Only this owned source socket may ever send Confirm.
                    // An uncertain admission must never fall through to next.
                    return finish_join(candidate, client_id, &bootstrap, &mut budget).await;
                }
                Ok(Err(_)) => {}
                Err(_) => probe_timed_out = true,
            }
        }
        // Preserve the existing total-deadline category even when the final
        // candidate's timer fires on the same scheduler turn as the outer one.
        Err(backend(if probe_timed_out {
            "Docker relay DNS/join/snapshot timed out after 5 seconds"
        } else {
            "Docker relay candidates failed local bind, route or probe I/O"
        }))
    })
    .await
    .map_err(|_| backend("Docker relay DNS/join/snapshot timed out after 5 seconds"))?
}

async fn probe_cookie(
    room_id: [u8; 16],
    client_id: RelayClientId,
    nonce: [u8; 32],
    real: SocketAddr,
    bootstrap: &RelayKeys,
    budget: &mut SendBudget,
) -> Result<CookieCandidate, NetError> {
    let socket = UdpSocket::bind(SocketAddr::new(
        if real.is_ipv6() {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        },
        0,
    ))
    .await?;
    crate::adapters::configure_media_receive_buffer(&socket);
    socket.connect(real).await?;
    let mut header = RelayHeader {
        room_id,
        epoch: [0; 16],
        client_nonce: nonce,
        sequence: 0,
        issued_at_ms: wall_ms(),
    };
    let mut retry = tokio::time::interval(RETRY);
    retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Keep full UDP intake so Windows does not turn an oversized unauthenticated
    // packet into WSAEMSGSIZE. Allocate on the heap: this nested admission
    // future must remain safe on Windows' small test/runtime thread stacks.
    let mut buffer = vec![0; 65_536];
    loop {
        tokio::select! {
            _ = retry.tick(), if budget.probes < MAX_PROBE_SENDS => {
                if !budget.probe() { continue; }
                header.issued_at_ms = wall_ms();
                let packet = RelayPacket { header: header.clone(), body: RelayBody::Join { client_id } }
                    .encode_authenticated(bootstrap, RelayDirection::Client).map_err(wire_error)?;
                if let Err(error) = socket.send(&packet).await {
                    if !transient_udp(&error) { return Err(error.into()); }
                }
            }
            received = socket.recv_from(&mut buffer) => {
                let (length, source) = match received {
                    Ok(value) => value, Err(error) if transient_udp(&error) => continue,
                    Err(error) => return Err(error.into()),
                };
                if source != real || length > RELAY_MAX_OUTER_BYTES { continue; }
                let Ok(packet) = RelayPacket::decode_authenticated(&buffer[..length], bootstrap, RelayDirection::Server) else { continue; };
                if packet.header.room_id != room_id || packet.header.client_nonce != nonce
                    || validate_relay_timestamp(packet.header.issued_at_ms, wall_ms()).is_err() { continue; }
                if let RelayBody::Cookie { client_id: id, expires_at_ms, cookie } = packet.body {
                    // Expiry is in server wall-clock space. Preserve allowed
                    // +/-30s skew; only server-relative lifetime is compared.
                    if id != client_id || expires_at_ms < packet.header.issued_at_ms
                        || expires_at_ms.saturating_sub(packet.header.issued_at_ms) > 5_000 { continue; }
                    header.epoch = packet.header.epoch;
                    return Ok(CookieCandidate { socket, real, header, expires_at_ms, cookie });
                }
            }
        }
    }
}

async fn finish_join(
    candidate: CookieCandidate,
    client_id: RelayClientId,
    bootstrap: &RelayKeys,
    budget: &mut SendBudget,
) -> Result<Joined, NetError> {
    let CookieCandidate {
        socket,
        real,
        mut header,
        expires_at_ms,
        cookie,
    } = candidate;
    let keys = bootstrap
        .session(header.epoch, header.client_nonce)
        .map_err(wire_error)?;
    let mut ack = None::<(Ipv4Addr, u64)>;
    let mut snapshot = SnapshotAssembly::default();
    let mut complete = None::<(u64, Vec<RelayPeer>)>;
    let mut replay = RelayReplayWindow::new();
    let mut retry = tokio::time::interval(RETRY);
    retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut buffer = vec![0; 65_536];
    loop {
        tokio::select! {
            _ = retry.tick(), if budget.total < MAX_BOOTSTRAP_SENDS => {
                if !budget.confirm() { continue; }
                header.issued_at_ms = wall_ms();
                let packet = RelayPacket { header: header.clone(), body: RelayBody::JoinConfirm { client_id, expires_at_ms, cookie } }
                    .encode_authenticated(bootstrap, RelayDirection::Client).map_err(wire_error)?;
                if let Err(error) = socket.send(&packet).await {
                    if !transient_udp(&error) { return Err(error.into()); }
                }
            }
            received = socket.recv_from(&mut buffer) => {
                let (length, source) = match received {
                    Ok(value) => value, Err(error) if transient_udp(&error) => continue,
                    Err(error) => return Err(error.into()),
                };
                if source != real || length > RELAY_MAX_OUTER_BYTES { continue; }
                let bytes = &buffer[..length];
                let Ok((peek, kind)) = peek_relay_header(bytes) else { continue; };
                if peek.room_id != header.room_id || peek.client_nonce != header.client_nonce
                    || peek.epoch != header.epoch || validate_relay_timestamp(peek.issued_at_ms, wall_ms()).is_err() { continue; }
                let packet_keys = if kind.sequence_space().is_some() { &keys } else { bootstrap };
                let Ok(packet) = RelayPacket::decode_authenticated(bytes, packet_keys, RelayDirection::Server) else { continue; };
                match packet.body {
                    RelayBody::JoinAck { client_id: id, virtual_ip: ip, revision } if id == client_id && virtual_ip(ip) && revision > 0 => {
                        if ack.is_some_and(|(old, _)| old != ip) { return Err(backend("Docker relay changed its assigned address")); }
                        ack = Some((ip, revision));
                    }
                    RelayBody::JoinReject(_) => return Err(backend("Docker relay refused room admission")),
                    RelayBody::SnapshotPage { revision, index, count, peers } => {
                        let mut next = snapshot.clone();
                        let Ok(result) = next.ingest(revision, index, count, peers, Instant::now()) else { continue; };
                        match replay.accept(packet.header.sequence) {
                            Ok(()) => {}, Err(RelayError::SequenceGap) => return Err(backend("Docker relay control continuity lost")),
                            Err(_) => continue,
                        }
                        snapshot = next;
                        if let Some(peers) = result {
                            if complete.as_ref().is_none_or(|(old, _)| revision > *old) { complete = Some((revision, peers)); }
                        }
                    }
                    _ => {}
                }
                if let (Some((ip, min_revision)), Some((revision, peers))) = (ack, complete.as_ref()) {
                    if *revision >= min_revision {
                        if !peers.iter().any(|peer| peer.client_id == client_id && peer.virtual_ip == ip) {
                            return Err(backend("Docker relay membership snapshot does not contain its assigned self"));
                        }
                        return Ok(Joined { socket, real, header, keys, client_id, own_ip: ip,
                            revision: *revision, peers: peers.clone(), replay });
                    }
                }
            }
        }
    }
}
