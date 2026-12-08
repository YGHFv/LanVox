/** Bounded primitives for synchronous Docker HTTP responses. Status handling,
 * authorization policy, JSON parsing and store-generation fences live elsewhere.
 */
export type DockerHttpBodyErrorKind =
  | "response_too_large"
  | "response_invalid_utf8"
  | "response_stream_unavailable"
  | "response_read_failed"
  | "canceled"
  | "timeout";

export class DockerHttpBodyError extends Error {
  readonly kind: DockerHttpBodyErrorKind;

  constructor(kind: DockerHttpBodyErrorKind) {
    super(kind);
    this.name = "DockerHttpBodyError";
    this.kind = kind;
  }
}

export interface DockerHttpBodyResponse {
  readonly body: ReadableStream<Uint8Array> | null;
  readonly headers: Pick<Headers, "get">;
}

export interface ReadDockerHttpBodyOptions {
  /** Inclusive ceiling for Fetch-exposed (after decompression) bytes. */
  readonly limit: number;
  readonly signal?: AbortSignal;
  /** One total budget for the whole body, never reset per chunk. */
  readonly timeoutMs?: number;
  /** Usually aborts the request's shared fetch controller. */
  readonly abortRequest?: () => void;
}

function contentLengthExceeds(headers: Pick<Headers, "get">, limit: number): boolean {
  let value: string | null;
  try {
    value = headers.get("content-length");
  } catch {
    // Metadata access is advisory; the streaming byte counter is authoritative.
    return false;
  }
  if (value === null || value.length === 0 || /[^0-9]/.test(value)) return false;
  try {
    return BigInt(value) > BigInt(limit);
  } catch {
    // Malformed or unsupported length metadata cannot weaken the byte counter.
    return false;
  }
}

function monotonicNow(): number {
  return typeof performance !== "undefined" ? performance.now() : Date.now();
}

function yieldToEventLoop(): Promise<void> {
  return new Promise(resolve => setTimeout(resolve, 0));
}

function cancelUntrusted(promise: Promise<unknown> | undefined): void {
  if (promise) void promise.catch(() => undefined);
}

/**
 * Read an HTTP body without text()/arrayBuffer() fallbacks. It counts bytes
 * before decoding, rejects limit+1 without retaining that chunk, and races a
 * pending read against caller abort and one absolute timeout. Retained memory
 * is copied into a compact buffer bounded by `limit`; the stream/browser may
 * still allocate a larger incoming chunk before this reader can inspect it.
 */
export async function readDockerHttpBody(
  response: DockerHttpBodyResponse,
  options: ReadDockerHttpBodyOptions,
): Promise<Uint8Array> {
  const { limit, signal, abortRequest } = options;
  if (!Number.isSafeInteger(limit) || limit < 0) {
    throw new RangeError("limit must be a non-negative safe integer");
  }
  const timeoutMs = options.timeoutMs;
  if (timeoutMs !== undefined && (!Number.isFinite(timeoutMs) || timeoutMs < 0)) {
    throw new RangeError("timeoutMs must be a non-negative finite number");
  }

  const body = response.body;
  let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
  let interruptionKind: DockerHttpBodyErrorKind | null = null;
  let cancelStarted = false;
  const cancel = () => {
    if (cancelStarted) return;
    cancelStarted = true;
    try { abortRequest?.(); } catch { /* keep the original body error */ }
    try {
      cancelUntrusted(reader ? reader.cancel() : body?.cancel());
    } catch { /* cancel is best-effort cleanup */ }
  };
  const fail = (kind: DockerHttpBodyErrorKind): never => {
    // Latch the observed error before abortRequest can synchronously emit an
    // abort event, preserving size/read failures instead of relabeling them.
    interruptionKind ??= kind;
    cancel();
    throw new DockerHttpBodyError(interruptionKind);
  };

  if (signal?.aborted) return fail("canceled");
  if (body === null) return new Uint8Array();
  if (contentLengthExceeds(response.headers, limit)) return fail("response_too_large");
  if (typeof body.getReader !== "function" || typeof TextDecoder === "undefined") {
    return fail("response_stream_unavailable");
  }

  try {
    reader = body.getReader();
  } catch {
    return fail("response_stream_unavailable");
  }

  const deadline = timeoutMs === undefined ? undefined : monotonicNow() + timeoutMs;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let onAbort: (() => void) | undefined;
  let interrupt!: (error: DockerHttpBodyError) => void;
  const interruption = new Promise<never>((_, reject) => { interrupt = reject; });
  // A synchronous abort during listener registration may happen before the
  // first Promise.race observes this rejection; absorb that loser so it never
  // becomes an unhandled rejection while the explicit failure path wins.
  void interruption.catch(() => undefined);
  const interrupted = (kind: "canceled" | "timeout") => {
    if (interruptionKind !== null) return;
    interruptionKind = kind;
    cancel();
    interrupt(new DockerHttpBodyError(kind));
  };
  if (signal) {
    onAbort = () => interrupted("canceled");
    signal.addEventListener("abort", onAbort, { once: true });
  }
  if (timeoutMs !== undefined) timer = setTimeout(() => interrupted("timeout"), timeoutMs);
  // Native AbortSignal events are queued, but checking after registration also
  // closes the gap for signal-like hosts that transition during registration.
  if (signal?.aborted) interrupted("canceled");
  if (timeoutMs === 0) interrupted("timeout");

  // Copy each chunk into our own compact bounded buffer. Retaining the chunk
  // objects could pin arbitrarily larger backing ArrayBuffers supplied by a
  // stream, even when each visible view is small.
  let output = new Uint8Array(Math.min(limit, 16 * 1024));
  let total = 0;
  let readsSinceYield = 0;
  const checkInterruption = (): void => {
    if (interruptionKind !== null) throw new DockerHttpBodyError(interruptionKind);
    if (signal?.aborted) interrupted("canceled");
    else if (deadline !== undefined && monotonicNow() >= deadline) interrupted("timeout");
    if (interruptionKind !== null) throw new DockerHttpBodyError(interruptionKind);
  };
  const consume = async (): Promise<Uint8Array> => {
    for (;;) {
      checkInterruption();
      let result: ReadableStreamReadResult<Uint8Array> | undefined = await reader!.read();
      const done = result.done;
      let chunk: Uint8Array | undefined = result.value;
      result = undefined;
      checkInterruption();
      if (done) break;
      if (!(chunk instanceof Uint8Array) || chunk.byteLength > limit - total) {
        return fail("response_too_large");
      }
      if (chunk.byteLength !== 0) {
        const required = total + chunk.byteLength;
        if (required > output.byteLength) {
          const capacity = Math.min(limit, Math.max(required, output.byteLength * 2));
          const grown = new Uint8Array(capacity);
          grown.set(output.subarray(0, total));
          output = grown;
        }
        output.set(chunk, total);
        total += chunk.byteLength;
      }
      const crossedByteBudget = total % (64 * 1024) < chunk.byteLength;
      // Drop the external view before yielding or awaiting another read.
      chunk = undefined;
      readsSinceYield++;
      // A stream may synchronously produce endless empty/tiny chunks. Periodic
      // macrotask yields let timers and abort events run; elapsed-time checks
      // also enforce the deadline if the timer itself was delayed.
      if (readsSinceYield >= 64 || crossedByteBudget) {
        readsSinceYield = 0;
        await yieldToEventLoop();
        checkInterruption();
      }
    }
    checkInterruption();
    return output.subarray(0, total);
  };
  try {
    // One race per body avoids accumulating a reaction on a never-settling
    // interruption promise for every empty or single-byte chunk.
    return await Promise.race([consume(), interruption]);
  } catch (error) {
    if (error instanceof DockerHttpBodyError) throw error;
    return fail("response_read_failed");
  } finally {
    // A host may leave read() pending after cancel. Its eventual continuation
    // checks interruption before touching storage, so discard our bytes now.
    output = new Uint8Array();
    if (timer !== undefined) clearTimeout(timer);
    if (signal && onAbort) signal.removeEventListener("abort", onAbort);
    try { reader.releaseLock(); } catch { /* already released by a broken stream */ }
  }
}

/** Decode bounded bytes with fatal UTF-8 semantics; BOM is handled by the decoder. */
export function decodeDockerHttpUtf8(bytes: Uint8Array): string {
  if (typeof TextDecoder === "undefined") {
    throw new DockerHttpBodyError("response_stream_unavailable");
  }
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    throw new DockerHttpBodyError("response_invalid_utf8");
  }
}
