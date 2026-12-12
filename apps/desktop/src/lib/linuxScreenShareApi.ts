import { invoke } from "@tauri-apps/api/core";
import { isTauri } from "./lanvoxApi";
import { linuxShareOperation, linuxShareSequence, linuxShareToken, parseLinuxScreenShareStatus, type LinuxScreenShareStatus, type LinuxSharePort } from "./linuxScreenShare";
async function command(name: string, args: Record<string, unknown>): Promise<LinuxScreenShareStatus> {
  if (!isTauri) throw new Error("linux_share_unsupported");
  const parsed = parseLinuxScreenShareStatus(await invoke<unknown>(name, args));
  if (!parsed) throw new Error("linux_share_invalid_status");
  return parsed;
}
/** Proposed commands: backend registration and original authority checks are pending. */
export const linuxScreenShareApi: LinuxSharePort = {
  status: () => command("get_linux_screen_share_status", {}),
  start(config) {
    if (!linuxShareToken(config.context_id) || !linuxShareToken(config.instance_id) || !linuxShareSequence(config.expected_sequence) ||
        config.max_width !== 1920 || config.max_height !== 1080 || config.target_fps !== 15) return Promise.reject(new Error("linux_share_invalid_config"));
    return command("start_linux_screen_share", { config: { context_id: config.context_id, instance_id: config.instance_id,
      expected_sequence: config.expected_sequence, max_width: 1920, max_height: 1080, target_fps: config.target_fps } });
  },
  stop(operationId, instanceId) {
    if (!linuxShareOperation(operationId) || !linuxShareToken(instanceId)) return Promise.reject(new Error("linux_share_invalid_operation"));
    return command("stop_linux_screen_share", { operationId, instanceId });
  },
};
