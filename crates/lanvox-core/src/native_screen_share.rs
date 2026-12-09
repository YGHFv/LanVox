//! Exact installed-media binding for native video-only capture operations.
//! Neither an IPC token nor a HUD observation can construct this binding.
use std::sync::{Arc, RwLock, Weak};

use lanvox_transport::MediaSendFence;

use crate::game_audio::{GameVoiceLifetime, NativeScreenSource};
use crate::{EngineState, LanVoxEngine, LocalStreamLease};

#[derive(Clone)]
pub struct NativeScreenShareBinding {
    owner: Weak<RwLock<EngineState>>,
    room_generation: [u8; 16],
    voice: Arc<GameVoiceLifetime>,
    context_id: Arc<str>,
}
impl std::fmt::Debug for NativeScreenShareBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeScreenShareBinding(<local>)")
    }
}
impl PartialEq for NativeScreenShareBinding {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.owner, &other.owner)
            && self.room_generation == other.room_generation
            && Arc::ptr_eq(&self.voice, &other.voice)
    }
}
impl Eq for NativeScreenShareBinding {}
impl NativeScreenShareBinding {
    pub fn context_id(&self) -> &str {
        &self.context_id
    }
    /// A short actual-state current check, not permission. Call without holding
    /// manager/ingress/publication locks; retirement hooks cannot call this API.
    /// Main caches one binding/token until false. Poison is closed, contention
    /// waits for the short state read rather than terminating a healthy source.
    pub fn is_current(&self, engine: &LanVoxEngine) -> bool {
        engine
            .state
            .read()
            .ok()
            .is_some_and(|state| self.matches(engine, &state))
    }
    fn matches(&self, engine: &LanVoxEngine, state: &EngineState) -> bool {
        Weak::ptr_eq(&self.owner, &Arc::downgrade(&engine.state))
            && state.room_generation == Some(self.room_generation)
            && state.ticket.is_some()
            && state.local_member_tx.is_some()
            && state
                .game_voice
                .as_ref()
                .is_some_and(|voice| Arc::ptr_eq(voice, &self.voice))
            && self.voice.is_current()
    }
}

impl LanVoxEngine {
    pub fn try_native_screen_share_binding(&self) -> Option<NativeScreenShareBinding> {
        let state = self.state.try_read().ok()?;
        state.ticket.as_ref()?;
        state.local_member_tx.as_ref()?;
        let binding = NativeScreenShareBinding {
            owner: Arc::downgrade(&self.state),
            room_generation: state.room_generation?,
            voice: state.game_voice.as_ref()?.clone(),
            context_id: Arc::from(format!("{:032x}", rand::random::<u128>())),
        };
        binding.voice.is_current().then_some(binding)
    }

    /// Root callback must only close the original gate and clear its weak CPU
    /// slot. It MUST NOT acquire engine/publication/manager locks or call Java:
    /// actual voice retirement can invoke it while engine state is write-locked.
    /// The callback must be idempotent, synchronous and safe on concurrent calls.
    pub fn begin_local_stream_for_context(
        &self,
        binding: &NativeScreenShareBinding,
        root: MediaSendFence,
        video: MediaSendFence,
        on_media_retired: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<LocalStreamLease> {
        if root.is_child()
            || !root.is_current()
            || !video.is_child()
            || !video.is_current()
            || !root.same_source(&video)
        {
            return None;
        }
        let mut state = self.stream_authority_state()?;
        if !binding.matches(self, &state)
            || !root.bind_scope(binding.room_generation)
            || state.local_stream_lease.is_some()
        {
            return None;
        }
        let source = Arc::new(NativeScreenSource::new(root, on_media_retired));
        // Attach and retirement use one lifetime mutex, while this state lock
        // keeps room/actual installed voice comparison and reservation atomic.
        if !binding.voice.attach_native_screen_source(source.clone()) {
            source.retire();
            return None;
        }
        let Some(mut lease) = self.begin_local_stream_in_state(&mut state) else {
            source.retire();
            return None;
        };
        lease.send_fence = Some(video);
        state.local_stream_lease = Some(lease.clone());
        if !binding.matches(self, &state) || !source.is_current() || !lease.send_is_open() {
            source.retire();
            lease.retire();
            if state.stream_lease_is_current(&lease) {
                state.local_stream_lease = None;
                if state.set_local_stream(None) == Some(true) {
                    state.publish(&self.snapshots_tx);
                }
            }
            return None;
        }
        Some(lease)
    }
}
