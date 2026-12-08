import { expect, test } from "@playwright/test";
import {
  decodeDockerHttpUtf8,
  DockerHttpBodyError,
  readDockerHttpBody,
} from "../src/lib/dockerHttpBody";

const headers = (contentLength?: string) => ({
  get(name: string) {
    return name.toLowerCase() === "content-length" ? contentLength ?? null : null;
  },
});

function response(
  chunks: Uint8Array[],
  contentLength?: string,
  onCancel?: () => void,
) {
  let index = 0;
  const body = new ReadableStream<Uint8Array>({
    pull(controller) {
      if (index < chunks.length) controller.enqueue(chunks[index++]);
      else controller.close();
    },
    cancel() { onCancel?.(); },
  });
  return { body, headers: headers(contentLength) };
}

test("bounded reader accepts limit exactly and rejects limit plus one before retaining it", async () => {
  await expect(readDockerHttpBody(response([new Uint8Array([1, 2])]), { limit: 3 }))
    .resolves.toEqual(new Uint8Array([1, 2]));
  await expect(readDockerHttpBody(response([new Uint8Array([1, 2]), new Uint8Array([3])]), {
    limit: 3,
  })).resolves.toEqual(new Uint8Array([1, 2, 3]));

  let pulls = 0;
  let canceled = 0;
  const body = new ReadableStream<Uint8Array>({
    pull(controller) {
      pulls++;
      controller.enqueue(new Uint8Array([1, 2, 3]));
      controller.enqueue(new Uint8Array([4]));
    },
    cancel() { canceled++; },
  });
  await expect(readDockerHttpBody({ body, headers: headers() }, { limit: 3 }))
    .rejects.toMatchObject({ kind: "response_too_large" });
  expect(canceled).toBe(1);
  // WHATWG streams may prefetch a queued chunk before reader.cancel is
  // observed; the guarantee is that the reader rejects before retaining or
  // parsing that chunk, not that the transport performs zero speculative pull.
  expect(pulls).toBeLessThanOrEqual(2);
});

test("content length is only an early rejection; missing, invalid and undersized metadata remain byte checked", async () => {
  await expect(readDockerHttpBody(response([new Uint8Array([1])], "999999"), { limit: 3 }))
    .rejects.toMatchObject({ kind: "response_too_large" });
  await expect(readDockerHttpBody(response([new Uint8Array([1, 2, 3, 4])], "2"), { limit: 3 }))
    .rejects.toMatchObject({ kind: "response_too_large" });
  await expect(readDockerHttpBody(response([new Uint8Array([1, 2, 3, 4])], "bogus"), { limit: 3 }))
    .rejects.toMatchObject({ kind: "response_too_large" });
  await expect(readDockerHttpBody({
    ...response([new Uint8Array([1, 2])]),
    headers: { get() { throw new Error("untrusted header accessor"); } },
  }, { limit: 2 })).resolves.toEqual(new Uint8Array([1, 2]));
  await expect(readDockerHttpBody(response([new Uint8Array([1, 2])], " 3"), { limit: 2 }))
    .resolves.toEqual(new Uint8Array([1, 2]));
  await expect(readDockerHttpBody(response([new Uint8Array([1])], "+999"), { limit: 2 }))
    .resolves.toEqual(new Uint8Array([1]));
  for (const invalidLength of ["999\n", "999\r\n", "999\r", "999\u2028"]) {
    await expect(readDockerHttpBody(response([new Uint8Array([1])], invalidLength), { limit: 2 }))
      .resolves.toEqual(new Uint8Array([1]));
  }
});

test("empty chunks and a null body are bounded empty responses", async () => {
  await expect(readDockerHttpBody(response([new Uint8Array(), new Uint8Array([7])]), { limit: 1 }))
    .resolves.toEqual(new Uint8Array([7]));
  await expect(readDockerHttpBody({ body: null, headers: headers() }, { limit: 0 }))
    .resolves.toEqual(new Uint8Array());
});

test("copies visible bytes into compact storage instead of retaining a large source backing buffer", async () => {
  const backing = new ArrayBuffer(1024 * 1024);
  const view = new Uint8Array(backing, 100, 2);
  view.set([8, 9]);
  const result = await readDockerHttpBody(response([view]), { limit: 2 });
  expect(result).toEqual(new Uint8Array([8, 9]));
  expect(result.buffer.byteLength).toBeLessThanOrEqual(2);
});

test("fatal UTF-8 accepts split multilingual bytes and BOM but rejects malformed and truncated sequences", () => {
  const source = new TextEncoder().encode("\ufeff房间🎮");
  expect(decodeDockerHttpUtf8(source)).toBe("房间🎮");
  expect(() => decodeDockerHttpUtf8(Uint8Array.of(0xe4, 0xb8))).toThrow(DockerHttpBodyError);
  expect(() => decodeDockerHttpUtf8(Uint8Array.of(0xc3, 0x28))).toThrow(DockerHttpBodyError);
});

test("bounded reads preserve multibyte UTF-8 split at every byte boundary", async () => {
  const source = new TextEncoder().encode("房间🎮");
  const chunks = [...source].map(byte => Uint8Array.of(byte));
  const result = await readDockerHttpBody(response(chunks), { limit: source.byteLength });
  expect(decodeDockerHttpUtf8(result)).toBe("房间🎮");
});

function pendingReader() {
  let cancelCalls = 0;
  let released = 0;
  const body = {
    getReader() {
      return {
        read: () => new Promise<ReadableStreamReadResult<Uint8Array>>(() => undefined),
        cancel: () => {
          cancelCalls++;
          return new Promise<void>(() => undefined);
        },
        releaseLock: () => { released++; },
      };
    },
  } as unknown as ReadableStream<Uint8Array>;
  return { body, cancelCalls: () => cancelCalls, released: () => released };
}

test("caller abort cancels a pending reader and rejects without waiting for its read", async () => {
  const controller = new AbortController();
  const fixture = pendingReader();
  const pending = readDockerHttpBody({ body: fixture.body, headers: headers() }, {
    limit: 10,
    signal: controller.signal,
  });
  controller.abort();
  await expect(pending).rejects.toMatchObject({ kind: "canceled" });
  expect(fixture.cancelCalls()).toBe(1);
  expect(fixture.released()).toBe(1);
});

test("a reader that throws synchronously is canceled and reported as a read failure", async () => {
  let canceled = 0;
  let released = 0;
  const body = {
    getReader() {
      return {
        read() { throw new Error("reader failed synchronously"); },
        cancel() { canceled++; return Promise.resolve(); },
        releaseLock() { released++; },
      };
    },
  } as unknown as ReadableStream<Uint8Array>;
  await expect(readDockerHttpBody({ body, headers: headers() }, { limit: 1 }))
    .rejects.toMatchObject({ kind: "response_read_failed" });
  expect(canceled).toBe(1);
  expect(released).toBe(1);
});

test("abort observed during listener registration wins before a pending read can return", async () => {
  let canceled = 0;
  const signal = {
    aborted: false,
    addEventListener(_name: string, callback: () => void) {
      this.aborted = true;
      callback();
    },
    removeEventListener() {},
  } as unknown as AbortSignal;
  const body = {
    getReader() {
      return {
        read: () => Promise.resolve({ done: true, value: undefined }),
        cancel() { canceled++; return Promise.resolve(); },
        releaseLock() {},
      };
    },
  } as unknown as ReadableStream<Uint8Array>;
  await expect(readDockerHttpBody({ body, headers: headers() }, { limit: 1, signal }))
    .rejects.toMatchObject({ kind: "canceled" });
  expect(canceled).toBe(1);
});

test("one absolute timeout cancels a stream even when cancel itself never settles", async () => {
  let aborted = 0;
  const fixture = pendingReader();
  await expect(readDockerHttpBody({ body: fixture.body, headers: headers() }, {
    limit: 10,
    timeoutMs: 10,
    abortRequest: () => { aborted++; },
  })).rejects.toMatchObject({ kind: "timeout" });
  expect(aborted).toBe(1);
  expect(fixture.cancelCalls()).toBe(1);
  expect(fixture.released()).toBe(1);
});

test("deadline progresses through endless empty chunks and the first observed abort or timeout wins", async () => {
  let canceled = 0;
  const emptyStream = new ReadableStream<Uint8Array>({
    pull(controller) { controller.enqueue(new Uint8Array()); },
    cancel() { canceled++; },
  });
  await expect(readDockerHttpBody({ body: emptyStream, headers: headers() }, {
    limit: 2,
    timeoutMs: 15,
  })).rejects.toMatchObject({ kind: "timeout" });
  expect(canceled).toBe(1);

  const controller = new AbortController();
  const fixture = pendingReader();
  const pending = readDockerHttpBody({ body: fixture.body, headers: headers() }, {
    limit: 2,
    timeoutMs: 0,
    signal: controller.signal,
  });
  controller.abort();
  await expect(pending).rejects.toMatchObject({ kind: "timeout" });
  expect(fixture.cancelCalls()).toBe(1);
});

test("bounded yields let a timer cancel a nonempty microtask stream", async () => {
  let canceled = 0;
  let reads = 0;
  const controller = new AbortController();
  const body = {
    getReader() {
      return {
        async read() {
          reads++;
          if (reads === 1) setTimeout(() => controller.abort(), 0);
          await Promise.resolve();
          return { done: false, value: new Uint8Array([42]) };
        },
        cancel() { canceled++; return new Promise<void>(() => undefined); },
        releaseLock() {},
      };
    },
  } as unknown as ReadableStream<Uint8Array>;
  await expect(readDockerHttpBody({ body, headers: headers() }, {
    limit: 2 * 1024 * 1024,
    timeoutMs: 5000,
    signal: controller.signal,
  })).rejects.toMatchObject({ kind: "canceled" });
  expect(reads).toBeGreaterThan(0);
  expect(canceled).toBe(1);
});

test("late read rejection after timeout is observed and cannot become unhandled", async () => {
  let rejectRead!: (error: Error) => void;
  let cancelCalls = 0;
  const body = {
    getReader() {
      return {
        read: () => new Promise<ReadableStreamReadResult<Uint8Array>>((_, reject) => { rejectRead = reject; }),
        cancel() { cancelCalls++; return new Promise<void>(() => undefined); },
        releaseLock() {},
      };
    },
  } as unknown as ReadableStream<Uint8Array>;
  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => unhandled.push(reason);
  process.on("unhandledRejection", onUnhandled);
  try {
    await expect(readDockerHttpBody({ body, headers: headers() }, {
      limit: 2,
      timeoutMs: 5,
    })).rejects.toMatchObject({ kind: "timeout" });
    await new Promise(resolve => setTimeout(resolve, 0));
    rejectRead(new Error("late read failure"));
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(cancelCalls).toBe(1);
    expect(unhandled).toEqual([]);
  } finally {
    process.off("unhandledRejection", onUnhandled);
  }
});

test("a pre-aborted request performs no body read and a response stream without getReader fails closed", async () => {
  const controller = new AbortController();
  controller.abort();
  await expect(readDockerHttpBody(response([new Uint8Array([1])]), {
    limit: 1,
    signal: controller.signal,
  })).rejects.toMatchObject({ kind: "canceled" });

  await expect(readDockerHttpBody({
    body: { cancel() { return Promise.resolve(); } } as unknown as ReadableStream<Uint8Array>,
    headers: headers(),
  }, { limit: 1 })).rejects.toMatchObject({ kind: "response_stream_unavailable" });
});
