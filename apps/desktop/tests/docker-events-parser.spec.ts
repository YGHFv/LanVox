import { expect, test } from "@playwright/test";
import { DockerEventParser, type DockerStreamEvent } from "../src/lib/dockerEvents";

const bytes = (text: string) => new TextEncoder().encode(text);

test("SSE events survive every UTF-8 and CRLF byte split with a stream-only BOM", () => {
  const source = bytes('\ufeff: keepalive\r\nevent: connected\r\ndata: {"type":"connected","revision":1}\r\n\r\n'
    + 'event: announcements_updated\r\ndata: {"type":"announcements_updated",\r\ndata: "revision":2,"roomId":"队友🎮"}\r\n\r\n'
    + 'event: ipv6_assist_updated\rdata: {"type":"ipv6_assist_updated","revision":3,"roomId":"房间"}\r\r');
  const expected: DockerStreamEvent[] = [{ type: "connected" },
    { type: "announcements_updated", roomId: "队友🎮" }, { type: "ipv6_assist_updated", roomId: "房间" }];
  for (let split = 0; split <= source.length; split++) {
    const received: DockerStreamEvent[] = [];
    const parser = new DockerEventParser(event => received.push(event));
    parser.push(source.subarray(0, split));
    parser.push(source.subarray(split));
    expect(received, `split=${split}`).toEqual(expected);
  }
  const received: DockerStreamEvent[] = [];
  const parser = new DockerEventParser(event => received.push(event));
  for (const byte of source) parser.push(Uint8Array.of(byte));
  expect(received).toEqual(expected);
});

test("only validated event shapes invalidate; EOF cannot publish an incomplete event", () => {
  const received: DockerStreamEvent[] = [];
  const parser = new DockerEventParser(event => received.push(event));
  parser.push(bytes(': comment\n\nretry: 0\nid: ignored\n\nevent: unknown\ndata: {}\n\n'
    + 'event: connected\ndata: {"type":"rooms_updated","revision":1}\n\n'
    + 'event: connected\ndata: {"type":"connected","revision":"1"}\n\n'
    + 'event: connected\ndata: ["connected"]\n\n'
    + 'event: announcements_updated\ndata: {"type":"announcements_updated","revision":2,"roomId":{}}\n\n'
    + 'event: announcements_updated\ndata: {"type":"announcements_updated","revision":2,"roomId":""}\n\n'
    + 'event: rooms_updated\ndata\n\n'
    + 'event: rooms_updated\ndata: {"type":"rooms_updated","revision":18446744073709551615}\n\n'
    + 'event: connected\ndata: {"type":"connected","revision":3}'));
  expect(received).toEqual([{ type: "rooms_updated" }]);
  // Discarding an old parser is the reconnect boundary; half of its event
  // cannot combine with bytes from a new HTTP response.
  const next = new DockerEventParser(event => received.push(event));
  next.push(bytes('\n\nevent: connected\ndata: {"type":"connected","revision":4}\n\n'));
  expect(received).toEqual([{ type: "rooms_updated" }, { type: "connected" }]);
});

test("line and unfinished event limits abort while many complete small frames remain bounded", () => {
  const parser = new DockerEventParser(() => {});
  parser.push(bytes(":" + "a".repeat(16383)));
  expect(() => parser.push(bytes("a"))).toThrow("sse_limit");
  const unfinished = new DockerEventParser(() => {});
  for (let index = 0; index < 7; index++) unfinished.push(bytes(":" + "a".repeat(8190) + "\n"));
  expect(() => unfinished.push(bytes(":" + "a".repeat(8190) + "\n"))).not.toThrow();
  expect(() => unfinished.push(bytes(": next\n"))).toThrow("sse_limit");
  let count = 0;
  const complete = new DockerEventParser(() => { count++; });
  complete.push(bytes('event: connected\ndata: {"type":"connected","revision":1}\n\n'.repeat(5000)));
  expect(count).toBe(5000);
});

test("room identifiers use UTF-8 byte bounds and malformed UTF-8 never reaches callbacks", () => {
  const received: DockerStreamEvent[] = [];
  const parser = new DockerEventParser(event => received.push(event));
  const event = (roomId: string) => bytes(`event: announcements_updated\ndata: ${JSON.stringify({ type: "announcements_updated", revision: 1, roomId })}\n\n`);
  parser.push(event("a".repeat(256)));
  parser.push(event("队".repeat(86)));
  expect(received).toEqual([{ type: "announcements_updated", roomId: "a".repeat(256) }]);
  expect(() => parser.push(Uint8Array.of(100, 97, 116, 97, 58, 32, 0xc3, 0x28, 10))).toThrow();
  expect(received).toHaveLength(1);
});
