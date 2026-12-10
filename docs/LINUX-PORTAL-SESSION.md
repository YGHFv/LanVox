# Linux 父窗口与 portal 联合会话

Stage24C7c 将原 GTK 父窗口租约、专用 D-Bus connection、portal actor 和 owned remote FD 纳入一个内部 `OwnedPortalSession`。精确 `123478e` 已通过 Linux 编译、严格 lint、普通 Tauri 测试（150 passed / 6 ignored）和独立联合门槛（1 passed / 0 failed / 0 ignored），六个案例完成标记与自有进程回收均已核验。该轮 Linux 根/legacy 测试另有失败，因此不是全平台通过，也没有新 Debian 包。没有新增产品命令、UI 或 Linux 系统屏幕发送，`RemoteReady` 只表示持有原 portal FD，不表示取得真实帧。

## 获取、撤销与终态

生产入口先检查当前 Tokio runtime，再通过原 WebviewWindow 创建 ParentLease。原窗口派发器仍在 GTK 线程取得原窗口，identifier 保留操作代与 surface generation。owner 取得原父窗口授权后创建专用 connection，再启动真实 `OwnedScreenCast::start_remote`；成功转交时保留完整 OwnedPortalRemote。

状态依次为 AcquiringParent、Connecting、AcquiringRemote、RemoteReady 或 Ended。读取状态直接复核原 parent authorization、portal status/current 和 actor completion；通知仅驱动清理，不延长授权。取消先同步关闭联合状态，再唤醒 retained owner。已观察到的终态粘性保留；portal 的 SessionClosed/OwnerChanged 优先于 actor 完成通知产生的后备错误。

父窗口真实 unmap/unrealize/destroy 沿原 GTK 回调同步撤权，可以先释放本地资源。正常显式取消不提前调用 parent.revoke，而是保留父窗口引用直至 portal 清理完成。仅复制 x11 字符串或只持观察者均不能替代原租约。

## 完成回执与清理顺序

retained owner 顺序执行：关闭联合授权，释放 owned remote FD 并 await 原 portal actor 的真实 join，关闭专用 connection，最后 await 原 parent owner-thread release。单项超时或错误不能转换为成功；SessionCleanup 分别记录终态原因、portal join/cleanup、connection close 及 parent ReleaseOutcome。

调用者可先取得可克隆的 SessionCompletion，再消费 stop_and_wait。公开 stop 等待被取消或丢弃时，原 owner 和 worker join 仍由 RetainedTask 持有；通过保留回执重新等待。丢弃公开 session 同步请求取消。runtime/进程终止不保证进程内清理；既有 Shared/Control poisoning 与 Drop panic 仍可能进程致命，本切片不声称任意 panic 恢复。

## 联合验证设计

独立 `scripts/test-linux-portal-request.sh --parent-portal` 模式复用现有 parent fixture 的自有私有总线/Xvfb、文件权限、进程身份和清理守卫。测试在首次 GTK 初始化之前验证隔离身份。TestParentOwner 只控制调度时机：真实 GTK 窗口和容量 2 的命令邮箱留在当前线程，pump 调用生产 acquire/release helpers；不构造假 Tauri 窗口或复制 supervisor 状态机。

首批矩阵检查真实原窗口 XID 被传入 Start、真实返回 socket 数量与 EOF、held Close 期间 parent registry 仍在、portal join 完成后才释放原 parent：正常 stop；实际 stop Pending 后丢弃并使用克隆回执；pending Open 时真实 GTK unmap；真实 Session.Closed 后仅等回执自动清理。Closed 分支在信号后不调用 status/cancel/stop，避免状态查询自身触发撤销掩盖监督缺陷。

另外两条真实矩阵已写入测试：RemoteReady 后消费 stop 但从未 poll 即丢弃，以及 portal provider 替换。两者要求实际 join、parent release、socket EOF；替换路径以 GetNameOwner 确认新 owner，并验证新 provider 不收到原会话方法或 Close。

精确 `54ca0c5` 的 [CI 48614821613](https://github.com/YGHFv/LanVox/actions/runs/48614821613) 实际执行联合 enclosing test，结果 **0 passed / 1 failed / 0 ignored**：重复注册匿名 GTK Application 时，`org.gtk.Application` 已导出在 `/org/gtk/Application/anonymous`，`TestParentOwner::begin` 因此失败。不能从该失败日志推断六个内部案例各自通过；runner 已确认自有子进程清理，并保留失败 fixture 日志。该轮 `.deb` 构建与上传均 skipped，没有新包可审核。

修复将 Application 的注册生命周期提升到同一 current-thread 测试外层，六个案例顺序共享一次注册；每个案例继续使用独立原窗口、lease、dispatcher 和 registry entry。首次注册与每次窗口创建前均检查私有 fixture 身份，入口和关闭后检查 Application 窗口列表为空，最后才 quit 共享 Application。六个案例各自输出完成标记，仍只计一个 enclosing test。修复未延长超时或跳过矩阵。精确 `123478e0f6a05c8251065ab206a0db71f274e554` 的 [CI 48618849028](https://github.com/YGHFv/LanVox/actions/runs/48618849028) 已取得真实联合原生成功：`ready_stop`、`abandoned_wait`、`unmap_pending_open`、`remote_closed`、`unpolled_stop_drop`、`owner_replacement` 六个完成标记各一次，enclosing test 为 **1 passed / 0 failed / 0 ignored**，runner 确认 owned processes reaped。完整证据本地保存于 `.packaging/validation/123478e/`。

所有旧 vault/C2/C3/C4/C5 门槛保持独立且在 `123478e` 通过；该 SHA 因根/legacy 的视频恢复计数等待失败而跳过打包。当前格式、脚本参数/语法和 actionlint 通过不等于目标平台编译、Tauri 调度器或真实 portal/pixels 验收。Wayland、原生 PipeWire worker、raw buffer、编码/QUIC、客户端连接、D01–D12 和长期性能目标继续待办。
主控实际执行了四种 runner 模式的隔离守卫 self-test，每种拒绝八个无效样本，并拒绝两种新增冲突模式；没有启动总线/Xvfb/Cargo。首次草稿为 CRLF 导致 Bash heredoc 语法失败，规范 LF 后实际检查通过。此失败和修正日志均本地保留。


## C8c 原始采集 authority 接线（Linux 待验）

内部授权入口在原 parent dispatch 前创建一次绑定，同一不可重开 authority 经实际 ParentLease、portal actor 和 retained session owner 传递到核心 raw source。它把原 GTK/portal 撤权直接带入原始 source/stamp 检查，避免只等 supervisor 通知才拒绝旧票据。原始生命周期原因独立于共同 token，完成回执仍要求实际 join；详见[采集授权合同](CAPTURE-AUTHORITY.md)。

源码与扩展后的六组真实联合矩阵已集成，本地纯 helper/parent 测试通过，但 C8c 不包含在 `123478e` 或 `2022e68` 的 CI 中。精确 `2022e68` 的 Tauri 普通测试 **160 passed / 6 ignored**，严格 Clippy 在前置 FD import 模块的重复 cfg 属性处失败；因此联合六案例、vault/C2/C3/C4/C5 和 `.deb` 均跳过。该 SHA 不能作为 C8c 的原生验证。删除重复内部 cfg 的最小修复已在下一工作树切片，仍需新精确 SHA 的完整 Linux lint、联合原生门槛和包检查。产品命令、原生 PipeWire 帧与系统发送仍未接入。
