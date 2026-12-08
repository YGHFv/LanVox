import { expect, test, type Page } from "@playwright/test";
import { createServer, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";

async function streamFixture(mode: "normal" | "unauthorized" | "redirect" | "oversize" = "normal") {
  const streams = new Set<ServerResponse>();
  const requests: { path: string; method: string; authenticated: boolean }[] = [];
  let roomName = "流连接初始房";
  let eventRequests = 0;
  let redirected = 0;
  let active = 0;
  let maxActive = 0;
  let holdNextRooms = false;
  const heldRooms = new Set<ServerResponse>();
  const room = () => ({ roomId: "stream-room", roomName, mode: "easytier", hostName: "alice", maxMembers: 8,
    ticketUri: "lanvox://v1/stream-fixture", assistedRelay: false, persistent: true, members: [] });
  const session = () => ({ account: { userId: "alice", username: "alice", displayName: "Alice", role: "owner", loggedInAt: 1 },
    token: "stream-fixture-token", expiresAt: Date.now() + 3_600_000, assistEasyTierRelay: "", assistTailscaleControlUrl: "",
    sfuEndpoint: "", lobbyRooms: [room()], simulated: false });
  const event = (type: string) => `event: ${type}\r\ndata: ${JSON.stringify({ type, revision: 1 })}\r\n\r\n`;
  const server = createServer((req, res) => {
    const url = new URL(req.url!, "http://fixture.invalid");
    requests.push({ path: req.url!, method: req.method!, authenticated: req.headers.authorization === "Bearer stream-fixture-token" });
    res.setHeader("Access-Control-Allow-Origin", "http://127.0.0.1:1421");
    res.setHeader("Access-Control-Allow-Methods", "GET, POST, OPTIONS");
    res.setHeader("Access-Control-Allow-Headers", "Authorization, Content-Type");
    res.setHeader("Cache-Control", "no-store");
    if (req.method === "OPTIONS") { res.writeHead(204).end(); return; }
    if (url.pathname === "/redirect-target") { ++redirected; res.writeHead(500).end(); return; }
    if (url.pathname === "/proxy/api/v1/events") {
      ++eventRequests;
      if (mode === "unauthorized") { res.writeHead(401).end(); return; }
      if (mode === "redirect") { res.writeHead(307, { Location: "/redirect-target" }).end(); return; }
      res.writeHead(200, { "Content-Type": "text/event-stream" });
      res.flushHeaders();
      ++active; maxActive = Math.max(maxActive, active);
      streams.add(res);
      res.on("close", () => { --active; streams.delete(res); });
      if (mode === "oversize") { res.write("data: " + "x".repeat(17 * 1024)); return; }
      // Actual HTTP writes split the stream BOM and an event field; parser
      // regressions separately enumerate every UTF-8 and CRLF byte boundary.
      const bytes = Buffer.from("\ufeff" + event("connected"));
      res.write(bytes.subarray(0, 1));
      res.write(bytes.subarray(1, 13));
      res.write(bytes.subarray(13));
      return;
    }
    if (url.pathname.endsWith("/auth/logout")) { res.writeHead(204).end(); return; }
    res.setHeader("Content-Type", "application/json");
    if (url.pathname.endsWith("/auth/login") || url.pathname.endsWith("/auth/me")) res.end(JSON.stringify(session()));
    else if (url.pathname === "/proxy/api/v1/rooms") {
      if (holdNextRooms) {
        holdNextRooms = false;
        heldRooms.add(res);
        res.on("close", () => heldRooms.delete(res));
        res.writeHead(200); res.flushHeaders(); res.write("[");
      } else res.end(JSON.stringify([room()]));
    }
    else { res.writeHead(404).end(JSON.stringify({ error: "fixture_unknown" })); }
  });
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}/proxy`;
  return { base, requests, streams, get eventRequests() { return eventRequests; }, get active() { return active; },
    get pendingRoomBodies() { return heldRooms.size; }, holdRooms() { holdNextRooms = true; },
    get maxActive() { return maxActive; }, get redirected() { return redirected; },
    rename(name: string) { roomName = name; },
    update() { for (const response of streams) response.write(event("rooms_updated")); },
    disconnect() { for (const response of streams) response.end(); },
    async stop() { for (const response of streams) response.destroy(); server.closeAllConnections(); await new Promise<void>(resolve => server.close(() => resolve())); },
  };
}

async function login(page: Page, base: string) {
  await page.goto("/");
  await page.locator(".server-status-row").click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("服务器地址", { exact: true }).fill(base);
  await dialog.getByLabel("用户名", { exact: true }).fill("alice");
  await dialog.getByLabel("密码", { exact: true }).fill("fixture-login-value");
  await dialog.getByRole("button", { name: "登录并挂载", exact: true }).click();
  return dialog;
}

test("real header stream handles chunks, reconnect resync and logout without URL credentials", async ({ page }) => {
  const backend = await streamFixture();
  try {
    const dialog = await login(page, backend.base);
    await expect.poll(() => backend.active).toBe(1);
    await expect(dialog.locator(".connected-box")).toContainText("@alice");
    backend.rename("中文分块更新房"); backend.update();
    await expect(page.locator("body")).toContainText("中文分块更新房");
    backend.rename("离线期间更名房"); backend.disconnect();
    await expect.poll(() => backend.eventRequests).toBe(2);
    // No rooms_updated after reconnect: connected alone must recover changes.
    await expect(page.locator("body")).toContainText("离线期间更名房");
    const events = backend.requests.filter(request => request.method === "GET" && request.path.endsWith("/events"));
    expect(events.length).toBe(2);
    expect(events.every(request => request.authenticated && request.path === "/proxy/api/v1/events")).toBe(true);
    expect(backend.requests.some(request => request.method === "OPTIONS" && request.path.endsWith("/events"))).toBe(true);
    expect(backend.requests.every(request => !request.path.includes("token") && !request.path.includes("?"))).toBe(true);
    expect(backend.maxActive).toBe(1);
    await dialog.getByRole("button", { name: "断开账户", exact: true }).click();
    await expect.poll(() => backend.active).toBe(0);
    await expect(dialog.locator(".connected-box")).toHaveCount(0);
    const stoppedAt = backend.eventRequests;
    await page.waitForTimeout(1400); // Past the first reconnect budget.
    expect(backend.eventRequests).toBe(stoppedAt);
  } finally { await backend.stop(); }
});

test("real stream 401 revokes the current account and does not reconnect", async ({ page }) => {
  const backend = await streamFixture("unauthorized");
  try {
    const dialog = await login(page, backend.base);
    await expect.poll(() => backend.eventRequests).toBe(1);
    await expect(dialog.locator(".connected-box")).toHaveCount(0);
    await expect(page.locator("body")).toContainText("登录凭证已过期");
    await page.waitForTimeout(1400);
    expect(backend.eventRequests).toBe(1);
  } finally { await backend.stop(); }
});

test("real fetch stream refuses redirects carrying Authorization", async ({ page }) => {
  const backend = await streamFixture("redirect");
  try {
    await login(page, backend.base);
    await expect.poll(() => backend.eventRequests).toBeGreaterThanOrEqual(1);
    await expect.poll(() => backend.eventRequests).toBeGreaterThanOrEqual(2);
    expect(backend.redirected).toBe(0);
    expect(backend.requests.filter(request => request.method === "GET" && request.path.endsWith("/events")).every(request => request.authenticated)).toBe(true);
    await page.getByRole("button", { name: "断开账户", exact: true }).click();
  } finally { await backend.stop(); }
});

test("oversized unfinished SSE lines cancel the HTTP body before retry", async ({ page }) => {
  const backend = await streamFixture("oversize");
  try {
    await login(page, backend.base);
    await expect.poll(() => backend.eventRequests).toBeGreaterThanOrEqual(1);
    await expect.poll(() => backend.active).toBe(0);
    await expect.poll(() => backend.eventRequests).toBeGreaterThanOrEqual(2);
    expect(backend.maxActive).toBe(1);
    await page.getByRole("button", { name: "断开账户", exact: true }).click();
    await expect.poll(() => backend.active).toBe(0);
  } finally { await backend.stop(); }
});

test("missing stream reader closes its SSE request and uses authenticated polling", async ({ page }) => {
  const backend = await streamFixture();
  try {
    await page.addInitScript(() => {
      const nativeFetch = window.fetch.bind(window);
      window.fetch = async (...args) => {
        const response = await nativeFetch(...args);
        if (String(args[0]).endsWith("/api/v1/events")) {
          // Model a WebView without fetch response streaming, while preserving
          // the real in-flight HTTP response for AbortController to close.
          Object.defineProperty(response, "body", { value: null });
        }
        return response;
      };
    });
    await login(page, backend.base);
    await expect.poll(() => backend.eventRequests).toBe(1);
    await expect.poll(() => backend.active).toBe(0);
    await expect(page.locator(".server-status-row")).toContainText("定时刷新");
    await expect.poll(() => backend.requests.filter(request => request.method === "GET" && request.path.endsWith("/rooms")).length).toBeGreaterThanOrEqual(2);
    expect(backend.requests.filter(request => request.method === "GET" && request.path.endsWith("/rooms")).every(request => request.authenticated)).toBe(true);
    expect(backend.requests.every(request => !request.path.includes("?"))).toBe(true);
    await page.getByRole("button", { name: "断开账户", exact: true }).click();
  } finally { await backend.stop(); }
});

test("logout cancels a stalled JSON response body and a new login resyncs immediately", async ({ page }) => {
  const backend = await streamFixture();
  try {
    const dialog = await login(page, backend.base);
    await expect.poll(() => backend.active).toBe(1);
    await expect(page.locator("body")).toContainText("流连接初始房");
    backend.holdRooms(); backend.update();
    await expect.poll(() => backend.pendingRoomBodies).toBe(1);
    await dialog.getByRole("button", { name: "断开账户", exact: true }).click();
    await expect.poll(() => backend.pendingRoomBodies).toBe(0);
    backend.rename("新会话恢复房");
    await dialog.getByLabel("服务器地址", { exact: true }).fill(backend.base);
    await dialog.getByLabel("用户名", { exact: true }).fill("alice");
    await dialog.getByLabel("密码", { exact: true }).fill("fixture-login-value");
    await dialog.getByRole("button", { name: "登录并挂载", exact: true }).click();
    await expect.poll(() => backend.eventRequests).toBe(2);
    await expect(page.locator("body")).toContainText("新会话恢复房");
    await expect(dialog.locator(".connected-box")).toContainText("@alice");
  } finally { await backend.stop(); }
});

test("JSON body timeout releases a stalled refresh and runs one pending resync", async ({ page }) => {
  const backend = await streamFixture();
  try {
    await login(page, backend.base);
    await expect.poll(() => backend.active).toBe(1);
    backend.holdRooms(); backend.update();
    await expect.poll(() => backend.pendingRoomBodies).toBe(1);
    backend.rename("超时后补齐房"); backend.update();
    await expect.poll(() => backend.pendingRoomBodies, { timeout: 8000 }).toBe(0);
    await expect(page.locator("body")).toContainText("超时后补齐房");
  } finally { await backend.stop(); }
});
