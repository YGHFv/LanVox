# Linux portal remote FD 边界（Stage24C4 前置切片）

C4 已在精确提交 `c904d87` 的 [CI48600005177](https://github.com/YGHFv/LanVox/actions/runs/48600005177) 完成 Linux 编译、严格 lint 和原生门槛，四个 job 全部成功。`OpenPipeWireRemote` 用原专用 connection、原 unique owner 和同一 session 获取一个 owned FD；该 FD 尚未连接到 PipeWire，不能说明已经拿到像素或支持系统屏幕发送。

## 取得与转交

C7a 新增[保留原 owner 的失败转交与清理回执](LINUX-PORTAL-JOIN.md)。`try_into_remote_retained` 失败返回原 owner，`retained_stop` 同步撤销并保留等待真实 actor join 的任务，允许通过克隆回执重新等待。原接口保持兼容。C7a 新源码及 C4 第六组矩阵仍待新精确 SHA 原生验证；此前 C6 观察通知已经在 `e87edf0` 的 Linux C4 门槛执行，完整结果见[实施台账](IMPLEMENTATION-PLAN.md)。

原 `start` 继续在 Start 成功后发布描述信息。显式 `start_remote` 则保持 Pending，直到普通 Open 方法成功、返回值检查完成且未撤权。Open 不创建 Request，不产生 handle_token，也不等待 Response；Start 的请求路径与响应状态继续保留，清理仍关闭原请求和原会话。

方法回复沿用 sender、serial、destination 与 64 KiB 应用正文检查。成功 FD 回复要求精确 `h` 签名、四字节 body、声明和实际 ancillary FD 各一个，再校验 body 并只解码一次。zbus 的 owned FD 解码会进行可能失败的复制，转为标准库 OwnedFd 只移动；不能称为从 SCM_RIGHTS 到应用零复制。Message/Body 在发布前释放，但外部 observer 或 Message 副本仍可能延长原 ancillary 引用寿命。

共享状态只保留一个未领取资源槽，绑定原 operation 和 stream。`try_into_remote(self)` 消费句柄，锁内复查 Ready、撤权、操作与描述信息，一次移出 FD 和完整会话租约。Pending 或其它失败也会消费并取消该句柄，调用者应先观察状态。FD 不进入可复制的 PortalStatus，包装器不可 Clone，也不提供裸 FD 逃逸接口。

## 取消与清理

取消、Closed、owner 替换或断连撤销原租约并丢弃未领取资源。Open 在途取消继续保留原 method task；迟到回复直接释放，不为了发布再解码 FD。发布前再次排空已排队的失效事件，锁内复查取消并安装资源；这只是本地线性化边界，不保证未来没有新的 Closed。

转交成功后 FD 属于接收者，actor 无法直接关闭它。包装器的 cancel、Drop 和 stop_and_wait 先释放本地 FD，再取消会话；未来 native owner 必须消费完整包装器、观察租约撤销并完成本机资源停止与线程 join。当前 portal 的 stop_and_wait 只确认本地 portal actor join，不能冒充 PipeWire 线程退出；Drop 本身不等待 join。

## 验证范围

已加入普通纯解析回归和独立 ignored `private_bus_owned_remote_fd_lifecycle`，以及 `scripts/test-linux-portal-request.sh --remote-fd` 对应 runner/CI 门槛；上述精确提交的原生用例实际执行 **1 passed / 0 ignored**，自有进程回收通过。该模式沿用 C2 的自有 0700 HOME/XDG、无 activation 私有 bus、进程归属与回收门槛。测试只传递 fixture 自有 Unix socketpair，不连接用户 portal 或 PipeWire；用实际字节交换和有界 EOF 检查所有权，不用 fd 整数或 shutdown 代替释放证据。

纯解析测试覆盖合法 `h`、不同签名、错误 index、尾随正文，以及精确 `h` 携带零个或两个 ancillary FD。安全 `Message::from_parts` 使用标准库 `OwnedFd` 向量；两个 FD 的样本先通过 body 校验，再由适配器的单 FD 限制拒绝。缺失传入 FD 则单独标为依赖库拒绝，不能声称此样本到达适配器或穿过私有 bus。

原生测试分五组覆盖成功及未领取资源、取消/drop/转交、foreign 同 serial FD/Error、Open 完成后发布前的排队 Closed，以及方法错误、错误正文、超时与断连。foreign 场景通过已转交的真正 socket 双向交换指定 token，随后要求相应 peer EOF；fixture 的 outgoing Message、接收 observer 和 Body 引用先释放，避免自身保留引用造成假泄漏。

精确 Closed 用例先调用真实 `Owner::open_remote` 完成普通方法回复、信封检查和 FD 解析，再在测试调用栈上暂不驱动 owner。Closed 发送前，同一 connection 的同一 match rule 注册了两个 receiver；锁定 zbus 实现使它们共享广播队列。第二 receiver 收到 Closed 只证明该事件也在 owner 队列内，此时明确断言仍 Pending 且未处理 session_closed。随后调用生产路径实际使用的同步 `publish_ready`，要求其 drain 处理 Closed、返回 SessionClosed、保留 Ended 原因且资源槽为空，并在连接关闭前看到 FD peer EOF。没有生产测试暂停钩子，也没有把一般 ingress 收包当作 owner 已处理。

上述边界用例提供已知 session，单独驱动真实 Open 和发布函数；它不在该用例中重跑完整 Create/Select/Start/cleanup，也不证明所有线程交错或远端 Close 确认。完整 `start_remote` 生命周期由其它组分别覆盖。源码审查已纠正 `from_parts` 与 `zbus::OwnedFd` 同名类型误判；本机两工作区格式、actionlint、脚本语法和三种模式各八项隔离守卫通过，互斥模式拒绝通过；这些本机检查未启动 bus、Cargo 原生测试或 PipeWire。后续精确 `c904d87` Linux CI 已通过 Tauri **128 passed / 5 ignored**、严格 lint，以及独立显式执行的 C4 原生门槛；普通 suite 的 ignored 不计作原生通过。

原 C2 默认生命周期、C3 私有 Xvfb、凭据库十次独立验证与目标 OS compile/lint 均继续作为独立门槛。任何失败阻止打包。精确 `c904d87` 的凭据库十次各 2 项原生测试、C2/C3 各 **1 passed / 0 ignored** 均通过并完成归属清理。该提交的新 `.deb` 已只读核验，SHA256 为 `3c19e982612c80175bb5eef23ca4dcd838d80794264ef050c6d586a6441ffc16`，没有安装或启动。

本轮新增的 C6 `PortalObservation` 提供只读状态与变更通知，见 [撤销观察接口](LINUX-PORTAL-SUPERVISION.md)。这些通知断言已在精确 `e87edf0` 的独立 Linux C4 门槛执行；同轮 Windows PTT 失败及后继结果见[实施台账](IMPLEMENTATION-PLAN.md)，不将 C4 历史成功继承给新切片。C5 [PipeWire 所有权诊断](LINUX-PIPEWIRE-QUALIFICATION.md) 同样单独验证，不构成生产采集或 FD 适配器批准。

精确 `9f124a7` 的四 job、Linux 严格 lint、Tauri **144 passed / 0 failed / 5 ignored** 与精确包只读审核均通过。该版本 C4 enclosing test 显式 **1 passed / 0 failed / 0 ignored**，已扩为六组；新增 retained join 组验证失败转交保留原 owner、实际 FD EOF、阻塞真实 Close 时取消等待后回执仍保留，以及放行后真实 join，详见[清理回执](LINUX-PORTAL-JOIN.md)。内部组数不虚增原生测试通过数。

## 后续边界

[C7c 联合会话](LINUX-PORTAL-SESSION.md) 已将原 GTK 父窗口租约、专用 connection 与 portal/remote 所有权纳入内部 supervisor；`54ca0c5` 联合矩阵因 GTK Application 重复注册失败后，`123478e` 已实际通过修复后的六案例联合门槛与自有进程回收，独立 C3/C4 同样通过；根/legacy 另有失败，未生成新包。Wayland export 未实现。PipeWire 单线程 owner、target/format 资格、SPA buffer 校验和回调内复制、resize epoch、raw ingress、编码/QUIC 与 UI 发送链路仍需继续实施。D01–D12、真实授权界面和长期性能均没有被本切片替代。
