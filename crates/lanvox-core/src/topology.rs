use std::collections::HashSet;

use lanvox_proto::PeerMemberState;
use serde::{Deserialize, Serialize};

/// The committed network adapter carrying peer-to-peer media connections.
/// This identifies neither physical directness nor media authentication success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaCarrier {
    #[serde(rename = "easytier_overlay")]
    EasyTierOverlay,
    TailnetOverlay,
    DockerRelayV2,
}

/// The sending strategy actually implemented by the media session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectedMediaTopology {
    Mesh,
}

/// Selected room policy, not evidence of active or authenticated media peers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedMediaPath {
    pub topology: SelectedMediaTopology,
    pub carrier: MediaCarrier,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MediaTopology {
    /// Historical name for logical Mesh; physical traffic can use an overlay relay.
    #[default]
    MeshDirect,
    /// Tier 2: 房间内最优节点作为无重编码包转发 SuperNode
    SuperNodeRelay { relay_peer_id: String },
    /// Tier 3: 自建 Docker SFU 转发 + Simulcast 选层
    DockerSfu { sfu_addr: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyDecision {
    pub topology: MediaTopology,
    pub reason: String,
}

/// Computes recommendations only; it never changes the media sending strategy.
/// Member count and supplied uplink estimates are planning inputs, not measured
/// viewer subscriptions or proof that a relay/SFU can forward media.
pub struct TopologyPlanner {
    pub mesh_max_viewers: usize,
    pub uplink_headroom_ratio: f32,
}

impl Default for TopologyPlanner {
    fn default() -> Self {
        Self {
            mesh_max_viewers: 3,
            uplink_headroom_ratio: 0.75,
        }
    }
}

impl TopologyPlanner {
    /// `docker_sfu_addr` describes an explicitly supplied codec-SFU candidate.
    /// A packet-relay endpoint in a room ticket does not establish that capability.
    pub fn decide(
        &self,
        broadcaster_id: &str,
        stream_bitrate_kbps: u32,
        members: &[PeerMemberState],
        docker_sfu_addr: Option<&str>,
    ) -> TopologyDecision {
        self.decide_with_ipv6_helpers(
            broadcaster_id,
            stream_bitrate_kbps,
            members,
            docker_sfu_addr,
            &HashSet::new(),
        )
    }

    pub fn decide_with_ipv6_helpers(
        &self,
        broadcaster_id: &str,
        stream_bitrate_kbps: u32,
        members: &[PeerMemberState],
        docker_sfu_addr: Option<&str>,
        ipv6_helper_peer_ids: &HashSet<String>,
    ) -> TopologyDecision {
        if let Some(addr) = docker_sfu_addr {
            return TopologyDecision {
                topology: MediaTopology::DockerSfu {
                    sfu_addr: addr.to_string(),
                },
                reason: "docker SFU configured for room".into(),
            };
        }

        let viewers: Vec<&PeerMemberState> = members
            .iter()
            .filter(|m| m.peer_id != broadcaster_id)
            .collect();

        let broadcaster_uplink = members
            .iter()
            .find(|m| m.peer_id == broadcaster_id)
            .map(|m| m.metrics.estimated_uplink_kbps)
            .unwrap_or(20_000);

        let required_mesh_uplink = stream_bitrate_kbps.saturating_mul(viewers.len() as u32);
        let safe_budget = (broadcaster_uplink as f32 * self.uplink_headroom_ratio) as u32;

        if viewers.len() <= self.mesh_max_viewers && required_mesh_uplink <= safe_budget {
            return TopologyDecision {
                topology: MediaTopology::MeshDirect,
                reason: format!(
                    "mesh ok: {} viewers require {} kbps <= {} kbps budget",
                    viewers.len(),
                    required_mesh_uplink,
                    safe_budget
                ),
            };
        }

        // Public-IPv6 helpers get a bonus, but still respect the uplink filter.
        let score = |peer: &PeerMemberState| {
            supernode_score(peer)
                + if ipv6_helper_peer_ids.contains(&peer.peer_id) {
                    0.25
                } else {
                    0.0
                }
        };
        let best_relay = viewers
            .iter()
            .filter(|m| m.metrics.estimated_uplink_kbps >= required_mesh_uplink / 2)
            .max_by(|a, b| {
                score(a)
                    .partial_cmp(&score(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .or_else(|| {
                viewers.iter().max_by(|a, b| {
                    score(a)
                        .partial_cmp(&score(b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            });

        match best_relay {
            Some(relay) => TopologyDecision {
                topology: MediaTopology::SuperNodeRelay {
                    relay_peer_id: relay.peer_id.clone(),
                },
                reason: format!(
                    "elected supernode {} (uplink={}kbps, rtt={:.1}ms{})",
                    relay.peer_id,
                    relay.metrics.estimated_uplink_kbps,
                    relay.metrics.rtt_ms,
                    if ipv6_helper_peer_ids.contains(&relay.peer_id) {
                        ", ipv6-assist"
                    } else {
                        ""
                    }
                ),
            },
            None => TopologyDecision {
                topology: MediaTopology::MeshDirect,
                reason: "no other peers in room".into(),
            },
        }
    }
}

fn supernode_score(peer: &PeerMemberState) -> f32 {
    let uplink_norm = (peer.metrics.estimated_uplink_kbps as f32 / 100_000.0).min(1.0);
    let rtt_norm = 1.0 / (1.0 + (peer.metrics.rtt_ms.max(1.0) / 30.0));
    let stability = (1.0 - peer.metrics.packet_loss_ratio.clamp(0.0, 1.0)).powi(2);
    0.5 * uplink_norm + 0.3 * rtt_norm + 0.2 * stability
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanvox_proto::PeerLinkMetrics;

    fn make_member(id: &str, uplink_kbps: u32, rtt_ms: f32, loss: f32) -> PeerMemberState {
        PeerMemberState {
            peer_id: id.into(),
            display_name: id.into(),
            is_muted: false,
            is_deafened: false,
            is_speaking: false,
            active_stream: None,
            metrics: PeerLinkMetrics {
                rtt_ms,
                packet_loss_ratio: loss,
                estimated_uplink_kbps: uplink_kbps,
                is_direct_p2p: true,
            },
            state_version: 1,
        }
    }

    #[test]
    fn small_squad_uses_mesh_direct() {
        let planner = TopologyPlanner::default();
        let members = vec![
            make_member("host", 40_000, 10.0, 0.0),
            make_member("p2", 30_000, 15.0, 0.0),
            make_member("p3", 30_000, 20.0, 0.0),
        ];
        let decision = planner.decide("host", 8_000, &members, None);
        assert_eq!(decision.topology, MediaTopology::MeshDirect);
    }

    #[test]
    fn large_room_elects_strongest_supernode() {
        let planner = TopologyPlanner::default();
        let members = vec![
            make_member("host", 25_000, 10.0, 0.0),
            make_member("p2", 20_000, 35.0, 0.02),
            make_member("fiber-bro", 100_000, 12.0, 0.0),
            make_member("p4", 15_000, 50.0, 0.05),
            make_member("p5", 20_000, 25.0, 0.01),
        ];
        let decision = planner.decide("host", 8_000, &members, None);
        assert_eq!(
            decision.topology,
            MediaTopology::SuperNodeRelay {
                relay_peer_id: "fiber-bro".into()
            }
        );
    }

    #[test]
    fn ipv6_helper_bonus_changes_supernode_election_but_not_mesh_or_sfu() {
        let planner = TopologyPlanner::default();
        let members = vec![
            make_member("host", 20_000, 10.0, 0.0),
            make_member("ipv4-fiber", 80_000, 12.0, 0.0),
            make_member("ipv6-helper", 60_000, 15.0, 0.0),
            make_member("p4", 20_000, 30.0, 0.02),
            make_member("p5", 20_000, 30.0, 0.02),
        ];
        let helpers = HashSet::from(["ipv6-helper".into(), "absent".into()]);
        assert_eq!(
            planner.decide("host", 8_000, &members, None).topology,
            MediaTopology::SuperNodeRelay {
                relay_peer_id: "ipv4-fiber".into()
            }
        );
        let assisted = planner.decide_with_ipv6_helpers("host", 8_000, &members, None, &helpers);
        assert_eq!(
            assisted.topology,
            MediaTopology::SuperNodeRelay {
                relay_peer_id: "ipv6-helper".into()
            }
        );
        assert!(assisted.reason.contains("ipv6-assist"));
        assert_eq!(
            planner.decide_with_ipv6_helpers("host", 8_000, &members, None, &HashSet::new()),
            planner.decide("host", 8_000, &members, None)
        );
        assert_eq!(
            planner
                .decide_with_ipv6_helpers("host", 1_000, &members[..3], None, &helpers)
                .topology,
            MediaTopology::MeshDirect
        );
        assert_eq!(
            planner.decide_with_ipv6_helpers("host", 8_000, &members, Some("sfu:19443"), &helpers),
            planner.decide("host", 8_000, &members, Some("sfu:19443"))
        );
        // A helper cannot use the bonus to bypass the existing uplink gate.
        let mut constrained = members;
        constrained[2].metrics.estimated_uplink_kbps = 1_000;
        let decision =
            planner.decide_with_ipv6_helpers("host", 8_000, &constrained, None, &helpers);
        assert!(!decision.reason.contains("ipv6-assist"));
        // If no candidate passes the gate, the fallback election also uses it.
        for member in &mut constrained[1..] {
            member.metrics.estimated_uplink_kbps = 1_000;
        }
        let fallback =
            planner.decide_with_ipv6_helpers("host", 8_000, &constrained, None, &helpers);
        assert!(fallback.reason.contains("ipv6-assist"));
    }

    #[test]
    fn docker_sfu_takes_precedence() {
        let planner = TopologyPlanner::default();
        let members = vec![make_member("host", 50_000, 10.0, 0.0)];
        let decision = planner.decide("host", 8_000, &members, Some("sfu.example.com:19443"));
        assert_eq!(
            decision.topology,
            MediaTopology::DockerSfu {
                sfu_addr: "sfu.example.com:19443".into()
            }
        );
    }
}
