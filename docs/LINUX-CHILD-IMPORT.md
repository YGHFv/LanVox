# Linux fresh-exec 单 FD 资格（C8d2a）

本切片是 native-free、显式 opt-in 诊断。精确 deab787 的 CI 48705814520 已通过 Linux 编译、严格 lint、四案例矩阵和两组 parent-death 收据核验，四平台 job 与 Debian 只读审计全部完成。默认产品构建不包含诊断程序；Linux 系统屏幕发送继续禁用，production_approved 保持 false。当前已闭合基线与历史记录见 [路线图](PROJECT-ROADMAP.md)，后续托管原语见 [C8d2b](LINUX-CHILD-ESCROW.md)。

`fd-import-fixture` 特性包含 `owner-lifecycle-fixture`，显式注册 `lanvox-fd-import-fixture`。它复用实际 C8a parser 和 C8d1 creator-thread/wait owner，不复制解析器或生命周期状态机，不增加依赖。工厂接收端消费为 Stdio，fresh executable 唯一接管 fd0；检查 connected AF_UNIX/SEQPACKET、非阻塞和 PASSCRED 关闭后恢复 CLOEXEC。形状检查不构成 launcher 授权，只适用于受信私有 launcher；PID、operation 和 epoch 仅用于关联。

子进程先注册 PDEATHSIG、核对 parent、设置独立 alarm，然后发送八字节 `LVREADY1`。父端验证 marker 精确长度、无可见 ancillary 和无截断，才单次发送原 C8a 32 字节记录与一个 OwnedFd。send 的成功只证明排队；receive 前做有界 poll，然后消费 parser 一次，不重试 EAGAIN、不重发 rights。旧 C8d1 五字节 `ARMED` 协议不变。

新精确矩阵包含以下四案例，每项只有在实际 wait、finalizer ReturnedOk 和资源 EOF 都确认后才输出完成标记：

- exchange：真实导入的 UnixStream 交换 CAP/ACK，随后正常退出。
- reject：实际 parser 拒绝不匹配 identity，退出码 74，已交付 FD 被释放。
- hold-unread：已排队但从不调用 receive，丢弃未 poll 的 stop future；要求 StopRequested、实际 kill/wait 和排队能力释放。
- hold-received：收到 CAP 后丢弃未 poll 的 stop future，要求同样的取消/回收证据。

独立 parent-death runner 让 supervisor 经实际 Owner 创建 hold-received worker。root 收到 CAP 后终止并 wait supervisor，随后通过 pidfd 观察并精确 wait 已收养的 worker，要求两者 -SIGKILL、能力 EOF、无清理错误。控制 endpoint 在 consuming receive 返回时已释放，control EOF 仅证明没有残留引用，不能证明它由父死亡引起；父死亡证据是 CAP 之后的 worker wait 状态与能力 EOF。

CI 入口 `bash scripts/test-linux-owner-lifecycle.sh --fd-import` 保留原 C8d1 matrix/parent-death，再执行新 matrix/parent-death，验证有序四标记、1 passed / 0 failed / 0 ignored、独立 EOF/reap 字段和二进制哈希。采用独立 target、固定锁、jobs≤2、RAM≥4GiB、磁盘≥20GiB、精确自有子树清理和截止。证据 artifact 仅上传 log/results.json，普通 Debian 解包检查拒绝两个诊断 bin。

四案例不覆盖所有跨 exec 错误入口、握手前取消或独立 authority 撤销组合；原 C8a 十项 parser 测试与 C8d1 原门槛仍保留。同步 fixture finalizer 和最多十秒 owner 不证明长期 portal 异步清理。后续须独立实现 portal lease 消费转移、retained async cleanup、native connect/disconnect、SPA buffer 映射、有界帧 IPC、manager/UI 和真实 X11/Wayland 资格。C5 NULL FD 所有权问题仍只允许在独立进程退出回收边界内处理。
