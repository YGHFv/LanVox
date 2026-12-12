export type LinuxSharePhase = "unsupported" | "idle" | "preparing" | "waiting_format" | "waiting_frame" |
  "active" | "stopping" | "stopped" | "failed" | "blocked";
export type LinuxShareReason = "unsupported_platform" | "unavailable" | "room_changed" | "permission_denied" |
  "picker_cancelled" | "user_stopped" | "capture_failed" | "owner_failed" | "cleanup_unconfirmed";
export interface LinuxScreenShareStatus {
  schema: 1;
  supported: boolean;
  backend: "linux_portal" | null;
  instance_id: string;
  sequence: string;
  context_id: string | null;
  operation_id: string | null;
  phase: LinuxSharePhase;
  cleanup: "unknown" | "no_operation" | "pending" | "confirmed" | "not_started" | "unconfirmed";
  publication: "none" | "waiting_idr" | "committed";
  reason: LinuxShareReason | null;
  can_start: boolean;
}
export interface LinuxShareStartConfig {
  context_id: string;
  expected_sequence: string;
  instance_id: string;
  max_width: 1920;
  max_height: 1080;
  target_fps: 15;
}
/** Implemented by the proposed invoke adapter; fake ports prove ordering only. */
export interface LinuxSharePort {
  status(): Promise<LinuxScreenShareStatus>;
  start(config: LinuxShareStartConfig): Promise<LinuxScreenShareStatus>;
  stop(operationId: string, instanceId: string): Promise<LinuxScreenShareStatus>;
}
const phases: readonly string[] = ["unsupported", "idle", "preparing", "waiting_format", "waiting_frame", "active", "stopping", "stopped", "failed", "blocked"];
const reasons: readonly string[] = ["unsupported_platform", "unavailable", "room_changed", "permission_denied", "picker_cancelled", "user_stopped", "capture_failed", "owner_failed", "cleanup_unconfirmed"];
const keys = ["schema", "supported", "backend", "instance_id", "sequence", "context_id", "operation_id", "phase", "cleanup", "publication", "reason", "can_start"];
export const linuxShareToken = (value: unknown): value is string => typeof value === "string" && /^[\x21-\x7e]{1,128}$/.test(value);
export const linuxShareSequence = (value: unknown): value is string => typeof value === "string" && /^(0|[1-9][0-9]{0,19})$/.test(value) &&
  (value.length < 20 || value <= "18446744073709551615");
export const linuxShareOperation = (value: unknown): value is string => linuxShareSequence(value) && value !== "0";
export function compareLinuxSequence(left: string, right: string): number {
  if (!linuxShareSequence(left) || !linuxShareSequence(right)) throw new Error("linux_share_sequence");
  return left.length === right.length ? (left < right ? -1 : left > right ? 1 : 0) : left.length < right.length ? -1 : 1;
}
export function parseLinuxScreenShareStatus(value: unknown): LinuxScreenShareStatus | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const raw = value as Record<string, unknown>;
  if (Object.keys(raw).length !== keys.length || !keys.every(key => Object.hasOwn(raw, key)) || raw.schema !== 1 ||
      typeof raw.supported !== "boolean" || typeof raw.can_start !== "boolean" || !linuxShareToken(raw.instance_id) ||
      !linuxShareSequence(raw.sequence) || (raw.context_id !== null && !linuxShareToken(raw.context_id)) ||
      (raw.operation_id !== null && !linuxShareOperation(raw.operation_id)) || !phases.includes(raw.phase as string) ||
      !["unknown", "no_operation", "pending", "confirmed", "not_started", "unconfirmed"].includes(raw.cleanup as string) ||
      !["none", "waiting_idr", "committed"].includes(raw.publication as string) ||
      (raw.reason !== null && !reasons.includes(raw.reason as string))) return null;
  if (raw.phase === "unsupported") {
    if (raw.supported || raw.backend !== null || raw.operation_id !== null || raw.context_id !== null || raw.can_start || raw.cleanup !== "unknown" || raw.publication !== "none") return null;
  } else if (!raw.supported || raw.backend !== "linux_portal") return null;
  if (raw.phase === "idle" && (raw.operation_id !== null || raw.cleanup !== "no_operation" || raw.publication !== "none")) return null;
  if (["preparing", "waiting_format", "waiting_frame", "active", "stopping"].includes(raw.phase as string) &&
      (raw.operation_id === null || raw.context_id === null || raw.cleanup !== "pending" || raw.can_start)) return null;
  if (["stopped", "failed", "blocked"].includes(raw.phase as string) && (raw.operation_id === null || raw.publication !== "none")) return null;
  // A reserved operation ended before original Session dispatch. This is not media cleanup confirmation.
  if (raw.cleanup === "not_started" && (raw.phase !== "stopped" || raw.operation_id === null || raw.context_id === null ||
      raw.publication !== "none" || raw.can_start || !["unavailable", "user_stopped"].includes(raw.reason as string))) return null;
  if (["stopped", "failed"].includes(raw.phase as string) && !["pending", "confirmed", "not_started", "unconfirmed"].includes(raw.cleanup as string)) return null;
  if (raw.phase === "blocked" && (raw.cleanup !== "unconfirmed" || raw.can_start)) return null;
  if (raw.reason === "cleanup_unconfirmed" && raw.cleanup !== "unconfirmed") return null;
  if (raw.publication === "committed" && raw.phase !== "active") return null;
  if (raw.publication === "waiting_idr" && !["waiting_frame", "active"].includes(raw.phase as string)) return null;
  if (raw.can_start && (raw.context_id === null || !(raw.phase === "idle" && raw.cleanup === "no_operation" ||
      ["stopped", "failed"].includes(raw.phase as string) && raw.cleanup === "confirmed"))) return null;
  return { schema: 1, supported: raw.supported, backend: raw.backend as LinuxScreenShareStatus["backend"], instance_id: raw.instance_id, sequence: raw.sequence,
    context_id: raw.context_id as string | null, operation_id: raw.operation_id as string | null,
    phase: raw.phase as LinuxSharePhase, cleanup: raw.cleanup as LinuxScreenShareStatus["cleanup"],
    publication: raw.publication as LinuxScreenShareStatus["publication"], reason: raw.reason as LinuxShareReason | null, can_start: raw.can_start };
}
export function linuxShareReasonLabel(reason: LinuxShareReason | null): string | null {
  switch (reason) {
    case null: return null;
    case "unsupported_platform": case "unavailable": return "此系统暂不支持共享屏幕；仍可观看队友共享。";
    case "permission_denied": return "未获得系统共享授权，可稍后重新选择。";
    case "picker_cancelled": return "未选择共享内容，可稍后重新选择。";
    case "room_changed": return "房间连接已变更，本次共享正在结束。";
    case "user_stopped": return "已请求停止共享。";
    case "cleanup_unconfirmed": return "尚未确认上次共享已结束，请等待后检查状态。";
    case "capture_failed": case "owner_failed": return "暂时无法取得共享画面，请停止后重试。";
  }
}
