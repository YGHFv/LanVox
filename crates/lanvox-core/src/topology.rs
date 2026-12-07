use lanvox_proto::PeerMemberState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MediaTopology {
    /// Tier 1: 2~4 人纯 Mesh 点对点直连
    #[default]
    MeshDirect,
    /// Tier 2: 房间内最优节点作为无重编码包转发 SuperNode
    SuperNodeRelay { relay_peer_id: String },
    /// Tier 3: 自建 Docker SFU 转发 + Simulcast 选层
    DockerSfu { sfu_addr: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyDecision {
    pub topology: MediaTopology,
    pub reason: String,
}

/// 动态拓扑决策器：根据观战人数、推流端上行余量与是否配置 SFU 自动切换 Mesh / SuperNode / SFU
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
    pub fn decide(
        &self,
        broadcaster_id: &str,
        stream_bitrate_kbps: u32,
        members: &[PeerMemberState],
        docker_sfu_addr: Option<&str>,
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

        // 选举 SuperNode: Score = 0.5 * 归一化上行 + 0.3 * 延迟分 + 0.2 * 稳定性分
        let best_relay = viewers
            .iter()
            .filter(|m| m.metrics.estimated_uplink_kbps >= required_mesh_uplink / 2)
            .max_by(|a, b| {
                supernode_score(a)
                    .partial_cmp(&supernode_score(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .or_else(|| {
                viewers.iter().max_by(|a, b| {
                    supernode_score(a)
                        .partial_cmp(&supernode_score(b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            });

        match best_relay {
            Some(relay) => TopologyDecision {
                topology: MediaTopology::SuperNodeRelay {
                    relay_peer_id: relay.peer_id.clone(),
                },
                reason: format!(
                    "elected supernode {} (uplink={}kbps, rtt={:.1}ms)",
                    relay.peer_id,
                    relay.metrics.estimated_uplink_kbps,
                    relay.metrics.rtt_ms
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
