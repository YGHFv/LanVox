import { expect, test, type Page } from "@playwright/test";
import { emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot, emptyVideoTelemetry } from "../src/lib/lanvoxApi";
import { defaultPreferences, parsePreferencesImport, PREFERENCES_SCHEMA, readCachedProfile } from "../src/lib/preferences";
import { DEFAULT_PTT_KEY, normalizePttStatus, pttStatusLabel, type PttConfig, type PttStatus } from "../src/lib/ptt";

interface PttBackend {
  calls: { command: string; args: Record<string, unknown> }[];
  config: PttConfig;
  status: PttStatus;
  conflict: boolean;
  holdNext: boolean;
  holdAll: boolean;
  held: (() => void)[];
  failAudio: boolean;
  holdNextStatus: boolean;
  heldStatus: (() => void)[];
}

// Production UI/store/API with only native IPC replaced. This cannot certify
// RegisterHotKey, physical release, secure desktops or actual media admission.
async function installBackend(page: Page, options: { connected?: boolean; global?: boolean; enabled?: boolean; conflict?: boolean; holdStartup?: boolean } = {}) {
  await page.addInitScript((fixture) => {
    localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName: "PTT验收", preferences: fixture.preferences }));
    const callbacks = new Map<number, (payload: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    let next = 1;
    let revision = 0;
    let snapshot = fixture.snapshot;
    const status = (config: PttConfig): PttStatus => ({ supported: true, enabled: config.enabled,
      scope: config.scope, requested_key: config.key, active_key: config.enabled && config.scope === "windows_global" && !backend.conflict ? config.key : null,
      registration: config.enabled && config.scope === "windows_global" ? backend.conflict ? "conflict" : "registered" : "disabled",
      hold: config.enabled && config.scope === "windows_global" ? backend.conflict ? "blocked" : "waiting_release" : "idle",
      reason: backend.conflict ? "registration_conflict" : null, manual_muted: backend?.status?.manual_muted ?? false,
      effective_muted: (backend?.status?.manual_muted ?? false) || snapshot.deafened || (config.enabled && config.scope === "windows_global"), revision: String(++revision) });
    const backend: PttBackend = { calls: [], config: { enabled: fixture.preferences.pttEnabled,
      scope: fixture.preferences.pttScope, key: fixture.preferences.pttKey }, status: null as unknown as PttStatus,
      conflict: fixture.conflict, holdNext: false, holdAll: fixture.holdStartup, held: [],
      failAudio: false, holdNextStatus: false, heldStatus: [] };
    backend.status = status(backend.config);
    const publish = () => {
      for (const [id, listener] of listeners) if (listener.event === "lanvox://room-snapshot") {
        callbacks.get(listener.handler)?.({ event: listener.event, id, payload: structuredClone(snapshot) });
      }
    };
    const harness = window as unknown as { __pttBackend: PttBackend; __TAURI_INTERNALS__: unknown; __TAURI_EVENT_PLUGIN_INTERNALS__: unknown };
    harness.__pttBackend = backend;
    harness.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: (_event: string, id: number) => listeners.delete(id) };
    harness.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: (callback: (payload: unknown) => void) => { const id = next++; callbacks.set(id, callback); return id; },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        backend.calls.push({ command, args });
        if (command === "configure_ptt") {
          backend.config = args.config as PttConfig;
          const captured = status(backend.config);
          backend.status = captured;
          snapshot.muted = captured.effective_muted;
          publish();
          if (backend.holdNext || backend.holdAll) {
            backend.holdNext = false;
            return new Promise((resolve) => backend.held.push(() => resolve(captured)));
          }
          return captured;
        }
        if (command === "get_ptt_status") {
          const captured = structuredClone(backend.status);
          if (backend.holdNextStatus) {
            backend.holdNextStatus = false;
            return new Promise((resolve) => backend.heldStatus.push(() => resolve(captured)));
          }
          return captured;
        }
        if (command === "update_audio_state") {
          if (backend.failAudio) throw new Error("PTT_PRE_MUTE_FAILED");
          backend.status.manual_muted = args.muted as boolean;
          backend.status.effective_muted = (args.muted as boolean) || (args.deafened as boolean) || (backend.config.enabled && backend.config.scope === "windows_global");
          snapshot = { ...snapshot, muted: backend.status.effective_muted, deafened: args.deafened as boolean };
          publish(); return structuredClone(snapshot);
        }
        if (command === "get_room_snapshot") return structuredClone(snapshot);
        if (command === "create_room" || command === "join_room") {
          snapshot = { ...snapshot, connected: true, room_name: "原生PTT验收房", local_peer_id: "self" };
          return structuredClone(snapshot);
        }
        if (command === "plugin:event|listen") { const id = next++; listeners.set(id, { event: args.event as string, handler: args.handler as number }); return id; }
        if (command === "plugin:event|unlisten") return;
        if (command === "get_platform_info") return { os: "windows", arch: "x86_64", is_mobile: false, supports_tun_mode: false };
        if (command === "probe_video_capabilities") return { os: "windows", capture_backends: [], encoder_backends: [], supported_codecs: [], max_fps: 0, supports_wgc: false, supports_process_loopback: false };
        if (command === "get_audio_telemetry") return fixture.audio;
        if (command === "get_video_telemetry") return fixture.video;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "load_docker_credential") return { supported: false, credential: null };
        if (["list_capture_sources", "list_audio_devices", "list_remote_video_peers", "get_voice_codec_status"].includes(command)) return [];
        return null;
      },
    };
  }, { preferences: { ...defaultPreferences, pttEnabled: options.enabled ?? options.global ?? true, pttScope: options.global ? "windows_global" as const : "local" as const },
    snapshot: { ...emptySnapshot(), connected: options.connected ?? true, room_name: options.connected === false ? null : "原生PTT验收房", local_peer_id: "self", ticket_uri: "ptt:fixture" },
    conflict: options.conflict ?? false, holdStartup: options.holdStartup ?? false,
    audio: { ...emptyAudioTelemetry(), running: true }, video: emptyVideoTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus() });
}

const calls = (page: Page, command: string) => page.evaluate((name) =>
  (window as unknown as { __pttBackend: PttBackend }).__pttBackend.calls.filter((call) => call.command === name), command);

async function openAudio(page: Page) {
  await page.getByRole("button", { name: "打开设置", exact: true }).first().click();
  return page.getByRole("dialog");
}

test("old profiles stay local and old v1 exports migrate; unsupported keys are rejected atomically", () => {
  const old = { ...defaultPreferences } as Partial<typeof defaultPreferences>;
  delete old.pttScope; delete old.pttKey;
  const cached = readCachedProfile(JSON.stringify({ displayName: "旧配置", preferences: { pttEnabled: true } }));
  expect(cached.preferences.pttScope).toBe("local");
  const envelope = { schema: PREFERENCES_SCHEMA, version: 1, profile: { displayName: "旧配置", preferences: old } };
  expect(parsePreferencesImport(JSON.stringify(envelope)).preferences.pttKey).toBe(DEFAULT_PTT_KEY);
  expect(() => parsePreferencesImport(JSON.stringify({ ...envelope, profile: { ...envelope.profile,
    preferences: { ...old, pttScope: "windows_global", pttKey: "Space" } } }))).toThrow("pttKey");
});

test("malformed status never confirms a global hold or uses unsafe revision numbers", () => {
  const config: PttConfig = { enabled: true, scope: "windows_global", key: DEFAULT_PTT_KEY };
  const valid: PttStatus = { supported: true, enabled: true, scope: "windows_global", requested_key: config.key,
    active_key: config.key, registration: "registered", hold: "held", reason: null, manual_muted: false, effective_muted: false, revision: "12345678901234567890" };
  expect(normalizePttStatus(valid, config)).toEqual(valid);
  for (const corrupt of [{ supported: false }, { active_key: null }, { manual_muted: true }, { effective_muted: true }, { revision: 1 }, { revision: "01" }]) {
    expect(normalizePttStatus({ ...valid, ...corrupt }, config).registration).toBe("failed");
  }
  const disabled = { ...valid, enabled: false, scope: "local" as const, active_key: null,
    registration: "disabled" as const, hold: "idle" as const, manual_muted: true, effective_muted: true };
  expect(normalizePttStatus(disabled, { ...config, enabled: false, scope: "local" }).manual_muted).toBe(true);
  expect(pttStatusLabel(disabled)).toContain("已手动静音");
  expect(pttStatusLabel({ ...disabled, registration: "failed", reason: "configure_failed" })).toContain("发送状态未知");
  expect(pttStatusLabel({ ...disabled, registration: "failed", reason: "owner_failed" })).toContain("当前发送关闭");
  expect(pttStatusLabel(null)).toContain("发送状态未知");
});

test("global mode ignores DOM Space, pointer hold and ordinary blur while retaining independent manual mute", async ({ page }) => {
  await installBackend(page, { global: true });
  await page.goto("/");
  const global = page.getByRole("status", { name: "全局按键说话状态" });
  await expect(global).toContainText("完全松开");
  await expect(page.getByRole("button", { name: "按住此处或 Space 发言", exact: true })).toHaveCount(0);
  const before = (await calls(page, "update_audio_state")).length;
  await page.keyboard.press("Space");
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  expect((await calls(page, "update_audio_state")).length).toBe(before);
  const mute = page.locator(".voice-dock").getByRole("button", { name: "静音", exact: true });
  await expect(mute).toBeEnabled();
  await mute.click();
  await expect(page.locator(".voice-dock").getByRole("button", { name: "取消静音", exact: true })).toBeVisible();
  expect((await calls(page, "update_audio_state")).at(-1)?.args.muted).toBe(true);
});

test("local mode retains Space press and blur release", async ({ page }) => {
  await installBackend(page);
  await page.goto("/");
  const hold = page.locator("button.ptt-bar");
  await expect(hold).toBeVisible();
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await page.keyboard.down("Space");
  await expect(hold).toContainText("正在发言");
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await expect(hold).toContainText("按住此处");
  await page.keyboard.up("Space");
  expect((await calls(page, "update_audio_state")).some((call) => call.args.muted === false)).toBe(true);
  expect((await calls(page, "update_audio_state")).at(-1)?.args.muted).toBe(true);
});

test("registration conflict keeps sending closed and an explicit retry requires a new native confirmation", async ({ page }) => {
  await installBackend(page, { global: true, conflict: true });
  await page.goto("/");
  await expect(page.getByRole("status", { name: "全局按键说话状态" })).toContainText("快捷键已被占用");
  const dialog = await openAudio(page);
  await page.evaluate(() => { (window as unknown as { __pttBackend: PttBackend }).__pttBackend.conflict = false; });
  await dialog.getByRole("button", { name: "重新应用快捷键", exact: true }).click();
  await expect(dialog.getByRole("status", { name: "按键说话配置状态" })).toContainText("完全松开");
  expect((await calls(page, "configure_ptt")).length).toBeGreaterThanOrEqual(2);
});

test("late configuration reply cannot replace the latest key or its confirmed status", async ({ page }) => {
  await installBackend(page, { global: true });
  await page.goto("/");
  const dialog = await openAudio(page);
  await page.evaluate(() => { (window as unknown as { __pttBackend: PttBackend }).__pttBackend.holdNext = true; });
  await dialog.getByRole("combobox", { name: "全局发言组合键", exact: true }).click();
  await page.getByRole("option", { name: "Ctrl+Shift+F2", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __pttBackend: PttBackend }).__pttBackend.held.length)).toBe(1);
  await dialog.getByRole("combobox", { name: "全局发言组合键", exact: true }).click();
  await page.getByRole("option", { name: "Ctrl+Shift+F3", exact: true }).click();
  await expect(dialog.getByRole("combobox", { name: "全局发言组合键", exact: true })).toContainText("Ctrl+Shift+F3");
  await page.evaluate(() => { (window as unknown as { __pttBackend: PttBackend }).__pttBackend.held.shift()!(); });
  await expect(dialog.getByRole("combobox", { name: "全局发言组合键", exact: true })).toContainText("Ctrl+Shift+F3");
  await expect(dialog.getByRole("status", { name: "按键说话配置状态" })).toContainText("完全松开");
});

test("startup waits for PTT configuration before opening or starting a room", async ({ page }) => {
  await installBackend(page, { connected: false, global: true, holdStartup: true });
  await page.goto("/");
  await expect.poll(() => page.evaluate(() => (window as unknown as { __pttBackend: PttBackend }).__pttBackend.held.length)).toBeGreaterThan(0);
  expect(await calls(page, "start_room_voice")).toHaveLength(0);
  expect(await calls(page, "create_room")).toHaveLength(0);
  await page.evaluate(() => { const b = (window as unknown as { __pttBackend: PttBackend }).__pttBackend; b.holdAll = false; while (b.held.length) b.held.shift()!(); });
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect.poll(async () => (await calls(page, "start_room_voice")).length).toBe(1);
  const commands = await page.evaluate(() => (window as unknown as { __pttBackend: PttBackend }).__pttBackend.calls.map((call) => call.command));
  expect(commands.indexOf("configure_ptt")).toBeLessThan(commands.indexOf("create_room"));
});

test("a cached global profile in a browser reports unsupported and never exposes a local hold button", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 820 });
  await page.addInitScript((preferences) => localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName: "浏览器PTT", preferences })),
    { ...defaultPreferences, pttEnabled: true, pttScope: "windows_global" });
  await page.goto("/");
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect(page.getByRole("status", { name: "全局按键说话状态" })).toContainText("此平台不支持");
  await expect(page.getByRole("button", { name: "按住此处或 Space 发言", exact: true })).toHaveCount(0);
  await page.keyboard.press("Space");
  await expect(page.getByRole("status", { name: "全局按键说话状态" })).toContainText("当前发送关闭");
  expect(await page.getByRole("status", { name: "全局按键说话状态" }).evaluate((element) => {
    const rect = element.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && element.scrollWidth <= element.clientWidth && element.scrollHeight <= element.clientHeight;
  })).toBe(true);
  await page.getByRole("button", { name: "打开导航栏", exact: true }).click();
  await expect(page.locator(".sidebar")).toHaveClass(/is-mobile-open/);
  expect(await page.locator(".voice-dock .ptt-btn").evaluate((element) => {
    const rect = element.getBoundingClientRect();
    const parent = element.closest(".sidebar")!.getBoundingClientRect();
    return rect.left >= parent.left && rect.right <= parent.right && element.scrollWidth <= element.clientWidth;
  })).toBe(true);
});

test("global to local PTT mutes before selecting continuous transport and a failed preparation never dispatches that configuration", async ({ page }) => {
  await installBackend(page, { global: true });
  await page.goto("/");
  const dialog = await openAudio(page);
  const scope = dialog.getByRole("combobox", { name: "按键作用范围", exact: true });
  const before = await page.evaluate(() => (window as unknown as { __pttBackend: PttBackend }).__pttBackend.calls.length);
  await scope.click();
  await page.getByRole("option", { name: "窗口内（Space / 触摸）", exact: true }).click();
  await expect(dialog.getByRole("status", { name: "按键说话配置状态" })).toContainText("窗口内按住");
  const transition = await page.evaluate((index) => (window as unknown as { __pttBackend: PttBackend }).__pttBackend.calls.slice(index), before);
  const muteIndex = transition.findIndex((call) => call.command === "update_audio_state" && call.args.muted === true);
  const configureIndex = transition.findIndex((call) => call.command === "configure_ptt" && (call.args.config as PttConfig).scope === "local");
  expect(muteIndex).toBeGreaterThanOrEqual(0);
  expect(configureIndex).toBeGreaterThan(muteIndex);
  await scope.click();
  await page.getByRole("option", { name: "Windows 全局快捷键", exact: true }).click();
  await expect(dialog.getByRole("status", { name: "按键说话配置状态" })).toContainText("完全松开");
  await page.evaluate(() => { (window as unknown as { __pttBackend: PttBackend }).__pttBackend.failAudio = true; });
  const previous = (await calls(page, "configure_ptt")).length;
  await scope.click();
  await page.getByRole("option", { name: "窗口内（Space / 触摸）", exact: true }).click();
  await expect(page.getByRole("alert").filter({ hasText: "PTT_PRE_MUTE_FAILED" })).toContainText("PTT_PRE_MUTE_FAILED");
  await expect(dialog.getByRole("status", { name: "按键说话配置状态" })).toContainText("发送状态未知");
  expect(await calls(page, "configure_ptt")).toHaveLength(previous);
});

test("a status poll captured before manual mute cannot overwrite the confirmed manual preference", async ({ page }) => {
  await installBackend(page, { global: true });
  await page.goto("/");
  await expect(page.getByRole("status", { name: "全局按键说话状态" })).toContainText("完全松开");
  await page.evaluate(() => { (window as unknown as { __pttBackend: PttBackend }).__pttBackend.holdNextStatus = true; });
  await expect.poll(() => page.evaluate(() => (window as unknown as { __pttBackend: PttBackend }).__pttBackend.heldStatus.length)).toBe(1);
  await page.locator(".voice-dock").getByRole("button", { name: "静音", exact: true }).click();
  const unmute = page.locator(".voice-dock").getByRole("button", { name: "取消静音", exact: true });
  await expect(unmute).toBeVisible();
  await page.evaluate(() => { (window as unknown as { __pttBackend: PttBackend }).__pttBackend.heldStatus.shift()!(); });
  await expect(unmute).toBeVisible();
  await expect(page.getByRole("status", { name: "全局按键说话状态" })).toContainText("已手动静音");
  expect((await calls(page, "update_audio_state")).at(-1)?.args.muted).toBe(true);
});

test("local PTT preserves a recent manual mute before the next status poll confirms it", async ({ page }) => {
  await installBackend(page, { enabled: false });
  await page.goto("/");
  const dock = page.locator(".voice-dock");
  const ptt = dock.getByRole("button", { name: "按键说话（Space）", exact: true });
  await expect(ptt).toBeEnabled();
  await expect(ptt).toHaveAttribute("aria-pressed", "false");
  // Keep the last unmuted status poll in flight: UI operations must restore
  // the newer local audio snapshot, without waiting for a 600 ms poll cycle.
  await page.evaluate(() => { (window as unknown as { __pttBackend: PttBackend }).__pttBackend.holdNextStatus = true; });
  await expect.poll(() => page.evaluate(() => (window as unknown as { __pttBackend: PttBackend }).__pttBackend.heldStatus.length)).toBe(1);
  await dock.getByRole("button", { name: "静音", exact: true }).click();
  await expect(dock.getByRole("button", { name: "取消静音", exact: true })).toBeVisible();
  await ptt.click();
  await expect(ptt).toHaveAttribute("aria-pressed", "true");
  await expect(ptt).toBeEnabled();
  await ptt.click();
  await expect(ptt).toHaveAttribute("aria-pressed", "false");
  await expect(ptt).toBeEnabled();
  await expect(dock.getByRole("button", { name: "取消静音", exact: true })).toBeVisible();
  expect((await calls(page, "update_audio_state")).at(-1)?.args.muted).toBe(true);
  expect(await page.evaluate(() => (window as unknown as { __pttBackend: PttBackend }).__pttBackend.status.manual_muted)).toBe(true);
  await page.evaluate(() => { (window as unknown as { __pttBackend: PttBackend }).__pttBackend.heldStatus.shift()!(); });
});
