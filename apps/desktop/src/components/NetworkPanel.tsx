import { useEffect, useRef, useState } from "react";
import { Activity, ArrowDownToLine, Check, ChevronRight, CircleDot, Code2, Copy, Globe2, Network, Pause, Play, Radio, RefreshCw, Search, Server, Terminal, Trash2 } from "lucide-react";
import { isBrowserDemo, type EngineLogEntry } from "../lib/lanvoxApi";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { Badge, IconButton, modeLabels, peerName, topologyLabel, virtualIp } from "./ui";

function toLoopbackListenUrl(url: string): string {
  return url
    .replace("://0.0.0.0:", "://127.0.0.1:")
    .replace("://[::]:", "://127.0.0.1:");
}

export function NetGraph() {
  const { snapshot } = useLanVoxStore();
  const peers = snapshot.peers.slice(0, 6);
  const positions = peers.map((_, index) => ({ x: 42 + index * (216 / Math.max(1, peers.length - 1)), y: 128 + (index % 2) * 16 }));
  return <section className="netgraph" aria-label="实时节点连接拓扑">
    <div className="netgraph-heading"><span><Network size={13} /> NETGRAPH <Badge tone="green">LIVE</Badge></span><small>{topologyLabel(snapshot.topology_mode)}</small></div>
    <svg viewBox="0 0 300 185" role="img" aria-label={`本机连接 ${snapshot.peers.length} 个节点，${snapshot.peers.filter((peer) => peer.is_direct_p2p).length} 个为 P2P 直连`}>
      <defs><radialGradient id="node-glow"><stop offset="0" stopColor="#9b87f5" stopOpacity="0.22" /><stop offset="1" stopColor="#9b87f5" stopOpacity="0" /></radialGradient></defs>
      <circle cx="150" cy="52" r="45" fill="url(#node-glow)" />
      {peers.map((peer, index) => <g key={peer.peer_id}><path d={`M150 60 Q150 99 ${positions[index].x} ${positions[index].y - 10}`} fill="none" stroke={peer.is_direct_p2p ? "#4fd1a0" : "#d3a867"} strokeOpacity="0.5" strokeWidth="1.3" strokeDasharray={peer.is_direct_p2p ? undefined : "4 4"} /><text x={(150 + positions[index].x) / 2} y="98" fill="#a9acb9" textAnchor="middle" fontSize="9" fontFamily="monospace">{Math.round(peer.rtt_ms)}ms</text><circle cx={positions[index].x} cy={positions[index].y} r="10" fill="#242833" stroke={peer.is_direct_p2p ? "#4fd1a0" : "#d3a867"} strokeWidth="1.5" /><circle cx={positions[index].x} cy={positions[index].y} r="3" fill={peer.is_direct_p2p ? "#4fd1a0" : "#d3a867"} /><text x={positions[index].x} y={positions[index].y + 25} fill="#bbc0cd" textAnchor="middle" fontSize="9">{peerName(peer.peer_id).slice(0, 9)}</text></g>)}
      <rect x="134" y="35" width="32" height="32" rx="10" fill="#2d2545" stroke="#a28af5" /><path d="M143 49v5m5-10v15m5-12v9m5-6v3" stroke="#b9a6ff" strokeWidth="2" strokeLinecap="round" /><text x="150" y="26" fill="#cac2e6" textAnchor="middle" fontSize="9">YOU · {virtualIp(snapshot.local_virtual_addr)}</text>
      {peers.length === 0 && <text x="150" y="131" fill="#747987" textAnchor="middle" fontSize="11">等待发现其他节点…</text>}
    </svg>
    <div className="graph-legend"><span><i className="legend-line direct" /> P2P 直连</span><span><i className="legend-line relay" /> Relay 中继</span>{snapshot.peers.length > 6 && <span>+{snapshot.peers.length - 6} 节点</span>}</div>
  </section>;
}

function EngineConsole() {
  const logs = useLanVoxStore((state) => state.snapshot.logs);
  const [paused, setPaused] = useState(false);
  const [frozen, setFrozen] = useState<EngineLogEntry[]>([]);
  const [clearedAt, setClearedAt] = useState(0);
  const [filter, setFilter] = useState("");
  const [follow, setFollow] = useState(true);
  const scrollRef = useRef<HTMLDivElement>(null);
  const visibleLogs = (paused ? frozen : logs).filter((log) => log.timestamp_ms > clearedAt && `${log.level} ${log.message}`.toLowerCase().includes(filter.toLowerCase()));
  useEffect(() => {
    if (follow && scrollRef.current) scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
  }, [visibleLogs, follow]);
  function togglePause() { if (!paused) setFrozen(logs); setPaused(!paused); }
  return <section className="engine-console" aria-label="实时引擎日志">
    <div className="inspector-section-heading"><h3><Terminal size={13} /> 引擎控制台</h3><span className="console-actions"><IconButton label={paused ? "继续日志显示" : "暂停日志显示"} onClick={togglePause}>{paused ? <Play size={12} /> : <Pause size={12} />}</IconButton><IconButton label="清空当前日志视图" onClick={() => { setClearedAt(logs.at(-1)?.timestamp_ms ?? 0); setFrozen([]); }}><Trash2 size={12} /></IconButton></span></div>
    <label className="console-search"><Search size={12} /><input aria-label="筛选引擎日志" placeholder="筛选日志…" value={filter} onChange={(event) => setFilter(event.target.value)} /><kbd>/</kbd></label>
    <div className="console-log-list" ref={scrollRef} onScroll={() => { const element = scrollRef.current; if (element) setFollow(element.scrollHeight - element.scrollTop - element.clientHeight < 36); }} tabIndex={0} aria-label="日志内容，可滚动">
      {visibleLogs.length === 0 ? <div className="console-empty"><Code2 size={22} /><span>{filter ? "没有匹配的日志" : "等待引擎日志…"}</span></div> : visibleLogs.map((log, index) => <div className={`log-entry log-${log.level.toLowerCase()}`} key={`${log.timestamp_ms}-${index}`}><span className="log-meta"><time>{new Date(log.timestamp_ms).toLocaleTimeString("zh-CN", { hour12: false })}</time><strong>{log.level.toUpperCase()}</strong></span><p>{log.message}</p></div>)}
    </div>
    <div className="console-footer"><span><span className={`status-dot ${paused ? "" : "live"}`} />{paused ? "显示已暂停 · 引擎仍在运行" : `${visibleLogs.length} 条日志 · 实时订阅`}</span><button type="button" title="跟随最新日志" className={follow ? "active" : ""} onClick={() => setFollow(true)}><ArrowDownToLine size={11} /> 跟随</button></div>
  </section>;
}

export function NetworkPanel() {
  const { snapshot, dockerServer, refresh, notify } = useLanVoxStore();
  const [copiedUrl, setCopiedUrl] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const direct = snapshot.peers.filter((peer) => peer.is_direct_p2p).length;
  const loopbackUrl = snapshot.listen_urls.length ? toLoopbackListenUrl(snapshot.listen_urls[0]) : null;

  async function copyListenUrl(value: string, label: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedUrl(value);
      notify(`已复制${label}：${value}`);
      setTimeout(() => setCopiedUrl((current) => (current === value ? null : current)), 1800);
    } catch {
      notify(`复制失败，请手动复制：${value}`);
    }
  }

  async function handleRefresh() {
    setRefreshing(true);
    try {
      await refresh();
    } finally {
      setRefreshing(false);
    }
  }

  return <aside className="network-panel" aria-label="网络诊断与引擎日志">
    <header className="inspector-title"><span><Activity size={15} /> 网络观察站</span><div className="inspector-title-actions"><IconButton label="刷新网络快照" disabled={refreshing} onClick={() => void handleRefresh()}><RefreshCw size={13} className={refreshing ? "spin-icon" : ""} /></IconButton><Badge tone={isBrowserDemo ? "amber" : "green"}>{isBrowserDemo ? "模拟数据" : "实时引擎"}</Badge></div></header>
    <div className="network-overview"><div className="network-overview-title"><span className="status-dot live" />{modeLabels[snapshot.mode]}<span className="mono">CONNECTED</span></div><div className="network-metrics"><div><strong>{snapshot.peers.length}<span>nodes</span></strong><small>已发现节点</small></div><div><strong>{direct}<span>/{snapshot.peers.length}</span></strong><small>P2P 直连</small></div><div><strong>{snapshot.peers.length ? Math.round(snapshot.peers.reduce((total, peer) => total + peer.rtt_ms, 0) / snapshot.peers.length) : "—"}<span>ms</span></strong><small>平均 RTT</small></div></div></div>
    <div className="inspector-details"><div className="inspector-section-heading"><h3><Globe2 size={13} /> 本地端点</h3><Badge tone="green"><Check size={9} /> ONLINE</Badge></div><div className="endpoint-row"><span>虚拟地址</span><strong className="mono">{virtualIp(snapshot.local_virtual_addr)}</strong></div><div className="endpoint-row"><span>权限模式</span><strong>{snapshot.privilege_mode.toLowerCase().includes("notun") || snapshot.privilege_mode.toLowerCase().includes("no_tun") ? "Userspace · No-TUN" : snapshot.privilege_mode}</strong></div><div className="endpoint-row"><span>Docker 协同</span><strong>{dockerServer.connected && dockerServer.account ? `@${dockerServer.account.username} · 共存已挂载` : "未挂载（零服务器）"}</strong></div><div className="listen-label-row"><div className="listen-label"><Radio size={11} /> LISTEN URLS</div>{loopbackUrl && <button type="button" className="text-button listen-loopback-btn" onClick={() => void copyListenUrl(loopbackUrl, "本机双开地址")}>复制本机联调地址</button>}</div>{snapshot.listen_urls.length ? snapshot.listen_urls.map((url) => <button type="button" className="listen-url listen-url-copy" key={url} onClick={() => void copyListenUrl(url, "监听地址")} title="点击复制监听地址"><span className="status-dot live" /><code>{url}</code><span className="listen-copy-icon">{copiedUrl === url ? <Check size={11} className="text-success" /> : <Copy size={11} />}</span></button>) : <p className="listen-empty">此内核未提供本地监听地址</p>}<details className="ticket-details"><summary><ChevronRight size={12} /> 邀请码原文 <span>私密</span></summary><textarea readOnly value={snapshot.ticket_uri ?? ""} aria-label="完整房间邀请码" onFocus={(event) => event.target.select()} rows={3} /></details></div>
    <div className="peer-diagnostics"><div className="inspector-section-heading"><h3><Server size={13} /> 连接路径</h3><span className="muted">RTT</span></div>{snapshot.peers.length ? snapshot.peers.map((peer) => <div className="diagnostic-peer" key={peer.peer_id}><CircleDot size={11} className={peer.is_direct_p2p ? "text-success" : "text-warning"} /><span title={peer.peer_id}>{peerName(peer.peer_id)}</span><small className={peer.is_direct_p2p ? "text-success" : "text-warning"}>{peer.is_direct_p2p ? "P2P" : "RELAY"}</small><code>{Math.round(peer.rtt_ms)}<span> ms</span></code></div>) : <p className="listen-empty">分享邀请码，等待其他节点加入。</p>}</div>
    <EngineConsole />
  </aside>;
}
