//! A cookie-only losing candidate reaches the very same production server as
//! the winner. This is a test forwarding fixture, not a dual-listener product.
use super::*;
use lanvox_server::relay::{RelayProvisionSnapshot, RelayV2Server};
use std::sync::{atomic::AtomicUsize, RwLock};

struct CookieBlackhole {
    address: SocketAddr,
    joins: Arc<AtomicUsize>,
    confirms: Arc<AtomicUsize>,
    cookies: Arc<AtomicUsize>,
    worker: JoinHandle<()>,
}
impl Drop for CookieBlackhole {
    fn drop(&mut self) {
        self.worker.abort();
    }
}
impl CookieBlackhole {
    async fn shutdown(&mut self) {
        self.worker.abort();
        assert!((&mut self.worker).await.unwrap_err().is_cancelled());
    }

    async fn start(address: &str, server: SocketAddr, ticket: &RoomTicket) -> Self {
        let entrance = UdpSocket::bind(address).await.unwrap();
        let address = entrance.local_addr().unwrap();
        let upstream = UdpSocket::bind(if server.is_ipv6() {
            "[::1]:0"
        } else {
            "127.0.0.1:0"
        })
        .await
        .unwrap();
        upstream.connect(server).await.unwrap();
        let bootstrap = RelayKeys::bootstrap(ticket).unwrap();
        let joins = Arc::new(AtomicUsize::new(0));
        let confirms = Arc::new(AtomicUsize::new(0));
        let cookies = Arc::new(AtomicUsize::new(0));
        let (join_count, confirm_count, cookie_count) =
            (joins.clone(), confirms.clone(), cookies.clone());
        let worker = tokio::spawn(async move {
            let mut incoming = [0; RELAY_MAX_OUTER_BYTES + 1];
            let mut response = [0; RELAY_MAX_OUTER_BYTES + 1];
            loop {
                tokio::select! {
                    received = entrance.recv_from(&mut incoming) => {
                        let (length, _) = received.unwrap();
                        if let Ok(packet) = RelayPacket::decode_authenticated(
                            &incoming[..length], &bootstrap, RelayDirection::Client,
                        ) {
                            match packet.body {
                                RelayBody::Join { .. } => { join_count.fetch_add(1, Ordering::SeqCst); }
                                RelayBody::JoinConfirm { .. } => { confirm_count.fetch_add(1, Ordering::SeqCst); }
                                _ => {}
                            }
                        }
                        upstream.send(&incoming[..length]).await.unwrap();
                    }
                    received = upstream.recv(&mut response) => {
                        let length = received.unwrap();
                        if let Ok(packet) = RelayPacket::decode_authenticated(
                            &response[..length], &bootstrap, RelayDirection::Server,
                        ) {
                            if matches!(packet.body, RelayBody::Cookie { .. }) {
                                cookie_count.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                        // Deliberately drop every response. No fabricated Cookie
                        // or second server can hide consumption of the last slot.
                    }
                }
            }
        });
        Self {
            address,
            joins,
            confirms,
            cookies,
            worker,
        }
    }
}

async fn last_slot_cookie_fallback(server_bind: &str, loser_bind: &str) {
    let mut ticket = RoomTicket::generate(NetworkMode::Docker, "last slot fallback");
    let provisions = Arc::new(RwLock::new(
        RelayProvisionSnapshot::from_tickets([(&ticket, 1)]).unwrap(),
    ));
    let mut server = RelayV2Server::bind(server_bind.parse().unwrap(), provisions)
        .await
        .unwrap();
    let real = server.local_addr();
    ticket.sfu_addr = Some(real.to_string());
    let mut loser = CookieBlackhole::start(loser_bind, real, &ticket).await;
    let winner = DockerDirectAdapter::new();
    let endpoint = winner
        .connect_with_resolver_for_test(&ticket, async { Ok(vec![loser.address, real]) })
        .await
        .unwrap();
    assert_eq!(endpoint.listen_urls, vec![format!("udp://{real}")]);
    assert!(loser.joins.load(Ordering::SeqCst) > 0);
    assert!(loser.cookies.load(Ordering::SeqCst) > 0);
    assert_eq!(loser.confirms.load(Ordering::SeqCst), 0);
    assert!(winner.peer_snapshot().await.unwrap().is_empty());
    // The sole real slot is now occupied: a genuinely separate admission is
    // refused, while the winner retains its committed endpoint.
    let extra = DockerDirectAdapter::new();
    assert!(extra
        .connect(&ticket)
        .await
        .unwrap_err()
        .to_string()
        .contains("admission"));
    assert!(extra.local_endpoint().await.is_none());
    assert!(winner.local_endpoint().await.is_some());
    winner.disconnect().await.unwrap();
    loser.shutdown().await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ipv6_cookie_blackhole_does_not_consume_real_servers_last_slot() {
    timeout(
        Duration::from_secs(10),
        last_slot_cookie_fallback("127.0.0.1:0", "[::1]:0"),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn same_family_cookie_blackhole_preserves_real_servers_last_slot() {
    timeout(
        Duration::from_secs(10),
        last_slot_cookie_fallback("127.0.0.1:0", "127.0.0.1:0"),
    )
    .await
    .unwrap();
}
