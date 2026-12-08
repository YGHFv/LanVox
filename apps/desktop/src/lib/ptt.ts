export type PttScope = "local" | "windows_global";
export const PTT_KEYS = Array.from({ length: 11 }, (_, index) => `Ctrl+Shift+F${index + 1}`);
export const DEFAULT_PTT_KEY = "Ctrl+Shift+F8";

export interface PttConfig { enabled: boolean; scope: PttScope; key: string }
export interface PttStatus {
  supported: boolean;
  enabled: boolean;
  scope: PttScope;
  requested_key: string;
  active_key: string | null;
  registration: "disabled" | "registering" | "registered" | "conflict" | "failed" | "unsupported";
  hold: "idle" | "waiting_release" | "held" | "blocked";
  reason: string | null;
  manual_muted: boolean;
  effective_muted: boolean;
  revision: string;
}

export function closedPttStatus(config: PttConfig, reason = "uninitialized"): PttStatus {
  return { supported: false, enabled: config.enabled, scope: config.scope, requested_key: config.key,
    active_key: null, registration: "failed", hold: "blocked", reason,
    manual_muted: false, effective_muted: true, revision: "0" };
}

/** An old or malformed backend cannot confirm a native registration or hold. */
export function normalizePttStatus(raw: unknown, config: PttConfig): PttStatus {
  const failed = closedPttStatus(config, "invalid_status");
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return failed;
  const s = raw as Record<string, unknown>;
  if (typeof s.supported !== "boolean" || typeof s.enabled !== "boolean" ||
      !["local", "windows_global"].includes(String(s.scope)) ||
      !PTT_KEYS.includes(String(s.requested_key)) ||
      (s.active_key !== null && !PTT_KEYS.includes(String(s.active_key))) ||
      !["disabled", "registering", "registered", "conflict", "failed", "unsupported"].includes(String(s.registration)) ||
      !["idle", "waiting_release", "held", "blocked"].includes(String(s.hold)) ||
      (s.reason !== null && (typeof s.reason !== "string" || !/^[a-z0-9_]{1,80}$/.test(s.reason))) ||
      typeof s.manual_muted !== "boolean" || typeof s.effective_muted !== "boolean" ||
      typeof s.revision !== "string" || !/^(0|[1-9][0-9]{0,19})$/.test(s.revision)) return failed;
  if (s.registration === "registered" && (!s.supported || s.scope !== "windows_global" || !s.enabled || s.active_key !== s.requested_key)) return failed;
  if (s.hold === "held" && (s.registration !== "registered" || s.effective_muted || s.manual_muted)) return failed;
  return s as unknown as PttStatus;
}

export function pttStatusLabel(status: PttStatus | null): string {
  const unconfirmed = "发言设置尚未确认，发送状态未知；请松开发言键并重试";
  if (!status || ["uninitialized", "invalid_status", "configure_failed"].includes(status.reason ?? "") || status.registration === "registering") return unconfirmed;
  if (status.registration === "failed") return "发言设置尚未就绪，当前发送关闭；请重新应用";
  const confirmedLocal = status.registration === "disabled" && status.reason === null;
  if (!status.enabled) return confirmedLocal
    ? status.manual_muted ? "自由说话模式，当前已手动静音" : "自由说话；手动静音仍然有效"
    : unconfirmed;
  if (status.scope === "local") return confirmedLocal ? "窗口内按住 Space 或发言按钮说话" : unconfirmed;
  if (status.registration === "unsupported") return "此平台不支持全局快捷键，当前发送关闭；请切换窗口内模式";
  if (status.registration === "conflict") return "快捷键已被占用，当前发送关闭；请换键或重试";
  if (status.registration !== "registered") return unconfirmed;
  if (status.manual_muted) return "已手动静音；全局快捷键不会解除静音";
  if (status.hold === "held") return "原生按键已按住；实际发送取决于语音设备状态";
  if (status.hold === "waiting_release") return "请先完全松开组合键，再按住发言";
  return `全局快捷键已注册：${status.active_key}；按住发言`;
}

export function olderPttRevision(candidate: string, current: string): boolean {
  return candidate.length < current.length || (candidate.length === current.length && candidate < current);
}
