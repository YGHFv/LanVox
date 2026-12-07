//! Explicitly started, mutually pinned QUIC voice sessions. Overlay discovery is
//! routing information, NOT certificate authentication. Callers must supply the
//! peer-id -> fingerprint bindings over an authenticated room channel before
//! starting voice. Joining a room alone never silently trusts a discovered pin.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use lanvox_audio::{
    AudioChannels, AudioControls, AudioDeviceSelection, AudioError, AudioPipelineConfig,
    AudioRuntime, AudioTelemetry, CodecKind, EncodedAudioFrame,
};
use lanvox_net::{AsyncDatagramSocket, NetworkAdapter};
use lanvox_proto::{
    media::MEDIA_PROTO_VERSION, MediaFlags, MediaPacketHeader, MediaPacketType, SignalingMessage,
};
use lanvox_transport::{
    CertificateFingerprint, QuicIdentity, QuicMediaEndpoint, QuicPeerSession, TransportError,
};
use lanvox_video::{CapturedFrame, RemotePeerVideoStats, RemoteVideoRegistry, VideoPacket};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub const VOICE_STREAM_ID: u8 = 1;
pub const VIDEO_MEDIA_STREAM_ID: u16 = 2;
const VIDEO_RECEIVE_QUEUE_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
pub struct TrustedVoicePeer {
    pub peer_id: String,
    pub fingerprint: CertificateFingerprint,
}

#[derive(Debug, Clone)]
pub struct VoiceSessionConfig {
    pub audio: AudioPipelineConfig,
    pub local_port: u16,
    /// None deliberately means no hardware: use channels() for a virtual host.
    /// Some(default()) opens the default microphone + speakers.
    pub devices: Option<AudioDeviceSelection>,
}

impl Default for VoiceSessionConfig {
    fn default() -> Self {
        Self {
            audio: AudioPipelineConfig::default(),
            local_port: 19443,
            devices: None,
        }
    }
}

#[derive(Debug, Error)]
pub enum VoiceSessionError {
    #[error("audio error: {0}")]
    Audio(#[from] AudioError),
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("network error: {0}")]
    Network(#[from] lanvox_net::NetError),
    #[error("invalid voice trust bindings: {0}")]
    Trust(&'static str),
    #[error("voice session is stopped")]
    Stopped,
}

struct PeerConnection {
    transport: Arc<QuicPeerSession>,
    receiver: JoinHandle<()>,
    finished: Arc<AtomicBool>,
    outbound: bool,
}

impl Drop for PeerConnection {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
        self.receiver.abort();
        self.transport.close();
    }
}

type Connections = Arc<Mutex<BTreeMap<String, PeerConnection>>>;

/// An owned dial operation lets the room release its session mutex before a
/// network handshake. Shutdown invalidates outstanding dialers through stopped.
pub(crate) struct VoicePeerConnector {
    endpoint: Arc<QuicMediaEndpoint>,
    local_peer_id: String,
    trusted: Arc<BTreeMap<String, CertificateFingerprint>>,
    connections: Connections,
    media: PeerMedia,
    stopped: Arc<AtomicBool>,
}

impl VoicePeerConnector {
    pub(crate) async fn connect_peer(
        &self,
        peer_id: &str,
        remote: SocketAddr,
    ) -> Result<(), VoiceSessionError> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(VoiceSessionError::Stopped);
        }
        let expected = self.trusted.get(peer_id).ok_or(VoiceSessionError::Trust(
            "peer is not in the authenticated allowlist",
        ))?;
        let peer = self.endpoint.connect(remote).await?;
        if self.stopped.load(Ordering::Acquire) {
            peer.close();
            return Err(VoiceSessionError::Stopped);
        }
        if peer.peer_fingerprint().as_ref() != Some(expected) {
            peer.close();
            return Err(VoiceSessionError::Trust(
                "address authenticated as a different peer",
            ));
        }
        register_peer(
            &self.local_peer_id,
            peer_id.to_owned(),
            peer,
            true,
            &self.connections,
            &self.media,
            &self.stopped,
        );
        Ok(())
    }
}

struct InboundVideo {
    peer_id: String,
    packet: VideoPacket,
    // Queued packets from an old connection cannot resurrect a removed preview.
    finished: Arc<AtomicBool>,
}

#[derive(Clone)]
struct PeerMedia {
    channels: AudioChannels,
    video: Arc<Mutex<RemoteVideoRegistry>>,
    video_tx: mpsc::Sender<InboundVideo>,
    keyframe_requested: Arc<AtomicBool>,
}

pub struct VoiceSession {
    endpoint: Option<Arc<QuicMediaEndpoint>>,
    local_addr: SocketAddr,
    local_peer_id: String,
    local_fingerprint: CertificateFingerprint,
    trusted: Arc<BTreeMap<String, CertificateFingerprint>>,
    connections: Connections,
    controls: AudioControls,
    media: Option<PeerMedia>,
    remote_video: Arc<Mutex<RemoteVideoRegistry>>,
    channels: AudioChannels,
    runtime: Option<Mutex<AudioRuntime>>,
    tasks: Vec<JoinHandle<()>>,
    stopped: Arc<AtomicBool>,
}

impl VoiceSession {
    pub async fn start(
        adapter: Arc<dyn NetworkAdapter>,
        local_peer_id: String,
        identity: &QuicIdentity,
        trusted_peers: Vec<TrustedVoicePeer>,
        config: VoiceSessionConfig,
    ) -> Result<Self, VoiceSessionError> {
        let controls = AudioControls::new(&config.audio);
        Self::start_with_controls(
            adapter,
            local_peer_id,
            identity,
            trusted_peers,
            config,
            controls,
        )
        .await
    }

    pub(crate) async fn start_with_controls(
        adapter: Arc<dyn NetworkAdapter>,
        local_peer_id: String,
        identity: &QuicIdentity,
        trusted_peers: Vec<TrustedVoicePeer>,
        config: VoiceSessionConfig,
        controls: AudioControls,
    ) -> Result<Self, VoiceSessionError> {
        let socket = adapter.bind_datagram_socket(config.local_port).await?;
        Self::from_socket_with_controls(
            socket,
            local_peer_id,
            identity,
            trusted_peers,
            config,
            controls,
        )
    }

    /// Useful for direct UDP and embedders with their own userspace sockets.
    pub fn from_socket(
        socket: Arc<dyn AsyncDatagramSocket>,
        local_peer_id: String,
        identity: &QuicIdentity,
        trusted_peers: Vec<TrustedVoicePeer>,
        config: VoiceSessionConfig,
    ) -> Result<Self, VoiceSessionError> {
        let controls = AudioControls::new(&config.audio);
        Self::from_socket_with_controls(
            socket,
            local_peer_id,
            identity,
            trusted_peers,
            config,
            controls,
        )
    }

    fn from_socket_with_controls(
        socket: Arc<dyn AsyncDatagramSocket>,
        local_peer_id: String,
        identity: &QuicIdentity,
        trusted_peers: Vec<TrustedVoicePeer>,
        config: VoiceSessionConfig,
        controls: AudioControls,
    ) -> Result<Self, VoiceSessionError> {
        if local_peer_id.is_empty() || local_peer_id.len() > 256 || trusted_peers.len() > 64 {
            return Err(VoiceSessionError::Trust(
                "invalid local identity or more than 64 peers",
            ));
        }
        let mut trusted = BTreeMap::new();
        for peer in trusted_peers {
            if peer.peer_id.is_empty()
                || peer.peer_id.len() > 256
                || peer.peer_id == local_peer_id
                || peer.fingerprint == identity.fingerprint()
                || trusted.values().any(|pin| *pin == peer.fingerprint)
                || trusted.insert(peer.peer_id, peer.fingerprint).is_some()
            {
                return Err(VoiceSessionError::Trust(
                    "peer IDs and fingerprints must be nonempty, unique and remote",
                ));
            }
        }
        let endpoint = Arc::new(QuicMediaEndpoint::from_socket(
            socket,
            identity,
            trusted.values().copied().collect(),
        )?);
        let local_addr = endpoint.local_addr()?;
        let mut runtime = AudioRuntime::start(&config.audio, controls.clone())?;
        if let Some(selection) = config.devices {
            runtime.rebind_devices(Some(selection))?;
        }
        let channels = runtime.channels();
        let trusted = Arc::new(trusted);
        let connections: Connections = Arc::new(Mutex::new(BTreeMap::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let remote_video = Arc::new(Mutex::new(RemoteVideoRegistry::new()));
        let (video_tx, mut video_rx) = mpsc::channel::<InboundVideo>(VIDEO_RECEIVE_QUEUE_CAPACITY);
        let media = PeerMedia {
            channels: channels.clone(),
            video: remote_video.clone(),
            video_tx,
            keyframe_requested: Arc::new(AtomicBool::new(false)),
        };
        let video_decoder = {
            let registry = remote_video.clone();
            let stopped = stopped.clone();
            // Reassembly/decoding is CPU work, never done in the voice receive
            // loop or on an audio callback. One bounded worker per session.
            tokio::task::spawn_blocking(move || {
                while let Some(incoming) = video_rx.blocking_recv() {
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let mut registry = registry.lock().unwrap();
                    if !incoming.finished.load(Ordering::Acquire) {
                        if let Err(error) =
                            registry.receive_packet(&incoming.peer_id, incoming.packet)
                        {
                            tracing::debug!(%error, peer_id = %incoming.peer_id, "remote video packet rejected");
                        }
                    }
                }
            })
        };
        let acceptor = {
            let endpoint = endpoint.clone();
            let trusted = trusted.clone();
            let connections = connections.clone();
            let media = media.clone();
            let local = local_peer_id.clone();
            let stopped = stopped.clone();
            tokio::spawn(async move {
                loop {
                    match endpoint.accept().await {
                        Ok(peer) => {
                            let id = peer.peer_fingerprint().and_then(|pin| {
                                trusted
                                    .iter()
                                    .find(|(_, known)| **known == pin)
                                    .map(|(id, _)| id.clone())
                            });
                            if let Some(id) = id {
                                register_peer(
                                    &local,
                                    id,
                                    peer,
                                    false,
                                    &connections,
                                    &media,
                                    &stopped,
                                );
                            } else {
                                peer.close();
                            }
                        }
                        Err(TransportError::Closed) => break,
                        Err(error) => tracing::debug!(%error, "voice handshake rejected"),
                    }
                }
            })
        };
        let sender = {
            let channels = channels.clone();
            let connections = connections.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(5));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    while let Some(frame) = channels.try_encoded() {
                        let mut payload = Vec::with_capacity(frame.payload.len() + 1);
                        payload.push(frame.codec as u8);
                        payload.extend_from_slice(&frame.payload);
                        let payload = Bytes::from(payload);
                        let header = MediaPacketHeader {
                            version: MEDIA_PROTO_VERSION,
                            packet_type: MediaPacketType::Voice,
                            flags: MediaFlags::new(MediaFlags::END_OF_FRAME),
                            stream_id: VOICE_STREAM_ID,
                            packet_seq: frame.sequence,
                            frame_id: frame.timestamp / 960,
                            timestamp: frame.timestamp,
                            frag_index: 0,
                            frag_count: 1,
                            payload_len: payload.len() as u16,
                        };
                        for peer in connections.lock().unwrap().values() {
                            if peer.finished.load(Ordering::Acquire) {
                                continue;
                            }
                            // Voice packet type enters the transport's existing
                            // QosPriority::Voice strict-priority queue, never a stream.
                            if let Err(error) =
                                peer.transport.enqueue_media(header, payload.clone())
                            {
                                tracing::debug!(%error, "voice packet dropped at transport boundary");
                            }
                        }
                    }
                }
            })
        };
        let recovery = {
            let registry = remote_video.clone();
            let connections = connections.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(200));
                loop {
                    tick.tick().await;
                    let ids = registry.lock().unwrap().take_keyframe_requests();
                    let requests: Vec<_> = {
                        let peers = connections.lock().unwrap();
                        ids.iter()
                            .filter_map(|id| peers.get(id).map(|p| p.transport.clone()))
                            .collect()
                    };
                    for peer in requests {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(100),
                            peer.send_control(SignalingMessage::RequestKeyFrame {
                                stream_id: VIDEO_MEDIA_STREAM_ID as u8,
                            }),
                        )
                        .await;
                    }
                }
            })
        };
        Ok(Self {
            endpoint: Some(endpoint),
            local_addr,
            local_peer_id,
            local_fingerprint: identity.fingerprint(),
            trusted,
            connections,
            controls,
            media: Some(media),
            remote_video,
            channels,
            runtime: Some(Mutex::new(runtime)),
            tasks: vec![acceptor, sender, video_decoder, recovery],
            stopped,
        })
    }

    /// The original bound address remains available for diagnostics after stop.
    pub fn local_addr(&self) -> Result<SocketAddr, VoiceSessionError> {
        Ok(self.local_addr)
    }
    pub fn take_video_keyframe_request(&self) -> bool {
        self.media
            .as_ref()
            .is_some_and(|m| m.keyframe_requested.swap(false, Ordering::AcqRel))
    }
    pub fn local_fingerprint(&self) -> CertificateFingerprint {
        self.local_fingerprint
    }

    /// Nonblocking, best-effort packet/peer deliveries to authenticated peers.
    /// Uses the existing versioned header + payload datagram format, not a QUIC
    /// byte stream. Oversized packets and full queues are dropped, never awaited.
    /// Packetize below the negotiated QUIC payload ceiling (1100 is conservative
    /// for the transport's 1200-byte MTU). The media stream ID is reserved as 2.
    pub fn send_video_packets(&self, packets: &[VideoPacket]) -> usize {
        if self.stopped.load(Ordering::Acquire) {
            return 0;
        }
        let peers: Vec<_> = {
            let Ok(peers) = self.connections.try_lock() else {
                return 0;
            };
            peers
                .values()
                .filter(|peer| !peer.finished.load(Ordering::Acquire))
                .map(|peer| peer.transport.clone())
                .collect()
        };
        let batch: Vec<_> = packets
            .iter()
            .filter(|p| p.header.packet_type == MediaPacketType::Video)
            .map(|packet| {
                let mut header = packet.header;
                header.stream_id = VIDEO_MEDIA_STREAM_ID as u8;
                (header, Bytes::copy_from_slice(&packet.payload))
            })
            .collect();
        // Admission is atomic per frame/peer. A full queue cannot transmit half
        // a frame and poison the receiver's next inter-frame reference.
        peers
            .iter()
            .filter(|peer| peer.enqueue_media_batch(batch.clone()).is_ok())
            .count()
            * batch.len()
    }

    pub fn list_remote_video_peers(&self) -> Vec<RemotePeerVideoStats> {
        self.remote_video.lock().unwrap().peer_stats()
    }

    pub fn remote_video_preview(&self, peer_id: &str) -> Option<CapturedFrame> {
        self.remote_video
            .lock()
            .unwrap()
            .latest_frame(peer_id)
            .cloned()
    }

    pub fn controls(&self) -> AudioControls {
        self.controls.clone()
    }
    pub fn channels(&self) -> AudioChannels {
        self.channels.clone()
    }
    pub fn telemetry(&self) -> AudioTelemetry {
        self.controls.telemetry()
    }

    /// None is virtual-host mode, not a request to open default hardware.
    pub fn active_device_selection(&self) -> Option<AudioDeviceSelection> {
        self.runtime
            .as_ref()
            .and_then(|runtime| runtime.lock().unwrap().active_device_selection())
    }

    /// Replace native I/O without restarting voice or its processing queues.
    /// Virtual hosts deliberately ignore selections and remain hardware-free.
    /// Native stream setup can block; call off a UI/device callback thread.
    pub fn rebind_audio_devices(
        &self,
        selection: AudioDeviceSelection,
    ) -> Result<(), VoiceSessionError> {
        let mut runtime = self
            .runtime
            .as_ref()
            .ok_or(VoiceSessionError::Stopped)?
            .lock()
            .unwrap();
        if runtime.active_device_selection().is_some() {
            runtime.rebind_devices(Some(selection))?;
        }
        Ok(())
    }

    pub fn connected_peers(&self) -> Vec<String> {
        self.connections
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, peer)| !peer.finished.load(Ordering::Acquire))
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub async fn connect_peer(
        &self,
        peer_id: &str,
        remote: SocketAddr,
    ) -> Result<(), VoiceSessionError> {
        self.peer_connector()?.connect_peer(peer_id, remote).await
    }

    pub(crate) fn peer_connector(&self) -> Result<VoicePeerConnector, VoiceSessionError> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(VoiceSessionError::Stopped);
        }
        Ok(VoicePeerConnector {
            endpoint: self
                .endpoint
                .as_ref()
                .ok_or(VoiceSessionError::Stopped)?
                .clone(),
            local_peer_id: self.local_peer_id.clone(),
            trusted: self.trusted.clone(),
            connections: self.connections.clone(),
            media: self
                .media
                .as_ref()
                .ok_or(VoiceSessionError::Stopped)?
                .clone(),
            stopped: self.stopped.clone(),
        })
    }

    pub fn disconnect_peer(&self, peer_id: &str) {
        self.connections.lock().unwrap().remove(peer_id);
        self.channels.remove_peer(peer_id);
        self.remote_video.lock().unwrap().remove_peer(peer_id);
    }

    fn close(&mut self) {
        self.stopped.store(true, Ordering::Release);
        for task in &self.tasks {
            task.abort();
        }
        self.connections.lock().unwrap().clear();
        self.media.take();
        *self.remote_video.lock().unwrap() = RemoteVideoRegistry::new();
        if let Some(endpoint) = &self.endpoint {
            endpoint.close();
        }
        // The runtime stops device callbacks before its processing thread.
        self.runtime.take();
    }

    pub async fn stop(&mut self) {
        self.close();
        for task in self.tasks.drain(..) {
            let _ = task.await;
        }
        if let Some(endpoint) = self.endpoint.take() {
            let _ = tokio::time::timeout(Duration::from_secs(3), endpoint.wait_idle()).await;
            // Closing QUIC alone keeps its UDP/userspace socket bound. Release
            // the endpoint too, even if the stopped VoiceSession stays alive.
            drop(endpoint);
            tokio::task::yield_now().await;
        }
    }
}

impl Drop for VoiceSession {
    fn drop(&mut self) {
        self.close();
    }
}

fn register_peer(
    local_id: &str,
    peer_id: String,
    transport: QuicPeerSession,
    outbound: bool,
    connections: &Connections,
    media: &PeerMedia,
    stopped: &AtomicBool,
) {
    let mut peers = connections.lock().unwrap();
    // Serialize against Drop/close: an already-completed accept must not
    // register orphan workers after shutdown clears the connection map.
    if stopped.load(Ordering::Acquire) {
        transport.close();
        return;
    }
    let preferred_outbound = local_id < peer_id.as_str();
    if let Some(existing) = peers.get(&peer_id) {
        // Resolve simultaneous cross-dials identically at both endpoints.
        if !existing.finished.load(Ordering::Acquire)
            && (existing.outbound == preferred_outbound || outbound != preferred_outbound)
        {
            transport.close();
            return;
        }
    }
    peers.remove(&peer_id);
    media.channels.remove_peer(&peer_id);
    media.video.lock().unwrap().remove_peer(&peer_id);
    let transport = Arc::new(transport);
    let finished = Arc::new(AtomicBool::new(false));
    let receiver = {
        let transport = transport.clone();
        let finished = finished.clone();
        let media = media.clone();
        let id = peer_id.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    received = transport.recv_media() => match received {
                        Ok((header, payload)) => {
                            if let Some(frame) = parse_voice_packet(&header, &payload) {
                                media.channels.push_remote(&id, frame, Instant::now());
                            } else if header.packet_type == MediaPacketType::Video
                                && header.stream_id == VIDEO_MEDIA_STREAM_ID as u8
                            {
                                // recv_media already decoded/validated the versioned
                                // media header. VideoPacket uses exactly that framing.
                                let _ = media.video_tx.try_send(InboundVideo {
                                    peer_id: id.clone(),
                                    packet: VideoPacket { header, payload: payload.to_vec() },
                                    finished: finished.clone(),
                                });
                            }
                        }
                        Err(TransportError::Protocol(_)) => continue,
                        Err(_) => break,
                    },
                    control = transport.recv_control() => match control {
                        // Pin bindings, not a self-asserted Hello, are identity.
                        Ok(SignalingMessage::Hello { peer_id, protocol_version, .. }) if peer_id != id || protocol_version != 1 => break,
                        Ok(SignalingMessage::RequestKeyFrame { stream_id }) if stream_id == VIDEO_MEDIA_STREAM_ID as u8 => {
                            media.keyframe_requested.store(true, Ordering::Release);
                        },
                        Ok(_) => {},
                        Err(_) => break,
                    }
                }
            }
            transport.close();
            let mut video = media.video.lock().unwrap();
            if !finished.swap(true, Ordering::AcqRel) {
                media.channels.remove_peer(&id);
                video.remove_peer(&id);
            }
        })
    };
    peers.insert(
        peer_id,
        PeerConnection {
            transport,
            receiver,
            finished,
            outbound,
        },
    );
}

fn parse_voice_packet(header: &MediaPacketHeader, payload: &[u8]) -> Option<EncodedAudioFrame> {
    if header.packet_type != MediaPacketType::Voice
        || header.stream_id != VOICE_STREAM_ID
        || header.frag_index != 0
        || header.frag_count != 1
        || usize::from(header.payload_len) != payload.len()
    {
        return None;
    }
    let (&marker, data) = payload.split_first()?;
    let codec = CodecKind::try_from(marker).ok()?;
    if data.len() != codec.payload_len() {
        return None;
    }
    Some(EncodedAudioFrame {
        sequence: header.packet_seq,
        timestamp: header.timestamp,
        codec,
        payload: data.to_vec(),
    })
}

#[cfg(test)]
#[path = "voice_session_tests.rs"]
mod tests;
