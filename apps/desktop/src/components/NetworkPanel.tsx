import { useEffect, useRef, useState } from "react";
import { Activity, AlertTriangle, ArrowDownToLine, Check, Copy, Pause, Play, RefreshCw, Search, Trash2 } from "lucide-react";
import { type EngineLogEntry } from "../lib/lanvoxApi";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { IconButton, Tag, modeLabels, peerName, virtualIp } from "./ui";

function toLoopbackListenUrl(url: string): string {
  return url.replace("://0.0.0.0:", "://127.0.0.1:").replace("://[::]:", "://127.0.0.1:");
}

function LogConsole() {
  const logs = useLanVoxStore((state) => state.snapshot.logs);
  const [paused, setPaused] = useState(false);
  const [frozen, setFrozen] = useState<EngineLogEntry[]>([]);
  const [clearedAt, setClearedAt] = useState(0);
  const [filter, setFilter] = useState("");
  const [follow, setFollow] = useState(true);
  const listRef = useRef<HTMLDivElement>(null);

  const visible = (paused ? frozen : logs).filter(
    (log) => log.timestamp_ms > clearedAt && `${log.level} ${log.message}`.toLowerCase().includes(filter.toLowerCase()),
  );

  useEffect(() => {
    if (follow && listRef.current) listRef.current.scrollTop = listRef.current.scrollHeight;
  }, [visible, follow]);

  return (
    <section className="inspector-console" aria-label="引擎日志">
      <div className="inspector-subhead">
        <span>引擎日志</span>
        <div className="console-btns">
          <IconButton
            label={paused ? "恢复日志" : "暂停日志"}
            onClick={() => {
              if (!paused) setFrozen(logs);
              setPaused(!paused);
            }}
          >
            {paused ? <Play size={12} /> : <Pause size={12} />}
          </IconButton>
          <IconButton
            label="清空视图"
            onClick={() => {
              setClearedAt(logs.at(-1)?.timestamp_ms ?? 0);
              setFrozen([]);
            }}
          >
            <Trash2 size={12} />
          </IconButton>
        </div>
      </div>

      <label className="console-filter">
        <Search size={12} />
        <input placeholder="过滤日志…" value={filter} onChange={(event) => setFilter(event.target.value)} />
      </label>

      <div
        className="console-list mono"
        ref={listRef}
        onScroll={() => {
          const el = listRef.current;
          if (el) setFollow(el.scrollHeight - el.scrollTop - el.clientHeight < 30);
        }}
      >
        {visible.length === 0 ? (
          <div className="console-empty">暂无日志</div>
        ) : (
          visible.map((log, i) => (
            <div className={`log-line log-${log.level.toLowerCase()}`} key={`${log.timestamp_ms}-${i}`}>
              <time>{new Date(log.timestamp_ms).toLocaleTimeString("zh-CN", { hour12: false })}</time>
              <span className="log-lvl">{log.level}</span>
              <span>{log.message}</span>
            </div>
          ))
        )}
      </div>

      <div className="console-foot">
        <span>{paused ? "已暂停" : `${visible.length} 条`}</span>
        <button type="button" className={`link-btn ${follow ? "is-active" : ""}`} onClick={() => setFollow(true)}>
          <ArrowDownToLine size={11} /> 跟随底部
        </button>
      </div>
    </section>
  );
}

function AudioTelemetryCard() {
  const telemetry = useLanVoxStore((state) => state.audioTelemetry);
  const micDb = Math.max(-60, Math.min(0, Math.round(telemetry.microphone.dbfs)));
  const meterPct = telemetry.running ? Math.max(0, Math.min(100, ((micDb + 60) / 60) * 100)) : 0;
  const peerEntries = Object.entries(telemetry.peers);

  return (
    <div className="inspector-block audio-telemetry">
      <div className="inspector-subhead">
        <span className="telemetry-title">
          <Activity size={12} /> 音频引擎遥测
        </span>
        <Tag tone={telemetry.running ? "green" : "neutral"}>{telemetry.running ? "运行中" : "待机"}</Tag>
      </div>

      <div className="telemetry-mic-row">
        <span className={`dot ${telemetry.microphone.speaking ? "green" : ""}`} />
        <div className="telemetry-meter" aria-label="麦克风输入电平">
          <div
            className={`telemetry-meter-fill ${telemetry.microphone.speaking ? "is-speaking" : ""}`}
            style={{ width: `${meterPct}%` }}
          />
        </div>
        <span className="mono muted">{telemetry.running ? `${micDb} dB` : "—"}</span>
      </div>

      <div className="kv-row">
        <span>已编码 / DTX 抑制 / 丢弃</span>
        <strong className="mono">
          {telemetry.encoded_frames} / {telemetry.dtx_suppressed_frames ?? 0} / {telemetry.dropped_outgoing}
        </strong>
      </div>
      <div className="kv-row">
        <span>AGC 自动增益</span>
        <strong className="mono">
          {telemetry.running ? `${(telemetry.agc_gain_db ?? 0) >= 0 ? "+" : ""}${(telemetry.agc_gain_db ?? 0).toFixed(1)} dB` : "—"}
        </strong>
      </div>

      {telemetry.last_device_error && (
        <div className="telemetry-warn">
          <AlertTriangle size={12} />
          <span>{telemetry.last_device_error}</span>
        </div>
      )}

      {peerEntries.length > 0 && (
        <div className="telemetry-peers">
          {peerEntries.map(([peerId, stats]) => (
            <div className="telemetry-peer-row mono" key={peerId}>
              <span className="path-name">{peerName(peerId)}</span>
              <span>JB {stats.jitter.current_depth_ms}ms</span>
              <span>丢包 {(stats.loss_ratio * 100).toFixed(1)}%</span>
              {stats.jitter.concealed > 0 && <span className="text-amber">PLC {stats.jitter.concealed}</span>}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export function NetworkPanel() {
  const { snapshot, dockerServer, refresh, notify } = useLanVoxStore();
  const [copiedUrl, setCopiedUrl] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const direct = snapshot.peers.filter((peer) => peer.is_direct_p2p).length;
  const avgRtt = snapshot.peers.length
    ? Math.round(snapshot.peers.reduce((sum, p) => sum + p.rtt_ms, 0) / snapshot.peers.length)
    : null;
  const loopbackUrl = snapshot.listen_urls.length ? toLoopbackListenUrl(snapshot.listen_urls[0]) : null;

  async function copyText(value: string, label: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedUrl(value);
      notify(`已复制${label}：${value}`);
      setTimeout(() => setCopiedUrl((cur) => (cur === value ? null : cur)), 1600);
    } catch {
      notify(`复制失败：${value}`);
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

  return (
    <aside className="inspector" aria-label="网络诊断">
      <div className="inspector-head">
        <strong>网络诊断</strong>
        <IconButton label="刷新状态" disabled={refreshing} onClick={() => void handleRefresh()}>
          <RefreshCw size={13} className={refreshing ? "spin-icon" : ""} />
        </IconButton>
      </div>

      <div className="stat-strip">
        <div>
          <strong className="mono">{snapshot.peers.length}</strong>
          <small>节点</small>
        </div>
        <div>
          <strong className="mono">
            {direct}/{snapshot.peers.length}
          </strong>
          <small>P2P 直连</small>
        </div>
        <div>
          <strong className="mono">{avgRtt !== null ? `${avgRtt}ms` : "—"}</strong>
          <small>平均延迟</small>
        </div>
      </div>

      <div className="inspector-block">
        <div className="kv-row">
          <span>组网内核</span>
          <strong>{modeLabels[snapshot.mode]}</strong>
        </div>
        <div className="kv-row">
          <span>虚拟 IP</span>
          <strong className="mono">{virtualIp(snapshot.local_virtual_addr)}</strong>
        </div>
        <div className="kv-row">
          <span>权限模式</span>
          <strong>
            {snapshot.privilege_mode.toLowerCase().includes("notun") ||
            snapshot.privilege_mode.toLowerCase().includes("no_tun")
              ? "Userspace No-TUN"
              : snapshot.privilege_mode}
          </strong>
        </div>
        <div className="kv-row">
          <span>Docker 协同</span>
          <strong>
            {dockerServer.connected && dockerServer.account ? `@${dockerServer.account.username} · 共存` : "未挂载"}
          </strong>
        </div>
      </div>

      <div className="inspector-block">
        <div className="inspector-subhead">
          <span>监听地址</span>
          {loopbackUrl && (
            <button type="button" className="link-btn" onClick={() => void copyText(loopbackUrl, "本机联调地址")}>
              复制 127.0.0.1
            </button>
          )}
        </div>
        {snapshot.listen_urls.length ? (
          <div className="url-list">
            {snapshot.listen_urls.map((url) => (
              <button
                type="button"
                className="url-item mono"
                key={url}
                onClick={() => void copyText(url, "监听地址")}
                title="点击复制"
              >
                <span>{url}</span>
                {copiedUrl === url ? <Check size={11} className="text-green" /> : <Copy size={11} />}
              </button>
            ))}
          </div>
        ) : (
          <div className="muted-sm">无本地监听端口</div>
        )}

        <details className="ticket-fold">
          <summary>查看邀请码</summary>
          <textarea
            readOnly
            rows={3}
            className="mono"
            value={snapshot.ticket_uri ?? ""}
            onFocus={(event) => event.target.select()}
          />
        </details>
      </div>

      {snapshot.peers.length > 0 && (
        <div className="inspector-block">
          <div className="inspector-subhead">
            <span>路径</span>
            <span>RTT</span>
          </div>
          <div className="path-list">
            {snapshot.peers.map((peer) => (
              <div className="path-row" key={peer.peer_id}>
                <span className={`dot ${peer.is_direct_p2p ? "green" : "amber"}`} />
                <span className="path-name">{peerName(peer.peer_id)}</span>
                <span className={peer.is_direct_p2p ? "text-green" : "text-amber"}>
                  {peer.is_direct_p2p ? "P2P" : "中继"}
                </span>
                <span className="mono">{Math.round(peer.rtt_ms)}ms</span>
              </div>
            ))}
          </div>
        </div>
      )}

      <AudioTelemetryCard />
      <LogConsole />
    </aside>
  );
}
