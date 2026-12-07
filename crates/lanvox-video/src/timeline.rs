//! A shared, bounded frame-ID space for one presence lifetime. Reserve before
//! publishing an encoded frame; replacements must retain this same timeline.
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use crate::VideoError;

const FRAME_LIMIT: u64 = 1_u64 << 31;

#[derive(Debug, Clone, Default)]
pub struct FrameTimeline {
    next: Arc<AtomicU64>,
    start: u32,
}

impl FrameTimeline {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_start(start: u32) -> Self {
        Self {
            start,
            ..Self::default()
        }
    }

    /// Reservations are unique across encoder instances. Failed encodes may
    /// leave holes: an encoder must force a keyframe after such a hole.
    pub(crate) fn reserve(&self) -> Result<u32, VideoError> {
        self.next
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                (next < FRAME_LIMIT).then_some(next + 1)
            })
            .map(|id| self.start.wrapping_add(id as u32))
            .map_err(|_| {
                VideoError::InvalidEncodedFrame("frame timeline exhausted; rejoin required")
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_reservations_wrap_and_stop_before_half_sequence_ambiguity() {
        let timeline = FrameTimeline::with_start(u32::MAX);
        assert_eq!(timeline.reserve().unwrap(), u32::MAX);
        assert_eq!(timeline.clone().reserve().unwrap(), 0);
        timeline.next.store(FRAME_LIMIT - 1, Ordering::Relaxed);
        assert!(timeline.reserve().is_ok());
        assert!(timeline.reserve().is_err());
        assert!(timeline.clone().reserve().is_err());
        assert_eq!(timeline.next.load(Ordering::Relaxed), FRAME_LIMIT);
    }

    #[test]
    fn concurrent_encoder_reservations_cannot_reuse_an_id() {
        let timeline = FrameTimeline::new();
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let timeline = timeline.clone();
                std::thread::spawn(move || {
                    (0..64)
                        .map(|_| timeline.reserve().unwrap())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut ids: Vec<_> = workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, (0..256).collect::<Vec<_>>());
    }
}
