import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  Check,
  Container,
  Download,
  ExternalLink,
  FileJson,
  Headphones,
  LogOut,
  Mic,
  Monitor,
  Moon,
  Palette,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  Sun,
  X,
} from "lucide-react";
import { isTauri, lanvoxApi, type NativeAudioDevice } from "../lib/lanvoxApi";
import {
  MAX_PREFERENCES_FILE_BYTES,
  parsePreferencesImport,
  preferenceCacheSummary,
  type PreferencesProfile,
} from "../lib/preferences";
import { useLanVoxStore, usePreference, describeError, type SettingsTab, type ThemePreset } from "../store/useLanVoxStore";
import { IconButton, Select, Spinner, Tag, type SelectOption } from "./ui";
import { PTT_KEYS, pttStatusLabel, type PttScope } from "../lib/ptt";

function SwitchRow({
  label,
  hint,
  checked,
  onChange,
  disabled = false,
}: {
  label: string;
  hint: string;
  checked: boolean;
  onChange: (value: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <label className="switch-row">
      <span>
        <strong>{label}</strong>
        <small>{hint}</small>
      </span>
      <input type="checkbox" role="switch" aria-label={label} checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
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
  const { snapshot, preferences, setPreferences, setAudio, audioPending, notify,
    pttEnabled, setPtt, pttStatus, pttPending, applyPtt } = useLanVoxStore();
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
        <h4>麦克风降噪</h4>
        <div className="seg-control seg-3" role="radiogroup">
          {(
            [
              { value: "Off", name: "关闭" },
              { value: "RnNoise", name: "RNNoise" },
              { value: "DeepFilterNet3", name: "轻量扩展器" },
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
        <p className="muted-sm">RNNoise 使用神经网络降噪；轻量扩展器是兼容旧配置的自适应门限处理，尚未加载 DeepFilterNet3 模型。</p>
      </div>

      <div className="settings-group">
        <h4>按键说话</h4>
        <SwitchRow label="按住发言（PTT）" hint="关闭后切换为自由说话；手动静音仍然有效" checked={pttEnabled}
          disabled={pttPending || audioPending > 0} onChange={(enabled) => void setPtt(enabled)} />
        <div className="field-row-2">
          <div className="field">
            <span>按键作用范围</span>
            <Select ariaLabel="按键作用范围" value={preferences.pttScope}
              options={[{ value: "local", label: "窗口内（Space / 触摸）" }, { value: "windows_global", label: "Windows 全局快捷键" }]}
              onChange={(scope) => setPreferences({ pttScope: scope as PttScope })} />
          </div>
          {preferences.pttScope === "windows_global" && <div className="field">
            <span>全局发言组合键</span>
            <Select ariaLabel="全局发言组合键" value={preferences.pttKey}
              options={PTT_KEYS.map((key) => ({ value: key, label: key }))}
              onChange={(pttKey) => setPreferences({ pttKey })} />
          </div>}
        </div>
        <p role="status" aria-label="按键说话配置状态" className="muted-sm">{pttStatusLabel(pttStatus)}</p>
        {preferences.pttScope === "windows_global" && <>
          <p className="muted-sm">仅 Windows 原生客户端支持。失焦后仍可按住发言；锁屏、休眠或切换设备后需完全松键再按。无法保证安全桌面或受保护游戏中的快捷键。</p>
          <button type="button" className="btn btn-subtle btn-sm" disabled={pttPending} onClick={() => void applyPtt()}>
            <RefreshCw size={13} /> 重新应用快捷键
          </button>
        </>}
      </div>

      <div className="settings-group">
        <h4>音频处理</h4>
        <SwitchRow label="回声消除（AEC，待接入）" hint="当前语音链路未接入回声参考，请使用耳机减少外放回声" checked={false} disabled onChange={() => {}} />
        <SwitchRow label="自动增益（AGC）" hint="平衡说话音量波动" checked={preferences.agc} onChange={(agc) => setPreferences({ agc })} />
        <p className="muted-sm">Opus 与前向纠错由每条已认证连接自动协商；兼容旧客户端时使用 IMA-ADPCM。实际编码与恢复次数可在房间和网络诊断中查看。</p>
        <SwitchRow label="静音省包" hint="基于语音活动检测抑制静音包，接收端仍使用丢包补偿" checked={preferences.dtx} onChange={(dtx) => setPreferences({ dtx })} />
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
    dockerStorageStatus,
    dockerCacheWarning,
    connectDockerServer,
    disconnectDockerServer,
    refreshDockerRooms,
    updateDockerAssistConfig,
  } = useLanVoxStore();
  const [authMode, setAuthMode] = useState<"login" | "register">("login");
  const [serverUrl, setServerUrl] = usePreference("serverUrlDraft");
  const [username, setUsername] = usePreference("serverUsername");
  const [password, setPassword] = useState("");
  const [rememberCredentials, setRememberCredentials] = useState(false);
  const [validation, setValidation] = useState("");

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
      password,
      mode: authMode,
      rememberCredentials: authMode === "login" && rememberCredentials && isTauri,
    });
    if (ok) {
      setPassword("");
      setRememberCredentials(false);
    }
  }

  return (
    <div className="settings-stack">
      <div className="settings-group">
        <h4>自建 Docker 服务器（账户 + 常驻多房 + 辅助组网）</h4>
        <p className="muted-sm">
          可与 EasyTier 配合管理常驻房间、成员和私有引导节点；SFU 媒体接入与自动切流仍待完成。
        </p>
        <p className="muted-sm" role="status" aria-label="凭据存储状态">{dockerStorageStatus}</p>
        {dockerCacheWarning && <p className="field-error" role="alert">旧缓存清理失败，敏感数据可能仍在本机存储；请检查存储权限。</p>}
        <button type="button" className="btn btn-subtle btn-sm" onClick={() => void disconnectDockerServer()}>
          清除保存凭据
        </button>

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
                <>
                  <a
                    href={`${dockerServer.serverUrl.replace(/\/+$/, "")}/admin`}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="btn btn-subtle btn-sm"
                  >
                    <ExternalLink size={12} /> 管理后台
                  </a>
                  <button
                    type="button"
                    className="btn btn-subtle btn-sm"
                    disabled={dockerBusy}
                    onClick={() => void refreshDockerRooms()}
                  >
                    {dockerBusy ? <Spinner /> : <RefreshCw size={12} />} 刷新
                  </button>
                </>
              )}
              <button type="button" className="btn btn-danger-ghost btn-sm" onClick={() => void disconnectDockerServer()}>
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
                onClick={() => { setAuthMode("register"); setRememberCredentials(false); }}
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
            {authMode === "login" && (
              <SwitchRow
                label="记住账号密码并自动登录"
                hint={isTauri ? "未勾选仍安全保存会话令牌；勾选后可在凭据过期或服务重启后自动重新登录。" : "浏览器环境仅保留本次会话，不能安全保存账号密码。"}
                checked={rememberCredentials}
                disabled={!isTauri}
                onChange={setRememberCredentials}
              />
            )}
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
          label="自动注入服务器 EasyTier 引导 / 中继节点"
          hint={
            dockerServer.assistEasyTierNodes.length > 0
              ? `已同步 ${dockerServer.easyTierNodeGroups.filter((g) => g.enabled).length || 1} 组共 ${dockerServer.assistEasyTierNodes.length} 个节点（优先：${dockerServer.assistEasyTierNodes[0]}）`
              : dockerServer.assistEasyTierRelay
                ? `当前地址：${dockerServer.assistEasyTierRelay}`
                : "挂载服务器后自动获取；可在服务器管理后台配置多组节点"
          }
          checked={dockerServer.autoInjectRelay}
          onChange={(autoInjectRelay) => updateDockerAssistConfig({ autoInjectRelay })}
        />
        {dockerServer.connected && dockerServer.easyTierNodeGroups.length > 0 && (
          <div className="settings-stack">
            {dockerServer.easyTierNodeGroups.map((group) => (
              <div className="connected-box" key={group.id}>
                <div>
                  <strong>
                    {group.name}
                    {group.region ? ` · ${group.region}` : ""}{" "}
                    <Tag tone={group.enabled ? "green" : "neutral"}>
                      {group.enabled ? `${group.nodes.length} 节点` : "已停用"}
                    </Tag>
                  </strong>
                  <small className="mono">{group.nodes.join(", ")}</small>
                </div>
                <Tag tone={group.role === "relay" ? "amber" : group.role === "mesh" ? "accent" : "green"}>
                  {group.role === "relay" ? "中继" : group.role === "mesh" ? "组网" : "组网+中继"}
                </Tag>
              </div>
            ))}
          </div>
        )}
        <SwitchRow
          label="自动回落 SFU（待接入）"
          hint={dockerServer.sfuEndpoint ? `已配置节点：${dockerServer.sfuEndpoint}；当前尚不切流` : "SFU 媒体协议接入完成后开放"}
          checked={false}
          disabled
          onChange={() => {}}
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

function PreferencesTab() {
  const store = useLanVoxStore();
  const [importText, setImportText] = useState("");
  const [preview, setPreview] = useState<PreferencesProfile | null>(null);
  const [error, setError] = useState("");
  const [status, setStatus] = useState("");
  const [confirmReset, setConfirmReset] = useState(false);
  const [readingFile, setReadingFile] = useState(false);
  const fileVersion = useRef(0);
  const locked = store.snapshot.connected || Boolean(store.busy) || store.dockerBusy || store.audioPending > 0;
  const exported = useMemo(() => {
    try { return { text: store.exportPreferences(), error: "" }; }
    catch (error) { return { text: "", error: describeError(error) }; }
  }, [store.preferences, store.displayName]);
  const exportText = exported.text;
  const cache = preferenceCacheSummary();

  function editImport(text: string) {
    fileVersion.current += 1;
    setImportText(text);
    setPreview(null);
    setError("");
    setStatus("");
  }

  function validate(text: string) {
    setError("");
    setStatus("");
    setPreview(null);
    try { setPreview(parsePreferencesImport(text)); }
    catch (error) { setError(describeError(error)); }
  }

  async function readFile(file: File | undefined) {
    if (!file) return;
    const version = ++fileVersion.current;
    setError("");
    setStatus("");
    setPreview(null);
    if (file.size > MAX_PREFERENCES_FILE_BYTES) {
      setError("配置文件不能超过 64 KiB。");
      return;
    }
    setReadingFile(true);
    try {
      const text = await file.text();
      if (version !== fileVersion.current) return;
      setImportText(text);
      validate(text);
    } catch { if (version === fileVersion.current) setError("读取配置文件失败，请重新选择或粘贴配置。"); }
    finally { setReadingFile(false); }
  }

  async function apply(action: () => void | Promise<void>, message: string) {
    setError("");
    setStatus("");
    try {
      await action();
      setStatus(message);
      setConfirmReset(false);
      setPreview(null);
    } catch (error) { setError(describeError(error)); }
  }

  function download() {
    if (exported.error) { setError(exported.error); return; }
    const url = URL.createObjectURL(new Blob([exportText], { type: "application/json;charset=utf-8" }));
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = "lanvox-preferences-v1.json";
    document.body.append(anchor);
    anchor.click();
    anchor.remove();
    // WebView download handling may read the URL after click returns.
    setTimeout(() => URL.revokeObjectURL(url), 30_000);
  }

  async function copyConfiguration() {
    if (exported.error) { setError(exported.error); return; }
    try {
      await navigator.clipboard.writeText(exportText);
      setStatus("已复制配置。");
      setError("");
    } catch { setError("剪贴板不可用，请选中上方 JSON 手动复制。"); }
  }

  return (
    <div className="settings-stack">
      <div className="settings-group">
        <h4>配置导出</h4>
        <p className="muted-sm">
          保存昵称、房间与引导节点、音视频和观看偏好。仅导出偏好白名单，不包含登录会话、身份密钥、密码或房票；
          连接地址的用户凭证、路径、查询参数与片段会移除，私有服务器子路径需在导入后补充。
        </p>
        <label className="field">
          <span>可导出的配置 JSON</span>
          <textarea value={exportText} readOnly rows={6} spellCheck={false} />
        </label>
        {exported.error && <p className="field-error" role="alert">{exported.error}</p>}
        <div className="server-bar-actions">
          <button type="button" className="btn btn-subtle btn-sm" disabled={Boolean(exported.error)} onClick={download}>
            <Download size={12} /> 下载配置 JSON
          </button>
          <button type="button" className="btn btn-subtle btn-sm" disabled={Boolean(exported.error)} onClick={() => void copyConfiguration()}>复制配置</button>
        </div>
      </div>
      <div className="settings-group">
        <h4>配置导入</h4>
        <p className="muted-sm">选择不超过 64 KiB 的 v1 JSON，或粘贴导出的内容。先校验预览，再替换偏好；不会自动入房或开始共享。</p>
        {locked && <p className="muted-sm">请先退出房间并等待当前操作完成，再导入、重置或撤销配置。</p>}
        <label className="field">
          <span>选择配置文件</span>
          <input type="file" accept=".json,application/json" disabled={locked || readingFile}
            onChange={(event) => {
              void readFile(event.target.files?.[0]);
              event.target.value = "";
            }} />
        </label>
        <label className="field">
          <span>待导入配置 JSON</span>
          <textarea value={importText} rows={6} spellCheck={false} disabled={locked || readingFile}
            onChange={(event) => editImport(event.target.value)} />
        </label>
        <button type="button" className="btn btn-subtle btn-sm" disabled={locked || readingFile || !importText.trim()}
          onClick={() => validate(importText)}>{readingFile ? <Spinner /> : <FileJson size={12} />} 校验配置</button>
        {preview && (
          <div className="connected-box">
            <div>
              <strong>校验通过：{preview.displayName || "未填写昵称"}</strong>
              <small>房间：{preview.preferences.roomName || "未命名"} · {preview.preferences.networkMode} · {preview.preferences.theme === "dark" ? "深色" : "浅色"}主题</small>
            </div>
            <button type="button" className="btn btn-primary btn-sm" disabled={locked}
              onClick={() => apply(() => store.importPreferences(importText), "配置已导入并保存；可以撤销本次替换。")}>应用导入配置</button>
          </div>
        )}
      </div>
      <div className="settings-group">
        <h4>本地缓存概览</h4>
        <p className="muted-sm">仅显示已知配置项的 UTF-8 内容大小，不显示账户令牌和房票。窗口几何由原生插件单独管理。</p>
        {cache.map((entry) => (
          <div className="settings-group-head" key={entry.label}><span>{entry.label}</span><small>{entry.bytes.toLocaleString()} B</small></div>
        ))}
        <p className="muted-sm">恢复默认只重置昵称及主客户端偏好，保留服务器登录、常驻房列表、独立观看窗口及原生窗口位置。撤销记录仅保留到本次应用关闭。</p>
        <div className="server-bar-actions">
          {confirmReset ? (
            <>
              <button type="button" className="btn btn-danger-ghost btn-sm" disabled={locked}
                onClick={() => apply(store.resetPreferences, "偏好已恢复默认；可以撤销本次重置。")}>确认恢复默认偏好</button>
              <button type="button" className="btn btn-subtle btn-sm" onClick={() => setConfirmReset(false)}>取消重置</button>
            </>
          ) : (
            <button type="button" className="btn btn-danger-ghost btn-sm" disabled={locked} onClick={() => setConfirmReset(true)}>
              <RotateCcw size={12} /> 恢复默认偏好
            </button>
          )}
          <button type="button" className="btn btn-subtle btn-sm" disabled={locked || !store.canUndoPreferences}
            onClick={() => apply(store.undoPreferences, "已恢复替换前的偏好。")}>撤销上次配置替换</button>
        </div>
      </div>
      {error && <p className="field-error" role="alert">{error}</p>}
      {status && <p className="muted-sm" role="status">{status}</p>}
    </div>
  );
}

function OverlayTab() {
  const { preferences, setPreferences } = useLanVoxStore();
  return (
    <div className="settings-stack">
      <div className="settings-group">
        <h4>共享画面观看</h4>
        <p className="muted-sm">房间共享区域支持全屏、悬浮小窗和独立置顶窗口。双击画面切换全屏，Esc 返回；独立窗口可拖动、缩放和取消置顶。</p>
        <SwitchRow label="默认使用悬浮小窗观看" hint="记住观看方式，下次进入房间时恢复"
          checked={preferences.viewerMode === "mini"}
          onChange={(enabled) => setPreferences({ viewerMode: enabled ? "mini" : "embedded" })} />
        <SwitchRow label="显示画面统计" hint="显示帧率、分辨率和丢帧信息"
          checked={preferences.viewerStats} onChange={(viewerStats) => setPreferences({ viewerStats })} />
      </div>
      <div className="settings-group">
        <h4>游戏内悬浮窗（Phase 2）</h4>
        <SwitchRow
          label="游戏内透明悬浮窗（待接入）"
          hint="当前可用独立置顶观看窗口；透明游戏叠加界面尚未实现"
          checked={false}
          disabled
          onChange={() => {}}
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
    { id: "preferences", label: "配置与缓存", icon: FileJson },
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
            {settingsTab === "preferences" && <PreferencesTab />}
          </div>
        </div>
      </div>
    </dialog>
  );
}
