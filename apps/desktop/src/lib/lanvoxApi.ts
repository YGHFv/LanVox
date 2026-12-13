import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { credentialServerUrl, type StoredDockerCredential } from "./credentialCache";
import { subscribeDockerEventStream, type DockerEventsHandlers } from "./dockerEvents";
import {
  decodeDockerHttpUtf8,
  DockerHttpBodyError,
  readDockerHttpBody,
} from "./dockerHttpBody";
import { closedPttStatus, normalizePttStatus, DEFAULT_PTT_KEY, type PttConfig, type PttStatus } from "./ptt";
import { emptyGameAudioStatus, normalizeGameAudioStatus, normalizeLoopbackSelections, type GameAudioMode, type GameAudioStatus, type LoopbackSelections } from "./gameAudio";
export type { DockerEventsHandlers, DockerEventsState } from "./dockerEvents";

export type NetworkMode = "easytier" | "tailscale" | "docker";
export type NoiseSuppressionMode = "Off" | "RnNoise" | "DeepFilterNet3";

export const DEMO_PLACEHOLDER_SERVER_URL = "https://voice.myguild.gg:8443";

export interface DockerAccount {
  userId: string;
  username: string;
  displayName: string;
  role: "owner" | "member";
  loggedInAt: number;
}

export interface DockerRoomMember {
  username: string;
  displayName: string;
  role: "owner" | "member";
  online: boolean;
  invitedBy: string | null;
  joinedAt: number;
}

export interface DockerLobbyRoom {
  roomId: string;
  roomName: string;
  mode: NetworkMode;
  hostName: string;
  maxMembers: number;
  ticketUri: string;
  assistedRelay: boolean;
  persistent: boolean;
  members: DockerRoomMember[];
}

export interface DockerServerConnectOptions {
  serverUrl: string;
  username: string;
  password: string;
  mode: "login" | "register";
  /** Opt in to storing login credentials in the native system vault. */
  rememberCredentials?: boolean;
  displayName?: string;
}

export interface DockerRoomPeerAnnouncement {
  username: string;
  displayName: string;
  peerId: string;
  payload: unknown;
  updatedAt: number;
}

export interface DockerRoomAnnouncements {
  roomId: string;
  announcements: DockerRoomPeerAnnouncement[];
}

export interface DockerIpv6AssistHelper {
  username: string;
  displayName: string;
  peerId: string;
  ipv6Urls: string[];
  relayCapable: boolean;
  updatedAt: number;
}

export interface DockerRoomIpv6AssistPool {
  roomId: string;
  helpers: DockerIpv6AssistHelper[];
}

export interface Ipv6Capabilities {
  has_public_ipv6: boolean;
  global_ipv6_addrs: string[];
  can_assist_peers: boolean;
}

export interface Ipv6AssistStatus {
  local_has_public_ipv6: boolean;
  assist_enabled: boolean;
  local_assist_urls: string[];
  active_helper_count: number;
}

export interface RemotePeerVideoStats {
  peer_id: string;
  width: number;
  height: number;
  packets_received: number;
  frames_decoded: number;
  dropped_frames: number;
  keyframe_requested: boolean;
  decode_timing: VideoStageTiming;
  decoder_backend: string;
}

export type EasyTierNodeRole = "mesh" | "relay" | "both";

export interface EasyTierNodeGroup {
  id: string;
  name: string;
  region: string;
  description: string;
  role: EasyTierNodeRole;
  enabled: boolean;
  priority: number;
  nodes: string[];
  updatedAt: number;
}

export interface DockerServerSession {
  token?: string;
  tokenType?: string;
  expiresAt?: number;
  serverUrl: string;
  account: DockerAccount;
  assistEasyTierRelay: string;
  assistEasyTierNodes?: string[];
  easyTierNodeGroups?: EasyTierNodeGroup[];
  assistTailscaleControlUrl: string;
  sfuEndpoint: string;
  relayV2Endpoint?: string;
  lobbyRooms: DockerLobbyRoom[];
  simulated: boolean;
}

export class DockerApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly isNetworkError: boolean;

  constructor(message: string, opts: { status?: number; code?: string; isNetworkError?: boolean } = {}) {
    super(message);
    this.name = "DockerApiError";
    this.status = opts.status ?? 0;
    this.code = opts.code ?? "unknown";
    this.isNetworkError = opts.isNetworkError ?? false;
  }
}

export type MemberSyncStatus = "unknown" | "fresh" | "stale";

export interface PeerNodeInfo {
  display_name?: string | null;
  peer_id: string;
  virtual_addr: string;
  is_direct_p2p: boolean;
  rtt_ms: number;
  /** Optional for old DTOs. Missing state is never a confirmed false. */
  member_sync_status?: MemberSyncStatus;
  is_muted?: boolean | null;
  is_deafened?: boolean | null;
  /** Peer declaration only; actual decoded frames are reported separately. */
  screen_sharing?: boolean | null;
}

export function normalizePeerMemberState(peer: PeerNodeInfo): PeerNodeInfo {
  const status = peer.member_sync_status === "fresh" || peer.member_sync_status === "stale"
    ? peer.member_sync_status : "unknown";
  const confirmed = (value: unknown) => status === "fresh" && typeof value === "boolean" ? value : null;
  return {
    ...peer, member_sync_status: status,
    is_muted: confirmed(peer.is_muted), is_deafened: confirmed(peer.is_deafened),
    screen_sharing: confirmed(peer.screen_sharing),
  };
}

export interface EngineLogEntry {
  timestamp_ms: number;
  level: string;
  message: string;
}

export interface PlatformInfo {
  os: string;
  arch: string;
  is_mobile: boolean;
  supports_tun_mode: boolean;
}

export interface NativeAudioDevice {
  id: string;
  name: string;
  is_default: boolean;
  is_input: boolean;
}

export interface MicrophoneTelemetry {
  rms: number;
  dbfs: number;
  speaking: boolean;
}

export interface JitterStatsTelemetry {
  received: number;
  lost: number;
  out_of_order: number;
  duplicates: number;
  late: number;
  discarded: number;
  concealed: number;
  buffered_frames: number;
  current_depth_ms: number;
  target_depth_ms: number;
  jitter_ms: number;
}

export interface PeerAudioTelemetry {
  jitter: JitterStatsTelemetry;
  /** Successful native in-band FEC decodes; independent of jitter PLC concealment. */
  fec_recovered: number;
  loss_ratio: number;
  volume_percent: number;
  decode_errors: number;
}

export interface AudioTelemetry {
  microphone: MicrophoneTelemetry;
  peers: Record<string, PeerAudioTelemetry>;
  encoded_frames: number;
  dtx_suppressed_frames?: number;
  agc_gain_db?: number;
  dropped_outgoing: number;
  running: boolean;
  last_device_error: string | null;
}

/** The codec this client sends to one authenticated connection. */
export interface VoiceCodecStatus {
  peer_id: string;
  codec: "ima_adpcm" | "opus";
  negotiation: "pending" | "legacy" | "opus_v1";
}

export function normalizeVoiceCodecStatuses(value: unknown): VoiceCodecStatus[] {
  if (!Array.isArray(value) || value.length > 64) return [];
  const seen = new Set<string>();
  const duplicates = new Set<string>();
  const result: VoiceCodecStatus[] = [];
  for (const item of value) {
    if (!item || typeof item !== "object" || Array.isArray(item)) continue;
    const raw = item as Record<string, unknown>;
    if (typeof raw.peer_id !== "string" || !raw.peer_id.trim() || raw.peer_id.length > 256 || /[\u0000-\u001f\u007f]/.test(raw.peer_id)) continue;
    if (seen.has(raw.peer_id)) duplicates.add(raw.peer_id);
    seen.add(raw.peer_id);
    if (!((raw.codec === "ima_adpcm" && (raw.negotiation === "pending" || raw.negotiation === "legacy")) ||
      (raw.codec === "opus" && raw.negotiation === "opus_v1"))) continue;
    result.push({ peer_id: raw.peer_id, codec: raw.codec, negotiation: raw.negotiation } as VoiceCodecStatus);
  }
  return result.filter((item) => !duplicates.has(item.peer_id));
}

export type RoomVoicePhase = "preparing_native" | "waiting_for_peer" | "starting_media" |
  "media_running" | "interrupted" | "stopped" | "failed";
export type VoiceInterruptionReason = "focus_loss" | "focus_transient" | "focus_duck" |
  "service_destroyed" | "notification_stop" | "activity_destroyed" |
  "permission_revoked" | "native_error" | "device_error" | "canceled";

/** Read-only native status. These identifiers never authorize a JS operation. */
export interface RoomVoiceStatus {
  generation: string;
  operation: string;
  phase: RoomVoicePhase;
  reason: VoiceInterruptionReason | null;
}

export function normalizeRoomVoiceStatus(value: unknown): RoomVoiceStatus | null {
  if (!value || typeof value !== "object") return null;
  const raw = value as Record<string, unknown>;
  if (typeof raw.generation !== "string" || !/^[a-f0-9]{32}$/.test(raw.generation) ||
      typeof raw.operation !== "string" || !/^[1-9][0-9]{0,18}$/.test(raw.operation) ||
      (raw.operation.length === 19 && raw.operation > "9223372036854775807")) return null;
  const phases: readonly unknown[] = ["preparing_native", "waiting_for_peer", "starting_media",
    "media_running", "interrupted", "stopped", "failed"];
  if (!phases.includes(raw.phase)) return null;
  const reasons: readonly unknown[] = ["focus_loss", "focus_transient", "focus_duck", "service_destroyed",
    "notification_stop", "activity_destroyed", "permission_revoked", "native_error", "device_error", "canceled"];
  return {
    generation: raw.generation, operation: raw.operation, phase: raw.phase as RoomVoicePhase,
    reason: reasons.includes(raw.reason) ? raw.reason as VoiceInterruptionReason : null,
  };
}

export type CaptureSourceKind = "Window" | "Monitor";

export interface CaptureSourceDescriptor {
  id: string;
  kind: CaptureSourceKind;
  title: string;
  width: number;
  height: number;
  is_primary: boolean;
}

export interface VideoCapabilities {
  os: string;
  capture_backends: string[];
  encoder_backends: string[];
  supported_codecs: string[];
  max_fps: number;
  supports_wgc: boolean;
  supports_process_loopback: boolean;
}

export interface VideoStageTiming {
  samples: number;
  last_ms: number | null;
  ewma_ms: number | null;
}

export function emptyVideoStageTiming(): VideoStageTiming {
  return { samples: 0, last_ms: null, ewma_ms: null };
}

function normalizeVideoStageTiming(value: Partial<VideoStageTiming> | null | undefined): VideoStageTiming {
  const duration = (sample: unknown): number | null =>
    typeof sample === "number" && Number.isFinite(sample) && sample >= 0 ? sample : null;
  return {
    samples: typeof value?.samples === "number" && Number.isFinite(value.samples) && value.samples >= 0
      ? Math.min(Number.MAX_SAFE_INTEGER, Math.floor(value.samples)) : 0,
    last_ms: duration(value?.last_ms),
    ewma_ms: duration(value?.ewma_ms),
  };
}

export interface VideoTelemetry {
  active: boolean;
  capture_state?: "unknown" | "stopped" | "waiting_frame" | "active" | "resize_pending" | "failed";
  capture_backend?: "unknown" | "wgc_cpu" | "desktop_compatible" | "synthetic" | "android_mediaprojection_cpu";
  /** Presentation identity only; never a capture permission. */
  source_generation?: string | null;
  preview_valid?: boolean;
  capture_cleanup_confirmed?: boolean;
  source_id: string | null;
  source_title: string | null;
  width: number;
  height: number;
  target_fps: number;
  actual_fps: number;
  bitrate_kbps: number;
  /** Encoder budget, distinct from measured output. Null for older backends. */
  target_bitrate_kbps: number | null;
  encoded_frames: number;
  dropped_frames: number;
  keyframes_sent: number;
  packets_sent: number;
  packets_received: number;
  frames_decoded: number;
  capture_timing: VideoStageTiming;
  encode_timing: VideoStageTiming;
  decode_timing: VideoStageTiming;
  encoder_backend: string;
  decoder_backend: string;
  last_error: string | null;
}

export interface VideoPreviewFrame {
  jpeg_base64?: string | null;
  width: number;
  height: number;
  timestamp_us: number;
  rgba_base64: string;
}

export function emptyVideoTelemetry(): VideoTelemetry {
  return {
    active: false,
    capture_state: "unknown",
    capture_backend: "unknown",
    source_generation: null,
    preview_valid: false,
    capture_cleanup_confirmed: false,
    source_id: null,
    source_title: null,
    width: 0,
    height: 0,
    target_fps: 0,
    actual_fps: 0,
    bitrate_kbps: 0,
    target_bitrate_kbps: null,
    encoded_frames: 0,
    dropped_frames: 0,
    keyframes_sent: 0,
    packets_sent: 0,
    packets_received: 0,
    frames_decoded: 0,
    capture_timing: emptyVideoStageTiming(),
    encode_timing: emptyVideoStageTiming(),
    decode_timing: emptyVideoStageTiming(),
    encoder_backend: "unknown",
    decoder_backend: "unknown",
    last_error: null,
  };
}

export function normalizeVideoTelemetry(telemetry: VideoTelemetry): VideoTelemetry {
  return {
    ...emptyVideoTelemetry(),
    ...telemetry,
    capture_state: ["stopped", "waiting_frame", "active", "resize_pending", "failed"].includes(telemetry.capture_state ?? "")
      ? telemetry.capture_state : "unknown",
    capture_backend: ["wgc_cpu", "desktop_compatible", "synthetic", "android_mediaprojection_cpu"].includes(telemetry.capture_backend ?? "")
      ? telemetry.capture_backend : "unknown",
    source_generation: typeof telemetry.source_generation === "string" && /^(0|[1-9]\d{0,19})$/.test(telemetry.source_generation)
      ? telemetry.source_generation : null,
    preview_valid: telemetry.preview_valid === true,
    capture_cleanup_confirmed: telemetry.capture_cleanup_confirmed === true,
    target_bitrate_kbps: typeof telemetry.target_bitrate_kbps === "number" && Number.isFinite(telemetry.target_bitrate_kbps)
      && telemetry.target_bitrate_kbps >= 0 && telemetry.target_bitrate_kbps <= 0xffff_ffff
      ? Math.floor(telemetry.target_bitrate_kbps) : null,
    capture_timing: normalizeVideoStageTiming(telemetry.capture_timing),
    encode_timing: normalizeVideoStageTiming(telemetry.encode_timing),
    decode_timing: normalizeVideoStageTiming(telemetry.decode_timing),
    encoder_backend: typeof telemetry.encoder_backend === "string" ? telemetry.encoder_backend : "unknown",
    decoder_backend: typeof telemetry.decoder_backend === "string" ? telemetry.decoder_backend : "unknown",
  };
}

export function normalizeRemoteVideoStats(stats: RemotePeerVideoStats): RemotePeerVideoStats {
  return {
    ...stats,
    decode_timing: normalizeVideoStageTiming(stats.decode_timing),
    decoder_backend: typeof stats.decoder_backend === "string" ? stats.decoder_backend : "unknown",
  };
}

/** The IPC snapshot is backend-owned; presentation-only state stays in Zustand. */
export interface SelectedMediaPath {
  topology: "mesh";
  carrier: "easytier_overlay" | "tailnet_overlay" | "docker_relay_v2";
}

export interface RoomSnapshot {
  connected: boolean;
  room_id?: string | null;
  room_name: string | null;
  ticket_uri: string | null;
  mode: NetworkMode;
  privilege_mode: string;
  local_peer_id: string | null;
  local_virtual_addr: string | null;
  listen_urls: string[];
  topology_mode: string;
  topology_reason: string;
  selected_media_path?: SelectedMediaPath | null;
  topology_recommendation?: { mode: string; reason: string };
  peers: PeerNodeInfo[];
  muted: boolean;
  deafened: boolean;
  noise_suppression: NoiseSuppressionMode;
  logs: EngineLogEntry[];
}

export interface CreateRoomOptions {
  roomName: string;
  mode: NetworkMode;
  displayName: string;
  bootstrapPeers: string[];
  sfuAddr: string | null;
}

export interface JoinRoomOptions {
  ticketUri: string;
  displayName: string;
  configuredBootstrapPeers?: string[];
  hostInvite?: boolean;
  extraBootstrapPeers?: string[];
}

export interface AudioState {
  muted: boolean;
  deafened: boolean;
  noiseSuppression: NoiseSuppressionMode;
}

export const isTauri =
  typeof window !== "undefined" &&
  ("__TAURI_INTERNALS__" in window || "__TAURI__" in window);

export const isBrowserDemo = !isTauri;

export function emptySnapshot(): RoomSnapshot {
  return {
    connected: false,
    room_name: null,
    ticket_uri: null,
    mode: "easytier",
    privilege_mode: "UserspaceNoTun",
    local_peer_id: null,
    local_virtual_addr: null,
    listen_urls: [],
    topology_mode: "MeshDirect",
    topology_reason: "尚未加入房间",
    selected_media_path: null,
    peers: [],
    muted: false,
    deafened: false,
    noise_suppression: "RnNoise",
    logs: [],
  };
}

export function emptyAudioTelemetry(): AudioTelemetry {
  return {
    microphone: { rms: 0, dbfs: -120, speaking: false },
    peers: {},
    encoded_frames: 0,
    dtx_suppressed_frames: 0,
    agc_gain_db: 0,
    dropped_outgoing: 0,
    running: false,
    last_device_error: null,
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Normalize the additive recovery counter for old backends without inferring
 * codec capability. Older DTOs report zero recovered frames. */
export function normalizeAudioTelemetry(value: unknown): AudioTelemetry {
  const raw = isRecord(value) ? value : {};
  const rawPeers = isRecord(raw.peers) ? raw.peers : {};
  const peers: Record<string, PeerAudioTelemetry> = {};
  for (const [peerId, candidate] of Object.entries(rawPeers)) {
    if (!isRecord(candidate)) continue;
    const count = candidate.fec_recovered;
    const fecRecovered = typeof count === "number" && Number.isSafeInteger(count) && count >= 0 ? count : 0;
    peers[peerId] = { ...candidate, fec_recovered: fecRecovered } as PeerAudioTelemetry;
  }
  return { ...emptyAudioTelemetry(), ...raw, peers } as AudioTelemetry;
}

export function emptyIpv6Capabilities(): Ipv6Capabilities {
  return {
    has_public_ipv6: false,
    global_ipv6_addrs: [],
    can_assist_peers: false,
  };
}

export function emptyIpv6AssistStatus(): Ipv6AssistStatus {
  return {
    local_has_public_ipv6: false,
    assist_enabled: true,
    local_assist_urls: [],
    active_helper_count: 0,
  };
}

// Browser-only demo sandbox: keeps `vite` preview interactive without a Tauri backend.
let demoSnapshot: RoomSnapshot = {
  ...emptySnapshot(),
  logs: [
    {
      timestamp_ms: Date.now(),
      level: "INFO",
      message: "[DEMO] 浏览器预览模式已就绪（可通过自建服务器地址直连真实 lanvox-server API）",
    },
  ],
};
const demoListeners = new Set<(snapshot: RoomSnapshot) => void>();
let demoTimer: ReturnType<typeof setInterval> | undefined;
let demoTick = 0;

const clone = <T,>(value: T): T => JSON.parse(JSON.stringify(value)) as T;
const delay = (ms = 240) => new Promise((resolve) => setTimeout(resolve, ms));

function appendDemoLog(level: string, message: string) {
  demoSnapshot.logs = [...demoSnapshot.logs, { timestamp_ms: Date.now(), level, message }].slice(-300);
}

function emitDemo() {
  const copy = clone(demoSnapshot);
  demoListeners.forEach((listener) => listener(copy));
}

function tickDemo() {
  if (!demoSnapshot.connected) return;
  demoTick += 1;
  if (demoTick === 1) {
    demoSnapshot.peers = [
      { peer_id: "demo-echo", virtual_addr: "10.144.8.12:11010", is_direct_p2p: true, rtt_ms: 12 },
      { peer_id: "demo-nova", virtual_addr: "10.144.8.24:11010", is_direct_p2p: true, rtt_ms: 18 },
      { peer_id: "demo-orbit", virtual_addr: "10.144.8.36:11010", is_direct_p2p: false, rtt_ms: 42 },
    ];
    appendDemoLog("INFO", "[DEMO] 发现 3 个模拟节点 · Echo / Nova / Orbit");
    appendDemoLog(
      "INFO",
      demoSnapshot.mode === "docker"
        ? "[DEMO] Echo、Nova、Orbit 均通过 Docker packet relay 承载逻辑 Mesh"
        : "[DEMO] Echo、Nova 建立 P2P 直连；Orbit 使用中继路径",
    );
  }
  demoSnapshot.peers = demoSnapshot.peers.map((peer, index) => ({
    ...peer,
    is_direct_p2p: demoSnapshot.mode !== "docker" && index < 2,
    rtt_ms: Math.max(2, [12, 18, 42][index] + Math.round(Math.sin(demoTick + index) * 4)),
  }));
  if (demoTick % 3 === 0) {
    appendDemoLog(
      "DEBUG",
      `[DEMO] heartbeat #${demoTick} · ${demoSnapshot.peers.length} peers · topology=${demoSnapshot.topology_mode}`,
    );
  }
  emitDemo();
}

export function encodeDemoTicket(roomName: string, mode: NetworkMode) {
  const data = JSON.stringify({ demo: true, roomName, mode });
  const bytes = new TextEncoder().encode(data);
  return `lanvox://v1/${btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "")}`;
}

function decodeDemoTicket(ticket: string): { roomName: string; mode: NetworkMode } | null {
  try {
    const base64 = ticket.slice("lanvox://v1/".length).replaceAll("-", "+").replaceAll("_", "/");
    const value: unknown = JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(base64), (c) => c.charCodeAt(0))));
    if (typeof value !== "object" || value === null) return null;
    const data = value as Record<string, unknown>;
    if (data.demo === true && typeof data.roomName === "string" && ["easytier", "tailscale", "docker"].includes(String(data.mode))) {
      return { roomName: data.roomName, mode: data.mode as NetworkMode };
    }
  } catch {
    // Real Rust tickets are opaque to the browser sandbox.
  }
  return null;
}

async function createDemoRoom(options: CreateRoomOptions, ticket?: string): Promise<RoomSnapshot> {
  await delay();
  demoTick = 0;
  demoSnapshot = {
    ...emptySnapshot(),
    muted: demoSnapshot.muted,
    deafened: demoSnapshot.deafened,
    noise_suppression: demoSnapshot.noise_suppression,
    connected: true,
    room_name: options.roomName,
    ticket_uri: ticket ?? encodeDemoTicket(options.roomName, options.mode),
    mode: options.mode,
    local_peer_id: "demo-local",
    local_virtual_addr: "10.144.8.2:11010",
    listen_urls: options.mode === "easytier" ? ["tcp://0.0.0.0:11010", "udp://0.0.0.0:11010"] : [],
    selected_media_path: { topology: "mesh", carrier: options.mode === "docker" ? "docker_relay_v2" : options.mode === "tailscale" ? "tailnet_overlay" : "easytier_overlay" },
    topology_mode: "MeshDirect",
    topology_reason: "模拟推荐 Mesh；成员数量与上行均为演示估算，非测量",
    topology_recommendation: { mode: "MeshDirect", reason: "模拟推荐 Mesh；成员数量与上行均为演示估算，非测量" },
  };
  appendDemoLog("INFO", `[DEMO] ${options.mode} adapter initialized · userspace / no-tun`);
  appendDemoLog("INFO", `[DEMO] ${options.displayName} joined room "${options.roomName}" · 10.144.8.2`);
  for (const peer of options.bootstrapPeers) appendDemoLog("DEBUG", `[DEMO] bootstrap configured: ${peer}`);
  if (options.sfuAddr) appendDemoLog("INFO", `[DEMO] configured server endpoint: ${options.sfuAddr}`);
  emitDemo();
  return clone(demoSnapshot);
}

function normalizeServerBaseUrl(rawUrl: string): string {
  const trimmed = rawUrl.trim().replace(/\/+$/, "");
  if (!trimmed) return "";
  return /^https?:\/\//i.test(trimmed) ? trimmed : `http://${trimmed}`;
}

function extractServerHost(serverUrl: string): string {
  try {
    const parsed = new URL(normalizeServerBaseUrl(serverUrl));
    return parsed.hostname || "127.0.0.1";
  } catch {
    return serverUrl.replace(/^https?:\/\//i, "").split(/[/:]/)[0] || "127.0.0.1";
  }
}

async function dockerFetch<T>(
  serverUrl: string,
  path: string,
  options: {
    method?: "GET" | "POST" | "PATCH" | "DELETE";
    token?: string | null;
    body?: unknown;
    timeoutMs?: number;
    signal?: AbortSignal;
    responseKind?: "object" | "array" | "void";
  } = {},
): Promise<T> {
  const baseUrl = normalizeServerBaseUrl(serverUrl);
  if (!baseUrl) {
    throw new DockerApiError("请填写自建 Docker 服务器地址。", { code: "invalid_url" });
  }
  const controller = new AbortController();
  const deadline = performance.now() + (options.timeoutMs ?? 5000);
  let termination: "canceled" | "timeout" | undefined;
  let responseStatus = 0;
  let response: Response | undefined;
  let finished = false;
  let rejectInterruption!: (error: DockerApiError) => void;
  const interruption = new Promise<never>((_, reject) => { rejectInterruption = reject; });
  void interruption.catch(() => undefined);
  const cancellationError = (code: "canceled" | "timeout") => new DockerApiError(
    code === "canceled" ? "账户同步已取消。" : "连接自建服务器超时，请确认服务已启动且网络可达。",
    { code, status: responseStatus },
  );
  const cancelBody = (value: Response | undefined) => {
    // A locked body belongs to readDockerHttpBody, whose signal listener owns
    // reader.cancel(). Cleanup must never await an untrusted cancellation.
    try { if (value?.body && !value.body.locked) void value.body.cancel().catch(() => undefined); } catch { /* preserve original error */ }
  };
  const terminate = (kind: "canceled" | "timeout") => {
    if (finished || termination) return;
    termination = kind;
    controller.abort();
    cancelBody(response);
    rejectInterruption(cancellationError(kind));
  };
  const abort = () => terminate("canceled");
  const checkActive = () => {
    if (!termination && options.signal?.aborted) terminate("canceled");
    if (!termination && performance.now() >= deadline) terminate("timeout");
    if (termination) throw cancellationError(termination);
  };
  const timeout = setTimeout(() => terminate("timeout"), Math.max(0, deadline - performance.now()));
  options.signal?.addEventListener("abort", abort, { once: true });
  const headers: Record<string, string> = {};
  if (options.body !== undefined) headers["Content-Type"] = "application/json";
  if (options.token) headers["Authorization"] = `Bearer ${options.token}`;

  try {
    checkActive();
    const pendingResponse = fetch(`${baseUrl}${path}`, {
      method: options.method ?? "GET",
      headers,
      body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
      signal: controller.signal,
    }).then(value => {
      // The fetch host may ignore abort and resolve after its caller returned.
      if (finished || termination) cancelBody(value);
      return value;
    });
    response = await Promise.race([pendingResponse, interruption]);
    responseStatus = response.status;
    checkActive();
    if (response.status === 401 || response.status === 403) {
      throw new DockerApiError("账户授权无效或访问被拒绝，请重新登录或检查权限。", {
        status: response.status, code: `http_${response.status}`,
      });
    }
    const responseKind = options.responseKind ?? "object";
    if (response.status === 204 && responseKind === "void") return undefined as T;
    if (response.ok && response.status !== 200 && response.status !== 201) {
      throw new DockerApiError("服务器返回了未约定的响应状态。", { status: response.status, code: "response_invalid_status" });
    }
    const bytes = await readDockerHttpBody(response, {
      limit: response.ok ? 2 * 1024 * 1024 : 64 * 1024,
      signal: controller.signal,
      timeoutMs: Math.max(0, deadline - performance.now()),
      abortRequest: () => controller.abort(),
    });
    checkActive();
    const text = decodeDockerHttpUtf8(bytes);
    let parsed: unknown;
    if (text.trim()) {
      try { parsed = JSON.parse(text); } catch {
        throw new DockerApiError("服务器返回了无效的 JSON。", { status: response.status, code: "response_invalid_json" });
      }
    }
    checkActive();
    if (!response.ok) {
      const errObj = typeof parsed === "object" && parsed !== null ? (parsed as Record<string, unknown>) : null;
      const messageText = (typeof errObj?.message === "string" && errObj.message) ||
        (typeof errObj?.error === "string" && errObj.error) || `服务器返回错误（HTTP ${response.status}）`;
      const message = Array.from(messageText).slice(0, 512).join("");
      const serverCode = typeof errObj?.code === "string" ? errObj.code : "";
      // Server application errors may keep their existing code, but cannot
      // masquerade as a client resource, cancellation or network classification.
      const reserved = /^(response_|http_)/.test(serverCode) ||
        ["canceled", "timeout", "network_error", "invalid_url", "unknown"].includes(serverCode);
      const code = !reserved && /^[A-Za-z0-9_.-]{1,64}$/.test(serverCode) ? serverCode : `http_${response.status}`;
      throw new DockerApiError(message, { status: response.status, code });
    }
    if (!text.trim()) {
      if (responseKind === "void") return undefined as T;
      throw new DockerApiError("服务器返回了空响应。", { status: response.status, code: "response_invalid_json" });
    }
    if ((responseKind === "object" && (typeof parsed !== "object" || parsed === null || Array.isArray(parsed))) ||
        (responseKind === "array" && !Array.isArray(parsed))) {
      throw new DockerApiError("服务器返回了错误的数据类型。", { status: response.status, code: "response_invalid_json" });
    }
    return parsed as T;
  } catch (error) {
    if (error instanceof DockerApiError) throw error;
    if (error instanceof DockerHttpBodyError) {
      // Headers already identified a real server response. Even a transport
      // failure while reading it must not switch this operation to demo data.
      if (termination && ["canceled", "timeout", "response_read_failed"].includes(error.kind)) throw cancellationError(termination);
      throw new DockerApiError(
        error.kind === "canceled" ? "账户同步已取消。" : error.kind === "timeout" ? "连接自建服务器超时，请确认服务已启动且网络可达。" : "服务器响应无效或超出本地资源限制。",
        { status: responseStatus, code: error.kind },
      );
    }
    if (termination) throw cancellationError(termination);
    throw new DockerApiError("无法连接到自建服务器，请检查服务是否启动、端口与 CORS 配置。", {
      status: responseStatus, code: "network_error", isNetworkError: true,
    });
  } finally {
    finished = true;
    clearTimeout(timeout);
    options.signal?.removeEventListener("abort", abort);
    controller.abort();
    cancelBody(response);
  }
}

function buildSimulatedDockerSession(cleanUrl: string, username: string, mode: "login" | "register"): DockerServerSession {
  const host = extractServerHost(cleanUrl);
  const assistEasyTierRelay = `tcp://${host}:11010`;
  const assistEasyTierNodes = [`tcp://${host}:11010`, `udp://${host}:11010`];
  const assistTailscaleControlUrl = /^https?:\/\//i.test(cleanUrl) ? cleanUrl : `https://${cleanUrl}`;
  const sfuEndpoint = `${host}:5000`;
  const now = Date.now();
  return {
    serverUrl: cleanUrl,
    account: {
      userId: `usr-${username.toLowerCase().replace(/[^a-z0-9_-]/g, "") || "player"}`,
      username,
      displayName: username,
      role: mode === "register" ? "member" : "owner",
      loggedInAt: now,
    },
    assistEasyTierRelay,
    assistEasyTierNodes,
    easyTierNodeGroups: [
      {
        id: "demo-primary",
        name: "默认演示节点组",
        region: "Demo",
        description: "本地演示模式自动生成的双栈 EasyTier 引导节点",
        role: "both",
        enabled: true,
        priority: 10,
        nodes: assistEasyTierNodes,
        updatedAt: now,
      },
    ],
    assistTailscaleControlUrl,
    sfuEndpoint,
    lobbyRooms: [
      {
        roomId: "guild-apex-squad",
        roomName: "常驻一号房 · Apex 车队",
        mode: "easytier",
        hostName: "Kuro",
        maxMembers: 6,
        ticketUri: encodeDemoTicket("常驻一号房 · Apex 车队", "easytier"),
        assistedRelay: true,
        persistent: true,
        members: [
          { username: "kuro", displayName: "Kuro", role: "owner", online: true, invitedBy: null, joinedAt: now - 86_400_000 },
          { username: "echo", displayName: "Echo", role: "member", online: true, invitedBy: "kuro", joinedAt: now - 43_200_000 },
          { username: "nova", displayName: "Nova", role: "member", online: false, invitedBy: "echo", joinedAt: now - 7_200_000 },
          { username, displayName: username, role: "member", online: false, invitedBy: "kuro", joinedAt: now - 3_600_000 },
        ],
      },
      {
        roomId: "guild-val-scrim",
        roomName: "瓦罗兰特 5 排 · 常驻房",
        mode: "tailscale",
        hostName: "Nova",
        maxMembers: 8,
        ticketUri: encodeDemoTicket("瓦罗兰特 5 排 · 常驻房", "tailscale"),
        assistedRelay: true,
        persistent: true,
        members: [
          { username: "nova", displayName: "Nova", role: "owner", online: true, invitedBy: null, joinedAt: now - 172_800_000 },
          { username: "orbit", displayName: "Orbit", role: "member", online: false, invitedBy: "nova", joinedAt: now - 21_600_000 },
          { username, displayName: username, role: "member", online: false, invitedBy: "nova", joinedAt: now - 5_400_000 },
        ],
      },
      {
        roomId: "guild-raid-sfu",
        roomName: "团本观战大厅 · 中继",
        mode: "docker",
        hostName: "Echo",
        maxMembers: 24,
        ticketUri: encodeDemoTicket("团本观战大厅 · 中继", "docker"),
        assistedRelay: true,
        persistent: true,
        members: [
          { username: "echo", displayName: "Echo", role: "owner", online: true, invitedBy: null, joinedAt: now - 259_200_000 },
          { username: "kuro", displayName: "Kuro", role: "member", online: true, invitedBy: "echo", joinedAt: now - 108_000_000 },
          { username: "orbit", displayName: "Orbit", role: "member", online: true, invitedBy: "kuro", joinedAt: now - 14_400_000 },
        ],
      },
    ],
    simulated: true,
  };
}

let demoPttRevision = 0;
let demoPttStatus = closedPttStatus({ enabled: false, scope: "local", key: DEFAULT_PTT_KEY });

export const lanvoxApi = {
  async configurePtt(config: PttConfig): Promise<PttStatus> {
    if (isTauri) return normalizePttStatus(await invoke<unknown>("configure_ptt", { config }), config);
    demoPttStatus = { ...closedPttStatus(config), registration: config.enabled && config.scope === "windows_global" ? "unsupported" : "disabled",
      hold: config.enabled && config.scope === "windows_global" ? "blocked" : "idle", reason: config.enabled && config.scope === "windows_global" ? "unsupported_platform" : null,
      manual_muted: demoPttStatus.manual_muted, effective_muted: demoPttStatus.manual_muted || (config.enabled && config.scope === "windows_global"),
      revision: String(++demoPttRevision) };
    demoSnapshot.muted = demoPttStatus.effective_muted || demoSnapshot.deafened;
    emitDemo();
    return { ...demoPttStatus };
  },

  async getPttStatus(config: PttConfig): Promise<PttStatus> {
    return isTauri ? normalizePttStatus(await invoke<unknown>("get_ptt_status", {}), config) : { ...demoPttStatus };
  },
  async loadDockerCredential(): Promise<{ supported: boolean; credential: StoredDockerCredential | null }> {
    return isTauri ? invoke<{ supported: boolean; credential: StoredDockerCredential | null }>("load_docker_credential") : { supported: false, credential: null };
  },
  async saveDockerCredential(credential: StoredDockerCredential): Promise<void> {
    if (!isTauri) throw new Error("vault_unavailable");
    await invoke("save_docker_credential", { credential });
  },
  async deleteDockerCredential(): Promise<void> {
    if (!isTauri) throw new Error("vault_unavailable");
    await invoke("delete_docker_credential");
  },
  async connectDockerServer(options: DockerServerConnectOptions): Promise<DockerServerSession> {
    const cleanUrl = credentialServerUrl(normalizeServerBaseUrl(options.serverUrl));
    const username = options.username.trim();
    if (!cleanUrl) throw new Error("请填写自建 Docker 服务器地址。");
    if (!username) throw new Error("请填写账号用户名。");
    if (options.password.trim().length < 4) throw new Error("密码长度至少需要 4 位。");

    const endpoint = options.mode === "register" ? "/api/v1/auth/register" : "/api/v1/auth/login";
    const payload =
      options.mode === "register"
        ? { username, password: options.password, displayName: options.displayName?.trim() || username }
        : { username, password: options.password };

    try {
      const session = await dockerFetch<DockerServerSession>(cleanUrl, endpoint, {
        method: "POST",
        body: payload,
        timeoutMs: 4500,
        responseKind: "object",
      });
      return {
        ...session,
        serverUrl: cleanUrl,
        simulated: false,
      };
    } catch (error) {
      // Only fall back to simulated demo mode for the built-in placeholder URL when unreachable.
      if (
        error instanceof DockerApiError &&
        error.isNetworkError &&
        cleanUrl.toLowerCase() === DEMO_PLACEHOLDER_SERVER_URL
      ) {
        await delay(120);
        return buildSimulatedDockerSession(cleanUrl, username, options.mode);
      }
      throw error;
    }
  },

  async fetchDockerMe(serverUrl: string, token: string, signal?: AbortSignal): Promise<DockerServerSession> {
    const cleanUrl = normalizeServerBaseUrl(serverUrl);
    const session = await dockerFetch<DockerServerSession>(cleanUrl, "/api/v1/auth/me", {
      method: "GET",
      token,
      signal,
      timeoutMs: 4500,
      responseKind: "object",
    });
    return {
      ...session,
      token,
      serverUrl: cleanUrl,
      simulated: false,
    };
  },

  async listDockerRooms(serverUrl: string, token: string, signal?: AbortSignal): Promise<DockerLobbyRoom[]> {
    return dockerFetch<DockerLobbyRoom[]>(serverUrl, "/api/v1/rooms", {
      method: "GET",
      token,
      signal,
      timeoutMs: 4500,
      responseKind: "array",
    });
  },

  async createDockerRoom(
    serverUrl: string,
    token: string,
    options: { roomName: string; mode: NetworkMode; maxMembers?: number },
  ): Promise<DockerLobbyRoom> {
    return dockerFetch<DockerLobbyRoom>(serverUrl, "/api/v1/rooms", {
      method: "POST",
      token,
      body: {
        roomName: options.roomName,
        mode: options.mode,
        maxMembers: options.maxMembers ?? (options.mode === "docker" ? 24 : 12),
      },
      timeoutMs: 5000,
      responseKind: "object",
    });
  },

  async deleteDockerRoom(serverUrl: string, token: string, roomId: string): Promise<void> {
    await dockerFetch<void>(serverUrl, `/api/v1/rooms/${encodeURIComponent(roomId)}`, {
      method: "DELETE",
      token,
      timeoutMs: 5000,
      responseKind: "void",
    });
  },

  async setDockerRoomPresence(
    serverUrl: string,
    token: string,
    roomId: string,
    online: boolean,
  ): Promise<DockerLobbyRoom> {
    return dockerFetch<DockerLobbyRoom>(serverUrl, `/api/v1/rooms/${encodeURIComponent(roomId)}/presence`, {
      method: "POST",
      token,
      body: { online },
      timeoutMs: 4500,
      responseKind: "object",
    });
  },

  async inviteDockerRoomMember(
    serverUrl: string,
    token: string,
    roomId: string,
    username: string,
  ): Promise<DockerLobbyRoom> {
    return dockerFetch<DockerLobbyRoom>(serverUrl, `/api/v1/rooms/${encodeURIComponent(roomId)}/invite`, {
      method: "POST",
      token,
      body: { username },
      timeoutMs: 5000,
      responseKind: "object",
    });
  },

  async removeDockerRoomMember(
    serverUrl: string,
    token: string,
    roomId: string,
    username: string,
  ): Promise<DockerLobbyRoom> {
    return dockerFetch<DockerLobbyRoom>(
      serverUrl,
      `/api/v1/rooms/${encodeURIComponent(roomId)}/members/${encodeURIComponent(username)}`,
      {
        method: "DELETE",
        token,
        timeoutMs: 5000,
        responseKind: "object",
      },
    );
  },

  async logoutDockerServer(serverUrl: string, token: string): Promise<void> {
    await dockerFetch<void>(serverUrl, "/api/v1/auth/logout", {
      method: "POST",
      token,
      timeoutMs: 3000,
      responseKind: "void",
    });
  },

  async updateDockerProfile(serverUrl: string, token: string, displayName: string): Promise<DockerServerSession> {
    const cleanUrl = normalizeServerBaseUrl(serverUrl);
    const session = await dockerFetch<DockerServerSession>(cleanUrl, "/api/v1/auth/profile", {
      method: "PATCH",
      token,
      body: { displayName },
      timeoutMs: 4500,
      responseKind: "object",
    });
    return {
      ...session,
      token,
      serverUrl: cleanUrl,
      simulated: false,
    };
  },

  async fetchDockerRoomAnnouncements(
    serverUrl: string,
    token: string,
    roomId: string,
    signal?: AbortSignal,
  ): Promise<DockerRoomAnnouncements> {
    return dockerFetch<DockerRoomAnnouncements>(
      serverUrl,
      `/api/v1/rooms/${encodeURIComponent(roomId)}/announcements`,
      {
        method: "GET",
        token,
        signal,
        timeoutMs: 4500,
        responseKind: "object",
      },
    );
  },

  async publishDockerRoomAnnouncement(
    serverUrl: string,
    token: string,
    roomId: string,
    peerId: string,
    payload: unknown,
  ): Promise<DockerRoomAnnouncements> {
    return dockerFetch<DockerRoomAnnouncements>(
      serverUrl,
      `/api/v1/rooms/${encodeURIComponent(roomId)}/announcements`,
      {
        method: "POST",
        token,
        body: { peerId, payload },
        timeoutMs: 4500,
        responseKind: "object",
      },
    );
  },

  async fetchDockerRoomIpv6Helpers(
    serverUrl: string,
    token: string,
    roomId: string,
    signal?: AbortSignal,
  ): Promise<DockerRoomIpv6AssistPool> {
    return dockerFetch<DockerRoomIpv6AssistPool>(
      serverUrl,
      `/api/v1/rooms/${encodeURIComponent(roomId)}/ipv6-assist`,
      {
        method: "GET",
        token,
        signal,
        timeoutMs: 4500,
        responseKind: "object",
      },
    );
  },

  async publishDockerRoomIpv6Helper(
    serverUrl: string,
    token: string,
    roomId: string,
    peerId: string,
    ipv6Urls: string[],
    relayCapable = true,
  ): Promise<DockerRoomIpv6AssistPool> {
    return dockerFetch<DockerRoomIpv6AssistPool>(
      serverUrl,
      `/api/v1/rooms/${encodeURIComponent(roomId)}/ipv6-assist`,
      {
        method: "POST",
        token,
        body: { peerId, ipv6Urls, relayCapable },
        timeoutMs: 4500,
        responseKind: "object",
      },
    );
  },

  async withdrawDockerRoomIpv6Helper(
    serverUrl: string,
    token: string,
    roomId: string,
  ): Promise<DockerRoomIpv6AssistPool> {
    return dockerFetch<DockerRoomIpv6AssistPool>(
      serverUrl,
      `/api/v1/rooms/${encodeURIComponent(roomId)}/ipv6-assist`,
      {
        method: "DELETE",
        token,
        timeoutMs: 4500,
        responseKind: "object",
      },
    );
  },

  subscribeDockerEvents(
    serverUrl: string,
    token: string,
    handlers: DockerEventsHandlers,
  ): () => void {
    return subscribeDockerEventStream(normalizeServerBaseUrl(serverUrl), token, handlers);
  },

  createRoom(options: CreateRoomOptions): Promise<RoomSnapshot> {
    return isTauri ? invoke<RoomSnapshot>("create_room", { ...options }) : createDemoRoom(options);
  },

  startRoomVoice(): Promise<void> {
    return isTauri ? invoke<void>("start_room_voice", {}) : Promise.resolve();
  },

  async getRoomVoiceStatus(): Promise<RoomVoiceStatus | null> {
    if (!isTauri) return null;
    return normalizeRoomVoiceStatus(await invoke<unknown>("get_room_voice_status", {}));
  },

  async getVoiceCodecStatus(): Promise<VoiceCodecStatus[]> {
    if (!isTauri) return [];
    return normalizeVoiceCodecStatuses(await invoke<unknown>("get_voice_codec_status", {}));
  },

  setMobileTheme(dark: boolean): Promise<void> {
    return isTauri ? invoke<void>("set_mobile_theme", { dark }) : Promise.resolve();
  },

  joinRoom(options: JoinRoomOptions): Promise<RoomSnapshot> {
    if (isTauri) return invoke<RoomSnapshot>("join_room", { ...options });
    if (!/^lanvox:\/\/v1\/\S+$/.test(options.ticketUri)) return Promise.reject(new Error("邀请码应以 lanvox://v1/ 开头，且不能包含空格。"));
    const decoded = decodeDemoTicket(options.ticketUri);
    return createDemoRoom(
      {
        roomName: decoded?.roomName ?? "加入的游戏房间",
        mode: decoded?.mode ?? "easytier",
        displayName: options.displayName,
        bootstrapPeers: [],
        sfuAddr: null,
      },
      options.ticketUri,
    );
  },

  async leaveRoom(): Promise<RoomSnapshot> {
    if (isTauri) return invoke<RoomSnapshot>("leave_room", {});
    await delay();
    const { muted, deafened, noise_suppression } = demoSnapshot;
    demoSnapshot = { ...emptySnapshot(), muted, deafened, noise_suppression };
    appendDemoLog("INFO", "[DEMO] 已离开房间，模拟连接已关闭");
    emitDemo();
    return clone(demoSnapshot);
  },

  async getRoomSnapshot(): Promise<RoomSnapshot> {
    return isTauri ? invoke<RoomSnapshot>("get_room_snapshot", {}) : clone(demoSnapshot);
  },

  async getPlatformInfo(): Promise<PlatformInfo> {
    if (isTauri) return invoke<PlatformInfo>("get_platform_info", {});
    const ua = typeof navigator !== "undefined" ? navigator.userAgent.toLowerCase() : "";
    const isAndroid = ua.includes("android");
    const isMobile = isAndroid || ua.includes("iphone") || ua.includes("ipad") || ua.includes("mobile");
    return {
      os: isAndroid ? "android" : ua.includes("windows") ? "windows" : "web",
      arch: "browser",
      is_mobile: isMobile,
      supports_tun_mode: false,
    };
  },

  async listAudioDevices(): Promise<NativeAudioDevice[]> {
    if (!isTauri) return [];
    return invoke<NativeAudioDevice[]>("list_audio_devices", {});
  },

  async setInputGain(gainPercent: number): Promise<number> {
    const clamped = Math.max(0, Math.min(200, Math.round(gainPercent)));
    if (!isTauri) return clamped;
    return invoke<number>("set_input_gain", { gainPercent: clamped });
  },

  async setPeerVolume(peerId: string, volumePercent: number): Promise<number> {
    const clamped = Math.max(0, Math.min(200, Math.round(volumePercent)));
    if (!isTauri) return clamped;
    return invoke<number>("set_peer_volume", { peerId, volumePercent: clamped });
  },

  async getAudioTelemetry(): Promise<AudioTelemetry> {
    if (!isTauri) return emptyAudioTelemetry();
    return normalizeAudioTelemetry(await invoke<unknown>("get_audio_telemetry", {}));
  },

  async setAudioDspOptions(agcEnabled: boolean, dtxEnabled: boolean): Promise<void> {
    if (!isTauri) return;
    await invoke<void>("set_audio_dsp_options", { agcEnabled, dtxEnabled });
  },

  async selectAudioDevices(inputDeviceId: string | null, outputDeviceId: string | null): Promise<void> {
    if (!isTauri) return;
    await invoke<void>("select_audio_devices", { inputDeviceId, outputDeviceId });
  },

  async listCaptureSources(): Promise<CaptureSourceDescriptor[]> {
    if (!isTauri) return [];
    return invoke<CaptureSourceDescriptor[]>("list_capture_sources", {});
  },

  async listLoopbackSelections(): Promise<LoopbackSelections> {
    return isTauri ? normalizeLoopbackSelections(await invoke<unknown>("list_loopback_selections", {})) : { share_binding_id: null, selections: [] };
  },

  async getGameAudioStatus(): Promise<GameAudioStatus> {
    return isTauri ? normalizeGameAudioStatus(await invoke<unknown>("get_game_audio_status", {})) : emptyGameAudioStatus();
  },

  async startGameAudio(request: { mode: GameAudioMode; selection_id: string | null; share_binding_id: string }): Promise<GameAudioStatus> {
    if (!isTauri) throw new Error("game_audio_unavailable");
    return normalizeGameAudioStatus(await invoke<unknown>("start_game_audio", { request }));
  },

  async stopGameAudio(operationId: string): Promise<GameAudioStatus> {
    if (!isTauri) throw new Error("game_audio_unavailable");
    return normalizeGameAudioStatus(await invoke<unknown>("stop_game_audio", { operationId }));
  },

  async selectGameAudioPeer(peerId: string | null): Promise<GameAudioStatus> {
    if (!isTauri) throw new Error("game_audio_unavailable");
    return normalizeGameAudioStatus(await invoke<unknown>("select_game_audio_peer", { peerId }));
  },

  async setGameAudioVolume(peerId: string, volumePercent: number): Promise<GameAudioStatus> {
    if (!isTauri) throw new Error("game_audio_unavailable");
    return normalizeGameAudioStatus(await invoke<unknown>("set_game_audio_volume", { peerId, volumePercent: Math.max(0, Math.min(200, Math.round(volumePercent))) }));
  },

  async setGameAudioMuted(peerId: string, muted: boolean): Promise<GameAudioStatus> {
    if (!isTauri) throw new Error("game_audio_unavailable");
    return normalizeGameAudioStatus(await invoke<unknown>("set_game_audio_muted", { peerId, muted }));
  },

  async probeVideoCapabilities(): Promise<VideoCapabilities> {
    if (isTauri) return invoke<VideoCapabilities>("probe_video_capabilities", {});
    return {
      os: "web",
      capture_backends: [],
      encoder_backends: [],
      supported_codecs: [],
      max_fps: 0,
      supports_wgc: false,
      supports_process_loopback: false,
    };
  },

  async startScreenShare(
    sourceId: string,
    maxWidth: number,
    maxHeight: number,
    targetFps: number,
  ): Promise<VideoTelemetry> {
    if (isTauri) {
      return normalizeVideoTelemetry(await invoke<VideoTelemetry>("start_screen_share", {
        sourceId,
        maxWidth,
        maxHeight,
        targetFps,
      }));
    }
    return {
      ...emptyVideoTelemetry(),
      active: true,
      capture_state: "active",
      capture_backend: "synthetic",
      source_generation: "1",
      preview_valid: true,
      source_id: sourceId,
      source_title: "浏览器演示共享源",
      width: maxWidth,
      height: maxHeight,
      target_fps: targetFps,
      actual_fps: Math.min(targetFps, 30),
      bitrate_kbps: 2400,
    };
  },

  async stopScreenShare(): Promise<VideoTelemetry> {
    if (isTauri) return normalizeVideoTelemetry(await invoke<VideoTelemetry>("stop_screen_share", {}));
    return { ...emptyVideoTelemetry(), capture_state: "stopped", capture_backend: "synthetic", capture_cleanup_confirmed: true };
  },

  async getVideoTelemetry(): Promise<VideoTelemetry> {
    if (isTauri) return normalizeVideoTelemetry(await invoke<VideoTelemetry>("get_video_telemetry", {}));
    return emptyVideoTelemetry();
  },

  async getVideoPreviewFrame(): Promise<VideoPreviewFrame | null> {
    if (isTauri) return invoke<VideoPreviewFrame | null>("get_video_preview_frame", {});
    return null;
  },

  async getVideoViewerFrame(source: string, maxWidth: number, maxHeight: number, lastTimestampUs: number | null): Promise<VideoPreviewFrame | null> {
    if (!isTauri) return null;
    return invoke<VideoPreviewFrame | null>("get_video_viewer_frame", {
      peerId: source === "local" ? null : source, maxWidth, maxHeight, lastTimestampUs,
    });
  },

  async listRemoteVideoPeers(): Promise<RemotePeerVideoStats[]> {
    if (isTauri) return (await invoke<RemotePeerVideoStats[]>("list_remote_video_peers", {})).map(normalizeRemoteVideoStats);
    return [];
  },

  async getRemoteVideoPreview(peerId: string): Promise<VideoPreviewFrame | null> {
    if (isTauri) return invoke<VideoPreviewFrame | null>("get_remote_video_preview", { peerId });
    return null;
  },

  async probeIpv6Capabilities(): Promise<Ipv6Capabilities> {
    if (isTauri) return invoke<Ipv6Capabilities>("probe_ipv6_capabilities", {});
    return emptyIpv6Capabilities();
  },

  async getIpv6AssistStatus(): Promise<Ipv6AssistStatus> {
    if (isTauri) return invoke<Ipv6AssistStatus>("get_ipv6_assist_status", {});
    return emptyIpv6AssistStatus();
  },

  async setIpv6AssistEnabled(enabled: boolean): Promise<Ipv6AssistStatus> {
    if (isTauri) return invoke<Ipv6AssistStatus>("set_ipv6_assist_enabled", { enabled });
    return { ...emptyIpv6AssistStatus(), assist_enabled: enabled };
  },

  async getLocalVoiceAnnouncement(): Promise<unknown | null> {
    if (isTauri) return invoke<unknown | null>("get_local_voice_announcement", {});
    return null;
  },

  async registerRemoteVoiceAnnouncements(announcements: unknown[]): Promise<number> {
    if (!isTauri || announcements.length === 0) return 0;
    return invoke<number>("register_remote_voice_announcements", { announcements });
  },

  async updateAudioState(state: AudioState): Promise<RoomSnapshot> {
    if (isTauri) return invoke<RoomSnapshot>("update_audio_state", { ...state });
    demoPttStatus.manual_muted = state.muted;
    demoSnapshot.muted = state.muted || state.deafened || (demoPttStatus.enabled && demoPttStatus.scope === "windows_global");
    demoPttStatus.effective_muted = demoSnapshot.muted;
    demoSnapshot.deafened = state.deafened;
    demoSnapshot.noise_suppression = state.noiseSuppression;
    if (demoSnapshot.connected) {
      appendDemoLog(
        "INFO",
        `[DEMO] audio · muted=${demoSnapshot.muted} · deafened=${state.deafened} · denoise=${state.noiseSuppression}`,
      );
    }
    emitDemo();
    return clone(demoSnapshot);
  },

  async subscribe(callback: (snapshot: RoomSnapshot) => void): Promise<UnlistenFn> {
    if (isTauri) return listen<RoomSnapshot>("lanvox://room-snapshot", (event) => callback(event.payload));
    demoListeners.add(callback);
    if (!demoTimer) demoTimer = setInterval(tickDemo, 2200);
    return () => {
      demoListeners.delete(callback);
      if (demoListeners.size === 0 && demoTimer) {
        clearInterval(demoTimer);
        demoTimer = undefined;
      }
    };
  },
};
