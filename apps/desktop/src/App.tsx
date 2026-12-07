import { useEffect } from "react";
import { Activity, AlertCircle, CheckCircle2, Hash, RefreshCw, Settings, X } from "lucide-react";
import { isBrowserDemo } from "./lib/lanvoxApi";
import { useLanVoxStore } from "./store/useLanVoxStore";
import { Sidebar } from "./components/Sidebar";
import { Lobby } from "./components/Lobby";
import { RoomStage } from "./components/RoomStage";
import { SettingsModal } from "./components/SettingsModal";
import { CopyInvite, IconButton, Spinner, Tag, modeLabels, topologyLabel } from "./components/ui";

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

function TopBar() {
  const { snapshot, initialized, netGraphOpen, setNetGraphOpen, setSettingsOpen } = useLanVoxStore();

  return (
    <header className="topbar">
      <div className="topbar-left">
        {snapshot.connected ? (
          <>
            <Hash size={15} className="muted-icon" />
            <strong className="topbar-title">{snapshot.room_name}</strong>
            <Tag tone="neutral">{modeLabels[snapshot.mode]}</Tag>
            <Tag tone="green">{topologyLabel(snapshot.topology_mode)}</Tag>
          </>
        ) : (
          <strong className="topbar-title">连接房间</strong>
        )}
      </div>

      <div className="topbar-right">
        {snapshot.connected ? (
          <>
            <CopyInvite compact />
            <button
              type="button"
              className={`btn btn-subtle btn-sm ${netGraphOpen ? "is-active" : ""}`}
              aria-pressed={netGraphOpen}
              onClick={() => setNetGraphOpen(!netGraphOpen)}
            >
              <Activity size={13} /> 网络诊断
            </button>
          </>
        ) : (
          <>
            <span className="topbar-env">
              {!initialized ? <Spinner /> : <span className={`dot ${isBrowserDemo ? "amber" : "green"}`} />}
              {!initialized ? "同步中" : isBrowserDemo ? "浏览器演示" : "本地引擎"}
            </span>
            <button type="button" className="btn btn-subtle btn-sm" onClick={() => setSettingsOpen(true)}>
              <Settings size={13} /> 设置
            </button>
          </>
        )}
      </div>
    </header>
  );
}

export function App() {
  const { connect, snapshot, settingsOpen, error, clearError, refresh, notice, notify } = useLanVoxStore();
  useEffect(() => connect(), [connect]);
  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => notify(null), 5000);
    return () => clearTimeout(timer);
  }, [notice, notify]);
  usePushToTalk();

  return (
    <div className="app-shell">
      <Sidebar />
      <div className="main-column">
        <TopBar />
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
