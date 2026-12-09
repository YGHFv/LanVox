import { invoke } from "@tauri-apps/api/core";
import { isTauri } from "./lanvoxApi";
import { androidShareIdentity, normalizeAndroidScreenShareStatus, unsupportedAndroidScreenShare,
  type AndroidScreenShareStatus } from "./androidScreenShare";

let tail: Promise<void> = Promise.resolve();
function ordered<T>(action: () => Promise<T>): Promise<T> {
  const result = tail.then(action);
  tail = result.then(() => {}, () => {});
  return result;
}
async function command(name: string, args: Record<string, unknown>): Promise<AndroidScreenShareStatus> {
  const status = normalizeAndroidScreenShareStatus(await invoke<unknown>(name, args));
  if (!status) throw new Error("android_share_invalid_status");
  return status;
}
export const androidScreenShareApi = {
  getStatus(): Promise<AndroidScreenShareStatus> {
    return isTauri ? ordered(() => command("get_android_screen_share_status", {})) : Promise.resolve(unsupportedAndroidScreenShare());
  },
  start(contextId: string, fps: 15 | 30, canInvoke: () => boolean): Promise<AndroidScreenShareStatus> {
    if (!isTauri) return Promise.resolve(unsupportedAndroidScreenShare());
    if (!androidShareIdentity(contextId) || ![15, 30].includes(fps)) return Promise.reject(new Error("android_share_invalid_config"));
    return ordered(() => {
      if (!canInvoke()) throw new Error("android_share_request_cancelled");
      return command("start_android_screen_share", { config: { context_id: contextId, max_width: 1280, max_height: 720, target_fps: fps } });
    });
  },
  stop(operationId: string): Promise<AndroidScreenShareStatus> {
    if (!isTauri) return Promise.resolve(unsupportedAndroidScreenShare());
    if (!androidShareIdentity(operationId)) return Promise.reject(new Error("android_share_invalid_operation"));
    // Explicit exact cleanup survives component/unmount/context changes.
    return ordered(() => command("stop_android_screen_share", { operationId }));
  },
};
