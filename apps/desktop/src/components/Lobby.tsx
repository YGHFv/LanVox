import { useState, type FormEvent } from "react";
import {
  Check,
  ChevronDown,
  ClipboardPaste,
  Container,
  Copy,
  ExternalLink,
  Globe2,
  LogOut,
  Plus,
  RefreshCw,
  Server,
  Trash2,
  UserPlus,
  Users,
  Waypoints,
  X,
} from "lucide-react";
import { isTauri, type DockerLobbyRoom, type NetworkMode } from "../lib/lanvoxApi";
import { useLanVoxStore, usePreference } from "../store/useLanVoxStore";
import { IconButton, Select, Spinner, Tag, modeLabels } from "./ui";

const modes = [
  { id: "easytier", name: "EasyTier", hint: "P2P 主力", icon: Waypoints },
  { id: "tailscale", name: "Tailscale", hint: "tsnet", icon: Globe2 },
  { id: "docker", name: "Docker 中继", hint: "加密媒体转发", icon: Container },
] as const;

function DockerRoomRow({ room }: { room: DockerLobbyRoom }) {
  const {
    busy,
    initialized,
    dockerServer,
    joinDockerRoom,
    inviteMemberToDockerRoom,
    removeMemberFromDockerRoom,
    removeDockerRoom,
    notify,
  } = useLanVoxStore();
  const [expanded, setExpanded] = useState(false);
  const [inviteTarget, setInviteTarget] = useState("");
  const [inviteError, setInviteError] = useState("");
  const [inviteBusy, setInviteBusy] = useState(false);
  const [copied, setCopied] = useState(false);

  const onlineCount = room.members.filter((m) => m.online).length;

  async function handleInvite(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (inviteBusy) return;
    setInviteError("");
    setInviteBusy(true);
    try {
      const result = await inviteMemberToDockerRoom(room.roomId, inviteTarget);
      if (!result.ok) {
        setInviteError(result.message);
        return;
      }
      setInviteTarget("");
    } finally {
      setInviteBusy(false);
    }
  }

  async function copyRoomTicket() {
    if (!room.ticketUri) return;
    try {
      await navigator.clipboard.writeText(room.ticketUri);
      setCopied(true);
      notify(`已复制「${room.roomName}」邀请码，外部访客也可直接加入`);
      setTimeout(() => setCopied(false), 1600);
    } catch {
      notify("剪贴板不可用，请入房后在右侧网络诊断中复制邀请码");
    }
  }

  return (
    <div className="docker-room-card">
      <div className="docker-room-head">
        <div className="docker-room-title">
          <span className={`dot ${onlineCount > 0 ? "green" : ""}`} />
          <span className="lobby-row-name">{room.roomName}</span>
          <Tag tone={room.mode === "docker" ? "amber" : "neutral"}>
            {modeLabels[room.mode]}
            {room.assistedRelay && room.mode !== "docker" ? " + 辅助" : ""}
          </Tag>
        </div>

        <div className="docker-room-actions">
          <span className="mono muted room-count-text" title="在线人数 / 已记忆成员数">
            {onlineCount} 在线 · {room.members.length} 成员
          </span>
          <button
            type="button"
            className={`btn btn-subtle btn-sm ${expanded ? "is-active" : ""}`}
            onClick={() => setExpanded((v) => !v)}
            aria-expanded={expanded}
          >
            <Users size={12} /> 成员 / 邀请
          </button>
          <IconButton label="复制房间邀请码" onClick={() => void copyRoomTicket()}>
            {copied ? <Check size={13} className="text-green" /> : <Copy size={13} />}
          </IconButton>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            disabled={Boolean(busy) || !initialized}
            onClick={() => void joinDockerRoom(room.roomId)}
          >
            加入
          </button>
          <IconButton label="移除常驻房间" onClick={() => void removeDockerRoom(room.roomId)}>
            <Trash2 size={13} />
          </IconButton>
        </div>
      </div>

      {!expanded && room.members.length > 0 && (
        <div className="docker-room-preview">
          <span className="muted">记忆成员：</span>
          {room.members.slice(0, 6).map((m) => (
            <span key={m.username} className={`member-mini ${m.online ? "is-online" : ""}`}>
              <span className={`dot ${m.online ? "green" : ""}`} />
              {m.displayName}
            </span>
          ))}
          {room.members.length > 6 && <span className="muted">+{room.members.length - 6}</span>}
        </div>
      )}

      {expanded && (
        <div className="docker-room-detail">
          <div className="member-chip-list">
            {room.members.map((member) => {
              const myUsername = dockerServer.account?.username.toLowerCase();
              const isMe = Boolean(myUsername && member.username.toLowerCase() === myUsername);
              const amOwner = Boolean(
                myUsername && room.members.some((m) => m.username.toLowerCase() === myUsername && m.role === "owner"),
              );
              const canRemove = member.role !== "owner" && (amOwner || isMe);
              return (
                <span className={`member-chip ${member.online ? "is-online" : ""}`} key={member.username}>
                  <span className={`dot ${member.online ? "green" : ""}`} />
                  <strong>{member.displayName}</strong>
                  <span className="mono muted">@{member.username}</span>
                  {member.role === "owner" && <span className="self-tag">房主</span>}
                  {member.invitedBy && <span className="chip-meta">由 @{member.invitedBy} 邀请</span>}
                  {canRemove && (
                    <button
                      type="button"
                      className="member-chip-remove"
                      title={isMe ? "退出该房记忆成员" : `移出 @${member.username}`}
                      aria-label={isMe ? "退出该房记忆成员" : `移出 @${member.username}`}
                      onClick={() => void removeMemberFromDockerRoom(room.roomId, member.username)}
                    >
                      <X size={11} />
                    </button>
                  )}
                </span>
              );
            })}
          </div>

          <form className="invite-inline-form" onSubmit={(e) => void handleInvite(e)}>
            <UserPlus size={13} className="muted-icon" />
            <input
              value={inviteTarget}
              onChange={(e) => {
                setInviteTarget(e.target.value);
                if (inviteError) setInviteError("");
              }}
              placeholder="输入服务器用户名邀请加入此房（如 @alex）"
              maxLength={32}
              disabled={inviteBusy}
            />
            <button type="submit" className="btn btn-subtle btn-sm" disabled={inviteBusy}>
              {inviteBusy ? "邀请中…" : "邀请成员"}
            </button>
          </form>
          {inviteError && <p className="field-error">{inviteError}</p>}
        </div>
      )}
    </div>
  );
}

function DockerServerBar() {
  const {
    dockerServer,
    dockerBusy,
    connectDockerServer,
    disconnectDockerServer,
    refreshDockerRooms,
    createPersistentDockerRoom,
    setSettingsOpen,
  } = useLanVoxStore();
  const [open, setOpen] = useState(false);
  const [authMode, setAuthMode] = useState<"login" | "register">("login");
  const [serverUrl, setServerUrl] = usePreference("serverUrlDraft");
  const [username, setUsername] = usePreference("serverUsername");
  const [password, setPassword] = useState("");
  const [rememberCredentials, setRememberCredentials] = useState(false);
  const [validation, setValidation] = useState("");

  const [newRoomOpen, setNewRoomOpen] = useState(false);
  const [newRoomName, setNewRoomName] = usePreference("persistentRoomName");
  const [newRoomMode, setNewRoomMode] = usePreference("persistentRoomMode");
  const [newRoomError, setNewRoomError] = useState("");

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
      password,
      mode: authMode,
      rememberCredentials: authMode === "login" && rememberCredentials && isTauri,
    });
    if (ok) {
      setPassword("");
      setRememberCredentials(false);
      setOpen(false);
    }
  }

  async function submitNewRoom(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (dockerBusy) return;
    setNewRoomError("");
    const result = await createPersistentDockerRoom(newRoomName, newRoomMode);
    if (!result.ok) {
      setNewRoomError(result.message);
      return;
    }
    setNewRoomOpen(false);
  }

  if (dockerServer.connected && dockerServer.account) {
    return (
      <section className="panel server-bar is-connected" aria-label="自建 Docker 服务器">
        <div className="server-bar-head">
          <div className="server-bar-info">
            <Server size={15} className="text-green" />
            <strong>@{dockerServer.account.username}</strong>
            <span className="mono muted">{dockerServer.serverUrl}</span>
            <Tag tone={dockerServer.simulated ? "amber" : "green"}>
              {dockerServer.simulated ? "本地模拟演示" : "真实服务器 · 已同步"}
            </Tag>
          </div>
          <div className="server-bar-actions">
            {!dockerServer.simulated && (
              <>
                <a
                  href={`${dockerServer.serverUrl.replace(/\/+$/, "")}/admin`}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="btn btn-subtle btn-sm"
                  title="在浏览器中打开 Docker 服务器管理后台"
                >
                  <ExternalLink size={12} /> 管理后台
                </a>
                <button
                  type="button"
                  className="btn btn-subtle btn-sm"
                  disabled={dockerBusy}
                  onClick={() => void refreshDockerRooms()}
                >
                  {dockerBusy ? <Spinner /> : <RefreshCw size={12} />} 刷新房间
                </button>
              </>
            )}
            <button
              type="button"
              className="btn btn-subtle btn-sm"
              onClick={() => setNewRoomOpen((v) => !v)}
            >
              <Plus size={12} /> 新建常驻房
            </button>
            <button type="button" className="link-btn" onClick={() => setSettingsOpen(true, "server")}>
              协同设置
            </button>
            <button type="button" className="btn btn-subtle btn-sm" onClick={() => disconnectDockerServer()}>
              <LogOut size={12} /> 断开
            </button>
          </div>
        </div>

        <div className="server-bar-meta mono">
          <span>
            EasyTier 辅助:{" "}
            {dockerServer.autoInjectRelay && dockerServer.assistEasyTierNodes.length > 0
              ? dockerServer.easyTierNodeGroups.length > 0
                ? `${dockerServer.easyTierNodeGroups.filter((g) => g.enabled).length} 组 · ${dockerServer.assistEasyTierNodes.length} 节点`
                : dockerServer.assistEasyTierNodes[0]
              : "未启用"}
          </span>
          <span>SFU 兜底: {dockerServer.sfuFallbackEnabled ? dockerServer.sfuEndpoint || "未配置" : "关闭"}</span>
        </div>

        {newRoomOpen && (
          <form className="new-room-inline" onSubmit={(e) => void submitNewRoom(e)}>
            <input
              value={newRoomName}
              onChange={(e) => {
                setNewRoomName(e.target.value);
                if (newRoomError) setNewRoomError("");
              }}
              placeholder="输入新常驻房间名称（如：CS2 深夜车队）"
              maxLength={64}
              required
            />
            <Select
              compact
              ariaLabel="常驻房间组网模式"
              value={newRoomMode}
              options={[
                { value: "easytier", label: "EasyTier + 辅助" },
                { value: "tailscale", label: "Tailscale + 辅助" },
                { value: "docker", label: "Docker 中继" },
              ]}
              onChange={(value) => setNewRoomMode(value as NetworkMode)}
            />
            <button type="submit" className="btn btn-primary btn-sm" disabled={dockerBusy}>
              {dockerBusy ? "保存中…" : "保存房间"}
            </button>
            <button type="button" className="btn btn-subtle btn-sm" onClick={() => setNewRoomOpen(false)}>
              取消
            </button>
            {newRoomError && <p className="field-error new-room-err">{newRoomError}</p>}
          </form>
        )}

        <div className="lobby-table">
          <div className="lobby-table-head">
            <span>已保留的常驻房间（{dockerServer.lobbyRooms.length}）</span>
            <span className="muted">离开房间不销毁，记忆成员可一键回房并邀请他人</span>
          </div>
          {dockerServer.lobbyRooms.length > 0 ? (
            dockerServer.lobbyRooms.map((room) => <DockerRoomRow key={room.roomId} room={room} />)
          ) : (
            <div className="sidebar-empty">暂无常驻房间，可点击右上角「新建常驻房」或在下方创建房间自动保存。</div>
          )}
        </div>
      </section>
    );
  }

  return (
    <section className="panel server-bar" aria-label="自建 Docker 服务器">
      <div className="server-bar-head">
        <div className="server-bar-info">
          <Server size={15} className="muted-icon" />
          <strong>自建 Docker 服务器</strong>
          <span className="muted">可选 · 支持保留多个常驻房间、记忆成员、成员互邀与辅助组网</span>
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
              onClick={() => { setAuthMode("register"); setRememberCredentials(false); }}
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
                placeholder="http://127.0.0.1:19443 或 https://voice.example.com:8443"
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
          {authMode === "login" && (
            <label className="switch-row">
              <span>
                <strong>记住账号密码并自动登录</strong>
                <small>{isTauri ? "未勾选仍安全保存会话令牌；勾选后可在凭据过期或服务重启后自动重新登录。" : "浏览器环境仅保留本次会话，不能安全保存账号密码。"}</small>
              </span>
              <input
                type="checkbox"
                role="switch"
                aria-label="记住账号密码并自动登录"
                checked={rememberCredentials}
                disabled={!isTauri}
                onChange={(event) => setRememberCredentials(event.target.checked)}
              />
              <span className="switch-ui" aria-hidden="true" />
            </label>
          )}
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
  const [roomName, setRoomName] = usePreference("roomName");
  const [mode, setMode] = usePreference("networkMode");
  const [bootstrap, setBootstrap] = usePreference("bootstrap");
  const [validation, setValidation] = useState("");

  const serverEasyTierNodes =
    dockerServer.assistEasyTierNodes.length > 0
      ? dockerServer.assistEasyTierNodes
      : dockerServer.assistEasyTierRelay
        ? [dockerServer.assistEasyTierRelay]
        : [];
  const dockerRelayActive = dockerServer.connected && dockerServer.autoInjectRelay && serverEasyTierNodes.length > 0;
  const effectiveSfuAddr = dockerServer.connected ? dockerServer.relayV2Endpoint ?? "" : "";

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
              ...(dockerRelayActive ? serverEasyTierNodes : []),
              ...manualBootstrap,
            ]),
          )
        : [];
    if (bootstrapPeers.some((peer) => !/^(tcp|udp|wg|ws|wss|quic):\/\/\S+$/.test(peer))) {
      setValidation("引导节点格式如 tcp://public.easytier.top:11010");
      return;
    }
    if (mode === "docker" && !effectiveSfuAddr) {
      setValidation("请先登录已启用加密中继的自建服务器；已有房间可使用邀请码加入");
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
        <span className="muted">
          {dockerServer.connected ? "创建后自动保留为常驻房" : "No-TUN 用户态 · 免管理员"}
        </span>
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
              {dockerRelayActive && (
                <span className="mono text-green">
                  + {serverEasyTierNodes.length > 1
                    ? `${serverEasyTierNodes.length} 个服务器节点（${serverEasyTierNodes[0]} 等）`
                    : serverEasyTierNodes[0]}
                </span>
              )}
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
              ? `已关联 @${dockerServer.account?.username} 账户用于常驻房间同步。`
              : "首次连接需在浏览器完成账号授权。"}
          </div>
        )}

        {mode === "docker" && (
          <div className="inline-note">
            {effectiveSfuAddr
              ? `房间由自建服务器创建，使用加密中继 ${effectiveSfuAddr}`
              : "请先登录已启用加密中继的自建服务器，再创建房间。已有邀请码可以直接加入。"}
          </div>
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
