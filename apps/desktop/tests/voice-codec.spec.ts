import { expect, test, type Page } from "@playwright/test";
import {
  emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot,
  emptyVideoTelemetry, normalizeVoiceCodecStatuses, type RoomSnapshot,
} from "../src/lib/lanvoxApi";

interface CodecBackend {
  snapshot: RoomSnapshot;
  codecs: unknown;
  unsupported: boolean;
  queries: number;
  audioQueries: number;
  holdNext: boolean;
  held: (() => void)[];
  publish: () => void;
}

// Mock only native I/O. Production API validation, polling, room intent fencing
// and participant rendering run in the application. This does not test Opus.
async function installCodecBackend(page: Page, codecs: unknown, unsupported = false) {
  await page.addInitScript((fixture) => {
    const callbacks = new Map<number, (event: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    let next = 1;
    const harness = window as unknown as {
      __TAURI_INTERNALS__: unknown; __TAURI_EVENT_PLUGIN_INTERNALS__: unknown;
      __codecBackend: CodecBackend;
    };
    const backend: CodecBackend = {
      snapshot: fixture.snapshot, codecs: fixture.codecs, unsupported: fixture.unsupported,
      queries: 0, audioQueries: 0, holdNext: false, held: [],
      publish: () => {
        for (const [id, listener] of listeners) {
          if (listener.event === "lanvox://room-snapshot") callbacks.get(listener.handler)?.({
            event: listener.event, id, payload: structuredClone(backend.snapshot),
          });
        }
      },
    };
    harness.__codecBackend = backend;
    harness.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: (_event: string, id: number) => listeners.delete(id),
    };
    harness.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: (callback: (value: unknown) => void) => {
        const id = next++; callbacks.set(id, callback); return id;
      },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        if (command === "plugin:event|listen") {
          const id = next++; listeners.set(id, { event: args.event as string, handler: args.handler as number }); return id;
        }
        if (command === "plugin:event|unlisten") return;
        if (command === "get_room_snapshot" || command === "update_audio_state") return structuredClone(backend.snapshot);
        if (command === "get_voice_codec_status") {
          ++backend.queries;
          if (backend.unsupported) throw new Error("unknown command get_voice_codec_status");
          const captured = structuredClone(backend.codecs);
          if (backend.holdNext) {
            backend.holdNext = false;
            return new Promise((resolve) => backend.held.push(() => resolve(captured)));
          }
          return captured;
        }
        if (command === "leave_room") {
          backend.snapshot = fixture.disconnected;
          return structuredClone(backend.snapshot);
        }
        if (command === "create_room" || command === "join_room") {
          backend.snapshot = structuredClone(fixture.snapshot);
          return structuredClone(backend.snapshot);
        }
        if (command === "get_audio_telemetry") { ++backend.audioQueries; return fixture.audio; }
        if (command === "get_video_telemetry" || command === "stop_screen_share") return fixture.video;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "configure_ptt" || command === "get_ptt_status") {
          const config = (args.config ?? { enabled: false, scope: "local", key: "Ctrl+Shift+F8" }) as { enabled: boolean; scope: string; key: string };
          return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key, active_key: null,
            registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
        }
        if (command === "get_platform_info") return { os: "windows", arch: "x86_64", is_mobile: false, supports_tun_mode: false };
        if (command === "probe_video_capabilities") return { os: "windows", capture_backends: [], encoder_backends: [], supported_codecs: [], max_fps: 0, supports_wgc: false, supports_process_loopback: false };
        if (command === "load_docker_credential") return { supported: false, credential: null };
        if (command === "list_capture_sources" || command === "list_audio_devices" || command === "list_remote_video_peers") return [];
        return null;
      },
    };
  }, {
    codecs, unsupported,
    snapshot: {
      ...emptySnapshot(), connected: true, local_peer_id: "local-codec", room_name: "混合编码房",
      ticket_uri: "lanvox://v1/same-codec-room",
      peers: ["new-peer", "old-peer", "pending-peer"].map((peer_id) => ({
        peer_id, display_name: peer_id, virtual_addr: "10.0.0.2:19443", rtt_ms: 12, is_direct_p2p: true,
      })),
    },
    disconnected: emptySnapshot(), audio: { ...emptyAudioTelemetry(), running: true },
    video: emptyVideoTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus(),
  });
}

const mixed = [
  { peer_id: "new-peer", codec: "opus", negotiation: "opus_v1" },
  { peer_id: "old-peer", codec: "ima_adpcm", negotiation: "legacy" },
  { peer_id: "pending-peer", codec: "ima_adpcm", negotiation: "pending" },
];
const memberCodec = (page: Page, name: string) => page.getByRole("group", { name: `成员 ${name}`, exact: true })
  .getByLabel("发送给此成员的语音编码", { exact: true });
const queryCount = (page: Page) => page.evaluate(() => (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.queries);

test("mixed authenticated connections show each outbound codec and pending remains ADPCM", async ({ page }) => {
  await installCodecBackend(page, mixed);
  await page.goto("/");
  await expect(memberCodec(page, "new-peer")).toHaveText("发送 Opus");
  await expect(memberCodec(page, "old-peer")).toHaveText("发送 ADPCM · 兼容模式");
  await expect(memberCodec(page, "pending-peer")).toHaveText("发送 ADPCM · 等待协商");
  await page.evaluate(() => {
    const b = (window as unknown as { __codecBackend: CodecBackend }).__codecBackend;
    b.codecs = [{ peer_id: "pending-peer", codec: "opus", negotiation: "opus_v1" }];
  });
  await expect(memberCodec(page, "pending-peer")).toHaveText("发送 Opus");
  // Absence from authenticated connections must remove the previous claim.
  await expect(memberCodec(page, "new-peer")).toHaveText("语音编码未知");
});

test("old backend and malformed codec DTOs stay unknown without crashing or inventing Opus", async ({ page }) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await installCodecBackend(page, mixed, true);
  await page.goto("/");
  await expect.poll(() => queryCount(page)).toBeGreaterThan(0);
  await expect(memberCodec(page, "new-peer")).toHaveText("语音编码未知");
  await page.evaluate(() => {
    const b = (window as unknown as { __codecBackend: CodecBackend }).__codecBackend;
    b.unsupported = false;
    b.codecs = [
      { peer_id: "new-peer", codec: "opus", negotiation: "pending" },
      { peer_id: "old-peer", codec: { invalid: true }, negotiation: "legacy" },
      { peer_id: "pending-peer", codec: "ima_adpcm", negotiation: "opus_v1" },
    ];
  });
  const before = await queryCount(page);
  await expect.poll(() => queryCount(page)).toBeGreaterThan(before);
  for (const name of ["new-peer", "old-peer", "pending-peer"]) await expect(memberCodec(page, name)).toHaveText("语音编码未知");
  expect(errors).toEqual([]);
  expect(normalizeVoiceCodecStatuses({ peers: mixed })).toEqual([]);
  expect(normalizeVoiceCodecStatuses([...mixed, mixed[0]])).toEqual(mixed.slice(1));
  expect(normalizeVoiceCodecStatuses(Array.from({ length: 65 }, () => mixed[0]))).toEqual([]);
});

test("a held query is singleflight and cannot overwrite the next same-ticket room", async ({ page }) => {
  await installCodecBackend(page, mixed);
  await page.goto("/");
  await expect(memberCodec(page, "new-peer")).toHaveText("发送 Opus");
  await page.evaluate(() => { (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.holdNext = true; });
  await expect.poll(() => page.evaluate(() => (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.held.length)).toBe(1);
  const heldQueries = await queryCount(page);
  const audioBefore = await page.evaluate(() => (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.audioQueries);
  // Observe two actual telemetry ticks while the codec promise stays pending.
  await expect.poll(() => page.evaluate(() => (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.audioQueries)).toBeGreaterThanOrEqual(audioBefore + 2);
  expect(await queryCount(page)).toBe(heldQueries);
  await page.getByRole("button", { name: "退出", exact: true }).click();
  await page.evaluate(() => {
    (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.codecs = [
      { peer_id: "new-peer", codec: "ima_adpcm", negotiation: "legacy" },
    ];
  });
  await page.getByRole("button", { name: "创建房间", exact: true }).click();
  await expect(memberCodec(page, "new-peer")).toHaveText("发送 ADPCM · 兼容模式");
  await page.evaluate(() => { (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.held.shift()!(); });
  await expect(memberCodec(page, "new-peer")).toHaveText("发送 ADPCM · 兼容模式");
});

test("disconnect clears claims and a late codec response cannot restore them", async ({ page }) => {
  await installCodecBackend(page, mixed);
  await page.goto("/");
  await expect(memberCodec(page, "new-peer")).toHaveText("发送 Opus");
  await page.evaluate(() => { (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.holdNext = true; });
  await expect.poll(() => page.evaluate(() => (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.held.length)).toBe(1);
  await page.getByRole("button", { name: "退出", exact: true }).click();
  await page.evaluate(() => { (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.held.shift()!(); });
  await expect(page.getByLabel("发送给此成员的语音编码", { exact: true })).toHaveCount(0);
  const afterLeave = await queryCount(page);
  const audioBefore = await page.evaluate(() => (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.audioQueries);
  await expect.poll(() => page.evaluate(() => (window as unknown as { __codecBackend: CodecBackend }).__codecBackend.audioQueries)).toBeGreaterThanOrEqual(audioBefore + 2);
  expect(await queryCount(page)).toBe(afterLeave);
});
