# Linux portal 请求协议层（Stage24C2 前置切片）

`linux_portal_request` 实现 ScreenCast 的 CreateSession、SelectSources、Start 及会话保留与撤销。源码 `0d3b2cc` 已通过真实 Linux 编译、严格 Clippy 和解析测试；Tauri 测试为 **112 passed、3 ignored**，其中私有 bus 生命周期测试仍为 ignored。该轮随后在 vault 第 1 次资格验证失败，C2 私有 bus 门禁与 `.deb` 构建未运行，因此不能宣称 C2 生命周期已通过。前序 C1 原始像素及真实 H.264/认证 QUIC 回归通过，也不代替 portal 协议验证。

提交 `611cd0a` 已将 portal 步骤改为：未取消且 Tauri 严格 Clippy 成功时独立执行，即使 vault 运行失败也可收集 C2 结果；vault 失败仍判整个 Linux job 失败并阻止打包。它与固定 schema 修复已随 `82bb1a1` 送达 main；[CI 48501052643](https://github.com/YGHFv/LanVox/actions/runs/48501052643) 在更早的 root core 恢复视频测试失败，Tauri 和两个私有 bus 门槛仍未执行。后续 CI 将 root/Tauri 独立门槛分别收集，失败仍阻止打包。

本切片尚未接入 GTK 父窗口导出、PipeWire、帧采集、ScreenShareManager 或产品入口，Linux 屏幕发送继续禁用。

调用者提供专用 zbus connection 和仍有效的父窗口标识；适配器不会自行连接用户 bus。它先订阅 owner 变化，再解析并固定原 unique owner，按 connection 的 unique sender 与单调 token 预测 Request/Session 路径。成功方法返回、信号 sender/header 和精确路径均检查；服务 owner 变化、Session.Closed、冲突重复 Response 或连接断开会撤销原操作，不向后继 provider 迁移。新增 Ready 后服务名被不同连接接管、旧 owner 定向清理及继任可新建回归，待原生门槛运行。

当前 `call_method` 的 Error 回复由 zbus 按 reply serial 归约后直接映射为受控失败，未完整保留原始 sender/header 和正文限制检查；已知 FDO 错误还会在库内提取字符串。该路径不会授予 Ready 或报告 Close 成功，但同 serial 外来 Error 若抵达可能提前终止等待，不能声称所有方法回复都经过原 owner 验证。后续 raw envelope 调用层及 forged Error 回归尚待实现；成功回复和信号的归属检查不因此放宽。

请求单一 monitor/window，不请求持久恢复。方法与清理等待有 15 秒期限，交互等待 300 秒；Ready 会话没有固定五分钟到期。单个 wire body 在应用反序列化前限制为 64 KiB，结果表最多 32 项、键最多 512 字节；解释的路径另限 512 字节，未知扩展值只有整体 body 上限，不宣称所有字符串都受 512 字节限制。动态 streams/size 结构显式核对 arity，避免不可信 tuple 转换的 panic。

取消先同步撤权，再由保留的 owner task 清理；迟到注册的请求继续等待原方法结果并再次 Close。Drop 只请求取消，`stop_and_wait` 才等待本地 owner 结束。Close 的空方法回复、观察到的 Session.Closed、方法 future 结束和专用连接断开分别记录；无法确认远端关闭时保持 false，不以本地断连冒充资源已关闭。订阅移除和连接关闭也有期限，不承诺恶意 provider 的 UI 已消失。

普通 Tauri 测试只运行解析测试。显式原生门槛使用：

```bash
bash scripts/test-linux-portal-request.sh
```

脚本依赖预装 Python3、dbus-daemon/dbus-send 和项目工具链，不安装 portal、不连接 display 或用户 session bus。它创建自有 0700 HOME/XDG、空 activation 配置和 foreground bus，核对 marker、路径、UID、daemon PID/starttime；session/system bus 都指向该私有地址。精确执行一个默认 ignored 测试 `linux_portal_request::tests::private_bus_owned_request_lifecycle`，要求实际一项通过、进程组及后代全部回收。失败保存日志，清理未确认则保留 fixture 并失败。

测试源码覆盖服务缺失、Response/方法回复两种顺序、派发前取消、Create/Select/Start 在途取消和迟到注册、Drop 保留清理、Close 无 Response/无回复、重复响应、错误路径/session、提前 Closed、Ready 断连和 owner 丢失。foreign sender 用例只提供 yield 调度观察，不能视为严格投递屏障。AddMatch 无回复、底层 writer 卡死、替换 owner 后接管、迟到方法 Error、伪造方法回复及 wire flood 尚无完整覆盖。WSL 中的脚本与自有 bus smoke 只证明隔离监督流程，不代替 Rust 生命周期门槛。

后续仍需 GTK3 父窗口导出与释放、PipeWire fd 和单一 owner 的真实 join、SPA buffer 校验与回调内复制，再连接已有 raw ingress、H.264、认证 QUIC 和原绑定撤销机制。Wayland/X11 授权交互、撤权、resize、实际像素和长期成本都需独立验收；完整 Stage24C 尚未完成。
