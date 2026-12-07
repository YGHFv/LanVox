import type { Ipv6AssistStatus, Ipv6Capabilities, RoomSnapshot } from "./lanvoxApi";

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
  const listeners = [...new Set(snapshot.listen_urls.map(safeEndpoint).filter(Boolean))];
  const hints = [...new Set(assist.local_assist_urls.map(safeEndpoint).filter(Boolean))];
  return JSON.stringify({
    schema: "lanvox.network-diagnostics",
    version: 1,
    capturedAt: new Date().toISOString(),
    roomStarted: snapshot.connected,
    mode: snapshot.mode,
    discoveredPeers: snapshot.peers.length,
    directOverlayPeers: snapshot.peers.filter((peer) => peer.is_direct_p2p).length,
    measuredRttMs: snapshot.peers.map((peer) => peer.rtt_ms).filter((rtt) => Number.isFinite(rtt) && rtt > 0),
    localPublicIpv6Count: caps.global_ipv6_addrs.length,
    ipv6AssistEnabled: assist.assist_enabled,
    listeners,
    advertisedIpv6Hints: hints,
    warning: "地址检测和本地监听不证明公网入站可达；发现节点不代表音视频认证成功。报告含网络地址，请仅发给可信诊断人员。",
  }, null, 2);
}
