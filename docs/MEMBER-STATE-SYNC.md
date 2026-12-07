# 成员状态实时同步补丁设计

设计日期：2026-12-08。状态：**阶段 1、2、3 及成员客户端展示通过本机门槛；阶段 4 共享生命周期、阶段 7 设备验收待完成**。前阶段源码提交 `c9276f2`、`f7f8184` 已普通推送。已接通无媒体 UDP 成员同步、已确认身份的 QUIC 可靠状态路径及 unknown/fresh/stale 展示；手机联通与共享生命周期仍需后续实施或验收。实际命令、通过数量与失败修复记录见 `IMPLEMENTATION-PLAN.md`。

## 实施前的问题证据（保留为设计依据）

| 文件 / 入口 | 当前行为 | 缺口 |
| --- | --- | --- |
| `crates/lanvox-proto/src/signaling.rs` | 定义 `MemberStateUpdate(PeerMemberState)`、`StartScreenShare`、`StopScreenShare` | 消息定义没有形成业务闭环 |
| `crates/lanvox-core/src/lib.rs` / `update_audio_state` | 改本机 AudioControls、本机成员及本地 RoomSnapshot | 没有发送给远端 |
| 同文件 / `EngineState::update_peer` | 根据 overlay 更新 RTT、直连信息，并递增远端成员 `state_version` | 接收方修改了发送者的逻辑版本，会压过真实远端状态 |
| `crates/lanvox-core/src/voice_session.rs` / `register_peer` | 收取 QUIC 控制，仅处理 Hello 身份检查与关键帧请求，其余忽略 | `MemberStateUpdate` 没有应用到房间状态 |
| `crates/lanvox-core/src/room_voice.rs` | 无麦克风配置也运行已认证昵称 / 指纹 presence | 不能只依赖媒体 QUIC 承载状态，否则无权限用户失去同步 |
| `apps/desktop/src-tauri/src/lib.rs` | 启停屏幕管线；PeerNodeDto 导出昵称与链路 | 不维护 core `active_stream`，DTO 缺远端 mute / deafen / share |
| `apps/desktop/src/components/RoomStage.tsx` | 本机静音图标；远端说话依据接收音频队列推断 | 远端状态不能完整显示 |

设计前的音频集成测试只证明本机 mute / deafen 能控制编码和播放；`RoomState::merge_member_state` 单元测试只验证数值 LWW。阶段 1、2 另行补充实际 UDP 同步和认证状态机测试，后续实施记录据各自门槛填写；原问题表不应解读为新增补丁后的实时状态。

## 范围与实施选择

第一版实现直连或 overlay 中继下的成员自有状态：昵称、mute、deafen、共享状态与共享元数据。沿用已认证端到端 QUIC，增加无媒体依赖的签名 UDP 状态通告，两条路径进入同一个合并入口。传递完整最新快照，避免丢失增量后长期状态错误。

暂不实现跨成员 Gossip、管理者代改状态、SuperNode 调度或纯 Docker 媒体。当前纯 Docker 媒体协议 guard 保持；Android 没有集成 tsnet helper 的事实保持。状态消息不授予麦克风、屏幕采集或成员管理权限。

不直接把收到的整个 `PeerMemberState` 覆盖进 RoomState。发送者自有状态与接收者网络观测分离，并通过已认证连接的身份关联。

## 消息与兼容协议

纯数据结构已位于 `lanvox-proto/src/member_state.rs`；旧 `PeerMemberState` 和旧控制消息保持可解码。阶段 3 新增 QUIC 枚举变体 `MemberStateUpdateV2(Vec<u8>)`，字节内容直接复用 UDP 的已签名规范二进制 State，跨路径共用 sequence 和 revision。**只有该连接收到合法且明确支持 v2 的 Hello 后才发送**，避免旧端遇到未知枚举后关闭整个控制流。Hello 的协议版本仍为 1，缺省能力为 false；false 不序列化。实际 CBOR 测试验证新旧 Hello 双向解码，未知变体不能发送给旧端。

拟定数据结构如下，具体 Rust 命名可在补丁审查时微调，语义和约束必须保留：

| 字段 | 语义 / 限制 |
| --- | --- |
| `protocol_version: u8` | 固定 2，未知版本拒绝 |
| `room_id: [u8; 16]` | 当前房间；不包含房间密钥或邀请码 |
| `peer_id: String` | 发送者当前 overlay ID，1–256 UTF-8 字节，不允许控制字符 |
| `session_id: [u8; 16]` | 每次成功进入房间生成随机值；不是墙钟，不比较大小 |
| `fingerprint: [u8; 32]` | 与该次 presence 身份的 QUIC 指纹绑定 |
| `sequence: u64` | 每次产生新的信封时递增，含周期重发；跨 UDP / QUIC 共用序列 |
| `state_revision: u64` | 只有本机自有状态实际改变才递增，从 1 开始 |
| `issued_at_ms: u64` | 沿用当前 ±30 秒时钟窗口，不能用远端时间测量 RTT |
| `state` | 昵称、mute、deafen、可选共享描述；没有网络 metrics |
| `mac: [u8; 32]` | 覆盖完整信封，域分离 HMAC-SHA256 |

共享描述包含现有 `StreamMetadata`、`stream_generation: u64` 和 `first_frame_id: u32`，详见共享生命周期。`is_speaking` 不进入第一版权威状态，继续由接收音频活动推导；后续若加发送者 VAD，只能作为显示提示。

签名采用 `HKDF-SHA256(room master_secret, salt=room_id, info="lanvox/member-state/v2")` 得到独立密钥。HMAC 输入使用固定域、固定字段顺序、大端整数和字符串长度前缀，不能依赖 JSON 字段顺序。`None` / `Some` 明确写入标签，所有可选字段都在 MAC 内。MAC 比较采用 HMAC 库恒时校验。

UDP 19444 同时识别现有 JSON `VoicePeerAnnouncement` 和独立的 v2 二进制报文。实施审查发现 JSON 数字数组与最大长度字段不能稳定满足 1200 字节上限，v2 改用固定 `LVMS` magic、版本 2、消息类型及字段长度前缀的规范二进制编码，不增加 CBOR 依赖。类型区分 state、challenge、response；类型和版本均纳入认证。保留原有 voice announcement 的格式、MAC 和发送周期。识别到 v2 magic 的畸形或未知版本报文直接拒绝，不退回旧 JSON 解析。codec 单独测试最大合法字段组合及尾部、截断、非法枚举拒绝。

v2 UDP datagram 硬上限 1200 字节，超限在序列化后拒绝发送、接收前拒绝解析，避免扩大现有 2048 字节 presence 接收缓冲。名称最多 256 字节、codec 最多 32 字节，单路共享结构固定，不允许任意列表或扩展 JSON。未知或未升级成员继续有旧版昵称 / 语音发现；其新状态显示为“未知”，不能默认为已确认未静音。

阶段 1 codec 的精确最大编码为 State 701 字节、Challenge 706 字节、Response 749 字节；测试保留逐项长度断言、完整往返、所有前缀截断和尾随字节拒绝。`protocol_version` 由包头携带，MAC 在 `MemberPacket` 外层，各消息体不重复保存这两项。

第一份有效 v2 签名状态只表示候选能力，挑战成功后才置 `member_state_v2` 能力位。双方各自发送和确认自己的状态，不必等待对方先确认，避免握手循环依赖。已确认 v2 状态后，旧版昵称通告只继续提供媒体发现，不能覆盖较新的 v2 昵称；旧端则始终沿用原有昵称路径。

第一版不发送旧 `MemberStateUpdate` 作为降级消息，也不把收到的旧消息视为 v2 权威状态。旧 `StartScreenShare` / `StopScreenShare` 继续可解码；v2 共享状态以完整 envelope 为准，不能由迟到的旧控制消息覆盖。

## 会话代、认证与防重放

每个 RoomSession 保存一个不可复用的本地 `room_generation`，每次重入、切换或离房均使旧代失效；所有异步发送、接收与共享回调必须携带或捕获该代。媒体 QUIC 因信任列表或设备重建不生成新的成员 session_id；它沿用同次房间 presence 身份。离房重新加入或进程重启必须使用新 session_id / presence 身份。

每个远端只保留一个已确认元组 `(peer_id, session_id, fingerprint)`，以及接收 `sequence` 高水位和 `state_revision`。仅看到不同 session_id 的签名广播不足以替换当前会话：房间 PSK 通告在允许时间窗口内可重放，随机 session ID 没有可比较的新旧顺序。

新会话确认采用接收者挑战：

1. 仅对当前 overlay peer 快照中存在且源地址匹配的发送者分配随机 32 字节 nonce。挑战绑定 room_id、发送者与接收者 peer/session、候选 fingerprint、目标 session_id，并使用独立 `lanvox/member-challenge/v2` 域签名。
2. 对方返回接收者 session、nonce 和本轮新生成的完整最新状态，并用 response 域签名；不重复编码两个最长 peer 字符串。本地待处理挑战保存完整身份绑定。验证响应对应本地尚未消费且未过期的挑战，源地址 / peer / 会话仍匹配，才安装响应中的新鲜状态与候选元组。有效响应消费 nonce；重复响应不再改变身份。仅回显 nonce 不能证明旧候选内容新鲜，不能直接安装先前缓存的候选状态。
3. 待处理挑战每 peer 最多 1 个，总量最多 64，5 秒过期；同候选失败后退避到 30 秒，不向未知源回包，不因单个新 datagram 刷新 nonce 导致合法响应一直失效。
4. 已确认元组只接受较大 sequence；较大 sequence + 相同 revision + 相同内容仅刷新在线新鲜度。相同 revision 但内容不同、较低 revision 或已退休 session 均拒绝。成员内容改变后才发布 RoomSnapshot。
5. 确认新 session 后清旧 revision、共享及相关解码状态。退出 overlay 或房间切换时移除该 peer 状态和挑战。不得仅凭远端高版本号创建一个不存在的成员。

QUIC 接收还必须验证 envelope.peer_id 等于证书 pin 关联的连接 peer_id，fingerprint 等于该连接指纹，而且属于已经确认的元组。不能使用 Hello 中自报的 ID 作为认证依据。UDP 与 QUIC 统一按序列去重；任一路径上的旧包都不能使状态倒退。

这里的 HMAC 证明持有房间 secret，不是独立用户身份：同房恶意成员理论上能签署其他人的 PSK 对象。overlay 源地址约束、接收者挑战与 QUIC pin 绑定降低伪造与重放机会，不应宣称实现了对同房恶意持钥者的账户级不可冒名。跨成员转发不在本版范围，不能去掉源绑定以方便 Gossip。

## 状态所有权、版本与资源边界

`EngineState` 增加独立成员同步 bookkeeping；`RoomState.members` 仍作为现有 UI 快照模型。建议对本机维护 `LocalMemberState` 的 watch 最新值，对远端维护已认证会话元组，不在音频实时回调中序列化或等待网络。

- `update_audio_state` 仅在实际 mute / deafen 或昵称 / 共享变化时增加 state_revision；DSP、增益和 per-peer volume 不广播。deafen 对本机有效 mute 的规则继续由现有音频逻辑约束。
- `EngineState::update_peer` 只更新本地测得 RTT、路由和直连信息，不再递增远端自有 state_version。合并远端状态时保留本地 metrics，不把对端自报估计带宽作为已测容量或拓扑权限。
- 远端 `PeerMemberState.state_version` 只映射当前已确认 session 的 state_revision；公共 `merge_member_state` 可保留，但实际网络入口必须先做上述身份与会话验证，并显式保留本地 metrics。
- sequence / revision 溢出时停止该会话的状态发送并记录一次错误，通过重新加入生成新代，不能饱和后继续复用同一版本，也不能 wrap 到旧数值。
- 对同一 peer 的候选新会话做有界管理，已退休 session 不允许直接重新安装。退休标记只在该 overlay peer 离开后释放；每 peer 最多保留 8 个会话代，超限关闭该 peer 的 v2 同步并记录一次诊断，等待明确离开 / 重入，不为攻击者无限扩容。
- 首次确认 peer、QUIC 建连或重连后立即发送完整最新状态；状态改变通过 watch 合并，默认最多 10 次 / 秒。presence 每 750 ms 重发一次完整状态，复用该轮已生成 envelope 向多个 peer 发送，避免无界任务和按目标重复编码。
- QUIC 每连接一个状态发送任务，使用最新值 watch 与 500 ms 发送超时，不持有 EngineState 或 RoomSession 锁等待。此超时只限制进入 transport 控制队列，不保证对端在 500 ms 内收到。接收用有界事件队列（最多 128 条），队列满时丢弃中间状态，后续完整快照补齐；禁止无限 spawn。
- 远端超过 5 秒无已认证状态标为 stale / unknown，清显示“正在共享”；overlay 离开时删除成员。对声称仍在线但没有媒体帧的成员保留独立“等待画面”提示，不能用状态心跳证明视频在推进。
- 不把房票、HMAC 密钥、nonce 全量或认证信封写入日志；只记脱敏 peer、错误类别及受限计数，避免每个坏包产生日志。

## 共享流生命周期

阶段 4 已采用 core 签发的不可自行构造 `LocalStreamLease`，通过 `begin_local_stream`、`publish_local_stream`、`stop_local_stream` 和 `send_video_packets_for_stream` 管理所属房间代及单调 stream_generation。没有活动房间的本地预览不发布远端共享状态，也不在后来入房时自动附着。

1. 开始 / 替换前清除上一共享状态。只有新管线成功启动并获得第一帧实际编码信息后，发布 codec、实际尺寸、fps、码率、stream ID、stream_generation 和 first_frame_id，不能直接拿用户目标尺寸假定编码成功。
2. 编码线程通过有界最新值通道通知主异步任务，不在采集线程等待 QUIC。设备丢失、持续采集错误或线程 panic 导致共享终止时，发布停止状态；短暂暂无帧显示等待，不凭一个空 poll 就声明停止。
3. 用户停止、替换失败、离房、主窗口关闭都清 active_stream，递增 revision，并清本地 preview；回调的 room_generation / stream_generation 不匹配时丢弃，旧采集线程不能清掉新房间或新共享。
4. 接收停止或新 stream_generation 时清 RemoteVideoRegistry 的该 peer 解码器、参考帧、统计、PLI cooldown。已经排队的 InboundVideo 携带接收时 stream_generation，解码前再次比较，旧代队列不能恢复已停止的画面。
5. 当前媒体包头没有 stream_generation。第一版沿用保留 stream ID 2，同一 presence 会话内保持 frame_id 连续单调，v2 共享描述携带 first_frame_id；以 RFC 1982 式 wrapping 比较拒绝新流之前的旧 datagram，等待合格关键帧才显示。停止时拒收该 peer 视频；在新描述到达前的帧允许丢弃并请求关键帧，禁止无限缓存待协商帧。
6. presence session 更替必须关闭 / 清理旧 QUIC 连接及解码队列，TLS 连接隔离旧包。半序号空间歧义或 frame timeline 无法保证连续时，重新建立媒体会话，不猜测旧包属于新共享。若实现阶段不能满足此约束，必须增加显式媒体代字段并完成协议版本升级，不能只清 preview 就宣称解决旧帧复活。

接收端 `active_stream` 表达发送者已认证的共享声明，`frames_decoded` / 新帧时间表达实际视频进展，两者分别展示。元数据不允许开启任意 codec 或改变已有解码尺寸上限；图像尺寸仍需在解码前验证。

## 拟修改文件与接口

以下是分阶段修改清单。阶段 1、2 先实施纯协议、状态机及无媒体 UDP 同步；QUIC、采集首帧和媒体代隔离分别由后续阶段完成。

| 文件 | 拟实施职责 |
| --- | --- |
| `crates/lanvox-proto/src/member_state.rs`（新增）、`src/lib.rs`、`src/signaling.rs` | v2 数据结构、消息变体与纯字段边界；保留旧消息 |
| `crates/lanvox-core/src/member_sync.rs`（新增） | HMAC 编码、挑战状态机、会话 / 版本去重、状态字段验证、stale bookkeeping；独立可测 |
| `crates/lanvox-core/src/lib.rs` | room_generation、本机 watch、远端统一应用入口、metrics 所有权、共享状态入口、退出清理 |
| `crates/lanvox-core/src/room_voice.rs` | 旧 presence 与 v2 challenge/state 的解析分发、能力确认、无麦克风同步、周期全量恢复 |
| `crates/lanvox-core/src/voice_session.rs` | 已认证 peer 控制事件与状态发送任务、能力门禁、重连快照、停止 / 新共享时视频接收代校验 |
| `crates/lanvox-core/src/tests.rs`、`voice_session_tests.rs` | 状态机、旧房间隔离、真实 QUIC 双端 / 晚加入 / 断线恢复测试 |
| `crates/lanvox-transport/src/quic.rs` | 维持64 KiB控制帧和有界队列；只补 v2 enum往返 / 旧对象兼容测试，不把应用身份规则放进 transport |
| `apps/desktop/src-tauri/src/lib.rs` | PeerNodeDto状态 / 新鲜度字段；共享启动首帧 / 停止 / 错误与room_generation接线 |
| `apps/desktop/src/lib/lanvoxApi.ts` | DTO类型与旧后端字段缺失默认“unknown”，不虚构同步结果 |
| `apps/desktop/src/store/useLanVoxStore.ts`、`components/RoomStage.tsx` | 成员徽标 / stale显示，保留本地volume，显示共享声明与画面活动区别 |
| `apps/desktop/tests/preferences-viewer.spec.ts` 或独立成员状态用例 | 远端mute / deafen / share / unknown状态的UI回归 |
| `docs/ANDROID.md`、`IMPLEMENTATION-PLAN.md` | 仅在相应门槛通过后补实现和验证记录，仍保留双真机边界 |

尽量使用现有 hmac / hkdf / sha2 依赖。若需直接依赖 rand 生成 nonce/session_id，在 core Cargo.toml 显式声明，统一更新根与独立 Tauri 锁文件并审查；不能依赖传递依赖隐式可用。

## 分阶段实施与验证门槛

| 阶段 | 具体补丁 | 必须通过的门槛 |
| --- | --- | --- |
| 0：冻结现状 | 当前源码阶段先过既有门槛、归档、提交；本文作为设计归档 | 不把本文列为已实现，不混入未验证源码 |
| 1：模型 / 认证 / 版本 | proto模型、纯member_sync、metrics版本修复 | 固定MAC向量、每字段篡改、错误房间 / 源 / peer、超长字段、NaN metrics隔离；挑战重放 / 过期 / 容量 / 换代；较大RTT更新不压过远端revision |
| 2：无媒体presence | capability与challenge、周期全量、stale | 两个 `devices: None` 且未启用语音配置的虚拟客户端使用真实回环datagram，限时内互见状态；丢包后全量恢复；旧voice announcement照常验证；新消息不给旧端发送未知QUIC变体 |
| 3：QUIC闭环 | 连接身份入口、watch发送、重连快照 | 双端真实QUIC、无需物理声卡；mute / deafen每次500ms目标内收敛，晚加入拿到当前快照，Bob不能声明Alice；变更风暴队列有界，黑洞peer不阻塞离房；相同信封跨UDP/QUIC去重 |
| 4：共享生命周期 | Tauri首帧、错误/停止、frame fence、registry清理 | synthetic capturer执行成功 / 失败 / 替换 / panic；真实packetizer+decoder验证停止后旧队列和旧datagram不能复活画面，新代关键帧恢复；离房回调不能污染下个房间 |
| 5：客户端展示 | DTO、React徽标、兼容unknown | DTO序列化契约；浏览器生产构建回归验证远端状态与stale，设备无权限仍可查看；旧后端无字段时正常显示unknown |
| 6：集中门槛 / 归档 | 两个Rust工作区、前端、Android | 格式、适当测试、严格lint与构建按主线程资源窗口串行执行；Android Kotlin/Rust编译结果单列；源码暂存审查后普通推送，产物仅本地归档 |
| 7：设备验收 | Windows↔Android、允许/拒绝录音、网络切换 | 双真机实际音视频、状态徽标、共享停止/恢复、后台/锁屏/权限撤销；实测延迟与失败路径记录，不由单机测试替代 |

回环集成测试每个整体用例设最长 15 秒超时，等待观察条件而非固定长sleep；尽可能使用 `127.0.0.1:0` / `[::1]:0` 和每测试独立房间。网络故障由可注入socket实现控制，避免改系统防火墙、路由或占用固定公共端口。测试必须显式shutdown所有会话和任务；不能因断言失败留下音频设备、监听或后台循环。

阶段 3 的500ms是本机自动测试收敛目标，不是跨运营商SLO。未通过阶段 4 时不得宣传共享成员状态生命周期完成；未通过阶段 7 时不得宣传Android双真机验收完成。每阶段实际命令、结果、已知失败与提交号由主线程追加实施台账，本设计不预填通过结果。

## 阶段 3 实施说明

QUIC 只给 UDP 已经挑战确认的 `(peer_id, session_id, fingerprint)` 提供另一条完整 State 传递路径。`receive_confirmed` 不创建候选、安装新 session 或回答挑战，收包身份取自证书 pin 映射，不能由 Hello 自报；两条路径共用高水位，重复包不延长 freshness。每个事件还携带房间代和连接 finished token，退出或替换连接立即使已排队事件失效。

新 session 确认后，旧媒体连接同步退役；不可变 TLS allowlist 重建前拒绝旧 connector 的新拨号与进行中的注册。presence 过滤与已确认指纹冲突的旧媒体通告，托管启动不再把旧服务通告缓存重新并入可信集合。旧节点尚无已确认 v2 指纹时，保留原 PSK、实时源地址校验及媒体发现路径。独立的身份变更标记保留实际媒体安装记录，确保新 pin 尚未到达或媒体配置关闭时仍能清理旧实例。

真实房间重入测试发现一个已有停机缺陷：旧 connector 持有视频发送端时，解码 worker 的阻塞接收不会随任务 abort 退出。现用独立 Notify 唤醒这一 worker，停止不依赖所有 connector 被释放；仍只有一个解码 worker 和容量 256 的媒体队列。回归先解码真实合成帧以确认线程已经启动，再保持 connector 存活验证有界停止。集中验证结果见实施台账，失败日志与修复证据保存在本地归档。

阶段 3 当时尚未实施首帧声明和视频代门禁；阶段 4 的实现与边界见下节。

## 阶段 4 实施说明

桌面将成功编码且完成整帧分包的实际封套信息放入容量 2 的通道。首个被转发的关键帧先发布共享声明，再发送视频；H.264 奇数尺寸裁边后的实际宽高由封套读取。窗口尺寸、帧率或码率元数据改变时，丢弃不能独立解码的帧并请求关键帧，在关键帧上签发新 lease、增加 stream_generation 并重新声明。旧 lease 的停止、排队发送和离房回调均不能作用于新共享。

共享期间所有编码器复用同次 presence 的 `FrameTimeline`，包含替换和 H.264/LVSC 切换，不能只改外层 packet header。预留号码不重复；编码失败留下的空洞触发关键帧恢复。总预留达到 `2^31` 时关闭发送并提示重新入房，避免半序空间歧义；新入房创建新 timeline。该机制保护合规发送端的生命周期，不把带房间密钥的恶意发送者视为可信画面来源。

停止、持续采集错误（连续错误达到 2 秒）、panic、任务取消和离房都会撤销自己持有的 lease。单个 `Ok(None)` 不等同停止；错误之后成功产出帧会重置错误计时。采集线程退出先撤销声明，再停止管线并清 preview；停止路径 join 采集线程。采集器自身无限阻塞仍需平台设备层提供可取消能力，本阶段不承诺绕过任意阻塞的第三方实现。

已认证声明先安装接收政策，再向 UI 发布。明确停止安装 tombstone；解码队列持有 opaque token，解码时在 registry 同一锁内复核，旧队列和旧 datagram 不能清除停止状态。decoder LRU（8 路）、空闲回收、语音实例重建与 `clear_decoders` 保留政策（最多 64 peer），真实 overlay 离开先退役旧连接再 forget。stale 只清共享展示，不等同明确停止，不降低已安装序号门禁。无效视频 codec、尺寸或倒退的代关闭视频，但仍应用合法昵称和音频状态。

standalone 语音转换为托管 presence 前，先停止其持有独立 legacy registry 的旧实例，再安装 bridge 共享 registry，防止后来声明只约束另一个未被解码线程使用的 registry。已入 transport 的 PLI 无法撤回，停止竞态最多产生多余关键帧请求，不能恢复旧画面。

元数据变化使用 `replace_local_stream(&old_lease)`，在同一次核心 state 写锁内校验旧 authority 并签发替换 lease。不能把 `is_local_stream_current` 与不带旧 lease 的 `begin_local_stream` 分开调用来替换：两次调用间离房重入会使旧采集回调获得新房间权限。定向核心回归验证旧、停止及跨房间 lease 的替换均失败且不改变当前快照与代计数；桌面四项生命周期回归及两工作区严格 Clippy 在该后续修复上通过。

兼容性：从未确认 v2 的旧节点继续沿用 legacy 媒体。已经确认 v2 的节点，其 `active_stream: None` 是停止权威；阶段 1–3 的过渡版本虽然支持 v2 状态，却没有发布采集生命周期，因此它们发出的视频会被升级后的接收端拒绝。需要两端升级才能使用 v2 共享，不能宣称对所有旧 v2 版本共享兼容。认证声明和实际新帧活动仍分别展示，声明不证明视频持续推进。

集中测试与 Android 编译结果见实施台账；本机合成采集、真实编解码和回环 QUIC 不替代 Windows↔Android 或跨运营商设备验收。
