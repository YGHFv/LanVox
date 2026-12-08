import { expect, test, type Page } from "@playwright/test";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { gzipSync } from "node:zlib";
import type { AddressInfo, Socket } from "node:net";

type Mode = "normal" | "hold-old" | "hold-late-401" | "large" | "gzip-large" | "slow";
type Room = {
  roomId: string;
  roomName: string;
  mode: "easytier" | "tailscale" | "docker";
  hostName: string;
  maxMembers: number;
  ticketUri: string;
  assistedRelay: boolean;
  persistent: boolean;
  members: [];
};

const makeRoom = (roomId: string, roomName: string): Room => ({
  roomId,
  roomName,
  mode: "easytier",
  hostName: "fixture-owner",
  maxMembers: 8,
  ticketUri: `lanvox://v1/${roomId}`,
  assistedRelay: false,
  persistent: true,
  members: [],
});

function makeSession(username: string, lobbyRooms: Room[]): object {
  return {
    token: `token-${username}`,
    tokenType: "Bearer",
    expiresAt: Date.now() + 3_600_000,
    serverUrl: "",
    account: { userId: username, username, displayName: username, role: "owner", loggedInAt: Date.now() },
    assistEasyTierRelay: "",
    assistEasyTierNodes: [],
    easyTierNodeGroups: [],
    assistTailscaleControlUrl: "",
    sfuEndpoint: "",
    relayV2Endpoint: "",
    lobbyRooms,
    simulated: false,
  };
}

class HttpFixture {
  readonly requests: { path: string; method: string; token?: string; body: Buffer }[] = [];
  readonly rooms = {
    old: [makeRoom("old-room", "Old account room")],
    new: [makeRoom("new-room", "New account room")],
    third: [makeRoom("third-room", "Third account room")],
  };
  mode: Mode = "normal";
  createResponses = 0;
  private server?: Server;
  private port = 0;
  private heldOld: ServerResponse[] = [];
  private heldLate401: ServerResponse[] = [];
  private slowClosed = false;
  private readonly sockets = new Set<Socket>();
  private readonly responses = new Set<ServerResponse>();

  async start(): Promise<void> {
    this.server = createServer((req, res) => {
      this.responses.add(res);
      res.once("close", () => this.responses.delete(res));
      void this.handle(req, res);
    });
    this.server.on("connection", (socket) => {
      this.sockets.add(socket);
      socket.once("close", () => this.sockets.delete(socket));
    });
    await new Promise<void>((resolve) => this.server!.listen(0, "127.0.0.1", resolve));
    this.port = (this.server!.address() as AddressInfo).port;
  }

  get url(): string { return `http://127.0.0.1:${this.port}`; }

  async close(): Promise<void> {
    const server = this.server;
    if (!server) return;
    await new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, 1000);
      server.close(() => { clearTimeout(timer); resolve(); });
      for (const response of this.responses) response.destroy();
      this.heldOld.length = 0;
      this.heldLate401.length = 0;
      server.closeAllConnections();
      for (const socket of this.sockets) socket.destroy();
    });
  }

  get slowBodyClosed(): boolean { return this.slowClosed; }
  get heldOldCount(): number { return this.heldOld.length; }
  get heldLate401Count(): number { return this.heldLate401.length; }

  releaseOldRooms(): void {
    for (const response of this.heldOld.splice(0)) {
      if (response.destroyed) continue;
      response.end(JSON.stringify(this.rooms.old).slice(1));
    }
  }

  releaseLate401(): void {
    for (const response of this.heldLate401.splice(0)) {
      if (response.destroyed) continue;
      response.writeHead(401, { "Content-Type": "text/plain" });
      response.end("late unauthorized body that must not be read");
    }
  }

  private async handle(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    await new Promise<void>((resolve) => req.on("end", resolve));
    const body = Buffer.concat(chunks);
    const url = new URL(req.url ?? "/", "http://fixture.invalid");
    const token = req.headers.authorization?.replace(/^Bearer\s+/i, "");
    this.requests.push({ path: url.pathname, method: req.method ?? "GET", token, body });
    res.setHeader("Access-Control-Allow-Origin", "*");
    res.setHeader("Access-Control-Allow-Methods", "GET, POST, OPTIONS");
    res.setHeader("Access-Control-Allow-Headers", "Authorization, Content-Type");
    res.setHeader("Cache-Control", "no-store");
    if (req.method === "OPTIONS") { res.writeHead(204).end(); return; }

    if (url.pathname === "/api/v1/events") {
      res.writeHead(200, { "Content-Type": "text/event-stream" });
      res.write(": fixture\n\n");
      return;
    }
    if (url.pathname === "/api/v1/auth/login" && req.method === "POST") {
      const username = (JSON.parse(body.toString("utf8")) as { username: string }).username;
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(makeSession(username, this.rooms[username as keyof typeof this.rooms] ?? [])));
      return;
    }
    if (url.pathname === "/api/v1/auth/me") {
      const username = token?.replace(/^token-/, "") ?? "new";
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(makeSession(username, this.rooms[username as keyof typeof this.rooms] ?? [])));
      return;
    }
    if (url.pathname === "/api/v1/rooms" && req.method === "GET") {
      if (this.mode === "hold-old" && token === "token-old") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.flushHeaders();
        res.write("[");
        this.heldOld.push(res);
        return;
      }
      // A late 401 must hold headers: the production API rejects 401 before
      // reading its body, so delaying only a 401 body cannot exercise the fence.
      if (this.mode === "hold-late-401" && token === "token-new") { this.heldLate401.push(res); return; }
      if (this.mode === "large" || this.mode === "gzip-large") {
        const payload = JSON.stringify({ rooms: "x".repeat(2 * 1024 * 1024 + 4096) });
        const bytes = this.mode === "gzip-large" ? gzipSync(Buffer.from(payload)) : Buffer.from(payload);
        res.writeHead(200, { "Content-Type": "application/json", ...(this.mode === "gzip-large" ? { "Content-Encoding": "gzip" } : {}) });
        res.end(bytes);
        return;
      }
      if (this.mode === "slow") {
        res.writeHead(200, { "Content-Type": "application/json", "Transfer-Encoding": "chunked" });
        let writes = 0;
        const timer = setInterval(() => {
          if (res.destroyed || writes++ > 1000) { clearInterval(timer); res.end(); return; }
          res.write(writes === 1 ? "[" : " ");
        }, 20);
        res.on("close", () => {
          clearInterval(timer);
          if (!res.writableEnded) {
            this.slowClosed = true;
          }
        });
        return;
      }
      const username = token?.replace(/^token-/, "") ?? "new";
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(this.rooms[username as keyof typeof this.rooms] ?? []));
      return;
    }
    if (url.pathname === "/api/v1/rooms" && req.method === "POST") {
      this.createResponses++;
      const payload = this.mode === "large" ? JSON.stringify({ room: "x".repeat(2 * 1024 * 1024 + 4096) }) : JSON.stringify(makeRoom("created-room", "Created room"));
      res.writeHead(201, { "Content-Type": "application/json" });
      res.end(payload);
      return;
    }
    if (url.pathname === "/api/v1/auth/logout") { res.writeHead(204).end(); return; }
    res.writeHead(404, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ error: "not_found" }));
  }
}

async function login(page: Page, url: string, username: string): Promise<void> {
  const panel = dockerPanel(page);
  const openButton = panel.getByRole("button", { name: "登录 / 挂载", exact: true });
  if (await openButton.isVisible()) await openButton.click();
  const collapseButton = panel.getByRole("button", { name: "收起", exact: true });
  if (await collapseButton.isVisible()) {
    await expect(panel.getByLabel("服务器地址", { exact: true })).toBeVisible();
  }
  await panel.getByLabel("服务器地址", { exact: true }).fill(url);
  await panel.getByLabel("用户名", { exact: true }).fill(username);
  await panel.getByLabel("密码", { exact: true }).fill("pw4!");
  await panel.getByRole("button", { name: "登录并挂载", exact: true }).click();
  await expect(panel.getByText(`@${username}`, { exact: true })).toBeVisible();
}

function dockerPanel(page: Page) {
  return page.getByRole("region", { name: "自建 Docker 服务器", exact: true });
}

test.describe("bounded Docker HTTP responses through the production UI", () => {
  let fixture: HttpFixture;

  test.beforeEach(async () => { fixture = new HttpFixture(); await fixture.start(); });
  test.afterEach(async () => { await fixture.close(); });

  test("late old 200 and 401 responses cannot replace a newer account", async ({ page }) => {
    const panel = dockerPanel(page);
    await page.goto("/");
    await login(page, fixture.url, "old");
    await expect(panel.getByText("Old account room", { exact: true })).toBeVisible();
    fixture.mode = "hold-old";
    const oldHeldBefore = fixture.heldOldCount;
    await panel.getByRole("button", { name: "刷新房间", exact: true }).click();
    await expect.poll(() => fixture.heldOldCount).toBeGreaterThan(oldHeldBefore);
    await panel.getByRole("button", { name: "断开", exact: true }).click();
    fixture.mode = "normal";
    await login(page, fixture.url, "new");
    await expect(panel.getByText("New account room", { exact: true })).toBeVisible();
    const oldRequestFinished = page.waitForEvent("requestfinished", {
      predicate: (request) => request.url() === `${fixture.url}/api/v1/rooms`
        && request.headers().authorization === "Bearer token-old",
      timeout: 5000,
    });
    fixture.releaseOldRooms();
    await oldRequestFinished;
    await expect(panel.getByText("New account room", { exact: true })).toBeVisible();
    await expect(panel.getByText("Old account room", { exact: true })).toHaveCount(0);

    fixture.mode = "hold-late-401";
    const late401HeldBefore = fixture.heldLate401Count;
    await page.evaluate((baseUrl) => {
      const probe = { receivedStatus: 0, cleanupComplete: false };
      const observedWindow = window as typeof window & { late401Probe?: typeof probe };
      observedWindow.late401Probe = probe;
      const originalFetch = window.fetch;
      window.fetch = async (input, init) => {
        const url = input instanceof Request ? input.url : String(input);
        const token = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined)).get("Authorization");
        if (url !== `${baseUrl}/api/v1/rooms` || token !== "Bearer token-new") {
          return originalFetch.call(window, input, init);
        }
        // Observe the real fetch and its production AbortController without
        // changing the Response, signal, or rejection seen by dockerFetch.
        window.fetch = originalFetch;
        const signal = init?.signal ?? (input instanceof Request ? input.signal : undefined);
        let scheduled = false;
        const observeCleanup = () => {
          if (scheduled || probe.receivedStatus !== 401 || !signal?.aborted) return;
          scheduled = true;
          const channel = new MessageChannel();
          channel.port1.onmessage = () => {
            // Run after the API finally and the store's rejection microtasks.
            probe.cleanupComplete = true;
            channel.port1.close();
            channel.port2.close();
          };
          channel.port2.postMessage(null);
        };
        signal?.addEventListener("abort", observeCleanup, { once: true });
        const response = await originalFetch.call(window, input, init);
        probe.receivedStatus = response.status;
        observeCleanup();
        return response;
      };
    }, fixture.url);
    await panel.getByRole("button", { name: "刷新房间", exact: true }).click();
    await expect.poll(() => fixture.heldLate401Count).toBeGreaterThan(late401HeldBefore);
    await panel.getByRole("button", { name: "断开", exact: true }).click();
    fixture.mode = "normal";
    await login(page, fixture.url, "third");
    const lateUnauthorized = page.waitForResponse((response) =>
      response.url() === `${fixture.url}/api/v1/rooms`
      && response.status() === 401
      && response.request().headers().authorization === "Bearer token-new",
    { timeout: 5000 });
    fixture.releaseLate401();
    await lateUnauthorized;
    await expect.poll(() => page.evaluate(() =>
      (window as typeof window & { late401Probe?: { receivedStatus: number; cleanupComplete: boolean } }).late401Probe,
    ), { timeout: 5000 }).toEqual({ receivedStatus: 401, cleanupComplete: true });
    await expect(panel.getByText("@third", { exact: true })).toBeVisible();
    await expect(panel.getByText("Third account room", { exact: true })).toBeVisible();
    await expect(panel.getByText("New account room", { exact: true })).toHaveCount(0);
  });

  test("a submitted oversized POST is sent once and does not clear existing rooms", async ({ page }) => {
    const panel = dockerPanel(page);
    await page.goto("/");
    await login(page, fixture.url, "new");
    await expect(panel.getByText("New account room", { exact: true })).toBeVisible();
    fixture.mode = "large";
    await panel.getByRole("button", { name: "新建常驻房", exact: true }).click();
    await panel.getByPlaceholder("输入新常驻房间名称（如：CS2 深夜车队）", { exact: true }).fill("Oversized response room");
    await panel.getByRole("button", { name: "保存房间", exact: true }).click();
    await expect(panel.locator(".new-room-err")).toContainText(/资源限制|响应无效|超出/);
    expect(fixture.createResponses).toBe(1);
    await expect(panel.getByText("New account room", { exact: true })).toBeVisible();
  });

  test("limited successful JSON continues and gzip/slow bodies are bounded", async ({ page }) => {
    const panel = dockerPanel(page);
    await page.goto("/");
    await login(page, fixture.url, "new");
    await expect(panel.getByText("New account room", { exact: true })).toBeVisible();
    fixture.mode = "normal";
    const normalRequestsBefore = fixture.requests.filter((request) => request.path === "/api/v1/rooms" && request.method === "GET").length;
    await panel.getByRole("button", { name: "刷新房间", exact: true }).click();
    await expect.poll(() => fixture.requests.filter((request) => request.path === "/api/v1/rooms" && request.method === "GET").length).toBeGreaterThan(normalRequestsBefore);
    await expect(panel.getByRole("button", { name: "刷新房间", exact: true })).toBeEnabled();
    await expect(panel.getByText("New account room", { exact: true })).toBeVisible();

    fixture.mode = "gzip-large";
    await panel.getByRole("button", { name: "刷新房间", exact: true }).click();
    await expect(page.getByRole("alert")).toContainText(/资源限制|响应无效/);
    await expect(panel.getByRole("button", { name: "刷新房间", exact: true })).toBeEnabled();
    await expect(panel.getByText("New account room", { exact: true })).toBeVisible();

    fixture.mode = "slow";
    await panel.getByRole("button", { name: "刷新房间", exact: true }).click();
    await expect.poll(() => fixture.slowBodyClosed, { timeout: 6000 }).toBe(true);
    await expect(page.getByRole("alert")).toContainText(/超时|连接自建服务器/);
    await expect(panel.getByText("New account room", { exact: true })).toBeVisible();
  });
});
