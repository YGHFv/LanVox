//! Poll-based Quinn I/O over any LanVox async datagram backend. No OS socket
//! downcast is needed. Bounded pumps preserve UDP loss/backpressure semantics.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use lanvox_net::{AsyncDatagramSocket, NetError};
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;

pub(crate) const UDP_MTU: usize = 1200;
const CAPACITY: usize = 256;
type WriteWaiter = Mutex<Option<Waker>>;

struct Datagram {
    data: Bytes,
    address: SocketAddr,
}

/// Diagnostic metadata only: never contains backend error text or addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IoFailureStage {
    ReceiveBackend,
    SendBackend,
    PartialSend,
    TransmitLayout,
    ReceiveBuffer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IoFailure {
    pub(crate) stage: IoFailureStage,
    pub(crate) kind: io::ErrorKind,
    pub(crate) raw_os_error: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IoSnapshot {
    pub(crate) closed: bool,
    pub(crate) first_failure: Option<IoFailure>,
}

#[derive(Default)]
struct Queues {
    closed: bool,
    outgoing: VecDeque<Datagram>,
    incoming: VecDeque<Datagram>,
    read_waker: Option<Waker>,
    write_waiters: Vec<Weak<WriteWaiter>>,
    error: Option<(io::ErrorKind, String)>,
    first_failure: Option<IoFailure>,
}

impl Queues {
    fn check(&self) -> io::Result<()> {
        if self.closed {
            return Err(io::ErrorKind::NotConnected.into());
        }
        match &self.error {
            Some((kind, message)) => Err(io::Error::new(*kind, message.clone())),
            None => Ok(()),
        }
    }

    fn wake_writers(&mut self) {
        self.write_waiters.retain(|weak| {
            if let Some(waiter) = weak.upgrade() {
                if let Some(waker) = waiter.lock().unwrap().take() {
                    waker.wake();
                }
                true
            } else {
                false
            }
        });
    }

    fn record_failure(&mut self, stage: IoFailureStage, error: &io::Error) {
        self.first_failure.get_or_insert(IoFailure {
            stage,
            kind: error.kind(),
            raw_os_error: error.raw_os_error(),
        });
    }

    fn fail(&mut self, stage: IoFailureStage, error: io::Error) {
        self.record_failure(stage, &error);
        self.error = Some((error.kind(), error.to_string()));
        self.wake_all();
    }

    fn wake_all(&mut self) {
        if let Some(waker) = self.read_waker.take() {
            waker.wake();
        }
        self.wake_writers();
    }
}

// Only the two pump futures own this guard, including before their first poll.
// Quinn/held pollers can retain DatagramIo after shutdown without retaining the
// backend. Publish the durable acknowledgment strictly after dropping our last
// backend reference; requesting task cancellation is not that acknowledgment.
struct PumpBackend {
    socket: Option<Arc<dyn AsyncDatagramSocket>>,
    released: watch::Sender<bool>,
}

impl PumpBackend {
    fn socket(&self) -> &dyn AsyncDatagramSocket {
        self.socket.as_deref().expect("live pump owns its backend")
    }
}

impl Drop for PumpBackend {
    fn drop(&mut self) {
        drop(self.socket.take());
        self.released.send_replace(true);
    }
}

pub(crate) struct DatagramIo {
    local: SocketAddr,
    queues: Arc<Mutex<Queues>>,
    send_ready: Arc<Notify>,
    tasks: Vec<JoinHandle<()>>,
    released: watch::Receiver<bool>,
}

impl fmt::Debug for DatagramIo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatagramIo")
            .field("local", &self.local)
            .finish_non_exhaustive()
    }
}

impl DatagramIo {
    pub(crate) fn new(socket: Arc<dyn AsyncDatagramSocket>) -> io::Result<Arc<Self>> {
        let local = socket.local_addr().map_err(net_io)?;
        let queues = Arc::new(Mutex::new(Queues::default()));
        let send_ready = Arc::new(Notify::new());
        let (released_tx, released) = watch::channel(false);
        let backend = Arc::new(PumpBackend {
            socket: Some(socket),
            released: released_tx,
        });
        let recv_task = {
            let backend = backend.clone();
            let queues = queues.clone();
            tokio::spawn(async move {
                // Oversized input must not be truncated into a valid QUIC packet.
                let mut buf = vec![0u8; 65536];
                let mut burst = 0;
                loop {
                    match backend.socket().recv_from(&mut buf).await {
                        Ok((n, address)) if n <= UDP_MTU => {
                            {
                                let mut queues = queues.lock().unwrap();
                                if queues.closed {
                                    return;
                                }
                                if queues.incoming.len() < CAPACITY {
                                    queues.incoming.push_back(Datagram {
                                        data: Bytes::copy_from_slice(&buf[..n]),
                                        address,
                                    });
                                    if let Some(waker) = queues.read_waker.take() {
                                        waker.wake();
                                    }
                                }
                            }
                            burst += 1;
                            if burst == 16 {
                                // Let Quinn drain the bounded ingress queue
                                // while UDP remains continuously readable.
                                tokio::task::yield_now().await;
                                burst = 0;
                            }
                        }
                        Ok(_) => {} // Unreliable datagrams can be dropped.
                        Err(error) => {
                            let error = net_io(error);
                            if recoverable_datagram_error(&error) {
                                // Windows can report a previous destination's
                                // ICMP rejection on this shared receive socket.
                                // It must not disconnect every other room peer.
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                                continue;
                            }
                            queues
                                .lock()
                                .unwrap()
                                .fail(IoFailureStage::ReceiveBackend, error);
                            break;
                        }
                    }
                }
            })
        };
        let send_task = {
            let queues = queues.clone();
            let ready = send_ready.clone();
            tokio::spawn(async move {
                loop {
                    // Notify retains a permit when enqueue races the empty check.
                    ready.notified().await;
                    let mut burst = 0;
                    loop {
                        let packet = {
                            let mut queues = queues.lock().unwrap();
                            if queues.closed {
                                return;
                            }
                            let packet = queues.outgoing.pop_front();
                            if packet.is_some() {
                                queues.wake_writers();
                            }
                            packet
                        };
                        let Some(packet) = packet else {
                            break;
                        };
                        match backend.socket().send_to(&packet.data, packet.address).await {
                            Ok(n) if n == packet.data.len() => {
                                burst += 1;
                                if burst == 16 {
                                    // UDP send_to can stay immediately ready on
                                    // loopback. Don't monopolize a current-thread
                                    // runtime and overflow the peer's OS receive
                                    // buffer before its QUIC reader can run.
                                    tokio::task::yield_now().await;
                                    burst = 0;
                                }
                            }
                            Ok(_) => {
                                queues.lock().unwrap().fail(
                                    IoFailureStage::PartialSend,
                                    io::Error::new(io::ErrorKind::WriteZero, "partial UDP send"),
                                );
                                return;
                            }
                            Err(error) => {
                                let error = net_io(error);
                                if recoverable_send_datagram_error(&error) {
                                    // A lost route/address during Wi-Fi handover
                                    // affects this datagram. QUIC owns recovery
                                    // and per-connection timeouts, not the pump.
                                    tokio::task::yield_now().await;
                                    continue;
                                }
                                queues
                                    .lock()
                                    .unwrap()
                                    .fail(IoFailureStage::SendBackend, error);
                                return;
                            }
                        }
                    }
                }
            })
        };
        Ok(Arc::new(Self {
            local,
            queues,
            send_ready,
            tasks: vec![recv_task, send_task],
            released,
        }))
    }

    pub(crate) fn close(&self) {
        {
            let mut queues = self.queues.lock().unwrap();
            if !queues.closed {
                queues.closed = true;
                queues.outgoing.clear();
                queues.incoming.clear();
                // Owner shutdown is not an I/O failure and cannot erase the
                // original diagnostic that caused a Quinn driver to stop.
                queues.wake_all();
            }
        }
        // Never hold a queue/poller lock while canceling or awaiting workers.
        for task in &self.tasks {
            task.abort();
        }
    }

    pub(crate) async fn shutdown(&self) {
        self.close();
        let mut released = self.released.clone();
        released
            .wait_for(|released| *released)
            .await
            .expect("pump guard publishes release before dropping its sender");
    }

    pub(crate) fn snapshot(&self) -> IoSnapshot {
        let queues = self.queues.lock().unwrap();
        IoSnapshot {
            closed: queues.closed,
            first_failure: queues.first_failure,
        }
    }
}

impl Drop for DatagramIo {
    fn drop(&mut self) {
        self.close();
    }
}

impl AsyncUdpSocket for DatagramIo {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        let waiter = Arc::new(Mutex::new(None));
        self.queues
            .lock()
            .unwrap()
            .write_waiters
            .push(Arc::downgrade(&waiter));
        Box::pin(WritePoller {
            socket: self,
            waiter,
        })
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        if transmit.segment_size.is_some() || transmit.contents.len() > UDP_MTU {
            let error = io::Error::new(
                io::ErrorKind::InvalidInput,
                "QUIC UDP payload exceeds 1200 bytes or uses GSO",
            );
            self.queues
                .lock()
                .unwrap()
                .record_failure(IoFailureStage::TransmitLayout, &error);
            return Err(error);
        }
        let mut queues = self.queues.lock().unwrap();
        queues.check()?;
        if queues.outgoing.len() == CAPACITY {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        queues.outgoing.push_back(Datagram {
            data: Bytes::copy_from_slice(transmit.contents),
            address: transmit.destination,
        });
        drop(queues);
        self.send_ready.notify_one();
        Ok(())
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut queues = self.queues.lock().unwrap();
        if let Err(error) = queues.check() {
            return Poll::Ready(Err(error));
        }
        if bufs.is_empty() || meta.is_empty() {
            let error = io::ErrorKind::InvalidInput.into();
            queues.record_failure(IoFailureStage::ReceiveBuffer, &error);
            return Poll::Ready(Err(error));
        }
        if let Some(packet) = queues.incoming.pop_front() {
            if packet.data.len() > bufs[0].len() {
                let error =
                    io::Error::new(io::ErrorKind::InvalidInput, "short QUIC receive buffer");
                queues.record_failure(IoFailureStage::ReceiveBuffer, &error);
                return Poll::Ready(Err(error));
            }
            bufs[0][..packet.data.len()].copy_from_slice(&packet.data);
            meta[0] = RecvMeta {
                addr: packet.address,
                len: packet.data.len(),
                stride: packet.data.len(),
                ecn: None,
                dst_ip: Some(self.local.ip()),
            };
            Poll::Ready(Ok(1))
        } else {
            queues.read_waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}

struct WritePoller {
    socket: Arc<DatagramIo>,
    waiter: Arc<WriteWaiter>,
}

impl fmt::Debug for WritePoller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WritePoller")
    }
}

impl UdpPoller for WritePoller {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // Check and register under the same lock used by the consumer: no lost wake.
        let queues = self.socket.queues.lock().unwrap();
        if let Err(error) = queues.check() {
            return Poll::Ready(Err(error));
        }
        if queues.outgoing.len() < CAPACITY {
            return Poll::Ready(Ok(()));
        }
        *self.waiter.lock().unwrap() = Some(cx.waker().clone());
        Poll::Pending
    }
}

fn net_io(error: NetError) -> io::Error {
    match error {
        NetError::Io(error) => error,
        NetError::NotConnected => io::Error::new(io::ErrorKind::NotConnected, error),
        other => io::Error::other(other),
    }
}

fn recoverable_datagram_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::AddrNotAvailable
            | io::ErrorKind::TimedOut
            | io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
    )
}

fn recoverable_send_datagram_error(error: &io::Error) -> bool {
    // Linux netfilter NF_DROP can return EPERM for this outgoing skb without
    // invalidating the UDP socket. Lose that datagram and let QUIC retransmit or
    // time out; do not kill every peer sharing this endpoint. This exception is
    // send-only and raw-errno-specific: EACCES and generic PermissionDenied from
    // other backends remain fatal. A persistent policy still prevents delivery.
    (cfg!(target_os = "linux") && error.raw_os_error() == Some(1))
        || recoverable_datagram_error(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_net::adapters::StdUdpDatagramSocket;
    use std::future::poll_fn;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;

    #[derive(Default)]
    struct WakeCount(AtomicUsize);
    impl Wake for WakeCount {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn destination_errors_are_recoverable_but_socket_failures_are_not() {
        for kind in [
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionRefused,
            io::ErrorKind::HostUnreachable,
            io::ErrorKind::NetworkUnreachable,
            io::ErrorKind::AddrNotAvailable,
        ] {
            assert!(recoverable_datagram_error(&kind.into()));
        }
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::NotConnected,
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::InvalidInput,
        ] {
            assert!(!recoverable_datagram_error(&kind.into()));
            assert!(!recoverable_send_datagram_error(&kind.into()));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_eperm_is_send_only_packet_loss_but_eacces_remains_fatal() {
        let eperm = io::Error::from_raw_os_error(1);
        let eacces = io::Error::from_raw_os_error(13);
        assert!(recoverable_send_datagram_error(&eperm));
        assert!(!recoverable_datagram_error(&eperm));
        assert!(!recoverable_send_datagram_error(&eacces));
        assert!(!recoverable_datagram_error(&eacces));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_raw_permission_errors_keep_fatal_receive_and_send_boundaries() {
        struct DeniedSocket {
            receive: bool,
        }
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for DeniedSocket {
            fn local_addr(&self) -> Result<SocketAddr, NetError> {
                Ok("127.0.0.1:12345".parse().unwrap())
            }
            async fn send_to(&self, _: &[u8], _: SocketAddr) -> Result<usize, NetError> {
                if self.receive {
                    std::future::pending().await
                } else {
                    Err(io::Error::from_raw_os_error(13).into())
                }
            }
            async fn recv_from(&self, _: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
                if self.receive {
                    Err(io::Error::from_raw_os_error(1).into())
                } else {
                    std::future::pending().await
                }
            }
        }
        for (receive, errno, stage) in [
            (true, 1, IoFailureStage::ReceiveBackend),
            (false, 13, IoFailureStage::SendBackend),
        ] {
            let io = DatagramIo::new(Arc::new(DeniedSocket { receive })).unwrap();
            io.try_send(&Transmit {
                destination: "127.0.0.1:12346".parse().unwrap(),
                ecn: None,
                contents: b"denied",
                segment_size: None,
                src_ip: None,
            })
            .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while io.snapshot().first_failure.is_none() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                io.snapshot().first_failure,
                Some(IoFailure {
                    stage,
                    kind: io::ErrorKind::PermissionDenied,
                    raw_os_error: Some(errno),
                })
            );
            let mut poller = io.clone().create_io_poller();
            assert_eq!(
                poll_fn(|cx| poller.as_mut().poll_writable(cx))
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
            tokio::time::timeout(std::time::Duration::from_secs(2), io.shutdown())
                .await
                .unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn persistent_linux_send_eperm_stays_bounded_and_shutdown_releases_backend() {
        struct DeniedSocket(AtomicUsize);
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for DeniedSocket {
            fn local_addr(&self) -> Result<SocketAddr, NetError> {
                Ok("127.0.0.1:12345".parse().unwrap())
            }
            async fn send_to(&self, _: &[u8], _: SocketAddr) -> Result<usize, NetError> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Err(io::Error::from_raw_os_error(1).into())
            }
            async fn recv_from(&self, _: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
                std::future::pending().await
            }
        }
        let backend = Arc::new(DeniedSocket(AtomicUsize::new(0)));
        let weak = Arc::downgrade(&backend);
        let io = DatagramIo::new(backend.clone()).unwrap();
        let transmit = Transmit {
            destination: "127.0.0.1:12346".parse().unwrap(),
            ecn: None,
            contents: b"denied",
            segment_size: None,
            src_ip: None,
        };
        // No yield: the existing bounded queue must still apply before pumps run.
        for _ in 0..CAPACITY {
            io.try_send(&transmit).unwrap();
        }
        assert_eq!(
            io.try_send(&transmit).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while backend.0.load(Ordering::Relaxed) < CAPACITY {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(io.snapshot().first_failure, None);
        assert_eq!(
            backend.0.load(Ordering::Relaxed),
            CAPACITY,
            "no unbounded in-pump retry"
        );
        drop(backend);
        tokio::time::timeout(std::time::Duration::from_secs(2), io.shutdown())
            .await
            .unwrap();
        assert!(weak.upgrade().is_none());
        assert_eq!(
            io.try_send(&transmit).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
    }

    #[test]
    fn first_io_failure_preserves_raw_os_error_and_ignores_later_failures() {
        let mut queues = Queues::default();
        let original = io::Error::from_raw_os_error(12345);
        queues.fail(IoFailureStage::ReceiveBackend, original);
        queues.fail(
            IoFailureStage::SendBackend,
            io::ErrorKind::BrokenPipe.into(),
        );
        assert_eq!(
            queues.first_failure,
            Some(IoFailure {
                stage: IoFailureStage::ReceiveBackend,
                kind: io::Error::from_raw_os_error(12345).kind(),
                raw_os_error: Some(12345),
            })
        );
    }

    #[tokio::test]
    async fn fatal_pump_diagnostics_survive_owner_shutdown() {
        #[derive(Clone, Copy)]
        enum Fault {
            Receive,
            Send,
            Partial,
        }
        struct FaultSocket(Fault);
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for FaultSocket {
            fn local_addr(&self) -> Result<SocketAddr, NetError> {
                Ok("127.0.0.1:12345".parse().unwrap())
            }
            async fn send_to(&self, buf: &[u8], _: SocketAddr) -> Result<usize, NetError> {
                match self.0 {
                    Fault::Send => Err(io::Error::from(io::ErrorKind::PermissionDenied).into()),
                    Fault::Partial => Ok(buf.len() - 1),
                    Fault::Receive => std::future::pending().await,
                }
            }
            async fn recv_from(&self, _: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
                match self.0 {
                    Fault::Receive => Err(io::Error::from(io::ErrorKind::PermissionDenied).into()),
                    _ => std::future::pending().await,
                }
            }
        }
        for (fault, stage, kind) in [
            (
                Fault::Receive,
                IoFailureStage::ReceiveBackend,
                io::ErrorKind::PermissionDenied,
            ),
            (
                Fault::Send,
                IoFailureStage::SendBackend,
                io::ErrorKind::PermissionDenied,
            ),
            (
                Fault::Partial,
                IoFailureStage::PartialSend,
                io::ErrorKind::WriteZero,
            ),
        ] {
            let io = DatagramIo::new(Arc::new(FaultSocket(fault))).unwrap();
            io.try_send(&Transmit {
                destination: "127.0.0.1:12346".parse().unwrap(),
                ecn: None,
                contents: b"fault injection",
                segment_size: None,
                src_ip: None,
            })
            .unwrap();
            let first = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    if let Some(failure) = io.snapshot().first_failure {
                        break failure;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("injected pump failure is recorded");
            assert_eq!(
                first,
                IoFailure {
                    stage,
                    kind,
                    raw_os_error: None
                }
            );
            assert!(!io.snapshot().closed);
            tokio::time::timeout(std::time::Duration::from_secs(2), io.shutdown())
                .await
                .unwrap();
            assert_eq!(
                io.snapshot(),
                IoSnapshot {
                    closed: true,
                    first_failure: Some(first)
                }
            );
        }
    }

    #[tokio::test]
    async fn failed_destination_does_not_poison_shared_quic_socket() {
        struct FlakySocket {
            inner: StdUdpDatagramSocket,
            sends: AtomicUsize,
            receives: AtomicUsize,
        }
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for FlakySocket {
            fn local_addr(&self) -> Result<SocketAddr, NetError> {
                self.inner.local_addr()
            }
            async fn send_to(&self, buf: &[u8], target: SocketAddr) -> Result<usize, NetError> {
                if self.sends.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Err(io::Error::from(io::ErrorKind::NetworkUnreachable).into());
                }
                self.inner.send_to(buf, target).await
            }
            async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
                if self.receives.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Err(io::Error::from(io::ErrorKind::ConnectionReset).into());
                }
                self.inner.recv_from(buf).await
            }
        }
        let backend = Arc::new(FlakySocket {
            inner: StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap(),
            sends: AtomicUsize::new(0),
            receives: AtomicUsize::new(0),
        });
        let io = DatagramIo::new(backend).unwrap();
        let target = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let transmit = Transmit {
            destination: target.local_addr().unwrap(),
            ecn: None,
            contents: b"still-alive",
            segment_size: None,
            src_ip: None,
        };
        // First send and first receive fail; the next packet must traverse the
        // same two pumps. No replacement endpoint/socket is constructed.
        io.try_send(&transmit).unwrap();
        io.try_send(&transmit).unwrap();
        let mut buf = [0; 16];
        let (len, _) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            target.recv_from(&mut buf),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(&buf[..len], b"still-alive");
        target
            .send_to(b"reply", io.local_addr().unwrap())
            .await
            .unwrap();
        let mut reply = [0; 16];
        let mut bufs = [IoSliceMut::new(&mut reply)];
        let mut meta = [RecvMeta::default()];
        let count = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            poll_fn(|cx| io.poll_recv(cx, &mut bufs, &mut meta)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(&reply[..meta[0].len], b"reply");
        assert_eq!(
            io.snapshot().first_failure,
            None,
            "recoverable packet errors are not fatal diagnostics"
        );
    }

    #[tokio::test]
    async fn bounded_socket_pumps_wake_independent_pollers_and_release_backend() {
        let backend = Arc::new(
            StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap(),
        );
        let weak = Arc::downgrade(&backend);
        let io = DatagramIo::new(backend.clone()).unwrap();
        drop(backend);
        let target = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let transmit = Transmit {
            destination: target.local_addr().unwrap(),
            ecn: None,
            contents: b"pump",
            segment_size: None,
            src_ip: None,
        };
        // No await: the current-thread runtime cannot drain the bounded queue yet.
        for _ in 0..CAPACITY {
            io.try_send(&transmit).unwrap();
        }
        assert_eq!(
            io.try_send(&transmit).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let count = Arc::new(WakeCount::default());
        let waker = Waker::from(count.clone());
        let mut cx = Context::from_waker(&waker);
        let mut first = io.clone().create_io_poller();
        let mut second = io.clone().create_io_poller();
        assert!(first.as_mut().poll_writable(&mut cx).is_pending());
        assert!(second.as_mut().poll_writable(&mut cx).is_pending());
        tokio::task::yield_now().await;
        assert!(count.0.load(Ordering::Relaxed) >= 2);
        assert!(matches!(
            first.as_mut().poll_writable(&mut cx),
            Poll::Ready(Ok(()))
        ));
        assert!(matches!(
            second.as_mut().poll_writable(&mut cx),
            Poll::Ready(Ok(()))
        ));
        let oversized = [0u8; UDP_MTU + 1];
        assert!(io
            .try_send(&Transmit {
                contents: &oversized,
                ..transmit
            })
            .is_err());
        assert_eq!(
            io.snapshot().first_failure.unwrap().stage,
            IoFailureStage::TransmitLayout
        );
        let mut incoming = [0u8; 32];
        target
            .send_to(b"reply", io.local_addr().unwrap())
            .await
            .unwrap();
        let mut bufs = [IoSliceMut::new(&mut incoming)];
        let mut meta = [RecvMeta::default()];
        let n = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            poll_fn(|cx| io.poll_recv(cx, &mut bufs, &mut meta)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(n, 1);
        assert_eq!(meta[0].addr, target.local_addr().unwrap());
        assert_eq!(&incoming[..meta[0].len], b"reply");
        drop(first);
        drop(second);
        let mut released = io.released.clone();
        drop(io);
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            released.wait_for(|released| *released),
        )
        .await
        .expect("Drop cancels the pumps within the test deadline")
        .expect("pump guard acknowledges actual backend release");
        assert!(
            weak.upgrade().is_none(),
            "dropping I/O cancels both pumps and releases the backend"
        );
    }

    #[tokio::test]
    async fn shutdown_before_first_pump_poll_wakes_waiters_and_releases_held_io() {
        let backend = Arc::new(
            StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap(),
        );
        let addr = backend.local_addr().unwrap();
        let weak = Arc::downgrade(&backend);
        let io = DatagramIo::new(backend).unwrap();
        let transmit = Transmit {
            destination: addr,
            ecn: None,
            contents: b"queued",
            segment_size: None,
            src_ip: None,
        };
        // This current-thread test has not yielded since spawning the pumps.
        // Both guards must already be captured even if neither future is polled.
        for _ in 0..CAPACITY {
            io.try_send(&transmit).unwrap();
        }
        let writes = Arc::new(WakeCount::default());
        let reads = Arc::new(WakeCount::default());
        let write_waker = Waker::from(writes.clone());
        let read_waker = Waker::from(reads.clone());
        let mut write_cx = Context::from_waker(&write_waker);
        let mut read_cx = Context::from_waker(&read_waker);
        let mut poller = io.clone().create_io_poller();
        assert!(poller.as_mut().poll_writable(&mut write_cx).is_pending());
        let mut buffer = [0; 32];
        let mut buffers = [IoSliceMut::new(&mut buffer)];
        let mut metas = [RecvMeta::default()];
        assert!(io
            .poll_recv(&mut read_cx, &mut buffers, &mut metas)
            .is_pending());
        io.close();
        io.close();
        assert_eq!(
            io.snapshot(),
            IoSnapshot {
                closed: true,
                first_failure: None
            }
        );
        assert_eq!(writes.0.load(Ordering::Relaxed), 1);
        assert_eq!(reads.0.load(Ordering::Relaxed), 1);
        assert_eq!(
            io.try_send(&transmit).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
        assert!(matches!(
            poller.as_mut().poll_writable(&mut write_cx),
            Poll::Ready(Err(error)) if error.kind() == io::ErrorKind::NotConnected
        ));
        assert!(matches!(
            io.poll_recv(&mut read_cx, &mut buffers, &mut metas),
            Poll::Ready(Err(error)) if error.kind() == io::ErrorKind::NotConnected
        ));
        assert!(io.queues.lock().unwrap().outgoing.is_empty());
        assert!(weak.upgrade().is_some(), "abort is not actual release yet");
        tokio::time::timeout(std::time::Duration::from_secs(2), io.shutdown())
            .await
            .expect("unpolled futures still drop their captured backend guards");
        assert!(weak.upgrade().is_none());
        // Retaining both DatagramIo and its poller must not retain the backend.
        let _rebound = StdUdpDatagramSocket::bind(addr).await.unwrap();
        io.shutdown().await;
    }

    #[tokio::test]
    async fn canceled_shutdown_still_drops_pending_backend_and_can_be_reawaited() {
        struct PendingBackend {
            inner: StdUdpDatagramSocket,
            entered: Arc<AtomicUsize>,
            started: Arc<Notify>,
            drops: Arc<AtomicUsize>,
        }
        impl Drop for PendingBackend {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::Relaxed);
            }
        }
        #[async_trait::async_trait]
        impl AsyncDatagramSocket for PendingBackend {
            fn local_addr(&self) -> Result<SocketAddr, NetError> {
                self.inner.local_addr()
            }
            async fn send_to(&self, _: &[u8], _: SocketAddr) -> Result<usize, NetError> {
                self.entered.fetch_add(1, Ordering::Relaxed);
                self.started.notify_one();
                std::future::pending().await
            }
            async fn recv_from(&self, _: &mut [u8]) -> Result<(usize, SocketAddr), NetError> {
                self.entered.fetch_add(1, Ordering::Relaxed);
                self.started.notify_one();
                std::future::pending().await
            }
        }
        let entered = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let backend = Arc::new(PendingBackend {
            inner: StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap(),
            entered: entered.clone(),
            started: started.clone(),
            drops: drops.clone(),
        });
        let addr = backend.local_addr().unwrap();
        let weak = Arc::downgrade(&backend);
        let io = DatagramIo::new(backend).unwrap();
        io.try_send(&Transmit {
            destination: addr,
            ecn: None,
            contents: b"inflight",
            segment_size: None,
            src_ip: None,
        })
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while entered.load(Ordering::Relaxed) != 2 {
                started.notified().await;
            }
        })
        .await
        .expect("both pumps entered actual pending backend I/O");
        let mut shutdown = Box::pin(io.shutdown());
        let waker = Waker::from(Arc::new(WakeCount::default()));
        let mut cx = Context::from_waker(&waker);
        assert!(std::future::Future::poll(shutdown.as_mut(), &mut cx).is_pending());
        drop(shutdown);
        assert!(weak.upgrade().is_some());
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        // The canceled waiter did not own the acknowledgment or undo abort.
        tokio::time::timeout(std::time::Duration::from_secs(2), io.shutdown())
            .await
            .expect("a repeat shutdown waits for the same actual release");
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert!(weak.upgrade().is_none());
        let _rebound = StdUdpDatagramSocket::bind(addr).await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_releases_transport_ownership_but_not_callers_socket_reference() {
        let backend = Arc::new(
            StdUdpDatagramSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap(),
        );
        let addr = backend.local_addr().unwrap();
        let weak = Arc::downgrade(&backend);
        let io = DatagramIo::new(backend.clone()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), io.shutdown())
            .await
            .unwrap();
        assert_eq!(
            Arc::strong_count(&backend),
            1,
            "only the caller owns it now"
        );
        assert!(weak.upgrade().is_some());
        drop(backend);
        assert!(weak.upgrade().is_none());
        let _rebound = StdUdpDatagramSocket::bind(addr).await.unwrap();
    }
}
