# 桌面窗口、配置记忆与共享观看优化

## 当前实现与验收边界

以下按当前源码描述已接入的行为。最新各阶段集中验证结果见 [实施台账](IMPLEMENTATION-PLAN.md)，包括前端、桌面、严格 Clippy 和 Android 编译证据；Windows 原生合成像素 smoke 保留在首阶段记录中。文末保留历史观察与完整验收矩阵，不能将单机结果外推为双真机、硬件媒体或多屏验收完成。

### 窗口自适应与恢复

- 首次启动按当前显示器工作区最大化，适配当前电脑，不再直接显示固定的 1480×940 窗口。
- 后续恢复上次正常窗口尺寸、位置和最大化状态；窗口先恢复再显示，减少尺寸跳动。
- 使用 Tauri 官方 `tauri-plugin-window-state`，锁定 2.4.1，兼容项目 Rust 1.92。窗口状态由插件保存在应用配置目录的 `.window-state.json`。
- 已保存窗口超出当前显示器工作区时缩小、居中；显示器移除时利用插件的可用显示器检测避免直接恢复到离线屏幕。
- 独立观看窗口同样记忆尺寸与位置，关闭主窗口时同时关闭观看窗口。
- 全屏作为临时观看状态；退出全屏或关闭全屏窗口时先恢复正常窗口状态，避免下次直接进入全屏。
- Android 保留可见启动窗口，不加载桌面窗口状态插件。

### 配置记忆

继续兼容 `lanvox:preferences:v1`，新增字段按默认值补齐，不清空已有昵称和音视频配置。

| 配置 | 保存与恢复 |
| --- | --- |
| 昵称、主题、输入输出设备、增益、DSP、编码参数、IPv6 辅助 | 延续原有记忆 |
| 房间名、组网模式、引导节点列表 | 输入或切换时保存，刷新及重新启动恢复；Docker 中继地址由登录服务器提供，旧 SFU 草稿仅保留配置格式兼容 |
| 自建服务器地址草稿、用户名 | 输入时保存；地址草稿与当前登录会话地址分开，编辑不会影响在线请求 |
| 常驻房名称与模式 | 保存上次输入，创建后保留 |
| PTT、降噪模式、网络诊断面板开关 | 保存并在初始化时恢复 |
| 共享源类别与标题 | 重新枚举系统源后按类别与标题匹配；不复用上次进程的窗口句柄 |
| 内嵌／浮动小窗、显示比例、统计显示 | 自动保存 |
| 独立窗口置顶、显示比例 | `lanvox:viewer:v1` 保存 |

恢复配置时验证字段类型、枚举、数值范围；坏数据回退到支持的默认值。服务器密码不写入配置；房间邀请码包含访问权限，本轮不额外缓存邀请码输入框。共享源恢复后仍须明确点击“开始共享”，不因重启自动采集屏幕。

### 配置查看、导入导出与恢复

设置中的“配置与缓存”提供以下交互：

- **查看与导出**：显示可导出的 JSON，可复制或下载。采用 `lanvox.preferences`、`version: 1` 的显式 schema，只包含昵称与偏好白名单，不导出身份密钥、登录会话、访问令牌、密码或房票。连接地址只保留允许的协议和主机端口，移除用户凭证、路径、查询参数与片段；私有服务子路径需要导入后重新补充。
- **校验与预览**：选择文件或粘贴 JSON，限制 UTF-8 内容为 64 KiB；检查 schema、版本、字段完整性、未知字段、类型、枚举与范围。昵称最多 32 字符，字符串偏好最多 8192 字符，输入增益为有限的 0–200 数值。校验通过先显示昵称、房间、组网模式及主题预览，再由用户点击应用。
- **应用与失败保护**：导入时重新校验，先成功写入主偏好缓存再替换内存；解析、校验或首次存储失败时保留当前配置。应用会同步主题、设备与音频偏好、IPv6 辅助、PTT 和诊断显示，不自动连接房间或开始采集。设备或音频运行时是否成功应用仍以对应操作反馈为准。
- **重置与撤销**：恢复默认需要二次点击确认，仅重置昵称与主客户端偏好；保留服务器登录、常驻房列表、独立观看偏好及原生窗口几何。导入或重置后可撤销一次，恢复替换前的偏好；撤销快照只保存在本次应用进程中，关闭后不保留，也不提供多步历史。
- **缓存概览与锁定**：只显示已知缓存项的 UTF-8 内容大小，不展示令牌或房票内容。连接房间或房间、服务器、音频操作未结束时，禁止导入、重置与撤销，导出仍可查看。旧缓存恢复继续按字段宽容读取，严格导入格式不会使已有可用缓存整份丢失。

实现入口为 `preferences.ts`、`useLanVoxStore.ts` 和 `SettingsModal.tsx`。配置 JSON 是可迁移偏好，不是完整账号或身份备份。登录凭据的 Windows Credential Manager／Android Keystore 路径、旧缓存迁移和失败行为见 [SECURE-CACHE.md](SECURE-CACHE.md)；真实房票不再持久保存在 WebView 缓存中。

### 共享观看

- **内嵌观看**：保持房间主体布局，可切换本地与远端共享画面。
- **全屏观看**：依次尝试 Tauri 原生窗口全屏、浏览器 Fullscreen API；不可用或调用被拒绝时，使用 CSS 固定定位的应用内沉浸布局。CSS 回退只占满应用视口，不承诺隐藏系统标题栏或状态栏。双击画面或工具栏切换，Esc 返回；重复请求受互斥保护，进入全屏不持久化全屏状态。原生子窗口区域的双击事件需单独真机验证，工具栏全屏按钮位于绘图区外。
- **房间浮动小窗**：固定在房间右下角，可拉伸尺寸，一键回到内嵌观看。
- **独立置顶窗口**：独立 Tauri 窗口，可拖动、缩放、取消置顶、全屏；重复打开复用同一窗口并切换观看对象。只初始化画面组件，不重新创建语音／房间会话，关闭观看窗口不会离开房间。
- **显示比例**：完整显示（保留黑边）与裁剪填满可切换，统计条可隐藏。
- **Canvas 观看清晰度**：原有预览固定 640×360；观看接口按画面区域请求尺寸，上限 1920×1080，源分辨率不足时不会虚假提升清晰度。
- **Canvas 帧读取**：同一画面一次最多一个请求，等待解码完成再继续；源切换后丢弃过期帧，时间戳相同则跳过压缩与传输；隐藏窗口降低轮询频率。JPEG 编码在阻塞任务池执行，采集指标与画面分开轮询，指标约 600ms 更新一次。
- 无新帧超过 5 秒提示等待／重试，不把冻结画面当成持续实时数据。原生共享源枚举失败时提示刷新，不提供演示用的虚假系统句柄。

### Windows 独立窗口原生 GDI 路径

仅 Windows Tauri 的 `screen-viewer` 独立窗口尝试原生子 HWND；主窗口内嵌和浮动小窗、浏览器及 Android 保留 Canvas。初始化、命令或原生表面运行失败时自动回退到 `JPEG IPC → Canvas`，界面标示实际观看路径。

当前原生实现是 **GDI CPU 绘制**：已有本地采集或远端软件解码输出的 CPU RGBA 帧，在 Rust 内转换为 BGRA，通过 `StretchDIBits` 绘制到子 HWND。该路径免除画面 JPEG 压缩与 WebView 像素 IPC，但仍有 CPU 帧复制、颜色转换与 GDI 拷贝；不属于 D3D11 swapchain、硬件解码或 GPU 零拷贝。独立窗口复用已有源，不创建另一套采集、远端解码、语音或房间会话。

- HWND、GDI 资源与消息泵由专用线程拥有并释放，另一个有界取帧线程读取已有源；待绘帧只保留最新一帧，布局更新合并，避免积压旧画面。
- 支持 resize、完整显示／裁剪填满、隐藏和关闭；布局按当前 DPR 换算到客户区物理像素。窗口最小化、不可见、无帧或帧过期时隐藏绘图区，保留 HTML 等待状态。
- 源切换复用表面，以 generation 丢弃旧源延迟返回的帧；前端命令队列与 lease 防止 React StrictMode、卸载或旧 start/stop 请求关闭新的表面。
- 父 HWND 与窗口标签由 Rust 获取，不接受 JavaScript 传入句柄；关闭、销毁和应用退出会清理原生会话。命令通过阻塞工作池执行，像素不进入控制命令。
- 原生子窗口具有系统层级遮挡限制，HTML 不能任意叠在其像素上方；观看工具栏、路径提示放在原生绘图区外。全屏、DPI 变化、最小化恢复、双击输入和关闭竞态仍须 Windows 真机验收。

### 处理耗时与真实能力提示

本地显示采集／校验／初始缩放、编码耗时；远端显示本机解码耗时。每阶段用本机 `Instant` 单调时钟记录最近值及 EWMA（α=0.2），样本计数饱和累加，只接受有限非负值。没有样本显示“未测量”，旧 telemetry 缺失新字段时使用默认值，保留原有计数。编码计时包含实际调用、失败与内部重试，解码计时不包含网络等待和绘制；这些数据不构成端到端延迟，不能拿远端捕获时间直接减本机时间。

编码／解码 backend 由实际调用者标记，例如 `software_openh264`、`software_lanvox_screen_h264`；外部注入实现未标记时显示后端未知。主窗口统计明确标识 `JPEG IPC → Canvas`，独立窗口原生路径标识 `windows_gdi_cpu`，不根据显卡 DLL 或操作系统能力探测推定正在使用硬件编码、硬件解码或某种绘制后端。

| 功能 | 当前实际边界 |
| --- | --- |
| Windows 采集与编码 | 阶段 16 源码已接 WindowStrict WGC → CPU RGBA → OpenH264；MonitorCompatible 保留 DXGI/GDI。窗口失败或关闭不回退桌面裁剪；WGC 系统资格仍不等于运行时成功，源码、自动门槛、归档推送及对应 CI 已完成，真实窗口、设备验收边界见 [WINDOW-CAPTURE.md](WINDOW-CAPTURE.md)。60／120 FPS 选项不是实测链路帧率承诺 |
| Windows 独立观看 | 已接入 GDI CPU 子窗口路径及 Canvas 回退，D3D11／wgpu swapchain、GPU 硬解与零拷贝仍待实现 |
| 桌面透明 HUD | 阶段 21 已接入 Windows 原生只读状态悬浮层与设置显式入口，默认关闭；独占全屏、反作弊环境及物理输入兼容仍未验收。未提供游戏注入或图形 hook，详见 [GAME-OVERLAY.md](GAME-OVERLAY.md) |
| 进程 loopback | 阶段 17 源码与自动化门槛已收口并归档推送；SHA `1fdb14f5ab0e049cfb5617b1622ba4117ec9dfba` 对应的 Windows、Android signed APK/AAB、Docker CI 三 job 均成功。Android codec 已链接，设备输出仍待验。manager 用例使用任务自有音源和合成视频，不证明真实 WGC 或物理扬声器；默认关闭，运行时能力及生命周期 gate 未确认则禁止开启。专用 API 文档最低 build 20348，不能以 20H1 代替。详见 [GAME-AUDIO.md](GAME-AUDIO.md) |
| AEC／语音 FEC | Stage22B 已接入可选 SpeexDSP 软件 AEC worker 与最终输出参考；普通构建默认关闭，真实设备保持 Unaligned／保真旁路。Opus in-band FEC 按认证连接协商并检查真实 LBRR，无冗余时执行 PLC。FEC 丢包恢复不等于回声消除 |
| 降噪与静音省包 | RNNoise 已接入；兼容旧 `DeepFilterNet3` 选项的实现是轻量扩展器，未加载 DFN3 模型；静音省包采用 VAD，不等于编码器原生 DTX 或 FEC |
| 视频码率 | OpenH264 允许正常码率跳帧；跳帧不消耗传输帧号，不作为编码故障触发 IDR 重试。阶段 9 已接入真实发送压力及保守策略恢复，桌面满队列时采集前跳帧；详见 [NETWORK-FEEDBACK.md](NETWORK-FEEDBACK.md)，仍不等于 GCC 或可用带宽估算 |

## GitHub 参考与取舍

本轮参考行为和架构，不整体引入它们的媒体栈或照搬界面。

1. [tauri-apps/plugins-workspace · window-state](https://github.com/tauri-apps/plugins-workspace/tree/v2/plugins/window-state)：窗口尺寸、位置、最大化状态恢复，以及离线显示器检测。直接采用官方插件，避免再维护一套系统事件缓存。
2. [livekit/components-js · FocusLayout](https://github.com/livekit/components-js/blob/main/packages/react/src/components/layout/FocusLayout.tsx)：共享画面作为聚焦主体，成员切换与共享显示分离。保留现有房间和媒体传输实现，抽取可复用画面组件。
3. [moonlight-stream/moonlight-qt · streaming/session.cpp](https://github.com/moonlight-stream/moonlight-qt/blob/master/app/streaming/session.cpp)：窗口化／全屏的显示状态与流会话区分。观看模式切换不重建房间、语音或推流会话。
4. [Zero-wyc/ZViewer · 固定参考提交](https://github.com/Zero-wyc/ZViewer/tree/227a2f3e59a388654e471b4cdbc179d38fc6f60a)：本地只读参考固定为 `227a2f3e59a388654e471b4cdbc179d38fc6f60a`，不把参考仓库或其构建产物纳入源码推送。借鉴与本项目的落点如下：

| ZViewer 参考行为 | LanVox 采用或保留的边界 |
| --- | --- |
| 原生全屏与网页全屏分层，例如 `modules/room/watch-together/WatchTogetherCore.tsx`、`WatchTogetherPanel.tsx` | 全屏失败仍可进入 CSS 沉浸布局，保留退出路径，不重建房间会话 |
| `useFullscreenOverlayHost.ts` 与 `CommentListSheet.tsx` 将浮层挂到全屏宿主，测量控制栏高度 | 全屏与窄屏需保证控制栏可用；本轮原生 GDI 表面采用绘图区外工具栏，未移植其评论／portal 系统或游戏内 overlay |
| 清晰度与实际选中轨道对应，断线／直播恢复具备专门回归脚本 | 显示实际软件 backend、渲染路径及无帧等待，失败回退 Canvas；质量反馈与自动重连仍需按 LanVox 协议独立实现与验证 |

以上是交互和架构行为借鉴，不替换 LanVox 的 QUIC 协议，也不因此获得 ZViewer 的媒体能力、硬解、零拷贝或 GCC。

## 后续优化顺序

阶段 17 的独立“共享伴音”面板已接入，保留视频和人声操作的各自生命周期。用户显式选择“该应用及子进程”或“除 LanVox 外的系统声音”，刷新原生选择后开启；缓存、导入、重入房和恢复不自动开启。界面区分首 PCM 的本地采集 live 与共享事务 committed，不把它们标为对端已听到。状态缺失或旧 DTO 显示未知并禁止开启，清理未确认禁止重试；停止携带精确 operation ID，旧响应不能停止或重放新操作。接收来源、伴音音量 0..200% 和 mute 独立于人声，deafen 提示已授权上行仍可能继续。浏览器不伪造系统伴音活动，Android 不发送进程 loopback；接收 codec 已链接，但 Android 真机输出尚未验证。

提交前取消仅撤匹配的 pending 伴音，保留原 `has_game_audio=false` 视频；已提交后的停止才等待新 IDR 发布 false。精确取消与过期关闭由原生 publication 锁事务处理，旧操作不能关闭后继共享。界面仅在原生报告 `can_retry=true` 且当前支持/选择有效时允许重试：除清理和 worker 结束外，还要求当前 publication ready，不能只见 `cleanup_confirmed` 就启用按钮。

阶段 17 自动门槛已完成：生产前端构建和 **124 项 Playwright** 通过。根工作区 **503 pass/6 ignored**（Core 126、Audio 93、Video 104）及根严格 lint通过；无默认 feature Audio 73/Core 115；game-only Audio **81 pass/3 ignored**、Core **123 pass**，见 `stage17-game-only-final.log`；voice-only Audio **85 pass/3 ignored**、Core **118 pass**，见 `stage17-voice-only.log`。Tauri 常规 **75 pass/4 ignored**、native COM/FTM 和任务自有 include 捕获各 **1 pass**，Tauri 严格 lint及 Android ARM64 Rust check 通过。manager 到真实 QUIC peer 的端到端 **1 项通过**：captured=16、encoded=16、admitted=15；记录 L400、L800、R400、R800 四个频率能量值；至少四帧同时满足 L400>10、R800>10、L400>4×L800、R800>4×R400，确认 frames_decoded>0 且视频尺寸为 160×90，并验证 exact join 与 peer metadata false。合成视频不证明真实 WGC，receiver stereo PCM 不证明物理扬声器发声。Stage17 已归档并推送，远端 SHA `1fdb14f5ab0e049cfb5617b1622ba4117ec9dfba` 的 CI run `48137988577` 三 job 全部成功；Android codec 已链接，外部设备验收仍待完成；Stage22B 的 SpeexDSP AEC worker 已接线，但真实设备保持 Unaligned／旁路。音画共同 clock/统一调度独立后续实施，当前未实现。完整日志索引见 [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md)。Stage16 的 113 项为历史门槛，不与 124 项重复累计。

阶段 16 已增加原生采集状态投影：仅 `capture_state=active` 且 `preview_valid=true` 显示 LIVE，等待首帧与 resize 不用目标分辨率冒充实际尺寸；旧后端缺字段显示未知。启动/停止、源列表刷新与迟到 JPEG 绘制分别检查显示代和 source generation，关闭后要求重新选择源；资源退出未确认单独显示。前端生产构建与全量 113 项回归通过，阶段 16 的两套 Rust 测试、严格 Clippy、Android ARM64 Rust check 等本地源码门槛也已完成；WARP 资源 smoke 未调用 StartCapture。源码 `cac5da7e97dc11d2a2245c57ec12b4efa00f9480` 已归档推送，CI run `48114774532` 三 job 成功；真实 WGC 窗口、音频设备和手机验收仍待执行，完整证据见 [WINDOW-CAPTURE.md](WINDOW-CAPTURE.md)。该归档不等于设备验收或新版本发布。

1. **原生渲染验收与演进**：先验证 Windows GDI 子窗口实际像素、颜色、布局、资源释放及回退，再对接 D3D11／wgpu 原生表面；全屏和小窗继续复用同一源。当前不能称为零拷贝或 60/120FPS 全链路实时渲染。
2. **编码与传输**：验证 OpenH264 正常跳帧及动态目标设置，再接入真实带宽反馈与硬编解码能力实测；端到端延迟需建立可校准的测量方法。已有阶段耗时不能替代端到端指标，已有帧率选项也不代表实际观看帧率承诺。
3. **多屏验证**：增加双显示器热拔插、负坐标副屏、125%／150% 缩放、任务栏不同边缘与睡眠恢复的人工验证矩阵。
4. **多人网络实测**：两台真机验证直连与中继下的多成员切换、共享中断／恢复、后台置顶观看、主窗口关闭和设备切换。
5. **缓存管理验收**：验证导入／导出、非法输入不变更、存储失败、重置／撤销和在线锁定；账号令牌迁移至系统凭据库，保存失败、退出删除、重启鉴权与旧会话迟到回调须独立回归，Android Keystore 的实机行为仍需设备验收。

## 验证方式

```powershell
pnpm --dir apps/desktop build
pnpm --dir apps/desktop test:e2e
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --lib
```

Playwright 默认使用本机 Edge，通过生产构建预览回归；可设置 `PLAYWRIGHT_CHANNEL` 切换 Chrome 等已安装浏览器。命令示例是验证入口，不是本轮通过记录。新增测试覆盖配置导出凭证排除、导入原子校验／持久化／撤销、未知字段／超限拒绝、重置保留其它缓存、在线锁定，以及旧遥测默认与异常值兼容；保留房间／节点恢复、观看模式、全屏、窄窗口布局与恢复选源但不自动开始共享的回归。本轮是否通过以主线程最新集中验证记录为准。

## 历史本机验证记录（2026-12-08，早期窗口与 Canvas 阶段）

以下保留原阶段观察，不外推到本轮新增配置管理、原生 GDI、遥测或 CSS 回退，也不作为本轮源码推送门槛。

- 本机单显示器：2560×1600，工作区 2560×1516；首次启动原生窗口最大化。Windows 的不可见窗口边框会使 outerSize 大于工作区，客户区与系统标题栏仍由系统适配。
- 使用 `com.ygvlive.lanvox.verify` 独立应用标识验证，未覆盖正常用户配置。
- 原生窗口调整到外框 1100×760、位置 (120,100)，正常关闭后重新启动，外框和位置完全恢复，房间名称也从本地缓存恢复。
- WebView2 原生测试通过：主窗口全屏／Esc、独立观看窗口创建、置顶／取消置顶、独立窗口全屏／Esc、关闭小窗后保留房间连接。
- 原生测试发现 `onCloseRequested` 内部使用 `destroy()`，已补充 `core:window:allow-destroy`，并加入权限配置回归断言。
- 截图检查发现共享区域在纵向空间不足时挤压工具栏，已限制该面板收缩并显式设定画面区域宽度，加入工具栏边界检查。
- **历史测试规模**：当时浏览器生产构建回归为 4 项、Rust 桌面库为 33 项；这两个数字仅描述早期阶段，不代表当前测试数量或本轮通过结果。该阶段未连接第二台观看设备，不能据此确认远端实际帧率、网络延迟或硬件解码性能。

## 验收矩阵与剩余检查

第一阶段源码已于 `c9276f2` 归档推送，集中门槛记录见 `IMPLEMENTATION-PLAN.md`：14 项浏览器生产回归、34 项 Tauri 测试、严格 lint 和 Windows GDI 合成实像素 smoke 通过。下表保留完整检查范围；自动化或本机合成检查通过不替代尚未取得的多屏、Android 和跨设备证据。

- 配置管理：合法导入预览与应用、错误 schema／版本／类型／枚举／范围／未知字段／64 KiB 上限、导入失败不变更、存储失败保护、刷新恢复、重置后保留账号与常驻房缓存、一次撤销、在线与操作中锁定；检查导出无凭证及地址脱敏。
- 全屏兼容：原生全屏、Fullscreen API，以及两者不可用或拒绝后的 CSS 回退；Esc、退出与关闭不污染正常几何；窄屏不遮挡工具栏。浏览器自动化通过不替代 Android WebView 真机验证。
- Windows GDI：本地与远端实际画面、RGBA/BGRA 颜色、contain／cover、DPI／resize、全屏与最小化恢复、源切换过期帧、5 秒无帧提示、工具栏和输入、StrictMode／关闭竞态及无残留 HWND／线程；初始化与运行失败自动 Canvas 回退。
- 媒体观测：本地采集／编码与远端解码最近值／EWMA、无样本与旧 JSON 默认、实际 backend 与路径提示；OpenH264 真实低码率跳帧、连续解码、提高码率恢复及相同目标不重建。阶段耗时不得标作网络或端到端延迟。
- 人工网络与多屏：真实 IPv6 手机／电脑、直连与中继、断开恢复、双显示器热拔插及缩放；这些跨端验收由总计划跟踪，本页不提前给出通过结论。

上述第一阶段日志与截图存于本地忽略目录 `.packaging/validation/`，源码快照、校验和及日志归档存于 `.packaging/archives/20261208-ipv6-viewer-preferences/`。本轮原生集成中的系统网络授权提示未操作；受遮挡截图不作为全部交互通过的证据，真实颜色与比例由专属合成像素 smoke 单独确认。

### 实际媒体路径与拓扑建议

房间快照的 `selected_media_path` 表示已成功加入房间后采用的发送策略：当前只有逻辑 Mesh，其承载网络分别为 EasyTier overlay、Tailnet overlay 或 Docker LVSF v2 中继。该字段不表示已有媒体认证连接、不表示画面正在传输，也不保证物理网络直连；停止语音但保留房间时仍保留策略，离开或中继失联时清空。

`topology_recommendation` 独立提供规划器建议，兼容字段 `topology_mode` / `topology_reason` 仍表示同一建议。当前 SuperNode、codec SFU 与自动切流未实施，房票含中继地址也不等于具有 codec SFU 能力。建议中的上行预算可能来自默认估计，不能当作测量带宽。旧后端缺少新策略字段时，界面显示实际路径未知，不从旧建议反推实际策略。

网络诊断分开展示媒体发送策略、拓扑建议与组网发现路径；Docker 的远端中继入口不标作本机监听，未测量 RTT 不显示为 0ms。诊断导出继续使用白名单，只加入有效策略／承载网络与建议枚举，不导出建议理由、候选节点身份、房票或原始凭据。
