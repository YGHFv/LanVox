import { expect, test, type Page } from "@playwright/test";
import {
  emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot,
  emptyVideoTelemetry, type RoomSnapshot,
} from "../src/lib/lanvoxApi";

interface FecBackend {
  audio: unknown;
  audioQueries: number;
}

// Exercise the production IPC normalizer, store, and diagnostics view. This is
// a DTO/UI regression only; it does not simulate native Opus FEC decoding.
async function installBackend(page: Page, audio: unknown) {
  await page.addInitScript((fixture) => {
    const callbacks = new Map<number, (event: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    let next = 1;
    const snapshot: RoomSnapshot = fixture.snapshot;
    const backend: FecBackend = { audio: fixture.audio, audioQueries: 0 };
    const harness = window as unknown as {
      __TAURI_INTERNALS__: unknown;
      __TAURI_EVENT_PLUGIN_INTERNALS__: unknown;
      __fecBackend: FecBackend;
    };
    harness.__fecBackend = backend;
    harness.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: (_event: string, id: number) => listeners.delete(id),
    };
    harness.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: (callback: (event: unknown) => void) => {
        const id = next++;
        callbacks.set(id, callback);
        return id;
      },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        if (command === "plugin:event|listen") {
          const id = next++;
          listeners.set(id, { event: args.event as string, handler: args.handler as number });
          return id;
        }
        if (command === "plugin:event|unlisten") return;
        if (command === "get_room_snapshot" || command === "update_audio_state") return structuredClone(snapshot);
        if (command === "get_audio_telemetry") {
          backend.audioQueries += 1;
          return structuredClone(backend.audio);
        }
        if (command === "get_video_telemetry" || command === "stop_screen_share") return fixture.video;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "configure_ptt" || command === "get_ptt_status") {
          const config = (args.config ?? { enabled: false, scope: "local", key: "Ctrl+Shift+F8" }) as { enabled: boolean; scope: string; key: string };
          return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key, active_key: null,
            registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
        }
        if (command === "get_platform_info") return { os: "windows", arch: "x86_64", is_mobile: false, supports_tun_mode: false };
        if (command === "probe_video_capabilities") return { os: "windows", capture_backends: [], encoder_backends: [], supported_codecs: [], max_fps: 0 };
        if (command === "load_docker_credential") return { supported: false, credential: null };
        if (command.startsWith("list_")) return [];
        return null;
      },
    };
  }, {
    audio,
    snapshot: { ...emptySnapshot(), connected: true, room_name: "遥测验收房", local_peer_id: "local-fec" },
    video: emptyVideoTelemetry(), ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus(),
  });
}

function peerAudio(fecRecovered?: number) {
  const peer = {
    jitter: {
      received: 20, lost: 6, out_of_order: 0, duplicates: 0, late: 0,
      discarded: 0, concealed: 6, buffered_frames: 2, current_depth_ms: 40,
      target_depth_ms: 40, jitter_ms: 1.5,
    },
    loss_ratio: 0.23, volume_percent: 100, decode_errors: 0,
  } as Record<string, unknown>;
  if (fecRecovered !== undefined) peer.fec_recovered = fecRecovered;
  return { ...emptyAudioTelemetry(), running: true, peers: { "peer-fec": peer } };
}

async function openDiagnostics(page: Page, audio: unknown) {
  await installBackend(page, audio);
  await page.goto("/");
  const diagnostics = page.getByRole("complementary", { name: "网络诊断", exact: true });
  await expect.poll(() => page.evaluate(() => (window as unknown as { __fecBackend: FecBackend }).__fecBackend.audioQueries)).toBeGreaterThan(0);
  return diagnostics;
}

test("reports successful FEC recovery separately from PLC concealment without claiming capability", async ({ page }) => {
  const diagnostics = await openDiagnostics(page, peerAudio(4));
  const row = diagnostics.locator(".telemetry-peer-row");
  await expect(row).toContainText("FEC 恢复 4");
  await expect(row).toContainText("PLC 6");
  await expect(row).not.toContainText(/FEC 已启用|FEC 支持/);
});

test("legacy telemetry defaults the absent recovery counter to zero and keeps PLC separate", async ({ page }) => {
  const diagnostics = await openDiagnostics(page, peerAudio());
  const row = diagnostics.locator(".telemetry-peer-row");
  await expect(row).toContainText("FEC 恢复 0");
  await expect(row).toContainText("PLC 6");
});
