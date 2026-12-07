import { useEffect, useRef, useState } from "react";
import { isTauri, lanvoxApi, type VideoPreviewFrame } from "../lib/lanvoxApi";
import { canUseNativeViewer, startNativeViewer, type NativeViewerController } from "../lib/nativeViewer";

async function drawFrame(canvas: HTMLCanvasElement, frame: VideoPreviewFrame, cancelled: () => boolean) {
  if (!frame.width || !frame.height) return false;
  if (frame.jpeg_base64) {
    const image = new Image();
    image.src = `data:image/jpeg;base64,${frame.jpeg_base64}`;
    await image.decode();
    if (cancelled()) return false;
    if (canvas.width !== frame.width) canvas.width = frame.width;
    if (canvas.height !== frame.height) canvas.height = frame.height;
    canvas.getContext("2d")?.drawImage(image, 0, 0);
    return true;
  }
  if (!frame.rgba_base64 || cancelled()) return false;
  const binary = atob(frame.rgba_base64);
  const expected = frame.width * frame.height * 4;
  if (binary.length !== expected) return false;
  const bytes = new Uint8ClampedArray(expected);
  for (let i = 0; i < expected; i++) bytes[i] = binary.charCodeAt(i);
  if (canvas.width !== frame.width) canvas.width = frame.width;
  if (canvas.height !== frame.height) canvas.height = frame.height;
  canvas.getContext("2d")?.putImageData(new ImageData(bytes, frame.width, frame.height), 0, 0);
  return true;
}

/** One request at a time; discard late frames when the source changes. */
export function VideoCanvas({ source, fit = "contain" }: { source: string; fit?: "contain" | "cover" }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const surfaceRef = useRef<HTMLDivElement>(null);
  const nativeRef = useRef<NativeViewerController | null>(null);
  const current = useRef({ source, fit });
  current.current = { source, fit };
  const [nativeCandidate] = useState(canUseNativeViewer);
  const [renderer, setRenderer] = useState<"probing" | "native" | "canvas">(nativeCandidate ? "probing" : "canvas");
  const [nativeFailure, setNativeFailure] = useState("");
  const [status, setStatus] = useState("正在等待共享画面…");
  useEffect(() => {
    if (!nativeCandidate || !surfaceRef.current) return;
    let disposed = false;
    let controller: NativeViewerController | null = null;
    void startNativeViewer(surfaceRef.current, current.current.source, current.current.fit,
      (status) => {
        if (disposed || status.source !== current.current.source) return;
        setStatus(status.has_frame ? "" : status.loader_error || "正在等待共享画面…");
      },
      (error: unknown) => {
        if (disposed) return;
        setNativeFailure(error instanceof Error ? error.message : String(error));
        setRenderer("canvas");
      },
    ).then((started) => {
      controller = started;
      if (disposed) { void started.stop().catch(() => {}); return; }
      nativeRef.current = started;
      started.update(current.current.source, current.current.fit);
      setRenderer("native");
    }).catch((error: unknown) => {
      if (disposed) return;
      setNativeFailure(error instanceof Error ? error.message : String(error));
      setRenderer("canvas");
    });
    return () => {
      disposed = true;
      nativeRef.current = null;
      void controller?.stop().catch(() => {});
    };
  }, [nativeCandidate]);

  useEffect(() => {
    nativeRef.current?.update(source, fit);
    if (renderer === "native") setStatus("正在等待共享画面…");
  }, [source, fit]);

  useEffect(() => {
    if (renderer !== "canvas") return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    let lastFrameAt = 0;
    let lastFrameId: number | null = null;
    setStatus("正在等待共享画面…");
    const poll = async () => {
      try {
        if (!isTauri) {
          setStatus("浏览器演示 · 连接桌面端后显示实时画面");
          return;
        }
        if (document.hidden) return;
        const bounds = canvasRef.current?.getBoundingClientRect();
        const width = Math.min(1920, Math.max(320, Math.ceil(bounds?.width || 640)));
        const height = Math.min(1080, Math.max(180, Math.ceil(bounds?.height || 360)));
        const frame = await lanvoxApi.getVideoViewerFrame(source, width, height, lastFrameId);
        if (disposed) return;
        if (frame && canvasRef.current && frame.timestamp_us !== lastFrameId) {
          if (await drawFrame(canvasRef.current, frame, () => disposed)) {
            lastFrameAt = Date.now();
            lastFrameId = frame.timestamp_us;
          }
        }
        if (!disposed) setStatus(lastFrameAt && Date.now() - lastFrameAt < 5000 ? "" : "等待新的画面，请确认对方仍在共享…");
      } catch {
        if (!disposed && Date.now() - lastFrameAt > 5000) setStatus("画面连接暂时中断，正在重试…");
      } finally {
        if (!disposed && isTauri) timer = setTimeout(() => void poll(), document.hidden ? 250 : 33);
      }
    };
    void poll();
    return () => { disposed = true; clearTimeout(timer); };
  }, [source, renderer]);
  return (
    <div className="video-surface" data-renderer={renderer === "native" ? "windows_gdi_cpu" : renderer}
      style={{ display: "flex", flexDirection: "column" }}>
      <div ref={surfaceRef} style={{ flex: 1, minHeight: 0, width: "100%", position: "relative" }}>
        <canvas ref={canvasRef} className="stage-live-canvas"
          style={{ objectFit: fit, visibility: renderer === "native" ? "hidden" : "visible" }} />
        {status && <div className="video-status" role="status">{status}</div>}
      </div>
      {nativeCandidate && <small title={nativeFailure || undefined}
        style={{ flexShrink: 0, padding: "4px 8px", color: "var(--text-muted)", fontSize: 11, textAlign: "center" }}>
        {renderer === "native" ? "Windows 原生 GDI（CPU） · RGBA → BGRA · 免 JPEG IPC"
          : renderer === "probing" ? "正在初始化原生观看…" : "兼容观看 · JPEG IPC → Canvas"}
      </small>}
    </div>
  );
}
