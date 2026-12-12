import { expect, test, type Page } from "@playwright/test";
import {
  emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot,
  emptyVideoTelemetry, type RoomSnapshot,
} from "../src/lib/lanvoxApi";

async function installBackend(page: Page, snapshot: RoomSnapshot, os = "windows") {
  await page.addInitScript((fixture) => {
    const commands: string[] = [];
    const callbacks = new Map<number, (event: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    let next = 1;
    let current = fixture.snapshot;
    Object.assign(window, {
      __pathBackend: {
        commands,
        publish: (snapshot: RoomSnapshot) => {
          current = snapshot;
          for (const [id, listener] of listeners) {
            if (listener.event === "lanvox://room-snapshot") {
              callbacks.get(listener.handler)?.({ event: listener.event, id, payload: structuredClone(current) });
            }
          }
        },
      },
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: (_event: string, id: number) => listeners.delete(id) },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
        transformCallback: (callback: (event: unknown) => void) => {
          const id = next++; callbacks.set(id, callback); return id;
        },
        unregisterCallback: (id: number) => callbacks.delete(id),
        invoke: async (command: string, args: Record<string, unknown> = {}) => {
          commands.push(command);
          if (command === "plugin:event|listen") {
            const id = next++; listeners.set(id, { event: args.event as string, handler: args.handler as number }); return id;
          }
          if (command === "get_room_snapshot" || command === "update_audio_state") return structuredClone(current);
          if (command === "leave_room") { current = { ...current, connected: false }; return structuredClone(current); }
          if (command === "get_audio_telemetry") return fixture.audio;
          if (command === "get_video_telemetry") return fixture.video;
          if (command === "get_linux_screen_share_status") return {
            schema: 1, supported: false, backend: null, instance_id: "linux-share-disabled-v1", sequence: "0",
            context_id: null, operation_id: null, phase: "unsupported", cleanup: "unknown",
            publication: "none", reason: "unsupported_platform", can_start: false,
          };
          if (command === "probe_ipv6_capabilities") return fixture.ipv6;
          if (command === "set_ipv6_assist_enabled") return fixture.assist;
          if (command === "configure_ptt" || command === "get_ptt_status") {
            const config = (args.config ?? { enabled: false, scope: "local", key: "Ctrl+Shift+F8" }) as { enabled: boolean; scope: string; key: string };
            return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key, active_key: null,
              registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
          }
          if (command === "get_platform_info") return { os: fixture.os, arch: "x86_64", is_mobile: false, supports_tun_mode: false };
          if (command === "probe_video_capabilities") return { os: fixture.os, capture_backends: [], encoder_backends: [], supported_codecs: [], max_fps: 0 };
          if (command.startsWith("list_")) return [];
          return null;
        },
      },
    });
  }, { os, snapshot, audio: emptyAudioTelemetry(), video: emptyVideoTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus() });
}

const room = (patch: Partial<RoomSnapshot> = {}): RoomSnapshot => ({
  ...emptySnapshot(), connected: true, room_name: "路径验收房", local_peer_id: "local-private-id", ...patch,
});

test("Linux explains unavailable sending while keeping room and viewer controls", async ({ page }) => {
  await installBackend(page, room(), "linux");
  await page.goto("/");
  const stage = page.getByRole("region", { name: "屏幕共享", exact: true });
  await expect(stage.getByRole("status", { name: "屏幕共享状态", exact: true }))
    .toHaveText("此系统暂不支持共享屏幕；仍可观看队友共享。");
  await expect(stage.getByRole("button", { name: "选择窗口或屏幕", exact: true })).toBeDisabled();
  await expect(stage.getByText("可在此观看队友共享。", { exact: true })).toBeVisible();
  await expect(stage.getByRole("button", { name: "停止共享", exact: true })).toHaveCount(0);
  await expect(page.getByRole("region", { name: "语音频道成员" })).toBeVisible();
  await expect(stage.getByText("LIVE", { exact: true })).toHaveCount(0);
  const statusCalls = () => page.evaluate(() =>
    (window as unknown as { __pathBackend: { commands: string[] } }).__pathBackend.commands
      .filter(command => command === "get_linux_screen_share_status").length);
  const beforeRefresh = await statusCalls();
  expect(beforeRefresh).toBeGreaterThan(0);
  await stage.getByRole("button", { name: "检查共享状态", exact: true }).click();
  await expect.poll(statusCalls).toBeGreaterThan(beforeRefresh);
  await expect(stage.getByRole("button", { name: "选择窗口或屏幕", exact: true })).toBeDisabled();
  const captureCommands = await page.evaluate(() =>
    (window as unknown as { __pathBackend: { commands: string[] } }).__pathBackend.commands
      .filter(command => ["list_capture_sources", "start_screen_share", "start_linux_screen_share"].includes(command)));
  expect(captureCommands).toEqual([]);
});

test("legacy recommendation never establishes an actual path in production UI", async ({ page }) => {
  const snapshot = room({ topology_mode: "SuperNodeRelay", topology_reason: "legacy planner recommendation" });
  delete snapshot.selected_media_path;
  await installBackend(page, snapshot);
  await page.goto("/");
  await expect(page.locator(".topbar").getByText("实际路径未知", { exact: true })).toBeVisible();
  const members = page.getByRole("region", { name: "语音频道成员" });
  await expect(members.getByLabel("已选媒体路径", { exact: true })).toHaveText("实际路径未知");
  await expect(members.getByLabel("拓扑推荐", { exact: true })).toHaveText("推荐 SuperNode（尚未应用）· 估算，非测量");
  await expect(page.getByText("Mesh 直连", { exact: true })).toHaveCount(0);
});

test("explicit Mesh carrier survives a different recommendation and clears on leave", async ({ page }) => {
  const snapshot = room({
    selected_media_path: { topology: "mesh", carrier: "tailnet_overlay" }, mode: "tailscale",
    topology_mode: "MeshDirect", topology_reason: "legacy reason",
    topology_recommendation: { mode: "SuperNodeRelay", reason: "estimated candidate PRIVATE-CANDIDATE" },
  });
  await installBackend(page, snapshot);
  await page.goto("/");
  await expect(page.locator(".topbar").getByText("Mesh · Tailnet", { exact: true })).toBeVisible();
  const members = page.getByRole("region", { name: "语音频道成员" });
  await expect(members.getByLabel("已选媒体路径", { exact: true })).toHaveText("Mesh · Tailnet");
  await expect(members.getByLabel("拓扑推荐", { exact: true })).toContainText("SuperNode（尚未应用）");
  const diagnostics = page.getByRole("complementary", { name: "网络诊断", exact: true });
  await expect(diagnostics.getByText("Mesh · Tailnet", { exact: true })).toBeVisible();
  await expect(diagnostics.getByText("此为房间发送策略，不表示已有认证媒体连接或正在传输。", { exact: true })).toBeVisible();
  await page.locator(".room-summary-actions").getByRole("button", { name: "退出", exact: true }).click();
  await expect(page.locator(".topbar").getByText("连接房间", { exact: true })).toBeVisible();
  await expect(page.getByText("Mesh · Tailnet", { exact: true })).toHaveCount(0);
});

test("Docker endpoints are remote relays and zero RTT stays unmeasured", async ({ page }) => {
  await installBackend(page, room({
    mode: "docker", selected_media_path: { topology: "mesh", carrier: "docker_relay_v2" },
    topology_recommendation: { mode: "MeshDirect", reason: "estimate" },
    listen_urls: ["udp://[2408::12]:5001"],
    peers: [{ peer_id: "relay-peer", display_name: "中继队友", virtual_addr: "100.64.0.2:19443", is_direct_p2p: false, rtt_ms: 0 }],
  }));
  await page.goto("/");
  const diagnostics = page.getByRole("complementary", { name: "网络诊断", exact: true });
  await expect(diagnostics.getByText("Mesh · Docker 认证中继", { exact: true })).toBeVisible();
  await expect(diagnostics.getByText("中继端点", { exact: true })).toBeVisible();
  await expect(diagnostics.getByRole("button", { name: "复制本机地址", exact: true })).toHaveCount(0);
  await expect(diagnostics.getByText("udp://[2408::12]:5001", { exact: true })).toBeVisible();
  await expect(diagnostics.locator(".path-row").getByText("未测量", { exact: true })).toBeVisible();
  await expect(page.getByRole("group", { name: "成员 中继队友", exact: true }).getByText("组网中继 · 未测量", { exact: true })).toBeVisible();
  await expect(page.getByText("0ms", { exact: true })).toHaveCount(0);
  await expect(page.getByText("Docker SFU", { exact: true })).toHaveCount(0);
});

test("malformed selected policy fails closed and cannot crash snapshot rendering", async ({ page }) => {
  const snapshot = room({
    selected_media_path: { topology: "mesh", carrier: { toString: null } } as unknown as RoomSnapshot["selected_media_path"],
    topology_recommendation: { mode: "SuperNodeRelay", reason: { invalid: "object" } } as unknown as RoomSnapshot["topology_recommendation"],
    topology_reason: "旧版安全估算依据",
  });
  await installBackend(page, snapshot);
  await page.goto("/");
  await expect(page.locator(".topbar").getByText("实际路径未知", { exact: true })).toBeVisible();
  const diagnostics = page.getByRole("complementary", { name: "网络诊断", exact: true });
  await diagnostics.getByText("查看推荐估算依据", { exact: true }).click();
  await expect(diagnostics.getByText("旧版安全估算依据", { exact: true })).toBeVisible();
  await page.evaluate((snapshot) => {
    (window as unknown as { __pathBackend: { publish: (snapshot: RoomSnapshot) => void } }).__pathBackend.publish(snapshot);
  }, room({ mode: "docker", selected_media_path: { topology: "mesh", carrier: "easytier_overlay" } }));
  await expect(page.locator(".topbar").getByText("Docker 中继", { exact: true })).toBeVisible();
  await expect(page.getByRole("region", { name: "语音频道成员" }).getByLabel("已选媒体路径", { exact: true })).toHaveText("实际路径未知");
});
