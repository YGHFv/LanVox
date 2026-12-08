# 软件回声消除后端与接线进度

Stage22A 引入可选 SpeexDSP 1.2.1 静态后端及真实 C 离线资格测试。**当前语音运行路径没有启用 AEC**；没有设备可用性声明或客户端开关。普通构建默认 features 为空；`aec-speex` 构建静态 C，Rust adapter 仅在 `test + aec-speex` 下挂载。最终输出参考、原始采集上下文、处理 worker 和真实设备配对仍是下一切片。

## 固定源码和处理合同

选取上游发布包的15个 C／头／模板／许可文件，固定提交 `1b28a0f61bc31162979e1f26f3981fc3637095c8`；逐文件 SHA-256 和 Git blob 与该版本核对。来源、编译宏及项目 shim 哈希见 `crates/lanvox-audio/vendor/speexdsp-1.2.1/source-pin.json`。保留原始文件、COPYING、逐文件许可及完整 `THIRD-PARTY-NOTICES.txt`；scoped Git 属性保持这些文件的原字节。没有下载构建脚本、系统 Speex 动态回退、bindgen 或 pkg-config。

可选 `cc = 1.13.0` 使用既有锁定版本。选中 FLOATING_POINT 和 SMALLFT，固定48 kHz、480样本／10 ms、9600样本滤波长度、单麦克风以及单或双 render 声道。立体声参考为960个交错 L/R 样本，保留独立声道。shim 创建后设置并读回采样率与帧长，处理前再次检查指针和长度；仅暴露 create/process/destroy 三条私有 FFI。

Rust owner 唯一持有 C 状态，单次 Drop，不可 Clone、Send 或 Sync；必须在处理 worker 内构造、使用和销毁。epoch 是私有 Arc 身份，不是采集或发送许可。当前 epoch 的参考缺失、声道变化、非有限样本或处理失败销毁历史并逐 bit 复制原 near；旧 epoch 的 process/bypass 不清除后继状态。重建必须显式执行，不在下一块偷偷恢复。

有效处理把有限 f32 限幅后按32768缩放、四舍五入并饱和为 i16，输出除32768。`Cancelled` 只表示实际执行一次 C cancellation；不证明设备配对、声学效果或对端收到。旁路保持原浮点位模式，包括负零和 NaN payload。当前没有每帧堆分配测量结论。

## 内存与继承限制

上游初始化存在未检查的分配结果。项目使用其 `OS_SUPPORT_CUSTOM` hook：calloc/realloc 失败或异常负长度直接 C `abort()`，不允许空指针进入上游或 unwind 穿越 C。这是**进程不可恢复的分配失败政策**；初始化错误不能代表可恢复 OOM。没有执行 OOM 注入或 sanitizer／fuzz 验证。

wrapper 退休和重配使用 destroy→new，避免依赖上游多声道 reset 对历史的清理范围。上游仍可能在同一 epoch 内自行 reset 处理发散；其有符号 cancel counter 还存在约248天连续运行的继承边界，本阶段没有任意长期运行保证。原 Speex 静态符号保留，不能同时链接另一份 SpeexDSP。

## 离线门槛和结果解释

固定16秒、48 kHz、独立种子的300–3400 Hz带限噪声；mono/stereo 使用独立 FIR 回声路径。0–6秒适应、6–10秒 far-only 评价、10–14秒双讲、14–16秒 near-only。原门槛保持 aggregate ERLE≥10 dB、每个1秒评价窗≥6 dB；固定双讲及尾段窗口验证 near 增益、相关性、基准健康度和残留能量，不能同时静音两端来通过。

首次 Windows MSVC 软件结果：mono ERLE **28.933 dB**，near gain **0.9998**、相关性 **0.9993**；stereo ERLE **10.058 dB**，near gain **1.0004**、相关性 **0.9230**。立体声仅高于原 aggregate 门槛约 **0.058 dB**，这是该固定 fixture 与工具链的单次结果，不能视为广泛立体声鲁棒性、真实房间效果或设备资格。

9项后端测试还检查 PCM 转换、保真旁路、typed 声道错误、null／负数／超长 FFI 参数拒绝、显式重建和非零右声道历史与 fresh 实例逐 bit 比较；在后继运行中插入旧 process/bypass，验证其不能清后继。全部声学断言的窗口和阈值没有因首次运行调整。

准确门槛、跨平台链接与归档见 [实施台账](IMPLEMENTATION-PLAN.md)。关闭特性的验收结合真实 build.rs 独立编译／执行与正常 Cargo 音频回归，避免只看可能命中缓存的编译日志。未挂载的内部 feature-off adapter 草稿测试不计入已通过数量。

## 后续输出参考与真实设备资格

下一切片需从实际最终量化输出 buffer 记录参考，经原 binding、采集区间、权限段、连续性与 resampler 后进入真实 C，再接原 CaptureDsp／编解码；参考不能制造 CaptureStamp 或发送权限。参考 gap、退休或位置异常只禁用 AEC metadata，不能清空原麦克风 partial 或改变44.1 kHz插值轨迹。

CPAL buffer 提交、Rust callback 入口和 WASAPI playback 估计均不证明 DAC／ADC 配对。真实设备在没有受验证的延迟、漂移和路由资格时必须保持 Unaligned／旁路。软件已知配对 fixture 与 Windows／Android 扬声器、麦克风、蓝牙、系统增强和双讲听感分别验收；不能从当前离线后端结果直接开放所有设备。
