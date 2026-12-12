# 项目现状、后续功能与优化计划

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

## 当前进展（2026-12-12）：66 路径本地组合验证已收集，Linux 实际资格仍待完成

截至本段记录时（2026-12-12），当前隔离源码组合以 `39055359f6e030f6e6495ff0ce1bdf8522c30203` 为基线，已正常应用原 64 路径组合与 Stop Slot contention 的 9 路径补丁，并集为 66 个变更路径。相对原 64 路径新增的两个变更路径是 `production_parent_escrow.rs` 和新 Stop 资格测试；其余为已有路径上的增量。候选与实际组合已分别独立只读审查，主控只对 escrow/inflight 两文件做格式化排版修正，未改冻结候选逻辑。该 66 路径组合本地验证已收集，等待本地归档，尚未 commit 或 push；原 64 路径归档保留当时 CI 待定的历史快照。

M2 已接入实际 manager 媒体消费者及 `get_linux_screen_share_status`、`start_linux_screen_share`、`stop_linux_screen_share` 三个 commands。它继续使用原 Wry parent/Session/authority/唯一 Owner/retained cleanup、同 context 的精确 lease、原 H264 worker 与 forwarder/QUIC permit；同 Arc Key 的 reservation、严格 DTO、NotStarted 未 dispatch 事实及 ReservationUnconfirmed 的保守持有边界保留。原 portal 生命周期确认与实际媒体退休/join 是分别验收的门槛，不能从缺少 lease 或本地 bookkeeping 推断资源已清理。`PRODUCT_ENABLED=false`、`can_start=false`，Linux 捕获发现为空，固定 15fps 与远端 viewer 保留；源码接线不代表 Linux 发送已可用。

Stop Slot contention 新增资格使用原 partial-frame 屏障后的独立 OS holder 持有同一原 Slot。它必须经原 `ProductionOperation.cancel` 唤醒 Session，实际一次 Stop 的 `try_lock` 返回 WouldBlock，并在该分支同时观察原 child 仍 Running、authority 已撤销；原 ChildFinished 的真实 wait 收据必须先于显式释放 holder，正常 join 且未触发 rescue，随后原 finalizer、held Session.Close、异步 cleanup 和同 operation 分类均须完成。测试不改原 credit/Ping/health/hardstop 截止，不借 Drop 构造成功；真实 Running 调度竞态尚未验证。workflow 保持三个正例→control-disconnect→inflight-revoke→Stop Slot contention→noarm 最后串行执行，七项 selection artifact、严格安装与完整 Git 来源绑定不变。noarm 要求至少三秒真实 native STREAMING、零 dequeue/queue/copy/error、独立 provider filled 大于零及原 wait/cleanup；它仍不是完整生产 parent 的 NoCredit/Ping 资格。这些都是已实现、尚待真实 Linux 执行的验收条件。

主控对本次精确 66 路径组合的 Windows session 94902 已收集 exit0：app `native-frame-fixture` 全目标严格 Clippy 通过，Cargo 用时 17.82 秒（命令 elapsed 18.16 秒）；完整 app 测试 134 通过、0 失败、6 ignored，测试 3.24 秒、构建 30.86 秒。fmt 初次仅报告 escrow/inflight 两处排版，主控格式化后其余 64 项 raw 字节保持初始组合。静态检查通过 Python 五文件、两个内嵌 Python、actionlint（关闭 shellcheck）、三段实际 bash 语法及 diff 检查；native/provider/header/共享 C 判定回归源码仍与精确 390 相同。这些是 Windows 组件或静态结果，不是新 native C 执行，也没有编译或运行本组合 Linux 专属 manager/Stop/noarm 路径。此前 Windows core 160/0/0 的原源码子集保持不变，本轮没有重跑 core，不累加为新的端到端覆盖。

精确 390 的 [CI 48894205917](https://github.com/YGHFv/LanVox/actions/runs/48894205917) 已由独立审计闭合：Windows、Android、Docker 成功，Linux 在 step32 失败。实际 source stderr 为 `mismatch_mask=16 missing_mask=16 invalid_pid=0`，随后 `production-provider.c:596` 以 EPROTO（errno71）拒绝。共享判定表证明该次原过滤节点缺少 `app.process.id` 属性，其他五个条件匹配；不是已存在但非法的 PID。该证据只定位了实际失败属性，不能据此推断成功的 Linked/live 阶段或正常等待、清理。

该次 CI 的严格安装检查、451 个完整 Git blob 的 package/binder 来源身份、source 七库/helper 五库及实际 helper executable 身份检查通过；static12s 启动一次、成功为零，BGRx/RGBx 两例均未启动，没有取得连续正例的正常 helper/provider wait 和原 Session cleanup 资格。source_wait=false、source_rescue_kill=true 仍按失败保留。原共享 C predicate 与 maps14 回归通过不把该次正例改成成功。这个 CI 只绑定远端精确 390，不包含本地 66 路径组合。

针对缺失属性的 `p1-app-process-id-candidate` 三路径窄修复已另行准备，但在本段记录时不在当前 66 路径组合内，也未推送。不能写成缺失属性已修复、registry 已实际导出该属性或新运行资格已通过；后续须独立审查/集成并保持 provider 原六条件和 EPROTO 拒绝，重新取得原真实路径证据。

当前 66 路径组合的完整 Linux GTK/helper/manager 编译、M2 新增 14 项 Linux app 测试、三个连续正例、control/inflight/Stop/noarm 实际执行及完整 P1 必要故障矩阵均未完成；真实 portal cleanup 与媒体退休双门槛、QUIC peer 接收、P3 X11 双端/真实包、P4 原生 Wayland/resize、设备与长期性能继续 pending。P1–P4 均未完成，产品保持关闭。下文“64 路径组合”及更早前缀均为历史时点记录，其 CI 待定或候选归属描述不替代本段的当前事实。

## 历史组合（390 + M2/noarm 64 路径，2026-12-12）：当时本地验证与 CI 待定快照

当前待归档组合以 `39055359f6e030f6e6495ff0ce1bdf8522c30203` 为基线，已正常合并 M2 与 noarm，输入工作树有 64 个变更路径；相对历史 `8a896c2` 的完整并集为 68 个路径。390 中并集之外的 provider 身份诊断、私有判定 header、C 回归及 voice 前置修复四个路径已跟踪提交；390 的普通源码推送成功，远端 API 已确认精确提交。[CI 48894205917](https://github.com/YGHFv/LanVox/actions/runs/48894205917) 四 job 正在运行，当前结果未知，不能记为通过；该 CI 也不代表尚未提交的 64 路径组合资格。

M2 已接通实际 manager 媒体消费者及三个已注册 commands：`get_linux_screen_share_status`、`start_linux_screen_share`、`stop_linux_screen_share`。它复用原 Wry parent/Session/authority/唯一 Owner/retained cleanup，原 raw CPU 捕获经同 context 的精确 lease、H264 worker 和原 forwarder/QUIC permit 进入真实媒体路径；主窗口授权、房间/用户/context 与严格 u64 DTO 保留。产品门禁仍为 `PRODUCT_ENABLED=false`、`can_start=false`，Linux 捕获发现为空；实现接线不能写成 Linux 发送已可用。

同 Arc Key 与 operation 的 reservation 清理保持原 state→screen 锁序。`NotStarted` 只投影同 instance/op/context、未发生原 Session dispatch 的合法准备失败或取消，保持 stopped/not_started、publication none、can_start false；客户端严格限制 preparing/stopping 转移，已观察 dispatch 后不得以该终态解除锁定。它不等于 portal 远端确认或媒体 join。`ReservationUnconfirmed` 对可能已发生内部副作用而未取得精确 lease 的原 raw 资源继续保守持有，不能从 `Option<LocalStreamLease>::None` 推断 NeverReserved 或许可重启。

native-noarm 已通过 12 路径最小残余补丁纳入本次组合，原 M2 production/finite 骨架保持，新增 app fixture 状态仅在 `all(test, native-frame-fixture)` 下接线，普通 Linux 产品不依赖该测试路径。资格仍要求同原 Session/remote/source、固定 native C/profile、至少三秒真实 STREAMING step 的零 dequeue/queue/copy/error counters、独立 provider filled 大于零，以及唯一原 Owner 的真实 wait、held Close 与异步 cleanup。workflow 保留 390 C 回归与 maps14，复用原 target/testbin，校验七项 selection artifact，并按三正例→control-disconnect→inflight-revoke→noarm 最后串行运行。这些是已实现但待实际执行的验收条件，不是完整生产 parent 的 NoCredit/Ping 资格。

新 M2-on390 原 core 已取得主控实际测试 160 通过、0 失败、0 ignored（44.35 秒），全目标严格 Clippy 通过（13.87 秒），包含精确 390 voice 前置修复；这属于 Windows core 组件结果。当前 64 路径组合的主控 session 47459 已正常结束并收集 exit0：workspace/app fmt 通过且无源码变更，Windows app native-frame 全目标严格 Clippy 通过（17.96 秒），完整 app 测试 134 通过、0 失败、6 交互 ignored（7.80 秒）。这些是本次精确组合的本地 Windows 验证结果，仍不覆盖 Linux GTK/manager/noarm 实际运行。

此前对应精确源码字节的组件结果继续保留：Windows Tauri 134/0/6、视频 161/0/3 及两项 compile-fail 文档测试；Linux 独立视频/proto 145/0/0、两项 compile-fail 文档测试及全目标严格 Clippy；前端 25 组 awaited controller 回归、完整严格 TypeScript 与 Vite 构建。它们分别只覆盖原记录中的源码身份和执行范围，不覆盖本次完整 Linux GTK app/manager 或全链路；viewer 与固定 15fps 保留。

旧 `8a896c2` 的 CI 48886901618 仍是 Android/Docker 成功、Windows 初始 PCM 前置失败、Linux 原 `production-provider.c:599` 节点身份六条件合取拒绝。390 只加入同语义固定 bitmask 诊断与原共享判定回归，未放宽任何匹配；APP_PROCESS_ID 仍只是静态候选，不是已经证明的实际失败位。旧 maps14、安装/binder449、source七库/helper五库检查通过及 static12s 零成功的边界不改变，旧失败不回填成功。

完整 Linux GTK/manager 编译、M2 新增 14 项 Linux app 测试、live 三正例、native-noarm 实际执行、P1 撤权与 Stop 争用/runtime/wait-loss/ECHILD/data fault/fullparent NoCredit 必要矩阵，以及 P2 原 portal cleanup 与媒体退休双门槛和真实 peer 接收资格仍未完成。P3 X11 双端与真实包验收、P4 原生 Wayland/resize、设备和长期性能继续 pending。P1–P4 均未完成，产品保持关闭。下文原 M2 与更早组合均标为历史，其当时的路径归属和状态不替代本段当前事实。

## 历史组合（8a896c2 + M2 56 路径，2026-12-12）：客户端与媒体接线验证

当前待集成组合以 `8a896c2ba5342d636761474c3896e6673cd8b73d` 为基线，输入工作树包含 56 个变更路径。M2 已接入实际 manager 媒体消费者与三个已注册的 Linux 屏幕共享 commands（`get_linux_screen_share_status`、`start_linux_screen_share`、`stop_linux_screen_share`），保留主窗口授权、真实房间/用户/context 约束和严格十进制 u64 DTO。产品门禁仍为 `PRODUCT_ENABLED=false`、`can_start=false`，Linux 捕获发现为空；源码接线与组件检查不能表述为 Linux 发送已可用。

实际消费者复用原 Wry parent、Session、authority、唯一 Owner 和 retained cleanup：原 raw CPU 捕获经原 context 的精确 lease 进入 H264 worker，再交给原 forwarder/QUIC 的精确 permit。manager 在原 state→screen 锁域内核对同一 Arc Key 与 operation，避免旧 coordinator 清除 successor reservation。`NotStarted` 仅表示同 instance/op/context 的准备在 Session dispatch 之前失败或被取消；其投影为 stopped/not_started、publication none、can_start false，原因保留 unavailable 或 user_stopped，不等于 portal 远端确认或媒体 join。`ReservationUnconfirmed` 保守持有可能已发生内部副作用的原 raw 资源；core 返回 `Option<LocalStreamLease>::None` 不能证明 NeverReserved，也不能据此放行重启。

客户端已组合严格 DTO、有序 controller、跨 successor 的最高 operation 下界及 observed-dispatch latch。not_started 只接受已知同操作的合法 preparing/stopping 终态，旧操作迟到、未知/null 操作、已进入实际 dispatch 阶段后退回 not_started 均不能解除锁定。主控已实际通过原 14 组加新增 11 组、合计 25 组 awaited controller 回归，以及完整严格 TypeScript 编译和 Vite 构建；原 viewer 与固定 15fps 参数保留。这些结果不替代媒体双 join 或远端收流资格。

本地 Windows Tauri 测试为 134 通过、0 失败、6 交互 ignored（8.22 秒），视频测试为 161 通过、0 失败、3 ignored（2.32 秒），另两项 compile-fail 文档测试通过（0.37 秒）。Linux 独立视频/proto 全源码检查已最终归档：34 个源码文件、82 个 registry 包版本与 checksum 对齐实际 app lock，145 项测试通过（3.90 秒）、两项 compile-fail 文档测试通过（2.51 秒），全目标严格 Clippy 通过（188 秒）。该 Linux 结果不覆盖 GTK app、manager 编译或运行；M2 的 14 项新增 Linux app 测试仍待完整环境执行。

精确旧提交 `8a896c2` 的 [CI 48886901618](https://github.com/YGHFv/LanVox/actions/runs/48886901618) 四 job 已结束：Android/Docker 成功，Windows 因 stop/rebind 之前的初始 PCM 前置断言失败，Linux 在 `production-provider.c:599` 节点身份六条件合取处以 EPROTO 拒绝，并出现预期 phase 不匹配。日志未区分六个失败位；APP_PROCESS_ID 仅是静态候选，不能确定为实际失败条件。该次 14 项映射回归、一次 dpkg 安装、两次严格安装检查、binder 的 449 个完整 tracked 源码身份及 source 七库/helper 五库身份检查已过，但 static12s 只启动一次、成功为零，BGRx/RGBx 未启动，没有取得正例正常 helper/provider wait 与 cleanup 资格。历史失败不回填成功。

native-noarm 的 44 路径组合属于另一候选，不在本次 56 路径组合内；其三秒真实 native step、零 dequeue/queue/copy counters、独立 provider filled 与原 Session/Owner wait 契约不能记为完整生产 parent 的 NoCredit 资格。voice 单文件前置修复也属另一候选，主控本地 core 149 项通过（44.50 秒），不改变旧精确 CI 的失败结论，不归入本次组合的验证身份。

P1–P4 均未完成。下一步须取得完整 Linux GTK/M2 编译和新增 14 项 app 测试、P1 实际正例与在途撤权/NoCredit/Stop 争用/runtime/wait-loss/ECHILD/data fault 必要矩阵，再完成 P2 原 portal cleanup 与媒体退休双门槛及真实 QUIC peer 接收资格。P3 X11 双端与真实包验收、P4 原生 Wayland/resize、设备和长期性能继续 pending。下文旧组合与历次“当前”段保留为历史记录，不能替代本段的当前验收边界。

## 历史组合（46bf34e，2026-12-12）：连续后端撤权资格与媒体退役候选

本轮基于 `46bf34e` 组合已审查的原清理证明、媒体退役凭据和独立 inflight-revoke 资格。前轮 `4bcbe98` 三平台成功，Linux 在安装校验通过后因 GTK 重复匿名 Application 注册而预热失败，provider 未启动；窄修复的新 CI 另行审计。原失败不回填成功，所有新组合 Linux 编译及安装后执行仍待精确提交验证。

inflight-revoke 用同一原 assembly 的已验证 partial frame、退出 Slot 后的有限屏障及原 CaptureGate.cancel，要求实际 ingress 接受提交为零和原清理链完成。它不覆盖 full-frame 最终提交竞态、native NoCredit 零 dequeue、Stop 争用或 runtime/ECHILD。媒体候选本地 core160/Tauri130及严格 lint 通过；app 消费入口仍限测试，实际 manager/commands/15fps 客户端接线继续推进。

本片在 `2b1802dc74f96c99525cb4ebaed85d629105e497` 上接入实际 control-disconnect 资格和 P2b 原生命周期清理证明。故障测试要求同一真实 helper、原 control receive 的 EOF、原 Owner wait/finalizer、Session 清理和 custody 回收；不通过手动取消制造故障结果。清理分类只读取原 operation 内保留的调用、资源阶段和身份，不能凭调用方传入的成功布尔值确认。详见 [原生命周期清理证明](LINUX-CLEANUP-PROOF.md)。

| 里程碑 | 本片实现 | 验收边界与下一步 |
| --- | --- | --- |
| P1 连续捕获 | 原 helper/有界像素通道已有；增加实际 control-disconnect 用例并保留三个正例 | 新组合源码的完整 Linux 编译、安装和运行仍待精确 CI；NoCredit、在途撤权、data 断连及运行时/等待争用矩阵仍待完成 |
| P2 清理与客户端 | 原 Request/Session/Child 的阶段、身份及有界因果 journal；原 operation 自读 Pending/OriginalLifecycleComplete/Unconfirmed | 原生命周期完成不等于媒体编码线程与发送任务已 join，也不等于当前 track 已退休；manager/backend commands 尚未接通 |
| P2 前端候选 | 本地已审查严格 DTO、串行控制器、系统选择入口与远端观看复用；十三组控制器用例和完整前端构建通过 | 候选尚未接入本片，三个 Linux commands 仍未实现/注册，不计为可用 Linux 发送客户端 |
| P3/P4 客户端验收 | 保留 X11 双端与实际包验收、原生 Wayland 和 resize 的实施顺序 | 真实桌面、长期性能与设备验证仍待执行；当前规划完成前不扩展 GitHub 参考项目研究 |

精确 `43d19c8` 的 CI 三个平台成功，Linux 在安装前的 Cargo 产物选择失败；安装和三个正例均未执行。`2b1802d` 已按真实 `staticlib/cdylib/rlib` 类型修复选择并保留路径、源码和安装字节检查，其后继 CI 结果需独立记录。主控本地通过组合源码 Windows 严格 Clippy；七个原模块的 Linux 库检查不覆盖 GTK/Session/Child 或测试目标。Linux 产品系统屏幕发送继续 disabled，P1–P4 均未据此宣告完成。以下各段为历史记录。

## 历史：P1 连续后端源码接入，实际资格未完成

在精确源码基线 `77a1d7cfce95479fa580c4d40baa6406252164c9` 上，主控已于隔离工作树集成 P1 原 Session/原票据/同一 owner 的连续后端、真实独立 native helper、LXCTv2/LXFP 及固定配置包装源码。`native-capture-helper` 是 opt-in 构建开关，不是产品开关；Linux 系统屏幕发送仍 disabled，manager/UI 尚未接通。组件与包装使用说明见 [LINUX.md](LINUX.md)，本轮未声称阶段24C或 Linux 客户端完成。

有限推进顺序是：P1 集中完成真实 native 链接、root-owned 包安装和原 Session/provider 正向及必要故障资格；通过后再推进 manager/UI 用户路径；P3 单独取得双端实际桌面、X11/Wayland 和设备验收。P1 正向 runner 三场景源码已接入、尚未运行。现有 helper58、transport11、ABI/header15、policy19 是有交叠的组件证据，不能替代全链路；旧精确 SHA 的 CI 和诊断图案也不为新源码补齐资格。以下旧“当前/最新”段保留为历史。

## 当前进展（2026-12-12）：1c11838 正常 raw 资格闭合；C8g 接入待新 CI

精确 `1c11838cf21deb69b907cce49b5f6f7e8732e266` 的 [CI 48773007001](https://github.com/YGHFv/LanVox/actions/runs/48773007001) 四 job 全部成功。43 项源码身份、全部旧门槛、vault 十次、source 八场景及 LVSC/LVSB 已独立核验；实际两个完整 BGRx 图案、source/helper wait0、held Close、原 Session 清理和库身份均通过。Debian 0.1.3/amd64 只读审计通过，SHA256 `cbe672c85686ad5ea1b799fb8fb413f358a94e2b9ebb8ee45926bff0392630bd`，未安装或启动。CI 只有精确未跟踪 `scripts/pipewire-qualification/__pycache__/`，原空状态 checker 失败保留并另行严格核查；没有跟踪源码修改。证据在本地 `.packaging/validation/1c11838/AUDIT.md`。

[C8g 原始票据与有界帧 IPC](LINUX-OWNED-FRAMES.md) 已接入 opt-in 源码，新增三个串行进程的 codec7/socket4/probe2 与原 capturer 双 RGBA 帧资格、50 项源码身份、独立收据。新 Linux 编译、严格 lint、C ABI、实际帧门槛及新包仍待新精确 SHA，不继承上述资格。Slot→raw 同步提交/ticket Drop 可阻塞；owner/runtime/ECHILD、撤权/格式/断连负矩阵仍未完成。

下一步先闭合 C8g 新 CI，再补独立 node mismatch 负例及真实故障矩阵，之后推进 Linux manager/UI 与其他客户端计划。Linux 产品系统发送继续禁用；Wayland、设备 D01–D12、长期性能和完整路线图仍未完成。下文旧“当前/最新”段为历史记录。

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


更新日期：2026-12-11。Windows/Android 已交付基线为 [`a4e6541`](https://github.com/YGHFv/LanVox/commit/a4e6541d3f022dcb6dd14eed012140835b78da09)，后续 Linux 切片按下文和台账的精确 SHA 单独判定。本文件替代旧文档中尚未执行的排期顺序；历史命令、失败、验收边界继续保存在 [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md)，架构目标保存在 [ARCHITECTURE.md](ARCHITECTURE.md)。

## 当前交付判断

## 当前状态（2026-12-11）：C8d2c 原生门槛通过；独立 Tauri 测试失败，无新包

`6d0dddd8544de01c5e35997b2b3dbf2840d46850` 的精确 [CI 48712663555](https://github.com/YGHFv/LanVox/actions/runs/48712663555) 四 job 全部成功；vault 十次、C2/C3/C4/C5、联合六案例、C8d1 真实生命周期/导入与 C8d2b 资源托管 12 案例及 Debian 只读审计均已闭合。该 SHA 的 Debian SHA256 为 `a9b65274909f7543b27b1cc2e70f2770fc16a0877108737faad2005ff706b47b`；未安装运行。此历史包和 CI 不覆盖后续 C8d2c。

当前集成 [C8d2c 实际 Session 运行时资源保留](LINUX-PORTAL-SESSION.md)。精确 SHA `b7c7dfc94df7327c5370806ce6acfa9679b0cd5a` 的 [CI 48718594581](https://github.com/YGHFv/LanVox/actions/runs/48718594581) 中，Linux 编译、严格 Tauri lint、容量门槛 `session-custody-capacity-complete:32` 及 `unpolled`、`acquisition`、`remote-ready`、`held-close` 四个实际 GTK/Session runtime 销毁案例成功，owned runner 确认回收。Tauri 测试为 174 passed / 1 failed / 8 ignored；唯一失败是独立 Android 投影策略测试对非阻塞提交结果的脆弱断言，与 C8d2c Session 门槛无关。Vault 因前置测试失败而 skipped，Debian 构建 skipped，本 SHA 无新包。测试断言现已按 `Ok(false)` 的合法调度结果使用新的一次性票据有界重试；Windows 本机定向十次、Tauri 全量 119 passed / 6 ignored、严格 Clippy、格式与 diff 通过，新 Linux SHA 仍待验证。证据位于 `.packaging/validation/b7c7dfc/`。容量测试不代表 32 个真实 GTK Sessions，public Tauri Busy-before-dispatch 动态覆盖仍缺失。

后续仍须将实际 portal 资源交给 child、在真实 wait 后保护异步 cleanup，再完成 native 初始化、SPA raw buffer、有界帧 IPC、manager/UI。Linux 系统屏幕发送继续禁用；Wayland、D01–D12 和长期性能目标未完成。当前切片未提供这些产品能力，也未获 C5/C8d 生产批准。

## 历史状态（2026-12-11）：deab787 FD 导入资格通过；C8d2b 待新 SHA 验证

精确 `deab78773e057b8e2da9cdb5789582505b9a33c6` 的 [CI 48705814520](https://github.com/YGHFv/LanVox/actions/runs/48705814520) 四 job 全部成功。Linux Tauri 174 passed / 6 ignored，vault 十次、C2/C3/C4、联合六案例和 C5 均通过。C8d2a 实际四案例有序标记、两组 parent-death 的真实 wait/reap/EOF、runner 和可执行文件身份均独立复核，13 个源码哈希与精确 Git blob 匹配。Debian 只读检查通过，SHA256 `0f85279bf10e1f625d857b80daca0d834b444246f3f0dc7178f4388ef58550fb`；未安装或启动。证据本地保存在 `.packaging/validation/deab787/`。

当前新增 [C8d2b 有界资源托管](LINUX-CHILD-ESCROW.md)，仅在诊断特性下复用实际子进程 Owner。固定内部回调允许一次性交接，真实全局 32 槽限制跨资源类型保留；实际等待失证报告 Unconfirmed。12 案例矩阵包含并发交接、未 poll 取消、真实 runtime 销毁及容量耗尽，Linux 编译和执行待新提交 CI。交接不证明异步清理完成，没有 portal/native 产品接入。

Linux 系统屏幕发送继续禁用。下一步仍须实际 portal 资源转移和 retained async cleanup，再完成 native 初始化、SPA raw buffer、有界帧 IPC、manager/UI；Wayland、D01–D12 与长期性能目标未完成。

## 历史状态（2026-12-11）：152900b 重启序号修复验证通过；C8d2a 待新 SHA 资格

精确 `152900b2197c95f39483138cbd37c608f240723d` 的 [CI 48697354656](https://github.com/YGHFv/LanVox/actions/runs/48697354656) 四 job 全部成功。Linux Tauri 为 174 passed / 6 ignored；vault 十次独立验证、C2/C3/C4、联合 GTK/portal 六用例与自有进程回收、C5 四诊断案例、C8d1 均实际通过。精确 Debian 包只读审计通过，SHA256 `e0b5414d5fa7dc903350d9d1dca39f23aac260d1087183583c60e81c32e64176`，未安装或启动。完整证据位于 `.packaging/validation/152900b/`；932 MB gate artifact 仅记录清单，C8d1 结论来自实际步骤和 stdout，未独立复核其中隐藏 JSON。

同一 ScreenShareManager 的共享重启现在保持转发 packetizer 序号连续，避免快速重启复用仍在恢复缓存中的序号；此范围不涵盖跨 manager 或 u16 环绕。当前新增 [C8d2a fresh-exec FD 资格](LINUX-CHILD-IMPORT.md) 复用 C8a 单次 FD parser 与 C8d1 creator/wait owner，提供四案例和收到能力后的 parent-death 门槛；代码与 runner 已集成，但 Linux 编译、真实执行及新 SHA CI/包证据尚待取得，不能继承 152900b 的结果。C5/C8d 均未获生产批准。

后续依次完成 portal retained async cleanup、native 初始化、SPA raw buffer adapter、有界帧 IPC、manager/UI，再单独执行 X11/Wayland 与真机验收。Linux 系统屏幕发送继续禁用，PipeWire 生产采集、Wayland、D01–D12 和长期性能目标仍未完成。

## 历史状态（2026-12-11）：0cb1724 NACK CI/包审计通过；重启序号连续修复待验证

精确 `0cb172445850098ab0efebea85b5ec29cbfcfce4` 的 [CI 48689404195](https://github.com/YGHFv/LanVox/actions/runs/48689404195) 四 job 全部成功。Linux 根测试/严格 lint、Tauri、十次独立 vault、C2/C3/C4、联合 GTK/portal 六条用例、C5 和 C8d1 诊断均执行通过。该 SHA 的 Debian 包只读审计通过，SHA256 为 `a6ebe2c306ac6e06d59d323e8df170a637f7bc21609deb96cdfce5b75585872b`；完整收据、四 job 日志、包清单和检查输出保存在 `.packaging/validation/0cb1724/`，未安装或启动。

有界视频 NACK 反馈闭环已获此 SHA 的 CI 证据：视频流 `2`、最多 64 项/1024 字节、完整单分片反馈、有界解码和入队成功后才提交 retry。后续审查确认同一 QUIC 连接上快速重启共享会重置 packet sequence，影响旧恢复缓存及接收跟踪；当前修复让持久 `ScreenShareManager` 保留转发 packetizer，并以两次 synthetic worker 启停检查连续序号及恢复 payload。修复已通过本机定向测试、Tauri 全量 119 passed/6 ignored、严格 all-target Clippy、两工作区格式、diff 检查和独立复审；新 SHA CI 尚待完成；范围仅为同一 manager 的重启连续性，不提供跨 manager、u16 环绕或线协议流代绑定保证。Linux 系统发送、PipeWire/Wayland、D01–D12 真机验收及长期性能目标仍未完成。

## 历史状态（2026-12-11）：f3736b8 的 C8d1 收据契约已定位，修复待新 SHA 验证

精确 `f3736b8d1c2a7ddf55dc269170c422ff8a95a8f4` 的 [CI 48660174056](https://github.com/YGHFv/LanVox/actions/runs/48660174056) 四 job 已结束：Docker、Android、Windows 成功；Linux 失败于 opt-in C8d1 runner 收据检查。Linux 根/legacy/Tauri、严格 lint、十次 vault、C2/C3/C4、联合 GTK/portal 和 C5 均已成功；C8d1 clippy/build/test-build 成功，实际生命周期矩阵 **1 passed**。parent-death receipt 记录 stage complete、passed、supervisor 与 worker 均已 wait/reap、无清理错误；它缺少上层要求的 `socket_eof` 字段，尽管实际 EOF 检查已成功。Debian 打包 skipped，没有本 SHA 的新包。

精确 `2a6f684` 的 CI `48649328688` 因三个新增 Rust 文件缺少末尾换行而在 Windows/Linux 格式门槛失败，C8d1 与后续 Linux 门槛均未执行；Android 构建另因 `Cargo.lock` 直接依赖条目漂移失败。后续已补齐换行，并将 `libc` 锁依赖从 `lanvox-core` 移到 `lanvox-desktop`；这两项已随 `f3736b8` 的 Windows/Android/Linux CI 验证通过。

本轮修复只在 parent-death helper 确认 `recv(1) == b""` 后记录 `socket_eof=true`，没有预置收据，也未改动 Rust owner、门槛或超时。Python AST、字段顺序与 diff 检查通过；Linux Cargo/fixture 新 SHA 重跑、四平台 CI 和精确 `.deb` 审查仍待执行。C8d1 保持 `production_approved:false`，不接入 PipeWire、GTK/portal capture、Wayland 或 Linux 屏幕发送。D01–D12 真机授权和长期性能目标仍未完成。

## 历史 2022e68（2026-12-11）：四 job 闭合；Linux strict lint 失败，无新包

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

历史 C4 基线：精确 `c904d87dd4dd8e74937443d86804ce4fe5540b7d` 的 [CI 48600005177](https://github.com/YGHFv/LanVox/actions/runs/48600005177) 已四 job 全结束且全部成功：Windows、Android 签名 APK/AAB、Docker、Linux。Linux 根工作区通过（core **150 passed / 0 failed**），根严格 lint、legacy（core **139 passed**）、可选 echo 通过；Tauri **128 passed / 5 ignored** 与严格 lint 通过，新增纯测试 `remote_fd_wire_shape_index_and_message_ownership` 明确 `ok`。十次独立 vault runner 各自新建 fixture，每份日志均有两个显式 native 测试通过；C2、C3 与新增 C4 `private_bus_owned_remote_fd_lifecycle` 各 **1 passed / 0 failed / 0 ignored**，runner 均确认自有进程回收。默认 ignored 项不计为原生执行；C4 单项测试内的矩阵不另虚增通过项数。

本轮精确 SHA 的 `.deb` 已下载并只读检查：`lan-vox` 版本 `0.1.3`、`amd64`，ELF x64 可执行文件、desktop 入口与三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与元数据一致，CI `ldd` 无缺失库。包 SHA256 为 `3c19e982612c80175bb5eef23ca4dcd838d80794264ef050c6d586a6441ffc16`，与 `SHA256SUMS` 一致；source-head 为本提交，source-status 为空。最终 receipt、完整 Linux 日志、逐份 gate 与包检查保存在 `.packaging/validation/c904d87/`，包在 `.packaging/archives/20261211-stage24c4-linux-c904d87/`，未安装或启动。

[C4 owned remote FD](LINUX-PORTAL-REMOTE.md) 已取得本 SHA 的 Linux 编译、严格 lint、纯解析与显式私有 bus 生命周期证据，覆盖本切片 FD 所有权合同。它未连接原生 PipeWire、未取得像素、未完成 GTK 父窗口监督集成或 native capture thread join。Linux 系统发送继续禁用，Wayland、D01–D12 与长期性能目标仍未完成。

该历史基线之后，C5 CI 诊断与 C6 只读 observer 已在 `e87edf0` 取得独立 Linux 证据，但同轮 Windows PTT 失败；详见顶部当前记录。后续 C7a/父窗口 dispatcher 仍待新精确 SHA 门槛。

历史基线（不含 C4）：精确 `6866ebf82984f30cca9e1ec66f0fde0c0688ebfe` 的 [CI 48595248730](https://github.com/YGHFv/LanVox/actions/runs/48595248730) 已四 job 全结束且全部成功：Windows、Android 签名 APK/AAB、Docker、Linux。Linux 根工作区测试通过，FEC 回归明确 `ok`，core **150 passed / 0 failed / 0 ignored**；根严格 lint、legacy、可选 echo、Tauri **127 passed / 4 ignored** 与严格 lint 均通过。十次独立 vault runner 各创建新 fixture，十份日志每份无服务与私有 keyring 两项 native 测试均显式通过；C2 私有 bus 与 C3 私有 Xvfb 各 **1 passed / 0 failed / 0 ignored**，runner 均确认自有进程回收。普通测试中的 ignored 项不计为原生门槛通过。

该历史 SHA 的 `.deb` 已独立下载并只读检查：`lan-vox` 版本 `0.1.3`、`amd64`，可执行 ELF x64、desktop 入口与三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与包元数据一致，CI `ldd` 无缺失库。包 SHA256 为 `f4593ead1824bb0734a2fd0bc764584eda821c043faf4df6dcdc0417c74171b2`，与 artifact `SHA256SUMS` 一致；source-head 与本提交一致。最终 receipt、完整日志、逐份 gate 日志和检查证据保存在本地 `.packaging/validation/6866ebf/`，包保存在 `.packaging/archives/20261211-stage24-linux-6866ebf/`；未安装或启动。这些历史结果与包哈希仅属于 `6866ebf`，不作为本轮 C4 的证据。

当前 C5/C6 Linux 证据、Windows 失败及下一 C7a/父窗口接口边界见顶部；历史基线不替代新切片门槛。

上一轮完整核验（历史记录）：`167f13d` 的 [CI 48589781785](https://github.com/YGHFv/LanVox/actions/runs/48589781785) 四 job 均结束，Windows/Android/Docker 成功，Linux 失败。根 core **149 passed / 1 failed**，失败为 FEC 用例的 no-FEC peer PLC 断言；审查发现它只等待另一 peer 的恢复事件，存在同步缺口；测试同步修正已通过本机定向十次、核心库全量 149 项及严格 Clippy/fmt，该轮结束时新 SHA Linux 仍待验证，不认定生产 FEC 有缺陷；后续结果见上方精确 SHA 记录。根严格 lint、legacy、可选 echo、Tauri **127 passed / 4 ignored** 及严格 lint、十次独立 vault、C2 私有 bus 和 C3 自有 Xvfb 均通过；后两项各 **1 passed / 0 ignored** 且进程回收确认。根失败仍阻止 `.deb`，没有该 SHA 新包。后续 C4 owned OpenPipeWireRemote 已在 `c904d87` 通过 Linux 编译/lint/纯测试与原生门槛；Linux 系统发送继续禁用，PipeWire、Wayland、D01–D12 与长期性能目标均未完成。

此前 `8138928` / CI48507818182 的 Windows/Android/Docker、Linux Tauri/strict lint、十次凭据资格与 C3 成功；C2 因私有 bus 拒收 unsolicited reply 失败并阻止打包。该历史失败保留，fixture 策略修复的原生成功仅归于上述 `167f13d`，不回填旧 SHA。下文历史待验证状态以最新精确 SHA 记录为准。

项目已具备 Windows/Android 主路径的源码闭环和自动构建基础，距离全部客户端及性能目标完成仍有明显缺口。优先把现有两端做成可重复验收的产品，再补齐 Linux/macOS，随后扩展硬件媒体和多人拓扑。不用测试数量估算产品完成百分比。

| 模块 | 当前实际实现 | 尚缺的交付证据或功能 |
| --- | --- | --- |
| 房间与服务端 | 账户登录、常驻房间、成员邀请/移除、公告、辅助节点管理、管理页面、header鉴权事件流、状态持久化 | 真实部署恢复、并发/长时间容量、备份恢复与升级演练；设备公钥账户绑定等架构目标未完成 |
| 组网与传输 | EasyTier用户态组网；认证成员同步；客户端间pinned QUIC；Docker LVSF v2认证packet relay及有限双栈候选回退 | 跨运营商/网络切换矩阵；Confirm后的地址迁移；认证不等于始终可达 |
| Tailscale | 桌面tsnet helper及有界UDP bridge | 真实Tailnet/DERP/ACL验收；Android原生helper尚未集成 |
| 语音 | RNNoise、Opus/IMA兼容协商、PLC、协商式Opus in-band FEC、有界混音、音量/mute/deafen、Windows全局PTT | 实际设备听感/延迟/路由；原生DTX、接收端损失驱动的FEC自适应尚未实现 |
| 共享伴音 | Windows进程树loopback、独立stereo GameAudio及显式授权、Android接收codec链接 | Windows↔Android实际播放、exclude范围、设备切换与统一音画调度 |
| Windows屏幕 | 严格窗口WGC CPU读回；显示器DXGI/GDI；软件H.264；GDI独立观看、JPEG/Canvas观看 | 真实窗口/DPI/HDR/多屏矩阵；NVENC/AMF/QSV、硬解和D3D渲染尚未实现 |
| Android屏幕 | MediaProjection、投影前台服务、ImageReader/JNI/RGBA、软件H.264/QUIC、独立共享UI、精确撤权与清理 | 系统picker、旋转/分屏/锁屏/OEM、物理双端画面及功耗；本地合成输入不代表手机采集已验 |
| 客户端体验 | 配置记忆/导入导出、独立观看/全屏/置顶、窄屏布局、Windows只读HUD、Windows/Android系统凭据库 | 完整设备交互矩阵、Linux/macOS平台能力；HTTP bearer仍由JS内存持有 |
| 软件AEC | 可选SpeexDSP真实C后端、最终输出参考环、重采样及处理worker；固定fixture已验证 | 默认特性关闭；真实设备为Unaligned并旁路，尚无设备延迟/漂移配对资格 |
| DeepFilterNet3 | 现有历史枚举对应轻量扩展器；上游源码/模型/许可已有本地审计 | 没有真实模型推理，不得用枚举名称或模型文件代替功能 |
| 视频质量控制 | 有界视频 NACK 反馈闭环、发送队列/QUIC压力接入编码目标、保守恢复；本机采集/音频时钟观测 | PLI、真正BWE/GCC、统一播放时钟、自适应视频冗余和弱网量化验收未完成 |
| 多人拓扑 | 实际发送策略为Mesh；规划器可给SuperNode/SFU建议 | SuperNode媒体转发、codec SFU、simulcast、自动切流未接通；packet relay不等于SFU |
| 其他平台 | Linux桌面CI/`.deb`基线、Secret Service后端、raw像素入口和portal请求协议层已实现 | `0cb1724` 四 job 与精确 deb 审核通过，C7a/C7c 联合原生矩阵及 C8 描述符/权限/生命周期前置门槛通过；Wayland 导出和 PipeWire 采集/发送待完成；macOS无完整CI/ScreenCaptureKit/Keychain，iOS尚无完整客户端 |

阶段23本机门槛：根workspace **602通过/6忽略**，Tauri **118通过/6忽略**，前端生产构建与Playwright **170通过**，Kotlin投影policy **15通过**，native包验证 **15类通过**，SDK36 Kotlin和最终ARM64实际链接通过。legacy、voice-only、game-only及全特性音频门槛独立通过；计数不重复累加。精确SHA的CI结果单独记录，不用历史SHA结果补齐新提交。

上述基线已普通推送，精确SHA的 [CI 48288673126](https://github.com/YGHFv/LanVox/actions/runs/48288673126) **全部成功**：Windows质量检查与安装包、签名Android ARM64 APK/AAB、Docker smoke及对应artifacts均完成。该结果属于`a4e6541`，包含前一提交`3c41064`；`3c41064`没有单独CI，不为其补造独立运行结果。此后的路线图文档变更不等同新的功能构建验收。

## 优先级与实施顺序

P0表示当前交付必须先收口；P1表示下一批产品功能；P2表示依赖基础能力或测量后的扩展。以下是实施队列，不是承诺所有平台在同一日期完成。每个切片独立审查、验证、归档、普通源码推送。

| 顺序 | 优先级 / 交付 | 实施边界与依赖 | 完成门槛 |
| --- | --- | --- | --- |
| 0 | P0 当前SHA与设备基线 | 核对Windows/Android/Docker CI和artifacts；整理Windows↔Android、Windows↔Windows可复用验收步骤；未获设备操作授权时继续源码工作 | 精确SHA各job结果；实际设备、系统版本、网络和失败现象独立记录，测试或构建成功不填写真机通过 |
| 1 | P1 阶段24A Linux构建基线 | Ubuntu22.04 x64、GTK/WebKitGTK4.1/ALSA依赖、锁文件、Tauri测试/lint、`.deb`打包及平台缺失能力提示；不同时引入portal/keyring | 真实Linux runner测试/lint/打包通过，核对ELF/依赖/desktop/icon/SHA；隔离桌面启动与设备测试另列 |
| 2 | P1 阶段24B Linux凭据 | 固定Secret Service槽，沿用串行写删和会话代门禁；缺失/锁定服务时使用内存会话 | 隔离D-Bus/keyring实际读写替换删除；取消写后删除顺序、损坏/重复记录/锁定回归；不访问用户现有凭据 |
| 3 | P1 阶段24C Linux屏幕发送 | 显式portal授权、保留Session/Request/OwnedFd、单PipeWire owner、CPU像素→现有H.264/QUIC；先支持明确的raw格式 | 原始operation/epoch、resize/撤权/实际join；真实codec/双端QUIC像素测试；Wayland/X11 portal分别实测 |
| 4 | P1 阶段25 Android Tailnet | 先比较受支持的Go库/JNI方案；独立进程/内嵌运行时所有权、私有认证IPC、前后台清理；保留EasyTier/Docker可用路径 | ARM64实际编译链接/打包；原操作停机及旧回调隔离；真实授权、Tailnet/DERP/ACL和切网验收 |
| 5 | P1 阶段26 macOS客户端 | 先macOS ARM64真实CI/测试/未签名测试包，再Keychain、TCC、ScreenCaptureKit和音频生命周期；签名公证单列 | 对应OS实际编译/包检查；用户授权采集→codec/QUIC→停止；钥匙串隔离测试；签名材料缺失不能阻止无签名源码门槛 |
| 6 | P1 质量反馈与弱网闭环 | 在已认证控制链路新增有界接收报告，区分语音/视频、连接/流代；在现有压力控制上渐进接入，不直接命名GCC | 丢包/乱序/限速/反馈迟到或缺失下仍优先语音；码率下降与恢复有量化证据；旧端兼容且资源有界 |
| 7 | P1 Windows媒体效率 | 分为原生接收呈现、硬解、单一硬编后端三个切片；先测CPU/拷贝/IPC成本再选择首个后端，不同时做三家GPU | 实际编码输出与解码像素、色彩/resize/设备丢失/停止门禁；与同分辨率软件基线对比；不可用时正确回退 |
| 8 | P2 音画调度 | 基于反馈和实际输出观察建立发送时钟映射/漂移估计；接收端有界调度、晚帧丢弃、重新锚定 | 长时间音画偏差与队列延迟可测；不能直接相减两台设备未校准时钟；没有伴音时不引入多余等待 |
| 9 | P2 音频增强 | AEC设备配对资格、DFN3真实推理、DTX/FEC自适应分别交付；不合为一次DSP替换 | AEC参考对齐/失配立即旁路；DFN3模型与三图真实执行/质量/CPU/延迟；DTX与序号、talkspurt、FEC历史兼容 |
| 10 | P2 多人媒体拓扑 | 先冻结转发信任模型和独立身份需求，再做单路包转发；之后SuperNode或服务端选路、自动切流、simulcast逐个实现 | 真实1推多收、节点退出/替换/拥塞/旧代门禁；带宽实测证明收益；自动切流不重复播放或恢复旧授权 |
| 11 | P2 账户与运维 | 原生HTTP凭据所有权、备份恢复/状态升级、管理可观测性、独立设备身份与应用层媒体E2EE分别设计 | JS不再持有bearer的真实调用链；取消/退出/重定向/错误体有界；恢复演练、协议兼容和密钥轮换证明 |
| 12 | P2 iOS及可选TUN/WFP | iOS依赖macOS/Xcode与平台授权；TUN/WFP依赖明确的游戏端口与撤销规则，保持默认用户态路径 | 真机及对应OS API证据；TUN安装/系统网络修改须独立授权，退出完整撤销；不能通过枚举占位声称支持 |

设备验收从顺序0开始贯穿所有后续阶段，不等到新功能全部写完才进行。设备不可用时保留明确待验收状态，继续不依赖设备的源码切片。Linux24A真实CI与`.deb`门槛已在`234453f`的CI48332953794通过。24B在`3a069c9`通过一次私有keyring门槛后，`0d3b2cc`的CI48386649896在十次独立资格验证的首次失败；已据匹配GNOME源码实现固定schema修复，后在`8138928`及`167f13d`各取得十次独立原生资格证据。[portal请求协议层](LINUX-PORTAL-REQUEST.md)已通过Linux编译、普通测试和严格lint，私有bus门槛已在`167f13d`显式通过，PipeWire系统发送仍未接入，见 [LINUX.md](LINUX.md) 和 [LINUX-VAULT.md](LINUX-VAULT.md)。

Stage24C1 [有界原始像素入口](LINUX-RAW-CAPTURE.md) 已落地，14项布局/票据/代际/管线回归已在Linux执行通过。新增raw→OpenH264→认证QUIC→远端实际像素及resize/撤权回归也在上述`0d3b2cc`默认和legacy core门槛通过。该入口尚未接入GTK、portal、PipeWire或Tauri发送路径，不代表阶段24C完成。

顺序0的固定用例、版本核对、性能测量口径和逐次记录模板见 [DEVICE-ACCEPTANCE.md](DEVICE-ACCEPTANCE.md)。当前矩阵全部待设备验收。恢复维护首先修复缓存清理对 Gradle wrapper 文件的路径遍历；`clean-build-cache.ps1 -CheckOnly` 可在不启动清理工具的情况下核对清理计划。

## 下一批三个实施单元

### 单元A：交付闭环与Linux24A

1. 保存阶段23提交/远端SHA、精确CI结果、源码补丁/哈希及成功和失败日志；清理可重建缓存。
2. 审查现有Linux草稿，加入独立CI job和`build-linux.sh`，冻结Ubuntu22.04 x64与`.deb`范围。文件范围优先为`.github/workflows/ci.yml`、新脚本和`docs/LINUX.md`；Rust修改只针对真实Linux编译失败。
3. 在真实runner跑两套workspace门槛、生产包校验；不把Docker服务端Linux通过记录当桌面成功。能力UI明确无portal、无keyring、无Windows全局PTT/HUD。
4. 固定Windows/Android回归清单：显式启动、拒绝/取消、应用/通知停止、离房重入、旋转resize、旧回调、网络中断；手机执行仍遵守现有只读边界。

### 单元B：Linux24B/24C完成用户路径

C7a retained join/父窗口 dispatcher 已取得 `9f124a7` Linux 门槛证据；C7c 六组 GTK/portal 联合门槛在精确 `123478e` 的 Linux CI 实际 **1 passed / 0 failed / 0 ignored**，带六个完成标记及自有进程回收确认。后继 `2022e68` 在 strict lint 前置失败，C7c 此轮为 skipped，不更新其执行结果。当前候选 C8c desktop 原始权限已在工作树集成并独立审查，下一精确 SHA 需完整 Linux 编译、lint、测试和原生门槛；原生 PipeWire 所有权方案仍独立，取得 FD 不代表真实帧或系统发送。

先凭据槽，再portal捕获，避免一次加入两套D-Bus生命周期。portal Session必须由原始操作保留到实际关闭；PipeWire借用buffer在回调内校验并复制，绝不把借用指针送到编码线程。复用已有core绑定、发送fence与codec，抽取通用RGBA入口需单独回归Android，不能直接改名复用Android专用模块。

### 单元C：现有两端的性能和弱网优化

先获得同一固定场景的CPU、内存、码率、队列、丢帧与呈现数据，再决定优先优化JPEG IPC、CPU转换还是编码。接收报告与控制政策分开交付；保留旧端协商、反馈缺失的保守行为、单调时钟与流代隔离。此单元可在Linux实机验收等待期间独立推进，不并行运行本地重型构建。

## 优化方案与测量方法

| 方向 | 具体改动候选 | 测量与退出条件 |
| --- | --- | --- |
| 视频CPU/内存 | 复用尺寸受检的RGBA/YUV缓冲，减少格式转换与JPEG/base64往返；先实现原生观看再验证硬解；保留latest-frame有界队列 | 固定720p30及1080p60合成/真实场景分别记录采集、转换、编码、IPC、解码、呈现p50/p95与CPU/RSS；必须有像素证据，不能仅看帧计数 |
| 语音优先与弱网 | 分离媒体类型统计；限制视频提交/重传的年龄与队列；报告按连接/流代授权并限频；反馈未知时不激进恢复 | 0/3/8%丢包、20ms抖动、50ms RTT及2Mbps突降的受控adapter实验；不修改宿主防火墙/网络；记录语音间断、有效视频帧与恢复时间 |
| Android资源 | 统计实际图像copy/encode耗时与丢弃；保留maxImages=2、单ticket和owner串行；仅在真实数据支持时调整15/30fps默认或引入MediaCodec | 竖横屏、resize、后台和锁屏的设备CPU/电量/温度/内存；启动服务不是首帧成功，编码成功不是远端显示 |
| 生命周期与恢复 | 精确撤权、终止原因、owner join/清理事实统一契约；只抽取已稳定的共同政策；设备切换采用prepare→替换→退休原资源 | 每次修复补有意义的交错回归；100次启停合成循环和退出端口释放；4小时设备运行另行验收，不能用循环次数替代 |
| AEC/DFN3 | AEC只有配对参考有效才提交处理结果；DFN3在worker内推理、固定模型校验、状态随授权代重置；保留RNNoise和旧扩展器 | 固定混合语音/噪声/双讲fixture、盲听与实时预算；记录算法/队列/设备延迟各自来源；当前stereo AEC离线门槛余量仅约0.058dB，先扩充信号矩阵再提升默认能力 |
| 可观测性 | 区分采集、首帧、IDR发布、认证连接、远端解码和实际呈现；诊断仅导出允许字段、schema与相对时间 | 无token/房票/用户内容；旧DTO/未知后端不崩溃；p95必须说明样本数、设备和测量窗口 |
| 构建与发布效率 | 两Rust workspace共用target；关闭本地增量/debug，阶段缓存清理；影响范围内验证后再做必要全量 | 本地Cargo jobs≤2、可用RAM≥4GiB/磁盘≥20GiB；归档源码/日志而非target；CI包只作artifact，不自动发Release |

架构原有“<50ms屏幕、<80ms语音、4小时内存增长<20MB、音画漂移<30ms、1推6看”继续作为目标，尚无完整设备证据。各优化先提交基线与测量方法，再报告改善幅度；达不到目标时记录结果及瓶颈，不移动阈值掩盖问题。

Linux 可选 CPU / RSS 前置工具见 [LINUX-PERFORMANCE.md](LINUX-PERFORMANCE.md)，已完成 18 项合成进程 fixture 回归。当前没有真实桌面采样，且不覆盖拷贝、IPC、编码、队列或连续 4 小时验收；不能据此选择性能优化或宣称目标达标。

## 参考项目与采用边界

以下为已核对的GitHub参考，使用固定提交审查API、生命周期或设计；不会整体搬入外部仓库或据其功能宣称LanVox已实现。

| 参考 | 固定版本 | 用途 / 必须审查的边界 |
| --- | --- | --- |
| [Tauri官方文档](https://github.com/tauri-apps/tauri-docs/tree/8c73094ea62c9075448905e672101bf50eae13ca) | `8c73094e` | Linux原生依赖、旧glibc打包基线；编译和运行资格分开 |
| [ashpd](https://github.com/bilelmoussaoui/ashpd/tree/a9b715eb09d7381fa94efbc9de0e24a76526ed02) / [portal协议](https://github.com/flatpak/xdg-desktop-portal/tree/68809391ea1b66937d932661449a9019ac2fb575) | `a9b715eb` / `68809391` | ScreenCast授权、Session关闭、PipeWire fd；示例返回fd/stream不代表已保留完整生产owner |
| [Secret Service Rust](https://github.com/open-source-cooperative/secret-service-rs/tree/f308f62e8507fc905dc94a845b6b338520c19c93) | `f308f62e` | Linux系统凭据；核对锁定/提示/超时及取消后的串行写删语义 |
| [Moonlight Qt](https://github.com/moonlight-stream/moonlight-qt/tree/cd84021db2e90466214fe25859ccdaca91dafc58) | `cd84021d` | 候选参考：原生呈现、解码器选择和会话恢复；进入媒体阶段前逐文件/license审查，当前仅固定参考版本 |
| [OBS Studio](https://github.com/obsproject/obs-studio/tree/d6101e1a8a38447f10eddc434c30f347ea827452) | `d6101e1a` | 候选参考：捕获、色彩与编码后端分离；当前未移植代码，不能照搬其依赖与许可 |
| [DeepFilterNet](https://github.com/Rikorose/DeepFilterNet/tree/978576aa8400552a4ce9730838c635aa30db5e61) | `v0.5.6 / 978576aa` | 真实libDF/DfTract三图和STFT状态；标准模型SHA256 `c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616`已本地审计，未推理。权重许可澄清见上游`7b14b895`；30ms算法延迟须进入产品预算 |

## 每个阶段的提交条件

完成一条可使用的功能路径，再验证实现和异常路径；保持源码、自动门槛、目标OS构建、设备验收四种事实独立。最多三个子代理只按明确文件边界实施，主控审查与串行验证。需要设备/签名/系统网络的步骤单独标明依赖，不用超时伪造清理确认，不改根目录或外部项目。

提交前明确列举文件、审查暂存内容、核对依赖/锁文件与许可证；源码/完整补丁/校验清单/必要日志只在本地归档，二进制、截图、配置和密钥不进Git。普通push后核对远端SHA及对应CI；未通过只记录失败和修复，不借用旧SHA成功。已完成阶段不因下轮源码变化自动继承全部验收。

Stage24C3 的 [GTK3 X11父窗口租约](LINUX-PORTAL-PARENT.md) 已在`8138928`及`167f13d`通过编译、严格lint与自有Xvfb显式门槛；Wayland仍不支持。固定schema的`82bb1a1`已送达main，但CI48501052643在更早core视频恢复等待失败，三项其他job成功，keyring和portal未运行。后续独立Linux门槛继续收集结果，任一失败均阻止打包；不以新源码取代待验收证据。
