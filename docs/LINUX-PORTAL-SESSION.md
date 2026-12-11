# Linux 父窗口与 portal 联合会话

## 当前进展（2026-12-11）：bda7838 四平台/source 八项/精确包闭合；C8f2 待新 SHA

精确 `bda783841311c7ffc5241560da3633e7cd8469e4` 的 [CI 48748483781](https://github.com/YGHFv/LanVox/actions/runs/48748483781) 四 job 全部成功，无失败或跳过步骤。全部旧门槛、vault 十次、pure control1、native-init 两场景及35项源码哈希均独立核验；source 八项实际有序场景取得精确收据、wait0/74、EOF、运行目录清理和稳定库身份。source stop计数全0，只资格启动/控制，不是帧交付。

精确0.1.3/amd64 Debian只读审计通过：13,370,998字节、21项payload无fixture，默认GUI17项直接动态依赖无PipeWire；source server/helper有PipeWire，feature test无。Debian SHA256 `d9f5b96f045f09b29dd7abbed1203538d10a4a7ceb1ff35c4f0822a2c56d3a28`；未安装或启动。证据 `.packaging/validation/bda7838/AUDIT.md`，本地包归档 `.packaging/archives/20261211-stage24c8f1-linux-bda7838/`。

新切片 [C8f2原Session真实流复制](LINUX-NATIVE-STREAM.md) 已接入opt-in源码：保留原authority/Session/FD import/escrow/实际Owner wait，核对原PortalStream.node，关联实际Client/INPUT与Link，helper验证两个完整固定BGRx图案。正常停止先quiesce，server实际wait0后才helper最终清理，并验证held Close期间parent/准入保留及原async cleanup。额外LVSC/LVSB严格协议复用唯一固定记录传输，终结双端halfclose/EOF，不承载像素。43份源码哈希、全部旧门槛及新精确SHA Linux编译/strict lint/真实流资格/四job/新包仍须取得，不能继承bda7838。

本切片只实现正常linked-two-patterns场景；原node不匹配、authority-after-first-frame、真实unsupported format/layout和servergone负向资格仍待追加。Linux系统屏幕发送继续禁用；生产frame IPC/原Ingress准入、manager/UI、Wayland、D01–D12真机与长期性能未完成。下文历次“当前”段保留为历史。

## 当前进展（2026-12-11）：263761c 四平台与 C8e 精确资格闭合；C8f1 待新 SHA

精确 `263761cb4eba0acf5c24dca8136b82a3a148c79e` 的 [CI 48740834102](https://github.com/YGHFv/LanVox/actions/runs/48740834102) 四 job 全部成功。Windows legacy core138/0/0、Tauri119/0/6；Linux普通Tauri176/0/8、全部旧门槛及vault十次实际通过。新增pure control1/0/0、missing-protocol/object-disconnect两项有序标记与enclosing1/0/0（1.90s）、实际进程回收及精确receipt均核实。30份source哈希匹配提交，三份库快照稳定，object-disconnect前后libraries一致。helper明确链接PipeWire，feature test与精确Debian默认GUI均无直接PipeWire动态依赖。

精确0.1.3/amd64 Debian只读审计通过，21项payload不含诊断fixture；SHA256 `f9f20c514d72b4b16229d32ea2d2645392c7c30ed32e8c68b2842563685c9e10`。未安装或启动。证据 `.packaging/validation/263761c/AUDIT.md`，包本地归档 `.packaging/archives/20261211-stage24c8e-linux-263761c/`。这闭合本轮relay窄修正和C8e资格，不改写c6d975b旧失败。

下一切片 [C8f1私有source启动资格](LINUX-NATIVE-SOURCE.md) 已接入源码：独立opt-in fresh server、真实SourceReady/Stop/Stopped与七项控制负例、分binary链接和35份source身份记录。新Linux C编译、实际八案例及精确新包仍待新SHA；不继承本轮资格。C8f客户端固定格式/单帧复制候选仍仅ignored审查，不进入产品或测试库。Linux系统发送继续禁用；真实外部client/Link/SPA帧、原Session接线、有界frame IPC、manager/UI、Wayland、D01–D12与长期性能仍未完成。下文历次“当前”段为历史。

## 当前进展（2026-12-11）：c6d975b Linux 全门槛与包通过；Windows legacy 失败

精确 `c6d975b8075fc315d9c17fee9ab006afe752ac76` 的 [CI 48736348414](https://github.com/YGHFv/LanVox/actions/runs/48736348414) 已关闭：Linux、Android、Docker 成功，Windows legacy 失败。Windows relay IPv6 测试在 `relay_tests.rs:197` 的视频发送数大于 0 断言失败，实际 core 137 通过/1 失败；后续 Windows lint、Tauri、前端和安装包步骤 skipped，不能称全平台通过。

Linux 本轮实际完成 root/strict/legacy/Tauri、vault 十次、C2/C3/C4、联合六案例、Session 容量32/四项 runtime、C5、child lifecycle/escrow12/import4/两份 parent-death，以及实际 ARMED3、共享准入1和 portal-child 五案例/精确收据/自有进程回收。精确 Debian 只读审计通过，版本0.1.3、amd64，SHA256 `45c71b43651d56dd3109a3c27cbc5d1d52a32396426d48944c5f393d8a80d03f`；包排除诊断 fixture，未安装或启动。详细证据 `.packaging/validation/c6d975b/AUDIT.md` 与实施台账；旧7c96825预检失败和b89c240成功历史保留。

下一切片 C8e 已本地集成15份源码/config/runner及 `docs/LINUX-NATIVE-INIT.md`，另有Windows relay测试窄修正。本地主控已验证 Windows feature 严格 Clippy、library119通过/6ignored（7.26s）、两workspace格式、release契约、actionlint及WSL guards28项拒绝；relay no-default/default各2项与no-default core严格Clippy通过。这些不证明 C8e 的 Linux feature typecheck、C编译/链接隔离、pure1及实际native2案例；全部仍待新精确SHA CI，不能继承本轮c6结果。

Linux系统屏幕发送继续禁用；生产PipeWire/SPA帧、有界IPC、manager/UI、Wayland、D01–D12和长期性能仍未完成。以下旧“当前”段为历史，以本段精确SHA状态为准。

## 当前进展（2026-12-11）：7c96825 编译通过；portal-child 启动检查失败

精确 `7c968259ee326f5a4dbb80b63454aa97b54bf483` 的 [CI 48733677867](https://github.com/YGHFv/LanVox/actions/runs/48733677867) 四 job 已结束：Windows、Android 与 Docker 成功，Linux 失败。新增 feature 编译、严格 lint、ARMED 三项与共享准入一项实际通过；vault 十次、C2/C3/C4、联合六案例、Session 容量和四项 runtime、C5、child lifecycle/escrow 12/import 四案例与两份 parent-death 收据均已核验。失败发生在五案例开始前：runner 输出 `Executable owner/mode mismatch`，没有原生案例标记或 portal-child 成功收据。该日志未区分 UID、链接数、权限位或可执行权限，不能断言具体哪一条件失败。Debian 构建 skipped，本 SHA 无新包；证据在 `.packaging/validation/7c96825/`。

当前修正由 producer 在 Cargo 完成后创建测试与 helper 的私有单链接副本，固定 `0500` 权限、逐字节哈希对应，并记录原始/副本的 UID、权限和链接数；新目录使用私有 umask。消费端的路径、单链接、权限和哈希检查保持原约束。WSL 已实际验证两个模拟 Cargo 硬链接且组可写的来源，经复制后通过原消费端检查，八项错误输入仍拒绝。这是 runner 本地验证；修正的新精确 SHA、五案例执行及新包仍待 CI，不能继承旧结果。

Linux 系统屏幕发送继续禁用。C8e 原生初始化仍仅 ignored 设计/源码草稿；生产 PipeWire/SPA 帧、有界 IPC、manager/UI、Wayland、D01–D12 和长期性能未完成。下文旧当前状态与待验证文字保留为历史，以本段精确 SHA 记录为准。

## 当前进展（2026-12-11）：b89c240 全门槛与精确包通过；C8d2d 待新 SHA

精确 `b89c240f36a76778edcbc57d35d93290cbbb27a5` 的 [CI 48724515658](https://github.com/YGHFv/LanVox/actions/runs/48724515658) 四 job 全部成功。Linux 根/legacy/Tauri 测试与严格 lint、十次独立 vault、C2/C3/C4、六项 combined、Session 容量/实际 runtime 销毁、C5 四诊断以及 child lifecycle/escrow 12 案例/FD import 四案例/两份 parent-death 收据均已实际核验。精确 Debian 只读审计通过，SHA256 `de1d230f6075f92feff792d21fb49edab3d7ba2936bcf84bd60f017419a20df0`，版本 `0.1.3`、`amd64`；未安装或启动。完整证据归档在 `.packaging/validation/b89c240/`。C5 仍是 `production_approved:false`。这闭合了此前 Android 投影测试断言修正的新 SHA 验证，不改写旧失败记录。

本轮新增 [C8d2d 实际 portal 到诊断 child 交接](LINUX-PORTAL-CHILD.md)，复用原 Session 获取与清理，实际资源和同一准入额度在 child escrow 中保留，只有真实 wait 后才开始异步 cleanup；五案例含实际 ECHILD 隔离与 take 前/后 runtime 销毁。源码与 runner 已集成，但新 Linux 编译、严格 lint、原生矩阵及新精确 SHA CI/包尚待取得，不能继承 b89c240。Linux 系统屏幕发送仍禁用；生产 PipeWire/SPA 帧、有界 IPC、manager/UI、Wayland、D01–D12 和长期性能仍未完成。

下文旧“当前状态”“待新 SHA”均保留为当时历史，以本段最新精确 SHA 记录为准。


Stage24C7c 将原 GTK 父窗口租约、专用 D-Bus connection、portal actor 和 owned remote FD 纳入一个内部 `OwnedPortalSession`。精确 `123478e` 已通过 Linux 编译、严格 lint、普通 Tauri 测试（150 passed / 6 ignored）和独立联合门槛（1 passed / 0 failed / 0 ignored），六个案例完成标记与自有进程回收均已核验。该轮 Linux 根/legacy 测试另有失败，因此不是全平台通过，也没有新 Debian 包。没有新增产品命令、UI 或 Linux 系统屏幕发送，`RemoteReady` 只表示持有原 portal FD，不表示取得真实帧。

## 获取、撤销与终态

生产入口先检查当前 Tokio runtime，再预留独立的 Session 容量，最后通过原 WebviewWindow 创建 ParentLease。容量耗尽返回既有 `ParentError::Busy`，发生在父窗口派发与 connector 构造之前；父窗口创建失败会释放预留容量。原窗口派发器仍在 GTK 线程取得原窗口，identifier 保留操作代与 surface generation。owner 取得原父窗口授权后创建专用 connection，再启动真实 `OwnedScreenCast::start_remote`；成功转交时保留完整 OwnedPortalRemote。

状态依次为 AcquiringParent、Connecting、AcquiringRemote、RemoteReady 或 Ended。读取状态直接复核原 parent authorization、portal status/current 和 actor completion；通知仅驱动清理，不延长授权。取消先同步关闭联合状态，再唤醒 retained owner。已观察到的终态粘性保留；portal 的 SessionClosed/OwnerChanged 优先于 actor 完成通知产生的后备错误。

父窗口真实 unmap/unrealize/destroy 沿原 GTK 回调同步撤权，可以先释放本地资源。正常显式取消不提前调用 parent.revoke，而是保留父窗口引用直至 portal 清理完成。仅复制 x11 字符串或只持观察者均不能替代原租约。

## 完成回执与清理顺序

retained owner 顺序执行：关闭联合授权，释放 owned remote FD 并 await 原 portal actor 的真实 join，关闭专用 connection，最后 await 原 parent owner-thread release。单项超时或错误不能转换为成功；SessionCleanup 分别记录终态原因、portal join/cleanup、connection close 及 parent ReleaseOutcome。

调用者可先取得可克隆的 SessionCompletion，再消费 stop_and_wait。公开 stop 等待被取消或丢弃时，原 owner 和 worker join 仍由 RetainedTask 持有；通过保留回执重新等待。丢弃公开 session 同步请求取消。runtime/进程终止不保证进程内清理；既有 Shared/Control poisoning 与 Drop panic 仍可能进程致命，本切片不声称任意 panic 恢复。

## C8d2c 运行时销毁时的实际资源保留（b7c7dfc 门槛通过；仍无新包）

私有 `SessionCustody` 在 spawn 前直接包住实际 `Owner::run(connect)`，持有安全的 `Pin<Box<F>>` 和真实全局 32 个 Session 许可。Pending future 被销毁时，先撤销独立 authority，再将实际 future 与许可一起保留至进程退出，最后向外部观察者发布 `Abandoned`。正常 Ready 则销毁已完成工作、释放许可并发布 `Completed`，原清理输出不变。观察者不占容量；累计 32 次异常保留后拒绝新会话。此上限独立于原 parent 的 32 槽，不能相加，也不代表字节数有界。

Session 直接 await 现有 consuming portal joined 方法，确保原 wrapper 和等待中的原 JoinHandle 位于同一个受保护 future 内。外部 retained_stop API 保持原状。`CustodyState::Completed` 只说明实际工作返回，返回内容仍可能是 Unconfirmed；真实 worker join 仍由独立 `SessionCompletion` 证明，`WorkerJoinFailed` / `ReaperLost` 不能转换为清理成功。后者本身也不能证明资源已进入异常保留。

该机制仅保护 Pending future 中仍被捕获的本地资源。portal actor、zbus 内部任务、GTK surface 和 provider 可独立终止或撤权；新 runtime 不能复活旧 actor。任意 poll 内 panic 可能先展开栈并销毁局部资源，不能据此承诺 panic 恢复。正常取消已在等待 portal Close 前释放原 FD，因此 held-Close 保留的是剩余租约、join、parent 与 connection，不是已关闭的 FD。

新增 `--session-custody` 门槛使用两个独立进程：容量矩阵先验证正常完成释放许可，再验证真实 32 次未 poll/Pending 保留与 Busy；实际 GTK/Session 矩阵分别销毁 unpolled、acquisition、remote-ready、held-close 四种状态的 runtime。后者检查原 authority、Abandoned、外层失败回执、原 parent registry、connector Drop 计数及真实 FD 状态，测试最后的显式 GTK 清理不算产品清理成功。容量测试不证明 32 个真实 GTK Session，也未动态覆盖 public Tauri 构造入口的 Busy-before-dispatch；该入口顺序目前由源码审查支撑。

精确 `b7c7dfc94df7327c5370806ce6acfa9679b0cd5a` 的 [CI 48718594581](https://github.com/YGHFv/LanVox/actions/runs/48718594581) 已取得本节 Linux 编译和严格 Tauri lint 成功；容量矩阵输出 `session-custody-capacity-complete:32`，实际 GTK/Session runtime 矩阵按序完成 `unpolled`、`acquisition`、`remote-ready`、`held-close`，runner 确认两项测试子进程均已回收。C8d1、portal request、remote FD、parent、combined parent/portal、PipeWire C5 诊断步骤也成功。Linux Tauri 测试另有一个独立 Android 投影策略测试失败（174 passed / 1 failed / 8 ignored），因此 vault 被跳过，Debian 构建也 skipped；该 SHA 没有新包。完整 CI 日志、容量和 runtime 证据、C8d1 receipts 已归档于 `.packaging/validation/b7c7dfc/`。后续测试修正只改变该 Android 策略测试的调度断言，不改本节生产实现；其新 SHA Linux 验证仍待取得。

以上容量测试不代表 32 个真实 GTK Sessions，也未动态覆盖 public Tauri 构造入口的 Busy-before-dispatch；该入口顺序目前由源码审查支撑。诊断通过也不等于产品批准。本切片没有 child 资源交接、PipeWire/native client、帧 IPC、manager/UI 或系统发送接入。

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
