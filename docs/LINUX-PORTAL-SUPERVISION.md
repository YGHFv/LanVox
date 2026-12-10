# Linux parent / portal 撤销观察接口

Stage24C6 增加原 acquisition 的只读观察能力，为后续 supervisor 提供状态通知。C7a 进一步提供[保留清理任务与真实 join 回执](LINUX-PORTAL-JOIN.md)，父窗口也抽出保留原 Tauri 窗口的私有调度接口。GTK 父窗口、portal FD 和原生 PipeWire worker 尚未合并为产品采集会话；Linux 系统屏幕发送继续禁用。

## 父窗口授权观察

`ParentLease::authorization` 只接受该 lease 当前有效的精确 ParentIdentifier。不可伪造的内部 identifier 同时包含操作代与 surface generation；字符串副本不构成持续授权。返回的 `ParentAuthorization` 可 Clone，但只能检查 `is_current` 或等待 `invalidated`，不能获取、取消、释放 GTK，也不能恢复已撤销的授权。

观察者持有 Control 和精确 identifier，保留现有有界 operation permit，不持有 GTK/GDK 对象或原窗口 dispatcher。后续 native owner 必须同时保留真正的 ParentLease；仅保留观察者不能延长父窗口的有效期。最后一个观察者释放前，该 permit 仍计入容量限制。

`invalidated` 先订阅通知，再检查权威状态，避免撤销发生于首次 poll 前或订阅与检查间时遗漏。GTK unmap/unrealize/destroy 仍在现有 Control 中同步撤权，通知只用于驱动后续清理。观察 future 未 poll 即丢弃、Pending 后丢弃或观察者 Drop 均不取消 acquisition；这与原 `await_parent` 获取 future 的取消守卫有意不同。

## Portal 状态观察

`OwnedScreenCast::observe` 与 `OwnedPortalRemote::observe` 返回原操作的 `PortalObservation`。它不提供 FD、cancel 或 JoinHandle；状态仍来自原 Shared，通知只用 watch<()> 合并变更，避免复制或排队资源。

调用方先取得 observer，再读取 `status`；Pending/Ready 期间可等待 `changed`，每次唤醒后重读状态。Ready 发布、actor 撤销和显式 cancel 都发出通知。读取 watch 不保留读 guard 进入 Shared，避免反向锁顺序。终止状态是粘性的，后续 cancel 不覆盖原 SessionClosed/OwnerChanged 原因。

新订阅到已经 Ended 的操作必须先检查状态，不能直接等下一次变化。observer 自己保留包含 sender 的 Shared，所以 channel 关闭不能作为 actor panic 或 join 的证明。完整 supervisor 仍需独立保留并监督 actor/worker 的实际完成结果。

观察者只延长 Shared 状态的生命期；正常撤销/清理仍立即取出并丢弃未领取 FD，已转交的 FD 仍由原 recipient 负责停止与释放。保留 observer 不赋予资源使用权，也不把 portal Ready 变成 native CaptureReady。

## 验证与证据边界

新增纯回归覆盖精确父窗口 acquisition、首次 poll 前失效、真实通知唤醒、观察 future/handle Drop 不取消、原 owner Drop 同步撤销并唤醒已注册观察者。现有 C3 私有 Xvfb 用例增加实际 GTK unmap 前 Pending、unmap 后立即失效/Ready，以及保留观察者期间 native registry 已释放的断言。

C4 私有 bus 生命周期用例在 provider 暂停 Open 时先注册 Pending 观察，再放行并消费 Ready 通知；撤销前重新注册 Pending，确保旧 Ready 版本无法掩盖缺失的 Ended 通知。Closed 与 owner 替换必须在显式 cancel/stop 前给出通知；observer 保留到 socketpair EOF 和 actor cleanup 之后，验证正常清理不会被观察者延长。

本机从实际草稿提取 Control、获取等待、父窗口 observer 和实际纯测试，通过 rustc `-D warnings` 与 **15 passed / 0 failed / 0 ignored**。此 probe 没有 GTK，也没有替代完整 Linux 编译、严格 lint、C3/C4 原生测试。首次 probe 提取界限误含 NativeEntry 导致缺少 GTK 编译错误，纠正提取界限后通过；生产接口没有为 probe 增加 stub。后续精确 `e87edf0` 的 Linux CI 已通过 Tauri **132 passed / 5 ignored**、严格 lint，以及分别显式执行的 C3/C4 原生门槛；包含上述 C6 观察断言。同轮 Windows 因独立 PTT 测试失败，完整收据见[实施台账](IMPLEMENTATION-PLAN.md)。精确 `9f124a7` 的 CI 进一步通过 Tauri **144 passed / 0 failed / 5 ignored**、严格 lint 与独立 C3/C4 门槛，新增 C7a 清理回执和调度接口已取得对应纯测试及原生证据；该轮四 job 和精确包只读审核全部通过。

## 后续 supervisor 合同

当前父窗口调度接口只在模块内部接收 Acquire/Release 命令，生产闭包始终捕获原 WebviewWindow，并通过原 run_on_main_thread 调度；Acquire 仍读取原窗口的 gtk_window，Release 使用精确操作 id。没有按标题重新查找窗口，也没有跨线程传递 GTK 对象。现有容量、撤权、取消守卫与隔离规则保持不变。

本机实际 ParentLease/Control/调度/观察源码和纯测试以 rustc `-D warnings` 通过 **18 passed / 0 failed / 0 ignored**。新增 C3 扩展用有界双命令邮箱控制真实 GTK acquire/release，验证派发前 Pending、实际释放前保留 registry，以及取消后迟到 Acquire 无法发布。它已随精确 `9f124a7` 的 C3 enclosing test 实际执行 **1 passed / 0 failed / 0 ignored**，自有进程全部回收；这不验证 Tauri 调度器自身。后续 [C7c 联合会话](LINUX-PORTAL-SESSION.md) 已集成生产 owner 和六条组合测试；新精确 SHA 的 Linux 编译和原生联合门槛仍待执行。

C7c 的单个 retained owner 已持有原 ParentLease、专用 connection、portal actor 和完整 OwnedPortalRemote，取消先关闭联合授权，再 await 原 portal actor join、关闭 connection，最后等待 GTK owner-thread release。它尚未持有 native worker 或接通 C1 frame admission；未来集成须把原始撤权同步传入最终帧门禁，不能依赖异步镜像状态。正常 supervisor 发起的清理可约束先停止 native worker；现有 C2 actor 在 Closed/OwnerChanged 时自主清理，不能承诺所有 portal Close 都晚于未来 native join。实际窗口失效仍可独立先释放本机对象。

正常 composite 取消不能为了发信号提前调用 ParentLease::revoke，因为它会立即派发父窗口引用释放；应先关 composite gate，保留 parent owner 至清理末尾。父窗口实际失效则立即撤销且不得延迟。公共 stop 等待被取消也必须留下 retained cleanup owner，不能把被丢弃的 JoinHandle 当成已完成清理。

结果应分别保留 native_joined、portal CleanupOutcome 和 parent ReleaseOutcome，Unconfirmed 继续维持既有隔离。Wayland export、PipeWire buffer/format/target、raw ingress、编码/QUIC、客户端 UI、D01–D12 和长期性能均仍待完成。
