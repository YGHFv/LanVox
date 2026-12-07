import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type NetworkMode = "easytier" | "tailscale" | "docker";
export type NoiseSuppressionMode = "Off" | "RnNoise" | "DeepFilterNet3";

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
}

export interface DockerServerSession {
  serverUrl: string;
  account: DockerAccount;
  assistEasyTierRelay: string;
  assistTailscaleControlUrl: string;
  sfuEndpoint: string;
  lobbyRooms: DockerLobbyRoom[];
  simulated: boolean;
}

export interface PeerNodeInfo {
  peer_id: string;
  virtual_addr: string;
  is_direct_p2p: boolean;
  rtt_ms: number;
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

/** The IPC snapshot is backend-owned; presentation-only state stays in Zustand. */
export interface RoomSnapshot {
  connected: boolean;
  room_name: string | null;
  ticket_uri: string | null;
  mode: NetworkMode;
  privilege_mode: string;
  local_peer_id: string | null;
  local_virtual_addr: string | null;
  listen_urls: string[];
  topology_mode: string;
  topology_reason: string;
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
}

export interface AudioState {
  muted: boolean;
  deafened: boolean;
  noiseSuppression: NoiseSuppressionMode;
}

export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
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
    topology_reason: "等待加入房间",
    peers: [],
    muted: false,
    deafened: false,
    noise_suppression: "RnNoise",
    logs: [],
  };
}

// Browser-only sandbox. Never fall back to simulated success after a native IPC failure.
let demoSnapshot = emptySnapshot();
let demoTick = 0;
let demoTimer: ReturnType<typeof setInterval> | undefined;
const demoListeners = new Set<(snapshot: RoomSnapshot) => void>();
const delay = () => new Promise<void>((resolve) => setTimeout(resolve, 480));
const clone = (snapshot: RoomSnapshot) => structuredClone(snapshot);

function appendDemoLog(level: string, message: string) {
  demoSnapshot.logs = [...demoSnapshot.logs, { timestamp_ms: Date.now(), level, message }].slice(-160);
}

function emitDemo() {
  for (const callback of demoListeners) callback(clone(demoSnapshot));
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
    appendDemoLog("INFO", demoSnapshot.mode === "docker"
      ? "[DEMO] Echo、Nova、Orbit 均通过 Docker SFU 中继"
      : "[DEMO] Echo、Nova 建立 P2P 直连；Orbit 使用中继路径");
  }
  demoSnapshot.peers = demoSnapshot.peers.map((peer, index) => ({
    ...peer,
    is_direct_p2p: demoSnapshot.mode !== "docker" && index < 2,
    rtt_ms: Math.max(2, [12, 18, 42][index] + Math.round(Math.sin(demoTick + index) * 4)),
  }));
  if (demoTick % 3 === 0) {
    appendDemoLog("DEBUG", `[DEMO] heartbeat #${demoTick} · ${demoSnapshot.peers.length} peers · topology=${demoSnapshot.topology_mode}`);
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
    topology_mode: options.mode === "docker" ? "DockerSfu" : "MeshDirect",
    topology_reason: options.mode === "docker" ? "已选择 Docker SFU 转发（浏览器模拟）" : "小队规模 ≤ 4，优先点对点直连（浏览器模拟）",
  };
  appendDemoLog("INFO", `[DEMO] ${options.mode} adapter initialized · userspace / no-tun`);
  appendDemoLog("INFO", `[DEMO] ${options.displayName} joined room \"${options.roomName}\" · 10.144.8.2`);
  for (const peer of options.bootstrapPeers) appendDemoLog("DEBUG", `[DEMO] bootstrap configured: ${peer}`);
  if (options.sfuAddr) appendDemoLog("INFO", `[DEMO] SFU endpoint: ${options.sfuAddr}`);
  emitDemo();
  return clone(demoSnapshot);
}

function extractServerHost(serverUrl: string): string {
  try {
    const normalized = /^https?:\/\//i.test(serverUrl) ? serverUrl : `https://${serverUrl}`;
    const parsed = new URL(normalized);
    return parsed.hostname || "127.0.0.1";
  } catch {
    return serverUrl.replace(/^https?:\/\//i, "").split(/[/:]/)[0] || "127.0.0.1";
  }
}

export const lanvoxApi = {
  async connectDockerServer(options: DockerServerConnectOptions): Promise<DockerServerSession> {
    const cleanUrl = options.serverUrl.trim().replace(/\/+$/, "");
    const username = options.username.trim();
    if (!cleanUrl) throw new Error("请填写自建 Docker 服务器地址。");
    if (!username) throw new Error("请填写账号用户名。");
    if (options.password.trim().length < 4) throw new Error("密码长度至少需要 4 位。");

    await delay();
    const host = extractServerHost(cleanUrl);
    const assistEasyTierRelay = `tcp://${host}:11010`;
    const assistTailscaleControlUrl = /^https?:\/\//i.test(cleanUrl) ? cleanUrl : `https://${cleanUrl}`;
    const sfuEndpoint = `${host}:5000`;

    const now = Date.now();
    return {
      serverUrl: cleanUrl,
      account: {
        userId: `usr-${username.toLowerCase().replace(/[^a-z0-9_-]/g, "") || "player"}`,
        username,
        displayName: username,
        role: options.mode === "register" ? "member" : "owner",
        loggedInAt: now,
      },
      assistEasyTierRelay,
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
          roomName: "团本观战大厅 · SFU",
          mode: "docker",
          hostName: "Echo",
          maxMembers: 24,
          ticketUri: encodeDemoTicket("团本观战大厅 · SFU", "docker"),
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
  },

  createRoom(options: CreateRoomOptions): Promise<RoomSnapshot> {
    return isTauri ? invoke<RoomSnapshot>("create_room", { ...options }) : createDemoRoom(options);
  },

  joinRoom(options: JoinRoomOptions): Promise<RoomSnapshot> {
    if (isTauri) return invoke<RoomSnapshot>("join_room", { ...options });
    if (!/^lanvox:\/\/v1\/\S+$/.test(options.ticketUri)) return Promise.reject(new Error("邀请码应以 lanvox://v1/ 开头，且不能包含空格。"));
    const decoded = decodeDemoTicket(options.ticketUri);
    return createDemoRoom({
      roomName: decoded?.roomName ?? "加入的游戏房间",
      mode: decoded?.mode ?? "easytier",
      displayName: options.displayName,
      bootstrapPeers: [],
      sfuAddr: null,
    }, options.ticketUri);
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

  async updateAudioState(state: AudioState): Promise<RoomSnapshot> {
    if (isTauri) return invoke<RoomSnapshot>("update_audio_state", { ...state });
    demoSnapshot.muted = state.muted || state.deafened;
    demoSnapshot.deafened = state.deafened;
    demoSnapshot.noise_suppression = state.noiseSuppression;
    if (demoSnapshot.connected) appendDemoLog("INFO", `[DEMO] audio · muted=${demoSnapshot.muted} · deafened=${state.deafened} · denoise=${state.noiseSuppression}`);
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
