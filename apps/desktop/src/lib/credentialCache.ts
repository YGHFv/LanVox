/** Only public connection drafts belong in WebView storage. Native credentials
 * have a single app-owned slot; tickets and account responses stay in memory. */
export interface StoredDockerCredential {
  schema: 1;
  serverUrl: string;
  token: string;
  expiresAt: number;
}

export function credentialServerUrl(value: unknown): string | null {
  if (typeof value !== "string") return null;
  try {
    const url = new URL(value);
    if (!["http:", "https:"].includes(url.protocol) || !url.hostname || url.href.split("://")[1]?.split("/")[0].includes("@") || url.href.includes("?") || url.href.includes("#")) return null;
    const normalized = url.href.replace(/\/+$/, "");
    return new TextEncoder().encode(normalized).length <= 256 ? normalized : null;
  } catch { return null; }
}

export function validDockerCredential(value: unknown): StoredDockerCredential | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  const serverUrl = credentialServerUrl(record.serverUrl);
  if (Object.keys(record).some(key => !["schema", "serverUrl", "token", "expiresAt"].includes(key)) || record.schema !== 1 || !serverUrl || typeof record.token !== "string" || !/^[\x21-\x7e]{1,512}$/.test(record.token)
    || typeof record.expiresAt !== "number" || !Number.isSafeInteger(record.expiresAt) || record.expiresAt <= 0) return null;
  const result: StoredDockerCredential = { schema: 1, serverUrl, token: record.token, expiresAt: record.expiresAt };
  return new TextEncoder().encode(JSON.stringify(result)).length <= 1024 ? result : null;
}

export interface DockerPublicCache {
  schema: 2;
  serverUrl: string;
  autoInjectRelay: boolean;
  sfuFallbackEnabled: boolean;
  restoreAllowed: boolean;
}

export function publicDockerCache(value: { serverUrl?: unknown; autoInjectRelay?: unknown; sfuFallbackEnabled?: unknown; restoreAllowed?: unknown }): DockerPublicCache {
  return {
    schema: 2,
    serverUrl: credentialServerUrl(value.serverUrl) ? new URL(value.serverUrl as string).origin : "",
    autoInjectRelay: value.autoInjectRelay !== false,
    sfuFallbackEnabled: value.sfuFallbackEnabled !== false,
    restoreAllowed: value.restoreAllowed !== false,
  };
}

export function captureDockerCache(): { publicCache: DockerPublicCache; legacy: StoredDockerCredential | null; cleanupFailed: boolean } {
  let raw: Record<string, unknown> = {};
  let cleanupFailed = false;
  try {
    const decoded: unknown = JSON.parse(localStorage.getItem("lanvox:docker:v1") ?? "{}");
    if (decoded && typeof decoded === "object" && !Array.isArray(decoded)) raw = decoded as Record<string, unknown>;
  } catch { /* Invalid legacy data is never authorization. */ }
  const legacy = raw.simulated === true ? null : validDockerCredential({
    schema: 1, serverUrl: raw.serverUrl, token: raw.token, expiresAt: raw.tokenExpiresAt,
  });
  const publicCache = publicDockerCache(raw);
  try { localStorage.setItem("lanvox:docker:v1", JSON.stringify(publicCache)); }
  catch { cleanupFailed = true; }
  // Historical room caches may contain full real tickets. Do not trust a
  // simulated flag as proof that such a ticket is safe to retain.
  try { localStorage.removeItem("lanvox:docker-rooms:v1"); }
  catch { cleanupFailed = true; }
  return { publicCache, legacy, cleanupFailed };
}

// Each caller enqueues immediately, including logout while a save/load is in
// flight. A stale operation can never enqueue a later save behind that logout.
let mutationTail: Promise<unknown> = Promise.resolve();
export function serializeCredentialOperation<T>(operation: () => Promise<T>): Promise<T> {
  const result = mutationTail.then(operation);
  mutationTail = result.catch(() => undefined);
  return result;
}

export function vaultErrorMessage(error: unknown): string {
  switch (typeof error === "string" ? error : error instanceof Error ? error.message : "") {
    case "vault_corrupt": return "安全凭据已损坏，请重新登录。";
    case "vault_key_unavailable": return "安全存储密钥不可用，请重新登录。";
    case "vault_invalid_record": return "登录凭据格式无效，未保存。";
    case "vault_unavailable": return "当前平台不支持安全凭据存储，仅本次会话有效。";
    default: return "无法访问安全凭据存储，仅本次会话有效。";
  }
}
