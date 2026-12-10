# Linux GTK3 X11 父窗口租约（Stage24C3 部分切片）

`linux_portal_parent` 为后续 portal 会话提供原始窗口的父窗口标识与释放确认。当前仅实现 GTK3 X11，Wayland 返回 `UnsupportedBackend`；后续 C7c 已连接原父窗口与 portal 租约，并在精确 `123478e` 通过联合原生门槛；`2022e68` 因更早 strict lint 失败而跳过联合门槛。尚未连接原生 PipeWire、ScreenShareManager 或产品发送入口。Linux 屏幕发送继续禁用。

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

历史 C4 没有连接父窗口 supervisor。后续 [C7c 联合会话](LINUX-PORTAL-SESSION.md) 已集成原父窗口与 portal/remote 所有权，独立 `--parent-portal` runner 的六条真实 GTK/私有 bus 矩阵待新精确 SHA 验证；旧 C3 的 X11 租约资格不替代联合测试或 Wayland export 验收。

上一轮完整记录 `167f13d` 的 [CI 48589781785](https://github.com/YGHFv/LanVox/actions/runs/48589781785) 已结束：Tauri **127 passed / 4 ignored** 与严格 lint 通过，C3 `private_x11_parent_lifecycle` 再次显式 **1 passed / 0 ignored**，自有进程回收确认；十次 vault 和修复后的 C2 也通过。Windows、Android、Docker 成功，Linux 因根 core FEC 用例的 no-FEC peer PLC 断言失败（**149 passed / 1 failed**）而失败，`.deb` 跳过。FEC 测试同步修正已通过本机定向十次、核心库全量和严格 lint，该轮结束时新 SHA Linux 结果仍待执行，后续步骤见上方快照。后续 C4 已在 `c904d87` 通过 Linux 门槛；上述结果不代表父窗口已连接 portal/PipeWire，完整系统发送仍未实现。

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

`-displayfd` 会禁用 X server 锁文件，不能用 `.XN-lock` 证明进程归属。后续守卫修正改为只读核对精确 `/tmp/.X11-unix/XN` 的 socket 类型与 UID、`/proc/net/unix` 的唯一 listening stream inode，以及该 inode 是否存在于自有 Xvfb 的 fd 表；前后重新核对 PID/starttime、exe 和完整参数，不连接 socket。读取和枚举均有限额，拒绝 abstract、同前缀路径和重复 listener。抽取实际解析器的本机纯回归 **1 passed**，不替代完整 Linux 守卫及真实 GTK 运行。

`8d19a5c` 的 [CI 48504364997](https://github.com/YGHFv/LanVox/actions/runs/48504364997) 已通过 Linux 编译及 Tauri 普通测试 **121 passed / 4 ignored**，其中包含父窗口纯状态回归。随后严格 lint 发现 `await_parent` 的 async closure 只捕获守卫字段，守卫可能提前 Drop 并撤权；原生门槛因 lint 失败未运行。后续修复将真实等待逻辑抽为 `await_parent_owned`，以原 Control 和释放回调保留所有权，完成方法消费整个守卫，强制 future 持有其 Drop 所有权。四项新增测试覆盖未 poll 丢弃、Pending 后丢弃、成功保持租约、超时/原错误与无释放确认；原 Tauri 调用仍传原窗口 dispatcher 与 5 秒期限。

本机抽取实际 Control、OwnerTable、guard、等待 helper 和实际纯测试，以缓存 Tokio 依赖经 `rustc -D warnings` 编译运行 **12 passed**；另有 socket 解析器 **1 passed**。该 probe 不含 GTK，也不替代完整 Linux/Tauri 编译或真实窗口生命周期。最初的最小 guard stub probe 仅用于定位语言捕获行为，最终验证已使用生产等待 helper。

修复后的 `8138928` 在 [CI 48507818182](https://github.com/YGHFv/LanVox/actions/runs/48507818182) 通过 Tauri **127 passed / 4 ignored** 和严格 lint，显式 C3 `private_x11_parent_lifecycle` **1 passed / 0 ignored**，runner 确认自有进程全部回收。这是 GTK X11 私有显示器生命周期证据；同轮 C2 私有总线失败，Linux job 失败且未打包。本机脚本两模式的隔离守卫各 8 项通过仅证明监督守卫。没有 Wayland export、真实 portal 对话框父窗口、系统屏幕像素或长期性能证据。

精确 `9f124a7` 的 [CI 48609287735](https://github.com/YGHFv/LanVox/actions/runs/48609287735) 已通过 Tauri **144 passed / 0 failed / 5 ignored** 与严格 lint，C3 显式 **1 passed / 0 failed / 0 ignored** 包含真实 GTK dispatcher 生命周期矩阵，并确认自有进程回收。四 job 与精确 `.deb` 只读审核通过，未安装或启动。后续 [C7c 联合会话](LINUX-PORTAL-SESSION.md) 的六条组合矩阵仍待新精确 SHA 原生验证，不继承该单项结果。
