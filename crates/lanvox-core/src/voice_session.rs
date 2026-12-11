//! Explicitly started, mutually pinned QUIC voice sessions. Overlay discovery is
//! routing information, NOT certificate authentication. Callers must supply the
//! peer-id -> fingerprint bindings over an authenticated room channel before
//! starting voice. Joining a room alone never silently trusts a discovered pin.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use lanvox_audio::{
    AudioChannels, AudioControls, AudioDeviceSelection, AudioError, AudioPipelineConfig,
    AudioReceiveSource, AudioRuntime, AudioTelemetry, CodecKind, EncodedAudioFrame,
};
use lanvox_net::{AsyncDatagramSocket, NetworkAdapter};
use lanvox_proto::{
    media::MEDIA_PROTO_VERSION, MediaFlags, MediaPacketHeader, MediaPacketType, SignalingMessage,
};
use lanvox_transport::{
    decode_nack_feedback, CertificateFingerprint, QuicIdentity, QuicMediaEndpoint, QuicPeerSession,
    TransportError, VIDEO_STREAM_ID,
};
use lanvox_video::{
    CapturedFrame, RemotePeerVideoStats, RemoteVideoRegistry, VideoPacket, VideoReceiveFence,
};
use thiserror::Error;
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::JoinHandle;

use crate::member_bridge::{AuthenticatedMemberUpdate, MemberSyncBridge};
use crate::network_feedback::Observation;

pub const VOICE_STREAM_ID: u8 = 1;
pub const VIDEO_MEDIA_STREAM_ID: u16 = 2;
const VIDEO_RECEIVE_QUEUE_CAPACITY: usize = 256;
const MEMBER_PACKET_LIMIT: usize = 1200;
const MEMBER_CONTROL_TIMEOUT: Duration = Duration::from_millis(500);

/// Owned only by the four indispensable session-wide workers. A peer dial or
/// peer receive/send task ending is normal and must not retire this lifetime.
/// Construct before spawn so even a future dropped before its first poll owns
/// the exact original retirement. Blocking tasks keep it until actual exit.
struct SessionWorkerLifetime(Arc<crate::game_audio::GameVoiceLifetime>);
impl Drop for SessionWorkerLifetime {
    fn drop(&mut self) {
        self.0.retire();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCodecKind {
    ImaAdpcm,
    Opus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum VoiceCodecNegotiation {
    Pending = 0,
    Legacy = 1,
    OpusV1 = 2,
}

impl VoiceCodecNegotiation {
    fn load(selection: &AtomicU8) -> Self {
        match selection.load(Ordering::Acquire) {
            2 => Self::OpusV1,
            1 => Self::Legacy,
            _ => Self::Pending,
        }
    }
    fn codec(self) -> VoiceCodecKind {
        if self == Self::OpusV1 {
            VoiceCodecKind::Opus
        } else {
            VoiceCodecKind::ImaAdpcm
        }
    }
}

/// The actual local sending choice for one current authenticated connection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VoiceCodecStatus {
    pub peer_id: String,
    pub codec: VoiceCodecKind,
    pub negotiation: VoiceCodecNegotiation,
}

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
    member_sender: JoinHandle<()>,
    finished: Arc<AtomicBool>,
    source: AudioReceiveSource,
    codec: Arc<AtomicU8>,
    game_audio: Arc<AtomicBool>,
    outbound: bool,
}

impl Drop for PeerConnection {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
        self.receiver.abort();
        self.member_sender.abort();
        self.transport.close();
    }
}

type Connections = Arc<Mutex<BTreeMap<String, PeerConnection>>>;

/// Cloned connection handles permit reading Quinn/queue counters without holding
/// the connection-set mutex. The commit path checks both identities again.
pub(crate) struct MediaObservations {
    peers: Vec<ObservedConnection>,
}

struct ObservedConnection {
    id: String,
    transport: Arc<QuicPeerSession>,
    finished: Arc<AtomicBool>,
    observation: Option<lanvox_transport::MediaSendObservation>,
}

#[derive(Clone)]
pub(crate) struct MediaFeedbackFence {
    connections: Connections,
    stopped: Arc<AtomicBool>,
    peers: Vec<(String, Arc<QuicPeerSession>, Arc<AtomicBool>)>,
}

impl std::fmt::Debug for MediaFeedbackFence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MediaFeedbackFence(..)")
    }
}

impl MediaFeedbackFence {
    pub(crate) fn is_current(&self) -> bool {
        let current = self.connections.lock().unwrap();
        !self.stopped.load(Ordering::Acquire)
            && current
                .values()
                .filter(|peer| !peer.finished.load(Ordering::Acquire))
                .count()
                == self.peers.len()
            && self.peers.iter().all(|(id, transport, finished)| {
                current.get(id).is_some_and(|peer| {
                    !peer.finished.load(Ordering::Acquire)
                        && Arc::ptr_eq(&peer.finished, finished)
                        && Arc::ptr_eq(&peer.transport, transport)
                })
            })
    }
}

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
        if self.media.retired.lock().unwrap().contains(peer_id) {
            return Err(VoiceSessionError::Trust("peer pin has been retired"));
        }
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
        if self.media.retired.lock().unwrap().contains(peer_id) {
            peer.close();
            return Err(VoiceSessionError::Trust("peer pin has been retired"));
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
    stream_fence: VideoReceiveFence,
    // Queued packets from an old connection cannot resurrect a removed preview.
    finished: Arc<AtomicBool>,
}

#[derive(Clone)]
struct PeerMedia {
    channels: AudioChannels,
    opus_fec_enabled: bool,
    video: Arc<Mutex<RemoteVideoRegistry>>,
    video_tx: mpsc::Sender<InboundVideo>,
    keyframe_requested: Arc<AtomicBool>,
    member_sync: Option<MemberSyncBridge>,
    retired: Arc<Mutex<BTreeSet<String>>>,
}

pub struct VoiceSession {
    pub(crate) game_lifetime: Arc<crate::game_audio::GameVoiceLifetime>,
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
    decoder_shutdown: Arc<Notify>,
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
        Self::start_with_controls_and_member_sync(
            adapter,
            local_peer_id,
            identity,
            trusted_peers,
            config,
            controls,
            None,
        )
        .await
    }

    pub(crate) async fn start_with_controls_and_member_sync(
        adapter: Arc<dyn NetworkAdapter>,
        local_peer_id: String,
        identity: &QuicIdentity,
        trusted_peers: Vec<TrustedVoicePeer>,
        config: VoiceSessionConfig,
        controls: AudioControls,
        member_sync: Option<MemberSyncBridge>,
    ) -> Result<Self, VoiceSessionError> {
        if controls.operation_revoked() {
            return Err(VoiceSessionError::Stopped);
        }
        let socket = adapter.bind_datagram_socket(config.local_port).await?;
        if controls.operation_revoked() {
            return Err(VoiceSessionError::Stopped);
        }
        Self::from_socket_with_controls_and_member_sync(
            socket,
            local_peer_id,
            identity,
            trusted_peers,
            config,
            controls,
            member_sync,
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
        Self::from_socket_with_controls_and_member_sync(
            socket,
            local_peer_id,
            identity,
            trusted_peers,
            config,
            controls,
            None,
        )
    }

    fn from_socket_with_controls_and_member_sync(
        socket: Arc<dyn AsyncDatagramSocket>,
        local_peer_id: String,
        identity: &QuicIdentity,
        trusted_peers: Vec<TrustedVoicePeer>,
        config: VoiceSessionConfig,
        controls: AudioControls,
        member_sync: Option<MemberSyncBridge>,
    ) -> Result<Self, VoiceSessionError> {
        if controls.operation_revoked() {
            return Err(VoiceSessionError::Stopped);
        }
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
        let configured_opus_fec = config.audio.enable_opus_fec;
        let controls = controls.for_voice_instance();
        let game_lifetime = crate::game_audio::GameVoiceLifetime::new(
            controls
                .transmit_lifetime()
                .ok_or(VoiceSessionError::Stopped)?,
        );
        let weak_game_lifetime = Arc::downgrade(&game_lifetime);
        if !controls.install_voice_retirement_observer(Arc::new(move || {
            if let Some(lifetime) = weak_game_lifetime.upgrade() {
                lifetime.retire();
            }
        })) {
            return Err(VoiceSessionError::Stopped);
        }
        let mut runtime = AudioRuntime::start(&config.audio, controls.clone())?;
        if let Some(selection) = config.devices {
            runtime.rebind_devices(Some(selection))?;
        }
        let channels = runtime.channels();
        let local_opus_fec = configured_opus_fec && channels.opus_available();
        let trusted = Arc::new(trusted);
        let connections: Connections = Arc::new(Mutex::new(BTreeMap::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let decoder_shutdown = Arc::new(Notify::new());
        let remote_video = member_sync.as_ref().map_or_else(
            || Arc::new(Mutex::new(RemoteVideoRegistry::new())),
            |bridge| bridge.remote_video.clone(),
        );
        let (video_tx, mut video_rx) = mpsc::channel::<InboundVideo>(VIDEO_RECEIVE_QUEUE_CAPACITY);
        let media = PeerMedia {
            channels: channels.clone(),
            opus_fec_enabled: local_opus_fec,
            video: remote_video.clone(),
            video_tx,
            keyframe_requested: Arc::new(AtomicBool::new(false)),
            member_sync,
            retired: Arc::new(Mutex::new(BTreeSet::new())),
        };
        let video_decoder = {
            let lifetime = SessionWorkerLifetime(game_lifetime.clone());
            let registry = remote_video.clone();
            let stopped = stopped.clone();
            let shutdown = decoder_shutdown.clone();
            let runtime = tokio::runtime::Handle::current();
            // Reassembly/decoding is CPU work, never done in the voice receive
            // loop or on an audio callback. One bounded worker per session.
            tokio::task::spawn_blocking(move || {
                let _lifetime = lifetime;
                loop {
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    // A held dial connector owns another video_tx. Shutdown
                    // must wake independently of all channel senders dropping;
                    // abort cannot cancel an already running blocking worker.
                    let incoming = runtime.block_on(async {
                        tokio::select! {
                            biased;
                            _ = shutdown.notified() => None,
                            incoming = video_rx.recv() => incoming,
                        }
                    });
                    let Some(incoming) = incoming else { break };
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let mut registry = registry.lock().unwrap();
                    if !stopped.load(Ordering::Acquire)
                        && !incoming.finished.load(Ordering::Acquire)
                    {
                        if let Err(error) = registry.receive_packet_fenced(
                            &incoming.peer_id,
                            incoming.packet,
                            &incoming.stream_fence,
                        ) {
                            tracing::debug!(%error, peer_id = %incoming.peer_id, "remote video packet rejected");
                        }
                    }
                }
            })
        };
        let acceptor = {
            let lifetime = SessionWorkerLifetime(game_lifetime.clone());
            let endpoint = endpoint.clone();
            let trusted = trusted.clone();
            let connections = connections.clone();
            let media = media.clone();
            let local = local_peer_id.clone();
            let stopped = stopped.clone();
            tokio::spawn(async move {
                let _lifetime = lifetime;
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
            let lifetime = SessionWorkerLifetime(game_lifetime.clone());
            let channels = channels.clone();
            let connections = connections.clone();
            tokio::spawn(async move {
                let _lifetime = lifetime;
                let mut tick = tokio::time::interval(Duration::from_millis(5));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    while let Some(authorized) = channels.try_encoded_authorized() {
                        let frame = &authorized.variants;
                        let peers: Vec<_> = connections
                            .lock()
                            .unwrap()
                            .values()
                            .map(|peer| {
                                (
                                    peer.transport.clone(),
                                    peer.finished.clone(),
                                    VoiceCodecNegotiation::load(&peer.codec),
                                )
                            })
                            .collect();
                        // One DSP tick, at most two immutable wire payloads; no
                        // encoding, allocation or transport admission under the map lock.
                        let legacy = voice_wire_frame(&frame.legacy);
                        let opus = frame.opus.as_ref().map(voice_wire_frame);
                        for (transport, finished, selection) in peers {
                            let selected = if selection == VoiceCodecNegotiation::OpusV1 {
                                opus.as_ref()
                            } else {
                                Some(&legacy)
                            };
                            let Some((header, payload)) = selected else {
                                continue;
                            };
                            // An absent Opus frame is loss, never a per-frame
                            // codec fallback. Permanent operation revocation is
                            // checked immediately before each queue admission.
                            if finished.load(Ordering::Acquire)
                                || !channels.controls().media_permitted()
                                || !channels.permits_encoded(&authorized)
                            {
                                continue;
                            }
                            // Voice packet type enters the transport's existing
                            // QosPriority::Voice strict-priority queue, never a stream.
                            if let Err(error) = transport.enqueue_media(*header, payload.clone()) {
                                tracing::debug!(%error, "voice packet dropped at transport boundary");
                            }
                        }
                    }
                }
            })
        };
        let recovery = {
            let lifetime = SessionWorkerLifetime(game_lifetime.clone());
            let registry = remote_video.clone();
            let connections = connections.clone();
            tokio::spawn(async move {
                let _lifetime = lifetime;
                // NACKs have a 150 ms sender history; poll well inside that
                // window so feedback is not discarded as already expired.
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                loop {
                    tick.tick().await;
                    // NACKs are emitted from the same bounded recovery tracker
                    // that observes media. They use the existing control-feedback
                    // QoS class and never wait on or evict voice packets.
                    let peers: Vec<_> = connections
                        .lock()
                        .unwrap()
                        .values()
                        .map(|peer| (peer.transport.clone(), peer.finished.clone()))
                        .collect();
                    for (peer, finished) in peers {
                        if finished.load(Ordering::Acquire) {
                            continue;
                        }
                        let nacks = peer.nacks_due_preview();
                        if !nacks.is_empty() {
                            match peer.enqueue_nack_feedback(&nacks) {
                                Ok(()) => {
                                    peer.commit_nacks(&nacks);
                                }
                                Err(error) => {
                                    tracing::debug!(
                                        %error,
                                        "video NACK feedback dropped at transport boundary"
                                    );
                                }
                            }
                        }
                    }
                    // Never acquire connections while holding the registry:
                    // registration/cleanup take connections -> registry.
                    let pending = registry.lock().unwrap().take_keyframe_requests_fenced();
                    let requests: Vec<_> = {
                        let peers = connections.lock().unwrap();
                        pending
                            .into_iter()
                            .filter_map(|(id, fence)| {
                                peers
                                    .get(&id)
                                    .map(|p| (id, fence, p.transport.clone(), p.finished.clone()))
                            })
                            .collect()
                    };
                    for (id, fence, peer, finished) in requests {
                        if finished.load(Ordering::Acquire)
                            || !registry
                                .lock()
                                .unwrap()
                                .is_receive_fence_current(&id, &fence)
                        {
                            continue;
                        }
                        // Locks are released before transport admission. A PLI
                        // already queued on the reliable stream is not revocable.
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
            game_lifetime,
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
            decoder_shutdown,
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
        self.send_video_packets_inner(packets, None)
    }

    pub(crate) fn send_video_packets_fenced(
        &self,
        packets: &[VideoPacket],
        fence: &lanvox_transport::MediaSendFence,
    ) -> usize {
        self.send_video_packets_inner(packets, Some(fence))
    }

    pub(crate) fn send_game_audio_fenced(
        &self,
        header: MediaPacketHeader,
        body: Vec<u8>,
        fence: &lanvox_transport::MediaSendFence,
    ) -> usize {
        if self.stopped.load(Ordering::Acquire)
            || !self.game_lifetime.is_current()
            || !fence.is_current()
        {
            return 0;
        }
        let Ok(peers) = self.connections.try_lock() else {
            return 0;
        };
        peers
            .values()
            .filter(|peer| {
                !peer.finished.load(Ordering::Acquire)
                    && peer.game_audio.load(Ordering::Acquire)
                    && peer
                        .transport
                        .enqueue_media_batch_fenced(
                            vec![(header, Bytes::copy_from_slice(&body))],
                            fence.clone(),
                        )
                        .is_ok()
            })
            .count()
    }

    fn send_video_packets_inner(
        &self,
        packets: &[VideoPacket],
        fence: Option<&lanvox_transport::MediaSendFence>,
    ) -> usize {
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
            .filter(|peer| match fence {
                Some(fence) => peer
                    .enqueue_media_batch_fenced(batch.clone(), fence.clone())
                    .is_ok(),
                None => peer.enqueue_media_batch(batch.clone()).is_ok(),
            })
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

    /// Whether this runtime initialized the optional native Opus encoder and decoder.
    pub fn opus_available(&self) -> bool {
        self.channels.opus_available()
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
        self.game_lifetime.retire();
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

    pub(crate) fn media_observations(&self) -> MediaObservations {
        let mut peers: Vec<_> = self
            .connections
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, peer)| !peer.finished.load(Ordering::Acquire))
            .take(64)
            .map(|(id, peer)| ObservedConnection {
                id: id.clone(),
                transport: peer.transport.clone(),
                finished: peer.finished.clone(),
                observation: None,
            })
            .collect();
        // Never acquire a transport queue/Quinn lock under `connections`.
        for peer in &mut peers {
            peer.observation = peer.transport.media_send_observation();
        }
        MediaObservations { peers }
    }

    /// Callback is bounded numeric work only. In particular it must not acquire
    /// retired/registry/transport locks or await. Engine ordering is
    /// room-session -> state(read) -> connections; registration takes retired ->
    /// connections, and this path never takes retired.
    pub(crate) fn with_current_media_observations<R>(
        &self,
        batch: MediaObservations,
        commit: impl FnOnce(Option<Vec<Observation<lanvox_transport::MediaConnectionToken>>>, bool) -> R,
    ) -> (R, MediaFeedbackFence) {
        let current = self.connections.lock().unwrap();
        let fence = MediaFeedbackFence {
            connections: self.connections.clone(),
            stopped: self.stopped.clone(),
            peers: current
                .iter()
                .filter(|(_, peer)| !peer.finished.load(Ordering::Acquire))
                .take(64)
                .map(|(id, peer)| (id.clone(), peer.transport.clone(), peer.finished.clone()))
                .collect(),
        };
        let live_count = current
            .values()
            .filter(|peer| !peer.finished.load(Ordering::Acquire))
            .count();
        let valid = !self.stopped.load(Ordering::Acquire)
            && live_count <= 64
            && live_count == batch.peers.len()
            && batch.peers.iter().all(|observed| {
                current.get(&observed.id).is_some_and(|peer| {
                    !peer.finished.load(Ordering::Acquire)
                        && Arc::ptr_eq(&peer.finished, &observed.finished)
                        && Arc::ptr_eq(&peer.transport, &observed.transport)
                })
            });
        if !valid {
            return (commit(None, true), fence);
        }
        let mut unknown = false;
        let observations = batch
            .peers
            .into_iter()
            .filter_map(|peer| match peer.observation {
                Some(raw) => Some(Observation::from_transport(peer.id, raw)),
                None => {
                    unknown = true;
                    None
                }
            })
            .collect();
        (commit(Some(observations), unknown), fence)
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
        if let Some(peer) = self.connections.lock().unwrap().remove(peer_id) {
            peer.finished.store(true, Ordering::Release);
            self.channels.remove_peer_from(peer_id, &peer.source);
        }
        self.remote_video.lock().unwrap().remove_peer(peer_id);
    }

    pub fn voice_codec_status(&self) -> Vec<VoiceCodecStatus> {
        self.connections
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(peer_id, peer)| {
                if peer.finished.load(Ordering::Acquire) {
                    return None;
                }
                let negotiation = VoiceCodecNegotiation::load(&peer.codec);
                Some(VoiceCodecStatus {
                    peer_id: peer_id.clone(),
                    codec: negotiation.codec(),
                    negotiation,
                })
            })
            .collect()
    }

    /// Close the old immutable TLS allowlist's pin window until a new session
    /// endpoint is created. Serialize with registration, including in-flight dials.
    pub(crate) fn retire_member_connection(&self, peer_id: &str) {
        if !self.trusted.contains_key(peer_id) {
            return;
        }
        if let Some(media) = &self.media {
            let mut retired = media.retired.lock().unwrap();
            retired.insert(peer_id.to_owned()); // bounded by the <=64 trusted IDs
            self.disconnect_peer(peer_id);
        }
    }

    fn close(&mut self) {
        self.game_lifetime.retire();
        self.controls.retire_transmit();
        // An already stopped old object may outlive its replacement, sharing
        // the room registry. Drop must not clear the new object's decoder.
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        // notify_one retains a permit even if the worker has not begun waiting.
        self.decoder_shutdown.notify_one();
        for task in &self.tasks {
            task.abort();
        }
        // Retire each source before dropping its worker. `AudioChannels::remove_peer`
        // is intentionally only the unscoped legacy path; managed connections
        // must fence queued frames with their exact source identity.
        let peers: Vec<_> = {
            let mut connections = self.connections.lock().unwrap();
            std::mem::take(&mut *connections).into_iter().collect()
        };
        for (peer_id, peer) in peers {
            peer.finished.store(true, Ordering::Release);
            self.channels.remove_peer_from(&peer_id, &peer.source);
        }
        self.media.take();
        self.remote_video.lock().unwrap().clear_decoders();
        if let Some(endpoint) = &self.endpoint {
            endpoint.close_io();
        }
        // The runtime stops device callbacks before its processing thread.
        self.runtime.take();
    }

    pub async fn stop(&mut self) {
        self.close();
        // Keep join handles until each wait completes so canceling stop does
        // not detach the remaining worker joins from a later stop call.
        while let Some(task) = self.tasks.last_mut() {
            let _ = task.await;
            self.tasks.pop();
        }
        if let Some(endpoint) = &self.endpoint {
            // wait_idle only covers Quinn connections, not driver/socket drop.
            // Retain the endpoint across cancellation so repeat stop can still
            // await the actual pump/backend release acknowledgment.
            endpoint.shutdown_io().await;
        }
        self.endpoint.take();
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
    let retired = media.retired.lock().unwrap();
    let mut peers = connections.lock().unwrap();
    // Serialize against Drop/close: an already-completed accept must not
    // register orphan workers after shutdown clears the connection map.
    if stopped.load(Ordering::Acquire) || retired.contains(&peer_id) {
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
    if let Some(previous) = peers.remove(&peer_id) {
        previous.finished.store(true, Ordering::Release);
        media.channels.remove_peer_from(&peer_id, &previous.source);
    }
    media.video.lock().unwrap().remove_peer(&peer_id);
    let transport = Arc::new(transport);
    let finished = Arc::new(AtomicBool::new(false));
    let source = AudioReceiveSource::new(finished.clone());
    let codec = Arc::new(AtomicU8::new(VoiceCodecNegotiation::Pending as u8));
    let game_audio = Arc::new(AtomicBool::new(false));
    let local_game_audio = media.member_sync.is_some() && media.channels.game_audio_available();
    let local_opus = media.channels.opus_available();
    let local_opus_fec = local_opus && media.opus_fec_enabled;
    let (capability_tx, capability_rx) = watch::channel(false);
    let member_sender = spawn_member_sender(
        transport.clone(),
        local_id.to_owned(),
        media.member_sync.clone(),
        capability_rx,
        local_opus,
        local_opus_fec,
        local_game_audio,
    );
    let sender_abort = member_sender.abort_handle();
    let receiver = {
        let transport = transport.clone();
        let finished = finished.clone();
        let source = source.clone();
        let codec = codec.clone();
        let game_audio = game_audio.clone();
        let remote_opus_fec = Arc::new(AtomicBool::new(false));
        let receiver_opus_fec = remote_opus_fec.clone();
        let media = media.clone();
        let id = peer_id.clone();
        let connections = Arc::downgrade(connections);
        tokio::spawn(async move {
            let mut advertised_capability = None;
            loop {
                tokio::select! {
                    received = transport.recv_media() => match received {
                        Ok((header, payload)) => {
                            if finished.load(Ordering::Acquire) { break; }
                            if let Some(frame) = parse_voice_packet(&header, &payload) {
                                if frame.codec != CodecKind::Opus || VoiceCodecNegotiation::load(&codec) == VoiceCodecNegotiation::OpusV1 {
                                    if frame.codec == CodecKind::Opus && receiver_opus_fec.load(Ordering::Acquire) {
                                        media.channels.push_remote_fec_from(&id, frame, Instant::now(), &source);
                                    } else {
                                        media.channels.push_remote_from(&id, frame, Instant::now(), &source);
                                    }
                                }
                            } else if header.packet_type == MediaPacketType::GameAudio
                                && game_audio.load(Ordering::Acquire)
                            {
                                if let (Some(bridge), Ok(packet)) = (&media.member_sync, lanvox_proto::GameAudioPayloadRef::parse(&header, &payload)) {
                                    let source = bridge.remote_game_audio.lock().unwrap_or_else(|e| e.into_inner())
                                        .admit(&id, &packet, &finished);
                                    if let Some(source) = source {
                                        media.channels.push_game_remote_from(&id, lanvox_audio::EncodedGameAudioFrame {
                                            sequence: header.packet_seq, frame_id: header.frame_id,
                                            timestamp: header.timestamp, payload: packet.opus.to_vec(),
                                        }, Instant::now(), &source);
                                    }
                                }
                            } else if header.packet_type == MediaPacketType::Video
                                && header.stream_id == VIDEO_MEDIA_STREAM_ID as u8
                            {
                                // recv_media already decoded/validated the versioned
                                // media header. VideoPacket uses exactly that framing.
                                let packet = VideoPacket { header, payload: payload.to_vec() };
                                let stream_fence = media.video.lock().unwrap()
                                    .capture_receive_fence(&id, &packet);
                                if let Some(stream_fence) = stream_fence {
                                    let _ = media.video_tx.try_send(InboundVideo {
                                        peer_id: id.clone(), packet, stream_fence,
                                        finished: finished.clone(),
                                    });
                                }
                            } else if header.packet_type == MediaPacketType::Feedback
                                && header.stream_id == VIDEO_STREAM_ID
                            {
                                // Feedback is advisory and connection-scoped. A
                                // malformed/foreign batch is ignored so an old
                                // peer or a corrupt datagram cannot steer media
                                // outside the authenticated video stream.
                                if let Ok(nacks) = decode_nack_feedback(&payload) {
                                    if let Err(error) = transport.retransmit_nacks(&nacks) {
                                        tracing::debug!(
                                            %error,
                                            "video NACK repair dropped at transport boundary"
                                        );
                                    }
                                }
                            }
                        }
                        Err(TransportError::Protocol(_)) => continue,
                        Err(_) => break,
                    },
                    control = transport.recv_control() => match control {
                        // Pin bindings, not a self-asserted Hello, are identity.
                        Ok(SignalingMessage::Hello { peer_id, protocol_version, member_state_v2, opus_voice_v1, opus_voice_fec_v1, game_audio_stereo_v1, .. }) => {
                            if peer_id != id || protocol_version != 1
                                || (opus_voice_fec_v1 && !opus_voice_v1)
                                || (game_audio_stereo_v1 && !member_state_v2)
                                || advertised_capability.is_some_and(|previous| previous != (member_state_v2, opus_voice_v1, opus_voice_fec_v1, game_audio_stereo_v1))
                            { break; }
                            advertised_capability = Some((member_state_v2, opus_voice_v1, opus_voice_fec_v1, game_audio_stereo_v1));
                            if let Some(bridge) = &media.member_sync {
                                if !game_audio.load(Ordering::Acquire) {
                                    bridge.remote_game_audio.lock().unwrap_or_else(|e| e.into_inner()).negotiate(
                                        &id, &finished, local_game_audio && game_audio_stereo_v1,
                                    );
                                }
                            }
                            game_audio.store(local_game_audio && game_audio_stereo_v1, Ordering::Release);
                            let selected = if local_opus && opus_voice_v1 { VoiceCodecNegotiation::OpusV1 } else { VoiceCodecNegotiation::Legacy };
                            codec.store(selected as u8, Ordering::Release);
                            receiver_opus_fec.store(
                                local_opus && opus_voice_v1 && opus_voice_fec_v1,
                                Ordering::Release,
                            );
                            capability_tx.send_replace(member_state_v2);
                        },
                        Ok(SignalingMessage::MemberStateUpdateV2(packet)) => {
                            if !advertised_capability.is_some_and(|(member, _, _, _)| member) || packet.len() > MEMBER_PACKET_LIMIT { continue; }
                            if let (Some(bridge), Some(fingerprint)) = (&media.member_sync, transport.peer_fingerprint()) {
                                if !finished.load(Ordering::Acquire) {
                                    let _ = bridge.incoming.try_send(AuthenticatedMemberUpdate {
                                        generation: bridge.generation, peer_id: id.clone(), fingerprint,
                                        packet, finished: finished.clone(),
                                    });
                                }
                            }
                        },
                        Ok(SignalingMessage::RequestKeyFrame { stream_id }) if stream_id == VIDEO_MEDIA_STREAM_ID as u8 => {
                            media.keyframe_requested.store(true, Ordering::Release);
                        },
                        Ok(_) => {},
                        Err(_) => break,
                    }
                }
            }
            // Invalidate queued member/video events before waiting for decoder
            // locks. Serialize cleanup with registration so an exiting old
            // worker cannot remove a replacement connection's media state.
            let was_active = !finished.swap(true, Ordering::AcqRel);
            media.channels.remove_peer_from(&id, &source);
            sender_abort.abort();
            transport.close();
            if was_active {
                if let Some(connections) = connections.upgrade() {
                    let peers = connections.lock().unwrap();
                    if peers
                        .get(&id)
                        .is_some_and(|peer| Arc::ptr_eq(&peer.finished, &finished))
                    {
                        media.video.lock().unwrap().remove_peer(&id);
                    }
                }
            }
        })
    };
    peers.insert(
        peer_id,
        PeerConnection {
            transport,
            receiver,
            member_sender,
            finished,
            source,
            codec,
            game_audio,
            outbound,
        },
    );
}

/// One coalescing state worker per connection. Timeout bounds admission to the
/// transport queue, not delivery on the network. Legacy peers only see Hello.
fn spawn_member_sender(
    transport: Arc<QuicPeerSession>,
    local_id: String,
    bridge: Option<MemberSyncBridge>,
    mut capability: watch::Receiver<bool>,
    opus_voice_v1: bool,
    opus_voice_fec_v1: bool,
    game_audio_stereo_v1: bool,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let hello = SignalingMessage::Hello {
            peer_id: local_id,
            display_name: String::new(),
            protocol_version: 1,
            member_state_v2: bridge.is_some(),
            opus_voice_v1,
            opus_voice_fec_v1: opus_voice_v1 && opus_voice_fec_v1,
            game_audio_stereo_v1: bridge.is_some() && game_audio_stereo_v1,
        };
        if !matches!(
            tokio::time::timeout(MEMBER_CONTROL_TIMEOUT, transport.send_control(hello)).await,
            Ok(Ok(()))
        ) {
            transport.close();
            return;
        }
        let Some(mut bridge) = bridge else {
            return;
        };
        while !*capability.borrow_and_update() {
            if capability.changed().await.is_err() {
                return;
            }
        }
        loop {
            let packet = bridge.latest.borrow_and_update().clone();
            if let Some(packet) = packet.filter(|packet| packet.len() <= MEMBER_PACKET_LIMIT) {
                if !matches!(
                    tokio::time::timeout(
                        MEMBER_CONTROL_TIMEOUT,
                        transport.send_control(SignalingMessage::MemberStateUpdateV2(packet))
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    transport.close();
                    return;
                }
            }
            if bridge.latest.changed().await.is_err() {
                return;
            }
        }
    })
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
    // PCM16 remains local-only and cannot fit the voice datagram profile.
    if codec == CodecKind::Pcm16 || codec.validate_payload(data).is_err() {
        return None;
    }
    Some(EncodedAudioFrame {
        sequence: header.packet_seq,
        timestamp: header.timestamp,
        codec,
        payload: data.to_vec(),
    })
}

fn voice_wire_frame(frame: &EncodedAudioFrame) -> (MediaPacketHeader, Bytes) {
    let mut payload = Vec::with_capacity(frame.payload.len() + 1);
    payload.push(frame.codec as u8);
    payload.extend_from_slice(&frame.payload);
    (
        MediaPacketHeader {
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
        },
        Bytes::from(payload),
    )
}

#[cfg(test)]
#[path = "voice_session_tests.rs"]
mod tests;
