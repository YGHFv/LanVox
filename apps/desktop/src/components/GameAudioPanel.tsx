import { useEffect, useRef, useState } from "react";
import { lanvoxApi, isTauri } from "../lib/lanvoxApi";
import { emptyGameAudioStatus, gameAudioPhaseLabel, gameAudioReasonLabel, type GameAudioMode, type GameAudioStatus, type LoopbackSelections } from "../lib/gameAudio";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { Select, peerName } from "./ui";

const noSelections: LoopbackSelections = { share_binding_id: null, selections: [] };
const terminal = (status: GameAudioStatus) => ["disabled", "stopped", "failed"].includes(status.phase);

/** Selection is a draft. Only an explicit click may request a native grant. */
export function GameAudioPanel({ sharing, sourceId, sourceGeneration, shareBusy }: {
  sharing: boolean; sourceId: string | null; sourceGeneration: string | null | undefined; shareBusy: boolean;
}) {
  const { snapshot, busy: roomBusy, voiceLifecycle, voicePending } = useLanVoxStore();
  const [status, setStatus] = useState<GameAudioStatus>(emptyGameAudioStatus);
  const [selections, setSelections] = useState<LoopbackSelections>(noSelections);
  const [mode, setMode] = useState<GameAudioMode | "">("");
  const [selectionId, setSelectionId] = useState("");
  const [pending, setPending] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const epoch = useRef(0), mutation = useRef(0), listRequest = useRef(0);
  const pendingRef = useRef(false), statusRef = useRef(status);
  statusRef.current = status;
  const contextKey = JSON.stringify([snapshot.connected, snapshot.local_peer_id, snapshot.ticket_uri, roomBusy, voicePending,
    voiceLifecycle?.generation, voiceLifecycle?.operation, voiceLifecycle?.phase, sharing, sourceId, sourceGeneration, shareBusy]);
  const contextRef = useRef(contextKey);
  const invalidContext = contextRef.current !== contextKey;
  // Render-time invalidation also fences promises before the effect is run.
  if (invalidContext) { contextRef.current = contextKey; ++epoch.current; ++listRequest.current; }
  const unavailable = !isTauri || !snapshot.connected || !!roomBusy || voicePending;
  const selectable = !unavailable && sharing && !shareBusy && status.capture_supported && status.phase !== "unknown";

  useEffect(() => {
    setStatus(emptyGameAudioStatus()); setSelections(noSelections); setSelectionId(""); setMode("");
    setPending(false); pendingRef.current = false; setLoading(false); setError(null);
    if (!isTauri || !snapshot.connected || roomBusy || voicePending) return;
    let disposed = false, inFlight = false;
    const currentEpoch = epoch.current;
    const poll = async () => {
      if (inFlight || disposed || pendingRef.current) return;
      inFlight = true;
      const serial = mutation.current;
      try {
        const next = await lanvoxApi.getGameAudioStatus();
        if (disposed || currentEpoch !== epoch.current || serial !== mutation.current) return;
        const old = statusRef.current;
        // Native context changes expire the selection registry and consent draft.
        if (old.context.room_generation !== next.context.room_generation || old.context.voice_operation !== next.context.voice_operation ||
            old.context.share_binding_id !== next.context.share_binding_id) {
          ++listRequest.current; setSelections(noSelections); setSelectionId(""); setMode(""); setLoading(false);
        }
        setStatus(next);
      } catch {
        if (!disposed && currentEpoch === epoch.current && serial === mutation.current) {
          setStatus({ ...emptyGameAudioStatus(), operation_id: statusRef.current.operation_id });
          setError("伴音状态尚未确认，请刷新或停止当前操作。");
        }
      } finally { inFlight = false; }
    };
    void poll();
    const timer = setInterval(() => void poll(), 500);
    return () => { disposed = true; clearInterval(timer); ++epoch.current; ++listRequest.current; };
  }, [contextKey]);

  async function refreshSelections() {
    const request = ++listRequest.current, stamp = epoch.current, serial = mutation.current;
    setLoading(true); setError(null);
    try {
      const next = await lanvoxApi.listLoopbackSelections();
      if (stamp !== epoch.current || request !== listRequest.current || serial !== mutation.current) return;
      // A stale list from the predecessor share can never authorize its successor.
      if (next.share_binding_id !== statusRef.current.context.share_binding_id) {
        setSelections(noSelections); setSelectionId(""); return;
      }
      setSelections(next);
      setSelectionId(current => next.selections.some(item => item.selection_id === current) ? current : "");
    } catch {
      if (stamp === epoch.current && request === listRequest.current) { setSelections(noSelections); setSelectionId(""); setError("无法读取伴音应用，请刷新后重新选择。"); }
    } finally { if (stamp === epoch.current && request === listRequest.current) setLoading(false); }
  }

  async function mutate(action: () => Promise<GameAudioStatus>) {
    if (pendingRef.current) return;
    const stamp = epoch.current, serial = ++mutation.current;
    ++listRequest.current; setLoading(false); setError(null); setPending(true); pendingRef.current = true;
    try {
      const next = await action();
      if (stamp !== epoch.current || serial !== mutation.current) return;
      setStatus(next);
      // Publication can rotate the binding atomically; never replay the draft.
      if (selections.share_binding_id !== next.context.share_binding_id) { setSelections(noSelections); setSelectionId(""); setMode(""); }
    } catch {
      if (stamp === epoch.current && serial === mutation.current) {
        setStatus({ ...emptyGameAudioStatus(), operation_id: statusRef.current.operation_id });
        setSelections(noSelections); setSelectionId("");
        setError("伴音操作未确认，请刷新状态或停止当前操作后重试。");
      }
    } finally {
      if (stamp === epoch.current && serial === mutation.current) { pendingRef.current = false; setPending(false); }
    }
  }
  const binding = selections.share_binding_id;
  const currentBinding = !!binding && binding === status.context.share_binding_id;
  const chosen = selections.selections.find(item => item.selection_id === selectionId && (!item.bound_video_source_id || item.bound_video_source_id === sourceId));
  const canStart = selectable && !invalidContext && !pending && terminal(status) && status.cleanup_confirmed && status.can_retry && currentBinding && !!mode &&
    (mode === "exclude_lanvox_tree" || !!chosen);
  const selectedReceiver = status.receivers.find(peer => peer.peer_id === status.selected_peer_id);
  const receiveDisabled = unavailable || invalidContext || pending || !status.supported;
  const phasesActive = !terminal(status) && status.phase !== "unknown";
  const reasonLabel = gameAudioReasonLabel(status.reason);
  const cleanupPending = !status.cleanup_confirmed && ["stopping", "cleanup_unconfirmed", "stopped", "failed"].includes(status.phase);
  return <div className="panel game-audio-panel" role="region" aria-label="共享伴音" style={{ padding: "12px", minWidth: 0, overflowWrap: "anywhere" }}>
    <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
      <strong>共享伴音</strong><span role="status">{invalidContext ? "伴音状态尚未确认" : gameAudioPhaseLabel(status)}</span>
      {status.operation_id && <button className="btn btn-subtle btn-sm" disabled={pending || invalidContext} onClick={() => void mutate(() => lanvoxApi.stopGameAudio(status.operation_id!))}>停止伴音</button>}
    </div>
    {!isTauri && <p className="muted">浏览器演示不采集或播放系统伴音。</p>}
    {status.operation_id && <p className="muted">原生确认范围：{status.requested_mode === "exclude_lanvox_tree" ? "除 LanVox 外的系统声音" : status.requested_mode === "include_process_tree" ? `该应用及子进程 · ${status.app_label ?? "应用名称未提供"}` : "范围尚未确认"}</p>}
    {isTauri && !status.capture_supported && <p className="muted">当前原生后端未确认进程伴音采集可用；接收功能以原生状态为准。</p>}
    {status.phase === "live" && <p className="muted">本机已取得音频数据；{status.publication_state === "committed" ? "共享事务已提交" : "共享事务尚未提交"}。不代表对端已收到或听到。</p>}
    {cleanupPending && <p className="muted">资源释放尚未确认，无法重新开启伴音。</p>}
    {snapshot.deafened && <p className="muted">耳聋已关闭全部本地播放；已经授权的伴音仍可能继续发送。</p>}
    <p className="muted">伴音默认关闭；麦克风静音与按住说话只控制人声。切换共享源或重新入房后需重新开启。</p>
    <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
      <Select ariaLabel="伴音模式" value={mode} disabled={!selectable || pending || phasesActive} options={[
        { value: "", label: "请选择伴音范围" }, { value: "include_process_tree", label: "该应用及子进程的声音" }, { value: "exclude_lanvox_tree", label: "除 LanVox 外的系统声音" },
      ]} onChange={value => { setMode(value as GameAudioMode); setSelectionId(""); }} />
      <button className="btn btn-subtle btn-sm" disabled={!selectable || pending || loading || phasesActive} onClick={() => void refreshSelections()}>刷新伴音应用</button>
      {mode === "include_process_tree" && <Select ariaLabel="伴音应用" value={selectionId} disabled={!selectable || pending || loading || phasesActive} options={[
        { value: "", label: "请选择伴音应用" }, ...selections.selections.filter(item => !item.bound_video_source_id || item.bound_video_source_id === sourceId).map(item => ({ value: item.selection_id, label: item.app_label })),
      ]} onChange={setSelectionId} />}
      <button className="btn btn-primary btn-sm" disabled={!canStart} onClick={() => { if (canStart && mode && binding) void mutate(() => lanvoxApi.startGameAudio({ mode, selection_id: mode === "include_process_tree" ? selectionId : null, share_binding_id: binding })); }}>开启伴音</button>
    </div>
    {mode === "include_process_tree" && <p className="muted">可能包含该应用的其他窗口或标签页；启动器与游戏可能属于不同进程。</p>}
    {mode === "exclude_lanvox_tree" && <p className="muted">将共享通知和其他应用的声音。排除 LanVox 不保证消除所有回声；开启后才开始采集。</p>}
    {reasonLabel && <p className="muted">{reasonLabel}</p>}
    <p className="mono muted">当前操作：采集 {status.captured_blocks} 块 · 编码 {status.encoded_packets} 包 · 发送接纳 {status.admitted_packets} 包</p>
    <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
      <Select ariaLabel="接收伴音来源" value={status.selected_peer_id ?? ""} disabled={receiveDisabled} options={[
        { value: "", label: "不播放伴音" }, ...status.receivers.filter(peer => peer.declaration === "fresh" || peer.peer_id === status.selected_peer_id).map(peer => ({ value: peer.peer_id, label: `${peerName(peer.peer_id)} · ${peer.declaration === "fresh" ? "声明含伴音" : "声明未确认"}` })),
      ]} onChange={value => void mutate(() => lanvoxApi.selectGameAudioPeer(value || null))} />
      {selectedReceiver && <>
        <label style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap", minWidth: 0 }}>伴音音量
          <input style={{ maxWidth: "100%" }} aria-label="伴音音量" type="range" min="0" max="200" value={selectedReceiver.volume_percent} disabled={receiveDisabled} onChange={event => void mutate(() => lanvoxApi.setGameAudioVolume(selectedReceiver.peer_id, Number(event.target.value)))} />
          <span>{selectedReceiver.volume_percent}%</span>
        </label>
        <button className="btn btn-subtle btn-sm" aria-pressed={selectedReceiver.muted} disabled={receiveDisabled} onClick={() => void mutate(() => lanvoxApi.setGameAudioMuted(selectedReceiver.peer_id, !selectedReceiver.muted))}>{selectedReceiver.muted ? "取消伴音静音" : "静音伴音"}</button>
      </>}
    </div>
    {selectedReceiver && <p className="mono muted">接收 {selectedReceiver.received_packets} 包 · 解码 {selectedReceiver.decoded_frames} 帧 · 输出回调 {selectedReceiver.rendered_frames} 帧{snapshot.deafened || selectedReceiver.muted ? " · 本地播放已关闭" : ""}（计数不证明扬声器实际可听）</p>}
    {error && <p role="alert">{error}</p>}
  </div>;
}
