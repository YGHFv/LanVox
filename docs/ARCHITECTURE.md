# LanVox 技术架构与落地执行方案（v2.1）

> 去中心化 / 混合组网游戏语音与超低延迟屏幕共享软件（支持可选共存自建 Docker 账户与辅助组网服务端）

## 一、 项目定位、核心指标与非目标

### 1.1 产品定位
LanVox 是一款面向 PC 游戏玩家的**去中心化 / 混合组网、超低延迟语音与高帧率屏幕共享桌面客户端**。项目采用**数据面组网内核与控制面服务端正交解耦**的设计：
- **底层数据面组网内核（自由选择）**：EasyTier（国内 P2P 穿透极强、无 TUN、支持多路径聚合）、Tailscale（海外及复杂 NAT 生态成熟、无 TUN `tsnet`）或纯 Docker SFU 转发；
- **可选共存的自建 Docker 协同服务端（可与 EasyTier / Tailscale 同时运行）**：作为私有服务器负责**账户身份体系、公会常驻房间大厅、辅助组网（自动下发私有中继/引导节点与房票交换）**，并在 P2P 打洞失败或多人高清观战上行不足时提供按需 SFU 媒体兜底。

既支持**零服务器免注册直连开黑**，也支持小队/公会部署一台轻量 Docker 容器获得账户同步、免贴邀请码大厅与稳定辅助组网，同时在日常小队场景继续享受 P2P 直连的零服务器带宽消耗。

### 1.2 核心工程指标（SLO）

| 维度 | 目标指标 | 说明 |
|---|---|---|
| **语音端到端延迟** | **25ms ~ 60ms**（不含物理网络 RTT/2） | 采音 + 3A + 编码 + 抖动缓冲 + 解码 + 播放 |
| **屏幕共享端到端延迟** | **< 50ms**（局域网/同城直连） | 1080p60 采集 → 硬编 → 传输 → 硬解 → 渲染全链路 |
| **画质规格** | 1080p60（默认）/ 1440p60 / 4K60（可选） | 支持 AV1 / HEVC / H.264 硬件加速，支持 HDR→SDR 自动映射 |
| **资源占用（游戏中）** | CPU < 3%，GPU 额外占用 < 5%，内存 < 150MB | 确保不影响高帧率竞技游戏（CS2/Valorant/Apex 等） |
| **房间规模支持** | 2~5 人纯 Mesh；6~12 人自动 SuperNode；12~50 人 Docker SFU | 按人数与带宽状态自动切换媒体拓扑 |
| **平台优先级** | **P0：Windows 10 (20H1+) / Windows 11**<br>P1：macOS (Apple Silicon) / Linux (Wayland/X11) | Windows 优先实现全套零拷贝硬编解与进程内录 |

### 1.3 明确的非目标（Non-Goals）
- 不构建平台级中心化 SaaS 账号体系或强制云端登录（零服务器时完全依靠本地 Ed25519 身份密钥 + 邀请码；需要账户与常驻频道时，由玩家自行部署私有 Docker 容器托管，数据 100% 归玩家所有）。
- 不做面向公网数千人的大直播推流（专注小队开黑与公会内部观战）。
- 不内置任何会触发游戏反作弊误报的底层内核驱动或未签名 DLL 注入。

---

## 二、 整体系统架构与进程模型

系统采用**控制面与数据面分离**的混合架构，严格解耦 UI 展示层、核心引擎层与网络接入层。媒体帧数据绝不经过 WebView/IPC，全程在 Rust/GPU 侧闭环处理。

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
|  | - Ed25519 身份鉴权     |  | - Opus (FEC + DTX)    |  | - D3D11VA 硬解   |  |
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
|  [EasyTier (P2P 主力)]   |   [Tailscale (tsnet)]   |   [纯 Docker SFU 直连]   |
+------------------------------------------------------------------------------+
```

| 组网数据面内核 | 底层引擎 | 适用场景 | 与自建 Docker 共存时的协同增益 |
|---|---|---|---|
| **内核 A：EasyTier（主力）** | Rust `easytier-core` | 国内玩家首选。极强 NAT 穿透（支持对称型打洞、KCP/QUIC 多协议、多路径聚合）。 | 自动从 Docker 拉取房间票据并注入私有 EasyTier 中继地址（替代公共节点），小队 2~4 人照常 P2P 直连零服务器流量，打洞失败或多人观战时无缝切流 Docker SFU。 |
| **内核 B：Tailscale** | Go `tsnet` | 海外玩家、复杂企业级防火墙、已有 Tailnet/Headscale 的用户。 | 共享 Docker 账户身份与房间大厅，自动下发 Headscale/协调服务器配置与房间成员映射，免手工交换邀请码。 |
| **内核 C：纯 Docker SFU 直连** | 自研 Rust 服务端 | 极端双层对称型 NAT、大型公会（>10 人高清观战）、追求最稳体验的团队。 | 客户端不启 P2P 虚拟网，直接通过 QUIC/UDP 连接同一台 Docker 服务端完成信令与 SFU 媒体分发。 |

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
- `sfu_addr`：（可选）Docker SFU 服务器地址与证书指纹（Cert Pinning）

---

## 四、 信令发现与去中心化房间状态机

### 4.1 废弃 mDNS / UDP 广播发现的原因
- 多数虚拟网（如 Tailscale `tsnet`、L3 点对点隧道）默认不转发二层广播/组播包；
- 广播无法感知节点异常断电离线，且弱网下状态易失真。

### 4.2 成员发现与状态同步机制
1. **底层拓扑直读（Peer Discovery）**：
   - 模式 A：直接订阅 `easytier-core` 内部路由表变更事件，毫秒级感知对端节点上下线。
   - 模式 B：监听 `tsnet` 的 `LocalClient.WatchIPNBus` 节点状态流。
   - 模式 C：由 Docker 信令服务端通过 QUIC 控制流实时推送成员列表。
2. **控制面通信（Control Plane）**：
   - 发现新节点后建立 **QUIC 长连接**（TLS 1.3 + 自签证书指纹校验 + Ed25519 身份签名）。
   - 控制信令走 **QUIC Reliable Stream**，承载昵称/头像、麦克风状态、推流元数据与链路探测指标。
3. **去中心化房间状态与房主漂移**：
   - 成员状态采用轻量化 **Gossip + LWW-Map（Last-Write-Wins CRDT）**，每个节点仅更新自身字段，天然无冲突。
   - 初始由持有 `host_pubkey` 私钥的创建者拥有房间管理权；若房主离线，所有节点按确定性规则选举临时协调节点（Coordinator）负责转发拓扑调度，原房主重连后自动收回管理权。

---

## 五、 超低延迟音视频与屏幕共享引擎

### 5.1 端到端 50ms 延迟预算拆解（1080p60 本地/同城直连）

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

### 5.2 屏幕采集与零拷贝 GPU 编码管线（Windows 主力）
- **采集选型**：默认使用 **WGC（Windows.Graphics.Capture）** 按游戏窗口精准采集（保护桌面隐私、支持无边框全屏）；全屏桌面回退至 **DXGI Desktop Duplication**。
- **GPU 预处理**：在同一块 GPU Adapter 上使用 Compute Shader / D3D11 Video Processor 完成 **HDR10/scRGB → SDR BT.709 实时 Tone-Mapping**、分辨率缩放与 BGRA→NV12/P010 转换，解决 HDR 游戏推流发灰和双显卡笔记本跨 PCIe 掉帧问题。
- **硬件编码器优先级**：`NVENC (AV1/HEVC/H.264) > AMD AMF > Intel QSV > Windows MFT > 软件极速兜底`。
- **低延迟编码核心参数**：零 B 帧（`bf=0`）、Intra Refresh（周期性帧内刷新替代突发性大 I 帧）、Single-Frame VBV 平滑码率、静止画面动态降帧节能。

### 5.3 观看端硬件解码与零拷贝原生渲染
- 严禁通过 Tauri IPC / Base64 / DOM Canvas 搬运高帧率原始画面。
- 观看端使用 D3D11VA / DXVA2 硬解输出显存纹理，由 Rust 侧 `wgpu` / 原生 D3D11 SwapChain 直接渲染至贴合在 Tauri UI 指定区域的**原生子窗口（Child HWND）**，前端 React 仅叠加悬浮控制条。

### 5.4 游戏语音与系统进程内录管线（Audio Pipeline）
1. **低延迟 I/O**：采用 Windows **WASAPI Event-Driven**（`IAudioClient3` 最小缓冲周期 2.67ms ~ 10ms）。
2. **双模式无回声进程内录（Windows 10 20H1+ `PROCESS_LOOPBACK`）**：
   - **游戏进程专属模式（默认）**：`INCLUDE_TARGET_PROCESS_TREE`，仅采集目标游戏进程树音频。
   - **全桌面无回声模式**：`EXCLUDE_TARGET_PROCESS_TREE`，排除 LanVox 自身进程音频，彻底根除语音回声闭环。
3. **3A + DSP 链路**：48kHz/10ms 采集 → 高通滤波 → AEC 回声消除 → AI 降噪（RNNoise 轻量档 / DeepFilterNet3 强力档）→ AGC + 限幅器 → VAD / 全局热键 PTT → Opus（20ms 帧，带内 FEC + DTX，人声 24~64kbps；游戏立体声独立轨 96~160kbps）。
4. **接收端混音**：每路独立自适应 Jitter Buffer（20~80ms）→ Opus 解码 → 独立音量控制（0%~200%）→ 32-bit 浮点混音 + Soft-Clipper → 输出。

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
- **语音流最高 QoS**：独立高优队列，绝不被视频流阻塞；Opus 带内 FEC + 丢包 > 3% 自动启用 RED 冗余发送。
- **视频流抗丢包**：RTT < 60ms 时优先 **NACK 选择性快速重传**；中高丢包开启自适应 **ULP-FEC**；不可恢复时发送 **PLI** 触发快速 IDR/LTR 恢复。
- **拥塞控制（简化 GCC）**：每 100ms 反馈到达时间差，触发三级优雅降级（先降码率 → 再降帧率 → 最后降分辨率），编码器热更新不黑屏。

### 6.4 动态拓扑切换（破解家宽上行瓶颈）
1. **Tier 1：纯 Mesh 直连**（观战人数 ≤ 3 且推流端上行余量充足）。
2. **Tier 2：SuperNode 超级节点转发**（无服务器且观战人数 ≥ 4 或推流端上行拥塞）：根据 `Score = 0.5*上行余量 + 0.3*(1/平均RTT) + 0.2*丢包稳定度` 选举网络最优成员做纯内存包转发（不重编码，CPU < 1%）。
3. **Tier 3：Docker SFU + Simulcast 双流**（模式 C）：推流端推 1 路（或 1080p60 + 720p30 双层），SFU 按各观战者带宽独立选层分发，弱网观战者不拖累全房画质。

---

## 七、 Docker 自建协同服务端设计（账户 + 辅助组网 + 按需 SFU）

服务端为 Rust 单二进制文件（镜像 < 25MB），采用 SQLite 嵌入式存储实现零外部依赖一键启动，内置四大协同模块，**可与 EasyTier / Tailscale 无缝共存**：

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

部署配置详见 `deploy/docker-compose.yml` 与 `deploy/Dockerfile`。

---

## 八、 安全、隐私与反作弊兼容性设计

1. **双层加密**：传输层加密（EasyTier / Tailscale WireGuard / QUIC TLS 1.3）+ 应用层媒体 E2EE（经由第三方中继/SFU 时仅包头明文，音视频 Payload 由房间派生密钥 AEAD 加密）。
2. **无 TUN 零暴露 + TUN 严格白名单**：默认无 TUN 零宿主机端口暴露；手动开启游戏联机 TUN 时，启用 WFP 会话级入站白名单（默认全拒绝，硬阻断 135/139/445/3389/5985，仅放行勾选的游戏端口），并使用冷门网段（`10.144.0.0/16`）规避代理/VPN 冲突。
3. **反作弊红线**：严禁未签名 DX/Vulkan DLL Hook 注入。游戏内悬浮窗采用**纯外部透明鼠标穿透置顶窗口**（`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE`），完美兼容现代无边框全屏游戏，零封号风险。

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

| 阶段 | 周期 | 核心交付 | 验收标准（DoD） |
|---|---|---|---|
| **Phase 1: 核心闭环 MVP** | 第 1~3 周 | EasyTier 无 TUN 集成、底层拓扑发现、QUIC 信令、WASAPI+RNNoise+Opus 语音通话 | 跨运营商双人免管理员权限秒连，语音端到端延迟 < 80ms |
| **Phase 2: 屏幕共享与桌面端** | 第 4~7 周 | WGC 采集、HDR→SDR、NVENC/AMF/QSV 硬编、Process Loopback、NACK/GCC、Tauri v2 + 原生子窗渲染 | 1080p60 端到端延迟 < 50ms，游戏内录零回声，游戏掉帧 < 5% |
| **Phase 3: 三模完备与多人转发** | 第 8~11 周 | SuperNode 选举转发、Docker SFU 服务端、Tailscale Sidecar、媒体 E2EE、可选游戏联机 TUN + WFP 隔离 | 1 推 6 看流畅无卡顿，Docker 1 分钟部署，445/3389 扫描 100% 拦截 |
| **Phase 4: 电竞体验打磨** | 第 12 周+ | 非注入式透明悬浮窗、全局热键 PTT、成员独立音量、DeepFilterNet3、macOS/Linux 适配 | 主流竞技游戏无边框全屏稳定运行，零反作弊告警 |
