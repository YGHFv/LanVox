import { expect, test, type Page } from "@playwright/test";
import {
  emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot,
  emptyVideoTelemetry, normalizeRoomVoiceStatus, type RoomSnapshot, type RoomVoiceStatus,
} from "../src/lib/lanvoxApi";

interface VoiceBackend {
  snapshot: RoomSnapshot;
  status: unknown;
  calls: { command: string; args: Record<string, unknown> }[];
  holdStarts: boolean;
  starts: { resolve: () => void; reject: (message: string) => void }[];
  holdNextStatus: boolean;
  heldStatus: (() => void)[];
  publish: () => void;
}

const status = (phase: RoomVoiceStatus["phase"], operation = "10", reason: RoomVoiceStatus["reason"] = null): RoomVoiceStatus => ({
  generation: "a".repeat(32), operation, phase, reason,
});

// Only the native I/O boundary is mocked. The browser loads the production UI,
// API normalizer and store; published phases do not prove native audio safety.
async function installVoiceBackend(page: Page, voice: unknown, connected = true) {
  await page.addInitScript((fixture) => {
    const callbacks = new Map<number, (value: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    let next = 1;
    let operation = 10;
    const harness = window as unknown as {
      __TAURI_INTERNALS__: unknown; __TAURI_EVENT_PLUGIN_INTERNALS__: unknown;
      __voiceBackend: VoiceBackend;
    };
    const backend: VoiceBackend = {
      snapshot: fixture.snapshot, status: fixture.voice, calls: [], holdStarts: false, starts: [],
      holdNextStatus: false, heldStatus: [],
      publish: () => {
        for (const [id, listener] of listeners) {
          if (listener.event === "lanvox://room-snapshot") callbacks.get(listener.handler)?.({
            event: listener.event, id, payload: structuredClone(backend.snapshot),
          });
        }
      },
    };
    harness.__voiceBackend = backend;
    harness.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: (_event: string, id: number) => listeners.delete(id),
    };
    harness.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: (callback: (value: unknown) => void) => {
        const id = next++; callbacks.set(id, callback); return id;
      },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        backend.calls.push({ command, args });
        if (command === "plugin:event|listen") {
          const id = next++; listeners.set(id, { event: args.event as string, handler: args.handler as number }); return id;
        }
        if (command === "plugin:event|unlisten") return;
        if (command === "get_room_snapshot" || command === "update_audio_state") return structuredClone(backend.snapshot);
        if (command === "get_room_voice_status") {
          const captured = structuredClone(backend.status);
          if (backend.holdNextStatus) {
            backend.holdNextStatus = false;
            return new Promise((resolve) => backend.heldStatus.push(() => resolve(captured)));
          }
          return captured;
        }
        if (command === "start_room_voice") {
          backend.status = { generation: "a".repeat(32), operation: String(++operation), phase: "preparing_native", reason: null };
          if (backend.holdStarts) return new Promise<void>((resolve, reject) => backend.starts.push({ resolve, reject }));
          backend.status = { ...(backend.status as RoomVoiceStatus), phase: "waiting_for_peer" };
          return;
        }
        if (command === "create_room" || command === "join_room") {
          backend.snapshot = structuredClone(fixture.connectedSnapshot);
          return structuredClone(backend.snapshot);
        }
        if (command === "leave_room") {
          backend.snapshot = structuredClone(fixture.disconnectedSnapshot);
          backend.status = null;
          return structuredClone(backend.snapshot);
        }
        if (command === "get_audio_telemetry") return fixture.audio;
        if (command === "get_video_telemetry" || command === "stop_screen_share") return fixture.video;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "configure_ptt" || command === "get_ptt_status") {
          const config = (args.config ?? { enabled: false, scope: "local", key: "Ctrl+Shift+F8" }) as { enabled: boolean; scope: string; key: string };
          return { supported: false, enabled: config.enabled, scope: config.scope, requested_key: config.key, active_key: null,
            registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
        }
        if (command === "get_platform_info") return { os: "android", arch: "aarch64", is_mobile: true, supports_tun_mode: false };
        if (command === "probe_video_capabilities") return { os: "android", capture_backends: [], encoder_backends: [], supported_codecs: [], max_fps: 0, supports_wgc: false, supports_process_loopback: false };
        if (command === "load_docker_credential") return { supported: false, credential: null };
        if (command === "list_capture_sources" || command === "list_audio_devices" || command === "list_remote_video_peers") return [];
        return null;
      },
    };
  }, {
    voice,
    snapshot: connected ? { ...emptySnapshot(), connected: true, local_peer_id: "local-android", room_name: "原生语音验收房", ticket_uri: "lanvox://v1/native-fixture" } : emptySnapshot(),
    connectedSnapshot: { ...emptySnapshot(), connected: true, local_peer_id: "local-android", room_name: "原生语音验收房", ticket_uri: "lanvox://v1/native-fixture" },
    disconnectedSnapshot: emptySnapshot(),
    // Deliberately stale running measurements: native lifecycle must win.
    audio: { ...emptyAudioTelemetry(), running: true, microphone: { rms: 0.5, dbfs: -6, speaking: true } },
    video: emptyVideoTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus(),
  });
}

async function publishStatus(page: Page, next: unknown) {
  await page.evaluate((value) => {
    (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.status = value;
  }, next);
}

async function starts(page: Page) {
  return page.evaluate(() => (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.calls.filter((c) => c.command === "start_room_voice").length);
}

test("empty-room readiness and native preparation do not claim a running device or trigger automatic starts", async ({ page }) => {
  await installVoiceBackend(page, status("waiting_for_peer"));
  await page.goto("/");
  const strip = page.getByRole("status", { name: "语音运行状态" });
  await expect(strip).toContainText("等待已认证的队友连接");
  await expect(strip.getByRole("button")).toHaveCount(0);
  const self = page.getByRole("group", { name: "成员 Player One", exact: true });
  await expect(self.getByLabel("语音设备未运行")).toBeVisible();
  await publishStatus(page, status("preparing_native"));
  await expect(strip).toContainText("请留意系统提示");
  await publishStatus(page, status("starting_media"));
  await expect(strip).toContainText("正在启动语音设备");
  await publishStatus(page, status("media_running"));
  await expect(strip).toContainText("语音设备已启动");
  await expect(self.getByLabel("语音设备未运行")).toHaveCount(0);
  expect(await starts(page)).toBe(0);
});

test("focus interruption ignores stale running telemetry and foreground events until one explicit resume", async ({ page }) => {
  await installVoiceBackend(page, status("media_running"));
  await page.goto("/");
  const strip = page.getByRole("status", { name: "语音运行状态" });
  await expect(strip).toContainText("语音设备已启动");
  await publishStatus(page, status("interrupted", "10", "focus_transient"));
  await expect(strip).toContainText("系统音频中断");
  await expect(page.getByRole("group", { name: "成员 Player One", exact: true }).locator(".participant-card")).not.toHaveClass(/is-speaking/);
  const queryBefore = await page.evaluate(() => {
    window.dispatchEvent(new Event("blur"));
    document.dispatchEvent(new Event("visibilitychange"));
    window.dispatchEvent(new Event("focus"));
    const b = (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend;
    return b.calls.filter((c) => c.command === "get_room_voice_status").length;
  });
  await expect.poll(() => page.evaluate(() => (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.calls.filter((c) => c.command === "get_room_voice_status").length)).toBeGreaterThan(queryBefore);
  expect(await starts(page)).toBe(0);
  await page.evaluate(() => { (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.holdStarts = true; });
  await strip.getByRole("button", { name: "恢复语音", exact: true }).click();
  await expect(strip.getByRole("button", { name: "启动中…", exact: true })).toBeDisabled();
  expect(await starts(page)).toBe(1);
  await expect(strip).toContainText("请留意系统提示");
  await page.evaluate(() => { (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.starts.shift()!.resolve(); });
  await expect(strip).not.toContainText("语音设备已启动");
  await publishStatus(page, status("media_running", "11"));
  await expect(strip).toContainText("语音设备已启动");
  expect(await starts(page)).toBe(1);
  expect(await page.evaluate(() => (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.calls.find((c) => c.command === "start_room_voice")!.args)).toEqual({});
});

test("pending permission start does not block leave and its late rejection cannot corrupt the next same-ticket room", async ({ page }) => {
  await installVoiceBackend(page, null, false);
  await page.goto("/");
  await page.evaluate(() => { (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.holdStarts = true; });
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  const strip = page.getByRole("status", { name: "语音运行状态" });
  await expect(strip).toContainText("请留意系统提示");
  await expect.poll(() => starts(page)).toBe(1);
  await expect(page.getByRole("button", { name: "退出", exact: true })).toBeEnabled();
  await page.getByRole("button", { name: "退出", exact: true }).click();
  await expect(strip).toHaveCount(0);
  await page.evaluate(() => { (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.holdStarts = false; });
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect(strip).toContainText("等待已认证的队友连接");
  expect(await starts(page)).toBe(2);
  await page.evaluate(() => { (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.starts.shift()!.reject("OLD_PERMISSION_FAILURE"); });
  await expect(strip).toContainText("等待已认证的队友连接");
  await expect(page.getByText(/OLD_PERMISSION_FAILURE/)).toHaveCount(0);
});

test("late status from the previous room cannot replace a new same-ticket operation", async ({ page }) => {
  await installVoiceBackend(page, status("interrupted", "10", "permission_revoked"));
  await page.goto("/");
  const strip = page.getByRole("status", { name: "语音运行状态" });
  await expect(strip).toContainText("麦克风权限已撤销");
  await page.evaluate(() => { (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.holdNextStatus = true; });
  await expect.poll(() => page.evaluate(() => (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.heldStatus.length)).toBe(1);
  await page.getByRole("button", { name: "退出", exact: true }).click();
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect(strip).toContainText("等待已认证的队友连接");
  await page.evaluate(() => { (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.heldStatus.shift()!(); });
  await expect(strip).not.toContainText("麦克风权限已撤销");
  await expect(strip).toContainText("等待已认证的队友连接");
});

test("current startup failure remains visible with room presence and permits only explicit retry", async ({ page }) => {
  await installVoiceBackend(page, status("failed", "10", "native_error"));
  await page.goto("/");
  const strip = page.getByRole("status", { name: "语音运行状态" });
  await expect(strip).toContainText("语音未能启动");
  await page.evaluate(() => { (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.holdStarts = true; });
  await strip.getByRole("button", { name: "重试语音", exact: true }).click();
  await page.evaluate(() => {
    const b = (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend;
    b.status = { generation: "a".repeat(32), operation: "11", phase: "failed", reason: "native_error" };
    b.starts.shift()!.reject("原生语音服务不可用");
  });
  await expect(strip).toContainText("语音启动失败：原生语音服务不可用");
  await expect(strip.getByRole("button", { name: "重试语音", exact: true })).toBeEnabled();
  await expect(page.getByRole("heading", { name: "语音成员（1）", exact: true })).toBeVisible();
  const before = await page.evaluate(() => (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.calls.filter((c) => c.command === "get_room_voice_status").length);
  await expect.poll(() => page.evaluate(() => (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.calls.filter((c) => c.command === "get_room_voice_status").length)).toBeGreaterThan(before);
  expect(await starts(page)).toBe(1);
});

test("missing and malformed native lifecycle DTOs stay unknown without starting or crashing", async ({ page }) => {
  await installVoiceBackend(page, null);
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.goto("/");
  const strip = page.getByRole("status", { name: "语音运行状态" });
  await expect(strip).toContainText("语音状态暂不可用");
  await publishStatus(page, { generation: "a".repeat(32), operation: "9223372036854775808", phase: { malformed: true } });
  const before = await page.evaluate(() => (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.calls.filter((c) => c.command === "get_room_voice_status").length);
  await expect.poll(() => page.evaluate(() => (window as unknown as { __voiceBackend: VoiceBackend }).__voiceBackend.calls.filter((c) => c.command === "get_room_voice_status").length)).toBeGreaterThan(before);
  await expect(strip).toContainText("语音状态暂不可用");
  expect(await starts(page)).toBe(0);
  expect(errors).toEqual([]);
  expect(normalizeRoomVoiceStatus(status("failed", "9223372036854775807", "native_error"))).toEqual(status("failed", "9223372036854775807", "native_error"));
  expect(normalizeRoomVoiceStatus({ ...status("failed"), operation: 12 })).toBeNull();
});
