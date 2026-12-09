# LanVox 技术架构与落地执行方案（v2.1）

> 去中心化 / 混合组网游戏语音与超低延迟屏幕共享软件（支持可选共存自建 Docker 账户与辅助组网服务端）

> 本文同时保留产品路线图。实际实施状态见 [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md)。阶段 5 Docker 数据面为 LVSF v2 认证 packet relay，复用客户端之间的 pinned QUIC；IPv4/IPv6 本机双 engine 音视频门槛已通过，生产适配器入口已开放。它不终止 QUIC，不实现 codec SFU、simulcast 或自动拓扑切换。部署、共享 PSK 信任边界及外网／手机验收限制见 [DOCKER-RELAY.md](DOCKER-RELAY.md)。

> 阶段 16 已接通 Windows 严格窗口 WGC 的 CPU 读回与软件 OpenH264 路径，显示器保持 DXGI/GDI；原 stamp、源撤权、尺寸换代与发送/重传 fence 见 [WINDOW-CAPTURE.md](WINDOW-CAPTURE.md)。源码、自动门槛、归档推送及精确提交 CI 已完成；真实窗口、音频设备和手机验收仍待执行。WARP smoke 未调用 StartCapture。阶段 23 已实现 Android MediaProjection RGBA/JNI 采集与软件 H.264/QUIC 共享，集中验证状态另见 [ANDROID-PROJECTION.md](ANDROID-PROJECTION.md) 和实施台账。当前 Windows CPU、Android RGBA 及 GDI/Canvas 路径都不是硬件媒体或零拷贝；下文 GPU、HDR、硬编硬解及延迟预算仍为目标。

> 阶段 17 Windows 进程 loopback 与独立 stereo GameAudio 已完成源码及自动门槛、归档推送；提交 `1fdb14f5ab0e049cfb5617b1622ba4117ec9dfba` 的 CI `48137988577` 三 job 均成功，Android codec 已链接。manager 到真实 QUIC peer 的本机端到端用例包含 receiver stereo PCM、合成视频解码及精确退出，不代表真实 WGC、Android 设备或物理扬声器验收。完整证据与历史失败解释见 [GAME-AUDIO.md](GAME-AUDIO.md)。阶段 22B 已接通可选 SpeexDSP AEC、最终输出参考及处理 worker，真实设备仍为 Unaligned／旁路；普通构建默认 features 为空，详见 [ECHO-CANCELLATION.md](ECHO-CANCELLATION.md)。音画共同 clock/统一调度尚未实现。

## 一、 项目定位、核心指标与非目标

### 1.1 产品定位
LanVox 是一款面向 PC 游戏玩家的**去中心化 / 混合组网、超低延迟语音与高帧率屏幕共享桌面客户端**。项目采用**数据面组网内核与控制面服务端正交解耦**的设计：
- **底层数据面组网内核（自由选择）**：EasyTier、无 TUN `tsnet` 或纯用户态 Docker LVSF v2 认证中继；具体可用入口与验证门槛以实施台账为准。
- **可选共存的自建 Docker 协同服务端（可与 EasyTier / Tailscale 同时运行）**：负责**账户身份体系、常驻房间大厅、辅助组网与房票交换**，并可显式配置 v2 认证中继。P2P 失败后的自动 SFU 兜底属于后续路线图。

既支持**零服务器免注册直连开黑**，也支持小队/公会部署一台轻量 Docker 容器获得账户同步、免贴邀请码大厅与稳定辅助组网，同时在日常小队场景继续享受 P2P 直连的零服务器带宽消耗。

### 1.2 核心工程指标（SLO）

| 维度 | 目标指标 | 说明 |
|---|---|---|
| **语音端到端延迟** | **25ms ~ 60ms**（不含物理网络 RTT/2） | 采音 + 3A + 编码 + 抖动缓冲 + 解码 + 播放 |
| **屏幕共享端到端延迟** | **< 50ms**（局域网/同城直连） | 1080p60 采集 → 硬编 → 传输 → 硬解 → 渲染全链路 |
| **画质规格** | 1080p60（默认）/ 1440p60 / 4K60（可选） | 支持 AV1 / HEVC / H.264 硬件加速，支持 HDR→SDR 自动映射 |
| **资源占用（游戏中）** | CPU < 3%，GPU 额外占用 < 5%，内存 < 150MB | 确保不影响高帧率竞技游戏（CS2/Valorant/Apex 等） |
| **房间规模支持** | 2~5 人纯 Mesh；6~12 人自动 SuperNode；12~50 人 Docker SFU | 按人数与带宽状态自动切换媒体拓扑 |
| **平台优先级** | **P0：Windows 10 / Windows 11**<br>P1：macOS (Apple Silicon) / Linux (Wayland/X11) | 能力分别检查：WGC HWND interop 最低 build 18362；阶段 17 进程 loopback 专用 API 文档最低 build 20348，不能用 Windows 10 20H1 资格代替；实际激活与格式成功另行检查 |

### 1.3 明确的非目标（Non-Goals）
- 不构建平台级中心化 SaaS 账号体系或强制云端登录（零服务器时完全依靠本地 Ed25519 身份密钥 + 邀请码；需要账户与常驻频道时，由玩家自行部署私有 Docker 容器托管，数据 100% 归玩家所有）。
- 不做面向公网数千人的大直播推流（专注小队开黑与公会内部观战）。
- 不内置任何会触发游戏反作弊误报的底层内核驱动或未签名 DLL 注入。

---

## 二、 整体系统架构与进程模型

系统采用**控制面与数据面分离**的混合架构，解耦 UI、核心引擎与网络接入层。下图保留目标 GPU 架构；当前原始采集与软件编码在原生侧处理，兼容观看和预览仍经过 JPEG IPC/Canvas，Windows 独立观看使用 GDI CPU 子窗口，不能将图中的 GPU 或零拷贝目标视为当前实现。

```text
+-----------------------------------------------------------------------------+
|                        Tauri v2 桌面端 (UI / 前端层)                         |
|  React + TailwindCSS + Zustand  |  [原生视频渲染子窗口 (D3D11/wgpu HWND)]     |
+----------------^--------------------------------------------^---------------+
                 | Tauri Commands / 10-30Hz 状态遥测            | 零拷贝纹理直显
+----------------+--------------------------------------------+---------------+
|                     LanVox Core Engine (Rust 主进程引擎)                     |
|  +-----------------------+  +-----------------------+  +-----------------+  |
|  | 信令与房间状态机       |  | 实时音频引擎 (高优线程) |  | 屏幕采集/硬编解码 |  |
|  | - QUIC Control Stream |  | - WASAPI / 进程内录    |  | - WGC / DXGI    |  |
|  | - Gossip + Host 租约   |  | - 3A (AEC/RNNoise)    |  | - NVENC/AMF/QSV |  |
|  | - Ed25519 身份鉴权     |  | - Opus（协商语音）    |  | - D3D11VA 硬解   |  |
|  +-----------+-----------+  +-----------+-----------+  +--------+--------+  |
|              |                          |                       |           |
|  +-----------v--------------------------v-----------------------v--------+  |
|  |          实时传输与拓扑调度层 (Transport & Topology Manager)            |  |
|  |  - QUIC (Reliable Stream + RFC 9221 Unreliable Datagrams)             |  |
|  |  - 语音最高 QoS | NACK / ULP-FEC | GCC 拥塞控制 | Mesh/SuperNode/SFU   |  |
|  +-----------------------------------+-----------------------------------+  |
|                                      |                                      |
|  +-----------------------------------v-----------------------------------+  |
|  |              统一网络适配层 (NetworkAdapter Trait)                     |  |
|  |  [模式 A: EasyTier (内嵌)] | [模式 B: Tailscale (Sidecar)] | [模式 C: Docker] |
|  +-----------------------------------------------------------------------+  |
+-----------------------------------------------------------------------------+
```

---

## 三、 核心组网模块方案（正交双层架构 + 无 TUN 优先策略）

### 3.1 架构级优化：默认“无 TUN 用户态模式”，可选“游戏联机 TUN 模式”
传统方案直接使用系统级虚拟网卡（TUN）存在三个严重痛点：**必须弹窗请求 Windows 管理员权限（UAC）**、**容易与 Clash/Mihomo/UU 加速器产生路由冲突**、**主机 445/3389 等高危端口暴露给同房陌生人**。

因此，本方案将网络运行模式划分为两个层级：

1. **默认模式：纯用户态无 TUN（Zero-Privilege Userspace Mode）**
   - **EasyTier**：以 `no_tun` / 嵌入式用户态数据包收发接口运行（不创建 Wintun 网卡、不改写系统路由表）。
   - **Tailscale**：通过 `tsnet`（内置 gVisor 用户态网络栈）运行，天然无 TUN、免安装官方客户端、免管理员权限。
   - **优势**：普通用户双击即可运行，零 UAC 弹窗、零系统路由污染、操作系统上的任何端口对同房玩家完全不可见，天然实现 100% 宿主机安全隔离。
2. **增强模式（可选开关）：游戏局域网联机（Game-LAN TUN Mode）**
   - 仅当玩家想顺便玩局域网联机游戏（如 Minecraft、泰拉瑞亚、联机 MOD）时，手动点击开启并申请提权。
   - 开启时自动配置**端口白名单策略**（默认阻断全部入站，仅放行游戏端口），详见第八章安全方案。

### 3.2 正交双层设计：组网数据面 × 共存自建 Docker 协同服务端
自建 Docker **不再与 EasyTier / Tailscale 互斥**，而是作为可独立挂载的**私有协同服务端（Control & Assist Server）**，与 EasyTier / Tailscale 共存工作：

```text
+------------------------------------------------------------------------------+
|  可选控制与辅助层（Coexisting Self-Hosted Docker Server，可关闭进入零服务器模式） |
|  [账户鉴权 JWT+Ed25519] · [公会房间大厅/免贴票据] · [辅助组网中继下发] · [按需 SFU] |
+-----------------------------+------------------------------------------------+
                              | 自动下发私有中继 / 房票 / 按需媒体回落
                              v
+------------------------------------------------------------------------------+
|  数据面组网内核（Overlay Transport，可任选其一，默认纯用户态 No-TUN）              |
|  [EasyTier (P2P 主力)]   |   [Tailscale (tsnet)]   |   [Docker v2 认证中继]   |
+------------------------------------------------------------------------------+
```

| 组网数据面内核 | 底层引擎 | 适用场景 | 与自建 Docker 共存时的协同增益 |
|---|---|---|---|
| **内核 A：EasyTier（主力）** | Rust `easytier-core` | 国内 P2P 用户态组网，具体穿透能力需按网络环境验收。 | 可从 Docker 获取房票及私有 EasyTier 中继地址；打洞失败后的自动 Docker SFU 切流尚未实现。 |
| **内核 B：Tailscale** | Go `tsnet` | 海外玩家、复杂企业级防火墙、已有 Tailnet/Headscale 的用户。 | 共享 Docker 账户身份与房间大厅，自动下发 Headscale/协调服务器配置与房间成员映射，免手工交换邀请码。 |
| **内核 C：Docker v2 认证中继** | Rust LVSF v2 服务端与用户态逻辑 socket | 显式部署可达 UDP 中继的房间；外网、手机与多人容量仍待验收。 | HTTP 先预置 Docker 房票；服务端验证来源和房间后单播 opaque UDP，客户端间继续建立 pinned QUIC。无 TUN，服务端不终止 QUIC，当前仍为 Mesh 连接关系。 |

### 3.3 统一网络抽象层（`NetworkAdapter` Trait）
所有上层业务（信令、音视频传输）只面向抽象接口编程，屏蔽底层组网差异：

```rust
pub trait NetworkAdapter: Send + Sync {
    async fn connect(&self, ticket: &RoomTicket) -> Result<LocalEndpoint>;
    async fn disconnect(&self) -> Result<()>;
    fn subscribe_peers(&self) -> broadcast::Receiver<PeerTopologyEvent>;
    async fn bind_datagram_socket(&self, local_port: u16) -> Result<Arc<dyn AsyncDatagramSocket>>;
}
```

### 3.4 房间邀请码（Room Ticket）设计
玩家无需记忆虚拟 IP、端口或子网掩码，创建房间自动生成加密紧凑的邀请码：

```text
lanvox://v1/<Base58(CBOR Payload)>
```

Payload 包含：
- `mode`：`easytier | tailscale | docker`
- `room_id`：房间唯一标识（128-bit 随机值）
- `secret`：主密钥（经 HKDF-SHA256 分别派生出虚拟网密钥与媒体 E2EE 密钥，不直接复用）
- `bootstrap_peers`：引导节点列表（公共节点或用户自定义中继地址）
- `host_pubkey`：房主 Ed25519 公钥（用于房间管理权验签）
- `sfu_addr`：（可选）中继地址；Docker LVSF v2 为显式配置的公开 `host:port` 或 `[IPv6]:port`。
- `sfu_cert_sha256`：服务端证书要求；当前 v2 不终止 TLS，要求此字段为空，非空明确拒绝。客户端间 QUIC pin 与此字段分开处理。

Docker 房票必须由配置 v2 的 HTTP 服务先创建并预置。客户端本地随机生成票据或离线 `invite --mode docker` 不能注册中继；后者明确返回错误。服务端只授权 endpoint 与当前 v2 配置精确匹配的持久化 Docker 票据，旧 v1 房票不自动迁移。

---

## 四、 信令发现与去中心化房间状态机

### 4.1 废弃 mDNS / UDP 广播发现的原因
- 多数虚拟网（如 Tailscale `tsnet`、L3 点对点隧道）默认不转发二层广播/组播包；
- 广播无法感知节点异常断电离线，且弱网下状态易失真。

### 4.2 成员发现与状态同步机制
1. **底层拓扑直读（Peer Discovery）**：
   - 模式 A：直接订阅 `easytier-core` 内部路由表变更事件，毫秒级感知对端节点上下线。
   - 模式 B：监听 `tsnet` 的 `LocalClient.WatchIPNBus` 节点状态流。
   - 模式 C：由 LVSF v2 服务端通过认证 UDP 成员快照提供虚拟地址映射，每页最多 32 个、最多两页，完整后原子安装。客户端间通过已有 UDP 挑战和 QUIC 路径同步成员自有状态，服务端不终止 QUIC。
2. **控制面通信（Control Plane）**：
   - 发现新节点后建立 **QUIC 长连接**（TLS 1.3 + 自签证书指纹校验 + Ed25519 身份签名）。
   - 控制信令走 **QUIC Reliable Stream**，承载昵称/头像、麦克风状态、推流元数据与链路探测指标。
3. **去中心化房间状态与房主漂移**：
   - 成员状态采用轻量化 **Gossip + LWW-Map（Last-Write-Wins CRDT）**，每个节点仅更新自身字段，天然无冲突。
   - 初始由持有 `host_pubkey` 私钥的创建者拥有房间管理权；若房主离线，所有节点按确定性规则选举临时协调节点（Coordinator）负责转发拓扑调度，原房主重连后自动收回管理权。

---

## 五、 超低延迟音视频与屏幕共享引擎

### 5.1 端到端 50ms 延迟预算拆解（1080p60 本地/同城直连）

以下为目标预算，尚非当前 CPU 采集、软件编解码与 GDI/Canvas 路径的实测结果。

| 管线阶段 | 目标耗时 | 关键实现手段 |
|---|---|---|
| 屏幕采集（WGC / DXGI） | 2 ~ 4 ms | 显存 `ID3D11Texture2D` 直接获取，零 CPU 拷贝 |
| 色彩转换（BGRA→NV12 / HDR→SDR） | 1 ~ 2 ms | D3D11 Video Processor / GPU Compute Shader |
| 硬件编码（NVENC / AMF / QSV） | 3 ~ 6 ms | Ultra-Low-Latency 预设、零 B 帧、Intra Refresh |
| 分片封包 + 传输（单程网络） | 5 ~ 15 ms | 同城/省内直连 RTT 10~30ms，QUIC Datagram |
| 接收组包 + 极小抖动缓冲 | 4 ~ 8 ms | 动态 Jitter Buffer（丢包触发 NACK 重传） |
| 硬件解码（D3D11VA） | 2 ~ 4 ms | 低延迟单帧输出模式（禁用解码重排缓冲） |
| 原生渲染上屏（SwapChain） | 2 ~ 6 ms | `DXGI_SWAP_EFFECT_FLIP_DISCARD` + Allow Tearing |
| **端到端总计** | **19 ~ 45 ms** | **满足游戏观战“跟手无拖影”体验** |

### 5.2 屏幕采集与后续 GPU 编码管线（Windows 主力）
- **当前采集接线**：主客户端按原生源类型选择路径。WindowStrict 使用 WGC，窗口关闭、身份改变或拒绝访问时撤权并停止，不自动切换为桌面可见区域；MonitorCompatible 保留 DXGI Desktop Duplication / GDI。WGC BGRA8 经 CPU 读回转换 RGBA，再用 OpenH264 软件编码；系统资格探测不等于运行时可用，真实窗口像素及设备矩阵仍待验收。
- **源与发布身份**：同一源的原 stamp 贯穿采样、编码、预览和发布。resize 先撤旧尺寸代，等待新实际帧及关键帧后换精确流 lease；Closed 永久关闭源 root 及其子许可。发送队列、等待提交及 NACK 修复保留原 fence。清理未确认时保留 owner 并拒绝新捕获；不能把已被 Quinn/OS 接纳的包算作可撤回内容。
- **以下 GPU 管线为规划**：当前未接 HDR→SDR、GPU 缩放或硬件编码，不能把 CPU WGC 作为这些能力的证明。
- **GPU 预处理**：在同一块 GPU Adapter 上使用 Compute Shader / D3D11 Video Processor 完成 **HDR10/scRGB → SDR BT.709 实时 Tone-Mapping**、分辨率缩放与 BGRA→NV12/P010 转换，解决 HDR 游戏推流发灰和双显卡笔记本跨 PCIe 掉帧问题。
- **硬件编码器优先级**：`NVENC (AV1/HEVC/H.264) > AMD AMF > Intel QSV > Windows MFT > 软件极速兜底`。
- **低延迟编码核心参数**：零 B 帧（`bf=0`）、Intra Refresh（周期性帧内刷新替代突发性大 I 帧）、Single-Frame VBV 平滑码率、静止画面动态降帧节能。

### 5.3 观看端硬件解码与零拷贝原生渲染
- 以下为后续目标。当前 Windows 独立观看使用 GDI CPU 子窗口，主界面及兼容观看使用 JPEG IPC/Canvas；本地预览在原生返回及前端绘制前检查有效性，失效清除缓存，不把 Pending 当作窗口关闭。
- GPU 目标路径避免通过 Tauri IPC / Base64 / DOM Canvas 搬运高帧率原始画面。
- 观看端使用 D3D11VA / DXVA2 硬解输出显存纹理，由 Rust 侧 `wgpu` / 原生 D3D11 SwapChain 直接渲染至贴合在 Tauri UI 指定区域的**原生子窗口（Child HWND）**，前端 React 仅叠加悬浮控制条。

### 5.4 游戏语音与系统进程内录管线（Audio Pipeline）
1. **低延迟 I/O**：采用 Windows **WASAPI Event-Driven**（`IAudioClient3` 最小缓冲周期 2.67ms ~ 10ms）。
2. **双模式进程内录（阶段 17 源码与自动门槛完成）**：已接入 Windows `ActivateAudioInterfaceAsync` 原生 owner、有界 stereo PCM、独立 Opus GameAudio、QUIC 与显式客户端授权；manager 本机闭环、严格 lint、Android codec 链接及对应 CI 已通过，真实设备矩阵仍待验收。默认关闭，每次由用户选择范围并开启，不持久化授权：
   - **指定应用及子进程**：`INCLUDE_TARGET_PROCESS_TREE`，使用 native opaque selection 与固定进程句柄身份；不能以 JavaScript PID 构造许可。严格窗口需与实际 WGC 捕获身份精确绑定。
   - **排除 LanVox 进程树**：`EXCLUDE_TARGET_PROCESS_TREE`，显式宽域选择，可能包含通知及其他应用；无默认 endpoint 捕获回退，不能承诺消除所有物理回声。可选软件 AEC 已独立接线，真实设备配对仍未完成。
   - 专用 API 文档最低 Windows build **20348**；通用函数正文另有 20438 表述差异，以实际激活结果作为运行时能力门槛。任务自有 L400/R800 音源的 include 捕获及 exact stop/join 已通过，不代表普通桌面或跨设备端到端已验。详见 [GAME-AUDIO.md](GAME-AUDIO.md)。
3. **3A + DSP 链路**：48kHz/20ms 采集 → 可选软件 AEC worker → 高通滤波 → 当前配置的降噪 → AGC + 限幅器 → VAD/应用内 PTT → 按认证连接协商的 Opus 或 IMA-ADPCM（Opus 16~96kbps，默认 48kbps）。Stage22B 参考取自实际最终输出 buffer，但真实设备保持 Unaligned／保真旁路，未开放通用 AEC 开关。Opus in-band FEC 需连接双方协商：用已入队的下一包及真实 LBRR 恢复缺失帧，无冗余时用 PLC；原生 DTX 尚未实现。
4. **接收端混音**：每路独立有界 Jitter Buffer → 对应连接的 Opus/IMA-ADPCM 解码与 PLC → 独立音量控制（0%~200%）→ 32-bit 浮点混音 + Soft-Clipper → 输出；连接 source 退休会清除队列和输出游标缓存。
5. **独立伴音轨**：GameAudio stream 3 固定 stereo 48kHz/20ms，使用与人声独立的协商、包校验、jitter、解码和输出游标；body 26..1024B，25B 身份前缀绑定认证 member session 与精确 share generation，Opus 最多 999B。首有效 PCM 只确认本地采集 live，publication committed 与远端可听分别判断。首实际编码、新视频 IDR 与 `has_game_audio=true` 发布采用精确共享替换事务；停止、换源/resize、实际 voice 重建、离房或目标退出撤旧许可，不迁移授权。PTT/麦克风静音只控制人声，deafen 清全部本地输出但不撤/恢复伴音上行。接收显式选一路，伴音音量 0..200% 与 mute 独立于人声。Android codec 已链接并通过 signed APK/AAB CI，设备解码和物理输出仍待验收；音画统一调度器尚未实现。
   提交前取消仅移除匹配 source/fence 的 preparation，保留原 `has_game_audio=false` 视频；已提交后的停止才请求新 IDR 发布 false。取消与过期关闭绑定精确 transition/current lease，检查与关闭在同一 publication 锁事务内完成，不能影响后继共享；`can_retry` 同时要求实际清理/worker 结束、manager 未关闭及当前 publication ready。

---

## 六、 实时传输协议、抗丢包与动态拓扑调度

### 6.1 传输协议定型：单端口 QUIC 混合架构（基于 `quinn`）
- **控制面**：QUIC Reliable Bidirectional Streams（有序可靠、TLS 1.3 加密、连接迁移）。
- **媒体面**：**QUIC Unreliable Datagrams（RFC 9221）**，彻底消除队头阻塞（HOL Blocking），且与控制面共用单一 UDP 端口。

### 6.2 紧凑媒体数据包头（16 字节，MTU <= 1200B）

```text
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|Ver|Type |Flags|   Stream ID   |          Packet Seq           |  4B
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                            Frame ID                           |  4B
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                     Timestamp (90kHz / 48kHz)                 |  4B
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|  Frag Index   |  Frag Count   |        Payload Length         |  4B
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                Encrypted / Raw Media Payload ...              |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
```

### 6.3 分级抗丢包与拥塞控制
- **语音流最高 QoS**：独立高优队列；当前使用有界 QUIC 媒体队列、Opus PLC 及按连接协商的 in-band FEC。FEC 使用固定 10% 丢包提示，不是测得丢包率驱动的自适应冗余；RED 尚未接入，共享链路的实际排队延迟仍需测量。
- **视频流抗丢包**：RTT < 60ms 时优先 **NACK 选择性快速重传**；中高丢包开启自适应 **ULP-FEC**；不可恢复时发送 **PLI** 触发快速 IDR/LTR 恢复。
- **拥塞控制（简化 GCC）**：每 100ms 反馈到达时间差，触发三级优雅降级（先降码率 → 再降帧率 → 最后降分辨率），编码器热更新不黑屏。

### 6.4 动态拓扑切换（破解家宽上行瓶颈）
1. **Tier 1：纯 Mesh 直连**（观战人数 ≤ 3 且推流端上行余量充足）。
2. **Tier 2：SuperNode 超级节点转发**（无服务器且观战人数 ≥ 4 或推流端上行拥塞）：根据 `Score = 0.5*上行余量 + 0.3*(1/平均RTT) + 0.2*丢包稳定度` 选举网络最优成员做纯内存包转发（不重编码，CPU < 1%）。
3. **Tier 3：Docker SFU + Simulcast 双流（后续目标）**：推流端推 1 路（或 1080p60 + 720p30 双层），SFU 按各观战者带宽独立选层分发。当前阶段 5 仅实现按目的成员单播的认证 packet relay，不做媒体选层、共享转发或自动切流。

---

## 七、 Docker 自建协同服务端设计（账户 + 辅助组网 + 按需 SFU）

当前服务端为 Rust 单二进制，HTTP 状态持久化到 `state.json`，可与 EasyTier / Tailscale 共用账户及房间控制面。基础 Compose 默认仅启用 HTTP；`deploy/docker-compose.relay.yml` 为 v2 UDP 中继提供显式 opt-in 配置。启动时须配对 `--relay-v2-bind` 与 `--relay-v2-endpoint`，不能与旧 v1 共用 UDP 监听。实际镜像体积和部署时间需测量。

### 7.1 阶段 5 当前数据面

- HTTP 持久化 Docker 房票后发布预置授权；未知房间及错误凭据的 UDP 请求不能创建房间。最多 256 个预置房间，每房在线客户端受 64 与房间容量的共同限制。
- 一条实际 UDP 连接复用逻辑 19443（客户端 QUIC）及 19444（无媒体成员同步）；不支持 port 0 或其他自定义逻辑端口。内层最多 1200 字节，外层最多 1232 字节，必要时拆为两个独立认证片段。
- 独立 HKDF/HMAC 域、5 秒 source cookie、30 秒时间戳容差、控制／数据独立 4096 位乱序窗口、60,001 毫秒退役 nonce 及有界队列。重复确认不重置重放状态，房间移除／凭据轮换及 listener 新 epoch 使旧授权失效。
- IPv4／IPv6 是实际中继 socket 的地址族，虚拟 IPv4 不写入系统网络。DNS 前 32 项按地址族交替进行 Cookie 探测，共用 5 秒预算；只有选中的原 socket 发送 Confirm，此后不跨候选回退。NAT、IP 或来源端口变更要求显式重新入房。真实外网与手机未验收。
- 服务端持有房票共享 PSK，可伪造同房认证材料；当前没有抵抗恶意持 PSK 服务端的独立身份保证。v2 不消费服务端 TLS pin，非空 `sfu_cert_sha256` 明确拒绝。内层继续沿用现有客户端 pinned QUIC 与成员挑战边界。

IPv4/IPv6 本机双 engine 音视频门槛已通过。协议、配置、超时和信任边界的完整说明见 [DOCKER-RELAY.md](DOCKER-RELAY.md)。

### 7.2 控制面能力与后续 SFU 目标

下列保留为协同模块设计；其中按需 codec SFU、自动接管与相关性能目标尚未实现，不能以阶段 5 packet relay 代替：

1. **轻量账户与权限中心（Account Service）**：
   - 支持注册码控制/开放注册、Argon2id 密码哈希、短期 Access Token + 设备 Ed25519 公钥绑定；
   - 管理玩家资料（昵称、头像）、公会常驻频道与房主/管理员角色。
2. **多常驻房间、成员记忆与成员互邀（Persistent Multi-Rooms & Member Invites）**：
   - 一台自建 Docker 服务器可长期保留**多个常驻房间**（即使全员暂时离线，房间配置与成员名单依然持久化保存，不自动销毁）；
   - **房间记忆成员**：每个房间持久化维护已加入成员清单（角色、最近活跃时间、在线状态），成员重连服务器后自动看到自己的常驻房间并一键回到语音；
   - **成员邀请他人加入**：房间内任意成员均可通过**服务器用户名直接邀请**（写入房间成员名单并推送待加入通知）或**签发房间邀请码（`lanvox://v1/...`）**邀请外部访客，一键拉起本地 EasyTier / Tailscale 组网，告别每次手工建房贴码。
3. **辅助组网中继与引导下发（Assisted Networking）**：
   - 下发当前服务器的私有 EasyTier 引导/中继地址（内嵌或同 Compose 编排的 EasyTier Relay 容器）与可选 Headscale/Tailscale 协调地址；
   - 客户端在创建/加入 EasyTier 房间时自动优先挂载私有中继，大幅提升对称 NAT 打洞率且不依赖公共中继带宽。
4. **按需 SFU 媒体兜底与运维观测（On-Demand SFU & Ops）**：
   - 高性能 UDP/QUIC 媒体 SFU（NACK 缓存 + Simulcast 选层），在 P2P 无法打通或观战人数过多时自动接管；
   - CLI 邀请码签发（`lanvox-server invite`）与 `/healthz` + Prometheus 指标。

部署配置见 `deploy/docker-compose.yml`、`deploy/docker-compose.relay.yml` 与 `deploy/Dockerfile`。旧 LVSF v1 保留在独立可选 listener，注册未经 v2 房票认证，不应暴露到不可信网络；v1／v2 不嗅探、不自动降级。

---

## 八、 安全、隐私与反作弊兼容性设计

1. **加密边界**：当前 Docker v2 外层 HMAC 认证完整数据报但不提供加密；音视频由客户端间 QUIC TLS 保护，服务端不终止该连接。房间共享 PSK 的持有者包括预置服务端，不能据此承诺抵抗其身份冒充。独立应用层媒体 E2EE 仍需后续实现和验收，不能把外层 HMAC 当作 AEAD。
2. **无 TUN 零暴露 + TUN 严格白名单**：默认无 TUN 零宿主机端口暴露；手动开启游戏联机 TUN 时，启用 WFP 会话级入站白名单（默认全拒绝，硬阻断 135/139/445/3389/5985，仅放行勾选的游戏端口），并使用冷门网段（`10.144.0.0/16`）规避代理/VPN 冲突。
3. **反作弊兼容设计**：严禁未签名 DX/Vulkan DLL Hook 注入。阶段 21 桌面 HUD 采用外部透明置顶窗口（`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE`），不注入游戏；无边框全屏、独占全屏、物理输入及各反作弊环境仍需分别实机验证，不保证兼容性或封号风险。当前范围见 [GAME-OVERLAY.md](GAME-OVERLAY.md)。

---

## 九、 可观测性与弱网验收测试体系

- **内置 `NetGraph` 诊断浮层**：实时呈现组网模式、直连/中继态、RTT、丢包、码率、硬编码器型号及采/编/解/显各阶段毫秒耗时。
- **弱网测试矩阵**（基于 Windows `clumsy` / Linux `tc netem` + 双层对称型 NAT 容器）：
  - 理想直连（0% 丢包 / 15ms RTT）：1080p60 延迟 < 45ms。
  - 轻度弱网（3% 丢包 / 20ms 抖动 / 50ms RTT）：语音无损，视频无花屏。
  - 重度波动（突发限速 2Mbps / 8% 丢包）：3 秒内降码率保语音不断流，恢复后 5 秒内回升画质。
  - 4 小时连续压测：内存增长 < 20MB，音画漂移 < 30ms。

---

## 十、 分阶段落地路线图

下表为原始产品目标，周次不作为当前交付承诺；阶段 5 packet relay 不等于 Phase 3 中 codec SFU、simulcast 或自动拓扑完成。当前重新拟定的功能顺序与优化方案见 [PROJECT-ROADMAP.md](PROJECT-ROADMAP.md)，执行证据与未验收项见 [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md)。

| 阶段 | 周期 | 核心交付 | 验收标准（DoD） |
|---|---|---|---|
| **Phase 1: 核心闭环 MVP** | 第 1~3 周 | EasyTier 无 TUN 集成、底层拓扑发现、QUIC 信令、WASAPI+RNNoise+Opus 语音通话 | 跨运营商双人免管理员权限秒连，语音端到端延迟 < 80ms |
| **Phase 2: 屏幕共享与桌面端** | 第 4~7 周 | WGC 采集、HDR→SDR、NVENC/AMF/QSV 硬编、Process Loopback、NACK/GCC、Tauri v2 + 原生子窗渲染 | 1080p60 端到端延迟 < 50ms，游戏内录零回声，游戏掉帧 < 5% |
| **Phase 3: 三模完备与多人转发** | 第 8~11 周 | SuperNode 选举转发、Docker SFU 服务端、Tailscale Sidecar、媒体 E2EE、可选游戏联机 TUN + WFP 隔离 | 1 推 6 看流畅无卡顿，Docker 1 分钟部署，445/3389 扫描 100% 拦截 |
| **Phase 4: 电竞体验打磨** | 第 12 周+ | 非注入式透明悬浮窗、全局热键 PTT、成员独立音量、DeepFilterNet3、macOS/Linux 适配 | 待验证目标：在明确游戏／反作弊版本矩阵中记录无边框全屏运行及告警结果；不作通用兼容或风险保证 |

## 实际策略与拓扑建议的快照语义

当前媒体会话按 peer Mesh 发送，`selected_media_path` 由成功提交的适配器 endpoint 派生，标记 Mesh 和 EasyTier／Tailnet／Docker relay 承载网络；它不提供物理直连或媒体认证成功的证明。无已提交 endpoint 时为 `None`。历史 `active_topology=MeshDirect` 仅代表逻辑 Mesh，旧名字不保证物理直连。`TopologyDecision` 和 IPC 的 `topology_recommendation` 为独立建议；兼容 `topology_mode/reason` 继续保留推荐语义。引擎不将房票 `sfu_addr` 当 codec SFU 能力，真实转发、带宽反馈和自动切流需后续独立实施。
