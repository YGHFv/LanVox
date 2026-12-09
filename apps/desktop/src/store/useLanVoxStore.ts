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
  type EasyTierNodeGroup,
  type Ipv6AssistStatus,
  type Ipv6Capabilities,
  type JoinRoomOptions,
  type NetworkMode,
  type PlatformInfo,
  type RemotePeerVideoStats,
  type RoomSnapshot,
  type RoomVoiceStatus,
  type VoiceCodecStatus,
  type VideoCapabilities,
  normalizePeerMemberState,
} from "../lib/lanvoxApi";
import { selectedMediaPath } from "../lib/mediaPath";
import { closedPttStatus, olderPttRevision, type PttConfig, type PttStatus } from "../lib/ptt";
import type { DockerEventsState } from "../lib/dockerEvents";
import {
  captureDockerCache, publicDockerCache, serializeCredentialOperation,
  isRememberedDockerCredential, validDockerCredential, vaultErrorMessage,
  type StoredDockerCredentialV2,
} from "../lib/credentialCache";

import {
  defaultPreferences,
  createPreferencesExport,
  parsePreferencesImport,
  readCachedProfile,
  persistentPreferencesProfile,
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
  assistEasyTierNodes: string[];
  easyTierNodeGroups: EasyTierNodeGroup[];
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
  assistEasyTierNodes: [],
  easyTierNodeGroups: [],
  assistTailscaleControlUrl: null,
  sfuEndpoint: null,
  relayV2Endpoint: null,
  autoInjectRelay: true,
  sfuFallbackEnabled: true,
  lobbyRooms: [],
  activeRoomId: null,
  simulated: false,
};

function resolveAssistEasyTierNodes(session: {
  assistEasyTierRelay?: string | null;
  assistEasyTierNodes?: string[] | null;
}): string[] {
  if (Array.isArray(session.assistEasyTierNodes) && session.assistEasyTierNodes.length > 0) {
    return Array.from(new Set(session.assistEasyTierNodes.map((v) => v.trim()).filter(Boolean)));
  }
  return session.assistEasyTierRelay?.trim() ? [session.assistEasyTierRelay.trim()] : [];
}

function resolveEasyTierNodeGroups(session: {
  easyTierNodeGroups?: EasyTierNodeGroup[] | null;
}): EasyTierNodeGroup[] {
  return Array.isArray(session.easyTierNodeGroups) ? session.easyTierNodeGroups : [];
}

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

function savedProfile(): PreferencesProfile {
  try {
    return readCachedProfile(localStorage.getItem("lanvox:preferences:v1"));
  } catch {
    return { displayName: "Player One", preferences: { ...defaultPreferences } };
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
  voiceCodecs: VoiceCodecStatus[];
  voiceLifecycle: RoomVoiceStatus | null;
  voicePending: boolean;
  voiceError: string | null;
  displayName: string;
  preferences: Preferences;
  dockerServer: DockerAssistState;
  dockerBusy: boolean;
  dockerEventsState: DockerEventsState | null;
  dockerStorageStatus: string;
  dockerCacheWarning: boolean;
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
  pttStatus: PttStatus | null;
  pttPending: boolean;
  applyPtt: () => Promise<void>;
  volumes: Record<string, number>;
  setDisplayName: (name: string) => void;
  setPreferences: (patch: Partial<Preferences>) => void;
  exportPreferences: () => string;
  importPreferences: (text: string) => Promise<void>;
  resetPreferences: () => Promise<void>;
  undoPreferences: () => Promise<void>;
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
  startVoice: () => Promise<void>;
  connectDockerServer: (options: DockerServerConnectOptions) => Promise<boolean>;
  disconnectDockerServer: () => Promise<void>;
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
let profileCleanupFailed = false;
if (typeof location === "undefined" || !new URLSearchParams(location.search).has("viewer")) {
  try { localStorage.setItem("lanvox:preferences:v1", JSON.stringify(persistentPreferencesProfile(profile))); }
  catch { profileCleanupFailed = true; }
}
const capturedDocker = typeof location !== "undefined" && new URLSearchParams(location.search).has("viewer")
  ? { publicCache: publicDockerCache({}), legacy: null, cleanupFailed: false }
  : captureDockerCache();
const initialDocker: DockerAssistState = { ...defaultDockerAssist, ...capturedDocker.publicCache,
  serverUrl: capturedDocker.publicCache.serverUrl || defaultDockerAssist.serverUrl };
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
  let pttSerial = 0;
  let pttStatusSerial = 0;
  let pttApply: Promise<void> | null = null;
  let pttPoll: Promise<void> | null = null;
  let manualMuted = false;
  let appliedPtt: PttConfig | null = null;
  const pttConfig = (): PttConfig => ({ enabled: get().pttEnabled, scope: get().preferences.pttScope, key: get().preferences.pttKey });
  const acceptPtt = (status: PttStatus) => {
    const current = get().pttStatus;
    if (current && olderPttRevision(status.revision, current.revision)) return;
    manualMuted = status.manual_muted;
    set({ pttStatus: status, ...(get().preferences.pttScope === "windows_global" ? { pttPressed: status.enabled && status.hold === "held" && !status.effective_muted } : {}) });
  };
  const refreshPtt = () => {
    if (pttPoll || get().pttPending) return;
    const serial = pttSerial;
    const statusSerial = pttStatusSerial;
    const config = pttConfig();
    const poll = lanvoxApi.getPttStatus(config).then((status) => {
      if (serial === pttSerial && statusSerial === pttStatusSerial && !get().pttPending &&
          status.enabled === config.enabled && status.scope === config.scope && status.requested_key === config.key) acceptPtt(status);
    }).catch(() => {
      if (serial === pttSerial && statusSerial === pttStatusSerial) set({ pttStatus: null, ...(get().preferences.pttScope === "windows_global" ? { pttPressed: false } : {}) });
    }).finally(() => { if (pttPoll === poll) pttPoll = null; });
    pttPoll = poll;
  };
  const ensurePtt = async () => {
    if (!get().pttStatus && !pttApply) await get().applyPtt();
    while (pttApply) await pttApply;
    if (!get().pttStatus || ["invalid_status", "configure_failed"].includes(get().pttStatus?.reason ?? "")) throw new Error("发言设置尚未由原生引擎确认，请在设置中重试。");
  };
  // Presentation fences only: native Rust/Kotlin own the operation and cleanup.
  let voiceEpoch = 0;
  let voiceQuerySerial = 0;
  let voiceFence: RoomVoiceStatus | null = null;
  let voicePoll: { epoch: number; promise: Promise<void> } | null = null;
  let codecPoll: { epoch: number; promise: Promise<void> } | null = null;
  const invalidateVoice = () => {
    ++voiceEpoch;
    ++voiceQuerySerial;
    voiceFence = null;
    voicePoll = null;
    codecPoll = null;
    set({ voiceLifecycle: null, voicePending: false, voiceError: null, voiceCodecs: [] });
  };
  const refreshVoiceCodecs = (): Promise<void> => {
    if (!get().snapshot.connected || get().busy) return Promise.resolve();
    if (codecPoll?.epoch === voiceEpoch) return codecPoll.promise;
    const epoch = voiceEpoch;
    const promise: Promise<void> = lanvoxApi.getVoiceCodecStatus().then((voiceCodecs) => {
      if (epoch !== voiceEpoch || !get().snapshot.connected || get().busy) return;
      const peers = new Set(get().snapshot.peers.map((peer) => peer.peer_id));
      set({ voiceCodecs: voiceCodecs.filter((codec) => peers.has(codec.peer_id)) });
    }).catch(() => {
      // Old backends do not expose this read-only command. Never invent a codec.
      if (epoch === voiceEpoch) set({ voiceCodecs: [] });
    }).finally(() => {
      if (codecPoll?.promise === promise) codecPoll = null;
    });
    codecPoll = { epoch, promise };
    return promise;
  };
  const refreshVoiceLifecycle = (): Promise<void> => {
    if (!get().snapshot.connected || get().platformInfo?.os !== "android") return Promise.resolve();
    if (voicePoll?.epoch === voiceEpoch) return voicePoll.promise;
    const epoch = voiceEpoch;
    const query = ++voiceQuerySerial;
    const promise: Promise<void> = lanvoxApi.getRoomVoiceStatus().then((status) => {
      if (epoch !== voiceEpoch || query !== voiceQuerySerial || !get().snapshot.connected) return;
      const previous = voiceFence;
      if (previous && status) {
        const older = status.operation.length < previous.operation.length ||
          (status.operation.length === previous.operation.length && status.operation < previous.operation);
        if (older || (status.operation === previous.operation && status.generation !== previous.generation)) return;
        // Interrupted leases cannot become running again. A resume needs a new operation.
        const terminal = ["interrupted", "stopped", "failed"];
        if (status.operation === previous.operation && terminal.includes(previous.phase) && !terminal.includes(status.phase)) return;
      }
      if (status) voiceFence = status;
      set({ voiceLifecycle: status });
    }).catch(() => {
      if (epoch === voiceEpoch && query === voiceQuerySerial) set({ voiceLifecycle: null });
    }).finally(() => {
      if (voicePoll?.promise === promise) voicePoll = null;
    });
    voicePoll = { epoch, promise };
    return promise;
  };
  const replaceProfile = async (next: PreferencesProfile, allowUndo = true) => {
    const current = get();
    if (current.snapshot.connected || current.busy || current.dockerBusy || current.audioPending) {
      throw new Error("请先退出房间并等待当前操作完成，再导入或重置配置。");
    }
    // Persist first: quota/privacy-mode errors must not leave a half-applied profile.
    try { localStorage.setItem("lanvox:preferences:v1", JSON.stringify(persistentPreferencesProfile(next))); }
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
    await ensurePtt();
    await get().setAudio({ noiseSuppression: next.preferences.noiseSuppression });
  };
  const accept = (snapshot: RoomSnapshot) => {
    if ((!snapshot.connected && get().snapshot.connected) ||
        (snapshot.connected && get().snapshot.connected && snapshot.ticket_uri !== get().snapshot.ticket_uri)) invalidateVoice();
    set({ snapshot: {
      ...snapshot, selected_media_path: selectedMediaPath(snapshot),
      peers: snapshot.peers.map(normalizePeerMemberState), logs: snapshot.logs.slice(-300),
    }, voiceCodecs: get().voiceCodecs.filter((codec) => snapshot.connected && snapshot.peers.some((peer) => peer.peer_id === codec.peer_id)), initialized: true });
  };
  const persistProfile = () => {
    try {
      const { displayName, preferences } = get();
      localStorage.setItem("lanvox:preferences:v1", JSON.stringify(persistentPreferencesProfile({ displayName, preferences })));
    } catch {
      set({ dockerCacheWarning: true });
    }
  };
  const persistDocker = () => {
    try {
      localStorage.setItem("lanvox:docker:v1", JSON.stringify(publicDockerCache({ ...get().dockerServer, restoreAllowed })));
    } catch {
      set({ dockerCacheWarning: true });
    }
  };
  let dockerGeneration = 0;
  let roomSyncGeneration = 0;
  let eventsGeneration = 0;
  let stopEventResync: (() => void) | null = null;
  let restoreAllowed = capturedDocker.publicCache.restoreAllowed;
  let restoreStarted = false;
  let vaultSupported: boolean | null = null;
  // Login secrets belong to this closure, never the public Zustand state or
  // preference export. Only a verified native read or successful save sets it.
  let rememberedCredential: StoredDockerCredentialV2 | null = null;
  let lastAutomaticLoginAt: number | null = null;
  const stamp = () => ({ generation: dockerGeneration, token: get().dockerServer.token, serverUrl: get().dockerServer.serverUrl });
  type Stamp = ReturnType<typeof stamp>;
  const isDockerCurrent = (expected: Stamp) => expected.generation === dockerGeneration
    && expected.token === get().dockerServer.token && expected.serverUrl === get().dockerServer.serverUrl;
  const staleResult = { ok: false, message: "账户会话已改变，请重试。" };
  const clearAuthorization = (preserveRemembered = false) => {
    ++dockerGeneration;
    ++roomSyncGeneration;
    if (!preserveRemembered) {
      restoreAllowed = false;
      rememberedCredential = null;
    }
    closeDockerEvents();
    if (profileSyncTimer) clearTimeout(profileSyncTimer);
    const previous = get().dockerServer;
    set({ dockerServer: { ...defaultDockerAssist, ...publicDockerCache(previous), serverUrl: previous.serverUrl },
      dockerBusy: false, roomIpv6Helpers: [] });
    persistDocker();
    return previous;
  };
  const deleteCredential = () => serializeCredentialOperation(async () => {
    if (isTauri && vaultSupported !== false) await lanvoxApi.deleteDockerCredential();
  });
  const activate = (session: Awaited<ReturnType<typeof lanvoxApi.fetchDockerMe>>, token: string | null, expiresAt: number | null) => {
    const assistEasyTierNodes = resolveAssistEasyTierNodes(session);
    const easyTierNodeGroups = resolveEasyTierNodeGroups(session);
    set({ dockerServer: {
      ...get().dockerServer, connected: true, serverUrl: session.serverUrl,
      token, tokenExpiresAt: expiresAt, account: session.account,
      assistEasyTierRelay: session.assistEasyTierRelay || assistEasyTierNodes[0] || null,
      assistEasyTierNodes,
      easyTierNodeGroups,
      assistTailscaleControlUrl: session.assistTailscaleControlUrl,
      sfuEndpoint: session.sfuEndpoint, relayV2Endpoint: session.relayV2Endpoint || null,
      lobbyRooms: session.lobbyRooms.map(normalizeLobbyRoom), activeRoomId: null, simulated: session.simulated,
    } });
    persistDocker();
    if (!session.simulated && token) openDockerEvents();
  };
  const restoreWithPassword = async (saved: StoredDockerCredentialV2, expected: Stamp) => {
    lastAutomaticLoginAt = Date.now();
    const login = await lanvoxApi.connectDockerServer({
      serverUrl: saved.serverUrl,
      username: saved.username,
      password: saved.password,
      mode: "login",
    });
    const revokeLogin = () => {
      if (typeof login.token === "string" && login.token && !login.simulated) {
        void lanvoxApi.logoutDockerServer(saved.serverUrl, login.token).catch(() => {});
      }
    };
    if (!isDockerCurrent(expected)) {
      revokeLogin();
      return;
    }
    if (login.simulated || !login.token || !login.expiresAt || login.expiresAt <= Date.now()) {
      revokeLogin();
      throw new Error("remembered_login_invalid");
    }
    const refreshedCredential = validDockerCredential({
      schema: 2,
      serverUrl: saved.serverUrl,
      username: saved.username,
      password: saved.password,
      token: login.token,
      expiresAt: login.expiresAt,
    });
    if (!refreshedCredential || refreshedCredential.schema !== 2) {
      revokeLogin();
      throw new Error("remembered_login_invalid");
    }
    let verified: Awaited<ReturnType<typeof lanvoxApi.fetchDockerMe>>;
    try {
      verified = await lanvoxApi.fetchDockerMe(saved.serverUrl, login.token);
    } catch (error) {
      // POST /login already allocated a bearer. Failed validation must not
      // leave that otherwise-live session unowned until the server TTL.
      revokeLogin();
      throw error;
    }
    if (!isDockerCurrent(expected)) {
      revokeLogin();
      return;
    }
    if (login.expiresAt <= Date.now()) {
      revokeLogin();
      throw new Error("remembered_login_expired");
    }
    try {
      await serializeCredentialOperation(() => lanvoxApi.saveDockerCredential(refreshedCredential));
      if (!isDockerCurrent(expected)) {
        revokeLogin();
        return;
      }
      restoreAllowed = true;
      rememberedCredential = refreshedCredential;
      activate(verified, login.token, login.expiresAt);
      set({ dockerStorageStatus: "已使用系统安全存储中的账号凭据登录并校验，自动登录已更新。" });
    } catch (error) {
      if (!isDockerCurrent(expected)) {
        revokeLogin();
        return;
      }
      // Do not leave the expired bearer silently recoverable. A failed
      // delete is fenced from restart restoration by restoreAllowed=false.
      restoreAllowed = false;
      rememberedCredential = null;
      persistDocker();
      let residue = "";
      try { await deleteCredential(); }
      catch { residue = "旧系统凭据删除失败；已阻止自动恢复，请重试清除保存凭据。"; }
      if (!isDockerCurrent(expected)) {
        revokeLogin();
        return;
      }
      activate(verified, login.token, login.expiresAt);
      set({ dockerStorageStatus: `${vaultErrorMessage(error)} ${residue}`.trim() });
    }
  };
  const reportRestoreFailure = async (error: unknown, expected: Stamp, status: string) => {
    if (!isDockerCurrent(expected)) return;
    set({ dockerStorageStatus: status });
    if (error instanceof DockerApiError && error.status === 401) {
      restoreAllowed = false;
      rememberedCredential = null;
      persistDocker();
      try { await deleteCredential(); }
      catch { if (isDockerCurrent(expected)) set({ dockerStorageStatus: "已撤销本次授权，但无法删除系统凭据，请重试断开账户。" }); }
    }
  };
  const restoreCredential = async () => {
    if (restoreStarted) return;
    restoreStarted = true;
    const expected = stamp();
    let legacy = capturedDocker.legacy;
    capturedDocker.legacy = null;
    let verifying = false;
    try {
      const loaded = await serializeCredentialOperation(() => lanvoxApi.loadDockerCredential());
      if (!isDockerCurrent(expected)) return;
      vaultSupported = loaded?.supported === true;
      if (!vaultSupported) {
        set({ dockerStorageStatus: "当前平台不支持安全存储，登录仅本次会话有效。" });
        return;
      }
      if (!restoreAllowed) {
        set({ dockerStorageStatus: "账户已断开；不会自动恢复旧系统凭据，可重新登录或清除保存凭据。" });
        return;
      }
      let credential = validDockerCredential(loaded.credential);
      if (loaded.credential && !credential) throw new Error("vault_corrupt");
      if (!credential && legacy && legacy.expiresAt > Date.now()) {
        const migrating = legacy;
        await serializeCredentialOperation(() => lanvoxApi.saveDockerCredential(migrating));
        if (!isDockerCurrent(expected)) return;
        credential = migrating;
      }
      legacy = null;
      if (!credential) { set({ dockerStorageStatus: "系统安全存储已就绪；尚无已保存会话。" }); return; }
      if (credential.expiresAt <= Date.now()) {
        if (isRememberedDockerCredential(credential)) {
          verifying = true;
          await restoreWithPassword(credential, expected);
          return;
        }
        await deleteCredential();
        if (isDockerCurrent(expected)) set({ dockerStorageStatus: "旧版会话已过期；请重新登录。" });
        return;
      }
      verifying = true;
      let verified: Awaited<ReturnType<typeof lanvoxApi.fetchDockerMe>>;
      try {
        verified = await lanvoxApi.fetchDockerMe(credential.serverUrl, credential.token);
      } catch (error) {
        if (!isDockerCurrent(expected)) return;
        if (error instanceof DockerApiError && error.status === 401 && isRememberedDockerCredential(credential)) {
          await restoreWithPassword(credential, expected);
          return;
        }
        throw error;
      }
      if (!isDockerCurrent(expected)) {
        void lanvoxApi.logoutDockerServer(credential.serverUrl, credential.token).catch(() => {});
        return;
      }
      if (credential.expiresAt <= Date.now()) {
        restoreAllowed = false;
        persistDocker();
        await deleteCredential();
        if (isDockerCurrent(expected)) set({ dockerStorageStatus: "校验期间凭据已过期，请重新登录。" });
        return;
      }
      rememberedCredential = isRememberedDockerCredential(credential) ? credential : null;
      activate(verified, credential.token, credential.expiresAt);
      set({ dockerStorageStatus: isRememberedDockerCredential(credential)
        ? "账号密码保存在系统安全存储中；凭据过期时将尝试自动重新登录。"
        : "会话令牌保存在系统安全存储中；未保存密码，凭据过期后需手动登录。" });
    } catch (error) {
      await reportRestoreFailure(error, expected, verifying ? "保存凭据未能通过服务器校验，账户尚未连接，请重新登录。" : vaultErrorMessage(error));
    }
  };
  const isLiveDocker = (ds: DockerAssistState): ds is DockerAssistState & { token: string } =>
    Boolean(ds.connected && !ds.simulated && ds.token);

  const closeDockerEvents = () => {
    ++eventsGeneration;
    stopEventResync?.();
    stopEventResync = null;
    stopDockerEvents?.();
    stopDockerEvents = null;
    set({ dockerEventsState: null });
  };

  const roomContext = () => ({ roomId: get().dockerServer.activeRoomId, epoch: roomSyncGeneration });
  type RoomContext = ReturnType<typeof roomContext>;
  const isRoomCurrent = (room: RoomContext) => room.epoch === roomSyncGeneration
    && room.roomId === get().dockerServer.activeRoomId;

  // /rooms owns room-list recovery. /auth/me additionally refreshes dispatch
  // metadata, but its embedded room snapshot must not replace that newer list.
  const refreshDockerDispatch = async (expected: Stamp, current: () => boolean, signal?: AbortSignal) => {
    if (!expected.token || !current() || !isDockerCurrent(expected)) return;
    try {
      const session = await lanvoxApi.fetchDockerMe(expected.serverUrl, expected.token, signal);
      if (!current() || !isDockerCurrent(expected)) return;
      const assistEasyTierNodes = resolveAssistEasyTierNodes(session);
      set({ dockerServer: {
        ...get().dockerServer,
        account: session.account,
        assistEasyTierRelay: session.assistEasyTierRelay || assistEasyTierNodes[0] || null,
        assistEasyTierNodes,
        easyTierNodeGroups: resolveEasyTierNodeGroups(session),
      } });
    } catch (error) {
      // A metadata outage keeps the successfully refreshed rooms and last known
      // dispatch settings. Authorization failures still revoke this incarnation.
      if (current()) handleDockerAuthFailure(error, expected);
    }
  };

  // Event recovery is GET-only. Publishing/withdrawal remain explicit user
  // lifecycle operations, never a side effect of connected/global invalidation.
  const fetchRoomIpv6Assist = async (expected: Stamp, room: RoomContext, current = () => true, signal?: AbortSignal) => {
    const ds = get().dockerServer;
    if (!room.roomId || !isLiveDocker(ds)) return;
    const pool = await lanvoxApi.fetchDockerRoomIpv6Helpers(ds.serverUrl, ds.token, room.roomId, signal);
    if (current() && isDockerCurrent(expected) && isRoomCurrent(room)) set({ roomIpv6Helpers: pool.helpers });
  };

  const fetchRoomVoiceAnnouncements = async (expected: Stamp, room: RoomContext, current = () => true, signal?: AbortSignal) => {
    const { dockerServer: ds, snapshot } = get();
    if (!room.roomId || !isLiveDocker(ds)) return;
    const list = await lanvoxApi.fetchDockerRoomAnnouncements(ds.serverUrl, ds.token, room.roomId, signal);
    if (!current() || !isDockerCurrent(expected) || !isRoomCurrent(room) || !isTauri || !snapshot.connected) return;
    const remotePayloads = list.announcements
      .filter(item => item.peerId !== snapshot.local_peer_id && item.payload !== null && item.payload !== undefined)
      .map(item => item.payload);
    if (remotePayloads.length) await lanvoxApi.registerRemoteVoiceAnnouncements(remotePayloads).catch(() => 0);
  };

  const syncRoomIpv6Assist = async (roomId: string | null, publishLocal: boolean) => {
    const expected = stamp();
    const room = roomContext();
    const { dockerServer, snapshot, preferences } = get();
    if (!roomId || !isLiveDocker(dockerServer)) {
      if (!roomId) set({ roomIpv6Helpers: [] });
      return;
    }
    try {
      const status = await lanvoxApi.getIpv6AssistStatus().catch(() => get().ipv6AssistStatus);
      if (!isDockerCurrent(expected) || !isRoomCurrent(room)) return;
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
        if (!isDockerCurrent(expected) || !isRoomCurrent(room) || room.roomId !== roomId) return;
        set({ roomIpv6Helpers: pool.helpers });
        return;
      }
      if (!publishLocal) {
        await lanvoxApi.withdrawDockerRoomIpv6Helper(dockerServer.serverUrl, dockerServer.token, roomId).catch(() => {});
      }
      if (!isDockerCurrent(expected)) return;
      if (isRoomCurrent(room) && room.roomId === roomId) await fetchRoomIpv6Assist(expected, room);
    } catch (error) {
      handleDockerAuthFailure(error, expected);
    }
  };

  const syncRoomVoiceAnnouncements = async (roomId: string | null, publishLocal: boolean) => {
    const expected = stamp();
    const room = roomContext();
    const { dockerServer, snapshot } = get();
    if (!isTauri || !roomId || !snapshot.connected || !isLiveDocker(dockerServer)) return;
    try {
      if (publishLocal && snapshot.local_peer_id) {
        const localAnn = await lanvoxApi.getLocalVoiceAnnouncement().catch(() => null);
        if (!isDockerCurrent(expected) || !isRoomCurrent(room) || room.roomId !== roomId) return;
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
      if (!isDockerCurrent(expected)) return;
      if (isRoomCurrent(room) && room.roomId === roomId) await fetchRoomVoiceAnnouncements(expected, room);
    } catch (error) {
      handleDockerAuthFailure(error, expected);
    }
  };

  const openDockerEvents = () => {
    closeDockerEvents();
    const expected = stamp();
    const epoch = eventsGeneration;
    const ds = get().dockerServer;
    if (!isLiveDocker(ds)) return;
    const current = () => epoch === eventsGeneration && isDockerCurrent(expected);
    const controller = new AbortController();
    type ResyncKind = "rooms" | "announcements" | "ipv6";
    // Slots belong to this subscription. An old request must never hold the
    // replacement subscription's running flag, even if a transport ignores abort.
    const slots: Record<ResyncKind, { running: boolean; dirty: boolean }> = {
      rooms: { running: false, dirty: false },
      announcements: { running: false, dirty: false },
      ipv6: { running: false, dirty: false },
    };
    stopEventResync = () => {
      controller.abort();
      for (const slot of Object.values(slots)) slot.dirty = false;
    };
    const requestEventResync = (kind: ResyncKind) => {
      if (!current()) return;
      const slot = slots[kind];
      slot.dirty = true;
      if (slot.running) return;
      slot.running = true;
      void (async () => {
        try {
          while (slot.dirty && current()) {
            slot.dirty = false;
            const room = roomContext();
            try {
              if (kind === "rooms") {
                const rooms = await lanvoxApi.listDockerRooms(ds.serverUrl, ds.token, controller.signal);
                if (!current()) return;
                set({ dockerServer: { ...get().dockerServer, lobbyRooms: rooms.map(normalizeLobbyRoom) } });
                await refreshDockerDispatch(expected, current, controller.signal);
              } else if (kind === "announcements") {
                await fetchRoomVoiceAnnouncements(expected, room, current, controller.signal);
              } else {
                await fetchRoomIpv6Assist(expected, room, current, controller.signal);
              }
            } catch (error) {
              if (current() && (kind === "rooms" || isRoomCurrent(room))) handleDockerAuthFailure(error, expected);
            }
          }
        } finally {
          slot.running = false;
        }
      })();
    };
    const invalidateAll = () => {
      if (!current()) return;
      requestEventResync("rooms");
      requestEventResync("announcements");
      requestEventResync("ipv6");
    };
    stopDockerEvents = lanvoxApi.subscribeDockerEvents(
      ds.serverUrl,
      ds.token,
      {
        onConnected: invalidateAll,
        onRoomsUpdated: invalidateAll,
        onAnnouncementsUpdated: (roomId) => {
          if (current() && get().dockerServer.activeRoomId === roomId) requestEventResync("announcements");
        },
        onIpv6AssistUpdated: (roomId) => {
          if (current() && get().dockerServer.activeRoomId === roomId) requestEventResync("ipv6");
        },
        onUnauthorized: () => {
          if (current()) handleDockerAuthFailure(new DockerApiError("账户授权已失效", { status: 401 }), expected);
        },
        onState: (dockerEventsState) => { if (current()) set({ dockerEventsState }); },
      },
    );
  };

  const handleDockerAuthFailure = (error: unknown, expected: Stamp): boolean => {
    if (!isDockerCurrent(expected)) return true;
    if (error instanceof DockerApiError && error.status === 401) {
      const saved = rememberedCredential;
      if (saved && restoreAllowed && saved.serverUrl === expected.serverUrl && saved.token === expected.token) {
        // Revocation is synchronous: competing old 401s become stale before
        // the first async login begins. No failed POST or room join is replayed.
        clearAuthorization(true);
        const recovering = stamp();
        if (lastAutomaticLoginAt !== null && Date.now() - lastAutomaticLoginAt < 60_000) {
          set({ dockerStorageStatus: "60 秒内已尝试过自动登录；保存凭据仍在，本次不会继续重试，请手动登录。", error: "账户授权短时间内再次失效，请手动登录。" });
          return true;
        }
        set({ dockerBusy: true, error: null, dockerStorageStatus: "账户授权已失效，正在使用系统保存凭据重新登录。" });
        void (async () => {
          try { await restoreWithPassword(saved, recovering); }
          catch (failure) {
            if (isDockerCurrent(recovering)) set({ error: "自动重新登录失败，请手动登录。" });
            await reportRestoreFailure(failure, recovering, "自动重新登录失败，账户尚未连接；本次不会重复尝试，请手动登录。");
          } finally {
            if (dockerGeneration === recovering.generation) set({ dockerBusy: false });
          }
        })();
        return true;
      }
      clearAuthorization();
      const revoked = stamp();
      set({ error: "自建服务器登录凭证已过期，请重新登录。" });
      void deleteCredential().catch(() => {
        if (isDockerCurrent(revoked)) set({ dockerStorageStatus: "本次授权已失效，但系统凭据删除失败；请重试清除保存凭据。" });
      });
      return true;
    }
    return false;
  };

  const upsertRoomInState = (room: DockerLobbyRoom, activeRoomId?: string | null) => {
    const normalized = normalizeLobbyRoom(room);
    const current = get().dockerServer;
    if (activeRoomId !== undefined && activeRoomId !== current.activeRoomId) ++roomSyncGeneration;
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
    const expected = stamp();
    const room = roomContext();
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
        if (!isDockerCurrent(expected) || !isRoomCurrent(room)) return;
        upsertRoomInState(updated, online ? roomId : null);
      } catch (error) {
        if (isRoomCurrent(room) && !handleDockerAuthFailure(error, expected)) {
          if (get().dockerServer.activeRoomId !== (online ? roomId : null)) ++roomSyncGeneration;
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
    if (get().dockerServer.activeRoomId !== (online ? roomId : null)) ++roomSyncGeneration;
    set({
      dockerServer: {
        ...dockerServer,
        lobbyRooms: nextRooms,
        activeRoomId: online ? roomId : null,
      },
    });
    persistDocker();
  };

  const roomAction = async (busy: "create" | "join" | "leave", action: () => Promise<RoomSnapshot>, expected?: Stamp) => {
    if (get().busy) return;
    invalidateVoice();
    ++roomSyncGeneration;
    set({ busy, error: null });
    try {
      get().pressPtt(false);
      await audioQueue;
      if (busy !== "leave") await ensurePtt();
      if (expected && !isDockerCurrent(expected)) return;
      const snapshot = await action();
      if (expected && !isDockerCurrent(expected)) return;
      accept(snapshot);
      if (snapshot.connected && get().pttEnabled && get().preferences.pttScope === "local") await get().setAudio({ muted: true });
      if (expected && !isDockerCurrent(expected)) return;
      // Permission UI may remain pending. Leaving must not wait for it; the
      // native supervisor owns and revokes this operation independently.
      if (snapshot.connected && busy !== "leave") void get().startVoice();
    } catch (error) {
      if (!expected || isDockerCurrent(expected)) set({ error: describeError(error) });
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
    voiceCodecs: [],
    voiceLifecycle: null,
    voicePending: false,
    voiceError: null,
    displayName: profile.displayName,
    preferences: profile.preferences,
    dockerServer: initialDocker,
    dockerBusy: false,
    dockerEventsState: null,
    dockerCacheWarning: capturedDocker.cleanupFailed || profileCleanupFailed,
    dockerStorageStatus: capturedDocker.cleanupFailed
      ? "旧缓存清理失败，敏感数据可能仍在本机存储；请检查存储权限。"
      : "正在检查系统安全凭据；恢复完成前不会连接账户。",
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
    pttStatus: null,
    pttPending: false,
    applyPtt: () => {
      const serial = ++pttSerial;
      ++pttStatusSerial;
      const config = pttConfig();
      set({ pttPending: true, pttPressed: false, pttStatus: null });
      const previous = appliedPtt;
      // Local PTT still uses the existing JS mute path. Close that native mute
      // before selecting continuous transport, including during startup/import.
      const preparation = config.scope === "local" && config.enabled ? audioQueue.then(async () => {
        if (serial !== pttSerial) return;
        if (previous?.scope === "windows_global") mutedBeforePtt = manualMuted;
        else if (previous && !previous.enabled) mutedBeforePtt = get().snapshot.muted;
        const current = get().snapshot;
        set((state) => ({ audioPending: state.audioPending + 1 }));
        try {
          const snapshot = await lanvoxApi.updateAudioState({ muted: true, deafened: current.deafened, noiseSuppression: current.noise_suppression });
          if (serial === pttSerial) accept(snapshot);
        } finally { set((state) => ({ audioPending: Math.max(0, state.audioPending - 1) })); }
      }) : Promise.resolve();
      if (config.scope === "local" && config.enabled) audioQueue = preparation.catch(() => {});
      const operation = preparation.then(async () => {
        if (serial !== pttSerial) return;
        const status = await lanvoxApi.configurePtt(config);
        if (serial !== pttSerial) return;
        if (status.enabled !== config.enabled || status.scope !== config.scope || status.requested_key !== config.key) throw new Error("原生发言设置与当前请求不一致");
        acceptPtt(status);
        if (status.reason === "invalid_status") throw new Error("原生发言设置返回无效状态");
        appliedPtt = config;
        if (config.scope === "windows_global" && previous?.scope === "local" && previous.enabled) {
          await get().setAudio({ muted: mutedBeforePtt });
        } else if (!config.enabled && previous?.scope === "local" && previous.enabled) {
          await get().setAudio({ muted: mutedBeforePtt });
        }
      }).catch((error) => {
        if (serial === pttSerial) {
          set({ pttStatus: { ...closedPttStatus(config, "configure_failed"), manual_muted: manualMuted }, error: `发言设置未就绪：${describeError(error)}` });
        }
      }).finally(() => {
        if (serial === pttSerial) set({ pttPending: false });
        if (pttApply === operation) pttApply = null;
      });
      pttApply = operation;
      return operation;
    },
    volumes: {},
    canUndoPreferences: false,

    exportPreferences: () => createPreferencesExport({ displayName: get().displayName, preferences: get().preferences }),
    importPreferences: (text) => replaceProfile(parsePreferencesImport(text)),
    resetPreferences: () => replaceProfile({ displayName: "Player One", preferences: { ...defaultPreferences } }),
    undoPreferences: async () => {
      if (!previousProfile) return;
      const profile = previousProfile;
      await replaceProfile(profile, false);
      previousProfile = null;
      set({ canUndoPreferences: false });
    },

    setDisplayName: (displayName) => {
      set({ displayName });
      persistProfile();
      if (profileSyncTimer) clearTimeout(profileSyncTimer);
      const trimmed = displayName.trim();
      if (!trimmed) return;
      const expected = stamp();
      profileSyncTimer = setTimeout(() => {
        if (!isDockerCurrent(expected)) return;
        const ds = get().dockerServer;
        if (!isLiveDocker(ds)) return;
        void lanvoxApi
          .updateDockerProfile(ds.serverUrl, ds.token, trimmed)
          .then((session) => {
            if (!isDockerCurrent(expected)) return;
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
            handleDockerAuthFailure(error, expected);
          });
      }, 650);
    },
    setPreferences: (patch) => {
      const next = { ...get().preferences, ...patch };
      if (patch.theme) applyTheme(patch.theme);
      set({ preferences: next });
      persistProfile();
      if (typeof patch.pttScope === "string" || typeof patch.pttKey === "string" || typeof patch.pttEnabled === "boolean") {
        if (typeof patch.pttEnabled === "boolean") set({ pttEnabled: patch.pttEnabled });
        void get().applyPtt();
      }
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
        const expected = stamp();
        void lanvoxApi
          .setIpv6AssistEnabled(patch.ipv6AssistEnabled)
          .then((status) => {
            if (!isDockerCurrent(expected)) return;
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
      const previous = clearAuthorization();
      lastAutomaticLoginAt = null;
      const expected = stamp();
      // Queue deletion before login can save, including an older in-flight save.
      const clearing = deleteCredential();
      set({ dockerBusy: true, error: null });
      if (isLiveDocker(previous)) void lanvoxApi.logoutDockerServer(previous.serverUrl, previous.token).catch(() => {});
      let deletionFailed = false;
      try { await clearing; } catch {
        deletionFailed = true;
        if (isDockerCurrent(expected)) set({ dockerStorageStatus: "旧系统凭据删除失败；已阻止自动恢复，请重试清除保存凭据。" });
      }
      if (!isDockerCurrent(expected)) return false;
      try {
        const session = await lanvoxApi.connectDockerServer({ ...options, displayName: get().displayName.trim() || options.username });
        if (!isDockerCurrent(expected)) {
          if (session.token && !session.simulated) void lanvoxApi.logoutDockerServer(session.serverUrl, session.token).catch(() => {});
          return false;
        }
        const shouldRemember = options.mode === "login" && options.rememberCredentials === true;
        const credential = validDockerCredential({
          schema: shouldRemember ? 2 : 1,
          serverUrl: session.serverUrl,
          ...(shouldRemember ? { username: options.username.trim(), password: options.password } : {}),
          token: session.token,
          expiresAt: session.expiresAt,
        });
        let storageStatus = session.simulated ? "演示会话仅保留在内存中。"
          : "登录仅本次会话有效。";
        if (shouldRemember && !credential) storageStatus = "账号或密码超出系统安全存储限制；登录仅本次会话有效。";
        let saved = false;
        if (!session.simulated && isTauri && vaultSupported !== false && credential && credential.expiresAt > Date.now()) {
          try {
            await serializeCredentialOperation(() => lanvoxApi.saveDockerCredential(credential));
            saved = true;
            storageStatus = shouldRemember ? "账号密码已保存在系统安全存储中；凭据过期时将尝试自动重新登录。"
              : "会话令牌保存在系统安全存储中；未保存密码，凭据过期后需手动登录。";
            vaultSupported = true;
            if (isDockerCurrent(expected)) {
              restoreAllowed = true;
              rememberedCredential = isRememberedDockerCredential(credential) ? credential : null;
            }
          } catch (error) {
            if (isDockerCurrent(expected)) {
              storageStatus = vaultErrorMessage(error);
              // A native write may have partially succeeded before reporting
              // failure. Queue cleanup now, before any later account mutation.
              try { await deleteCredential(); deletionFailed = false; }
              catch { deletionFailed = true; }
            }
          }
          if (!isDockerCurrent(expected)) {
            if (session.token) void lanvoxApi.logoutDockerServer(session.serverUrl, session.token).catch(() => {});
            return false;
          }
        }
        if (deletionFailed && !saved) storageStatus += " 旧系统凭据删除失败，请重试断开账户。";
        activate(session, session.token ?? null, session.expiresAt ?? null);
        get().setPreferences({ serverUsername: session.account.username, serverUrlDraft: session.serverUrl });
        set({ dockerStorageStatus: storageStatus, notice: session.simulated
          ? `已挂载演示服务器（@${session.account.username} · 本地模拟）`
          : `已连接真实自建服务器（@${session.account.username}），同步 ${session.lobbyRooms.length} 个常驻房间` });
        return true;
      } catch (error) {
        if (isDockerCurrent(expected)) set({ error: `连接自建服务器失败：${describeError(error)}` });
        return false;
      } finally {
        if (dockerGeneration === expected.generation) set({ dockerBusy: false });
      }
    },

    disconnectDockerServer: async () => {
      const previous = clearAuthorization();
      const expected = stamp();
      set({ dockerStorageStatus: "已断开本次账户授权，正在删除系统凭据。", notice: "已断开账户。" });
      const deleting = deleteCredential();
      if (isLiveDocker(previous)) void lanvoxApi.logoutDockerServer(previous.serverUrl, previous.token).catch(() => {});
      try {
        await deleting;
        if (dockerGeneration === expected.generation) set({ dockerStorageStatus: "本次授权已清除；系统保存凭据已删除或当前平台不支持保存。" });
      } catch {
        if (dockerGeneration === expected.generation) set({ dockerStorageStatus: "已断开本次授权，但系统凭据删除失败；请重试清除保存凭据。" });
      }
    },

    refreshDockerRooms: async () => {
      const expected = stamp();
      const ds = get().dockerServer;
      if (!isLiveDocker(ds)) return;
      set({ dockerBusy: true });
      try {
        const rooms = await lanvoxApi.listDockerRooms(ds.serverUrl, ds.token);
        if (!isDockerCurrent(expected)) return;
        set({
          dockerServer: {
            ...get().dockerServer,
            lobbyRooms: rooms.map(normalizeLobbyRoom),
          },
        });
        await refreshDockerDispatch(expected, () => isDockerCurrent(expected));
        if (!isDockerCurrent(expected)) return;
        persistDocker();
      } catch (error) {
        if (!isDockerCurrent(expected)) return;
        if (!handleDockerAuthFailure(error, expected)) {
          set({ error: `刷新常驻房间失败：${describeError(error)}` });
        }
      } finally {
        if (isDockerCurrent(expected)) set({ dockerBusy: false });
      }
    },

    updateDockerAssistConfig: (patch) => {
      if (patch.serverUrl !== undefined && patch.serverUrl !== get().dockerServer.serverUrl) {
        void get().disconnectDockerServer();
      }
      set({ dockerServer: { ...get().dockerServer, ...patch } });
      persistDocker();
    },

    joinDockerRoom: async (roomId) => {
      const expected = stamp();
      const { dockerServer, displayName, snapshot } = get();
      const room = dockerServer.lobbyRooms.find((r) => r.roomId === roomId);
      if (!room) return;
      if (snapshot.connected && dockerServer.activeRoomId === roomId) return;
      const prevRoomId = dockerServer.activeRoomId;
      const nickname = displayName.trim() || dockerServer.account?.displayName || "Player One";
      let extraBootstrapPeers: string[] = [];
      if (room.mode === "easytier" && dockerServer.autoInjectRelay && dockerServer.assistEasyTierNodes.length > 0) {
        extraBootstrapPeers.push(...dockerServer.assistEasyTierNodes);
      }
      if (isLiveDocker(dockerServer)) {
        try {
          const pool = await lanvoxApi.fetchDockerRoomIpv6Helpers(
            dockerServer.serverUrl,
            dockerServer.token,
            roomId,
          );
          if (!isDockerCurrent(expected)) return;
          set({ roomIpv6Helpers: pool.helpers });
          extraBootstrapPeers.push(...pool.helpers.flatMap((h) => h.ipv6Urls).slice(0, 8));
        } catch {
          /* proceed with base ticket bootstrap peers */
        }
      }
      extraBootstrapPeers = Array.from(new Set(extraBootstrapPeers)).slice(0, 24);
      if (!isDockerCurrent(expected)) return;
      await roomAction("join", () =>
        lanvoxApi.joinRoom({
          ticketUri: room.ticketUri,
          displayName: nickname,
          extraBootstrapPeers: extraBootstrapPeers.length > 0 ? extraBootstrapPeers : undefined,
        }),
        expected,
      );
      if (!isDockerCurrent(expected)) return;
      if (get().snapshot.connected && get().snapshot.ticket_uri === room.ticketUri) {
        if (prevRoomId && prevRoomId !== roomId) {
          await syncRoomIpv6Assist(prevRoomId, false);
          if (!isDockerCurrent(expected)) return;
          await markMemberPresence(prevRoomId, false);
          if (!isDockerCurrent(expected)) return;
        }
        await markMemberPresence(roomId, true);
        if (!isDockerCurrent(expected)) return;
        void syncRoomIpv6Assist(roomId, get().preferences.ipv6AssistEnabled);
        void syncRoomVoiceAnnouncements(roomId, true);
      }
    },

    createPersistentDockerRoom: async (roomName, mode) => {
      const expected = stamp();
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
          if (!isDockerCurrent(expected)) return staleResult;
          upsertRoomInState(created);
          set({ notice: `已在自建服务器创建常驻房间「${created.roomName}」` });
          return { ok: true, message: "常驻房间已创建", roomId: created.roomId };
        } catch (error) {
          handleDockerAuthFailure(error, expected);
          return isDockerCurrent(expected) ? { ok: false, message: describeError(error) } : staleResult;
        } finally {
          if (isDockerCurrent(expected)) set({ dockerBusy: false });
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
      const expected = stamp();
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
          if (!isDockerCurrent(expected)) return staleResult;
          upsertRoomInState(updated);
          set({
            notice: `已由 @${dockerServer.account.username} 邀请 @${clean} 加入「${updated.roomName}」（服务器已持久化）`,
          });
          return { ok: true, message: "邀请已发送" };
        } catch (error) {
          handleDockerAuthFailure(error, expected);
          return isDockerCurrent(expected) ? { ok: false, message: describeError(error) } : staleResult;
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
      const expected = stamp();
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
          if (!isDockerCurrent(expected)) return staleResult;
          upsertRoomInState(updated);
          set({ notice: `已将 @${clean} 移出「${updated.roomName}」成员列表` });
          return { ok: true, message: "已移除成员" };
        } catch (error) {
          handleDockerAuthFailure(error, expected);
          return isDockerCurrent(expected) ? { ok: false, message: describeError(error) } : staleResult;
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
      const expected = stamp();
      const { dockerServer } = get();
      const target = dockerServer.lobbyRooms.find((r) => r.roomId === roomId);
      if (!target) return;

      if (isLiveDocker(dockerServer)) {
        set({ dockerBusy: true });
        try {
          await lanvoxApi.deleteDockerRoom(dockerServer.serverUrl, dockerServer.token, roomId);
          if (!isDockerCurrent(expected)) return;
        } catch (error) {
          if (!handleDockerAuthFailure(error, expected)) {
            set({ error: `移除常驻房间失败：${describeError(error)}` });
          }
          return;
        } finally {
          if (isDockerCurrent(expected)) set({ dockerBusy: false });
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
      if (isLiveDocker(get().dockerServer)) openDockerEvents();
      else void restoreCredential();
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
          await get().applyPtt();
          if (disposed) return;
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

          if (isTauri && !disposed) {
            void refreshVoiceLifecycle();
            void refreshVoiceCodecs();
            let audioInFlight = false;
            telemetryTimer = setInterval(() => {
              if (disposed) return;
              void refreshVoiceLifecycle();
              void refreshVoiceCodecs();
              refreshPtt();
              if (!audioInFlight) {
                audioInFlight = true;
                const epoch = voiceEpoch;
                void lanvoxApi
                  .getAudioTelemetry()
                  .then((audioTelemetry) => {
                    if (!disposed && epoch === voiceEpoch) set({ audioTelemetry });
                  })
                  .catch(() => {})
                  .finally(() => { audioInFlight = false; });
              }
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
        invalidateVoice();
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

    startVoice: async () => {
      if (!get().snapshot.connected || get().voicePending) return;
      const epoch = voiceEpoch;
      ++voiceQuerySerial;
      voicePoll = null;
      set({ voicePending: true, voiceError: null });
      try {
        await ensurePtt();
        if (epoch !== voiceEpoch || !get().snapshot.connected) return;
        await lanvoxApi.startRoomVoice();
      } catch (error) {
        if (epoch === voiceEpoch && get().snapshot.connected) {
          set({ voiceError: `语音启动失败：${describeError(error)}` });
        }
      } finally {
        if (epoch === voiceEpoch && get().snapshot.connected) {
          set({ voicePending: false });
          void refreshVoiceLifecycle();
        }
      }
    },

    createRoom: async (options) => {
      const expected = stamp();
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
          if (!isDockerCurrent(expected)) throw new Error("账户会话已改变，请重试。");
          created = room;
          upsertRoomInState(room);
          return lanvoxApi.joinRoom({ ticketUri: room.ticketUri, displayName: options.displayName });
        }, expected);
        if (!isDockerCurrent(expected)) return;
        const joined = created as DockerLobbyRoom | null;
        if (joined && get().snapshot.connected && get().snapshot.ticket_uri === joined.ticketUri) {
          if (hosted.activeRoomId && hosted.activeRoomId !== joined.roomId) {
            await markMemberPresence(hosted.activeRoomId, false);
            if (!isDockerCurrent(expected)) return;
          }
          await markMemberPresence(joined.roomId, true);
          if (!isDockerCurrent(expected)) return;
          void syncRoomVoiceAnnouncements(joined.roomId, true);
        }
        return;
      }
      const prevRoomId = get().dockerServer.activeRoomId;
      await roomAction("create", () => lanvoxApi.createRoom(options));
      if (!isDockerCurrent(expected)) return;
      const { snapshot, dockerServer, displayName } = get();
      if (snapshot.connected && snapshot.ticket_uri && dockerServer.connected && dockerServer.account) {
        if (prevRoomId) await markMemberPresence(prevRoomId, false);
        if (!isDockerCurrent(expected)) return;
        const existing = dockerServer.lobbyRooms.find((r) => r.roomName === options.roomName);

        if (isLiveDocker(dockerServer)) {
          if (existing) {
            await markMemberPresence(existing.roomId, true);
            if (!isDockerCurrent(expected)) return;
            void syncRoomIpv6Assist(existing.roomId, get().preferences.ipv6AssistEnabled);
            void syncRoomVoiceAnnouncements(existing.roomId, true);
          } else {
            try {
              const created = await lanvoxApi.createDockerRoom(dockerServer.serverUrl, dockerServer.token, {
                roomName: options.roomName,
                mode: options.mode,
                maxMembers: 12,
              });
              if (!isDockerCurrent(expected)) return;
              upsertRoomInState(created, created.roomId);
              await markMemberPresence(created.roomId, true);
              if (!isDockerCurrent(expected)) return;
              void syncRoomIpv6Assist(created.roomId, get().preferences.ipv6AssistEnabled);
              void syncRoomVoiceAnnouncements(created.roomId, true);
            } catch (error) {
              handleDockerAuthFailure(error, expected);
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
          if (!isDockerCurrent(expected)) return;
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
      const expected = stamp();
      const prevRoomId = get().dockerServer.activeRoomId;
      await roomAction("join", () => lanvoxApi.joinRoom(options));
      if (!isDockerCurrent(expected)) return;
      const { snapshot, dockerServer } = get();
      if (snapshot.connected && dockerServer.connected && dockerServer.account) {
        const matched = dockerServer.lobbyRooms.find(
          (r) => r.ticketUri === options.ticketUri || (snapshot.room_name && r.roomName === snapshot.room_name),
        );
        if (prevRoomId && prevRoomId !== matched?.roomId) {
          await syncRoomIpv6Assist(prevRoomId, false);
          if (!isDockerCurrent(expected)) return;
          await markMemberPresence(prevRoomId, false);
          if (!isDockerCurrent(expected)) return;
        }
        if (matched) {
          await markMemberPresence(matched.roomId, true);
          if (!isDockerCurrent(expected)) return;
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
      const expected = stamp();
      const activeId = get().dockerServer.activeRoomId;
      await roomAction("leave", () => lanvoxApi.leaveRoom());
      if (!isDockerCurrent(expected)) return;
      if (!get().snapshot.connected) {
        const leftEpoch = voiceEpoch;
        // Native revocation must run before a potentially slow HTTP withdrawal.
        if (activeId) await syncRoomIpv6Assist(activeId, false);
        if (!isDockerCurrent(expected) || leftEpoch !== voiceEpoch || get().snapshot.connected) return;
        if (activeId) await markMemberPresence(activeId, false);
        if (!isDockerCurrent(expected) || leftEpoch !== voiceEpoch || get().snapshot.connected) return;
        set({ volumes: {}, roomIpv6Helpers: [], remoteVideoPeers: [] });
      }
    },

    setAudio: (patch) => {
      set((state) => ({ audioPending: state.audioPending + 1 }));
      const operation = audioQueue.then(async () => {
        const snapshot = get().snapshot;
        const globalPtt = get().preferences.pttScope === "windows_global";
        if (globalPtt) ++pttStatusSerial;
        let muted = patch.muted ?? (globalPtt ? manualMuted : snapshot.muted);
        const deafened = patch.deafened ?? snapshot.deafened;
        if (patch.deafened === true && !snapshot.deafened) mutedBeforeDeafen = globalPtt ? manualMuted : snapshot.muted;
        if (patch.deafened === false && snapshot.deafened && patch.muted === undefined) muted = mutedBeforeDeafen;
        if (patch.deafened === true) set({ pttPressed: false });
        if (get().pttEnabled && !globalPtt) muted = !get().pttPressed;
        if (deafened && !globalPtt) muted = true;
        try {
          accept(
            await lanvoxApi.updateAudioState({
              muted,
              deafened,
              noiseSuppression: patch.noiseSuppression ?? snapshot.noise_suppression,
            }),
          );
          if (globalPtt) {
            manualMuted = muted;
            const status = get().pttStatus;
            if (status) set({ pttStatus: { ...status, manual_muted: manualMuted, effective_muted: get().snapshot.muted,
              ...(manualMuted || deafened ? { hold: "blocked" } : {}) }, ...(manualMuted || deafened ? { pttPressed: false } : {}) });
            refreshPtt();
          }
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
      const globalPtt = get().preferences.pttScope === "windows_global";
      if (pttEnabled && !get().pttEnabled && !globalPtt) mutedBeforePtt = get().snapshot.muted;
      set({ pttEnabled, pttPressed: false });
      get().setPreferences({ pttEnabled });
      try { await ensurePtt(); }
      catch (error) { set({ error: describeError(error) }); }
    },

    pressPtt: (pttPressed) => {
      const state = get();
      if (state.preferences.pttScope !== "local" || !state.pttEnabled || state.pttPending || state.pttPressed === pttPressed) return;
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
