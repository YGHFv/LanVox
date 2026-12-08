/** Native Win32 HUD facts only. No room content or capture permission. */
export const OVERLAY_CORNERS = ["top_left", "top_right", "bottom_left", "bottom_right"] as const;
export type OverlayCorner = typeof OVERLAY_CORNERS[number];
export type OverlayPhase = "disabled" | "opening" | "visible" | "closing" | "failed" | "unsupported";
export interface OverlayStatus {
  supported: boolean;
  phase: OverlayPhase;
  /** Native current room + actual voice binding; compare only, never derive. */
  context_id: string | null;
  operation_id: string | null;
  exit_key: string | null;
  reason: string | null;
  cleanup_confirmed: boolean;
}

const phases: readonly string[] = ["disabled", "opening", "visible", "closing", "failed", "unsupported"];
export function overlayOperationId(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 && value.length <= 128 &&
    !/[\u0000-\u001f\u007f]/.test(value) ? value : null;
}
function displayText(value: unknown, max: number): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= max &&
    !/[\u0000-\u001f\u007f]/.test(value);
}

/** Malformed/legacy DTOs are unknown, never a synthetic disabled/clean state. */
export function normalizeOverlayStatus(value: unknown): OverlayStatus | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const raw = value as Record<string, unknown>;
  if (typeof raw.supported !== "boolean" || typeof raw.cleanup_confirmed !== "boolean" ||
      typeof raw.phase !== "string" || !phases.includes(raw.phase) ||
      (raw.context_id !== null && overlayOperationId(raw.context_id) === null) ||
      (raw.operation_id !== null && overlayOperationId(raw.operation_id) === null) ||
      (raw.exit_key !== null && !displayText(raw.exit_key, 80)) ||
      (raw.reason !== null && !displayText(raw.reason, 160))) return null;
  if (["opening", "visible", "closing"].includes(raw.phase) &&
      (!raw.supported || raw.operation_id === null)) return null;
  if (raw.phase === "visible" && raw.exit_key === null) return null;
  if ((raw.phase === "unsupported" && raw.supported) ||
      (!raw.supported && raw.phase !== "unsupported" && raw.phase !== "disabled")) return null;
  return {
    supported: raw.supported,
    phase: raw.phase as OverlayPhase,
    context_id: raw.context_id as string | null,
    operation_id: raw.operation_id as string | null,
    exit_key: raw.exit_key as string | null,
    reason: raw.reason as string | null,
    cleanup_confirmed: raw.cleanup_confirmed,
  };
}

export function unsupportedOverlayStatus(): OverlayStatus {
  return { supported: false, phase: "unsupported", context_id: null, operation_id: null,
    exit_key: null, reason: "unsupported_platform", cleanup_confirmed: true };
}
export function overlayCanOpen(status: OverlayStatus | null): boolean {
  return status?.supported === true && status.context_id !== null && status.cleanup_confirmed &&
    (status.phase === "disabled" || status.phase === "failed");
}
export function overlayReasonLabel(reason: string | null): string | null {
  switch (reason) {
    case null: return null;
    case "unsupported_platform": return "此平台暂不支持 Windows 桌面悬浮层。";
    case "not_in_room": return "请先加入房间，再开启悬浮层。";
    case "hotkey_conflict": return "退出快捷键已被占用，悬浮层未能开启。";
    case "hotkey_registration_failed": return "退出快捷键注册失败，请稍后重试。";
    case "window_creation_failed": return "悬浮层窗口创建失败，请稍后重试。";
    case "opening_timeout": return "开启悬浮层超时，请等待资源释放后重试。";
    case "layout_unavailable": return "当前显示器布局不可用，请检查显示设置后重试。";
    case "render_failed": return "悬浮层画面绘制失败，请等待关闭完成后重试。";
    case "cleanup_unconfirmed": return "尚未确认悬浮层资源已释放，请等待关闭完成。";
    case "lifecycle_unavailable": return "当前桌面不可用，请返回主窗口重新开启。";
    case "room_changed":
    case "voice_changed": return "房间或语音会话已变更，请重新开启悬浮层。";
    case "owner_stopped": return "悬浮层已停止，请返回主窗口检查状态。";
    default: return "悬浮层状态发生变化，请检查状态后重试。";
  }
}
export function overlayStatusLabel(status: OverlayStatus | null): string {
  if (!status) return "悬浮层状态尚未确认；请检查状态后再操作。";
  switch (status.phase) {
    case "unsupported": return "此平台暂不支持 Windows 桌面透明悬浮层。";
    case "opening": return "正在开启悬浮层…";
    case "visible": return `悬浮层已开启；按 ${status.exit_key} 关闭。`;
    case "closing": return "正在关闭悬浮层…";
    case "failed": return status.cleanup_confirmed
      ? "悬浮层未能开启，可检查提示后重试。"
      : "悬浮层未能完成操作，资源退出尚未确认。";
    case "disabled": return status.cleanup_confirmed
      ? "悬浮层已关闭。"
      : "悬浮层已停止显示，资源退出尚未确认。";
  }
}
