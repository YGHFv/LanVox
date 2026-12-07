import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { isTauri } from "./lanvoxApi";

export interface NativeViewerLayout {
  x: number;
  y: number;
  width: number;
  height: number;
  visible: boolean;
  fit: "contain" | "cover";
}

export interface NativeViewerStatus {
  backend: string;
  source: string;
  active: boolean;
  visible: boolean;
  has_frame: boolean;
  frames_presented: number;
  last_frame_timestamp_us: number | null;
  last_error: string | null;
  loader_error: string | null;
}

export interface NativeViewerController {
  update: (source: string, fit: "contain" | "cover") => void;
  stop: () => Promise<void>;
}

// Serializes this WebView's leases. Late cleanup from StrictMode or source
// changes must never close a newer surface that has already started.
let nextLease = 0;
let activeLease = 0;
let commands: Promise<unknown> = Promise.resolve();

function enqueue<T>(operation: () => Promise<T>): Promise<T> {
  const pending = commands.then(operation, operation);
  commands = pending.catch(() => {});
  return pending;
}

export function canUseNativeViewer(): boolean {
  try {
    return isTauri && /Windows/i.test(navigator.userAgent) && getCurrentWindow().label === "screen-viewer";
  } catch { return false; }
}

export function nativeViewerLayout(element: HTMLElement, fit: "contain" | "cover"): NativeViewerLayout {
  const bounds = element.getBoundingClientRect();
  const ratio = window.devicePixelRatio || 1;
  const left = Math.max(0, bounds.left);
  const top = Math.max(0, bounds.top);
  const right = Math.min(window.innerWidth, bounds.right);
  const bottom = Math.min(window.innerHeight, bounds.bottom);
  return {
    x: Math.floor(left * ratio),
    y: Math.floor(top * ratio),
    width: Math.min(16_384, Math.max(0, Math.round((right - left) * ratio))),
    height: Math.min(16_384, Math.max(0, Math.round((bottom - top) * ratio))),
    visible: !document.hidden && right > left && bottom > top,
    fit,
  };
}

/** No pixels cross this API: only source selection, physical bounds and status. */
export async function startNativeViewer(
  element: HTMLElement,
  initialSource: string,
  initialFit: "contain" | "cover",
  onStatus: (status: NativeViewerStatus) => void,
  onFailure: (error: unknown) => void,
): Promise<NativeViewerController> {
  if (!canUseNativeViewer()) throw new Error("native viewing is unavailable for this window");
  const lease = ++nextLease;
  let source = initialSource;
  let fit = initialFit;
  let disposed = false;
  let updating = false;
  let updatePending = false;
  let raf = 0;
  let lastLayout = "";
  let checking = false;
  let timer: ReturnType<typeof setInterval> | undefined;
  let observer: ResizeObserver | undefined;

  function accept(status: NativeViewerStatus | null) {
    if (disposed || activeLease !== lease) return;
    if (!status?.active || status.last_error) throw new Error(status?.last_error || "native viewer stopped");
    if (status.source === source) onStatus(status);
  }

  async function stop() {
    if (disposed) return;
    disposed = true;
    observer?.disconnect();
    clearInterval(timer);
    cancelAnimationFrame(raf);
    window.removeEventListener("resize", scheduleUpdate);
    window.removeEventListener("scroll", scheduleUpdate, true);
    document.removeEventListener("visibilitychange", scheduleUpdate);
    await enqueue(async () => {
      if (activeLease !== lease) return;
      try { await invoke("native_viewer_stop"); }
      finally { activeLease = 0; }
    });
  }

  function fail(error: unknown) {
    if (disposed) return;
    onFailure(error);
    void stop().catch(() => {});
  }

  async function updateBounds() {
    updatePending = true;
    if (updating || disposed) return;
    updating = true;
    try {
      while (updatePending && !disposed) {
        updatePending = false;
        const layout = nativeViewerLayout(element, fit);
        const key = JSON.stringify({ source, layout });
        if (key === lastLayout) continue;
        lastLayout = key;
        const selectedSource = source;
        const status = await enqueue(async () => {
          if (activeLease !== lease || disposed) return null;
          return invoke<NativeViewerStatus>("native_viewer_update", { source: selectedSource, layout });
        });
        if (status) accept(status);
      }
    } catch (error) { fail(error); }
    finally { updating = false; }
  }

  function scheduleUpdate() {
    if (disposed || raf) return;
    raf = requestAnimationFrame(() => { raf = 0; void updateBounds(); });
  }

  const initialLayout = nativeViewerLayout(element, fit);
  try {
    const status = await enqueue(async () => {
      activeLease = lease;
      const status = await invoke<NativeViewerStatus>("native_viewer_start", { source, layout: initialLayout });
      return status;
    });
    accept(status);
    observer = new ResizeObserver(scheduleUpdate);
    observer.observe(element);
    window.addEventListener("resize", scheduleUpdate);
    window.addEventListener("scroll", scheduleUpdate, true);
    document.addEventListener("visibilitychange", scheduleUpdate);
    // Status and a DPR/layout check are sparse control messages, not frame IPC.
    timer = setInterval(() => {
      scheduleUpdate();
      if (checking || disposed) return;
      checking = true;
      void enqueue(async () => activeLease === lease && !disposed
        ? invoke<NativeViewerStatus | null>("native_viewer_status") : null)
        .then((status) => { if (activeLease === lease && !disposed) accept(status); })
        .catch(fail)
        .finally(() => { checking = false; });
    }, 1000);
    scheduleUpdate();
    return {
      update: (nextSource, nextFit) => { source = nextSource; fit = nextFit; scheduleUpdate(); },
      stop,
    };
  } catch (error) {
    await stop().catch(() => {});
    throw error;
  }
}
