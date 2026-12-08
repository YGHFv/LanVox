import { create } from "zustand";
import {
  DEMO_PLACEHOLDER_SERVER_URL,
  DockerApiError,
  emptyAudioTelemetry,
  emptyIpv6AssistStatus,
  emptyIpv6Capabilities,
  emptySnapshot,
  encodeDemoTicket,
  isTauri,
  lanvoxApi,
  type AudioState,
  type AudioTelemetry,
  type CreateRoomOptions,
  type DockerAccount,
  type DockerIpv6AssistHelper,
  type DockerLobbyRoom,
  type DockerRoomMember,
  type DockerServerConnectOptions,
  type Ipv6AssistStatus,
  type Ipv6Capabilities,
  type JoinRoomOptions,
  type NetworkMode,
  type PlatformInfo,
  type RemotePeerVideoStats,
  type RoomSnapshot,
  type VideoCapabilities,
  normalizePeerMemberState,
} from "../lib/lanvoxApi";
import { selectedMediaPath } from "../lib/mediaPath";

import {
  defaultPreferences,
  createPreferencesExport,
  parsePreferencesImport,
  readCachedProfile,
  type Preferences,
  type PreferencesProfile,
  type ThemePreset,
} from "../lib/preferences";
export type { Preferences, ThemePreset } from "../lib/preferences";
export type SettingsTab = "audio" | "appearance" | "server" | "security" | "overlay" | "preferences";

export interface DockerAssistState {
  connected: boolean;
  serverUrl: string;
  token: string | null;
  tokenExpiresAt: number | null;
  account: DockerAccount | null;
  assistEasyTierRelay: string | null;
  assistTailscaleControlUrl: string | null;
  sfuEndpoint: string | null;
  relayV2Endpoint: string | null;
  autoInjectRelay: boolean;
  sfuFallbackEnabled: boolean;
  lobbyRooms: DockerLobbyRoom[];
  activeRoomId: string | null;
  simulated: boolean;
}

const defaultDockerAssist: DockerAssistState = {
  connected: false,
  serverUrl: DEMO_PLACEHOLDER_SERVER_URL,
  token: null,
  tokenExpiresAt: null,
  account: null,
  assistEasyTierRelay: null,
  assistTailscaleControlUrl: null,
  sfuEndpoint: null,
  relayV2Endpoint: null,
  autoInjectRelay: true,
  sfuFallbackEnabled: true,
  lobbyRooms: [],
  activeRoomId: null,
  simulated: false,
};

function applyTheme(theme: ThemePreset) {
  if (typeof document === "undefined") return;
  document.documentElement.dataset.theme = theme;
  document.documentElement.classList.toggle("dark", theme === "dark");
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", theme === "light" ? "#f3f4f7" : "#111214");
  void lanvoxApi.setMobileTheme(theme === "dark").catch(() => {});
}

function normalizeLobbyRoom(raw: Partial<DockerLobbyRoom>): DockerLobbyRoom {
  const rawMembers: DockerRoomMember[] = Array.isArray(raw.members)
    ? raw.members.filter((m): m is DockerRoomMember => Boolean(m && typeof m.username === "string"))
    : [
        {
          username: (raw.hostName ?? "host").toLowerCase(),
          displayName: raw.hostName ?? "Host",
          role: "owner",
          online: true,
          invitedBy: null,
          joinedAt: Date.now(),
        },
      ];
  const seen = new Set<string>();
  const members: DockerRoomMember[] = [];
  for (const m of rawMembers) {
    const key = m.username.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    members.push(m);
  }
  return {
    roomId: raw.roomId ?? `room-${Date.now()}`,
    roomName: raw.roomName ?? "未命名房间",
    mode: raw.mode ?? "easytier",
    hostName: raw.hostName ?? "Host",
    maxMembers: typeof raw.maxMembers === "number" ? raw.maxMembers : 8,
    ticketUri: raw.ticketUri ?? "",
    assistedRelay: raw.assistedRelay ?? true,
    persistent: raw.persistent ?? true,
    members,
  };
}

function loadSavedServerRooms(serverUrl: string): DockerLobbyRoom[] | null {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem("lanvox:docker-rooms:v1") ?? "null");
    if (typeof raw !== "object" || raw === null) return null;
    const map = raw as Record<string, Partial<DockerLobbyRoom>[]>;
    const list = map[serverUrl];
    if (!Array.isArray(list) || list.length === 0) return null;
    return list.map((item) => normalizeLobbyRoom(item));
  } catch {
    return null;
  }
}

function saveServerRooms(serverUrl: string, rooms: DockerLobbyRoom[]) {
  if (!serverUrl) return;
  try {
    const raw: unknown = JSON.parse(localStorage.getItem("lanvox:docker-rooms:v1") ?? "{}");
    const map = typeof raw === "object" && raw !== null ? (raw as Record<string, DockerLobbyRoom[]>) : {};
    map[serverUrl] = rooms;
    localStorage.setItem("lanvox:docker-rooms:v1", JSON.stringify(map));
  } catch {
    /* ignore storage restrictions */
  }
}

function savedProfile(): PreferencesProfile {
  try {
    return readCachedProfile(localStorage.getItem("lanvox:preferences:v1"));
  } catch {
    return { displayName: "Player One", preferences: { ...defaultPreferences } };
  }
}

function savedDockerAssist(): DockerAssistState {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem("lanvox:docker:v1") ?? "null");
    if (typeof raw !== "object" || raw === null) return defaultDockerAssist;
    const data = raw as Partial<DockerAssistState>;
    return {
      ...defaultDockerAssist,
      ...data,
      token: typeof data.token === "string" ? data.token : null,
      tokenExpiresAt: typeof data.tokenExpiresAt === "number" ? data.tokenExpiresAt : null,
      lobbyRooms: Array.isArray(data.lobbyRooms)
        ? data.lobbyRooms.map((item) => normalizeLobbyRoom(item))
        : [],
      activeRoomId: typeof data.activeRoomId === "string" ? data.activeRoomId : null,
    };
  } catch {
    return defaultDockerAssist;
  }
}

interface LanVoxStore {
  snapshot: RoomSnapshot;
  platformInfo: PlatformInfo | null;
  videoCapabilities: VideoCapabilities | null;
  ipv6Capabilities: Ipv6Capabilities;
  ipv6AssistStatus: Ipv6AssistStatus;
  roomIpv6Helpers: DockerIpv6AssistHelper[];
  remoteVideoPeers: RemotePeerVideoStats[];
  audioTelemetry: AudioTelemetry;
  displayName: string;
  preferences: Preferences;
  dockerServer: DockerAssistState;
  dockerBusy: boolean;
  initialized: boolean;
  busy: "create" | "join" | "leave" | null;
  audioPending: number;
  error: string | null;
  notice: string | null;
  settingsOpen: boolean;
  settingsTab: SettingsTab;
  netGraphOpen: boolean;
  pttEnabled: boolean;
  pttPressed: boolean;
  volumes: Record<string, number>;
  setDisplayName: (name: string) => void;
  setPreferences: (patch: Partial<Preferences>) => void;
  exportPreferences: () => string;
  importPreferences: (text: string) => void;
  resetPreferences: () => void;
  undoPreferences: () => void;
  canUndoPreferences: boolean;
  probeIpv6: () => Promise<void>;
  setSettingsOpen: (open: boolean, tab?: SettingsTab) => void;
  setSettingsTab: (tab: SettingsTab) => void;
  setNetGraphOpen: (open: boolean) => void;
  setVolume: (peerId: string, volume: number) => void;
  clearError: () => void;
  notify: (message: string | null) => void;
  connect: () => () => void;
  refresh: () => Promise<void>;
  connectDockerServer: (options: DockerServerConnectOptions) => Promise<boolean>;
  disconnectDockerServer: () => void;
  refreshDockerRooms: () => Promise<void>;
  updateDockerAssistConfig: (
    patch: Partial<Pick<DockerAssistState, "serverUrl" | "autoInjectRelay" | "sfuFallbackEnabled">>,
  ) => void;
  joinDockerRoom: (roomId: string) => Promise<void>;
  createPersistentDockerRoom: (
    roomName: string,
    mode: NetworkMode,
  ) => Promise<{ ok: boolean; message: string; roomId?: string }>;
  inviteMemberToDockerRoom: (
    roomId: string,
    targetUsername: string,
  ) => Promise<{ ok: boolean; message: string }>;
  removeMemberFromDockerRoom: (
    roomId: string,
    targetUsername: string,
  ) => Promise<{ ok: boolean; message: string }>;
  removeDockerRoom: (roomId: string) => Promise<void>;
  createRoom: (options: CreateRoomOptions) => Promise<void>;
  joinRoom: (options: JoinRoomOptions) => Promise<void>;
  leaveRoom: () => Promise<void>;
  setAudio: (patch: Partial<AudioState>) => Promise<void>;
  setPtt: (enabled: boolean) => Promise<void>;
  pressPtt: (pressed: boolean) => void;
}

const profile = savedProfile();
const initialDocker = savedDockerAssist();
if (!profile.preferences.serverUrlDraft) profile.preferences.serverUrlDraft = initialDocker.serverUrl;
applyTheme(profile.preferences.theme);

let audioQueue: Promise<void> = Promise.resolve();
let mutedBeforeDeafen = false;
let mutedBeforePtt = false;
let stopDockerEvents: (() => void) | null = null;
let profileSyncTimer: ReturnType<typeof setTimeout> | null = null;

export function describeError(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  try {
    return JSON.stringify(error);
  } catch {
    return "发生未知错误，请重试。";
  }
}

export const useLanVoxStore = create<LanVoxStore>((set, get) => {
  let previousProfile: PreferencesProfile | null = null;
  const replaceProfile = (next: PreferencesProfile, allowUndo = true) => {
    const current = get();
    if (current.snapshot.connected || current.busy || current.dockerBusy || current.audioPending) {
      throw new Error("请先退出房间并等待当前操作完成，再导入或重置配置。");
    }
    // Persist first: quota/privacy-mode errors must not leave a half-applied profile.
    try { localStorage.setItem("lanvox:preferences:v1", JSON.stringify(next)); }
    catch { throw new Error("无法保存配置，请检查存储空间或浏览器存储权限；原配置未改变。"); }
    if (allowUndo) {
      previousProfile = { displayName: current.displayName, preferences: { ...current.preferences } };
    }
    if (profileSyncTimer) clearTimeout(profileSyncTimer);
    set({
      displayName: next.displayName,
      netGraphOpen: next.preferences.netGraphOpen,
      pttEnabled: next.preferences.pttEnabled,
      pttPressed: false,
      canUndoPreferences: previousProfile !== null,
    });
    get().setPreferences(next.preferences);
    void get().setAudio({ noiseSuppression: next.preferences.noiseSuppression });
  };
  const accept = (snapshot: RoomSnapshot) => {
    set({ snapshot: {
      ...snapshot, selected_media_path: selectedMediaPath(snapshot),
      peers: snapshot.peers.map(normalizePeerMemberState), logs: snapshot.logs.slice(-300),
    }, initialized: true });
  };
  const persistProfile = () => {
    try {
      const { displayName, preferences } = get();
      localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName, preferences }));
    } catch {
      /* ignore storage restrictions */
    }
  };
  const persistDocker = () => {
    try {
      const current = get().dockerServer;
      localStorage.setItem("lanvox:docker:v1", JSON.stringify(current));
      if (current.connected && current.serverUrl && current.simulated) {
        saveServerRooms(current.serverUrl, current.lobbyRooms);
      }
    } catch {
      /* ignore storage restrictions */
    }
  };
  const isLiveDocker = (ds: DockerAssistState): ds is DockerAssistState & { token: string } =>
    Boolean(ds.connected && !ds.simulated && ds.token);

  const closeDockerEvents = () => {
    stopDockerEvents?.();
    stopDockerEvents = null;
  };

  const syncRoomIpv6Assist = async (roomId: string | null, publishLocal: boolean) => {
    const { dockerServer, snapshot, preferences } = get();
    if (!roomId || !isLiveDocker(dockerServer)) {
      if (!roomId) set({ roomIpv6Helpers: [] });
      return;
    }
    try {
      const status = await lanvoxApi.getIpv6AssistStatus().catch(() => get().ipv6AssistStatus);
      set({ ipv6AssistStatus: status });
      if (
        publishLocal &&
        snapshot.connected &&
        snapshot.local_peer_id &&
        preferences.ipv6AssistEnabled &&
        status.local_has_public_ipv6 &&
        status.local_assist_urls.length > 0
      ) {
        const pool = await lanvoxApi.publishDockerRoomIpv6Helper(
          dockerServer.serverUrl,
          dockerServer.token,
          roomId,
          snapshot.local_peer_id,
          status.local_assist_urls.slice(0, 4),
          true,
        );
        set({ roomIpv6Helpers: pool.helpers });
        return;
      }
      if (!publishLocal) {
        await lanvoxApi.withdrawDockerRoomIpv6Helper(dockerServer.serverUrl, dockerServer.token, roomId).catch(() => {});
      }
      const pool = await lanvoxApi.fetchDockerRoomIpv6Helpers(dockerServer.serverUrl, dockerServer.token, roomId);
      set({ roomIpv6Helpers: pool.helpers });
    } catch (error) {
      handleDockerAuthFailure(error);
    }
  };

  const syncRoomVoiceAnnouncements = async (roomId: string | null, publishLocal: boolean) => {
    const { dockerServer, snapshot } = get();
    if (!isTauri || !roomId || !snapshot.connected || !isLiveDocker(dockerServer)) return;
    try {
      if (publishLocal && snapshot.local_peer_id) {
        const localAnn = await lanvoxApi.getLocalVoiceAnnouncement().catch(() => null);
        if (localAnn) {
          await lanvoxApi.publishDockerRoomAnnouncement(
            dockerServer.serverUrl,
            dockerServer.token,
            roomId,
            snapshot.local_peer_id,
            localAnn,
          );
        }
      }
      const list = await lanvoxApi.fetchDockerRoomAnnouncements(dockerServer.serverUrl, dockerServer.token, roomId);
      const localPeerId = snapshot.local_peer_id;
      const remotePayloads = list.announcements
        .filter((item) => item.peerId !== localPeerId && item.payload !== null && item.payload !== undefined)
        .map((item) => item.payload);
      if (remotePayloads.length > 0) {
        await lanvoxApi.registerRemoteVoiceAnnouncements(remotePayloads).catch(() => 0);
      }
    } catch (error) {
      handleDockerAuthFailure(error);
    }
  };

  const openDockerEvents = () => {
    closeDockerEvents();
    const ds = get().dockerServer;
    if (!isLiveDocker(ds)) return;
    stopDockerEvents = lanvoxApi.subscribeDockerEvents(
      ds.serverUrl,
      ds.token,
      () => {
        void get().refreshDockerRooms();
      },
      (roomId) => {
        if (get().dockerServer.activeRoomId === roomId) {
          void syncRoomVoiceAnnouncements(roomId, false);
        }
      },
      (roomId) => {
        if (get().dockerServer.activeRoomId === roomId) {
          void syncRoomIpv6Assist(roomId, false);
        }
      },
    );
  };

  const handleDockerAuthFailure = (error: unknown): boolean => {
    if (error instanceof DockerApiError && error.status === 401) {
      closeDockerEvents();
      const current = get().dockerServer;
      set({
        dockerServer: {
          ...defaultDockerAssist,
          serverUrl: current.serverUrl,
          autoInjectRelay: current.autoInjectRelay,
          sfuFallbackEnabled: current.sfuFallbackEnabled,
        },
        error: "自建服务器登录凭证已过期，请重新登录。",
      });
      persistDocker();
      return true;
    }
    return false;
  };

  const upsertRoomInState = (room: DockerLobbyRoom, activeRoomId?: string | null) => {
    const normalized = normalizeLobbyRoom(room);
    const current = get().dockerServer;
    const exists = current.lobbyRooms.some((r) => r.roomId === normalized.roomId);
    const lobbyRooms = exists
      ? current.lobbyRooms.map((r) => (r.roomId === normalized.roomId ? normalized : r))
      : [normalized, ...current.lobbyRooms];
    set({
      dockerServer: {
        ...current,
        lobbyRooms,
        activeRoomId: activeRoomId !== undefined ? activeRoomId : current.activeRoomId,
      },
    });
    persistDocker();
  };

  const markMemberPresence = async (roomId: string | null, online: boolean) => {
    const { dockerServer, displayName } = get();
    if (!dockerServer.connected || !dockerServer.account || !roomId) return;

    if (isLiveDocker(dockerServer)) {
      try {
        const updated = await lanvoxApi.setDockerRoomPresence(
          dockerServer.serverUrl,
          dockerServer.token,
          roomId,
          online,
        );
        upsertRoomInState(updated, online ? roomId : null);
      } catch (error) {
        if (!handleDockerAuthFailure(error)) {
          set({
            dockerServer: { ...get().dockerServer, activeRoomId: online ? roomId : null },
          });
          persistDocker();
        }
      }
      return;
    }

    const uname = dockerServer.account.username;
    const nextRooms = dockerServer.lobbyRooms.map((room) => {
      if (room.roomId !== roomId) return room;
      const exists = room.members.some((m) => m.username.toLowerCase() === uname.toLowerCase());
      const members = exists
        ? room.members.map((m) =>
            m.username.toLowerCase() === uname.toLowerCase()
              ? { ...m, online, displayName: displayName.trim() || m.displayName }
              : m,
          )
        : [
            ...room.members,
            {
              username: uname,
              displayName: displayName.trim() || dockerServer.account!.displayName,
              role: "member" as const,
              online,
              invitedBy: null,
              joinedAt: Date.now(),
            },
          ];
      return { ...room, members };
    });
    set({
      dockerServer: {
        ...dockerServer,
        lobbyRooms: nextRooms,
        activeRoomId: online ? roomId : null,
      },
    });
    persistDocker();
  };

  const roomAction = async (busy: "create" | "join" | "leave", action: () => Promise<RoomSnapshot>) => {
    if (get().busy) return;
    set({ busy, error: null });
    try {
      get().pressPtt(false);
      await audioQueue;
      const snapshot = await action();
      accept(snapshot);
      if (snapshot.connected && get().pttEnabled) await get().setAudio({ muted: true });
      if (snapshot.connected && busy !== "leave") await lanvoxApi.startRoomVoice();
    } catch (error) {
      set({ error: describeError(error) });
    } finally {
      set({ busy: null });
    }
  };

  return {
    snapshot: emptySnapshot(),
    platformInfo: null,
    videoCapabilities: null,
    ipv6Capabilities: emptyIpv6Capabilities(),
    ipv6AssistStatus: emptyIpv6AssistStatus(),
    roomIpv6Helpers: [],
    remoteVideoPeers: [],
    audioTelemetry: emptyAudioTelemetry(),
    displayName: profile.displayName,
    preferences: profile.preferences,
    dockerServer: initialDocker,
    dockerBusy: false,
    initialized: false,
    busy: null,
    audioPending: 0,
    error: null,
    notice: null,
    settingsOpen: false,
    settingsTab: "audio",
    netGraphOpen: profile.preferences.netGraphOpen,
    pttEnabled: profile.preferences.pttEnabled,
    pttPressed: false,
    volumes: {},
    canUndoPreferences: false,

    exportPreferences: () => createPreferencesExport({ displayName: get().displayName, preferences: get().preferences }),
    importPreferences: (text) => replaceProfile(parsePreferencesImport(text)),
    resetPreferences: () => replaceProfile({ displayName: "Player One", preferences: { ...defaultPreferences } }),
    undoPreferences: () => {
      if (!previousProfile) return;
      const profile = previousProfile;
      replaceProfile(profile, false);
      previousProfile = null;
      set({ canUndoPreferences: false });
    },

    setDisplayName: (displayName) => {
      set({ displayName });
      persistProfile();
      if (profileSyncTimer) clearTimeout(profileSyncTimer);
      const trimmed = displayName.trim();
      if (!trimmed) return;
      profileSyncTimer = setTimeout(() => {
        const ds = get().dockerServer;
        if (!isLiveDocker(ds)) return;
        void lanvoxApi
          .updateDockerProfile(ds.serverUrl, ds.token, trimmed)
          .then((session) => {
            set({
              dockerServer: {
                ...get().dockerServer,
                account: session.account,
                lobbyRooms: session.lobbyRooms.map((item) => normalizeLobbyRoom(item)),
              },
            });
            persistDocker();
          })
          .catch((error) => {
            handleDockerAuthFailure(error);
          });
      }, 650);
    },
    setPreferences: (patch) => {
      const next = { ...get().preferences, ...patch };
      if (patch.theme) applyTheme(patch.theme);
      set({ preferences: next });
      persistProfile();
      if (typeof patch.inputGain === "number") {
        void lanvoxApi.setInputGain(patch.inputGain).catch(() => {});
      }
      if (typeof patch.agc === "boolean" || typeof patch.dtx === "boolean") {
        void lanvoxApi.setAudioDspOptions(next.agc, next.dtx).catch(() => {});
      }
      if (typeof patch.inputDevice === "string" || typeof patch.outputDevice === "string") {
        void lanvoxApi
          .selectAudioDevices(
            next.inputDevice === "default" ? null : next.inputDevice,
            next.outputDevice === "default" ? null : next.outputDevice,
          )
          .catch(() => {});
      }
      if (typeof patch.ipv6AssistEnabled === "boolean") {
        void lanvoxApi
          .setIpv6AssistEnabled(patch.ipv6AssistEnabled)
          .then((status) => {
            set({ ipv6AssistStatus: status });
            const activeRoomId = get().dockerServer.activeRoomId;
            if (activeRoomId) {
              void syncRoomIpv6Assist(activeRoomId, patch.ipv6AssistEnabled === true);
            }
          })
          .catch(() => {});
      }
    },
    probeIpv6: async () => {
      try {
        const caps = await lanvoxApi.probeIpv6Capabilities();
        const status = await lanvoxApi.getIpv6AssistStatus();
        set({ ipv6Capabilities: caps, ipv6AssistStatus: status });
      } catch (error) {
        get().notify(`IPv6 探测失败：${describeError(error)}`);
      }
    },
    setSettingsOpen: (settingsOpen, tab) =>
      set((state) => ({ settingsOpen, settingsTab: tab ?? state.settingsTab })),
    setSettingsTab: (settingsTab) => set({ settingsTab }),
    setNetGraphOpen: (netGraphOpen) => {
      set({ netGraphOpen });
      get().setPreferences({ netGraphOpen });
    },
    setVolume: (peerId, volume) => {
      const clamped = Math.min(200, Math.max(0, Math.round(volume)));
      set({ volumes: { ...get().volumes, [peerId]: clamped } });
      void lanvoxApi.setPeerVolume(peerId, clamped).catch(() => {});
    },
    clearError: () => set({ error: null }),
    notify: (notice) => set({ notice }),

    connectDockerServer: async (options) => {
      if (get().dockerBusy) return false;
      set({ dockerBusy: true, error: null });
      try {
        const session = await lanvoxApi.connectDockerServer({
          ...options,
          displayName: get().displayName.trim() || options.username,
        });
        get().setPreferences({ serverUsername: session.account.username, serverUrlDraft: session.serverUrl });
        const current = get().dockerServer;
        const initialRooms = session.simulated
          ? (loadSavedServerRooms(session.serverUrl) ?? session.lobbyRooms.map((item) => normalizeLobbyRoom(item)))
          : session.lobbyRooms.map((item) => normalizeLobbyRoom(item));
        const nextDocker: DockerAssistState = {
          ...current,
          connected: true,
          serverUrl: session.serverUrl,
          token: session.token ?? null,
          tokenExpiresAt: session.expiresAt ?? null,
          account: session.account,
          assistEasyTierRelay: session.assistEasyTierRelay,
          assistTailscaleControlUrl: session.assistTailscaleControlUrl,
          sfuEndpoint: session.sfuEndpoint,
          relayV2Endpoint: session.relayV2Endpoint || null,
          lobbyRooms: initialRooms,
          activeRoomId: null,
          simulated: session.simulated,
        };
        set({ dockerServer: nextDocker });
        if (get().displayName.trim() === "" || get().displayName === "Player One") {
          set({ displayName: session.account.displayName });
          persistProfile();
        }
        persistDocker();
        if (!session.simulated && session.token) openDockerEvents();
        set({
          notice: session.simulated
            ? `已挂载演示服务器（@${session.account.username} · 本地模拟），保留 ${initialRooms.length} 个常驻房间`
            : `已连接真实自建服务器（@${session.account.username} · SSE 实时同步），同步 ${initialRooms.length} 个常驻房间`,
        });
        return true;
      } catch (error) {
        set({ error: `连接自建服务器失败：${describeError(error)}` });
        return false;
      } finally {
        set({ dockerBusy: false });
      }
    },

    disconnectDockerServer: () => {
      const current = get().dockerServer;
      closeDockerEvents();
      if (isLiveDocker(current)) {
        void lanvoxApi.logoutDockerServer(current.serverUrl, current.token).catch(() => {});
      }
      set({
        dockerServer: {
          ...defaultDockerAssist,
          serverUrl: current.serverUrl,
          autoInjectRelay: current.autoInjectRelay,
          sfuFallbackEnabled: current.sfuFallbackEnabled,
        },
        notice: "已安全登出并断开自建 Docker 服务器，切回零服务器直连模式。",
      });
      persistDocker();
    },

    refreshDockerRooms: async () => {
      const ds = get().dockerServer;
      if (!isLiveDocker(ds)) return;
      set({ dockerBusy: true });
      try {
        const rooms = await lanvoxApi.listDockerRooms(ds.serverUrl, ds.token);
        set({
          dockerServer: {
            ...get().dockerServer,
            lobbyRooms: rooms.map((item) => normalizeLobbyRoom(item)),
          },
        });
        persistDocker();
      } catch (error) {
        if (!handleDockerAuthFailure(error)) {
          set({ error: `刷新常驻房间失败：${describeError(error)}` });
        }
      } finally {
        set({ dockerBusy: false });
      }
    },

    updateDockerAssistConfig: (patch) => {
      set({ dockerServer: { ...get().dockerServer, ...patch } });
      persistDocker();
    },

    joinDockerRoom: async (roomId) => {
      const { dockerServer, displayName, snapshot } = get();
      const room = dockerServer.lobbyRooms.find((r) => r.roomId === roomId);
      if (!room) return;
      if (snapshot.connected && dockerServer.activeRoomId === roomId) return;
      const prevRoomId = dockerServer.activeRoomId;
      const nickname = displayName.trim() || dockerServer.account?.displayName || "Player One";
      let extraBootstrapPeers: string[] = [];
      if (isLiveDocker(dockerServer)) {
        try {
          const pool = await lanvoxApi.fetchDockerRoomIpv6Helpers(
            dockerServer.serverUrl,
            dockerServer.token,
            roomId,
          );
          set({ roomIpv6Helpers: pool.helpers });
          extraBootstrapPeers = pool.helpers.flatMap((h) => h.ipv6Urls).slice(0, 8);
        } catch {
          /* proceed with base ticket bootstrap peers */
        }
      }
      await roomAction("join", () =>
        lanvoxApi.joinRoom({
          ticketUri: room.ticketUri,
          displayName: nickname,
          extraBootstrapPeers: extraBootstrapPeers.length > 0 ? extraBootstrapPeers : undefined,
        }),
      );
      if (get().snapshot.connected && get().snapshot.ticket_uri === room.ticketUri) {
        if (prevRoomId && prevRoomId !== roomId) {
          await syncRoomIpv6Assist(prevRoomId, false);
          await markMemberPresence(prevRoomId, false);
        }
        await markMemberPresence(roomId, true);
        void syncRoomIpv6Assist(roomId, get().preferences.ipv6AssistEnabled);
        void syncRoomVoiceAnnouncements(roomId, true);
      }
    },

    createPersistentDockerRoom: async (roomName, mode) => {
      const cleanName = roomName.trim();
      if (!cleanName) return { ok: false, message: "请输入常驻房间名称" };
      const { dockerServer, displayName } = get();
      if (!dockerServer.connected || !dockerServer.account) {
        return { ok: false, message: "请先挂载并登录自建 Docker 服务器" };
      }

      if (isLiveDocker(dockerServer)) {
        set({ dockerBusy: true });
        try {
          const created = await lanvoxApi.createDockerRoom(dockerServer.serverUrl, dockerServer.token, {
            roomName: cleanName,
            mode,
            maxMembers: mode === "docker" ? 24 : 12,
          });
          upsertRoomInState(created);
          set({ notice: `已在自建服务器创建常驻房间「${created.roomName}」` });
          return { ok: true, message: "常驻房间已创建", roomId: created.roomId };
        } catch (error) {
          handleDockerAuthFailure(error);
          return { ok: false, message: describeError(error) };
        } finally {
          set({ dockerBusy: false });
        }
      }

      if (dockerServer.lobbyRooms.some((r) => r.roomName.toLowerCase() === cleanName.toLowerCase())) {
        return { ok: false, message: `已存在同名常驻房间「${cleanName}」` };
      }
      const newId = `room-${Date.now()}`;
      const uname = dockerServer.account.username;
      const created: DockerLobbyRoom = {
        roomId: newId,
        roomName: cleanName,
        mode,
        hostName: uname,
        maxMembers: mode === "docker" ? 24 : 8,
        ticketUri: encodeDemoTicket(cleanName, mode),
        assistedRelay: mode !== "docker" && dockerServer.autoInjectRelay,
        persistent: true,
        members: [
          {
            username: uname,
            displayName: displayName.trim() || dockerServer.account.displayName,
            role: "owner",
            online: false,
            invitedBy: null,
            joinedAt: Date.now(),
          },
        ],
      };
      set({
        dockerServer: {
          ...dockerServer,
          lobbyRooms: [created, ...dockerServer.lobbyRooms].slice(0, 20),
        },
        notice: `已创建并保留常驻房间「${cleanName}」，随时可加入或邀请成员`,
      });
      persistDocker();
      return { ok: true, message: "常驻房间已创建", roomId: newId };
    },

    inviteMemberToDockerRoom: async (roomId, targetUsername) => {
      const clean = targetUsername.trim().replace(/^@+/, "");
      if (!clean) return { ok: false, message: "请输入要邀请的用户名" };
      const { dockerServer } = get();
      if (!dockerServer.connected || !dockerServer.account) {
        return { ok: false, message: "请先挂载并登录自建 Docker 服务器" };
      }
      const room = dockerServer.lobbyRooms.find((r) => r.roomId === roomId);
      if (!room) return { ok: false, message: "未找到目标房间" };

      if (isLiveDocker(dockerServer)) {
        try {
          const updated = await lanvoxApi.inviteDockerRoomMember(
            dockerServer.serverUrl,
            dockerServer.token,
            roomId,
            clean,
          );
          upsertRoomInState(updated);
          set({
            notice: `已由 @${dockerServer.account.username} 邀请 @${clean} 加入「${updated.roomName}」（服务器已持久化）`,
          });
          return { ok: true, message: "邀请已发送" };
        } catch (error) {
          handleDockerAuthFailure(error);
          return { ok: false, message: describeError(error) };
        }
      }

      if (room.members.some((m) => m.username.toLowerCase() === clean.toLowerCase())) {
        return { ok: false, message: `@${clean} 已在该房间的记忆成员列表中` };
      }
      const newMember: DockerRoomMember = {
        username: clean.toLowerCase(),
        displayName: clean,
        role: "member",
        online: false,
        invitedBy: dockerServer.account.username,
        joinedAt: Date.now(),
      };
      const nextRooms = dockerServer.lobbyRooms.map((r) =>
        r.roomId === roomId ? { ...r, members: [...r.members, newMember] } : r,
      );
      set({
        dockerServer: { ...dockerServer, lobbyRooms: nextRooms },
        notice: `已由 @${dockerServer.account.username} 邀请 @${clean} 加入「${room.roomName}」（已记入房间成员）`,
      });
      persistDocker();
      return { ok: true, message: "邀请已发送" };
    },

    removeMemberFromDockerRoom: async (roomId, targetUsername) => {
      const clean = targetUsername.trim().replace(/^@+/, "");
      const { dockerServer } = get();
      if (!dockerServer.connected || !dockerServer.account) {
        return { ok: false, message: "请先挂载并登录自建 Docker 服务器" };
      }
      const room = dockerServer.lobbyRooms.find((r) => r.roomId === roomId);
      if (!room) return { ok: false, message: "未找到目标房间" };

      if (isLiveDocker(dockerServer)) {
        try {
          const updated = await lanvoxApi.removeDockerRoomMember(
            dockerServer.serverUrl,
            dockerServer.token,
            roomId,
            clean,
          );
          upsertRoomInState(updated);
          set({ notice: `已将 @${clean} 移出「${updated.roomName}」成员列表` });
          return { ok: true, message: "已移除成员" };
        } catch (error) {
          handleDockerAuthFailure(error);
          return { ok: false, message: describeError(error) };
        }
      }

      const isSelf = dockerServer.account.username.toLowerCase() === clean.toLowerCase();
      const targetMember = room.members.find((m) => m.username.toLowerCase() === clean.toLowerCase());
      if (!targetMember) return { ok: false, message: "该成员不在列表中" };
      if (targetMember.role === "owner") return { ok: false, message: "房主不能移出自己，请直接移除房间" };
      const callerIsOwner = room.members.some(
        (m) => m.username.toLowerCase() === dockerServer.account!.username.toLowerCase() && m.role === "owner",
      );
      if (!isSelf && !callerIsOwner) return { ok: false, message: "仅房主可以移出其他成员" };

      const nextRooms = dockerServer.lobbyRooms.map((r) =>
        r.roomId === roomId
          ? { ...r, members: r.members.filter((m) => m.username.toLowerCase() !== clean.toLowerCase()) }
          : r,
      );
      set({
        dockerServer: { ...dockerServer, lobbyRooms: nextRooms },
        notice: `已将 @${clean} 移出「${room.roomName}」成员列表`,
      });
      persistDocker();
      return { ok: true, message: "已移除成员" };
    },

    removeDockerRoom: async (roomId) => {
      const { dockerServer } = get();
      const target = dockerServer.lobbyRooms.find((r) => r.roomId === roomId);
      if (!target) return;

      if (isLiveDocker(dockerServer)) {
        set({ dockerBusy: true });
        try {
          await lanvoxApi.deleteDockerRoom(dockerServer.serverUrl, dockerServer.token, roomId);
        } catch (error) {
          if (!handleDockerAuthFailure(error)) {
            set({ error: `移除常驻房间失败：${describeError(error)}` });
          }
          return;
        } finally {
          set({ dockerBusy: false });
        }
      }

      set({
        dockerServer: {
          ...get().dockerServer,
          lobbyRooms: get().dockerServer.lobbyRooms.filter((r) => r.roomId !== roomId),
          activeRoomId: get().dockerServer.activeRoomId === roomId ? null : get().dockerServer.activeRoomId,
        },
        notice: `已移除常驻房间「${target.roomName}」`,
      });
      persistDocker();
    },

    connect: () => {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      let telemetryTimer: ReturnType<typeof setInterval> | undefined;
      let revision = 0;

      const fetchSnapshot = async () => {
        const before = revision;
        const snapshot = await lanvoxApi.getRoomSnapshot();
        if (!disposed && revision === before) accept(snapshot);
      };

      void (async () => {
        try {
          const prefs = get().preferences;
          const [platformInfo, videoCapabilities, ipv6Capabilities, ipv6AssistStatus] = await Promise.all([
            lanvoxApi.getPlatformInfo().catch(() => null),
            lanvoxApi.probeVideoCapabilities().catch(() => null),
            lanvoxApi.probeIpv6Capabilities().catch(() => null),
            lanvoxApi.setIpv6AssistEnabled(prefs.ipv6AssistEnabled).catch(() => null),
            lanvoxApi.setInputGain(prefs.inputGain).catch(() => null),
            lanvoxApi.setAudioDspOptions(prefs.agc, prefs.dtx).catch(() => null),
            lanvoxApi
              .selectAudioDevices(
                prefs.inputDevice === "default" ? null : prefs.inputDevice,
                prefs.outputDevice === "default" ? null : prefs.outputDevice,
              )
              .catch(() => null),
          ]);
          if (!disposed) {
            if (platformInfo) set({ platformInfo });
            if (videoCapabilities) set({ videoCapabilities });
            if (ipv6Capabilities) set({ ipv6Capabilities });
            if (ipv6AssistStatus) set({ ipv6AssistStatus });
          }

          const stop = await lanvoxApi.subscribe((snapshot) => {
            if (!disposed) {
              revision += 1;
              accept(snapshot);
            }
          });
          if (disposed) {
            stop();
            return;
          }
          unlisten = stop;
          await fetchSnapshot();
          if (!disposed) await get().setAudio({ noiseSuppression: prefs.noiseSuppression });

          // Revalidate saved live Docker server session if present
          const saved = get().dockerServer;
          if (!disposed && isLiveDocker(saved)) {
            try {
              const verified = await lanvoxApi.fetchDockerMe(saved.serverUrl, saved.token);
              if (!disposed) {
                set({
                  dockerServer: {
                    ...get().dockerServer,
                    connected: true,
                    account: verified.account,
                    assistEasyTierRelay: verified.assistEasyTierRelay,
                    assistTailscaleControlUrl: verified.assistTailscaleControlUrl,
                    sfuEndpoint: verified.sfuEndpoint,
                    relayV2Endpoint: verified.relayV2Endpoint || null,
                    lobbyRooms: verified.lobbyRooms.map((item) => normalizeLobbyRoom(item)),
                    simulated: false,
                  },
                });
                persistDocker();
                openDockerEvents();
              }
            } catch (error) {
              if (!disposed) handleDockerAuthFailure(error);
            }
          }

          if (isTauri && !disposed) {
            telemetryTimer = setInterval(() => {
              if (disposed) return;
              void lanvoxApi
                .getAudioTelemetry()
                .then((audioTelemetry) => {
                  if (!disposed) set({ audioTelemetry });
                })
                .catch(() => {});
              if (get().snapshot.connected) {
                void lanvoxApi
                  .listRemoteVideoPeers()
                  .then((remoteVideoPeers) => {
                    if (!disposed) set({ remoteVideoPeers });
                  })
                  .catch(() => {});
              }
            }, 600);
          }
        } catch (error) {
          if (!disposed) set({ error: `无法同步引擎：${describeError(error)}`, initialized: true });
        }
      })();
      return () => {
        disposed = true;
        unlisten?.();
        closeDockerEvents();
        if (telemetryTimer) clearInterval(telemetryTimer);
      };
    },

    refresh: async () => {
      try {
        accept(await lanvoxApi.getRoomSnapshot());
        set({ error: null });
      } catch (error) {
        set({ error: describeError(error) });
      }
    },

    createRoom: async (options) => {
      const hosted = get().dockerServer;
      if (options.mode === "docker") {
        if (!isLiveDocker(hosted) || !hosted.relayV2Endpoint) {
          set({ error: "创建中继房间需要先登录已启用加密中继的自建服务器；已有房间可使用邀请码加入" });
          return;
        }
        let created: DockerLobbyRoom | null = null;
        await roomAction("create", async () => {
          // The relay admits only provisioned rooms. Use the server's exact
          // ticket before opening any media or replacing the current room.
          const room = await lanvoxApi.createDockerRoom(hosted.serverUrl, hosted.token, {
            roomName: options.roomName, mode: "docker", maxMembers: 24,
          });
          created = room;
          upsertRoomInState(room);
          return lanvoxApi.joinRoom({ ticketUri: room.ticketUri, displayName: options.displayName });
        });
        const joined = created as DockerLobbyRoom | null;
        if (joined && get().snapshot.connected && get().snapshot.ticket_uri === joined.ticketUri) {
          if (hosted.activeRoomId && hosted.activeRoomId !== joined.roomId) {
            await markMemberPresence(hosted.activeRoomId, false);
          }
          await markMemberPresence(joined.roomId, true);
          void syncRoomVoiceAnnouncements(joined.roomId, true);
        }
        return;
      }
      const prevRoomId = get().dockerServer.activeRoomId;
      await roomAction("create", () => lanvoxApi.createRoom(options));
      const { snapshot, dockerServer, displayName } = get();
      if (snapshot.connected && snapshot.ticket_uri && dockerServer.connected && dockerServer.account) {
        if (prevRoomId) await markMemberPresence(prevRoomId, false);
        const existing = dockerServer.lobbyRooms.find((r) => r.roomName === options.roomName);

        if (isLiveDocker(dockerServer)) {
          if (existing) {
            await markMemberPresence(existing.roomId, true);
            void syncRoomIpv6Assist(existing.roomId, get().preferences.ipv6AssistEnabled);
            void syncRoomVoiceAnnouncements(existing.roomId, true);
          } else {
            try {
              const created = await lanvoxApi.createDockerRoom(dockerServer.serverUrl, dockerServer.token, {
                roomName: options.roomName,
                mode: options.mode,
                maxMembers: 12,
              });
              upsertRoomInState(created, created.roomId);
              await markMemberPresence(created.roomId, true);
              void syncRoomIpv6Assist(created.roomId, get().preferences.ipv6AssistEnabled);
              void syncRoomVoiceAnnouncements(created.roomId, true);
            } catch (error) {
              handleDockerAuthFailure(error);
            }
          }
          return;
        }

        const uname = dockerServer.account.username;
        if (existing) {
          const updated = dockerServer.lobbyRooms.map((r) =>
            r.roomId === existing.roomId
              ? {
                  ...r,
                  mode: options.mode,
                  ticketUri: snapshot.ticket_uri!,
                  assistedRelay: options.mode !== "docker" && dockerServer.autoInjectRelay,
                }
              : r,
          );
          set({ dockerServer: { ...dockerServer, lobbyRooms: updated } });
          await markMemberPresence(existing.roomId, true);
        } else {
          const newId = `room-${Date.now()}`;
          const createdRoom: DockerLobbyRoom = {
            roomId: newId,
            roomName: options.roomName,
            mode: options.mode,
            hostName: uname,
            maxMembers: 8,
            ticketUri: snapshot.ticket_uri,
            assistedRelay: dockerServer.autoInjectRelay,
            persistent: true,
            members: [
              {
                username: uname,
                displayName: displayName.trim() || dockerServer.account.displayName,
                role: "owner",
                online: true,
                invitedBy: null,
                joinedAt: Date.now(),
              },
            ],
          };
          set({
            dockerServer: {
              ...dockerServer,
              lobbyRooms: [createdRoom, ...dockerServer.lobbyRooms].slice(0, 20),
              activeRoomId: newId,
            },
          });
          persistDocker();
        }
      }
    },

    joinRoom: async (options) => {
      const prevRoomId = get().dockerServer.activeRoomId;
      await roomAction("join", () => lanvoxApi.joinRoom(options));
      const { snapshot, dockerServer } = get();
      if (snapshot.connected && dockerServer.connected && dockerServer.account) {
        const matched = dockerServer.lobbyRooms.find(
          (r) => r.ticketUri === options.ticketUri || (snapshot.room_name && r.roomName === snapshot.room_name),
        );
        if (prevRoomId && prevRoomId !== matched?.roomId) {
          await syncRoomIpv6Assist(prevRoomId, false);
          await markMemberPresence(prevRoomId, false);
        }
        if (matched) {
          await markMemberPresence(matched.roomId, true);
          void syncRoomIpv6Assist(matched.roomId, get().preferences.ipv6AssistEnabled);
          void syncRoomVoiceAnnouncements(matched.roomId, true);
        } else if (!isLiveDocker(dockerServer) && snapshot.room_name && snapshot.ticket_uri) {
          const newId = `room-${Date.now()}`;
          const remembered: DockerLobbyRoom = {
            roomId: newId,
            roomName: snapshot.room_name,
            mode: snapshot.mode,
            hostName: "外部房主",
            maxMembers: 8,
            ticketUri: snapshot.ticket_uri,
            assistedRelay: snapshot.mode !== "docker" && dockerServer.autoInjectRelay,
            persistent: true,
            members: [
              {
                username: dockerServer.account.username,
                displayName: options.displayName,
                role: "member",
                online: true,
                invitedBy: null,
                joinedAt: Date.now(),
              },
            ],
          };
          set({
            dockerServer: {
              ...dockerServer,
              lobbyRooms: [remembered, ...dockerServer.lobbyRooms].slice(0, 20),
              activeRoomId: newId,
            },
          });
          persistDocker();
        }
      }
    },

    leaveRoom: async () => {
      const activeId = get().dockerServer.activeRoomId;
      if (activeId) await syncRoomIpv6Assist(activeId, false);
      await roomAction("leave", () => lanvoxApi.leaveRoom());
      if (!get().snapshot.connected) {
        if (activeId) await markMemberPresence(activeId, false);
        set({ volumes: {}, roomIpv6Helpers: [], remoteVideoPeers: [] });
      }
    },

    setAudio: (patch) => {
      set((state) => ({ audioPending: state.audioPending + 1 }));
      const operation = audioQueue.then(async () => {
        const snapshot = get().snapshot;
        let muted = patch.muted ?? snapshot.muted;
        const deafened = patch.deafened ?? snapshot.deafened;
        if (patch.deafened === true && !snapshot.deafened) mutedBeforeDeafen = snapshot.muted;
        if (patch.deafened === false && snapshot.deafened && patch.muted === undefined) muted = mutedBeforeDeafen;
        if (patch.deafened === true) set({ pttPressed: false });
        if (get().pttEnabled) muted = !get().pttPressed;
        if (deafened) muted = true;
        try {
          accept(
            await lanvoxApi.updateAudioState({
              muted,
              deafened,
              noiseSuppression: patch.noiseSuppression ?? snapshot.noise_suppression,
            }),
          );
          if (patch.noiseSuppression) get().setPreferences({ noiseSuppression: patch.noiseSuppression });
        } catch (error) {
          set({ error: `音频设置失败：${describeError(error)}` });
        } finally {
          set((state) => ({ audioPending: Math.max(0, state.audioPending - 1) }));
        }
      });
      audioQueue = operation;
      return operation;
    },

    setPtt: async (pttEnabled) => {
      if (pttEnabled) mutedBeforePtt = get().snapshot.muted;
      set({ pttEnabled, pttPressed: false });
      get().setPreferences({ pttEnabled });
      await get().setAudio({ muted: pttEnabled ? true : mutedBeforePtt });
    },

    pressPtt: (pttPressed) => {
      const state = get();
      if (!state.pttEnabled || state.pttPressed === pttPressed) return;
      if (pttPressed && (state.busy || !state.snapshot.connected || state.snapshot.deafened || state.settingsOpen)) return;
      set({ pttPressed });
      void state.setAudio({ muted: !pttPressed });
    },
  };
});

export function usePreference<K extends keyof Preferences>(key: K): [Preferences[K], (value: Preferences[K]) => void] {
  const value = useLanVoxStore((state) => state.preferences[key]);
  return [value, (next) => useLanVoxStore.getState().setPreferences({ [key]: next })];
}
