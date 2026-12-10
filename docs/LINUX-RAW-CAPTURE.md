# Linux 原始像素入口（Stage24C1）

`lanvox-video::linux_raw_capture` 为后续 PipeWire 接入提供有界的原始像素入口。它接收调用方已验证有效的借用字节切片，同步复制为自有 RGBA，并通过既有 `FrameCapturer` / `CaptureSample` 交给视频管线。**本切片没有 GTK、portal、PipeWire、SPA buffer 或系统屏幕发送实现，Linux 发送入口继续禁用。**

## 数据与所有权

`prepare_linux_raw_capture` 返回 capturer、可克隆 ingress 和真实 `CaptureGate`。调用方必须先安装 gate observer，再以原 generation 提交协商尺寸与格式。每个 epoch 固定尺寸和格式；同尺寸换格式也必须先 `begin_resize`，再为新 generation 调用 `format_ready`。尺寸受既有全局轴长/像素总量和配置矩形限制，FPS 范围为 1–30。

入口只接受四种 top-down、每像素 4 字节的布局：

| 输入格式 | 输出 RGBA |
| --- | --- |
| RGBA | 保留颜色与非预乘 alpha |
| BGRA | 交换 R/B，保留非预乘 alpha |
| RGBx | 保留 RGB，alpha 填 255 |
| BGRx | 交换 R/B，alpha 填 255 |

检查 row stride 为正且至少一行像素宽度，chunk offset、size、逐行访问范围和映射容量均使用受检运算，验证完成后才分配/复制。允许行尾 padding、非零 chunk offset 和最后一行没有尾部 padding。尺寸/格式必须与 ticket 原 epoch 完全相同。负 stride、截断、溢出、越界、错误格式和非法尺寸均不发布帧。

`reserve_buffer` 在后续原生 dequeue 之前取得不可克隆、不可外部构造的 ticket，捕获原 stamp、格式和时间。每个入口最多一个在途 ticket 与一个未取走的 latest frame；更新只替换 latest，不增加队列。丢弃 ticket 才释放原在途槽，resize 或关闭不会冒充复制已经完成。跨入口 ticket 无法释放另一个入口的槽。此上限仅描述入口内部占用，消费者取走的编码/预览帧需另计。

复制完成后再次检查原 stamp、generation 和在途 serial；resize、取消或关闭期间复制的旧像素被丢弃，不能改贴新代标签。原 epoch 在 observer 通知前退休，通知时不持有 ingress state 锁。弱 slot handle 可清空 latest，不保留 owner。capturer Drop 永久撤销原 source；这些行为不代表原生线程、PipeWire 或 portal 资源已经清理。

## 时间与管线边界

时间来自入口本地 `Instant` 原点，在 reserve 时取得，跨 resize 保留原点。到微秒的转换受检，接受的时间戳严格递增，并按真实 `Duration` 限速；同微秒、倒序或失败帧不会用虚构的 `+1` 修正，也不会推进成功帧的时间线。

`CaptureSample.timing` 保持 `None`。现有 Windows QPC 字段不接收 Linux 单调时间或 SPA PTS；管线 poll 计时也不能代表此前回调中的像素复制成本。后续原生入口需要另外记录实际 callback copy、格式转换、等待与队列成本。

C1 直接测试真实视频管线，以 `linux_raw_cpu` 表示这段字节入口；尚未接入 Tauri `ScreenShareManager`，避免沿用其当前非 Android gated source 的 `wgc_cpu` 标签。没有增加 source 枚举、权限、IPC 或产品能力开关。

## 验证与后续

本机 Windows `cargo test -p lanvox-video --locked -- --test-threads=1` 为 **141 passed / 3 ignored**，含最初新增的 13 项 C1 测试和原 Android/通用 gate 回归。只读审查后再补第 14 项实际 `2×2 → 3×1` 尺寸变更测试，定向 **1 passed**，验证旧布局拒绝、新 stamp 尺寸和实际像素；没有把它重复累计为一次全量结果。最终 `cargo clippy -p lanvox-video --all-targets --locked -- -D warnings` 通过。

新增用例覆盖实际四色字节、布局拒绝、外来/丢弃 ticket、latest 与时间线、同步重入和真实线程屏障下 resize、关闭与 panic、计数耗尽，以及真实 LVSC 软件编码/包化/解码、同尺寸格式代更换强制 keyframe、编码期间撤销后不提交包或预览。LVSC 测试不等于 OpenH264、真实 QUIC 或设备采集验收。Linux 生产 cfg 的真实构建/严格 lint 结果须按后续精确 SHA 独立记录。

精确源码 `2bc262c1c94fd62e0d84c6ca263b94daa956caf0` 的 [CI 48360807247](https://github.com/YGHFv/LanVox/actions/runs/48360807247) 已在 Ubuntu22.04 执行 Linux 生产 cfg：视频 crate **126 passed**，包含上述 14 项 raw ingress 回归，根 workspace all-targets strict Clippy 通过。该轮 Linux job 后续在 Tauri 私有 keyring 测试的路径比较 lint 失败，故整轮 Linux job 失败，keyring 与 deb 门槛没有执行；不能将已执行的视频门槛扩大为整个 Linux 客户端验收。

独立提交 `816a756` 新增 core Linux 专属真实媒体回归：BGRx→owned RGBA→OpenH264 LVH4→认证 metadata→固定身份 QUIC→远端实际解码和颜色变化，尺寸从 160×96 改为 128×72，检查旧 ticket/stamp/lease/fence/frame floor，以及实际 voice retire_transmit 后拒绝旧样本与已编码包、停止与离房清理。该用例已在 `0d3b2cc` 的 [CI 48386649896](https://github.com/YGHFv/LanVox/actions/runs/48386649896) Linux 默认和 legacy core 门槛实际通过（core 分别 150 / 139 passed），视频 crate 126 passed，根 strict lint 通过。该轮后续凭据库资格验证失败，整轮 Linux job 失败；合成输入的真实编码传输不证明原生屏幕采集。

后续接入 Linux 原生 owner：验证 GTK3 父窗口导出及释放、可取消的 portal Request/Session、PipeWire 单 owner 与实际 join，检查 SPA data type、plane 数、chunk flags、映射生命周期，并拒绝未支持的预乘 alpha、DMA-BUF-only、多 plane、YUV 等输入。这个入口只保证传入有效切片的 Rust 边界，不能替未来原生 adapter 保证任意外部指针安全。原生采集后的 OpenH264/真实双端 QUIC、用户取消/撤权/resize、Wayland/X11 与物理呈现仍待验收；完整 Stage24C 尚未完成。
