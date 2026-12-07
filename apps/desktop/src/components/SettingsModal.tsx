import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  Check,
  Container,
  Headphones,
  LogOut,
  Mic,
  Monitor,
  Moon,
  Palette,
  RefreshCw,
  ShieldCheck,
  Sun,
  X,
} from "lucide-react";
import { isTauri, lanvoxApi, type NativeAudioDevice } from "../lib/lanvoxApi";
import { useLanVoxStore, describeError, type SettingsTab, type ThemePreset } from "../store/useLanVoxStore";
import { IconButton, Select, Spinner, Tag, type SelectOption } from "./ui";

function SwitchRow({
  label,
  hint,
  checked,
  onChange,
}: {
  label: string;
  hint: string;
  checked: boolean;
  onChange: (value: boolean) => void;
}) {
  return (
    <label className="switch-row">
      <span>
        <strong>{label}</strong>
        <small>{hint}</small>
      </span>
      <input type="checkbox" role="switch" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      <span className="switch-ui" aria-hidden="true" />
    </label>
  );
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
    if (gainNodeRef.current) gainNodeRef.current.gain.value = inputGain / 100;
  }, [inputGain]);

  useEffect(() => {
    if (monitorGainRef.current) monitorGainRef.current.gain.value = monitorAudio ? 0.85 : 0;
  }, [monitorAudio]);

  useEffect(() => () => cleanupRef.current?.(), []);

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
      setTestError("当前环境不支持麦克风试音");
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
        for (let i = 0; i < buffer.length; i += 1) sumSq += buffer[i] * buffer[i];
        const rms = Math.sqrt(sumSq / buffer.length);
        const db = rms > 1e-4 ? Math.max(-60, Math.min(0, 20 * Math.log10(rms))) : -60;
        setLevel(Math.max(0, Math.min(1, (db + 60) / 60)));
        setPeakDb(Math.round(db));
        rafId = requestAnimationFrame(sample);
      };
      rafId = requestAnimationFrame(sample);

      cleanupRef.current = () => {
        cancelAnimationFrame(rafId);
        stream.getTracks().forEach((t) => t.stop());
        gainNodeRef.current = null;
        monitorGainRef.current = null;
        void ctx.close();
      };
      setTesting(true);
    } catch (error) {
      setTestError(`试麦失败：${describeError(error)}`);
    }
  }

  const bars = 24;
  const activeBars = Math.round(level * bars);

  return (
    <div className="mic-box">
      <div className="mic-box-top">
        <button
          type="button"
          className={`btn btn-sm ${testing ? "btn-danger-ghost" : "btn-subtle"}`}
          onClick={() => void toggleTest()}
        >
          <Mic size={13} /> {testing ? "停止试麦" : "测试麦克风"}
        </button>
        <label className="check-inline">
          <input type="checkbox" checked={monitorAudio} onChange={(e) => setMonitorAudio(e.target.checked)} />
          <span>本地回听</span>
        </label>
        <span className="mono muted ml-auto">{testing ? `${peakDb} dB` : "未检测"}</span>
      </div>
      <div className="mic-meter">
        {Array.from({ length: bars }, (_, idx) => {
          const lit = testing && idx < activeBars;
          const zone = idx >= 20 ? "hot" : idx >= 15 ? "warm" : "ok";
          return <span key={idx} className={`mic-bar ${lit ? `lit-${zone}` : ""}`} />;
        })}
      </div>
      {testError && <p className="field-error">{testError}</p>}
    </div>
  );
}

function AudioTab() {
  const { snapshot, preferences, setPreferences, setAudio, audioPending, notify } = useLanVoxStore();
  const [browserDevices, setBrowserDevices] = useState<MediaDeviceInfo[]>([]);
  const [nativeDevices, setNativeDevices] = useState<NativeAudioDevice[]>([]);
  const [deviceBusy, setDeviceBusy] = useState(false);
  const [deviceError, setDeviceError] = useState("");

  useEffect(() => {
    let disposed = false;

    const loadNative = async () => {
      if (!isTauri) return;
      try {
        const list = await lanvoxApi.listAudioDevices();
        if (!disposed) setNativeDevices(list);
      } catch (error) {
        if (!disposed) setDeviceError(`读取原生音频设备失败：${describeError(error)}`);
      }
    };

    void loadNative();

    const media = navigator.mediaDevices;
    if (!media?.enumerateDevices) {
      return () => {
        disposed = true;
      };
    }
    const loadBrowser = () => {
      void media
        .enumerateDevices()
        .then((list) => {
          if (!disposed) setBrowserDevices(list);
        })
        .catch(() => {
          if (!disposed && !isTauri) setDeviceError("无法读取音频设备列表");
        });
    };
    loadBrowser();
    media.addEventListener("devicechange", loadBrowser);
    return () => {
      disposed = true;
      media.removeEventListener("devicechange", loadBrowser);
    };
  }, []);

  async function refreshDevices() {
    setDeviceBusy(true);
    setDeviceError("");
    try {
      if (isTauri) {
        setNativeDevices(await lanvoxApi.listAudioDevices());
      }
      if (navigator.mediaDevices?.getUserMedia) {
        try {
          const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
          stream.getTracks().forEach((t) => t.stop());
          setBrowserDevices(await navigator.mediaDevices.enumerateDevices());
        } catch (error) {
          if (!isTauri) throw error;
        }
      }
    } catch (error) {
      setDeviceError(describeError(error));
    } finally {
      setDeviceBusy(false);
    }
  }

  const usingNative = isTauri && nativeDevices.length > 0;

  const buildNativeOptions = (isInput: boolean, defaultLabel: string): SelectOption[] => [
    { value: "default", label: defaultLabel },
    ...nativeDevices
      .filter((d) => d.is_input === isInput)
      .map((d) => ({
        value: d.id,
        label: d.is_default ? `${d.name}（系统默认）` : d.name,
      })),
  ];

  const buildBrowserOptions = (kind: MediaDeviceKind, defaultLabel: string): SelectOption[] => [
    { value: "default", label: defaultLabel },
    ...browserDevices
      .filter((d) => d.kind === kind && d.deviceId && d.deviceId !== "default")
      .map((d, i) => ({
        value: d.deviceId,
        label: d.label || `${kind === "audioinput" ? "麦克风" : "扬声器"} ${i + 1}`,
      })),
  ];

  const inputOptions = usingNative
    ? buildNativeOptions(true, "系统默认麦克风")
    : buildBrowserOptions("audioinput", "系统默认麦克风");
  const outputOptions = usingNative
    ? buildNativeOptions(false, "系统默认扬声器")
    : buildBrowserOptions("audiooutput", "系统默认扬声器");

  return (
    <div className="settings-stack">
      <div className="settings-group">
        <div className="settings-group-head">
          <h4>
            输入与输出{" "}
            <Tag tone={usingNative ? "green" : "neutral"}>{usingNative ? "原生 CPAL" : "Web 媒体"}</Tag>
          </h4>
          <button type="button" className="link-btn" onClick={() => void refreshDevices()} disabled={deviceBusy}>
            {deviceBusy ? <Spinner /> : <RefreshCw size={12} />} 刷新设备
          </button>
        </div>
        <div className="field-row-2">
          <div className="field">
            <span>输入设备</span>
            <Select
              ariaLabel="输入设备"
              value={preferences.inputDevice}
              options={inputOptions}
              onChange={(inputDevice) => {
                setPreferences({ inputDevice });
                const label = inputOptions.find((o) => o.value === inputDevice)?.label ?? inputDevice;
                notify(`输入设备已切换为：${label}`);
              }}
            />
          </div>
          <div className="field">
            <span>输出设备</span>
            <Select
              ariaLabel="输出设备"
              value={preferences.outputDevice}
              options={outputOptions}
              onChange={(outputDevice) => {
                setPreferences({ outputDevice });
                const label = outputOptions.find((o) => o.value === outputDevice)?.label ?? outputDevice;
                notify(`输出设备已切换为：${label}`);
              }}
            />
          </div>
        </div>
        {deviceError && <p className="field-error">{deviceError}</p>}
        <label className="range-row">
          <span>输入增益</span>
          <input
            type="range"
            min="0"
            max="200"
            step="5"
            value={preferences.inputGain}
            onChange={(e) => setPreferences({ inputGain: Number(e.target.value) })}
          />
          <span className="mono">{preferences.inputGain}%</span>
        </label>
        <MicLevelTester deviceId={preferences.inputDevice} inputGain={preferences.inputGain} />
      </div>

      <div className="settings-group">
        <h4>AI 降噪</h4>
        <div className="seg-control seg-3" role="radiogroup">
          {(
            [
              { value: "Off", name: "关闭" },
              { value: "RnNoise", name: "RNNoise" },
              { value: "DeepFilterNet3", name: "DeepFilterNet3" },
            ] as const
          ).map((opt) => (
            <button
              key={opt.value}
              type="button"
              role="radio"
              aria-checked={snapshot.noise_suppression === opt.value}
              disabled={audioPending > 0}
              className={snapshot.noise_suppression === opt.value ? "is-active" : ""}
              onClick={() => void setAudio({ noiseSuppression: opt.value })}
            >
              <span>{opt.name}</span>
            </button>
          ))}
        </div>
      </div>

      <div className="settings-group">
        <h4>音频处理</h4>
        <SwitchRow label="回声消除（AEC）" hint="抑制扬声器外放进入麦克风" checked={preferences.aec} onChange={(aec) => setPreferences({ aec })} />
        <SwitchRow label="自动增益（AGC）" hint="平衡说话音量波动" checked={preferences.agc} onChange={(agc) => setPreferences({ agc })} />
        <SwitchRow label="Opus FEC" hint="弱网丢包前向纠错" checked={preferences.fec} onChange={(fec) => setPreferences({ fec })} />
        <SwitchRow label="Opus DTX" hint="静音时不发送空闲音频包" checked={preferences.dtx} onChange={(dtx) => setPreferences({ dtx })} />
      </div>
    </div>
  );
}

const themePresets: {
  id: ThemePreset;
  name: string;
  desc: string;
  icon: typeof Moon;
}[] = [
  {
    id: "dark",
    name: "深色预设",
    desc: "低眩光石墨暗色，适合夜间开黑与长时间语音",
    icon: Moon,
  },
  {
    id: "light",
    name: "浅色预设",
    desc: "清爽高对比亮色，适合日间环境与多窗口协作",
    icon: Sun,
  },
];

function AppearanceTab() {
  const { preferences, setPreferences } = useLanVoxStore();

  return (
    <div className="settings-stack">
      <div className="settings-group">
        <h4>主题预设</h4>
        <p className="muted-sm">选择界面配色预设，切换后即时生效并自动保存在本地。</p>
        <div className="theme-grid" role="radiogroup" aria-label="主题预设">
          {themePresets.map(({ id, name, desc, icon: Icon }) => {
            const active = preferences.theme === id;
            return (
              <button
                key={id}
                type="button"
                role="radio"
                aria-checked={active}
                className={`theme-card ${active ? "is-active" : ""}`}
                onClick={() => setPreferences({ theme: id })}
              >
                <div className={`theme-preview theme-preview-${id}`} aria-hidden="true">
                  <div className="tp-sidebar">
                    <span className="tp-dot" />
                    <span className="tp-bar" />
                    <span className="tp-bar short" />
                  </div>
                  <div className="tp-main">
                    <div className="tp-top">
                      <span className="tp-bar" />
                      <span className="tp-pill" />
                    </div>
                    <div className="tp-cards">
                      <div className="tp-card">
                        <span className="tp-bar" />
                        <span className="tp-btn" />
                      </div>
                      <div className="tp-card">
                        <span className="tp-bar short" />
                        <span className="tp-bar" />
                      </div>
                    </div>
                  </div>
                </div>
                <div className="theme-card-foot">
                  <div className="theme-card-title">
                    <Icon size={14} />
                    <strong>{name}</strong>
                    {active && (
                      <span className="theme-check">
                        <Check size={12} /> 使用中
                      </span>
                    )}
                  </div>
                  <small>{desc}</small>
                </div>
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}

function DockerTab() {
  const {
    dockerServer,
    dockerBusy,
    connectDockerServer,
    disconnectDockerServer,
    refreshDockerRooms,
    updateDockerAssistConfig,
  } = useLanVoxStore();
  const [authMode, setAuthMode] = useState<"login" | "register">("login");
  const [serverUrl, setServerUrl] = useState(dockerServer.serverUrl);
  const [username, setUsername] = useState(dockerServer.account?.username ?? "");
  const [password, setPassword] = useState("");
  const [validation, setValidation] = useState("");

  useEffect(() => setServerUrl(dockerServer.serverUrl), [dockerServer.serverUrl]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setValidation("");
    if (!serverUrl.trim() || !username.trim() || password.trim().length < 4) {
      setValidation("请完整填写服务器地址、用户名与至少 4 位密码");
      return;
    }
    const ok = await connectDockerServer({
      serverUrl: serverUrl.trim(),
      username: username.trim(),
      password: password.trim(),
      mode: authMode,
    });
    if (ok) setPassword("");
  }

  return (
    <div className="settings-stack">
      <div className="settings-group">
        <h4>自建 Docker 服务器（账户 + 常驻多房 + 辅助组网）</h4>
        <p className="muted-sm">
          可与 EasyTier、Tailscale 共存：保留多个常驻房间、持久化记忆成员名单、支持成员互邀、私有中继下发与按需 SFU 兜底。
        </p>

        {dockerServer.connected && dockerServer.account ? (
          <div className="connected-box">
            <div>
              <strong>
                @{dockerServer.account.username} · 已保留 {dockerServer.lobbyRooms.length} 个常驻房间{" "}
                <Tag tone={dockerServer.simulated ? "amber" : "green"}>
                  {dockerServer.simulated ? "演示模式" : "真实连接"}
                </Tag>
              </strong>
              <small className="mono">{dockerServer.serverUrl}</small>
            </div>
            <div className="server-bar-actions">
              {!dockerServer.simulated && (
                <button
                  type="button"
                  className="btn btn-subtle btn-sm"
                  disabled={dockerBusy}
                  onClick={() => void refreshDockerRooms()}
                >
                  {dockerBusy ? <Spinner /> : <RefreshCw size={12} />} 刷新
                </button>
              )}
              <button type="button" className="btn btn-danger-ghost btn-sm" onClick={() => disconnectDockerServer()}>
                <LogOut size={12} /> 断开账户
              </button>
            </div>
          </div>
        ) : (
          <form className="settings-stack" onSubmit={(e) => void submit(e)}>
            <div className="seg-control seg-inline">
              <button type="button" className={authMode === "login" ? "is-active" : ""} onClick={() => setAuthMode("login")}>
                登录
              </button>
              <button
                type="button"
                className={authMode === "register" ? "is-active" : ""}
                onClick={() => setAuthMode("register")}
              >
                注册
              </button>
            </div>
            <div className="field-row-2">
              <label className="field">
                <span>服务器地址</span>
                <input
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  placeholder="http://127.0.0.1:19443"
                  spellCheck={false}
                  required
                />
              </label>
              <label className="field">
                <span>用户名</span>
                <input value={username} onChange={(e) => setUsername(e.target.value)} required />
              </label>
            </div>
            <label className="field">
              <span>密码</span>
              <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} required />
            </label>
            {validation && <p className="field-error">{validation}</p>}
            <div>
              <button type="submit" className="btn btn-primary btn-sm" disabled={dockerBusy}>
                {dockerBusy ? <Spinner /> : null} {authMode === "login" ? "登录并挂载" : "注册并挂载"}
              </button>
            </div>
          </form>
        )}
      </div>

      <div className="settings-group">
        <h4>辅助组网策略</h4>
        <SwitchRow
          label="自动注入私有 EasyTier 引导节点"
          hint={dockerServer.assistEasyTierRelay ? `当前地址：${dockerServer.assistEasyTierRelay}` : "挂载服务器后自动获取"}
          checked={dockerServer.autoInjectRelay}
          onChange={(autoInjectRelay) => updateDockerAssistConfig({ autoInjectRelay })}
        />
        <SwitchRow
          label="允许 P2P 失败或大房观战回落 SFU"
          hint={dockerServer.sfuEndpoint ? `兜底节点：${dockerServer.sfuEndpoint}` : "平时走 P2P 直连，不消耗服务器带宽"}
          checked={dockerServer.sfuFallbackEnabled}
          onChange={(sfuFallbackEnabled) => updateDockerAssistConfig({ sfuFallbackEnabled })}
        />
      </div>
    </div>
  );
}

function SecurityTab() {
  const privilege = useLanVoxStore((state) => state.snapshot.privilege_mode);
  const platformInfo = useLanVoxStore((state) => state.platformInfo);
  const ipv6Capabilities = useLanVoxStore((state) => state.ipv6Capabilities);
  const ipv6AssistStatus = useLanVoxStore((state) => state.ipv6AssistStatus);
  const preferences = useLanVoxStore((state) => state.preferences);
  const setPreferences = useLanVoxStore((state) => state.setPreferences);
  const probeIpv6 = useLanVoxStore((state) => state.probeIpv6);
  const [probingV6, setProbingV6] = useState(false);
  const noTun = privilege.toLowerCase().includes("notun") || privilege.toLowerCase().includes("no_tun");
  const hasPublicV6 = ipv6Capabilities.has_public_ipv6 || ipv6AssistStatus.local_has_public_ipv6;

  async function refreshIpv6() {
    setProbingV6(true);
    try {
      await probeIpv6();
    } finally {
      setProbingV6(false);
    }
  }

  return (
    <div className="settings-stack">
      <div className="settings-group">
        <h4>网络权限模式</h4>
        <div className="connected-box">
          <div>
            <strong>{noTun ? "Userspace No-TUN（默认）" : privilege}</strong>
            <small>不创建虚拟网卡，不改系统路由，不需要管理员权限。</small>
          </div>
          <Tag tone={noTun ? "green" : "amber"}>{noTun ? "安全默认" : "非默认"}</Tag>
        </div>
      </div>

      <div className="settings-group">
        <div className="settings-group-head">
          <h4>IPv6 客户端辅助组网</h4>
          <button type="button" className="link-btn" disabled={probingV6} onClick={() => void refreshIpv6()}>
            {probingV6 ? <Spinner /> : <RefreshCw size={12} />} 重新探测
          </button>
        </div>
        <SwitchRow
          label="当本机具备公网 IPv6 时辅助队友组网"
          hint="自动向同房队友通告本机可直连的公网 IPv6 引导/中继地址，帮助 IPv4 CGNAT 或复杂 NAT 环境下的队友免服务器互联"
          checked={preferences.ipv6AssistEnabled}
          onChange={(ipv6AssistEnabled) => setPreferences({ ipv6AssistEnabled })}
        />
        <div className="connected-box">
          <div>
            <strong className="mono">
              {hasPublicV6
                ? ipv6Capabilities.global_ipv6_addrs[0] ?? "已检测到公网 IPv6"
                : "当前网络未检测到公网 IPv6（2000::/3）"}
            </strong>
            <small>
              {hasPublicV6
                ? `共发现 ${Math.max(1, ipv6Capabilities.global_ipv6_addrs.length)} 个全局单播地址 · ${
                    preferences.ipv6AssistEnabled ? "入房后将自动提供辅助引导" : "辅助功能已关闭"
                  }`
                : "入房时将自动发现并借助房内具备公网 IPv6 的队友建立连接"}
            </small>
          </div>
          <Tag tone={hasPublicV6 ? "green" : "neutral"}>{hasPublicV6 ? "公网 IPv6" : "仅 IPv4"}</Tag>
        </div>
      </div>

      {platformInfo && (
        <div className="settings-group">
          <h4>运行平台与硬件能力</h4>
          <div className="connected-box">
            <div>
              <strong className="mono">
                {platformInfo.os} / {platformInfo.arch}
              </strong>
              <small>
                {platformInfo.is_mobile ? "移动端用户态模式" : "桌面端原生模式"} ·{" "}
                {platformInfo.supports_tun_mode ? "支持可选 Game-LAN TUN" : "仅允许 Userspace No-TUN"}
              </small>
            </div>
            <Tag tone={platformInfo.is_mobile ? "amber" : "green"}>
              {platformInfo.is_mobile ? "Mobile" : "Desktop"}
            </Tag>
          </div>
        </div>
      )}

      <div className="settings-group">
        <h4>Game-LAN TUN 模式</h4>
        <p className="muted-sm">
          仅用于需要虚拟局域网联机的游戏（当前版本默认关闭）。开启时将通过 WFP 规则阻断 135 / 139 / 445 / 3389 入站端口。
        </p>
      </div>
    </div>
  );
}

function OverlayTab() {
  const { preferences, setPreferences } = useLanVoxStore();
  return (
    <div className="settings-stack">
      <div className="settings-group">
        <h4>游戏内悬浮窗（Phase 2）</h4>
        <SwitchRow
          label="启用非注入式透明悬浮窗"
          hint="独立顶层透明窗口，不注入游戏进程、不 Hook DX/Vulkan 渲染接口"
          checked={preferences.overlay}
          onChange={(overlay) => setPreferences({ overlay })}
        />
      </div>
    </div>
  );
}

export function SettingsModal() {
  const { setSettingsOpen, settingsTab, setSettingsTab } = useLanVoxStore();
  const dialog = useRef<HTMLDialogElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = dialog.current;
    el?.showModal();
    return () => el?.close();
  }, []);

  useEffect(() => {
    if (contentRef.current) contentRef.current.scrollTop = 0;
  }, [settingsTab]);

  const tabs: { id: SettingsTab; label: string; icon: typeof Headphones }[] = [
    { id: "audio", label: "音频", icon: Headphones },
    { id: "appearance", label: "外观与主题", icon: Palette },
    { id: "server", label: "自建 Docker", icon: Container },
    { id: "security", label: "网络与安全", icon: ShieldCheck },
    { id: "overlay", label: "悬浮窗", icon: Monitor },
  ];

  return (
    <dialog
      className="modal-backdrop"
      ref={dialog}
      aria-labelledby="settings-heading"
      onCancel={() => setSettingsOpen(false)}
      onClick={(e) => {
        if (e.target === e.currentTarget) setSettingsOpen(false);
      }}
    >
      <div className="modal-box">
        <header className="modal-head">
          <h2 id="settings-heading">设置</h2>
          <IconButton label="关闭" onClick={() => setSettingsOpen(false)}>
            <X size={16} />
          </IconButton>
        </header>

        <div className="modal-body">
          <nav className="modal-nav" aria-label="设置分类">
            {tabs.map(({ id, label, icon: Icon }) => (
              <button
                key={id}
                type="button"
                className={settingsTab === id ? "is-active" : ""}
                onClick={() => setSettingsTab(id)}
              >
                <Icon size={14} /> <span>{label}</span>
              </button>
            ))}
          </nav>
          <div className="modal-content" ref={contentRef}>
            {settingsTab === "audio" && <AudioTab />}
            {settingsTab === "appearance" && <AppearanceTab />}
            {settingsTab === "server" && <DockerTab />}
            {settingsTab === "security" && <SecurityTab />}
            {settingsTab === "overlay" && <OverlayTab />}
          </div>
        </div>
      </div>
    </dialog>
  );
}
