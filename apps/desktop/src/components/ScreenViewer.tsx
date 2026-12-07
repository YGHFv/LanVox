import { useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { Expand, Maximize2, Pin, X } from "lucide-react";
import { VideoCanvas } from "./VideoCanvas";
import { IconButton } from "./ui";
import { useViewerFullscreen } from "../lib/useViewerFullscreen";

function savedViewerSettings(): { fit: "contain" | "cover"; pinned: boolean } {
  try {
    const saved = JSON.parse(localStorage.getItem("lanvox:viewer:v1") ?? "{}");
    return { fit: saved?.fit === "cover" ? "cover" : "contain", pinned: saved?.pinned !== false };
  } catch { return { fit: "contain", pinned: true }; }
}

export function ScreenViewer() {
  const params = new URLSearchParams(location.search);
  const [source, setSource] = useState(params.get("viewer") || "local");
  const [title, setTitle] = useState(params.get("title") || "共享画面");
  const [pinned, setPinned] = useState(() => savedViewerSettings().pinned);
  const [fit, setFit] = useState(() => savedViewerSettings().fit);
  const [error, setError] = useState("");
  const rootRef = useRef<HTMLElement>(null);
  const { fullscreen, toggleFullscreen } = useViewerFullscreen(rootRef);
  useEffect(() => {
    try { localStorage.setItem("lanvox:viewer:v1", JSON.stringify({ fit, pinned })); } catch { /* storage unavailable */ }
    void getCurrentWindow().setAlwaysOnTop(pinned).catch((e: unknown) => setError(String(e)));
  }, [fit, pinned]);
  useEffect(() => {
    const stop = listen<{ source: string; title: string }>("lanvox://viewer-source", ({ payload }) => {
      if (typeof payload.source === "string" && typeof payload.title === "string") {
        setSource(payload.source); setTitle(payload.title);
      }
    });
    return () => { void stop.then((fn) => fn()); };
  }, []);
  function run(action: Promise<unknown>) { void action.catch((e: unknown) => setError(String(e))); }
  return (
    <section className="standalone-viewer" ref={rootRef} aria-label="独立共享观看窗口">
      <header className="stage-head">
        <strong>{title}</strong>
        <div className="stage-head-right">
          <button className="btn btn-subtle btn-sm" onClick={() => setFit(fit === "contain" ? "cover" : "contain")}>
            {fit === "contain" ? "适应画面" : "填满窗口"}
          </button>
          <IconButton label={pinned ? "取消置顶" : "窗口置顶"} aria-pressed={pinned} onClick={() => run(
            getCurrentWindow().setAlwaysOnTop(!pinned).then(() => setPinned(!pinned)),
          )}><Pin size={14} /></IconButton>
          <IconButton label={fullscreen ? "退出全屏" : "全屏观看"} onClick={() => run(toggleFullscreen())}>
            {fullscreen ? <Maximize2 size={14} /> : <Expand size={14} />}
          </IconButton>
          <IconButton label="关闭观看窗口" onClick={() => run(getCurrentWindow().close())}><X size={14} /></IconButton>
        </div>
      </header>
      <div className="standalone-picture" onDoubleClick={() => run(toggleFullscreen())}>
        <VideoCanvas source={source} fit={fit} />
      </div>
      {error && <p className="field-error" role="alert">{error}</p>}
      <footer className="viewer-hint">双击画面切换全屏 · Esc 退出全屏 · 关闭此窗口后仍保留房间连接</footer>
    </section>
  );
}
