import { credentialServerUrl } from "./credentialCache";

export interface DockerEventsHandlers {
  onConnected: () => void;
  onRoomsUpdated: () => void;
  onAnnouncementsUpdated: (roomId: string) => void;
  onIpv6AssistUpdated: (roomId: string) => void;
  onUnauthorized: () => void;
  onState?: (state: DockerEventsState) => void;
}

export type DockerEventsState = "connecting" | "open" | "retrying" | "polling" | "unavailable";

export type DockerStreamEvent =
  | { type: "connected" }
  | { type: "rooms_updated" }
  | { type: "announcements_updated"; roomId: string }
  | { type: "ipv6_assist_updated"; roomId: string };

const MAX_LINE_BYTES = 16 * 1024;
const MAX_EVENT_BYTES = 64 * 1024;

/** Fixed line storage bounds even a chunk with no newline. Bytes are framed
 * before decoding so UTF-8 characters may span arbitrary network chunks. */
export class DockerEventParser {
  private line = new Uint8Array(MAX_LINE_BYTES);
  private length = 0;
  private eventBytes = 0;
  private skipLf = false;
  private firstLine = true;
  private eventName = "";
  private data: string[] = [];
  private decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

  constructor(private readonly dispatch: (event: DockerStreamEvent) => void) {}

  push(bytes: Uint8Array): void {
    for (const byte of bytes) {
      if (this.skipLf) {
        this.skipLf = false;
        if (byte === 10) {
          if (++this.eventBytes > MAX_EVENT_BYTES) throw new Error("sse_limit");
          continue;
        }
      }
      if (++this.eventBytes > MAX_EVENT_BYTES) throw new Error("sse_limit");
      if (byte === 10 || byte === 13) {
        this.finishLine();
        this.skipLf = byte === 13;
      } else {
        if (this.length === MAX_LINE_BYTES) throw new Error("sse_limit");
        this.line[this.length++] = byte;
      }
    }
  }

  private finishLine(): void {
    let line = this.decoder.decode(this.line.subarray(0, this.length));
    this.length = 0;
    if (this.firstLine) {
      this.firstLine = false;
      if (line.startsWith("\ufeff")) line = line.slice(1);
    }
    if (!line) {
      const name = this.eventName;
      const data = this.data;
      this.eventName = "";
      this.data = [];
      this.eventBytes = 0;
      if (data.length) this.finishEvent(name, data.join("\n"));
      return;
    }
    if (line.startsWith(":")) return;
    const colon = line.indexOf(":");
    const field = colon < 0 ? line : line.slice(0, colon);
    let value = colon < 0 ? "" : line.slice(colon + 1);
    if (value.startsWith(" ")) value = value.slice(1);
    if (field === "event") this.eventName = value;
    if (field === "data") this.data.push(value);
    // No replay/history contract: id and retry never affect credentials,
    // reconnection timing or cross-connection state.
  }

  private finishEvent(name: string, data: string): void {
    if (!["connected", "rooms_updated", "announcements_updated", "ipv6_assist_updated"].includes(name)) return;
    let parsed: unknown;
    try { parsed = JSON.parse(data); } catch { return; }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return;
    const value = parsed as Record<string, unknown>;
    if (value.type !== name || typeof value.revision !== "number" || !Number.isFinite(value.revision)
      || !Number.isInteger(value.revision) || value.revision < 0) return;
    if (name === "connected" || name === "rooms_updated") {
      this.dispatch({ type: name });
    } else if (typeof value.roomId === "string" && value.roomId.length > 0
      && new TextEncoder().encode(value.roomId).length <= 256) {
      this.dispatch({ type: name as "announcements_updated" | "ipv6_assist_updated", roomId: value.roomId });
    }
  }
  // EOF intentionally has no flush: a partial event is discarded with this
  // parser and can never be joined to a subsequent connection.
}

/** One owner, one fetch/read loop and bounded timers. Tokens remain only in
 * Authorization headers; no EventSource or query-credential fallback. */
export function subscribeDockerEventStream(
  cleanBase: string,
  token: string,
  handlers: DockerEventsHandlers,
): () => void {
  let closed = false;
  let attempt = 0;
  let controller: AbortController | null = null;
  let reader: ReadableStreamDefaultReader<Uint8Array> | null = null;
  let deadline: ReturnType<typeof setTimeout> | undefined;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  let finishWait: (() => void) | undefined;
  const safe = (callback: (() => void) | undefined) => {
    try { void Promise.resolve(callback?.()).catch(() => {}); }
    catch { /* Caller failures do not reconnect the network. */ }
  };
  const state = (value: DockerEventsState) => safe(() => handlers.onState?.(value));
  const wait = (milliseconds: number) => new Promise<void>(resolve => {
    finishWait = resolve;
    retryTimer = setTimeout(() => { retryTimer = undefined; finishWait = undefined; resolve(); }, milliseconds);
  });
  const stop = () => {
    if (closed) return;
    closed = true;
    ++attempt;
    clearTimeout(deadline);
    clearTimeout(retryTimer);
    finishWait?.();
    finishWait = undefined;
    controller?.abort();
    if (reader) void reader.cancel().catch(() => {});
  };
  const base = credentialServerUrl(cleanBase);
  if (!base || !/^[\x21-\x7e]{1,512}$/.test(token)) {
    state("unavailable");
    return stop;
  }
  const run = async () => {
    let failures = 0;
    let polling = typeof TextDecoder === "undefined";
    while (!closed) {
      const pollingAttempt = polling;
      const ownAttempt = ++attempt;
      const active = () => !closed && ownAttempt === attempt;
      const ownController = new AbortController();
      const live = () => active() && !ownController.signal.aborted;
      controller = ownController;
      state(pollingAttempt ? "polling" : "connecting");
      if (!active()) break;
      let firstFrame = false;
      let terminal = false;
      let pollSucceeded = false;
      let response: Response | undefined;
      let ownReader: ReadableStreamDefaultReader<Uint8Array> | null = null;
      const arm = (milliseconds: number) => {
        clearTimeout(deadline);
        deadline = setTimeout(() => { if (active()) ownController.abort(); }, milliseconds);
      };
      arm(10000);
      try {
        response = await fetch(`${base}/api/v1/${pollingAttempt ? "rooms" : "events"}`, {
          method: "GET", headers: { Authorization: `Bearer ${token}`, Accept: pollingAttempt ? "application/json" : "text/event-stream" },
          credentials: "omit", cache: "no-store", redirect: "error", referrerPolicy: "no-referrer",
          signal: ownController.signal,
        });
        if (!active()) { void response.body?.cancel().catch(() => {}); break; }
        if (!live()) throw new Error("sse_timeout");
        if (response.status === 401 || response.status === 403) {
          terminal = true;
          safe(handlers.onUnauthorized);
        } else if (response.status === 204 || (response.status >= 400 && response.status < 500 && response.status !== 429)) {
          terminal = true;
          state("unavailable");
        } else if (!response.ok) {
          throw new Error("sse_http");
        } else if (pollingAttempt) {
          if (response.headers.get("content-type")?.split(";")[0].trim().toLowerCase() !== "application/json") {
            throw new Error("sse_protocol");
          }
          // The streamless fallback still authenticates an actual bounded
          // request before asking the store to refetch its current resources.
          pollSucceeded = true;
          failures = 0;
          safe(handlers.onConnected);
        } else if (response.headers.get("content-type")?.split(";")[0].trim().toLowerCase() !== "text/event-stream") {
          throw new Error("sse_protocol");
        } else if (!response.body || typeof response.body.getReader !== "function") {
          polling = true;
          ownController.abort();
        } else {
          ownReader = response.body.getReader();
          reader = ownReader;
          const parser = new DockerEventParser(event => {
            if (!live()) return;
            if (!firstFrame) { firstFrame = true; arm(45000); }
            if (event.type === "connected") {
              failures = 0;
              state("open");
              if (live()) safe(handlers.onConnected);
            } else if (event.type === "rooms_updated") safe(handlers.onRoomsUpdated);
            else if (event.type === "announcements_updated") safe(() => handlers.onAnnouncementsUpdated(event.roomId));
            else safe(() => handlers.onIpv6AssistUpdated(event.roomId));
          });
          while (live()) {
            const chunk = await ownReader.read();
            if (!live() || chunk.done) break;
            if (chunk.value.length && firstFrame) arm(45000);
            // Bound synchronous parsing per turn even if an intermediary emits
            // a huge chunk containing many individually small valid events.
            for (let offset = 0; live() && offset < chunk.value.length; offset += 4096) {
              parser.push(chunk.value.subarray(offset, offset + 4096));
              if (live() && offset + 4096 < chunk.value.length) await wait(0);
            }
          }
        }
      } catch {
        // Never surface raw fetch errors, URLs, response bodies or tokens.
      } finally {
        clearTimeout(deadline);
        ownController.abort();
        if (ownReader) {
          void ownReader.cancel().catch(() => {});
          try { ownReader.releaseLock(); } catch { /* A canceled read can still settle. */ }
        } else if (response?.body) void response.body.cancel().catch(() => {});
        if (reader === ownReader) reader = null;
        if (controller === ownController) controller = null;
      }
      if (!active() || terminal) break;
      if (pollSucceeded) {
        await wait(15000);
      } else if (polling === pollingAttempt) {
        state("retrying");
        const backoff = Math.min(30000, 1000 * 2 ** Math.min(failures++, 5));
        if (active()) await wait(Math.min(30000, Math.round(backoff * (1 + Math.random() * 0.2))));
      }
    }
  };
  void run().catch(() => { if (!closed) state("unavailable"); });
  return stop;
}
