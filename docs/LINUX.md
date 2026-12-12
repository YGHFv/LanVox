# Linux 桌面构建与原生集成

## 当前补正（2026-12-12）：M2 新增测试计数与下一验收范围

M2 候选合同所列新增14项是测试函数总数：10项Linux专属应用测试、2项跨平台应用测试、2项video crate测试。下方历史段的“M2新增14项Linux app测试”范围不准确，应按此口径阅读。普通Linux应用中相关manager3、policy9、media6、caller Linux1共19项，包含9项旧测试；不能把19项或14项当作新同一测试组的运行结果。当前Windows134项成功仅覆盖其中可在Windows注册的应用用例，不能证明10项Linux专属测试或video crate用例已在本轮执行。

真实manager取消资格 `linux_portal_request::tests::private_x11_original_manager_pending_picker_cancel` 已注册为ignored，并需要native-frame-fixture、root-owned安装来源绑定及私有bus/Xvfb；现有runner/workflow尚未选择它。后续先取得本66路径精确提交的hosted Linux默认测试、严格lint和既有installed捕获矩阵，再以单独有限切片接入该manager取消资格。成功选择后的首帧前停止、首IDR后停止，仍需通过原manager取得portal cleanup与媒体退休两个独立收据；真实已认证peer接收及实际command/controller用户路径另待验收。已有媒体组件和绕过manager的P1正例不能合计为该链成功。

本补正只新增两份文档当前说明，其余64份源码与已审查、已归档的3a基线功能组合字节相同，保留原验证与历史内容。精确基线CI48909270662在记录时Windows、Android、Docker成功，Linux已通过应用/严格lint/生命周期/普通Debian/helper显式链接测试，opt-in捕获包审计仍进行中，installed正例尚未确认。这些基线结果不为尚未推送的功能组合授予资格。`PRODUCT_ENABLED=false`、`can_start=false`，P1–P4仍未完成。


## 当前组合（2026-12-12）：修正 Android 正向预留等待，保留 M2/Stop/noarm 功能组合

当前隔离组合基于已普通推送并经 GitHub 分支 API 核实的 `3a38953ba67fcf57633a92fe054ef3a2c9437958`。该窄提交只修改 Android resize policy 测试：两次正向预留复用原 3 秒异步 progress/yield 边界，逐次核对原 operation 仍为 current、gate 未终结、generation 相同，并要求真实 Some nonce；错误、状态变化或超时仍失败。原过期 generation、旧 ticket、旧像素和 Drop 断言保持，并补充新旧 nonce 不同。它没有修改生产锁、pacing、authority、JNI 或 nonce 逻辑。

此前精确 `87662f4` 的 [CI 48906033201](https://github.com/YGHFv/LanVox/actions/runs/48906033201) 已完整审计结束：Windows、Android、Docker 成功，Linux step18 的 resize policy 测试第 309 行对 fresh reserve 的 None 解包，175 passed / 1 failed / 8 ignored，7.12 秒。该运行未记录 None 的具体内部返回分支，不能据此断言确定的锁竞争根因。源码检查确认真实 reserve 为非阻塞接口，状态锁忙可返回 None，因此测试原单次正向成功假设不成立。Linux 独立生命周期诊断通过，但 vault、打包、安装 binder、constructor 及三个 live 正例均跳过，启动次数为零；876 清理后 raw Closed 通知修复仍未获得实际安装路径资格。该失败原日志和完整审计已本地归档，不改写为成功。

新窄提交的 [CI 48909270662](https://github.com/YGHFv/LanVox/actions/runs/48909270662) 在本段记录时运行中，由唯一审计监控跟踪；不包含本地 M2/Stop/noarm 组合。窄提交本地真实 Windows app119/0/6、严格全目标 Clippy14.09秒、fmt/diff 和独立源码、28记录归档、452项索引审查通过。当前新组合正常应用旧组合65份原字节文件，并以876为共同祖先对Android测试文件完成无冲突三方合并，保留新resize修正与旧Fixture状态等待。旧工作树、原66路径归档和其原始历史快照保持不变。

当前新组合实际 Windows 应用测试134通过、0失败、6忽略（8.72秒），包括合并后的真实Android manager与媒体退休用例；严格 native-frame-fixture 全目标 lint、fmt/diff 的最终结果另行绑定主控验证记录。首次以旧版PowerShell启动时，正常Cargo stderr被当成脚本异常而提前停止，没有完成测试；原错误记录保留，确认无遗留编译后由PowerShell7执行同一脚本。Linux GTK、Session异步接线、M2专属manager、Stop/noarm和安装helper未因此获得编译或运行资格。

除了新Android测试合并和本段文档外，其余源字节与已审查旧66组合相同。旧43组件测试/严格Clippy、核心160项、前端25组、Linux video145项等证据仅覆盖原各自子集，不合计为新的端到端成功。M2真实manager、三个commands、精确媒体lease/H264/forwarder接线、故障/inflight和Stop/noarm资格工具保留；portal cleanup与媒体退休仍须分别取证。Stop须真实观察Slot WouldBlock、撤权而child Running、原ChildFinished先于holder释放及正常join；noarm须真实STREAMING、零native dequeue/queue/copy/error、独立source filled与原wait/cleanup，不代表完整parent NoCredit/Ping。

`PRODUCT_ENABLED=false`、`can_start=false`，P1–P4 未完成。完整 Linux GTK/manager编译、M2 Linux测试、三个连续正例、完整故障矩阵、媒体双清理与真实peer、P3 X11双端、P4 Wayland/resize、设备和性能验收继续pending。新精确CI完整审计闭合前不推送后续组合；主控遵守资源窗口串行验证，独立审查、本地源码归档后仅普通推送源码。以下为原历史快照，按各自记录时点阅读，不替代本段当前事实。


## 当前组合（2026-12-12）：保留清理后的原关闭通知，M2/Stop/noarm 继续验证

当前隔离组合以已普通推送的 `87662f4db212172cc3c3a33443308964d3ca667c` 为基线。该窄提交在原异步资源清理返回后、原 binding/admission 释放前，按实际结束原因发表固定的 raw `Closed` 通知；保留原 authority 撤权、首个关闭原因、事件只发一次、原 ticket custody 与锁外回调。它覆盖存在 production binding 的路径；`production_frame: None` 的早期失败不在该通知保证范围内。旧 66 路径工作树和归档保持原样，本轮正常应用 64 份原字节文件，并对两个重叠文件作以 f2 为共同祖先的三方合并，保留新通知和两项回归以及原 M2、fault/inflight、Stop/noarm 逻辑。

此前精确 f2 的 [CI 48901182232](https://github.com/YGHFv/LanVox/actions/runs/48901182232) 已结束：Windows、Android、Docker 成功，Linux step32 在 `production_live_qualification_test.rs:236` 的 raw `Closed` 观察计数断言失败。实际父子 native constructor 编译、链接、运行检查通过，static 已跨过严格 Linked、静态观察及失败断言之前的原 helper reaped、Session/custody 清理检查；没有完成整个 static 正例，BGRx/RGBx 未启动，source 正常 stop/wait0 未执行并由 rescue 收尾。该计数不等于 portal Session.Close，既有失败不改写为成功。

新窄提交的 [CI 48906033201](https://github.com/YGHFv/LanVox/actions/runs/48906033201) 在本段记录时正在运行，由唯一审计监控跟踪；尚无完整运行结论，且不包含本地 M2/Stop/noarm 组合。窄修复本地 43 项真实 binding/control/pixel/transport 测试、严格 Clippy、fmt 与独立源码及归档审查已通过。本次合并后相同组件又通过 43 项测试（0 失败、0 ignored，0.29 秒）和全目标严格 Clippy（6.52 秒）、app fmt；45 份原源码副本与 86 项 registry 依赖身份均核对实际 app lock。隔离验证配置遗漏原 feature 名声明所导致的首次 lint 失败原日志保留，补齐声明后通过，未修改生产源码。这些组件结果不编译或执行 Session 异步接线、GTK、完整 custody Slot 或 native fixture 故障路径。

其余 Rust/前端源字节保持原组合；已有 Windows app134/0/6、core160/0/0、前端25组与独立 Linux video145/0/0 等结果仅覆盖各自原源码子集。本轮不把这些历史组件结果合计为新的端到端成功。M2 实际 manager 与三个 commands、精确媒体 lease/H264/forwarder 接线保留；原 portal cleanup 与媒体退休仍须分别取得证据。Stop 必须实际观察 Slot WouldBlock、撤权而 child Running、原 ChildFinished 先于 holder 释放及正常 join；noarm 必须取得真实 STREAMING、零 native dequeue/queue/copy/error、独立 source filled 与原 wait/cleanup，仍不代表完整 parent NoCredit/Ping。

`PRODUCT_ENABLED=false`、`can_start=false`，P1–P4 未完成。完整 Linux GTK/manager 编译、M2 Linux 专属测试、三个连续正例、完整故障矩阵、媒体双清理与真实 peer、P3 X11 双端、P4 Wayland/resize、设备和性能验收继续 pending。新精确 CI 全部审计闭合前不再推送；主控按资源门槛串行验证，独立审查和本地归档后仅普通推送源码。以下各段为原历史快照，其当时的“当前”及 CI 待定描述不替代本段事实。


## 当前集成（2026-12-12）：M2、Stop 与 noarm 接到已推送 PID 修复基线

当前隔离组合以 `f2b11e2c431cc1cab0b17452723b0162395166cc` 为基线，保留已普通推送的真实 native constructor `app.process.id` 修复及父/子进程实际构造回归。此前以 390 为基线的 66 路径组合已完成本地源码归档和独立完整性审查；本轮将其 65 个非 workflow 路径正常应用到新基线，再单独合并 workflow，保留构造回归在严格安装检查、binder 之后和三个连续正例之前执行。旧归档与下文历史时点记录保持原样。

精确 f2b 的 [CI 48901182232](https://github.com/YGHFv/LanVox/actions/runs/48901182232) 在本段记录时仍在运行，结论尚未取得。该 CI 只验证已推送的窄修复基线，不包含本地 M2/Stop/noarm 组合。此前 390 的 Linux 失败仍保留：实际 registry 缺少 `app.process.id`，其余五个严格条件匹配。新 PID 属性只用于来源关联，不能授予 wait、kill 或 FD import 权限；provider 原六条件、EPROTO、固定安装 profile 和来源绑定不变。构造函数局部成功也不能替代服务 registry 接受、三个连续正例及原正常 wait/cleanup。

本组合的 Rust/前端源码与已审查的 66 路径归档保持相同，仅 workflow 与这两份当前说明更新；Windows app134/0/6、native-frame 全目标严格 Clippy、core160/0/0、前端25组及独立 Linux video145/0/0 的已有结果只覆盖各自原精确源码子集，不合计为新的端到端结果。窄 PID 修复已通过真实固定头文件的严格 C syntax 与 shell 失败传播检查；本地没有 PipeWire 链接/运行环境。完整 Linux GTK/manager 编译、M2 的 Linux 专属测试、control/inflight/Stop/noarm 实际运行及同一精确提交的全部 CI 仍须取得。

M2 保留实际 manager 三 commands、原 Session/authority/唯一 Owner、精确 lease、H264 worker 与 forwarder/QUIC permit。Stop 资格要求实际 Slot WouldBlock、撤权且 child Running、原 ChildFinished 先于 holder 释放及正常 join；noarm 要求至少三秒真实 STREAMING、零 native dequeue/queue/copy/error、独立 source filled 和原 wait/cleanup。原 portal 清理与媒体退休是两个独立门槛；noarm 仍不能覆盖完整 parent NoCredit/Ping。`PRODUCT_ENABLED=false`、`can_start=false`，P1 故障矩阵、M2 双清理与真实 peer、P3 X11 双端、P4 Wayland/resize 及设备和性能验收均未完成。主控按资源窗口串行验证、独立审查、本地归档；前一精确 CI 审计闭合后才评估下一次普通源码推送，不上传产物或绕过失败。

## 当前状态（2026-12-12）：66 路径组合加入 Stop 争用资格，390 CI 失败已审计

截至本段记录时（2026-12-12），当前隔离源码组合以 `39055359f6e030f6e6495ff0ce1bdf8522c30203` 为基线，已正常应用原 64 路径组合与 Stop Slot contention 的 9 路径补丁，并集为 66 个变更路径。相对原 64 路径新增的两个变更路径是 `production_parent_escrow.rs` 和新 Stop 资格测试；其余为已有路径上的增量。候选与实际组合已分别独立只读审查，主控只对 escrow/inflight 两文件做格式化排版修正，未改冻结候选逻辑。该 66 路径组合本地验证已收集，等待本地归档，尚未 commit 或 push；原 64 路径归档保留当时 CI 待定的历史快照。

M2 已接入实际 manager 媒体消费者及 `get_linux_screen_share_status`、`start_linux_screen_share`、`stop_linux_screen_share` 三个 commands。它继续使用原 Wry parent/Session/authority/唯一 Owner/retained cleanup、同 context 的精确 lease、原 H264 worker 与 forwarder/QUIC permit；同 Arc Key 的 reservation、严格 DTO、NotStarted 未 dispatch 事实及 ReservationUnconfirmed 的保守持有边界保留。原 portal 生命周期确认与实际媒体退休/join 是分别验收的门槛，不能从缺少 lease 或本地 bookkeeping 推断资源已清理。`PRODUCT_ENABLED=false`、`can_start=false`，Linux 捕获发现为空，固定 15fps 与远端 viewer 保留；源码接线不代表 Linux 发送已可用。

Stop Slot contention 新增资格使用原 partial-frame 屏障后的独立 OS holder 持有同一原 Slot。它必须经原 `ProductionOperation.cancel` 唤醒 Session，实际一次 Stop 的 `try_lock` 返回 WouldBlock，并在该分支同时观察原 child 仍 Running、authority 已撤销；原 ChildFinished 的真实 wait 收据必须先于显式释放 holder，正常 join 且未触发 rescue，随后原 finalizer、held Session.Close、异步 cleanup 和同 operation 分类均须完成。测试不改原 credit/Ping/health/hardstop 截止，不借 Drop 构造成功；真实 Running 调度竞态尚未验证。workflow 保持三个正例→control-disconnect→inflight-revoke→Stop Slot contention→noarm 最后串行执行，七项 selection artifact、严格安装与完整 Git 来源绑定不变。noarm 要求至少三秒真实 native STREAMING、零 dequeue/queue/copy/error、独立 provider filled 大于零及原 wait/cleanup；它仍不是完整生产 parent 的 NoCredit/Ping 资格。这些都是已实现、尚待真实 Linux 执行的验收条件。

主控对本次精确 66 路径组合的 Windows session 94902 已收集 exit0：app `native-frame-fixture` 全目标严格 Clippy 通过，Cargo 用时 17.82 秒（命令 elapsed 18.16 秒）；完整 app 测试 134 通过、0 失败、6 ignored，测试 3.24 秒、构建 30.86 秒。fmt 初次仅报告 escrow/inflight 两处排版，主控格式化后其余 64 项 raw 字节保持初始组合。静态检查通过 Python 五文件、两个内嵌 Python、actionlint（关闭 shellcheck）、三段实际 bash 语法及 diff 检查；native/provider/header/共享 C 判定回归源码仍与精确 390 相同。这些是 Windows 组件或静态结果，不是新 native C 执行，也没有编译或运行本组合 Linux 专属 manager/Stop/noarm 路径。此前 Windows core 160/0/0 的原源码子集保持不变，本轮没有重跑 core，不累加为新的端到端覆盖。

精确 390 的 [CI 48894205917](https://github.com/YGHFv/LanVox/actions/runs/48894205917) 已由独立审计闭合：Windows、Android、Docker 成功，Linux 在 step32 失败。实际 source stderr 为 `mismatch_mask=16 missing_mask=16 invalid_pid=0`，随后 `production-provider.c:596` 以 EPROTO（errno71）拒绝。共享判定表证明该次原过滤节点缺少 `app.process.id` 属性，其他五个条件匹配；不是已存在但非法的 PID。该证据只定位了实际失败属性，不能据此推断成功的 Linked/live 阶段或正常等待、清理。

该次 CI 的严格安装检查、451 个完整 Git blob 的 package/binder 来源身份、source 七库/helper 五库及实际 helper executable 身份检查通过；static12s 启动一次、成功为零，BGRx/RGBx 两例均未启动，没有取得连续正例的正常 helper/provider wait 和原 Session cleanup 资格。source_wait=false、source_rescue_kill=true 仍按失败保留。原共享 C predicate 与 maps14 回归通过不把该次正例改成成功。这个 CI 只绑定远端精确 390，不包含本地 66 路径组合。

针对缺失属性的 `p1-app-process-id-candidate` 三路径窄修复已另行准备，但在本段记录时不在当前 66 路径组合内，也未推送。不能写成缺失属性已修复、registry 已实际导出该属性或新运行资格已通过；后续须独立审查/集成并保持 provider 原六条件和 EPROTO 拒绝，重新取得原真实路径证据。

当前 66 路径组合的完整 Linux GTK/helper/manager 编译、M2 新增 14 项 Linux app 测试、三个连续正例、control/inflight/Stop/noarm 实际执行及完整 P1 必要故障矩阵均未完成；真实 portal cleanup 与媒体退休双门槛、QUIC peer 接收、P3 X11 双端/真实包、P4 原生 Wayland/resize、设备与长期性能继续 pending。P1–P4 均未完成，产品保持关闭。下文“64 路径组合”及更早前缀均为历史时点记录，其 CI 待定或候选归属描述不替代本段的当前事实。

## 历史组合（390 + M2/noarm 64 路径，2026-12-12）：当时等待精确 CI 与组合资格

当前待归档组合以 `39055359f6e030f6e6495ff0ce1bdf8522c30203` 为基线，已正常合并 M2 与 noarm，输入工作树有 64 个变更路径；相对历史 `8a896c2` 的完整并集为 68 个路径。390 中并集之外的 provider 身份诊断、私有判定 header、C 回归及 voice 前置修复四个路径已跟踪提交；390 的普通源码推送成功，远端 API 已确认精确提交。[CI 48894205917](https://github.com/YGHFv/LanVox/actions/runs/48894205917) 四 job 正在运行，当前结果未知，不能记为通过；该 CI 也不代表尚未提交的 64 路径组合资格。

M2 已接通实际 manager 媒体消费者及三个已注册 commands：`get_linux_screen_share_status`、`start_linux_screen_share`、`stop_linux_screen_share`。它复用原 Wry parent/Session/authority/唯一 Owner/retained cleanup，原 raw CPU 捕获经同 context 的精确 lease、H264 worker 和原 forwarder/QUIC permit 进入真实媒体路径；主窗口授权、房间/用户/context 与严格 u64 DTO 保留。产品门禁仍为 `PRODUCT_ENABLED=false`、`can_start=false`，Linux 捕获发现为空；实现接线不能写成 Linux 发送已可用。

同 Arc Key 与 operation 的 reservation 清理保持原 state→screen 锁序。`NotStarted` 只投影同 instance/op/context、未发生原 Session dispatch 的合法准备失败或取消，保持 stopped/not_started、publication none、can_start false；客户端严格限制 preparing/stopping 转移，已观察 dispatch 后不得以该终态解除锁定。它不等于 portal 远端确认或媒体 join。`ReservationUnconfirmed` 对可能已发生内部副作用而未取得精确 lease 的原 raw 资源继续保守持有，不能从 `Option<LocalStreamLease>::None` 推断 NeverReserved 或许可重启。

native-noarm 已通过 12 路径最小残余补丁纳入本次组合，原 M2 production/finite 骨架保持，新增 app fixture 状态仅在 `all(test, native-frame-fixture)` 下接线，普通 Linux 产品不依赖该测试路径。资格仍要求同原 Session/remote/source、固定 native C/profile、至少三秒真实 STREAMING step 的零 dequeue/queue/copy/error counters、独立 provider filled 大于零，以及唯一原 Owner 的真实 wait、held Close 与异步 cleanup。workflow 保留 390 C 回归与 maps14，复用原 target/testbin，校验七项 selection artifact，并按三正例→control-disconnect→inflight-revoke→noarm 最后串行运行。这些是已实现但待实际执行的验收条件，不是完整生产 parent 的 NoCredit/Ping 资格。

新 M2-on390 原 core 已取得主控实际测试 160 通过、0 失败、0 ignored（44.35 秒），全目标严格 Clippy 通过（13.87 秒），包含精确 390 voice 前置修复；这属于 Windows core 组件结果。当前 64 路径组合的主控 session 47459 已正常结束并收集 exit0：workspace/app fmt 通过且无源码变更，Windows app native-frame 全目标严格 Clippy 通过（17.96 秒），完整 app 测试 134 通过、0 失败、6 交互 ignored（7.80 秒）。这些是本次精确组合的本地 Windows 验证结果，仍不覆盖 Linux GTK/manager/noarm 实际运行。

此前对应精确源码字节的组件结果继续保留：Windows Tauri 134/0/6、视频 161/0/3 及两项 compile-fail 文档测试；Linux 独立视频/proto 145/0/0、两项 compile-fail 文档测试及全目标严格 Clippy；前端 25 组 awaited controller 回归、完整严格 TypeScript 与 Vite 构建。它们分别只覆盖原记录中的源码身份和执行范围，不覆盖本次完整 Linux GTK app/manager 或全链路；viewer 与固定 15fps 保留。

旧 `8a896c2` 的 CI 48886901618 仍是 Android/Docker 成功、Windows 初始 PCM 前置失败、Linux 原 `production-provider.c:599` 节点身份六条件合取拒绝。390 只加入同语义固定 bitmask 诊断与原共享判定回归，未放宽任何匹配；APP_PROCESS_ID 仍只是静态候选，不是已经证明的实际失败位。旧 maps14、安装/binder449、source七库/helper五库检查通过及 static12s 零成功的边界不改变，旧失败不回填成功。

完整 Linux GTK/manager 编译、M2 新增 14 项 Linux app 测试、live 三正例、native-noarm 实际执行、P1 撤权与 Stop 争用/runtime/wait-loss/ECHILD/data fault/fullparent NoCredit 必要矩阵，以及 P2 原 portal cleanup 与媒体退休双门槛和真实 peer 接收资格仍未完成。P3 X11 双端与真实包验收、P4 原生 Wayland/resize、设备和长期性能继续 pending。P1–P4 均未完成，产品保持关闭。下文原 M2 与更早组合均标为历史，其当时的路径归属和状态不替代本段当前事实。

## 历史组合（8a896c2 + M2 56 路径，2026-12-12）：实际媒体消费者已接线

当前待集成组合以 `8a896c2ba5342d636761474c3896e6673cd8b73d` 为基线，输入工作树包含 56 个变更路径。M2 已接入实际 manager 媒体消费者与三个已注册的 Linux 屏幕共享 commands（`get_linux_screen_share_status`、`start_linux_screen_share`、`stop_linux_screen_share`），保留主窗口授权、真实房间/用户/context 约束和严格十进制 u64 DTO。产品门禁仍为 `PRODUCT_ENABLED=false`、`can_start=false`，Linux 捕获发现为空；源码接线与组件检查不能表述为 Linux 发送已可用。

实际消费者复用原 Wry parent、Session、authority、唯一 Owner 和 retained cleanup：原 raw CPU 捕获经原 context 的精确 lease 进入 H264 worker，再交给原 forwarder/QUIC 的精确 permit。manager 在原 state→screen 锁域内核对同一 Arc Key 与 operation，避免旧 coordinator 清除 successor reservation。`NotStarted` 仅表示同 instance/op/context 的准备在 Session dispatch 之前失败或被取消；其投影为 stopped/not_started、publication none、can_start false，原因保留 unavailable 或 user_stopped，不等于 portal 远端确认或媒体 join。`ReservationUnconfirmed` 保守持有可能已发生内部副作用的原 raw 资源；core 返回 `Option<LocalStreamLease>::None` 不能证明 NeverReserved，也不能据此放行重启。

客户端已组合严格 DTO、有序 controller、跨 successor 的最高 operation 下界及 observed-dispatch latch。not_started 只接受已知同操作的合法 preparing/stopping 终态，旧操作迟到、未知/null 操作、已进入实际 dispatch 阶段后退回 not_started 均不能解除锁定。主控已实际通过原 14 组加新增 11 组、合计 25 组 awaited controller 回归，以及完整严格 TypeScript 编译和 Vite 构建；原 viewer 与固定 15fps 参数保留。这些结果不替代媒体双 join 或远端收流资格。

本地 Windows Tauri 测试为 134 通过、0 失败、6 交互 ignored（8.22 秒），视频测试为 161 通过、0 失败、3 ignored（2.32 秒），另两项 compile-fail 文档测试通过（0.37 秒）。Linux 独立视频/proto 全源码检查已最终归档：34 个源码文件、82 个 registry 包版本与 checksum 对齐实际 app lock，145 项测试通过（3.90 秒）、两项 compile-fail 文档测试通过（2.51 秒），全目标严格 Clippy 通过（188 秒）。该 Linux 结果不覆盖 GTK app、manager 编译或运行；M2 的 14 项新增 Linux app 测试仍待完整环境执行。

精确旧提交 `8a896c2` 的 [CI 48886901618](https://github.com/YGHFv/LanVox/actions/runs/48886901618) 四 job 已结束：Android/Docker 成功，Windows 因 stop/rebind 之前的初始 PCM 前置断言失败，Linux 在 `production-provider.c:599` 节点身份六条件合取处以 EPROTO 拒绝，并出现预期 phase 不匹配。日志未区分六个失败位；APP_PROCESS_ID 仅是静态候选，不能确定为实际失败条件。该次 14 项映射回归、一次 dpkg 安装、两次严格安装检查、binder 的 449 个完整 tracked 源码身份及 source 七库/helper 五库身份检查已过，但 static12s 只启动一次、成功为零，BGRx/RGBx 未启动，没有取得正例正常 helper/provider wait 与 cleanup 资格。历史失败不回填成功。

native-noarm 的 44 路径组合属于另一候选，不在本次 56 路径组合内；其三秒真实 native step、零 dequeue/queue/copy counters、独立 provider filled 与原 Session/Owner wait 契约不能记为完整生产 parent 的 NoCredit 资格。voice 单文件前置修复也属另一候选，主控本地 core 149 项通过（44.50 秒），不改变旧精确 CI 的失败结论，不归入本次组合的验证身份。

P1–P4 均未完成。下一步须取得完整 Linux GTK/M2 编译和新增 14 项 app 测试、P1 实际正例与在途撤权/NoCredit/Stop 争用/runtime/wait-loss/ECHILD/data fault 必要矩阵，再完成 P2 原 portal cleanup 与媒体退休双门槛及真实 QUIC peer 接收资格。P3 X11 双端与真实包验收、P4 原生 Wayland/resize、设备和长期性能继续 pending。下文旧组合与历次“当前”段保留为历史记录，不能替代本段的当前验收边界。

## 历史组合（46bf34e，2026-12-12）：故障、在途撤权与媒体退役候选

本轮组合以 `46bf34e3b53a45ae764424d8a474e96cd0e7d9c1` 为基线。前轮 `4bcbe98` 已实际完成一次安装、两次严格文件检查和 binder 检查，但 static12s 在 GTK 预热因重复匿名 Application 注册失败，provider 尚未启动。`46bf34e` 保留原私有环境检查并让 Wry 独占应用注册；新 CI 结果须单独记录，不能把前轮失败记为通过。

新增独立 inflight-revoke 用例，在原 assembly 成功验证未完成帧后，由 driver 退出 Slot 才发布暂停屏障，随后以同一原 gate 撤权。资格要求原 ingress 实际接受提交数为零、原 Owner wait/finalizer、Session 清理和同 operation 分类完成；driver 可能被 Session 丢弃，不要求它一定恢复执行。Stop 计数仅表示一次尝试。CI 在三个正例及 control-disconnect 后串行运行此例；本轮实际 Linux 执行仍待验证。

媒体退役候选保留实际 encoder/forwarder join，并以同 engine、同最终 lease 的不透明凭据确认本地发布已退休。主控 Windows 完整 core 160 项、Tauri 130 项（另六项交互 ignored）及严格 lint 已通过；Linux 新组合运行仍待 CI。新 app 入口仍限测试，真实 manager 消费者未接入，不授予产品发送能力。

连续后端增加同一原 operation 的 control-disconnect 资格；原三个连续捕获正例之后串行执行。测试实际关闭原 parent control 通道，必须由原 receive 观察 EOF，再沿唯一原 Owner 的撤权、kill/wait、finalizer 和 Session 清理路径完成。此例只证明该故障路径；静态源的零 capture 不代表 NoCredit 或在途像素撤权资格。

原 operation 现在可自读 `Pending`、`OriginalLifecycleComplete` 或 `Unconfirmed`。分类要求原 Request/方法响应及严格 Close 的因果关系、原 Session 资源阶段/同一 Arc 身份、原 Child wait 和 custody。迟到 Response 不能补认过早发出的 Session Close，UnknownObject/Error/超时不能直接变成已关闭。接口不接收外部收据或成功标记。见 [LINUX-CLEANUP-PROOF.md](LINUX-CLEANUP-PROOF.md)。

新组合源码仍须通过精确 Linux 默认/fixture 目标编译、严格 lint、原 private-bus/GTK 矩阵及实际安装后运行。主控 Windows 全目标 `native-frame-fixture` 严格 Clippy 已通过；本地七模块 Linux 库检查仅覆盖 portal journal/FD 子图。两者均不替代上述 Linux 全路径。Linux 产品发送继续禁用；真实 manager、媒体 join/track 退休、三个 Tauri commands、X11 双端与原生 Wayland 尚未完成。

### 历史：P1 后端与打包源码初次集成

本轮以 `77a1d7cfce95479fa580c4d40baa6406252164c9` 为源码基线，主控在隔离工作树集成 34 份 P1 源码及 6 份包装变更。P1 指连续 Linux 捕获后端里程碑；源码集成不代表该里程碑完成。原 Session 的真实 node、operation/epoch、FD import、唯一 raw ticket/custody 和实际 child wait 接入私有 driver；同一 owner 保留原有限诊断策略并增加连续生命周期策略。生产数据使用 LXFP 有界分块，LXCTv2 管理 control/credit/NoFrame。独立 native helper 支持受限任意 BGRx/RGBx 帧，不沿用旧诊断的图案、两帧或固定运行时长。

Linux 产品系统屏幕发送仍禁用。私有 parent/driver 接线目前用于资格路径，未开放 manager/UI 或公共捕获入口；构建 helper、收到 Pong、装配完整帧均不授予产品发送权。原能力、同一 pending ticket、期限和真实 wait/cleanup 仍须按原路径验证；Slot→raw 的同步提交/checked cancel 仍可能阻塞，不宣称严格 nonblocking。

主控已实际执行 Linux helper 组件 **58 passed / 0 failed / 0 ignored**、独立 transport **11/0/0**、ABI/header harness 中 pixel/header **15/0/0**、parent 生命周期 policy **19/0/0**，helper/transport 独立严格 Clippy 也已通过。58 项中包含 codec/transport 等共享测试，以上计数不得相加冒充独立覆盖。ABI harness 可检查 Rust 布局，不调用 native C；15 项是像素与 header 测试。native C 仅取得真实 PipeWire 0.3.48 头文件下 syntax/ABI 检查，尚无实际链接、provider 或完整安装运行证据。这些是组件证据，不是新精确提交的全量 CI，也不是端到端或桌面验收。

### opt-in helper 与 Debian 包装

`native-capture-helper` 仅启用真实独立 helper target 的构建依赖，不依赖 fixture feature、不激活产品。GUI 默认构建不编译该 C translation unit，所有 PipeWire native 链接参数只发给 helper binary。Ubuntu22.04 x86_64 上准备好 [CI 中既有原生依赖](../.github/workflows/ci.yml)、Rust1.92.0、Node22 和 pnpm10.28.0 后，可由主控串行运行：

```sh
# 单独构建 helper；这不会启动捕获。
CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 \
  cargo build --manifest-path apps/desktop/src-tauri/Cargo.toml --locked --release \
  --target x86_64-unknown-linux-gnu --no-default-features \
  --features native-capture-helper --bin lanvox-linux-capture-helper
# opt-in 包装：先构建 helper，再以默认 feature 构建 GUI 并审计包。
bash scripts/build-linux-capture-package.sh
```

包装脚本使用 jobs≤2、可用 RAM≥4GiB/磁盘≥20GiB 门槛，固定三份锁文件，保留 ignored 本地证据；不安装、启动、发布或上传二进制。普通 `scripts/build-linux.sh` 和基础 Tauri 配置保持原行为。opt-in 包包含 `/usr/bin/lanvox-desktop` 与 sibling `/usr/bin/lanvox-linux-capture-helper`，以及 root:root/0644 的 `/usr/share/lanvox/pipewire/capture-client.conf`。配置必须是 Git blob 与工作文件均匹配的 430 LF 字节，SHA256 `566de6632aa1ce6cf0d7ecad736b9052e4dcb4603c36ea801bb3b8d085626e73`；精确 `.gitattributes` 防止 autocrlf 转换。不得提供 `.d`、替代 `client.conf` 或任意配置路径。运行依赖显式包含 `libpipewire-0.3-0 (>= 0.3.48)`、`libpipewire-0.3-modules`、`libspa-0.2-modules`，保留既有 GUI 依赖。

包检查脚本 `check-linux-capture-package.py` 用 tar 元数据、原始字节与 readelf 核验 root 所有权、模式、路径和 GUI/helper 链接隔离；`QUALIFIED.json` 仅表示 payload 合格。只有一次性 CI 环境显式安装该精确包后，桌面测试用户才运行 `python3 -B scripts/check-linux-capture-installed.py /绝对证据路径/QUALIFIED.json` 做只读安装检查。脚本不提权、不修复系统路径，不移除已有配置。当前包装源码已接入，实际构建/审计/安装门槛仍待执行。

### 下一有限门槛

P1 实际正向资格源码已接入真实 Tauri window→原 `prepare_window`→portal/source/import→native helper→原 ticket 的同一路径；该 runner 包含 static12s、BGRx256×128、RGBx256×128 三个独立进程场景，尚未运行，P1 不标完成。接下来集中取得实际 native 链接、root-owned 安装布局、连续任意帧、静态 NoFrame/checked cancel、撤权/断连与实际 wait/cleanup 证据，不能以普通 Pong 或 parent 未收到帧证明 no-credit 零 dequeue。P3 是后续两端实际桌面的发送/接收验收；私有 provider/Xvfb 测试不替代 X11/Wayland、manager/UI、D01–D12 及长期性能。以下历次“当前”段均为历史证据，不为本轮源码继承通过状态。

## 当前验证（2026-12-12）：1c11838 raw 正常场景闭合

精确 `1c11838cf21deb69b907cce49b5f6f7e8732e266` 的 [CI 48773007001](https://github.com/YGHFv/LanVox/actions/runs/48773007001) 四job、全部旧门槛/vault十次/source八项、43项源码身份和原Session两个完整BGRx图案均已独立审计通过；source/helper实际wait0、held Close、原异步清理和库隔离通过。Debian0.1.3/amd64只读审计通过，21项payload无fixture、GUI直接依赖无PipeWire，SHA256 `cbe672c85686ad5ea1b799fb8fb413f358a94e2b9ebb8ee45926bff0392630bd`；未安装启动。CI只有精确未跟踪pycache目录，无跟踪修改，审计保留原空状态检查失败及严格补充检查。

[C8g原始票据/有界帧IPC](LINUX-OWNED-FRAMES.md) 已接入opt-in源码及50项身份和独立门槛，新Linux编译/严格lint/C ABI/实际RGBA与精确包仍待新CI。Linux产品发送仍禁用；负矩阵、manager/UI、Wayland和设备/性能未完成。下文旧状态保留为历史。

## 最新验证（2026-12-11）：88fbf89 三平台成功；raw 本地 buffer 类型修正待新 CI

精确 `88fbf89f6d480353b768d45b0a6c6ffaafe8882f` 的 [CI 48769150684](https://github.com/YGHFv/LanVox/actions/runs/48769150684) 已全部结束：Windows、Android、Docker 成功，Linux 在 opt-in 生命周期诊断的 raw-stream 场景失败。Windows 工作区和 legacy 实际通过；此前单个 QUIC 测试等待实际整帧准入的窄修正已取得本轮回归结果。Linux raw 之前的全部旧门槛、vault 十次、source 八项、LVSC/LVSB及43份精确源码身份均独立核验通过。Debian 构建与上传跳过，没有该 SHA 新包。

首次 source buffer 的实际诊断为：format=1、error/stopping/teardown=0，单 plane、data/chunk 均存在，type=1、flags=3、maxsize=3072、filled=0。固定 PipeWire 0.3.48 上游头文件定义 type1 为 `SPA_DATA_MemPtr`；其本地映射路径允许这种指针表示。现有 source 只接受 `MemFd`，该字段触发拒绝。新源码仅把这个白名单改为 `MemFd` 或 `MemPtr`，仍要求已提供的非空 plane、可写及已知 flags、原尺寸上限，并保留格式、计数、唯一 queue epilogue、首次诊断与所有权/期限。input 的损坏 chunk、stride0/size0 拒绝检查不变。没有把跨进程日志先后当作已证明的因果顺序。

该修正尚待后继精确 SHA 的 Linux C 编译和真实 raw 场景验证。旧 source 错误退出74不是正常 wait0；本轮没有两个完整图案、两个正常进程 wait、held Close 或完整原 Session 清理的通过证据。没有本地 Linux 编译或运行结果，不能从静态修正推断下一轮已通过。此前 `3a2389a` 的 Linux raw 与 Windows legacy 失败作为历史保留，不回填成功。

C8g 的原 ticket/credit/frame IPC、原 capturer 完整 RGBA测试和独立 runner 已组成 ignored 的19文件源码候选，48项身份路径完整，完成静态审查、补丁应用和纯 validator 检查；尚未注册到受跟踪源码、Linux 编译或实际执行，不属于本提交交付功能。Linux 系统屏幕发送继续禁用。raw 正常与负向矩阵、原 Ingress 资格、manager/UI、Wayland、D01–D12设备、长期性能及其他客户端路线图仍未完成。下文历次“当前”段均保留为历史证据。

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


## 当前状态（2026-12-11）：b7c7dfc 的 C8d2c 门槛通过；Tauri 存量测试失败

精确 `b7c7dfc94df7327c5370806ce6acfa9679b0cd5a` 的 [CI 48718594581](https://github.com/YGHFv/LanVox/actions/runs/48718594581) 四 job 已结束：Windows、Android 与 Docker 成功；Linux Tauri 测试 **174 passed / 1 failed / 8 ignored**。唯一失败为 `android_screen_share::native::policy_tests::exact_nonce_wrong_generation_consumes_original_and_wrong_nonce_preserves_it`，它把非阻塞提交必须立即成功写成硬断言。Linux 严格 Tauri lint、C8d2c 32 槽容量及四状态 GTK/Session runtime 销毁、C8d1 lifecycle/import、portal/GTK 联合与 C2/C3/C4/C5 诊断均实际成功；vault 因 Tauri 测试前置失败而 skipped，Debian 构建/上传 skipped，本 SHA 没有新包。

测试现在对 `Ok(false)` 使用新的一次性票据做有界重试，且注释明确每次尝试模拟后续新 Image，不重用已消费的 ticket。Windows 本机该测试十次通过，Tauri 全量 **119 passed / 6 ignored**、严格 Clippy、格式与 diff 检查通过。Linux 新 SHA 验证仍待取得。精确 CI 日志和收据在 `.packaging/validation/b7c7dfc/`。Linux 系统屏幕发送继续禁用；Wayland、PipeWire 生产采集、D01–D12 真机验收与长期性能目标仍未完成。

## 历史状态（2026-12-11）：f3736b8 C8d1 收据字段修复待新 SHA 验证

精确 `f3736b8d1c2a7ddf55dc269170c422ff8a95a8f4` 的 [CI 48660174056](https://github.com/YGHFv/LanVox/actions/runs/48660174056) 四 job 已结束：Docker、Android、Windows 成功；Linux 仅在 opt-in C8d1 runner 的 parent-death 收据检查失败。此前 Linux job 的根/legacy/Tauri 测试、严格 lint、十次独立 vault、C2/C3/C4、联合 GTK/portal 与 C5 门槛均成功；C8d1 clippy/build/test-build 及实际生命周期矩阵（1 passed）也成功。helper 收据显示 stage complete、两个进程均已实际 wait/reap，且无清理错误；它实际观察 EOF 后未将 `socket_eof` 写入 JSON，上层收据断言因此失败。Debian 构建/上传 skipped，无本 SHA 新包。

已在 `scripts/run-parent-death.py` 加入最小修复：仅在实际 EOF 断言成功后设置 `socket_eof=true`。Python AST、字段顺序及 diff 检查通过；下一步需普通源码推送并等待新精确 SHA 的 C8d1、四 job 与 `.deb` 门槛。Linux 系统屏幕发送继续禁用；Wayland、PipeWire 生产采集、D01–D12 真机验收和长期性能目标仍未完成。

## 当前状态（2026-12-11）：2022e68 四 job 闭合；Linux strict lint 失败，无新包

精确 `2022e68c9af9b040c6ac9c3e9d459bdd95cf4714` 的 [CI 48622916122](https://github.com/YGHFv/LanVox/actions/runs/48622916122)：Windows、Android、Docker成功；Linux Tauri strict lint因 `linux_fd_import.rs:2` 与 `lib.rs:32` 重复 Linux `cfg` 失败。Windows core149/legacy138、Tauri118/6ignored；Linux root150、legacy139、Tauri160/6ignored均无测试失败，新增C8a 10项与C8b 10项+2 doctest通过。审计后本地已删除重复内层cfg，下一SHA待验证。

Linux lint失败使vault10、C2/C3/C4、GTK/portal联合六组、C5和Debian构建/上传全部skipped；本SHA无新`.deb`。完整精确计数与`54ca0c5`、`9f124a7`、`e87edf0`历史见[实施台账](IMPLEMENTATION-PLAN.md)。C8c当前仅本地集成/独立审查与helper/core探针，未进精确SHA CI；下一拟推送含C8c、单行修复与状态docs，不含C8d1。Linux发送、PipeWire真实owner/帧、Wayland、D01–D12及长期性能仍未完成。

## 历史 54ca0c5（2026-12-11）：联合门槛失败，无新 Debian 包

精确 `54ca0c51c07161c84263d6cd9a0a1a929c37c805` 的 [CI 48614821613](https://github.com/YGHFv/LanVox/actions/runs/48614821613) 四 job 已结束：Windows、Android、Docker 成功，Linux 因新增 GTK/portal 联合原生门槛失败。Linux Tauri 普通测试 **150 passed / 0 failed / 6 ignored** 与严格 lint 通过；C2/C3/C4 独立原生门槛、十次 vault 和 C5 诊断均通过，C5 仍为 `production_approved:false`。

联合门槛 **0 passed / 1 failed / 0 ignored**：GTK application 重复注册到 `/org/gtk/Application/anonymous`，对象已导出。runner **自有进程回收已确认（owned cleanup confirmed）**；回收成功不代表联合测试通过。Debian 构建/上传 **skipped**，无本 SHA 新包可审核。完整计数、日志与历史 `9f124a7` 成功、`e87edf0` 失败统一见[实施台账](IMPLEMENTATION-PLAN.md)。

GTK fixture 最小修复已落盘，下一修复精确 SHA 的编译、lint、普通及原生门槛、跨平台 CI 与新 Debian 包仍待独立验证。Linux 系统屏幕发送继续禁用；原生 PipeWire、真实帧、Wayland、D01–D12 与长期性能未完成。

## 历史 9f124a7（2026-12-11）：四平台及精确 Debian 审核成功

精确 `9f124a722ef467aaaaa101036309c0182cecd4f3` 的 [CI 48609287735](https://github.com/YGHFv/LanVox/actions/runs/48609287735) 四 job 成功，C7a retained join/父窗口 dispatcher 的普通与独立原生门槛通过，Tauri **144 passed / 0 failed / 5 ignored**。该 SHA `.deb` 只读审核通过，SHA256 **`70f7bb559937f7d79b40b004ad8caec3665f4452ca0595b50883cdd9830dcc3f`**，证据 `.packaging/validation/9f124a7/`，包 `.packaging/archives/20261211-stage24c7a-linux-9f124a7/`。未安装或启动。此历史成功不覆盖后继 `54ca0c5` 联合门槛失败或其缺失包。

以下保留各精确 SHA 当时状态；“下一切片/待验证”仅表示当时，不覆盖顶部当前结果。

## 历史 e87edf0（2026-12-11）：Linux C5/C6 与包通过，Windows PTT 失败

精确 `e87edf0d87d130a53ba8e20b6bd19f6d60a9a2cc` 的 [CI 48604355602](https://github.com/YGHFv/LanVox/actions/runs/48604355602) 四 job 均已结束：Linux、Android 签名 APK/AAB、Docker 成功，Windows 失败，**不是全平台通过**。Windows legacy core **137 passed / 1 failed / 0 ignored**，`native_ptt_startup_and_global_gate_stop_actual_encoder_without_soundcard` 在 `tests.rs:3996` 检查编码计数时实际 **2**、预期 **1**；其后根 lint、可选 echo、Tauri 测试/lint、前端、Windows 安装包与 artifact 步骤均 skipped。后继测试同步修正不能改写本轮失败收据。

本 SHA Linux 根工作区 core **150 passed / 0 failed**，FEC 回归明确 `ok`；根严格 lint、legacy core **139 passed**、可选 echo 通过。Tauri **132 passed / 0 failed / 5 ignored** 与严格 lint 通过，四项 C6 纯 observer 测试明确通过；C3/C4 原生测试执行了本 SHA 内的观察通知断言。十次独立 vault runner 各自新建 fixture，每份日志均有两个显式 native 测试通过；C2、C3、C4 各 **1 passed / 0 failed / 0 ignored**，自有进程回收确认。默认 ignored 项不算原生执行，单项测试内部矩阵不虚增通过数。

[C5 PipeWire CI 诊断](LINUX-PIPEWIRE-QUALIFICATION.md) 的 C11 严格编译和四个独立子进程案例实际完成并回收：early `NULL/ENOTSUP(95)`、late `NULL/EEXIST(17)` 均为 `no_eof_in_350ms`；success 显式 disconnect 后在 context/child 仍存活时观察 EOF；halfclose 观察 native error 与显式 disconnect 前 EOF。每例调用前后真实加载库的 path/device/inode/SHA256/build ID/dpkg 归属一致，唯一 native protocol 模块，二进制及源包版本 `0.3.48-1ubuntu3.2`。apt 实际安装记录只含相关库、dev、modules，未安装 pipewire/pipewire-bin/pipewire-pulse/wireplumber daemon 包；此结论仅覆盖安装事务。`production_approved:false`，有界未见 EOF 不提升为生产 FD 所有权保证。[C6](LINUX-PORTAL-SUPERVISION.md) 仍是只读租约观察，不是完整 supervisor 或原生采集。

本 SHA `.deb` 已独立下载并只读检查：`lan-vox` `0.1.3` `amd64`，ELF x64、desktop 与 32/128/256 三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与元数据一致，CI `ldd` 无缺失库；source-head 精确、source-status 为空。包 SHA256 **`22e9dedcc2064014d723033539bd95fec778ce713cbb2f77f6166327d55f1b9b`** 与 `SHA256SUMS` 一致，元数据与 gate 逐字节一致。最终 receipt、完整 Linux/Windows 日志、十份 vault、C2/C3/C4、C5 身份与四案例、只读检查保存在 `.packaging/validation/e87edf0/`；包保存在 `.packaging/archives/20261211-stage24c56-linux-e87edf0/`，未安装或启动。Linux 包通过不覆盖 Windows 失败。

下一切片 [C7a retained join](LINUX-PORTAL-JOIN.md) 和父窗口 dispatcher 接口源码/测试已集成，本轮同时包含 PTT 测试同步修正；未来精确 SHA 的编译、严格 lint、纯测试、C2/C3/C4 新矩阵、十次 vault 与跨平台 CI 仍须独立验证，不能继承 `e87edf0`。这些接口不是完整 supervisor、原生 PipeWire owner 或系统屏幕发送。Linux 发送继续禁用；Wayland、真实帧、D01–D12 与长期性能目标未完成。

## 历史 c904d87：C4 最终回执

精确 `c904d87dd4dd8e74937443d86804ce4fe5540b7d` 的 [CI 48600005177](https://github.com/YGHFv/LanVox/actions/runs/48600005177) 已四 job 全结束且全部成功：Windows、Android 签名 APK/AAB、Docker、Linux。Linux 根工作区通过（core **150 passed / 0 failed**），根严格 lint、legacy（core **139 passed**）、可选 echo 通过；Tauri **128 passed / 5 ignored** 与严格 lint 通过，新增纯测试 `remote_fd_wire_shape_index_and_message_ownership` 明确 `ok`。十次独立 vault runner 各自新建 fixture，每份日志均有两个显式 native 测试通过；C2、C3 与新增 C4 `private_bus_owned_remote_fd_lifecycle` 各 **1 passed / 0 failed / 0 ignored**，runner 均确认自有进程回收。默认 ignored 项不计为原生执行；C4 单项测试内的矩阵不另虚增通过项数。

本轮精确 SHA 的 `.deb` 已下载并只读检查：`lan-vox` 版本 `0.1.3`、`amd64`，ELF x64 可执行文件、desktop 入口与三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与元数据一致，CI `ldd` 无缺失库。包 SHA256 为 `3c19e982612c80175bb5eef23ca4dcd838d80794264ef050c6d586a6441ffc16`，与 `SHA256SUMS` 一致；source-head 为本提交，source-status 为空。最终 receipt、完整 Linux 日志、逐份 gate 与包检查保存在 `.packaging/validation/c904d87/`，包在 `.packaging/archives/20261211-stage24c4-linux-c904d87/`，未安装或启动。

[C4 owned remote FD](LINUX-PORTAL-REMOTE.md) 已取得本 SHA 的 Linux 编译、严格 lint、纯解析与显式私有 bus 生命周期证据，覆盖本切片 FD 所有权合同。它未连接原生 PipeWire、未取得像素、未完成 GTK 父窗口监督集成或 native capture thread join。Linux 系统发送继续禁用，Wayland、D01–D12 与长期性能目标仍未完成。

该历史基线之后，C5 CI 诊断与 C6 只读 observer 已在 `e87edf0` 取得独立 Linux 证据，但同轮 Windows PTT 失败；详见顶部当前记录。后续 C7a/父窗口 dispatcher 仍待新精确 SHA 门槛。

历史基线（不含 C4）：精确 `6866ebf82984f30cca9e1ec66f0fde0c0688ebfe` 的 [CI 48595248730](https://github.com/YGHFv/LanVox/actions/runs/48595248730) 已四 job 全结束且全部成功：Windows、Android 签名 APK/AAB、Docker、Linux。Linux 根工作区测试通过，FEC 回归明确 `ok`，core **150 passed / 0 failed / 0 ignored**；根严格 lint、legacy、可选 echo、Tauri **127 passed / 4 ignored** 与严格 lint 均通过。十次独立 vault runner 各创建新 fixture，十份日志每份无服务与私有 keyring 两项 native 测试均显式通过；C2 私有 bus 与 C3 私有 Xvfb 各 **1 passed / 0 failed / 0 ignored**，runner 均确认自有进程回收。普通测试中的 ignored 项不计为原生门槛通过。

该历史 SHA 的 `.deb` 已独立下载并只读检查：`lan-vox` 版本 `0.1.3`、`amd64`，可执行 ELF x64、desktop 入口与三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与包元数据一致，CI `ldd` 无缺失库。包 SHA256 为 `f4593ead1824bb0734a2fd0bc764584eda821c043faf4df6dcdc0417c74171b2`，与 artifact `SHA256SUMS` 一致；source-head 与本提交一致。最终 receipt、完整日志、逐份 gate 日志和检查证据保存在本地 `.packaging/validation/6866ebf/`，包保存在 `.packaging/archives/20261211-stage24-linux-6866ebf/`；未安装或启动。这些历史结果与包哈希仅属于 `6866ebf`，不作为本轮 C4 的证据。

当前 C5/C6 Linux 证据、Windows 失败及下一 C7a/父窗口接口边界见顶部；历史基线不替代新切片门槛。

## 历史构建基线

Stage24A 的真实 Ubuntu 22.04 x64 门槛已通过：源码 `234453f841685b2cd74921e2e9bfddda82425c28` 的 [CI 48332953794](https://github.com/YGHFv/LanVox/actions/runs/48332953794) 四个 job 全部成功。Linux 两 Rust 工作区测试、strict Clippy、legacy、可选 AEC、前端及 `.deb` 校验成功；不包含应用启动或桌面设备验收。

Stage24B 的 `3a069c9515a0f779751ce80ad578d13ca940f107` 在 [CI 48376594953](https://github.com/YGHFv/LanVox/actions/runs/48376594953) 四个 job 全部成功，包含私有 bus 无服务测试、独立 GNOME keyring 读写边界测试及新 `.deb`。后续 `0d3b2cc` 的 [CI 48386649896](https://github.com/YGHFv/LanVox/actions/runs/48386649896) 在十次独立凭据资格验证的首次队列写入校验失败，未打包。匹配 provider 源码发现缺失 schema 在文件重载后补为 Generic 的机制；该轮固定 schema 修复仍待新 SHA 原生验证，后续资格结果见 [LINUX-VAULT.md](LINUX-VAULT.md)。Stage24C1 [原始像素入口](LINUX-RAW-CAPTURE.md) 已通过该轮真实 OpenH264/QUIC/远端像素门槛；[portal 请求协议层](LINUX-PORTAL-REQUEST.md) 已通过 Linux 编译、普通测试和严格 lint，私有总线生命周期门槛未运行。PipeWire 系统发送仍待实现，各精确 SHA 结果见实施台账。

## 源码能力与设备边界

此前已核对的 `8138928` / [CI 48507818182](https://github.com/YGHFv/LanVox/actions/runs/48507818182)：Windows、Android、Docker 成功；Linux 编译、普通测试、严格 lint、固定 schema 十次独立 keyring 验证及 C3 私有 Xvfb 门槛成功。C2 外来回复测试被私有 bus 的 requested-reply 默认策略阻断，Linux job 失败，未生成新 `.deb`。当时 C2 fixture 策略正在修复，原生生命周期待后继门槛，保留该轮失败记录。

上一轮精确 `167f13d56d4680c99a16514554c6270f1a41d223` / [CI 48589781785](https://github.com/YGHFv/LanVox/actions/runs/48589781785) 四 job 均已结束：Windows、Android、Docker 成功，Linux 失败。根 core **149 passed / 1 failed**，FEC 用例的 no-FEC peer PLC 断言失败；根严格 lint、legacy、可选 echo、Tauri **127 passed / 4 ignored** 及严格 lint、十次新 fixture 的 vault 验证均通过。C2 私有 bus 与 C3 私有 Xvfb 各 **1 passed / 0 ignored**，自有进程回收确认。根失败使 `.deb` skipped，无该 SHA 新包可核验；后续独立门槛成功不能反推根测试成功。

FEC 测试改为分别保留两个 peer 的首次事件快照，本机十次独立定向、核心库全量 149 项及严格 Clippy/fmt 通过；后续 `6866ebf` 四 job 与新包独立核验均已通过，见顶部历史基线，不宣称已复现或修复生产问题。[C4 FD 所有权](LINUX-PORTAL-REMOTE.md) 已在 `c904d87` 通过 Linux 编译、lint、纯解析与显式原生门槛；C5/C6 在 `e87edf0` 的 Linux 结果与同轮 Windows 失败见顶部，后续 C7a/父窗口接口新 SHA 门槛待验证。Linux 系统屏幕发送继续禁用。

共享 Rust、Tauri/React 与软件编解码代码可以用于 Linux 构建，但当前平台能力仍有明确缺口：

| 范围 | 当前源码事实与待验证项 |
| --- | --- |
| 观看 | 共用软件 H.264 接收与 JPEG IPC/Canvas 存在；Linux GTK/WebKit 启动和实际观看尚无本阶段运行证据，不是 GPU 零拷贝或硬解 |
| 语音 | CPAL 0.15.3 的 Linux 路径依赖 ALSA；原生录音、播放、路由、权限和设备生命周期仍需真实桌面验收，不是已实现的 PipeWire 原生后端 |
| 屏幕发送 | Linux 原生 source 枚举与捕获尚未接入；不显示伪造 LIVE、不使用 Android JNI 或 Windows HWND 代替 portal |
| 账户记忆 | Secret Service 固定槽、串行写删；固定 schema 修复在 `8138928`、`167f13d`、`6866ebf` 各通过十次独立资格验证；桌面提示与重启恢复待验收，缺失或锁定时保留内存会话 |
| 平台操作 | Windows 全局 PTT、只读 HUD、GDI 子窗口、进程 loopback 不能作为 Linux 实现；macOS/iOS 工具链与客户端独立推进 |
| AEC | Stage22B 可选软件 AEC 已接线；真实设备仍 Unaligned／保真旁路，不从 Linux 构建成功推定声学配对 |

## 构建环境

第一条桌面构建链固定 **Ubuntu 22.04 x86_64**，Rust **1.92.0**、Node.js **22**、pnpm **10.28.0**，使用仓库锁文件。选择较旧 glibc 基线避免用 Ubuntu 24.04 产物冒充 22.04 兼容包；这不意味着已支持所有 Debian/Ubuntu 版本、ARM64、RPM 或 AppImage。

EasyTier 的 proto3 optional 字段需要 `protoc` 3.15 或更新版本；CI 固定 29.3，与 Windows lane 一致。Ubuntu 22.04 自带编译器版本不足，不能仅安装 `protobuf-compiler` 就认为工具链完整；标准 `timestamp.proto` 导入由 `libprotobuf-dev` 提供，并在 CI 和脚本中预检。

以下为 CI/维护者需要预先准备的包清单。配套脚本不会安装软件、下载 SDK 或工具、修改系统网络或启动服务。本机 Windows 不执行这些依赖安装：

```text
build-essential pkg-config cmake ninja-build nasm protobuf-compiler libprotobuf-dev
libwebkit2gtk-4.1-dev libgtk-3-dev libasound2-dev libssl-dev
libxdo-dev libayatana-appindicator3-dev librsvg2-dev
patchelf xdg-utils file binutils dpkg-dev
```

CI 额外安装 `xvfb`、`xauth`、`dbus-x11`，为 Tauri 测试提供独立显示和会话 bus。Stage24B 另安装 `gnome-keyring`，仅由专用脚本在临时 HOME 和私有 bus 中启动测试自有 daemon；不启动 PipeWire 或接触用户已有凭据库。OpenH264 需要 NASM，原生 Opus 需要 CMake，EasyTier 构建需要主机 `protoc`；缺工具应报错，不能偷偷降低实现或绕开检查。

依赖安装由 CI 的明确步骤或维护者环境准备负责，前端使用 `pnpm --dir apps/desktop install --frozen-lockfile`。构建依赖可能从已有 Cargo/pnpm 配置解析或下载包；`--locked`/`--frozen-lockfile` 保证锁定解析，不等于离线构建。脚本不执行工具安装，也不执行 pnpm install；完全离线资格需要另有完整缓存证据。

## 集中质量门槛

主控在同一 Linux host 内串行执行 Rust 检查和构建，Cargo jobs=2，关闭增量与 dev/test debug 符号，使用一个 checkout 内 target。低于 4 GiB 可用内存或 20 GiB 空闲磁盘时不启动重型构建。

推荐集中顺序如下；Stage24A 已取得上述精确 SHA 的构建证据，新增 Stage24B 凭据库门槛须单独记录新 SHA 结果：

```bash
export CARGO_TARGET_DIR="$PWD/.packaging/build-target"
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
node scripts/check-release.mjs
node --test scripts/prepare-android.test.mjs
cargo fmt --all -- --check
cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check
cargo test --workspace --locked -- --test-threads=1
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test -p lanvox-audio --no-default-features --locked -- --test-threads=1
cargo test -p lanvox-core --no-default-features --locked -- --test-threads=1
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked -- --test-threads=1
cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets --locked -- -D warnings
bash scripts/test-linux-vault.sh
bash scripts/test-linux-portal-request.sh
bash scripts/build-linux.sh --check-only
bash scripts/build-linux.sh
```

前端产品能力回归至少包含 Linux 不支持捕获的准确显示、凭据保存成功和服务缺失/锁定回退，以及既有接收界面。Tauri `beforeBuildCommand` 执行一次生产 `pnpm build`，打包脚本不重复执行它。Rust 命令都显式 `--locked`，前端预安装用 `--frozen-lockfile`；构建脚本还在成功和失败退出时核对根 Cargo.lock、Tauri Cargo.lock 与 pnpm-lock.yaml，变化即失败，保留实际差异，不自动还原源码。

普通 unit tests 使用 `devices=None` 等无设备 fixture。若真实 GTK 测试需要 display，应明确用自有 `xvfb-run`/`dbus-run-session` 隔离；不能向开发者正在使用的 display、bus、keyring 或音频设备试探。没有专用受控退出入口前，脚本不自动启动 App，也不通过杀死任意 LanVox 进程伪造 launch smoke。

## Debian 包和本地输出

脚本显式调用 Tauri `--target x86_64-unknown-linux-gnu --bundles deb -- --locked`，只接受该轮新生成的单个包，不隐式构建 AppImage/RPM。输出为 Git 忽略的 `dist/releases/linux/`；目录非空就拒绝覆盖，需主控先归档先前产物。构建缓存固定 `.packaging/build-target`，检查文本证据保留在 `.packaging/linux-build/gate-*`，解包 payload 在退出时经精确路径复核后清理，避免保存第二份可再生成程序；路径必须解析在当前 checkout 内，不删除项目根、外部目录或用户配置。

打包后检查：

- `dpkg-deb --info/--contents` 成功，Package 属于 LanVox 的命名范围、Version 与当前配置一致、Architecture 为 `amd64`。
- 显式加入 Ubuntu22.04 的 `libasound2` runtime dependency，并要求控制信息含 GTK3/WebKitGTK4.1 runtime dependencies；首次真实包必须核对 Tauri 自动依赖生成行为，不能只因 configure 成功认为依赖完整。
- 解包存在应用 ELF、desktop entry 和对应图标，desktop Name/Exec 与应用一致；`file` 确认 x86_64 ELF，`readelf` 保存 header 与 NEEDED，`ldd` 只用于本 checkout 刚构建的受信任应用并拒绝 `not found`。
- 所有门槛通过后才复制包到 dist，写 metadata 与 SHA-256 校验清单并实际回读校验；不安装该包，不向仓库提交二进制，不打标签或发布 Release。

Tauri product 名称与 Cargo binary 名称不同。首个成功 runner 的实际结果已独立下载并只读解析：Package=`lan-vox`，文件 `LanVox_0.1.3_amd64.deb`，ELF=`usr/bin/lanvox-desktop`，desktop=`usr/share/applications/LanVox.desktop`，Icon=`lanvox-desktop`，32/128/256px PNG 均存在。控制依赖为 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0`，runner 的 `ldd` 无缺失；脚本已按实证收紧命名。应用标识由既有配置 contract 核对，Debian control 本身没有 Tauri app-id 字段。

该轮包 SHA-256 为 `50c03021e65222bf619d1d8a2cc32000e660aec8100501163fc39ac139bf1eb4`，本机独立哈希与 artifact 清单一致。证据归档在忽略目录 `.packaging/archives/20261209-stage24a-linux/fourth-*`；未安装、启动或发布该包。其后源码的新构建不得继承此哈希或 CI 成功。

`3a069c9` 的新包独立下载后同样通过 ar/control/payload/ELF/desktop/icon 检查，SHA-256 为 `d04be0ba43cbcc62cfd1cef63824960fa8e74e7fcec2200916245d2b2e151b13`，与 artifact 清单一致。证据位于 `.packaging/archives/20261210-stage24c2-ci/`；该目录保存的是 C2 提交前的基线，不包含 portal 协议层验证。未安装或启动包。

## 验收记录与后续工作

CPU / RSS 的可选只读前置工具及局限见 [LINUX-PERFORMANCE.md](LINUX-PERFORMANCE.md)。目前仅有合成进程 fixture 验证，没有真实运行数据；不能用它替代像素拷贝、IPC、编码、队列或长期设备验收。

Stage24A 完成条件是新源码精确 SHA 的真实 Linux 桌面 job 通过，并归档平台版本、两工作区门槛、frontend、deb control/payload/ELF/依赖和 SHA 证据。Windows/Android/Docker 继续运行各自门槛，Docker server job 不能替代 Linux desktop job。失败日志保留，不能把未执行、忽略或草稿静态检查计为 Linux 编译通过。

后续 headless launch 使用隔离 XDG_CONFIG_HOME/CACHE_HOME/DATA_HOME、自有 display/bus 和受控退出机制；它只证明 GTK/WebKit 启动，不证明真实 Wayland、portal 授权、麦克风/扬声器、双端音视频、功耗、长期性能或多发行版兼容。Linux vault 与 portal capture 各自实施并验证后，再更新能力描述。
