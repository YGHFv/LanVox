import { expect, test, type Page } from "@playwright/test";
import { emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot, emptyVideoTelemetry } from "../src/lib/lanvoxApi";
import { defaultPreferences } from "../src/lib/preferences";
import { emptyGameAudioStatus } from "../src/lib/gameAudio";
import { androidShareCanStart, androidShareLive, androidShareReasonLabel, normalizeAndroidScreenShareStatus,
  type AndroidScreenShareStatus } from "../src/lib/androidScreenShare";

const idle: AndroidScreenShareStatus = { supported: true, context_id: "context-a", operation_id: null,
  phase: "disabled", publication: "none", reason: null, cleanup_confirmed: true, can_start: true, surface_generation: null,
  telemetry: { ...emptyVideoTelemetry(), capture_state: "stopped", capture_cleanup_confirmed: true } };
const live: AndroidScreenShareStatus = { ...idle, phase: "active", publication: "committed", operation_id: "operation-a",
  cleanup_confirmed: false, can_start: false, surface_generation: "1", telemetry: { ...emptyVideoTelemetry(), active: true,
    capture_state: "active", capture_backend: "android_mediaprojection_cpu", source_generation: "10", preview_valid: true,
    width: 2, height: 2, actual_fps: 15 } };
interface Backend {
  status: unknown; calls: { command: string; args: Record<string, unknown> }[];
  failRead: boolean; holdRead: boolean; reads: (() => void)[]; remote: boolean;
  holdStart: boolean; starts: (() => void)[]; holdFrame: boolean; frames: (() => void)[];
  holdDecode: boolean; decodes: (() => void)[]; draws: number;
}
declare global { interface Window { __androidShare: Backend; __androidBlock?: Promise<unknown> } }
async function install(page: Page, status: unknown = idle) {
  await page.addInitScript(fixture => {
    localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName: "手机共享验收",
      preferences: { ...fixture.preferences, pttEnabled: false, androidScreenShareEnabled: true } }));
    const b: Backend = { status: fixture.status, calls: [], failRead: false, holdRead: false, reads: [], remote: false,
      holdStart: false, starts: [], holdFrame: false, frames: [], holdDecode: false, decodes: [], draws: 0 };
    window.__androidShare = b;
    const draw = CanvasRenderingContext2D.prototype.drawImage;
    CanvasRenderingContext2D.prototype.drawImage = function(...args: unknown[]) { ++b.draws; return Reflect.apply(draw, this, args); };
    const decode = HTMLImageElement.prototype.decode;
    HTMLImageElement.prototype.decode = async function() {
      await decode.call(this);
      if (b.holdDecode) { b.holdDecode = false; await new Promise<void>(resolve => b.decodes.push(resolve)); }
    };
    const tile = document.createElement("canvas"); tile.width = tile.height = 2;
    tile.getContext("2d")!.fillStyle = "red"; tile.getContext("2d")!.fillRect(0, 0, 2, 2);
    const jpeg = tile.toDataURL("image/jpeg").split(",")[1];
    let callback = 1;
    Object.assign(window, { __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} }, __TAURI_INTERNALS__: {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: () => callback++, unregisterCallback: () => {},
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        b.calls.push({ command, args });
        if (command === "plugin:event|listen") return callback++;
        if (command === "configure_ptt" || command === "get_ptt_status") {
          const config = (args.config ?? { enabled: false, scope: "local", key: fixture.preferences.pttKey }) as { enabled: boolean; scope: string; key: string };
          return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key,
            active_key: null, registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
        }
        if (command === "get_android_screen_share_status") {
          if (b.failRead) throw new Error("do_not_expose_native_secret");
          const captured = structuredClone(b.status);
          if (b.holdRead) { b.holdRead = false; return new Promise(resolve => b.reads.push(() => resolve(captured))); }
          return captured;
        }
        if (command === "start_android_screen_share") {
          if ((args.config as { context_id: string }).context_id !== (b.status as AndroidScreenShareStatus).context_id) throw new Error("context_changed");
          b.status = { ...fixture.idle, phase: "consent_pending", operation_id: "operation-a", can_start: false, cleanup_confirmed: false };
          const captured = structuredClone(b.status);
          if (b.holdStart) { b.holdStart = false; return new Promise(resolve => b.starts.push(() => resolve(captured))); }
          return captured;
        }
        if (command === "stop_android_screen_share") {
          if (args.operationId === (b.status as AndroidScreenShareStatus).operation_id) {
            b.status = { ...(b.status as AndroidScreenShareStatus), phase: "stopping", can_start: false,
              telemetry: { ...fixture.idle.telemetry, capture_cleanup_confirmed: false } };
          }
          return structuredClone(b.status);
        }
        if (command === "get_video_viewer_frame") {
          const frame = { width: 2, height: 2, timestamp_us: 1, jpeg_base64: jpeg, rgba_base64: "" };
          if (b.holdFrame) { b.holdFrame = false; return new Promise(resolve => b.frames.push(() => resolve(frame))); }
          return args.lastTimestampUs === 1 ? null : frame;
        }
        if (command === "list_remote_video_peers") return b.remote ? [{ peer_id: "remote-a", width: 2, height: 2,
          packets_received: 1, frames_decoded: 1, dropped_frames: 0, keyframe_requested: false,
          decode_timing: { samples: 0, last_ms: null, ewma_ms: null }, decoder_backend: "software_lanvox_screen_h264" }] : [];
        if (command === "get_video_telemetry") return (b.status as AndroidScreenShareStatus).telemetry;
        if (command === "get_room_snapshot" || command === "update_audio_state") return fixture.snapshot;
        if (command === "get_platform_info") return { os: "android", arch: "aarch64", is_mobile: true, supports_tun_mode: false };
        if (command === "get_room_voice_status") return { generation: "a".repeat(32), operation: "1", phase: "media_running", reason: null };
        if (command === "probe_video_capabilities") return { os: "android", capture_backends: [], encoder_backends: [], supported_codecs: [],
          max_fps: 30, supports_wgc: false, supports_process_loopback: false };
        if (command === "get_audio_telemetry") return fixture.audio;
        if (command === "get_game_audio_status") return fixture.game;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "load_docker_credential") return { supported: false, credential: null };
        if (command.startsWith("list_") || command === "get_voice_codec_status") return [];
        return null;
      },
    } });
  }, { status, idle, snapshot: { ...emptySnapshot(), connected: true, local_peer_id: "self-a", room_name: "手机共享房", ticket_uri: "fixture:android-a" },
    preferences: defaultPreferences, audio: emptyAudioTelemetry(), game: emptyGameAudioStatus(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus() });
}
const stage = (page: Page) => page.getByRole("region", { name: "屏幕共享", exact: true });
const start = (page: Page) => stage(page).getByRole("button", { name: "共享手机屏幕", exact: true });
const check = (page: Page) => stage(page).getByRole("button", { name: "检查共享状态", exact: true }).click();
const calls = (page: Page, command: string) => page.evaluate(command => window.__androidShare.calls.filter(call => call.command === command), command);

test("Android schema rejects legacy or inconsistent authority and never displays raw reason", () => {
  expect(androidShareCanStart(normalizeAndroidScreenShareStatus(idle))).toBe(true);
  expect(normalizeAndroidScreenShareStatus(live)).toEqual(live);
  const { context_id: _context, ...legacy } = idle;
  for (const raw of [null, legacy, { ...idle, phase: "future" }, { ...idle, cleanup_confirmed: "true" },
    { ...idle, cleanup_confirmed: false }, { ...live, operation_id: null }, { ...live, surface_generation: "01" },
    { ...live, telemetry: { active: true } }, { ...live, telemetry: { ...live.telemetry, capture_backend: "wgc_cpu" } }]) {
    expect(normalizeAndroidScreenShareStatus(raw)).toBeNull();
  }
  expect(androidShareReasonLabel("private_driver_detail")).not.toContain("private_driver_detail");
});

test("projection live predicate stays a strict boolean when optional telemetry is absent", () => {
  const legacy = { ...live, telemetry: { ...live.telemetry, preview_valid: undefined } } as AndroidScreenShareStatus;
  expect(androidShareLive(legacy)).toBe(false);
  expect(typeof androidShareLive(legacy)).toBe("boolean");
});

test("remote video and independent companion receive remain available without local projection", async ({ page }) => {
  await install(page, { ...idle, context_id: null, can_start: false, reason: "media_not_ready" });
  await page.addInitScript(() => { window.__androidShare.remote = true; });
  await page.goto("/"); await expect(start(page)).toBeDisabled();
  await stage(page).getByRole("tab", { name: "remote-a", exact: true }).click();
  await expect.poll(async () => (await calls(page, "get_video_viewer_frame")).some(call => call.args.peerId === "remote-a")).toBe(true);
  await expect(page.getByRole("combobox", { name: "接收伴音来源", exact: true })).toBeVisible();
  expect(await calls(page, "start_android_screen_share")).toHaveLength(0);
});

test("explicit Android chooser has no saved auto-start; consent and first frame have distinct states", async ({ page }) => {
  await install(page); await page.goto("/"); await expect(start(page)).toBeEnabled();
  expect(await calls(page, "start_android_screen_share")).toHaveLength(0);
  expect(await calls(page, "list_capture_sources")).toHaveLength(0);
  const voiceCount = (await calls(page, "start_room_voice")).length;
  await start(page).click(); await expect(stage(page)).toContainText("等待系统授权");
  expect((await calls(page, "start_android_screen_share"))[0].args).toEqual({ config: { context_id: "context-a", max_width: 1280, max_height: 720, target_fps: 15 } });
  expect(await calls(page, "start_room_voice")).toHaveLength(voiceCount);
  await page.evaluate(() => Object.assign(window.__androidShare.status as object, { phase: "waiting_frame" })); await check(page);
  await expect(stage(page)).toContainText("等待首帧画面");
  await page.evaluate(live => { window.__androidShare.status = live; }, live); await check(page);
  await expect(stage(page)).toContainText("正在共享手机屏幕");
  await expect.poll(() => page.evaluate(() => window.__androidShare.draws)).toBeGreaterThan(0);
});

test("missing media, unsupported and cleanup unconfirmed never launch consent or microphone", async ({ page }) => {
  await install(page, { ...idle, context_id: null, can_start: false, reason: "media_not_ready" }); await page.goto("/");
  await expect(stage(page)).toContainText("加入语音"); await expect(start(page)).toBeDisabled();
  await page.evaluate(idle => { window.__androidShare.status = { ...idle, phase: "failed", operation_id: "old-a",
    cleanup_confirmed: false, can_start: false, reason: "cleanup_unconfirmed" }; }, idle); await check(page);
  await expect(start(page)).toBeDisabled(); await expect(stage(page)).toContainText("上次共享已结束");
  await page.evaluate(idle => { window.__androidShare.status = { ...idle, supported: false, phase: "unsupported", can_start: false, context_id: null }; }, idle); await check(page);
  await expect(start(page)).toBeDisabled(); await expect(stage(page)).toContainText("暂不支持");
  expect(await calls(page, "start_android_screen_share")).toHaveLength(0);
});

test("consent can be stopped but another chooser stays blocked until actual cleanup confirmation", async ({ page }) => {
  await install(page); await page.goto("/"); await expect(start(page)).toBeEnabled();
  await start(page).click(); await expect(stage(page)).toContainText("等待系统授权");
  const stop = stage(page).getByRole("button", { name: "停止共享", exact: true });
  await expect(stop).toBeEnabled(); await expect(start(page)).toBeDisabled();
  await stop.click(); await expect(stage(page)).toContainText("正在停止共享");
  expect((await calls(page, "stop_android_screen_share"))[0].args).toEqual({ operationId: "operation-a" });
  await page.evaluate(idle => { window.__androidShare.status = { ...idle, phase: "stopped", operation_id: "operation-a",
    cleanup_confirmed: false, can_start: false, reason: "cleanup_unconfirmed" }; }, idle); await check(page);
  await expect(start(page)).toBeDisabled(); await expect(stop).toBeEnabled();
  expect(await calls(page, "start_android_screen_share")).toHaveLength(1);
  await page.evaluate(idle => { window.__androidShare.status = { ...idle, phase: "stopped" }; }, idle); await check(page);
  await expect(start(page)).toBeEnabled(); await expect(stop).toHaveCount(0);
  expect(await calls(page, "start_android_screen_share")).toHaveLength(1);
});

test("unknown poll keeps the original exact-stop target and hides native details", async ({ page }) => {
  await install(page, live); await page.goto("/"); await expect(stage(page)).toContainText("正在共享手机屏幕");
  await page.evaluate(() => { window.__androidShare.failRead = true; }); await check(page);
  await expect(stage(page)).toContainText("共享状态尚未确认"); await expect(start(page)).toBeDisabled();
  await expect(stage(page)).not.toContainText("do_not_expose_native_secret");
  await stage(page).getByRole("button", { name: "停止共享", exact: true }).click();
  await expect.poll(async () => (await calls(page, "stop_android_screen_share")).length).toBe(1);
  expect((await calls(page, "stop_android_screen_share"))[0].args).toEqual({ operationId: "operation-a" });
});

test("a pending old poll cannot restore consent state after an exact stop", async ({ page }) => {
  await install(page, { ...idle, phase: "consent_pending", operation_id: "operation-a", can_start: false, cleanup_confirmed: false });
  await page.clock.install(); await page.clock.pauseAt(new Date(Date.now() + 1000)); await page.goto("/");
  await expect(stage(page)).toContainText("等待系统授权");
  await page.evaluate(() => { window.__androidShare.holdRead = true; }); await check(page);
  await expect.poll(() => page.evaluate(() => window.__androidShare.reads.length)).toBe(1);
  await stage(page).getByRole("button", { name: "停止共享", exact: true }).click();
  await page.evaluate(() => window.__androidShare.reads.shift()!());
  await expect(stage(page)).toContainText("正在停止共享");
  await expect(stage(page)).not.toContainText("等待系统授权"); await expect(start(page)).toBeDisabled();
  expect((await calls(page, "stop_android_screen_share"))[0].args).toEqual({ operationId: "operation-a" });
});

async function blockQueue(page: Page) {
  await page.evaluate(async () => {
    const path = "/src/lib/androidScreenShareApi.ts";
    const { androidScreenShareApi } = await import(path);
    window.__androidShare.holdRead = true;
    window.__androidBlock = androidScreenShareApi.getStatus().catch(() => null);
  });
  await expect.poll(() => page.evaluate(() => window.__androidShare.reads.length)).toBe(1);
}
async function changeRoom(page: Page, connected = true) {
  await page.evaluate(async connected => {
    const path = "/src/store/useLanVoxStore.ts";
    const { useLanVoxStore } = await import(path);
    const state = useLanVoxStore.getState();
    useLanVoxStore.setState({ snapshot: { ...state.snapshot, connected, local_peer_id: "self-b", ticket_uri: "fixture:android-b" } });
  }, connected);
}
// Source-page imports share the production API queue/store for precise barriers;
// regular UI tests above use the built production page on1421.
test("queued start is canceled before invoke on room change; late poll cannot reauthorize old context", async ({ page }) => {
  await install(page); await page.clock.install(); await page.clock.pauseAt(new Date(Date.now() + 1000));
  await page.goto("http://127.0.0.1:1420/"); await expect(start(page)).toBeEnabled(); await blockQueue(page);
  await start(page).click(); await changeRoom(page);
  await page.evaluate(idle => { window.__androidShare.status = { ...idle, context_id: "context-b" }; window.__androidShare.reads.shift()!(); }, idle);
  await expect(start(page)).toBeEnabled();
  expect(await calls(page, "start_android_screen_share")).toHaveLength(0);
  await start(page).click(); await expect(stage(page)).toContainText("等待系统授权");
  expect((await calls(page, "start_android_screen_share"))[0].args).toMatchObject({ config: { context_id: "context-b" } });
});

test("explicit queued stop survives unmount and cannot substitute successor operation", async ({ page }) => {
  await install(page, live); await page.clock.install(); await page.clock.pauseAt(new Date(Date.now() + 1000));
  await page.goto("http://127.0.0.1:1420/"); await expect(stage(page)).toContainText("正在共享手机屏幕"); await blockQueue(page);
  await stage(page).getByRole("button", { name: "停止共享", exact: true }).click(); await changeRoom(page, false);
  await page.evaluate(live => { window.__androidShare.status = { ...live, context_id: "context-b", operation_id: "operation-b" }; window.__androidShare.reads.shift()!(); }, live);
  await expect.poll(async () => (await calls(page, "stop_android_screen_share")).length).toBe(1);
  expect((await calls(page, "stop_android_screen_share"))[0].args).toEqual({ operationId: "operation-a" });
  expect(await page.evaluate(() => (window.__androidShare.status as AndroidScreenShareStatus).operation_id)).toBe("operation-b");
});

test("already invoked old start is exact-cleaned on late completion without restoring a new room display", async ({ page }) => {
  await install(page); await page.clock.install(); await page.clock.pauseAt(new Date(Date.now() + 1000));
  await page.goto("http://127.0.0.1:1420/"); await expect(start(page)).toBeEnabled();
  await page.evaluate(() => { window.__androidShare.holdStart = true; }); await start(page).click();
  await expect.poll(() => page.evaluate(() => window.__androidShare.starts.length)).toBe(1);
  await changeRoom(page);
  await page.evaluate(idle => { window.__androidShare.status = { ...idle, context_id: "context-b" }; window.__androidShare.starts.shift()!(); }, idle);
  await expect.poll(async () => (await calls(page, "stop_android_screen_share")).length).toBe(1);
  expect((await calls(page, "stop_android_screen_share"))[0].args).toEqual({ operationId: "operation-a" });
  await expect(stage(page)).not.toContainText("等待系统授权");
});

test("status reads remain single flight and browser API never simulates capture", async ({ page }) => {
  await install(page); await page.clock.install(); await page.goto("/"); await expect(start(page)).toBeEnabled();
  await page.evaluate(() => { window.__androidShare.holdRead = true; }); await check(page);
  await expect.poll(() => page.evaluate(() => window.__androidShare.reads.length)).toBe(1);
  const count = (await calls(page, "get_android_screen_share_status")).length;
  await page.clock.runFor(4100);
  expect(await calls(page, "get_android_screen_share_status")).toHaveLength(count);
  await page.evaluate(() => { window.__androidShare.failRead = true; window.__androidShare.reads.shift()!(); });
  // A separate fresh browser context has no native IPC; it cannot start a
  // synthetic projection even through direct production helper calls.
  const browser = await page.context().browser()!.newContext();
  const tab = await browser.newPage();
  await tab.goto("http://127.0.0.1:1420/");
  const result = await tab.evaluate(async () => {
    const path = "/src/lib/androidScreenShareApi.ts";
    const { androidScreenShareApi } = await import(path);
    return { read: await androidScreenShareApi.getStatus(), start: await androidScreenShareApi.start("context-a", 15, () => true) };
  });
  expect(result.read).toMatchObject({ supported: false, phase: "unsupported", can_start: false });
  expect(result.start).toMatchObject({ supported: false, phase: "unsupported", operation_id: null });
  await browser.close();
});

test("old JPEG IPC and async decode cannot paint after a surface or operation retires", async ({ page }) => {
  await install(page, live); await page.addInitScript(() => { window.__androidShare.holdDecode = true; });
  await page.goto("/"); await expect.poll(() => page.evaluate(() => window.__androidShare.decodes.length)).toBe(1);
  await page.evaluate(live => { window.__androidShare.status = { ...live, phase: "resize_pending", surface_generation: "2",
    telemetry: { ...live.telemetry, capture_state: "resize_pending", source_generation: "11", preview_valid: false } }; window.__androidShare.decodes.shift()!(); }, live);
  await expect(stage(page)).toContainText("等待新画面");
  expect(await page.evaluate(() => window.__androidShare.draws)).toBe(0);
  await page.evaluate(live => { window.__androidShare.holdFrame = true; window.__androidShare.status = { ...live,
    surface_generation: "2", telemetry: { ...live.telemetry, source_generation: "11" } }; }, live); await check(page);
  await expect.poll(() => page.evaluate(() => window.__androidShare.frames.length)).toBe(1);
  await page.evaluate(idle => { window.__androidShare.status = { ...idle, phase: "stopped" }; window.__androidShare.frames.shift()!(); }, idle);
  await expect(stage(page)).toContainText("共享已停止"); expect(await page.evaluate(() => window.__androidShare.draws)).toBe(0);
  await page.setViewportSize({ width: 320, height: 900 });
  const bounds = await stage(page).evaluate(element => ({ overflow: element.scrollWidth - element.clientWidth,
    right: element.getBoundingClientRect().right, viewport: innerWidth }));
  expect(bounds.overflow).toBeLessThanOrEqual(1); expect(bounds.right).toBeLessThanOrEqual(bounds.viewport);
});
