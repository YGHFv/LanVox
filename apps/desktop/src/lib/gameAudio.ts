/** Native facts only: missing or malformed DTOs never grant capture or retry. */
export type GameAudioMode = "include_process_tree" | "exclude_lanvox_tree";
export type GameAudioPhase = "unknown" | "disabled" | "preparing" | "activation_pending" | "ready_no_packets" | "live" | "stopping" | "stopped" | "failed" | "cleanup_unconfirmed";
export interface LoopbackSelection { selection_id: string; app_label: string; bound_video_source_id: string | null }
export interface LoopbackSelections { share_binding_id: string | null; selections: LoopbackSelection[] }
export interface GameAudioReceiver {
  peer_id: string; member_session_id: string | null; share_generation: string | null;
  declaration: "unknown" | "unsupported" | "off" | "fresh" | "stale";
  received_packets: string; decoded_frames: string; rendered_frames: string;
  volume_percent: number; muted: boolean; reason: string | null;
}
export interface GameAudioStatus {
  supported: boolean; capture_supported: boolean;
  context: { room_generation: string | null; voice_operation: string | null; share_binding_id: string | null };
  phase: GameAudioPhase;
  publication_state: "unknown" | "not_published" | "preparing" | "committed" | "retired";
  requested_mode: "disabled" | GameAudioMode;
  operation_id: string | null; source_identity: string | null; app_label: string | null;
  share_generation: string | null; reason: string | null; cleanup_confirmed: boolean; can_retry: boolean;
  revision: string; captured_blocks: string; encoded_packets: string; admitted_packets: string;
  selected_peer_id: string | null; receivers: GameAudioReceiver[];
}
const record = (value: unknown): Record<string, unknown> => value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
export const gameAudioIdentity = (value: unknown): string | null => typeof value === "string" && value.length > 0 && value.length <= 256 && !/[\u0000-\u001f\u007f]/.test(value) ? value : null;
const decimal = (value: unknown): string | null => typeof value === "string" && /^(0|[1-9][0-9]{0,19})$/.test(value) && (value.length < 20 || value <= "18446744073709551615") ? value : null;
export function emptyGameAudioStatus(): GameAudioStatus {
  return { supported: false, capture_supported: false, context: { room_generation: null, voice_operation: null, share_binding_id: null },
    phase: "unknown", publication_state: "unknown", requested_mode: "disabled", operation_id: null, source_identity: null, app_label: null,
    share_generation: null, reason: null, cleanup_confirmed: false, can_retry: false, revision: "0", captured_blocks: "0", encoded_packets: "0", admitted_packets: "0", selected_peer_id: null, receivers: [] };
}
export function normalizeGameAudioStatus(value: unknown): GameAudioStatus {
  const raw = record(value), context = record(raw.context), unknown = emptyGameAudioStatus();
  const phases = ["disabled", "preparing", "activation_pending", "ready_no_packets", "live", "stopping", "stopped", "failed", "cleanup_unconfirmed"];
  const publications = ["not_published", "preparing", "committed", "retired"];
  const valid = phases.includes(raw.phase as string) && publications.includes(raw.publication_state as string) &&
    typeof raw.supported === "boolean" && typeof raw.capture_supported === "boolean" && typeof raw.cleanup_confirmed === "boolean" && typeof raw.can_retry === "boolean" &&
    decimal(raw.revision) !== null && ["captured_blocks", "encoded_packets", "admitted_packets"].every(key => decimal(raw[key]) !== null) &&
    ["disabled", "include_process_tree", "exclude_lanvox_tree"].includes(raw.requested_mode as string) &&
    typeof raw.context === "object" && raw.context !== null && Array.isArray(raw.receivers) &&
    ["room_generation", "voice_operation", "share_binding_id"].every(key => context[key] === null || gameAudioIdentity(context[key]) !== null) &&
    ["operation_id", "source_identity", "app_label", "reason", "selected_peer_id"].every(key => raw[key] === null || gameAudioIdentity(raw[key]) !== null) &&
    (raw.share_generation === null || decimal(raw.share_generation) !== null);
  // An opaque operation can still be offered to exact-stop when status is unknown.
  if (!valid) return { ...unknown, operation_id: gameAudioIdentity(raw.operation_id) };
  const receivers: GameAudioReceiver[] = [];
  const seen = new Set<string>();
  for (const item of Array.isArray(raw.receivers) ? raw.receivers.slice(0, 64) : []) {
    const peer = record(item), id = gameAudioIdentity(peer.peer_id);
    if (!id || seen.has(id) || !["unknown", "unsupported", "off", "fresh", "stale"].includes(peer.declaration as string) ||
        ["received_packets", "decoded_frames", "rendered_frames"].some(key => decimal(peer[key]) === null) ||
        (peer.member_session_id !== null && gameAudioIdentity(peer.member_session_id) === null) ||
        (peer.share_generation !== null && decimal(peer.share_generation) === null) ||
        typeof peer.volume_percent !== "number" || !Number.isInteger(peer.volume_percent) || peer.volume_percent < 0 || peer.volume_percent > 200 || typeof peer.muted !== "boolean") continue;
    seen.add(id);
    receivers.push({ peer_id: id, member_session_id: gameAudioIdentity(peer.member_session_id), share_generation: decimal(peer.share_generation),
      declaration: peer.declaration as GameAudioReceiver["declaration"], received_packets: decimal(peer.received_packets) ?? "0", decoded_frames: decimal(peer.decoded_frames) ?? "0", rendered_frames: decimal(peer.rendered_frames) ?? "0",
      volume_percent: peer.volume_percent, muted: peer.muted, reason: gameAudioIdentity(peer.reason) });
  }
  return { ...unknown, supported: raw.supported === true, capture_supported: raw.capture_supported === true,
    context: { room_generation: gameAudioIdentity(context.room_generation), voice_operation: gameAudioIdentity(context.voice_operation), share_binding_id: gameAudioIdentity(context.share_binding_id) },
    phase: raw.phase as GameAudioPhase, publication_state: raw.publication_state as GameAudioStatus["publication_state"],
    requested_mode: raw.requested_mode === "include_process_tree" || raw.requested_mode === "exclude_lanvox_tree" ? raw.requested_mode : "disabled",
    operation_id: gameAudioIdentity(raw.operation_id), source_identity: gameAudioIdentity(raw.source_identity), app_label: gameAudioIdentity(raw.app_label), share_generation: decimal(raw.share_generation),
    reason: gameAudioIdentity(raw.reason), cleanup_confirmed: raw.cleanup_confirmed === true, can_retry: raw.can_retry === true && raw.cleanup_confirmed === true && raw.phase !== "cleanup_unconfirmed",
    revision: decimal(raw.revision)!, captured_blocks: decimal(raw.captured_blocks) ?? "0", encoded_packets: decimal(raw.encoded_packets) ?? "0", admitted_packets: decimal(raw.admitted_packets) ?? "0",
    selected_peer_id: gameAudioIdentity(raw.selected_peer_id), receivers };
}
export function normalizeLoopbackSelections(value: unknown): LoopbackSelections {
  const raw = record(value), binding = gameAudioIdentity(raw.share_binding_id), seen = new Set<string>();
  const selections: LoopbackSelection[] = [];
  for (const item of binding && Array.isArray(raw.selections) ? raw.selections.slice(0, 128) : []) {
    const entry = record(item), id = gameAudioIdentity(entry.selection_id), label = gameAudioIdentity(entry.app_label);
    if (!id || !label || seen.has(id) || (entry.bound_video_source_id !== null && gameAudioIdentity(entry.bound_video_source_id) === null)) continue;
    seen.add(id); selections.push({ selection_id: id, app_label: label, bound_video_source_id: gameAudioIdentity(entry.bound_video_source_id) });
  }
  return { share_binding_id: binding, selections };
}
export function gameAudioPhaseLabel(status: GameAudioStatus): string {
  switch (status.phase) {
    case "disabled": return "未共享系统声音";
    case "preparing": case "activation_pending": return "正在准备伴音";
    case "ready_no_packets": return "已准备，等待音频数据";
    case "live": return "正在采集伴音";
    case "stopping": return "正在停止并释放伴音";
    case "cleanup_unconfirmed": return "发送许可已关闭，资源释放尚未确认";
    case "stopped": return "伴音已停止，请显式重新开启";
    case "failed": return "伴音启动失败";
    default: return "伴音状态尚未确认";
  }
}

/** Keep native diagnostics in the DTO; only reviewed user-facing text is rendered. */
export function gameAudioReasonLabel(reason: string | null): string | null {
  if (reason === null) return null;
  switch (reason) {
    case "unsupported_os": return "当前系统不支持进程伴音采集。";
    case "disabled": return "伴音采集尚未开启。";
    case "cleanup_unconfirmed": return "上一次伴音资源尚未释放，请等待清理完成。";
    case "access_denied": return "系统拒绝访问该应用的声音。";
    case "target_exited": return "所选应用已退出，请重新选择。";
    case "identity_changed": return "所选应用身份已变化，请重新选择。";
    case "unsupported_format": return "该应用的音频格式暂不支持。";
    case "device_lost": return "音频设备已断开或不可用。";
    case "activation_failed": return "系统未能启动伴音采集。";
    case "timeout": return "系统启动伴音采集超时，请等待资源清理。";
    case "owner_failed": return "伴音采集遇到异常，请等待资源清理。";
    case "canceled": return "伴音操作已取消。";
    case "codec_failed": return "伴音编码失败。";
    case "share_changed": return "共享状态已变化，请重新选择伴音范围。";
    case "publication_timeout": return "伴音共享准备超时，请等待资源清理。";
    default: return "伴音遇到问题，具体原因尚未确认。";
  }
}
