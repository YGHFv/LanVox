import { expect, test } from "@playwright/test";
import { createServer, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";

async function fixture() {
  const active: ServerResponse[] = [];
  const server = createServer((req, res) => {
    res.setHeader("Access-Control-Allow-Origin", "*");
    res.setHeader("Access-Control-Allow-Methods", "GET, POST, PATCH, DELETE, OPTIONS");
    res.setHeader("Access-Control-Allow-Headers", "Authorization, Content-Type, x-case");
    res.setHeader("Access-Control-Max-Age", "60");
    if (req.method === "OPTIONS") { res.writeHead(204).end(); return; }
    const path = new URL(req.url!, "http://localhost").pathname;
    if (path === "/api/v1/rooms") {
      if (req.headers["x-case"] === "large") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.flushHeaders();
        res.write("[\"" + "x".repeat(2 * 1024 * 1024));
        return;
      }
      if (req.headers["x-case"] === "partial") { res.writeHead(206).end("[]"); return; }
      if (req.headers["x-case"] === "bad-utf8") { res.writeHead(200).end(Buffer.from([0x5b, 0xff, 0x5d])); return; }
      if (req.headers["x-case"] === "disconnect") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.flushHeaders();
        res.write("[");
        setTimeout(() => res.destroy(), 100);
        return;
      }
      res.writeHead(200, { "Content-Type": "application/json" }).end("[]");
      return;
    }
    if (path === "/api/v1/auth/logout") { res.writeHead(204).end(); return; }
    if (path === "/api/v1/rooms/fixture" && req.method === "DELETE") { res.writeHead(204).end(); return; }
    if (path === "/api/v1/auth/profile" || path.startsWith("/api/v1/rooms/fixture/")) {
      res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify({ fixture: true }));
      return;
    }
    if (path === "/api/v1/auth/me") {
      res.writeHead(req.headers["x-case"] === "forbidden" ? 403 : 401);
      res.flushHeaders();
      active.push(res);
      res.on("close", () => { const index = active.indexOf(res); if (index >= 0) active.splice(index, 1); });
      return;
    }
    res.writeHead(404).end("{}");
  });
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  return {
    base,
    get activeErrorBodies() { return active.length; },
    async stop() { for (const response of active) response.destroy(); server.closeAllConnections(); await new Promise<void>(resolve => server.close(() => resolve())); },
  };
}

async function callApi(page: import("@playwright/test").Page, base: string, operation: "rooms" | "me" | "logout", mode?: string) {
  return page.evaluate(async ({ base, operation, mode }) => {
    const { lanvoxApi } = await import("/src/lib/lanvoxApi.ts");
    const headers = mode ? { "x-case": mode } : undefined;
    const originalFetch = window.fetch;
    if (headers) window.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      const next = new Headers(init?.headers);
      for (const [key, value] of Object.entries(headers)) next.set(key, value);
      return originalFetch(input, { ...init, headers: next });
    }) as typeof window.fetch;
    try {
      if (operation === "rooms") return await lanvoxApi.listDockerRooms(base, "fixture-token");
      if (operation === "me") return await lanvoxApi.fetchDockerMe(base, "fixture-token");
      return await lanvoxApi.logoutDockerServer(base, "fixture-token");
    } catch (error) {
      const value = error as { name?: string; code?: string; status?: number; isNetworkError?: boolean };
      return { error: { name: value.name, code: value.code, status: value.status, isNetworkError: value.isNetworkError } };
    } finally { window.fetch = originalFetch; }
  }, { base, operation, mode });
}

test("real HTTP responses enforce inclusive byte caps, strict UTF-8 and exact success statuses", async ({ page }) => {
  const backend = await fixture();
  try {
    await page.goto("http://127.0.0.1:1420/");
    await expect.poll(async () => await page.evaluate(() => document.readyState)).toBe("complete");
    expect(await callApi(page, backend.base, "rooms")).toEqual([]);
    expect(await callApi(page, backend.base, "rooms", "partial")).toMatchObject({
      error: { name: "DockerApiError", code: "response_invalid_status", status: 206, isNetworkError: false },
    });
    expect(await callApi(page, backend.base, "rooms", "bad-utf8")).toMatchObject({
      error: { name: "DockerApiError", code: "response_invalid_utf8", status: 200, isNetworkError: false },
    });
    expect(await callApi(page, backend.base, "rooms", "large")).toMatchObject({
      error: { name: "DockerApiError", code: "response_too_large", status: 200, isNetworkError: false },
    });
    expect(await callApi(page, backend.base, "rooms", "disconnect")).toMatchObject({
      error: { name: "DockerApiError", code: "response_read_failed", status: 200, isNetworkError: false },
    });
  } finally { await backend.stop(); }
});

test("401 and 403 return before reading a body that never ends; void endpoint retains 204", async ({ page }) => {
  const backend = await fixture();
  try {
    await page.goto("http://127.0.0.1:1420/");
    await expect.poll(async () => await page.evaluate(() => document.readyState)).toBe("complete");
    await expect(callApi(page, backend.base, "me")).resolves.toMatchObject({
      error: { code: "http_401", status: 401, isNetworkError: false },
    });
    await expect(callApi(page, backend.base, "me", "forbidden")).resolves.toMatchObject({
      error: { code: "http_403", status: 403, isNetworkError: false },
    });
    await expect.poll(() => backend.activeErrorBodies).toBe(0);
    expect(await callApi(page, backend.base, "logout")).toBeUndefined();
  } finally { await backend.stop(); }
});

test("fetch ignoring signal still meets total deadline and cancels a late response", async ({ page }) => {
  await page.goto("http://127.0.0.1:1420/");
  const result = await page.evaluate(async () => {
    const { lanvoxApi } = await import("/src/lib/lanvoxApi.ts");
    const original = window.fetch;
    let complete!: (value: Response) => void;
    let canceled = 0;
    window.fetch = () => new Promise<Response>(resolve => { complete = resolve; });
    const controller = new AbortController();
    const started = performance.now();
    try {
      let code = "";
      try { await lanvoxApi.listDockerRooms("http://fixture.invalid", "fixture", controller.signal); }
      catch (error) { code = (error as { code: string }).code; }
      const elapsed = performance.now() - started;
      controller.abort();
      complete(new Response(new ReadableStream({ cancel() { canceled++; } }), { status: 401 }));
      await new Promise(resolve => setTimeout(resolve, 0));
      return { code, elapsed, canceled };
    } finally { window.fetch = original; }
  });
  expect(result.code).toBe("timeout");
  expect(result.elapsed).toBeGreaterThanOrEqual(4400);
  expect(result.elapsed).toBeLessThan(6500);
  expect(result.canceled).toBe(1);
});

test("caller cancellation wins and late fetch rejection is handled", async ({ page }) => {
  await page.goto("http://127.0.0.1:1420/");
  const result = await page.evaluate(async () => {
    const { lanvoxApi } = await import("/src/lib/lanvoxApi.ts");
    const original = window.fetch;
    let rejectFetch!: (reason: Error) => void;
    const unhandled: unknown[] = [];
    const listener = (event: PromiseRejectionEvent) => { unhandled.push(event.reason); };
    window.addEventListener("unhandledrejection", listener);
    window.fetch = () => new Promise<Response>((_, reject) => { rejectFetch = reject; });
    const controller = new AbortController();
    try {
      const pending = lanvoxApi.listDockerRooms("http://fixture.invalid", "fixture", controller.signal)
        .catch(error => ({ code: error.code }));
      controller.abort();
      const value = await pending;
      rejectFetch(new Error("late fixture failure"));
      await new Promise(resolve => setTimeout(resolve, 20));
      return { value, unhandled: unhandled.length };
    } finally { window.fetch = original; window.removeEventListener("unhandledrejection", listener); }
  });
  expect(result).toEqual({ value: { code: "canceled" }, unhandled: 0 });
});

test("JSON roots, exact byte limits, status and server errors keep distinct contracts", async ({ page }) => {
  await page.goto("http://127.0.0.1:1420/");
  const results = await page.evaluate(async () => {
    const { lanvoxApi } = await import("/src/lib/lanvoxApi.ts");
    const original = window.fetch;
    const values: { code: string; status: number; length?: number; message?: string; network?: boolean }[] = [];
    const run = async (body: BodyInit | null, status = 200, kind: "rooms" | "me" | "logout" = "rooms") => {
      window.fetch = async () => new Response(body, { status });
      try {
        if (kind === "rooms") await lanvoxApi.listDockerRooms("http://fixture.invalid", "fixture");
        else if (kind === "me") await lanvoxApi.fetchDockerMe("http://fixture.invalid", "fixture");
        else await lanvoxApi.logoutDockerServer("http://fixture.invalid", "fixture");
        values.push({ code: "ok", status });
      } catch (error) {
        const e = error as { code: string; status: number; message: string; isNetworkError: boolean };
        values.push({ code: e.code, status: e.status, length: Array.from(e.message).length, message: e.message, network: e.isNetworkError });
      }
    };
    try {
      for (const body of ["", " ", "null", "{}", "1", "[] []"]) await run(body);
      await run("[]", 200, "me");
      await run(null, 204, "me");
      await run("[]" + " ".repeat(2 * 1024 * 1024 - 2));
      await run("[]" + " ".repeat(2 * 1024 * 1024 - 1));
      for (const code of ["response_too_large", "timeout", "canceled", "network_error", "http_401", "name_conflict"]) {
        await run(JSON.stringify({ code, message: "🎮".repeat(513) }), 409);
      }
      await run("{}" + " ".repeat(64 * 1024 - 1), 500);
      await run(Uint8Array.of(0xff), 500);
      await run("not JSON", 500);
      await run("", 200, "logout");
      return values;
    } finally { window.fetch = original; }
  });
  for (const result of results.slice(0, 7)) expect(result).toMatchObject({ code: "response_invalid_json", status: 200, network: false });
  expect(results[7]).toMatchObject({ code: "response_invalid_status", status: 204 });
  expect(results[8]).toEqual({ code: "ok", status: 200 });
  expect(results[9]).toMatchObject({ code: "response_too_large", status: 200 });
  for (const result of results.slice(10, 15)) expect(result).toMatchObject({ code: "http_409", status: 409, length: 512, network: false, message: "🎮".repeat(512) });
  expect(results[15]).toMatchObject({ code: "name_conflict", status: 409, length: 512 });
  expect(results[16]).toMatchObject({ code: "response_too_large", status: 500 });
  expect(results[17]).toMatchObject({ code: "response_invalid_utf8", status: 500 });
  expect(results[18]).toMatchObject({ code: "response_invalid_json", status: 500 });
  expect(results[19]).toEqual({ code: "ok", status: 200 });
});

test("all remaining synchronous endpoint kinds retain their HTTP contract", async ({ page }) => {
  const backend = await fixture();
  try {
    await page.goto("http://127.0.0.1:1420/");
    const result = await page.evaluate(async base => {
      const { lanvoxApi: api } = await import("/src/lib/lanvoxApi.ts");
      const token = "fixture-token";
      const values = [];
      values.push(await api.updateDockerProfile(base, token, "Fixture"));
      values.push(await api.setDockerRoomPresence(base, token, "fixture", true));
      values.push(await api.inviteDockerRoomMember(base, token, "fixture", "member"));
      values.push(await api.removeDockerRoomMember(base, token, "fixture", "member"));
      values.push(await api.fetchDockerRoomAnnouncements(base, token, "fixture"));
      values.push(await api.publishDockerRoomAnnouncement(base, token, "fixture", "peer", {}));
      values.push(await api.fetchDockerRoomIpv6Helpers(base, token, "fixture"));
      values.push(await api.publishDockerRoomIpv6Helper(base, token, "fixture", "peer", []));
      values.push(await api.withdrawDockerRoomIpv6Helper(base, token, "fixture"));
      await api.deleteDockerRoom(base, token, "fixture");
      return values;
    }, backend.base);
    expect(result).toHaveLength(9);
    for (const value of result) expect(value).toMatchObject({ fixture: true });
  } finally { await backend.stop(); }
});
