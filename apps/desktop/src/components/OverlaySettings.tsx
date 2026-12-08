import { useEffect, useRef, useState } from "react";
import { isTauri } from "../lib/lanvoxApi";
import { overlayApi } from "../lib/overlayApi";
import {
  overlayCanOpen, overlayReasonLabel, overlayStatusLabel, unsupportedOverlayStatus,
  type OverlayCorner, type OverlayStatus,
} from "../lib/overlay";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { Select } from "./ui";

/** Main-window controls only. HUD content stays native and is not sent to TS. */
export function OverlaySettings() {
  const platform = useLanVoxStore((state) => state.platformInfo);
  const connected = useLanVoxStore((state) => state.snapshot.connected);
  const localPeer = useLanVoxStore((state) => state.snapshot.local_peer_id);
  const busy = useLanVoxStore((state) => state.busy);
  const [corner, setCorner] = useState<OverlayCorner>("top_right");
  const [status, setStatus] = useState<OverlayStatus | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const epoch = useRef(0);
  const serial = useRef(0);
  const requestBusy = useRef(false);
  const trustedOperation = useRef<string | null>(null);
  const trustedContext = useRef<string | null>(null);
  const refresh = useRef<() => Promise<void>>(async () => {});
  const windows = isTauri && platform?.os === "windows" && !platform.is_mobile;
  const unsupported = !isTauri || (platform !== null && !windows);

  function accept(next: OverlayStatus) {
    setStatus(next);
    trustedOperation.current = next.operation_id;
    trustedContext.current = next.context_id;
    setError(null);
  }

  useEffect(() => {
    const effectEpoch = ++epoch.current;
    ++serial.current;
    // Display/context epochs expire here, but a previously validated exact
    // cleanup target survives busy/room changes until a trusted status replaces
    // it. Native exact-close cannot retire a successor with a different ID.
    trustedContext.current = null;
    requestBusy.current = false;
    setPending(false);
    setError(null);
    setStatus(unsupported ? unsupportedOverlayStatus() : null);
    let disposed = false;
    const current = (request: number) => !disposed && epoch.current === effectEpoch && serial.current === request;
    const read = async () => {
      if (!windows || busy || requestBusy.current || disposed) return;
      const request = ++serial.current;
      requestBusy.current = true;
      setPending(true);
      try {
        const next = await overlayApi.getStatus();
        if (current(request)) accept(next);
      } catch {
        if (current(request)) {
          setStatus(null);
          trustedContext.current = null;
          setError("无法确认悬浮层状态；可检查状态，或关闭上次确认的悬浮层。");
        }
      } finally {
        if (current(request)) {
          requestBusy.current = false;
          setPending(false);
        }
      }
    };
    refresh.current = read;
    void read();
    const timer = windows ? window.setInterval(() => {
      if (!document.hidden) void read();
    }, 1_000) : undefined;
    const onVisibility = () => { if (!document.hidden) void read(); };
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      disposed = true;
      ++epoch.current;
      ++serial.current;
      if (timer !== undefined) window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisibility);
      refresh.current = async () => {};
      // Closing Settings is not consent to close the native HUD. Native owns
      // room/voice/main-window retirement; no unqualified close from cleanup.
    };
  }, [windows, unsupported, connected, localPeer, busy]);

  async function mutate(action: "open" | "close") {
    if (!windows || busy || requestBusy.current) return;
    // Close can use only a previously validated operation. A malformed DTO's
    // operation_id is never extracted. Unknown status never authorizes reopen.
    const operation = trustedOperation.current;
    const contextId = trustedContext.current;
    if (action === "open" && (!connected || !overlayCanOpen(status))) return;
    if (action === "open" && contextId === null) return;
    if (action === "close" && !operation) return;
    const requestEpoch = epoch.current;
    const originatingPeer = useLanVoxStore.getState().snapshot.local_peer_id;
    const request = ++serial.current;
    requestBusy.current = true;
    setPending(true);
    setError(null);
    const current = () => epoch.current === requestEpoch && serial.current === request;
    const canInvoke = () => {
      const live = useLanVoxStore.getState();
      return current() && trustedContext.current === contextId && !live.busy &&
        live.snapshot.connected && live.snapshot.local_peer_id === originatingPeer;
    };
    try {
      const next = action === "open"
        ? await overlayApi.open(corner, contextId!, canInvoke)
        : await overlayApi.close(operation!);
      if (current()) accept(next);
    } catch {
      if (current()) {
        setStatus(null);
        trustedContext.current = null;
        setError("操作结果尚未确认；请检查状态，确认资源已释放后再开启。");
      }
    } finally {
      if (current()) {
        requestBusy.current = false;
        setPending(false);
      }
    }
  }

  const displayed = unsupported ? unsupportedOverlayStatus() : status;
  const checked = displayed?.phase === "visible" || displayed?.phase === "opening";
  const stopping = displayed?.phase === "closing";
  const canOpen = windows && connected && overlayCanOpen(displayed);
  const closeNeeded = displayed === null || displayed.phase === "opening" || displayed.phase === "visible" ||
    ((displayed.phase === "failed" || displayed.phase === "disabled") && !displayed.cleanup_confirmed);
  const canClose = windows && trustedOperation.current !== null && !stopping && closeNeeded;
  const switchDisabled = pending || Boolean(busy) || (checked ? !canClose : !canOpen);
  const reason = overlayReasonLabel(displayed?.reason ?? null);
  const positionDisabled = pending || Boolean(busy) || !windows || !overlayCanOpen(displayed);

  return (
    <div className="settings-group" aria-label="桌面透明悬浮层设置">
      <h4>桌面透明悬浮层</h4>
      <p className="muted-sm">仅显示房间与本人发言状态，鼠标点击穿透到下方应用。关闭设置页后继续显示，不会自动开启共享或语音。</p>
      <label className="switch-row">
        <span><strong>显示桌面悬浮层</strong><small>每次手动开启；离房或语音会话变更后需重新开启</small></span>
        <input type="checkbox" role="switch" aria-label="显示桌面悬浮层" checked={checked}
          disabled={switchDisabled} onChange={(event) => void mutate(event.target.checked ? "open" : "close")} />
        <span className="switch-ui" aria-hidden="true" />
      </label>
      <label className="field-label">下次开启的位置</label>
      <Select ariaLabel="悬浮层位置" value={corner} disabled={positionDisabled}
        onChange={(value) => setCorner(value as OverlayCorner)} options={[
          { value: "top_left", label: "左上角" }, { value: "top_right", label: "右上角" },
          { value: "bottom_left", label: "左下角" }, { value: "bottom_right", label: "右下角" },
        ]} />
      <p role="status" aria-label="悬浮层状态" className="muted-sm">{overlayStatusLabel(displayed)}</p>
      {reason && <p className="muted-sm">{reason}</p>}
      {windows && !connected && <p className="muted-sm">请先加入房间，再手动开启悬浮层。</p>}
      {displayed && !displayed.cleanup_confirmed && !["opening", "visible"].includes(displayed.phase) &&
        <p className="muted-sm">资源退出尚未确认，暂不能重新开启。</p>}
      {error && <p role="alert" className="field-error">{error}</p>}
      <div className="form-actions">
        <button type="button" className="btn btn-subtle btn-sm" disabled={!windows || pending || Boolean(busy)}
          onClick={() => void refresh.current()}>{pending ? "正在同步…" : "检查悬浮层状态"}</button>
        {displayed?.phase === "failed" && <button type="button" className="btn btn-subtle btn-sm"
          disabled={pending || Boolean(busy) || !canOpen} onClick={() => void mutate("open")}>重试开启</button>}
        {canClose && !checked && <button type="button" className="btn btn-subtle btn-sm" disabled={pending || Boolean(busy)}
          onClick={() => void mutate("close")}>关闭上次确认的悬浮层</button>}
      </div>
      <p className="muted-sm">仅支持 Windows 桌面；独占全屏或受保护的游戏窗口可能无法显示。悬浮层不接收发言按键，窗口内 PTT 请返回主窗口使用。</p>
    </div>
  );
}
