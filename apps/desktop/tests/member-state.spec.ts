import { expect, test, type Page } from "@playwright/test";
import {
  emptyAudioTelemetry, emptyIpv6AssistStatus, emptyIpv6Capabilities, emptySnapshot,
  emptyVideoTelemetry, type PeerNodeInfo, type RoomSnapshot,
} from "../src/lib/lanvoxApi";

// Feed production IPC DTOs into the built application. No store/module imports
// in the browser and no production test-only branches or simulated peer state.
async function installMemberBackend(page: Page, peers: PeerNodeInfo[]) {
  await page.addInitScript((fixture) => {
    const callbacks = new Map<number, (event: unknown) => void>();
    const listeners = new Map<number, { event: string; handler: number }>();
    let next = 1;
    const calls: { command: string; args: Record<string, unknown> }[] = [];
    const harness = window as unknown as {
      __TAURI_INTERNALS__: unknown;
      __TAURI_EVENT_PLUGIN_INTERNALS__: unknown;
      __memberBackend: {
        snapshot: RoomSnapshot;
        videoPeers: unknown[];
        calls: typeof calls;
        publish: () => void;
      };
    };
    harness.__memberBackend = {
      snapshot: fixture.snapshot, calls, videoPeers: [],
      publish: () => {
        for (const [id, listener] of listeners) {
          if (listener.event === "lanvox://room-snapshot") {
            callbacks.get(listener.handler)?.({ event: listener.event, id, payload: structuredClone(harness.__memberBackend.snapshot) });
          }
        }
      },
    };
    harness.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: (_event: string, id: number) => listeners.delete(id),
    };
    harness.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback: (callback: (event: unknown) => void) => {
        const id = next++; callbacks.set(id, callback); return id;
      },
      unregisterCallback: (id: number) => callbacks.delete(id),
      invoke: async (command: string, args: Record<string, unknown> = {}) => {
        calls.push({ command, args });
        if (command === "plugin:event|listen") {
          const id = next++;
          listeners.set(id, { event: args.event as string, handler: args.handler as number });
          return id;
        }
        if (command === "plugin:event|unlisten") return;
        if (command === "get_room_snapshot" || command === "update_audio_state") return structuredClone(harness.__memberBackend.snapshot);
        if (command === "get_audio_telemetry") return fixture.audio;
        if (command === "get_video_telemetry") return fixture.video;
        if (command === "probe_ipv6_capabilities") return fixture.ipv6;
        if (command === "set_ipv6_assist_enabled") return fixture.assist;
        if (command === "configure_ptt" || command === "get_ptt_status") {
          const config = (args.config ?? { enabled: false, scope: "local", key: "Ctrl+Shift+F8" }) as { enabled: boolean; scope: string; key: string };
          return { supported: true, enabled: config.enabled, scope: config.scope, requested_key: config.key, active_key: null,
            registration: "disabled", hold: "idle", reason: null, manual_muted: false, effective_muted: false, revision: "1" };
        }
        if (command === "get_platform_info") return { os: "windows", arch: "x86_64", is_mobile: false, supports_tun_mode: false };
        if (command === "probe_video_capabilities") return { os: "windows", capture_backends: [], encoder_backends: [], supported_codecs: [], max_fps: 0, supports_wgc: false, supports_process_loopback: false };
        if (command === "list_remote_video_peers") return structuredClone(harness.__memberBackend.videoPeers);
        if (command === "list_capture_sources" || command === "list_audio_devices") return [];
        if (command === "set_peer_volume") return args.volumePercent;
        return null;
      },
    };
  }, {
    snapshot: { ...emptySnapshot(), connected: true, local_peer_id: "local-test", room_name: "状态验收房", peers },
    audio: { ...emptyAudioTelemetry(), running: true }, video: emptyVideoTelemetry(),
    ipv6: emptyIpv6Capabilities(), assist: emptyIpv6AssistStatus(),
  });
}

const remote = (patch: Partial<PeerNodeInfo> = {}): PeerNodeInfo => ({
  peer_id: "remote-test", display_name: "远端队友", virtual_addr: "10.0.0.2:11010",
  rtt_ms: 12, is_direct_p2p: true, ...patch,
});

test("legacy and partial member DTOs keep unknown states instead of claiming false", async ({ page }) => {
  await installMemberBackend(page, [
    remote({ is_muted: false, is_deafened: false, screen_sharing: false }),
    remote({ peer_id: "legacy-peer", display_name: "旧版队友" }),
  ]);
  await page.goto("/");
  const member = page.getByRole("group", { name: "成员 远端队友", exact: true });
  await expect(member.getByText("状态未知", { exact: true })).toBeVisible();
  await expect(member.getByText("麦克风已开启", { exact: true })).toHaveCount(0);
  await expect(member.getByText("声明共享中", { exact: true })).toHaveCount(0);
  const legacy = page.getByRole("group", { name: "成员 旧版队友", exact: true });
  await expect(legacy.getByText("状态未知", { exact: true })).toBeVisible();
  await expect(legacy.getByText("麦克风已开启", { exact: true })).toHaveCount(0);
  await page.evaluate(() => {
    const backend = (window as unknown as { __memberBackend: { snapshot: RoomSnapshot; publish: () => void } }).__memberBackend;
    backend.snapshot.peers[0] = { ...backend.snapshot.peers[0], member_sync_status: "fresh", is_muted: null, is_deafened: false, screen_sharing: null };
    backend.publish();
  });
  await expect(member.getByText("麦克风状态未知", { exact: true })).toBeVisible();
  await expect(member.getByText("接收声音已开启", { exact: true })).toBeVisible();
  await expect(member.getByText("共享状态未知", { exact: true })).toBeVisible();
});

test("fresh member state expires without retaining sharing claims or changing local volume", async ({ page }) => {
  const longName = "非常长的远端成员名称ABCDEFGHIJKLMNOPQRSTUVWXYZ";
  await installMemberBackend(page, [
    remote({ member_sync_status: "fresh", is_muted: true, is_deafened: true, screen_sharing: true }),
    remote({ peer_id: "long-name-peer", display_name: longName, member_sync_status: "fresh", is_muted: true, is_deafened: true, screen_sharing: true }),
  ]);
  await page.goto("/");
  const member = page.getByRole("group", { name: "成员 远端队友", exact: true });
  await expect(member.getByText("麦克风已静音", { exact: true })).toBeVisible();
  await expect(member.getByText("已关闭接收声音", { exact: true })).toBeVisible();
  await expect(member.getByText("声明共享中", { exact: true })).toBeVisible();
  // A declaration alone must never assert that a video frame was received.
  await expect(member.getByText(/已收到画面/)).toHaveCount(0);
  await member.getByRole("button", { name: /调节 远端队友 音量/ }).click();
  const volume = member.getByRole("slider", { name: "本地收听 远端队友 的音量", exact: true });
  await volume.fill("65");
  await expect(volume).toHaveValue("65");
  await expect(member.getByRole("button", { name: "调节 远端队友 音量（当前 65%）", exact: true })).toBeVisible();
  await page.evaluate(() => {
    const backend = (window as unknown as { __memberBackend: { videoPeers: unknown[] } }).__memberBackend;
    backend.videoPeers = [{ peer_id: "remote-test", width: 320, height: 180, packets_received: 5,
      frames_decoded: 2, dropped_frames: 0, keyframe_requested: false }];
  });
  await expect(member.getByText("已收到画面 · 解码 2 帧", { exact: true })).toBeVisible();
  const longMember = page.getByRole("group", { name: `成员 ${longName}`, exact: true });
  await longMember.getByRole("button", { name: `调节 ${longName} 音量（当前 100%）`, exact: true }).click();
  // Exercise the actual text and controls: element bounds alone miss overflowing
  // glyphs, and a desktop-only viewport misses the intermediate multi-column case.
  for (const width of [320, 390, 820]) {
    await page.setViewportSize({ width, height: 900 });
    await expect.poll(() => page.locator(".participant-card-wrap").evaluateAll((cards) => {
      const failures: string[] = [];
      for (const card of cards) {
        const bounds = card.getBoundingClientRect();
        const inside = (rect: DOMRect, label: string) => {
          if (rect.left < bounds.left - 1 || rect.right > bounds.right + 1
            || rect.top < bounds.top - 1 || rect.bottom > bounds.bottom + 1) failures.push(label);
        };
        if (bounds.left < -1 || bounds.right > window.innerWidth + 1) failures.push("card outside viewport");
        for (const element of card.querySelectorAll(".participant-meta, .participant-card > .avatar, .participant-card > svg, .participant-vol-btn, .participant-vol-inline, input")) {
          inside(element.getBoundingClientRect(), element.className || element.tagName);
        }
        for (const element of card.querySelectorAll(".participant-meta strong, .participant-meta small, .participant-meta .mono")) {
          const range = document.createRange();
          range.selectNodeContents(element);
          for (const rect of range.getClientRects()) inside(rect, "member text overflow");
        }
        const metadata = card.querySelector(".participant-meta");
        if (metadata && metadata.scrollWidth > metadata.clientWidth + 1) failures.push("metadata overflow");
      }
      if (document.documentElement.scrollWidth > window.innerWidth + 1) failures.push("page horizontal overflow");
      return failures;
    })).toEqual([]);
    await expect(longMember.getByText("声明共享中", { exact: true })).toBeVisible();
    const longVolume = longMember.getByRole("slider", { name: `本地收听 ${longName} 的音量`, exact: true });
    await longVolume.fill("60");
    await expect(longVolume).toHaveValue("60");
  }
  await member.getByRole("button", { name: /调节 远端队友 音量/ }).click();
  await page.evaluate(() => {
    const backend = (window as unknown as { __memberBackend: { snapshot: RoomSnapshot; publish: () => void } }).__memberBackend;
    // Even an inconsistent stale DTO retaining old booleans must clear badges.
    backend.snapshot.peers[0].member_sync_status = "stale";
    backend.publish();
  });
  await expect(member.getByText("状态已过期", { exact: true })).toBeVisible();
  await expect(member.getByText("声明共享中", { exact: true })).toHaveCount(0);
  await expect(member.getByText("已收到画面 · 解码 2 帧", { exact: true })).toBeVisible();
  await expect(member.getByLabel("对方麦克风已静音", { exact: true })).toHaveCount(0);
  await expect(volume).toHaveValue("65");
  await page.evaluate(() => {
    const backend = (window as unknown as { __memberBackend: { snapshot: RoomSnapshot; publish: () => void } }).__memberBackend;
    backend.snapshot.peers[0] = { ...backend.snapshot.peers[0], member_sync_status: "fresh", is_muted: false, is_deafened: false, screen_sharing: false };
    backend.publish();
  });
  await expect(member.getByText("麦克风已开启", { exact: true })).toBeVisible();
  await expect(member.getByText("未声明共享", { exact: true })).toBeVisible();
  await expect(volume).toHaveValue("65");
  const calls = await page.evaluate(() => (window as unknown as { __memberBackend: { calls: { command: string; args: Record<string, unknown> }[] } }).__memberBackend.calls);
  expect(calls.some((call) => call.command === "set_peer_volume" && call.args.peerId === "remote-test" && call.args.volumePercent === 65)).toBe(true);
});
