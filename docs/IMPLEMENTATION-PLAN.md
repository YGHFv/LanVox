# 客户端与 IPv6 组网实施台账

更新日期：2026-12-08。此台账用于分段实施和恢复，不把设计目标、编译通过或单机测试写成双真机验收完成。

## 执行约束

- 仅在 `E:\MTool\Work\LanVox` 内修改项目；不删除、移动或重新初始化工作区根目录，不改外部项目、系统网络、防火墙或签名材料。
- 最多三个子代理，主线程分配互不重叠的文件、集中审查与验证。重型构建串行，Cargo 最多两个编译作业；低于 4 GiB 可用内存暂停新增重型构建。手机默认仅做只读诊断，不安装、不改系统设置。
- 既有未提交改动保留并审查。参考仓库、日志、截图、运行状态与构建产物留在 Git 忽略的 `.packaging/` 或 `dist/`；不得推送二进制、密钥、访问令牌或用户运行配置。
- 门槛通过后才明确列举源码、测试、清单和文档进行提交，检查暂存差异，普通 `git push origin main`；不强推、不打发布标签、不自动发布安装包。
- 每阶段记录命令、结果、提交号和剩余限制。恢复时先读本文件、`.packaging/checkpoints/` 和 Git 状态；已运行的主线程优先，不启动重复构建。
- 心跳每 10 分钟唤醒本线程，最长 12 小时；任务结束删除。心跳是恢复提示，不保证客户端关闭、宿主离线或权限丢失后的执行。

## 阶段与门槛

| 阶段 | 范围 | 当前状态 | 完成门槛 |
| --- | --- | --- | --- |
| A | 约束、参考项目、恢复机制与全项目计划盘点 | 本阶段完成 | 现状、架构缺口、参考提交与本地恢复记录已核查 |
| B | IPv6 监听就绪、地址候选、公网/内网通告、解析、拨号调度与 UDP 错误恢复 | 单机门槛通过，双端待验收 | 定向回归、真实本机 IPv6 通信、Rust 测试与严格 lint 通过 |
| C | 配置记忆、可检查/导入/导出/重置，窗口与观看模式 | 实现及浏览器门槛通过 | 14 项前端回归；原生窗口历史验证及本轮集成检查，完整多屏/实机矩阵仍待验收 |
| D | 观看链路、媒体观测、资源边界与网络诊断 | CPU 路径及本机像素门槛通过 | 时序与正常码率跳帧已回归；原生 GDI 合成像素 smoke 通过，GPU 路径尚未实现 |
| E | 全项目质量审查、Android 客户端构建检查、源码提交和本地归档 | 第一阶段已归档并普通推送 `c9276f2` | 两个 Rust 工作区格式/测试/Clippy、前端及脚本检查；源码暂存审查 |
| F | 跨运营商双真机、弱网、多屏、硬编解码和长期性能验收 | 待设备环境验收 | 真实测量记录，不能以单机/模拟替代 |

## 原有文档计划的真实边界

`ARCHITECTURE.md` 第十章是多周产品路线图，不是已实现功能清单。当前有 EasyTier 用户态组网、QUIC、软件 H.264 屏幕采集、音频、Docker/tsnet 适配和 Windows/Android 工程；下列目标仍需独立实现或实测：

- Phase 1：跨运营商秒连与小于 80ms 双端语音尚需真实设备证据。
- Phase 2：WGC、HDR 色调映射、NVENC/AMF/QSV、GPU 硬解尚未实现。Windows 独立观看增加 GDI CPU 子窗口，主窗口/Android 仍为 JPEG IPC/Canvas；所有路径均不可宣称零拷贝。进程内录、端到端小于 50ms、游戏掉帧指标需分别实现/测量。
- Phase 3：拓扑当前只给推荐，媒体仍 Mesh；Docker 服务端 LVSF 与客户端 QUIC 未互通，生产纯 Docker 模式明确拒绝且保留原健康房间。tsnet 控制与二进制 UDP bridge 已实现，需显式启动授权；Android helper 未集成，Tailnet/DERP/ACL 待验收。SFU 证书 pin、真正切流与 simulcast 尚未接通。TUN+WFP 尚不支持。1 推 6 看与部署时限需要环境测试。
- Phase 4：全局 PTT、透明悬浮、DeepFilterNet3 真实后端和 macOS/Linux 完整客户端尚需逐项核实；不得把枚举或接口当成功能完成。
- `DESKTOP-EXPERIENCE.md`：窗口/缓存/观看模式已有实现；配置管理本阶段补齐。多屏热拔插/DPI、硬件媒体管线及双真机列入专门门槛。
- `ANDROID.md`：已有权限/麦克风前台服务与可重复应用的原生插件；网络切换、权限撤销、后台恢复及签名安装必须保留真机验收边界。

## 参考项目

- ZViewer：`Zero-wyc/ZViewer`，本地只读参考固定在提交 `227a2f3e59a388654e471b4cdbc179d38fc6f60a`。重点评估全屏兼容与覆盖层、房间/观看会话分离、质量反馈与断线回退，不整体替换现有 QUIC 协议。
- Tauri 官方 window-state、LiveKit FocusLayout、Moonlight session：沿用 `DESKTOP-EXPERIENCE.md` 中的参考记录。

具体实现、验证结果与剩余事项随阶段完成追加，未通过门槛的条目不标为完成。

## 2026-12-08 本阶段集中验证

日志和产物均在本地忽略目录 `.packaging/validation/`，不推送运行配置、二进制或设备日志。

| 检查 | 结果与证据 |
| --- | --- |
| 根 Rust 工作区 `cargo test --workspace --locked -- --test-threads=1` | 249 通过、2 忽略（显式运行的 GDI smoke 另列、真实显示器采集）；`workspace-gate.log` |
| EasyTier 最新定向真实实例回归 | IPv6 UDP 引导、本机 no-TUN 两项通过；`easytier-final.log` |
| 最新地址迁移回归 | `cargo test -p lanvox-core room_voice --locked -- --test-threads=1` 六项通过，含新增两项缓存地址迁移测试；`core-address-gate.log`。上方 249 项全量统计在这两项新增之前，不累加成未经执行的全量结果 |
| 根工作区严格 Clippy | 最新地址迁移补丁后 `--workspace --all-targets --locked -- -D warnings` 通过；`clippy-address-gate.log` |
| Tauri 独立 Rust 工作区 | 34 测试通过；严格 Clippy 通过。初次 lint 的重复 cfg 属性已移除；`desktop-final.log`、`clippy-desktop-recheck.log` |
| 前端 | 生产构建及 14 项 Playwright 回归通过；`frontend-gate.log`，含迟到全屏请求清理、新旧全屏会话隔离、64 KiB 配置往返和超限导出提示 |
| Go helper | 9 项测试及 `go vet ./...` 通过；`go-gate.log`、`go-vet-gate.log`，含未知/离线目的节点隔离；尚未登录真实 Tailnet |
| Android Kotlin | `:app:compileArm64DebugKotlin` 成功；`android-kotlin.log`。跨 C/E 盘的 Kotlin 增量缓存异常触发无 daemon 回退，最终编译成功；生成代码有弃用警告 |
| Android Rust | 最新地址迁移和 Tailscale 补丁后 Tauri 库 `cargo check --target aarch64-linux-android --locked` 通过；`android-rust-final.log`，NDK 28.2，不等同 APK 打包或安装验收 |
| 格式与脚本 | 两工作区 fmt、版本检查、4 项 Android 准备脚本测试、diff-check 通过 |
| Windows 原生 GDI 实像素 | 显式运行 ignored `native_surface_pixels_fit_clear_and_owner_thread_release` 通过；专属父窗口/子 HWND 的 GetPixel 证明 RGB 顺序、contain 黑边、cover 中心裁剪、clear 隐藏、关闭和 owner 线程释放；不启动网络，不读取其他应用；`native-surface-smoke.log` |

本机 EasyTier 测试曾出现单次首包丢失。核查上游 2.0.3，路由查询表重建存在清空后填充窗口，已发现 peer 的快照并不保证下一 UDP 包必达。测试使用原 10 秒总限内每 200 ms、最多 50 次的探测，逐包校验内容与来源并隔离重复包；生产媒体保持 UDP 语义，由 QUIC 自身管理可靠控制/握手。未以单纯增大超时替代问题分析，也不保证上游永不丢包。

本轮独立观看使用 `com.ygvlive.lanvox.verify` 隔离用户缓存。已观察 `windows_gdi_cpu` 实际帧呈现计数持续增长、contain/cover 和原生全屏/Esc/置顶切换无加载错误，并正常停止采集和关闭窗口。桌面上存在测试程序触发的 Windows 安全中心网络授权提示，未点击授权、未修改防火墙；屏幕截图受遮挡，不能据此认定全部交互验收完成。另以专属合成帧 smoke 验证了原生实际颜色和比例，不把状态计数代替像素证据。截图只留本地。验证后二进制已重建为正常应用标识，仍仅本地保留。

最后审查修复 Tailscale 取消传播：空闲 TCP 帧读取可以取消重用，半帧取消只失效当前 socket，控制房间断开才广播关闭；两个同房 socket 的隔离与关闭回归通过。Go 对不在当前节点列表的目的地丢弃当前数据报，避免某个节点离线关闭其他节点共用的媒体桥。协议格式错误仍关闭当前桥。

第一阶段源码提交 `c9276f2ada24c6dd82653b1599f52cc2756933b1` 已普通推送至 `origin/main`，远端 HEAD 核对一致。共 66 个源码、测试、锁文件及文档文件；源码副本、二进制差异补丁、SHA256 清单与验证日志仅归档到本地 `.packaging/archives/20261208-ipv6-viewer-preferences/`。该次提交不包含构建产物、截图、参考仓库或运行配置。

## 成员状态同步阶段 1、2（已实现并通过本机门槛，归档中）

已接通纯协议与认证状态机、无媒体 UDP 成员同步及客户端状态展示。停止媒体保留 presence；同次入房身份和 session 稳定，重新入房换代。昵称和音频开关属于发送者，RTT/路由与本地 DSP 不推进远端成员版本。DTO 使用 `member_sync_status`（unknown/fresh/stale）及可空的 `is_muted`、`is_deafened`、`screen_sharing`；仅已确认且未过期状态导出布尔值。QUIC 状态发送、采集首帧发布与视频流代隔离仍未实现，不能据本阶段把共享生命周期标为完成。

| 检查 | 本阶段证据 |
| --- | --- |
| 协议 | 4 项测试通过，最坏 State/Challenge/Response 为 701/706/749 字节；`member-proto.log` |
| 核心 | 54 项完整 core 测试通过；最终新增第 65 节点轮转回归后，8 项 room_voice 定向测试通过；`member-core-final.log`、`member-fanout-final.log`。未把新增回归累计成未经执行的 55 项全量结果 |
| 认证状态机 | 7 项回归通过，含每字节篡改、精确 MAC 向量、挑战 TTL/消费/退避/容量、退休代、来源与身份绑定、版本冲突、stale 高水位、60,001ms nonce 保留边界；包含于上述 core 全量 |
| 真 UDP 无媒体集成 | 独立临时回环端口验证双方 mute/deafen、单次丢包恢复、晚加入、5 秒 stale/恢复、重入房间、旧房间代隔离；未创建媒体 socket 或音频设备 |
| 发送资源窗口 | 每目标 20ms、每轮 100ms、每轮最多 64 次尝试；完整 peer 列表环形游标，慢节点和第 65 个目标均有定向回归。地址迁移在收包前立即清 pending，保留高水位与退休代 |
| 桌面与客户端 | 35 项 Tauri 测试通过，含 fresh/unknown/stale 可空 DTO 契约；生产前端 16 项回归通过，包含 320/390/820px 长名称、图标、滑条与文字边界、本地音量保持；`member-desktop.log`、`member-frontend-gate.log` |
| 严格 lint / Android | 两个 Rust 工作区严格 all-targets Clippy、两个 fmt、diff-check 通过；最终 Android ARM64 Tauri Rust check 通过；`member-clippy-final.log`、`member-desktop-clippy.log`、`member-android-rust.log`。本阶段未修改 Kotlin，沿用上一阶段编译证据，未安装 APK |

本阶段首次精确长度断言计算多加 100 字节，修正为逐字段计算后 codec 不变、边界测试通过。窄屏检查复现长名称溢出并调整成员卡片布局；正式回归随后发现按钮显示“65%”时无完整无障碍名称，补显式 aria-label 后全量通过。日志保留失败与修复证据，不把首次失败隐藏为始终通过。真机跨运营商、Android 权限与后台矩阵仍未验收。

## 后续实施队列（未完成）

1. **成员状态同步闭环**：按独立设计接通 mute/deafen/shared stream，认证来源、会话代和本机观测与远端版本分开；兼容无麦克风 presence，补晚加入/乱序/伪造/重连/断开测试。
2. **Docker 媒体协议接通**：选择一致的认证 QUIC 或 LVSF 端到端协议，真正消费 SFU pin；完成客户端—服务端媒体集成后再开放纯 Docker 和自动回落。
3. **实际拓扑与带宽反馈**：推荐与已选路径分离，实施 SuperNode/SFU 发送转发、断线回退、GCC 反馈入编码/采集；当前安全码率 setter 及跳帧回归不等于 GCC 闭环。
4. **音频功能**：Opus/AEC/FEC、真实 DeepFilterNet3、进程 loopback、全局 PTT 按真实实现分段开放。现为 IMA-ADPCM、RNNoise/轻量扩展器、窗口内 PTT；未实现开关已标待接入。
5. **硬件媒体和平台客户端**：WGC/HDR/硬编硬解/D3D 显示、Android helper/共享和后台生命周期，以及 macOS/Linux/iOS 工具链与客户端实现分别推进；不能把共用 Rust 编译当完整客户端验收。
6. **凭据与环境验收**：系统凭据库迁移；双真机跨运营商、网络切换、弱网、多屏 DPI、长时间资源与性能测量。继续遵守手机只读授权边界。
