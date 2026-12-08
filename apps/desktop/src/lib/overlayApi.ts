import { invoke } from "@tauri-apps/api/core";
import { isTauri } from "./lanvoxApi";
import {
  OVERLAY_CORNERS, normalizeOverlayStatus, overlayOperationId,
  unsupportedOverlayStatus, type OverlayCorner, type OverlayStatus,
} from "./overlay";

// Module scope deliberately survives Settings unmount/remount. These short
// commands must return the native reservation, never wait for window teardown.
// Keep reads and mutations ordered even while a previous component unmounts.
let commandTail: Promise<void> = Promise.resolve();
export class OverlayCommandCanceled extends Error {
  readonly code = "overlay_request_canceled";
  constructor() { super("overlay_request_canceled"); this.name = "OverlayCommandCanceled"; }
}
function ordered<T>(action: () => Promise<T>): Promise<T> {
  const result = commandTail.then(action);
  commandTail = result.then(() => {}, () => {});
  return result;
}
async function statusCommand(command: string, args: Record<string, unknown>): Promise<OverlayStatus> {
  const status = normalizeOverlayStatus(await invoke<unknown>(command, args));
  if (!status) throw new Error("overlay_invalid_status");
  return status;
}

/** Called only after main UI has confirmed native desktop Windows. */
export const overlayApi = {
  getStatus(): Promise<OverlayStatus> {
    if (!isTauri) return Promise.resolve(unsupportedOverlayStatus());
    return ordered(() => statusCommand("get_game_overlay_status", {}));
  },
  open(corner: OverlayCorner, contextId: string, canInvoke: () => boolean): Promise<OverlayStatus> {
    if (!isTauri) return Promise.resolve(unsupportedOverlayStatus());
    if (!OVERLAY_CORNERS.includes(corner)) return Promise.reject(new Error("overlay_invalid_corner"));
    if (overlayOperationId(contextId) === null) return Promise.reject(new Error("overlay_invalid_context"));
    return ordered(() => {
      // Queueing is not authorization. The component may have unmounted or
      // changed room/voice while an earlier IPC occupied the queue.
      if (!canInvoke()) throw new OverlayCommandCanceled();
      return statusCommand("open_game_overlay", { corner, contextId });
    });
  },
  close(operationId: string): Promise<OverlayStatus> {
    if (!isTauri) return Promise.resolve(unsupportedOverlayStatus());
    if (overlayOperationId(operationId) === null) return Promise.reject(new Error("overlay_invalid_operation"));
    // An accepted explicit exact-close owns its cleanup even after unmount.
    // Native matches only this original ID; never substitute the current ID.
    return ordered(() => statusCommand("close_game_overlay", { operationId }));
  },
};
