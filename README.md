# LanVox

去中心化 / 混合组网游戏语音与超低延迟屏幕共享软件。

完整技术架构与落地执行方案见：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

最新功能进度、客户端缺口、后续实施顺序与优化方案见：[docs/PROJECT-ROADMAP.md](docs/PROJECT-ROADMAP.md)。历史阶段验证证据保留在实施台账。

当前版本 Windows/Android 设备验收步骤、性能测量口径和记录模板见：[docs/DEVICE-ACCEPTANCE.md](docs/DEVICE-ACCEPTANCE.md)。所有真机项目仍待执行。

桌面窗口自适应、配置记忆与共享观看优化及 GitHub 参考见：[docs/DESKTOP-EXPERIENCE.md](docs/DESKTOP-EXPERIENCE.md)。

Windows 安装包、Android 签名 APK/AAB 与 Docker 镜像发布流程见：[docs/RELEASING.md](docs/RELEASING.md)。Android 包名为 `com.ygvlive.lanvox`。

Linux Ubuntu 22.04 x64 的构建、原生资格及 `.deb` 检查见 [docs/LINUX.md](docs/LINUX.md)。历史 `bda7838` 已完成四平台、十次独立 Secret Service、私有总线/GTK/Session/source 控制门槛和精确包审计；后续 `88fbf89` 的 Windows、Android、Docker 成功，Linux raw-stream 资格失败，没有该 SHA 新包。首次 source buffer 的本地 `MemPtr` 类型被过窄白名单拒绝，源码修正待后继精确 CI。Linux 系统屏幕发送继续禁用；PipeWire 帧与原 Ingress 集成、Wayland 和真实设备验收尚未完成。

当前实现与验证边界见：[docs/IMPLEMENTATION-PLAN.md](docs/IMPLEMENTATION-PLAN.md)。目前可用主路径是 EasyTier 用户态组网与双向 QUIC 媒体。阶段 16 已接通 Windows 严格窗口 WGC → CPU 读回 → RGBA → OpenH264 软件编码；窗口不可用或关闭时停止，不回退桌面裁剪。显示器保留 DXGI/GDI，独立观看窗口使用 GDI CPU 显示，其他观看界面使用 JPEG IPC/Canvas。阶段 16 源码、自动门槛、归档推送及对应 CI 已完成，真实 WGC 窗口和设备矩阵仍待验收，详见 [docs/WINDOW-CAPTURE.md](docs/WINDOW-CAPTURE.md)。阶段 23 已实现 Android MediaProjection → ImageReader RGBA → JNI → 同一软件 H.264/QUIC 路径及手机共享界面，当前集中门槛与归档由实施台账记录，系统授权及真机双端仍待验收，详见 [docs/ANDROID-PROJECTION.md](docs/ANDROID-PROJECTION.md)。这些 CPU 路径均不是硬件媒体或零拷贝。

语音按认证连接协商 Opus 与 in-band FEC，保留 IMA-ADPCM，降噪使用 RNNoise。阶段 17 Windows 进程 loopback 与独立 stereo GameAudio 已完成源码、自动门槛及 CI；每次显式授权，真实设备输出仍待验收，详见 [docs/GAME-AUDIO.md](docs/GAME-AUDIO.md)。阶段 22B 已接入可选 SpeexDSP 软件 AEC worker 与最终输出参考，普通构建默认关闭该特性，真实设备保持 Unaligned／保真旁路，详见 [docs/ECHO-CANCELLATION.md](docs/ECHO-CANCELLATION.md)。原生 DTX 和真实 DeepFilterNet3 尚未实现。全局按住说话的实施与验收边界见 [docs/GLOBAL-PTT.md](docs/GLOBAL-PTT.md)。

Tailscale helper 已接入真实 tsnet 控制与用户态 UDP 桥，需要单独启动和授权，尚需真实 Tailnet 与 Android 集成验收。Docker LVSF v2 已实现认证数据包中继，复用客户端之间的 pinned QUIC 和成员同步；IPv4/IPv6 本机双 engine 音视频门槛已通过，生产适配器入口已开放。部署需显式启用 v2，并通过 HTTP 服务预置房票，详见 [docs/DOCKER-RELAY.md](docs/DOCKER-RELAY.md)。当前中继不终止 QUIC、不做 codec SFU 或自动拓扑切换，真实外网与手机尚未验收。下列硬件媒体、拓扑切流及音频特性仍是路线图目标，不代表已完成或已测得对应时延。

## 核心特性规划
- **默认无 TUN 用户态组网**：零管理员权限、零系统路由污染、零宿主机端口暴露（可选开启带 WFP 白名单的游戏局域网联机 TUN 模式）。
- **三模网络内核切换**：EasyTier（国内主力 P2P）、Tailscale `tsnet`（海外/复杂 NAT Sidecar）、自建 Docker SFU/中继。
- **超低延迟屏幕共享（< 50ms）**：Windows WGC/DXGI 显存零拷贝采集 + HDR→SDR Tone-Mapping + NVENC/AMF/QSV 硬件编码 + 原生子窗口零拷贝渲染。
- **游戏音频内录（源码已接通）**：使用专用 API 文档最低 Windows build 20348 的进程 loopback，显式选择进程树采集或排除 LanVox 进程树。实际激活、格式和许可仍需运行时检查，设备听感与物理输出单独验收；不承诺消除全部回声。
- **动态媒体拓扑**：2~4 人纯 Mesh 直连，5 人以上自动选举 SuperNode 转发或切换 Docker SFU。

## 工程目录结构

```text
LanVox/
├── Cargo.toml                 # Rust Workspace 根配置
├── docs/
│   └── ARCHITECTURE.md        # 完整技术架构与路线图文档
├── crates/
│   ├── lanvox-proto/          # RoomTicket、信令消息、16B 媒体包头、HKDF 密钥派生
│   ├── lanvox-net/            # NetworkAdapter Trait 与三模网络适配器
│   ├── lanvox-transport/      # QUIC 控制/Datagram 媒体传输、QoS 队列、NACK/GCC
│   ├── lanvox-audio/          # WASAPI 进程内录、3A 降噪、Opus、混音管线接口
│   ├── lanvox-video/          # WGC/DXGI 采集、硬编解码、原生子窗渲染接口
│   ├── lanvox-core/           # 房间状态机、SuperNode 选举调度器、核心引擎入口
│   └── lanvox-server/         # HTTP 账户/房间、LVSF v2 认证中继、旧 v1 独立实验入口
├── sidecars/
│   └── tsnet-helper/          # Tailscale tsnet 控制与用户态 UDP Sidecar
├── apps/
│   └── desktop/               # Tauri v2 + React + TypeScript 桌面端骨架
└── deploy/
    ├── Dockerfile             # 多阶段极简镜像构建
    └── docker-compose.yml     # 开箱即用自建服务端编排
```

## 快速开始

### 环境要求
- Rust `1.92.0`（与打包 CI 一致）
- Node.js `22` 与 pnpm `10.28.0`（桌面前端开发）
- Go `1.27.4`（仅编译 `sidecars/tsnet-helper` 时需要，版本与锁定的 Tailscale 依赖一致）

### 编译与测试核心 Rust Workspace
```powershell
. ./scripts/validation-env.ps1
Assert-LanVoxValidationResources
cargo check --workspace
cargo test --workspace
```

本地验证共用 `.packaging/build-target` 并关闭增量缓存和调试符号，限制并行编译为两个作业。阶段验证、必要日志归档完成且构建已退出后，运行 `./scripts/clean-build-cache.ps1` 清理可重建产物；源码和验证记录继续保留。

### 使用自建服务端 CLI 生成房间邀请码
```powershell
cargo run -p lanvox-server -- invite --name "周五开黑房" --mode easytier
```

Docker 房间须由配置好 v2 的自建服务器创建，不能使用随机离线 Docker 邀请码。默认 Compose 仅运行 HTTP 控制面；认证中继通过 [可选部署配置](docs/DOCKER-RELAY.md#服务端配置) 显式开启。
