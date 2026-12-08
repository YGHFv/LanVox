import { expect, test, type Page } from "@playwright/test";
import { emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot, emptyVideoTelemetry, normalizeVideoTelemetry, type VideoTelemetry, type CaptureSourceDescriptor } from "../src/lib/lanvoxApi";
import { defaultPreferences } from "../src/lib/preferences";
import type { PttConfig } from "../src/lib/ptt";

interface ScreenBackend {
  telemetry: VideoTelemetry;
  sources: CaptureSourceDescriptor[];
  calls: { command: string; args: Record<string, unknown> }[];
  holdStart: boolean;
  starts: (() => void)[];
  holdFrame: boolean;
  frames: (() => void)[];
  draws: number;
  failStart: boolean;
  jpeg: boolean;
  holdDecode: boolean;
  decodes: (() => void)[];
  holdLists: boolean;
  lists: (() => void)[];
}
declare global { interface Window { __screenBackend: ScreenBackend } }

// Real production components/store/API; only native IPC is controlled. No
// assertions here certify WGC pixels, source gates or network retirement.
async function install(page: Page) {
  await page.addInitScript((fixture) => {
    localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName: "采集验收", preferences: fixture.preferences }));
    const b: ScreenBackend = { telemetry: fixture.video, sources: [{ id: "window:101", kind: "Window", title: "严格窗口A", width: 800, height: 450, is_primary: false }],
      calls: [], holdStart: false, starts: [], holdFrame: false, frames: [], draws: 0, failStart: false,
      jpeg: false, holdDecode: false, decodes: [], holdLists: false, lists: [] };
    window.__screenBackend = b;
    const originalPut = CanvasRenderingContext2D.prototype.putImageData;
    CanvasRenderingContext2D.prototype.putImageData = function(...args: unknown[]) {
      ++b.draws;
      return Reflect.apply(originalPut, this, args);
    };
    const originalDraw = CanvasRenderingContext2D.prototype.drawImage;
    CanvasRenderingContext2D.prototype.drawImage = function(...args: unknown[]) { ++b.draws; return Reflect.apply(originalDraw, this, args); };
    const originalDecode = HTMLImageElement.prototype.decode;
    HTMLImageElement.prototype.decode = async function() {
      await originalDecode.call(this);
      if (b.holdDecode) { b.holdDecode = false; await new Promise<void>(resolve => b.decodes.push(resolve)); }
    };
    const jpegCanvas = document.createElement("canvas");
    jpegCanvas.width = jpegCanvas.height = 2;
    jpegCanvas.getContext("2d")!.fillStyle = "red";
    jpegCanvas.getContext("2d")!.fillRect(0, 0, 2, 2);
    const jpeg = jpegCanvas.toDataURL("image/jpeg").split(",")[1];
    let callback = 1;
    const status = (config: PttConfig) => ({ supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key,
      active_key: null, registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" });
    Object.assign(window, { __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} }, __TAURI_INTERNALS__: {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: () => callback++, unregisterCallback: () => {},
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        b.calls.push({ command, args });
        if (command === "configure_ptt" || command === "get_ptt_status") return status((args.config ?? { enabled: false, scope: "local", key: fixture.preferences.pttKey }) as PttConfig);
        if (command === "plugin:event|listen") return callback++;
        if (command === "get_room_snapshot" || command === "update_audio_state") return fixture.snapshot;
        if (command === "list_capture_sources") {
          const sources = structuredClone(b.sources);
          if (b.holdLists) return new Promise(resolve => b.lists.push(() => resolve(sources)));
          return sources;
        }
        if (command === "start_screen_share") {
          if (b.failStart) throw new Error("capture_access_denied");
          b.telemetry = { ...fixture.video, active: true, capture_state: "waiting_frame", capture_backend: "wgc_cpu", source_generation: "1", source_id: args.sourceId as string };
          const captured = structuredClone(b.telemetry);
          if (b.holdStart) return new Promise(resolve => b.starts.push(() => resolve(captured)));
          return captured;
        }
        if (command === "stop_screen_share") { b.telemetry = { ...fixture.video, capture_state: "stopped", capture_cleanup_confirmed: true }; return structuredClone(b.telemetry); }
        if (command === "get_video_telemetry") return structuredClone(b.telemetry);
        if (command === "get_video_viewer_frame") {
          const frame = { width: 2, height: 2, timestamp_us: 1, jpeg_base64: b.jpeg ? jpeg : null, rgba_base64: btoa(String.fromCharCode(...[255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255])) };
          if (b.holdFrame) { b.holdFrame = false; return new Promise(resolve => b.frames.push(() => resolve(frame))); }
          return args.lastTimestampUs === 1 ? null : frame;
        }
        if (command === "probe_video_capabilities") return { os: "windows", capture_backends: ["wgc"], encoder_backends: [], supported_codecs: [], max_fps: 60, supports_wgc: true, supports_process_loopback: false };
        if (command === "get_platform_info") return { os: "windows", arch: "x86_64", is_mobile: false, supports_tun_mode: false };
        if (command === "get_audio_telemetry") return fixture.audio;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "load_docker_credential") return { supported: false, credential: null };
        if (command.startsWith("list_") || command === "get_voice_codec_status") return [];
        return null;
      },
    } });
  }, { preferences: { ...defaultPreferences, pttEnabled: false }, video: emptyVideoTelemetry(),
    snapshot: { ...emptySnapshot(), connected: true, room_name: "采集验收房", local_peer_id: "self", ticket_uri: "screen:fixture" },
    audio: emptyAudioTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus() });
}
const stage = (page: Page) => page.getByRole("region", { name: "屏幕共享", exact: true });
async function select(page: Page) {
  await stage(page).getByRole("button", { name: "选择共享窗口 / 屏幕", exact: true }).click();
  await stage(page).getByRole("button", { name: /严格窗口A/ }).click();
}
async function active(page: Page, generation = "1") {
  await page.evaluate((generation) => Object.assign(window.__screenBackend.telemetry,
    { capture_state: "active", preview_valid: true, source_generation: generation, width: 800, height: 450, actual_fps: 30, encoded_frames: 1 }), generation);
}

test("older or malformed capture projections remain unknown without inferring WGC from active", () => {
  const old = { ...emptyVideoTelemetry(), active: true };
  delete old.capture_state; delete old.capture_backend; delete old.source_generation; delete old.preview_valid; delete old.capture_cleanup_confirmed;
  expect(normalizeVideoTelemetry(old)).toMatchObject({ capture_state: "unknown", capture_backend: "unknown", source_generation: null, preview_valid: false, capture_cleanup_confirmed: false });
  expect(normalizeVideoTelemetry({ ...old, source_generation: "01" })).toMatchObject({ source_generation: null });
});

test("candidate WGC support does not claim live capture; first frames, resize and terminal state follow native facts", async ({ page }) => {
  await install(page); await page.goto("/");
  await expect(stage(page)).toContainText("系统候选采集接口：wgc");
  await select(page);
  await stage(page).getByRole("button", { name: "开始共享", exact: true }).click();
  await expect(stage(page)).toContainText("等待首个有效画面");
  await expect(stage(page).getByText("LIVE", { exact: true })).toHaveCount(0);
  await expect(stage(page)).toContainText("等待实际尺寸");
  await active(page);
  await expect(stage(page).getByText("LIVE", { exact: true })).toBeVisible();
  await expect(stage(page)).toContainText("800×450");
  await expect.poll(() => page.evaluate(() => window.__screenBackend.draws)).toBeGreaterThan(0);
  // None means no new frame, and must not terminate a healthy capture.
  await expect(stage(page).getByText("LIVE", { exact: true })).toBeVisible();
  await page.evaluate(() => Object.assign(window.__screenBackend.telemetry, { capture_state: "resize_pending", preview_valid: false }));
  await expect(stage(page)).toContainText("窗口尺寸变化，等待新画面");
  await expect(stage(page).getByText("LIVE", { exact: true })).toHaveCount(0);
  await expect.poll(() => stage(page).locator("canvas").evaluate((canvas: HTMLCanvasElement) => canvas.getContext("2d")!.getImageData(0, 0, 1, 1).data[3])).toBe(0);
  await page.evaluate(() => Object.assign(window.__screenBackend.telemetry, { active: false, capture_state: "failed", preview_valid: false, last_error: "window_closed" }));
  await expect(stage(page)).toContainText("window_closed");
  await expect(stage(page).getByRole("button", { name: "开始共享", exact: true })).toHaveCount(0);
  await expect(stage(page)).toContainText("原生资源退出尚未确认");
});

test("a stopped pending start cannot restore LIVE or overwrite the cancelled source selection", async ({ page }) => {
  await install(page); await page.goto("/"); await select(page);
  await page.evaluate(() => { window.__screenBackend.holdStart = true; });
  await stage(page).getByRole("button", { name: "开始共享", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.__screenBackend.starts.length)).toBe(1);
  await stage(page).getByRole("button", { name: "取消选源", exact: true }).click();
  await page.evaluate(() => window.__screenBackend.starts.shift()!());
  await expect(stage(page).getByRole("button", { name: "选择共享窗口 / 屏幕", exact: true })).toBeVisible();
  await expect(stage(page).getByText("LIVE", { exact: true })).toHaveCount(0);
  expect(await page.evaluate(() => window.__screenBackend.calls.filter(call => call.command === "start_screen_share").length)).toBe(1);
});

test("a preview response captured before a new source generation cannot draw into the replacement", async ({ page }) => {
  await install(page); await page.goto("/"); await select(page);
  await stage(page).getByRole("button", { name: "开始共享", exact: true }).click();
  await page.evaluate(() => { window.__screenBackend.holdFrame = true; });
  await active(page);
  await expect.poll(() => page.evaluate(() => window.__screenBackend.frames.length)).toBe(1);
  await page.evaluate(() => Object.assign(window.__screenBackend.telemetry, { source_generation: "2", capture_state: "resize_pending", preview_valid: false }));
  await expect(stage(page)).toContainText("窗口尺寸变化");
  await page.evaluate(() => window.__screenBackend.frames.shift()!());
  expect(await page.evaluate(() => window.__screenBackend.draws)).toBe(0);
  await active(page, "2");
  await expect.poll(() => page.evaluate(() => window.__screenBackend.draws)).toBeGreaterThan(0);
});

test("removed selections require a fresh choice and denied WGC never triggers a compatibility retry", async ({ page }) => {
  await install(page); await page.goto("/"); await select(page);
  await page.evaluate(() => { window.__screenBackend.sources = []; });
  await stage(page).getByRole("button", { name: "切换共享源", exact: true }).click();
  await expect(stage(page)).toContainText("当前分类下未检测到可捕获目标");
  await stage(page).getByRole("button", { name: "取消选择", exact: true }).click();
  await expect(stage(page).getByRole("button", { name: "开始共享", exact: true })).toHaveCount(0);
  await page.evaluate(() => { window.__screenBackend.sources = [{ id: "window:102", kind: "Window", title: "严格窗口A", width: 800, height: 450, is_primary: false }]; window.__screenBackend.failStart = true; });
  await select(page);
  await stage(page).getByRole("button", { name: "开始共享", exact: true }).click();
  await expect(page.getByText(/capture_access_denied/)).toBeVisible();
  expect(await page.evaluate(() => window.__screenBackend.calls.filter(call => call.command === "start_screen_share").map(call => call.args))).toEqual([
    { sourceId: "window:102", maxWidth: 1920, maxHeight: 1080, targetFps: 60 },
  ]);
  await expect(stage(page).getByText("LIVE", { exact: true })).toHaveCount(0);
});

test("JPEG decode completed after resize invalidation cannot paint the retired generation", async ({ page }) => {
  await install(page); await page.goto("/"); await select(page);
  await stage(page).getByRole("button", { name: "开始共享", exact: true }).click();
  await page.evaluate(() => { window.__screenBackend.jpeg = true; window.__screenBackend.holdDecode = true; });
  await active(page);
  await expect.poll(() => page.evaluate(() => window.__screenBackend.decodes.length)).toBe(1);
  await page.evaluate(() => Object.assign(window.__screenBackend.telemetry, { source_generation: "2", capture_state: "resize_pending", preview_valid: false }));
  await expect(stage(page)).toContainText("窗口尺寸变化");
  await page.evaluate(() => window.__screenBackend.decodes.shift()!());
  expect(await page.evaluate(() => window.__screenBackend.draws)).toBe(0);
  await active(page, "2");
  await expect.poll(() => page.evaluate(() => window.__screenBackend.draws)).toBeGreaterThan(0);
});

test("out of order source refreshes cannot restore a stale window list", async ({ page }) => {
  await install(page); await page.goto("/");
  await expect(stage(page)).toContainText("系统候选采集接口");
  await page.evaluate(() => { window.__screenBackend.holdLists = true; });
  await stage(page).getByRole("button", { name: "选择共享窗口 / 屏幕", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.__screenBackend.lists.length)).toBe(1);
  await stage(page).getByRole("button", { name: "取消选择", exact: true }).click();
  await page.evaluate(() => { window.__screenBackend.sources = []; });
  await stage(page).getByRole("button", { name: "选择共享窗口 / 屏幕", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.__screenBackend.lists.length)).toBe(2);
  await page.evaluate(() => window.__screenBackend.lists.pop()!());
  await expect(stage(page)).toContainText("当前分类下未检测到可捕获目标");
  await page.evaluate(() => window.__screenBackend.lists.shift()!());
  await expect(stage(page).getByRole("button", { name: /严格窗口A/ })).toHaveCount(0);
});
