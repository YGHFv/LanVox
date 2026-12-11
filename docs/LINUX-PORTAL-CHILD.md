# Linux portal 资源到诊断子进程的交接

C8d2d 将实际 `OwnedPortalSession` 的原始 parent、portal remote、专用 connection 和 Session 准入交给既有 child escrow，再在真实 child wait 后执行原有异步清理。它仅在 `test + fd-import-fixture` 下提供内部诊断调用者；产品没有新增命令、helper、UI 或发送能力。当前源码已集成，Linux 编译、严格 lint、五案例原生矩阵与新精确 SHA CI/包仍待验证，不能继承 `b89c240` 的结果。Linux 系统屏幕发送继续禁用。

## 资源与完成事实

原 Session acquisition 在真实 RemoteReady 处拆分，普通路径继续等待原 parent/portal 撤销，诊断路径将完整资源放入私有 `PortalChildBundle`。两条路径共用同一获取算法和 `SessionResources::cleanup`。SessionCustody 与 bundle 持有同一个 `Arc<SessionPermit>`，只占一个实际准入名额；观察者不持有准入。bundle 被隔离时，即使外层工作已经返回，额度也不会提前释放。

一次性 ticket 只持有原 remote 的私有身份和 correlation，不持有 FD。具体 escrow 操作在 Slot 锁下复核实际 Running、共同 authority 和原 parent/portal 状态，随后只执行一次非阻塞 ancillary send。原 FD 始终留在 bundle；发送仅证明内核已排队另一份引用。锁内没有 await、child wait 或通用回调；撤权可能与 send 竞争，已排队引用不能被撤回。

inline startup 复用既有 ARMED parser，只有原始 EAGAIN 表示 Pending；超时、EOF、错误记录或额外描述符均终止。它不启动另一个任务或阻塞 worker。任何终止先撤权并请求实际 child owner 停止；只有既有 finalizer 根据真实 wait 发布 Available 后，才可一次性取回 bundle 并直接 await 原清理。返回的 `ChildCleanup` 将 startup、child wait 和可选 SessionCleanup 分开；`cleanup: None` 不代表成功。`CustodyState::Completed` 只表示外层 future 返回。

ECHILD/观察者失证不允许 take，真实资源和额度留在隔离 Slot。runtime 销毁则由外层 SessionCustody 先撤权，再保留实际 Pending future 与额度。实际 take 后的异步清理仍位于同一个受保护 future，未另起清理任务。任意 panic 栈展开、portal actor 自主结束、GTK surface 销毁和 provider 变化仍有既有边界；不承诺新 runtime 能恢复旧任务。

## 原生门槛

`scripts/test-linux-owner-lifecycle.sh --fd-import --portal-child` 复用本轮编译的 library test 和 helper 的精确路径、哈希，并在独立私有 bus/Xvfb 中顺序执行五个案例：

| 案例 | 必须观察的事实 |
| --- | --- |
| explicit-stop | 原 portal 返回的 capability 在 helper 中写出 CAP；实际 child wait 后才开始 held Close；portal join 后才释放 parent |
| spawn-rollback | 缺失可执行文件产生真实 no-child receipt；原资源沿同一清理路径结束 |
| runtime-before-take | runtime 消失先撤权；独立 OS owner 实际 wait；原 FD、parent 与额度仍被保留，无成功清理回执 |
| runtime-after-take | 实际 child wait 后在 held Close 销毁 runtime；剩余异步清理资源与额度保留，无成功清理回执 |
| ambiguous-wait | 既有 test-only exact-child competing wait 使真实 try_wait 返回 ECHILD；不重试信号、不 take、无 Session.Close/parent release，原 FD 与额度保留 |

最后一例使用既有 `exchange` helper 的 CAP/ACK 结束子进程，故障注入中的阻塞 wait 不受正常 Plan deadline 循环控制。它只针对本测试创建的确切 child，不枚举或等待外部 PID。fixture 最后的显式 GTK/runtime 拆除不算产品 cleanup。runner 只有在五个有序标记、单个实际 passing test、可执行文件身份复核与自有进程回收均成立后才发布收据。

以上均为待验证合同；静态检查、Windows cfg 编译和历史 Linux 成功不替代这五项原生执行。原有 vault、portal、parent、combined、custody、PipeWire 诊断及 escrow/import/parent-death 门槛仍独立执行。默认产品包不得包含 fixture 二进制。

本切片不批准生产 helper 身份/loader/config 信任、长期资源预算、native `connect_fd`、SPA buffer、真实像素、有界帧 IPC、manager/UI、Wayland、D01–D12 或长期性能目标。后续仍需逐段落实这些功能与设备证据。
