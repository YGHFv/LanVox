# Linux portal 清理完成回执

Stage24C7a 增加内部保留清理任务和可重新等待的完成回执。它解决调用者取消等待后无法重新确认 portal actor 是否完成的问题；不连接 PipeWire、不取得像素，也不启用 Linux 系统屏幕发送。

## 转交失败与原所有权

`try_into_remote_retained(self)` 成功时交出完整 OwnedPortalRemote，失败时返回 `(原 OwnedScreenCast, PortalError)`。调用者在 Cancelled、SessionClosed、OwnerChanged 或 Pending 分支仍能保留原 actor 的 JoinHandle，并主动完成清理。既有 `try_into_remote` 保持原先失败即取消并消费句柄的合同。

## 同步撤销与异步清理

两个 owner 的 `retained_stop(self)` 要求当前 Tokio runtime 仍在运行。函数返回前同步撤销；OwnedPortalRemote 同时释放自身持有的 FD。随后把等待原 portal actor 的实际 future 交给 RetainedTask。调用者可保留或克隆返回的观察句柄，取消一次 wait 后继续等待同一结果；克隆只复制 watch receiver，不复制 owner、FD、worker 或 abort 能力。

RetainedTask 的 reaper 实际 await worker JoinHandle 后才写入单槽结果。丢弃公开句柄或 wait future 不会取消 worker；runtime 或进程终止则无法承诺进程内清理。reaper 自己的任务句柄交由 runtime 保持，这不被记作 worker join 证据。

回执分别表达：

- `Ok(PortalJoinOutcome::Joined(CleanupOutcome))`：原 portal actor 已被 join；四项原有清理字段仍各自判定，不将 join 等同远端会话关闭成功。
- `Ok(PortalJoinOutcome::ActorFailed)`：原 portal JoinHandle 返回 JoinError，未确认正常清理。
- `Err(WorkerFailure)`：清理 worker 或结果发布者异常；不伪造 portal 清理事实。

已观察到的 SessionClosed/OwnerChanged 等终态继续保持，不因后续显式停止改写为 Cancelled。旧 stop_and_wait 接口为兼容保留；需要可取消等待和明确错误结果的 supervisor 使用 retained_stop。

## 终结通知与 join

ActorCompletion 的唯一 sender 归原 actor 包装 future 持有。正常返回、受控锁外 panic 或首次 poll 前 abort 都会关闭它。通知只表示 actor 正在或已经终结，可能早于实际 join；调用方仍须等待清理回执。PortalObservation 的状态 sender 保持原合同，不能凭其关闭判断 actor 完成。

这不是任意 panic 的恢复机制。既有 Shared/Control 锁中 panic 可能导致 poisoning，部分取消和 Drop 路径仍会 panic；双重 panic 或进程终止不在本切片可确认清理范围内。受控异常测试在锁外触发，只证明该条件下的观察与真实 JoinError 映射。

## 验证范围

本机编译实际 RetainedTask 源码和实际六项测试，rustc 1.92 `-D warnings` 通过，**6 passed / 0 failed / 0 ignored**。覆盖取消等待、公开句柄全部释放、克隆回执继续等待、受控 worker panic、终态送达后 sender 关闭，以及无终态 sender 关闭。通道合成样本只验证 snapshot 语义，不冒充真实 join。

普通 portal 测试扩展真实 actor 包装器、首次 poll 前 abort、Pending 转交失败返回原 owner；受控锁外 actor panic 必须经实际 `OwnedScreenCast.retained_stop().wait()` 返回 ActorFailed。

现有 C4 私有总线原生用例新增第六组：实际取得 remote FD 后分别取消、Closed、owner 替换，要求失败转交保留原 owner、明确回执和 peer EOF；成功转交后阻塞真实 Close 方法，丢弃 Pending wait 与原回执仍不结束清理，克隆回执保持 Pending，FD peer 先 EOF，放行 Close 后才取得实际 join 回执。测试不通过 fixture shutdown 制造 EOF。

精确 `9f124a7` 的 [CI 48609287735](https://github.com/YGHFv/LanVox/actions/runs/48609287735) 已通过 Linux 编译、严格 lint 与 Tauri **144 passed / 0 failed / 5 ignored**。其中包含六项 RetainedTask、三项 portal actor 和三项 parent dispatcher 新增纯测试；独立显式 C4 门槛 **1 passed / 0 failed / 0 ignored**，其第六组实际覆盖上述 retained join 矩阵，自有进程全部回收。内部矩阵不额外计入 enclosing test 数。四平台 job 和精确 `.deb` 只读核验均通过，详见[实施台账](IMPLEMENTATION-PLAN.md)。这些证据仍不替代真实 PipeWire 或屏幕采集验收。

后续 [C7c 联合会话](LINUX-PORTAL-SESSION.md) 已使用 retained_stop 保留真实 portal join，并提供独立的联合清理回执。它把 connection close 和 parent release 与 portal 结果分开记录；`54ca0c5` 的联合测试因 GTK Application 重复注册失败；共享一次注册的 fixture 修复已在 `123478e` 实际通过联合原生门槛，六个案例完成及自有进程回收均核验。同轮普通 Tauri 150 项与独立 C4 通过，根/legacy 另有视频恢复等待失败，未生成新包。
