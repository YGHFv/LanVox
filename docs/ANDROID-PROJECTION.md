# Android 屏幕共享（Stage 23）

这是 Stage 23 的 Android MediaProjection 屏幕共享实现契约。前端已接入独立的“共享手机屏幕”页面：用户点击后才打开系统授权窗口，等待授权、等待首帧、正在共享、画面尺寸变化、停止和清理未确认均有独立状态。共享入口不会自动启动语音、申请麦克风权限或采集系统声音；加入语音仍由房间上方的语音控制负责。

系统授权、前台服务、ImageReader、RGBA stride 校验、软件 H.264、视频 publication 和 QUIC 发送由 Kotlin、Rust manager、video pipeline 与现有 Tauri 命令共同完成。前端只使用原生返回的 context、operation、surface generation、capture telemetry 和 publication 状态；旧或不完整 DTO 按未知处理，不伪造 active 或 cleanup。读取状态失败时，若仍有此前确认的 operation，界面仍可精确停止该 operation；清理未确认前不允许重新授权。

## 命令与状态

命令为 `get_android_screen_share_status`、`start_android_screen_share({config:{context_id,max_width,max_height,target_fps}})` 和 `stop_android_screen_share({operationId})`。首版前端请求 1280×720、15 或 30 帧/秒；原生实现在严格矩形内保持实际画面比例，竖屏示例 1080×1920 缩放到 405×720，不交换用户请求的宽高上限。AndroidProjection 是内部原生 descriptor，不加入公共桌面窗口/显示器列表。

当前源码已完成链路集成、前后端身份 fence 和精确停止路径审查；本地源码、自动测试、SDK36 Kotlin、ARM64 链接与 JNI 导出门槛已通过，实际命令、源码版本、通过状态与失败记录以 [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md) 的 Stage23 记录为准。Android 原生编译、JNI 符号加载、系统授权、前台服务、真实 RGBA→H.264→QUIC、首帧 publication、旋转/resize、后台恢复、电池策略、不同 OEM 和真实手机之间的同步须逐项验证。浏览器演示不会模拟 Android capture。构建、合成帧或 IPC 测试不能替代真实系统授权和手机验收。

## 原始身份与有界图像入口

Rust manager 在系统授权前绑定当前 room/voice 身份、原始 operation 和不可替代的发送 root；Kotlin 在可见 Activity 中启动 consent picker、独立 mediaProjection 前台服务及单一 owner thread。`ImageReader` 使用 `maxImages=2`；每个图像在读取前预留一次 ticket，校验 direct buffer、offset、capacity、row/pixel stride 和严格尺寸，再复制到有界 RGBA ingress。JNI 方法始终携带原 operation 与 generation，ticket 是一次消费的 nonce，不以原生指针或 Java 对象地址授予权限。

旋转或内容尺寸变化先退休旧 generation，释放旧 reader 后调整同一个 VirtualDisplay，等待实际新尺寸首帧和关键帧才发布新共享元数据。首帧、首个 IDR、publication committed、远端解码和设备实际显示是不同事实。

停止、系统撤销、Activity/Service 销毁、房间或 voice 重建先同步关闭原发送 root，再异步停止 owner。清理确认必须同时反映原 picker 已结束、前台 service 已销毁、owner thread 已退出及 Java/Rust 资源释放成功。调度 reply、超时、旧轮询结果或组件卸载不能单独宣称 cleanup。旧 operation 的迟到结果只能精确停止其自身，不能在新房间或媒体会话创建共享。无法证明清理时保留终止记录并禁止替代捕获。

## 媒体与设备边界

Android 当前路径为 MediaProjection → ImageReader → CPU RGBA → 软件 OpenH264 → 已认证 QUIC。它没有接通 HDR tone mapping、硬件编码或 GPU 零拷贝；Windows WGC CPU 读回、DXGI/GDI 和 GDI/Canvas 观看也不能视作零拷贝媒体链路。

系统授权允许/拒绝/取消、不同 Android API、旋转和分屏、受保护内容、OEM 后台策略、通知停止、Activity 重建、锁屏与电池策略、功耗、实际帧率、跨设备 QUIC 和长期资源均属于独立真机验收。不会自动重新授权或在恢复后重启采集，也不会因为屏幕共享获得系统声音采集能力。
