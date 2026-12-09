# Windows 严格窗口采集与源撤权

2026-12-09，阶段 16。Windows 严格窗口 WGC 的生产代码已接入 Tauri，自动验证分项状态见下表；真实窗口捕获尚未验收。本文件描述当前 CPU 路径及权限、资源边界，不代表 HDR、硬件编解码、零拷贝或端到端性能目标已完成。

## 选源与实际媒体路径

主客户端显式选择系统窗口或显示器，原生启动时重新枚举并验证源。窗口采用 **WindowStrict**：WGC 的 `GraphicsCaptureItem` / frame pool / session 由专属 MTA owner 线程创建、使用和销毁，先安装撤权 observer，再允许 `StartCapture`。前端传入 opaque source ID 和目标尺寸、帧率，不传原生窗口身份或媒体许可。

当前实际路径为 WGC BGRA8 → D3D11 staging CPU 读回 → RGBA → OpenH264 软件编码。显示器采用 **MonitorCompatible**，保留 DXGI Desktop Duplication / GDI 兼容路径。严格窗口发生 Closed、身份改变、拒绝访问或设备错误时关闭该源；不会自动改采桌面矩形，也不会用同一 HWND 重建已关闭的捕获项。用户需重新选择源启动新共享。

`supports_wgc` 与候选后端列表仍是系统版本资格，HWND interop 最低 Windows build 18362；不代表运行时 factory、驱动、源访问或真实帧成功。界面根据实际 telemetry 的 `capture_backend` 标记 WGC CPU、桌面兼容或合成路径。WGC API、frame pool 或自有纹理 smoke 也不能代替真实窗口像素验收。

窗口 pin 检查 HWND、PID、窗口线程和进程创建时间，并在捕获项创建前后及运行中复核。公开 Win32 API 不能完全证明同进程/线程下 HWND 未发生 ABA 复用，因此不能承诺旧列表窗口的永恒身份；已建立的 item 生命周期与永久 source gate 负责后续撤权。显示器兼容路径的热插拔和稳定设备身份仍需独立验证。

## 原 stamp、尺寸换代与发送门禁

源 lifetime、尺寸 epoch 和 core 的 `LocalStreamLease` 是不同身份。采集在获取真实帧前取得原 stamp；GPU 读回、CPU latest 槽、编码、预览和发送队列携带同一 stamp，消费时不能给旧 surface 或旧包换贴当前身份。

尺寸变化先使旧 epoch 失效、撤旧发布子许可并清槽；释放借用帧后重建 pool，待匹配尺寸的实际新帧建立新 epoch。首个真实编码关键帧才能发布新尺寸和精确流 lease，即使编码输出尺寸相同也不能复用已退休的 epoch。零尺寸按 Pending 等待；负尺寸、超预算和溢出关闭源，不先分配再降级。

source Closed 首先永久撤 source root，使该源所有尺寸与 lease 的发送许可失效；随后清 CPU 槽并尝试停止当前精确 lease，最后唤醒 worker 清理。源 root 撤权不等待 pipeline 长锁或 owner join。重复关闭共享通知完成状态，避免第二个关闭者在 observer 撤权前提前返回；回调重入和 panic 不得恢复已关闭许可。

transport 中原始视频包、已选中等待发送的包和 NACK 缓存修复都保存原 fence。最终提交在 source/child 短锁下复核并 poll Quinn 的发送 future；撤权后唤醒并拒绝旧包，保留现有 QoS 背压和容量归还。已经在撤权前被 Quinn、socket、内核或网络接纳的数据不能追回，也不能承诺接收端瞬间清屏。

## 有界资源与退出确认

每次捕获最多一个 owner，frame pool 两帧、staging 一张、CPU mailbox latest 一帧；原生尺寸限制为单边 8192、总像素不超过 3840×2160，映射字节和 RowPitch 做 checked 校验。Map 使用非阻塞标志及有界重试，无新帧不重复缓存像素，不作为两秒普通采集错误宽限。Closed 和取消终止原 lifetime。

stop 先撤发送许可和捕获 gate，再请求 owner 释放事件 token、session、pool、D3D/WinRT 资源。线程实际完成后才确认清理；有界 join 超时保留未退出 owner，拒绝开始替代捕获。调用方丢弃尚未 join 的 owner 时，进程级 reservation 保留其句柄，待实际结束后再回收，不以 detach 冒充释放成功。权限已撤与资源清理已确认是两个事实。驱动内部调用未必可中断，不能据有界等待承诺任意驱动下的硬实时退出。

## 客户端状态与预览

`active` 继续表示 worker 存活。采集状态使用 `stopped`、`waiting_frame`、`active`、`resize_pending`、`failed`；旧后端缺少新字段显示未知。只有原生报告采集 active 且 `preview_valid=true` 时显示 LIVE。目标分辨率与帧率不代替实际输出；等待首帧、resize 和终止分别显示，清理未确认单独提示。

`source_generation` 是 opaque 十进制显示身份，不能用来授予捕获或发送权限。启动、停止、轮询和源列表刷新拒绝迟到响应；源消失后清除失效选择。三条本地预览读取入口均核对原 stamp/root，异步 JPEG 返回前再次检查；Canvas 在 generation 或有效性变化时清屏，并在 image decode 后拒绝迟到画面。正常 Pending 或“没有新帧”不被误判为 Closed。独立 GDI 观看也检查保留帧的有效性，仍属于 CPU 显示，不是 GPU 零拷贝。

## 阶段验证事实

阶段 16 本地源码集中门槛、归档推送及精确提交 CI 已收口。下表保留阶段 16 的原始自动门槛；真实窗口、音频设备和手机验收独立记录，不从本地或 CI 结果推定通过。

| 门槛 | 当前事实 | 证据 |
| --- | --- | --- |
| 前端 | TypeScript/Vite 生产构建、全量 Playwright **113 项通过**，2 workers；包含旧 DTO、首帧/resize/终止、迟到 start/帧/JPEG、选源失效和倒序刷新 | `stage16-frontend.log` |
| Core | **114 项通过**，含实际媒体路径与 guarded lease 生命周期回归 | `stage16-core-transport.log` |
| Transport | **30 项通过**，含 source/child fence、等待发送撤权、重传与队列计数 | `stage16-core-transport.log` |
| Video | 复审后 **104 项通过、3 项忽略**；忽略项不计通过，也不写成真实窗口已验 | `stage16-video-reviewed.log` |
| 根工作区 | 完整 **456 项通过、3 项忽略**，包含上述 Core/Transport/Video；不重复相加 | `stage16-workspace-final.log` |
| Tauri 集成 | **65 项通过、2 项忽略**，含真实 gate/codec/admission 的同尺寸换代与 Closed 精确停止回归 | `stage16-tauri.log` |
| 兼容与静态 | 无 Opus audio **48** / core **111**、两工作区严格 all-targets Clippy、fmt、发布契约与 Android 准备脚本 4 项通过 | `stage16-*-legacy.log`、`stage16-clippy-*.log`、`stage16-static.log` |
| 原生资源 smoke | 自有 WARP 2×2 纹理、WinRT 桥接与帧池生命周期 **1 项通过**，未调用 StartCapture | `stage16-wgc-warp.log` |
| Android ARM64 | Tauri Rust check **通过**；不等于 APK 打包、安装或手机音视频验收 | `stage16-android-rust.log` |
| 真实窗口及设备 | **未验收**；没有用本阶段合成或编译证据替代 | 待独立设备记录 |

源码与必要日志已归档至本地 ignored `.packaging/archives/20261209-strict-window-capture/`；源码提交 `cac5da7e97dc11d2a2245c57ec12b4efa00f9480` 已普通推送，CI run `48114774532` 三 job 均成功，证据见该归档的 `push.json` 与 `ci-final.json`。Stage15 的 Windows CI 曾失败，相关 fixed-tick 播放测试 fixture 已修复，本地门槛通过不追溯改变该次 CI 失败结论。详见 [实施台账](IMPLEMENTATION-PLAN.md)。

## 仍需完成

- 后续阶段继续按各自源码 SHA 核对自动门槛与 CI，不借用阶段 16 的成功；不推送构建产物或本地证据目录。
- 在明确选定的测试窗口上验证实际 WGC 像素、遮挡、移动、跨屏、缩放/resize、最小化、关闭、身份变化、取消和替换；记录源后端、线程/句柄、工作集和真实清理确认。
- 验证多屏 DPI、HDR/SDR、双 GPU、受保护内容、游戏、锁屏/休眠/恢复及驱动设备丢失。当前 BGRA8 软件路径不保证 HDR 色彩，不做 HDR→SDR tone map。
- 分段实施 GPU 缩放、NVENC/AMF/QSV、硬件解码与 D3D/wgpu 显示；60/120 FPS、端到端低于 50ms 和游戏资源占用均需真实测量。
- 阶段 17 源码与自动化门槛已收口并归档推送，远端 `main` SHA 为 `1fdb14f5ab0e049cfb5617b1622ba4117ec9dfba`；CI `48137988577` 的 Windows、Android signed APK/AAB、Docker 三个 job 均成功。manager 用例包含合成视频帧，不证明真实 WGC；receiver PCM 不证明物理扬声器输出。Android codec 已链接，但设备解码与实际输出仍待验证，不能把 OS 资格标志写成正在录音。Stage22B 已接入可选 SpeexDSP 软件 AEC worker 与最终输出参考；普通构建默认关闭，真实设备保持 Unaligned／旁路。真实 DeepFilterNet3 仍未实现，详见 [GAME-AUDIO.md](GAME-AUDIO.md) 与 [ECHO-CANCELLATION.md](ECHO-CANCELLATION.md)。

## 阶段 17 伴音联动（源码与自动化门槛已收口）

伴音授权绑定实际语音实例、原生共享绑定和原始进程身份。严格窗口要求使用实际 WGC owner 的 HWND/PID/线程/创建时间身份与进程 pin 匹配，不能在列应用时重新解析已复用的 HWND，也不能把 opaque 显示 ID 当许可。同进程/线程内 HWND ABA 的公开 API 边界继续适用，不能声称永久窗口身份。

WGC source root 下视频尺寸代与伴音使用不同 fresh child；resize/suspend/replace 撤旧伴音，首版要求用户显式重启。首次启用需要实际 PCM 编码与新视频 IDR，在精确 predecessor 共享替换事务中发布 `has_game_audio=true`；提交前取消只撤匹配 pending source/fence，原 `has_game_audio=false` 视频继续。提交后停止先撤伴音许可，再以新 IDR 发布 false，转换失败关闭精确共享。过期检查与当前精确 lease 的关闭在同一 publication 锁事务内完成，不能由旧取消或旧 deadline 关闭后继共享。`can_retry` 还要求当前 publication ready、manager 未关闭及实际清理/worker 结束，不能只依赖 cleanup 标志。显示器保留兼容视频路径，伴音显式选择应用或排除 LanVox 树，不自动捕获整个默认输出端点。

系统锁屏、挂起及输入桌面不可用通过现有 PTT owner 的独立生命周期 observer 撤伴音；无需启用全局热键，不另建隐藏窗口。普通 PTT、麦克风静音和 deafen 不撤伴音上行，实际 voice 停止另行撤权。恢复仅恢复可用 gate，不恢复旧授权。任务自有 L400/R800 include 音源已验证真实 PCM 和 exact stop/join；该证据不验证真实 WGC 窗口、exclude 普通桌面或 Windows→Android 端到端。

Stage17 当前集中证据：根全量 **503 pass/6 ignored**（Core 126、Audio 93、Video 104）及根严格 lint通过；无默认 feature Audio 73/Core 115；game-only Audio **81 pass/3 ignored**、Core **123 pass**，见 `stage17-game-only-final.log`；voice-only Audio **85 pass/3 ignored**、Core **118 pass**，见 `stage17-voice-only.log`。前端 **124 项及生产构建**通过，Tauri 常规 **75 pass/4 ignored**，native COM/FTM 与任务自有 include 各 **1 pass**，Tauri 严格 lint及 Android ARM64 Rust check 通过。manager 到真实 QUIC peer 的端到端 **1 项通过**：captured=16、encoded=16、admitted=15；记录 L400、L800、R400、R800 四个频率能量值；至少四帧同时满足 L400>10、R800>10、L400>4×L800、R800>4×R400，确认 frames_decoded>0 且视频尺寸为 160×90，并验证 exact join 与 peer metadata false。合成视频不证明真实 WGC，receiver stereo PCM 不证明物理扬声器发声。Android codec 已链接并纳入 CI，但设备验收仍待完成；源码及门槛已归档推送。音画共同 clock/统一调度独立后续实施，当前未实现。完整日志索引见 [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md)。

## 采集时间观测（Stage19A）

每个原始 CaptureSample 可携带独立的 source/acquired/ready 观测，与原 stamp 一同通过 latest 槽。WGC source 是 compositor 帧时间（SystemRelativeTime 已为100ns）；DXGI source 是按 QPC frequency 换算的 LastPresentTime；GDI 没有原生源时间，只记录 GdiFlush 后取得与 CPU 拷贝完成。全部为本机时钟，原始字段不进入 IPC 或媒体协议。

DXGI 重复图像保留原 source 并标 ReusedImage，不能因 legacy timestamp_us 更新而声称新源帧。异常源时间不会沿复用链重新变为可信；新有效 native 时间才可恢复。时钟倒退/缺失只影响测量质量，不改变捕获权限、时间戳或发送节奏。pipeline 的只读 getter 随 source/尺寸 stamp 退休立即隐藏旧观测；源/identity/gate 替换和 stop/start 清理最新值。

取得帧后处理区间和源图像年龄是不同测量，均不等于真实屏幕到屏幕延迟或音画同步。当前原生 viewer 是 GDI StretchDIBits CPU 绘制；绘制成功计数不证明 DWM 或显示器呈现完成。集中验证结果统一见 IMPLEMENTATION-PLAN.md；真实 WGC/DXGI 时间关系与跨设备同步仍需独立测量。
