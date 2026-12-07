import { useEffect, useState, type FormEvent } from "react";
import { ArrowDownLeft, ArrowRight, AudioLines, Check, ChevronDown, ChevronRight, CircleHelp, ClipboardPaste, Container, Globe2, Headphones, KeyRound, Link2, LockKeyhole, LogOut, Network, Plus, Radio, Rocket, Server, ShieldCheck, Sparkles, Terminal, UserCheck, Users, Waypoints, Zap } from "lucide-react";
import { isBrowserDemo, type DockerLobbyRoom, type NetworkMode } from "../lib/lanvoxApi";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { Badge, modeLabels, Spinner } from "./ui";

const modes = [
  { id: "easytier", name: "EasyTier", subtitle: "主力 · P2P 直连", icon: Waypoints },
  { id: "tailscale", name: "Tailscale", subtitle: "tsnet · 用户态", icon: Globe2 },
  { id: "docker", name: "纯 Docker SFU", subtitle: "中心转发 · 大房", icon: Container },
] as const;

function DockerAssistBar() {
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
  const [expanded, setExpanded] = useState(false);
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
    if (!serverUrl.trim()) { setValidation("请填写自建 Docker 服务器地址。"); return; }
    if (!username.trim()) { setValidation("请填写账号用户名。"); return; }
    if (password.trim().length < 4) { setValidation("密码至少需要 4 位字符。"); return; }
    const ok = await connectDockerServer({
      serverUrl: serverUrl.trim(),
      username: username.trim(),
      password: password.trim(),
      mode: authMode,
    });
    if (ok) {
      setPassword("");
      setExpanded(false);
    }
  }

  async function quickJoin(room: DockerLobbyRoom) {
    const nickname = displayName.trim() || dockerServer.account?.displayName || "Player One";
    await joinRoom({ ticketUri: room.ticketUri, displayName: nickname });
  }

  if (dockerServer.connected && dockerServer.account) {
    return <section className="docker-assist-card is-connected" aria-label="自建 Docker 协同服务器">
      <div className="docker-assist-top">
        <div className="docker-assist-identity">
          <span className="card-icon docker-icon"><Server size={18} /></span>
          <div>
            <div className="docker-assist-title-row">
              <strong>自建 Docker 协同服</strong>
              <Badge tone="green"><UserCheck size={10} /> @{dockerServer.account.username}</Badge>
              <Badge tone="violet">与 EasyTier / Tailscale 共存</Badge>
            </div>
            <p className="mono">{dockerServer.serverUrl} · {dockerServer.autoInjectRelay ? `私有中继 ${dockerServer.assistEasyTierRelay}` : "仅账户同步"}{dockerServer.sfuFallbackEnabled && dockerServer.sfuEndpoint ? ` · SFU 兜底 ${dockerServer.sfuEndpoint}` : ""}</p>
          </div>
        </div>
        <div className="docker-assist-actions">
          <button type="button" className="text-button" onClick={() => setSettingsOpen(true, "server")}>协同配置</button>
          <button type="button" className="button button-sm button-stage" onClick={() => disconnectDockerServer()}><LogOut size={12} /> 断开账户</button>
        </div>
      </div>
      {dockerServer.lobbyRooms.length > 0 && <div className="docker-lobby-strip">
        <div className="docker-lobby-head">
          <span><Users size={12} /> 服务器频道大厅 · 免贴邀请码一键入房</span>
          <small>{dockerServer.simulated ? "演示目录 · 接入 lanvox-server API 后实时同步" : "实时同步"}</small>
        </div>
        <div className="docker-lobby-grid">
          {dockerServer.lobbyRooms.map((room) => <div className="docker-lobby-room" key={room.roomId}>
            <div className="docker-lobby-room-meta">
              <strong>{room.roomName}</strong>
              <div>
                <Badge tone={room.mode === "docker" ? "amber" : "violet"}>{modeLabels[room.mode]}{room.assistedRelay && room.mode !== "docker" ? " + Docker 辅助" : ""}</Badge>
                <span className="mono">{room.memberCount}/{room.maxMembers} 人 · 房主 {room.hostName}</span>
              </div>
            </div>
            <button type="button" className="button button-sm button-primary" disabled={Boolean(busy) || !initialized} onClick={() => void quickJoin(room)}>
              一键加入 <ArrowRight size={12} />
            </button>
          </div>)}
        </div>
      </div>}
    </section>;
  }

  return <section className={`docker-assist-card ${expanded ? "is-expanded" : ""}`} aria-label="自建 Docker 协同服务器">
    <div className="docker-assist-top">
      <div className="docker-assist-identity">
        <span className="card-icon docker-icon"><Container size={19} /></span>
        <div>
          <div className="docker-assist-title-row">
            <strong>挂载自建 Docker 协同服务器</strong>
            <Badge tone="violet">可选 · 共存模式</Badge>
          </div>
          <p>负责账户登录、公会频道大厅与 EasyTier / Tailscale 辅助中继，也可在打洞失败时兜底 SFU；不挂载照常使用零服务器直连。</p>
        </div>
      </div>
      <button type="button" className="button button-sm button-stage" onClick={() => setExpanded((value) => !value)}>
        <KeyRound size={13} /> {expanded ? "收起登录面板" : "登录 / 挂载服务器"} <ChevronDown size={13} className={expanded ? "rotate-180" : ""} />
      </button>
    </div>
    {expanded && <form className="docker-auth-form" onSubmit={(event) => void submitAuth(event)}>
      <div className="docker-auth-tabs" role="tablist" aria-label="服务器认证方式">
        <button type="button" role="tab" aria-selected={authMode === "login"} className={authMode === "login" ? "active" : ""} onClick={() => setAuthMode("login")}>登录已有账户</button>
        <button type="button" role="tab" aria-selected={authMode === "register"} className={authMode === "register" ? "active" : ""} onClick={() => setAuthMode("register")}>注册新账户</button>
      </div>
      <div className="docker-auth-fields">
        <label className="field">服务器地址<input value={serverUrl} onChange={(event) => setServerUrl(event.target.value)} placeholder="https://voice.myguild.gg:8443" spellCheck={false} required /></label>
        <label className="field">用户名<input value={username} onChange={(event) => setUsername(event.target.value)} placeholder="你的公会账号" maxLength={32} required /></label>
        <label className="field">密码<input type="password" value={password} onChange={(event) => setPassword(event.target.value)} placeholder="至少 4 位密码" required /></label>
      </div>
      {validation && <p className="field-error" role="alert">{validation}</p>}
      <div className="docker-auth-footer">
        <span><ShieldCheck size={12} /> 挂载后不影响下方自由切换 EasyTier / Tailscale P2P 直连</span>
        <button type="submit" className="button button-sm button-primary" disabled={dockerBusy}>
          {dockerBusy ? <><Spinner /> 正在认证…</> : <>{authMode === "login" ? "登录并挂载辅助组网" : "注册并挂载辅助组网"} <ArrowRight size={13} /></>}
        </button>
      </div>
    </form>}
  </section>;
}

function CreateRoomCard() {
  const { displayName, setDisplayName, dockerServer, createRoom, busy, initialized } = useLanVoxStore();
  const [roomName, setRoomName] = useState("周五开黑房");
  const [mode, setMode] = useState<NetworkMode>("easytier");
  const [bootstrap, setBootstrap] = useState("tcp://public.easytier.top:11010");
  const [sfuAddr, setSfuAddr] = useState("");
  const [validation, setValidation] = useState("");
  const dockerRelayActive = dockerServer.connected && dockerServer.autoInjectRelay && Boolean(dockerServer.assistEasyTierRelay);
  const effectiveSfuAddr = sfuAddr.trim() || (dockerServer.connected ? dockerServer.sfuEndpoint ?? "" : "");

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setValidation("");
    if (!roomName.trim() || !displayName.trim()) { setValidation("请填写房间名称和你的昵称。"); return; }
    const manualBootstrap = mode === "easytier" ? bootstrap.split(/[\n,，]+/).map((value) => value.trim()).filter(Boolean) : [];
    const bootstrapPeers = mode === "easytier"
      ? Array.from(new Set([...(dockerRelayActive && dockerServer.assistEasyTierRelay ? [dockerServer.assistEasyTierRelay] : []), ...manualBootstrap]))
      : [];
    if (bootstrapPeers.some((peer) => !/^(tcp|udp|ws|wss|quic):\/\/\S+$/.test(peer))) {
      setValidation("引导节点需包含协议，如 tcp://public.easytier.top:11010。每行一个地址。"); return;
    }
    if (mode === "docker" && !effectiveSfuAddr) { setValidation("请填写你的 Docker SFU 地址，或先在上方挂载自建 Docker 服务器。"); return; }
    const resolvedSfu = mode === "docker"
      ? effectiveSfuAddr
      : (dockerServer.connected && dockerServer.sfuFallbackEnabled ? dockerServer.sfuEndpoint : null);
    await createRoom({ roomName: roomName.trim(), mode, displayName: displayName.trim(), bootstrapPeers, sfuAddr: resolvedSfu });
  }
  return <form className="connect-card create-card" onSubmit={(event) => void submit(event)}>
    <div className="connect-card-heading"><span className="card-icon violet"><Plus size={21} /></span><div><h2>创建房间</h2><p>发起你的下一场精彩对局</p></div><Badge tone="violet">HOST</Badge></div>
    <fieldset disabled={Boolean(busy) || !initialized}>
      <div className="field-grid"><label className="field">房间名称<input value={roomName} onChange={(event) => setRoomName(event.target.value)} placeholder="给小队起个名字" maxLength={64} required autoComplete="off" /></label><label className="field">你的昵称<input value={displayName} onChange={(event) => setDisplayName(event.target.value)} maxLength={32} required placeholder="队友怎么称呼你" autoComplete="nickname" /></label></div>
      <div className="field-label-row"><span>组网数据面内核</span><span className="muted">{dockerServer.connected ? "已与 Docker 协同服共存" : "零服务器直连或配合 Docker"}</span></div>
      <div className="mode-picker" role="radiogroup" aria-label="组网数据面内核">{modes.map(({ id, name, subtitle, icon: Icon }) => <button type="button" key={id} role="radio" aria-checked={mode === id} className={`mode-option ${mode === id ? "selected" : ""}`} onClick={() => setMode(id)}><span className="mode-option-top"><Icon size={17} />{mode === id && <span className="mode-check"><Check size={9} /></span>}</span><strong>{name}</strong><small>{subtitle}</small></button>)}</div>
      {dockerServer.connected && mode !== "docker" && <div className="coexist-pill"><Server size={14} /><p><strong>Docker 账户与辅助组网已共存</strong><span>{mode === "easytier" ? `自动优先附加私有中继 ${dockerServer.assistEasyTierRelay ?? "—"}，房间同步至大厅${dockerServer.sfuFallbackEnabled ? "，支持按需 SFU 兜底" : ""}。` : `同步 @${dockerServer.account?.username} 账户身份与 Headscale/房间大厅，无需手动传邀请码。`}</span></p></div>}
      {mode === "easytier" && <label className="field bootstrap-field"><span>EasyTier 引导节点 <Badge>{dockerRelayActive ? "已附私有中继" : "可选"}</Badge></span><textarea rows={2} value={bootstrap} onChange={(event) => setBootstrap(event.target.value)} spellCheck={false} placeholder="tcp://public.easytier.top:11010" aria-describedby="bootstrap-hint" /><small id="bootstrap-hint">{dockerRelayActive ? `启动时将自动优先附加自建 Docker 私有中继（${dockerServer.assistEasyTierRelay}），下方地址作为备用。` : "每行一个地址。留空可用于本地直连，不连接公共节点。"}</small></label>}
      {mode === "tailscale" && <div className="mode-note"><Globe2 size={19} /><p><strong>Tailscale 用户态组网</strong><span>使用 tsnet 内核。{dockerServer.connected ? `已绑定自建 Docker 账户（@${dockerServer.account?.username}）协助房间发现。` : "原生端连接时可能需要在浏览器中完成账户授权。"}</span></p></div>}
      {mode === "docker" && <label className="field bootstrap-field"><span>Docker SFU 地址 <Badge tone="amber">{dockerServer.connected ? "已自动关联" : "自托管"}</Badge></span><input value={sfuAddr} onChange={(event) => setSfuAddr(event.target.value)} placeholder={dockerServer.sfuEndpoint ?? "192.168.1.20:5000"} required={!dockerServer.connected} spellCheck={false} /><small>{dockerServer.connected && !sfuAddr ? `留空将自动复用已登录 Docker 服务器的 SFU 端点（${dockerServer.sfuEndpoint}）。` : "填写你已部署的 SFU 服务端点，确保所有队友均可访问。"}</small></label>}
      {validation && <p className="field-error" role="alert">{validation}</p>}
      <button type="submit" className="button button-primary button-full">{busy === "create" ? <><Spinner /> 正在启动组网…</> : <><Rocket size={16} /> {dockerServer.connected ? "创建并同步到服务器大厅" : "创建并启动组网"} <ArrowRight size={16} className="ml-auto" /></>}</button>
    </fieldset>
    <p className="card-footnote"><ShieldCheck size={12} /> 默认 No-TUN · 免管理员权限 · 不修改系统路由</p>
  </form>;
}

function JoinRoomCard() {
  const { displayName, setDisplayName, joinRoom, busy, initialized } = useLanVoxStore();
  const [ticketUri, setTicketUri] = useState("");
  const [validation, setValidation] = useState("");
  const notify = useLanVoxStore((state) => state.notify);
  async function paste() {
    try { setTicketUri((await navigator.clipboard.readText()).trim()); setValidation(""); }
    catch { notify("无法读取剪贴板，请使用 Ctrl+V 粘贴邀请码。"); }
  }
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setValidation("");
    if (!/^lanvox:\/\/v1\/\S+$/.test(ticketUri.trim())) { setValidation("请输入完整的 lanvox://v1/… 邀请码。"); return; }
    if (!displayName.trim()) { setValidation("先告诉队友你的昵称。"); return; }
    await joinRoom({ ticketUri: ticketUri.trim(), displayName: displayName.trim() });
  }
  return <form className="connect-card join-card" onSubmit={(event) => void submit(event)}>
    <div className="connect-card-heading"><span className="card-icon teal"><Link2 size={21} /></span><div><h2>通过邀请码加入</h2><p>你的队友，已经在等你</p></div><Badge>JOIN</Badge></div>
    <fieldset disabled={Boolean(busy) || !initialized}>
      <div className="field"><div className="field-label-row"><label htmlFor="join-ticket">房间邀请码</label><button type="button" className="text-button" onClick={() => void paste()}><ClipboardPaste size={12} /> 粘贴</button></div><textarea id="join-ticket" className="ticket-input" value={ticketUri} onChange={(event) => setTicketUri(event.target.value)} rows={4} placeholder="lanvox://v1/…" required spellCheck={false} aria-describedby="ticket-hint" /><small id="ticket-hint">邀请码包含房间连接信息，请仅分享给信任的队友。</small></div>
      <label className="field">你的昵称<input value={displayName} onChange={(event) => setDisplayName(event.target.value)} maxLength={32} required placeholder="队友怎么称呼你" autoComplete="nickname" /></label>
      {validation && <p className="field-error" role="alert">{validation}</p>}
      <button type="submit" className="button button-join button-full">{busy === "join" ? <><Spinner /> 正在连接房间…</> : <><ArrowDownLeft size={16} /> 加入房间 <ArrowRight size={16} className="ml-auto" /></>}</button>
    </fieldset>
    <div className="join-info"><LockKeyhole size={16} /><p>同一张邀请码，同一个游戏空间。<br /><span>无需手动配置虚拟 IP，连接后自动发现队友。</span></p></div>
  </form>;
}

function LobbyGuide() {
  const openSettings = useLanVoxStore((state) => state.setSettingsOpen);
  return <aside className="lobby-guide">
    <div className="guide-heading"><span className="eyebrow">GOOD TO KNOW</span><CircleHelp size={15} /></div>
    <h3>从集合到开黑<br />只需要三步。</h3>
    <ol className="guide-steps"><li><span>01</span><div><strong>建立游戏空间</strong><p>创建新房间，或粘贴队友发来的邀请码。</p></div></li><li><span>02</span><div><strong>连接你的队友</strong><p>自动分配虚拟 IP，实时发现节点与直连路径。</p></div></li><li><span>03</span><div><strong>打开麦克风，出发</strong><p>语音与 AI 降噪触手可及，把注意力留给游戏。</p></div></li></ol>
    <div className="guide-divider" />
    <div className="guide-feature"><span><ShieldCheck size={16} /></span><div><strong>你的系统，保持原样</strong><p>No-TUN 用户态运行，不需要管理员权限。</p></div></div>
    <div className="guide-feature"><span><Terminal size={16} /></span><div><strong>网络状态，不再盲猜</strong><p>节点、RTT 与引擎日志，连接后尽收眼底。</p></div></div>
    <div className="guide-feature"><span><Headphones size={16} /></span><div><strong>干净的声音，清晰的指令</strong><p>一键切换 RNNoise 与 DeepFilterNet3。</p></div></div>
    <button type="button" className="guide-link" onClick={() => openSettings(true)}>检查音频与安全设置 <ChevronRight size={14} /></button>
    <div className="guide-bottom"><span className="status-dot live" /><span>{isBrowserDemo ? "浏览器沙盒 · 无真实网络连接" : "原生桌面 · Tauri v2"}</span></div>
  </aside>;
}

export function Lobby() {
  return <div className="lobby-layout">
    <main className="lobby-main">
      <section className="lobby-hero"><div className="hero-copy"><div className="eyebrow"><span /> YOUR NEXT SESSION STARTS HERE</div><h1>你的队友，<br /><span>近在局域网。</span></h1><p>一个邀请码，连接你和整个小队。<br />低延迟语音、自由组网，为每一场并肩而战。</p><div className="hero-tags"><span><Zap size={12} /> 为低延迟而生</span><span><ShieldCheck size={12} /> 零权限组网</span><span><AudioLines size={12} /> AI 语音降噪</span></div></div><div className="hero-art" aria-hidden="true"><div className="orbital orbit-one" /><div className="orbital orbit-two" /><div className="orbital orbit-three" /><div className="hero-node node-a"><Headphones size={18} /></div><div className="hero-node node-b"><Network size={18} /></div><div className="hero-core"><Radio size={40} /><span>CONNECTED BY PLAY</span></div><div className="hero-signal"><i /><i /><i /><i /><i /></div><span className="art-caption">LESS DISTANCE. MORE GAME.</span></div></section>
      {isBrowserDemo && <div className="demo-banner"><Sparkles size={15} /><p><strong>浏览器交互演示</strong><span>创建房间即可体验模拟节点、实时 RTT 和引擎日志；真实组网请使用桌面端。</span></p><Badge tone="violet">SANDBOX</Badge></div>}
      <DockerAssistBar />
      <div className="lobby-section-heading"><h2>让小队集合</h2><span>选择一种方式，马上开始</span></div>
      <div className="connect-grid"><CreateRoomCard /><JoinRoomCard /></div>
      <div className="lobby-bottom"><span><LockKeyhole size={12} /> 连接仅由你发起，邀请码仅与队友分享。</span><span>BUILT FOR YOUR SQUAD <span className="text-violet">/</span> LANVOX</span></div>
    </main>
    <LobbyGuide />
  </div>;
}
