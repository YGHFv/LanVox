import { create } from "zustand";
import {
  emptySnapshot,
  lanvoxApi,
  type AudioState,
  type CreateRoomOptions,
  type DockerAccount,
  type DockerLobbyRoom,
  type DockerServerConnectOptions,
  type JoinRoomOptions,
  type RoomSnapshot,
} from "../lib/lanvoxApi";

export type SettingsTab = "audio" | "server" | "security" | "overlay";

export interface DockerAssistState {
  connected: boolean;
  serverUrl: string;
  account: DockerAccount | null;
  assistEasyTierRelay: string | null;
  assistTailscaleControlUrl: string | null;
  sfuEndpoint: string | null;
  autoInjectRelay: boolean;
  sfuFallbackEnabled: boolean;
  lobbyRooms: DockerLobbyRoom[];
  simulated: boolean;
}

const defaultDockerAssist: DockerAssistState = {
  connected: false,
  serverUrl: "https://voice.myguild.gg:8443",
  account: null,
  assistEasyTierRelay: null,
  assistTailscaleControlUrl: null,
  sfuEndpoint: null,
  autoInjectRelay: true,
  sfuFallbackEnabled: true,
  lobbyRooms: [],
  simulated: false,
};

function savedDockerAssist(): DockerAssistState {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem("lanvox:docker:v1") ?? "null");
    if (typeof raw !== "object" || raw === null) return defaultDockerAssist;
    const data = raw as Partial<DockerAssistState>;
    return {
      ...defaultDockerAssist,
      ...data,
      lobbyRooms: Array.isArray(data.lobbyRooms) ? data.lobbyRooms : [],
    };
  } catch {
    return defaultDockerAssist;
  }
}

export interface Preferences {
  inputDevice: string;
  outputDevice: string;
  inputGain: number;
  aec: boolean;
  agc: boolean;
  fec: boolean;
  dtx: boolean;
  overlay: boolean;
  resolution: "1080p" | "1440p";
  fps: "60" | "120";
  codec: "AV1" | "HEVC" | "H.264";
  loopback: "process" | "exclude";
}

const defaultPreferences: Preferences = {
  inputDevice: "default", outputDevice: "default", inputGain: 100,
  aec: true, agc: true, fec: true, dtx: true, overlay: false,
  resolution: "1080p", fps: "60", codec: "AV1", loopback: "process",
};

function savedProfile(): { displayName: string; preferences: Preferences } {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem("lanvox:preferences:v1") ?? "null");
    if (typeof raw !== "object" || raw === null) throw new Error("No saved preferences");
    const profile = raw as { displayName?: unknown; preferences?: Partial<Preferences> };
    return {
      displayName: typeof profile.displayName === "string" ? profile.displayName.slice(0, 32) : "Player One",
      preferences: { ...defaultPreferences, ...profile.preferences },
    };
  } catch {
    return { displayName: "Player One", preferences: defaultPreferences };
  }
}

interface LanVoxStore {
  snapshot: RoomSnapshot;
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
  updateDockerAssistConfig: (patch: Partial<Pick<DockerAssistState, "serverUrl" | "autoInjectRelay" | "sfuFallbackEnabled">>) => void;
  createRoom: (options: CreateRoomOptions) => Promise<void>;
  joinRoom: (options: JoinRoomOptions) => Promise<void>;
  leaveRoom: () => Promise<void>;
  setAudio: (patch: Partial<AudioState>) => Promise<void>;
  setPtt: (enabled: boolean) => Promise<void>;
  pressPtt: (pressed: boolean) => void;
}

const profile = savedProfile();
const initialDocker = savedDockerAssist();
let audioQueue: Promise<void> = Promise.resolve();
let mutedBeforeDeafen = false;
let mutedBeforePtt = false;

export function describeError(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === "string") return error;
  try { return JSON.stringify(error); } catch { return "发生未知错误，请重试。"; }
}

export const useLanVoxStore = create<LanVoxStore>((set, get) => {
  const accept = (snapshot: RoomSnapshot) => {
    set({ snapshot: { ...snapshot, logs: snapshot.logs.slice(-300) }, initialized: true });
  };
  const persistProfile = () => {
    try {
      const { displayName, preferences } = get();
      localStorage.setItem("lanvox:preferences:v1", JSON.stringify({ displayName, preferences }));
    } catch { /* Restricted WebViews may not offer persistent storage. */ }
  };
  const persistDocker = () => {
    try {
      localStorage.setItem("lanvox:docker:v1", JSON.stringify(get().dockerServer));
    } catch { /* Ignore storage quota/restriction errors. */ }
  };
  const roomAction = async (busy: "create" | "join" | "leave", action: () => Promise<RoomSnapshot>) => {
    if (get().busy) return;
    set({ busy, error: null });
    try {
      get().pressPtt(false);
      await audioQueue;
      const snapshot = await action();
      accept(snapshot);
      // A new native room can reset audio defaults; never enter it with an open idle PTT mic.
      if (snapshot.connected && get().pttEnabled) await get().setAudio({ muted: true });
    }
    catch (error) { set({ error: describeError(error) }); }
    finally { set({ busy: null }); }
  };
  return {
    snapshot: emptySnapshot(), displayName: profile.displayName, preferences: profile.preferences,
    dockerServer: initialDocker, dockerBusy: false,
    initialized: false, busy: null, audioPending: 0, error: null, notice: null,
    settingsOpen: false, settingsTab: "audio", netGraphOpen: true, pttEnabled: false, pttPressed: false, volumes: {},
    setDisplayName: (displayName) => { set({ displayName }); persistProfile(); },
    setPreferences: (patch) => { set({ preferences: { ...get().preferences, ...patch } }); persistProfile(); },
    setSettingsOpen: (settingsOpen, tab) => set((state) => ({ settingsOpen, settingsTab: tab ?? state.settingsTab })),
    setSettingsTab: (settingsTab) => set({ settingsTab }),
    setNetGraphOpen: (netGraphOpen) => set({ netGraphOpen }),
    setVolume: (peerId, volume) => set({ volumes: { ...get().volumes, [peerId]: Math.min(200, Math.max(0, volume)) } }),
    clearError: () => set({ error: null }),
    notify: (notice) => set({ notice }),
    connectDockerServer: async (options) => {
      if (get().dockerBusy) return false;
      set({ dockerBusy: true, error: null });
      try {
        const session = await lanvoxApi.connectDockerServer(options);
        const current = get().dockerServer;
        const nextDocker: DockerAssistState = {
          ...current,
          connected: true,
          serverUrl: session.serverUrl,
          account: session.account,
          assistEasyTierRelay: session.assistEasyTierRelay,
          assistTailscaleControlUrl: session.assistTailscaleControlUrl,
          sfuEndpoint: session.sfuEndpoint,
          lobbyRooms: session.lobbyRooms,
          simulated: session.simulated,
        };
        set({ dockerServer: nextDocker });
        if (get().displayName.trim() === "" || get().displayName === "Player One") {
          set({ displayName: session.account.displayName });
          persistProfile();
        }
        persistDocker();
        set({ notice: `已挂载自建 Docker 协同服（@${session.account.username}），可与 EasyTier / Tailscale 共存` });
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
      set({
        dockerServer: {
          ...defaultDockerAssist,
          serverUrl: current.serverUrl,
          autoInjectRelay: current.autoInjectRelay,
          sfuFallbackEnabled: current.sfuFallbackEnabled,
        },
        notice: "已断开自建 Docker 服务器，已切换回零服务器直连模式。",
      });
      persistDocker();
    },
    updateDockerAssistConfig: (patch) => {
      set({ dockerServer: { ...get().dockerServer, ...patch } });
      persistDocker();
    },
    connect: () => {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      let revision = 0;
      const fetchSnapshot = async () => {
        const before = revision;
        const snapshot = await lanvoxApi.getRoomSnapshot();
        if (!disposed && revision === before) accept(snapshot);
      };
      // Subscribe before fetching to avoid losing an event between initial fetch and listen.
      void (async () => {
        try {
          const stop = await lanvoxApi.subscribe((snapshot) => {
            if (!disposed) { revision += 1; accept(snapshot); }
          });
          if (disposed) { stop(); return; }
          unlisten = stop;
          await fetchSnapshot();
        } catch (error) {
          if (!disposed) set({ error: `无法同步引擎：${describeError(error)}`, initialized: true });
        }
      })();
      return () => { disposed = true; unlisten?.(); };
    },
    refresh: async () => {
      try { accept(await lanvoxApi.getRoomSnapshot()); set({ error: null }); }
      catch (error) { set({ error: describeError(error) }); }
    },
    createRoom: async (options) => {
      await roomAction("create", () => lanvoxApi.createRoom(options));
      const { snapshot, dockerServer, displayName } = get();
      if (snapshot.connected && snapshot.ticket_uri && dockerServer.connected) {
        const createdRoom: DockerLobbyRoom = {
          roomId: `room-${Date.now()}`,
          roomName: options.roomName,
          mode: options.mode,
          hostName: dockerServer.account?.username ?? displayName,
          memberCount: 1,
          maxMembers: options.mode === "docker" ? 24 : 8,
          ticketUri: snapshot.ticket_uri,
          assistedRelay: options.mode !== "docker" && dockerServer.autoInjectRelay,
        };
        const rest = dockerServer.lobbyRooms.filter((room) => room.roomName !== options.roomName);
        set({ dockerServer: { ...dockerServer, lobbyRooms: [createdRoom, ...rest].slice(0, 8) } });
        persistDocker();
      }
    },
    joinRoom: (options) => roomAction("join", () => lanvoxApi.joinRoom(options)),
    leaveRoom: async () => {
      await roomAction("leave", () => lanvoxApi.leaveRoom());
      if (!get().snapshot.connected) set({ volumes: {} });
    },
    setAudio: (patch) => {
      set((state) => ({ audioPending: state.audioPending + 1 }));
      // Serialize updates so a quick PTT release cannot overtake its press.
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
          accept(await lanvoxApi.updateAudioState({
            muted, deafened, noiseSuppression: patch.noiseSuppression ?? snapshot.noise_suppression,
          }));
        } catch (error) { set({ error: `音频设置失败：${describeError(error)}` }); }
        finally { set((state) => ({ audioPending: Math.max(0, state.audioPending - 1) })); }
      });
      audioQueue = operation;
      return operation;
    },
    setPtt: async (pttEnabled) => {
      if (pttEnabled) mutedBeforePtt = get().snapshot.muted;
      set({ pttEnabled, pttPressed: false });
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
