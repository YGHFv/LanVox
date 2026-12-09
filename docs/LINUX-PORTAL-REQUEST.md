# Linux portal 请求协议层（Stage24C2 前置切片）

`linux_portal_request` 实现 ScreenCast 的 CreateSession、SelectSources、Start 及会话保留与撤销。源码提交 `81a0eb5`，CI 接线 `116743c`；当前只有格式与静态审查证据，真实 Linux 编译、严格 Clippy 和私有总线门槛待执行。它尚未接入 GTK 父窗口导出、PipeWire、帧采集、ScreenShareManager 或产品入口，Linux 屏幕发送继续禁用。

调用者提供专用 zbus connection 和仍有效的父窗口标识；适配器不会自行连接用户 bus。它先订阅 owner 变化，再解析并固定原 unique owner，按 connection 的 unique sender 与单调 token 预测 Request/Session 路径。方法返回、信号 sender/header 和精确路径均检查；服务 owner 变化、Session.Closed、冲突重复 Response 或连接断开会撤销原操作，不向后继 provider 迁移。

请求单一 monitor/window，不请求持久恢复。方法与清理等待有 15 秒期限，交互等待 300 秒；Ready 会话没有固定五分钟到期。单个 wire body 在应用反序列化前限制为 64 KiB，结果表最多 32 项、键最多 512 字节；解释的路径另限 512 字节，未知扩展值只有整体 body 上限，不宣称所有字符串都受 512 字节限制。动态 streams/size 结构显式核对 arity，避免不可信 tuple 转换的 panic。

取消先同步撤权，再由保留的 owner task 清理；迟到注册的请求继续等待原方法结果并再次 Close。Drop 只请求取消，`stop_and_wait` 才等待本地 owner 结束。Close 的空方法回复、观察到的 Session.Closed、方法 future 结束和专用连接断开分别记录；无法确认远端关闭时保持 false，不以本地断连冒充资源已关闭。订阅移除和连接关闭也有期限，不承诺恶意 provider 的 UI 已消失。

普通 Tauri 测试只运行解析测试。显式原生门槛使用：

```bash
bash scripts/test-linux-portal-request.sh
```

脚本依赖预装 Python3、dbus-daemon/dbus-send 和项目工具链，不安装 portal、不连接 display 或用户 session bus。它创建自有 0700 HOME/XDG、空 activation 配置和 foreground bus，核对 marker、路径、UID、daemon PID/starttime；session/system bus 都指向该私有地址。精确执行一个默认 ignored 测试 `linux_portal_request::tests::private_bus_owned_request_lifecycle`，要求实际一项通过、进程组及后代全部回收。失败保存日志，清理未确认则保留 fixture 并失败。

测试源码覆盖服务缺失、Response/方法回复两种顺序、派发前取消、Create/Select/Start 在途取消和迟到注册、Drop 保留清理、Close 无 Response/无回复、重复响应、错误路径/session、提前 Closed、Ready 断连和 owner 丢失。foreign sender 用例只提供 yield 调度观察，不能视为严格投递屏障。AddMatch 无回复、底层 writer 卡死、替换 owner 后接管、迟到方法 Error、伪造方法回复及 wire flood 尚无完整覆盖。WSL 中的脚本与自有 bus smoke 只证明隔离监督流程，不代替 Rust 生命周期门槛。

后续仍需 GTK3 父窗口导出与释放、PipeWire fd 和单一 owner 的真实 join、SPA buffer 校验与回调内复制，再连接已有 raw ingress、H.264、认证 QUIC 和原绑定撤销机制。Wayland/X11 授权交互、撤权、resize、实际像素和长期成本都需独立验收；完整 Stage24C 尚未完成。
