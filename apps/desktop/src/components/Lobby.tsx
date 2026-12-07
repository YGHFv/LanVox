import { useState, type FormEvent } from "react";
import { ArrowDownLeft, ArrowRight, AudioLines, Check, ChevronRight, CircleHelp, ClipboardPaste, Container, Globe2, Headphones, Link2, LockKeyhole, Network, Plus, Radio, Rocket, ShieldCheck, Sparkles, Terminal, Waypoints, Zap } from "lucide-react";
import { isBrowserDemo, type NetworkMode } from "../lib/lanvoxApi";
import { useLanVoxStore } from "../store/useLanVoxStore";
import { Badge, Spinner } from "./ui";

const modes = [
  { id: "easytier", name: "EasyTier", subtitle: "主力 · P2P 直连", icon: Waypoints },
  { id: "tailscale", name: "Tailscale", subtitle: "tsnet · 用户态", icon: Globe2 },
  { id: "docker", name: "Docker SFU", subtitle: "自托管 · 中心转发", icon: Container },
] as const;

function CreateRoomCard() {
  const { displayName, setDisplayName, createRoom, busy, initialized } = useLanVoxStore();
  const [roomName, setRoomName] = useState("周五开黑房");
  const [mode, setMode] = useState<NetworkMode>("easytier");
  const [bootstrap, setBootstrap] = useState("tcp://public.easytier.top:11010");
  const [sfuAddr, setSfuAddr] = useState("");
  const [validation, setValidation] = useState("");
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setValidation("");
    if (!roomName.trim() || !displayName.trim()) { setValidation("请填写房间名称和你的昵称。"); return; }
    const bootstrapPeers = mode === "easytier" ? bootstrap.split(/[\n,，]+/).map((value) => value.trim()).filter(Boolean) : [];
    if (bootstrapPeers.some((peer) => !/^(tcp|udp|ws|wss|quic):\/\/\S+$/.test(peer))) {
      setValidation("引导节点需包含协议，如 tcp://public.easytier.top:11010。每行一个地址。"); return;
    }
    if (mode === "docker" && !sfuAddr.trim()) { setValidation("请填写你的 Docker SFU 地址。"); return; }
    await createRoom({ roomName: roomName.trim(), mode, displayName: displayName.trim(), bootstrapPeers, sfuAddr: mode === "docker" ? sfuAddr.trim() : null });
  }
  return <form className="connect-card create-card" onSubmit={(event) => void submit(event)}>
    <div className="connect-card-heading"><span className="card-icon violet"><Plus size={21} /></span><div><h2>创建房间</h2><p>发起你的下一场精彩对局</p></div><Badge tone="violet">HOST</Badge></div>
    <fieldset disabled={Boolean(busy) || !initialized}>
      <div className="field-grid"><label className="field">房间名称<input value={roomName} onChange={(event) => setRoomName(event.target.value)} placeholder="给小队起个名字" maxLength={64} required autoComplete="off" /></label><label className="field">你的昵称<input value={displayName} onChange={(event) => setDisplayName(event.target.value)} maxLength={32} required placeholder="队友怎么称呼你" autoComplete="nickname" /></label></div>
      <div className="field-label-row"><span>组网内核</span><span className="muted">三种方式，自由选择</span></div>
      <div className="mode-picker" role="radiogroup" aria-label="组网内核">{modes.map(({ id, name, subtitle, icon: Icon }) => <button type="button" key={id} role="radio" aria-checked={mode === id} className={`mode-option ${mode === id ? "selected" : ""}`} onClick={() => setMode(id)}><span className="mode-option-top"><Icon size={17} />{mode === id && <span className="mode-check"><Check size={9} /></span>}</span><strong>{name}</strong><small>{subtitle}</small></button>)}</div>
      {mode === "easytier" && <label className="field bootstrap-field"><span>EasyTier 引导节点 <Badge>可选</Badge></span><textarea rows={2} value={bootstrap} onChange={(event) => setBootstrap(event.target.value)} spellCheck={false} placeholder="tcp://public.easytier.top:11010" aria-describedby="bootstrap-hint" /><small id="bootstrap-hint">每行一个地址。留空可用于本地直连，不连接公共节点。</small></label>}
      {mode === "tailscale" && <div className="mode-note"><Globe2 size={19} /><p><strong>Tailscale 用户态组网</strong><span>使用 tsnet 内核。原生端连接时可能需要在浏览器中完成账户授权。</span></p></div>}
      {mode === "docker" && <label className="field bootstrap-field"><span>Docker SFU 地址 <Badge tone="amber">自托管</Badge></span><input value={sfuAddr} onChange={(event) => setSfuAddr(event.target.value)} placeholder="192.168.1.20:5000" required spellCheck={false} /><small>填写你已部署的 SFU 服务端点，确保所有队友均可访问。</small></label>}
      {validation && <p className="field-error" role="alert">{validation}</p>}
      <button type="submit" className="button button-primary button-full">{busy === "create" ? <><Spinner /> 正在启动组网…</> : <><Rocket size={16} /> 创建并启动组网 <ArrowRight size={16} className="ml-auto" /></>}</button>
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
      <div className="lobby-section-heading"><h2>让小队集合</h2><span>选择一种方式，马上开始</span></div>
      <div className="connect-grid"><CreateRoomCard /><JoinRoomCard /></div>
      <div className="lobby-bottom"><span><LockKeyhole size={12} /> 连接仅由你发起，邀请码仅与队友分享。</span><span>BUILT FOR YOUR SQUAD <span className="text-violet">/</span> LANVOX</span></div>
    </main>
    <LobbyGuide />
  </div>;
}
