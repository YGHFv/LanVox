import { useEffect, useState } from "react";
import {
  Hash,
  Headphones,
  LogOut,
  Mic,
  MicOff,
  Radio,
  Server,
  Settings,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { isBrowserDemo, type PeerNodeInfo } from "../lib/lanvoxApi";
import { measuredRttLabel } from "../lib/mediaPath";
import { pttStatusLabel } from "../lib/ptt";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { CopyInvite, IconButton, Logo, Select, Spinner, Tag, modeLabels, peerName, virtualIp } from "./ui";

function MemberRow({ peer, speaking }: { peer: PeerNodeInfo; speaking: boolean }) {
  const [expanded, setExpanded] = useState(false);
  const volume = useLanVoxStore((state) => state.volumes[peer.peer_id] ?? 100);
  const setVolume = useLanVoxStore((state) => state.setVolume);
  const name = peer.display_name || peerName(peer.peer_id);

  return (
    <div className="member-item">
      <button
        type="button"
        className="member-row"
        onClick={() => setExpanded((v) => !v)}
        aria-expanded={expanded}
      >
        <span className={`avatar ${speaking ? "is-speaking" : ""}`}>{name.slice(0, 2).toUpperCase()}</span>
        <span className="member-name">
          <strong>{name}</strong>
          <small className="mono">{virtualIp(peer.virtual_addr)}</small>
        </span>
        <span className="member-rtt">
          <span className={`dot ${peer.is_direct_p2p ? "green" : "amber"}`} title={peer.is_direct_p2p ? "组网直连" : "组网中继"} />
          <span className="mono">{measuredRttLabel(peer.rtt_ms)}</span>
        </span>
      </button>
      {expanded && (
        <div className="member-vol">
          <label htmlFor={`vol-${peer.peer_id}`}>
            <Volume2 size={12} /> 音量 <span className="mono">{volume}%</span>
          </label>
          <input
            id={`vol-${peer.peer_id}`}
            type="range"
            min="0"
            max="200"
            step="5"
            value={volume}
            onChange={(event) => setVolume(peer.peer_id, Number(event.target.value))}
          />
        </div>
      )}
    </div>
  );
}

function VoiceDock({ onOpenSettings }: { onOpenSettings?: () => void }) {
  const {
    snapshot,
    audioTelemetry,
    displayName,
    setAudio,
    audioPending,
    pttEnabled,
    pttPressed,
    preferences,
    pttStatus,
    pttPending,
    setPtt,
    setSettingsOpen,
    busy,
  } = useLanVoxStore();

  const globalPtt = preferences.pttScope === "windows_global";
  const manualMuted = globalPtt ? pttStatus?.manual_muted ?? false : snapshot.muted;
  const localSpeaking = !snapshot.muted && (audioTelemetry.running && (pttPressed || audioTelemetry.microphone.speaking));

  const statusText = snapshot.deafened
    ? "已闭麦闭音"
    : snapshot.muted
      ? pttEnabled
        ? globalPtt ? pttStatusLabel(pttStatus) : "按住 Space 说话"
        : "已静音"
      : localSpeaking
        ? "正在发言"
        : "语音活动";

  return (
    <footer className="voice-dock">
      <div className="dock-user">
        <span className={`avatar avatar-self ${localSpeaking ? "is-speaking" : ""}`}>
          {(displayName || "P1").slice(0, 2).toUpperCase()}
        </span>
        <div className="dock-user-meta">
          <strong>{displayName || "Player One"}</strong>
          <small>{statusText}</small>
        </div>
        <IconButton
          label="打开设置"
          onClick={() => {
            onOpenSettings?.();
            setSettingsOpen(true);
          }}
        >
          <Settings size={15} />
        </IconButton>
      </div>

      <div className="dock-controls">
        <IconButton
          label={manualMuted ? "取消静音" : "静音"}
          aria-pressed={manualMuted}
          className={manualMuted ? "is-danger" : ""}
          disabled={audioPending > 0 || pttPending || (pttEnabled && !globalPtt) || Boolean(busy) || snapshot.deafened}
          onClick={() => void setAudio({ muted: !manualMuted })}
        >
          {snapshot.muted ? <MicOff size={15} /> : <Mic size={15} />}
        </IconButton>
        <IconButton
          label={snapshot.deafened ? "恢复声音" : "关闭声音"}
          aria-pressed={snapshot.deafened}
          className={snapshot.deafened ? "is-danger" : ""}
          disabled={audioPending > 0 || Boolean(busy)}
          onClick={() => void setAudio({ deafened: !snapshot.deafened })}
        >
          {snapshot.deafened ? <VolumeX size={15} /> : <Headphones size={15} />}
        </IconButton>
        <button
          type="button"
          className={`ptt-btn ${pttEnabled ? "is-on" : ""} ${pttPressed ? "is-pressed" : ""}`}
          aria-label={`按键说话（${globalPtt ? preferences.pttKey : "Space"}）`}
          aria-pressed={pttEnabled}
          disabled={audioPending > 0 || pttPending || Boolean(busy)}
          onClick={() => void setPtt(!pttEnabled)}
          title={globalPtt ? `${preferences.pttKey} · ${pttStatusLabel(pttStatus)}` : "按键说话（Space）"}
        >
          <Radio size={13} />
          <span>PTT</span>
          <kbd>{globalPtt ? preferences.pttKey.replace("Ctrl+Shift+", "") : "Space"}</kbd>
        </button>
      </div>

      <div className="dock-denoise">
        <span>降噪</span>
        <Select
          id="quick-denoise"
          compact
          ariaLabel="降噪模式"
          value={snapshot.noise_suppression}
          disabled={audioPending > 0 || Boolean(busy)}
          options={[
            { value: "Off", label: "关闭" },
            { value: "RnNoise", label: "RNNoise" },
            { value: "DeepFilterNet3", label: "轻量扩展器" },
          ]}
          onChange={(noiseSuppression) =>
            void setAudio({ noiseSuppression: noiseSuppression as typeof snapshot.noise_suppression })
          }
        />
      </div>
    </footer>
  );
}

export function Sidebar({
  mobileOpen = false,
  onCloseMobile,
}: {
  mobileOpen?: boolean;
  onCloseMobile?: () => void;
}) {
  const {
    snapshot,
    audioTelemetry,
    displayName,
    dockerServer,
    dockerEventsState,
    busy,
    initialized,
    joinDockerRoom,
    leaveRoom,
    setSettingsOpen,
  } = useLanVoxStore();
  const [demoSpeaker, setDemoSpeaker] = useState(0);
  const eventsLabel = dockerEventsState === "open" ? "实时同步"
    : dockerEventsState === "polling" ? "定时刷新"
      : dockerEventsState === "connecting" ? "正在连接更新"
        : dockerEventsState === "retrying" ? "正在重连更新"
          : "实时更新不可用";

  useEffect(() => {
    if (!isBrowserDemo || !snapshot.connected) return;
    const timer = setInterval(() => setDemoSpeaker((v) => (v + 1) % 5), 1800);
    return () => clearInterval(timer);
  }, [snapshot.connected]);

  return (
    <aside className={`sidebar ${mobileOpen ? "is-mobile-open" : ""}`} aria-label="侧边栏">
      <div className="sidebar-brand">
        <Logo />
        <strong>LanVox</strong>
        <Tag tone="green" className="ml-auto">
          No-TUN
        </Tag>
        {onCloseMobile && (
          <IconButton label="关闭侧边栏" className="mobile-close-btn" onClick={onCloseMobile}>
            <X size={16} />
          </IconButton>
        )}
      </div>

      <div className="sidebar-body">
        <button
          type="button"
          className={`server-status-row ${dockerServer.connected ? "is-online" : ""}`}
          onClick={() => {
            onCloseMobile?.();
            setSettingsOpen(true, "server");
          }}
        >
          <Server size={14} />
          <span className="server-status-copy">
            <strong>
              {dockerServer.connected && dockerServer.account
                ? `@${dockerServer.account.username}`
                : "自建服务器 · 未挂载"}
            </strong>
            <small>
              {dockerServer.connected
                ? `${dockerServer.simulated ? "演示模式" : eventsLabel} · ${dockerServer.lobbyRooms.length} 个常驻房`
                : "零服务器模式 · 点击挂载"}
            </small>
          </span>
          <span className={`dot ${dockerServer.connected ? "green" : ""}`} />
        </button>

        {dockerServer.connected && dockerServer.lobbyRooms.length > 0 && (
          <div className="sidebar-section">
            <div className="sidebar-label">
              <span>常驻房间</span>
              <span className="mono">{dockerServer.lobbyRooms.length}</span>
            </div>
            <div className="saved-room-list">
              {dockerServer.lobbyRooms.map((room) => {
                const isActive = snapshot.connected && dockerServer.activeRoomId === room.roomId;
                const onlineCount = room.members.filter((m) => m.online).length;
                return (
                  <button
                    key={room.roomId}
                    type="button"
                    className={`saved-room-item ${isActive ? "is-active" : ""}`}
                    disabled={Boolean(busy) || !initialized}
                    onClick={() => {
                      onCloseMobile?.();
                      void joinDockerRoom(room.roomId);
                    }}
                    title={`${room.roomName}（${onlineCount} 在线 / ${room.members.length} 记忆成员）`}
                  >
                    <Hash size={13} className={isActive ? "text-green" : "muted-icon"} />
                    <span className="saved-room-name">{room.roomName}</span>
                    <span className="mono saved-room-count">
                      {onlineCount}/{room.members.length}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>
        )}

        <div className="sidebar-section">
          <div className="sidebar-label">当前房间</div>
          {snapshot.connected ? (
            <div className="room-summary">
              <div className="room-summary-head">
                <span className="dot green" />
                <strong>{snapshot.room_name}</strong>
                <Tag tone="neutral">{modeLabels[snapshot.mode]}</Tag>
              </div>
              <div className="room-summary-ip mono">{virtualIp(snapshot.local_virtual_addr)}</div>
              <div className="room-summary-actions">
                <CopyInvite />
                <button
                  type="button"
                  className="btn btn-danger-ghost btn-sm"
                  onClick={() => void leaveRoom()}
                  disabled={Boolean(busy)}
                >
                  {busy === "leave" ? <Spinner /> : <LogOut size={13} />} 退出
                </button>
              </div>
            </div>
          ) : (
            <div className="sidebar-empty">未加入房间</div>
          )}
        </div>

        <div className="sidebar-section sidebar-members">
          <div className="sidebar-label">
            <span>在线语音</span>
            <span className="mono">{snapshot.connected ? snapshot.peers.length + 1 : 0}</span>
          </div>
          {snapshot.connected ? (
            <div className="member-list">
              <div className="member-item">
                <div className="member-row is-static">
                  <span
                    className={`avatar avatar-self ${
                      !snapshot.muted &&
                      ((isBrowserDemo && demoSpeaker === 4) || (!isBrowserDemo && audioTelemetry.microphone.speaking))
                        ? "is-speaking"
                        : ""
                    }`}
                  >
                    {(displayName || "P1").slice(0, 2).toUpperCase()}
                  </span>
                  <span className="member-name">
                    <strong>
                      {displayName} <span className="self-tag">你</span>
                    </strong>
                    <small className="mono">{virtualIp(snapshot.local_virtual_addr)}</small>
                  </span>
                  <span className="member-rtt">
                    {snapshot.muted ? <MicOff size={12} className="text-danger" /> : <Mic size={12} className="text-green" />}
                  </span>
                </div>
              </div>
              {snapshot.peers.map((peer, index) => (
                <MemberRow
                  key={peer.peer_id}
                  peer={peer}
                  speaking={isBrowserDemo && !snapshot.deafened && demoSpeaker === index}
                />
              ))}
              {snapshot.peers.length === 0 && <div className="sidebar-empty">等待队友加入…</div>}
            </div>
          ) : (
            <div className="sidebar-empty">入房后显示节点与成员</div>
          )}
        </div>
      </div>

      <VoiceDock onOpenSettings={onCloseMobile} />
    </aside>
  );
}
