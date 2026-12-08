//! Bounded, passive sender observations. No receiver delivery or bandwidth is
//! inferred from QUIC admission, generated UDP bytes, or received ACK frames.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use lanvox_transport::MediaSendObservation;
use lanvox_video::{VideoNetworkFeedback, VideoNetworkStatus};

pub(crate) const FEEDBACK_TTL: Duration = Duration::from_millis(1500);
const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
const SAMPLE_GAP: Duration = Duration::from_millis(750);
const WINDOW: Duration = Duration::from_secs(1);
const MAX_PEERS: usize = 64;

pub(crate) struct Observation<T> {
    pub peer_id: String,
    pub connection: T,
    pub observed_at: Instant,
    // sent, lost, congestion, UDP bytes, ACK frames, full events,
    // admitted Video/Fec packets and bytes. None are receiver acknowledgments.
    pub counters: [u64; 8],
    pub rtt: Option<Duration>,
    pub oldest_pending_age: Option<Duration>,
    pub buffer_blocked: bool,
}

impl Observation<lanvox_transport::MediaConnectionToken> {
    pub fn from_transport(peer_id: String, raw: MediaSendObservation) -> Self {
        Self {
            peer_id,
            connection: raw.connection,
            observed_at: raw.observed_at,
            counters: [
                raw.quic_sent_packets,
                raw.quic_lost_packets,
                raw.quic_congestion_events,
                raw.quic_tx_udp_bytes,
                raw.received_ack_frames,
                raw.video_queue_full_events,
                raw.video_quic_accepted_packets,
                raw.video_quic_accepted_bytes,
            ],
            rtt: raw.quic_rtt,
            oldest_pending_age: raw.oldest_pending_age,
            buffer_blocked: raw.pending_packets > 0 && raw.quic_datagram_buffer_available == 0,
        }
    }
}

struct Baseline<T> {
    token: T,
    at: Instant,
    counters: [u64; 8],
    activity: [bool; 5],
    aged_samples: u8,
    blocked_samples: u8,
}

pub(crate) struct FeedbackAggregator<T> {
    baselines: BTreeMap<String, Baseline<T>>,
    window_start: Option<Instant>,
    last_sample: Option<Instant>,
    unknown: bool,
    pressure: bool,
    max_rtt_ms: u32,
    loss_ratio: f32,
}

impl<T> Default for FeedbackAggregator<T> {
    fn default() -> Self {
        Self {
            baselines: BTreeMap::new(),
            window_start: None,
            last_sample: None,
            unknown: false,
            pressure: false,
            max_rtt_ms: 0,
            loss_ratio: 0.0,
        }
    }
}

impl<T: Eq + Clone> FeedbackAggregator<T> {
    pub(crate) fn mark_unknown(&mut self) {
        self.unknown = true;
    }

    /// None means the authenticated connection set changed during collection,
    /// or a current connection had no usable observation. Never treat it as an
    /// empty, healthy mesh. Callers revalidate under the connection-set lock.
    pub(crate) fn sample(
        &mut self,
        now: Instant,
        peers: Option<Vec<Observation<T>>>,
    ) -> Option<VideoNetworkFeedback> {
        if let Some(last) = self.last_sample {
            let Some(elapsed) = now.checked_duration_since(last) else {
                *self = Self::default();
                return None;
            };
            if elapsed < SAMPLE_INTERVAL {
                return None;
            }
            if elapsed > SAMPLE_GAP {
                // A late driver cannot extrapolate activity across its absence.
                self.baselines.clear();
                self.unknown = true;
            }
        }
        self.last_sample = Some(now);
        let initial = self.window_start.is_none();
        let start = *self.window_start.get_or_insert(now);
        match peers {
            None => {
                self.unknown = true;
                self.baselines.clear();
            }
            Some(peers) => {
                if peers.is_empty() || peers.len() > MAX_PEERS {
                    self.unknown = true;
                }
                let live: BTreeSet<_> = peers
                    .iter()
                    .take(MAX_PEERS)
                    .map(|peer| peer.peer_id.clone())
                    .collect();
                if live.len() != peers.len().min(MAX_PEERS)
                    || self.baselines.keys().any(|id| !live.contains(id))
                {
                    self.unknown = true;
                }
                self.baselines.retain(|id, _| live.contains(id));
                // More than 64 peers cannot permit recovery. Inspect pressure
                // without retaining an unbounded baseline table.
                for peer in peers.into_iter().take(MAX_PEERS) {
                    self.observe(now, peer);
                }
            }
        }
        if !initial && now.duration_since(start) < WINDOW {
            return None;
        }
        let clean = !self.unknown
            && !self.baselines.is_empty()
            && self
                .baselines
                .values()
                .all(|baseline| baseline.activity.iter().all(|active| *active));
        let status = if initial {
            VideoNetworkStatus::Unknown
        } else if self.pressure {
            VideoNetworkStatus::Congested {
                // Zero explicitly means unavailable; it is never clean RTT.
                rtt_ms: self.max_rtt_ms,
                loss_ratio: self.loss_ratio.max(0.03),
            }
        } else if clean && self.max_rtt_ms > 0 {
            VideoNetworkStatus::CleanActivity {
                rtt_ms: self.max_rtt_ms,
            }
        } else {
            VideoNetworkStatus::Unknown
        };
        self.window_start = Some(now);
        self.unknown = false;
        self.pressure = false;
        self.max_rtt_ms = 0;
        self.loss_ratio = 0.0;
        for baseline in self.baselines.values_mut() {
            baseline.activity = [false; 5];
        }
        Some(VideoNetworkFeedback {
            observed_at: now,
            status,
        })
    }

    fn observe(&mut self, now: Instant, peer: Observation<T>) {
        let fresh = now
            .checked_duration_since(peer.observed_at)
            .is_some_and(|age| age <= SAMPLE_GAP);
        if !fresh {
            self.unknown = true;
            self.baselines.remove(&peer.peer_id);
            return;
        }
        let rtt_ms = peer.rtt.filter(|rtt| !rtt.is_zero()).map(|rtt| {
            // Submillisecond measured RTT rounds up, never to unknown zero.
            rtt.as_millis().clamp(1, u32::MAX as u128) as u32
        });
        if let Some(rtt) = rtt_ms {
            self.max_rtt_ms = self.max_rtt_ms.max(rtt);
            self.pressure |= rtt >= 250;
        } else {
            self.unknown = true;
        }
        let aged = peer
            .oldest_pending_age
            .is_some_and(|age| age >= Duration::from_millis(200));
        let previous = self.baselines.remove(&peer.peer_id);
        let valid = previous.as_ref().is_some_and(|previous| {
            previous.token == peer.connection
                && peer
                    .observed_at
                    .checked_duration_since(previous.at)
                    .is_some_and(|elapsed| !elapsed.is_zero() && elapsed <= SAMPLE_GAP)
                && previous
                    .counters
                    .iter()
                    .zip(peer.counters)
                    .all(|(old, current)| current >= *old && current != u64::MAX)
        });
        let mut activity = [false; 5];
        let mut aged_samples = u8::from(aged);
        let mut blocked_samples = u8::from(peer.buffer_blocked);
        if valid {
            let previous = previous.as_ref().expect("validated baseline");
            let deltas: [u64; 8] = std::array::from_fn(|i| peer.counters[i] - previous.counters[i]);
            activity = previous.activity;
            for (index, counter) in [0, 3, 4, 6, 7].into_iter().enumerate() {
                activity[index] |= deltas[counter] > 0;
            }
            if deltas[1] > 0 {
                self.pressure = true;
                let ratio = if deltas[0] == 0 {
                    1.0
                } else {
                    (deltas[1] as f64 / deltas[0] as f64).clamp(0.0, 1.0) as f32
                };
                self.loss_ratio = self.loss_ratio.max(ratio);
            }
            self.pressure |= deltas[2] > 0 || deltas[5] > 0;
            if aged {
                aged_samples = previous.aged_samples.saturating_add(1);
                self.pressure |= aged_samples >= 2;
            }
            if peer.buffer_blocked {
                blocked_samples = previous.blocked_samples.saturating_add(1);
                self.pressure |= blocked_samples >= 2;
            }
        } else {
            self.unknown = true;
        }
        self.baselines.insert(
            peer.peer_id,
            Baseline {
                token: peer.connection,
                at: peer.observed_at,
                counters: peer.counters,
                activity,
                aged_samples,
                blocked_samples,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(id: &str, token: u8, at: Instant, count: u64) -> Observation<u8> {
        Observation {
            peer_id: id.into(),
            connection: token,
            observed_at: at,
            counters: [count, 0, 0, count * 100, count, 0, count, count * 80],
            rtt: Some(Duration::from_millis(20)),
            oldest_pending_age: None,
            buffer_blocked: false,
        }
    }

    fn run_window(
        tracker: &mut FeedbackAggregator<u8>,
        start: Instant,
        first: u64,
        mut peers: impl FnMut(Instant, u64) -> Vec<Observation<u8>>,
    ) -> VideoNetworkStatus {
        let mut result = None;
        for step in 1..=4 {
            let at = start + Duration::from_millis(step * 250);
            result = tracker.sample(at, Some(peers(at, first + step)));
        }
        result.expect("one bounded decision per second").status
    }

    #[test]
    fn activity_requires_each_peer_and_each_counter_and_never_multiplies_pressure() {
        let start = Instant::now();
        let mut tracker = FeedbackAggregator::default();
        assert_eq!(
            tracker
                .sample(start, Some(vec![observation("a", 1, start, 0)]))
                .unwrap()
                .status,
            VideoNetworkStatus::Unknown
        );
        assert_eq!(
            run_window(&mut tracker, start, 0, |at, n| vec![observation(
                "a", 1, at, n
            )]),
            VideoNetworkStatus::CleanActivity { rtt_ms: 20 },
            "only a complete window after initial baseline permits activity"
        );
        let second = start + WINDOW;
        assert_eq!(
            run_window(&mut tracker, second, 4, |at, n| vec![observation(
                "a", 1, at, n
            )]),
            VideoNetworkStatus::CleanActivity { rtt_ms: 20 }
        );
        assert_eq!(
            run_window(&mut tracker, second + WINDOW, 8, |at, n| {
                let mut peer = observation("a", 1, at, n);
                peer.counters[4] = 8; // Sending without ACK-frame progress.
                vec![peer]
            }),
            VideoNetworkStatus::Unknown
        );
        let status = run_window(&mut tracker, second + WINDOW * 2, 12, |at, n| {
            let mut peer = observation("a", 1, at, n);
            peer.counters[0] = 12;
            peer.counters[1] = n - 12; // Loss while no new packets were sent.
            peer.rtt = None;
            vec![peer, observation("new-unknown", 2, at, n)]
        });
        assert_eq!(
            status,
            VideoNetworkStatus::Congested {
                rtt_ms: 20,
                loss_ratio: 1.0
            }
        );
        assert!(tracker.sample(second + WINDOW * 3, Some(vec![])).is_none());
    }

    #[test]
    fn queue_age_needs_two_samples_and_pressure_survives_unknown_other_peer() {
        let start = Instant::now();
        let mut tracker = FeedbackAggregator::default();
        tracker.sample(start, Some(vec![observation("a", 1, start, 0)]));
        let status = run_window(&mut tracker, start, 0, |at, n| {
            let mut peer = observation("a", 1, at, n);
            peer.oldest_pending_age = Some(Duration::from_millis(200));
            peer.rtt = None;
            vec![peer]
        });
        assert_eq!(
            status,
            VideoNetworkStatus::Congested {
                rtt_ms: 0,
                loss_ratio: 0.03
            }
        );
        let status = run_window(&mut tracker, start + WINDOW, 4, |at, n| {
            let mut peer = observation("a", 1, at, n);
            // A single transient aged sample is not sustained pressure.
            if n == 6 {
                peer.oldest_pending_age = Some(Duration::from_millis(200));
            }
            peer.rtt = None;
            vec![peer]
        });
        assert_eq!(status, VideoNetworkStatus::Unknown);
    }

    #[test]
    fn reconnect_counter_reset_driver_gap_and_overflow_block_recovery() {
        let start = Instant::now();
        let mut tracker = FeedbackAggregator::default();
        tracker.sample(start, Some(vec![observation("a", 1, start, 0)]));
        run_window(&mut tracker, start, 0, |at, n| {
            vec![observation("a", 1, at, n)]
        });
        for (index, token, reset) in [(0, 2, false), (1, 2, true), (2, 2, false)] {
            let status = run_window(&mut tracker, start + WINDOW * (index + 1), 4, |at, n| {
                let mut peer = observation("a", token, at, n);
                if reset {
                    peer.counters[0] = 0;
                }
                if index == 2 {
                    peer.counters[7] = u64::MAX;
                }
                vec![peer]
            });
            assert_eq!(status, VideoNetworkStatus::Unknown);
        }
        let late = start + Duration::from_secs(6);
        assert_eq!(
            tracker
                .sample(late, Some(vec![observation("a", 2, late, 100)]))
                .unwrap()
                .status,
            VideoNetworkStatus::Unknown
        );
        assert!(tracker.baselines.len() <= MAX_PEERS);
    }

    #[test]
    fn sustained_datagram_buffer_blocking_and_unknown_peer_are_not_clean() {
        let start = Instant::now();
        let mut tracker = FeedbackAggregator::default();
        tracker.sample(start, Some(vec![observation("a", 1, start, 0)]));
        let once = run_window(&mut tracker, start, 0, |at, n| {
            let mut peer = observation("a", 1, at, n);
            peer.buffer_blocked = n == 2;
            vec![peer]
        });
        assert_eq!(once, VideoNetworkStatus::CleanActivity { rtt_ms: 20 });
        let sustained = run_window(&mut tracker, start + WINDOW, 4, |at, n| {
            let mut peer = observation("a", 1, at, n);
            peer.buffer_blocked = true;
            let mut unknown = observation("unknown", 2, at, n);
            unknown.rtt = None;
            vec![peer, unknown]
        });
        assert_eq!(
            sustained,
            VideoNetworkStatus::Congested {
                rtt_ms: 20,
                loss_ratio: 0.03
            }
        );
        let no_ack_peer = run_window(&mut tracker, start + WINDOW * 2, 8, |at, n| {
            let a = observation("a", 1, at, n);
            let mut b = observation("unknown", 2, at, n);
            b.counters[4] = 8;
            vec![a, b]
        });
        assert_eq!(
            no_ack_peer,
            VideoNetworkStatus::Unknown,
            "one active peer cannot mask another peer without ACK-frame progress"
        );
    }

    #[test]
    fn more_than_64_peers_never_grows_and_high_rtt_is_real_pressure() {
        let start = Instant::now();
        let mut tracker = FeedbackAggregator::default();
        tracker.sample(
            start,
            Some(
                (0..65)
                    .map(|id| observation(&id.to_string(), 1, start, 0))
                    .collect(),
            ),
        );
        let status = run_window(&mut tracker, start, 0, |at, n| {
            (0..65)
                .map(|id| observation(&id.to_string(), 1, at, n))
                .collect()
        });
        assert_eq!(status, VideoNetworkStatus::Unknown);
        assert_eq!(tracker.baselines.len(), 64);
        let status = run_window(&mut tracker, start + WINDOW, 4, |at, n| {
            let mut peer = observation("0", 1, at, n);
            peer.rtt = Some(Duration::from_millis(300));
            vec![peer]
        });
        assert_eq!(
            status,
            VideoNetworkStatus::Congested {
                rtt_ms: 300,
                loss_ratio: 0.03
            }
        );
    }
}
