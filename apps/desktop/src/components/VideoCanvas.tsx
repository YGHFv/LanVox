import { useEffect, useRef, useState } from "react";
import { isTauri, lanvoxApi, type VideoPreviewFrame } from "../lib/lanvoxApi";
import { canUseNativeViewer, startNativeViewer, type NativeViewerController } from "../lib/nativeViewer";

async function drawFrame(canvas: HTMLCanvasElement, frame: VideoPreviewFrame, cancelled: () => boolean, validate: () => Promise<boolean>) {
  if (!frame.width || !frame.height) return false;
  if (frame.jpeg_base64) {
    const image = new Image();
    image.src = `data:image/jpeg;base64,${frame.jpeg_base64}`;
    await image.decode();
    if (cancelled() || !await validate() || cancelled()) return false;
    if (canvas.width !== frame.width) canvas.width = frame.width;
    if (canvas.height !== frame.height) canvas.height = frame.height;
    canvas.getContext("2d")?.drawImage(image, 0, 0);
    return true;
  }
  if (!frame.rgba_base64 || cancelled() || !await validate() || cancelled()) return false;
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
  const localProjection = useRef({ generation: null as string | null, valid: false, version: 0 });
  const [localPresentation, setLocalPresentation] = useState({ generation: null as string | null, valid: false });
  const localRead = useRef(0);
  const projectLocal = (generation: string | null, valid: boolean) => {
    const previous = localProjection.current;
    if (previous.generation !== generation || previous.valid !== valid) {
      localProjection.current = { generation, valid, version: previous.version + 1 };
      const canvas = canvasRef.current;
      if (canvas) canvas.getContext("2d")?.clearRect(0, 0, canvas.width, canvas.height);
      setLocalPresentation({ generation, valid });
      if (!valid) setStatus("本地画面已失效，等待有效共享画面…");
    }
  };
  const checkLocal = async () => {
    const request = ++localRead.current;
    try {
      const telemetry = await lanvoxApi.getVideoTelemetry();
      if (request !== localRead.current) return null;
      const generation = telemetry.source_generation ?? null;
      const valid = generation !== null && telemetry.capture_state === "active" && telemetry.preview_valid === true;
      return { generation, valid };
    } catch { return request === localRead.current ? { generation: null, valid: false } : null; }
  };
  useEffect(() => {
    if (source !== "local" || !isTauri) return;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      const projection = await checkLocal();
      if (disposed) return;
      if (projection) projectLocal(projection.generation, projection.valid);
      timer = setTimeout(() => void poll(), 200);
    };
    void poll();
    return () => { disposed = true; ++localRead.current; clearTimeout(timer); };
  }, [source]);
  const nativeAllowed = source !== "local" || localPresentation.valid;
  useEffect(() => {
    if (!nativeCandidate || !surfaceRef.current) return;
    if (!nativeAllowed) { setRenderer("canvas"); return; }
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
  }, [nativeCandidate, nativeAllowed, source === "local" ? localPresentation.generation : null]);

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
    let lastVersion = -1;
    setStatus("正在等待共享画面…");
    const poll = async () => {
      try {
        if (!isTauri) {
          setStatus("浏览器演示 · 连接桌面端后显示实时画面");
          return;
        }
        if (document.hidden) return;
        const local = source === "local";
        if (local) {
          const projection = await checkLocal();
          if (disposed || !projection) return;
          projectLocal(projection.generation, projection.valid);
          if (!projection.valid) return;
          if (lastVersion !== localProjection.current.version) { lastFrameId = null; lastFrameAt = 0; }
          lastVersion = localProjection.current.version;
        }
        const version = localProjection.current.version;
        const generation = localProjection.current.generation;
        const cancelled = () => disposed || (local && (version !== localProjection.current.version || !localProjection.current.valid));
        const bounds = canvasRef.current?.getBoundingClientRect();
        const width = Math.min(1920, Math.max(320, Math.ceil(bounds?.width || 640)));
        const height = Math.min(1080, Math.max(180, Math.ceil(bounds?.height || 360)));
        const frame = await lanvoxApi.getVideoViewerFrame(source, width, height, lastFrameId);
        if (cancelled()) return;
        if (frame && canvasRef.current && frame.timestamp_us !== lastFrameId) {
          if (await drawFrame(canvasRef.current, frame, cancelled, async () => {
            if (!local) return true;
            const projection = await checkLocal();
            if (disposed || !projection) return false;
            projectLocal(projection.generation, projection.valid);
            return projection.valid && projection.generation === generation;
          })) {
            lastFrameAt = Date.now();
            lastFrameId = frame.timestamp_us;
          }
        }
        if (!cancelled()) setStatus(lastFrameAt && Date.now() - lastFrameAt < 5000 ? "" : "等待新的画面，请确认对方仍在共享…");
      } catch {
        if (!disposed && Date.now() - lastFrameAt > 5000) setStatus("画面连接暂时中断，正在重试…");
      } finally {
        if (!disposed && isTauri) timer = setTimeout(() => void poll(), document.hidden ? 250 : 33);
      }
    };
    void poll();
    return () => {
      disposed = true;
      clearTimeout(timer);
      const canvas = canvasRef.current;
      if (canvas) canvas.getContext("2d")?.clearRect(0, 0, canvas.width, canvas.height);
    };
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
