//! The sole final device queue keeps both original source fences and playback revision.
use crate::game_audio::GameCounters;
use crate::game_audio::{GameAudioReceiveSource, StereoAudioFrame};
use crate::{AudioFrame, AudioReceiveSource};
use std::sync::{atomic::Ordering, Arc};
pub(crate) struct RenderBlock {
    pub frame: StereoAudioFrame,
    pub voice: AudioFrame,
    pub sources: Vec<AudioReceiveSource>,
    pub game: Option<GameAudioReceiveSource>,
    pub revision: u64,
    pub counter: Option<Arc<GameCounters>>,
}
impl RenderBlock {
    pub fn record_consumed(&self) {
        if let Some(counter) = &self.counter {
            counter.rendered.fetch_add(1, Ordering::Relaxed);
        }
    }
    pub fn is_current(&self, revision: u64) -> bool {
        revision != u64::MAX
            && self.revision == revision
            && self.sources.iter().all(|s| !s.is_finished())
            && self
                .game
                .as_ref()
                .is_none_or(GameAudioReceiveSource::is_current)
    }
}
