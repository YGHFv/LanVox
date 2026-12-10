# Linux Secret Service 凭据库（Stage24B）

本切片接入 Linux 桌面的 Secret Service，复用 Windows/Android 的固定会话记录、主窗口来源校验和串行请求队列。源码与自动门槛的实际结果记录在实施台账；此文档描述后端行为，不代表所有桌面凭据提供者或设备已验收。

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

十次独立凭据资格已经逐份日志核验，最终整轮 receipt 已归档，结果只归于该精确 SHA；不把步骤成功扩为 GNOME/KDE 用户桌面提示、重启恢复或全部提供者资格。

C4 已通过 `c904d87` 精确 SHA 门槛，不修改凭据库合同；C5/C6 已在 `e87edf0` 独立通过十次 vault、C2/C3/C4、Linux 编译/lint 与打包门槛；后续 C7a/父窗口接口新 SHA 仍须重跑这些门槛，并收口 Windows PTT 失败。GNOME/KDE 真实桌面凭据交互尚待验收。

历史源码 `0d3b2cc` **Linux 门禁失败**：前序 Linux 编译、严格 Clippy、C1 原始像素及真实 H.264/认证 QUIC 回归通过，Tauri 测试为 **112 passed、3 ignored**；随后 vault 十次独立资格验证在第 1 次失败，正常写入的归属复查遇到四字段而预期三字段。C2 私有 bus 测试与 `.deb` 构建未运行。更早 `3a069c9` 的一次隔离测试通过不能证明这个间歇问题已修复。

固定 schema 修复 `2c8453d` 及跨 mtime 回归已随 `82bb1a1` 送达 main；[CI 48501052643](https://github.com/YGHFv/LanVox/actions/runs/48501052643) 最终 Windows、Android、Docker 成功，Linux 在更早的 core 视频恢复等待失败，尚未进入 Tauri/keyring/portal/打包，因此该轮固定 schema 尚未取得原生结果。GNOME keyring **40.0-3ubuntu3** 源码显示：缺省 schema 保存为兼容类型 0，文件重载后还原为 `org.freedesktop.Secret.Generic`，读取 Attributes 时再补入 `xdg:schema`；秒级文件 mtime 检测可影响何时观察到变化。这与失败数量吻合，但日志仅记录数量，不能单凭它确认新增键值。在该轮结束时，固定 schema 和跨 mtime 重载测试仍待真实 Linux 门禁，不能把后续成功回填该 SHA。

上一轮完整记录 `167f13d` 的 [CI 48589781785](https://github.com/YGHFv/LanVox/actions/runs/48589781785) 再次完成十次独立脚本资格验证，每次新 fixture 的 `native_missing_service_is_unavailable` 与 `native_private_keyring_roundtrip_and_boundaries` 均显式通过，十份日志保存于 `.packaging/validation/167f13d/`。同轮 Tauri **127 passed / 4 ignored**、严格 lint、C2/C3 显式原生门槛通过；Windows、Android、Docker 成功。Linux 仍因根 core FEC 用例失败（**149 passed / 1 failed**）而失败并跳过 `.deb`，该测试同步修正已过本机门槛，该轮结束时新 SHA Linux 仍待验证，后续已确认步骤见顶部快照。凭据资格成功不等于整轮 Linux 或 GNOME/KDE 真实桌面验收成功。

## 用户行为

后续精确源码 `8138928` 的 [CI 48507818182](https://github.com/YGHFv/LanVox/actions/runs/48507818182) 已完成十次独立资格验证：每次新 HOME、bus、keyring 与测试进程，均实际通过无服务和私有 keyring 边界两个 native 测试，包含固定四字段及跨 mtime 重载回归。十份日志独立核对成功，首次取得该修复的十次资格证据；不再沿用此前待执行状态。同轮 C2 私有 portal 总线失败导致 Linux job 失败和 `.deb` 跳过，不影响上述已执行结果，也不等于 GNOME/KDE 用户桌面交互验收。

Linux 原生客户端可选择“记住账号密码并自动登录”。未勾选时只尝试安全保存会话令牌；勾选时保存既有 schema2 账号、登录密码和令牌。只有原生写入成功并回读核对后才显示保存成功。普通配置、导出文件和浏览器存储中不写入这些凭据。

启动恢复不触发解锁提示。凭据服务缺失、锁定、默认 collection 不可用或记录不受支持时，登录仍可继续，当前会话保留在进程内存。保存也不主动 Unlock；用户可先在桌面环境解锁凭据库再重试。首次显式保存时，提供者的 CreateItem 可能要求确认，操作最多等待 15 秒。取消或失败不显示持久保存成功。退出账户不会自动弹出解锁提示，删除失败会保留现有清理失败提示。

## 存储与顺序

- 使用 Secret Service 6、DH 加密传输会话和 Linux 专属依赖；不调用 `secret-tool`，不回退到明文文件、环境变量或公共偏好。
- application、service、slot 与 `xdg:schema=com.ygvlive.lanvox.DockerSession.v1` 构成固定四字段，标签也为固定应用标识，不含服务器、用户名、密码、令牌或房间票据。生产槽不能由 IPC 调用者传入；测试使用独立随机命名空间。
- 搜索始终只用基础 application、service、slot 三字段，随后逐项严格核对完整四字段及值，避免 schema 过滤隐藏旧项或冲突项。读取只接受一个精确归属项；重复项、额外属性、缺失或未知 schema 和非法 JSON 返回受控错误。解码记录最多 1024 字节，复用 schema、URL、字符和过期字段校验。该上限在库取得 D-Bus 字节后检查，不是恶意提供者响应的分配前限制。
- 新建仅使用默认 collection，拒绝默认 alias 指向已知 session collection；读取和更新现存项还会确认其属于当前默认 collection。任意提供者是否真正加密落盘，仍取决于桌面凭据服务及其配置。
- 更新单个现存项使用 SetSecret；新建使用 `replace=false`，避免提供者按属性子集匹配替换归属不明确的记录。写后重新检索、确认单项并逐字节回读；跨进程并发仍可能在后续形成重复项，不能称全局原子替换。
- 删除清理所有精确归属的槽项目，先检查全部未锁定，再逐项 Delete 并复查不存在；不会删除 collection 或无关项目，也不会执行 Delete 返回的 prompt。

草稿阶段留下的三字段记录，以及由提供者补成 Generic schema 的记录，均拒绝读取、更新和删除，不自动迁移。它们会阻止同槽持久操作，需用户显式处理旧项；后端不能报告已清理。此策略不影响登录后的内存会话，也不将任意 provider schema 视为应用归属证明。

已被队列接受的操作由原生 worker 持有；IPC 接收端取消不会让后续删除绕过正在执行的写入。D-Bus method 和整体操作有 15 秒期限。如果已经尝试变更后发生错误、超时或回读不一致，服务端可能仍完成晚到写入，因此本进程凭据后端进入不可用状态。后续删除返回失败，界面不能报告已清理；需检查桌面凭据库并在解决问题后重启应用。没有脱离队列继续运行的应用写入任务。此状态不妨碍内存会话使用。

Secret Service 是当前用户的静态存储保护，不构成对同用户恶意进程的授权边界，也不改变现有 HTTP bearer 在 JavaScript 内存中的使用方式。

## 隔离自动验证

普通 Tauri 测试不访问开发者凭据库。真实读写测试默认 ignored，只通过以下脚本执行：

```bash
bash scripts/test-linux-vault.sh
```

维护者或 CI 预先安装 `dbus-x11`、`gnome-keyring`、Python3 及项目构建工具。脚本不安装软件，创建 checkout 内临时 HOME/XDG 和无服务激活目录的私有 session bus，先验证无 Secret Service，再启动自己的 foreground GNOME keyring。它核对 D-Bus 服务 owner PID 等于自有子进程，测试结束有界终止该进程并复核路径后清理 fixture。Cargo/Rustup 缓存位置在替换 HOME 前保留；不使用登录用户的 bus、collection 或解锁密码。

测试源码覆盖创建/读取/替换/删除/不存在、重复与损坏记录、超限记录、额外属性归属歧义、session collection 拒绝、锁定回退，以及真实写入在接收端取消后仍先于排队删除完成。本地 schema 修复还增加固定四字段、跨 mtime 重载和旧项/外来 schema 拒绝用例，其原生结果待验证。纯测试另外验证变更超时的关闭状态和 owned future 被丢弃。脚本检查指定测试实际执行并通过，零匹配不计成功。

CI 执行十次独立脚本，每次使用新 HOME、bus、keyring 和测试进程；任一次失败即停止并判失败，不用重试覆盖失败。日志保留固定阶段与自有错误类别，不输出凭据或 provider 错误正文。

daemon 清理以 PID 和 `/proc` starttime 识别原始直属子进程，等待其 exec 后再核对 D-Bus owner。每次终止前重新检查身份，并使用 pidfd 发送信号；进程身份失配时不终止其他进程。只有自有子进程结束并完成 wait 才确认清理；身份或退出无法确认时返回失败并保留 fixture，不把等待超时当作清理完成。此门槛需要 Ubuntu22.04 所带的 Python pidfd 接口和内核支持。

GNOME 私有 fixture 的成功不能代替 GNOME/KDE 真实桌面上的提示交互、重启后恢复、不同 provider 的落盘策略或设备验收。portal/PipeWire 屏幕发送属于 Stage24C。
