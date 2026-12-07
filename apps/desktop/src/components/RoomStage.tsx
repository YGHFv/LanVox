import { useEffect, useState } from "react";
import { AudioLines, Expand, Maximize2, Mic, MicOff, Monitor, Radio, ScreenShare } from "lucide-react";
import { isBrowserDemo } from "../lib/lanvoxApi";
import { useLanVoxStore, type Preferences } from "../store/useLanVoxStore";
import { NetworkPanel } from "./NetworkPanel";
import { IconButton, Tag, peerName } from "./ui";

function ScreenStage() {
  const { preferences, setPreferences, notify } = useLanVoxStore();
  const [immersive, setImmersive] = useState(false);

  useEffect(() => {
    if (!immersive) return;
    const handle = (event: KeyboardEvent) => {
      if (event.key === "Escape") setImmersive(false);
    };
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, [immersive]);

  return (
    <section className={`panel stage-panel ${immersive ? "is-immersive" : ""}`} aria-label="屏幕共享">
      <div className="stage-head">
        <span className="stage-title">
          <Monitor size={14} /> 屏幕共享
          <Tag>Phase 2</Tag>
        </span>
        <div className="stage-head-right">
          <span className="mono muted">
            {preferences.resolution} · {preferences.fps} FPS · {preferences.codec}
          </span>
          <IconButton label={immersive ? "退出全屏" : "展开画面"} onClick={() => setImmersive((v) => !v)}>
            {immersive ? <Maximize2 size={14} /> : <Expand size={14} />}
          </IconButton>
        </div>
      </div>

      <div className="stage-viewport">
        <div className="stage-placeholder">
          <ScreenShare size={24} className="muted-icon" />
          <strong>暂无屏幕共享</strong>
          <small>原生 WGC 采集与 D3D11 零拷贝 HWND 渲染将在 Phase 2 接入</small>
          <button
            type="button"
            className="btn btn-subtle btn-sm"
            onClick={() => notify("屏幕采集与硬编解码将在 Phase 2 接入，下方参数已保存为预设。")}
          >
            共享屏幕（即将支持）
          </button>
        </div>
      </div>

      <div className="stage-toolbar">
        <label className="toolbar-field">
          <span>分辨率</span>
          <select
            value={preferences.resolution}
            onChange={(event) => setPreferences({ resolution: event.target.value as Preferences["resolution"] })}
          >
            <option>1080p</option>
            <option>1440p</option>
          </select>
        </label>
        <label className="toolbar-field">
          <span>帧率</span>
          <select
            value={preferences.fps}
            onChange={(event) => setPreferences({ fps: event.target.value as Preferences["fps"] })}
          >
            <option value="60">60 FPS</option>
            <option value="120">120 FPS</option>
          </select>
        </label>
        <label className="toolbar-field">
          <span>编码</span>
          <select
            value={preferences.codec}
            onChange={(event) => setPreferences({ codec: event.target.value as Preferences["codec"] })}
          >
            <option>AV1</option>
            <option>HEVC</option>
            <option>H.264</option>
          </select>
        </label>
        <label className="toolbar-field toolbar-grow">
          <span>进程内录</span>
          <select
            value={preferences.loopback}
            onChange={(event) => setPreferences({ loopback: event.target.value as Preferences["loopback"] })}
          >
            <option value="process">仅游戏进程</option>
            <option value="exclude">排除 LanVox 防回声</option>
          </select>
        </label>
      </div>
    </section>
  );
}

export function RoomStage() {
  const { snapshot, displayName, netGraphOpen, pttEnabled, pttPressed, pressPtt } = useLanVoxStore();
  const participants = [
    { id: snapshot.local_peer_id ?? "self", name: displayName, self: true, rtt: null as number | null, direct: true },
    ...snapshot.peers.map((peer) => ({
      id: peer.peer_id,
      name: peerName(peer.peer_id),
      self: false,
      rtt: Math.round(peer.rtt_ms),
      direct: peer.is_direct_p2p,
    })),
  ];

  return (
    <div className={`room-grid ${netGraphOpen ? "has-inspector" : ""}`}>
      <main className="room-main">
        {isBrowserDemo && <div className="demo-strip">当前为浏览器演示环境，节点与延迟为模拟数据。</div>}
        <ScreenStage />

        <section className="panel participants-panel" aria-label="语音频道成员">
          <div className="panel-head">
            <h3>语音成员（{participants.length}）</h3>
            <span className="muted">{snapshot.topology_reason}</span>
          </div>
          <div className="participant-grid">
            {participants.map((p) => (
              <div className={`participant-card ${p.self ? "is-self" : ""}`} key={p.id}>
                <span className={`avatar ${p.self ? "avatar-self" : ""}`}>{p.name.slice(0, 2).toUpperCase()}</span>
                <div className="participant-meta">
                  <strong>
                    {p.name}
                    {p.self && <span className="self-tag">你</span>}
                  </strong>
                  <small className="mono">
                    {p.self ? "本机" : `${p.direct ? "P2P" : "中继"} · ${p.rtt}ms`}
                  </small>
                </div>
                {p.self ? (
                  snapshot.muted ? <MicOff size={14} className="text-danger" /> : <Mic size={14} className="text-green" />
                ) : (
                  <AudioLines size={14} className="muted-icon" />
                )}
              </div>
            ))}
          </div>
          {pttEnabled && (
            <button
              type="button"
              className={`ptt-bar ${pttPressed ? "is-pressed" : ""}`}
              onPointerDown={(event) => {
                event.currentTarget.setPointerCapture(event.pointerId);
                pressPtt(true);
              }}
              onPointerUp={() => pressPtt(false)}
              onPointerCancel={() => pressPtt(false)}
              onLostPointerCapture={() => pressPtt(false)}
            >
              <Radio size={14} /> {pttPressed ? "正在发言，松开结束" : "按住此处或 Space 发言"}
            </button>
          )}
        </section>
      </main>
      {netGraphOpen && <NetworkPanel />}
    </div>
  );
}
