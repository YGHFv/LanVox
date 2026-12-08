//! Independent stereo game media. No microphone permission or wire marker is reused.
use crate::{AudioError, FRAME_SAMPLES};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Condvar, Mutex,
};
use std::thread::ThreadId;
use std::time::Instant;

pub const MAX_GAME_OPUS_PAYLOAD_BYTES: usize = 999;
#[derive(Clone, Debug, PartialEq)]
pub struct StereoAudioFrame {
    pub samples: [[f32; 2]; FRAME_SAMPLES],
}
impl Default for StereoAudioFrame {
    fn default() -> Self {
        Self {
            samples: [[0.0; 2]; FRAME_SAMPLES],
        }
    }
}

type Observer = Arc<dyn Fn() + Send + Sync>;
#[derive(Default)]
struct CloseState {
    observer: Option<Observer>,
    running: Option<ThreadId>,
    done: bool,
}
struct Source {
    closed: AtomicBool,
    state: Mutex<CloseState>,
    completed: Condvar,
}
#[derive(Clone)]
pub struct GameAudioSourceGate(Arc<Source>);
impl std::fmt::Debug for GameAudioSourceGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GameAudioSourceGate(<opaque>)")
    }
}
impl Default for GameAudioSourceGate {
    fn default() -> Self {
        Self::new()
    }
}
impl GameAudioSourceGate {
    pub fn new() -> Self {
        Self(Arc::new(Source {
            closed: AtomicBool::new(false),
            state: Mutex::new(CloseState::default()),
            completed: Condvar::new(),
        }))
    }
    pub fn is_current(&self) -> bool {
        !self.0.closed.load(Ordering::Acquire)
    }
    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn has_observer(&self) -> bool {
        self.0
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .observer
            .is_some()
    }
    pub fn stamp(&self) -> Option<GameAudioSourceStamp> {
        self.is_current()
            .then(|| GameAudioSourceStamp(self.clone()))
    }
    pub fn install_observer(&self, observer: Observer) -> Result<(), AudioError> {
        {
            let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            if state.observer.is_some() {
                return Err(AudioError::InvalidFrame(
                    "game source observer already installed",
                ));
            }
            state.observer = Some(observer);
        }
        if !self.is_current() {
            self.close();
        }
        Ok(())
    }
    pub fn close(&self) {
        self.0.closed.store(true, Ordering::Release);
        let current = std::thread::current().id();
        let observer = {
            let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if state.done || state.running == Some(current) {
                    return;
                }
                if state.running.is_some() {
                    state = self
                        .0
                        .completed
                        .wait(state)
                        .unwrap_or_else(|p| p.into_inner());
                    continue;
                }
                let Some(observer) = state.observer.clone() else {
                    return;
                };
                state.running = Some(current);
                break observer;
            }
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| observer()));
        let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
        state.running = None;
        state.done = true;
        self.0.completed.notify_all();
    }
}
#[derive(Clone, Debug)]
pub struct GameAudioSourceStamp(GameAudioSourceGate);
impl PartialEq for GameAudioSourceStamp {
    fn eq(&self, other: &Self) -> bool {
        self.same_source(other)
    }
}
impl Eq for GameAudioSourceStamp {}
impl GameAudioSourceStamp {
    pub fn is_current(&self) -> bool {
        self.0.is_current()
    }
    pub fn same_source(&self, other: &Self) -> bool {
        self.0.same_source(&other.0)
    }
    pub fn frame(&self, frame: StereoAudioFrame, timestamp: u32) -> Option<StampedGameAudioFrame> {
        self.is_current().then(|| StampedGameAudioFrame {
            frame,
            timestamp,
            stamp: self.clone(),
            discontinuity: false,
        })
    }
}
#[derive(Clone, Debug)]
pub struct StampedGameAudioFrame {
    frame: StereoAudioFrame,
    timestamp: u32,
    stamp: GameAudioSourceStamp,
    #[cfg_attr(not(feature = "opus-game-audio"), allow(dead_code))]
    discontinuity: bool,
}
impl StampedGameAudioFrame {
    #[cfg(any(windows, test))]
    pub(crate) fn mark_discontinuity(&mut self) {
        self.discontinuity = true;
    }
    #[cfg(test)]
    pub(crate) fn has_discontinuity(&self) -> bool {
        self.discontinuity
    }
    pub fn frame(&self) -> &StereoAudioFrame {
        &self.frame
    }
    pub fn timestamp(&self) -> u32 {
        self.timestamp
    }
    pub fn source_stamp(&self) -> &GameAudioSourceStamp {
        &self.stamp
    }
}
#[derive(Clone, Debug)]
pub struct EncodedGameAudioFrame {
    pub sequence: u16,
    pub frame_id: u32,
    pub timestamp: u32,
    pub payload: Vec<u8>,
}
#[derive(Clone, Debug)]
pub struct AuthorizedGameAudio {
    frame: EncodedGameAudioFrame,
    stamp: GameAudioSourceStamp,
}
impl AuthorizedGameAudio {
    pub fn frame(&self) -> &EncodedGameAudioFrame {
        &self.frame
    }
    pub fn source_stamp(&self) -> &GameAudioSourceStamp {
        &self.stamp
    }
    pub fn is_current(&self) -> bool {
        self.stamp.is_current()
    }
}
#[derive(Clone, Debug)]
pub struct GameAudioReceiveSource {
    closed: Arc<AtomicBool>,
    connection: Arc<AtomicBool>,
}
#[derive(Clone, Debug)]
pub struct GameAudioReceiveController {
    closed: Arc<AtomicBool>,
}
impl GameAudioReceiveController {
    pub fn revoke(&self) {
        self.closed.store(true, Ordering::Release);
    }
}
impl GameAudioReceiveSource {
    pub fn new(connection_finished: Arc<AtomicBool>) -> (GameAudioReceiveController, Self) {
        let closed = Arc::new(AtomicBool::new(false));
        (
            GameAudioReceiveController {
                closed: closed.clone(),
            },
            Self {
                closed,
                connection: connection_finished,
            },
        )
    }
    pub fn is_current(&self) -> bool {
        !self.closed.load(Ordering::Acquire) && !self.connection.load(Ordering::Acquire)
    }
    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.closed, &other.closed) && Arc::ptr_eq(&self.connection, &other.connection)
    }
    pub(crate) fn retire(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

pub struct GameAudioOpusCodec {
    #[cfg(feature = "opus-game-audio")]
    encoder: opus::Encoder,
    #[cfg(feature = "opus-game-audio")]
    decoder: opus::Decoder,
    #[cfg(feature = "opus-game-audio")]
    bitrate: u32,
    #[cfg(feature = "opus-game-audio")]
    source: Option<GameAudioSourceStamp>,
    #[cfg(feature = "opus-game-audio")]
    sequence: u32,
    #[cfg(feature = "opus-game-audio")]
    last_timestamp: Option<u32>,
    losses: u8,
}
impl GameAudioOpusCodec {
    pub fn new(kbps: u32) -> Result<Self, AudioError> {
        if !(64..=192).contains(&kbps) {
            return Err(AudioError::InvalidFrame(
                "game bitrate must be 64..192 kbps",
            ));
        }
        #[cfg(feature = "opus-game-audio")]
        {
            let fail = |_| AudioError::Codec("game Opus initialization failed");
            let mut encoder =
                opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio)
                    .map_err(fail)?;
            encoder
                .set_bitrate(opus::Bitrate::Bits((kbps * 1000) as i32))
                .map_err(fail)?;
            encoder
                .set_force_channels(Some(opus::Channels::Stereo))
                .map_err(fail)?;
            encoder.set_vbr(true).map_err(fail)?;
            encoder.set_vbr_constraint(true).map_err(fail)?;
            encoder.set_complexity(5).map_err(fail)?;
            encoder.set_inband_fec(false).map_err(fail)?;
            encoder.set_dtx(false).map_err(fail)?;
            let decoder = opus::Decoder::new(48_000, opus::Channels::Stereo).map_err(fail)?;
            Ok(Self {
                encoder,
                decoder,
                bitrate: kbps,
                source: None,
                sequence: 0,
                last_timestamp: None,
                losses: 0,
            })
        }
        #[cfg(not(feature = "opus-game-audio"))]
        {
            Err(AudioError::Codec("game Opus unavailable"))
        }
    }
    pub fn validate_payload(payload: &[u8]) -> Result<(), AudioError> {
        if !(1..=MAX_GAME_OPUS_PAYLOAD_BYTES).contains(&payload.len()) {
            return Err(AudioError::InvalidFrame("invalid game Opus length"));
        }
        #[cfg(feature = "opus-game-audio")]
        {
            let fail = |_| AudioError::InvalidFrame("invalid stereo 20 ms game Opus packet");
            opus::packet::parse(payload).map_err(fail)?;
            if opus::packet::get_nb_channels(payload).map_err(fail)? != opus::Channels::Stereo
                || opus::packet::get_nb_samples(payload, 48_000).map_err(fail)? != FRAME_SAMPLES
            {
                return Err(AudioError::InvalidFrame(
                    "invalid stereo 20 ms game Opus packet",
                ));
            }
            Ok(())
        }
        #[cfg(not(feature = "opus-game-audio"))]
        {
            Err(AudioError::Codec("game Opus unavailable"))
        }
    }
    pub fn encode(
        &mut self,
        frame: &StampedGameAudioFrame,
    ) -> Result<AuthorizedGameAudio, AudioError> {
        if !frame.stamp.is_current() {
            return Err(AudioError::InvalidFrame("retired game source"));
        }
        #[cfg(feature = "opus-game-audio")]
        {
            if self
                .source
                .as_ref()
                .is_none_or(|s| !s.same_source(&frame.stamp))
            {
                *self = Self::new(self.bitrate)?;
                self.source = Some(frame.stamp.clone());
            }
            if frame.discontinuity
                || self
                    .last_timestamp
                    .is_some_and(|previous| frame.timestamp.wrapping_sub(previous) != 960)
            {
                let sequence = self.sequence;
                *self = Self::new(self.bitrate)?;
                self.sequence = sequence;
                self.source = Some(frame.stamp.clone());
            }
            self.last_timestamp = Some(frame.timestamp);
            let pcm: Vec<f32> = frame
                .frame
                .samples
                .iter()
                .flat_map(|pair| {
                    pair.iter().map(|s| {
                        if s.is_finite() {
                            s.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        }
                    })
                })
                .collect();
            let mut payload = vec![0; MAX_GAME_OPUS_PAYLOAD_BYTES];
            let len = self
                .encoder
                .encode_float(&pcm, &mut payload)
                .map_err(|_| AudioError::Codec("game Opus encode failed"))?;
            payload.truncate(len);
            Self::validate_payload(&payload)?;
            if !frame.stamp.is_current() {
                return Err(AudioError::InvalidFrame("retired game source"));
            }
            let id = self.sequence;
            self.sequence = self.sequence.wrapping_add(1);
            Ok(AuthorizedGameAudio {
                frame: EncodedGameAudioFrame {
                    sequence: id as u16,
                    frame_id: id,
                    timestamp: frame.timestamp,
                    payload,
                },
                stamp: frame.stamp.clone(),
            })
        }
        #[cfg(not(feature = "opus-game-audio"))]
        {
            Err(AudioError::Codec("game Opus unavailable"))
        }
    }
    pub fn decode(&mut self, payload: &[u8]) -> Result<StereoAudioFrame, AudioError> {
        Self::validate_payload(payload)?;
        #[cfg(feature = "opus-game-audio")]
        {
            let mut pcm = [0.0; FRAME_SAMPLES * 2];
            if self
                .decoder
                .decode_float(payload, &mut pcm, false)
                .map_err(|_| AudioError::Codec("game Opus decode failed"))?
                != FRAME_SAMPLES
            {
                return Err(AudioError::InvalidFrame("game decode duration"));
            }
            self.losses = 0;
            Ok(StereoAudioFrame {
                samples: std::array::from_fn(|n| [clean(pcm[n * 2]), clean(pcm[n * 2 + 1])]),
            })
        }
        #[cfg(not(feature = "opus-game-audio"))]
        {
            Err(AudioError::Codec("game Opus unavailable"))
        }
    }
    pub fn plc(&mut self) -> StereoAudioFrame {
        self.losses = self.losses.saturating_add(1);
        #[cfg(feature = "opus-game-audio")]
        {
            if self.losses <= 6 {
                let mut pcm = [0.0; FRAME_SAMPLES * 2];
                if self.decoder.decode_float(&[], &mut pcm, false).ok() == Some(FRAME_SAMPLES) {
                    let gain = 0.8_f32.powi(self.losses.into());
                    return StereoAudioFrame {
                        samples: std::array::from_fn(|n| {
                            [clean(pcm[n * 2]) * gain, clean(pcm[n * 2 + 1]) * gain]
                        }),
                    };
                }
            }
        }
        StereoAudioFrame::default()
    }
}
#[cfg(feature = "opus-game-audio")]
fn clean(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

pub(crate) struct RemoteGameFrame {
    pub peer: String,
    pub frame: EncodedGameAudioFrame,
    pub arrival: Instant,
    pub source: GameAudioReceiveSource,
    pub revision: u64,
    pub counters: Arc<GameCounters>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_close_is_synchronous_late_reentrant_and_never_relabels_old_pcm() {
        let gate = GameAudioSourceGate::new();
        let old = gate.stamp().unwrap();
        let callback_gate = gate.clone();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        gate.install_observer(Arc::new(move || {
            callback_gate.close();
            count.fetch_add(1, Ordering::Relaxed);
        }))
        .unwrap();
        gate.close();
        gate.close();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(gate.stamp().is_none());
        assert!(old.frame(StereoAudioFrame::default(), 0).is_none());
        let late = GameAudioSourceGate::new();
        late.close();
        let count = calls.clone();
        late.install_observer(Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        }))
        .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
    #[test]
    fn concurrent_close_waits_for_observer_completion_and_panic_does_not_strand_waiters() {
        let gate = GameAudioSourceGate::new();
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let callback_barrier = barrier.clone();
        gate.install_observer(Arc::new(move || {
            entered_tx.send(()).unwrap();
            callback_barrier.wait();
            panic!("injected");
        }))
        .unwrap();
        let first = gate.clone();
        let first = std::thread::spawn(move || first.close());
        entered.recv().unwrap();
        let (done_tx, done) = std::sync::mpsc::channel();
        let second = gate.clone();
        let second = std::thread::spawn(move || {
            second.close();
            done_tx.send(()).unwrap();
        });
        assert!(done.try_recv().is_err());
        barrier.wait();
        first.join().unwrap();
        second.join().unwrap();
        done.recv().unwrap();
        assert!(!gate.is_current());
    }
    #[test]
    fn receive_retirement_is_exact_and_also_observes_connection_lifetime() {
        let finished = Arc::new(AtomicBool::new(false));
        let (old, source) = GameAudioReceiveSource::new(finished.clone());
        let (_, next) = GameAudioReceiveSource::new(finished.clone());
        old.revoke();
        assert!(!source.is_current());
        assert!(next.is_current());
        finished.store(true, Ordering::Release);
        assert!(!next.is_current());
    }
    #[cfg(feature = "opus-game-audio")]
    #[test]
    fn explicit_discontinuity_resets_real_opus_prediction_without_rewriting_clock_or_serial() {
        let gate = GameAudioSourceGate::new();
        let stamp = gate.stamp().unwrap();
        let tone = StereoAudioFrame {
            samples: std::array::from_fn(|n| {
                [
                    0.3 * (std::f32::consts::TAU * 400.0 * n as f32 / 48_000.0).sin(),
                    0.2 * (std::f32::consts::TAU * 800.0 * n as f32 / 48_000.0).sin(),
                ]
            }),
        };
        let mut encoder = GameAudioOpusCodec::new(128).unwrap();
        for n in 0..8 {
            encoder
                .encode(&stamp.frame(tone.clone(), n * 960).unwrap())
                .unwrap();
        }
        // The timestamps remain exactly contiguous, so only the explicit mark
        // can cause the prediction reset. Comparison exercises real libopus.
        let mut next = stamp.frame(StereoAudioFrame::default(), 8 * 960).unwrap();
        assert!(!next.has_discontinuity());
        next.mark_discontinuity();
        let reset = encoder.encode(&next).unwrap();
        let mut clean = GameAudioOpusCodec::new(128).unwrap();
        let expected = clean.encode(&next).unwrap();
        assert_eq!(reset.frame.payload, expected.frame.payload);
        assert_eq!(reset.frame.frame_id, 8);
        assert_eq!(reset.frame.sequence, 8);
        assert_eq!(reset.frame.timestamp, 8 * 960);
        assert!(reset.source_stamp().same_source(&stamp));
        // The mark is scoped to that block. The following ordinary block uses
        // the new prediction history and keeps the original sequence lineage.
        let next = stamp.frame(tone, 9 * 960).unwrap();
        let reset = encoder.encode(&next).unwrap();
        let expected = clean.encode(&next).unwrap();
        assert_eq!(reset.frame.payload, expected.frame.payload);
        assert_eq!(reset.frame.frame_id, 9);
    }
    #[cfg(feature = "opus-game-audio")]
    #[test]
    fn real_stereo_codec_profile_separates_channels_and_resets_prediction_on_source_and_gap() {
        fn energy(frame: &StereoAudioFrame, channel: usize, freq: f32) -> f32 {
            let (mut sin, mut cos) = (0.0, 0.0);
            for (n, pair) in frame.samples.iter().enumerate() {
                let phase = std::f32::consts::TAU * freq * n as f32 / 48000.0;
                sin += pair[channel] * phase.sin();
                cos += pair[channel] * phase.cos();
            }
            sin * sin + cos * cos
        }
        let gate = GameAudioSourceGate::new();
        let stamp = gate.stamp().unwrap();
        let pcm = StereoAudioFrame {
            samples: std::array::from_fn(|n| {
                [
                    0.3 * (std::f32::consts::TAU * 400.0 * n as f32 / 48000.0).sin(),
                    0.3 * (std::f32::consts::TAU * 800.0 * n as f32 / 48000.0).sin(),
                ]
            }),
        };
        let mut encoder = GameAudioOpusCodec::new(128).unwrap();
        let mut decoder = GameAudioOpusCodec::new(128).unwrap();
        let mut out = StereoAudioFrame::default();
        let mut last = None;
        for n in 0..8 {
            let packet = encoder
                .encode(&stamp.frame(pcm.clone(), n * 960).unwrap())
                .unwrap();
            assert!(packet.frame.payload.len() <= 999);
            assert_eq!(packet.frame.sequence, n as u16);
            out = decoder.decode(&packet.frame.payload).unwrap();
            last = Some(packet);
        }
        assert!(energy(&out, 0, 400.0) > energy(&out, 0, 800.0) * 10.0);
        assert!(energy(&out, 1, 800.0) > energy(&out, 1, 400.0) * 10.0);
        assert!(GameAudioOpusCodec::validate_payload(&vec![0; 1000]).is_err());
        let mut mono =
            opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Audio).unwrap();
        let mut bytes = [0; 999];
        let size = mono.encode_float(&[0.1; 960], &mut bytes).unwrap();
        assert!(GameAudioOpusCodec::validate_payload(&bytes[..size]).is_err());
        let mut wrong =
            opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio).unwrap();
        wrong
            .set_force_channels(Some(opus::Channels::Stereo))
            .unwrap();
        let size = wrong.encode_float(&[0.1; 1920 * 2], &mut bytes).unwrap();
        assert!(GameAudioOpusCodec::validate_payload(&bytes[..size]).is_err());
        let fresh = GameAudioSourceGate::new();
        let silence = fresh
            .stamp()
            .unwrap()
            .frame(StereoAudioFrame::default(), 0)
            .unwrap();
        let reset = encoder.encode(&silence).unwrap();
        let clean = GameAudioOpusCodec::new(128)
            .unwrap()
            .encode(&silence)
            .unwrap();
        assert_eq!(reset.frame.payload, clean.frame.payload);
        let gap = fresh
            .stamp()
            .unwrap()
            .frame(StereoAudioFrame::default(), 960 * 10)
            .unwrap();
        let reset = encoder.encode(&gap).unwrap();
        let clean = GameAudioOpusCodec::new(128).unwrap().encode(&gap).unwrap();
        assert_eq!(reset.frame.payload, clean.frame.payload);
        gate.close();
        assert!(!last.unwrap().is_current());
        assert!(encoder
            .encode(
                &stamp
                    .frame(pcm, 0)
                    .unwrap_or_else(|| StampedGameAudioFrame {
                        frame: StereoAudioFrame::default(),
                        timestamp: 0,
                        stamp,
                        discontinuity: false,
                    })
            )
            .is_err());
    }
}

/// Cumulative local pipeline evidence. Rendered means accepted by the stereo
/// consumer/cursor, not an acknowledgment from an acoustic output device.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct GameAudioPeerStats {
    pub peer_id: String,
    pub received_packets: u64,
    pub decoded_frames: u64,
    pub rendered_frames: u64,
}
#[derive(Default)]
pub(crate) struct GameCounters {
    pub received: AtomicU64,
    pub decoded: AtomicU64,
    pub rendered: AtomicU64,
}
