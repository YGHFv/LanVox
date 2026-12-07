import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { AlertTriangle, AudioLines, Check, ChevronRight, Container, Fingerprint, Headphones, Info, KeyRound, LockKeyhole, LogOut, Mic, Monitor, RefreshCw, Server, ShieldCheck, SlidersHorizontal, Sparkles, UserCheck, Volume2, X } from "lucide-react";
import { useLanVoxStore, describeError, type Preferences, type SettingsTab } from "../store/useLanVoxStore";
import { Badge, IconButton, Spinner } from "./ui";

function ToggleRow({ label, description, checked, onChange, disabled = false }: { label: string; description: string; checked: boolean; onChange: (value: boolean) => void; disabled?: boolean }) {
  return <label className={`toggle-row ${disabled ? "is-disabled" : ""}`}><span><strong>{label}</strong><small>{description}</small></span><input type="checkbox" role="switch" checked={checked} disabled={disabled} onChange={(event) => onChange(event.target.checked)} /><span className="switch-track" aria-hidden="true"><span /></span></label>;
}

function SettingsSection({ icon, title, children }: { icon: ReactNode; title: string; children: ReactNode }) {
  return <section className="settings-section"><h3>{icon}{title}</h3>{children}</section>;
}

function MicLevelTester({ deviceId, inputGain }: { deviceId: string; inputGain: number }) {
  const [testing, setTesting] = useState(false);
  const [monitorAudio, setMonitorAudio] = useState(false);
  const [level, setLevel] = useState(0);
  const [peakDb, setPeakDb] = useState(-60);
  const [testError, setTestError] = useState("");
  const gainNodeRef = useRef<GainNode | null>(null);
  const monitorGainRef = useRef<GainNode | null>(null);
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (gainNodeRef.current) {
      gainNodeRef.current.gain.value = inputGain / 100;
    }
  }, [inputGain]);

  useEffect(() => {
    if (monitorGainRef.current) {
      monitorGainRef.current.gain.value = monitorAudio ? 0.85 : 0;
    }
  }, [monitorAudio]);

  useEffect(() => () => { cleanupRef.current?.(); }, []);

  async function toggleTest() {
    if (testing) {
      cleanupRef.current?.();
      cleanupRef.current = null;
      setTesting(false);
      setLevel(0);
      setPeakDb(-60);
      return;
    }
    if (!navigator.mediaDevices?.getUserMedia) {
      setTestError("当前环境不支持 WebAudio 麦克风试音。");
      return;
    }
    setTestError("");
    try {
      const audioConstraint: MediaTrackConstraints | boolean =
        deviceId && deviceId !== "default" ? { deviceId: { exact: deviceId } } : true;
      const stream = await navigator.mediaDevices.getUserMedia({ audio: audioConstraint });
      const ctx = new AudioContext();
      const source = ctx.createMediaStreamSource(stream);
      const gain = ctx.createGain();
      gain.gain.value = inputGain / 100;
      const analyser = ctx.createAnalyser();
      analyser.fftSize = 512;
      analyser.smoothingTimeConstant = 0.72;
      const monitorGain = ctx.createGain();
      monitorGain.gain.value = monitorAudio ? 0.85 : 0;

      source.connect(gain);
      gain.connect(analyser);
      gain.connect(monitorGain);
      monitorGain.connect(ctx.destination);

      gainNodeRef.current = gain;
      monitorGainRef.current = monitorGain;

      const buffer = new Float32Array(analyser.fftSize);
      let rafId = 0;
      const sample = () => {
        analyser.getFloatTimeDomainData(buffer);
        let sumSq = 0;
        for (let i = 0; i < buffer.length; i += 1) {
          sumSq += buffer[i] * buffer[i];
        }
        const rms = Math.sqrt(sumSq / buffer.length);
        const db = rms > 1e-4 ? Math.max(-60, Math.min(0, 20 * Math.log10(rms))) : -60;
        const normalized = Math.max(0, Math.min(1, (db + 60) / 60));
        setLevel(normalized);
        setPeakDb(Math.round(db));
        rafId = requestAnimationFrame(sample);
      };
      rafId = requestAnimationFrame(sample);

      cleanupRef.current = () => {
        cancelAnimationFrame(rafId);
        stream.getTracks().forEach((track) => track.stop());
        gainNodeRef.current = null;
        monitorGainRef.current = null;
        void ctx.close();
      };
      setTesting(true);
    } catch (error) {
      setTestError(`试麦启动失败：${describeError(error)}`);
    }
  }

  const bars = 24;
  const activeBars = Math.round(level * bars);

  return <div className="mic-tester">
    <div className="mic-tester-top">
      <button type="button" className={`button button-sm ${testing ? "button-danger-soft" : "button-stage"}`} onClick={() => void toggleTest()}>
        <Mic size={13} /> {testing ? "停止试麦" : "开始试麦检测"}
      </button>
      <label className="mic-monitor-toggle">
        <input type="checkbox" checked={monitorAudio} onChange={(event) => setMonitorAudio(event.target.checked)} />
        <span>本地回听（建议戴耳机）</span>
      </label>
      <span className="mono mic-db">{testing ? `${peakDb} dB` : "IDLE"}</span>
    </div>
    <div className="mic-meter" role="meter" aria-label="麦克风输入电平" aria-valuemin={-60} aria-valuemax={0} aria-valuenow={peakDb}>
      {Array.from({ length: bars }, (_, idx) => {
        const lit = testing && idx < activeBars;
        const zone = idx >= 20 ? "hot" : idx >= 15 ? "warm" : "ok";
        return <span key={idx} className={`mic-meter-bar ${lit ? `lit-${zone}` : ""}`} />;
      })}
    </div>
    {testError && <p className="field-error" role="alert">{testError}</p>}
  </div>;
}

function AudioSettings() {
  const { snapshot, preferences, setPreferences, setAudio, audioPending } = useLanVoxStore();
  const [devices, setDevices] = useState<MediaDeviceInfo[]>([]);
  const [deviceBusy, setDeviceBusy] = useState(false);
  const [deviceError, setDeviceError] = useState("");
  useEffect(() => {
    const media = navigator.mediaDevices;
    if (!media?.enumerateDevices) return;
    let disposed = false;
    const load = () => { void media.enumerateDevices().then((list) => { if (!disposed) setDevices(list); }).catch(() => { if (!disposed) setDeviceError("无法读取设备列表，请检查系统音频权限。"); }); };
    load();
    media.addEventListener("devicechange", load);
    return () => { disposed = true; media.removeEventListener("devicechange", load); };
  }, []);
  async function authorize() {
    if (!navigator.mediaDevices?.getUserMedia) { setDeviceError("此环境不支持浏览器设备枚举；桌面端音频 I/O 将由原生媒体管线提供。"); return; }
    setDeviceBusy(true); setDeviceError("");
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      stream.getTracks().forEach((track) => track.stop());
      setDevices(await navigator.mediaDevices.enumerateDevices());
    } catch (error) { setDeviceError(`设备访问失败：${describeError(error)}`); }
    finally { setDeviceBusy(false); }
  }
  const deviceOptions = (kind: MediaDeviceKind) => devices.filter((device) => device.kind === kind && device.deviceId !== "default" && device.deviceId !== "").map((device, index) => <option key={device.deviceId} value={device.deviceId}>{device.label || `${kind === "audioinput" ? "麦克风" : "扬声器"} ${index + 1}`}</option>);
  const audioSwitches: { key: keyof Pick<Preferences, "aec" | "agc" | "fec" | "dtx">; label: string; description: string }[] = [
    { key: "aec", label: "回声消除 · AEC", description: "减少扬声器声音被麦克风重新拾取" },
    { key: "agc", label: "自动增益 · AGC", description: "让低语与激烈交流都保持舒适音量" },
    { key: "fec", label: "Opus FEC · 前向纠错", description: "为不稳定的网络预留丢包恢复能力" },
    { key: "dtx", label: "Opus DTX · 静音检测", description: "不说话时减少无效音频数据传输" },
  ];
  return <>
    <SettingsSection icon={<Headphones size={17} />} title="音频输入与输出"><div className="settings-note"><Info size={14} /><p>设备、增益和 3A 为本地预设，原生媒体管线接入后生效。下方降噪、静音与耳聋状态已通过 IPC 同步。</p></div><div className="field-grid"><label className="field"><span><Mic size={12} /> 输入设备</span><select value={preferences.inputDevice} onChange={(event) => setPreferences({ inputDevice: event.target.value })}><option value="default">系统默认麦克风</option>{deviceOptions("audioinput")}</select></label><label className="field"><span><Volume2 size={12} /> 输出设备</span><select value={preferences.outputDevice} onChange={(event) => setPreferences({ outputDevice: event.target.value })}><option value="default">系统默认扬声器</option>{deviceOptions("audiooutput")}</select></label></div><div className="device-refresh"><button type="button" className="text-button" onClick={() => void authorize()} disabled={deviceBusy}>{deviceBusy ? <Spinner /> : <RefreshCw size={12} />} 授权并刷新设备</button><span>仅获取设备名称，不持续录音</span></div>{deviceError && <p className="field-error" role="alert">{deviceError}</p>}<label className="settings-range">麦克风输入增益 <span>{preferences.inputGain}%</span><input type="range" min="0" max="200" step="5" value={preferences.inputGain} onChange={(event) => setPreferences({ inputGain: Number(event.target.value) })} /></label><MicLevelTester deviceId={preferences.inputDevice} inputGain={preferences.inputGain} /></SettingsSection>
    <SettingsSection icon={<Sparkles size={17} />} title="AI 降噪"><div className="noise-options" role="radiogroup" aria-label="AI 降噪算法">{([{ value: "Off", name: "关闭", text: "保留原始声音" }, { value: "RnNoise", name: "RNNoise", text: "轻量、均衡，适合日常开黑" }, { value: "DeepFilterNet3", name: "DeepFilterNet3", text: "更强噪声抑制，适合嘈杂环境" }] as const).map((option) => <button type="button" key={option.value} role="radio" aria-checked={snapshot.noise_suppression === option.value} disabled={audioPending > 0} className={`noise-option ${snapshot.noise_suppression === option.value ? "selected" : ""}`} onClick={() => void setAudio({ noiseSuppression: option.value })}><strong>{option.name}{snapshot.noise_suppression === option.value && <Check size={12} />}</strong><small>{option.text}</small></button>)}</div></SettingsSection>
    <SettingsSection icon={<SlidersHorizontal size={17} />} title="语音处理 · 3A 与 Opus"><div className="settings-toggle-group">{audioSwitches.map((item) => <ToggleRow key={item.key} label={item.label} description={item.description} checked={preferences[item.key]} onChange={(value) => setPreferences({ [item.key]: value })} />)}</div><p className="settings-caption">ANR（噪声抑制）由上方 AI 降噪算法提供。以上 3A 与 Opus 选项当前仅保存为本地预设。</p></SettingsSection>
  </>;
}

function SecuritySettings() {
  const privilege = useLanVoxStore((state) => state.snapshot.privilege_mode);
  const noTun = privilege.toLowerCase().includes("notun") || privilege.toLowerCase().includes("no_tun");
  return <>
    <SettingsSection icon={<ShieldCheck size={17} />} title="默认安全边界"><div className={`security-card ${noTun ? "safe" : "warning"}`}><span>{noTun ? <ShieldCheck size={26} /> : <AlertTriangle size={26} />}</span><div><h4>{noTun ? "No-TUN · 零权限用户态" : "当前为非默认网络权限模式"}</h4><p>{noTun ? "不创建虚拟网卡，不修改系统路由，不需要管理员权限。" : `引擎报告的权限模式：${privilege}`}</p></div><Badge tone={noTun ? "green" : "amber"}>{noTun ? "当前模式" : "请留意"}</Badge></div><ul className="security-checks"><li><Check size={13} /> 默认使用用户态组网，不接管系统流量</li><li><Check size={13} /> 邀请码包含房间凭证，请仅分享给受信任的队友</li><li><Check size={13} /> 真实节点与监听地址可在网络观察站核对</li></ul></SettingsSection>
    <SettingsSection icon={<AlertTriangle size={17} />} title="Game-LAN · TUN 模式"><div className="settings-warning"><AlertTriangle size={18} /><div><strong>游戏局域网联机需要额外权限</strong><p>TUN 模式会创建虚拟网卡并影响路由，需要管理员授权与防火墙隔离。当前桌面端不提供启用入口，不能在此切换。</p><Badge tone="amber">默认关闭 · 未启用</Badge></div></div><div className="blocked-ports"><div><LockKeyhole size={13} /><strong>隔离策略预览</strong><span>非当前防火墙状态</span></div><p>启用 Game-LAN 时应阻断常见高风险服务端口。</p><div>{[{ port: "135", service: "RPC" }, { port: "139", service: "NetBIOS" }, { port: "445", service: "SMB" }, { port: "3389", service: "RDP" }].map((item) => <span key={item.port}><LockKeyhole size={11} /><strong>{item.port}</strong><small>{item.service}</small></span>)}</div></div></SettingsSection>
  </>;
}

function OverlaySettings() {
  const { preferences, setPreferences } = useLanVoxStore();
  return <>
    <SettingsSection icon={<Monitor size={17} />} title="游戏内 Overlay"><div className="overlay-preview" aria-hidden="true"><div className="overlay-game-lines" /><div className="overlay-widget"><AudioLines size={18} /><span>LanVox<strong>小队语音已连接</strong></span><i /><i /><i /></div><span>NON-INJECTING OVERLAY PREVIEW</span></div><ToggleRow label="记住 Overlay 偏好" description="透明无边框窗口方案 · 当前仅保存偏好，Phase 2 接入" checked={preferences.overlay} onChange={(overlay) => setPreferences({ overlay })} /><div className="settings-note"><Fingerprint size={18} /><p>采用独立透明、无边框窗口，不注入游戏进程、不 Hook 渲染 API，以降低与反作弊系统冲突的风险。不能保证所有游戏的反作弊兼容性；上线前仍需逐游戏验证。</p></div></SettingsSection><SettingsSection icon={<Info size={17} />} title="实现边界"><p className="settings-paragraph">当前版本未创建 Overlay 窗口，不会读取游戏进程或绘制到游戏画面中。屏幕采集、硬件编码、进程级内录与原生 HWND 视频渲染将在后续阶段接入。</p></SettingsSection>
  </>;
}

function DockerServerSettings() {
  const { dockerServer, dockerBusy, connectDockerServer, disconnectDockerServer, updateDockerAssistConfig } = useLanVoxStore();
  const [authMode, setAuthMode] = useState<"login" | "register">("login");
  const [serverUrl, setServerUrl] = useState(dockerServer.serverUrl);
  const [username, setUsername] = useState(dockerServer.account?.username ?? "");
  const [password, setPassword] = useState("");
  const [validation, setValidation] = useState("");

  useEffect(() => {
    setServerUrl(dockerServer.serverUrl);
  }, [dockerServer.serverUrl]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setValidation("");
    if (!serverUrl.trim()) { setValidation("请填写自建 Docker 服务器地址。"); return; }
    if (!username.trim()) { setValidation("请填写账户用户名。"); return; }
    if (password.trim().length < 4) { setValidation("密码至少需要 4 位字符。"); return; }
    const ok = await connectDockerServer({
      serverUrl: serverUrl.trim(),
      username: username.trim(),
      password: password.trim(),
      mode: authMode,
    });
    if (ok) setPassword("");
  }

  return <>
    <SettingsSection icon={<Container size={17} />} title="自建 Docker 协同服务器（账户 + 辅助组网）">
      <div className="settings-note">
        <Info size={14} />
        <p>自建 Docker 服务器可与 EasyTier、Tailscale 共存：负责公会账户登录、免邀请码房间大厅、私有中继节点下发以及按需 SFU 兜底。不挂载时仍支持纯零服务器 P2P 直连。</p>
      </div>
      {dockerServer.connected && dockerServer.account ? <div className="security-card safe">
        <span><UserCheck size={24} /></span>
        <div>
          <h4>已登录 @{dockerServer.account.username} · 协同服在线</h4>
          <p className="mono">{dockerServer.serverUrl}</p>
        </div>
        <button type="button" className="button button-sm button-danger-soft" onClick={() => disconnectDockerServer()}><LogOut size={12} /> 断开注销</button>
      </div> : <form className="docker-settings-form" onSubmit={(event) => void submit(event)}>
        <div className="docker-auth-tabs" role="tablist" aria-label="服务器认证方式">
          <button type="button" role="tab" aria-selected={authMode === "login"} className={authMode === "login" ? "active" : ""} onClick={() => setAuthMode("login")}>登录已有账户</button>
          <button type="button" role="tab" aria-selected={authMode === "register"} className={authMode === "register" ? "active" : ""} onClick={() => setAuthMode("register")}>注册新账户</button>
        </div>
        <div className="field-grid">
          <label className="field">服务器地址<input value={serverUrl} onChange={(event) => setServerUrl(event.target.value)} placeholder="https://voice.myguild.gg:8443" spellCheck={false} required /></label>
          <label className="field">用户名<input value={username} onChange={(event) => setUsername(event.target.value)} placeholder="公会账号名" maxLength={32} required /></label>
        </div>
        <label className="field">密码<input type="password" value={password} onChange={(event) => setPassword(event.target.value)} placeholder="至少 4 位密码" required /></label>
        {validation && <p className="field-error" role="alert">{validation}</p>}
        <button type="submit" className="button button-primary button-sm" disabled={dockerBusy}>
          {dockerBusy ? <><Spinner /> 正在连接…</> : <><KeyRound size={13} /> {authMode === "login" ? "登录并挂载协同服" : "注册并挂载协同服"}</>}
        </button>
      </form>}
    </SettingsSection>
    <SettingsSection icon={<Server size={17} />} title="与 EasyTier / Tailscale 共存策略">
      <div className="settings-toggle-group">
        <ToggleRow
          label="自动注入私有 EasyTier 辅助中继"
          description={dockerServer.assistEasyTierRelay ? `创建 EasyTier 房间时优先附加 ${dockerServer.assistEasyTierRelay}，提升对称 NAT 打洞率` : "挂载 Docker 服务器后自动下发私有引导中继"}
          checked={dockerServer.autoInjectRelay}
          onChange={(autoInjectRelay) => updateDockerAssistConfig({ autoInjectRelay })}
        />
        <ToggleRow
          label="允许 P2P 失败或大房观战时回落 Docker SFU"
          description={dockerServer.sfuEndpoint ? `保留小队 P2P 直连零带宽成本，必要时自动切流至 ${dockerServer.sfuEndpoint}` : "平时走 EasyTier / Tailscale 直连，极端弱网自动兜底"}
          checked={dockerServer.sfuFallbackEnabled}
          onChange={(sfuFallbackEnabled) => updateDockerAssistConfig({ sfuFallbackEnabled })}
        />
      </div>
    </SettingsSection>
  </>;
}

export function SettingsModal() {
  const { setSettingsOpen, settingsTab, setSettingsTab } = useLanVoxStore();
  const tab = settingsTab;
  const setTab = (next: SettingsTab) => setSettingsTab(next);
  const dialog = useRef<HTMLDialogElement>(null);
  const lastFocus = useRef<HTMLElement | null>(null);
  useEffect(() => {
    lastFocus.current = document.activeElement as HTMLElement | null;
    const element = dialog.current;
    element?.showModal();
    return () => { element?.close(); lastFocus.current?.focus(); };
  }, []);
  return <dialog className="settings-dialog" ref={dialog} aria-labelledby="settings-title" onCancel={() => setSettingsOpen(false)} onClick={(event) => { if (event.target === event.currentTarget) { const rect = event.currentTarget.getBoundingClientRect(); if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) setSettingsOpen(false); } }}><div className="settings-modal"><header className="settings-header"><span><span className="eyebrow">MAKE IT YOURS</span><h2 id="settings-title">设置你的游戏空间</h2></span><IconButton label="关闭设置" onClick={() => setSettingsOpen(false)}><X size={20} /></IconButton></header><div className="settings-body"><nav className="settings-nav" aria-label="设置分类">{([{ id: "audio", title: "音频与语音", icon: Headphones }, { id: "server", title: "自建 Docker", icon: Container }, { id: "security", title: "网络与安全", icon: ShieldCheck }, { id: "overlay", title: "游戏 Overlay", icon: Monitor }] as const).map(({ id, title, icon: Icon }) => <button type="button" key={id} className={tab === id ? "active" : ""} onClick={() => setTab(id)} aria-current={tab === id ? "page" : undefined}><Icon size={15} />{title}<ChevronRight size={12} /></button>)}<div className="settings-nav-footer"><span>LANVOX DESKTOP</span><small>v0.1.0 · Tauri v2</small><Badge tone="green"><ShieldCheck size={10} /> NO INJECTION</Badge></div></nav><div className="settings-content">{tab === "audio" ? <AudioSettings /> : tab === "server" ? <DockerServerSettings /> : tab === "security" ? <SecuritySettings /> : <OverlaySettings />}</div></div><footer className="settings-footer"><span><Check size={12} /> 本地预设自动保存 · 降噪通过 IPC 同步</span><button type="button" className="button button-primary button-sm" onClick={() => setSettingsOpen(false)}>完成</button></footer></div></dialog>;
}
