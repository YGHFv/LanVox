use hkdf::Hkdf;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::ProtoError;

pub const TICKET_URI_PREFIX: &str = "lanvox://v1/";
pub const TICKET_VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkMode {
    EasyTier,
    Tailscale,
    Docker,
}

/// 紧凑加密房间邀请码（序列化为 `lanvox://v1/<Base58(CBOR)>`）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomTicket {
    pub version: u8,
    pub mode: NetworkMode,
    pub room_name: String,
    pub room_id: [u8; 16],
    /// 主密钥（通过 HKDF 分别派生虚拟网密钥与媒体 E2EE 密钥）
    pub master_secret: [u8; 32],
    /// 引导/中继节点地址列表（如 `tcp://public.easytier.top:11010`）
    pub bootstrap_peers: Vec<String>,
    /// 房主 Ed25519 公钥（可选，用于管理权验签）
    pub host_pubkey: Option<[u8; 32]>,
    /// 自建 Docker SFU 地址（模式 C 或混合模式）
    pub sfu_addr: Option<String>,
    /// 服务端证书 SHA-256 指纹（Cert Pinning）
    pub sfu_cert_sha256: Option<[u8; 32]>,
}

/// 从 `RoomTicket::master_secret` 派生的域分离密钥集合
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedRoomKeys {
    /// 用于 EasyTier 虚拟网网络名/密钥派生的 32 字节凭证
    pub overlay_secret: [u8; 32],
    /// 用于媒体层 E2EE (AEAD) 的 32 字节对称密钥
    pub media_e2ee_key: [u8; 32],
    /// 用于信令会话绑定的 32 字节密钥
    pub signaling_mac_key: [u8; 32],
}

impl RoomTicket {
    pub fn generate(mode: NetworkMode, room_name: impl Into<String>) -> Self {
        let mut rng = rand::thread_rng();
        let mut room_id = [0u8; 16];
        let mut master_secret = [0u8; 32];
        rng.fill_bytes(&mut room_id);
        rng.fill_bytes(&mut master_secret);

        Self {
            version: TICKET_VERSION,
            mode,
            room_name: room_name.into(),
            room_id,
            master_secret,
            bootstrap_peers: Vec::new(),
            host_pubkey: None,
            sfu_addr: None,
            sfu_cert_sha256: None,
        }
    }

    pub fn to_uri(&self) -> Result<String, ProtoError> {
        let mut buf = Vec::new();
        ciborium::into_writer(self, &mut buf).map_err(|e| ProtoError::Cbor(e.to_string()))?;
        Ok(format!(
            "{}{}",
            TICKET_URI_PREFIX,
            bs58::encode(buf).into_string()
        ))
    }

    pub fn from_uri(uri: &str) -> Result<Self, ProtoError> {
        let encoded = uri
            .trim()
            .strip_prefix(TICKET_URI_PREFIX)
            .ok_or(ProtoError::InvalidTicketPrefix)?;
        let raw = bs58::decode(encoded).into_vec()?;
        let ticket: Self =
            ciborium::from_reader(raw.as_slice()).map_err(|e| ProtoError::Cbor(e.to_string()))?;
        if ticket.version != TICKET_VERSION {
            return Err(ProtoError::UnsupportedVersion(ticket.version));
        }
        Ok(ticket)
    }

    /// 使用 HKDF-SHA256 派生隔离的传输网密钥、媒体 E2EE 密钥与信令认证密钥
    pub fn derive_keys(&self) -> Result<DerivedRoomKeys, ProtoError> {
        let hk = Hkdf::<Sha256>::new(Some(&self.room_id), &self.master_secret);

        let mut overlay_secret = [0u8; 32];
        let mut media_e2ee_key = [0u8; 32];
        let mut signaling_mac_key = [0u8; 32];

        hk.expand(b"lanvox/v1/overlay-secret", &mut overlay_secret)
            .map_err(|_| ProtoError::KeyDerivation)?;
        hk.expand(b"lanvox/v1/media-e2ee", &mut media_e2ee_key)
            .map_err(|_| ProtoError::KeyDerivation)?;
        hk.expand(b"lanvox/v1/signaling-mac", &mut signaling_mac_key)
            .map_err(|_| ProtoError::KeyDerivation)?;

        Ok(DerivedRoomKeys {
            overlay_secret,
            media_e2ee_key,
            signaling_mac_key,
        })
    }

    pub fn room_id_hex(&self) -> String {
        self.room_id.iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_ticket_roundtrip_and_key_separation() {
        let mut ticket = RoomTicket::generate(NetworkMode::EasyTier, "FridaySquad");
        ticket
            .bootstrap_peers
            .push("tcp://public.easytier.top:11010".to_string());

        let uri = ticket.to_uri().expect("encode ticket");
        assert!(uri.starts_with(TICKET_URI_PREFIX));

        let decoded = RoomTicket::from_uri(&uri).expect("decode ticket");
        assert_eq!(ticket, decoded);

        let keys = decoded.derive_keys().expect("derive keys");
        assert_ne!(keys.overlay_secret, keys.media_e2ee_key);
        assert_ne!(keys.media_e2ee_key, keys.signaling_mac_key);
        assert_ne!(keys.overlay_secret, ticket.master_secret);
    }
}
