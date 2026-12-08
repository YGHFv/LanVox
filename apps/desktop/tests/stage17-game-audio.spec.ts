import { expect, test, type Page } from "@playwright/test";
import { emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot, emptyVideoTelemetry, type RoomSnapshot, type VideoTelemetry } from "../src/lib/lanvoxApi";
import { defaultPreferences } from "../src/lib/preferences";
import { emptyGameAudioStatus, gameAudioReasonLabel, normalizeGameAudioStatus, type GameAudioStatus } from "../src/lib/gameAudio";

interface GameBackend {
  game: GameAudioStatus; video: VideoTelemetry; snapshot: RoomSnapshot;
  calls: { command: string; args: Record<string, unknown> }[];
  holdStart: boolean; starts: (() => void)[]; holdPoll: boolean; polls: (() => void)[];
  holdVideoStart: boolean; videoStarts: (() => void)[];
}
declare global { interface Window { __gameBackend: GameBackend } }
const idle: GameAudioStatus = { ...emptyGameAudioStatus(), supported: true, capture_supported: true,
  context: { room_generation: "room-a", voice_operation: "voice-a", share_binding_id: "share-a" },
  phase: "disabled", publication_state: "not_published", cleanup_confirmed: true, can_retry: true, revision: "1",
  receivers: [{ peer_id: "peer-a", member_session_id: "member-a", share_generation: "1", declaration: "fresh", received_packets: "0", decoded_frames: "0", rendered_frames: "0", volume_percent: 100, muted: false, reason: null }] };
async function install(page: Page, receiveOnly = false) {
  await page.addInitScript(fixture => {
    localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName: "伴音验收", preferences: { ...fixture.preferences, loopback: "exclude" } }));
    const b: GameBackend = { game: fixture.game, video: fixture.video, snapshot: fixture.snapshot, calls: [], holdStart: false, starts: [], holdPoll: false, polls: [], holdVideoStart: false, videoStarts: [] };
    if (fixture.receiveOnly) {
      b.game.capture_supported = false;
      b.game.context.share_binding_id = null;
    }
    window.__gameBackend = b;
    let callback = 1;
    const clone = <T,>(value: T): T => structuredClone(value);
    Object.assign(window, { __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} }, __TAURI_INTERNALS__: {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } }, transformCallback: () => callback++, unregisterCallback: () => {},
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        b.calls.push({ command, args });
        if (command === "plugin:event|listen") return callback++;
        if (command === "configure_ptt" || command === "get_ptt_status") {
          const config = (args.config ?? { enabled: false, scope: "local", key: fixture.preferences.pttKey }) as { enabled: boolean; scope: string; key: string };
          return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key, active_key: null, registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
        }
        if (command === "get_room_snapshot") return clone(b.snapshot);
        if (command === "update_audio_state") { Object.assign(b.snapshot, { muted: args.muted, deafened: args.deafened }); return clone(b.snapshot); }
        if (command === "leave_room") { b.snapshot = fixture.disconnected; b.game = { ...fixture.game, phase: "stopped", context: { room_generation: null, voice_operation: null, share_binding_id: null } }; return clone(b.snapshot); }
        if (command === "get_game_audio_status") {
          const captured = clone(b.game);
          if (b.holdPoll) { b.holdPoll = false; return new Promise(resolve => b.polls.push(() => resolve(captured))); }
          return captured;
        }
        if (command === "list_loopback_selections") return { share_binding_id: b.game.context.share_binding_id, selections: [{ selection_id: "selection-a", app_label: "测试游戏及子进程", bound_video_source_id: "window:a" }] };
        if (command === "start_game_audio") {
          const request = args.request as { mode: "include_process_tree" | "exclude_lanvox_tree" };
          b.game = { ...b.game, phase: "activation_pending", requested_mode: request.mode, operation_id: "operation-a", cleanup_confirmed: false, can_retry: false, revision: "2" };
          const captured = clone(b.game);
          if (b.holdStart) return new Promise(resolve => b.starts.push(() => resolve(captured)));
          return captured;
        }
        if (command === "stop_game_audio") { b.game = { ...b.game, phase: "cleanup_unconfirmed", publication_state: "retired", cleanup_confirmed: false, can_retry: false, revision: "3" }; return clone(b.game); }
        if (command === "select_game_audio_peer") { b.game.selected_peer_id = args.peerId as string | null; return clone(b.game); }
        if (command === "set_game_audio_volume") { b.game.receivers[0].volume_percent = args.volumePercent as number; return clone(b.game); }
        if (command === "set_game_audio_muted") { b.game.receivers[0].muted = args.muted as boolean; return clone(b.game); }
        if (command === "list_capture_sources") return [{ id: "window:a", kind: "Window", title: "测试窗口A", width: 800, height: 450, is_primary: false }, { id: "window:b", kind: "Window", title: "测试窗口B", width: 800, height: 450, is_primary: false }];
        if (command === "start_screen_share") {
          b.video = { ...fixture.video, active: true, capture_state: "active", capture_backend: "wgc_cpu", preview_valid: true, source_id: args.sourceId as string, source_generation: args.sourceId === "window:a" ? "1" : "2", width: 800, height: 450 };
          const captured = clone(b.video);
          if (b.holdVideoStart) return new Promise(resolve => b.videoStarts.push(() => resolve(captured)));
          return captured;
        }
        if (command === "stop_screen_share") { b.video = { ...fixture.video, capture_state: "stopped", capture_cleanup_confirmed: true }; b.game = { ...fixture.game, phase: "stopped", context: { ...fixture.game.context, share_binding_id: "share-b" } }; return clone(b.video); }
        if (command === "get_video_telemetry") return clone(b.video);
        if (command === "probe_video_capabilities") return { os: "windows", capture_backends: ["wgc"], encoder_backends: [], supported_codecs: [], max_fps: 60, supports_wgc: true, supports_process_loopback: true };
        if (command === "get_platform_info") return { os: "windows", arch: "x86_64", is_mobile: false, supports_tun_mode: false };
        if (command === "get_audio_telemetry") return fixture.audio;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "load_docker_credential") return { supported: false, credential: null };
        if (command.startsWith("list_") || command === "get_voice_codec_status") return [];
        return null;
      },
    } });
  }, { game: idle, receiveOnly, video: emptyVideoTelemetry(), preferences: { ...defaultPreferences, pttEnabled: false },
    snapshot: { ...emptySnapshot(), connected: true, room_name: "伴音测试房", local_peer_id: "self", ticket_uri: "game:room-a" }, disconnected: emptySnapshot(),
    audio: emptyAudioTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus() });
}
const panel = (page: Page) => page.getByRole("region", { name: "共享伴音", exact: true });
const stage = (page: Page) => page.getByRole("region", { name: "屏幕共享", exact: true });
async function share(page: Page) {
  await stage(page).getByRole("button", { name: "选择共享窗口 / 屏幕", exact: true }).click();
  await stage(page).getByRole("button", { name: /测试窗口A/ }).click();
  await stage(page).getByRole("button", { name: "开始共享", exact: true }).click();
  await expect(panel(page).getByRole("button", { name: "刷新伴音应用" })).toBeEnabled();
}
async function consent(page: Page, exclude = false) {
  await panel(page).getByRole("combobox", { name: "伴音模式" }).click();
  await page.getByRole("option", { name: exclude ? "除 LanVox 外的系统声音" : "该应用及子进程的声音", exact: true }).click();
  await panel(page).getByRole("button", { name: "刷新伴音应用" }).click();
  if (!exclude) {
    await panel(page).getByRole("combobox", { name: "伴音应用" }).click();
    await page.getByRole("option", { name: "测试游戏及子进程", exact: true }).click();
  }
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeEnabled();
}

test("legacy and malformed statuses cannot grant capture or retry", () => {
  expect(normalizeGameAudioStatus({ active: true, enabled: true, cleanup_confirmed: true })).toMatchObject({ phase: "unknown", capture_supported: false, cleanup_confirmed: false, can_retry: false });
  expect(normalizeGameAudioStatus({ ...idle, revision: "18446744073709551616" }).phase).toBe("unknown");
  expect(normalizeGameAudioStatus({ ...idle, phase: "cleanup_unconfirmed", can_retry: true }).can_retry).toBe(false);
  expect(gameAudioReasonLabel(null)).toBeNull();
  expect(gameAudioReasonLabel("access_denied")).toBe("系统拒绝访问该应用的声音。");
  expect(gameAudioReasonLabel("future_backend_code")).toBe("伴音遇到问题，具体原因尚未确认。");
});

test("saved exclude preference never starts capture; explicit include sends only opaque binding and selection", async ({ page }) => {
  await install(page); await page.goto("/"); await share(page);
  await expect(panel(page).getByRole("combobox", { name: "伴音模式" })).toContainText("请选择伴音范围");
  expect(await page.evaluate(() => window.__gameBackend.calls.filter(call => call.command === "start_game_audio"))).toHaveLength(0);
  await consent(page); await panel(page).getByRole("button", { name: "开启伴音" }).click();
  await expect(panel(page)).toContainText("正在准备伴音");
  await expect(panel(page)).not.toContainText("资源释放尚未确认");
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeDisabled();
  expect(await page.evaluate(() => window.__gameBackend.calls.filter(call => call.command === "start_game_audio").map(call => call.args))).toEqual([{ request: { mode: "include_process_tree", selection_id: "selection-a", share_binding_id: "share-a" } }]);
});

test("exclude is explicit, first PCM is capture only, and unconfirmed cleanup blocks retries", async ({ page }) => {
  await install(page); await page.goto("/"); await share(page); await consent(page, true);
  await expect(panel(page)).toContainText("将共享通知和其他应用的声音");
  await panel(page).getByRole("button", { name: "开启伴音" }).click();
  await expect(panel(page)).toContainText("正在准备伴音");
  await page.evaluate(() => Object.assign(window.__gameBackend.game, { phase: "live", captured_blocks: "1", publication_state: "preparing" }));
  await expect(panel(page)).toContainText("正在采集伴音"); await expect(panel(page)).toContainText("共享事务尚未提交");
  await expect(panel(page)).not.toContainText("资源释放尚未确认");
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeDisabled();
  await panel(page).getByRole("button", { name: "停止伴音" }).click();
  await expect(panel(page)).toContainText("发送许可已关闭，资源释放尚未确认");
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeDisabled();
  expect(await page.evaluate(() => window.__gameBackend.calls.filter(call => call.command === "stop_game_audio").map(call => call.args))).toEqual([{ operationId: "operation-a" }]);
  expect(await page.evaluate(() => window.__gameBackend.calls.filter(call => call.command === "start_game_audio")[0].args)).toEqual({ request: { mode: "exclude_lanvox_tree", selection_id: null, share_binding_id: "share-a" } });
});

test("an old status poll cannot overwrite a newer start response", async ({ page }) => {
  await install(page); await page.goto("/"); await share(page); await consent(page);
  await page.evaluate(() => { window.__gameBackend.holdPoll = true; });
  await expect.poll(() => page.evaluate(() => window.__gameBackend.polls.length)).toBe(1);
  await panel(page).getByRole("button", { name: "开启伴音" }).click();
  await expect(panel(page)).toContainText("正在准备伴音");
  await page.evaluate(() => window.__gameBackend.polls.shift()!());
  await expect(panel(page)).toContainText("正在准备伴音");
  await expect(panel(page).getByRole("button", { name: "停止伴音" })).toBeEnabled();
});

test("share source replacement fences a delayed start and requires fresh consent", async ({ page }) => {
  await install(page); await page.goto("/"); await share(page); await consent(page);
  await page.evaluate(() => { window.__gameBackend.holdStart = true; });
  await panel(page).getByRole("button", { name: "开启伴音" }).click();
  await expect.poll(() => page.evaluate(() => window.__gameBackend.starts.length)).toBe(1);
  await stage(page).getByRole("button", { name: "停止共享", exact: true }).click();
  await stage(page).getByRole("button", { name: "切换共享源", exact: true }).click();
  await stage(page).getByRole("button", { name: /测试窗口B/ }).click();
  await stage(page).getByRole("button", { name: "开始共享", exact: true }).click();
  await page.evaluate(() => window.__gameBackend.starts.shift()!());
  await expect(panel(page)).not.toContainText("正在准备伴音");
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeDisabled();
  await expect(panel(page).getByRole("combobox", { name: "伴音模式" })).toContainText("请选择伴音范围");
  expect(await page.evaluate(() => window.__gameBackend.calls.filter(call => call.command === "start_game_audio"))).toHaveLength(1);
});

test("room leave cannot be revived by a delayed capture request", async ({ page }) => {
  await install(page); await page.goto("/"); await share(page); await consent(page);
  await page.evaluate(() => { window.__gameBackend.holdStart = true; });
  await panel(page).getByRole("button", { name: "开启伴音" }).click();
  await expect.poll(() => page.evaluate(() => window.__gameBackend.starts.length)).toBe(1);
  await page.getByRole("button", { name: "退出", exact: true }).click();
  await expect(panel(page)).toHaveCount(0);
  await page.evaluate(() => window.__gameBackend.starts.shift()!());
  await expect(panel(page)).toHaveCount(0);
  expect(await page.evaluate(() => window.__gameBackend.calls.filter(call => call.command === "start_game_audio"))).toHaveLength(1);
});

test("receive selection, gain and mute remain separate from voice volume", async ({ page }) => {
  await install(page, true); await page.goto("/");
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeDisabled();
  await expect(panel(page).getByRole("combobox", { name: "接收伴音来源" })).toBeEnabled();
  await panel(page).getByRole("combobox", { name: "接收伴音来源" }).click();
  await page.getByRole("option", { name: /声明含伴音/ }).click();
  await expect(panel(page).getByRole("slider", { name: "伴音音量" })).toBeVisible();
  await panel(page).getByRole("slider", { name: "伴音音量" }).fill("175");
  await expect(panel(page)).toContainText("175%");
  await panel(page).getByRole("button", { name: "静音伴音", exact: true }).click();
  await expect(panel(page).getByRole("button", { name: "取消伴音静音" })).toBeVisible();
  const calls = await page.evaluate(() => window.__gameBackend.calls);
  expect(calls.some(call => call.command === "set_peer_volume")).toBe(false);
  expect(calls.filter(call => call.command === "set_game_audio_volume").map(call => call.args)).toEqual([{ peerId: "peer-a", volumePercent: 175 }]);
  expect(calls.some(call => call.command === "start_game_audio")).toBe(false);
});

test("local video preparation keeps independent receiver controls and status polling available", async ({ page }) => {
  await install(page); await page.goto("/");
  await expect(panel(page).getByRole("combobox", { name: "接收伴音来源" })).toBeEnabled();
  await page.evaluate(() => { window.__gameBackend.holdVideoStart = true; });
  await stage(page).getByRole("button", { name: "选择共享窗口 / 屏幕", exact: true }).click();
  await stage(page).getByRole("button", { name: /测试窗口A/ }).click();
  await stage(page).getByRole("button", { name: "开始共享", exact: true }).click();
  await expect.poll(() => page.evaluate(() => window.__gameBackend.videoStarts.length)).toBe(1);
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeDisabled();
  await expect(panel(page).getByRole("combobox", { name: "接收伴音来源" })).toBeEnabled();
  await panel(page).getByRole("combobox", { name: "接收伴音来源" }).click();
  await page.getByRole("option", { name: /声明含伴音/ }).click();
  await expect(panel(page).getByRole("slider", { name: "伴音音量" })).toBeEnabled();
  await page.evaluate(() => { window.__gameBackend.game.receivers[0].received_packets = "23"; });
  await expect(panel(page)).toContainText("接收 23 包");
  await page.evaluate(() => window.__gameBackend.videoStarts.shift()!());
});

test("native reasons use reviewed Chinese messages and unknown reasons never expose raw diagnostics", async ({ page }) => {
  await install(page); await page.goto("/");
  await page.evaluate(() => Object.assign(window.__gameBackend.game, { phase: "failed", reason: "access_denied" }));
  await expect(panel(page)).toContainText("系统拒绝访问该应用的声音。");
  await expect(panel(page)).not.toContainText("access_denied");
  await page.evaluate(() => { window.__gameBackend.game.reason = "future_backend_code"; });
  await expect(panel(page)).toContainText("伴音遇到问题，具体原因尚未确认。");
  await expect(panel(page)).not.toContainText("future_backend_code");
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeDisabled();
});

test("deafen describes continued upstream permission and does not restart or stop capture", async ({ page }) => {
  await install(page); await page.goto("/"); await share(page); await consent(page);
  await panel(page).getByRole("button", { name: "开启伴音" }).click();
  await expect(panel(page)).toContainText("正在准备伴音");
  await page.getByRole("button", { name: "关闭声音", exact: true }).first().click();
  await expect(panel(page)).toContainText("已经授权的伴音仍可能继续发送");
  expect(await page.evaluate(() => window.__gameBackend.calls.filter(call => call.command === "stop_game_audio"))).toHaveLength(0);
  expect(await page.evaluate(() => window.__gameBackend.calls.filter(call => call.command === "start_game_audio"))).toHaveLength(1);
});

test("browser demo has no fake game capture or receiver activity", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect(panel(page)).toContainText("浏览器演示不采集或播放系统伴音");
  await expect(panel(page).getByRole("button", { name: "开启伴音" })).toBeDisabled();
  await expect(panel(page).getByRole("combobox", { name: "接收伴音来源" })).toBeDisabled();
  await expect(panel(page)).not.toContainText("正在采集伴音");
});
