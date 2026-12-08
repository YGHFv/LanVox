import { useEffect, useRef, useState } from "react";
import { Activity, AlertTriangle, ArrowDownToLine, Check, Copy, Globe, Pause, Play, RefreshCw, Search, Trash2 } from "lucide-react";
import { type EngineLogEntry } from "../lib/lanvoxApi";
import { loopbackListenUrl, networkDiagnostics } from "../lib/networkDiagnostics";
import { endpointRole, measuredRttLabel, recommendationLabel, recommendationReason, selectedMediaLabel } from "../lib/mediaPath";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { IconButton, Tag, modeLabels, peerName, virtualIp } from "./ui";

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

function Ipv6AssistCard({
  copiedUrl,
  onCopy,
}: {
  copiedUrl: string | null;
  onCopy: (value: string, label: string) => void;
}) {
  const { ipv6Capabilities, ipv6AssistStatus, roomIpv6Helpers, preferences, probeIpv6 } = useLanVoxStore();
  const [probing, setProbing] = useState(false);

  const hasPublicV6 = ipv6AssistStatus.local_has_public_ipv6 || ipv6Capabilities.has_public_ipv6;
  const assistingLocal = hasPublicV6 && preferences.ipv6AssistEnabled && ipv6AssistStatus.local_assist_urls.length > 0;
  const firstAddr = ipv6Capabilities.global_ipv6_addrs[0] ?? null;

  async function handleProbe() {
    setProbing(true);
    try {
      await probeIpv6();
    } finally {
      setProbing(false);
    }
  }

  return (
    <div className="inspector-block audio-telemetry">
      <div className="inspector-subhead">
        <span className="telemetry-title">
          <Globe size={12} /> IPv6 辅助组网
        </span>
        <div className="console-btns">
          <Tag tone={assistingLocal || roomIpv6Helpers.length > 0 ? "green" : hasPublicV6 ? "amber" : "neutral"}>
            {assistingLocal
              ? "IPv6 地址已通告"
              : roomIpv6Helpers.length > 0
                ? `${roomIpv6Helpers.length} 位队友辅助`
                : hasPublicV6
                  ? "检测到公网 IPv6"
                  : "仅 IPv4/内网"}
          </Tag>
          <IconButton label="重新探测公网 IPv6" disabled={probing} onClick={() => void handleProbe()}>
            <RefreshCw size={11} className={probing ? "spin-icon" : ""} />
          </IconButton>
        </div>
      </div>

      <div className="kv-row">
        <span>本机公网 IPv6</span>
        <strong className="mono" title={firstAddr ?? undefined}>
          {firstAddr
            ? `${firstAddr.length > 22 ? `${firstAddr.slice(0, 19)}…` : firstAddr}${
                ipv6Capabilities.global_ipv6_addrs.length > 1
                  ? ` (+${ipv6Capabilities.global_ipv6_addrs.length - 1})`
                  : ""
              }`
            : "未检测到"}
        </strong>
      </div>

      <div className="kv-row">
        <span>辅助策略</span>
        <strong>
          {!hasPublicV6
            ? "等待 IPv6 队友协助"
            : preferences.ipv6AssistEnabled
              ? "允许共享引导地址"
              : "已在设置中关闭"}
        </strong>
      </div>

      <p className="muted-sm">检测到公网地址不代表对端能入站连接。路由器、防火墙或运营商仍可能阻断；可尝试 TCP / UDP 引导节点或私有中继。</p>

      {ipv6AssistStatus.local_assist_urls.length > 0 && preferences.ipv6AssistEnabled && (
        <div className="url-list">
          {ipv6AssistStatus.local_assist_urls.slice(0, 2).map((url) => (
            <button
              type="button"
              className="url-item mono"
              key={url}
              onClick={() => onCopy(url, "IPv6 辅助引导地址")}
              title="复制本机 IPv6 辅助引导地址"
            >
              <span>{url}</span>
              {copiedUrl === url ? <Check size={11} className="text-green" /> : <Copy size={11} />}
            </button>
          ))}
        </div>
      )}

      {roomIpv6Helpers.length > 0 && (
        <div className="telemetry-peers">
          {roomIpv6Helpers.map((helper) => (
            <div className="ipv6-helper-row" key={helper.username}>
              <span className="dot green" />
              <span className="path-name">{helper.displayName}</span>
              <span className="mono muted">{helper.ipv6Urls.length} 入口</span>
              {helper.ipv6Urls[0] && (
                <button
                  type="button"
                  className="link-btn"
                  onClick={() => onCopy(helper.ipv6Urls[0], `${helper.displayName} 的 IPv6 引导地址`)}
                >
                  复制
                </button>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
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
              <span>FEC 恢复 {stats.fec_recovered ?? 0}</span>
              <span className={stats.jitter.concealed > 0 ? "text-amber" : ""}>PLC {stats.jitter.concealed}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export function NetworkPanel() {
  const { snapshot, dockerServer, ipv6Capabilities, ipv6AssistStatus, refresh, notify } = useLanVoxStore();
  const [copiedUrl, setCopiedUrl] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const direct = snapshot.peers.filter((peer) => peer.is_direct_p2p).length;
  const measuredPeers = snapshot.peers.filter((peer) => Number.isFinite(peer.rtt_ms) && peer.rtt_ms > 0);
  const avgRtt = measuredPeers.length
    ? Math.round(measuredPeers.reduce((sum, p) => sum + p.rtt_ms, 0) / measuredPeers.length)
    : null;
  const isRelayEndpoint = endpointRole(snapshot) === "relay";
  const addressLabel = isRelayEndpoint ? "中继端点" : "本机监听地址";
  const loopbackUrl = !isRelayEndpoint && snapshot.listen_urls.length ? loopbackListenUrl(snapshot.listen_urls[0]) : null;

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

  async function copyDiagnostics() {
    try {
      await navigator.clipboard.writeText(networkDiagnostics(snapshot, ipv6Capabilities, ipv6AssistStatus));
      notify("已复制网络诊断；含网络地址，请仅向可信人员分享。未包含房票、账号或原始日志。");
    } catch { notify("无法访问剪贴板，请检查系统权限后重试。"); }
  }

  return (
    <aside className="inspector" aria-label="网络诊断">
      <div className="inspector-head">
        <strong>网络诊断</strong>
        <IconButton label="刷新状态" disabled={refreshing} onClick={() => void handleRefresh()}>
          <RefreshCw size={13} className={refreshing ? "spin-icon" : ""} />
        </IconButton>
      </div>

      <div className="inspector-block">
        <button type="button" className="link-btn" onClick={() => void copyDiagnostics()}>复制脱敏网络诊断</button>
        <p className="muted-sm">节点统计表示组网发现状态，语音和画面还需完成认证与媒体连接。</p>
        {snapshot.connected && snapshot.peers.length === 0 && <p className="telemetry-warn">尚未发现队友。请重新复制最新邀请码；网络切换后旧地址可能失效。</p>}
      </div>

      <div className="stat-strip">
        <div>
          <strong className="mono">{snapshot.peers.length}</strong>
          <small>发现节点</small>
        </div>
        <div>
          <strong className="mono">
            {direct}/{snapshot.peers.length}
          </strong>
          <small>组网直连</small>
        </div>
        <div>
          <strong className="mono">{avgRtt !== null ? `${avgRtt}ms` : "—"}</strong>
          <small>已测 RTT 均值</small>
        </div>
      </div>

      <div className="inspector-block">
        <div className="kv-row">
          <span>已选媒体路径</span>
          <strong>{selectedMediaLabel(snapshot)}</strong>
        </div>
        <p className="muted-sm">此为房间发送策略，不表示已有认证媒体连接或正在传输。</p>
        <p className="muted-sm" aria-label="拓扑推荐">{recommendationLabel(snapshot)}</p>
        <details>
          <summary className="muted-sm">查看推荐估算依据</summary>
          <p className="muted-sm">{recommendationReason(snapshot)}</p>
        </details>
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
          <span>{addressLabel}</span>
          {loopbackUrl && (
            <button type="button" className="link-btn" onClick={() => void copyText(loopbackUrl, "本机联调地址")}>
              复制本机地址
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
                onClick={() => void copyText(url, addressLabel)}
                title="点击复制"
              >
                <span>{url}</span>
                {copiedUrl === url ? <Check size={11} className="text-green" /> : <Copy size={11} />}
              </button>
            ))}
          </div>
        ) : (
          <div className="muted-sm">{isRelayEndpoint ? "无中继端点" : "无本地监听端口"}</div>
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
            <span>组网发现路径</span>
            <span>RTT</span>
          </div>
          <div className="path-list">
            {snapshot.peers.map((peer) => (
              <div className="path-row" key={peer.peer_id}>
                <span className={`dot ${peer.is_direct_p2p ? "green" : "amber"}`} />
                <span className="path-name">{peerName(peer.peer_id)}</span>
                <span className={peer.is_direct_p2p ? "text-green" : "text-amber"}>
                  {peer.is_direct_p2p ? "组网直连" : "组网中继"}
                </span>
                <span className="mono">{measuredRttLabel(peer.rtt_ms)}</span>
              </div>
            ))}
          </div>
        </div>
      )}

      <Ipv6AssistCard copiedUrl={copiedUrl} onCopy={(value, label) => void copyText(value, label)} />
      <AudioTelemetryCard />
      <LogConsole />
    </aside>
  );
}
