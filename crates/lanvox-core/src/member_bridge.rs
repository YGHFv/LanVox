//! Bounded handoff between authenticated QUIC connections and the room's
//! single member-state owner. Neither the bridge nor media workers sign state.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lanvox_transport::CertificateFingerprint;
use lanvox_video::RemoteVideoRegistry;
use tokio::sync::{mpsc, watch};

pub(crate) const MEMBER_UPDATE_QUEUE_CAPACITY: usize = 128;

#[derive(Clone)]
pub(crate) struct MemberSyncBridge {
    pub generation: [u8; 16],
    pub latest: watch::Receiver<Option<Vec<u8>>>,
    pub incoming: mpsc::Sender<AuthenticatedMemberUpdate>,
    /// Presence owns video authorization across media endpoint rebuilds.
    pub remote_video: Arc<Mutex<RemoteVideoRegistry>>,
    pub remote_game_audio: Arc<Mutex<crate::game_audio::RemoteGameAudioPolicies>>,
}

/// The peer and fingerprint must come from TLS pin association. The generation
/// belongs to the creating room; finished invalidates queued old connections.
pub(crate) struct AuthenticatedMemberUpdate {
    pub generation: [u8; 16],
    pub peer_id: String,
    pub fingerprint: CertificateFingerprint,
    pub packet: Vec<u8>,
    pub finished: Arc<AtomicBool>,
}

impl AuthenticatedMemberUpdate {
    pub fn is_current(&self, generation: [u8; 16]) -> bool {
        self.generation == generation && !self.finished.load(Ordering::Acquire)
    }
}
