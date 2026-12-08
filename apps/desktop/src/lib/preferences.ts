import type { AudioState, NetworkMode } from "./lanvoxApi";
import { DEFAULT_PTT_KEY, PTT_KEYS, type PttScope } from "./ptt";

export type ThemePreset = "dark" | "light";
export interface Preferences {
  theme: ThemePreset;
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
  codec: "H.264";
  loopback: "process" | "exclude";
  ipv6AssistEnabled: boolean;
  roomName: string;
  networkMode: NetworkMode;
  bootstrap: string;
  sfuAddr: string;
  serverUsername: string;
  serverUrlDraft: string;
  persistentRoomName: string;
  persistentRoomMode: NetworkMode;
  sourceKind: "window" | "monitor";
  sourceTitle: string;
  viewerMode: "embedded" | "mini";
  viewerFit: "contain" | "cover";
  viewerStats: boolean;
  netGraphOpen: boolean;
  pttEnabled: boolean;
  pttScope: PttScope;
  pttKey: string;
  noiseSuppression: AudioState["noiseSuppression"];
}

export const defaultPreferences: Preferences = {
  theme: "dark",
  inputDevice: "default",
  outputDevice: "default",
  inputGain: 100,
  aec: true,
  agc: true,
  fec: true,
  dtx: true,
  overlay: false,
  resolution: "1080p",
  fps: "60",
  codec: "H.264",
  loopback: "process",
  ipv6AssistEnabled: true,
  roomName: "开黑语音房",
  networkMode: "easytier",
  bootstrap: "tcp://public.easytier.top:11010",
  sfuAddr: "",
  serverUsername: "",
  serverUrlDraft: "",
  persistentRoomName: "",
  persistentRoomMode: "easytier",
  sourceKind: "window",
  sourceTitle: "",
  viewerMode: "embedded",
  viewerFit: "contain",
  viewerStats: true,
  netGraphOpen: true,
  pttEnabled: false,
  pttScope: "local",
  pttKey: DEFAULT_PTT_KEY,
  noiseSuppression: "RnNoise",
};

export interface PreferencesProfile {
  displayName: string;
  preferences: Preferences;
}

/** The editable draft may include a reverse-proxy path in memory. Persist only
 * its HTTP origin, excluding credentials and potentially secret path segments. */
export function persistentPreferencesProfile(profile: PreferencesProfile): PreferencesProfile {
  let serverUrlDraft = "";
  try {
    const raw = profile.preferences.serverUrlDraft.trim();
    const url = new URL(/^https?:\/\//i.test(raw) ? raw : `http://${raw}`);
    if (["http:", "https:"].includes(url.protocol) && url.hostname) serverUrlDraft = url.origin;
  } catch { /* Incomplete drafts remain available only in the current form. */ }
  return { displayName: profile.displayName, preferences: { ...profile.preferences, serverUrlDraft } };
}

export const MAX_PREFERENCES_FILE_BYTES = 64 * 1024;
export const PREFERENCES_SCHEMA = "lanvox.preferences";

const choices: Partial<Record<keyof Preferences, readonly unknown[]>> = {
  theme: ["light", "dark"], resolution: ["1080p", "1440p"], fps: ["60", "120"],
  codec: ["H.264"], loopback: ["process", "exclude"],
  networkMode: ["easytier", "tailscale", "docker"],
  persistentRoomMode: ["easytier", "tailscale", "docker"],
  sourceKind: ["window", "monitor"], viewerMode: ["embedded", "mini"],
  viewerFit: ["contain", "cover"], noiseSuppression: ["Off", "RnNoise", "DeepFilterNet3"],
  pttScope: ["local", "windows_global"], pttKey: PTT_KEYS,
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function validPreference(key: keyof Preferences, value: unknown): boolean {
  if (typeof value !== typeof defaultPreferences[key]) return false;
  if (choices[key] && !choices[key]!.includes(value)) return false;
  if (typeof value === "number") return Number.isFinite(value) && value >= 0 && value <= 200;
  if (typeof value === "string") return value.length <= 8192;
  return true;
}

// Older caches are intentionally lenient: retire only bad fields, preserving valid user choices.
export function readCachedProfile(raw: string | null): PreferencesProfile {
  const fallback = { displayName: "Player One", preferences: { ...defaultPreferences } };
  try {
    const profile: unknown = JSON.parse(raw ?? "null");
    if (!isRecord(profile)) return fallback;
    if (typeof profile.displayName === "string") fallback.displayName = profile.displayName.slice(0, 32);
    if (isRecord(profile.preferences)) {
      for (const key of Object.keys(defaultPreferences) as (keyof Preferences)[]) {
        if (validPreference(key, profile.preferences[key])) {
          Object.assign(fallback.preferences, { [key]: profile.preferences[key] });
        }
      }
    }
    return fallback;
  } catch { return fallback; }
}

function portableAddress(raw: string): string {
  const value = raw.trim();
  if (!value) return "";
  // A connection draft is not a credential backup. Retain only the transport and authority.
  // Drop paths too: some private services place bearer tokens in URL path segments.
  const scheme = /^([a-z][a-z0-9+.-]*):\/\//i.exec(value);
  if (scheme) {
    if (!["tcp", "udp", "quic", "ws", "wss", "http", "https"].includes(scheme[1].toLowerCase())) return "";
    try {
      const url = new URL(value);
      return `${url.protocol}//${url.host}`;
    } catch { return ""; }
  }
  // A bare socket address may have an IPv6 zone identifier, but never credentials or URL parts.
  return /^[a-z0-9.[\]:%_-]+$/i.test(value) ? value : "";
}

export function createPreferencesExport(profile: PreferencesProfile): string {
  // Rebuild from the known schema, never spread live stores containing account sessions or tickets.
  const portable = readCachedProfile(JSON.stringify(profile));
  portable.preferences.bootstrap = portable.preferences.bootstrap
    .split(/[\n,，]+/).map(portableAddress).filter(Boolean).join("\n");
  portable.preferences.serverUrlDraft = portableAddress(portable.preferences.serverUrlDraft);
  portable.preferences.sfuAddr = portableAddress(portable.preferences.sfuAddr);
  const envelope = {
    schema: PREFERENCES_SCHEMA,
    version: 1,
    profile: portable,
  };
  const pretty = JSON.stringify(envelope, null, 2);
  if (new Blob([pretty]).size <= MAX_PREFERENCES_FILE_BYTES) return pretty;
  // Whitespace must not make a valid near-limit import impossible to back up.
  const compact = JSON.stringify(envelope);
  if (new Blob([compact]).size <= MAX_PREFERENCES_FILE_BYTES) return compact;
  throw new Error("当前配置超过 64 KiB，无法导出可恢复的配置文件。请缩短房间名称、设备名称等偏好内容后重试。");
}

// Imports are strict and atomic. Unlike old caches, unrecognised or invalid values are errors.
export function parsePreferencesImport(text: string): PreferencesProfile {
  if (new Blob([text]).size > MAX_PREFERENCES_FILE_BYTES) throw new Error("配置文件不能超过 64 KiB。");
  let raw: unknown;
  try { raw = JSON.parse(text); } catch { throw new Error("配置不是有效的 JSON 文件。"); }
  if (!isRecord(raw) || raw.schema !== PREFERENCES_SCHEMA || raw.version !== 1) {
    throw new Error("不支持的配置格式或版本，请导入 LanVox 导出的 v1 配置。");
  }
  if (Object.keys(raw).some((key) => !["schema", "version", "profile"].includes(key))) {
    throw new Error("配置包含未知字段，未应用任何设置。");
  }
  const profile = raw.profile;
  if (!isRecord(profile) || Object.keys(profile).some((key) => !["displayName", "preferences"].includes(key)) ||
      typeof profile.displayName !== "string" || profile.displayName.length > 32 || !isRecord(profile.preferences)) {
    throw new Error("昵称或偏好结构不正确，未应用任何设置。");
  }
  const prefs = profile.preferences;
  if (Object.keys(prefs).some((key) => !Object.hasOwn(defaultPreferences, key))) {
    throw new Error("偏好中包含未知字段，账户凭证和房票不能作为配置导入。");
  }
  const preferences = { ...defaultPreferences };
  for (const key of Object.keys(defaultPreferences) as (keyof Preferences)[]) {
    // v1 exports made before native PTT did not contain these optional fields.
    if ((key === "pttScope" || key === "pttKey") && !Object.hasOwn(prefs, key)) continue;
    if (!Object.hasOwn(prefs, key) || !validPreference(key, prefs[key])) {
      throw new Error(`偏好 ${key} 的类型或取值无效，未应用任何设置。`);
    }
    Object.assign(preferences, { [key]: prefs[key] });
  }
  return { displayName: profile.displayName, preferences };
}

export interface PreferenceCacheSummary {
  label: string;
  bytes: number;
}

export function preferenceCacheSummary(): PreferenceCacheSummary[] {
  return [
    ["昵称与偏好", "lanvox:preferences:v1"],
    ["独立观看偏好", "lanvox:viewer:v1"],
    ["服务器公开设置（不含凭据）", "lanvox:docker:v1"],
  ].map(([label, key]) => {
    try { return { label, bytes: new Blob([localStorage.getItem(key) ?? ""]).size }; }
    catch { return { label, bytes: 0 }; }
  });
}
