//! Room-PSK authentication for peer-ID / QUIC-certificate bindings. Discovery
//! alone never supplies trust. Any room-secret holder can sign any peer ID: this
//! proves room membership, not an independent per-user identity. Announcements
//! are replayable within the caller's permitted clock-skew window.

use std::net::SocketAddr;

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use lanvox_proto::RoomTicket;
use lanvox_transport::CertificateFingerprint;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::voice_session::{TrustedVoicePeer, VoiceSessionError};

const AUTH_DOMAIN: &[u8] = b"lanvox-voice-peer-auth-v1";
/// Engine policy for both past and future announcements, in milliseconds.
pub const VOICE_PEER_AUTH_MAX_SKEW_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoicePeerAnnouncement {
    pub peer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub fingerprint: CertificateFingerprint,
    /// Authenticated media address. Absent on legacy pin-only announcements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_addr: Option<SocketAddr>,
    pub issued_at_ms: u64,
    pub mac: [u8; 32],
}

impl VoicePeerAnnouncement {
    pub fn with_display_name(mut self, ticket: &RoomTicket, name: String) -> Self {
        self.display_name = Some(name);
        self.mac = self.authenticator(ticket).finalize().into_bytes().into();
        self
    }
    pub fn sign(
        ticket: &RoomTicket,
        peer_id: impl Into<String>,
        fingerprint: CertificateFingerprint,
        issued_at_ms: u64,
    ) -> Self {
        Self::sign_binding(ticket, peer_id.into(), fingerprint, None, issued_at_ms)
    }

    pub fn sign_with_address(
        ticket: &RoomTicket,
        peer_id: impl Into<String>,
        voice_addr: SocketAddr,
        fingerprint: CertificateFingerprint,
        issued_at_ms: u64,
    ) -> Self {
        Self::sign_binding(
            ticket,
            peer_id.into(),
            fingerprint,
            Some(voice_addr),
            issued_at_ms,
        )
    }

    fn sign_binding(
        ticket: &RoomTicket,
        peer_id: String,
        fingerprint: CertificateFingerprint,
        voice_addr: Option<SocketAddr>,
        issued_at_ms: u64,
    ) -> Self {
        let mut announcement = Self {
            peer_id,
            display_name: None,
            fingerprint,
            voice_addr,
            issued_at_ms,
            mac: [0; 32],
        };
        announcement.mac = announcement
            .authenticator(ticket)
            .finalize()
            .into_bytes()
            .into();
        announcement
    }

    pub fn verify(
        &self,
        ticket: &RoomTicket,
        now_ms: u64,
        max_skew_ms: u64,
    ) -> Result<TrustedVoicePeer, VoiceSessionError> {
        if self.peer_id.is_empty() || self.peer_id.len() > 256 {
            return Err(VoiceSessionError::Trust("invalid announced peer ID"));
        }
        if self.display_name.as_ref().is_some_and(|name| {
            name.is_empty() || name.len() > 256 || name.chars().any(char::is_control)
        }) {
            return Err(VoiceSessionError::Trust("invalid display name"));
        }
        if self.voice_addr.is_some_and(|addr| {
            addr.port() == 0
                || addr.ip().is_unspecified()
                || addr.ip().is_multicast()
                || matches!(addr, SocketAddr::V4(addr) if addr.ip().is_broadcast())
        }) {
            return Err(VoiceSessionError::Trust("invalid announced voice address"));
        }
        // abs_diff is overflow-safe at both ends of the u64 timestamp range.
        if now_ms.abs_diff(self.issued_at_ms) > max_skew_ms {
            return Err(VoiceSessionError::Trust(
                "announcement outside clock-skew window",
            ));
        }
        // HMAC's verification uses a constant-time tag comparison. Never fall
        // back to an unverified discovery fingerprint, including on first use.
        self.authenticator(ticket)
            .verify_slice(&self.mac)
            .map_err(|_| VoiceSessionError::Trust("invalid announcement MAC"))?;
        Ok(TrustedVoicePeer {
            peer_id: self.peer_id.clone(),
            fingerprint: self.fingerprint,
        })
    }

    fn authenticator(&self, ticket: &RoomTicket) -> Hmac<Sha256> {
        // RoomTicket stores the PSK as master_secret, not as Base58 text. Bind
        // the derived key to the room as well as the exact protocol domain.
        let hkdf = Hkdf::<Sha256>::new(Some(&ticket.room_id), &ticket.master_secret);
        let mut key = [0; 32];
        hkdf.expand(AUTH_DOMAIN, &mut key)
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&key).expect("HMAC-SHA256 accepts a 32-byte key");
        mac.update(AUTH_DOMAIN);
        mac.update(&ticket.room_id);
        // Length-prefix the only variable-width field. No concatenation or
        // delimiter ambiguity, including IDs containing NUL or Unicode.
        mac.update(&(self.peer_id.len() as u64).to_be_bytes());
        mac.update(self.peer_id.as_bytes());
        mac.update(&self.fingerprint);
        mac.update(&self.issued_at_ms.to_be_bytes());
        if let Some(addr) = self.voice_addr {
            // An explicit tagged suffix preserves legacy pin-only MACs, while
            // adding/removing/changing an address invalidates the signature.
            mac.update(b"\0voice-addr-v1");
            match addr {
                SocketAddr::V4(addr) => {
                    mac.update(&[4]);
                    mac.update(&addr.ip().octets());
                    mac.update(&addr.port().to_be_bytes());
                }
                SocketAddr::V6(addr) => {
                    mac.update(&[6]);
                    mac.update(&addr.ip().octets());
                    mac.update(&addr.port().to_be_bytes());
                    mac.update(&addr.flowinfo().to_be_bytes());
                    mac.update(&addr.scope_id().to_be_bytes());
                }
            }
        }
        if let Some(name) = &self.display_name {
            mac.update(b"\0display-name-v1");
            mac.update(&(name.len() as u64).to_be_bytes());
            mac.update(name.as_bytes());
        }
        mac
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_proto::NetworkMode;

    fn ticket() -> RoomTicket {
        let mut ticket = RoomTicket::generate(NetworkMode::EasyTier, "auth tests");
        ticket.master_secret = [0x31; 32];
        ticket.room_id = [0x72; 16];
        ticket
    }

    #[test]
    fn authenticates_deterministically_and_serializes_the_binding() {
        let ticket = ticket();
        let announcement = VoicePeerAnnouncement::sign(&ticket, "peer-\0α", [0xa7; 32], 100_000);
        assert_eq!(
            announcement,
            VoicePeerAnnouncement::sign(&ticket, "peer-\0α", [0xa7; 32], 100_000)
        );
        // Independently calculated with Python's hashlib/hmac HKDF expansion.
        assert_eq!(
            announcement.mac,
            [
                119, 125, 121, 231, 140, 1, 105, 253, 13, 172, 184, 242, 214, 29, 140, 130, 157,
                142, 168, 90, 216, 222, 35, 117, 102, 129, 176, 237, 99, 218, 170, 239,
            ]
        );
        let wire = serde_json::to_vec(&announcement).unwrap();
        let decoded: VoicePeerAnnouncement = serde_json::from_slice(&wire).unwrap();
        let trusted = decoded.verify(&ticket, 100_001, 1_000).unwrap();
        assert_eq!(trusted.peer_id, "peer-\0α");
        assert_eq!(trusted.fingerprint, [0xa7; 32]);
        // Display/routing metadata is deliberately not part of room identity.
        let mut renamed = ticket.clone();
        renamed.room_name = "renamed".into();
        renamed.bootstrap_peers.push("tcp://127.0.0.1:1".into());
        assert!(announcement.verify(&renamed, 100_000, 0).is_ok());
    }

    #[test]
    fn rejects_wrong_psk_wrong_room_and_every_tampered_field() {
        let ticket = ticket();
        let announcement = VoicePeerAnnouncement::sign(&ticket, "alice", [0xa7; 32], 100_000);
        let mut wrong_secret = ticket.clone();
        wrong_secret.master_secret[0] ^= 1;
        assert!(announcement.verify(&wrong_secret, 100_000, 100).is_err());
        let mut wrong_room = ticket.clone();
        wrong_room.room_id[0] ^= 1;
        assert!(announcement.verify(&wrong_room, 100_000, 100).is_err());
        let mut tampered = announcement.clone();
        tampered.peer_id = "bob".into();
        assert!(tampered.verify(&ticket, 100_000, 100).is_err());
        let mut tampered = announcement.clone();
        tampered.fingerprint[31] ^= 1;
        assert!(tampered.verify(&ticket, 100_000, 100).is_err());
        let mut tampered = announcement.clone();
        tampered.issued_at_ms += 1;
        assert!(tampered.verify(&ticket, 100_000, 100).is_err());
        for index in 0..32 {
            let mut tampered = announcement.clone();
            tampered.mac[index] ^= 1;
            assert!(tampered.verify(&ticket, 100_000, 100).is_err());
        }
    }

    #[test]
    fn rejects_stale_future_and_overflowing_times_with_inclusive_boundaries() {
        let ticket = ticket();
        let announcement = VoicePeerAnnouncement::sign(&ticket, "alice", [0xa7; 32], 100_000);
        for now in [99_000, 100_000, 101_000] {
            assert!(announcement.verify(&ticket, now, 1_000).is_ok());
        }
        for now in [0, 98_999, 101_001, u64::MAX] {
            assert!(announcement.verify(&ticket, now, 1_000).is_err());
        }
        let future = VoicePeerAnnouncement::sign(&ticket, "alice", [0xa7; 32], u64::MAX);
        assert!(future.verify(&ticket, 0, 1_000).is_err());
        assert!(future.verify(&ticket, u64::MAX, 0).is_ok());
    }

    #[test]
    fn authenticates_addresses_without_changing_legacy_pin_only_macs() {
        let ticket = ticket();
        for address in ["127.0.0.1:19443", "[::1]:19443", "[240e::1234]:19443"] {
            let address: SocketAddr = address.parse().unwrap();
            let announcement = VoicePeerAnnouncement::sign_with_address(
                &ticket, "alice", address, [0xa7; 32], 100_000,
            );
            let wire = serde_json::to_vec(&announcement).unwrap();
            let decoded: VoicePeerAnnouncement = serde_json::from_slice(&wire).unwrap();
            assert_eq!(decoded, announcement);
            assert!(decoded.verify(&ticket, 100_000, 0).is_ok());
            let mut tampered = announcement.clone();
            tampered.voice_addr = None;
            assert!(tampered.verify(&ticket, 100_000, 0).is_err());
            let mut tampered = announcement;
            let mut other = address;
            other.set_port(address.port() + 1);
            tampered.voice_addr = Some(other);
            assert!(tampered.verify(&ticket, 100_000, 0).is_err());
        }
        let legacy = VoicePeerAnnouncement::sign(&ticket, "alice", [0xa7; 32], 100_000);
        let wire = serde_json::to_value(&legacy).unwrap();
        assert!(wire.get("voice_addr").is_none());
        let decoded: VoicePeerAnnouncement = serde_json::from_value(wire).unwrap();
        assert!(decoded.voice_addr.is_none());
        assert!(decoded.verify(&ticket, 100_000, 0).is_ok());
        let mut injected = decoded;
        injected.voice_addr = Some("127.0.0.1:19443".parse().unwrap());
        assert!(injected.verify(&ticket, 100_000, 0).is_err());
    }

    #[test]
    fn rejects_invalid_announced_addresses_even_with_valid_macs() {
        let ticket = ticket();
        // Address validation only: none of these endpoints is ever bound.
        for address in [
            "127.0.0.1:0",
            "0.0.0.0:19443",
            "[::]:19443",
            "224.0.0.1:19443",
            "[ff02::1]:19443",
            "255.255.255.255:19443",
        ] {
            let announcement = VoicePeerAnnouncement::sign_with_address(
                &ticket,
                "alice",
                address.parse().unwrap(),
                [0xa7; 32],
                100_000,
            );
            assert!(
                announcement.verify(&ticket, 100_000, 0).is_err(),
                "{address}"
            );
        }
    }

    #[test]
    fn validates_id_byte_length_even_when_the_mac_is_valid() {
        let ticket = ticket();
        for invalid in [String::new(), "a".repeat(257), "α".repeat(129)] {
            let announcement = VoicePeerAnnouncement::sign(&ticket, invalid, [0xa7; 32], 0);
            assert!(announcement.verify(&ticket, 0, 0).is_err());
        }
        let boundary = VoicePeerAnnouncement::sign(&ticket, "a".repeat(256), [0xa7; 32], 0);
        assert!(boundary.verify(&ticket, 0, 0).is_ok());
    }
}
