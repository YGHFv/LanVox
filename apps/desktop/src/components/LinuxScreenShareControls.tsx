import { useEffect, useState } from "react";
import { ScreenShare, Square } from "lucide-react";
import { linuxScreenShareApi } from "../lib/linuxScreenShareApi";
import { LinuxScreenShareController, type LinuxShareView } from "../lib/linuxScreenShareController";
import { linuxShareReasonLabel } from "../lib/linuxScreenShare";
import { useLanVoxStore } from "../store/useLanVoxStore";

// Survives component retirement: a late reservation still belongs to its controller.
const controller = new LinuxScreenShareController(linuxScreenShareApi);
function currentScope(): string {
  const { snapshot, voiceLifecycle } = useLanVoxStore.getState();
  return JSON.stringify([snapshot.connected, snapshot.local_peer_id, snapshot.ticket_uri,
    voiceLifecycle?.generation, voiceLifecycle?.operation, voiceLifecycle?.phase]);
}

function statusLabel(view: LinuxShareView): string {
  if (view.stopWanted || view.stopPending) return "正在停止共享，请等待结束确认…";
  if (view.availability === "unsupported") return "此系统暂不支持共享屏幕；仍可观看队友共享。";
  if (view.availability === "uncertain") return "共享状态尚未确认，请检查状态；仍可停止上次共享。";
  if (view.startPending) return "正在打开系统共享窗口…";
  switch (view.status?.phase) {
    case "preparing": return "请在系统窗口选择共享内容，可随时取消。";
    case "waiting_format": case "waiting_frame": return "正在等待共享画面…";
    case "active": return view.status.publication === "committed" ? "正在共享屏幕。" : "画面已就绪，正在准备发送…";
    case "stopping": return "正在停止共享，请等待结束确认…";
    case "blocked": return "尚未确认上次共享已结束，暂不能再次开始。";
    case "stopped": return view.status.cleanup === "not_started" ? "共享尚未启动，本次请求已结束。" :
      view.status.cleanup === "confirmed" ? "共享已停止。" : "正在结束共享，请等待确认…";
    case "failed": return "共享未能完成，请检查状态后重试。";
    case "idle": return "通过系统窗口选择要共享的窗口或屏幕。";
    case "unsupported": return "此系统暂不支持共享屏幕；仍可观看队友共享。";
    default: return "正在检查屏幕共享支持…";
  }
}

/** Controls only: existing ScreenStage retains all remote watching/layout logic. */
export function LinuxScreenShareControls() {
  const { snapshot, voiceLifecycle, busy } = useLanVoxStore();
  const [view, setView] = useState(() => controller.snapshot());
  const scope = JSON.stringify([snapshot.connected, snapshot.local_peer_id, snapshot.ticket_uri,
    voiceLifecycle?.generation, voiceLifecycle?.operation, voiceLifecycle?.phase]);
  useEffect(() => {
    const unsubscribe = controller.subscribe(() => setView(controller.snapshot()));
    controller.setScope(scope);
    void controller.refresh(true);
    setView(controller.snapshot());
    const timer = window.setInterval(() => { if (!document.hidden) void controller.refresh(); }, 1000);
    return () => {
      unsubscribe();
      window.clearInterval(timer);
      controller.setScope(null);
    };
  }, [scope]);
  const canStart = view.canStart && snapshot.connected && !busy;
  const reason = view.availability === "available" ? linuxShareReasonLabel(view.status?.reason ?? null) : null;
  return <div className="stage-toolbar" style={{ flexWrap: "wrap" }}>
    <div style={{ flexBasis: "100%", minWidth: 0 }}>
      <p role="status" aria-label="屏幕共享状态">{statusLabel(view)}</p>
      {reason && <p>{reason}</p>}
      {view.status?.cleanup === "pending" && ["stopped", "failed"].includes(view.status.phase) &&
        <p>正在结束上次共享，暂不能再次开始。</p>}
    </div>
    <span className="toolbar-field">15 帧/秒</span>
    <button type="button" className="btn btn-primary btn-sm" disabled={!canStart} onClick={() => void controller.start(15, () =>
      currentScope() === scope && useLanVoxStore.getState().snapshot.connected && !useLanVoxStore.getState().busy)}>
      <ScreenShare size={12} />选择窗口或屏幕</button>
    {view.canStop && <button type="button" className="btn btn-danger-ghost btn-sm" disabled={view.stopPending}
      onClick={() => void controller.stop()}><Square size={12} />{view.startPending || view.status?.phase === "preparing" ? "取消共享" : "停止共享"}</button>}
    <button type="button" className="btn btn-subtle btn-sm" disabled={view.startPending || view.stopPending}
      onClick={() => void controller.refresh(true)}>检查共享状态</button>
  </div>;
}
