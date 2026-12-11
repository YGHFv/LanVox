# Linux portal 资源到诊断子进程的交接

## 当前进展（2026-12-11）：263761c 四平台与 C8e 精确资格闭合；C8f1 待新 SHA

精确 `263761cb4eba0acf5c24dca8136b82a3a148c79e` 的 [CI 48740834102](https://github.com/YGHFv/LanVox/actions/runs/48740834102) 四 job 全部成功。Windows legacy core138/0/0、Tauri119/0/6；Linux普通Tauri176/0/8、全部旧门槛及vault十次实际通过。新增pure control1/0/0、missing-protocol/object-disconnect两项有序标记与enclosing1/0/0（1.90s）、实际进程回收及精确receipt均核实。30份source哈希匹配提交，三份库快照稳定，object-disconnect前后libraries一致。helper明确链接PipeWire，feature test与精确Debian默认GUI均无直接PipeWire动态依赖。

精确0.1.3/amd64 Debian只读审计通过，21项payload不含诊断fixture；SHA256 `f9f20c514d72b4b16229d32ea2d2645392c7c30ed32e8c68b2842563685c9e10`。未安装或启动。证据 `.packaging/validation/263761c/AUDIT.md`，包本地归档 `.packaging/archives/20261211-stage24c8e-linux-263761c/`。这闭合本轮relay窄修正和C8e资格，不改写c6d975b旧失败。

下一切片 [C8f1私有source启动资格](LINUX-NATIVE-SOURCE.md) 已接入源码：独立opt-in fresh server、真实SourceReady/Stop/Stopped与七项控制负例、分binary链接和35份source身份记录。新Linux C编译、实际八案例及精确新包仍待新SHA；不继承本轮资格。C8f客户端固定格式/单帧复制候选仍仅ignored审查，不进入产品或测试库。Linux系统发送继续禁用；真实外部client/Link/SPA帧、原Session接线、有界frame IPC、manager/UI、Wayland、D01–D12与长期性能仍未完成。下文历次“当前”段为历史。

## 当前进展（2026-12-11）：c6d975b Linux 全门槛与包通过；Windows legacy 失败

精确 `c6d975b8075fc315d9c17fee9ab006afe752ac76` 的 [CI 48736348414](https://github.com/YGHFv/LanVox/actions/runs/48736348414) 已关闭：Linux、Android、Docker 成功，Windows legacy 失败。Windows relay IPv6 测试在 `relay_tests.rs:197` 的视频发送数大于 0 断言失败，实际 core 137 通过/1 失败；后续 Windows lint、Tauri、前端和安装包步骤 skipped，不能称全平台通过。

Linux 本轮实际完成 root/strict/legacy/Tauri、vault 十次、C2/C3/C4、联合六案例、Session 容量32/四项 runtime、C5、child lifecycle/escrow12/import4/两份 parent-death，以及实际 ARMED3、共享准入1和 portal-child 五案例/精确收据/自有进程回收。精确 Debian 只读审计通过，版本0.1.3、amd64，SHA256 `45c71b43651d56dd3109a3c27cbc5d1d52a32396426d48944c5f393d8a80d03f`；包排除诊断 fixture，未安装或启动。详细证据 `.packaging/validation/c6d975b/AUDIT.md` 与实施台账；旧7c96825预检失败和b89c240成功历史保留。

下一切片 C8e 已本地集成15份源码/config/runner及 `docs/LINUX-NATIVE-INIT.md`，另有Windows relay测试窄修正。本地主控已验证 Windows feature 严格 Clippy、library119通过/6ignored（7.26s）、两workspace格式、release契约、actionlint及WSL guards28项拒绝；relay no-default/default各2项与no-default core严格Clippy通过。这些不证明 C8e 的 Linux feature typecheck、C编译/链接隔离、pure1及实际native2案例；全部仍待新精确SHA CI，不能继承本轮c6结果。

Linux系统屏幕发送继续禁用；生产PipeWire/SPA帧、有界IPC、manager/UI、Wayland、D01–D12和长期性能仍未完成。以下旧“当前”段为历史，以本段精确SHA状态为准。

## 当前进展（2026-12-11）：7c96825 编译通过；portal-child 启动检查失败

精确 `7c968259ee326f5a4dbb80b63454aa97b54bf483` 的 [CI 48733677867](https://github.com/YGHFv/LanVox/actions/runs/48733677867) 四 job 已结束：Windows、Android 与 Docker 成功，Linux 失败。新增 feature 编译、严格 lint、ARMED 三项与共享准入一项实际通过；vault 十次、C2/C3/C4、联合六案例、Session 容量和四项 runtime、C5、child lifecycle/escrow 12/import 四案例与两份 parent-death 收据均已核验。失败发生在五案例开始前：runner 输出 `Executable owner/mode mismatch`，没有原生案例标记或 portal-child 成功收据。该日志未区分 UID、链接数、权限位或可执行权限，不能断言具体哪一条件失败。Debian 构建 skipped，本 SHA 无新包；证据在 `.packaging/validation/7c96825/`。

当前修正由 producer 在 Cargo 完成后创建测试与 helper 的私有单链接副本，固定 `0500` 权限、逐字节哈希对应，并记录原始/副本的 UID、权限和链接数；新目录使用私有 umask。消费端的路径、单链接、权限和哈希检查保持原约束。WSL 已实际验证两个模拟 Cargo 硬链接且组可写的来源，经复制后通过原消费端检查，八项错误输入仍拒绝。这是 runner 本地验证；修正的新精确 SHA、五案例执行及新包仍待 CI，不能继承旧结果。

Linux 系统屏幕发送继续禁用。C8e 原生初始化仍仅 ignored 设计/源码草稿；生产 PipeWire/SPA 帧、有界 IPC、manager/UI、Wayland、D01–D12 和长期性能未完成。下文旧当前状态与待验证文字保留为历史，以本段精确 SHA 记录为准。

C8d2d 将实际 `OwnedPortalSession` 的原始 parent、portal remote、专用 connection 和 Session 准入交给既有 child escrow，再在真实 child wait 后执行原有异步清理。它仅在 `test + fd-import-fixture` 下提供内部诊断调用者；产品没有新增命令、helper、UI 或发送能力。当前源码已集成，Linux 编译、严格 lint、五案例原生矩阵与新精确 SHA CI/包仍待验证，不能继承 `b89c240` 的结果。Linux 系统屏幕发送继续禁用。

## 资源与完成事实

原 Session acquisition 在真实 RemoteReady 处拆分，普通路径继续等待原 parent/portal 撤销，诊断路径将完整资源放入私有 `PortalChildBundle`。两条路径共用同一获取算法和 `SessionResources::cleanup`。SessionCustody 与 bundle 持有同一个 `Arc<SessionPermit>`，只占一个实际准入名额；观察者不持有准入。bundle 被隔离时，即使外层工作已经返回，额度也不会提前释放。

一次性 ticket 只持有原 remote 的私有身份和 correlation，不持有 FD。具体 escrow 操作在 Slot 锁下复核实际 Running、共同 authority 和原 parent/portal 状态，随后只执行一次非阻塞 ancillary send。原 FD 始终留在 bundle；发送仅证明内核已排队另一份引用。锁内没有 await、child wait 或通用回调；撤权可能与 send 竞争，已排队引用不能被撤回。

inline startup 复用既有 ARMED parser，只有原始 EAGAIN 表示 Pending；超时、EOF、错误记录或额外描述符均终止。它不启动另一个任务或阻塞 worker。任何终止先撤权并请求实际 child owner 停止；只有既有 finalizer 根据真实 wait 发布 Available 后，才可一次性取回 bundle 并直接 await 原清理。返回的 `ChildCleanup` 将 startup、child wait 和可选 SessionCleanup 分开；`cleanup: None` 不代表成功。`CustodyState::Completed` 只表示外层 future 返回。

ECHILD/观察者失证不允许 take，真实资源和额度留在隔离 Slot。runtime 销毁则由外层 SessionCustody 先撤权，再保留实际 Pending future 与额度。实际 take 后的异步清理仍位于同一个受保护 future，未另起清理任务。任意 panic 栈展开、portal actor 自主结束、GTK surface 销毁和 provider 变化仍有既有边界；不承诺新 runtime 能恢复旧任务。

## 原生门槛

`scripts/test-linux-owner-lifecycle.sh --fd-import --portal-child` 复用本轮编译的 library test 和 helper 的精确路径、哈希，并在独立私有 bus/Xvfb 中顺序执行五个案例：

| 案例 | 必须观察的事实 |
| --- | --- |
| explicit-stop | 原 portal 返回的 capability 在 helper 中写出 CAP；实际 child wait 后才开始 held Close；portal join 后才释放 parent |
| spawn-rollback | 缺失可执行文件产生真实 no-child receipt；原资源沿同一清理路径结束 |
| runtime-before-take | runtime 消失先撤权；独立 OS owner 实际 wait；原 FD、parent 与额度仍被保留，无成功清理回执 |
| runtime-after-take | 实际 child wait 后在 held Close 销毁 runtime；剩余异步清理资源与额度保留，无成功清理回执 |
| ambiguous-wait | 既有 test-only exact-child competing wait 使真实 try_wait 返回 ECHILD；不重试信号、不 take、无 Session.Close/parent release，原 FD 与额度保留 |

最后一例使用既有 `exchange` helper 的 CAP/ACK 结束子进程，故障注入中的阻塞 wait 不受正常 Plan deadline 循环控制。它只针对本测试创建的确切 child，不枚举或等待外部 PID。fixture 最后的显式 GTK/runtime 拆除不算产品 cleanup。runner 只有在五个有序标记、单个实际 passing test、可执行文件身份复核与自有进程回收均成立后才发布收据。

以上均为待验证合同；静态检查、Windows cfg 编译和历史 Linux 成功不替代这五项原生执行。原有 vault、portal、parent、combined、custody、PipeWire 诊断及 escrow/import/parent-death 门槛仍独立执行。默认产品包不得包含 fixture 二进制。

本切片不批准生产 helper 身份/loader/config 信任、长期资源预算、native `connect_fd`、SPA buffer、真实像素、有界帧 IPC、manager/UI、Wayland、D01–D12 或长期性能目标。后续仍需逐段落实这些功能与设备证据。
