import { expect, test, type Page } from "@playwright/test";
import { emptySnapshot, emptyAudioTelemetry, emptyVideoTelemetry, emptyIpv6Capabilities, emptyIpv6AssistStatus } from "../src/lib/lanvoxApi";

async function relayFixture(page: Page, failCreation = false) {
  const room = {
    roomId: "provisioned-room", roomName: "中继房间", mode: "docker", hostName: "Alice",
    maxMembers: 24, ticketUri: "lanvox://v1/server-authoritative-ticket",
    assistedRelay: true, persistent: true, members: [],
  };
  const account = { username: "alice", displayName: "Alice", userId: "alice-id", role: "owner", loggedInAt: 1 };
  await page.route("https://relay.example/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/v1/rooms" && route.request().method() === "POST") {
      await route.fulfill({ status: failCreation ? 503 : 201, json: failCreation ? { error: { message: "relay unavailable" } } : room });
    } else if (path === "/api/v1/auth/me") {
      await route.fulfill({ json: {
        serverUrl: "https://relay.example", account, assistEasyTierRelay: "", assistTailscaleControlUrl: "",
        sfuEndpoint: "legacy.example:5000", relayV2Endpoint: "relay.example:5001", lobbyRooms: [], simulated: false,
      } });
    } else if (path.endsWith("/presence")) {
      await route.fulfill({ json: room });
    } else if (path.endsWith("/events")) {
      await route.fulfill({ contentType: "text/event-stream", body: ": fixture\n\n" });
    } else {
      await route.fulfill({ json: [] });
    }
  });
  await page.addInitScript((fixture) => {
    localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName: "Alice", preferences: { networkMode: "docker", roomName: "中继房间" } }));
    const calls: { command: string; args: Record<string, unknown> }[] = [];
    let snapshot = fixture.snapshot;
    let callbackId = 1;
    Object.assign(window, {
      __relayCalls: calls,
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
        transformCallback: () => callbackId++, unregisterCallback: () => {},
        invoke: async (command: string, args: Record<string, unknown> = {}) => {
          calls.push({ command, args });
          if (command === "load_docker_credential") return { supported: true, credential: {
            schema: 1, serverUrl: "https://relay.example", token: "test-session", expiresAt: Date.now() + 3_600_000,
          } };
          if (command === "join_room") snapshot = { ...snapshot, connected: true, mode: "docker", room_name: "中继房间", ticket_uri: args.ticketUri as string, local_peer_id: "relay-local" };
          if (["get_room_snapshot", "join_room", "update_audio_state"].includes(command)) return snapshot;
          if (command === "plugin:event|listen") return callbackId++;
          if (command === "get_audio_telemetry") return fixture.audio;
          if (command === "get_video_telemetry") return fixture.video;
          if (command === "probe_ipv6_capabilities") return fixture.ipv6;
          if (command === "set_ipv6_assist_enabled") return fixture.assist;
          if (command === "configure_ptt" || command === "get_ptt_status") {
            const config = (args.config ?? { enabled: false, scope: "local", key: "Ctrl+Shift+F8" }) as { enabled: boolean; scope: string; key: string };
            return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key, active_key: null,
              registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
          }
          if (command === "get_platform_info") return { os: "windows", arch: "x86_64", is_mobile: false };
          if (command.startsWith("list_")) return [];
          return null;
        },
      },
    });
  }, { snapshot: emptySnapshot(), audio: emptyAudioTelemetry(), video: emptyVideoTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus(), account });
  await page.goto("/");
  await expect(page.getByText("房间由自建服务器创建，使用加密中继 relay.example:5001")).toBeVisible();
}

test("relay room creation joins the exact provisioned server ticket", async ({ page }) => {
  await relayFixture(page);
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __relayCalls: { command: string; args: Record<string, unknown> }[] }).__relayCalls.find((call) => call.command === "join_room")?.args.ticketUri)).toBe("lanvox://v1/server-authoritative-ticket");
  expect(await page.evaluate(() => (window as unknown as { __relayCalls: { command: string }[] }).__relayCalls.some((call) => call.command === "create_room"))).toBe(false);
});

test("failed server provisioning does not start a local room or media", async ({ page }) => {
  await relayFixture(page, true);
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect(page.getByText(/relay unavailable|503/).first()).toBeVisible();
  expect(await page.evaluate(() => (window as unknown as { __relayCalls: { command: string }[] }).__relayCalls.filter((call) => ["create_room", "join_room", "start_room_voice"].includes(call.command)))).toEqual([]);
});
