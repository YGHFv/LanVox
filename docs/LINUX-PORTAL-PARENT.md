# Linux GTK3 X11 父窗口租约（Stage24C3 部分切片）

`linux_portal_parent` 为后续 portal 会话提供原始窗口的父窗口标识与释放确认。当前仅实现 GTK3 X11，Wayland 返回 `UnsupportedBackend`；尚未连接 portal、PipeWire、ScreenShareManager 或产品发送入口。Linux 屏幕发送继续禁用。

## 所有权与撤销

Send 句柄保留原 Tauri `WebviewWindow` dispatcher 和操作 ID；GTK/GDK 对象、观察器和 idle source 仅存在于 GTK 主线程的 registry。获取窗口沿原 runtime window ID 路由，不按窗口标签寻找后继窗口。实际 GDK 对象必须可下转为 `gdkx11::X11Window`，XID 必须非零，输出为 `x11:<小写十六进制>`。

每次获取使用新的操作代，registry 阻止同一原生 surface 的并行租约；清理只按精确操作移除。全局最多 32 个在途/持有操作，UI 队列没有执行时也受限。窗口必须已映射且 native surface 仍有效；适配器不会主动显示或 realize 隐藏窗口。

取消、句柄 Drop、获取 future 被丢弃、destroy/unrealize/unmap 都先同步撤权。生命周期回调安排主线程 idle 清理，断开本操作的观察器并释放原 GTK/GDK 引用。复制出的字符串仅在原 lease 的 `is_current` 返回 true 时有效，不能单独作为持续授权。

获取和释放等待各有 5 秒期限。超时或 UI dispatcher 拒绝时不能报告清理完成；`Unconfirmed` 保留原 registry 隔离，后继操作不能绕过旧 surface。`Released` 仅表示本地观察器和引用已在 GTK owner 线程释放，`WindowGone` 表示原 surface 已消失。X11 没有 Wayland export/unexport 借记，也没有 compositor 远端确认。可控退出应在 GTK 循环仍可处理时调用 `release_all_on_main_thread`。

## 自动门槛与边界

纯回归覆盖取消后不发布、旧标识立即失效、释放确认独立于撤权、重复释放、调度失败、超时隔离、精确操作归属及容量限制。原生门槛使用脚本自有 bus 与 Xvfb：

```bash
bash scripts/test-linux-portal-request.sh --parent-x11
```

脚本复用 portal fixture 的进程监督与清理，不启动 portal 或 keyring。它创建独立 0700 HOME/XDG、无服务激活的私有 bus，以及 `-displayfd 1 -nolisten tcp` 的自有 Xvfb；原显示和用户 bus 不会被继承。测试先验证 marker、路径、UID、daemon PID/starttime、实际参数和显示编号，再初始化 GTK。精确 ignored 测试必须实际执行一项并通过，所有自有进程组及后代必须回收；失败或清理未确认保留日志与 fixture。

当前源码和脚本已接入 Linux CI，**编译、纯测试、真实窗口生命周期结果均待后继精确 SHA 验证**。本机脚本两模式的隔离守卫各 8 项通过，仅证明监督守卫，不等于 GTK 或 portal 验收。没有 Wayland export、真实 portal 对话框父窗口、系统屏幕像素或长期性能证据。
