import { useEffect, useState, type ReactNode } from "react";
import { Activity, ArrowUpRight, AudioLines, Check, ChevronDown, ChevronRight, Clock3, Cpu, Expand, Gamepad2, Headphones, Layers3, LockKeyhole, Maximize2, Mic, MicOff, Monitor, MonitorUp, Network, Radio, ScreenShare, ShieldCheck, Sparkles, Volume2, Zap } from "lucide-react";
import { isBrowserDemo } from "../lib/lanvoxApi";
import { useLanVoxStore, type Preferences } from "../store/useLanVoxStore";
import { NetGraph, NetworkPanel } from "./NetworkPanel";
import { Badge, IconButton, peerName, topologyLabel } from "./ui";

function StageSelect({ label, value, children, onChange }: { label: string; value: string; children: ReactNode; onChange: (value: string) => void }) {
  return <label className="stage-select"><span>{label}</span><div><select aria-label={label} value={value} onChange={(event) => onChange(event.target.value)}>{children}</select><ChevronDown size={12} /></div></label>;
}

function ScreenStage() {
  const { preferences, setPreferences, netGraphOpen, notify } = useLanVoxStore();
  const [immersive, setImmersive] = useState(false);
  useEffect(() => {
    if (!immersive) return;
    const handle = (event: KeyboardEvent) => { if (event.key === "Escape") setImmersive(false); };
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, [immersive]);
  return <section className={`screen-section ${immersive ? "stage-immersive" : ""}`} aria-label="屏幕共享工作区">
    <div className="stage-section-heading"><span><Monitor size={15} /> 屏幕共享 <Badge>PHASE 2</Badge></span><IconButton label={immersive ? "退出专注视图" : "展开专注视图"} onClick={() => setImmersive(!immersive)}>{immersive ? <Maximize2 size={15} /> : <Expand size={15} />}</IconButton></div>
    <div className="screen-viewport"><div className="viewport-grid" aria-hidden="true" /><div className="viewport-top"><Badge><span className="status-dot" /> 等待共享画面</Badge><span className="mono">{preferences.resolution} / {preferences.fps} FPS / {preferences.codec}</span></div><div className="screen-empty"><div className="screen-empty-icon"><MonitorUp size={34} strokeWidth={1.4} /><span><Gamepad2 size={15} /></span></div><h2>下一场精彩，值得一起看。</h2><p>把你的游戏画面，带到队友面前。<br />原生零拷贝渲染管线，已为下一阶段预留位置。</p><button type="button" className="button button-stage" onClick={() => notify("屏幕捕获、硬件编码与 HWND 渲染将在 Phase 2 接入。当前仅可预设共享参数，不会开始录屏或推流。 ")}><ScreenShare size={15} /> 共享屏幕 <Badge>即将到来</Badge></button><span className="stage-disclaimer"><LockKeyhole size={10} /> 尚未捕获任何窗口或系统音频</span></div><div className="viewport-bottom"><span><span className="status-dot" /> NATIVE VIEWPORT RESERVED</span><span><Layers3 size={11} /> D3D11 / HWND</span></div></div>
    <div className="share-controls"><div className="share-selects"><StageSelect label="分辨率" value={preferences.resolution} onChange={(value) => setPreferences({ resolution: value as Preferences["resolution"] })}><option>1080p</option><option>1440p</option></StageSelect><StageSelect label="帧率" value={preferences.fps} onChange={(value) => setPreferences({ fps: value as Preferences["fps"] })}><option value="60">60 FPS</option><option value="120">120 FPS</option></StageSelect><StageSelect label="编码器" value={preferences.codec} onChange={(value) => setPreferences({ codec: value as Preferences["codec"] })}><option>AV1</option><option>HEVC</option><option>H.264</option></StageSelect></div><div className="loopback-control"><span><Volume2 size={12} /> 游戏音频内录</span><select aria-label="游戏音频内录模式" value={preferences.loopback} onChange={(event) => setPreferences({ loopback: event.target.value as Preferences["loopback"] })}><option value="process">仅目标游戏进程</option><option value="exclude">排除 LanVox 防回声</option></select></div></div>
    <div className="pipeline-status"><span><Cpu size={12} /> 原生硬件管线</span><div><span>WGC</span><ChevronRight size={10} /><span>NVENC / AMF / QSV</span><ChevronRight size={10} /><span>HDR → SDR</span><ChevronRight size={10} /><span>Zero-Copy HWND</span></div><Badge>待接入</Badge></div>
    {netGraphOpen && <NetGraph />}
  </section>;
}

function VoiceParticipants() {
  const { snapshot, displayName, pttEnabled, pttPressed, pressPtt, setSettingsOpen } = useLanVoxStore();
  const participants = [{ id: snapshot.local_peer_id ?? "self", name: displayName, self: true }, ...snapshot.peers.map((peer) => ({ id: peer.peer_id, name: peerName(peer.peer_id), self: false }))];
  return <section className="voice-participants"><div className="voice-participants-heading"><h3><Headphones size={15} /> 小队语音 <span>{participants.length} 人在线</span></h3><button type="button" className="text-button" onClick={() => setSettingsOpen(true)}>音频设置 <ArrowUpRight size={12} /></button></div><div className="voice-tile-list">{participants.map((participant, index) => <div className={`voice-tile ${participant.self ? "voice-tile-self" : ""}`} key={participant.id}><span className={`avatar avatar-${participant.self ? "self" : (index - 1) % 3}`}>{participant.name.slice(0, 2).toUpperCase()}</span><strong>{participant.name}{participant.self && <small>你</small>}</strong>{participant.self ? (snapshot.muted ? <MicOff size={13} className="muted" /> : <Mic size={13} className="text-success" />) : <AudioLines size={14} className="muted" />}</div>)}</div>{pttEnabled && <button type="button" className={`ptt-hold ${pttPressed ? "active" : ""}`} onPointerDown={(event) => { event.currentTarget.setPointerCapture(event.pointerId); pressPtt(true); }} onPointerUp={() => pressPtt(false)} onPointerCancel={() => pressPtt(false)} onLostPointerCapture={() => pressPtt(false)} onKeyDown={(event) => { if (event.key === "Enter") pressPtt(true); }} onKeyUp={(event) => { if (event.key === "Enter") pressPtt(false); }} onBlur={() => pressPtt(false)}><Radio size={14} />{pttPressed ? "正在讲话，松开结束" : "按住此处或空格说话"}<kbd>SPACE</kbd></button>}</section>;
}

function SessionFooter() {
  const connected = useLanVoxStore((state) => state.snapshot.connected);
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    setSeconds(0);
    if (!connected) return;
    const start = Date.now();
    const timer = setInterval(() => setSeconds(Math.floor((Date.now() - start) / 1000)), 1000);
    return () => clearInterval(timer);
  }, [connected]);
  return <div className="session-footer"><span><ShieldCheck size={12} /> 用户态连接 <i /> <Check size={11} /> 不接管系统路由</span><span><Clock3 size={12} /> 本次界面会话 {Math.floor(seconds / 60).toString().padStart(2, "0")}:{(seconds % 60).toString().padStart(2, "0")}</span></div>;
}

export function RoomStage() {
  const { snapshot, netGraphOpen, setNetGraphOpen } = useLanVoxStore();
  return <div className={`room-layout ${netGraphOpen ? "with-inspector" : ""}`}><main className="room-main"><div className="room-welcome"><div><span className="eyebrow"><span className="status-dot live" /> SQUAD ONLINE</span><h1>已就位，随时开黑<span>。</span></h1><p title={snapshot.topology_reason}><Network size={12} /> {topologyLabel(snapshot.topology_mode)}<i />{snapshot.peers.length + 1} 名成员{isBrowserDemo && <span className="demo-inline">模拟房间</span>}</p></div><button type="button" className="room-network-summary" onClick={() => setNetGraphOpen(!netGraphOpen)} aria-pressed={netGraphOpen}><Activity size={16} /><span>网络观察站<small>{snapshot.peers.length ? `${Math.round(snapshot.peers.reduce((sum, peer) => sum + peer.rtt_ms, 0) / snapshot.peers.length)} ms 平均延迟` : "正在发现节点"}</small></span><ChevronRight size={14} /></button></div>{isBrowserDemo && <div className="room-demo-note"><Sparkles size={12} /> 当前节点、延迟和发言指示均为交互演示，不代表真实网络或语音状态。</div>}<ScreenStage /><VoiceParticipants /><div className="topology-reason"><Zap size={13} /><span>{snapshot.topology_reason}</span></div><SessionFooter /></main>{netGraphOpen && <NetworkPanel />}</div>;
}
