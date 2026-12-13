import { expect, test } from "@playwright/test";
import { setImmediate as nextTurn } from "node:timers/promises";
import type { DockerEventsHandlers, DockerLobbyRoom, DockerServerSession } from "../src/lib/lanvoxApi";
import type { StoredDockerCredential } from "../src/lib/credentialCache";
import { closedPttStatus, type PttConfig, type PttStatus } from "../src/lib/ptt";

// Exercise the production Zustand store directly. Only its I/O boundary is
// controlled; held requests deliberately ignore abort to test commit fences.
let api: typeof import("../src/lib/lanvoxApi");
let originalApi: typeof api.lanvoxApi;
let store: typeof import("../src/store/useLanVoxStore").useLanVoxStore;
type Kind = "rooms" | "announcements" | "ipv6";
interface Pending {
  kind: Kind;
  token: string;
  roomId?: string;
  signal: AbortSignal;
  settled: boolean;
  finish: (value?: unknown) => void;
  fail: (error: unknown) => void;
}
let pending: Pending[] = [];
let subscriptions: { handlers: DockerEventsHandlers; stopped: boolean }[] = [];
let registered: unknown[][] = [];
let withdrawals = 0;
let stopEngine: (() => void) | undefined;
let finishAutomaticLogin: (() => void) | undefined;
let nativePttStatus: PttStatus;
const oldWindow = Object.getOwnPropertyDescriptor(globalThis, "window");
const oldStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");

const room = (roomId: string): DockerLobbyRoom => ({ roomId, roomName: roomId, mode: "docker",
  hostName: "owner", maxMembers: 8, ticketUri: `fixture:${roomId}`, assistedRelay: true,
  persistent: true, members: [] });
const helper = (peerId: string) => ({ username: peerId, displayName: peerId, peerId,
  ipv6Urls: ["[2001:db8::1]:19443"], relayCapable: true, updatedAt: 1 });
const session = (username: string): DockerServerSession => ({ serverUrl: "https://store.example",
  token: `token-${username}`, expiresAt: Date.now() + 60_000, simulated: false,
  account: { userId: username, username, displayName: username, role: "owner", loggedInAt: 1 },
  assistEasyTierRelay: "", assistTailscaleControlUrl: "", sfuEndpoint: "", relayV2Endpoint: "relay:5000",
  lobbyRooms: [room("A"), room("B")] });

function hold<T>(kind: Kind, token: string, signal: AbortSignal, roomId?: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const request: Pending = { kind, token, signal, roomId, settled: false,
      finish: (value) => {
        if (request.settled) return;
        request.settled = true;
        const empty = kind === "rooms" ? [room("A"), room("B")]
          : kind === "ipv6" ? { roomId, helpers: [] } : { roomId, announcements: [] };
        resolve((value ?? empty) as T);
      },
      fail: (error) => { if (!request.settled) { request.settled = true; reject(error); } },
    };
    pending.push(request);
  });
}
const calls = (kind: Kind) => pending.filter(request => request.kind === kind);
const latest = () => subscriptions[subscriptions.length - 1].handlers;
const flush = async () => { await nextTurn(); };
async function login(username = "alice") {
  expect(await store.getState().connectDockerServer({ serverUrl: "https://store.example", username,
    password: "fixture-only", mode: "login" })).toBe(true);
}
function active(roomId = "A") {
  store.setState(state => ({ dockerServer: { ...state.dockerServer, activeRoomId: roomId },
    snapshot: { ...api.emptySnapshot(), connected: true, local_peer_id: "self", ticket_uri: `fixture:${roomId}` } }));
}

test.beforeAll(async () => {
  Object.defineProperty(globalThis, "window", { configurable: true, value: { __TAURI_INTERNALS__: {} } });
  const values = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
    removeItem: (key: string) => { values.delete(key); },
  } });
  api = await import("../src/lib/lanvoxApi");
  expect(api.isTauri).toBe(true);
  originalApi = { ...api.lanvoxApi };
  store = (await import("../src/store/useLanVoxStore")).useLanVoxStore;
});

test.beforeEach(async () => {
  Object.assign(api.lanvoxApi, originalApi);
  pending = []; subscriptions = []; registered = []; withdrawals = 0;
  nativePttStatus = { ...closedPttStatus({ enabled: false, scope: "local", key: store.getState().preferences.pttKey }),
    supported: true, registration: "disabled", hold: "idle", reason: null, effective_muted: false, revision: "1" };
  Object.assign(api.lanvoxApi, {
    configurePtt: async (config: PttConfig) => {
      nativePttStatus = { ...nativePttStatus, enabled: config.enabled, scope: config.scope, requested_key: config.key,
        revision: String(Number(nativePttStatus.revision) + 1) };
      return { ...nativePttStatus };
    },
    getPttStatus: async () => ({ ...nativePttStatus }),
    deleteDockerCredential: async () => {}, saveDockerCredential: async () => {},
    logoutDockerServer: async () => {},
    connectDockerServer: async ({ username }: { username: string }) => session(username),
    fetchDockerMe: async (_url: string, token: string) => ({ ...session(token.startsWith("token-") ? token.slice(6) : "alice"), token }),
    subscribeDockerEvents: (_url: string, _token: string, handlers: DockerEventsHandlers) => {
      const subscription = { handlers, stopped: false }; subscriptions.push(subscription);
      return () => { subscription.stopped = true; };
    },
    listDockerRooms: (_url: string, token: string, signal?: AbortSignal) => signal
      ? hold<DockerLobbyRoom[]>("rooms", token, signal) : Promise.resolve([room("A"), room("B")]),
    fetchDockerRoomAnnouncements: (_url: string, token: string, roomId: string, signal?: AbortSignal) => signal
      ? hold("announcements", token, signal, roomId) : Promise.resolve({ roomId, announcements: [] }),
    fetchDockerRoomIpv6Helpers: (_url: string, token: string, roomId: string, signal?: AbortSignal) => signal
      ? hold("ipv6", token, signal, roomId) : Promise.resolve({ roomId, helpers: [] }),
    registerRemoteVoiceAnnouncements: async (payloads: unknown[]) => { registered.push(payloads); return payloads.length; },
    withdrawDockerRoomIpv6Helper: async () => { withdrawals++; },
    getIpv6AssistStatus: async () => api.emptyIpv6AssistStatus(),
    getLocalVoiceAnnouncement: async () => null,
    setDockerRoomPresence: async (_url: string, _token: string, roomId: string) => room(roomId),
    joinRoom: async ({ ticketUri }: { ticketUri: string }) => ({ ...api.emptySnapshot(), connected: true,
      local_peer_id: "self", room_name: ticketUri.slice(8), ticket_uri: ticketUri }),
    startRoomVoice: async () => {},
    getPlatformInfo: async () => null, probeVideoCapabilities: async () => null,
    probeIpv6Capabilities: async () => api.emptyIpv6Capabilities(),
    setIpv6AssistEnabled: async () => api.emptyIpv6AssistStatus(),
    setInputGain: async () => 100, setAudioDspOptions: async () => {}, selectAudioDevices: async () => {},
    subscribe: async () => () => {}, getRoomSnapshot: async () => store.getState().snapshot,
    updateAudioState: async () => store.getState().snapshot,
    getAudioTelemetry: async () => api.emptyAudioTelemetry(), listRemoteVideoPeers: async () => [],
  });
  await store.getState().disconnectDockerServer();
  store.setState({ snapshot: api.emptySnapshot(), busy: null, error: null, pttEnabled: false, pttStatus: null, pttPending: false });
});

test.afterEach(async () => {
  stopEngine?.(); stopEngine = undefined;
  await store.getState().disconnectDockerServer();
  finishAutomaticLogin?.(); finishAutomaticLogin = undefined;
  for (const request of pending) request.finish();
  await flush();
});
test.afterAll(() => {
  Object.assign(api.lanvoxApi, originalApi);
  if (oldWindow) Object.defineProperty(globalThis, "window", oldWindow);
  else Reflect.deleteProperty(globalThis, "window");
  if (oldStorage) Object.defineProperty(globalThis, "localStorage", oldStorage);
  else Reflect.deleteProperty(globalThis, "localStorage");
});

test("assisted joins and retries retain presence and publish voice for the server room", async () => {
  await login();
  const target = { ...room("A"), mode: "easytier" as const };
  const node = "tcp://bootstrap.example:11010";
  const manual = "udp://alternate.example:11010";
  store.setState(state => ({ dockerServer: { ...state.dockerServer, lobbyRooms: [target], assistEasyTierNodes: [node] } }));
  let hints: string[] = [];
  const published: string[] = [];
  const presence: string[] = [];
  api.lanvoxApi.fetchDockerRoomIpv6Helpers = async () => ({ roomId: "A", helpers: [
    { ...helper("alice"), ipv6Urls: ["tcp://[240e::1]:1234"] }, { ...helper("bob"), ipv6Urls: hints },
  ] });
  api.lanvoxApi.joinRoom = async options => {
    expect(options.ticketUri).toBe(target.ticketUri);
    expect(options.configuredBootstrapPeers).toEqual(hints.length ? [manual, node] : [node]);
    expect(options.hostInvite).toBe(false);
    expect(options.extraBootstrapPeers ?? []).toEqual(hints);
    return { ...api.emptySnapshot(), connected: true, room_id: "A", mode: "easytier", local_peer_id: "self",
      ticket_uri: `enriched:${hints.length}` };
  };
  api.lanvoxApi.setDockerRoomPresence = async (_url, _token, roomId, online) => {
    if (online) presence.push(roomId);
    return target;
  };
  api.lanvoxApi.getLocalVoiceAnnouncement = async () => ({ fixture: true });
  api.lanvoxApi.publishDockerRoomAnnouncement = async (_url, _token, roomId) => {
    published.push(roomId);
    return { roomId, announcements: [] };
  };
  await store.getState().joinDockerRoom("A");
  await flush();
  hints = ["udp://[240e::2]:4567"];
  await store.getState().joinDockerRoom("A", [manual]);
  await flush();
  expect(store.getState().error).toBeNull();
  expect(store.getState().dockerServer.activeRoomId).toBe("A");
  expect(presence).toEqual(["A", "A"]);
  expect(published).toEqual(["A", "A"]);
});

test("hosted EasyTier creation joins the server ticket instead of generating another network", async () => {
  await login();
  const created: DockerLobbyRoom = { ...room("new"), mode: "easytier", roomName: "A", members: [
    { username: "alice", displayName: "Alice", online: false, role: "owner", invitedBy: null, joinedAt: 1 },
  ] };
  api.lanvoxApi.createDockerRoom = async () => created;
  api.lanvoxApi.createRoom = async () => { throw new Error("unexpected local network"); };
  api.lanvoxApi.joinRoom = async options => {
    expect(options.ticketUri).toBe(created.ticketUri);
    expect(options.hostInvite).toBe(true);
    expect(options.configuredBootstrapPeers).toContain("tcp://node.example:11010");
    return { ...api.emptySnapshot(), connected: true, mode: "easytier", room_id: "new", local_peer_id: "self", ticket_uri: "enriched" };
  };
  await store.getState().createRoom({ mode: "easytier", displayName: "Alice", roomName: "A",
    bootstrapPeers: ["tcp://node.example:11010"], sfuAddr: null });
  expect(store.getState().error).toBeNull();
  expect(store.getState().dockerServer.activeRoomId).toBe("new");
});

test("a refreshed host invite matches the server room by ID without matching its original ticket", async () => {
  await login();
  api.lanvoxApi.joinRoom = async () => ({ ...api.emptySnapshot(), connected: true, mode: "docker", room_id: "A",
    local_peer_id: "self", room_name: "different name", ticket_uri: "refreshed" });
  await store.getState().joinRoom({ ticketUri: "refreshed", displayName: "Alice" });
  expect(store.getState().dockerServer.activeRoomId).toBe("A");
});

test("same-name foreign invites and failed joins do not mark a saved room online", async () => {
  await login();
  const presence: string[] = [];
  api.lanvoxApi.setDockerRoomPresence = async (_url, _token, roomId) => { presence.push(roomId); return room(roomId); };
  api.lanvoxApi.joinRoom = async () => ({ ...api.emptySnapshot(), connected: true, room_id: "foreign",
    local_peer_id: "self", room_name: "A", ticket_uri: "foreign" });
  await store.getState().joinRoom({ ticketUri: "foreign", displayName: "Alice" });
  expect(store.getState().dockerServer.activeRoomId).toBeNull();
  api.lanvoxApi.joinRoom = async () => { throw new Error("join failed"); };
  await store.getState().joinDockerRoom("A");
  expect(store.getState().error).toContain("join failed");
  expect(presence).toEqual([]);
});

test("connected/global invalidations are GET-only, single flight with one trailing pass per class", async () => {
  await login(); active();
  const events = latest(); events.onConnected();
  expect(pending.map(request => request.kind)).toEqual(["rooms", "announcements", "ipv6"]);
  for (let i = 0; i < 500; i++) {
    events.onRoomsUpdated(); events.onAnnouncementsUpdated("A"); events.onIpv6AssistUpdated("A");
  }
  expect(pending).toHaveLength(3);
  for (const request of pending.slice()) request.finish();
  await flush();
  expect(pending).toHaveLength(6);
  for (const kind of ["rooms", "announcements", "ipv6"] as const) expect(calls(kind)).toHaveLength(2);
  for (const request of pending) request.finish();
  await flush();
  expect(pending).toHaveLength(6);
  events.onAnnouncementsUpdated("unrelated"); events.onIpv6AssistUpdated("unrelated");
  await flush();
  expect(pending).toHaveLength(6);
  expect(withdrawals).toBe(0);
});

test("room recovery keeps the rooms endpoint authoritative while refreshing EasyTier dispatch metadata", async () => {
  await login(); active();
  api.lanvoxApi.fetchDockerMe = async () => ({ ...session("alice"), lobbyRooms: [room("older-me-snapshot")],
    assistEasyTierNodes: ["tcp://dispatch.example:11010"], easyTierNodeGroups: [{ id: "live", name: "Live group",
      region: "test", description: "", role: "both", enabled: true, priority: 1,
      nodes: ["tcp://dispatch.example:11010"], updatedAt: 2 }] });
  latest().onConnected();
  expect(calls("rooms")).toHaveLength(1);
  calls("rooms")[0].finish([room("fresh-room")]);
  await flush();
  expect(store.getState().dockerServer.lobbyRooms.map(item => item.roomId)).toEqual(["fresh-room"]);
  expect(store.getState().dockerServer.assistEasyTierNodes).toEqual(["tcp://dispatch.example:11010"]);
  expect(store.getState().dockerServer.easyTierNodeGroups.map(item => item.id)).toEqual(["live"]);
});

test("dispatch metadata outages retain recovered rooms but authorization failure revokes the session", async () => {
  await login();
  api.lanvoxApi.fetchDockerMe = async () => { throw new api.DockerApiError("unavailable", { status: 503 }); };
  latest().onConnected(); calls("rooms")[0].finish([room("recovered")]);
  await flush();
  expect(store.getState().dockerServer.connected).toBe(true);
  expect(store.getState().dockerServer.lobbyRooms.map(item => item.roomId)).toEqual(["recovered"]);
  api.lanvoxApi.fetchDockerMe = async () => { throw new api.DockerApiError("expired", { status: 401 }); };
  latest().onRoomsUpdated(); calls("rooms")[1].finish();
  await flush();
  expect(store.getState().dockerServer.connected).toBe(false);
  expect(store.getState().dockerServer.token).toBeNull();
  expect(calls("rooms")).toHaveLength(2); // No fallback GET with the rejected token.
});

test("a replaced subscription cannot commit its late dispatch metadata even with the same account", async () => {
  await login();
  let finish!: (value: DockerServerSession) => void;
  let metadataSignal: AbortSignal | undefined;
  api.lanvoxApi.fetchDockerMe = (_url, _token, signal) => {
    metadataSignal = signal;
    return new Promise<DockerServerSession>(resolve => { finish = resolve; });
  };
  latest().onConnected(); calls("rooms")[0].finish();
  await flush();
  expect(metadataSignal?.aborted).toBe(false);
  stopEngine = store.getState().connect();
  expect(metadataSignal?.aborted).toBe(true);
  finish({ ...session("alice"), assistEasyTierNodes: ["tcp://obsolete.example:11010"] });
  await flush();
  expect(store.getState().dockerServer.assistEasyTierNodes).toEqual([]);
});

test("subscription epoch rejects old callbacks and old responses even with unchanged account stamp", async () => {
  await login(); active();
  const old = latest(); old.onConnected();
  const oldRequests = pending.slice();
  // Real connect() reopens SSE without changing account generation or token.
  stopEngine = store.getState().connect();
  expect(subscriptions[0].stopped).toBe(true);
  expect(oldRequests.every(request => request.signal.aborted)).toBe(true);
  const current = latest(); current.onConnected();
  current.onState?.("open");
  expect(pending).toHaveLength(6); // New slots do not wait for the held old GETs.
  old.onConnected(); old.onRoomsUpdated(); old.onAnnouncementsUpdated("A");
  old.onIpv6AssistUpdated("A"); old.onUnauthorized(); old.onState?.("unavailable");
  expect(pending).toHaveLength(6);
  oldRequests.find(request => request.kind === "rooms")!.finish([room("obsolete")]);
  oldRequests.find(request => request.kind === "ipv6")!.finish({ roomId: "A", helpers: [helper("obsolete")] });
  oldRequests.find(request => request.kind === "announcements")!.finish({ roomId: "A", announcements: [
    { peerId: "obsolete", payload: { obsolete: true } },
  ] });
  await flush();
  expect(store.getState().dockerServer.connected).toBe(true);
  expect(store.getState().dockerServer.lobbyRooms.map(item => item.roomId)).toEqual(["A", "B"]);
  expect(store.getState().roomIpv6Helpers).toEqual([]);
  expect(store.getState().dockerEventsState).toBe("open");
  expect(registered).toEqual([]);
});

test("old account 401 and unauthorized callback cannot revoke a newer login or block its resync", async () => {
  await login(); active();
  const old = latest(); old.onConnected();
  const oldRequests = pending.slice();
  await login("bob"); active();
  latest().onConnected();
  expect(pending).toHaveLength(6);
  expect(oldRequests.every(request => request.signal.aborted)).toBe(true);
  for (const request of oldRequests) request.fail(new api.DockerApiError("expired", { status: 401 }));
  old.onUnauthorized();
  await flush();
  expect(store.getState().dockerServer.account?.username).toBe("bob");
  expect(store.getState().dockerServer.token).toBe("token-bob");
  expect(store.getState().error).toBeNull();
  expect(pending.filter(request => request.token === "token-bob")).toHaveLength(3);
  latest().onUnauthorized(); await flush();
  expect(store.getState().dockerServer.connected).toBe(false);
  expect(store.getState().dockerServer.token).toBeNull();
});

test("room switch rejects late pools, announcements and room-scoped 401 while trailing uses the new room", async () => {
  await login(); active(); latest().onConnected();
  const old = pending.slice();
  await store.getState().joinRoom({ ticketUri: "fixture:B", displayName: "Alice" });
  expect(store.getState().dockerServer.activeRoomId).toBe("B");
  latest().onRoomsUpdated();
  old.find(request => request.kind === "rooms")!.finish();
  old.find(request => request.kind === "ipv6")!.finish({ roomId: "A", helpers: [helper("old-room")] });
  old.find(request => request.kind === "announcements")!.fail(new api.DockerApiError("old room", { status: 401 }));
  await flush();
  expect(store.getState().dockerServer.connected).toBe(true);
  expect(store.getState().roomIpv6Helpers).toEqual([]);
  expect(registered).toEqual([]);
  expect(calls("ipv6")[1].roomId).toBe("B");
  expect(calls("announcements")[1].roomId).toBe("B");
  calls("ipv6")[1].finish({ roomId: "B", helpers: [helper("new-room")] });
  calls("announcements")[1].finish({ roomId: "B", announcements: [
    { peerId: "remote", payload: { current: true } }, { peerId: "self", payload: { self: true } },
  ] });
  await flush();
  expect(store.getState().roomIpv6Helpers.map(item => item.peerId)).toEqual(["new-room"]);
  expect(registered).toEqual([[{ current: true }]]);
});

test("same room ID does not revive a response from before a room action epoch", async () => {
  await login(); active(); latest().onConnected();
  const old = pending.slice();
  // A failed/disconnected join still starts a new room-action epoch. The room
  // ID remains A, so checking only its string would incorrectly accept these.
  api.lanvoxApi.joinRoom = async () => api.emptySnapshot();
  await store.getState().joinRoom({ ticketUri: "fixture:failed", displayName: "Alice" });
  active("A");
  old.find(request => request.kind === "ipv6")!.finish({ roomId: "A", helpers: [helper("old-epoch")] });
  old.find(request => request.kind === "announcements")!.finish({ roomId: "A", announcements: [
    { peerId: "remote", payload: { obsolete: true } },
  ] });
  await flush();
  expect(store.getState().roomIpv6Helpers).toEqual([]);
  expect(registered).toEqual([]);
});

async function heldRememberedRecovery() {
  expect(await store.getState().connectDockerServer({ serverUrl: "https://store.example", username: "alice",
    password: "fixture-remembered-value", mode: "login", rememberCredentials: true })).toBe(true);
  active();
  const events = latest();
  events.onConnected();
  const oldRequests = pending.slice();
  const verified = { ...session("alice"), token: "renewed-alice" };
  let resolve!: (value: DockerServerSession) => void;
  const waiting = new Promise<DockerServerSession>(done => { resolve = done; });
  finishAutomaticLogin = () => resolve(verified);
  const activity = { attempts: 0, saves: [] as StoredDockerCredential[], deletes: 0, verified: 0,
    logouts: [] as string[], joins: 0, presenceWrites: 0 };
  api.lanvoxApi.connectDockerServer = async ({ serverUrl, username }) => {
    if (serverUrl !== "https://store.example") return { ...session(username), serverUrl };
    activity.attempts++;
    return waiting;
  };
  api.lanvoxApi.fetchDockerMe = async () => { activity.verified++; return verified; };
  api.lanvoxApi.saveDockerCredential = async value => { activity.saves.push(value); };
  api.lanvoxApi.deleteDockerCredential = async () => { activity.deletes++; };
  api.lanvoxApi.logoutDockerServer = async (_url, token) => { activity.logouts.push(token); };
  api.lanvoxApi.joinRoom = async () => { activity.joins++; return api.emptySnapshot(); };
  api.lanvoxApi.setDockerRoomPresence = async (_url, _token, roomId) => { activity.presenceWrites++; return room(roomId); };
  return { events, oldRequests, activity, release: () => resolve(verified) };
}

test("concurrent authenticated 401s revoke once, recover once, and never replay room or presence mutations", async () => {
  const recovery = await heldRememberedRecovery();
  for (const request of recovery.oldRequests) request.fail(new api.DockerApiError("restart", { status: 401 }));
  recovery.events.onUnauthorized();
  recovery.events.onUnauthorized();
  await flush();
  expect(recovery.activity.attempts).toBe(1);
  expect(subscriptions[0].stopped).toBe(true);
  expect(recovery.oldRequests.every(request => request.signal.aborted)).toBe(true);
  expect(store.getState().dockerServer.account).toBeNull();
  expect(store.getState().dockerServer.token).toBeNull();
  expect(recovery.activity.deletes).toBe(0);
  recovery.release(); await flush();
  expect(store.getState().dockerServer.token).toBe("renewed-alice");
  expect(store.getState().dockerServer.activeRoomId).toBeNull();
  expect(recovery.activity.verified).toBe(1);
  expect(recovery.activity.saves).toHaveLength(1);
  expect(recovery.activity.saves[0].schema).toBe(2);
  expect(recovery.activity.joins).toBe(0);
  expect(recovery.activity.presenceWrites).toBe(0);
  expect(withdrawals).toBe(0);
  latest().onConnected(); await flush();
  expect(pending.filter(request => request.token === "renewed-alice").map(request => request.kind)).toEqual(["rooms"]);
  // A broken/restarting service that also rejects the replacement token must
  // not create an unbounded login -> SSE 401 -> login cycle.
  latest().onUnauthorized(); await flush();
  expect(recovery.activity.attempts).toBe(1);
  expect(recovery.activity.deletes).toBe(0);
  expect(store.getState().dockerServer.connected).toBe(false);
});

test("logout during running recovery rejects the late token without me verification or vault resurrection", async () => {
  const recovery = await heldRememberedRecovery();
  recovery.events.onUnauthorized(); await flush();
  expect(recovery.activity.attempts).toBe(1);
  await store.getState().disconnectDockerServer();
  recovery.release(); await flush();
  expect(store.getState().dockerServer.connected).toBe(false);
  expect(recovery.activity.verified).toBe(0);
  expect(recovery.activity.saves).toHaveLength(0);
  expect(recovery.activity.deletes).toBe(1);
  expect(recovery.activity.logouts).toContain("renewed-alice");
});

test("changing server during running recovery fences the old login and preserves the new server session", async () => {
  const recovery = await heldRememberedRecovery();
  recovery.events.onUnauthorized(); await flush();
  expect(await store.getState().connectDockerServer({ serverUrl: "https://different.example", username: "bob",
    password: "fixture-bob-value", mode: "login" })).toBe(true);
  recovery.release(); await flush();
  expect(store.getState().dockerServer.serverUrl).toBe("https://different.example");
  expect(store.getState().dockerServer.account?.username).toBe("bob");
  expect(store.getState().dockerServer.token).toBe("token-bob");
  expect(recovery.activity.verified).toBe(0);
  expect(recovery.activity.saves).toHaveLength(1);
  expect(recovery.activity.saves[0]).toMatchObject({ schema: 1, serverUrl: "https://different.example", token: "token-bob" });
  expect(recovery.activity.logouts).toContain("renewed-alice");
});

test("a later normal TTL can recover again after sixty seconds while an immediate replacement rejection cannot loop", async () => {
  const actualNow = Date.now;
  let now = actualNow();
  Date.now = () => now;
  try {
    const recovery = await heldRememberedRecovery();
    recovery.events.onUnauthorized(); await flush();
    recovery.release(); await flush();
    expect(store.getState().dockerServer.token).toBe("renewed-alice");
    expect(recovery.activity.attempts).toBe(1);
    // Only the wall clock advances. No sleep, background retry or user login
    // drives this second recovery: a new current 401 triggers it.
    now += 60_001;
    const secondSession = { ...session("alice"), token: "second-renewed-alice" };
    api.lanvoxApi.connectDockerServer = async () => { recovery.activity.attempts++; return secondSession; };
    api.lanvoxApi.fetchDockerMe = async () => { recovery.activity.verified++; return secondSession; };
    latest().onUnauthorized(); await flush();
    expect(store.getState().dockerServer.token).toBe("second-renewed-alice");
    expect(recovery.activity.attempts).toBe(2);
    expect(recovery.activity.verified).toBe(2);
    expect(recovery.activity.saves.map(value => value.token)).toEqual(["renewed-alice", "second-renewed-alice"]);
    latest().onUnauthorized(); await flush();
    expect(recovery.activity.attempts).toBe(2);
    expect(store.getState().dockerServer.connected).toBe(false);
    expect(recovery.activity.deletes).toBe(0);
    expect(store.getState().dockerStorageStatus).toContain("60 秒内");
  } finally {
    Date.now = actualNow;
  }
});

for (const status of [0, 401]) {
  test(`a successful automatic login followed by me ${status === 401 ? "401" : "network failure"} revokes its new token`, async () => {
    const recovery = await heldRememberedRecovery();
    api.lanvoxApi.fetchDockerMe = async () => {
      recovery.activity.verified++;
      throw new api.DockerApiError("verification failed", { status, isNetworkError: status === 0 });
    };
    recovery.events.onUnauthorized(); await flush();
    recovery.release(); await flush();
    expect(recovery.activity.attempts).toBe(1);
    expect(recovery.activity.verified).toBe(1);
    expect(recovery.activity.logouts).toEqual(["renewed-alice"]);
    expect(recovery.activity.saves).toHaveLength(0);
    expect(recovery.activity.deletes).toBe(status === 401 ? 1 : 0);
    expect(store.getState().dockerServer.connected).toBe(false);
    recovery.events.onUnauthorized(); await flush();
    expect(recovery.activity.attempts).toBe(1);
  });
}
