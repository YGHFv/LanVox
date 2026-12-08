//! Checks a deployed HTTP API and its published UDP relay using synthetic users.
//! Usage: cargo run -p lanvox-server --example relay_smoke -- http://127.0.0.1:19443
//! The server must advertise the endpoint reachable from this process.
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use lanvox_proto::{
    peek_relay_header, RelayBody, RelayData, RelayDirection, RelayHeader, RelayKeys, RelayPacket,
    RoomTicket,
};
use serde_json::{json, Value};
use tokio::net::UdpSocket;

type CheckResult<T> = Result<T, Box<dyn std::error::Error>>;
const PROBE: &[u8] = b"LanVox relay UDP test";

fn failure(message: &'static str) -> Box<dyn std::error::Error> {
    io::Error::other(message).into()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock must be after Unix epoch")
        .as_millis() as u64
}

struct Member {
    socket: UdpSocket,
    header: RelayHeader,
    session: RelayKeys,
    bootstrap: RelayKeys,
    ip: Ipv4Addr,
}

impl Member {
    async fn join(ticket: &RoomTicket) -> CheckResult<Self> {
        let endpoint = ticket
            .sfu_addr
            .as_deref()
            .ok_or_else(|| failure("missing relay endpoint"))?;
        let address = tokio::net::lookup_host(endpoint)
            .await?
            .next()
            .ok_or_else(|| failure("relay DNS returned no address"))?;
        let socket = UdpSocket::bind(if address.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        })
        .await?;
        socket.connect(address).await?;
        let keys = RelayKeys::bootstrap(ticket)?;
        let client_id = rand::random();
        let mut header = RelayHeader {
            room_id: ticket.room_id,
            epoch: [0; 16],
            client_nonce: rand::random(),
            sequence: 0,
            issued_at_ms: now_ms(),
        };
        let join = RelayPacket {
            header: header.clone(),
            body: RelayBody::Join { client_id },
        }
        .encode_authenticated(&keys, RelayDirection::Client)?;
        let mut buffer = [0; 1233];
        let cookie = tokio::time::timeout(Duration::from_secs(5), async {
            let mut retry = tokio::time::interval(Duration::from_millis(200));
            loop {
                tokio::select! {
                    _ = retry.tick() => { socket.send(&join).await?; }
                    received = socket.recv(&mut buffer) => {
                        let count = received?;
                        let packet = RelayPacket::decode_authenticated(&buffer[..count], &keys, RelayDirection::Server)?;
                        if packet.header.client_nonce != header.client_nonce { return Err(failure("cookie nonce mismatch")); }
                        if let RelayBody::Cookie { client_id: id, expires_at_ms, cookie } = packet.body {
                            if id != client_id { return Err(failure("cookie member mismatch")); }
                            return Ok((packet.header.epoch, expires_at_ms, cookie));
                        }
                    }
                }
            }
        }).await??;
        header.epoch = cookie.0;
        header.issued_at_ms = now_ms();
        let confirm = RelayPacket {
            header: header.clone(),
            body: RelayBody::JoinConfirm {
                client_id,
                expires_at_ms: cookie.1,
                cookie: cookie.2,
            },
        }
        .encode_authenticated(&keys, RelayDirection::Client)?;
        let session = keys.session(header.epoch, header.client_nonce)?;
        let ip = tokio::time::timeout(Duration::from_secs(5), async {
            let mut retry = tokio::time::interval(Duration::from_millis(200));
            let mut ip = None;
            let mut installed = None;
            loop {
                tokio::select! {
                    _ = retry.tick() => { socket.send(&confirm).await?; }
                    received = socket.recv(&mut buffer) => {
                        let count = received?;
                        let (_, kind) = peek_relay_header(&buffer[..count])?;
                        let packet = RelayPacket::decode_authenticated(&buffer[..count], if kind.sequence_space().is_none() { &keys } else { &session }, RelayDirection::Server)?;
                        if packet.header.epoch != header.epoch || packet.header.client_nonce != header.client_nonce { return Err(failure("join response session mismatch")); }
                        match packet.body {
                            RelayBody::JoinAck { client_id: id, virtual_ip, .. } if id == client_id => ip = Some(virtual_ip),
                            RelayBody::SnapshotPage { count: 1, peers, .. } => {
                                installed = peers.into_iter().find(|p| p.client_id == client_id).map(|p| p.virtual_ip);
                            }
                            _ => {}
                        }
                        if let (Some(ip), Some(snapshot_ip)) = (ip, installed) {
                            if ip != snapshot_ip { return Err(failure("snapshot assignment mismatch")); }
                            return Ok(ip);
                        }
                    }
                }
            }
        }).await??;
        Ok(Self {
            socket,
            header,
            session,
            bootstrap: keys,
            ip,
        })
    }

    async fn send_to(&self, target: Ipv4Addr) -> CheckResult<()> {
        let mut header = self.header.clone();
        header.sequence = 1;
        header.issued_at_ms = now_ms();
        let packet = RelayPacket {
            header,
            body: RelayBody::Data(RelayData {
                source: SocketAddrV4::new(self.ip, 19444),
                target: SocketAddrV4::new(target, 19444),
                datagram_id: 1,
                fragment_index: 0,
                fragment_count: 1,
                total_len: PROBE.len() as u16,
                payload: PROBE,
            }),
        }
        .encode_authenticated(&self.session, RelayDirection::Client)?;
        self.socket.send(&packet).await?;
        Ok(())
    }

    async fn receive_from(&self, source: Ipv4Addr) -> CheckResult<()> {
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut buffer = [0; 1233];
            loop {
                let count = self.socket.recv(&mut buffer).await?;
                let (_, kind) = peek_relay_header(&buffer[..count])?;
                let packet = RelayPacket::decode_authenticated(
                    &buffer[..count],
                    if kind.sequence_space().is_none() {
                        &self.bootstrap
                    } else {
                        &self.session
                    },
                    RelayDirection::Server,
                )?;
                if let RelayBody::Data(data) = packet.body {
                    if data.source != SocketAddrV4::new(source, 19444)
                        || data.target != SocketAddrV4::new(self.ip, 19444)
                        || data.payload != PROBE
                    {
                        return Err(failure("UDP relay payload or route mismatch"));
                    }
                    return Ok(());
                }
            }
        })
        .await?
    }

    async fn leave(&self) -> CheckResult<()> {
        let mut header = self.header.clone();
        header.sequence = 1;
        header.issued_at_ms = now_ms();
        let packet = RelayPacket {
            header,
            body: RelayBody::Leave,
        }
        .encode_authenticated(&self.session, RelayDirection::Client)?;
        self.socket.send(&packet).await?;
        Ok(())
    }
}

async fn smoke(base: &str) -> CheckResult<()> {
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let session: Value = http.post(format!("{base}/api/v1/auth/register"))
        .json(&json!({"username": format!("smoke_{:016x}", rand::random::<u64>()), "password": format!("{:032x}", rand::random::<u128>()), "displayName": "Relay verification"}))
        .send().await?.error_for_status()?.json().await?;
    let token = session["token"]
        .as_str()
        .ok_or_else(|| failure("registration missing token"))?;
    let mut room_id = None;
    // Room/session cleanup is best effort after any later parse or UDP failure.
    // The synthetic account remains because the API has no account deletion.
    let check = async {
        let room: Value = http
            .post(format!("{base}/api/v1/rooms"))
            .bearer_auth(token)
            .json(&json!({"roomName": "UDP smoke", "mode": "docker", "maxMembers": 2}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        room_id = Some(
            room["roomId"]
                .as_str()
                .ok_or_else(|| failure("missing room id"))?
                .to_owned(),
        );
        let ticket = RoomTicket::from_uri(
            room["ticketUri"]
                .as_str()
                .ok_or_else(|| failure("missing ticket"))?,
        )?;
        let a = Member::join(&ticket).await?;
        let b = Member::join(&ticket).await?;
        a.send_to(b.ip).await?;
        b.receive_from(a.ip).await?;
        b.send_to(a.ip).await?;
        a.receive_from(b.ip).await?;
        a.leave().await?;
        b.leave().await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    }
    .await;
    let cleanup = if let Some(room_id) = room_id {
        http.delete(format!("{base}/api/v1/rooms/{room_id}"))
            .bearer_auth(token)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map(|_| ())
    } else {
        Ok(())
    };
    let logout = http
        .post(format!("{base}/api/v1/auth/logout"))
        .bearer_auth(token)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    check?;
    cleanup?;
    logout?;
    Ok(())
}

#[tokio::main]
async fn main() -> CheckResult<()> {
    let base = std::env::args()
        .nth(1)
        .ok_or_else(|| failure("pass the HTTP API URL"))?;
    let base = base.trim_end_matches('/');
    smoke(base).await?;
    println!("Relay smoke passed: HTTP provisioning, two authenticated UDP members, bidirectional routed payload, cleanup.");
    Ok(())
}
