# 共享伴音：进程 loopback 与独立 GameAudio

2026-12-09，Stage17 源码与自动化门槛已收口并归档推送：远端 `main` SHA `1fdb14f5ab0e049cfb5617b1622ba4117ec9dfba`，CI run `48137988577` 的 Windows、Android signed APK/AAB、Docker 三个 job 均成功；CI 证据保存在 `.packaging/archives/20261209-stage17-game-audio/ci-final.json`。本文描述实现契约和验证边界。真实 WGC 伴音绑定、Windows/Android 设备上的实际捕获与物理输出、系统事件设备矩阵以及音画同步仍待独立验证，不以源码或 CI 成功代替。

## 用户授权与平台边界

伴音默认关闭，不保存 enabled/grant，不因启动、导入缓存、重新入房、重连或恢复自动开启。Windows 原生主窗口显式选择范围、取得原生选择列表后点击开启：

- `include_process_tree`：指定应用及其子进程，使用原生固定进程句柄与创建时间，不接受 JS PID。严格窗口的选择需与实际 WGC owner 的窗口进程身份精确关联；Monitor 视频允许单独选择应用。
- `exclude_lanvox_tree`：排除固定 LanVox 进程树的宽域模式，可能包含通知及其他应用的声音；必须显式选择，无默认 endpoint fallback，也不承诺消除全部物理回声。

仅原生 Windows 提供发送采集；浏览器不伪造伴音采集或播放。Android 不发送进程 loopback；接收 codec 已链接并纳入 signed APK/AAB CI 构建，但尚未在 Android 设备上验证解码与实际物理输出，不承诺真机可听。专用 process-loopback 文档最低 Windows build **20348**，不是 20H1/build19041；通用 `ActivateAudioInterfaceAsync` 正文另有 20438 表述差异。OS 资格不证明 factory、激活、格式或真实 PCM 成功，最终以实际原生结果为准。

## 媒体与许可

GameAudio 独立于人声，固定 stereo 48kHz、20ms（每声道 960 frame），使用独立 Opus 协商及 stream 3。body 为 26..1024B：profile 1B、认证 member session 16B、非零 share generation 8B、完整 stereo Opus 1..999B。Hello 的 `game_audio_stereo_v1` 与 voice codec 独立；必须同时具备当前认证成员、fresh 共享声明和协商能力，旧成员/旧会话/旧代包不等待授权、不降级混入 voice。

Native preparation 绑定精确共享 predecessor 与实际 voice operation。首有效 PCM（全零 silent 块也算）经真实 codec 编码后，与新视频 IDR、精确共享替换、`has_game_audio=true` 发布和 game lease 安装组成原生事务，前端不能用多个 IPC 拼授权。提交前取消只撤精确 pending source/fence，原本 `has_game_audio=false` 的视频继续发布，不把未提交伴音的取消当作已发布伴音的停止。提交后停止先同步关闭 source/fence，再请求新 IDR 发布 false；转换失败关闭精确共享。取消按 source/fence 身份匹配；过期检查与精确当前 lease 的关闭在同一 publication 锁事务内完成，不能先检查再无条件关闭后继共享。换源、resize/suspend/replace、离房、实际 voice 停止/重建、目标退出均退休旧许可；首版要求用户重新开启，不迁移旧授权。

严格窗口视频和伴音使用同一 source root 下两个 fresh child；Monitor 的伴音独立 root/child 仍绑定同 room 与精确 share。发送队列保留原 fence，最终提交复核；已经被 Quinn/OS/网络接纳的数据不能追回。

## 原生状态与清理

`start_game_audio` 预留单 owner 后立即返回 operation/preparing，worker 继续激活、取 PCM、编码和发布。状态由原生报告：

| phase | 含义 |
| --- | --- |
| `disabled` | 尚无采集授权 |
| `preparing` / `activation_pending` | 已预留或等待系统激活，尚不能证明取得 PCM |
| `ready_no_packets` | 激活及格式准备完成，尚未取得首有效 PCM |
| `live` | 本机取得有效 PCM，可能是 silent 块；不代表已发送或远端可听 |
| `stopping` / `cleanup_unconfirmed` | 已停止或正在撤权，但资源清理尚未确认，禁止重试 |
| `stopped` / `failed` | 操作终止；仍需同时检查 `cleanup_confirmed` 和 `can_retry` |

独立 `publication_state` 为 `not_published`、`preparing`、`committed`、`retired`。committed 只证明共享事务提交，不代表远端收到、输出回调发生或扬声器可听。计数分别记录 captured/encoded/admitted 与 received/decoded/rendered，不能互相替代。

Windows 激活无 Cancel：超时先撤权，仍保留 operation、参数和 handler，排空晚 completion，释放 callback/COM 后实际 join owner 才确认清理。Drop 未完成 owner 进入进程级单槽 quarantine。Busy 操作只有自身任务结束且注册槽查询实际 join 已结束 orphan 后才恢复重试；空槽证明不能代替活动 owner 的精确 join。系统锁屏、会话断开、挂起或输入桌面不可用通过现有 PTT HWND owner 的独立 observer 撤伴音；不需启用全局热键，不创建第二个隐藏窗口。监视启动失败 gate 保持关闭，恢复不恢复授权。

`can_retry` 还要求 manager 未关闭且当前精确 publication 已准备好接受新伴音；存在 operation 时须同时确认其清理及 worker 结束。仅有 `cleanup_confirmed=true` 或注册槽为空不能证明视频共享已恢复到可重试状态，前端仍需检查支持状态、当前 context 与显式选择。

## IPC 与客户端状态

采集/接收命令只授权主窗口本地 WebView，独立 viewer 不拥有采集命令。外层参数遵循 Tauri camelCase，request 与 DTO 为 snake_case：

| 命令 | 参数 |
| --- | --- |
| `list_loopback_selections` | 无参数；返回 opaque `share_binding_id` 和 `selection_id` 列表 |
| `start_game_audio` | `{request:{mode,selection_id,share_binding_id}}`；exclude 的 selection_id 为 null |
| `stop_game_audio` | `{operationId}`；只撤精确 operation，旧 stop 不撤新操作 |
| `get_game_audio_status` | 无参数 |
| `select_game_audio_peer` | `{peerId:string|null}`；null 显式关闭接收选择 |
| `set_game_audio_volume` | `{peerId,volumePercent}`；整数 0..200，与 voice 独立 |
| `set_game_audio_muted` | `{peerId,muted}`；独立伴音接收静音 |

mutation 返回完整状态。`supported` 来自实际 codec/接收通道，`capture_supported` 还要求 Windows 发送接线与生命周期 gate 可用，不是 OS 候选标志。DTO 包含 context 的 room/voice/share binding、phase/publication、requested mode、opaque operation/source、app label、share generation、reason、cleanup/retry、revision、计数和 receivers。十进制字符串仅显示 u64 身份/计数，不授予权限。receiver 带 peer、member session、share generation、声明新鲜度、计数、独立音量和 mute。

缺失/畸形/旧 DTO 显示 unknown，禁止开启与重试，不伪造 disabled 或已清理；可保留可信 operation 供精确停止。前端 room/voice/source 变化、选源刷新、轮询和 mutation 均用本地 epoch/serial 拒绝迟到响应，授权草稿失效后不自动重放。

## 人声与本地播放独立

PTT 和麦克风 manual mute 只控制人声；实际 voice 停止或重建会另行撤伴音。deafen 关闭全部本地输出并清输出游标，不撤销或恢复已授权 game 上行。当前接收端显式选择一路伴音，volume 0..200% 与 mute 独立于 peer voice 控件。未选择、成员离开、声明失效或 source 退休都会拒绝旧包/旧输出。独立立体声采样与 voice 混音已接入，但统一音画时钟/调度器尚未实现，不能据此承诺 AV 同步或端到端延迟。

## 当前验证证据与未完成项

Stage20A 已接入原生 input/output callback 的本机观测，并通过本地集中门槛。每次设备绑定各有独立、可永久退役的 input/output 队列，`AudioRuntime::device_clock_snapshot` 只读取当前原生设备；虚拟输入输出、detach 和 stop 不产生 native callback 观测。队列满丢观测并显式计数，不影响原 PCM、音量、授权或播放调度。计数是观察到的原生完整帧，包含合法静音，不表示声学播放，也不替代本节的 receiver PCM 门槛。WASAPI 关系只是 CPAL 报告估计；Android 不对不同时间域相减。该快照没有进入前端 DTO，音画统一时钟与调度尚未实现。Stage22B 已接入可选 SpeexDSP AEC worker 和最终输出参考，但真实设备保持 Unaligned／保真旁路，不开放通用设备开关。Stage20 验证结果以实施台账收口记录为准。

日志位于本地 ignored `.packaging/validation/`，不随源码推送：

- 根工作区全量 **503 pass / 6 ignored**，含 Audio **93 pass / 3 ignored**、Core **126 pass**、Video **104 pass / 3 ignored**；根严格 lint 最终通过。日志为 `stage17-workspace-final.log`、`stage17-workspace-clippy-final.log`。旧 tone RMS 用实际播放进展收敛后已随全量复验，保留原声学阈值。
- 无默认 feature：Audio **73 pass/3 ignored**、Core **115 pass**，见 `stage17-no-features.log`；旧测试 import 的两项 unused 警告已按 cfg 修正。game-only Audio **81 pass/3 ignored**、Core **123 pass**，见 `stage17-game-only-final.log`；voice-only Audio **85 pass/3 ignored**、Core **118 pass**，见 `stage17-voice-only.log`。
- native COM/FTM **1 pass**；任务自有音源 include **1 pass**，验证左声道 400 Hz（L400）、右声道 800 Hz（R800）实际捕获与 exact stop/join，未采普通用户桌面。
- Frontend 生产构建和 **124 项 Playwright** 通过，见 `stage17-frontend-build-final.log`、`stage17-frontend-final.log`；IPC mock 不证明原生采集闭环。
- Tauri 常规测试 **75 pass/4 ignored**，见 `stage17-tauri-final-retry.log`；严格 lint 已通过，见 `stage17-tauri-clippy-final-retry.log`。manager 到真实 QUIC peer 的端到端 **1 项通过**：captured=16、encoded=16、admitted=15；记录 L400、L800、R400、R800 四个频率能量值；至少四帧同时满足 L400>10、R800>10、L400>4×L800、R800>4×R400，确认 frames_decoded>0 且视频尺寸为 160×90，并验证 exact join 与 peer metadata false。此前立即查询 peer 视频得到 `None` 是 fixture 未等待实际解码进展；旧失败日志保留。合成视频不证明真实 WGC，receiver stereo PCM 不证明物理扬声器发声。日志为 `manager-e53e4f6b11194411814d14fe86b8453f/manager.log`。
- Tauri 严格 lint、Android ARM64 Rust check、Android codec 链接与 signed APK/AAB 构建均通过。Stage17 已归档并推送；Windows/Android 实际设备输出、exclude 普通环境范围、真实 WGC 伴音绑定、系统事件与设备矩阵仍待验收。音画共同 clock/统一调度独立后续实施，当前未实现。

源码与必要日志已归档至 `.packaging/archives/20261209-stage17-game-audio/`；远端 SHA 与 CI 三 job 证据见 `push.json` 和 `ci-final.json`。完整分段状态见 [IMPLEMENTATION-PLAN.md](IMPLEMENTATION-PLAN.md)，窗口权限和 Stage16 历史见 [WINDOW-CAPTURE.md](WINDOW-CAPTURE.md)。源码和自动化门槛已完成，外部设备验收仍未完成。
