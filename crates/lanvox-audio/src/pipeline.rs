//! Hardware-free runtime shared by CPAL, QUIC and the deterministic harness.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_queue::ArrayQueue;
use serde::{Deserialize, Serialize};

#[cfg(feature = "aec-speex")]
use crate::aec_backend::{
    AecAdapter, AecEpoch, BypassReason, FloatRender, ProcessOutcome, RenderChannels,
};
use crate::dsp::{CaptureDsp, MicrophoneLevel};
use crate::game_audio::{
    EncodedGameAudioFrame, GameAudioOpusCodec, GameAudioReceiveSource, RemoteGameFrame,
    StereoAudioFrame,
};
use crate::game_jitter::GameReceiver;
use crate::jitter::{JitterBuffer, JitterOutput, JitterStats};
use crate::mixer::AudioMixer;
use crate::render::RenderBlock;
#[cfg(feature = "aec-speex")]
use crate::render_reference::Render20ms;
use crate::render_reference::{
    NativeCaptureContext, ReferenceBinding, ReferenceBindingId, ReferenceConsumer,
    ReferenceInstallSlot,
};
use crate::{
    AudioDeviceSelection, AudioError, AudioFrame, AudioPipelineConfig, AudioTransmitGate,
    AudioTransmitStamp, CodecKind, DeviceAudioStream, EncodedAudioFrame, EncodedAudioVariants,
    NoiseSuppressionMode, VoiceCodec, FRAME_DURATION_MS, FRAME_SAMPLES, SAMPLE_RATE_HZ,
};

const QUEUE_FRAMES: usize = 6;
const MAX_PEERS: usize = 64;

/// One operation's permission, independent of mutable user preferences.
/// Revocation is permanent, including when it races with an initial commit.
#[derive(Clone)]
pub struct AudioOperationGate(Arc<AtomicU8>);

impl Default for AudioOperationGate {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioOperationGate {
    pub fn new() -> Self {
        Self(Arc::new(AtomicU8::new(0)))
    }

    pub fn enable(&self) -> bool {
        self.0
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            || self.is_enabled()
    }

    pub fn revoke(&self) -> bool {
        self.0.swap(2, Ordering::AcqRel) != 2
    }

    pub fn is_enabled(&self) -> bool {
        self.0.load(Ordering::Acquire) == 1
    }

    pub fn is_revoked(&self) -> bool {
        self.0.load(Ordering::Acquire) == 2
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ControlState {
    muted: bool,
    deafened: bool,
    gain_percent: u16,
    suppression: NoiseSuppressionMode,
    agc_enabled: bool,
    dtx_enabled: bool,
    volumes: BTreeMap<String, u16>,
    game_peer: Option<String>,
    game_volumes: BTreeMap<String, u16>,
    game_muted: BTreeMap<String, bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerAudioTelemetry {
    pub jitter: JitterStats,
    pub loss_ratio: f32,
    pub volume_percent: u16,
    pub decode_errors: u64,
    /// Successful native Opus in-band FEC decodes, independent of PLC count.
    #[serde(default)]
    pub fec_recovered: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioTelemetry {
    pub microphone: MicrophoneLevel,
    pub peers: BTreeMap<String, PeerAudioTelemetry>,
    pub encoded_frames: u64,
    #[serde(default)]
    pub dtx_suppressed_frames: u64,
    #[serde(default)]
    pub agc_gain_db: f32,
    pub dropped_outgoing: u64,
    pub running: bool,
    pub last_device_error: Option<String>,
}

#[derive(Clone)]
pub struct AudioControls {
    state: Arc<RwLock<ControlState>>,
    telemetry: Arc<RwLock<AudioTelemetry>>,
    /// Also checked at the last consumer boundary; do not play queued audio
    /// after a user has deafened, or transmit queued frames after mute.
    muted: Arc<AtomicBool>,
    deafened: Arc<AtomicBool>,
    operation: Option<AudioOperationGate>,
    transmit: Option<AudioTransmitGate>,
    transmit_lifetime: Option<Arc<AtomicBool>>,
    voice_retirement: Option<crate::GameAudioSourceGate>,
    capture_revision: Arc<AtomicU64>,
    playback_revision: Arc<AtomicU64>,
}

impl AudioControls {
    pub fn new(config: &AudioPipelineConfig) -> Self {
        Self {
            state: Arc::new(RwLock::new(ControlState {
                muted: false,
                deafened: false,
                gain_percent: 100,
                suppression: config.noise_suppression,
                agc_enabled: config.agc_enabled,
                dtx_enabled: config.dtx_enabled,
                volumes: BTreeMap::new(),
                game_peer: None,
                game_volumes: BTreeMap::new(),
                game_muted: BTreeMap::new(),
            })),
            telemetry: Arc::new(RwLock::new(AudioTelemetry::default())),
            muted: Arc::new(AtomicBool::new(false)),
            deafened: Arc::new(AtomicBool::new(false)),
            operation: None,
            transmit: None,
            transmit_lifetime: None,
            voice_retirement: None,
            capture_revision: Arc::new(AtomicU64::new(1)),
            playback_revision: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Desired preferences are shared; permission belongs only to this fork.
    pub fn for_operation(&self, gate: AudioOperationGate) -> Self {
        Self {
            operation: Some(gate),
            ..self.clone()
        }
    }

    pub fn with_transmit_gate(&self, gate: AudioTransmitGate) -> Self {
        Self {
            transmit: Some(gate),
            ..self.clone()
        }
    }

    /// One actual native/virtual voice instance. A replacement must receive a
    /// fresh identity even when its room and operation remain unchanged.
    pub fn for_voice_instance(&self) -> Self {
        Self {
            transmit_lifetime: Some(Arc::new(AtomicBool::new(true))),
            voice_retirement: Some(crate::GameAudioSourceGate::new()),
            ..self.clone()
        }
    }

    pub fn transmit_lifetime(&self) -> Option<Arc<AtomicBool>> {
        self.transmit_lifetime.clone()
    }
    pub fn retire_transmit(&self) {
        if let Some(alive) = &self.transmit_lifetime {
            alive.store(false, Ordering::Release);
        }
        if let Some(retirement) = &self.voice_retirement {
            retirement.close();
        }
    }
    pub fn install_voice_retirement_observer(&self, observer: Arc<dyn Fn() + Send + Sync>) -> bool {
        self.voice_retirement
            .as_ref()
            .is_some_and(|gate| gate.install_observer(observer).is_ok())
    }

    pub(crate) fn capture_stamp(&self) -> Option<CaptureStamp> {
        if !self.media_permitted()
            || self.muted.load(Ordering::Acquire)
            || self.deafened.load(Ordering::Acquire)
            || self
                .transmit_lifetime
                .as_ref()
                .is_some_and(|alive| !alive.load(Ordering::Acquire))
        {
            return None;
        }
        let revision = self.capture_revision.load(Ordering::SeqCst);
        if revision == u64::MAX {
            return None;
        }
        let gate = match &self.transmit {
            Some(gate) => Some(gate.capture_stamp_at(Instant::now())?),
            None => None,
        };
        let stamp = CaptureStamp {
            gate,
            revision,
            lineage: self.capture_revision.clone(),
            lifetime: self.transmit_lifetime.clone(),
        };
        self.permits_capture(&stamp).then_some(stamp)
    }

    pub(crate) fn permits_capture(&self, stamp: &CaptureStamp) -> bool {
        self.media_permitted()
            && !self.muted.load(Ordering::Acquire)
            && !self.deafened.load(Ordering::Acquire)
            && self
                .transmit_lifetime
                .as_ref()
                .is_none_or(|alive| alive.load(Ordering::Acquire))
            && stamp.revision != u64::MAX
            && Arc::ptr_eq(&stamp.lineage, &self.capture_revision)
            && same_lifetime(&stamp.lifetime, &self.transmit_lifetime)
            && self.capture_revision.load(Ordering::SeqCst) == stamp.revision
            && match (&self.transmit, &stamp.gate) {
                (Some(gate), Some(stamp)) => gate.permits_at(stamp, Instant::now()),
                (None, None) => true,
                _ => false,
            }
    }

    pub fn media_permitted(&self) -> bool {
        self.operation
            .as_ref()
            .is_none_or(AudioOperationGate::is_enabled)
    }

    pub fn operation_revoked(&self) -> bool {
        self.operation
            .as_ref()
            .is_some_and(AudioOperationGate::is_revoked)
    }

    pub fn set_audio_state(&self, muted: bool, deafened: bool, suppression: NoiseSuppressionMode) {
        let mut state = self.state.write().unwrap();
        if state.deafened != deafened {
            self.invalidate_playback();
        }
        if state.muted != muted || state.deafened != deafened {
            // Saturation permanently closes capture instead of wrapping ABA.
            let _ = self.capture_revision.fetch_update(
                Ordering::SeqCst,
                Ordering::SeqCst,
                |revision| Some(revision.saturating_add(1)),
            );
        }
        state.muted = muted;
        state.deafened = deafened;
        state.suppression = suppression;
        self.muted.store(muted, Ordering::Release);
        self.deafened.store(deafened, Ordering::Release);
    }

    pub fn set_peer_volume(&self, peer_id: &str, volume_percent: u16) {
        self.state
            .write()
            .unwrap()
            .volumes
            .insert(peer_id.to_owned(), volume_percent.min(200));
    }
    pub(crate) fn playback_revision(&self) -> u64 {
        self.playback_revision.load(Ordering::Acquire)
    }
    fn invalidate_playback(&self) {
        let _ = self
            .playback_revision
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                Some(v.saturating_add(1))
            });
    }
    pub fn select_game_audio_peer(&self, peer: Option<String>) {
        let peer = peer.filter(|p| !p.is_empty() && p.len() <= 256);
        let mut state = self.state.write().unwrap();
        if state.game_peer != peer {
            state.game_peer = peer;
            self.invalidate_playback();
        }
    }
    pub fn set_game_audio_volume(&self, peer: &str, percent: u16) {
        if peer.is_empty() || peer.len() > 256 {
            return;
        }
        let mut state = self.state.write().unwrap();
        if state.game_volumes.contains_key(peer) || state.game_volumes.len() < MAX_PEERS {
            state.game_volumes.insert(peer.to_owned(), percent.min(200));
            self.invalidate_playback();
        }
    }
    pub fn set_game_audio_muted(&self, peer: &str, muted: bool) {
        if peer.is_empty() || peer.len() > 256 {
            return;
        }
        let mut state = self.state.write().unwrap();
        if state.game_muted.contains_key(peer) || state.game_muted.len() < MAX_PEERS {
            state.game_muted.insert(peer.to_owned(), muted);
            self.invalidate_playback();
        }
    }
    pub fn game_audio_receiver_preferences(&self) -> (Option<String>, Vec<(String, u16, bool)>) {
        let state = self.state.read().unwrap();
        let mut peers: std::collections::BTreeSet<_> = state
            .game_volumes
            .keys()
            .chain(state.game_muted.keys())
            .cloned()
            .collect();
        if let Some(peer) = &state.game_peer {
            peers.insert(peer.clone());
        }
        (
            state.game_peer.clone(),
            peers
                .into_iter()
                .map(|peer| {
                    let volume = state.game_volumes.get(&peer).copied().unwrap_or(100);
                    let muted = state.game_muted.get(&peer).copied().unwrap_or(false);
                    (peer, volume, muted)
                })
                .collect(),
        )
    }

    pub fn set_input_gain(&self, gain_percent: u16) {
        self.state.write().unwrap().gain_percent = gain_percent.min(200);
    }
    pub fn set_dsp_options(&self, agc_enabled: bool, dtx_enabled: bool) {
        let mut state = self.state.write().unwrap();
        state.agc_enabled = agc_enabled;
        state.dtx_enabled = dtx_enabled;
    }
    pub fn is_muted(&self) -> bool {
        self.capture_stamp().is_none()
    }
    pub fn is_deafened(&self) -> bool {
        !self.media_permitted() || self.deafened.load(Ordering::Acquire)
    }
    pub fn telemetry(&self) -> AudioTelemetry {
        self.telemetry.read().unwrap().clone()
    }
    pub fn record_device_error(&self, error: String) {
        self.retire_transmit();
        let mut telemetry = self.telemetry.write().unwrap();
        // A native callback may outlive its stream's owner. Recheck after
        // acquiring the shared telemetry lock so it cannot mark a new operation
        // failed after waiting behind that operation's error reset.
        if !self.operation_revoked() {
            telemetry.last_device_error = Some(error);
        }
    }
    pub fn clear_device_error(&self) {
        let mut telemetry = self.telemetry.write().unwrap();
        if !self.operation_revoked() {
            telemetry.last_device_error = None;
        }
    }
}

#[derive(Clone)]
pub struct AudioReceiveSource {
    finished: Arc<AtomicBool>,
}

impl AudioReceiveSource {
    /// The connection owner must never reset finished to false. Clones retain
    /// the same process-local identity; no remote-supplied value creates it.
    pub fn new(finished: Arc<AtomicBool>) -> Self {
        Self { finished }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.finished, &other.finished)
    }
}

fn same_source(a: &Option<AudioReceiveSource>, b: &Option<AudioReceiveSource>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same(b),
        _ => false,
    }
}

type PlaybackFrame = RenderBlock;

#[derive(Clone)]
struct RemoteFrame {
    peer_id: String,
    frame: EncodedAudioFrame,
    arrival: Instant,
    source: Option<AudioReceiveSource>,
    fec_eligible: bool,
}

enum Incoming {
    Frame(RemoteFrame),
    Remove(String, Option<AudioReceiveSource>),
}

#[derive(Clone)]
pub(crate) struct CaptureStamp {
    gate: Option<AudioTransmitStamp>,
    revision: u64,
    lineage: Arc<AtomicU64>,
    lifetime: Option<Arc<AtomicBool>>,
}
fn same_lifetime(a: &Option<Arc<AtomicBool>>, b: &Option<Arc<AtomicBool>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}
impl CaptureStamp {
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.revision == other.revision
            && Arc::ptr_eq(&self.lineage, &other.lineage)
            && same_lifetime(&self.lifetime, &other.lifetime)
            && match (&self.gate, &other.gate) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            }
    }
}
struct CapturedAudio {
    frame: AudioFrame,
    stamp: CaptureStamp,
    native: Option<NativeCaptureContext>,
}

/// A codec result retains its original capture permission through every queue.
pub struct AuthorizedEncodedAudio {
    pub variants: EncodedAudioVariants,
    stamp: CaptureStamp,
}

/// All queues are bounded. Device callbacks never acquire the control/telemetry
/// locks and never run codecs or neural inference. Each queue has one consumer.
#[derive(Clone)]
pub struct AudioChannels {
    capture: Arc<ArrayQueue<CapturedAudio>>,
    playback: Arc<ArrayQueue<PlaybackFrame>>,
    game_incoming: Arc<ArrayQueue<RemoteGameFrame>>,
    encoded: Arc<ArrayQueue<AuthorizedEncodedAudio>>,
    incoming: Arc<ArrayQueue<Incoming>>,
    controls: AudioControls,
    opus_available: bool,
    game_available: bool,
    game_counters: Arc<Mutex<BTreeMap<String, Arc<crate::game_audio::GameCounters>>>>,
    reference_install_slot: Arc<ReferenceInstallSlot>,
}

impl AudioChannels {
    fn new(controls: AudioControls, opus_available: bool) -> Self {
        Self {
            capture: Arc::new(ArrayQueue::new(QUEUE_FRAMES)),
            playback: Arc::new(ArrayQueue::new(QUEUE_FRAMES)),
            game_incoming: Arc::new(ArrayQueue::new(QUEUE_FRAMES)),
            encoded: Arc::new(ArrayQueue::new(QUEUE_FRAMES)),
            incoming: Arc::new(ArrayQueue::new(MAX_PEERS * QUEUE_FRAMES)),
            controls,
            opus_available,
            game_available: GameAudioOpusCodec::new(128).is_ok(),
            game_counters: Arc::new(Mutex::new(BTreeMap::new())),
            reference_install_slot: Arc::new(ReferenceInstallSlot::new()),
        }
    }

    pub fn push_capture(&self, frame: AudioFrame) {
        if let Some(stamp) = self.controls.capture_stamp() {
            self.push_capture_stamped(frame, stamp);
        }
    }
    pub(crate) fn push_capture_stamped(&self, frame: AudioFrame, stamp: CaptureStamp) {
        if self.controls.permits_capture(&stamp) {
            self.capture.force_push(CapturedAudio {
                frame,
                stamp,
                native: None,
            });
        }
    }
    pub(crate) fn push_capture_native(
        &self,
        frame: AudioFrame,
        stamp: CaptureStamp,
        context: NativeCaptureContext,
    ) {
        if self.controls.permits_capture(&stamp) {
            self.capture.force_push(CapturedAudio {
                frame,
                stamp,
                native: Some(context),
            });
        }
    }
    /// Control path only: callbacks carry their original context, never read this slot.
    pub(crate) fn install_reference_binding(&self, binding: Arc<ReferenceBinding>) -> bool {
        self.reference_install_slot.install(binding)
    }
    pub(crate) fn clear_reference_binding(&self, id: ReferenceBindingId) {
        self.reference_install_slot.clear_exact(id);
    }
    pub fn try_playback(&self) -> Option<AudioFrame> {
        self.pop_render_guarded(false).map(|block| block.voice)
    }
    /// Single consumer of the same final queue as legacy try_playback.
    pub fn try_render(&self) -> Option<StereoAudioFrame> {
        self.try_render_guarded().map(|b| b.frame)
    }
    pub(crate) fn try_render_guarded(&self) -> Option<RenderBlock> {
        self.pop_render_guarded(true)
    }
    fn pop_render_guarded(&self, count_render: bool) -> Option<RenderBlock> {
        if self.controls.is_deafened() {
            while self.playback.pop().is_some() {}
            return None;
        }
        for _ in 0..QUEUE_FRAMES {
            let b = self.playback.pop()?;
            if !self.controls.is_deafened() && b.is_current(self.controls.playback_revision()) {
                if count_render {
                    b.record_consumed();
                }
                return Some(b);
            }
        }
        None
    }
    pub fn game_audio_available(&self) -> bool {
        self.game_available
    }
    pub fn game_audio_peer_stats(&self) -> Vec<crate::game_audio::GameAudioPeerStats> {
        self.game_counters
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(peer, c)| crate::game_audio::GameAudioPeerStats {
                peer_id: peer.clone(),
                received_packets: c.received.load(Ordering::Relaxed),
                decoded_frames: c.decoded.load(Ordering::Relaxed),
                rendered_frames: c.rendered.load(Ordering::Relaxed),
            })
            .collect()
    }
    pub fn push_game_remote_from(
        &self,
        peer: &str,
        frame: EncodedGameAudioFrame,
        arrival: Instant,
        source: &GameAudioReceiveSource,
    ) -> bool {
        if !self.game_available
            || self.controls.is_deafened()
            || !self.controls.media_permitted()
            || !source.is_current()
            || peer.is_empty()
            || peer.len() > 256
            || frame.sequence != frame.frame_id as u16
            || GameAudioOpusCodec::validate_payload(&frame.payload).is_err()
        {
            return false;
        }
        let state = self.controls.state.read().unwrap();
        if state.game_peer.as_deref() != Some(peer) {
            return false;
        }
        let counter = {
            let mut counters = self.game_counters.lock().unwrap_or_else(|p| p.into_inner());
            if !counters.contains_key(peer) && counters.len() >= MAX_PEERS {
                return false;
            }
            counters.entry(peer.to_owned()).or_default().clone()
        };
        let accepted = self
            .game_incoming
            .push(RemoteGameFrame {
                peer: peer.to_owned(),
                frame,
                arrival,
                source: source.clone(),
                revision: self.controls.playback_revision(),
                counters: counter.clone(),
            })
            .is_ok();
        if accepted {
            counter.received.fetch_add(1, Ordering::Relaxed);
        }
        accepted
    }
    pub fn remove_game_remote_from(&self, _peer: &str, source: &GameAudioReceiveSource) {
        source.retire();
    }

    pub fn try_encoded(&self) -> Option<EncodedAudioFrame> {
        self.try_encoded_variants().map(|frame| frame.legacy)
    }
    /// Same single-consumer queue as try_encoded; callers must not compete.
    pub fn try_encoded_variants(&self) -> Option<EncodedAudioVariants> {
        self.try_encoded_authorized().map(|frame| frame.variants)
    }
    pub fn try_encoded_authorized(&self) -> Option<AuthorizedEncodedAudio> {
        for _ in 0..QUEUE_FRAMES {
            let frame = self.encoded.pop()?;
            if self.permits_encoded(&frame) {
                return Some(frame);
            }
        }
        None
    }
    pub fn permits_encoded(&self, frame: &AuthorizedEncodedAudio) -> bool {
        self.controls.permits_capture(&frame.stamp)
    }
    pub fn opus_available(&self) -> bool {
        self.opus_available
    }

    pub fn push_remote(&self, peer_id: &str, frame: EncodedAudioFrame, arrival: Instant) -> bool {
        self.push_remote_inner(peer_id, frame, arrival, None, false)
    }

    pub fn push_remote_from(
        &self,
        peer_id: &str,
        frame: EncodedAudioFrame,
        arrival: Instant,
        source: &AudioReceiveSource,
    ) -> bool {
        self.push_remote_inner(peer_id, frame, arrival, Some(source.clone()), false)
    }

    /// Admit this Opus packet as FEC lookahead only after the caller has
    /// verified the remote connection's authenticated Opus+FEC capability.
    /// Eligibility is per packet, so already queued packets cannot gain FEC
    /// authority when Hello arrives later.
    pub fn push_remote_fec_from(
        &self,
        peer_id: &str,
        frame: EncodedAudioFrame,
        arrival: Instant,
        source: &AudioReceiveSource,
    ) -> bool {
        if frame.codec != CodecKind::Opus {
            return false;
        }
        self.push_remote_inner(peer_id, frame, arrival, Some(source.clone()), true)
    }

    fn push_remote_inner(
        &self,
        peer_id: &str,
        frame: EncodedAudioFrame,
        arrival: Instant,
        source: Option<AudioReceiveSource>,
        fec_eligible: bool,
    ) -> bool {
        if !self.controls.media_permitted()
            || frame.codec.validate_payload(&frame.payload).is_err()
            || peer_id.is_empty()
            || peer_id.len() > 256
            || source.as_ref().is_some_and(AudioReceiveSource::is_finished)
        {
            return false;
        }
        self.incoming
            .push(Incoming::Frame(RemoteFrame {
                peer_id: peer_id.to_owned(),
                frame,
                arrival,
                source,
                fec_eligible,
            }))
            .is_ok()
    }
    pub fn remove_peer(&self, peer_id: &str) {
        if peer_id.is_empty() || peer_id.len() > 256 {
            return;
        }
        self.incoming
            .force_push(Incoming::Remove(peer_id.to_owned(), None));
    }
    pub fn remove_peer_from(&self, peer_id: &str, source: &AudioReceiveSource) {
        // Closing permission is synchronous even when the worker queue is full.
        source.finished.store(true, Ordering::Release);
        if peer_id.is_empty() || peer_id.len() > 256 {
            return;
        }
        self.incoming
            .force_push(Incoming::Remove(peer_id.to_owned(), Some(source.clone())));
    }
    pub fn controls(&self) -> &AudioControls {
        &self.controls
    }
}

struct PeerDecoder {
    jitter: JitterBuffer,
    codecs: BTreeMap<u8, Box<dyn VoiceCodec>>,
    last_played: Option<CodecKind>,
    source: Option<AudioReceiveSource>,
    errors: u64,
    fec_recovered: u64,
}

pub struct AudioProcessor {
    controls: AudioControls,
    channels: AudioChannels,
    dsp: CaptureDsp,
    encoder: Box<dyn VoiceCodec>,
    opus_encoder: Option<Box<dyn VoiceCodec>>,
    opus_failures: u8,
    transmit_stamp: Option<CaptureStamp>,
    #[cfg(feature = "opus-voice")]
    encoder_config: AudioPipelineConfig,
    peers: BTreeMap<String, PeerDecoder>,
    mixer: AudioMixer,
    game_receiver: Option<GameReceiver>,
    render_revision: u64,
    sequence: u16,
    timestamp: u32,
    encoded_frames: u64,
    dtx_suppressed_frames: u64,
    dropped_outgoing: u64,
    reference_consumer: ReferenceConsumer,
    #[cfg(feature = "aec-speex")]
    aec_adapter: AecAdapter,
    #[cfg(feature = "aec-speex")]
    aec_epoch: Option<AecEpoch>,
    #[cfg(feature = "aec-speex")]
    aec_context: Option<NativeCaptureContext>,
    #[cfg(feature = "aec-speex")]
    aec_enabled: bool,
    #[cfg(test)]
    aec_test_tap: Option<AecTestTap>,
    #[cfg(all(test, feature = "aec-speex"))]
    aec_after_first_half: Option<Box<dyn FnOnce()>>,
}

#[cfg(test)]
pub(crate) struct AecTestTap {
    pub(crate) original: [f32; FRAME_SAMPLES],
    pub(crate) processed: [f32; FRAME_SAMPLES],
    pub(crate) cancelled: bool,
}

impl AudioProcessor {
    pub fn new(config: &AudioPipelineConfig, controls: AudioControls) -> Result<Self, AudioError> {
        if config.sample_rate_hz != SAMPLE_RATE_HZ || config.frame_duration_ms != FRAME_DURATION_MS
        {
            return Err(AudioError::UnsupportedConfiguration);
        }
        #[cfg(feature = "opus-voice")]
        let opus_encoder: Option<Box<dyn VoiceCodec>> = Some(Box::new(
            crate::OpusCodec::new_with_fec(config.voice_bitrate_kbps, config.enable_opus_fec)?,
        ));
        #[cfg(not(feature = "opus-voice"))]
        let opus_encoder: Option<Box<dyn VoiceCodec>> = None;
        let channels = AudioChannels::new(controls.clone(), opus_encoder.is_some());
        Ok(Self {
            controls,
            channels,
            dsp: CaptureDsp::new(config.noise_suppression),
            encoder: CodecKind::ImaAdpcm.create()?,
            opus_encoder,
            opus_failures: 0,
            transmit_stamp: None,
            #[cfg(feature = "opus-voice")]
            encoder_config: config.clone(),
            peers: BTreeMap::new(),
            mixer: AudioMixer::default(),
            game_receiver: None,
            render_revision: 0,
            sequence: 0,
            timestamp: 0,
            encoded_frames: 0,
            dtx_suppressed_frames: 0,
            dropped_outgoing: 0,
            reference_consumer: ReferenceConsumer::new(),
            #[cfg(feature = "aec-speex")]
            aec_adapter: AecAdapter::default(),
            #[cfg(feature = "aec-speex")]
            aec_epoch: None,
            #[cfg(feature = "aec-speex")]
            aec_context: None,
            #[cfg(feature = "aec-speex")]
            aec_enabled: config.enable_aec,
            #[cfg(test)]
            aec_test_tap: None,
            #[cfg(all(test, feature = "aec-speex"))]
            aec_after_first_half: None,
        })
    }

    pub fn channels(&self) -> AudioChannels {
        self.channels.clone()
    }

    #[cfg(test)]
    pub(crate) fn take_aec_test_tap(&mut self) -> Option<AecTestTap> {
        self.aec_test_tap.take()
    }

    fn reset_reference_aec(&mut self) {
        self.reference_consumer.reset();
        #[cfg(feature = "aec-speex")]
        {
            self.aec_adapter.invalidate();
            self.aec_epoch = None;
            self.aec_context = None;
        }
    }

    /// Tentative C output stays private until the entire 20 ms and its original
    /// permission/reference fences have passed. Every failure leaves near bits intact.
    fn apply_reference_aec(
        &mut self,
        frame: &mut AudioFrame,
        stamp: &CaptureStamp,
        native: Option<NativeCaptureContext>,
    ) -> bool {
        let Some(native) = native else {
            self.reset_reference_aec();
            return false;
        };
        let Some(binding) = self
            .channels
            .reference_install_slot
            .resolve(native.binding_id())
        else {
            self.reset_reference_aec();
            return false;
        };
        if !self.controls.permits_capture(stamp) {
            self.reset_reference_aec();
            return false;
        }
        let paired = match self.reference_consumer.pair(&binding, &native, stamp) {
            Ok(paired) => paired,
            Err(_) => {
                self.reset_reference_aec();
                return false;
            }
        };
        #[cfg(not(feature = "aec-speex"))]
        {
            let _ = (frame, paired);
            self.reset_reference_aec();
            false
        }
        #[cfg(feature = "aec-speex")]
        {
            if !self.aec_enabled {
                self.reset_reference_aec();
                return false;
            }
            if self
                .aec_context
                .as_ref()
                .is_none_or(|old| !old.same_segment(&native))
            {
                self.aec_adapter.invalidate();
                self.aec_epoch = None;
            }
            if self.aec_epoch.is_none() {
                let channels = match paired.render() {
                    Render20ms::Mono(_) => RenderChannels::Mono,
                    Render20ms::Stereo(_) => RenderChannels::Stereo,
                };
                match self.aec_adapter.begin_epoch(channels) {
                    Ok(epoch) => self.aec_epoch = Some(epoch),
                    Err(_) => {
                        self.reset_reference_aec();
                        return false;
                    }
                }
            }
            self.aec_context = Some(native);
            let epoch = self
                .aec_epoch
                .as_ref()
                .expect("initialized worker C history")
                .clone();
            let mut cleaned = [0.0; FRAME_SAMPLES];
            for half in 0..2 {
                let start = half * crate::aec_backend::FRAME_SAMPLES;
                let end = start + crate::aec_backend::FRAME_SAMPLES;
                let near = frame.samples[start..end]
                    .try_into()
                    .expect("fixed near half");
                let render = match paired.render() {
                    Render20ms::Mono(samples) => {
                        FloatRender::Mono(samples[start..end].try_into().expect("fixed mono half"))
                    }
                    Render20ms::Stereo(samples) => FloatRender::Stereo(
                        samples[start * 2..end * 2]
                            .try_into()
                            .expect("fixed stereo half"),
                    ),
                };
                let output = (&mut cleaned[start..end])
                    .try_into()
                    .expect("fixed output half");
                if self
                    .aec_adapter
                    .process_paired(&epoch, near, Some(render), output)
                    != ProcessOutcome::Cancelled
                {
                    self.reset_reference_aec();
                    return false;
                }
                #[cfg(test)]
                if half == 0 {
                    if let Some(hook) = self.aec_after_first_half.take() {
                        hook();
                    }
                }
            }
            if !self.controls.permits_capture(stamp)
                || !paired.reference_is_current(&binding)
                || self
                    .channels
                    .reference_install_slot
                    .resolve(native.binding_id())
                    .is_none()
            {
                // Roll back using the exact history identity; an old event may
                // never invalidate a successor through an unqualified bypass.
                self.aec_adapter.bypass_for_epoch(
                    &epoch,
                    frame.samples[..crate::aec_backend::FRAME_SAMPLES]
                        .try_into()
                        .expect("fixed near half"),
                    (&mut cleaned[..crate::aec_backend::FRAME_SAMPLES])
                        .try_into()
                        .expect("fixed output half"),
                    BypassReason::MissingReference,
                );
                self.reset_reference_aec();
                return false;
            }
            frame.samples = cleaned;
            true
        }
    }

    /// Exactly one call per 20 ms playout tick. Public for deterministic hosts.
    pub fn process_tick(&mut self, now: Instant) {
        #[cfg(test)]
        {
            self.aec_test_tap = None;
        }
        if !self.controls.media_permitted() {
            self.reset_reference_aec();
            while self.channels.capture.pop().is_some() {}
            while self.channels.playback.pop().is_some() {}
            while self.channels.encoded.pop().is_some() {}
            while self.channels.incoming.pop().is_some() {}
            self.peers.clear();
            self.game_receiver = None;
            while self.channels.game_incoming.pop().is_some() {}
            self.mixer = AudioMixer::default();
            let mut meter = self.controls.telemetry.write().unwrap();
            meter.microphone = MicrophoneLevel::default();
            meter.peers.clear();
            return;
        }
        let (state, render_revision) = {
            let state = self.controls.state.read().unwrap();
            (state.clone(), self.controls.playback_revision())
        };
        if self.render_revision != render_revision {
            self.render_revision = render_revision;
            self.game_receiver = None;
        }
        let mut microphone = None;
        // Device callbacks/timers can deliver two blocks together. Keep that
        // small burst for the next tick instead of dropping every other block.
        // Trim only a genuine backlog, bounding capture latency to two blocks.
        for _ in 0..QUEUE_FRAMES {
            if self.channels.capture.len() <= 2 {
                break;
            }
            self.channels.capture.pop();
            self.reset_reference_aec();
        }
        if self.controls.capture_stamp().is_none() {
            while self.channels.capture.pop().is_some() {}
            while self.channels.encoded.pop().is_some() {}
            self.transmit_stamp = None;
            self.reset_reference_aec();
        }
        if let Some(captured) = self.channels.capture.pop() {
            let CapturedAudio {
                mut frame,
                stamp,
                native,
            } = captured;
            if self.controls.permits_capture(&stamp) {
                if self
                    .transmit_stamp
                    .as_ref()
                    .is_none_or(|old| !old.same(&stamp))
                {
                    // RNNoise/high-pass/AGC and Opus prediction/LBRR all retain
                    // PCM. Rebuild only the send side before the first sample
                    // of each permission epoch. Receive state remains intact.
                    self.dsp = CaptureDsp::new(state.suppression);
                    self.reset_reference_aec();
                    self.encoder = CodecKind::ImaAdpcm.create().expect("fixed legacy codec");
                    #[cfg(feature = "opus-voice")]
                    if self.opus_encoder.is_some() {
                        match crate::OpusCodec::new_with_fec(
                            self.encoder_config.voice_bitrate_kbps,
                            self.encoder_config.enable_opus_fec,
                        ) {
                            Ok(codec) => self.opus_encoder = Some(Box::new(codec)),
                            Err(_) => {
                                self.controls
                                    .record_device_error("Opus transmit reset failed".into());
                                self.controls.retire_transmit();
                                return;
                            }
                        }
                    }
                    self.transmit_stamp = Some(stamp.clone());
                }
                #[cfg(test)]
                let original = frame.samples;
                let _cancelled = self.apply_reference_aec(&mut frame, &stamp, native);
                #[cfg(test)]
                {
                    self.aec_test_tap = Some(AecTestTap {
                        original,
                        processed: frame.samples,
                        cancelled: _cancelled,
                    });
                }
                let level = self.dsp.process_with_options(
                    &mut frame,
                    state.gain_percent,
                    state.suppression,
                    false,
                    state.agc_enabled,
                );
                microphone = Some(level);
                if state.dtx_enabled && !level.speaking {
                    self.dtx_suppressed_frames += 1;
                } else if let Ok(payload) = self.encoder.encode(&frame) {
                    let packet = EncodedAudioFrame {
                        sequence: self.sequence,
                        timestamp: self.timestamp,
                        codec: self.encoder.kind(),
                        payload,
                    };
                    let opus = if let Some(encoder) = &mut self.opus_encoder {
                        match encoder.encode(&frame) {
                            Ok(payload) => {
                                self.opus_failures = 0;
                                Some(EncodedAudioFrame {
                                    sequence: self.sequence,
                                    timestamp: self.timestamp,
                                    codec: CodecKind::Opus,
                                    payload,
                                })
                            }
                            Err(_) => {
                                self.opus_failures = self.opus_failures.saturating_add(1);
                                if self.opus_failures == 3 {
                                    self.controls.record_device_error(
                                        "Opus encoder failed repeatedly".into(),
                                    );
                                }
                                None
                            }
                        }
                    } else {
                        None
                    };
                    let authorized = AuthorizedEncodedAudio {
                        variants: EncodedAudioVariants {
                            legacy: packet,
                            opus,
                        },
                        stamp,
                    };
                    if self.channels.permits_encoded(&authorized) {
                        if self.channels.encoded.force_push(authorized).is_some() {
                            self.dropped_outgoing += 1;
                        }
                        self.encoded_frames += 1;
                    } else {
                        self.transmit_stamp = None;
                        self.reset_reference_aec();
                        microphone = None;
                    }
                }
            } else {
                self.reset_reference_aec();
            }
        }
        // Keep the sample/sequence clock advancing through short mute and input
        // gaps so the receiver's PLC cursor stays aligned on resume.
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(FRAME_SAMPLES as u32);
        // Bound work even when another producer floods the receive queue.
        for _ in 0..MAX_PEERS * QUEUE_FRAMES {
            let Some(incoming) = self.channels.incoming.pop() else {
                break;
            };
            match incoming {
                Incoming::Remove(id, source) => {
                    if self
                        .peers
                        .get(&id)
                        .is_some_and(|peer| same_source(&peer.source, &source))
                    {
                        self.peers.remove(&id);
                        self.mixer.remove_peer(&id);
                    }
                }
                Incoming::Frame(remote) => {
                    if remote
                        .source
                        .as_ref()
                        .is_some_and(AudioReceiveSource::is_finished)
                    {
                        continue;
                    }
                    if !self.peers.contains_key(&remote.peer_id) && self.peers.len() >= MAX_PEERS {
                        continue;
                    }
                    if let Some(old) = self.peers.get(&remote.peer_id) {
                        if !same_source(&old.source, &remote.source) {
                            // Only a retired scoped connection or an unscoped
                            // legacy source may give way to a new scoped one.
                            if remote.source.is_none()
                                || old.source.as_ref().is_some_and(|s| !s.is_finished())
                            {
                                continue;
                            }
                            self.peers.remove(&remote.peer_id);
                            self.mixer.remove_peer(&remote.peer_id);
                            // In particular, an unscoped legacy mixed block
                            // cannot remain playable after scoped admission.
                            while self.channels.playback.pop().is_some() {}
                        }
                    }
                    let peer = self
                        .peers
                        .entry(remote.peer_id)
                        .or_insert_with(|| PeerDecoder {
                            jitter: JitterBuffer::new(),
                            codecs: BTreeMap::new(),
                            last_played: None,
                            source: remote.source,
                            errors: 0,
                            fec_recovered: 0,
                        });
                    peer.jitter
                        .push_with_fec(remote.frame, remote.arrival, remote.fec_eligible);
                }
            }
        }
        let retired: Vec<String> = self
            .peers
            .iter()
            .filter_map(|(id, peer)| {
                peer.source
                    .as_ref()
                    .is_some_and(AudioReceiveSource::is_finished)
                    .then_some(id.clone())
            })
            .collect();
        for id in retired {
            self.peers.remove(&id);
            self.mixer.remove_peer(&id);
        }
        self.mixer.set_deafened(state.deafened);
        let mut frames = Vec::with_capacity(self.peers.len());
        let mut telemetry = BTreeMap::new();
        let mut sources = Vec::with_capacity(self.peers.len());
        for (id, peer) in &mut self.peers {
            let volume = state.volumes.get(id).copied().unwrap_or(100);
            self.mixer.set_peer_volume(id, f32::from(volume) / 100.0);
            let frame = match peer.jitter.pop(now) {
                JitterOutput::Packet(packet) => {
                    if let std::collections::btree_map::Entry::Vacant(slot) =
                        peer.codecs.entry(packet.codec as u8)
                    {
                        match packet.codec.create() {
                            Ok(codec) => {
                                slot.insert(codec);
                            }
                            Err(_) => {
                                peer.errors = peer.errors.saturating_add(1);
                                continue;
                            }
                        }
                    }
                    peer.last_played = Some(packet.codec);
                    let codec = peer
                        .codecs
                        .get_mut(&(packet.codec as u8))
                        .expect("codec was inserted");
                    match codec.decode(&packet.payload) {
                        Ok(frame) => frame,
                        Err(_) => {
                            peer.errors += 1;
                            codec.plc()
                        }
                    }
                }
                JitterOutput::Recover { following } => {
                    let codec = peer
                        .codecs
                        .get_mut(&(CodecKind::Opus as u8))
                        .expect("FEC lookahead follows a decoded Opus packet");
                    match codec.decode_fec(&following.payload) {
                        Ok(frame) => {
                            peer.fec_recovered = peer.fec_recovered.saturating_add(1);
                            frame
                        }
                        Err(AudioError::NoRedundancy) => {
                            peer.jitter.record_concealed();
                            codec.plc()
                        }
                        Err(_) => {
                            peer.errors = peer.errors.saturating_add(1);
                            peer.jitter.record_concealed();
                            codec.plc()
                        }
                    }
                }
                JitterOutput::Conceal => peer
                    .last_played
                    .and_then(|kind| peer.codecs.get_mut(&(kind as u8)))
                    .map(|codec| codec.plc())
                    .unwrap_or_default(),
                JitterOutput::Waiting => AudioFrame::default(),
            };
            if let Some(source) = &peer.source {
                if source.is_finished() {
                    continue;
                }
                sources.push(source.clone());
            }
            frames.push((id.as_str(), frame));
            let jitter = peer.jitter.stats();
            telemetry.insert(
                id.clone(),
                PeerAudioTelemetry {
                    loss_ratio: jitter.loss_ratio(),
                    jitter,
                    volume_percent: volume,
                    decode_errors: peer.errors,
                    fec_recovered: peer.fec_recovered,
                },
            );
        }
        let raw_mixed = self
            .mixer
            .mix_unlimited(frames.iter().map(|(id, frame)| (*id, frame)));
        let mixed = AudioFrame {
            samples: std::array::from_fn(|n| crate::dsp::soft_limit(raw_mixed.samples[n])),
        };
        if !self.controls.media_permitted() {
            return;
        }
        if self
            .game_receiver
            .as_ref()
            .is_some_and(|r| !r.is_current() || state.game_peer.as_deref() != Some(r.peer()))
        {
            self.game_receiver = None;
        }
        for _ in 0..QUEUE_FRAMES {
            let Some(remote) = self.channels.game_incoming.pop() else {
                break;
            };
            if remote.revision != render_revision
                || !remote.source.is_current()
                || state.deafened
                || state.game_peer.as_deref() != Some(&remote.peer)
            {
                continue;
            }
            if self
                .game_receiver
                .as_ref()
                .is_some_and(|r| !r.matches(&remote.peer, &remote.source) && r.is_current())
            {
                continue;
            }
            if self
                .game_receiver
                .as_ref()
                .is_none_or(|r| !r.matches(&remote.peer, &remote.source))
            {
                self.game_receiver = GameReceiver::new(&remote);
            }
            if let Some(receiver) = &mut self.game_receiver {
                receiver.push(remote.frame, remote.arrival);
            }
        }
        let mut stereo = StereoAudioFrame {
            samples: std::array::from_fn(|n| [raw_mixed.samples[n]; 2]),
        };
        let mut game_source = None;
        let mut game_counter = None;
        if let Some(receiver) = &mut self.game_receiver {
            if let Some(game) = receiver.pop(now) {
                let gain = if state
                    .game_muted
                    .get(receiver.peer())
                    .copied()
                    .unwrap_or(false)
                {
                    0.0
                } else {
                    f32::from(
                        state
                            .game_volumes
                            .get(receiver.peer())
                            .copied()
                            .unwrap_or(100),
                    ) / 100.0
                };
                for (out, pair) in stereo.samples.iter_mut().zip(game.samples) {
                    for c in 0..2 {
                        out[c] += if pair[c].is_finite() {
                            pair[c] * gain
                        } else {
                            0.0
                        };
                    }
                }
                game_source = Some(receiver.source());
                game_counter = Some(receiver.counters());
            }
        }
        for pair in &mut stereo.samples {
            for sample in pair {
                *sample = crate::dsp::soft_limit(*sample);
            }
        }
        if state.deafened {
            stereo = StereoAudioFrame::default();
        }
        self.channels.playback.force_push(PlaybackFrame {
            frame: stereo,
            voice: mixed,
            sources,
            game: game_source,
            revision: render_revision,
            counter: game_counter,
        });
        let mut meter = self.controls.telemetry.write().unwrap();
        // No input callback => clear stale speaking/meter state.
        meter.microphone = microphone.unwrap_or_default();
        meter.peers = telemetry;
        meter.encoded_frames = self.encoded_frames;
        meter.dtx_suppressed_frames = self.dtx_suppressed_frames;
        meter.agc_gain_db = if state.agc_enabled {
            self.dsp.agc_gain_db()
        } else {
            0.0
        };
        meter.dropped_outgoing = self.dropped_outgoing;
    }
}

pub struct AudioRuntime {
    channels: AudioChannels,
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    devices: Option<DeviceAudioStream>,
    active_selection: Option<AudioDeviceSelection>,
    reference_id: Option<ReferenceBindingId>,
}

/// Installed before worker initialization: every actual worker exit permanently
/// retires only its own voice incarnation, including constructor errors/unwind.
struct WorkerTransmitRetirement(AudioControls);

impl Drop for WorkerTransmitRetirement {
    fn drop(&mut self) {
        self.0.retire_transmit();
    }
}

impl AudioRuntime {
    pub fn start(
        config: &AudioPipelineConfig,
        controls: AudioControls,
    ) -> Result<Self, AudioError> {
        Self::start_with_initializer(config, controls, AudioProcessor::new)
    }

    fn start_with_initializer(
        config: &AudioPipelineConfig,
        controls: AudioControls,
        initialize: impl FnOnce(&AudioPipelineConfig, AudioControls) -> Result<AudioProcessor, AudioError>
            + Send
            + 'static,
    ) -> Result<Self, AudioError> {
        if controls.operation_revoked() {
            return Err(AudioError::Device("voice operation revoked".into()));
        }
        let config = config.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let worker = thread::Builder::new()
            .name("lanvox-audio".into())
            .spawn(move || {
                let _retire_transmit = WorkerTransmitRetirement(controls.clone());
                // All C owners are born, used and destroyed on this worker.
                let mut processor = match initialize(&config, controls.clone()) {
                    Ok(processor) => processor,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                if controls.operation_revoked() {
                    let _ =
                        ready_tx.send(Err(AudioError::Device("voice operation revoked".into())));
                    return;
                }
                controls.telemetry.write().unwrap().running = true;
                if ready_tx.send(Ok(processor.channels())).is_err() {
                    controls.telemetry.write().unwrap().running = false;
                    return;
                }
                let period = Duration::from_millis(u64::from(FRAME_DURATION_MS));
                let mut deadline = Instant::now();
                while !stop.load(Ordering::Acquire) {
                    processor.process_tick(Instant::now());
                    deadline += period;
                    let now = Instant::now();
                    if deadline > now {
                        thread::park_timeout(deadline - now);
                    } else {
                        deadline = now;
                    }
                }
                let mut telemetry = controls.telemetry.write().unwrap();
                telemetry.running = false;
                telemetry.microphone = MicrophoneLevel::default();
                telemetry.peers.clear();
            })?;
        let channels = match ready_rx.recv() {
            Ok(Ok(channels)) => channels,
            Ok(Err(error)) => {
                let _ = worker.join();
                return Err(error);
            }
            Err(_) => {
                let _ = worker.join();
                return Err(AudioError::Device(
                    "audio worker initialization ended without readiness".into(),
                ));
            }
        };
        Ok(Self {
            channels,
            stopped,
            worker: Some(worker),
            devices: None,
            active_selection: None,
            reference_id: None,
        })
    }

    pub fn channels(&self) -> AudioChannels {
        self.channels.clone()
    }

    /// The selection currently owned by this runtime; None is virtual host mode.
    /// A None ID inside Some(selection) means that direction uses the default
    /// device. Rediscover IDs after hotplug; CPAL does not provide stable IDs.
    pub fn active_device_selection(&self) -> Option<AudioDeviceSelection> {
        self.active_selection.clone()
    }

    /// Passive observations of the currently owned native device callbacks.
    /// Virtual I/O and stopped/detached devices have no native observations.
    /// This snapshot neither authorizes capture nor reports physical playback.
    pub fn device_clock_snapshot(&self) -> Option<crate::AudioDeviceClockSnapshot> {
        self.devices.as_ref()?.clock_snapshot()
    }

    /// Switch only native I/O, preserving the worker, clocks, queues, DSP, jitter
    /// buffers and controls. None detaches hardware and leaves virtual I/O usable.
    /// New streams are staged with gated callbacks before the old pair is stopped;
    /// an open/play failure leaves the old pair active and records the error.
    /// Call off a device callback/UI thread: native stream setup/teardown can block.
    pub fn rebind_devices(
        &mut self,
        selection: Option<AudioDeviceSelection>,
    ) -> Result<(), AudioError> {
        self.rebind_devices_with(selection, DeviceAudioStream::prepare)
    }

    fn rebind_devices_with(
        &mut self,
        selection: Option<AudioDeviceSelection>,
        prepare: impl FnOnce(
            AudioChannels,
            AudioDeviceSelection,
        ) -> Result<DeviceAudioStream, AudioError>,
    ) -> Result<(), AudioError> {
        if self.stopped.load(Ordering::Acquire) {
            let error = AudioError::Device("cannot rebind a stopped audio runtime".into());
            self.channels
                .controls
                .record_device_error(error.to_string());
            return Err(error);
        }
        if self.channels.controls.operation_revoked() {
            return Err(AudioError::Device("voice operation revoked".into()));
        }
        let replacement = match selection.as_ref() {
            Some(selection) => match prepare(self.channels.clone(), selection.clone()) {
                Ok(stream) => Some(stream),
                Err(error) => {
                    self.channels
                        .controls
                        .record_device_error(error.to_string());
                    return Err(error);
                }
            },
            None => None,
        };
        if self.channels.controls.operation_revoked() {
            drop(replacement);
            return Err(AudioError::Device("voice operation revoked".into()));
        }
        // Joining the old owner also waits out callbacks before the new pair can
        // consume the same queues. No overlapping playback/capture consumers.
        if let Some(id) = self.reference_id.take() {
            self.channels.clear_reference_binding(id);
        }
        drop(self.devices.take());
        self.channels.controls.invalidate_playback();
        self.channels
            .controls
            .telemetry
            .write()
            .unwrap()
            .last_device_error = None;
        if let Some(stream) = &replacement {
            // The old owner has joined. Install only this exact prepared Arc,
            // before callbacks become active; failed bridge install keeps voice.
            if let Some(id) = stream.reference_id() {
                let installed = stream
                    .reference_binding()
                    .is_some_and(|binding| self.channels.install_reference_binding(binding));
                if installed {
                    self.reference_id = Some(id);
                } else {
                    // install may have stored the original Arc just before a
                    // device error retired it. Keep no unreachable retired slot.
                    self.channels.clear_reference_binding(id);
                }
            }
            stream.activate();
        }
        self.devices = replacement;
        self.active_selection = selection;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.channels.controls.invalidate_playback();
        if let Some(id) = self.reference_id.take() {
            self.channels.clear_reference_binding(id);
        }
        drop(self.devices.take());
        self.active_selection = None;
        self.stopped.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

impl Drop for AudioRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Deterministic no-device host: the exact DSP/codec/jitter/mixer used by CPAL.
pub struct LoopbackAudioHarness {
    pub controls: AudioControls,
    pub channels: AudioChannels,
    processor: AudioProcessor,
}

impl LoopbackAudioHarness {
    pub fn new(config: AudioPipelineConfig) -> Result<Self, AudioError> {
        let controls = AudioControls::new(&config);
        let processor = AudioProcessor::new(&config, controls.clone())?;
        let channels = processor.channels();
        Ok(Self {
            controls,
            channels,
            processor,
        })
    }
    pub fn tick(&mut self, now: Instant) {
        self.processor.process_tick(now);
    }
}

#[cfg(test)]
#[path = "transmit_pipeline_tests.rs"]
mod transmit_pipeline_tests;

#[cfg(test)]
#[path = "negotiated_audio_tests.rs"]
mod negotiated_audio_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn retirement_observation(controls: &AudioControls) -> Arc<std::sync::atomic::AtomicUsize> {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = count.clone();
        let lifetime = controls.transmit_lifetime().unwrap();
        assert!(
            controls.install_voice_retirement_observer(Arc::new(move || {
                assert!(
                    !lifetime.load(Ordering::Acquire),
                    "alive closes before observer"
                );
                observed.fetch_add(1, Ordering::SeqCst);
            }))
        );
        count
    }

    #[test]
    fn actual_worker_constructor_error_retires_original_lifetime_and_observer() {
        let config = AudioPipelineConfig {
            sample_rate_hz: 44_100,
            ..Default::default()
        };
        let controls = AudioControls::new(&config).for_voice_instance();
        let old_stamp = controls.capture_stamp().unwrap();
        let count = retirement_observation(&controls);
        assert!(matches!(
            AudioRuntime::start(&config, controls.clone()),
            Err(AudioError::UnsupportedConfiguration)
        ));
        assert!(!controls
            .transmit_lifetime()
            .unwrap()
            .load(Ordering::Acquire));
        assert!(!controls.permits_capture(&old_stamp));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        controls.retire_transmit();
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn actual_worker_revoked_after_constructor_early_return_retires_instance() {
        let config = AudioPipelineConfig::default();
        let operation = AudioOperationGate::new();
        assert!(operation.enable());
        let controls = AudioControls::new(&config)
            .for_operation(operation.clone())
            .for_voice_instance();
        let count = retirement_observation(&controls);
        let result = AudioRuntime::start_with_initializer(
            &config,
            controls.clone(),
            move |config, controls| {
                let processor = AudioProcessor::new(config, controls)?;
                operation.revoke();
                Ok(processor)
            },
        );
        assert!(matches!(result, Err(AudioError::Device(_))));
        assert!(!controls
            .transmit_lifetime()
            .unwrap()
            .load(Ordering::Acquire));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn actual_worker_panic_retires_original_while_successor_remains_live() {
        let config = AudioPipelineConfig::default();
        let desired = AudioControls::new(&config);
        let original = desired.for_voice_instance();
        let successor = desired.for_voice_instance();
        let old_stamp = original.capture_stamp().unwrap();
        let next_stamp = successor.capture_stamp().unwrap();
        let old_count = retirement_observation(&original);
        let next_count = retirement_observation(&successor);
        let (arrived_tx, arrived_rx) = std::sync::mpsc::sync_channel(0);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
        let failed_controls = original.clone();
        let failed_config = config.clone();
        let starter = thread::spawn(move || {
            AudioRuntime::start_with_initializer(&failed_config, failed_controls, move |_, _| {
                arrived_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                panic!("injected actual worker initializer panic")
            })
        });
        arrived_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut replacement = AudioRuntime::start(&config, successor.clone()).unwrap();
        release_tx.send(()).unwrap();
        assert!(matches!(
            starter.join().unwrap(),
            Err(AudioError::Device(_))
        ));
        assert!(!original.permits_capture(&old_stamp));
        assert_eq!(old_count.load(Ordering::SeqCst), 1);
        assert!(successor.permits_capture(&next_stamp));
        assert_eq!(next_count.load(Ordering::SeqCst), 0);
        replacement.stop();
        assert_eq!(next_count.load(Ordering::SeqCst), 1);
        assert!(!successor.permits_capture(&next_stamp));
    }

    #[test]
    fn worker_exit_retires_taken_encoded_stamp_but_mute_and_hold_release_do_not_retire_voice() {
        let config = AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            dtx_enabled: false,
            ..Default::default()
        };
        let (gate, mut writer) = AudioTransmitGate::new_closed(Instant::now());
        let controls = AudioControls::new(&config)
            .with_transmit_gate(gate)
            .for_voice_instance();
        let count = retirement_observation(&controls);
        let mut runtime = AudioRuntime::start(&config, controls.clone()).unwrap();
        let hold = writer.begin_hold_at(Instant::now()).unwrap();
        controls.set_audio_state(true, false, NoiseSuppressionMode::Off);
        controls.set_audio_state(false, false, NoiseSuppressionMode::Off);
        assert!(writer.end_hold(&hold));
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(controls
            .transmit_lifetime()
            .unwrap()
            .load(Ordering::Acquire));
        // Continuous epoch avoids making this worker-exit test depend on a
        // 100ms native key TTL while waiting for actual encoding progress.
        let _fresh_hold = writer.begin_continuous().unwrap();
        let channels = runtime.channels();
        let deadline = Instant::now() + Duration::from_secs(2);
        let taken = loop {
            channels.push_capture(AudioFrame {
                samples: [0.2; FRAME_SAMPLES],
            });
            if let Some(frame) = channels.try_encoded_authorized() {
                break frame;
            }
            assert!(
                Instant::now() < deadline,
                "actual worker must encode before stop"
            );
            thread::park_timeout(Duration::from_millis(2));
        };
        assert!(channels.permits_encoded(&taken));
        runtime.stop();
        assert!(!channels.permits_encoded(&taken));
        assert!(controls.capture_stamp().is_none());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        runtime.stop();
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn operation_gate_discards_real_queues_and_user_unmute_cannot_revive_it() {
        let config = AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            dtx_enabled: false,
            ..Default::default()
        };
        let desired = AudioControls::new(&config);
        let gate = AudioOperationGate::new();
        let fork = desired.for_operation(gate.clone());
        let mut processor = AudioProcessor::new(&config, fork.clone()).unwrap();
        let channels = processor.channels();
        let frame = AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        };
        channels.push_capture(frame.clone());
        assert!(
            channels.capture.is_empty(),
            "pending operations accept no capture"
        );
        assert!(gate.enable());
        let now = Instant::now();
        channels.push_capture(frame.clone());
        processor.process_tick(now);
        let encoded = channels.try_encoded().unwrap();
        assert!(channels.push_remote("remote", encoded.clone(), now));
        channels.push_capture(frame.clone());
        processor.process_tick(now + Duration::from_millis(40));
        assert!(!channels.encoded.is_empty() && !channels.playback.is_empty());
        channels.push_capture(frame.clone());
        assert!(channels.push_remote("remote", encoded.clone(), now));
        assert!(gate.revoke());
        desired.set_audio_state(false, false, NoiseSuppressionMode::Off);
        assert!(
            !gate.enable(),
            "revocation wins over a late construction commit"
        );
        assert!(channels.try_encoded().is_none());
        assert!(channels.try_playback().is_none());
        assert!(!channels.push_remote("remote", encoded, now));
        processor.process_tick(now + Duration::from_millis(60));
        assert!(channels.capture.is_empty() && channels.incoming.is_empty());
        assert!(processor.peers.is_empty());
        assert!(!fork.media_permitted());
        assert!(
            desired.media_permitted(),
            "unleased hosts remain compatible"
        );
        let next = AudioOperationGate::new();
        let next_controls = desired.for_operation(next.clone());
        assert!(next.enable());
        let mut replacement = AudioProcessor::new(&config, next_controls).unwrap();
        replacement.channels.push_capture(frame);
        replacement.process_tick(now);
        assert!(replacement.channels.try_encoded().is_some());
        assert!(
            !fork.media_permitted(),
            "new operation permission never opens the old fork"
        );
    }

    #[test]
    fn revoked_native_callback_cannot_set_or_clear_new_operation_device_error() {
        let desired = AudioControls::new(&AudioPipelineConfig::default());
        let gate = AudioOperationGate::new();
        let old = desired.for_operation(gate.clone());
        assert!(gate.enable());
        // Hold the real shared lock while a native-style callback starts. It
        // cannot check permission just before waiting and use that stale result.
        let guard = desired.telemetry.write().unwrap();
        let started = Arc::new(std::sync::Barrier::new(2));
        let rendezvous = started.clone();
        let callback_controls = old.clone();
        let callback = thread::spawn(move || {
            rendezvous.wait();
            callback_controls.record_device_error("obsolete device".into());
        });
        started.wait();
        gate.revoke();
        drop(guard);
        desired.clear_device_error();
        callback.join().unwrap();
        assert!(desired.telemetry().last_device_error.is_none());
        desired.record_device_error("current device".into());
        old.clear_device_error();
        old.record_device_error("obsolete device".into());
        assert_eq!(
            desired.telemetry().last_device_error.as_deref(),
            Some("current device")
        );
        let next = AudioOperationGate::new();
        let replacement = desired.for_operation(next.clone());
        assert!(next.enable());
        replacement.clear_device_error();
        replacement.record_device_error("replacement device".into());
        assert_eq!(
            desired.telemetry().last_device_error.as_deref(),
            Some("replacement device")
        );
    }

    #[test]
    fn runtime_worker_obeys_permanent_operation_gate_without_devices() {
        let config = AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            dtx_enabled: false,
            ..Default::default()
        };
        let controls = AudioControls::new(&config);
        let gate = AudioOperationGate::new();
        let mut runtime =
            AudioRuntime::start(&config, controls.for_operation(gate.clone())).unwrap();
        let channels = runtime.channels();
        assert!(gate.enable());
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            channels.push_capture(AudioFrame {
                samples: [0.2; FRAME_SAMPLES],
            });
            if channels.try_encoded().is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "real audio worker must encode before revocation"
            );
            thread::park_timeout(Duration::from_millis(2));
        }
        gate.revoke();
        controls.set_audio_state(false, false, NoiseSuppressionMode::Off);
        let queued_capture = channels.capture.len();
        channels.push_capture(AudioFrame::default());
        assert!(channels.try_encoded().is_none() && channels.try_playback().is_none());
        assert!(
            channels.capture.len() <= queued_capture,
            "revoked capture cannot add queued work"
        );
        assert!(!gate.enable());
        runtime.stop();
        assert!(!controls.telemetry().running);
        assert!(AudioRuntime::start(&config, controls.for_operation(gate)).is_err());
    }

    #[test]
    fn hardware_free_pipeline_preserves_controls_and_bounded_queues() {
        let config = AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            ..Default::default()
        };
        let mut sender = LoopbackAudioHarness::new(config.clone()).unwrap();
        let mut receiver = LoopbackAudioHarness::new(config).unwrap();
        let start = Instant::now();
        let frame = AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        };
        sender.channels.push_capture(frame.clone());
        sender.tick(start);
        let encoded = sender.channels.try_encoded().unwrap();
        assert!(receiver.channels.push_remote("sender", encoded, start));
        receiver.tick(start + Duration::from_millis(40));
        assert!(!receiver.channels.try_playback().unwrap().is_silent());
        receiver
            .controls
            .set_audio_state(false, true, NoiseSuppressionMode::Off);
        receiver.tick(start + Duration::from_millis(60));
        assert!(receiver.channels.try_playback().is_none());
        sender
            .controls
            .set_audio_state(true, false, NoiseSuppressionMode::Off);
        sender.channels.push_capture(frame.clone());
        sender.tick(start + Duration::from_millis(20));
        assert!(sender.channels.try_encoded().is_none());
        assert!(!sender.controls.telemetry().microphone.speaking);
        for n in 0..100 {
            sender
                .controls
                .set_audio_state(false, false, NoiseSuppressionMode::Off);
            sender.channels.push_capture(frame.clone());
            sender.tick(start + Duration::from_millis(40 + n * 20));
        }
        assert!(sender.controls.telemetry().dropped_outgoing > 0);
        receiver.channels.remove_peer("sender");
        receiver.tick(start + Duration::from_secs(3));
        assert!(receiver.controls.telemetry().peers.is_empty());
    }

    #[test]
    fn smooths_capture_bursts_and_keeps_clock_aligned_through_mute() {
        let config = AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            dtx_enabled: false,
            ..Default::default()
        };
        let mut host = LoopbackAudioHarness::new(config).unwrap();
        let start = Instant::now();
        for level in [0.1, 0.2] {
            host.channels.push_capture(AudioFrame {
                samples: [level; FRAME_SAMPLES],
            });
        }
        let mut decoder = CodecKind::ImaAdpcm.create().unwrap();
        for n in 0..2 {
            host.tick(start + Duration::from_millis(n * 20));
            let packet = host
                .channels
                .try_encoded()
                .expect("ordinary capture bursts are retained");
            assert_eq!(packet.sequence, n as u16);
            assert_eq!(packet.timestamp, n as u32 * FRAME_SAMPLES as u32);
            let decoded = decoder.decode(&packet.payload).unwrap();
            assert!((decoded.samples[0] - (n + 1) as f32 * 0.1).abs() < 0.001);
        }
        host.controls
            .set_audio_state(true, false, NoiseSuppressionMode::Off);
        host.channels.push_capture(AudioFrame::default());
        host.tick(start + Duration::from_millis(40));
        assert!(host.channels.try_encoded().is_none());
        host.controls
            .set_audio_state(false, false, NoiseSuppressionMode::Off);
        host.channels.push_capture(AudioFrame::default());
        host.tick(start + Duration::from_millis(60));
        let resumed = host.channels.try_encoded().unwrap();
        assert_eq!(resumed.sequence, 3);
        assert_eq!(resumed.timestamp, 3 * FRAME_SAMPLES as u32);
        // A long stall must not replay a full six-frame hardware queue.
        for n in 0..10 {
            host.channels.push_capture(AudioFrame {
                samples: [n as f32 * 0.05; FRAME_SAMPLES],
            });
        }
        host.tick(start + Duration::from_millis(80));
        let fresh = decoder
            .decode(&host.channels.try_encoded().unwrap().payload)
            .unwrap();
        assert!((fresh.samples[0] - 0.4).abs() < 0.001);
    }

    #[test]
    fn dtx_suppresses_after_hangover_and_runtime_toggle_preserves_clocks() {
        let mut host = LoopbackAudioHarness::new(AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            ..Default::default()
        })
        .unwrap();
        let start = Instant::now();
        for n in 0..5 {
            host.channels.push_capture(AudioFrame::default());
            host.tick(start + Duration::from_millis(n * 20));
            assert!(host.channels.try_encoded().is_none());
        }
        assert_eq!(host.controls.telemetry().dtx_suppressed_frames, 5);
        host.channels.push_capture(AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        });
        host.tick(start + Duration::from_millis(100));
        let onset = host.channels.try_encoded().unwrap();
        assert_eq!(
            (onset.sequence, onset.timestamp),
            (5, 5 * FRAME_SAMPLES as u32)
        );
        for n in 6..16 {
            host.channels.push_capture(AudioFrame::default());
            host.tick(start + Duration::from_millis(n * 20));
            assert_eq!(host.channels.try_encoded().unwrap().sequence, n as u16);
            assert!(host.controls.telemetry().microphone.speaking);
        }
        for n in 16..26 {
            host.channels.push_capture(AudioFrame::default());
            host.tick(start + Duration::from_millis(n * 20));
            assert!(host.channels.try_encoded().is_none());
            assert!(!host.controls.telemetry().microphone.speaking);
        }
        assert_eq!(host.controls.telemetry().encoded_frames, 11);
        assert_eq!(host.controls.telemetry().dtx_suppressed_frames, 15);
        host.controls.set_dsp_options(false, false);
        host.channels.push_capture(AudioFrame::default());
        host.tick(start + Duration::from_millis(520));
        let silence = host.channels.try_encoded().unwrap();
        assert_eq!(
            (silence.sequence, silence.timestamp),
            (26, 26 * FRAME_SAMPLES as u32)
        );
        host.controls.set_dsp_options(false, true);
        host.channels.push_capture(AudioFrame::default());
        host.tick(start + Duration::from_millis(540));
        assert!(host.channels.try_encoded().is_none());
        host.channels.push_capture(AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        });
        host.tick(start + Duration::from_millis(560));
        let resumed = host.channels.try_encoded().unwrap();
        assert_eq!(
            (resumed.sequence, resumed.timestamp),
            (28, 28 * FRAME_SAMPLES as u32)
        );
        assert_eq!(host.controls.telemetry().encoded_frames, 13);
        assert_eq!(host.controls.telemetry().dtx_suppressed_frames, 16);
        assert_eq!(host.controls.telemetry().dropped_outgoing, 0);
    }

    #[test]
    fn dtx_suppressed_frames_advance_wrapping_sequence_and_timestamp() {
        let mut host = LoopbackAudioHarness::new(AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            ..Default::default()
        })
        .unwrap();
        host.processor.sequence = u16::MAX;
        host.processor.timestamp = u32::MAX - FRAME_SAMPLES as u32 + 1;
        let start = Instant::now();
        host.channels.push_capture(AudioFrame::default());
        host.tick(start);
        assert!(host.channels.try_encoded().is_none());
        host.channels.push_capture(AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        });
        host.tick(start + Duration::from_millis(20));
        let resumed = host.channels.try_encoded().unwrap();
        assert_eq!((resumed.sequence, resumed.timestamp), (0, 0));
        assert_eq!(host.controls.telemetry().dtx_suppressed_frames, 1);
    }

    #[test]
    fn dtx_receiver_recovers_from_short_and_long_gaps_without_decoder_errors() {
        let config = AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            ..Default::default()
        };
        let mut sender = LoopbackAudioHarness::new(config.clone()).unwrap();
        let mut receiver = LoopbackAudioHarness::new(config).unwrap();
        sender.processor.sequence = u16::MAX - 5;
        sender.processor.timestamp = u32::MAX - 5 * FRAME_SAMPLES as u32 + 1;
        let start = Instant::now();
        let mut last_rms = 0.0;
        for n in 0..172 {
            let silence = (20..32).contains(&n) || (52..152).contains(&n);
            let amplitude = if silence { 0.0 } else { 0.2 };
            let now = start + Duration::from_millis(n * 20);
            sender.channels.push_capture(AudioFrame {
                samples: [amplitude; FRAME_SAMPLES],
            });
            sender.tick(now);
            if let Some(packet) = sender.channels.try_encoded() {
                assert!(receiver.channels.push_remote("speaker", packet, now));
            }
            receiver.tick(now);
            last_rms = crate::dsp::rms(&receiver.channels.try_playback().unwrap().samples);
            if matches!(n, 19 | 51) {
                assert!((last_rms - 0.2).abs() < 0.002);
            }
            if n == 151 {
                assert_eq!(last_rms, 0.0, "long DTX becomes idle, not endless PLC");
            }
        }
        assert!(
            (last_rms - 0.2).abs() < 0.002,
            "new talkspurt decodes immediately after prebuffer"
        );
        let telemetry = receiver.controls.telemetry();
        let peer = &telemetry.peers["speaker"];
        assert_eq!(peer.decode_errors, 0);
        assert_eq!(peer.jitter.late, 0);
        assert!((2..=12).contains(&peer.jitter.concealed));
        assert_eq!(
            peer.jitter.received,
            sender.controls.telemetry().encoded_frames
        );
        assert_eq!(sender.controls.telemetry().dtx_suppressed_frames, 92);
    }

    #[test]
    fn default_agc_and_runtime_disable_are_reflected_in_telemetry() {
        let mut host = LoopbackAudioHarness::new(AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            ..Default::default()
        })
        .unwrap();
        let start = Instant::now();
        for n in 0..240 {
            host.channels.push_capture(AudioFrame {
                samples: [0.02; FRAME_SAMPLES],
            });
            host.tick(start + Duration::from_millis(n * 20));
            assert!(host.channels.try_encoded().is_some());
        }
        let meter = host.controls.telemetry();
        assert!(meter.agc_gain_db > 15.0);
        assert!((meter.microphone.dbfs + 18.0).abs() < 0.01);
        host.controls.set_dsp_options(false, false);
        host.channels.push_capture(AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        });
        host.tick(start + Duration::from_millis(4800));
        let packet = host.channels.try_encoded().unwrap();
        let output = CodecKind::ImaAdpcm
            .create()
            .unwrap()
            .decode(&packet.payload)
            .unwrap();
        assert!((output.samples[0] - 0.2).abs() < 0.001);
        assert_eq!(host.controls.telemetry().agc_gain_db, 0.0);
    }

    fn virtual_runtime(host: &LoopbackAudioHarness) -> AudioRuntime {
        // Drive the real processor manually, rather than depending on wall-clock
        // worker scheduling or native audio hardware during handoff assertions.
        AudioRuntime {
            channels: host.channels.clone(),
            stopped: Arc::new(AtomicBool::new(false)),
            worker: None,
            devices: None,
            active_selection: None,
            reference_id: None,
        }
    }

    #[test]
    fn rebind_preserves_controls_queues_wrapping_clocks_and_jitter_buffers() {
        let mut host = LoopbackAudioHarness::new(AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            dtx_enabled: false,
            ..Default::default()
        })
        .unwrap();
        let mut runtime = virtual_runtime(&host);
        let start = Instant::now();
        assert!(runtime.device_clock_snapshot().is_none());
        host.processor.sequence = u16::MAX;
        host.processor.timestamp = u32::MAX - FRAME_SAMPLES as u32 + 1;
        host.controls.set_peer_volume("remote", 163);
        host.channels.push_capture(AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        });
        let remote = EncodedAudioFrame {
            sequence: 50,
            timestamp: 50 * FRAME_SAMPLES as u32,
            codec: CodecKind::ImaAdpcm,
            payload: CodecKind::ImaAdpcm
                .create()
                .unwrap()
                .encode(&AudioFrame {
                    samples: [0.1; FRAME_SAMPLES],
                })
                .unwrap(),
        };
        assert!(host.channels.push_remote("remote", remote.clone(), start));
        host.tick(start);
        let jitter = host.processor.peers["remote"].jitter.stats();
        assert_eq!(jitter.buffered_frames, 1);
        let before = host.channels.try_encoded().unwrap();
        assert_eq!(
            (before.sequence, before.timestamp),
            (u16::MAX, u32::MAX - FRAME_SAMPLES as u32 + 1)
        );
        assert_eq!((host.processor.sequence, host.processor.timestamp), (0, 0));
        // Pending capture, incoming, playback and encoded frames must not be
        // flushed or consumed by an inactive replacement, even on open failure.
        host.channels.push_capture(AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        });
        assert!(host.channels.push_remote(
            "remote",
            EncodedAudioFrame {
                sequence: 51,
                timestamp: 51 * FRAME_SAMPLES as u32,
                ..remote
            },
            start + Duration::from_millis(20)
        ));
        let queues = (
            host.channels.capture.len(),
            host.channels.playback.len(),
            host.channels.incoming.len(),
            host.channels.encoded.len(),
        );
        host.controls
            .set_audio_state(true, true, NoiseSuppressionMode::RnNoise);
        host.controls.set_input_gain(175);
        host.controls.set_dsp_options(true, false);
        let controls = host.controls.state.read().unwrap().clone();
        let first = AudioDeviceSelection {
            input_device_id: Some("input:1:first".into()),
            output_device_id: Some("output:1:first".into()),
        };
        let second = AudioDeviceSelection {
            input_device_id: Some("input:2:second".into()),
            output_device_id: Some("output:2:second".into()),
        };
        let first_active = Arc::new(AtomicBool::new(false));
        runtime
            .rebind_devices_with(Some(first.clone()), |channels, selection| {
                assert_eq!(selection, first);
                assert!(Arc::ptr_eq(&channels.capture, &host.channels.capture));
                assert!(Arc::ptr_eq(&channels.controls.state, &host.controls.state));
                Ok(DeviceAudioStream::virtual_stream(first_active.clone()))
            })
            .unwrap();
        assert!(first_active.load(Ordering::Acquire));
        assert_eq!(runtime.active_device_selection(), Some(first.clone()));
        let first_clock = runtime.device_clock_snapshot().unwrap();
        assert_eq!(first_clock.input.observed_callbacks, 0);
        let result = runtime.rebind_devices_with(Some(second.clone()), |_, _| {
            assert!(
                first_active.load(Ordering::Acquire),
                "old I/O remains live while staging"
            );
            Err(AudioError::Device("output device disappeared".into()))
        });
        assert!(matches!(result, Err(AudioError::Device(_))));
        assert!(first_active.load(Ordering::Acquire));
        assert_eq!(runtime.device_clock_snapshot(), Some(first_clock));
        assert_eq!(runtime.active_device_selection(), Some(first));
        assert!(host
            .controls
            .telemetry()
            .last_device_error
            .unwrap()
            .contains("disappeared"));
        let second_active = Arc::new(AtomicBool::new(false));
        runtime
            .rebind_devices_with(Some(second.clone()), |_, _| {
                assert!(first_active.load(Ordering::Acquire));
                assert!(!second_active.load(Ordering::Acquire));
                Ok(DeviceAudioStream::virtual_stream(second_active.clone()))
            })
            .unwrap();
        assert!(!first_active.load(Ordering::Acquire));
        assert!(second_active.load(Ordering::Acquire));
        assert!(runtime.device_clock_snapshot().is_some());
        assert_eq!(runtime.active_device_selection(), Some(second));
        // The getter returns an owned snapshot, not a mutable alias.
        runtime.active_device_selection().unwrap().input_device_id = None;
        assert!(runtime
            .active_device_selection()
            .unwrap()
            .input_device_id
            .is_some());
        assert!(host.controls.telemetry().last_device_error.is_none());
        runtime.rebind_devices(None).unwrap();
        assert!(!second_active.load(Ordering::Acquire));
        assert_eq!(runtime.active_device_selection(), None);
        assert!(runtime.devices.is_none());
        assert!(runtime.device_clock_snapshot().is_none());
        assert_eq!(*host.controls.state.read().unwrap(), controls);
        assert!(host.controls.is_muted() && host.controls.is_deafened());
        assert_eq!((host.processor.sequence, host.processor.timestamp), (0, 0));
        assert_eq!(host.processor.peers["remote"].jitter.stats(), jitter);
        assert_eq!(host.processor.encoded_frames, 1);
        assert_eq!(
            queues,
            (
                host.channels.capture.len(),
                host.channels.playback.len(),
                host.channels.incoming.len(),
                host.channels.encoded.len(),
            )
        );
        host.controls
            .set_audio_state(false, false, NoiseSuppressionMode::Off);
        host.controls.set_dsp_options(false, false);
        host.tick(start + Duration::from_millis(20));
        assert!(
            host.channels.try_encoded().is_none(),
            "capture queued before mute cannot be relabelled after rebind/unmute"
        );
        assert_eq!(host.controls.telemetry().encoded_frames, 1);
        // Device handoff preserves queues and the clock, while the independent
        // transmit lineage retires old PCM. Only new capture may resume encode.
        host.channels.push_capture(AudioFrame {
            samples: [0.2; FRAME_SAMPLES],
        });
        host.tick(start + Duration::from_millis(40));
        let resumed = host.channels.try_encoded().unwrap();
        assert_eq!(
            (resumed.sequence, resumed.timestamp),
            (1, FRAME_SAMPLES as u32)
        );
        assert_eq!(host.controls.telemetry().encoded_frames, 2);
        assert_eq!(host.controls.telemetry().peers["remote"].jitter.received, 2);
        assert_eq!(
            host.controls.telemetry().peers["remote"].volume_percent,
            163
        );
        assert_eq!(host.controls.state.read().unwrap().gain_percent, 175);
        host.tick(start + Duration::from_millis(60));
        assert_eq!(
            (host.processor.sequence, host.processor.timestamp),
            (3, 3 * FRAME_SAMPLES as u32)
        );
    }

    #[test]
    fn rebind_rejects_nonexistent_ids_without_hardware_and_keeps_the_worker_alive() {
        fn next_packet(channels: &AudioChannels) -> EncodedAudioFrame {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if let Some(packet) = channels.try_encoded() {
                    return packet;
                }
                assert!(Instant::now() < deadline, "audio worker stopped encoding");
                thread::yield_now();
            }
        }
        let config = AudioPipelineConfig {
            noise_suppression: NoiseSuppressionMode::Off,
            agc_enabled: false,
            dtx_enabled: false,
            ..Default::default()
        };
        let controls = AudioControls::new(&config);
        controls.set_input_gain(137);
        controls.set_peer_volume("remote", 84);
        let expected_controls = controls.state.read().unwrap().clone();
        let mut runtime = AudioRuntime::start(&config, controls.clone()).unwrap();
        let channels = runtime.channels();
        channels.push_capture(AudioFrame::default());
        let before = next_packet(&channels);
        for selection in [
            AudioDeviceSelection {
                input_device_id: Some("nonexistent-input-device".into()),
                ..Default::default()
            },
            AudioDeviceSelection {
                output_device_id: Some("nonexistent-output-device".into()),
                ..Default::default()
            },
        ] {
            assert!(matches!(
                runtime.rebind_devices(Some(selection)),
                Err(AudioError::Device(_))
            ));
            assert_eq!(runtime.active_device_selection(), None);
            assert!(controls.telemetry().running);
            assert!(controls
                .telemetry()
                .last_device_error
                .unwrap()
                .contains("no longer exists"));
            assert_eq!(*controls.state.read().unwrap(), expected_controls);
        }
        runtime.rebind_devices(None).unwrap();
        assert!(controls.telemetry().last_device_error.is_none());
        assert!(Arc::ptr_eq(&runtime.channels().encoded, &channels.encoded));
        channels.push_capture(AudioFrame::default());
        let after = next_packet(&channels);
        let ticks = after.sequence.wrapping_sub(before.sequence);
        assert!(ticks > 0);
        assert_eq!(
            after.timestamp.wrapping_sub(before.timestamp),
            u32::from(ticks) * FRAME_SAMPLES as u32
        );
        runtime.stop();
        assert!(!controls.telemetry().running);
        assert_eq!(runtime.active_device_selection(), None);
        assert!(runtime
            .rebind_devices(Some(AudioDeviceSelection::default()))
            .is_err());
    }

    #[test]
    fn rebind_never_changes_the_exact_frontend_telemetry_schema() {
        let host = LoopbackAudioHarness::new(AudioPipelineConfig::default()).unwrap();
        let mut runtime = virtual_runtime(&host);
        let expected = serde_json::json!({
            "microphone": { "rms": 0.0, "dbfs": -120.0, "speaking": false },
            "peers": {}, "encoded_frames": 0, "dtx_suppressed_frames": 0,
            "agc_gain_db": 0.0, "dropped_outgoing": 0, "running": false,
            "last_device_error": null,
        });
        runtime
            .rebind_devices_with(Some(AudioDeviceSelection::default()), |_, _| {
                Ok(DeviceAudioStream::virtual_stream(Arc::new(
                    AtomicBool::new(false),
                )))
            })
            .unwrap();
        assert_eq!(
            serde_json::to_value(host.controls.telemetry()).unwrap(),
            expected
        );
        runtime.rebind_devices(None).unwrap();
        assert_eq!(
            serde_json::to_value(host.controls.telemetry()).unwrap(),
            expected
        );
    }

    #[test]
    fn legacy_telemetry_defaults_new_fields_to_zero() {
        let mut json = serde_json::to_value(AudioTelemetry::default()).unwrap();
        let fields = json.as_object_mut().unwrap();
        fields.remove("agc_gain_db");
        fields.remove("dtx_suppressed_frames");
        let legacy: AudioTelemetry = serde_json::from_value(json).unwrap();
        assert_eq!(legacy.agc_gain_db, 0.0);
        assert_eq!(legacy.dtx_suppressed_frames, 0);
    }

    #[test]
    fn rejects_unsupported_legacy_configuration_instead_of_misinterpreting_samples() {
        let config = AudioPipelineConfig {
            sample_rate_hz: 44_100,
            ..Default::default()
        };
        assert!(LoopbackAudioHarness::new(config).is_err());
    }
}

#[cfg(test)]
#[path = "device_clock_runtime_tests.rs"]
mod device_clock_runtime_tests;

#[cfg(test)]
#[path = "game_pipeline_tests.rs"]
mod game_pipeline_tests;

#[cfg(test)]
#[path = "pipeline_aec_tests.rs"]
mod pipeline_aec_tests;
