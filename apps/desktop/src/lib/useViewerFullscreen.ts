import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { isTauri } from "./lanvoxApi";

type FullscreenMode = "native" | "browser" | "css";
interface FullscreenSession {
  token: symbol;
  active: boolean;
  entered: boolean;
  pending: boolean;
  mode: FullscreenMode | null;
  element: HTMLElement;
}

// One fullscreen owner per WebView. Old exits and new entries share a queue.
let fullscreenOwner: symbol | null = null;
let fullscreenCommands: Promise<unknown> = Promise.resolve();
function enqueueFullscreen<T>(operation: () => Promise<T>): Promise<T> {
  const pending = fullscreenCommands.then(operation, operation);
  fullscreenCommands = pending.catch(() => {});
  return pending;
}

async function releaseFullscreen(session: FullscreenSession) {
  if (fullscreenOwner === session.token) {
    delete session.element.dataset.viewerCssFullscreen;
    if (session.mode === "native") await getCurrentWindow().setFullscreen(false);
    else if (session.mode === "browser" && document.fullscreenElement === session.element) {
      await document.exitFullscreen();
    }
    if (fullscreenOwner === session.token) fullscreenOwner = null;
  }
  session.entered = false;
  session.mode = null;
}

export function useViewerFullscreen(ref: RefObject<HTMLElement | null>) {
  const [fullscreen, setFullscreen] = useState(false);
  const sessionRef = useRef<FullscreenSession | null>(null);
  const toggle = useCallback(async () => {
    const session = sessionRef.current;
    if (!session?.active || session.pending) return;
    session.pending = true;
    try {
      await enqueueFullscreen(async () => {
        if (!session.active) return;
        if (session.entered) {
          await releaseFullscreen(session);
        } else {
          let selected: FullscreenMode | null = null;
          if (isTauri) {
            try { await getCurrentWindow().setFullscreen(true); selected = "native"; } catch { /* use web fallback */ }
          }
          // Capture the original element, never dereference an unmounted ref.
          if (!selected && session.active && document.fullscreenEnabled && session.element.requestFullscreen) {
            try { await session.element.requestFullscreen(); selected = "browser"; } catch { /* use in-app fallback */ }
          }
          if (selected) {
            session.mode = selected;
            fullscreenOwner = session.token;
            if (!session.active) {
              await releaseFullscreen(session);
              return;
            }
          } else {
            if (!session.active) return;
            session.mode = "css";
            fullscreenOwner = session.token;
            session.element.dataset.viewerCssFullscreen = "true";
          }
          session.entered = true;
        }
        if (session.active) setFullscreen(session.entered);
      });
    } finally { session.pending = false; }
  }, []);
  useEffect(() => {
    if (!ref.current) return;
    const session: FullscreenSession = {
      token: Symbol("viewer-fullscreen"), active: true, entered: false,
      pending: false, mode: null, element: ref.current,
    };
    sessionRef.current = session;
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && session.active && session.entered) void toggle().catch(() => {});
    };
    const change = () => {
      if (session.active && session.mode === "browser") {
        session.entered = document.fullscreenElement === session.element;
        if (!session.entered) {
          session.mode = null;
          if (fullscreenOwner === session.token) fullscreenOwner = null;
        }
        setFullscreen(session.entered);
      }
    };
    document.addEventListener("keydown", escape);
    document.addEventListener("fullscreenchange", change);
    // Leave fullscreen before closing so it never replaces the saved normal size.
    const stopClose = isTauri ? getCurrentWindow().onCloseRequested(async (event) => {
      if (!session.active || !session.entered) return;
      event.preventDefault();
      try { await toggle(); if (session.active) await getCurrentWindow().close(); } catch { /* allow retry */ }
    }) : null;
    return () => {
      session.active = false;
      if (sessionRef.current === session) sessionRef.current = null;
      document.removeEventListener("keydown", escape);
      document.removeEventListener("fullscreenchange", change);
      void stopClose?.then((stop) => stop()).catch(() => {});
      if (fullscreenOwner === session.token) delete session.element.dataset.viewerCssFullscreen;
      void enqueueFullscreen(() => releaseFullscreen(session)).catch(() => {});
    };
  }, [ref, toggle]);
  return { fullscreen, toggleFullscreen: toggle };
}
