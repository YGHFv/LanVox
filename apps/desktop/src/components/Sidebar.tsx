import { useEffect, useState } from "react";
import { AudioLines, ChevronDown, Headphones, LogOut, Mic, MicOff, Radio, Server, Settings2, ShieldCheck, Signal, SlidersHorizontal, UserCheck, Users, Volume2, VolumeX, Wifi } from "lucide-react";
import { isBrowserDemo, type PeerNodeInfo } from "../lib/lanvoxApi";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { Badge, CopyInvite, IconButton, Logo, modeLabels, NoTunBadge, peerName, Spinner, virtualIp } from "./ui";

function Member({ peer, index, speaking }: { peer: PeerNodeInfo; index: number; speaking: boolean }) {
  const [expanded, setExpanded] = useState(false);
  const volume = useLanVoxStore((state) => state.volumes[peer.peer_id] ?? 100);
  const setVolume = useLanVoxStore((state) => state.setVolume);
  const name = peerName(peer.peer_id);
  return <div className={`member ${expanded ? "member-expanded" : ""}`}>
    <button type="button" className="member-main" onClick={() => setExpanded(!expanded)} aria-expanded={expanded} aria-label={`${name}，${peer.is_direct_p2p ? "P2P 直连" : "中继"}，${Math.round(peer.rtt_ms)} 毫秒，调整音量`}>
      <span className={`avatar avatar-${index % 3} ${speaking ? "is-speaking" : ""}`}><span>{name.slice(0, 2).toUpperCase()}</span>{speaking && <i className="speaking-dot" />}</span>
      <span className="member-info"><strong>{name}</strong><span className="mono">{virtualIp(peer.virtual_addr)}</span></span>
      <span className="member-meta"><span className={peer.is_direct_p2p ? "text-success" : "text-warning"}>{peer.is_direct_p2p ? "P2P 直连" : "中继 Relay"}</span><span className="mono">{Math.round(peer.rtt_ms)} ms</span></span>
    </button>
    {expanded && <div className="member-volume"><label htmlFor={`volume-${peer.peer_id}`}><Volume2 size={13} /> 本地音量 <span>{volume}%</span></label><input id={`volume-${peer.peer_id}`} type="range" min="0" max="200" step="5" value={volume} onChange={(event) => setVolume(peer.peer_id, Number(event.target.value))} /><small>媒体管线接入后生效 · 本地偏好</small></div>}
  </div>;
}

function VoiceDock() {
  const { snapshot, displayName, setAudio, audioPending, pttEnabled, pttPressed, setPtt, setSettingsOpen, busy } = useLanVoxStore();
  return <footer className="voice-dock">
    <div className="dock-profile"><span className={`avatar avatar-self ${pttPressed && !snapshot.muted ? "is-speaking" : ""}`}>{displayName.slice(0, 2).toUpperCase()}<i className={`presence-dot ${snapshot.connected ? "online" : ""}`} /></span><span className="min-w-0"><strong className="truncate block">{displayName || "Player One"}</strong><small>{snapshot.deafened ? "已关闭声音" : snapshot.muted ? (pttEnabled ? "按住空格说话" : "麦克风已静音") : "语音活动模式"}</small></span><IconButton label="打开设置" onClick={() => setSettingsOpen(true)}><Settings2 size={17} /></IconButton></div>
    <div className="voice-actions">
      <IconButton label={snapshot.muted ? "取消麦克风静音" : "麦克风静音"} aria-pressed={snapshot.muted} className={snapshot.muted ? "control-danger" : ""} disabled={audioPending > 0 || pttEnabled || Boolean(busy) || snapshot.deafened} onClick={() => void setAudio({ muted: !snapshot.muted })}>{snapshot.muted ? <MicOff size={18} /> : <Mic size={18} />}</IconButton>
      <IconButton label={snapshot.deafened ? "恢复声音" : "关闭声音并静音"} aria-pressed={snapshot.deafened} className={snapshot.deafened ? "control-danger" : ""} disabled={audioPending > 0 || Boolean(busy)} onClick={() => void setAudio({ deafened: !snapshot.deafened })}>{snapshot.deafened ? <VolumeX size={18} /> : <Headphones size={18} />}</IconButton>
      <button type="button" className={`ptt-button ${pttEnabled ? "active" : ""} ${pttPressed ? "pressed" : ""}`} aria-pressed={pttEnabled} disabled={audioPending > 0 || Boolean(busy)} onClick={() => void setPtt(!pttEnabled)} title="PTT · 按住空格说话（窗口内有效）"><Radio size={14} /><span>PTT</span><kbd>SPACE</kbd></button>
    </div>
    <label className="denoise-control" htmlFor="quick-denoise"><span><AudioLines size={14} /> AI 降噪</span><span className="select-inline"><select id="quick-denoise" aria-label="AI 降噪" value={snapshot.noise_suppression} disabled={audioPending > 0 || Boolean(busy)} onChange={(event) => void setAudio({ noiseSuppression: event.target.value as typeof snapshot.noise_suppression })}><option value="Off">关闭</option><option value="RnNoise">RNNoise</option><option value="DeepFilterNet3">DeepFilterNet3</option></select><ChevronDown size={12} /></span></label>
  </footer>;
}

export function Sidebar() {
  const { snapshot, displayName, dockerServer, busy, leaveRoom, setSettingsOpen } = useLanVoxStore();
  const [demoSpeaker, setDemoSpeaker] = useState(0);
  useEffect(() => {
    if (!isBrowserDemo || !snapshot.connected) return;
    const timer = setInterval(() => setDemoSpeaker((value) => (value + 1) % 5), 1800);
    return () => clearInterval(timer);
  }, [snapshot.connected]);
  return <aside className="sidebar" aria-label="房间与语音控制">
    <div className="brand"><Logo /><span><strong>LanVox<span className="brand-period">.</span></strong><small>PLAY TOGETHER. STAY CLOSE.</small></span></div>
    <div className="sidebar-scroll">
      <button type="button" className={`docker-account-pill ${dockerServer.connected ? "is-online" : ""}`} onClick={() => setSettingsOpen(true, "server")}>
        {dockerServer.connected && dockerServer.account ? <><UserCheck size={13} /><span><strong>@{dockerServer.account.username}</strong><small>Docker 辅助组网已共存</small></span><Badge tone="green">SYNC</Badge></> : <><Server size={13} /><span><strong>零服务器直连模式</strong><small>可挂载自建 Docker 账户</small></span><Badge>可选</Badge></>}
      </button>
      <div className="workspace-label"><span>你的游戏空间</span><NoTunBadge /></div>
      <div className={`room-card ${snapshot.connected ? "connected" : ""}`}>
        <div className="room-card-heading"><span className={`status-dot ${snapshot.connected ? "live" : ""}`} /><span>{snapshot.connected ? "语音已连接" : "准备好，下一场"}</span>{snapshot.connected && <Signal size={14} className="text-success ml-auto" />}</div>
        <h2>{snapshot.connected ? snapshot.room_name : "还没有加入房间"}</h2>
        <div className="room-address"><span className="mono">{snapshot.connected ? virtualIp(snapshot.local_virtual_addr) : "创建或加入，立即集合"}</span>{snapshot.connected && <Badge tone="violet">{modeLabels[snapshot.mode]}</Badge>}</div>
        {snapshot.connected ? <><CopyInvite /><button type="button" className="leave-button" onClick={() => void leaveRoom()} disabled={Boolean(busy)}>{busy === "leave" ? <Spinner /> : <LogOut size={13} />}离开房间</button></> : <div className="room-empty-foot"><ShieldCheck size={13} /> 无需管理员 · 不改系统路由</div>}
      </div>
      <div className="section-label"><span><Users size={13} /> 在线成员与节点</span><span>{snapshot.connected ? snapshot.peers.length + 1 : 0}</span></div>
      {snapshot.connected ? <div className="members-list">
        <div className="member self-member"><div className="member-main"><span className={`avatar avatar-self ${!snapshot.muted && isBrowserDemo && demoSpeaker === 4 ? "is-speaking" : ""}`}>{displayName.slice(0, 2).toUpperCase()}</span><span className="member-info"><strong>{displayName} <span className="you-label">你</span></strong><span className="mono">{virtualIp(snapshot.local_virtual_addr)}</span></span><span className="member-meta"><span className="text-success">本机</span>{snapshot.muted ? <MicOff size={12} /> : <Mic size={12} />}</span></div></div>
        {snapshot.peers.map((peer, index) => <Member key={peer.peer_id} peer={peer} index={index} speaking={isBrowserDemo && !snapshot.deafened && demoSpeaker === index} />)}
        {snapshot.peers.length === 0 && <div className="peer-waiting"><span className="radar-dot" /><span>正在发现组网节点…<small>把邀请码发给你的队友</small></span></div>}
        <p className="members-hint"><SlidersHorizontal size={11} /> 点击成员可调整本地音量</p>
      </div> : <div className="empty-members"><div className="empty-members-icon"><Users size={22} /></div><p>队友还在路上</p><span>加入房间后，在线成员和<br />组网节点会显示在这里。</span></div>}
      <div className="sidebar-safety"><div><Wifi size={15} /><strong>连接自由，开黑无界</strong></div><p>用户态组网，不接管你的网络。<br />只连接队友，不打扰其他。</p><button type="button" onClick={() => setSettingsOpen(true)}>了解安全模式 <span>↗</span></button></div>
    </div>
    <VoiceDock />
  </aside>;
}
