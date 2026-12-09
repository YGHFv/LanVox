import { expect, test, type Page } from "@playwright/test";
import { emptySnapshot, emptyAudioTelemetry, emptyVideoTelemetry, emptyIpv6Capabilities, emptyIpv6AssistStatus } from "../src/lib/lanvoxApi";
import { validDockerCredential, type StoredDockerCredential } from "../src/lib/credentialCache";

const credential = (token = "old-native-token", serverUrl = "https://vault.example"): StoredDockerCredential => ({
  schema: 1, serverUrl, token, expiresAt: Date.now() + 3_600_000,
});
const rememberedCredential = (expiresAt = Date.now() + 3_600_000): StoredDockerCredential => ({
  ...credential(), schema: 2, username: "alice", password: "remembered-login-value", expiresAt,
});
const account = (username = "alice") => ({ userId: username, username, displayName: username, role: "owner", loggedInAt: 1 });
const privateRoom = { roomId: "private-room", roomName: "私有旧房", mode: "easytier", hostName: "alice", maxMembers: 8,
  ticketUri: "lanvox://v1/REAL-PRIVATE-TICKET", assistedRelay: false, persistent: true, members: [] };
const session = (username = "alice") => ({ account: account(username), token: `login-${username}-token`, expiresAt: Date.now() + 3_600_000,
  assistEasyTierRelay: "", assistTailscaleControlUrl: "", sfuEndpoint: "", lobbyRooms: [privateRoom], simulated: false });

async function fixture(page: Page, options: { os?: string; unavailable?: boolean; slot?: StoredDockerCredential | null; legacy?: boolean; native?: boolean; corrupt?: boolean; failSave?: boolean; failDelete?: boolean; denyCleanup?: boolean; failLogin?: boolean; loginStatus?: number; rejectOldToken?: boolean; observeMeAbort?: boolean; failRooms?: boolean; profileDraft?: string; hold?: string } = {}) {
  const nativeCalls: string[] = [];
  const httpCalls: string[] = [];
  const meAuthorization: (string | undefined)[] = [];
  const loginBodies: { username: string; password: string }[] = [];
  let rejectedBearer: string | null = null;
  let slot = options.slot ?? null;
  let release: (() => void) | undefined;
  const pending = options.hold ? new Promise<void>(resolve => { release = resolve; }) : Promise.resolve();
  if (options.observeMeAbort) await page.addInitScript(() => {
    const fetch = window.fetch.bind(window);
    const observed = { fetchSettled: false, status: 0, abortedAfter401: false };
    Object.assign(window, { __fixtureMeFetch: observed });
    window.fetch = async (input, init) => {
      const response = await fetch(input, init);
      const url = input instanceof Request ? input.url : String(input);
      if (new URL(url, location.href).pathname === "/api/v1/auth/me") {
        observed.fetchSettled = true;
        observed.status = response.status;
        // Observe the real dockerFetch controller, without consuming or
        // replacing the response body or changing request cancellation.
        if (response.status === 401) {
          const signal = init?.signal ?? (input instanceof Request ? input.signal : null);
          signal?.addEventListener("abort", () => { observed.abortedAfter401 = true; }, { once: true });
          if (signal?.aborted) observed.abortedAfter401 = true;
        }
      }
      return response;
    };
  });
  await page.exposeFunction("__fixtureVault", async (command: string, args: { credential?: StoredDockerCredential }) => {
    nativeCalls.push(command);
    const read = slot && { ...slot };
    if (command === options.hold) await pending;
    if (command === "load_docker_credential") {
      if (options.corrupt) throw new Error("vault_corrupt");
      if (options.unavailable) throw new Error("vault_unavailable");
      return { supported: true, credential: read };
    }
    if (command === "save_docker_credential") {
      if (options.unavailable) throw new Error("vault_unavailable");
      if (options.failSave) throw new Error("vault_io");
      slot = args.credential!;
    }
    if (command === "delete_docker_credential") {
      if (options.unavailable) throw new Error("vault_unavailable");
      if (options.failDelete) throw new Error("vault_io");
      slot = null;
    }
  });
  await page.route("https://vault.example/**", async route => {
    const path = new URL(route.request().url()).pathname;
    httpCalls.push(path);
    if (path.endsWith("/auth/me")) meAuthorization.push(route.request().headers()["authorization"]);
    if (path === options.hold) await pending;
    if (rejectedBearer && route.request().headers()["authorization"] === `Bearer ${rejectedBearer}` && ["/api/v1/rooms", "/api/v1/events"].includes(path)) {
      await route.fulfill({ status: 401, json: { message: "server session restarted" } });
    } else if (path.endsWith("/auth/login") || path.endsWith("/auth/register")) {
      const body = route.request().postDataJSON() as { username: string; password: string };
      loginBodies.push(body);
      await route.fulfill(options.failLogin ? { status: options.loginStatus ?? 503, json: { message: "fixture login unavailable" } } : { json: session(body.username) });
    } else if (path.endsWith("/auth/me") && options.rejectOldToken && route.request().headers()["authorization"] === `Bearer ${credential().token}`) {
      await route.fulfill({ status: 401, json: { message: "expired bearer" } });
    } else if (path.endsWith("/auth/me") || path.endsWith("/auth/profile")) {
      await route.fulfill({ json: session() });
    } else if (path === "/api/v1/rooms") {
      await route.fulfill(options.failRooms ? { status: 503, json: { message: "late room refresh failure" } } : { json: [{ ...privateRoom, roomName: "迟到旧房" }] });
    } else if (path.endsWith("/events")) {
      await route.fulfill({ contentType: "text/event-stream", body: ": fixture\n\n" });
    } else { await route.fulfill({ status: 204, body: "" }); }
  });
  await page.addInitScript(({ os, native, legacy, denyCleanup, profileDraft, snapshot, audio, video, ipv6, assist }) => {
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
          if (command === "configure_ptt" || command === "get_ptt_status") {
            const config = (args.config ?? { enabled: false, scope: "local", key: "Ctrl+Shift+F8" }) as { enabled: boolean; scope: string; key: string };
            return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key, active_key: null,
              registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
          }
          if (command === "get_platform_info") return { os, arch: "x86_64", is_mobile: false };
          if (command === "probe_video_capabilities") return { os: "windows", capture_backends: [], encoder_backends: [], supported_codecs: [], max_fps: 0 };
          if (command.startsWith("list_")) return [];
          return null;
        },
      },
    });
  }, { os: options.os ?? "windows", native: options.native !== false, profileDraft: options.profileDraft, denyCleanup: options.denyCleanup === true, legacy: options.legacy === true, snapshot: emptySnapshot(), audio: emptyAudioTelemetry(),
    video: emptyVideoTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus() });
  await page.goto("/");
  await page.locator(".server-status-row").click();
  const dialog = page.getByRole("dialog");
  return { dialog, nativeCalls, httpCalls, meAuthorization, loginBodies, release: () => release?.(), slot: () => slot,
    expireBearer: () => { rejectedBearer = slot?.token ?? null; } };
}
async function login(page: Page, username = "bob", serverUrl = "https://vault.example", remember = false, password = "test-login-value") {
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("服务器地址", { exact: true }).fill(serverUrl);
  await dialog.getByLabel("用户名", { exact: true }).fill(username);
  await dialog.getByLabel("密码", { exact: true }).fill(password);
  if (remember) {
    const control = dialog.getByRole("switch", { name: "记住账号密码并自动登录", exact: true });
    await control.focus();
    await control.press("Space");
    await expect(control).toBeChecked();
  }
  await dialog.getByRole("button", { name: "登录并挂载", exact: true }).click();
}
async function expectNoStoredSecrets(page: Page) {
  const cache = await page.evaluate(() => Object.fromEntries(Object.keys(localStorage).map(key => [key, localStorage.getItem(key)])));
  const text = JSON.stringify(cache);
  for (const secret of ["old-native-token", "legacy-private-token", "login-bob-token", "login-alice-token", "test-login-value", "remembered-login-value", "REAL-PRIVATE-TICKET", "REAL-LEGACY-TICKET", "cached-private-account"]) expect(text).not.toContain(secret);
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

test("remember is opt-in while the default continues saving only a session token", async ({ page }) => {
  const backend = await fixture(page);
  await expect(backend.dialog.getByRole("switch", { name: "记住账号密码并自动登录", exact: true })).not.toBeChecked();
  await login(page);
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  expect(backend.slot()?.schema).toBe(1);
  expect(backend.slot()).not.toHaveProperty("password");
  expect(backend.slot()).not.toHaveProperty("username");
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("未保存密码");
  await expectNoStoredSecrets(page);
});

test("explicit remembering saves exact credentials only in the native vault and never in configuration exports", async ({ page }) => {
  const backend = await fixture(page);
  await login(page, "bob", "https://vault.example", true, " test-login-value ");
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  expect(backend.slot()).toMatchObject({ schema: 2, username: "bob", password: " test-login-value ", token: "login-bob-token" });
  expect(backend.loginBodies).toEqual([{ username: "bob", password: " test-login-value " }]);
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("账号密码已保存");
  await expectNoStoredSecrets(page);
  await backend.dialog.getByRole("button", { name: "配置与缓存", exact: true }).click();
  const exported = await backend.dialog.getByRole("textbox", { name: "可导出的配置 JSON", exact: true }).inputValue();
  expect(exported).not.toContain("test-login-value");
  expect(exported).not.toContain("login-bob-token");
});

test("registration clears the remember selection and saves a token without the registration password", async ({ page }) => {
  const backend = await fixture(page);
  const control = backend.dialog.getByRole("switch", { name: "记住账号密码并自动登录", exact: true });
  await control.focus();
  await control.press("Space");
  await backend.dialog.getByRole("button", { name: "注册", exact: true }).click();
  await expect(control).toHaveCount(0);
  await backend.dialog.getByLabel("服务器地址", { exact: true }).fill("https://vault.example");
  await backend.dialog.getByLabel("用户名", { exact: true }).fill("bob");
  await backend.dialog.getByLabel("密码", { exact: true }).fill("test-login-value");
  await backend.dialog.getByRole("button", { name: "注册并挂载", exact: true }).click();
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  expect(backend.httpCalls).toContain("/api/v1/auth/register");
  expect(backend.slot()?.schema).toBe(1);
  expect(backend.slot()).not.toHaveProperty("password");
  await expectNoStoredSecrets(page);
});

for (const reason of ["expired", "rejected"] as const) {
  test(`remembered ${reason} bearer logs in once, validates the replacement with me, and refreshes the vault`, async ({ page }) => {
    const backend = await fixture(page, { slot: rememberedCredential(reason === "expired" ? 1 : undefined), rejectOldToken: reason === "rejected" });
    await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
    expect(backend.loginBodies).toEqual([{ username: "alice", password: "remembered-login-value" }]);
    expect(backend.meAuthorization).toEqual(reason === "expired" ? ["Bearer login-alice-token"] : ["Bearer old-native-token", "Bearer login-alice-token"]);
    expect(backend.slot()).toMatchObject({ schema: 2, token: "login-alice-token", password: "remembered-login-value" });
    expect(backend.nativeCalls.filter(command => command === "save_docker_credential")).toHaveLength(1);
    await expectNoStoredSecrets(page);
  });
}

test("a valid remembered token is verified without unnecessarily sending the stored password", async ({ page }) => {
  const backend = await fixture(page, { slot: rememberedCredential() });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  expect(backend.meAuthorization).toEqual(["Bearer old-native-token"]);
  expect(backend.loginBodies).toEqual([]);
  expect(backend.nativeCalls).not.toContain("save_docker_credential");
});

test("a running server restart restores the remembered account after a new login and me verification", async ({ page }) => {
  const backend = await fixture(page, { slot: rememberedCredential() });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  backend.expireBearer();
  await backend.dialog.getByRole("button", { name: "刷新", exact: true }).click();
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("自动登录已更新");
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  expect(backend.loginBodies).toEqual([{ username: "alice", password: "remembered-login-value" }]);
  expect(backend.meAuthorization).toEqual(["Bearer old-native-token", "Bearer login-alice-token"]);
  expect(backend.slot()).toMatchObject({ schema: 2, token: "login-alice-token" });
  expect(backend.nativeCalls).not.toContain("delete_docker_credential");
  await expectNoStoredSecrets(page);
});

for (const status of [401, 503]) {
  test(`running automatic login failure ${status} disconnects without a loop and ${status === 401 ? "deletes" : "retains"} saved credentials`, async ({ page }) => {
    const backend = await fixture(page, { slot: rememberedCredential(), failLogin: true, loginStatus: status });
    await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
    backend.expireBearer();
    await backend.dialog.getByRole("button", { name: "刷新", exact: true }).click();
    await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("本次不会重复尝试");
    await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
    expect(backend.loginBodies).toHaveLength(1);
    if (status === 401) await expect.poll(() => backend.slot()).toBeNull();
    else expect(backend.slot()?.schema).toBe(2);
    expect(await page.evaluate(() => JSON.parse(localStorage.getItem("lanvox:docker:v1")!).restoreAllowed)).toBe(status !== 401);
  });
}

test("a running schema1 authorization failure retains the existing manual-login behavior", async ({ page }) => {
  const backend = await fixture(page, { slot: credential() });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  backend.expireBearer();
  await backend.dialog.getByRole("button", { name: "刷新", exact: true }).click();
  await expect.poll(() => backend.slot()).toBeNull();
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  expect(backend.loginBodies).toEqual([]);
});

test("automatic login cannot activate before me verification or revive after logout", async ({ page }) => {
  const backend = await fixture(page, { slot: rememberedCredential(1), hold: "/api/v1/auth/me" });
  await expect.poll(() => backend.meAuthorization).toEqual(["Bearer login-alice-token"]);
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  await backend.dialog.getByRole("button", { name: "清除保存凭据", exact: true }).click();
  await expect.poll(() => backend.slot()).toBeNull();
  const late = page.waitForResponse("https://vault.example/api/v1/auth/me");
  backend.release();
  await (await late).finished();
  await expect.poll(() => backend.httpCalls).toContain("/api/v1/auth/logout");
  expect(backend.nativeCalls).not.toContain("save_docker_credential");
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
});

test("logout before an old bearer rejection prevents even starting remembered login", async ({ page }) => {
  const backend = await fixture(page, { slot: rememberedCredential(), rejectOldToken: true, observeMeAbort: true, hold: "/api/v1/auth/me" });
  await expect.poll(() => backend.meAuthorization).toEqual(["Bearer old-native-token"]);
  await backend.dialog.getByRole("button", { name: "清除保存凭据", exact: true }).click();
  await expect.poll(() => backend.slot()).toBeNull();
  const late = page.waitForResponse("https://vault.example/api/v1/auth/me");
  backend.release();
  expect((await late).status()).toBe(401);
  // 401 deliberately aborts the body at headers. Edge may never report this
  // intercepted response as finished; wait for the actual fetch/abort path.
  await expect.poll(() => page.evaluate(() => (window as unknown as {
    __fixtureMeFetch: { fetchSettled: boolean; status: number; abortedAfter401: boolean };
  }).__fixtureMeFetch)).toEqual({ fetchSettled: true, status: 401, abortedAfter401: true });
  expect(backend.loginBodies).toEqual([]);
  expect(backend.nativeCalls).not.toContain("save_docker_credential");
  expect(backend.slot()).toBeNull();
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
});

test("logout while remembered login is pending rejects its late token and never verifies or saves it", async ({ page }) => {
  const backend = await fixture(page, { slot: rememberedCredential(1), hold: "/api/v1/auth/login" });
  await expect.poll(() => backend.httpCalls).toContain("/api/v1/auth/login");
  await backend.dialog.getByRole("button", { name: "清除保存凭据", exact: true }).click();
  await expect.poll(() => backend.slot()).toBeNull();
  backend.release();
  await expect.poll(() => backend.httpCalls).toContain("/api/v1/auth/logout");
  expect(backend.meAuthorization).toEqual([]);
  expect(backend.nativeCalls).not.toContain("save_docker_credential");
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
});

test("rejected remembered password revokes and deletes the saved credential without a login loop", async ({ page }) => {
  const backend = await fixture(page, { slot: rememberedCredential(1), failLogin: true, loginStatus: 401 });
  await expect.poll(() => backend.slot()).toBeNull();
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  expect(backend.loginBodies).toHaveLength(1);
  expect(backend.meAuthorization).toEqual([]);
  expect(backend.nativeCalls).not.toContain("save_docker_credential");
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem("lanvox:docker:v1")!).restoreAllowed)).toBe(false);
});

test("temporary automatic login failure does not activate an account or enter a retry loop", async ({ page }) => {
  const backend = await fixture(page, { slot: rememberedCredential(1), failLogin: true });
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("尚未连接");
  await expect(backend.dialog.locator(".connected-box")).toHaveCount(0);
  expect(backend.loginBodies).toHaveLength(1);
  expect(backend.meAuthorization).toEqual([]);
  expect(backend.nativeCalls).not.toContain("save_docker_credential");
  expect(backend.slot()?.schema).toBe(2);
});

test("failed renewed credential save removes the old slot and keeps only the verified in-memory session", async ({ page }) => {
  const backend = await fixture(page, { slot: rememberedCredential(1), failSave: true });
  await expect(backend.dialog.locator(".connected-box")).toContainText("@alice");
  await expect.poll(() => backend.slot()).toBeNull();
  await expect(backend.dialog.getByLabel("凭据存储状态", { exact: true })).toContainText("仅本次");
  expect(backend.meAuthorization).toEqual(["Bearer login-alice-token"]);
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem("lanvox:docker:v1")!).restoreAllowed)).toBe(false);
});

test("browser exposes remembering as unavailable and persists no credentials", async ({ page }) => {
  const backend = await fixture(page, { native: false });
  await expect(backend.dialog.getByRole("switch", { name: "记住账号密码并自动登录", exact: true })).toBeDisabled();
  await login(page);
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  expect(backend.nativeCalls).toEqual([]);
  await expectNoStoredSecrets(page);
});

test("Linux remembers credentials only after successful native Secret Service save", async ({ page }) => {
  const backend = await fixture(page, { os: "linux" });
  await expect(backend.dialog.getByRole("switch", { name: "记住账号密码并自动登录", exact: true })).toBeEnabled();
  await login(page, "bob", "https://vault.example", true);
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  expect(backend.nativeCalls).toContain("save_docker_credential");
  expect(backend.slot()).toMatchObject({ schema: 2, username: "bob", token: "login-bob-token" });
  await expectNoStoredSecrets(page);
});

test("Linux locked or missing keyring keeps login usable and reports memory-only storage", async ({ page }) => {
  const backend = await fixture(page, { os: "linux", unavailable: true });
  await expect(backend.dialog.getByRole("switch", { name: "记住账号密码并自动登录", exact: true })).toBeEnabled();
  await login(page, "bob", "https://vault.example", true);
  await expect(backend.dialog.locator(".connected-box")).toContainText("@bob");
  await expect(backend.dialog).toContainText("安全凭据存储暂不可用或已锁定，仅本次会话有效。");
  expect(backend.slot()).toBeNull();
  await expectNoStoredSecrets(page);
});

test("credential record validator enforces UTF-8 size, control characters, exact schema and secret pairing", () => {
  const saved = rememberedCredential();
  expect(validDockerCredential(saved)?.schema).toBe(2);
  expect(validDockerCredential(credential())?.schema).toBe(1);
  for (const invalid of [
    { ...saved, username: "a".repeat(33) }, { ...saved, username: "用户" },
    { ...saved, password: "a\nbc" }, { ...saved, password: "abc\u0085" }, { ...saved, password: "abc" },
    { ...saved, password: "密".repeat(342) }, { ...saved, password: undefined },
    { ...saved, schema: 1 }, { ...saved, schema: 3 }, { ...saved, additional: true },
  ]) expect(validDockerCredential(invalid)).toBeNull();
  const bounded = { ...saved, password: "" };
  const overhead = new TextEncoder().encode(JSON.stringify(bounded)).length;
  bounded.password = "a".repeat(1024 - overhead);
  expect(validDockerCredential(bounded)?.schema).toBe(2);
  expect(validDockerCredential({ ...bounded, password: `${bounded.password}a` })).toBeNull();
});
