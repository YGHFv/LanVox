use super::*;

struct MockRelay {
    ticket: RoomTicket,
    worker: JoinHandle<()>,
    joins: Arc<std::sync::atomic::AtomicUsize>,
    leaves: Arc<std::sync::atomic::AtomicUsize>,
}
impl Drop for MockRelay {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

async fn send_reply(
    socket: &UdpSocket,
    address: SocketAddr,
    header: &RelayHeader,
    body: RelayBody<'_>,
    keys: &RelayKeys,
) {
    let bytes = RelayPacket {
        header: header.clone(),
        body,
    }
    .encode_authenticated(keys, RelayDirection::Server)
    .unwrap();
    socket.send_to(&bytes, address).await.unwrap();
}

impl MockRelay {
    async fn start(ipv6: bool, send_snapshot: bool, send_ack: bool) -> Self {
        Self::options(ipv6, send_snapshot, send_ack, true, false, true).await
    }
    async fn options(
        ipv6: bool,
        send_snapshot: bool,
        send_ack: bool,
        echo: bool,
        paginated: bool,
        heartbeat_acks: bool,
    ) -> Self {
        let socket = UdpSocket::bind(if ipv6 { "[::1]:0" } else { "127.0.0.1:0" })
            .await
            .unwrap();
        let mut ticket = RoomTicket::generate(NetworkMode::Docker, "relay test");
        ticket.sfu_addr = Some(socket.local_addr().unwrap().to_string());
        let bootstrap = RelayKeys::bootstrap(&ticket).unwrap();
        let joins = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = joins.clone();
        let leaves = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let leave_counter = leaves.clone();
        let worker = tokio::spawn(async move {
            let mut buffer = [0; RELAY_MAX_OUTER_BYTES + 1];
            let mut session = None::<(RelayHeader, RelayKeys, RelayClientId, SocketAddr)>;
            let mut sequence = 0u64;
            let mut data_seq = 0u64;
            let mut pending = Vec::<(
                RelayHeader,
                Vec<u8>,
                SocketAddrV4,
                SocketAddrV4,
                u64,
                u8,
                u8,
                u16,
            )>::new();
            loop {
                let (length, address) = socket.recv_from(&mut buffer).await.unwrap();
                let Ok((header, kind)) = peek_relay_header(&buffer[..length]) else {
                    continue;
                };
                let keys = if kind.sequence_space().is_some() {
                    let Some((_, keys, _, _)) = session.as_ref() else {
                        continue;
                    };
                    keys
                } else {
                    &bootstrap
                };
                let Ok(packet) = RelayPacket::decode_authenticated(
                    &buffer[..length],
                    keys,
                    RelayDirection::Client,
                ) else {
                    continue;
                };
                match packet.body {
                    RelayBody::Join { client_id } => {
                        counter.fetch_add(1, Ordering::SeqCst);
                        socket.send_to(&[0; 4_096], address).await.unwrap();
                        let mut reply = header;
                        reply.epoch = [9; 16];
                        reply.issued_at_ms = wall_ms();
                        send_reply(
                            &socket,
                            address,
                            &reply,
                            RelayBody::Cookie {
                                client_id,
                                expires_at_ms: wall_ms() + 5_000,
                                cookie: [7; 32],
                            },
                            &bootstrap,
                        )
                        .await;
                    }
                    RelayBody::JoinConfirm {
                        client_id, cookie, ..
                    } => {
                        counter.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(cookie, [7; 32]);
                        let mut reply = header;
                        reply.issued_at_ms = wall_ms();
                        let keys = bootstrap.session(reply.epoch, reply.client_nonce).unwrap();
                        session = Some((reply.clone(), keys.clone(), client_id, address));
                        if send_ack {
                            send_reply(
                                &socket,
                                address,
                                &reply,
                                RelayBody::JoinAck {
                                    client_id,
                                    virtual_ip: Ipv4Addr::new(100, 64, 0, 1),
                                    revision: 1,
                                },
                                &bootstrap,
                            )
                            .await;
                        }
                        if send_snapshot {
                            let mut other = client_id;
                            other[0] ^= 1;
                            let mut peers = vec![
                                RelayPeer {
                                    client_id,
                                    virtual_ip: Ipv4Addr::new(100, 64, 0, 1),
                                },
                                RelayPeer {
                                    client_id: other,
                                    virtual_ip: Ipv4Addr::new(100, 64, 0, 2),
                                },
                            ];
                            if paginated {
                                for id in 1..=31u8 {
                                    let mut filler = [id; 16];
                                    while peers.iter().any(|p| p.client_id == filler) {
                                        filler[15] = filler[15].wrapping_add(1);
                                    }
                                    peers.push(RelayPeer {
                                        client_id: filler,
                                        virtual_ip: Ipv4Addr::new(100, 64, 0, id + 2),
                                    });
                                }
                            }
                            peers.sort_by_key(|p| p.client_id);
                            if paginated {
                                // Deliberately reorder full-snapshot pages.
                                sequence += 1;
                                reply.sequence = sequence;
                                send_reply(
                                    &socket,
                                    address,
                                    &reply,
                                    RelayBody::SnapshotPage {
                                        revision: 1,
                                        index: 1,
                                        count: 2,
                                        peers: peers[32..].to_vec(),
                                    },
                                    &keys,
                                )
                                .await;
                                peers.truncate(32);
                            }
                            sequence += 1;
                            reply.sequence = sequence;
                            send_reply(
                                &socket,
                                address,
                                &reply,
                                RelayBody::SnapshotPage {
                                    revision: 1,
                                    index: 0,
                                    count: if paginated { 2 } else { 1 },
                                    peers,
                                },
                                &keys,
                            )
                            .await;
                        }
                    }
                    RelayBody::Keepalive { .. } => {
                        if !heartbeat_acks {
                            continue;
                        }
                        let (mut reply, keys, _, _) = session.clone().unwrap();
                        sequence += 1;
                        reply.sequence = sequence;
                        reply.issued_at_ms = wall_ms();
                        send_reply(
                            &socket,
                            address,
                            &reply,
                            RelayBody::KeepaliveAck {
                                request_sequence: packet.header.sequence,
                            },
                            &keys,
                        )
                        .await;
                    }
                    RelayBody::Data(data) => {
                        if !echo {
                            continue;
                        }
                        // Echo with authenticated routing reversal, in reverse fragment
                        // order and again under fresh outer sequences. Delivery must
                        // still be one complete 1200-byte logical datagram.
                        pending.push((
                            packet.header,
                            data.payload.to_vec(),
                            data.source,
                            data.target,
                            data.datagram_id,
                            data.fragment_index,
                            data.fragment_count,
                            data.total_len,
                        ));
                        if pending.len() == usize::from(data.fragment_count) {
                            let (_, keys, _, _) = session.as_ref().unwrap();
                            socket.send_to(&[0; 4_096], address).await.unwrap();
                            for _ in 0..2 {
                                for (header, payload, source, target, id, index, count, len) in
                                    pending.iter().rev()
                                {
                                    let mut reply = header.clone();
                                    data_seq += 1;
                                    reply.sequence = data_seq;
                                    reply.issued_at_ms = wall_ms();
                                    if data_seq == 1 {
                                        send_reply(
                                            &socket,
                                            address,
                                            &reply,
                                            RelayBody::Data(RelayData {
                                                source: SocketAddrV4::new(
                                                    Ipv4Addr::new(100, 64, 0, 99),
                                                    target.port(),
                                                ),
                                                target: *source,
                                                datagram_id: *id,
                                                fragment_index: *index,
                                                fragment_count: *count,
                                                total_len: *len,
                                                payload,
                                            }),
                                            keys,
                                        )
                                        .await;
                                        // The unknown source must not consume this sequence.
                                    }
                                    send_reply(
                                        &socket,
                                        address,
                                        &reply,
                                        RelayBody::Data(RelayData {
                                            source: *target,
                                            target: *source,
                                            datagram_id: *id,
                                            fragment_index: *index,
                                            fragment_count: *count,
                                            total_len: *len,
                                            payload,
                                        }),
                                        keys,
                                    )
                                    .await;
                                }
                            }
                            pending.clear();
                        }
                    }
                    RelayBody::Leave => {
                        leave_counter.fetch_add(1, Ordering::SeqCst);
                        break;
                    }
                    _ => {}
                }
            }
        });
        Self {
            ticket,
            worker,
            joins,
            leaves,
        }
    }
}

#[tokio::test]
async fn real_udp_ipv4_and_ipv6_fragment_roundtrip_and_independent_logical_rebind() {
    for ipv6 in [false, true] {
        let relay = MockRelay::start(ipv6, true, true).await;
        let adapter = DockerDirectAdapter::new();
        let mut events = adapter.subscribe_peers();
        let endpoint = adapter.connect(&relay.ticket).await.unwrap();
        assert!(endpoint.virtual_addr.is_ipv4());
        assert_eq!(endpoint.virtual_addr.port(), 19443);
        assert_eq!(endpoint.peer_id.len(), 35);
        let peers = adapter.peer_snapshot().await.unwrap();
        assert_eq!(peers.len(), 1);
        assert_ne!(endpoint.peer_id, peers[0].peer_id);
        assert!(matches!(
            events.try_recv(),
            Ok(PeerTopologyEvent::PeerJoined(_))
        ));
        assert!(adapter.bind_datagram_socket(0).await.is_err());
        let media = adapter.bind_datagram_socket(19443).await.unwrap();
        let signal = adapter.bind_datagram_socket(19444).await.unwrap();
        assert!(adapter.bind_datagram_socket(19443).await.is_err());
        let payload: Vec<_> = (0..1200).map(|n| (n % 251) as u8).collect();
        assert_eq!(
            media
                .send_to(&payload, peers[0].virtual_addr)
                .await
                .unwrap(),
            1200
        );
        let mut buffer = [0u8; 1200];
        let (length, source) = timeout(Duration::from_secs(2), media.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(length, 1200);
        assert_eq!(buffer.as_slice(), payload.as_slice());
        assert_eq!(source, peers[0].virtual_addr);
        assert!(
            timeout(Duration::from_millis(80), media.recv_from(&mut buffer))
                .await
                .is_err()
        );
        drop(media);
        let media = adapter.bind_datagram_socket(19443).await.unwrap();
        let target = SocketAddr::new(peers[0].virtual_addr.ip(), 19444);
        signal.send_to(b"presence remains", target).await.unwrap();
        let (length, _) = timeout(Duration::from_secs(2), signal.recv_from(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buffer[..length], b"presence remains");
        // Held logical sockets must wake, even if their recv future already waits.
        let waiting = signal.clone();
        let pending = tokio::spawn(async move { waiting.recv_from(&mut [0; 1200]).await });
        tokio::task::yield_now().await;
        adapter.disconnect().await.unwrap();
        assert!(timeout(Duration::from_secs(1), pending)
            .await
            .unwrap()
            .unwrap()
            .is_err());
        assert!(media.send_to(b"old", peers[0].virtual_addr).await.is_err());
        assert!(adapter.local_endpoint().await.is_none());
        assert!(adapter.peer_snapshot().await.unwrap().is_empty());
        // Verify actual UDP observation by the mock, not merely a queue count.
        timeout(Duration::from_secs(1), async {
            while relay.leaves.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn cancelled_connect_has_no_endpoint_events_or_detached_handshake() {
    let relay = MockRelay::start(false, false, true).await;
    let adapter = Arc::new(DockerDirectAdapter::new());
    let mut events = adapter.subscribe_peers();
    let connecting = adapter.clone();
    let ticket = relay.ticket.clone();
    let task = tokio::spawn(async move { connecting.connect(&ticket).await });
    timeout(Duration::from_secs(1), async {
        while relay.joins.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(adapter.local_endpoint().await.is_none());
    assert!(events.try_recv().is_err());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    // Let a confirmation already handed to UDP before cancellation drain.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let count = relay.joins.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(relay.joins.load(Ordering::SeqCst), count);
    adapter.disconnect().await.unwrap();
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn authenticated_snapshot_without_ack_never_becomes_connected() {
    let relay = MockRelay::start(false, true, false).await;
    let adapter = DockerDirectAdapter::new();
    let result = timeout(Duration::from_millis(400), adapter.connect(&relay.ticket)).await;
    assert!(result.is_err());
    assert!(adapter.local_endpoint().await.is_none());
    assert!(adapter.peer_snapshot().await.unwrap().is_empty());
}

#[tokio::test]
async fn rejects_unsupported_trust_and_decorated_authorities_before_opening_session() {
    let adapter = DockerDirectAdapter::new();
    let mut ticket = RoomTicket::generate(NetworkMode::Docker, "validation");
    ticket.sfu_cert_sha256 = Some([1; 32]);
    ticket.sfu_addr = Some("127.0.0.1:1234".into());
    assert!(adapter
        .connect(&ticket)
        .await
        .unwrap_err()
        .to_string()
        .contains("certificate"));
    ticket.sfu_cert_sha256 = None;
    for authority in [
        "https://localhost:1234",
        "user@localhost:1234",
        "localhost:1234/a",
        "localhost:0",
        "localhost:000001",
        "::1:1234",
        "[fe80::1%12]:1234",
        "0.0.0.0:1234",
        "[::]:1234",
        "224.0.0.1:1234",
        "localhost\n:1234",
        "host..invalid:1234",
    ] {
        ticket.sfu_addr = Some(authority.into());
        assert!(adapter.connect(&ticket).await.is_err(), "{authority}");
    }
    assert!(adapter.local_endpoint().await.is_none());
}

#[tokio::test]
async fn reversed_snapshot_pages_install_only_the_complete_real_membership() {
    let relay = MockRelay::options(false, true, true, true, true, true).await;
    let adapter = DockerDirectAdapter::new();
    let endpoint = adapter.connect(&relay.ticket).await.unwrap();
    let peers = adapter.peer_snapshot().await.unwrap();
    assert_eq!(peers.len(), 32);
    assert!(peers.iter().all(|peer| peer.peer_id != endpoint.peer_id));
    adapter.disconnect().await.unwrap();
}

#[tokio::test]
async fn continuous_outgoing_data_does_not_starve_keepalive_acknowledgments() {
    let relay = MockRelay::options(false, true, true, false, false, true).await;
    let adapter = DockerDirectAdapter::new();
    adapter.connect(&relay.ticket).await.unwrap();
    let socket = adapter.bind_datagram_socket(19443).await.unwrap();
    let target = adapter.peer_snapshot().await.unwrap()[0].virtual_addr;
    let start = Instant::now();
    // A real ten-second UDP run crosses the nine-second acknowledgment deadline.
    // No data replies are generated, so a failure identifies client scheduling
    // rather than overwhelming a kernel receive buffer with echoed media.
    while start.elapsed() < Duration::from_secs(10) {
        for _ in 0..32 {
            match socket.send_to(b"load", target).await {
                Ok(_) => {}
                Err(NetError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("relay lost liveness during outbound traffic: {error}"),
            }
        }
        tokio::task::yield_now().await;
    }
    assert!(adapter.local_endpoint().await.is_some());
    adapter.disconnect().await.unwrap();
}

#[tokio::test]
async fn missing_heartbeat_ack_clears_endpoint_and_wakes_a_held_receiver() {
    let relay = MockRelay::options(false, true, true, false, false, false).await;
    let adapter = DockerDirectAdapter::new();
    adapter.connect(&relay.ticket).await.unwrap();
    let socket = adapter.bind_datagram_socket(19444).await.unwrap();
    let result = timeout(Duration::from_secs(11), socket.recv_from(&mut [0; 1200]))
        .await
        .unwrap();
    assert!(matches!(result, Err(NetError::NotConnected)));
    assert!(adapter.local_endpoint().await.is_none());
    assert!(adapter.peer_snapshot().await.unwrap().is_empty());
    adapter.disconnect().await.unwrap();
}

#[tokio::test]
async fn incomplete_initial_snapshot_has_one_total_five_second_connect_deadline() {
    let relay = MockRelay::start(false, false, true).await;
    let adapter = DockerDirectAdapter::new();
    let start = Instant::now();
    let result = timeout(Duration::from_secs(6), adapter.connect(&relay.ticket))
        .await
        .unwrap();
    assert!(result.is_err());
    assert!(start.elapsed() < Duration::from_secs(6));
    assert!(adapter.local_endpoint().await.is_none());
    assert!(adapter.peer_snapshot().await.unwrap().is_empty());
}

fn isolated_socket() -> (RelayDatagramSocket, Arc<Shared>) {
    let ticket = RoomTicket::generate(NetworkMode::Docker, "bounded queue");
    let header = RelayHeader {
        room_id: ticket.room_id,
        epoch: [2; 16],
        client_nonce: [3; 32],
        sequence: 0,
        issued_at_ms: wall_ms(),
    };
    let keys = RelayKeys::bootstrap(&ticket)
        .unwrap()
        .session(header.epoch, header.client_nonce)
        .unwrap();
    let (events, _) = broadcast::channel(16);
    let own_id = [1; 16];
    let own_ip = Ipv4Addr::new(100, 64, 0, 1);
    let shared = Arc::new(Shared {
        closed: AtomicBool::new(false),
        shutdown: Notify::new(),
        outgoing_ready: Notify::new(),
        endpoint: LocalEndpoint {
            peer_id: relay_peer_id(own_id),
            virtual_addr: SocketAddrV4::new(own_ip, 19443).into(),
            mode: NetworkMode::Docker,
            privilege_mode: TunnelPrivilegeMode::UserspaceNoTun,
            listen_urls: vec![],
        },
        header,
        keys,
        own_id,
        own_ip,
        peers: Mutex::new(BTreeMap::from([(
            Ipv4Addr::new(100, 64, 0, 2),
            RelayPeer {
                client_id: [2; 16],
                virtual_ip: Ipv4Addr::new(100, 64, 0, 2),
            },
        )])),
        ports: Mutex::new(BTreeMap::new()),
        next_binding: Mutex::new(1),
        outgoing: Mutex::new(Outgoing::default()),
        events,
    });
    let (sender, receiver) = mpsc::channel(RECEIVE_QUEUE_CAPACITY);
    shared
        .ports
        .lock()
        .unwrap()
        .insert(19443, PortBinding { token: 1, sender });
    (
        RelayDatagramSocket {
            shared: shared.clone(),
            port: 19443,
            token: 1,
            receiver: AsyncMutex::new(receiver),
        },
        shared,
    )
}

#[tokio::test]
async fn full_data_queue_preserves_control_reserve_and_two_fragment_admission_is_atomic() {
    let (socket, shared) = isolated_socket();
    let target = "100.64.0.2:19443".parse().unwrap();
    for _ in 0..239 {
        assert_eq!(socket.send_to(&[4; 1200], target).await.unwrap(), 1200);
    }
    socket.send_to(&[1], target).await.unwrap(); // 479 queued outer packets.
    let before = {
        let out = shared.outgoing.lock().unwrap();
        (out.data_sequence, out.datagram_id, out.data.len())
    };
    assert!(
        matches!(socket.send_to(&[5;1200],target).await,Err(NetError::Io(error)) if error.kind()==std::io::ErrorKind::WouldBlock)
    );
    let mut out = shared.outgoing.lock().unwrap();
    assert_eq!((out.data_sequence, out.datagram_id, out.data.len()), before);
    for _ in 0..CONTROL_QUEUE_CAPACITY {
        let (_, packet) = shared
            .encode_control(
                &mut out,
                RelayBody::Keepalive {
                    installed_revision: 1,
                },
            )
            .unwrap();
        out.control.push_back(packet);
    }
    assert_eq!(out.control.len(), 32);
    assert_eq!(out.data_packets, 479);
    for sequence in 1..=32 {
        let batch = out.pop().unwrap();
        assert_eq!(batch.len(), 1);
        let packet =
            RelayPacket::decode_authenticated(&batch[0], &shared.keys, RelayDirection::Client)
                .unwrap();
        assert!(matches!(packet.body, RelayBody::Keepalive { .. }));
        assert_eq!(packet.header.sequence, sequence);
    }
    let batch = out.pop().unwrap();
    assert_eq!(batch.len(), 2);
    let first =
        RelayPacket::decode_authenticated(&batch[0], &shared.keys, RelayDirection::Client).unwrap();
    let last =
        RelayPacket::decode_authenticated(&batch[1], &shared.keys, RelayDirection::Client).unwrap();
    assert_eq!(first.header.sequence, 1);
    assert_eq!(last.header.sequence, 2);
    let (RelayBody::Data(first), RelayBody::Data(last)) = (first.body, last.body) else {
        panic!("expected data")
    };
    assert_eq!(first.datagram_id, last.datagram_id);
    assert_eq!(first.payload.len(), 1088);
    assert_eq!(last.payload.len(), 112);
}

fn install_nonadmitting_worker(
    adapter: &DockerDirectAdapter,
    shared: Arc<Shared>,
) -> tokio::task::AbortHandle {
    let task_shared = shared.clone();
    let worker = tokio::spawn(async move {
        // Model a UDP writer with no writable capacity. It can still observe
        // shutdown; it never consumes the queued Leave or acknowledges it.
        let shutdown = task_shared.shutdown.notified();
        tokio::pin!(shutdown);
        shutdown.as_mut().enable();
        if !task_shared.closed.load(Ordering::Acquire) {
            shutdown.await;
        }
    });
    let abort = worker.abort_handle();
    *adapter.session.lock().unwrap() = Some(DockerRelaySession {
        shared,
        worker: Some(worker),
    });
    abort
}

#[tokio::test]
async fn leave_kernel_admission_wait_is_bounded_when_udp_writer_cannot_progress() {
    let (socket, shared) = isolated_socket();
    let adapter = DockerDirectAdapter::new();
    let worker = install_nonadmitting_worker(&adapter, shared.clone());
    let started = Instant::now();
    timeout(Duration::from_secs(1), adapter.disconnect())
        .await
        .unwrap()
        .unwrap();
    assert!(started.elapsed() >= LEAVE_ADMISSION_TIMEOUT);
    assert!(worker.is_finished());
    assert!(shared.closed.load(Ordering::Acquire));
    assert!(socket.recv_from(&mut [0; 1200]).await.is_err());
    assert!(adapter.local_endpoint().await.is_none());
}

#[tokio::test]
async fn canceled_disconnect_closes_held_sockets_and_aborts_its_worker_during_leave_wait() {
    let (socket, shared) = isolated_socket();
    let adapter = Arc::new(DockerDirectAdapter::new());
    let worker = install_nonadmitting_worker(&adapter, shared.clone());
    let disconnecting = adapter.clone();
    let task = tokio::spawn(async move { disconnecting.disconnect().await });
    timeout(Duration::from_secs(1), async {
        while !shared.outgoing.lock().unwrap().leaving {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(socket
        .send_to(b"late", "100.64.0.2:19443".parse().unwrap())
        .await
        .is_err());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(shared.closed.load(Ordering::Acquire));
    assert!(socket.recv_from(&mut [0; 1200]).await.is_err());
    timeout(Duration::from_secs(1), async {
        while !worker.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
