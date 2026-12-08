import type { Ipv6AssistStatus, Ipv6Capabilities, RoomSnapshot } from "./lanvoxApi";
import { endpointRole, recommendationMode, selectedMediaPath } from "./mediaPath";

export function loopbackListenUrl(value: string): string {
  return value.replace("://0.0.0.0:", "://127.0.0.1:").replace("://[::]:", "://[::1]:");
}

function safeEndpoint(value: string): string | null {
  try {
    const url = new URL(value);
    if (!["tcp:", "udp:", "quic:", "ws:", "wss:"].includes(url.protocol) || !url.host) return null;
    return `${url.protocol}//${url.host}`;
  } catch { return null; }
}

/** Deliberate whitelist: no room ticket, names, account sessions or raw logs. */
export function networkDiagnostics(
  snapshot: RoomSnapshot,
  caps: Ipv6Capabilities,
  assist: Ipv6AssistStatus,
): string {
  const endpoints = [...new Set(snapshot.listen_urls.map(safeEndpoint).filter(Boolean))];
  const isRelayEndpoint = endpointRole(snapshot) === "relay";
  const selected = selectedMediaPath(snapshot);
  const recommendation = snapshot.connected === true ? recommendationMode(snapshot) : "unknown";
  const mode = ["easytier", "tailscale", "docker"].includes(snapshot.mode) ? snapshot.mode : "unknown";
  const hints = [...new Set(assist.local_assist_urls.map(safeEndpoint).filter(Boolean))];
  return JSON.stringify({
    schema: "lanvox.network-diagnostics",
    version: 2,
    capturedAt: new Date().toISOString(),
    roomStarted: snapshot.connected === true,
    mode,
    selectedMediaPath: selected,
    selectedMediaPathStatus: selected ? "known" : "unknown",
    topologyRecommendation: {
      mode: recommendation,
      application: recommendation === "unknown" ? "unknown"
        : recommendation === "mesh" && selected ? "matches_selected" : "not_applied",
      basis: "estimate_not_measurement",
    },
    discoveredPeers: snapshot.peers.length,
    directOverlayPeers: snapshot.peers.filter((peer) => peer.is_direct_p2p).length,
    measuredRttMs: snapshot.peers.map((peer) => peer.rtt_ms).filter((rtt) => Number.isFinite(rtt) && rtt > 0),
    localPublicIpv6Count: caps.global_ipv6_addrs.length,
    ipv6AssistEnabled: assist.assist_enabled === true,
    listeners: isRelayEndpoint ? [] : endpoints,
    relayEndpoints: isRelayEndpoint ? endpoints : [],
    advertisedIpv6Hints: hints,
    warning: "地址检测、本机监听或远端中继端点不证明公网可达；发现节点和已选策略不代表媒体认证或正在传输。报告含网络地址，请仅发给可信诊断人员。",
  }, null, 2);
}
