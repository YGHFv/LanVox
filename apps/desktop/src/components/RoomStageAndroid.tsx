import { useEffect, useRef, useState } from "react";
import { Monitor, ScreenShare, Square } from "lucide-react";
import { isTauri } from "../lib/lanvoxApi";
import { androidScreenShareApi } from "../lib/androidScreenShareApi";
import { androidShareCanStart, androidShareLive, androidSharePreviewKey, androidShareReasonLabel,
  androidShareStatusLabel, unsupportedAndroidScreenShare, type AndroidScreenShareStatus } from "../lib/androidScreenShare";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { AndroidSharePreview } from "./AndroidSharePreview";
import { VideoCanvas } from "./VideoCanvas";
import { GameAudioPanel } from "./GameAudioPanel";
import { peerName } from "./ui";

function currentRoomScope() {
  const { snapshot, voiceLifecycle } = useLanVoxStore.getState();
  return JSON.stringify([snapshot.connected, snapshot.local_peer_id, snapshot.ticket_uri,
    voiceLifecycle?.generation, voiceLifecycle?.operation, voiceLifecycle?.phase]);
}

/** Android owns consent and exact source lifetime. This UI never starts voice,
 * submits pixels, enumerates desktop handles, or persists an enabled flag. */
export function RoomStageAndroid() {
  const { snapshot, platformInfo, voiceLifecycle, busy, remoteVideoPeers, preferences } = useLanVoxStore();
  const supportedPlatform = isTauri && platformInfo?.os === "android";
  const [status, setStatus] = useState<AndroidScreenShareStatus | null>(null);
  const [statusScope, setStatusScope] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [fps, setFps] = useState<15 | 30>(15);
  const [watched, setWatched] = useState<string | null>(null);
  const epoch = useRef(0), serial = useRef(0), locked = useRef(false), mutating = useRef(false);
  const trusted = useRef({ operation: null as string | null, context: null as string | null });
  const refresh = useRef<() => Promise<void>>(async () => {});
  const room = JSON.stringify([snapshot.connected, snapshot.local_peer_id, snapshot.ticket_uri,
    voiceLifecycle?.generation, voiceLifecycle?.operation, voiceLifecycle?.phase]);
  const scope = useRef(room);
  scope.current = room;
  const displayed = supportedPlatform ? statusScope === room && !busy ? status : null : unsupportedAndroidScreenShare();
  const preview = androidSharePreviewKey(displayed);

  function accept(next: AndroidScreenShareStatus) {
    trusted.current = { operation: next.operation_id, context: next.context_id };
    setStatus(next);
    setStatusScope(currentRoomScope());
    setError(null);
  }
  useEffect(() => {
    const owner = ++epoch.current;
    ++serial.current;
    trusted.current.context = null;
    locked.current = false;
    mutating.current = false;
    setPending(false);
    setStatus(null);
    setError(null);
    let disposed = false;
    const current = (request: number) => !disposed && epoch.current === owner && serial.current === request && currentRoomScope() === room;
    const read = async () => {
      if (disposed || !supportedPlatform || busy || locked.current) return;
      const request = ++serial.current;
      locked.current = true;
      // Background polls do not disable the stop button or clear good pixels.
      try {
        const next = await androidScreenShareApi.getStatus();
        if (current(request)) accept(next);
      } catch {
        if (current(request)) {
          setStatus(null);
          trusted.current.context = null;
          setError("共享状态尚未确认，请检查状态；仍可停止上次确认的共享。");
        }
      } finally { if (current(request)) locked.current = false; }
    };
    refresh.current = read;
    void read();
    const timer = window.setInterval(() => { if (!document.hidden) void read(); }, 1000);
    return () => {
      disposed = true;
      ++epoch.current;
      ++serial.current;
      window.clearInterval(timer);
      refresh.current = async () => {};
      // Native room/media observers revoke authority. Do not call generic stop
      // or consume another operation's consent on a React cleanup.
    };
  }, [supportedPlatform, room, busy]);

  useEffect(() => { if (watched && !remoteVideoPeers.some(peer => peer.peer_id === watched)) setWatched(null); }, [remoteVideoPeers, watched]);

  async function mutate(action: "start" | "stop") {
    if (!supportedPlatform || busy || mutating.current) return;
    const operation = trusted.current.operation, context = trusted.current.context;
    if (action === "start" && (locked.current || !androidShareCanStart(displayed) || !snapshot.connected || !context)) return;
    if (action === "stop" && !operation) return;
    const owner = epoch.current, originatingRoom = scope.current;
    const request = ++serial.current;
    locked.current = true;
    mutating.current = true;
    setPending(true);
    setStatus(null); // Clear local preview before any queued stop/start work.
    setError(null);
    const current = () => epoch.current === owner && serial.current === request && scope.current === originatingRoom && currentRoomScope() === originatingRoom;
    const canInvoke = () => current() && trusted.current.context === context &&
      !useLanVoxStore.getState().busy && useLanVoxStore.getState().snapshot.connected;
    try {
      const next = action === "start"
        ? await androidScreenShareApi.start(context!, fps, canInvoke)
        : await androidScreenShareApi.stop(operation!);
      if (current()) accept(next);
      else if (action === "start" && next.operation_id) {
        // Reservation already crossed IPC before unmount/context retirement.
        // Close only that late validated reservation; never replay a fresh start.
        void androidScreenShareApi.stop(next.operation_id).catch(() => {});
      }
    } catch {
      if (current()) {
        trusted.current.context = null;
        setStatus(null);
        setError("共享操作结果尚未确认，请检查状态后再操作。");
      }
    } finally {
      if (current()) { locked.current = false; mutating.current = false; setPending(false); }
    }
  }

  const canStart = supportedPlatform && snapshot.connected && androidShareCanStart(displayed) && !busy && !pending;
  const needsStop = trusted.current.operation !== null && (displayed === null || !displayed.cleanup_confirmed);
  const reason = androidShareReasonLabel(displayed?.reason ?? null);
  const peer = watched ? remoteVideoPeers.find(peer => peer.peer_id === watched) : null;
  return <><section className="panel stage-panel" aria-label="屏幕共享">
    <div className="stage-head" style={{ flexWrap: "wrap" }}>
      <span className="stage-title"><Monitor size={14} /> 屏幕共享</span>
      {remoteVideoPeers.length > 0 && <div className="stage-watch-tabs" role="tablist" aria-label="观看画面切换" style={{ flexWrap: "wrap" }}>
        <button className="btn btn-subtle btn-sm" role="tab" aria-selected={!watched} onClick={() => setWatched(null)}>我的共享</button>
        {remoteVideoPeers.map(item => <button key={item.peer_id} className="btn btn-subtle btn-sm" role="tab"
          aria-selected={watched === item.peer_id} onClick={() => setWatched(item.peer_id)}>{peerName(item.peer_id)}</button>)}
      </div>}
    </div>
    <div className="stage-viewport" style={{ padding: preview || peer ? 0 : 24 }}>
      {peer ? <VideoCanvas key={peer.peer_id} source={peer.peer_id} fit={preferences.viewerFit} />
        : preview ? <AndroidSharePreview key={preview} identity={preview} fit={preferences.viewerFit} />
          : <div className="stage-placeholder"><ScreenShare size={24} /><strong>共享手机屏幕</strong>
            <small>点击后通过系统窗口选择共享内容。屏幕共享不会开启麦克风或共享系统声音。</small></div>}
    </div>
    <div className="stage-toolbar" style={{ flexWrap: "wrap", overflowWrap: "anywhere" }}>
      <div style={{ flexBasis: "100%", minWidth: 0 }}>
        <p role="status" aria-label="手机屏幕共享状态">{androidShareStatusLabel(displayed)}</p>
        {androidShareLive(displayed) && <p>本地画面已就绪{displayed?.publication === "committed" ? "，共享已开始。" : "，正在准备发送。"}</p>}
        {reason && <p>{reason}</p>}
        {supportedPlatform && snapshot.connected && displayed?.supported && displayed.context_id === null && !pending &&
          <p>请先通过上方语音控制加入语音，再共享手机屏幕。此处不会自动申请麦克风权限。</p>}
        {displayed && !displayed.cleanup_confirmed && ["stopped", "failed", "disabled"].includes(displayed.phase) &&
          <p>尚未确认上次共享已结束，暂不能再次开始。</p>}
        {error && <p role="alert">{error}</p>}
      </div>
      <label className="toolbar-field">共享帧率<select aria-label="手机共享帧率" value={fps} disabled={!canStart}
        onChange={event => setFps(event.target.value === "30" ? 30 : 15)}><option value="15">15 帧/秒</option><option value="30">30 帧/秒</option></select></label>
      <button type="button" className="btn btn-primary btn-sm" disabled={!canStart} onClick={() => void mutate("start")}>
        <ScreenShare size={12} />共享手机屏幕</button>
      {needsStop && <button type="button" className="btn btn-danger-ghost btn-sm" disabled={!supportedPlatform || pending || Boolean(busy)}
        onClick={() => void mutate("stop")}><Square size={12} />停止共享</button>}
      <button type="button" className="btn btn-subtle btn-sm" disabled={!supportedPlatform || pending || Boolean(busy)}
        onClick={() => void refresh.current()}>检查共享状态</button>
    </div>
  </section>
    <GameAudioPanel sharing={false} sourceId={null} sourceGeneration={null} shareBusy={pending} />
  </>;
}
