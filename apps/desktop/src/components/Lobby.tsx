import { useEffect, useState, type FormEvent } from "react";
import { ChevronDown, ClipboardPaste, Container, Globe2, LogOut, Server, Waypoints } from "lucide-react";
import { type DockerLobbyRoom, type NetworkMode } from "../lib/lanvoxApi";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { Spinner, Tag, modeLabels } from "./ui";

const modes = [
  { id: "easytier", name: "EasyTier", hint: "P2P 主力", icon: Waypoints },
  { id: "tailscale", name: "Tailscale", hint: "tsnet", icon: Globe2 },
  { id: "docker", name: "纯 Docker SFU", hint: "中心转发", icon: Container },
] as const;

function DockerServerBar() {
  const {
    dockerServer,
    dockerBusy,
    displayName,
    busy,
    initialized,
    connectDockerServer,
    disconnectDockerServer,
    joinRoom,
    setSettingsOpen,
  } = useLanVoxStore();
  const [open, setOpen] = useState(false);
  const [authMode, setAuthMode] = useState<"login" | "register">("login");
  const [serverUrl, setServerUrl] = useState(dockerServer.serverUrl);
  const [username, setUsername] = useState(dockerServer.account?.username ?? "");
  const [password, setPassword] = useState("");
  const [validation, setValidation] = useState("");

  useEffect(() => {
    setServerUrl(dockerServer.serverUrl);
  }, [dockerServer.serverUrl]);

  async function submitAuth(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setValidation("");
    if (!serverUrl.trim()) {
      setValidation("请输入自建 Docker 服务器地址");
      return;
    }
    if (!username.trim()) {
      setValidation("请输入用户名");
      return;
    }
    if (password.trim().length < 4) {
      setValidation("密码至少 4 位");
      return;
    }
    const ok = await connectDockerServer({
      serverUrl: serverUrl.trim(),
      username: username.trim(),
      password: password.trim(),
      mode: authMode,
    });
    if (ok) {
      setPassword("");
      setOpen(false);
    }
  }

  async function quickJoin(room: DockerLobbyRoom) {
    const nickname = displayName.trim() || dockerServer.account?.displayName || "Player One";
    await joinRoom({ ticketUri: room.ticketUri, displayName: nickname });
  }

  if (dockerServer.connected && dockerServer.account) {
    return (
      <section className="panel server-bar is-connected" aria-label="自建 Docker 服务器">
        <div className="server-bar-head">
          <div className="server-bar-info">
            <Server size={15} className="text-green" />
            <strong>@{dockerServer.account.username}</strong>
            <span className="mono muted">{dockerServer.serverUrl}</span>
            <Tag tone="green">与 EasyTier / Tailscale 共存</Tag>
          </div>
          <div className="server-bar-actions">
            <button type="button" className="link-btn" onClick={() => setSettingsOpen(true, "server")}>
              协同设置
            </button>
            <button type="button" className="btn btn-subtle btn-sm" onClick={() => disconnectDockerServer()}>
              <LogOut size={12} /> 断开
            </button>
          </div>
        </div>

        <div className="server-bar-meta mono">
          <span>私有中继: {dockerServer.autoInjectRelay ? dockerServer.assistEasyTierRelay : "未启用"}</span>
          <span>SFU 兜底: {dockerServer.sfuFallbackEnabled ? dockerServer.sfuEndpoint : "关闭"}</span>
        </div>

        {dockerServer.lobbyRooms.length > 0 && (
          <div className="lobby-table">
            <div className="lobby-table-head">
              <span>服务器房间列表</span>
              <span className="muted">免邀请码直接加入</span>
            </div>
            {dockerServer.lobbyRooms.map((room) => (
              <div className="lobby-row" key={room.roomId}>
                <span className="lobby-row-name">{room.roomName}</span>
                <Tag tone={room.mode === "docker" ? "amber" : "neutral"}>
                  {modeLabels[room.mode]}
                  {room.assistedRelay && room.mode !== "docker" ? " + 辅助" : ""}
                </Tag>
                <span className="mono muted">
                  {room.memberCount}/{room.maxMembers} · {room.hostName}
                </span>
                <button
                  type="button"
                  className="btn btn-subtle btn-sm"
                  disabled={Boolean(busy) || !initialized}
                  onClick={() => void quickJoin(room)}
                >
                  加入
                </button>
              </div>
            ))}
          </div>
        )}
      </section>
    );
  }

  return (
    <section className="panel server-bar" aria-label="自建 Docker 服务器">
      <div className="server-bar-head">
        <div className="server-bar-info">
          <Server size={15} className="muted-icon" />
          <strong>自建 Docker 服务器</strong>
          <span className="muted">可选 · 负责账户登录、房间目录与 EasyTier / Tailscale 辅助组网</span>
        </div>
        <button type="button" className="btn btn-subtle btn-sm" onClick={() => setOpen((v) => !v)}>
          {open ? "收起" : "登录 / 挂载"} <ChevronDown size={13} className={open ? "rotate-180" : ""} />
        </button>
      </div>

      {open && (
        <form className="server-auth-form" onSubmit={(event) => void submitAuth(event)}>
          <div className="seg-control seg-inline" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={authMode === "login"}
              className={authMode === "login" ? "is-active" : ""}
              onClick={() => setAuthMode("login")}
            >
              登录
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={authMode === "register"}
              className={authMode === "register" ? "is-active" : ""}
              onClick={() => setAuthMode("register")}
            >
              注册
            </button>
          </div>
          <div className="server-auth-grid">
            <label className="field">
              <span>服务器地址</span>
              <input
                value={serverUrl}
                onChange={(event) => setServerUrl(event.target.value)}
                placeholder="https://voice.example.com:8443"
                spellCheck={false}
                required
              />
            </label>
            <label className="field">
              <span>用户名</span>
              <input
                value={username}
                onChange={(event) => setUsername(event.target.value)}
                placeholder="账号名"
                maxLength={32}
                required
              />
            </label>
            <label className="field">
              <span>密码</span>
              <input
                type="password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                placeholder="至少 4 位"
                required
              />
            </label>
          </div>
          {validation && <p className="field-error">{validation}</p>}
          <div className="server-auth-foot">
            <span className="muted">挂载后不影响下方继续使用 EasyTier 或 Tailscale 直连</span>
            <button type="submit" className="btn btn-primary btn-sm" disabled={dockerBusy}>
              {dockerBusy ? (
                <>
                  <Spinner /> 连接中…
                </>
              ) : authMode === "login" ? (
                "登录并挂载"
              ) : (
                "注册并挂载"
              )}
            </button>
          </div>
        </form>
      )}
    </section>
  );
}

function CreateRoomPanel() {
  const { displayName, setDisplayName, dockerServer, createRoom, busy, initialized } = useLanVoxStore();
  const [roomName, setRoomName] = useState("开黑语音房");
  const [mode, setMode] = useState<NetworkMode>("easytier");
  const [bootstrap, setBootstrap] = useState("tcp://public.easytier.top:11010");
  const [sfuAddr, setSfuAddr] = useState("");
  const [validation, setValidation] = useState("");

  const dockerRelayActive = dockerServer.connected && dockerServer.autoInjectRelay && Boolean(dockerServer.assistEasyTierRelay);
  const effectiveSfuAddr = sfuAddr.trim() || (dockerServer.connected ? dockerServer.sfuEndpoint ?? "" : "");

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setValidation("");
    if (!roomName.trim() || !displayName.trim()) {
      setValidation("请填写房间名称和昵称");
      return;
    }
    const manualBootstrap =
      mode === "easytier"
        ? bootstrap
            .split(/[\n,，]+/)
            .map((v) => v.trim())
            .filter(Boolean)
        : [];
    const bootstrapPeers =
      mode === "easytier"
        ? Array.from(
            new Set([
              ...(dockerRelayActive && dockerServer.assistEasyTierRelay ? [dockerServer.assistEasyTierRelay] : []),
              ...manualBootstrap,
            ]),
          )
        : [];
    if (bootstrapPeers.some((peer) => !/^(tcp|udp|ws|wss|quic):\/\/\S+$/.test(peer))) {
      setValidation("引导节点格式如 tcp://public.easytier.top:11010");
      return;
    }
    if (mode === "docker" && !effectiveSfuAddr) {
      setValidation("请填写 Docker SFU 地址，或先挂载自建 Docker 服务器");
      return;
    }
    const resolvedSfu =
      mode === "docker"
        ? effectiveSfuAddr
        : dockerServer.connected && dockerServer.sfuFallbackEnabled
          ? dockerServer.sfuEndpoint
          : null;
    await createRoom({
      roomName: roomName.trim(),
      mode,
      displayName: displayName.trim(),
      bootstrapPeers,
      sfuAddr: resolvedSfu,
    });
  }

  return (
    <form className="panel form-panel" onSubmit={(event) => void submit(event)}>
      <div className="panel-head">
        <h2>创建房间</h2>
        <span className="muted">No-TUN 用户态 · 免管理员</span>
      </div>

      <fieldset disabled={Boolean(busy) || !initialized} className="form-body">
        <div className="field-row-2">
          <label className="field">
            <span>房间名称</span>
            <input
              value={roomName}
              onChange={(event) => setRoomName(event.target.value)}
              placeholder="房间名称"
              maxLength={64}
              required
            />
          </label>
          <label className="field">
            <span>昵称</span>
            <input
              value={displayName}
              onChange={(event) => setDisplayName(event.target.value)}
              placeholder="显示昵称"
              maxLength={32}
              required
            />
          </label>
        </div>

        <div className="field">
          <div className="field-head">
            <span>组网内核</span>
            {dockerServer.connected && <span className="text-green">已叠加 Docker 辅助</span>}
          </div>
          <div className="seg-control seg-3" role="radiogroup" aria-label="组网内核">
            {modes.map(({ id, name, hint, icon: Icon }) => (
              <button
                type="button"
                key={id}
                role="radio"
                aria-checked={mode === id}
                className={mode === id ? "is-active" : ""}
                onClick={() => setMode(id)}
              >
                <Icon size={14} />
                <span>{name}</span>
                <small>{hint}</small>
              </button>
            ))}
          </div>
        </div>

        {mode === "easytier" && (
          <label className="field">
            <div className="field-head">
              <span>引导节点（可选）</span>
              {dockerRelayActive && <span className="mono text-green">+ {dockerServer.assistEasyTierRelay}</span>}
            </div>
            <textarea
              rows={2}
              value={bootstrap}
              onChange={(event) => setBootstrap(event.target.value)}
              spellCheck={false}
              placeholder="tcp://public.easytier.top:11010（留空则仅本机监听）"
            />
          </label>
        )}

        {mode === "tailscale" && (
          <div className="inline-note">
            使用 tsnet 用户态栈，不安装系统驱动。
            {dockerServer.connected
              ? `已关联 @${dockerServer.account?.username} 账户用于房间同步。`
              : "首次连接需在浏览器完成账号授权。"}
          </div>
        )}

        {mode === "docker" && (
          <label className="field">
            <span>SFU 地址</span>
            <input
              value={sfuAddr}
              onChange={(event) => setSfuAddr(event.target.value)}
              placeholder={dockerServer.sfuEndpoint ?? "192.168.1.20:5000"}
              required={!dockerServer.connected}
              spellCheck={false}
            />
            {dockerServer.connected && !sfuAddr && (
              <small className="muted">留空将使用已挂载服务器的 {dockerServer.sfuEndpoint}</small>
            )}
          </label>
        )}

        {validation && <p className="field-error">{validation}</p>}

        <div className="form-foot">
          <button type="submit" className="btn btn-primary btn-full">
            {busy === "create" ? (
              <>
                <Spinner /> 正在启动…
              </>
            ) : (
              "创建房间"
            )}
          </button>
        </div>
      </fieldset>
    </form>
  );
}

function JoinRoomPanel() {
  const { displayName, setDisplayName, joinRoom, busy, initialized, notify } = useLanVoxStore();
  const [ticketUri, setTicketUri] = useState("");
  const [validation, setValidation] = useState("");

  async function paste() {
    try {
      setTicketUri((await navigator.clipboard.readText()).trim());
      setValidation("");
    } catch {
      notify("无法读取剪贴板，请按 Ctrl+V 粘贴");
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setValidation("");
    if (!/^lanvox:\/\/v1\/\S+$/.test(ticketUri.trim())) {
      setValidation("请输入以 lanvox://v1/ 开头的邀请码");
      return;
    }
    if (!displayName.trim()) {
      setValidation("请填写昵称");
      return;
    }
    await joinRoom({ ticketUri: ticketUri.trim(), displayName: displayName.trim() });
  }

  return (
    <form className="panel form-panel" onSubmit={(event) => void submit(event)}>
      <div className="panel-head">
        <h2>通过邀请码加入</h2>
        <span className="muted">自动识别组网模式</span>
      </div>

      <fieldset disabled={Boolean(busy) || !initialized} className="form-body">
        <label className="field">
          <div className="field-head">
            <span>房间邀请码</span>
            <button type="button" className="link-btn" onClick={() => void paste()}>
              <ClipboardPaste size={12} /> 粘贴
            </button>
          </div>
          <textarea
            className="mono"
            rows={4}
            value={ticketUri}
            onChange={(event) => setTicketUri(event.target.value)}
            placeholder="lanvox://v1/..."
            spellCheck={false}
            required
          />
        </label>

        <label className="field">
          <span>昵称</span>
          <input
            value={displayName}
            onChange={(event) => setDisplayName(event.target.value)}
            placeholder="显示昵称"
            maxLength={32}
            required
          />
        </label>

        {validation && <p className="field-error">{validation}</p>}

        <div className="form-foot">
          <button type="submit" className="btn btn-subtle btn-full">
            {busy === "join" ? (
              <>
                <Spinner /> 正在连接…
              </>
            ) : (
              "加入房间"
            )}
          </button>
        </div>
      </fieldset>
    </form>
  );
}

export function Lobby() {
  return (
    <main className="lobby-view">
      <div className="lobby-container">
        <DockerServerBar />
        <div className="lobby-grid">
          <CreateRoomPanel />
          <JoinRoomPanel />
        </div>
      </div>
    </main>
  );
}
