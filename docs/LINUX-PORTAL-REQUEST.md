# Linux portal 请求协议层（Stage24C2 前置切片）

`linux_portal_request` 实现 ScreenCast 的 CreateSession、SelectSources、Start 及会话保留与撤销。源码 `0d3b2cc` 已通过真实 Linux 编译、严格 Clippy 和解析测试；Tauri 测试为 **112 passed、3 ignored**，其中私有 bus 生命周期测试仍为 ignored。该轮随后在 vault 第 1 次资格验证失败，C2 私有 bus 门禁与 `.deb` 构建未运行，因此不能宣称 C2 生命周期已通过。前序 C1 原始像素及真实 H.264/认证 QUIC 回归通过，也不代替 portal 协议验证。

提交 `611cd0a` 已将 portal 步骤改为：未取消且 Tauri 严格 Clippy 成功时独立执行，即使 vault 运行失败也可收集 C2 结果；vault 失败仍判整个 Linux job 失败并阻止打包。它与固定 schema 修复已随 `82bb1a1` 送达 main；[CI 48501052643](https://github.com/YGHFv/LanVox/actions/runs/48501052643) 在更早的 root core 恢复视频测试失败，Tauri 和两个私有 bus 门槛仍未执行。后续 CI 将 root/Tauri 独立门槛分别收集，失败仍阻止打包。

本切片尚未接入 GTK 父窗口导出、PipeWire、帧采集、ScreenShareManager 或产品入口，Linux 屏幕发送继续禁用。

`8138928` 的 [CI 48507818182](https://github.com/YGHFv/LanVox/actions/runs/48507818182) 已完成：Windows、Android、Docker 成功；Linux Tauri **127 passed / 4 ignored**、strict lint、凭据库十次独立验证及 C3 私有 Xvfb 成功，C2 失败并阻止 `.deb`。失败位于外来同序号回复的 client ingress 等待；私有 dbus-daemon 明确拒绝 `requested_reply=0` 的 Error。原 wildcard allow 默认只允许 requested replies，测试消息没有抵达客户端。现仅在 C2 自有总线配置中显式允许 MethodReturn/Error 的 unsolicited send/receive，保留生产 sender/serial/destination 校验、原超时和隔离监督。修复后的完整生命周期门槛仍待新 SHA Linux CI，不把 fixture 修复或既有普通测试当作原生成功。

`8d19a5c` 的 [CI 48504364997](https://github.com/YGHFv/LanVox/actions/runs/48504364997) 根 core **150 passed**、legacy core **139 passed**、Tauri **121 passed / 4 ignored**。随后父窗口 `await_parent` 取消守卫的 capture 警告导致 Tauri strict lint 失败，vault、C2/C3 原生门槛及 `.deb` 未执行；这轮结果不能代替原生协议验证。

调用者提供专用 zbus connection 和仍有效的父窗口标识；适配器不会自行连接用户 bus。它先订阅 owner 变化，再解析并固定原 unique owner，按 connection 的 unique sender 与单调 token 预测 Request/Session 路径。成功方法返回、信号 sender/header 和精确路径均检查；服务 owner 变化、Session.Closed、冲突重复 Response 或连接断开会撤销原操作，不向后继 provider 迁移。新增 Ready 后服务名被不同连接接管、旧 owner 定向清理及继任可新建回归，待原生门槛运行。

后续 raw envelope 修复统一覆盖 owner 解析、属性、Create/Select/Start 和 Close：发送前同步订阅专用 connection 的有界原始消息流，匹配原请求 serial、目标 unique name 与原 owner，外来同序号 Error/MethodReturn 不结束等待；可信 bus 路由 Error 作为受控失败。原 owner Error 先检查正文大小，再分类失败，不读取错误正文。发送完成后才开始连接配置的方法超时，外层 15 秒期限继续生效；取消仍由原 method task 保留清理与迟到二次 Close。源码待新 SHA Linux 编译和原生回归，不能据静态审查报通过。

该修复收口应用层回复归属缺口；zbus 6.6 的 socket reader 仍可能在广播前自行把 Error 归约并提取字符串，应用层 64 KiB 上限不能约束库内部预解析或底层分配。先前 `call_method` 路径同 serial 外来 Error 若抵达可能提前终止等待，但不会授予 Ready 或报告 Close 成功；不将它描述为已证实的授权绕过。

请求单一 monitor/window，不请求持久恢复。方法与清理等待有 15 秒期限，交互等待 300 秒；Ready 会话没有固定五分钟到期。单个 wire body 在应用反序列化前限制为 64 KiB，结果表最多 32 项、键最多 512 字节；解释的路径另限 512 字节，未知扩展值只有整体 body 上限，不宣称所有字符串都受 512 字节限制。动态 streams/size 结构显式核对 arity，避免不可信 tuple 转换的 panic。

取消先同步撤权，再由保留的 owner task 清理；迟到注册的请求继续等待原方法结果并再次 Close。Drop 只请求取消，`stop_and_wait` 才等待本地 owner 结束。Close 的空方法回复、观察到的 Session.Closed、方法 future 结束和专用连接断开分别记录；无法确认远端关闭时保持 false，不以本地断连冒充资源已关闭。订阅移除和连接关闭也有期限，不承诺恶意 provider 的 UI 已消失。

普通 Tauri 测试只运行解析测试。显式原生门槛使用：

```bash
bash scripts/test-linux-portal-request.sh
```

脚本依赖预装 Python3、dbus-daemon/dbus-send 和项目工具链，不安装 portal、不连接 display 或用户 session bus。它创建自有 0700 HOME/XDG、空 activation 配置和 foreground bus，核对 marker、路径、UID、daemon PID/starttime；session/system bus 都指向该私有地址。精确执行一个默认 ignored 测试 `linux_portal_request::tests::private_bus_owned_request_lifecycle`，要求实际一项通过、进程组及后代全部回收。失败保存日志，清理未确认则保留 fixture 并失败。

测试源码覆盖服务缺失、Response/方法回复两种顺序、派发前取消、Create/Select/Start 在途取消和迟到注册、Drop 保留清理、Close 无 Response/无回复、重复响应、错误路径/session、提前 Closed、Ready 断连和 owner 丢失。新增源码覆盖 owner 替换、各阶段已知/自定义 Error、取消后的迟到 Error，以及同序号外来 Error/MethodReturn 后原 provider 仍可成功完成。外来方法回复以独立原始流观察实际 client ingress，不冒充 owner handler 的处理确认；既有 foreign signal 用例仍只有 yield 调度观察。上述原生结果待新 SHA；AddMatch 无回复、底层 writer 卡死及 wire flood 尚无完整覆盖。WSL 中的脚本与自有 bus smoke 只证明隔离监督流程，不代替 Rust 生命周期门槛。

后续仍需 GTK3 父窗口导出与释放、PipeWire fd 和单一 owner 的真实 join、SPA buffer 校验与回调内复制，再连接已有 raw ingress、H.264、认证 QUIC 和原绑定撤销机制。Wayland/X11 授权交互、撤权、resize、实际像素和长期成本都需独立验收；完整 Stage24C 尚未完成。
