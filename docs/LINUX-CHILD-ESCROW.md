# Linux 子进程资源托管资格（C8d2b）

本切片仅在 Linux `owner-lifecycle-fixture` 特性下编译，无产品调用者。它复用 C8d1 的实际 creator-thread/wait Owner，不引入新的子进程状态机、执行器或诊断程序，也不改变十秒诊断期限。Linux 系统屏幕发送保持禁用。新源码的 Linux 编译与运行仍须本提交对应 CI 独立验证。

`start` 在启动子进程前接管资源和真实全局容量许可，然后给实际 Owner 安装固定内部回调。只有这个回调可以标记交接可用；调用者不能提交布尔值、构造等待凭据或重放其它子进程的收据。观察者还要求 Owner 已发布 `Finished / ReturnedOk`，因此不会把刚进入回调当成完成。这里的 ReturnedOk 只表示托管交接发布成功，不表示资源本身已清理。

所有资源类型共享 32 个托管槽位。它独立于 C8d1 的子进程 Owner 容量，不能用更换泛型类型绕过。启动前的容量或 engine admission 失败返回原资源并撤销 authority；实际 spawn 失败由原 Owner 记录无子进程，再允许交接。

`CleanupObserver::try_take` 在锁内只交接一次，并立即释放该槽位许可。多个观察者竞争时，只有一个获得资源，其余得到 AlreadyTaken。交接后，调用者负责资源后续生命期和清理；空槽位不再保护资源，也不证明异步清理、运行时销毁安全或 GTK 释放完成。

取消 guard 在 future 第一次 poll 前构造，只持有原 authority。丢弃它会同步撤权，实际 Owner 的独立线程随后停止并等待子进程；guard 不持有资源或成功发送端。未 poll 的 stop future 被丢弃也经实际 ChildControl 请求停止。子进程实际等待、托管交接与最终资源清理是不同事实。

若实际 wait 失败或观察通道失去终结凭据，状态为 Unconfirmed，禁止交接。原 engine 可以永久保留 keepalive，因此不能依赖槽位 Drop 来识别这种情况。最后一个清理观察者消失时，尚未交接的资源及其真实许可保留至进程退出；即使子进程已回收，也不能将丢失清理责任报告为成功。这是有界诊断隔离，耗尽容量后拒绝新启动，不提供生产恢复服务。

独立 serial 矩阵复用原 lifecycle fixture。它验证 admission 返回、实际退出和 spawn 失败、未 poll 的 stop、真实 Tokio runtime 在首次 poll 前和 pending 时销毁、Owner panic 回收、观察者丢失、实际 ECHILD 与跨资源类型容量耗尽。Drop 见证和 socket EOF 与实际 wait 收据分别核对。runner 使用单独测试进程隔离永久保留的诊断资源，检查精确一项测试通过及有序案例标记，保留原 C8d1 与 C8d2a 全部门槛。

后续 portal 适配必须把实际 ParentLease、OwnedPortalRemote 和 dedicated Connection 从原 Session 私有异步 Owner 中转出；托管公开 OwnedPortalSession 句柄不能保护这些资源。还须单独解决交接后的 retained async cleanup、运行时退出和原 GTK dispatcher 确认。Portal actor 的自主 Close、provider 失效和窗口物理销毁不受本托管原语排序保证。PipeWire 初始化、SPA buffer、有界帧 IPC、manager/UI、Wayland 与真机验收均未完成。
