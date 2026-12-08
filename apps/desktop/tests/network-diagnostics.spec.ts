import { expect, test } from "@playwright/test";
import { loopbackListenUrl, networkDiagnostics } from "../src/lib/networkDiagnostics";
import type { RoomSnapshot } from "../src/lib/lanvoxApi";
import { emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot } from "../src/lib/lanvoxApi";

test("diagnostics preserve the IPv6 address family and omit credentials and identity", () => {
  expect(loopbackListenUrl("udp://[::]:19443")).toBe("udp://[::1]:19443");
  expect(loopbackListenUrl("tcp://0.0.0.0:11010")).toBe("tcp://127.0.0.1:11010");
  const snapshot = {
    connected: true, mode: "easytier", room_name: "private-room-name", ticket_uri: "lanvox://v1/SECRET-TICKET",
    logs: [{ message: "bearer SECRET-LOG" }],
    listen_urls: ["udp://user:SECRET-PASSWORD@[2408::1]:19443/path/secret?token=SECRET-QUERY#fragment"],
    peers: [{ peer_id: "PRIVATE-PEER-ID", display_name: "PRIVATE-NAME", is_direct_p2p: true, rtt_ms: 12 }],
  } as unknown as RoomSnapshot;
  const result = networkDiagnostics(snapshot,
    { has_public_ipv6: true, global_ipv6_addrs: ["2408::1"], can_assist_peers: true },
    { local_has_public_ipv6: true, assist_enabled: true, local_assist_urls: ["udp://[2408::1]:19443"], active_helper_count: 0 });
  const report = JSON.parse(result);
  expect(report.listeners).toEqual(["udp://[2408::1]:19443"]);
  expect(report.discoveredPeers).toBe(1);
  expect(report.measuredRttMs).toEqual([12]);
  for (const forbidden of ["SECRET", "PRIVATE", "private-room", "token", "bearer", "fragment"]) expect(result).not.toContain(forbidden);
});

test("diagnostics separate relay endpoints and export only fixed policy and recommendation enums", () => {
  const snapshot: RoomSnapshot = {
    ...emptySnapshot(), connected: true, mode: "docker", ticket_uri: "SECRET-TICKET", local_peer_id: "PRIVATE-ID",
    selected_media_path: { topology: "mesh", carrier: "docker_relay_v2" },
    topology_mode: "DockerSfu { sfu_addr: SECRET-URL }", topology_reason: "PRIVATE-LEGACY-REASON",
    topology_recommendation: { mode: "SuperNodeRelay", reason: "PRIVATE-CANDIDATE SECRET-REASON" },
    listen_urls: ["udp://private-user:private-password@[2408::12]:5001/PRIVATE-PATH?token=SECRET#PRIVATE-FRAGMENT"],
    peers: [{ peer_id: "PRIVATE-PEER", display_name: "PRIVATE-NAME", virtual_addr: "100.64.0.2:19443", is_direct_p2p: false, rtt_ms: 0 }],
  };
  const result = networkDiagnostics(snapshot, emptyIpv6Capabilities(), emptyIpv6AssistStatus());
  const report = JSON.parse(result);
  expect(report.version).toBe(2);
  expect(report.listeners).toEqual([]);
  expect(report.relayEndpoints).toEqual(["udp://[2408::12]:5001"]);
  expect(report.selectedMediaPath).toEqual({ topology: "mesh", carrier: "docker_relay_v2" });
  expect(report.topologyRecommendation).toEqual({ mode: "supernode", application: "not_applied", basis: "estimate_not_measurement" });
  expect(report.measuredRttMs).toEqual([]);
  for (const forbidden of ["PRIVATE", "SECRET", "private-user", "private-password", "token", "reason", "candidate"]) expect(result).not.toContain(forbidden);
  delete snapshot.selected_media_path;
  snapshot.topology_recommendation = { mode: "SuperNodeRelay { relay_peer_id: PRIVATE-ID }", reason: "SECRET" };
  const legacy = JSON.parse(networkDiagnostics(snapshot, emptyIpv6Capabilities(), emptyIpv6AssistStatus()));
  expect(legacy.selectedMediaPathStatus).toBe("unknown");
  expect(legacy.selectedMediaPath).toBeNull();
  expect(legacy.topologyRecommendation.mode).toBe("unknown");
  snapshot.connected = false;
  snapshot.selected_media_path = { topology: "mesh", carrier: "docker_relay_v2" };
  snapshot.topology_recommendation = { mode: "MeshDirect", reason: "SECRET" };
  const disconnected = JSON.parse(networkDiagnostics(snapshot, emptyIpv6Capabilities(), emptyIpv6AssistStatus()));
  expect(disconnected.selectedMediaPath).toBeNull();
  expect(disconnected.topologyRecommendation.mode).toBe("unknown");
});
