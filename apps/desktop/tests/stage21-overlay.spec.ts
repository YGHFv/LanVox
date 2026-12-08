import { expect, test, type Page } from "@playwright/test";
import { emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot, emptyVideoTelemetry } from "../src/lib/lanvoxApi";
import { defaultPreferences } from "../src/lib/preferences";
import { emptyGameAudioStatus } from "../src/lib/gameAudio";
import { normalizeOverlayStatus, overlayCanOpen, overlayReasonLabel, type OverlayStatus } from "../src/lib/overlay";

interface OverlayBackend {
  status: unknown;
  calls: { command: string; args: Record<string, unknown> }[];
  failRead: boolean;
  holdRead: boolean;
  reads: (() => void)[];
  leave: (() => void)[];
}
declare global { interface Window { __overlayBackend: OverlayBackend; __overlayBlock?: Promise<unknown> } }
const idle: OverlayStatus = { supported: true, phase: "disabled", context_id: "context-a",
  operation_id: null, exit_key: null, reason: null, cleanup_confirmed: true };
const visible: OverlayStatus = { ...idle, phase: "visible", operation_id: "operation-a",
  exit_key: "Ctrl+Alt+Shift+O", cleanup_confirmed: false };

async function install(page: Page, options: { os?: string; status?: unknown } = {}) {
  await page.addInitScript(fixture => {
    localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName: "悬浮层验收",
      preferences: { ...fixture.preferences, pttEnabled: false, overlayEnabled: true } }));
    const b: OverlayBackend = { status: fixture.status, calls: [], failRead: false, holdRead: false, reads: [], leave: [] };
    window.__overlayBackend = b;
    let callback = 1;
    const clone = <T,>(value: T): T => structuredClone(value);
    Object.assign(window, { __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} }, __TAURI_INTERNALS__: {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: () => callback++, unregisterCallback: () => {},
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        b.calls.push({ command, args });
        if (command === "plugin:event|listen") return callback++;
        if (command === "configure_ptt" || command === "get_ptt_status") {
          const config = (args.config ?? { enabled: false, scope: "local", key: fixture.preferences.pttKey }) as { enabled: boolean; scope: string; key: string };
          return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key,
            active_key: null, registration: "disabled", hold: "idle", reason: null,
            manual_muted: false, effective_muted: false, revision: "1" };
        }
        if (command === "get_game_overlay_status") {
          if (b.failRead) throw new Error("fixture-read-failed");
          const captured = clone(b.status);
          if (b.holdRead) { b.holdRead = false; return new Promise(resolve => b.reads.push(() => resolve(captured))); }
          return captured;
        }
        if (command === "open_game_overlay") {
          // The real manager's context comparison is covered by native tests;
          // here verify production UI supplies the exact opaque context.
          if (args.contextId !== (b.status as OverlayStatus).context_id) throw new Error("fixture-context-changed");
          b.status = { ...fixture.idle, phase: "visible", operation_id: "operation-a",
            exit_key: "Ctrl+Alt+Shift+O", cleanup_confirmed: false };
          return clone(b.status);
        }
        if (command === "close_game_overlay") {
          if (args.operationId === (b.status as OverlayStatus).operation_id) {
            b.status = { ...(b.status as OverlayStatus), phase: "closing", cleanup_confirmed: false };
          }
          return clone(b.status);
        }
        if (command === "leave_room") return new Promise((_resolve, reject) => b.leave.push(() => reject(new Error("fixture-leave-failed"))));
        if (command === "get_room_snapshot" || command === "update_audio_state") return fixture.snapshot;
        if (command === "get_platform_info") return { os: fixture.os, arch: "x86_64", is_mobile: fixture.os === "android", supports_tun_mode: false };
        if (command === "get_audio_telemetry") return fixture.audio;
        if (command === "get_game_audio_status") return fixture.game;
        if (command === "get_video_telemetry") return fixture.video;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "load_docker_credential") return { supported: false, credential: null };
        if (command === "set_input_gain") return 100;
        if (command.startsWith("list_") || command === "get_voice_codec_status") return [];
        return null;
      },
    } });
  }, { status: options.status ?? idle, idle, os: options.os ?? "windows", preferences: defaultPreferences,
    snapshot: { ...emptySnapshot(), connected: true, room_name: "悬浮层房间", local_peer_id: "self", ticket_uri: "fixture:overlay-a" },
    audio: emptyAudioTelemetry(), game: emptyGameAudioStatus(), video: emptyVideoTelemetry(),
    ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus() });
}
const dialog = (page: Page) => page.getByRole("dialog");
const toggle = (page: Page) => dialog(page).getByRole("switch", { name: "显示桌面悬浮层", exact: true });
const status = (page: Page) => dialog(page).getByRole("status", { name: "悬浮层状态", exact: true });
async function settings(page: Page) {
  await page.getByRole("button", { name: "打开设置", exact: true }).first().click();
  await dialog(page).getByRole("button", { name: "悬浮窗", exact: true }).click();
}
async function check(page: Page) {
  await dialog(page).getByRole("button", { name: "检查悬浮层状态", exact: true }).click();
}
async function calls(page: Page, command: string) {
  return page.evaluate(command => window.__overlayBackend.calls.filter(call => call.command === command), command);
}

test("overlay schema requires context and cleanup facts; unknown codes never become UI text", () => {
  expect(normalizeOverlayStatus(idle)).toEqual(idle);
  const { context_id: _context, ...legacy } = idle;
  for (const value of [null, [], legacy, { ...visible, operation_id: null }, { ...visible, exit_key: null },
    { ...idle, cleanup_confirmed: "true" }, { ...idle, context_id: "" }, { ...idle, phase: "future" }]) {
    expect(normalizeOverlayStatus(value)).toBeNull();
  }
  expect(overlayCanOpen(normalizeOverlayStatus({ ...idle, context_id: null }))).toBe(false);
  expect(overlayCanOpen(normalizeOverlayStatus({ ...idle, phase: "failed", cleanup_confirmed: false }))).toBe(false);
  expect(overlayCanOpen(normalizeOverlayStatus({ ...idle, phase: "failed" }))).toBe(true);
  expect(overlayReasonLabel("raw_hresult_future")).not.toContain("raw_hresult_future");
  expect(overlayReasonLabel("opening_timeout")).toContain("超时");
  expect(overlayReasonLabel("layout_unavailable")).toContain("显示器布局");
  expect(overlayReasonLabel("render_failed")).toContain("绘制失败");
});

test("production settings stay off by default and send only selected corner plus native context", async ({ page }) => {
  await install(page); await page.goto("/"); await settings(page);
  await expect(toggle(page)).toBeEnabled(); await expect(toggle(page)).not.toBeChecked();
  expect(await calls(page, "open_game_overlay")).toHaveLength(0);
  const boundary = await page.evaluate(() => window.__overlayBackend.calls.length);
  await dialog(page).getByRole("combobox", { name: "悬浮层位置" }).click();
  await page.getByRole("option", { name: "左下角", exact: true }).click();
  await toggle(page).locator("..").click();
  await expect(status(page)).toContainText("Ctrl+Alt+Shift+O");
  expect((await calls(page, "open_game_overlay")).map(call => call.args)).toEqual([{ corner: "bottom_left", contextId: "context-a" }]);
  await expect(dialog(page).getByRole("combobox", { name: "悬浮层位置" })).toBeDisabled();
  await expect(dialog(page)).not.toContainText("资源退出尚未确认");
  const extra = await page.evaluate(boundary => window.__overlayBackend.calls.slice(boundary).map(call => call.command), boundary);
  expect(extra.filter(command => /^(start_|configure_ptt|update_audio_state|join_room)/.test(command))).toEqual([]);
  await dialog(page).getByRole("button", { name: "关闭", exact: true }).click();
  await settings(page); await expect(toggle(page)).toBeChecked();
  expect(await calls(page, "open_game_overlay")).toHaveLength(1);
  await toggle(page).locator("..").click();
  await expect(status(page)).toContainText("正在关闭");
  expect((await calls(page, "close_game_overlay")).map(call => call.args)).toEqual([{ operationId: "operation-a" }]);
  await expect(toggle(page)).toBeDisabled();
});

test("native self-close and cleanup recovery are observed without automatic restart", async ({ page }) => {
  await install(page, { status: visible }); await page.clock.install(); await page.goto("/"); await settings(page);
  await expect(toggle(page)).toBeChecked();
  await page.evaluate(idle => { window.__overlayBackend.status = idle; }, idle);
  await page.clock.runFor(1_100);
  await expect(toggle(page)).not.toBeChecked(); await expect(toggle(page)).toBeEnabled();
  expect(await calls(page, "open_game_overlay")).toHaveLength(0);
  await page.evaluate(idle => { window.__overlayBackend.status = { ...idle, phase: "failed", cleanup_confirmed: false, reason: "cleanup_unconfirmed" }; }, idle);
  await check(page); await expect(dialog(page).getByRole("button", { name: "重试开启" })).toBeDisabled();
  await page.evaluate(idle => { window.__overlayBackend.status = { ...idle, phase: "failed", reason: "hotkey_conflict" }; }, idle);
  await check(page); await expect(dialog(page)).toContainText("退出快捷键已被占用");
  await expect(dialog(page).getByRole("button", { name: "重试开启" })).toBeEnabled();
  expect(await calls(page, "open_game_overlay")).toHaveLength(0);
});

test("busy effect plus unreadable status retains only the trusted exact cleanup target", async ({ page }) => {
  await install(page, { status: visible }); await page.goto("/"); await settings(page);
  await expect(toggle(page)).toBeChecked();
  await page.evaluate(() => {
    window.__overlayBackend.failRead = true;
    // Drive the real room action while keeping Settings mounted. The native
    // leave is held/rejected so this tests both busy edges without a new room.
    document.querySelector<HTMLButtonElement>(".room-summary-actions .btn-danger-ghost")!.click();
  });
  await expect.poll(() => page.evaluate(() => window.__overlayBackend.leave.length)).toBe(1);
  await page.evaluate(() => window.__overlayBackend.leave.shift()!());
  const close = dialog(page).getByRole("button", { name: "关闭上次确认的悬浮层" });
  await expect(close).toBeEnabled(); await expect(status(page)).toContainText("尚未确认");
  await expect(toggle(page)).toBeDisabled();
  await close.click();
  expect((await calls(page, "close_game_overlay")).map(call => call.args)).toEqual([{ operationId: "operation-a" }]);
  expect(await calls(page, "open_game_overlay")).toHaveLength(0);
});

test("unknown DTO cannot replace a trusted cleanup ID or grant a new open context", async ({ page }) => {
  await install(page, { status: visible }); await page.goto("/"); await settings(page);
  await expect(toggle(page)).toBeChecked();
  await page.evaluate(() => { window.__overlayBackend.status = { phase: "visible", operation_id: "injected-id", cleanup_confirmed: true }; });
  await check(page); await expect(status(page)).toContainText("尚未确认");
  await dialog(page).getByRole("button", { name: "关闭上次确认的悬浮层" }).click();
  expect((await calls(page, "close_game_overlay")).map(call => call.args)).toEqual([{ operationId: "operation-a" }]);
  await page.evaluate(idle => { window.__overlayBackend.status = { ...idle, context_id: null }; }, idle);
  await check(page); await expect(toggle(page)).toBeDisabled();
  await expect(dialog(page).getByRole("button", { name: "关闭上次确认的悬浮层" })).toHaveCount(0);
  expect(await calls(page, "open_game_overlay")).toHaveLength(0);
});

test("status polling remains single-flight and stops when settings unmount", async ({ page }) => {
  await install(page); await page.clock.install(); await page.goto("/"); await settings(page);
  await expect(toggle(page)).toBeEnabled();
  await page.evaluate(() => Object.defineProperty(document, "hidden", { configurable: true, value: true }));
  const hiddenCount = (await calls(page, "get_game_overlay_status")).length;
  await page.clock.runFor(2_100);
  expect(await calls(page, "get_game_overlay_status")).toHaveLength(hiddenCount);
  await page.evaluate(() => {
    Object.defineProperty(document, "hidden", { configurable: true, value: false });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await expect.poll(async () => (await calls(page, "get_game_overlay_status")).length).toBeGreaterThan(hiddenCount);
  await expect(toggle(page)).toBeEnabled();
  await page.evaluate(() => { window.__overlayBackend.holdRead = true; });
  await check(page);
  await expect.poll(() => page.evaluate(() => window.__overlayBackend.reads.length)).toBe(1);
  const count = (await calls(page, "get_game_overlay_status")).length;
  await page.clock.runFor(5_100);
  expect(await calls(page, "get_game_overlay_status")).toHaveLength(count);
  await dialog(page).getByRole("button", { name: "关闭", exact: true }).click();
  await page.evaluate(() => window.__overlayBackend.reads.shift()!());
  await page.clock.runFor(2_100);
  expect(await calls(page, "get_game_overlay_status")).toHaveLength(count);
  await settings(page); await expect(toggle(page)).toBeEnabled();
  expect(await calls(page, "open_game_overlay")).toHaveLength(0);
});

// Vite serves the actual production modules here so direct helper imports and
// the mounted App share one module-scoped IPC queue. Normal UI tests above use
// the production build on :1421; these two queue barriers use source on :1420.
async function blockQueue(page: Page) {
  await page.evaluate(async () => {
    const path = "/src/lib/overlayApi.ts";
    const { overlayApi } = await import(path);
    window.__overlayBackend.holdRead = true;
    window.__overlayBlock = overlayApi.getStatus().catch(() => null);
  });
  await expect.poll(() => page.evaluate(() => window.__overlayBackend.reads.length)).toBe(1);
}
test("queued open is canceled before invoke when the settings component unmounts", async ({ page }) => {
  await install(page); await page.clock.install(); await page.clock.pauseAt(new Date(Date.now() + 1_000));
  await page.goto("http://127.0.0.1:1420/"); await settings(page);
  await expect(toggle(page)).toBeEnabled(); await blockQueue(page);
  await toggle(page).locator("..").click();
  await expect(dialog(page).getByRole("button", { name: "正在同步…" })).toBeDisabled();
  await dialog(page).getByRole("button", { name: "关闭", exact: true }).click();
  await page.evaluate(async () => { window.__overlayBackend.reads.shift()!(); await window.__overlayBlock; });
  await settings(page); await expect(toggle(page)).toBeEnabled();
  expect(await calls(page, "open_game_overlay")).toHaveLength(0);
});

test("an explicitly queued exact close survives settings unmount and keeps the original ID", async ({ page }) => {
  await install(page, { status: visible }); await page.clock.install(); await page.clock.pauseAt(new Date(Date.now() + 1_000));
  await page.goto("http://127.0.0.1:1420/"); await settings(page);
  await expect(toggle(page)).toBeChecked(); await blockQueue(page);
  await toggle(page).locator("..").click();
  await expect(dialog(page).getByRole("button", { name: "正在同步…" })).toBeDisabled();
  await dialog(page).getByRole("button", { name: "关闭", exact: true }).click();
  await page.evaluate(async () => {
    window.__overlayBackend.status = { ...(window.__overlayBackend.status as OverlayStatus), operation_id: "successor-b" };
    window.__overlayBackend.reads.shift()!(); await window.__overlayBlock;
  });
  await expect.poll(async () => (await calls(page, "close_game_overlay")).length).toBe(1);
  expect((await calls(page, "close_game_overlay"))[0].args).toEqual({ operationId: "operation-a" });
  await settings(page); await expect(toggle(page)).toBeChecked();
  expect(await page.evaluate(() => (window.__overlayBackend.status as OverlayStatus).operation_id)).toBe("successor-b");
});

test("native Android status is unsupported without invoking desktop overlay commands", async ({ page }) => {
  await install(page, { os: "android" }); await page.goto("/"); await settings(page);
  await expect(status(page)).toContainText("暂不支持"); await expect(toggle(page)).toBeDisabled();
  expect(await page.evaluate(() => window.__overlayBackend.calls.filter(call => /game_overlay/.test(call.command)))).toEqual([]);
});

test("browser settings do not simulate an active native overlay", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "设置", exact: true }).click();
  await dialog(page).getByRole("button", { name: "悬浮窗", exact: true }).click();
  await expect(toggle(page)).not.toBeChecked(); await expect(toggle(page)).toBeDisabled();
  await expect(status(page)).toContainText("暂不支持");
  await page.setViewportSize({ width: 320, height: 900 });
  const bounds = await dialog(page).locator('[aria-label="桌面透明悬浮层设置"]').evaluate(element => {
    const rect = element.getBoundingClientRect();
    return { left: rect.left, right: rect.right, viewport: window.innerWidth, overflow: element.scrollWidth - element.clientWidth };
  });
  expect(bounds.left).toBeGreaterThanOrEqual(0);
  expect(bounds.right).toBeLessThanOrEqual(bounds.viewport);
  expect(bounds.overflow).toBeLessThanOrEqual(1);
});
