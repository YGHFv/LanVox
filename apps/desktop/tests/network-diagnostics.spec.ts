import { expect, test } from "@playwright/test";
import { loopbackListenUrl, networkDiagnostics } from "../src/lib/networkDiagnostics";
import type { RoomSnapshot } from "../src/lib/lanvoxApi";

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
