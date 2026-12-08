use super::*;
use lanvox_proto::{RelayData, RelayKind};
use std::net::SocketAddrV4;

const WALL: u64 = 1_000_000;

struct Client {
    id: [u8; 16],
    nonce: [u8; 32],
    epoch: [u8; 16],
    address: SocketAddr,
    ip: Ipv4Addr,
    keys: RelayKeys,
    room_id: [u8; 16],
}
impl Client {
    fn new(ticket: &RoomTicket, index: u8) -> Self {
        Self {
            id: [index; 16],
            nonce: [index; 32],
            epoch: [0; 16],
            address: SocketAddr::from(([127, 0, 0, 1], 20_000 + u16::from(index))),
            ip: Ipv4Addr::UNSPECIFIED,
            keys: RelayKeys::bootstrap(ticket).unwrap(),
            room_id: ticket.room_id,
        }
    }
    fn packet(&self, body: RelayBody<'_>, sequence: u64) -> Vec<u8> {
        let keys = if body.kind().sequence_space().is_some() {
            self.keys.session(self.epoch, self.nonce).unwrap()
        } else {
            self.keys.clone()
        };
        RelayPacket {
            header: RelayHeader {
                room_id: self.room_id,
                epoch: self.epoch,
                client_nonce: self.nonce,
                sequence,
                issued_at_ms: WALL,
            },
            body,
        }
        .encode_authenticated(&keys, RelayDirection::Client)
        .unwrap()
    }
    fn decode<'a>(&self, bytes: &'a [u8]) -> RelayPacket<'a> {
        let (_, kind) = peek_relay_header(bytes).unwrap();
        let keys = if kind.sequence_space().is_some() {
            self.keys.session(self.epoch, self.nonce).unwrap()
        } else {
            self.keys.clone()
        };
        RelayPacket::decode_authenticated(bytes, &keys, RelayDirection::Server).unwrap()
    }
    fn data(&self, target: &Self, sequence: u64) -> Vec<u8> {
        self.packet(
            RelayBody::Data(RelayData {
                source: SocketAddrV4::new(self.ip, 19443),
                target: SocketAddrV4::new(target.ip, 19444),
                datagram_id: sequence,
                fragment_index: 0,
                fragment_count: 1,
                total_len: 6,
                payload: b"opaque",
            }),
            sequence,
        )
    }
}

fn fixture(capacity: u16) -> (RoomTicket, RelayProvisionSnapshot, Machine) {
    let ticket = RoomTicket::generate(NetworkMode::Docker, "relay-test");
    let provisions = RelayProvisionSnapshot::from_tickets([(&ticket, capacity)]).unwrap();
    (ticket, provisions, Machine::new([9; 32]))
}
fn cookie(
    machine: &mut Machine,
    provisions: &RelayProvisionSnapshot,
    client: &mut Client,
    now: u64,
) -> Vec<u8> {
    // Every fresh source-cookie exchange starts with a canonical Join. A
    // previous rejection may have already supplied this client's epoch.
    client.epoch = [0; 16];
    let join = client.packet(
        RelayBody::Join {
            client_id: client.id,
        },
        0,
    );
    machine.receive(&join, client.address, provisions, WALL, now);
    let reply = machine.control.pop_front().expect("source cookie");
    assert_eq!(
        reply.bytes.len(),
        join.len(),
        "pre-validation reply must not amplify"
    );
    let decoded = client.decode(&reply.bytes);
    client.epoch = decoded.header.epoch;
    match decoded.body {
        RelayBody::Cookie {
            client_id,
            expires_at_ms,
            cookie,
        } => {
            assert_eq!(client_id, client.id);
            client.packet(
                RelayBody::JoinConfirm {
                    client_id,
                    expires_at_ms,
                    cookie,
                },
                0,
            )
        }
        _ => panic!("expected cookie"),
    }
}
fn join(
    machine: &mut Machine,
    provisions: &RelayProvisionSnapshot,
    client: &mut Client,
    now: u64,
) -> Vec<u8> {
    machine.control.clear();
    machine.data.clear();
    let confirm = cookie(machine, provisions, client, now);
    machine.receive(&confirm, client.address, provisions, WALL, now);
    let reply = machine.control.pop_front().expect("join acknowledgement");
    match client.decode(&reply.bytes).body {
        RelayBody::JoinAck {
            client_id,
            virtual_ip,
            ..
        } => {
            assert_eq!(client_id, client.id);
            client.ip = virtual_ip;
        }
        _ => panic!("expected join acknowledgement"),
    }
    machine.control.clear();
    machine.data.clear();
    confirm
}

#[test]
fn invalid_joins_are_stateless_and_cookie_binds_the_exact_source() {
    let (ticket, provisions, mut machine) = fixture(2);
    let mut a = Client::new(&ticket, 1);
    let confirm = cookie(&mut machine, &provisions, &mut a, 0);
    assert!(machine.rooms.is_empty());
    let wrong_source = SocketAddr::from(([127, 0, 0, 1], 30000));
    machine.receive(&confirm, wrong_source, &provisions, WALL, 0);
    assert!(machine.rooms.is_empty());
    assert!(machine.control.is_empty());
    let mut corrupted = confirm.clone();
    *corrupted.last_mut().unwrap() ^= 1;
    machine.receive(&corrupted, a.address, &provisions, WALL, 0);
    machine.receive(b"LVSF\x01incompatible", a.address, &provisions, WALL, 0);
    machine.receive(&confirm, a.address, &RelayProvisionSnapshot::new(), WALL, 0);
    assert!(machine.rooms.is_empty());
    assert!(machine.control.is_empty());
    machine.receive(&confirm, a.address, &provisions, WALL, 0);
    assert_eq!(machine.rooms[&ticket.room_id].peers.len(), 1);
}

#[test]
fn forwarding_checks_assignment_source_and_replay_without_reset_on_duplicate_join() {
    let (ticket, provisions, mut machine) = fixture(3);
    let mut a = Client::new(&ticket, 1);
    let mut b = Client::new(&ticket, 2);
    let confirm = join(&mut machine, &provisions, &mut a, 0);
    join(&mut machine, &provisions, &mut b, 0);
    let original_ip = a.ip;
    let packet = a.data(&b, 1);
    machine.receive(&packet, b.address, &provisions, WALL, 0);
    assert!(machine.data.is_empty());
    machine.receive(&packet, a.address, &provisions, WALL, 0);
    let output = machine.data.pop_front().unwrap();
    assert_eq!(output.target, b.address);
    match b.decode(&output.bytes).body {
        RelayBody::Data(data) => {
            assert_eq!(*data.source.ip(), a.ip);
            assert_eq!(*data.target.ip(), b.ip);
            assert_eq!(data.payload, b"opaque");
        }
        _ => panic!("expected opaque data"),
    }
    assert!(RelayPacket::decode_authenticated(
        &output.bytes,
        &a.keys.session(a.epoch, a.nonce).unwrap(),
        RelayDirection::Server
    )
    .is_err());
    machine.receive(&confirm, a.address, &provisions, WALL, 0);
    assert_eq!(
        machine.rooms[&ticket.room_id].peers[&a.nonce].ip,
        original_ip
    );
    assert_eq!(machine.rooms[&ticket.room_id].revision, 2);
    machine.control.clear();
    machine.receive(&packet, a.address, &provisions, WALL, 0);
    assert!(
        machine.data.is_empty(),
        "duplicate confirm must not reset data replay"
    );
    for sequence in [3, 2] {
        machine.receive(&a.data(&b, sequence), a.address, &provisions, WALL, 0);
    }
    assert_eq!(
        machine.data.len(),
        2,
        "unseen reordered packets remain valid"
    );
    machine.receive(
        &a.packet(
            RelayBody::Keepalive {
                installed_revision: 2,
            },
            1,
        ),
        a.address,
        &provisions,
        WALL,
        0,
    );
    assert!(
        machine.control.iter().any(|out| matches!(
            a.decode(&out.bytes).body,
            RelayBody::KeepaliveAck {
                request_sequence: 1
            }
        )),
        "data and control sequence spaces are separate"
    );
}

#[test]
fn invalid_virtual_source_does_not_consume_replay_and_large_gap_retires() {
    let (ticket, provisions, mut machine) = fixture(2);
    let mut a = Client::new(&ticket, 1);
    let mut b = Client::new(&ticket, 2);
    let confirm = join(&mut machine, &provisions, &mut a, 0);
    join(&mut machine, &provisions, &mut b, 0);
    let valid_ip = a.ip;
    a.ip = Ipv4Addr::new(100, 64, 0, 99);
    // A canonical but unassigned logical source must not consume replay state.
    let invalid = a.data(&b, 1);
    a.ip = valid_ip;
    machine.receive(&invalid, a.address, &provisions, WALL, 0);
    assert!(machine.data.is_empty());
    machine.receive(&a.data(&b, 1), a.address, &provisions, WALL, 0);
    assert_eq!(machine.data.len(), 1);
    machine.data.clear();
    machine.receive(&a.data(&b, 4098), a.address, &provisions, WALL, 0);
    assert!(!machine.rooms[&ticket.room_id].peers.contains_key(&a.nonce));
    assert_eq!(machine.rooms[&ticket.room_id].retired.len(), 1);
    machine.control.clear();
    machine.receive(&confirm, a.address, &provisions, WALL, 1);
    assert!(matches!(
        a.decode(&machine.control.pop_front().unwrap().bytes).body,
        RelayBody::JoinReject(RelayRejectCode::Conflict)
    ));
}

#[test]
fn leave_idle_and_tombstones_preserve_nonreused_addresses() {
    let (ticket, provisions, mut machine) = fixture(1);
    let mut a = Client::new(&ticket, 1);
    let mut b = Client::new(&ticket, 2);
    let old_confirm = join(&mut machine, &provisions, &mut a, 0);
    let first_ip = a.ip;
    machine.receive(
        &a.packet(RelayBody::Leave, 1),
        a.address,
        &provisions,
        WALL,
        0,
    );
    assert!(machine.rooms[&ticket.room_id].peers.is_empty());
    assert_eq!(machine.rooms[&ticket.room_id].retired[&a.nonce], RETIRED_MS);
    join(&mut machine, &provisions, &mut b, 1);
    assert_ne!(b.ip, first_ip);
    machine.expire(&provisions, WALL, IDLE_MS + 1);
    assert!(machine.rooms[&ticket.room_id].peers.is_empty());
    assert_eq!(machine.rooms[&ticket.room_id].retired.len(), 2);
    machine.control.clear();
    machine.receive(&old_confirm, a.address, &provisions, WALL, RETIRED_MS - 1);
    assert!(matches!(
        a.decode(&machine.control.pop_front().unwrap().bytes).body,
        RelayBody::JoinReject(RelayRejectCode::Conflict)
    ));
    machine.expire(&provisions, WALL, RETIRED_MS);
    assert!(!machine.rooms[&ticket.room_id]
        .retired
        .contains_key(&a.nonce));
}

#[test]
fn room_full_collision_and_reserved_retirement_capacity_fail_closed() {
    let (ticket, provisions, mut machine) = fixture(1);
    let mut a = Client::new(&ticket, 1);
    let mut b = Client::new(&ticket, 2);
    join(&mut machine, &provisions, &mut a, 0);
    let confirm = cookie(&mut machine, &provisions, &mut b, 0);
    machine.receive(&confirm, b.address, &provisions, WALL, 0);
    assert!(matches!(
        b.decode(&machine.control.pop_front().unwrap().bytes).body,
        RelayBody::JoinReject(RelayRejectCode::Full)
    ));
    b.id = a.id;
    let confirm = cookie(&mut machine, &provisions, &mut b, 0);
    machine.receive(&confirm, b.address, &provisions, WALL, 0);
    assert!(matches!(
        b.decode(&machine.control.pop_front().unwrap().bytes).body,
        RelayBody::JoinReject(RelayRejectCode::Conflict)
    ));
    let room = machine.rooms.get_mut(&ticket.room_id).unwrap();
    room.peers.clear();
    for i in 1u16..=128 {
        let mut nonce = [0; 32];
        nonce[..2].copy_from_slice(&i.to_be_bytes());
        room.retired.insert(nonce, RETIRED_MS);
    }
    b.id = [3; 16];
    b.nonce = [250; 32];
    let confirm = cookie(&mut machine, &provisions, &mut b, 0);
    machine.receive(&confirm, b.address, &provisions, WALL, 0);
    assert!(matches!(
        b.decode(&machine.control.pop_front().unwrap().bytes).body,
        RelayBody::JoinReject(RelayRejectCode::Full)
    ));
    assert_eq!(machine.rooms[&ticket.room_id].retired.len(), 128);
}

#[test]
fn provision_changes_invalidate_queued_copies_and_preserve_unrelated_epochs() {
    let (mut ticket, mut provisions, mut machine) = fixture(2);
    let epoch = provisions.rooms[&ticket.room_id].epoch;
    provisions.insert(&ticket, 1).unwrap();
    assert_eq!(provisions.rooms[&ticket.room_id].epoch, epoch);
    let mut a = Client::new(&ticket, 1);
    join(&mut machine, &provisions, &mut a, 0);
    machine.receive(
        &a.packet(
            RelayBody::Keepalive {
                installed_revision: 1,
            },
            1,
        ),
        a.address,
        &provisions,
        WALL,
        0,
    );
    let output = machine.control.pop_front().unwrap();
    assert!(machine.output_current(&output, &provisions, 0));
    let mut removed = provisions.clone();
    removed.remove(&ticket.room_id);
    assert!(!machine.output_current(&output, &removed, 0));
    ticket.master_secret[0] ^= 1;
    provisions.insert(&ticket, 1).unwrap();
    assert_ne!(provisions.rooms[&ticket.room_id].epoch, epoch);
    assert!(!machine.output_current(&output, &provisions, 0));
    machine.receive(
        &a.packet(
            RelayBody::Keepalive {
                installed_revision: 1,
            },
            2,
        ),
        a.address,
        &provisions,
        WALL,
        0,
    );
    assert!(machine.control.is_empty());
    machine.expire(&provisions, WALL, 0);
    assert!(machine.rooms.is_empty());
}

#[test]
fn snapshots_are_two_sorted_bounded_pages_and_sequences_do_not_wrap() {
    let (ticket, provisions, mut machine) = fixture(64);
    let mut clients: Vec<_> = (1..=64).map(|i| Client::new(&ticket, i)).collect();
    for (i, client) in clients.iter_mut().enumerate() {
        join(&mut machine, &provisions, client, i as u64 * 10);
    }
    let provision = &provisions.rooms[&ticket.room_id];
    machine.snapshot_to(ticket.room_id, provision, &[clients[0].nonce], WALL);
    assert_eq!(machine.control.len(), 2);
    let mut all = Vec::new();
    for (index, output) in machine.control.drain(..).enumerate() {
        match clients[0].decode(&output.bytes).body {
            RelayBody::SnapshotPage {
                revision,
                index: page,
                count,
                peers,
            } => {
                assert_eq!(revision, 64);
                assert_eq!(page as usize, index);
                assert_eq!(count, 2);
                assert_eq!(peers.len(), 32);
                all.extend(peers);
            }
            _ => panic!("expected snapshot"),
        }
    }
    assert!(all
        .windows(2)
        .all(|pair| pair[0].client_id < pair[1].client_id));
    machine
        .rooms
        .get_mut(&ticket.room_id)
        .unwrap()
        .peers
        .get_mut(&clients[0].nonce)
        .unwrap()
        .control_tx = u64::MAX;
    machine.snapshot_to(ticket.room_id, provision, &[clients[0].nonce], WALL);
    assert!(machine.rooms[&ticket.room_id].failed);
    assert!(machine.control.is_empty());
}

#[test]
fn provisioning_and_output_budgets_are_bounded_and_control_is_reserved() {
    let (_, mut provisions, mut machine) = fixture(64);
    for _ in 1..MAX_ROOMS {
        let ticket = RoomTicket::generate(NetworkMode::Docker, "room");
        provisions.insert(&ticket, 64).unwrap();
    }
    let extra = RoomTicket::generate(NetworkMode::Docker, "extra");
    assert!(provisions.insert(&extra, 1).is_err());
    assert_eq!(provisions.len(), MAX_ROOMS);
    let mut bucket = Bucket::new(32, 0);
    assert!(bucket.allow(32, 0));
    for now in 1..32 {
        assert!(!bucket.allow(1, now));
    }
    assert!(
        bucket.allow(1, 32),
        "small intervals must accumulate fractional credit"
    );
    fn output() -> Outgoing {
        Outgoing {
            room_id: [1; 16],
            epoch: [2; 16],
            root: [3; 32],
            target: "127.0.0.1:1".parse().unwrap(),
            nonce: [4; 32],
            established: true,
            source: None,
            bytes: vec![0],
        }
    }
    for _ in 0..1000 {
        machine.enqueue(output(), false);
    }
    assert_eq!(machine.data.len(), OUTGOING_CAPACITY - CONTROL_RESERVE);
    for _ in 0..1000 {
        machine.enqueue(output(), true);
    }
    assert_eq!(
        machine.control.len() + machine.data.len(),
        OUTGOING_CAPACITY
    );
    assert_eq!(machine.control.len(), OUTGOING_CAPACITY);
}

#[test]
fn queued_data_requires_the_original_live_source_assignment() {
    let (ticket, provisions, mut machine) = fixture(3);
    let mut a = Client::new(&ticket, 1);
    let mut b = Client::new(&ticket, 2);
    let mut c = Client::new(&ticket, 3);
    join(&mut machine, &provisions, &mut a, 0);
    join(&mut machine, &provisions, &mut b, 0);
    join(&mut machine, &provisions, &mut c, 0);
    machine.receive(&a.data(&b, 1), a.address, &provisions, WALL, 0);
    let output = machine.data.pop_front().unwrap();
    assert!(machine.output_current(&output, &provisions, 0));

    // A membership revision alone must not invalidate another source's data.
    machine.receive(
        &c.packet(RelayBody::Leave, 1),
        c.address,
        &provisions,
        WALL,
        1,
    );
    assert!(machine.output_current(&output, &provisions, 1));
    machine.receive(
        &a.packet(RelayBody::Leave, 1),
        a.address,
        &provisions,
        WALL,
        2,
    );
    assert!(machine.rooms[&ticket.room_id].peers.contains_key(&b.nonce));
    assert!(!machine.output_current(&output, &provisions, 2));
    let recipient_control: Vec<_> = machine
        .control
        .iter()
        .filter(|control| control.nonce == b.nonce)
        .collect();
    assert!(!recipient_control.is_empty());
    assert!(
        recipient_control.into_iter().all(|control| {
            control.source.is_none() && machine.output_current(control, &provisions, 2)
        }),
        "membership control output does not depend on the departed source"
    );

    // Even after nonce retirement expires, rejoining with the same identity,
    // address and nonce gets a different assignment and cannot revive old data.
    let old_ip = a.ip;
    for sequence in 1..=6 {
        machine.receive(
            &b.packet(
                RelayBody::Keepalive {
                    installed_revision: 4,
                },
                sequence,
            ),
            b.address,
            &provisions,
            WALL,
            sequence * 10_000,
        );
    }
    machine.expire(&provisions, WALL, RETIRED_MS + 2);
    join(&mut machine, &provisions, &mut a, RETIRED_MS + 2);
    assert!(machine.rooms[&ticket.room_id].peers.contains_key(&b.nonce));
    assert_ne!(a.ip, old_ip);
    assert!(!machine.output_current(&output, &provisions, RETIRED_MS + 2));
}

#[test]
fn queued_data_expires_before_sweep_while_recipient_remains_live() {
    let (ticket, provisions, mut machine) = fixture(2);
    let mut a = Client::new(&ticket, 1);
    let mut b = Client::new(&ticket, 2);
    join(&mut machine, &provisions, &mut a, 0);
    join(&mut machine, &provisions, &mut b, 0);
    machine.receive(&a.data(&b, 1), a.address, &provisions, WALL, 0);
    let output = machine.data.pop_front().unwrap();
    machine.receive(
        &b.packet(
            RelayBody::Keepalive {
                installed_revision: 2,
            },
            1,
        ),
        b.address,
        &provisions,
        WALL,
        IDLE_MS - 1,
    );
    assert!(machine.output_current(&output, &provisions, IDLE_MS - 1));
    assert!(!machine.output_current(&output, &provisions, IDLE_MS));
    machine.expire(&provisions, WALL, IDLE_MS);
    assert!(machine.rooms[&ticket.room_id].peers.contains_key(&b.nonce));
    assert!(!machine.output_current(&output, &provisions, IDLE_MS));
    assert!(machine.control.iter().all(|control| machine.output_current(
        control,
        &provisions,
        IDLE_MS
    )));
}

#[tokio::test]
async fn kernel_output_applies_source_fence_and_keeps_control_and_unrelated_data() {
    let (ticket, provisions, mut machine) = fixture(3);
    let mut a = Client::new(&ticket, 1);
    let mut b = Client::new(&ticket, 2);
    let mut c = Client::new(&ticket, 3);
    let recipient = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let unrelated_recipient = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    b.address = recipient.local_addr().unwrap();
    c.address = unrelated_recipient.local_addr().unwrap();
    join(&mut machine, &provisions, &mut a, 0);
    join(&mut machine, &provisions, &mut b, 0);
    join(&mut machine, &provisions, &mut c, 0);
    machine.receive(&a.data(&b, 1), a.address, &provisions, WALL, 0);
    machine.receive(&c.data(&b, 1), c.address, &provisions, WALL, 0);
    machine.receive(
        &a.packet(RelayBody::Leave, 1),
        a.address,
        &provisions,
        WALL,
        1,
    );
    let provisions = Arc::new(RwLock::new(provisions));
    tokio::time::timeout(Duration::from_secs(1), sender.writable())
        .await
        .unwrap()
        .unwrap();
    machine.flush_output(&sender, &provisions, || 1);
    assert!(machine.data.is_empty());
    assert!(machine.control.is_empty());

    // These are the actual kernel-admitted datagrams from the production flush
    // path: one membership control page and only the still-live source's Data.
    let mut buffer = [0; 2048];
    let mut saw_control = false;
    let mut saw_live_data = false;
    for _ in 0..2 {
        let (length, _) =
            tokio::time::timeout(Duration::from_secs(1), recipient.recv_from(&mut buffer))
                .await
                .unwrap()
                .unwrap();
        match b.decode(&buffer[..length]).body {
            RelayBody::SnapshotPage { peers, .. } => {
                assert!(!peers.iter().any(|peer| peer.client_id == a.id));
                saw_control = true;
            }
            RelayBody::Data(data) => {
                assert_eq!(*data.source.ip(), c.ip);
                assert_eq!(data.payload, b"opaque");
                saw_live_data = true;
            }
            _ => panic!("unexpected kernel output"),
        }
    }
    assert!(saw_control && saw_live_data);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), recipient.recv_from(&mut buffer))
            .await
            .is_err()
    );
}

async fn receive_kind(socket: &UdpSocket, client: &Client, kind: RelayKind) -> Vec<u8> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let mut bytes = vec![0; 2048];
        let (length, _) = tokio::time::timeout_at(deadline, socket.recv_from(&mut bytes))
            .await
            .expect("UDP response deadline")
            .unwrap();
        bytes.truncate(length);
        if client.decode(&bytes).body.kind() == kind {
            return bytes;
        }
    }
}
async fn udp_join(socket: &UdpSocket, server: SocketAddr, client: &mut Client) {
    // Real tests use current wall time, while pure fixtures use injected clocks.
    let encode = |client: &Client, body| {
        RelayPacket {
            header: RelayHeader {
                room_id: client.room_id,
                epoch: client.epoch,
                client_nonce: client.nonce,
                sequence: 0,
                issued_at_ms: wall_ms(),
            },
            body,
        }
        .encode_authenticated(&client.keys, RelayDirection::Client)
        .unwrap()
    };
    socket
        .send_to(
            &encode(
                client,
                RelayBody::Join {
                    client_id: client.id,
                },
            ),
            server,
        )
        .await
        .unwrap();
    let bytes = receive_kind(socket, client, RelayKind::Cookie).await;
    let response = client.decode(&bytes);
    client.epoch = response.header.epoch;
    let RelayBody::Cookie {
        client_id,
        expires_at_ms,
        cookie,
    } = response.body
    else {
        panic!("cookie");
    };
    socket
        .send_to(
            &encode(
                client,
                RelayBody::JoinConfirm {
                    client_id,
                    expires_at_ms,
                    cookie,
                },
            ),
            server,
        )
        .await
        .unwrap();
    let bytes = receive_kind(socket, client, RelayKind::JoinAck).await;
    let RelayBody::JoinAck { virtual_ip, .. } = client.decode(&bytes).body else {
        panic!("ack");
    };
    client.ip = virtual_ip;
    let bytes = receive_kind(socket, client, RelayKind::SnapshotPage).await;
    assert!(
        matches!(client.decode(&bytes).body, RelayBody::SnapshotPage { peers, .. } if peers.iter().any(|peer| peer.client_id == client.id && peer.virtual_ip == client.ip))
    );
}
async fn real_udp_case(bind: SocketAddr) {
    let ticket = RoomTicket::generate(NetworkMode::Docker, "real-relay");
    let provisions = Arc::new(RwLock::new(
        RelayProvisionSnapshot::from_tickets([(&ticket, 2)]).unwrap(),
    ));
    let mut server = match RelayV2Server::bind(bind, provisions.clone()).await {
        Ok(server) => server,
        Err(error)
            if bind.is_ipv6()
                && matches!(
                    error.kind(),
                    io::ErrorKind::AddrNotAvailable | io::ErrorKind::Unsupported
                ) =>
        {
            return
        }
        Err(error) => panic!("relay bind failed: {error}"),
    };
    let address = server.local_addr();
    let mut case = tokio::spawn(async move {
        let a_socket = UdpSocket::bind(bind).await.unwrap();
        let b_socket = UdpSocket::bind(bind).await.unwrap();
        let mut a = Client::new(&ticket, 1);
        let mut b = Client::new(&ticket, 2);
        udp_join(&a_socket, address, &mut a).await;
        udp_join(&b_socket, address, &mut b).await;
        let bytes = a.data(&b, 1);
        let mut data = a.decode_client_for_live(&bytes);
        data.header.issued_at_ms = wall_ms();
        let bytes = data
            .encode_authenticated(
                &a.keys.session(a.epoch, a.nonce).unwrap(),
                RelayDirection::Client,
            )
            .unwrap();
        let mut bad_mac = bytes.clone();
        *bad_mac.last_mut().unwrap() ^= 1;
        a_socket.send_to(&bad_mac, address).await.unwrap();
        b_socket.send_to(&bytes, address).await.unwrap();
        a_socket.send_to(&bytes, address).await.unwrap();
        let received = receive_kind(&b_socket, &b, RelayKind::Data).await;
        assert!(
            matches!(b.decode(&received).body, RelayBody::Data(data) if data.payload == b"opaque" && *data.source.ip() == a.ip)
        );
        // Replaying an authenticated outer packet must not forward another copy.
        a_socket.send_to(&bytes, address).await.unwrap();
        let mut buffer = [0; 2048];
        assert!(
            tokio::time::timeout(Duration::from_millis(100), b_socket.recv_from(&mut buffer))
                .await
                .is_err()
        );
        provisions.write().unwrap().remove(&ticket.room_id);
        let mut keepalive = a.packet(
            RelayBody::Keepalive {
                installed_revision: 2,
            },
            1,
        );
        // No key remains in the authoritative map: even a current valid timestamp cannot revive it.
        let mut request = a.decode_client_for_live(&keepalive);
        request.header.issued_at_ms = wall_ms();
        keepalive = request
            .encode_authenticated(
                &a.keys.session(a.epoch, a.nonce).unwrap(),
                RelayDirection::Client,
            )
            .unwrap();
        a_socket.send_to(&keepalive, address).await.unwrap();
        // Ignore the pre-deletion membership update already delivered to A.
        while tokio::time::timeout(Duration::from_millis(20), a_socket.recv_from(&mut buffer))
            .await
            .is_ok()
        {}
        a_socket.send_to(&keepalive, address).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), a_socket.recv_from(&mut buffer))
                .await
                .is_err()
        );
    });
    let result = tokio::time::timeout(Duration::from_secs(8), &mut case).await;
    if result.is_err() {
        case.abort();
        let _ = case.await;
    }
    server.shutdown().await.unwrap();
    result.expect("bounded UDP case").expect("UDP assertions");
}
impl Client {
    fn decode_client_for_live<'a>(&self, bytes: &'a [u8]) -> RelayPacket<'a> {
        RelayPacket::decode_authenticated(
            bytes,
            &self.keys.session(self.epoch, self.nonce).unwrap(),
            RelayDirection::Client,
        )
        .unwrap()
    }
}
#[tokio::test]
async fn real_udp_ipv4_authenticated_join_unicast_replay_and_delete() {
    real_udp_case("127.0.0.1:0".parse().unwrap()).await;
}
#[tokio::test]
async fn real_udp_ipv6_authenticated_join_unicast_replay_and_delete() {
    real_udp_case("[::1]:0".parse().unwrap()).await;
}
