import { expect, test, type Page } from "@playwright/test";
import { emptySnapshot, emptyAudioTelemetry, emptyVideoTelemetry, emptyIpv6Capabilities, emptyIpv6AssistStatus } from "../src/lib/lanvoxApi";
import type { StoredDockerCredential } from "../src/lib/credentialCache";

const credential = (token = "old-native-token", serverUrl = "https://vault.example"): StoredDockerCredential => ({
  schema: 1, serverUrl, token, expiresAt: Date.now() + 3_600_000,
});
const account = (username = "alice") => ({ userId: username, username, displayName: username, role: "owner", loggedInAt: 1 });
const privateRoom = { roomId: "private-room", roomName: "私有旧房", mode: "easytier", hostName: "alice", maxMembers: 8,
  ticketUri: "lanvox://v1/REAL-PRIVATE-TICKET", assistedRelay: false, persistent: true, members: [] };
const session = (username = "alice") => ({ account: account(username), token: `login-${username}-token`, expiresAt: Date.now() + 3_600_000,
  assistEasyTierRelay: "", assistTailscaleControlUrl: "", sfuEndpoint: "", lobbyRooms: [privateRoom], simulated: false });

async function fixture(page: Page, options: { slot?: StoredDockerCredential | null; legacy?: boolean; native?: boolean; corrupt?: boolean; failSave?: boolean; failDelete?: boolean; denyCleanup?: boolean; failLogin?: boolean; failRooms?: boolean; profileDraft?: string; hold?: string } = {}) {
  const nativeCalls: string[] = [];
  const httpCalls: string[] = [];
  const meAuthorization: (string | undefined)[] = [];
  let slot = options.slot ?? null;
  let release: (() => void) | undefined;
  const pending = options.hold ? new Promise<void>(resolve => { release = resolve; }) : Promise.resolve();
  await page.exposeFunction("__fixtureVault", async (command: string, args: { credential?: StoredDockerCredential }) => {
    nativeCalls.push(command);
    const read = slot && { ...slot };
    if (command === options.hold) await pending;
    if (command === "load_docker_credential") {
      if (options.corrupt) throw new Error("vault_corrupt");
      return { supported: true, credential: read };
    }
    if (command === "save_docker_credential") {
      if (options.failSave) throw new Error("vault_io");
      slot = args.credential!;
    }
    if (command === "delete_docker_credential") {
      if (options.failDelete) throw new Error("vault_io");
      slot = null;
    }
  });
  await page.route("https://vault.example/**", async route => {
    const path = new URL(route.request().url()).pathname;
    httpCalls.push(path);
    if (path.endsWith("/auth/me")) meAuthorization.push(route.request().headers()["authorization"]);
    if (path === options.hold) await pending;
    if (path.endsWith("/auth/login")) {
      const body = route.request().postDataJSON() as { username: string };
      await route.fulfill(options.failLogin ? { status: 503, json: { message: "fixture login unavailable" } } : { json: session(body.username) });
    } else if (path.endsWith("/auth/me") || path.endsWith("/auth/profile")) {
      await route.fulfill({ json: session() });
    } else if (path === "/api/v1/rooms") {
      await route.fulfill(options.failRooms ? { status: 503, json: { message: "late room refresh failure" } } : { json: [{ ...privateRoom, roomName: "迟到旧房" }] });
    } else if (path.endsWith("/events")) {
      await route.fulfill({ contentType: "text/event-stream", body: ": fixture\n\n" });
    } else { await route.fulfill({ status: 204, body: "" }); }
  });
  await page.addInitScript(({ native, legacy, denyCleanup, profileDraft, snapshot, audio, video, ipv6, assist }) => {
    if (profileDraft !== undefined) localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName: "草稿测试", preferences: { serverUrlDraft: profileDraft } }));
    if (legacy && !localStorage.getItem("lanvox:docker:v1")) {
      localStorage.setItem("lanvox:docker:v1", JSON.stringify({ connected: true, serverUrl: "https://vault.example",
        token: "legacy-private-token", tokenExpiresAt: Date.now() + 3_600_000,
        account: { username: "cached-private-account" }, lobbyRooms: [{ ticketUri: "REAL-LEGACY-TICKET" }] }));
      localStorage.setItem("lanvox:docker-rooms:v1", JSON.stringify({ ticketUri: "REAL-LEGACY-TICKET" }));
    }
    if (denyCleanup) {
      const originalSet = Storage.prototype.setItem;
      const originalRemove = Storage.prototype.removeItem;
      Storage.prototype.setItem = function(key, value) {
        if (key === "lanvox:docker:v1") throw new Error("storage denied");
        return originalSet.call(this, key, value);
      };
      Storage.prototype.removeItem = function(key) {
        if (key === "lanvox:docker-rooms:v1") throw new Error("storage denied");
        return originalRemove.call(this, key);
      };
    }
    if (!native) return;
    let callbackId = 1;
    Object.assign(window, {
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
        transformCallback: () => callbackId++, unregisterCallback: () => {},
        invoke: async (command: string, args: Record<string, unknown> = {}) => {
          if (command.endsWith("_docker_credential")) {
            return (window as unknown as { __fixtureVault: (c: string, a: unknown) => Promise<unknown> }).__fixtureVault(command, args);
          }
          if (command === "plugin:event|listen") return callbackId++;
          if (command === "get_room_snapshot" || command === "update_audio_state") return snapshot;
          if (command === "get_audio_telemetry") return audio;
          if (command === "get_video_telemetry") return video;
          if (command === "probe_ipv6_capabilities") return ipv6;
          if (command === "set_ipv6_assist_enabled") return assist;
          if (command === "get_platform_info") return { os: "windows", arch: "x86_64", is_mobile: false };
          if (command === "probe_video_capabilities") return { os: "windows", capture_backends: [], encoder_backends: [], supported_codecs: [], max_fps: 0 };
          if (command.startsWith("list_")) return [];
          return null;
        },
      },
    });
  }, { native: options.native !== false, profileDraft: options.profileDraft, denyCleanup: options.denyCleanup === true, legacy: options.legacy === true, snapshot: emptySnapshot(), audio: emptyAudioTelemetry(),
    video: emptyVideoTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus() });
  await page.goto("/");
  await page.locator(".server-status-row").click();
  const dialog = page.getByRole("dialog");
  return { dialog, nativeCalls, httpCalls, meAuthorization, release: () => release?.(), slot: () => slot };
}
async function login(page: Page, username = "bob", serverUrl = "https://vault.example") {
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("服务器地址", { exact: true }).fill(serverUrl);
  await dialog.getByLabel("用户名", { exact: true }).fill(username);
  await dialog.getByLabel("密码", { exact: true }).fill("test-login-value");
  await dialog.getByRole("button", { name: "登录并挂载", exact: true }).click();
}
async function expectNoStoredSecrets(page: Page) {
  const cache = await page.evaluate(() => Object.fromEntries(Object.keys(localStorage).map(key => [key, localStorage.getItem(key)])));
  const text = JSON.stringify(cache);
  for (const secret of ["old-native-token", "legacy-private-token", "login-bob-token", "REAL-PRIVATE-TICKET", "REAL-LEGACY-TICKET", "cached-private-account"]) expect(text).not.toContain(secret);
  expect(cache["lanvox:docker-rooms:v1"]).toBeUndefined();
}

test("legacy migration cleans public storage, validates remotely, and restarts from native vault", async ({ page }) => {
  const backend = await fixture(page, { legacy: true });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  expect(backend.slot()?.token).toBe("legacy-private-token");
  expect(backend.nativeCalls).toContain("save_docker_credential");
  await expectNoStoredSecrets(page);
  await backend.dialog.getByRole("button", { name: "配置与缓存", exact: true }).click();
  const exported = await backend.dialog.getByRole("textbox", { name: "可导出的配置 JSON", exact: true }).inputValue();
  expect(exported).not.toContain("legacy-private-token");
  expect(exported).not.toContain("REAL-PRIVATE-TICKET");
  await page.reload();
  await page.locator(".server-status-row").click();
  await expect(page.getByRole("dialog").locator(".connected-box")).toContainText("@alice");
  expect(backend.nativeCalls.filter(c => c === "save_docker_credential")).toHaveLength(1);
});

test("failed legacy vault migration does not activate or retain plaintext authorization", async ({ page }) => {
  const backend = await fixture(page, { legacy: true, failSave: true });
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("无法访问");
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  expect(backend.httpCalls).not.toContain("/api/v1/auth/me");
  await expectNoStoredSecrets(page);
});

for (const state of ["corrupt", "expired"] as const) {
  test(`${state} vault never activates saved account`, async ({ page }) => {
    const backend = await fixture(page, { slot: { ...credential(), expiresAt: state === "expired" ? 1 : credential().expiresAt }, corrupt: state === "corrupt" });
    await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText(state === "corrupt" ? "损坏" : "过期");
    await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
    expect(backend.httpCalls).not.toContain("/api/v1/auth/me");
    if (state === "expired") expect(backend.slot()).toBeNull();
  });
}

test("logout while native load is deferred cannot restore its late credential", async ({ page }) => {
  const backend = await fixture(page, { slot: credential(), hold: "load_docker_credential" });
  await expect.poll(() => backend.nativeCalls).toContain("load_docker_credential");
  await backend.dialog.getByRole("button", { name: "清除保存凭据", exact: true }).click();
  backend.release();
  await expect.poll(() => backend.slot()).toBeNull();
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  expect(backend.httpCalls).not.toContain("/api/v1/auth/me");
});

test("logout queues deletion behind an accepted delayed save", async ({ page }) => {
  const backend = await fixture(page, { hold: "save_docker_credential" });
  await login(page);
  await expect.poll(() => backend.nativeCalls).toContain("save_docker_credential");
  await backend.dialog.getByRole("button", { name: "清除保存凭据", exact: true }).click();
  backend.release();
  await expect.poll(() => backend.nativeCalls.filter(c => c === "delete_docker_credential").length).toBe(2);
  await expect.poll(() => backend.slot()).toBeNull();
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  await expectNoStoredSecrets(page);
});

test("late restored me cannot overwrite a newly logged-in account", async ({ page }) => {
  const backend = await fixture(page, { slot: credential(), hold: "/api/v1/auth/me" });
  await expect.poll(() => backend.httpCalls).toContain("/api/v1/auth/me");
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  await expect(page.getByText("私有旧房", { exact: true })).toHaveCount(0);
  await backend.dialog.getByRole("button", { name: "清除保存凭据", exact: true }).click();
  await login(page);
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  const late = page.waitForResponse("https://vault.example/api/v1/auth/me");
  backend.release();
  await (await late).finished();
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  await expectNoStoredSecrets(page);
});

test("failed delete and failed replacement save disclose residue and block restart restore", async ({ page }) => {
  const backend = await fixture(page, { slot: credential(), failDelete: true, failSave: true });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  await backend.dialog.getByRole("button", { name: "断开账户", exact: true }).click();
  await login(page);
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("旧系统凭据删除失败");
  expect(backend.slot()?.token).toBe("old-native-token");
  const reads = backend.httpCalls.filter(c => c === "/api/v1/auth/me").length;
  await page.reload();
  await page.locator(".server-status-row").click();
  await expect(page.getByRole("dialog").getByLabel("凭据存储状态", { exact: true })).toContainText("不会自动恢复");
  await expect(page.getByRole("dialog").locator(".connected-box")).toHaveCount(0);
  expect(backend.httpCalls.filter(c => c === "/api/v1/auth/me")).toHaveLength(reads);
});

test("late room refresh cannot repopulate a logged-out account", async ({ page }) => {
  const backend = await fixture(page, { slot: credential(), hold: "/api/v1/rooms" });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  await backend.dialog.getByRole("button", { name: "刷新", exact: true }).click();
  await expect.poll(() => backend.httpCalls).toContain("/api/v1/rooms");
  await backend.dialog.getByRole("button", { name: "断开账户", exact: true }).click();
  const late = page.waitForResponse("https://vault.example/api/v1/rooms");
  backend.release();
  await (await late).finished();
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  await backend.dialog.getByRole("button", { name: "关闭", exact: true }).click();
  await expect(page.getByText("迟到旧房", { exact: true })).toHaveCount(0);
});

test("browser login stays in memory and cannot restore on reload", async ({ page }) => {
  const backend = await fixture(page, { native: false });
  await login(page);
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("仅本次");
  await expectNoStoredSecrets(page);
  expect(backend.nativeCalls).toEqual([]);
  await page.reload();
  await page.locator(".server-status-row").click();
  await expect(page.getByRole("dialog").locator(".connected-box")).toHaveCount(0);
});

test("late profile update cannot replace a switched account", async ({ page }) => {
  const backend = await fixture(page, { slot: credential(), hold: "/api/v1/auth/profile" });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  await backend.dialog.getByRole("button", { name: "关闭", exact: true }).click();
  await page.getByPlaceholder("显示昵称").first().fill("新的昵称");
  await expect.poll(() => backend.httpCalls).toContain("/api/v1/auth/profile");
  await page.locator(".server-status-row").click();
  await backend.dialog.getByRole("button", { name: "断开账户", exact: true }).click();
  await login(page);
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  const late = page.waitForResponse("https://vault.example/api/v1/auth/profile");
  backend.release();
  await (await late).finished();
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
});

test("an existing native credential wins over legacy plaintext without overwrite", async ({ page }) => {
  const backend = await fixture(page, { slot: credential(), legacy: true });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  expect(backend.nativeCalls).not.toContain("save_docker_credential");
  expect(backend.meAuthorization).toEqual(["Bearer old-native-token"]);
  await expectNoStoredSecrets(page);
});

test("denied legacy cleanup is visibly reported even after successful vault migration", async ({ page }) => {
  const backend = await fixture(page, { legacy: true, denyCleanup: true });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  await expect(backend.dialog.getByRole("alert")).toContainText("敏感数据可能仍在本机存储");
  expect(await page.evaluate(() => localStorage.getItem("lanvox:docker:v1"))).toContain("legacy-private-token");
});

test("URL drafts stay complete in memory while storage and exports omit secrets", async ({ page }) => {
  const legacyDraft = "https://legacy-user:legacy-pass@vault.example/legacy-path-secret?token=legacy-query-secret#legacy-fragment";
  const backend = await fixture(page, { profileDraft: legacyDraft });
  const input = backend.dialog.getByLabel("服务器地址", { exact: true });
  await expect(input).toHaveValue(legacyDraft);
  const stored = () => page.evaluate(() => localStorage.getItem("lanvox:preferences:v1"));
  await expect.poll(stored).not.toContain("legacy-pass");
  expect(JSON.parse((await stored())!).preferences.serverUrlDraft).toBe("https://vault.example");
  const draft = "https://draft-user:draft-pass@vault.example/path-secret?token=query-secret#fragment-secret";
  await input.fill(draft);
  await expect(input).toHaveValue(draft);
  await expect.poll(stored).not.toContain("draft-pass");
  for (const secret of ["draft-user", "draft-pass", "path-secret", "query-secret", "fragment-secret"]) expect(await stored()).not.toContain(secret);
  await backend.dialog.getByRole("button", { name: "配置与缓存", exact: true }).click();
  const exported = await backend.dialog.getByRole("textbox", { name: "可导出的配置 JSON", exact: true }).inputValue();
  for (const secret of ["draft-user", "draft-pass", "path-secret", "query-secret", "fragment-secret"]) expect(exported).not.toContain(secret);
  // Imported full drafts remain in this form but take the same safe disk path.
  const imported = JSON.parse(exported);
  imported.profile.preferences.serverUrlDraft = draft;
  await backend.dialog.getByLabel("选择配置文件", { exact: true }).setInputFiles({ name: "draft.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(imported)) });
  await backend.dialog.getByRole("button", { name: "应用导入配置", exact: true }).click();
  expect(JSON.parse((await stored())!).preferences.serverUrlDraft).toBe("https://vault.example");
  await backend.dialog.getByRole("button", { name: "自建 Docker", exact: true }).click();
  await expect(input).toHaveValue(draft);
});

test("failed login still reports unsuccessful deletion of the previous system credential", async ({ page }) => {
  const backend = await fixture(page, { failDelete: true, failLogin: true });
  await login(page);
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("旧系统凭据删除失败");
  await expect(page.getByText(/fixture login unavailable/)).toBeVisible();
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
});

test("late failed room refresh cannot show an old-account error after logout", async ({ page }) => {
  const backend = await fixture(page, { slot: credential(), hold: "/api/v1/rooms", failRooms: true });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  await backend.dialog.getByRole("button", { name: "刷新", exact: true }).click();
  await expect.poll(() => backend.httpCalls).toContain("/api/v1/rooms");
  await backend.dialog.getByRole("button", { name: "断开账户", exact: true }).click();
  const late = page.waitForResponse("https://vault.example/api/v1/rooms");
  backend.release();
  await (await late).finished();
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await expect(page.getByText(/late room refresh failure|刷新常驻房间失败/)).toHaveCount(0);
});

test("legitimate reverse proxy paths remain usable in memory and in the native slot", async ({ page }) => {
  const backend = await fixture(page);
  await login(page, "bob", "https://vault.example/reverse-proxy/");
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  expect(backend.httpCalls).toContain("/reverse-proxy/api/v1/auth/login");
  expect(backend.slot()?.serverUrl).toBe("https://vault.example/reverse-proxy");
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem("lanvox:preferences:v1")!).preferences.serverUrlDraft)).toBe("https://vault.example");
});
