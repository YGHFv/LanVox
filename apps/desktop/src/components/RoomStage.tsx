import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  AppWindow,
  AudioLines,
  CheckCircle2,
  Expand,
  Maximize2,
  PictureInPicture2,
  ExternalLink,
  Eye,
  Mic,
  MicOff,
  Headphones,
  Monitor,
  Play,
  Radio,
  RefreshCw,
  ScreenShare,
  Square,
  UserPlus,
  Users,
  Volume2,
  X,
} from "lucide-react";
import {
  emptyVideoTelemetry,
  isBrowserDemo,
  isTauri,
  lanvoxApi,
  type CaptureSourceDescriptor,
  type VideoTelemetry,
  type VideoStageTiming,
  type RoomVoiceStatus,
} from "../lib/lanvoxApi";
import { useLanVoxStore, usePreference, type Preferences } from "../store/useLanVoxStore";
import { VideoCanvas } from "./VideoCanvas";
import { GameAudioPanel } from "./GameAudioPanel";
import { RoomStageAndroid } from "./RoomStageAndroid";
import { LinuxScreenShareControls } from "./LinuxScreenShareControls";
import { openViewerWindow } from "../lib/viewerWindow";
import { useViewerFullscreen } from "../lib/useViewerFullscreen";
import { measuredRttLabel, recommendationLabel, selectedMediaLabel } from "../lib/mediaPath";
import { NetworkPanel } from "./NetworkPanel";
import { pttStatusLabel } from "../lib/ptt";
import { CopyInvite, IconButton, Select, Tag, peerName } from "./ui";

interface PreviewCaptureSource {
  id: string;
  kind: "window" | "monitor";
  title: string;
  resolution: string;
  primary?: boolean;
}

function nativeVoiceMessage(status: RoomVoiceStatus | null): string {
  if (!status) return "语音状态暂不可用，正在查询原生服务。";
  switch (status.phase) {
    case "preparing_native": return "正在申请麦克风权限并准备语音服务，请留意系统提示。";
    case "waiting_for_peer": return "语音已准备，等待已认证的队友连接。";
    case "starting_media": return "正在启动语音设备。";
    case "media_running": return "语音设备已启动。";
    case "stopped": return "语音已停止，可手动启动。";
    case "failed": return status.reason === "device_error"
      ? "语音设备启动失败，请检查设备后手动重试。"
      : "语音未能启动，可手动重试。";
    case "interrupted": {
      switch (status.reason) {
        case "focus_loss": case "focus_transient": case "focus_duck":
          return "语音已被其他通话或系统音频中断；返回前台后可手动恢复。";
        case "permission_revoked": return "麦克风权限已撤销；请允许录音后手动恢复语音。";
        case "notification_stop": return "语音已从通知中停止，可手动恢复。";
        case "service_destroyed": return "语音服务已停止，返回前台后可手动恢复。";
        case "activity_destroyed": return "应用页面重建后语音已停止，可手动恢复。";
        case "device_error": return "语音设备发生错误，请检查设备后手动恢复。";
        default: return "语音已中断，可手动恢复。";
      }
    }
  }
}

const fallbackPreviewSources: PreviewCaptureSource[] = [
  { id: "win-game-1", kind: "window", title: "游戏窗口（演示）", resolution: "1920 × 1080" },
  { id: "win-game-2", kind: "window", title: "当前前台应用窗口", resolution: "2560 × 1440" },
  { id: "mon-primary", kind: "monitor", title: "主显示器 1（DXGI Desktop）", resolution: "2560 × 1440", primary: true },
  { id: "mon-secondary", kind: "monitor", title: "副显示器 2", resolution: "1920 × 1080" },
];

function mapNativeSource(src: CaptureSourceDescriptor): PreviewCaptureSource {
  return {
    id: src.id,
    kind: src.kind === "Window" ? "window" : "monitor",
    title: src.title,
    resolution: src.width > 0 && src.height > 0 ? `${src.width} × ${src.height}` : "系统默认",
    primary: src.is_primary,
  };
}

function timingLabel(timing: VideoStageTiming | undefined): string {
  if (!timing || !timing.samples || timing.last_ms === null || timing.ewma_ms === null) return "未测量";
  return `${timing.last_ms.toFixed(1)} / ${timing.ewma_ms.toFixed(1)} ms`;
}

function codecBackendLabel(backend: string | undefined): string {
  switch (backend) {
    case "software_openh264": return "OpenH264 软件";
    case "software_lanvox_screen": return "LVSC 软件";
    case "software_lanvox_screen_h264": return "LVSC/H.264 软件";
    default: return "后端未标记";
  }
}

function captureLabel(telemetry: VideoTelemetry): string {
  switch (telemetry.capture_state) {
    case "active": return telemetry.preview_valid ? "预览推流中" : "等待有效画面";
    case "waiting_frame": return "等待首个有效画面";
    case "resize_pending": return "窗口尺寸变化，等待新画面";
    case "stopped": return "共享已停止";
    case "failed": return "共享已终止，请重新选择源";
    default: return "采集状态尚未确认";
  }
}

function captureBackendLabel(telemetry: VideoTelemetry): string {
  switch (telemetry.capture_backend) {
    case "wgc_cpu": return "WGC 窗口采集 · CPU 读回";
    case "desktop_compatible": return "桌面采集（DXGI/GDI）";
    case "synthetic": return "演示画面";
    default: return "采集后端尚未确认";
  }
}

function ScreenStage() {
  const { preferences, platformInfo, videoCapabilities, remoteVideoPeers, setPreferences, notify } = useLanVoxStore();
  const stageRef = useRef<HTMLElement>(null);
  const { fullscreen, toggleFullscreen } = useViewerFullscreen(stageRef);
  const mini = preferences.viewerMode === "mini" && !fullscreen;
  const [pickerOpen, setPickerOpen] = useState(false);
  const [sourceKind, setSourceKind] = usePreference("sourceKind");
  const [sources, setSources] = useState<PreviewCaptureSource[]>(isTauri ? [] : fallbackPreviewSources);
  const [sourcesLoading, setSourcesLoading] = useState(false);
  const [usingNativeSources, setUsingNativeSources] = useState(false);
  const [selectedSource, setSelectedSource] = useState<PreviewCaptureSource | null>(null);
  const [sharing, setSharing] = useState(false);
  const [shareBusy, setShareBusy] = useState(false);
  const [videoTelemetry, setVideoTelemetry] = useState<VideoTelemetry>(emptyVideoTelemetry);
  const [liveFrames, setLiveFrames] = useState(0);
  const [watchPeerId, setWatchPeerId] = useState<string | null>(null);
  const shareOperation = useRef(0);
  const sourceRequest = useRef(0);
  const operationBusy = useRef(false);
  const sharingRef = useRef(sharing);
  sharingRef.current = sharing;
  const live = sharing && videoTelemetry.capture_state === "active" && videoTelemetry.preview_valid === true;
  const linuxCapturePlatform = isTauri && platformInfo?.os === "linux";

  const watchedPeer = watchPeerId ? remoteVideoPeers.find((p) => p.peer_id === watchPeerId) ?? null : null;

  useEffect(() => {
    if (watchPeerId && !remoteVideoPeers.some((p) => p.peer_id === watchPeerId)) {
      setWatchPeerId(null);
    }
  }, [watchPeerId, remoteVideoPeers]);

  useEffect(() => {
    return () => {
      ++shareOperation.current;
      ++sourceRequest.current;
      if (isTauri && !linuxCapturePlatform) void lanvoxApi.stopScreenShare().catch(() => {});
    };
  }, [linuxCapturePlatform]);

  useEffect(() => {
    if (!sharing) return;
    let disposed = false;
    if (!isTauri) {
      const targetMs = preferences.fps === "120" ? 16 : 33;
      const timer = setInterval(() => setLiveFrames((n) => n + 1), targetMs * 8);
      return () => clearInterval(timer);
    }
    let inFlight = false;
    const poll = async () => {
      if (inFlight || disposed || operationBusy.current) return;
      inFlight = true;
      const operation = shareOperation.current;
      try {
        const telemetry = await lanvoxApi.getVideoTelemetry();
        if (disposed || operation !== shareOperation.current) return;
        setVideoTelemetry(telemetry);
        if (telemetry.capture_state === "stopped" || telemetry.capture_state === "failed") {
          ++sourceRequest.current;
          setSourcesLoading(false);
          setSharing(false);
          setSelectedSource(null);
          setPreferences({ sourceTitle: "" });
        }
      } catch {
        if (!disposed && operation === shareOperation.current) setVideoTelemetry((current) => ({
          ...current, capture_state: "unknown", preview_valid: false,
        }));
      } finally {
        inFlight = false;
      }
    };
    void poll();
    const timer = setInterval(() => void poll(), 600);
    return () => {
      disposed = true;
      clearInterval(timer);
    };
  }, [sharing, preferences.fps]);

  async function beginShare(source: PreviewCaptureSource, settings = preferences) {
    if (linuxCapturePlatform || operationBusy.current) return;
    const operation = ++shareOperation.current;
    operationBusy.current = true;
    setShareBusy(true);
    setSelectedSource(source);
    setVideoTelemetry(emptyVideoTelemetry());
    try {
      const [maxWidth, maxHeight] = settings.resolution === "1440p" ? [2560, 1440] : [1920, 1080];
      const targetFps = Number(settings.fps);
      const telemetry = await lanvoxApi.startScreenShare(source.id, maxWidth, maxHeight, targetFps);
      if (operation !== shareOperation.current) return;
      setSelectedSource(source);
      setVideoTelemetry(telemetry);
      setLiveFrames(0);
      setSharing(telemetry.active);
      if (telemetry.capture_state === "failed" || telemetry.capture_state === "stopped") {
        ++sourceRequest.current;
        setSourcesLoading(false);
        setSelectedSource(null);
        setPreferences({ sourceTitle: "" });
      }
      notify(`「${source.title}」：${captureLabel(telemetry)}`);
    } catch (error) {
      // Replacing a source can stop the old native pipeline before failing.
      // Reflect that state instead of leaving a stale LIVE indicator behind.
      const current = await lanvoxApi.getVideoTelemetry().catch(() => emptyVideoTelemetry());
      if (operation !== shareOperation.current) return;
      setVideoTelemetry(current);
      setSharing(current.active);
      if (!current.active) {
        ++sourceRequest.current;
        setSourcesLoading(false);
        setSelectedSource(null);
        setPreferences({ sourceTitle: "" });
      }
      notify(`启动屏幕共享失败：${error instanceof Error ? error.message : String(error)}`);
    } finally {
      if (operation === shareOperation.current) {
        operationBusy.current = false;
        setShareBusy(false);
      }
    }
  }

  async function endShare() {
    if (linuxCapturePlatform) return;
    const operation = ++shareOperation.current;
    ++sourceRequest.current;
    setSourcesLoading(false);
    operationBusy.current = true;
    setShareBusy(true);
    setSharing(false);
    setLiveFrames(0);
    try {
      const telemetry = await lanvoxApi.stopScreenShare();
      if (operation !== shareOperation.current) return;
      setVideoTelemetry(telemetry);
      notify(telemetry.capture_cleanup_confirmed ? "已停止屏幕共享" : "停止已请求，原生资源退出尚未确认");
    } catch {
      if (operation === shareOperation.current) {
        setVideoTelemetry(emptyVideoTelemetry());
        notify("停止状态尚未确认，请重试");
      }
    } finally {
      if (operation === shareOperation.current) {
        operationBusy.current = false;
        setShareBusy(false);
      }
    }
  }

  async function loadCaptureSources() {
    if (linuxCapturePlatform) return;
    const request = ++sourceRequest.current;
    if (!isTauri) {
      setSources(fallbackPreviewSources);
      setSelectedSource((current) => current ?? fallbackPreviewSources.find((item) => item.kind === preferences.sourceKind && item.title === preferences.sourceTitle) ?? null);
      setUsingNativeSources(false);
      return;
    }
    setSourcesLoading(true);
    try {
      const nativeList = await lanvoxApi.listCaptureSources();
      if (request !== sourceRequest.current) return;
      const mapped = nativeList.map(mapNativeSource);
      setSources(mapped);
      // Restoring a display choice never grants native source authority.
      setSelectedSource((current) => {
        if (current) return sharingRef.current ? current : mapped.find((item) => item.id === current.id) ?? null;
        return preferences.sourceTitle ? mapped.find((item) => item.kind === preferences.sourceKind && item.title === preferences.sourceTitle) ?? null : null;
      });
      setUsingNativeSources(true);
    } catch {
      if (request !== sourceRequest.current) return;
      setSources([]);
      setUsingNativeSources(false);
      notify("无法读取系统共享源，请刷新后重试。");
    } finally {
      if (request === sourceRequest.current) setSourcesLoading(false);
    }
  }

  useEffect(() => {
    void loadCaptureSources();
  }, []);

  useEffect(() => {
    if (pickerOpen) void loadCaptureSources();
  }, [pickerOpen]);

  const filteredSources = sources.filter((s) => s.kind === sourceKind);

  return (
    <>
      {mini && <div className="stage-mini-placeholder">
        <PictureInPicture2 size={24} />
        <strong>共享画面已移至悬浮小窗</strong>
        <button className="btn btn-subtle btn-sm" onClick={() => setPreferences({ viewerMode: "embedded" })}>返回房间内观看</button>
      </div>}
      <section ref={stageRef} className={`panel stage-panel ${fullscreen ? "is-immersive" : ""} ${mini ? "is-mini" : ""} ${preferences.viewerStats ? "" : "hide-video-stats"}`} aria-label="屏幕共享">
      <div className="stage-head">
        <span className="stage-title">
          <Monitor size={14} /> 屏幕共享
          <Tag tone={watchedPeer || sharing || selectedSource ? "green" : "neutral"}>
            {watchedPeer
              ? `观看 ${peerName(watchedPeer.peer_id)}`
              : sharing
                ? captureLabel(videoTelemetry)
                : selectedSource
                  ? "已选择，启动时验证"
                  : "选择共享源"}
          </Tag>
        </span>
        <div className="stage-head-right">
          {remoteVideoPeers.length > 0 && (
            <div className="stage-watch-tabs" role="tablist" aria-label="观看画面切换">
              <button
                type="button"
                role="tab"
                aria-selected={!watchPeerId}
                className={`stage-watch-pill ${!watchPeerId ? "is-active" : ""}`}
                onClick={() => setWatchPeerId(null)}
              >
                我的共享
              </button>
              {remoteVideoPeers.map((rp) => (
                <button
                  key={rp.peer_id}
                  type="button"
                  role="tab"
                  aria-selected={watchPeerId === rp.peer_id}
                  className={`stage-watch-pill ${watchPeerId === rp.peer_id ? "is-active" : ""}`}
                  onClick={() => setWatchPeerId(rp.peer_id)}
                >
                  {peerName(rp.peer_id)}
                </button>
              ))}
            </div>
          )}
          <span className="mono muted">
            {preferences.resolution} · {preferences.fps} FPS · {preferences.codec}
          </span>
          <IconButton label={preferences.viewerFit === "contain" ? "填满窗口（裁剪边缘）" : "适应画面（完整显示）"}
            onClick={() => setPreferences({ viewerFit: preferences.viewerFit === "contain" ? "cover" : "contain" })}>
            <Monitor size={14} />
          </IconButton>
          <IconButton label={preferences.viewerStats ? "隐藏画面统计" : "显示画面统计"} aria-pressed={preferences.viewerStats}
            onClick={() => setPreferences({ viewerStats: !preferences.viewerStats })}><Eye size={14} /></IconButton>
          {isTauri && <IconButton label="独立置顶窗口观看" onClick={() => {
            void openViewerWindow(watchPeerId ?? "local", watchedPeer ? peerName(watchedPeer.peer_id) : selectedSource?.title ?? "我的共享")
              .catch((error: unknown) => notify(`打开观看窗口失败：${String(error)}`));
          }}><ExternalLink size={14} /></IconButton>}
          <IconButton label={mini ? "返回房间内观看" : "悬浮小窗观看"} disabled={fullscreen}
            onClick={() => setPreferences({ viewerMode: mini ? "embedded" : "mini" })}><PictureInPicture2 size={14} /></IconButton>
          <IconButton label={fullscreen ? "退出全屏" : "全屏观看"} onClick={() => {
            void toggleFullscreen().catch((error: unknown) => notify(`全屏切换失败：${String(error)}`));
          }}>
            {fullscreen ? <Maximize2 size={14} /> : <Expand size={14} />}
          </IconButton>
        </div>
      </div>

      <div className="stage-viewport" onDoubleClick={(event) => {
        if ((event.target as HTMLElement).closest("button, input, select")) return;
        void toggleFullscreen().catch((error: unknown) => notify(`全屏切换失败：${String(error)}`));
      }}>
        {watchedPeer ? (
          <div className="stage-live-wrap">
            <VideoCanvas key={watchedPeer.peer_id} source={watchedPeer.peer_id} fit={preferences.viewerFit} />
            <div className="stage-live-bar">
              <div className="stage-live-metrics mono">
                <span className="dot green" />
                <span>REMOTE</span>
                <span>{peerName(watchedPeer.peer_id)}</span>
                {watchedPeer.width > 0 && (
                  <span>
                    {watchedPeer.width}×{watchedPeer.height}
                  </span>
                )}
                <span>解码 #{watchedPeer.frames_decoded}</span>
                <span title={`本机解码最近值 / EWMA，${watchedPeer.decode_timing?.samples ?? 0} 次调用；不含网络和绘制时间`}>
                  解码 {timingLabel(watchedPeer.decode_timing)}
                </span>
                <span>{codecBackendLabel(watchedPeer.decoder_backend)}解码</span>
                <span title="当前观看途径：CPU RGBA → JPEG 压缩 → Tauri IPC → WebView Canvas；并非零拷贝原生渲染">
                  JPEG IPC → Canvas
                </span>
                {watchedPeer.dropped_frames > 0 && (
                  <span className="text-amber">丢帧 {watchedPeer.dropped_frames}</span>
                )}
                {watchedPeer.keyframe_requested && <span className="text-amber">PLI 恢复中</span>}
              </div>
              <div className="stage-live-actions">
                <button
                  type="button"
                  className="btn btn-subtle btn-sm"
                  onClick={() => setWatchPeerId(null)}
                >
                  返回本地画面
                </button>
              </div>
            </div>
          </div>
        ) : pickerOpen ? (
          <div className="source-picker">
            <div className="source-picker-head">
              <div className="seg-control seg-inline" role="tablist" aria-label="共享源类型">
                <button
                  type="button"
                  role="tab"
                  aria-selected={sourceKind === "window"}
                  className={sourceKind === "window" ? "is-active" : ""}
                  onClick={() => setSourceKind("window")}
                >
                  <AppWindow size={12} /> 游戏窗口
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={sourceKind === "monitor"}
                  className={sourceKind === "monitor" ? "is-active" : ""}
                  onClick={() => setSourceKind("monitor")}
                >
                  <Monitor size={12} /> 整块屏幕
                </button>
              </div>
              <div className="server-bar-actions">
                {usingNativeSources && <Tag tone="green">原生枚举</Tag>}
                <IconButton label="刷新共享源" disabled={sourcesLoading} onClick={() => void loadCaptureSources()}>
                  <RefreshCw size={13} className={sourcesLoading ? "spin-icon" : ""} />
                </IconButton>
                <IconButton label="取消选择" onClick={() => setPickerOpen(false)}>
                  <X size={14} />
                </IconButton>
              </div>
            </div>
            <div className="source-grid">
              {filteredSources.length === 0 ? (
                <div className="sidebar-empty">
                  {sourcesLoading ? "正在扫描系统窗口与显示器…" : "当前分类下未检测到可捕获目标"}
                </div>
              ) : (
                filteredSources.map((src) => {
                  const active = selectedSource?.id === src.id;
                  return (
                    <button
                      key={src.id}
                      type="button"
                      className={`source-card ${active ? "is-active" : ""}`}
                      disabled={shareBusy}
                      onClick={() => {
                        setPreferences({ sourceTitle: src.title, sourceKind: src.kind });
                        setPickerOpen(false);
                        if (sharing) {
                          void beginShare(src);
                        } else {
                          setSelectedSource(src);
                          notify(
                            `已选择共享源「${src.title}」，编码参数 ${preferences.resolution} ${preferences.fps}FPS ${preferences.codec}`,
                          );
                        }
                      }}
                    >
                      <div className="source-thumb" aria-hidden="true">
                        {src.kind === "window" ? <AppWindow size={18} /> : <Monitor size={18} />}
                      </div>
                      <div className="source-meta">
                        <strong>{src.title}</strong>
                        <small className="mono">
                          {src.resolution}
                          {src.primary ? " · 主屏" : ""}
                        </small>
                      </div>
                    </button>
                  );
                })
              )}
            </div>
          </div>
        ) : selectedSource && sharing ? (
          <div className="stage-live-wrap">
            {isTauri && <VideoCanvas source="local" fit={preferences.viewerFit} />}
            {!isTauri && (
              <div className="source-ready-box">
                <Monitor size={28} className="text-green" />
                <strong>正在共享：{selectedSource.title}</strong>
                <small className="mono">
                  {videoTelemetry.last_error
                    ? `采集提示：${videoTelemetry.last_error}`
                    : `${selectedSource.resolution} → ${preferences.resolution} · ${preferences.fps} FPS · ${preferences.codec}`}
                </small>
              </div>
            )}
            <div className="stage-live-bar">
              <div className="stage-live-metrics mono">
                <span className={`dot ${live ? "green" : ""}`} />
                <span>{live ? isTauri ? "LIVE" : "演示" : captureLabel(videoTelemetry)}</span>
                <span>
                  {videoTelemetry.width > 0
                    && live ? `${videoTelemetry.width}×${videoTelemetry.height}`
                    : "等待实际尺寸"}
                </span>
                <span>
                  {isTauri
                    ? `${videoTelemetry.actual_fps.toFixed(1)} FPS`
                    : `${preferences.fps} FPS`}
                </span>
                {isTauri && <span title="本机实际编码输出速率，不代表网络可用带宽">输出 {videoTelemetry.bitrate_kbps} kbps</span>}
                {isTauri && videoTelemetry.target_bitrate_kbps !== null && <span title="按当前成员的发送压力调整的编码预算；持续健康活动后缓慢恢复，不代表接收端确认速率">目标 {videoTelemetry.target_bitrate_kbps} kbps</span>}
                {isTauri && <>
                  <span>{captureBackendLabel(videoTelemetry)}</span>
                  <span title={`本机采集、校验与初始缩放最近值 / EWMA，${videoTelemetry.capture_timing?.samples ?? 0} 次调用；不含传输和绘制时间`}>
                    采集/缩放 {timingLabel(videoTelemetry.capture_timing)}
                  </span>
                  <span title={`本机编码最近值 / EWMA，${videoTelemetry.encode_timing?.samples ?? 0} 次调用（含重试和失败）；不代表端到端延迟`}>
                    编码 {timingLabel(videoTelemetry.encode_timing)}
                  </span>
                  <span>{codecBackendLabel(videoTelemetry.encoder_backend)}编码</span>
                  <span title="当前预览途径：CPU RGBA → JPEG 压缩 → Tauri IPC → WebView Canvas；并非零拷贝原生渲染">
                    JPEG IPC → Canvas
                  </span>
                </>}
                <span>
                  帧 #{isTauri ? videoTelemetry.encoded_frames : liveFrames}
                </span>
                {isTauri && videoTelemetry.dropped_frames > 0 && (
                  <span className="text-amber">丢帧 {videoTelemetry.dropped_frames}</span>
                )}
              </div>
              <div className="stage-live-actions">
                <button type="button" className="btn btn-subtle btn-sm" onClick={() => setPickerOpen(true)}>
                  切换源
                </button>
                <button
                  type="button"
                  className="btn btn-danger-ghost btn-sm"
                  onClick={() => void endShare()}
                >
                  <Square size={11} /> 停止共享
                </button>
              </div>
            </div>
          </div>
        ) : selectedSource ? (
          <div className="source-ready-box">
            <CheckCircle2 size={24} className="text-green" />
            <strong>已选定：{selectedSource.title}</strong>
            <small className="mono">
              {captureLabel(videoTelemetry)}{videoTelemetry.last_error ? ` · ${videoTelemetry.last_error}` : ""}<br />
              {selectedSource.resolution} → 目标 {preferences.resolution} · {preferences.fps} FPS · {preferences.codec} ·{" "}
              麦克风语音 · 进程内录待接入
            </small>
            <div className="source-ready-actions">
              <button
                type="button"
                className="btn btn-primary btn-sm"
                disabled={shareBusy}
                onClick={() => void beginShare(selectedSource)}
              >
                <Play size={12} /> {shareBusy ? "启动中…" : "开始共享"}
              </button>
              <button type="button" className="btn btn-subtle btn-sm" onClick={() => setPickerOpen(true)}>
                切换共享源
              </button>
              <button
                type="button"
                className="btn btn-danger-ghost btn-sm"
                onClick={() => {
                  void endShare();
                  setSelectedSource(null);
                  setPreferences({ sourceTitle: "" });
                }}
              >
                取消选源
              </button>
            </div>
          </div>
        ) : (
          <div className="stage-placeholder">
            <ScreenShare size={24} className="muted-icon" />
            <strong>{linuxCapturePlatform ? "屏幕共享" : "暂无屏幕共享"}</strong>
            <small>
              {linuxCapturePlatform ? "可在此观看队友共享。" : videoCapabilities
                ? `系统候选采集接口：${videoCapabilities.capture_backends.join(" / ") || "未报告"}（以启动结果为准） · ${
                    "麦克风语音"
                  } · 上限 ${videoCapabilities.max_fps} FPS`
                  : "正在检测屏幕采集能力…"}
            </small>
            {!linuxCapturePlatform && <button type="button" className="btn btn-subtle btn-sm" onClick={() => setPickerOpen(true)}>
              选择共享窗口 / 屏幕
            </button>}
          </div>
        )}
        {!sharing && !selectedSource && (videoTelemetry.capture_state === "failed" || videoTelemetry.capture_state === "stopped") && <p role="status">
          {captureLabel(videoTelemetry)}{videoTelemetry.last_error ? ` · ${videoTelemetry.last_error}` : ""}
          {!videoTelemetry.capture_cleanup_confirmed ? " · 原生资源退出尚未确认" : ""}
        </p>}
      </div>

      {linuxCapturePlatform ? <LinuxScreenShareControls /> : <div className="stage-toolbar">
        <div className="toolbar-field">
          <span>分辨率</span>
          <Select
            compact
            ariaLabel="分辨率"
            value={preferences.resolution}
            options={[
              { value: "1080p", label: "1080p" },
              { value: "1440p", label: "1440p" },
            ]}
            onChange={(resolution) => {
              const settings = { ...preferences, resolution: resolution as Preferences["resolution"] };
              setPreferences(settings); if (sharing && selectedSource) void beginShare(selectedSource, settings);
            }}
          />
        </div>
        <div className="toolbar-field">
          <span>帧率</span>
          <Select
            compact
            ariaLabel="帧率"
            value={preferences.fps}
            options={[
              { value: "60", label: "60 FPS" },
              { value: "120", label: "120 FPS" },
            ]}
            onChange={(fps) => {
              const settings = { ...preferences, fps: fps as Preferences["fps"] };
              setPreferences(settings); if (sharing && selectedSource) void beginShare(selectedSource, settings);
            }}
          />
        </div>
        <div className="toolbar-field">
          <span>编码</span>
          <Select
            compact
            ariaLabel="编码"
            value={preferences.codec}
            options={[
              { value: "H.264", label: "H.264（软件）" },
            ]}
            onChange={(codec) => setPreferences({ codec: codec as Preferences["codec"] })}
          />
        </div>
      </div>}
      {fullscreen && <div className="viewer-hint">双击画面切换全屏 · Esc 退出全屏</div>}
    </section>
    <GameAudioPanel sharing={sharing} sourceId={selectedSource?.id ?? null} sourceGeneration={videoTelemetry.source_generation} shareBusy={shareBusy} />
    </>
  );
}

export function RoomStage() {
  const {
    snapshot,
    audioTelemetry,
    voiceCodecs,
    voiceLifecycle,
    voicePending,
    voiceError,
    startVoice,
    platformInfo,
    busy,
    displayName,
    dockerServer,
    inviteMemberToDockerRoom,
    netGraphOpen,
    pttEnabled,
    pttPressed,
    preferences,
    pttStatus,
    pressPtt,
    volumes,
    setVolume,
    joinDockerRoom,
    remoteVideoPeers,
  } = useLanVoxStore();
  const [inviteOpen, setInviteOpen] = useState(false);
  const [inviteInput, setInviteInput] = useState("");
  const [inviteError, setInviteError] = useState("");
  const [inviteBusy, setInviteBusy] = useState(false);
  const [retryWithLocalNodes, setRetryWithLocalNodes] = useState(false);
  const localNodes = preferences.bootstrap.split(/[\n,，]+/).map(node => node.trim()).filter(Boolean);
  useEffect(() => setRetryWithLocalNodes(false), [snapshot.local_peer_id, preferences.bootstrap]);
  const [volPeerId, setVolPeerId] = useState<string | null>(null);
  const nativeAndroidVoice = platformInfo?.os === "android" && isTauri;
  const mediaRunning = nativeAndroidVoice ? voiceLifecycle?.phase === "media_running" : audioTelemetry.running;
  const nativeCanStart = voiceLifecycle
    ? ["interrupted", "stopped", "failed"].includes(voiceLifecycle.phase)
    : Boolean(voiceError);
  const showVoiceStatus = nativeAndroidVoice || Boolean(audioTelemetry.last_device_error || voiceError || !audioTelemetry.running);
  const voiceButton = nativeAndroidVoice && voiceLifecycle?.phase === "interrupted" ? "恢复语音" :
    nativeAndroidVoice && voiceLifecycle?.phase === "stopped" ? "启动语音" : "重试语音";

  const activeDockerRoom = dockerServer.connected
    ? dockerServer.lobbyRooms.find((r) => r.roomId === dockerServer.activeRoomId) ?? null
    : null;

  const participants = [
    {
      id: snapshot.local_peer_id ?? "self", name: displayName, self: true,
      rtt: null as number | null, direct: true,
      sync: "fresh" as const, muted: snapshot.muted, deafened: snapshot.deafened, sharing: null,
    },
    ...snapshot.peers.map((peer) => ({
      id: peer.peer_id,
      name: peer.display_name || peerName(peer.peer_id),
      self: false,
      rtt: peer.rtt_ms,
      direct: peer.is_direct_p2p,
      sync: peer.member_sync_status ?? "unknown",
      muted: peer.member_sync_status === "fresh" ? peer.is_muted : null,
      deafened: peer.member_sync_status === "fresh" ? peer.is_deafened : null,
      sharing: peer.member_sync_status === "fresh" ? peer.screen_sharing : null,
    })),
  ];

  async function submitInvite(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!activeDockerRoom || inviteBusy) return;
    setInviteError("");
    setInviteBusy(true);
    try {
      const result = await inviteMemberToDockerRoom(activeDockerRoom.roomId, inviteInput);
      if (!result.ok) {
        setInviteError(result.message);
        return;
      }
      setInviteInput("");
    } finally {
      setInviteBusy(false);
    }
  }

  return (
    <div className={`room-grid ${netGraphOpen ? "has-inspector" : ""}`}>
      <main className="room-main">
        {isBrowserDemo && <div className="demo-strip">当前为浏览器演示环境，节点与延迟为模拟数据。</div>}
        {snapshot.peers.length === 0 && (
          <div className="alert-bar" role="status">
            <Radio size={15} />
            {activeDockerRoom?.mode === "easytier" && snapshot.mode === "easytier" ? <>
              <div className="alert-text">尚未发现队友。请一端重新组网。若仍无连接，双方可勾选相同的引导节点再重试。
                {localNodes.length > 0 && <div><label>
                  <input type="checkbox" checked={retryWithLocalNodes} disabled={Boolean(busy)}
                    onChange={event => setRetryWithLocalNodes(event.target.checked)} />
                  本次也连接：{localNodes.join("、")}
                </label></div>}
              </div>
              <button type="button" className="btn btn-subtle btn-sm" disabled={Boolean(busy)}
                onClick={() => void joinDockerRoom(activeDockerRoom.roomId, retryWithLocalNodes ? localNodes : [])}>重新组网</button>
            </> : <span>房间已在本机启动，尚未连接到队友。请确认双方使用同一张最新房票，并检查网络是否可达。</span>}
          </div>
        )}
        {showVoiceStatus && !isBrowserDemo && (
          <div className="alert-bar" role="status" aria-label="语音运行状态">
            {mediaRunning ? <Mic size={15} /> : <MicOff size={15} />}
            <span>{nativeAndroidVoice ? nativeVoiceMessage(voiceLifecycle) :
              audioTelemetry.last_device_error || "语音正在启动或等待连接，请确认双方均已更新到最新版本。"}
              {voiceError && <> {voiceError}</>}
            </span>
            {(!nativeAndroidVoice || nativeCanStart || voicePending) && <button
              className="btn btn-subtle btn-sm"
              disabled={voicePending || Boolean(busy)}
              onClick={() => void startVoice()}
            >{voicePending ? "启动中…" : voiceButton}</button>}
          </div>
        )}
        {isTauri && !platformInfo
          ? <section className="panel stage-panel" aria-label="屏幕共享"><p role="status">正在检查屏幕共享支持…</p></section>
          : nativeAndroidVoice ? <RoomStageAndroid /> : <ScreenStage />}

        <section className="panel participants-panel" aria-label="语音频道成员">
          <div className="panel-head">
            <div className="panel-head-left">
              <h3>语音成员（{participants.length}）</h3>
              <span className="muted" aria-label="已选媒体路径" title="房间发送策略；不证明媒体已认证或正在传输">{selectedMediaLabel(snapshot)}</span>
            </div>
            {activeDockerRoom && (
              <button
                type="button"
                className={`btn btn-subtle btn-sm ${inviteOpen ? "is-active" : ""}`}
                onClick={() => setInviteOpen((v) => !v)}
              >
                <UserPlus size={13} /> 邀请成员
              </button>
            )}
          </div>
          <p className="muted-sm" aria-label="拓扑推荐">{recommendationLabel(snapshot)}</p>

          {activeDockerRoom && inviteOpen && (
            <div className="stage-invite-box">
              <form className="invite-inline-form" onSubmit={(e) => void submitInvite(e)}>
                <UserPlus size={13} className="muted-icon" />
                <input
                  value={inviteInput}
                  onChange={(e) => {
                    setInviteInput(e.target.value);
                    if (inviteError) setInviteError("");
                  }}
                  placeholder="输入服务器用户名邀请加入此常驻房（如 @alex）"
                  maxLength={32}
                  disabled={inviteBusy}
                />
                <button type="submit" className="btn btn-primary btn-sm" disabled={inviteBusy}>
                  {inviteBusy ? "发送中…" : "发送邀请"}
                </button>
                <CopyInvite compact />
              </form>
              {inviteError && <p className="field-error">{inviteError}</p>}
            </div>
          )}

          <div className="participant-grid">
            {participants.map((p) => {
              const peerAudio = !p.self ? audioTelemetry.peers[p.id] : undefined;
              const voiceCodec = !p.self ? voiceCodecs.find((codec) => codec.peer_id === p.id) : undefined;
              const isSpeaking = (!nativeAndroidVoice || mediaRunning) && (p.self
                ? !snapshot.muted && (pttPressed || (audioTelemetry.running && audioTelemetry.microphone.speaking))
                : p.muted !== true && p.deafened !== true && Boolean(peerAudio && peerAudio.jitter.buffered_frames > 0));
              const actualFrames = !p.self && remoteVideoPeers.find((peer) => peer.peer_id === p.id && peer.frames_decoded > 0);
              const peerVol = volumes[p.id] ?? 100;
              const volExpanded = !p.self && volPeerId === p.id;
              return (
                <div className="participant-card-wrap" key={p.id} role="group" aria-label={`成员 ${p.name}`}>
                  <div className={`participant-card ${p.self ? "is-self" : ""} ${isSpeaking ? "is-speaking" : ""}`}>
                    <span className={`avatar ${p.self ? "avatar-self" : ""} ${isSpeaking ? "is-speaking" : ""}`}>
                      {p.name.slice(0, 2).toUpperCase()}
                    </span>
                    <div className="participant-meta">
                      <strong>
                        {p.name}
                        {p.self && <span className="self-tag">你</span>}
                      </strong>
                      <small className="mono">
                        {p.self
                          ? mediaRunning
                            ? `本机 · ${Math.max(-60, Math.round(audioTelemetry.microphone.dbfs))} dB`
                            : "本机"
                          : `${p.direct ? "组网直连" : "组网中继"} · ${measuredRttLabel(p.rtt ?? 0)}${
                              peerAudio ? ` · JB ${peerAudio.jitter.current_depth_ms}ms` : ""
                            }`}
                      </small>
                      {!p.self && <small aria-label="远端成员状态">
                        {p.sync === "stale" ? "状态已过期" : p.sync === "unknown" ? "状态未知" : <>
                          <span>状态已同步</span>{" · "}
                          <span>{p.muted === true ? "麦克风已静音" : p.muted === false ? "麦克风已开启" : "麦克风状态未知"}</span>
                          {" · "}<span>{p.deafened === true ? "已关闭接收声音" : p.deafened === false ? "接收声音已开启" : "接收声音状态未知"}</span>
                          {p.sharing === true && <> · <span className="text-green" title="对方声明已开启共享；不证明已收到视频帧">声明共享中</span></>}
                          {p.sharing !== true && <> · <span>{p.sharing === false ? "未声明共享" : "共享状态未知"}</span></>}
                        </>}
                      </small>}
                      {!p.self && <small aria-label="发送给此成员的语音编码" title="本机向此成员发送语音所使用的编码">
                        {!voiceCodec ? "语音编码未知" : voiceCodec.negotiation === "pending"
                          ? "发送 ADPCM · 等待协商" : voiceCodec.negotiation === "legacy"
                            ? "发送 ADPCM · 兼容模式" : "发送 Opus"}
                      </small>}
                      {!p.self && actualFrames && <small title="已由本机解码器收到画面；独立于对方状态声明，不代表此刻仍在持续推流">
                        已收到画面 · 解码 {actualFrames.frames_decoded} 帧
                      </small>}
                    </div>
                    {p.self ? (
                      snapshot.muted ? <MicOff size={14} className="text-danger" /> :
                        nativeAndroidVoice && !mediaRunning ? <MicOff size={14} className="muted-icon" aria-label="语音设备未运行" /> :
                        <Mic size={14} className="text-green" />
                    ) : (
                      <>
                      {p.sync === "fresh" && p.muted === true && <MicOff size={14} className="text-danger" aria-label="对方麦克风已静音" />}
                      {p.sync === "fresh" && p.deafened === true && <Headphones size={14} className="text-danger" aria-label="对方已关闭接收声音" />}
                      <button
                        type="button"
                        className={`participant-vol-btn ${volExpanded || peerVol !== 100 ? "is-active" : ""}`}
                        onClick={() => setVolPeerId((cur) => (cur === p.id ? null : p.id))}
                        title={`调节 ${p.name} 音量（当前 ${peerVol}%）`}
                        aria-label={`调节 ${p.name} 音量（当前 ${peerVol}%）`}
                        aria-expanded={volExpanded}
                      >
                        {peerVol !== 100 ? <span className="mono">{peerVol}%</span> : <AudioLines size={14} />}
                      </button>
                      </>
                    )}
                  </div>
                  {volExpanded && (
                    <label className="participant-vol-inline">
                      <Volume2 size={12} />
                      <input
                        type="range"
                        aria-label={`本地收听 ${p.name} 的音量`}
                        min="0"
                        max="200"
                        step="5"
                        value={peerVol}
                        onChange={(e) => setVolume(p.id, Number(e.target.value))}
                      />
                      <span className="mono">{peerVol}%</span>
                    </label>
                  )}
                </div>
              );
            })}
          </div>

          {activeDockerRoom && (
            <div className="remembered-roster">
              <div className="remembered-roster-head">
                <Users size={13} className="muted-icon" />
                <span>房间记忆成员（{activeDockerRoom.members.length}）</span>
                <span className="muted">离开房间后仍保留成员身份，随时可一键回房或继续邀请他人</span>
              </div>
              <div className="member-chip-list">
                {activeDockerRoom.members.map((member) => (
                  <span className={`member-chip ${member.online ? "is-online" : ""}`} key={member.username}>
                    <span className={`dot ${member.online ? "green" : ""}`} />
                    <strong>{member.displayName}</strong>
                    <span className="mono muted">@{member.username}</span>
                    {member.role === "owner" && <span className="self-tag">房主</span>}
                    {member.invitedBy && <span className="chip-meta">由 @{member.invitedBy} 邀请</span>}
                  </span>
                ))}
              </div>
            </div>
          )}

          {pttEnabled && preferences.pttScope === "windows_global" && (
            <div className="ptt-bar" role="status" aria-label="全局按键说话状态">
              <Radio size={14} /> {pttStatusLabel(pttStatus)}
            </div>
          )}
          {pttEnabled && preferences.pttScope === "local" && (
            <button
              type="button"
              className={`ptt-bar ${pttPressed ? "is-pressed" : ""}`}
              onPointerDown={(event) => {
                event.currentTarget.setPointerCapture(event.pointerId);
                pressPtt(true);
              }}
              onPointerUp={() => pressPtt(false)}
              onPointerCancel={() => pressPtt(false)}
              onLostPointerCapture={() => pressPtt(false)}
            >
              <Radio size={14} /> {pttPressed ? "正在发言，松开结束" : "按住此处或 Space 发言"}
            </button>
          )}
        </section>
      </main>
      {netGraphOpen && <NetworkPanel />}
    </div>
  );
}
