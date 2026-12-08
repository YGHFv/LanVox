import { expect, test } from "@playwright/test";
import {
  emptyVideoTelemetry,
  normalizeRemoteVideoStats,
  normalizeVideoTelemetry,
  type RemotePeerVideoStats,
  type VideoTelemetry,
} from "../src/lib/lanvoxApi";
import {
  createPreferencesExport, defaultPreferences, MAX_PREFERENCES_FILE_BYTES,
  parsePreferencesImport, PREFERENCES_SCHEMA,
} from "../src/lib/preferences";

test("near-limit compact preference imports can be exported and restored within the same byte limit", () => {
  const profile = {
    displayName: "边界配置",
    preferences: {
      ...defaultPreferences, inputDevice: "中".repeat(8192), outputDevice: "文".repeat(8192),
      roomName: "房".repeat(4096), sourceTitle: "",
    },
  };
  const envelope = { schema: PREFERENCES_SCHEMA, version: 1, profile };
  const padding = MAX_PREFERENCES_FILE_BYTES - new Blob([JSON.stringify(envelope)]).size;
  expect(padding).toBeGreaterThan(0);
  expect(padding).toBeLessThanOrEqual(8192);
  profile.preferences.sourceTitle = "s".repeat(padding);
  const compact = JSON.stringify(envelope);
  expect(new Blob([compact]).size).toBe(MAX_PREFERENCES_FILE_BYTES);
  const restored = parsePreferencesImport(compact);
  const exported = createPreferencesExport(restored);
  expect(new Blob([exported]).size).toBeLessThanOrEqual(MAX_PREFERENCES_FILE_BYTES);
  expect(parsePreferencesImport(exported)).toEqual(restored);
  profile.preferences.roomName = "房".repeat(8192);
  expect(() => createPreferencesExport(profile)).toThrow("当前配置超过 64 KiB");
});

test("oversize cached preferences show an export error without crashing or producing an unrestorable file", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("lanvox:preferences:v1", JSON.stringify({
    displayName: "超限缓存",
    preferences: { inputDevice: "中".repeat(8192), outputDevice: "文".repeat(8192), roomName: "房".repeat(8192) },
  })));
  await page.goto("/");
  await page.getByRole("button", { name: "设置", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "配置与缓存", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("当前配置超过 64 KiB");
  await expect(dialog.getByRole("textbox", { name: "可导出的配置 JSON", exact: true })).toHaveValue("");
  await expect(dialog.getByRole("button", { name: "下载配置 JSON", exact: true })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "复制配置", exact: true })).toBeDisabled();
  await dialog.getByRole("button", { name: "恢复默认偏好", exact: true }).click();
  await dialog.getByRole("button", { name: "确认恢复默认偏好", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "下载配置 JSON", exact: true })).toBeEnabled();
  await expect(dialog.getByRole("textbox", { name: "可导出的配置 JSON", exact: true })).not.toHaveValue("");
});

test("a late fullscreen entry after leaving a room is released before the next viewer enters", async ({ page }) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.addInitScript(() => {
    const harness = window as unknown as {
      __fullscreenRequests: number; __fullscreenExits: number; __finishFullscreen: () => void;
    };
    const completions: (() => void)[] = [];
    let element: Element | null = null;
    harness.__fullscreenRequests = 0;
    harness.__fullscreenExits = 0;
    harness.__finishFullscreen = () => completions.shift()?.();
    Object.defineProperty(document, "fullscreenEnabled", { configurable: true, get: () => true });
    Object.defineProperty(document, "fullscreenElement", { configurable: true, get: () => element });
    Element.prototype.requestFullscreen = function () {
      harness.__fullscreenRequests += 1;
      return new Promise<void>((resolve) => completions.push(() => {
        element = this;
        document.dispatchEvent(new Event("fullscreenchange"));
        resolve();
      }));
    };
    document.exitFullscreen = async () => {
      harness.__fullscreenExits += 1;
      element = null;
      document.dispatchEvent(new Event("fullscreenchange"));
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  const stage = page.getByRole("region", { name: "屏幕共享", exact: true });
  await stage.getByRole("button", { name: "全屏观看", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __fullscreenRequests: number }).__fullscreenRequests)).toBe(1);
  await page.getByRole("button", { name: "退出", exact: true }).click();
  await expect(stage).toHaveCount(0);
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await stage.getByRole("button", { name: "全屏观看", exact: true }).click();
  await page.evaluate(() => (window as unknown as { __finishFullscreen: () => void }).__finishFullscreen());
  await expect.poll(() => page.evaluate(() => (window as unknown as { __fullscreenExits: number }).__fullscreenExits)).toBe(1);
  await expect.poll(() => page.evaluate(() => (window as unknown as { __fullscreenRequests: number }).__fullscreenRequests)).toBe(2);
  await expect.poll(() => page.evaluate(() => document.fullscreenElement === null)).toBe(true);
  await page.evaluate(() => (window as unknown as { __finishFullscreen: () => void }).__finishFullscreen());
  await expect(stage).toHaveClass(/is-immersive/);
  await expect.poll(() => stage.evaluate((element) => document.fullscreenElement === element)).toBe(true);
  expect(await page.evaluate(() => (window as unknown as { __fullscreenExits: number }).__fullscreenExits)).toBe(1);
  await page.keyboard.press("Escape");
  await expect(stage).not.toHaveClass(/is-immersive/);
  await expect.poll(() => page.evaluate(() => document.fullscreenElement === null)).toBe(true);
  expect(errors).toEqual([]);
});

test("video telemetry keeps old counters and defaults missing or malformed local timings", () => {
  const local = normalizeVideoTelemetry({ encoded_frames: 17, actual_fps: 24.5 } as VideoTelemetry);
  expect(local.encoded_frames).toBe(17);
  expect(local.actual_fps).toBe(24.5);
  expect(local.target_bitrate_kbps).toBeNull();
  for (const target of [Number.NaN, Number.POSITIVE_INFINITY, -1, "8000"]) {
    expect(normalizeVideoTelemetry({ target_bitrate_kbps: target } as VideoTelemetry).target_bitrate_kbps).toBeNull();
  }
  expect(normalizeVideoTelemetry({ target_bitrate_kbps: 5_200 } as VideoTelemetry).target_bitrate_kbps).toBe(5_200);
  expect(local.capture_timing).toEqual({ samples: 0, last_ms: null, ewma_ms: null });
  expect(local.encoder_backend).toBe("unknown");
  const measured = normalizeVideoTelemetry({
    ...emptyVideoTelemetry(),
    encode_timing: { samples: 2, last_ms: 20, ewma_ms: 12 },
  });
  expect(measured.encode_timing).toEqual({ samples: 2, last_ms: 20, ewma_ms: 12 });
  const remote = normalizeRemoteVideoStats({
    peer_id: "legacy-peer", frames_decoded: 3,
    decode_timing: { samples: Number.POSITIVE_INFINITY, last_ms: Number.NaN, ewma_ms: -1 },
  } as RemotePeerVideoStats);
  expect(remote.frames_decoded).toBe(3);
  expect(remote.decode_timing).toEqual({ samples: 0, last_ms: null, ewma_ms: null });
  expect(remote.decoder_backend).toBe("unknown");
});

test("room identity, nodes and relay mode survive reload", async ({ page }) => {
  await page.goto("/");
  const form = page.locator("form").filter({ has: page.getByRole("heading", { name: "创建房间", exact: true }) });
  await form.getByPlaceholder("房间名称", { exact: true }).fill("周末共享房");
  await form.getByPlaceholder("显示昵称").fill("测试队友");
  const nodes = "tcp://192.168.1.30:11010\nudp://192.168.1.31:11010";
  await form.getByRole("textbox", { name: "引导节点（可选）" }).fill(nodes);
  await page.reload();
  await expect(form.getByPlaceholder("房间名称", { exact: true })).toHaveValue("周末共享房");
  await expect(form.getByPlaceholder("显示昵称")).toHaveValue("测试队友");
  await expect(form.getByRole("textbox", { name: "引导节点（可选）" })).toHaveValue(nodes);
  await form.getByRole("radio", { name: /Docker 中继/ }).click();
  await page.reload();
  await expect(form.getByRole("radio", { name: /Docker 中继/ })).toHaveAttribute("aria-checked", "true");
  await expect(form.getByText("请先登录已启用加密中继的自建服务器，再创建房间。已有邀请码可以直接加入。")).toBeVisible();
  await expect(form.getByPlaceholder("房间名称", { exact: true })).toHaveValue("周末共享房");
  await expect(form.getByPlaceholder("显示昵称")).toHaveValue("测试队友");
});

test("viewer switches mini/fullscreen and restores a source without starting capture", async ({ page }) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.goto("/");
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  const stage = page.getByRole("region", { name: "屏幕共享", exact: true });
  await expect(stage).toBeVisible();
  await expect.poll(() => stage.evaluate((element) => {
    const toolbar = element.querySelector(".stage-toolbar")!;
    const viewport = element.querySelector(".stage-viewport")!;
    const bounds = element.getBoundingClientRect();
    return toolbar.getBoundingClientRect().bottom <= bounds.bottom && viewport.getBoundingClientRect().width >= bounds.width - 3;
  })).toBe(true);
  await stage.getByRole("button", { name: "选择共享窗口 / 屏幕" }).click();
  await stage.getByRole("button", { name: /游戏窗口（演示）/ }).click();
  await stage.getByRole("button", { name: "开始共享", exact: true }).click();
  await expect(stage.getByText("预览推流中")).toBeVisible();
  await stage.getByRole("button", { name: "隐藏画面统计" }).click();
  await stage.getByRole("button", { name: "填满窗口（裁剪边缘）" }).click();
  await stage.getByRole("button", { name: "悬浮小窗观看" }).click();
  await expect(stage).toHaveClass(/is-mini/);
  await stage.getByRole("button", { name: "全屏观看", exact: true }).click();
  await expect(stage).toHaveClass(/is-immersive/);
  await expect.poll(() => page.evaluate(() => Boolean(document.fullscreenElement))).toBe(true);
  await page.keyboard.press("Escape");
  await expect(stage).not.toHaveClass(/is-immersive/);
  await expect(stage).toHaveClass(/is-mini/);
  await stage.getByRole("button", { name: "返回房间内观看", exact: true }).click();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(stage.getByRole("button", { name: "全屏观看", exact: true })).toBeVisible();
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.setViewportSize({ width: 1480, height: 940 });
  await page.getByRole("button", { name: "退出", exact: true }).click();
  await page.reload();
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect(stage.getByText("已选定：游戏窗口（演示）")).toBeVisible();
  await expect(stage.getByRole("button", { name: "开始共享", exact: true })).toBeVisible();
  await expect(stage.getByRole("button", { name: "显示画面统计" })).toBeVisible();
  await expect(stage.getByRole("button", { name: "适应画面（完整显示）" })).toBeVisible();
  expect(errors).toEqual([]);
});

test("invalid cached preferences recover to supported defaults", async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem("lanvox:preferences:v1", JSON.stringify({
    displayName: "老用户",
    preferences: { theme: "invalid", fps: "999", networkMode: "deleted", bootstrap: 12, viewerFit: "broken", inputGain: -5 },
  })));
  await page.goto("/");
  await expect(page.getByRole("radio", { name: /EasyTier/ })).toHaveAttribute("aria-checked", "true");
  await expect(page.getByRole("textbox", { name: "引导节点（可选）" })).toHaveValue("tcp://public.easytier.top:11010");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
});

test("server drafts survive reload and stay in sync with settings", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "登录 / 挂载", exact: true }).click();
  const server = page.getByRole("region", { name: "自建 Docker 服务器", exact: true });
  await server.getByRole("textbox", { name: "服务器地址", exact: true }).fill("https://voice.example.com:8443");
  await server.getByRole("textbox", { name: "用户名", exact: true }).fill("local-test-player");
  await page.reload();
  await page.getByRole("button", { name: "登录 / 挂载", exact: true }).click();
  await expect(server.getByRole("textbox", { name: "服务器地址", exact: true })).toHaveValue("https://voice.example.com:8443");
  await expect(server.getByRole("textbox", { name: "用户名", exact: true })).toHaveValue("local-test-player");
  await page.getByRole("button", { name: "设置", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "自建 Docker", exact: true }).click();
  await expect(dialog.getByRole("textbox", { name: "服务器地址", exact: true })).toHaveValue("https://voice.example.com:8443");
  await expect(dialog.getByRole("textbox", { name: "用户名", exact: true })).toHaveValue("local-test-player");
});

test("configuration exports only preferences and removes credentials from addresses", async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem("lanvox:preferences:v1", JSON.stringify({
      displayName: "配置测试",
      preferences: {
        bootstrap: "tcp://name:node-secret@[2001:db8::1]:11010/path-token?token=query-secret#fragment-secret",
        serverUrlDraft: "https://login:server-secret@voice.example.com/api-secret?key=access-secret",
        sfuAddr: "lanvox://v1/ticket-secret",
        token: "unknown-preference-secret",
      },
    }));
    localStorage.setItem("lanvox:docker:v1", JSON.stringify({ token: "session-secret", connected: false }));
    localStorage.setItem("lanvox:docker-rooms:v1", JSON.stringify({ ticketUri: "room-ticket-secret" }));
  });
  await page.goto("/");
  await page.getByRole("button", { name: "设置", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "配置与缓存", exact: true }).click();
  const text = await dialog.getByRole("textbox", { name: "可导出的配置 JSON", exact: true }).inputValue();
  expect(text).not.toContain("secret");
  const exported = JSON.parse(text);
  expect(Object.keys(exported)).toEqual(["schema", "version", "profile"]);
  expect(exported.profile.preferences.bootstrap).toBe("tcp://[2001:db8::1]:11010");
  expect(exported.profile.preferences.serverUrlDraft).toBe("https://voice.example.com");
  expect(exported.profile.preferences.sfuAddr).toBe("");
  await expect(dialog.getByText("服务器公开设置（不含凭据）", { exact: true })).toBeVisible();
});

test("configuration import validates atomically, persists and can be undone", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "设置", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "配置与缓存", exact: true }).click();
  const original = JSON.parse(await dialog.getByRole("textbox", { name: "可导出的配置 JSON", exact: true }).inputValue());
  const imported = structuredClone(original);
  imported.profile.displayName = "导入的队友";
  imported.profile.preferences.roomName = "恢复测试房";
  imported.profile.preferences.bootstrap = "tcp://[2001:db8::7]:11010";
  imported.profile.preferences.theme = "light";
  const input = dialog.getByRole("textbox", { name: "待导入配置 JSON", exact: true });
  await input.fill(JSON.stringify({ ...imported, version: 2 }));
  await dialog.getByRole("button", { name: "校验配置", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("不支持的配置格式或版本");
  await expect(dialog.getByRole("button", { name: "应用导入配置", exact: true })).toHaveCount(0);
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await input.fill(JSON.stringify({ ...imported, profile: { ...imported.profile, preferences: { ...imported.profile.preferences, inputGain: 201 } } }));
  await dialog.getByRole("button", { name: "校验配置", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("inputGain");
  await input.fill(JSON.stringify(imported));
  await dialog.getByRole("button", { name: "校验配置", exact: true }).click();
  await expect(dialog.getByText("校验通过：导入的队友", { exact: true })).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  // Editing after validation revokes the preview, preventing stale approval from applying changed JSON.
  await input.fill("{");
  await expect(dialog.getByRole("button", { name: "应用导入配置", exact: true })).toHaveCount(0);
  await input.fill(JSON.stringify(imported));
  await dialog.getByRole("button", { name: "校验配置", exact: true }).click();
  await dialog.getByRole("button", { name: "应用导入配置", exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  await expect(dialog.getByRole("status")).toContainText("配置已导入并保存");
  await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("lanvox:preferences:v1")!).displayName)).toBe("导入的队友");
  await dialog.getByRole("button", { name: "撤销上次配置替换", exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await expect(dialog.getByRole("button", { name: "撤销上次配置替换", exact: true })).toBeDisabled();
  await input.fill(JSON.stringify(imported));
  await dialog.getByRole("button", { name: "校验配置", exact: true }).click();
  await dialog.getByRole("button", { name: "应用导入配置", exact: true }).click();
  await page.reload();
  await expect(page.getByPlaceholder("显示昵称").first()).toHaveValue("导入的队友");
  await expect(page.getByPlaceholder("房间名称", { exact: true })).toHaveValue("恢复测试房");
});

test("configuration files reject unknown fields and oversize payloads; reset preserves session caches", async ({ page }) => {
  await page.goto("/");
  await page.getByPlaceholder("房间名称", { exact: true }).fill("需要恢复的房间");
  await page.evaluate(() => {
    localStorage.setItem("lanvox:docker-rooms:v1", '{"test":[]}');
    localStorage.setItem("lanvox:viewer:v1", '{"fit":"cover","pinned":false}');
  });
  await page.getByRole("button", { name: "设置", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "配置与缓存", exact: true }).click();
  const exported = JSON.parse(await dialog.getByRole("textbox", { name: "可导出的配置 JSON", exact: true }).inputValue());
  exported.profile.preferences.token = "must-be-rejected";
  await dialog.getByLabel("选择配置文件", { exact: true }).setInputFiles({
    name: "unknown.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(exported)),
  });
  await expect(dialog.getByRole("alert")).toContainText("偏好中包含未知字段");
  await dialog.getByLabel("选择配置文件", { exact: true }).setInputFiles({
    name: "oversize.json", mimeType: "application/json", buffer: Buffer.alloc(65_537, " "),
  });
  await expect(dialog.getByRole("alert")).toContainText("不能超过 64 KiB");
  await dialog.getByRole("button", { name: "恢复默认偏好", exact: true }).click();
  await dialog.getByRole("button", { name: "确认恢复默认偏好", exact: true }).click();
  await expect(dialog.getByRole("status")).toContainText("偏好已恢复默认");
  await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("lanvox:preferences:v1")!).preferences.roomName)).toBe("开黑语音房");
  expect(await page.evaluate(() => localStorage.getItem("lanvox:docker-rooms:v1"))).toBe('{"test":[]}');
  expect(await page.evaluate(() => localStorage.getItem("lanvox:viewer:v1"))).toBe('{"fit":"cover","pinned":false}');
  await dialog.getByRole("button", { name: "撤销上次配置替换", exact: true }).click();
  await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("lanvox:preferences:v1")!).preferences.roomName)).toBe("需要恢复的房间");
});

test("configuration replacement is disabled while a room is connected", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect(page.getByRole("region", { name: "屏幕共享", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "打开设置", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "配置与缓存", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "恢复默认偏好", exact: true })).toBeDisabled();
  await expect(dialog.getByLabel("选择配置文件", { exact: true })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "下载配置 JSON", exact: true })).toBeEnabled();
});
