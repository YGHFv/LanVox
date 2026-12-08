import type { RoomSnapshot, SelectedMediaPath } from "./lanvoxApi";

const carrierLabels = {
  easytier_overlay: "EasyTier",
  tailnet_overlay: "Tailnet",
  docker_relay_v2: "Docker 认证中继",
} as const;

/** Only explicit backend policy is authoritative. Discovery and planner output
 * cannot establish which media strategy was selected or whether it is active. */
export function selectedMediaPath(snapshot: Pick<RoomSnapshot, "connected" | "mode" | "selected_media_path">): SelectedMediaPath | null {
  const selected = snapshot.selected_media_path;
  if (snapshot.connected !== true || !selected || typeof selected !== "object" || selected.topology !== "mesh"
    || typeof selected.carrier !== "string" || !Object.hasOwn(carrierLabels, selected.carrier)) return null;
  const expectedMode = { easytier_overlay: "easytier", tailnet_overlay: "tailscale", docker_relay_v2: "docker" } as const;
  if (snapshot.mode !== expectedMode[selected.carrier]) return null;
  return { topology: "mesh", carrier: selected.carrier };
}

export function selectedMediaLabel(snapshot: Pick<RoomSnapshot, "connected" | "mode" | "selected_media_path">): string {
  const selected = selectedMediaPath(snapshot);
  return selected ? `Mesh · ${carrierLabels[selected.carrier]}` : "实际路径未知";
}

export type RecommendationMode = "mesh" | "supernode" | "sfu" | "unknown";
export function recommendationMode(snapshot: Pick<RoomSnapshot, "topology_recommendation" | "topology_mode">): RecommendationMode {
  const mode = snapshot.topology_recommendation?.mode ?? snapshot.topology_mode;
  // Exact names only. A legacy Rust Debug string may include a peer ID or URL;
  // it must never be exported or accepted through substring matching.
  switch (mode) {
    case "MeshDirect": case "mesh": return "mesh";
    case "SuperNodeRelay": case "supernode": return "supernode";
    case "DockerSfu": case "sfu": return "sfu";
    default: return "unknown";
  }
}

export function recommendationLabel(snapshot: Pick<RoomSnapshot, "connected" | "mode" | "topology_recommendation" | "topology_mode" | "selected_media_path">): string {
  if (!snapshot.connected) return "拓扑推荐：待加入房间";
  const mode = recommendationMode(snapshot);
  if (mode === "supernode") return "推荐 SuperNode（尚未应用）· 估算，非测量";
  if (mode === "sfu") return "推荐 SFU（尚未应用）· 估算，非测量";
  if (mode === "mesh") return selectedMediaPath(snapshot)
    ? "推荐 Mesh（与当前策略一致）· 估算，非测量"
    : "推荐 Mesh · 估算，非测量；实际路径未知";
  return "拓扑推荐未知 · 估算，非测量";
}

export function recommendationReason(snapshot: Pick<RoomSnapshot, "topology_recommendation" | "topology_reason">): string {
  if (typeof snapshot.topology_recommendation?.reason === "string") return snapshot.topology_recommendation.reason;
  return typeof snapshot.topology_reason === "string" ? snapshot.topology_reason : "未提供推荐估算依据";
}

/** Docker's historical listen_urls field describes the remote relay. This
 * address-role distinction is independent of whether selected policy is known. */
export function endpointRole(snapshot: Pick<RoomSnapshot, "mode">): "relay" | "listener" {
  return snapshot.mode === "docker" ? "relay" : "listener";
}

export function measuredRttLabel(value: number): string {
  return Number.isFinite(value) && value > 0 ? `${Math.round(value)}ms` : "未测量";
}
