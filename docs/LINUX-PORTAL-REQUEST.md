# Linux portal 请求协议层（Stage24C2 前置切片）

## 当前状态（2026-12-11）：2022e68 四 job 闭合；Linux strict lint 失败，无新包

精确 `2022e68c9af9b040c6ac9c3e9d459bdd95cf4714` 的 [CI 48622916122](https://github.com/YGHFv/LanVox/actions/runs/48622916122)：Windows、Android、Docker成功；Linux Tauri strict lint因 `linux_fd_import.rs:2` 与 `lib.rs:32` 重复 Linux `cfg` 失败。Windows core149/legacy138、Tauri118/6ignored；Linux root150、legacy139、Tauri160/6ignored均无测试失败，新增C8a 10项与C8b 10项+2 doctest通过。审计后本地已删除重复内层cfg，下一SHA待验证。

Linux lint失败使vault10、C2/C3/C4、GTK/portal联合六组、C5和Debian构建/上传全部skipped；本SHA无新`.deb`。完整精确计数与`54ca0c5`、`9f124a7`、`e87edf0`历史见[实施台账](IMPLEMENTATION-PLAN.md)。C8c当前仅本地集成/独立审查与helper/core探针，未进精确SHA CI；下一拟推送含C8c、单行修复与状态docs，不含C8d1。Linux发送、PipeWire真实owner/帧、Wayland、D01–D12及长期性能仍未完成。

## 历史 54ca0c5（2026-12-11）：联合门槛失败，无新 Debian 包

精确 `54ca0c51c07161c84263d6cd9a0a1a929c37c805` 的 [CI 48614821613](https://github.com/YGHFv/LanVox/actions/runs/48614821613) 四 job 已结束：Windows、Android、Docker 成功，Linux 因新增 GTK/portal 联合原生门槛失败。Linux Tauri 普通测试 **150 passed / 0 failed / 6 ignored** 与严格 lint 通过；C2/C3/C4 独立原生门槛、十次 vault 和 C5 诊断均通过，C5 仍为 `production_approved:false`。

联合门槛 **0 passed / 1 failed / 0 ignored**：GTK application 重复注册到 `/org/gtk/Application/anonymous`，对象已导出。runner **自有进程回收已确认（owned cleanup confirmed）**；回收成功不代表联合测试通过。Debian 构建/上传 **skipped**，无本 SHA 新包可审核。完整计数、日志与历史 `9f124a7` 成功、`e87edf0` 失败统一见[实施台账](IMPLEMENTATION-PLAN.md)。

GTK fixture 最小修复已落盘，下一修复精确 SHA 的编译、lint、普通及原生门槛、跨平台 CI 与新 Debian 包仍待独立验证。Linux 系统屏幕发送继续禁用；原生 PipeWire、真实帧、Wayland、D01–D12 与长期性能未完成。

## 历史 9f124a7（2026-12-11）：四平台及精确 Debian 审核成功

精确 `9f124a722ef467aaaaa101036309c0182cecd4f3` 的 [CI 48609287735](https://github.com/YGHFv/LanVox/actions/runs/48609287735) 四 job 成功，C7a retained join/父窗口 dispatcher 的普通与独立原生门槛通过，Tauri **144 passed / 0 failed / 5 ignored**。该 SHA `.deb` 只读审核通过，SHA256 **`70f7bb559937f7d79b40b004ad8caec3665f4452ca0595b50883cdd9830dcc3f`**，证据 `.packaging/validation/9f124a7/`，包 `.packaging/archives/20261211-stage24c7a-linux-9f124a7/`。未安装或启动。此历史成功不覆盖后继 `54ca0c5` 联合门槛失败或其缺失包。

以下保留各精确 SHA 当时状态；“下一切片/待验证”仅表示当时，不覆盖顶部当前结果。

## 历史 e87edf0（2026-12-11）：Linux C5/C6 与包通过，Windows PTT 失败

精确 `e87edf0d87d130a53ba8e20b6bd19f6d60a9a2cc` 的 [CI 48604355602](https://github.com/YGHFv/LanVox/actions/runs/48604355602) 四 job 均已结束：Linux、Android 签名 APK/AAB、Docker 成功，Windows 失败，**不是全平台通过**。Windows legacy core **137 passed / 1 failed / 0 ignored**，`native_ptt_startup_and_global_gate_stop_actual_encoder_without_soundcard` 在 `tests.rs:3996` 检查编码计数时实际 **2**、预期 **1**；其后根 lint、可选 echo、Tauri 测试/lint、前端、Windows 安装包与 artifact 步骤均 skipped。后继测试同步修正不能改写本轮失败收据。

本 SHA Linux 根工作区 core **150 passed / 0 failed**，FEC 回归明确 `ok`；根严格 lint、legacy core **139 passed**、可选 echo 通过。Tauri **132 passed / 0 failed / 5 ignored** 与严格 lint 通过，四项 C6 纯 observer 测试明确通过；C3/C4 原生测试执行了本 SHA 内的观察通知断言。十次独立 vault runner 各自新建 fixture，每份日志均有两个显式 native 测试通过；C2、C3、C4 各 **1 passed / 0 failed / 0 ignored**，自有进程回收确认。默认 ignored 项不算原生执行，单项测试内部矩阵不虚增通过数。

[C5 PipeWire CI 诊断](LINUX-PIPEWIRE-QUALIFICATION.md) 的 C11 严格编译和四个独立子进程案例实际完成并回收：early `NULL/ENOTSUP(95)`、late `NULL/EEXIST(17)` 均为 `no_eof_in_350ms`；success 显式 disconnect 后在 context/child 仍存活时观察 EOF；halfclose 观察 native error 与显式 disconnect 前 EOF。每例调用前后真实加载库的 path/device/inode/SHA256/build ID/dpkg 归属一致，唯一 native protocol 模块，二进制及源包版本 `0.3.48-1ubuntu3.2`。apt 实际安装记录只含相关库、dev、modules，未安装 pipewire/pipewire-bin/pipewire-pulse/wireplumber daemon 包；此结论仅覆盖安装事务。`production_approved:false`，有界未见 EOF 不提升为生产 FD 所有权保证。[C6](LINUX-PORTAL-SUPERVISION.md) 仍是只读租约观察，不是完整 supervisor 或原生采集。

本 SHA `.deb` 已独立下载并只读检查：`lan-vox` `0.1.3` `amd64`，ELF x64、desktop 与 32/128/256 三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与元数据一致，CI `ldd` 无缺失库；source-head 精确、source-status 为空。包 SHA256 **`22e9dedcc2064014d723033539bd95fec778ce713cbb2f77f6166327d55f1b9b`** 与 `SHA256SUMS` 一致，元数据与 gate 逐字节一致。最终 receipt、完整 Linux/Windows 日志、十份 vault、C2/C3/C4、C5 身份与四案例、只读检查保存在 `.packaging/validation/e87edf0/`；包保存在 `.packaging/archives/20261211-stage24c56-linux-e87edf0/`，未安装或启动。Linux 包通过不覆盖 Windows 失败。

下一切片 [C7a retained join](LINUX-PORTAL-JOIN.md) 和父窗口 dispatcher 接口源码/测试已集成，本轮同时包含 PTT 测试同步修正；未来精确 SHA 的编译、严格 lint、纯测试、C2/C3/C4 新矩阵、十次 vault 与跨平台 CI 仍须独立验证，不能继承 `e87edf0`。这些接口不是完整 supervisor、原生 PipeWire owner 或系统屏幕发送。Linux 发送继续禁用；Wayland、真实帧、D01–D12 与长期性能目标未完成。

历史 C4 基线：精确 `c904d87dd4dd8e74937443d86804ce4fe5540b7d` 的 [CI 48600005177](https://github.com/YGHFv/LanVox/actions/runs/48600005177) 已四 job 全结束且全部成功：Windows、Android 签名 APK/AAB、Docker、Linux。Linux 根工作区通过（core **150 passed / 0 failed**），根严格 lint、legacy（core **139 passed**）、可选 echo 通过；Tauri **128 passed / 5 ignored** 与严格 lint 通过，新增纯测试 `remote_fd_wire_shape_index_and_message_ownership` 明确 `ok`。十次独立 vault runner 各自新建 fixture，每份日志均有两个显式 native 测试通过；C2、C3 与新增 C4 `private_bus_owned_remote_fd_lifecycle` 各 **1 passed / 0 failed / 0 ignored**，runner 均确认自有进程回收。默认 ignored 项不计为原生执行；C4 单项测试内的矩阵不另虚增通过项数。

本轮精确 SHA 的 `.deb` 已下载并只读检查：`lan-vox` 版本 `0.1.3`、`amd64`，ELF x64 可执行文件、desktop 入口与三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与元数据一致，CI `ldd` 无缺失库。包 SHA256 为 `3c19e982612c80175bb5eef23ca4dcd838d80794264ef050c6d586a6441ffc16`，与 `SHA256SUMS` 一致；source-head 为本提交，source-status 为空。最终 receipt、完整 Linux 日志、逐份 gate 与包检查保存在 `.packaging/validation/c904d87/`，包在 `.packaging/archives/20261211-stage24c4-linux-c904d87/`，未安装或启动。

[C4 owned remote FD](LINUX-PORTAL-REMOTE.md) 已取得本 SHA 的 Linux 编译、严格 lint、纯解析与显式私有 bus 生命周期证据，覆盖本切片 FD 所有权合同。它未连接原生 PipeWire、未取得像素、未完成 GTK 父窗口监督集成或 native capture thread join。Linux 系统发送继续禁用，Wayland、D01–D12 与长期性能目标仍未完成。

该历史基线之后，C5 CI 诊断与 C6 只读 observer 已在 `e87edf0` 取得独立 Linux 证据，但同轮 Windows PTT 失败；详见顶部当前记录。后续 C7a/父窗口 dispatcher 仍待新精确 SHA 门槛。

历史基线（不含 C4）：精确 `6866ebf82984f30cca9e1ec66f0fde0c0688ebfe` 的 [CI 48595248730](https://github.com/YGHFv/LanVox/actions/runs/48595248730) 已四 job 全结束且全部成功：Windows、Android 签名 APK/AAB、Docker、Linux。Linux 根工作区测试通过，FEC 回归明确 `ok`，core **150 passed / 0 failed / 0 ignored**；根严格 lint、legacy、可选 echo、Tauri **127 passed / 4 ignored** 与严格 lint 均通过。十次独立 vault runner 各创建新 fixture，十份日志每份无服务与私有 keyring 两项 native 测试均显式通过；C2 私有 bus 与 C3 私有 Xvfb 各 **1 passed / 0 failed / 0 ignored**，runner 均确认自有进程回收。普通测试中的 ignored 项不计为原生门槛通过。

该历史 SHA 的 `.deb` 已独立下载并只读检查：`lan-vox` 版本 `0.1.3`、`amd64`，可执行 ELF x64、desktop 入口与三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与包元数据一致，CI `ldd` 无缺失库。包 SHA256 为 `f4593ead1824bb0734a2fd0bc764584eda821c043faf4df6dcdc0417c74171b2`，与 artifact `SHA256SUMS` 一致；source-head 与本提交一致。最终 receipt、完整日志、逐份 gate 日志和检查证据保存在本地 `.packaging/validation/6866ebf/`，包保存在 `.packaging/archives/20261211-stage24-linux-6866ebf/`；未安装或启动。这些历史结果与包哈希仅属于 `6866ebf`，不作为本轮 C4 的证据。

当前 C5/C6 Linux 证据、Windows 失败及下一 C7a/父窗口接口边界见顶部；历史基线不替代新切片门槛。

以下保留既有版本的成功与失败记录；旧 SHA 的待执行状态不覆盖顶部当前快照。

`linux_portal_request` 实现 ScreenCast 的 CreateSession、SelectSources、Start 及会话保留与撤销。源码 `0d3b2cc` 已通过真实 Linux 编译、严格 Clippy 和解析测试；Tauri 测试为 **112 passed、3 ignored**，其中私有 bus 生命周期测试仍为 ignored。该轮随后在 vault 第 1 次资格验证失败，C2 私有 bus 门禁与 `.deb` 构建未运行，因此不能宣称 C2 生命周期已通过。前序 C1 原始像素及真实 H.264/认证 QUIC 回归通过，也不代替 portal 协议验证。

提交 `611cd0a` 已将 portal 步骤改为：未取消且 Tauri 严格 Clippy 成功时独立执行，即使 vault 运行失败也可收集 C2 结果；vault 失败仍判整个 Linux job 失败并阻止打包。它与固定 schema 修复已随 `82bb1a1` 送达 main；[CI 48501052643](https://github.com/YGHFv/LanVox/actions/runs/48501052643) 在更早的 root core 恢复视频测试失败，Tauri 和两个私有 bus 门槛仍未执行。后续 CI 将 root/Tauri 独立门槛分别收集，失败仍阻止打包。

本切片尚未接入 GTK 父窗口导出、PipeWire、帧采集、ScreenShareManager 或产品入口，Linux 屏幕发送继续禁用。

`8138928` 的 [CI 48507818182](https://github.com/YGHFv/LanVox/actions/runs/48507818182) 已完成：Windows、Android、Docker 成功；Linux Tauri **127 passed / 4 ignored**、strict lint、凭据库十次独立验证及 C3 私有 Xvfb 成功，C2 失败并阻止 `.deb`。失败位于外来同序号回复的 client ingress 等待；私有 dbus-daemon 明确拒绝 `requested_reply=0` 的 Error。原 wildcard allow 默认只允许 requested replies，测试消息没有抵达客户端。现仅在 C2 自有总线配置中显式允许 MethodReturn/Error 的 unsolicited send/receive，保留生产 sender/serial/destination 校验、原超时和隔离监督。该轮结束时修复后的完整生命周期门槛仍待新 SHA Linux CI，保留旧 SHA 失败记录。

修复提交 `167f13d56d4680c99a16514554c6270f1a41d223` 的 [CI 48589781785](https://github.com/YGHFv/LanVox/actions/runs/48589781785) 已四 job 全结束：Windows、Android、Docker 成功，Linux 失败。Tauri **127 passed / 4 ignored** 和严格 lint 通过，C2 `private_bus_owned_request_lifecycle` 显式 **1 passed / 0 ignored** 且自有进程全部回收，首次取得包含 foreign reply 实际 ingress 与 genuine 完成的修复后原生矩阵证据；十次 vault 与 C3 也通过。Linux 唯一失败步骤为根测试，core **149 passed / 1 failed**，FEC 用例的 no-FEC peer PLC 断言失败；该轮结束时测试同步修正已通过本机门槛，新 SHA Linux 结果仍待执行；后续结果见顶部精确 SHA 记录。`.deb` skipped，没有该 SHA 新包。

`8d19a5c` 的 [CI 48504364997](https://github.com/YGHFv/LanVox/actions/runs/48504364997) 根 core **150 passed**、legacy core **139 passed**、Tauri **121 passed / 4 ignored**。随后父窗口 `await_parent` 取消守卫的 capture 警告导致 Tauri strict lint 失败，vault、C2/C3 原生门槛及 `.deb` 未执行；这轮结果不能代替原生协议验证。

调用者提供专用 zbus connection 和仍有效的父窗口标识；适配器不会自行连接用户 bus。它先订阅 owner 变化，再解析并固定原 unique owner，按 connection 的 unique sender 与单调 token 预测 Request/Session 路径。成功方法返回、信号 sender/header 和精确路径均检查；服务 owner 变化、Session.Closed、冲突重复 Response 或连接断开会撤销原操作，不向后继 provider 迁移。Ready 后服务名被不同连接接管、旧 owner 定向清理及继任可新建回归已随 `167f13d` 原生矩阵通过。

后续 raw envelope 修复统一覆盖 owner 解析、属性、Create/Select/Start 和 Close：发送前同步订阅专用 connection 的有界原始消息流，匹配原请求 serial、目标 unique name 与原 owner，外来同序号 Error/MethodReturn 不结束等待；可信 bus 路由 Error 作为受控失败。原 owner Error 先检查正文大小，再分类失败，不读取错误正文。发送完成后才开始连接配置的方法超时，外层 15 秒期限继续生效；取消仍由原 method task 保留清理与迟到二次 Close。该 raw envelope 路径的 Linux 编译、严格 lint 与原生回归已在 `167f13d` 通过；不从静态审查推定结果。

该修复收口应用层回复归属缺口；zbus 6.6 的 socket reader 仍可能在广播前自行把 Error 归约并提取字符串，应用层 64 KiB 上限不能约束库内部预解析或底层分配。先前 `call_method` 路径同 serial 外来 Error 若抵达可能提前终止等待，但不会授予 Ready 或报告 Close 成功；不将它描述为已证实的授权绕过。

请求单一 monitor/window，不请求持久恢复。方法与清理等待有 15 秒期限，交互等待 300 秒；Ready 会话没有固定五分钟到期。单个 wire body 在应用反序列化前限制为 64 KiB，结果表最多 32 项、键最多 512 字节；解释的路径另限 512 字节，未知扩展值只有整体 body 上限，不宣称所有字符串都受 512 字节限制。动态 streams/size 结构显式核对 arity，避免不可信 tuple 转换的 panic。

取消先同步撤权，再由保留的 owner task 清理；迟到注册的请求继续等待原方法结果并再次 Close。Drop 只请求取消，`stop_and_wait` 才等待本地 owner 结束。Close 的空方法回复、观察到的 Session.Closed、方法 future 结束和专用连接断开分别记录；无法确认远端关闭时保持 false，不以本地断连冒充资源已关闭。订阅移除和连接关闭也有期限，不承诺恶意 provider 的 UI 已消失。

普通 Tauri 测试只运行解析测试。显式原生门槛使用：

```bash
bash scripts/test-linux-portal-request.sh
```

脚本依赖预装 Python3、dbus-daemon/dbus-send 和项目工具链，不安装 portal、不连接 display 或用户 session bus。它创建自有 0700 HOME/XDG、空 activation 配置和 foreground bus，核对 marker、路径、UID、daemon PID/starttime；session/system bus 都指向该私有地址。精确执行一个默认 ignored 测试 `linux_portal_request::tests::private_bus_owned_request_lifecycle`，要求实际一项通过、进程组及后代全部回收。失败保存日志，清理未确认则保留 fixture 并失败。

测试源码覆盖服务缺失、Response/方法回复两种顺序、派发前取消、Create/Select/Start 在途取消和迟到注册、Drop 保留清理、Close 无 Response/无回复、重复响应、错误路径/session、提前 Closed、Ready 断连和 owner 丢失。新增源码覆盖 owner 替换、各阶段已知/自定义 Error、取消后的迟到 Error，以及同序号外来 Error/MethodReturn 后原 provider 仍可成功完成。外来方法回复以独立原始流观察实际 client ingress，不冒充 owner handler 的处理确认；既有 foreign signal 用例仍只有 yield 调度观察。上述矩阵已在 `167f13d` 的显式私有 bus 门槛通过；AddMatch 无回复、底层 writer 卡死及 wire flood 尚无完整覆盖。WSL 中的脚本与自有 bus smoke 只证明隔离监督流程，不代替 Rust 生命周期门槛。

[C7c](LINUX-PORTAL-SESSION.md) 已在源码中连接原 GTK3 X11 父窗口租约与 portal，实际 portal join 与 parent release 回执、六组联合原生矩阵在精确 `123478e` Linux CI 通过 **1/0/0**，六个完成标记与自有进程回收确认齐全；后续 `2022e68` 因更早 strict lint 失败而将联合门槛 skipped。后续仍需实现持有 remote FD 的原生 PipeWire owner、native join、SPA buffer 校验与回调内复制，再连接已有 raw ingress、H.264、认证 QUIC 和原绑定撤销机制。[C4 OpenPipeWireRemote 所有权合同](LINUX-PORTAL-REMOTE.md) 的生产/测试/runner/CI 已集成，包含真实 Open 后排队 Closed 的同队列屏障与实际同步发布函数测试。`c904d87` 四 job 与新 `.deb` 独立核验已通过，FD 解析及包含转交、EOF、排队 Closed 的 C4 私有 bus 矩阵已有显式执行证据；C5/C6 已在 `e87edf0` 通过 Linux 门槛，同轮 Windows PTT 失败；C7a/父窗口接口已在 `9f124a7` 取得 Linux 门槛证据，C7c 联合矩阵待新 SHA。Wayland/X11 授权交互、撤权、resize、实际像素和长期成本都需独立验收；完整 Stage24C 尚未完成。
