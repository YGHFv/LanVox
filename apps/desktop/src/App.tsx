import { useEffect } from "react";
import { AlertCircle, CheckCircle2, ChevronRight, Command, Hash, LayoutDashboard, Network, RefreshCw, ShieldCheck, Sparkles, X } from "lucide-react";
import { isBrowserDemo } from "./lib/lanvoxApi";
import { useLanVoxStore } from "./store/useLanVoxStore";
import { Sidebar } from "./components/Sidebar";
import { Lobby } from "./components/Lobby";
import { RoomStage } from "./components/RoomStage";
import { SettingsModal } from "./components/SettingsModal";
import { Badge, CopyInvite, IconButton, Spinner, topologyLabel } from "./components/ui";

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
      if (!state.pttEnabled || state.settingsOpen || target?.isContentEditable || target?.closest("input, textarea, select, button, a, summary")) return;
      event.preventDefault();
      state.pressPtt(true);
    };
    const release = () => useLanVoxStore.getState().pressPtt(false);
    const up = (event: KeyboardEvent) => { if (event.code === "Space") release(); };
    const visibility = () => { if (document.hidden) release(); };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", release);
    document.addEventListener("visibilitychange", visibility);
    return () => {
      window.removeEventListener("keydown", down); window.removeEventListener("keyup", up);
      window.removeEventListener("blur", release); document.removeEventListener("visibilitychange", visibility);
      release();
    };
  }, []);
}

function WorkspaceHeader() {
  const { snapshot, initialized, netGraphOpen, setNetGraphOpen, setSettingsOpen } = useLanVoxStore();
  return <header className="workspace-header"><div className="breadcrumbs">{snapshot.connected ? <Hash size={19} /> : <LayoutDashboard size={18} />}<strong>{snapshot.connected ? snapshot.room_name : "工作台"}</strong><ChevronRight size={12} /><span>{snapshot.connected ? "小队空间" : "快速连接"}</span></div><div className="workspace-actions">{snapshot.connected ? <><Badge tone="green"><Network size={11} />{topologyLabel(snapshot.topology_mode)}</Badge><button type="button" className={`button button-secondary button-sm netgraph-toggle ${netGraphOpen ? "selected" : ""}`} aria-pressed={netGraphOpen} onClick={() => setNetGraphOpen(!netGraphOpen)}><Network size={13} /> NetGraph</button><CopyInvite compact /></> : <><span className="header-mode">{!initialized ? <Spinner /> : isBrowserDemo ? <Sparkles size={13} /> : <ShieldCheck size={13} />}{!initialized ? "正在同步引擎" : isBrowserDemo ? "浏览器演示模式" : "原生引擎模式"}</span><span className="header-separator" /><IconButton label="打开应用设置" onClick={() => setSettingsOpen(true)}><Command size={16} /></IconButton></>}</div></header>;
}

export function App() {
  const { connect, snapshot, settingsOpen, error, clearError, refresh, notice, notify } = useLanVoxStore();
  useEffect(() => connect(), [connect]);
  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => notify(null), 6500);
    return () => clearTimeout(timer);
  }, [notice, notify]);
  usePushToTalk();
  return <div className="app-shell"><a className="skip-link" href="#workspace">跳转到主内容</a><Sidebar /><div className="workspace" id="workspace" tabIndex={-1}><WorkspaceHeader />{error && <div className="error-banner" role="alert"><AlertCircle size={17} /><div><strong>引擎操作未完成</strong><p>{error}</p>{!isBrowserDemo && <small>请确认原生端已注册 create_room / join_room / leave_room / get_room_snapshot / update_audio_state。</small>}</div><button type="button" className="text-button" onClick={() => void refresh()}><RefreshCw size={12} /> 重试同步</button><IconButton label="关闭错误提示" onClick={clearError}><X size={15} /></IconButton></div>}{snapshot.connected ? <RoomStage /> : <Lobby />}</div>{settingsOpen && <SettingsModal />}{notice && <div className="toast" role="status"><CheckCircle2 size={17} /><p>{notice}</p><IconButton label="关闭通知" onClick={() => notify(null)}><X size={14} /></IconButton></div>}</div>;
}
