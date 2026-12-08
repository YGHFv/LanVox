import { useEffect, useState } from "react";
import {
  Activity,
  AlertCircle,
  CheckCircle2,
  Hash,
  Headphones,
  LogOut,
  Menu,
  Mic,
  MicOff,
  Radio,
  RefreshCw,
  Settings,
  VolumeX,
  X,
} from "lucide-react";
import { isBrowserDemo } from "./lib/lanvoxApi";
import { useLanVoxStore } from "./store/useLanVoxStore";
import { Sidebar } from "./components/Sidebar";
import { Lobby } from "./components/Lobby";
import { RoomStage } from "./components/RoomStage";
import { SettingsModal } from "./components/SettingsModal";
import { CopyInvite, IconButton, Spinner, Tag, modeLabels } from "./components/ui";
import { selectedMediaLabel } from "./lib/mediaPath";
import { pttStatusLabel } from "./lib/ptt";

function usePushToTalk() {
  const settingsOpen = useLanVoxStore((state) => state.settingsOpen);
  useEffect(() => {
    if (settingsOpen) useLanVoxStore.getState().pressPtt(false);
  }, [settingsOpen]);

  useEffect(() => {
    const down = (event: KeyboardEvent) => {
      if (event.code !== "Space" || event.repeat) return;
      const state = useLanVoxStore.getState();
      const target = event.target as HTMLElement | null;
      if (
        !state.pttEnabled ||
        state.preferences.pttScope !== "local" ||
        state.settingsOpen ||
        target?.isContentEditable ||
        target?.closest("input, textarea, select, button, a, summary")
      ) {
        return;
      }
      event.preventDefault();
      state.pressPtt(true);
    };
    const release = () => useLanVoxStore.getState().pressPtt(false);
    const up = (event: KeyboardEvent) => {
      if (event.code === "Space") release();
    };
    const visibility = () => {
      if (document.hidden) release();
    };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", release);
    document.addEventListener("visibilitychange", visibility);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", release);
      document.removeEventListener("visibilitychange", visibility);
      release();
    };
  }, []);
}

function TopBar({ onOpenMobileNav }: { onOpenMobileNav: () => void }) {
  const { snapshot, initialized, netGraphOpen, setNetGraphOpen, setSettingsOpen } = useLanVoxStore();

  return (
    <header className="topbar">
      <div className="topbar-left">
        <IconButton label="打开导航栏" className="mobile-menu-btn" onClick={onOpenMobileNav}>
          <Menu size={17} />
        </IconButton>
        {snapshot.connected ? (
          <>
            <Hash size={15} className="muted-icon" />
            <strong className="topbar-title">{snapshot.room_name}</strong>
            <Tag tone="neutral" className="hide-xs">
              {modeLabels[snapshot.mode]}
            </Tag>
            <Tag tone="neutral" className="hide-sm">
              {selectedMediaLabel(snapshot)}
            </Tag>
          </>
        ) : (
          <strong className="topbar-title">连接房间</strong>
        )}
      </div>

      <div className="topbar-right">
        {snapshot.connected ? (
          <>
            <span className="hide-xs">
              <CopyInvite compact />
            </span>
            <button
              type="button"
              className={`btn btn-subtle btn-sm ${netGraphOpen ? "is-active" : ""}`}
              aria-pressed={netGraphOpen}
              onClick={() => setNetGraphOpen(!netGraphOpen)}
            >
              <Activity size={13} /> <span className="hide-xs">网络诊断</span>
            </button>
          </>
        ) : (
          <>
            <span className="topbar-env hide-xs">
              {!initialized ? <Spinner /> : <span className={`dot ${isBrowserDemo ? "amber" : "green"}`} />}
              {!initialized ? "同步中" : isBrowserDemo ? "浏览器演示" : "本地引擎"}
            </span>
            <button type="button" className="btn btn-subtle btn-sm" onClick={() => setSettingsOpen(true)}>
              <Settings size={13} /> <span className="hide-xs">设置</span>
            </button>
          </>
        )}
      </div>
    </header>
  );
}

function MobileVoiceBar() {
  const {
    snapshot,
    setAudio,
    audioPending,
    pttEnabled,
    pttPressed,
    preferences,
    pttStatus,
    pttPending,
    setPtt,
    pressPtt,
    leaveRoom,
    setSettingsOpen,
    busy,
  } = useLanVoxStore();

  if (!snapshot.connected) return null;
  const globalPtt = preferences.pttScope === "windows_global";
  const manualMuted = globalPtt ? pttStatus?.manual_muted ?? false : snapshot.muted;

  return (
    <div className="mobile-voice-bar" role="region" aria-label="快捷语音控制">
      <IconButton
        label={manualMuted ? "取消静音" : "静音"}
        aria-pressed={manualMuted}
        className={manualMuted ? "is-danger" : ""}
        disabled={audioPending > 0 || pttPending || (pttEnabled && !globalPtt) || Boolean(busy) || snapshot.deafened}
        onClick={() => void setAudio({ muted: !manualMuted })}
      >
        {snapshot.muted ? <MicOff size={16} /> : <Mic size={16} />}
      </IconButton>

      <IconButton
        label={snapshot.deafened ? "恢复声音" : "关闭声音"}
        aria-pressed={snapshot.deafened}
        className={snapshot.deafened ? "is-danger" : ""}
        disabled={audioPending > 0 || Boolean(busy)}
        onClick={() => void setAudio({ deafened: !snapshot.deafened })}
      >
        {snapshot.deafened ? <VolumeX size={16} /> : <Headphones size={16} />}
      </IconButton>

      {pttEnabled && globalPtt ? <span className="mobile-ptt-toggle" title={pttStatusLabel(pttStatus)}>{preferences.pttKey}</span> : pttEnabled ? (
        <button
          type="button"
          className={`mobile-ptt-hold ${pttPressed ? "is-pressed" : ""}`}
          onPointerDown={(event) => {
            event.currentTarget.setPointerCapture(event.pointerId);
            pressPtt(true);
          }}
          onPointerUp={() => pressPtt(false)}
          onPointerCancel={() => pressPtt(false)}
          onLostPointerCapture={() => pressPtt(false)}
        >
          <Radio size={14} /> {pttPressed ? "正在发言…" : "按住说话"}
        </button>
      ) : (
        <button
          type="button"
          className="mobile-ptt-toggle"
          disabled={audioPending > 0 || Boolean(busy)}
          onClick={() => void setPtt(true)}
        >
          <Radio size={14} /> 切换按键说话
        </button>
      )}

      <IconButton label="打开设置" onClick={() => setSettingsOpen(true)}>
        <Settings size={16} />
      </IconButton>

      <IconButton
        label="退出房间"
        className="is-danger"
        disabled={Boolean(busy)}
        onClick={() => void leaveRoom()}
      >
        <LogOut size={16} />
      </IconButton>
    </div>
  );
}

export function App() {
  const { connect, snapshot, settingsOpen, error, clearError, refresh, notice, notify } = useLanVoxStore();
  const [mobileNavOpen, setMobileNavOpen] = useState(false);

  useEffect(() => connect(), [connect]);
  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => notify(null), 5000);
    return () => clearTimeout(timer);
  }, [notice, notify]);
  useEffect(() => {
    if (!mobileNavOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMobileNavOpen(false);
    };
    const onResize = () => {
      if (window.innerWidth > 820) setMobileNavOpen(false);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onResize);
    };
  }, [mobileNavOpen]);
  usePushToTalk();

  return (
    <div className="app-shell">
      {mobileNavOpen && (
        <div
          className="sidebar-backdrop"
          aria-hidden="true"
          onClick={() => setMobileNavOpen(false)}
        />
      )}
      <Sidebar mobileOpen={mobileNavOpen} onCloseMobile={() => setMobileNavOpen(false)} />
      <div className="main-column">
        <TopBar onOpenMobileNav={() => setMobileNavOpen(true)} />
        {error && (
          <div className="alert-bar" role="alert">
            <AlertCircle size={15} />
            <span className="alert-text">{error}</span>
            <button type="button" className="link-btn" onClick={() => void refresh()}>
              <RefreshCw size={12} /> 重试
            </button>
            <IconButton label="关闭错误" onClick={clearError}>
              <X size={14} />
            </IconButton>
          </div>
        )}
        {snapshot.connected ? <RoomStage /> : <Lobby />}
        <MobileVoiceBar />
      </div>
      {settingsOpen && <SettingsModal />}
      {notice && (
        <div className="toast" role="status">
          <CheckCircle2 size={15} />
          <span>{notice}</span>
          <IconButton label="关闭通知" onClick={() => notify(null)}>
            <X size={13} />
          </IconButton>
        </div>
      )}
    </div>
  );
}
