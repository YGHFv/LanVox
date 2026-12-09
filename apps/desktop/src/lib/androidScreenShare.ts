import { emptyVideoTelemetry, normalizeVideoTelemetry, type VideoTelemetry } from "./lanvoxApi";

export type AndroidSharePhase = "disabled" | "consent_pending" | "starting" | "waiting_frame" |
  "active" | "resize_pending" | "stopping" | "stopped" | "failed" | "unsupported";
export interface AndroidScreenShareStatus {
  supported: boolean;
  context_id: string | null;
  operation_id: string | null;
  phase: AndroidSharePhase;
  publication: "none" | "waiting_idr" | "committed";
  reason: string | null;
  cleanup_confirmed: boolean;
  can_start: boolean;
  surface_generation: string | null;
  telemetry: VideoTelemetry;
}
export const androidShareIdentity = (value: unknown): string | null =>
  typeof value === "string" && value.length > 0 && value.length <= 128 && !/[\u0000-\u001f\u007f]/.test(value) ? value : null;
const generation = (value: unknown): string | null => typeof value === "string" && /^(0|[1-9][0-9]{0,19})$/.test(value) &&
  (value.length < 20 || value <= "18446744073709551615") ? value : null;
const record = (value: unknown): value is Record<string, unknown> => Boolean(value) && typeof value === "object" && !Array.isArray(value);
const terminals: readonly string[] = ["disabled", "stopped", "failed", "unsupported"];
const phases: readonly string[] = [...terminals, "consent_pending", "starting", "waiting_frame", "active", "resize_pending", "stopping"];

/** Unknown facts never imply clean termination or grant another system chooser. */
export function normalizeAndroidScreenShareStatus(value: unknown): AndroidScreenShareStatus | null {
  if (!record(value)) return null;
  const raw = value;
  if (typeof raw.supported !== "boolean" || typeof raw.cleanup_confirmed !== "boolean" || typeof raw.can_start !== "boolean" ||
      typeof raw.phase !== "string" || !phases.includes(raw.phase) || !["none", "waiting_idr", "committed"].includes(raw.publication as string) ||
      (raw.context_id !== null && androidShareIdentity(raw.context_id) === null) ||
      (raw.operation_id !== null && androidShareIdentity(raw.operation_id) === null) ||
      (raw.reason !== null && androidShareIdentity(raw.reason) === null) ||
      (raw.surface_generation !== null && generation(raw.surface_generation) === null) || !record(raw.telemetry)) return null;
  if (!terminals.includes(raw.phase) && (!raw.supported || raw.operation_id === null || raw.cleanup_confirmed)) return null;
  if (raw.phase === "unsupported" && (raw.supported || raw.can_start)) return null;
  if (!raw.supported && raw.phase !== "unsupported" && raw.phase !== "disabled") return null;
  if (raw.can_start && (!raw.supported || !raw.cleanup_confirmed || raw.context_id === null || !terminals.includes(raw.phase))) return null;
  // Validate the actual preview authority fields before using the compatibility
  // telemetry normalizer. A partial/legacy projection cannot produce LIVE.
  if (typeof raw.telemetry.active !== "boolean" || typeof raw.telemetry.preview_valid !== "boolean" ||
      typeof raw.telemetry.capture_cleanup_confirmed !== "boolean" ||
      !["stopped", "waiting_frame", "active", "resize_pending", "failed"].includes(raw.telemetry.capture_state as string) ||
      (raw.telemetry.source_generation !== null && generation(raw.telemetry.source_generation) === null)) return null;
  const telemetry = normalizeVideoTelemetry(raw.telemetry as unknown as VideoTelemetry);
  if (raw.phase === "active" && (raw.context_id === null || raw.surface_generation === null || !telemetry.active ||
      telemetry.capture_state !== "active" || !telemetry.preview_valid || telemetry.source_generation === null ||
      telemetry.capture_backend !== "android_mediaprojection_cpu" || !Number.isInteger(telemetry.width) || !Number.isInteger(telemetry.height) ||
      telemetry.width < 1 || telemetry.height < 1 || telemetry.width > 1280 || telemetry.height > 1280 ||
      telemetry.width * telemetry.height > 921600)) return null;
  return { supported: raw.supported, context_id: raw.context_id as string | null, operation_id: raw.operation_id as string | null,
    phase: raw.phase as AndroidSharePhase, publication: raw.publication as AndroidScreenShareStatus["publication"],
    reason: raw.reason as string | null, cleanup_confirmed: raw.cleanup_confirmed, can_start: raw.can_start,
    surface_generation: raw.surface_generation as string | null, telemetry };
}
export function unsupportedAndroidScreenShare(): AndroidScreenShareStatus {
  return { supported: false, context_id: null, operation_id: null, phase: "unsupported", publication: "none",
    reason: "unsupported_platform", cleanup_confirmed: true, can_start: false, surface_generation: null,
    telemetry: { ...emptyVideoTelemetry(), capture_state: "stopped", capture_cleanup_confirmed: true } };
}
export function androidShareCanStart(status: AndroidScreenShareStatus | null): boolean {
  return status?.supported === true && status.can_start && status.cleanup_confirmed && status.context_id !== null &&
    ["disabled", "stopped", "failed"].includes(status.phase);
}
export function androidShareLive(status: AndroidScreenShareStatus | null): boolean {
  return status?.phase === "active" && status.telemetry.preview_valid === true && status.telemetry.capture_state === "active" &&
    status.telemetry.capture_backend === "android_mediaprojection_cpu" && status.telemetry.source_generation !== null &&
    status.surface_generation !== null && status.operation_id !== null && status.context_id !== null;
}
export function androidSharePreviewKey(status: AndroidScreenShareStatus | null): string | null {
  return androidShareLive(status) ? JSON.stringify([status!.context_id, status!.operation_id,
    status!.surface_generation, status!.telemetry.source_generation]) : null;
}
export function androidShareStatusLabel(status: AndroidScreenShareStatus | null): string {
  if (!status) return "共享状态尚未确认，请检查状态。";
  switch (status.phase) {
    case "unsupported": return "此设备暂不支持共享手机屏幕。";
    case "consent_pending": return "等待系统授权，请在系统窗口选择共享内容。";
    case "starting": case "waiting_frame": return "等待首帧画面…";
    case "active": return androidShareLive(status) ? "正在共享手机屏幕" : "等待有效画面…";
    case "resize_pending": return "画面尺寸已变化，等待新画面…";
    case "stopping": return "正在停止共享…";
    case "failed": return "共享未能完成，请查看提示。";
    case "stopped": return "共享已停止。";
    case "disabled": return "尚未共享手机屏幕。";
  }
}
export function androidShareReasonLabel(reason: string | null): string | null {
  switch (reason) {
    case null: return null;
    case "unsupported_platform": return "此平台暂不支持共享手机屏幕。";
    case "media_not_ready": return "请先通过房间的语音控制加入语音，再共享手机屏幕。";
    case "activity_not_visible": return "请返回应用前台，再手动开始共享。";
    case "consent_denied": case "consent_cancelled": return "未获得系统共享授权；如需共享，请重新选择。";
    case "context_changed": return "房间或语音连接已变更，请重新开始共享。";
    case "projection_revoked": return "系统已结束屏幕共享。";
    case "service_failed": return "共享服务未能启动，请返回前台后重试。";
    case "callback_registration_failed": case "surface_failed": case "invalid_frame": case "encoder_failed": case "owner_failed":
      return "暂时无法取得共享画面，请停止后重试。";
    case "source_resized": return "画面尺寸已变化，正在等待新画面。";
    case "first_frame_timeout": return "等待画面超时，请停止后重新授权。";
    case "cleanup_unconfirmed": return "尚未确认上次共享已结束，请等待后检查状态。";
    default: return "共享状态发生变化，请检查状态后重试。";
  }
}
