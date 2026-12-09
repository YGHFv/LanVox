import { useEffect, useRef, useState } from "react";
import { lanvoxApi } from "../lib/lanvoxApi";
import { androidScreenShareApi } from "../lib/androidScreenShareApi";

import { androidSharePreviewKey } from "../lib/androidScreenShare";

/** Existing local JPEG snapshot, fenced by exact native operation and both
 * generations. No capture/permission or native owner is created by preview. */
export function AndroidSharePreview({ identity, fit }: { identity: string; fit: "contain" | "cover" }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const current = useRef(identity);
  current.current = identity;
  const [message, setMessage] = useState("正在等待共享画面…");
  useEffect(() => {
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    let last: number | null = null;
    const clear = () => {
      const canvas = canvasRef.current;
      canvas?.getContext("2d")?.clearRect(0, 0, canvas.width, canvas.height);
      last = null;
    };
    const cancelled = () => disposed || current.current !== identity;
    const valid = async () => !cancelled() && androidSharePreviewKey(await androidScreenShareApi.getStatus()) === identity && !cancelled();
    const poll = async () => {
      try {
        if (document.hidden) return;
        if (!await valid()) { if (!cancelled()) { clear(); setMessage("等待新的共享画面…"); } return; }
        // This is a bounded preview size request, separate from native source
        // and encoded dimensions. No target resolution is shown as actual.
        const frame = await lanvoxApi.getVideoViewerFrame("local", 640, 640, last);
        if (cancelled()) return;
        if (!frame) return; // Pending is not a source close.
        if (!Number.isInteger(frame.width) || !Number.isInteger(frame.height) || frame.width < 1 || frame.height < 1 ||
            frame.width > 1280 || frame.height > 1280 || frame.width * frame.height > 921600 ||
            !Number.isFinite(frame.timestamp_us) || frame.timestamp_us < 0) throw new Error("invalid_preview");
        let image: HTMLImageElement | null = null;
        let pixels: ImageData | null = null;
        if (frame.jpeg_base64) {
          image = new Image();
          image.src = `data:image/jpeg;base64,${frame.jpeg_base64}`;
          await image.decode();
          if (image.naturalWidth !== frame.width || image.naturalHeight !== frame.height) throw new Error("invalid_preview");
        } else {
          const data = atob(frame.rgba_base64);
          if (data.length !== frame.width * frame.height * 4) throw new Error("invalid_preview");
          pixels = new ImageData(Uint8ClampedArray.from(data, (char) => char.charCodeAt(0)), frame.width, frame.height);
        }
        // A JPEG IPC or async image decode may finish after resize/stop/newroom.
        if (cancelled()) return;
        if (!await valid()) { if (!cancelled()) { clear(); setMessage("等待新的共享画面…"); } return; }
        const canvas = canvasRef.current;
        if (!canvas || cancelled()) return;
        if (canvas.width !== frame.width) canvas.width = frame.width;
        if (canvas.height !== frame.height) canvas.height = frame.height;
        if (image) canvas.getContext("2d")?.drawImage(image, 0, 0);
        else if (pixels) canvas.getContext("2d")?.putImageData(pixels, 0, 0);
        last = frame.timestamp_us;
        setMessage("");
      } catch {
        if (!cancelled()) { clear(); setMessage("画面状态尚未确认，正在重新检查…"); }
      } finally {
        if (!disposed) timer = setTimeout(() => void poll(), document.hidden ? 1000 : 200);
      }
    };
    clear();
    setMessage("正在等待共享画面…");
    void poll();
    return () => { disposed = true; clearTimeout(timer); clear(); };
  }, [identity]);
  return <div className="video-surface" data-renderer="canvas">
    <canvas ref={canvasRef} className="stage-live-canvas" style={{ objectFit: fit }} />
    {message && <div className="video-status" role="status">{message}</div>}
  </div>;
}
