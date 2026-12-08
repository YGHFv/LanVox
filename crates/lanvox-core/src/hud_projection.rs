//! Bounded, process-local HUD observations. These identities grant no media access.
use std::sync::{Arc, RwLock, Weak};

use crate::game_audio::GameVoiceLifetime;
use crate::{EngineState, LanVoxEngine};

const HUD_ROOM_NAME_SCALARS: usize = 64;

/// Binds a HUD to one engine, local room incarnation and actual voice identity.
/// No wire/IPC representation, credentials, or media permission is available.
#[derive(Clone)]
pub struct DesktopHudBinding {
    owner: Weak<RwLock<EngineState>>,
    room_generation: [u8; 16],
    voice_incarnation: u64,
    voice: Option<Arc<GameVoiceLifetime>>,
}

impl std::fmt::Debug for DesktopHudBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DesktopHudBinding(<local>)")
    }
}

fn same_voice(a: &Option<Arc<GameVoiceLifetime>>, b: &Option<Arc<GameVoiceLifetime>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

impl PartialEq for DesktopHudBinding {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.owner, &other.owner)
            && self.room_generation == other.room_generation
            && self.voice_incarnation == other.voice_incarnation
            && same_voice(&self.voice, &other.voice)
    }
}
impl Eq for DesktopHudBinding {}

impl DesktopHudBinding {
    fn matches(&self, owner: &Arc<RwLock<EngineState>>, state: &EngineState) -> bool {
        Weak::ptr_eq(&self.owner, &Arc::downgrade(owner))
            && state.room_generation == Some(self.room_generation)
            && state.ptt.hud_voice_incarnation() == self.voice_incarnation
            && same_voice(&self.voice, &state.game_voice)
            && self.voice_is_current()
    }

    fn voice_is_current(&self) -> bool {
        self.voice.as_ref().is_none_or(|voice| voice.is_current())
    }
}

/// Observation current at the getter's final lifetime check, not a playback
/// receipt or permission. Native callers keep the binding with queued paints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopHudProjection {
    pub room_name: String,
    pub member_count: u32,
    /// Effective microphone mute, including the existing PTT deadline gate.
    pub muted: bool,
    pub deafened: bool,
    pub voice_ready: bool,
    pub ptt_held: bool,
}

fn bounded_room_name(name: &str) -> String {
    // Bound inspected input as well as output. An arbitrarily long run of
    // controls must not make a HUD poll hold the state guard unboundedly.
    name.chars()
        .take(HUD_ROOM_NAME_SCALARS)
        .map(|c| {
            if c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '\u{061c}'
                        | '\u{200b}'..='\u{200f}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2060}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{feff}'
                )
            {
                ' '
            } else {
                c
            }
        })
        .collect()
}

impl LanVoxEngine {
    /// Nonblocking. A room without actual voice can have a room-only HUD;
    /// installing voice invalidates that binding, requiring a fresh native show.
    pub fn try_desktop_hud_binding(&self) -> Option<DesktopHudBinding> {
        let state = self.state.try_read().ok()?;
        let room_generation = state.room_generation?;
        state.ticket.as_ref()?;
        let binding = DesktopHudBinding {
            owner: Arc::downgrade(&self.state),
            room_generation,
            voice_incarnation: state.ptt.hud_voice_incarnation(),
            // Preserve the original identity; a retired Some must not become None.
            voice: state.game_voice.clone(),
        };
        binding.voice_is_current().then_some(binding)
    }

    /// Uses only state.try_read and the PTT authority's nonblocking query.
    /// Never refreshes snapshots, changes config, or obtains a media grant.
    pub fn try_desktop_hud_projection(
        &self,
        binding: &DesktopHudBinding,
    ) -> Option<DesktopHudProjection> {
        let state = self.state.try_read().ok()?;
        if !binding.matches(&self.state, &state) {
            return None;
        }
        let room_name = bounded_room_name(&state.ticket.as_ref()?.room_name);
        let ptt = state.ptt.status(state.audio.deafened);
        let voice_ready = binding.voice.is_some() && ptt.voice_ready;
        let projection = DesktopHudProjection {
            room_name,
            member_count: u32::try_from(state.room_state.members.len()).unwrap_or(u32::MAX),
            muted: ptt.effective_muted,
            deafened: state.audio.deafened,
            voice_ready,
            ptt_held: voice_ready && ptt.held,
        };
        // Device/voice error retirement can happen without the state write lock.
        binding.voice_is_current().then_some(projection)
    }
}
