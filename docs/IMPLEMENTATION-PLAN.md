# 客户端与 IPv6 组网实施台账

## 2026-12-12 P1 集成：连续后端及包装源码，资格尚未执行

本轮集成基线为 `77a1d7cfce95479fa580c4d40baa6406252164c9`；主控隔离工作树已接入 34 份后端源码与 6 份包装变更，含原 Session node/import/custody、单 ticket checked cancel、同一实际 owner 的 Finite/Live 策略、LXCTv2/LXFP、独立 helper/native 和固定配置 Debian 包装。源码接线仍为私有资格路径，未新增产品采集入口；`native-capture-helper` 只供 opt-in 构建，Linux 系统发送保持禁用。

已取得的独立本地证据为 helper 组件58/0/0、transport11/0/0、ABI/header harness 的 pixel/header15/0/0、parent policy19/0/0 及 helper/transport 独立严格 Clippy；共享测试有交叠，不累计为全链数量。Rust ABI 可独立检查、上述测试未调用 native C；C 仅以真实0.3.48头取得 syntax/ABI 检查，没有实际 native 链接/运行资格。这些证据不等同整合后新精确 SHA 的 CI、安装包或设备验收。

P1 positive 资格已接入真实 Tauri/Session/provider 原路径及三个独立进程场景，尚未运行，P1 不勾选完成。下一集中门槛包括真实 native 链接、精确包/安装信任、连续与静态 NoFrame、权限/期限/故障及真实 wait/cleanup；P3 双端桌面独立待验。包装脚本、固定430LF配置、命令与限制统一见 [LINUX.md](LINUX.md)，不在台账重复诊断过程。主控遵守 jobs≤2/资源窗口，验证与审查通过后仅普通推送源码，补丁/日志/包本地归档。下文旧状态保持历史语义。

## 2026-12-12 恢复阶段：C8f2 精确审计闭合，C8g 接入待验证

精确 `1c11838cf21deb69b907cce49b5f6f7e8732e266` 的 [CI 48773007001](https://github.com/YGHFv/LanVox/actions/runs/48773007001) 四 job 和全部步骤成功。独立核验 43 项源码身份、旧门槛/vault十次/source八项/LVSC/LVSB、两个完整 BGRx 图案、source/helper 真实 wait0、held Close、原 Session 异步清理与库身份。Windows core149/legacy138/Tauri119通过6ignored；Linux Tauri176通过8ignored。精确 Debian 13,371,254 字节、21项payload无fixture、GUI17项直接依赖无PipeWire，SHA256 `cbe672c85686ad5ea1b799fb8fb413f358a94e2b9ebb8ee45926bff0392630bd`；未安装启动。本地审计 `.packaging/validation/1c11838/AUDIT.md` 保留原空source-status checker失败，补充严格检查仅接受精确未跟踪pycache行，无跟踪修改。

本阶段将此前本地21文件候选接入 opt-in `native-frame-fixture`，包括固定 LVFP64/3136、原始ticket先行/credit、原custody两作用域能力复核、真实owned像素→原capturer、三个独立进程的codec7/socket4/probe2和独立双帧runner，50项源码身份。完整设计与边界见 [LINUX-OWNED-FRAMES.md](LINUX-OWNED-FRAMES.md)。portal runner 使用 `python3 -B` 防止动态import产生源码目录字节码。新精确SHA的Linux编译/严格lint/C ABI/实际双RGBA与新包仍待CI；此前成功不覆盖新源码。

最多三子代理分别审计、审查及准备独立node mismatch负例；主控统一集成、验证、审查和本地归档，仅普通推送源码。已有根目录未跟踪文件保持，其他项目构建不触碰，重型验证串行/jobs≤2并遵守内存/磁盘门槛。Linux产品系统发送继续禁用；Slot→raw/ticket Drop可能阻塞，真实owner/runtime/ECHILD及撤权/格式/断连矩阵、manager/UI、Wayland、D01–D12和长期性能仍待完成。下文旧“最新”段保留为历史证据。

## 最新验证（2026-12-11）：88fbf89 三平台成功；raw 本地 buffer 类型修正待新 CI

精确 `88fbf89f6d480353b768d45b0a6c6ffaafe8882f` 的 [CI 48769150684](https://github.com/YGHFv/LanVox/actions/runs/48769150684) 已全部结束：Windows、Android、Docker 成功，Linux 在 opt-in 生命周期诊断的 raw-stream 场景失败。Windows 工作区和 legacy 实际通过；此前单个 QUIC 测试等待实际整帧准入的窄修正已取得本轮回归结果。Linux raw 之前的全部旧门槛、vault 十次、source 八项、LVSC/LVSB及43份精确源码身份均独立核验通过。Debian 构建与上传跳过，没有该 SHA 新包。

首次 source buffer 的实际诊断为：format=1、error/stopping/teardown=0，单 plane、data/chunk 均存在，type=1、flags=3、maxsize=3072、filled=0。固定 PipeWire 0.3.48 上游头文件定义 type1 为 `SPA_DATA_MemPtr`；其本地映射路径允许这种指针表示。现有 source 只接受 `MemFd`，该字段触发拒绝。新源码仅把这个白名单改为 `MemFd` 或 `MemPtr`，仍要求已提供的非空 plane、可写及已知 flags、原尺寸上限，并保留格式、计数、唯一 queue epilogue、首次诊断与所有权/期限。input 的损坏 chunk、stride0/size0 拒绝检查不变。没有把跨进程日志先后当作已证明的因果顺序。

该修正尚待后继精确 SHA 的 Linux C 编译和真实 raw 场景验证。旧 source 错误退出74不是正常 wait0；本轮没有两个完整图案、两个正常进程 wait、held Close 或完整原 Session 清理的通过证据。没有本地 Linux 编译或运行结果，不能从静态修正推断下一轮已通过。此前 `3a2389a` 的 Linux raw 与 Windows legacy 失败作为历史保留，不回填成功。

C8g 的原 ticket/credit/frame IPC、原 capturer 完整 RGBA测试和独立 runner 已组成 ignored 的19文件源码候选，48项身份路径完整，完成静态审查、补丁应用和纯 validator 检查；尚未注册到受跟踪源码、Linux 编译或实际执行，不属于本提交交付功能。Linux 系统屏幕发送继续禁用。raw 正常与负向矩阵、原 Ingress 资格、manager/UI、Wayland、D01–D12设备、长期性能及其他客户端路线图仍未完成。下文历次“当前”段均保留为历史证据。

## 当前进展（2026-12-11）：bda7838 四平台/source 八项/精确包闭合；C8f2 待新 SHA

精确 `bda783841311c7ffc5241560da3633e7cd8469e4` 的 [CI 48748483781](https://github.com/YGHFv/LanVox/actions/runs/48748483781) 四 job 全部成功，无失败或跳过步骤。全部旧门槛、vault 十次、pure control1、native-init 两场景及35项源码哈希均独立核验；source 八项实际有序场景取得精确收据、wait0/74、EOF、运行目录清理和稳定库身份。source stop计数全0，只资格启动/控制，不是帧交付。

精确0.1.3/amd64 Debian只读审计通过：13,370,998字节、21项payload无fixture，默认GUI17项直接动态依赖无PipeWire；source server/helper有PipeWire，feature test无。Debian SHA256 `d9f5b96f045f09b29dd7abbed1203538d10a4a7ceb1ff35c4f0822a2c56d3a28`；未安装或启动。证据 `.packaging/validation/bda7838/AUDIT.md`，本地包归档 `.packaging/archives/20261211-stage24c8f1-linux-bda7838/`。

新切片 [C8f2原Session真实流复制](LINUX-NATIVE-STREAM.md) 已接入opt-in源码：保留原authority/Session/FD import/escrow/实际Owner wait，核对原PortalStream.node，关联实际Client/INPUT与Link，helper验证两个完整固定BGRx图案。正常停止先quiesce，server实际wait0后才helper最终清理，并验证held Close期间parent/准入保留及原async cleanup。额外LVSC/LVSB严格协议复用唯一固定记录传输，终结双端halfclose/EOF，不承载像素。43份源码哈希、全部旧门槛及新精确SHA Linux编译/strict lint/真实流资格/四job/新包仍须取得，不能继承bda7838。

本切片只实现正常linked-two-patterns场景；原node不匹配、authority-after-first-frame、真实unsupported format/layout和servergone负向资格仍待追加。Linux系统屏幕发送继续禁用；生产frame IPC/原Ingress准入、manager/UI、Wayland、D01–D12真机与长期性能未完成。下文历次“当前”段保留为历史。

## 当前进展（2026-12-11）：263761c 四平台与 C8e 精确资格闭合；C8f1 待新 SHA

精确 `263761cb4eba0acf5c24dca8136b82a3a148c79e` 的 [CI 48740834102](https://github.com/YGHFv/LanVox/actions/runs/48740834102) 四 job 全部成功。Windows legacy core138/0/0、Tauri119/0/6；Linux普通Tauri176/0/8、全部旧门槛及vault十次实际通过。新增pure control1/0/0、missing-protocol/object-disconnect两项有序标记与enclosing1/0/0（1.90s）、实际进程回收及精确receipt均核实。30份source哈希匹配提交，三份库快照稳定，object-disconnect前后libraries一致。helper明确链接PipeWire，feature test与精确Debian默认GUI均无直接PipeWire动态依赖。

精确0.1.3/amd64 Debian只读审计通过，21项payload不含诊断fixture；SHA256 `f9f20c514d72b4b16229d32ea2d2645392c7c30ed32e8c68b2842563685c9e10`。未安装或启动。证据 `.packaging/validation/263761c/AUDIT.md`，包本地归档 `.packaging/archives/20261211-stage24c8e-linux-263761c/`。这闭合本轮relay窄修正和C8e资格，不改写c6d975b旧失败。

下一切片 [C8f1私有source启动资格](LINUX-NATIVE-SOURCE.md) 已接入源码：独立opt-in fresh server、真实SourceReady/Stop/Stopped与七项控制负例、分binary链接和35份source身份记录。新Linux C编译、实际八案例及精确新包仍待新SHA；不继承本轮资格。C8f客户端固定格式/单帧复制候选仍仅ignored审查，不进入产品或测试库。Linux系统发送继续禁用；真实外部client/Link/SPA帧、原Session接线、有界frame IPC、manager/UI、Wayland、D01–D12与长期性能仍未完成。下文历次“当前”段为历史。

## 当前进展（2026-12-11）：c6d975b Linux 全门槛与精确包通过；Windows legacy 失败

精确 `c6d975b8075fc315d9c17fee9ab006afe752ac76` 的 [CI 48736348414](https://github.com/YGHFv/LanVox/actions/runs/48736348414) 四job已闭合，run结论failure：Linux、Android、Docker success，Windows failure。Windows根测试先通过，legacy `relay_tests::docker_relay_ipv6_real_engines_authenticate_voice_video_and_stream_stop` 在 `crates/lanvox-core/src/relay_tests.rs:197` 的 `send_video_packets_for_stream(...) > 0` 断言失败，实际137passed/1failed/0ignored（40.44s）；后续Windows workspace lint、echo、Tauri测试/lint、前端、安装包和artifact upload均skipped。不能写全平台通过；完整stdout/backtrace已归档。

Linux所有步骤actual success：root tests/strict lint、legacy、echo、普通Tauri176passed/0failed/8ignored、strict app lint、十次独立vault（每次missing-service和private-keyring各1pass/0ignored）、C2/C3/C4各1pass/0ignored且exactprocess/ownedfixtures reaped；combined六个有序完成标记和enclosing1pass/0ignored；Session capacity32与runtime四项分别1pass/0ignored；C5四诊断、实际加载库前后identity/source/package记录齐全且仍production_approved:false。feature严格Clippy/build/testbuild、owner lifecycle、escrow12、import4和两份parent-death收据均实际通过。

新增ARMED parser实际3pass/0ignored、shared admission实际1pass/0ignored；portal-child `explicit-stop`、`spawn-rollback`、`runtime-before-take`、`runtime-after-take`、`ambiguous-wait` 五个有序标记齐全，actual1pass/0fail/0ignored（0.15s），exacttest/ownedfixture回收及完整精确runner receipt齐全。ambiguous-wait验证隔离保留，不等同ECHILD后清理成功。snapshot本轮实测UID1001：test original0700/link1→copy0500/link1，helper original0700/link2→copy0500/link1；原/副本inode不同、size/hash一致。test SHA256 `f82570119b3f437bc91f3d6d9501e0e2057c5f4fb4a56018f7d33a7d347fc396`，helper `e9d629104d394ab95482fa5e9f000eb3ee7c48e6cd2a93081ea72fa793b17d98`。22份source identity均对精确commit字节独立核验。旧7c96825未记录stat，不能由本轮观察倒推其单个失败谓词；历史失败保留。

精确Debian只读审计通过：0.1.3/amd64、依赖libasound2/libwebkit2gtk-4.1-0/libgtk-3-0、x86_64 ELF/desktop/icons；SHA256 `45c71b43651d56dd3109a3c27cbc5d1d52a32396426d48944c5f393d8a80d03f`，artifact校验与source-head精确一致、source-status空、lockfiles检查成功，21项payload无诊断fixture。未安装或启动。最终证据 `.packaging/validation/c6d975b/{AUDIT.md,run-final.json,gate-audit-summary.json}`，包归档 `.packaging/archives/20261211-stage24c8d2d-linux-c6d975b/`；旧b89c240成功保留，不将旧包当本轮包。

下一切片C8e已本地集成15份源码/config/runner及 `docs/LINUX-NATIVE-INIT.md`，另含Windows relay测试窄修正。主控本地证据：Windows feature严格Clippy、library119pass/6ignored（7.26s）、root/app格式、release契约、actionlint、WSL guards28项拒绝通过；relay no-default/default各2pass、no-default core all-target严格Clippy通过。native-init feature的Linux typecheck、C编译、helper/link依赖隔离、pure1与actualnative2仍全待新精确SHA；上述本地证据与本轮C8d2d结果均不构成C8e Linux原生资格。

Linux系统屏幕发送继续禁用。生产PipeWire/SPA帧、有界IPC、manager/UI、Wayland、D01–D12和长期性能仍未完成。下文旧“当前”段保留为历史，以本段为准。

## 当前进展（2026-12-11）：7c96825 编译通过；portal-child 启动检查失败

精确 `7c968259ee326f5a4dbb80b63454aa97b54bf483` 的 [CI 48733677867](https://github.com/YGHFv/LanVox/actions/runs/48733677867) 四 job 已结束：Windows、Android 与 Docker 成功，Linux 失败。新增 feature 编译、严格 lint、ARMED 三项与共享准入一项实际通过；vault 十次、C2/C3/C4、联合六案例、Session 容量和四项 runtime、C5、child lifecycle/escrow 12/import 四案例与两份 parent-death 收据均已核验。失败发生在五案例开始前：runner 输出 `Executable owner/mode mismatch`，没有原生案例标记或 portal-child 成功收据。该日志未区分 UID、链接数、权限位或可执行权限，不能断言具体哪一条件失败。Debian 构建 skipped，本 SHA 无新包；证据在 `.packaging/validation/7c96825/`。

当前修正由 producer 在 Cargo 完成后创建测试与 helper 的私有单链接副本，固定 `0500` 权限、逐字节哈希对应，并记录原始/副本的 UID、权限和链接数；新目录使用私有 umask。消费端的路径、单链接、权限和哈希检查保持原约束。WSL 已实际验证两个模拟 Cargo 硬链接且组可写的来源，经复制后通过原消费端检查，八项错误输入仍拒绝。这是 runner 本地验证；修正的新精确 SHA、五案例执行及新包仍待 CI，不能继承旧结果。

Linux 系统屏幕发送继续禁用。C8e 原生初始化仍仅 ignored 设计/源码草稿；生产 PipeWire/SPA 帧、有界 IPC、manager/UI、Wayland、D01–D12 和长期性能未完成。下文旧当前状态与待验证文字保留为历史，以本段精确 SHA 记录为准。

## 当前进展（2026-12-11）：b89c240 全门槛与精确包通过；C8d2d 待新 SHA

精确 `b89c240f36a76778edcbc57d35d93290cbbb27a5` 的 [CI 48724515658](https://github.com/YGHFv/LanVox/actions/runs/48724515658) 四 job 全部成功。Linux 根/legacy/Tauri 测试与严格 lint、十次独立 vault、C2/C3/C4、六项 combined、Session 容量/实际 runtime 销毁、C5 四诊断以及 child lifecycle/escrow 12 案例/FD import 四案例/两份 parent-death 收据均已实际核验。精确 Debian 只读审计通过，SHA256 `de1d230f6075f92feff792d21fb49edab3d7ba2936bcf84bd60f017419a20df0`，版本 `0.1.3`、`amd64`；未安装或启动。完整证据归档在 `.packaging/validation/b89c240/`。C5 仍是 `production_approved:false`。这闭合了此前 Android 投影测试断言修正的新 SHA 验证，不改写旧失败记录。

本轮新增 [C8d2d 实际 portal 到诊断 child 交接](LINUX-PORTAL-CHILD.md)，复用原 Session 获取与清理，实际资源和同一准入额度在 child escrow 中保留，只有真实 wait 后才开始异步 cleanup；五案例含实际 ECHILD 隔离与 take 前/后 runtime 销毁。源码与 runner 已集成，但新 Linux 编译、严格 lint、原生矩阵及新精确 SHA CI/包尚待取得，不能继承 b89c240。Linux 系统屏幕发送仍禁用；生产 PipeWire/SPA 帧、有界 IPC、manager/UI、Wayland、D01–D12 和长期性能仍未完成。

下文旧“当前状态”“待新 SHA”均保留为当时历史，以本段最新精确 SHA 记录为准。


更新日期：2026-12-11。此台账用于分段实施和恢复，不把设计目标、编译通过或单机测试写成双真机验收完成。

当前功能盘点与重新排序的实施计划统一见 [PROJECT-ROADMAP.md](PROJECT-ROADMAP.md)。本文件以下历史阶段、旧排期和当时的待办保留为恢复证据；后续顺序以新路线图为准。

## 当前状态（2026-12-11）：C8d2c 原生门槛通过；独立 Tauri 测试失败，无新包

`6d0dddd8544de01c5e35997b2b3dbf2840d46850` 的精确 [CI 48712663555](https://github.com/YGHFv/LanVox/actions/runs/48712663555) 四 job 全部成功；vault 十次、C2/C3/C4/C5、联合六案例、C8d1 真实生命周期/导入与 C8d2b 资源托管 12 案例及 Debian 只读审计均已闭合。该 SHA 的 Debian SHA256 为 `a9b65274909f7543b27b1cc2e70f2770fc16a0877108737faad2005ff706b47b`；未安装运行。此历史包和 CI 不覆盖后续 C8d2c。

当前集成 [C8d2c 实际 Session 运行时资源保留](LINUX-PORTAL-SESSION.md)。精确 SHA `b7c7dfc94df7327c5370806ce6acfa9679b0cd5a` 的 [CI 48718594581](https://github.com/YGHFv/LanVox/actions/runs/48718594581) 中，Linux 编译和严格 Tauri lint 成功，容量门槛 `session-custody-capacity-complete:32` 及 `unpolled`、`acquisition`、`remote-ready`、`held-close` 四个实际 GTK/Session runtime 销毁案例成功，owned runner 确认回收；C8d1 与其他 portal/GTK 诊断步骤也成功。Linux Tauri 测试为 174 passed / 1 failed / 8 ignored，唯一失败是既有 Android 投影策略测试把非阻塞提交可能返回的 `Ok(false)` 当作必定接受；该失败不是 C8d2c Session 门槛。Vault 因测试前置失败而 skipped，Debian 构建也 skipped，本 SHA 没有新包。完整日志与实际 receipts 位于 `.packaging/validation/b7c7dfc/`。主控已将测试改为对 `Ok(false)` 使用新的一次性票据有界重试，Windows 本机定向十次、Tauri 全量 119 passed / 6 ignored、严格 Clippy、格式及 diff 检查通过；Linux 新 SHA 验证仍待取得。容量测试不代表 32 个真实 GTK Sessions，public Tauri Busy-before-dispatch 动态覆盖仍缺失。

后续仍须将实际 portal 资源交给 child、在真实 wait 后保护异步 cleanup，再完成 native 初始化、SPA raw buffer、有界帧 IPC、manager/UI。Linux 系统屏幕发送继续禁用；Wayland、D01–D12 和长期性能目标未完成。当前切片未提供这些产品能力，也未获 C5/C8d 生产批准。

## 历史状态（2026-12-11）：deab787 资格闭合；C8d2b 托管原语待新 SHA 验证

精确 `deab78773e057b8e2da9cdb5789582505b9a33c6` 的 [CI 48705814520](https://github.com/YGHFv/LanVox/actions/runs/48705814520) 四 job 成功。Linux Tauri 174 passed / 6 ignored，vault 十次、C2/C3/C4、联合六案例、自有进程回收及 C5 均通过。C8d2a feature clippy/build/test-build、四个有序导入案例及两份 parent-death 收据均实际核验；13 个源码哈希与精确 Git blob 匹配，runner/二进制身份相符。Debian 13,377,502 字节，只读检查通过，SHA256 `0f85279bf10e1f625d857b80daca0d834b444246f3f0dc7178f4388ef58550fb`。完整证据保存在 `.packaging/validation/deab787/`，包未安装或启动。

当前 [C8d2b](LINUX-CHILD-ESCROW.md) 仅新增诊断特性下的有界资源托管与独立 12 案例矩阵。它复用实际 Owner，固定内部回调发布交接，跨泛型共享真实 32 槽；失去实际 wait 凭据或清理观察者后保留资源/许可。一次性 take 释放许可并把后续清理责任交给调用者，不代表异步 cleanup 已完成。新源码尚待本提交 Linux 类型检查、严格 lint、实际矩阵和四平台/包验证，不继承 deab787 结果。既有十秒期限、portal/session 和默认包行为保持原状。

后续必须转移真实 portal 资源并落实 retained async cleanup，再推进 native、SPA buffer、有界帧 IPC 和 manager/UI。Linux 系统屏幕发送继续禁用，Wayland、D01–D12、长期性能目标未完成。

## 历史状态（2026-12-11）：152900b 重启序号修复验证通过；C8d2a 待新 SHA 资格

精确 `152900b2197c95f39483138cbd37c608f240723d` 的 [CI 48697354656](https://github.com/YGHFv/LanVox/actions/runs/48697354656) 四 job 全部成功。Linux Tauri 为 174 passed / 6 ignored；vault 十次独立验证、C2/C3/C4、联合 GTK/portal 六用例与自有进程回收、C5 四诊断案例、C8d1 均实际通过。精确 Debian 包只读审计通过，SHA256 `e0b5414d5fa7dc903350d9d1dca39f23aac260d1087183583c60e81c32e64176`，未安装或启动。完整证据位于 `.packaging/validation/152900b/`；932 MB gate artifact 仅记录清单，C8d1 结论来自实际步骤和 stdout，未独立复核其中隐藏 JSON。

同一 ScreenShareManager 的共享重启现在保持转发 packetizer 序号连续，避免快速重启复用仍在恢复缓存中的序号；此范围不涵盖跨 manager 或 u16 环绕。当前新增 [C8d2a fresh-exec FD 资格](LINUX-CHILD-IMPORT.md) 复用 C8a 单次 FD parser 与 C8d1 creator/wait owner，提供四案例和收到能力后的 parent-death 门槛；代码与 runner 已集成，但 Linux 编译、真实执行及新 SHA CI/包证据尚待取得，不能继承 152900b 的结果。C5/C8d 均未获生产批准。

后续依次完成 portal retained async cleanup、native 初始化、SPA raw buffer adapter、有界帧 IPC、manager/UI，再单独执行 X11/Wayland 与真机验收。Linux 系统屏幕发送继续禁用，PipeWire 生产采集、Wayland、D01–D12 和长期性能目标仍未完成。

## 历史状态（2026-12-11）：0cb1724 NACK CI/包审计通过；重启序号连续修复待验证

精确 `0cb172445850098ab0efebea85b5ec29cbfcfce4` 的 [CI 48689404195](https://github.com/YGHFv/LanVox/actions/runs/48689404195) 四 job 全部成功。Linux 根测试/严格 lint、Tauri、vault 十次独立资格、C2/C3/C4、联合 GTK/portal、C5 与 C8d1 诊断均实际执行通过；精确 `LanVox_0.1.3_amd64.deb` 只读审计通过，SHA256 为 `a6ebe2c306ac6e06d59d323e8df170a637f7bc21609deb96cdfce5b75585872b`。包未安装或启动，完整证据位于 `.packaging/validation/0cb1724/`。

有界 NACK 切片已在此精确 SHA 通过四平台 CI 与 Linux 原生门槛：只允许视频流 `2`，最多 64 项/1024 字节；有界 CBOR visitor 拒绝空批次、错误流、超限、尾随字节和攻击者声明长度；`QuicPeerSession` 经现有反馈优先级队列接收反馈、选择重传，发送端仅在反馈成功入队后提交 retry 状态。后续生命周期复核发现快速停止/重启会在同一 QUIC peer history 中复用 packet sequence；当前工作树将转发 packetizer 移至持久 `ScreenShareManager` 并新增重启序号回归，本机定向测试、Tauri 全量 119 passed/6 ignored、严格 all-target Clippy、两工作区格式与 diff 检查通过，独立复审通过；新 SHA CI 尚待取得。不得把 `0cb1724` 的证据继承给这项重启修复，也不将 NACK 写成 GCC/BWE、动态码率、PipeWire/Wayland 或设备验收完成。

## 历史状态（2026-12-11）：f3736b8 C8d1 收据校验失败，已定位最小修复

基于已通过完整 Stage24C8 基线 `03b3d4058bbf0025147bfaf3ca990126785d8075` 接入的 opt-in C8d1 子进程 owner 生命周期诊断，已在精确 `f3736b8d1c2a7ddf55dc269170c422ff8a95a8f4` 的 [CI 48660174056](https://github.com/YGHFv/LanVox/actions/runs/48660174056) 执行。Docker、Android、Windows 三个 job 成功；Linux 根测试、严格 lint、legacy、可选软件 echo、Tauri 测试/严格 lint、十次独立 vault、C2/C3/C4、联合 GTK/portal 和 C5 步骤均成功。C8d1 的 clippy、build、test-build 通过，实际生命周期矩阵 **1 passed**。parent-death 收据记录两个进程均以 `-SIGKILL` 实际回收、`stage=complete`、`passed=true`、无 cleanup errors；唯一失败是它未序列化已实际观察的 `socket_eof` 字段，上层 runner 因收据不匹配失败。Debian 构建和上传因此 skipped，本 SHA 没有新 `.deb` 可检查。

CI 日志明确记录 `parent-death receipt mismatch: socket_eof`。helper 只有在 `parent.recv(1) == b""` 实际观察资源 socket EOF 后才会返回成功，但它没有把该事实写入 JSON；上层 runner 则要求 `socket_eof == true`。已在工作树做最小修复：在 EOF 断言成功后、标记完成前写入该字段；字段不预置，其他失败路径不会声称 EOF 成功。Python AST、收据字段顺序和 `git diff --check` 已通过；Linux 新 SHA 编译/执行仍待验证。

`f3736b8` 的 Linux 前置门槛和 runner artifacts 已归档于 `.packaging/validation/f3736b8/`；C8d1 的具体失败为收据契约不一致，后续门槛和 `.deb` 未执行。修复后的源码/补丁/哈希与静态验证需在本地归档，再推送普通源码提交取得新的精确 SHA CI。Windows 主机无可用 Cargo/rustc，不能以本地静态检查替代 Linux 门槛；不继承旧 SHA 的包或原生结果。Linux 系统屏幕发送、PipeWire/Wayland、D01–D12 真机验收及长期性能仍未完成。

## 历史 2022e68（2026-12-11）：四 job 闭合；Linux strict Tauri lint 失败，无新包

精确 `2022e68c9af9b040c6ac9c3e9d459bdd95cf4714` 的 [CI 48622916122](https://github.com/YGHFv/LanVox/actions/runs/48622916122) 四 job 已全部结束：Windows、Android 签名 APK/AAB、Docker 成功，Linux 失败。Windows core **149 passed / 0 failed**、legacy **138 passed / 0 failed**，PTT 与房间视频恢复均明确通过；Tauri **118 passed / 0 failed / 6 ignored**。Android、Docker 构建成功。

Linux root core **150 passed / 0 failed**、legacy **139 passed / 0 failed**，FEC、PTT 与房间视频恢复明确通过；根 strict lint、optional echo 成功。C8a `linux_fd_import` 十项新增测试全部通过；C8b core authority 十项新增测试与两项 compile-fail doctest 通过。Linux Tauri **160 passed / 0 failed / 6 ignored**，但 strict Tauri lint 在 `linux_fd_import.rs:2` 报 duplicated `cfg(target_os="linux")`，与 `lib.rs:32` 外层模块 cfg 重复，CI `-D warnings` 因而失败（完整日志4011–4034）。审计后最小修复已在本地移除文件内层 cfg，保留 `lib.rs` 外层 cfg；该修复不属于2022e68 SHA，须由下一精确 SHA 验证。

严格 Tauri lint 失败后，vault十次、C2/C3/C4、C7联合 GTK/portal 六组、C5 和 Debian构建/上传均为 **skipped**。最终 artifacts清单没有该SHA的 Linux gate后续产物或 `.deb`；无新包 hash、检查或安装结果。完整最终收据、四份 job日志、gate artifact、artifact清单和分步结论位于 `.packaging/validation/2022e68/`，详见同目录 `AUDIT.md`。此前 `54ca0c5` Linux GTK失败与无包、`9f124a7`旧SHA成功包、`e87edf0` Windows PTT失败继续保留为各自历史，不改变本轮结果。

视频恢复测试已改成等待实际 remote preview 精确等于独立真实 decoder 生成的恢复帧；本机十次 exact-preview 与完整 legacy core **138 passed / 0 failed**、core strict clippy、双 workspace fmt、Node和diff检查通过。此改动在2022e68 Linux根/legacy实际通过，但 CI strict Tauri lint 阻断了之后各门槛。

C8a FD import 与 C8b CaptureAuthority 在2022e68实际 Linux普通/Tauri测试通过。C8c desktop 原始权限候选目前主工作树本地集成并经独立只读审查；主控报告 helper的11项 retained-task与25项 parent actual-core探针通过，另有实际 C8b rlib 的helper11项通过。C8c 尚未进入任何精确SHA CI，Linux GTK/portal原生矩阵未执行；下个拟交付 SHA 包含C8c、上述单行lint修复与状态文档，C8d1不纳入。它们都不能继承本轮被跳过的原生门槛。Linux系统屏幕发送继续禁用；原生PipeWire owner/帧、Wayland、D01–D12及长期性能仍未完成。

## 历史 54ca0c5（2026-12-11）：联合门槛失败，无新 Debian 包

精确 `54ca0c51c07161c84263d6cd9a0a1a929c37c805` 的 [CI 48614821613](https://github.com/YGHFv/LanVox/actions/runs/48614821613) 四 job 已全部结束：Windows、Android 签名 APK/AAB、Docker 成功，Linux 失败，**不是全平台通过**。Windows 默认 core **149 passed / 0 failed**、legacy core **138 passed / 0 failed**，PTT 两模式明确通过，Tauri **118 passed / 0 failed / 6 ignored**；lint、前端、安装包与上传成功。

Linux core **150 passed / 0 failed**、legacy core **139 passed / 0 failed**，PTT 两模式与 FEC 明确通过；根严格 lint、可选 echo、Tauri **150 passed / 0 failed / 6 ignored** 及 Tauri 严格 lint 通过。新增六项联合会话纯测试均明确通过，包含于 150 总数；默认 ignored 不算原生执行。十次独立 vault 每份两个显式 native 测试通过；C2/C3/C4 各 **1 passed / 0 failed / 0 ignored**，自有进程回收确认。C5 严格 C 编译及四案例重新通过，加载库前后身份与精确源码 hash 一致，四子进程回收；early/late 有界未见 EOF、success/halfclose 实际 EOF 的边界保持 `production_approved:false`。

新增 `private_x11_parent_portal_session_lifecycle` 联合原生门槛为 **0 passed / 1 failed / 0 ignored**：`TestParentOwner::begin` 在 `linux_portal_parent.rs:671:18` 注册 GTK application 时返回 `org.gtk.Application` 对象已导出于 `/org/gtk/Application/anonymous`，栈进入 `combined_ready_stop`。日志不能区分 false/true 哪次调用，不声称六组联合矩阵已通过。runner 的 checked-fixture 失败日志标记与清理分支确认 **自有进程已回收（owned cleanup confirmed）**；最后通用失败信息源于测试非零退出，不能误写为回收未确认，也不能据回收成功写门槛通过。

Debian 构建和上传均 **skipped**；最终 artifact 清单没有本 SHA Linux Debian 包，故无新包 hash 或包审核结果。完整收据、Linux/Windows 日志、十份 vault、C2/C3/C4、联合失败与 C5 证据位于 `.packaging/validation/54ca0c5/`，独立审计见该目录 `AUDIT.md`。历史 `9f124a7` 包仍只属于旧 SHA，不继承为本轮包。

[C7c 联合会话](LINUX-PORTAL-SESSION.md) 源码已集成并取得上述普通测试结果，但原生资格未通过。GTK fixture 最小修复已落盘，下一修复精确 SHA 的编译、严格 lint、普通与全部原生门槛、跨平台 CI 和 Debian 审核仍待独立验证。

`RemoteReady` 仅表示原父窗口/portal 租约下持有 FD，不是采集就绪。Linux 系统屏幕发送继续禁用；原生 PipeWire owner、真实帧与客户端发送连接、Wayland、D01–D12 和长期性能仍未完成。

## 历史 9f124a7（2026-12-11）：四平台与包审核通过，C7c 当时待新 SHA

精确 `9f124a722ef467aaaaa101036309c0182cecd4f3` 的 [CI 48609287735](https://github.com/YGHFv/LanVox/actions/runs/48609287735) 四 job 均 completed/success：Windows、Linux、Android 签名 APK/AAB、Docker。Windows 默认 core **149 passed / 0 failed**、legacy core **138 passed / 0 failed / 0 ignored**，PTT 用例在两模式均明确 `ok`，后续 lint、Tauri、前端、安装包也成功。`e87edf0` 的 Windows **137 passed / 1 failed**、PTT **2 vs 1** 及后续步骤 skipped 必须保留为历史失败，本轮通过不改写旧收据。

Linux core **150 passed / 0 failed**、legacy core **139 passed**；PTT 两模式与 FEC 明确通过。根严格 lint、可选 echo、Tauri **144 passed / 0 failed / 5 ignored**、Tauri 严格 lint 通过。新增 RetainedTask 六项、portal actor 三项、父窗口 dispatcher 三项纯测试均明确通过，已包含于 144 总数。十次独立 vault 每份两个显式 native 测试通过；C2/C3/C4 各 **1 passed / 0 failed / 0 ignored**，自有进程回收确认。C4 第六组 retained join 与 C3 实际 native dispatcher 矩阵属于对应单个 enclosing test，不虚增通过项数。

C5 四案例、严格 C 编译、真实加载库前后身份、精确源码 hash、包与源包版本、子进程回收均重新核验通过；early `NULL/95`、late `NULL/17` 均 `no_eof_in_350ms`，success disconnect 后 EOF，halfclose native error 与显式 disconnect 前 EOF。保持 `production_approved:false`。实际 apt 事务只安装相关库/dev/modules，没有 daemon 包；此结论不扩展为 runner 全局进程断言。

精确 `.deb` 只读检查通过：`lan-vox` `0.1.3` `amd64`、ELF x64、desktop 与三图标、依赖及 `ldd` 正确；source-head 精确、source-status 空、metadata 逐字节一致。SHA256 **`70f7bb559937f7d79b40b004ad8caec3665f4452ca0595b50883cdd9830dcc3f`** 与 `SHA256SUMS` 一致。证据 `.packaging/validation/9f124a7/`；包 `.packaging/archives/20261211-stage24c7a-linux-9f124a7/`。未安装或启动。

[C7c 原父窗口与 portal 联合会话](LINUX-PORTAL-SESSION.md) 已集成源码、六条真实联合 fixture、独立 `--parent-portal` runner 与打包前 CI 门槛。两工作区 fmt、actionlint、diff 及 runner 隔离守卫检查通过；包含 C7c 的新精确 SHA 尚未取得 Linux 编译、严格 lint、普通测试或六条联合矩阵执行结果，不能继承 `9f124a7`。

`RemoteReady` 仅表示原父窗口/portal 租约下持有 FD，不是采集就绪。Linux 系统屏幕发送继续禁用；原生 PipeWire owner、真实帧与客户端发送连接、Wayland、D01–D12 和长期性能仍未完成。C5 为诊断，不授予生产 FD 所有权批准。

以下保留各精确 SHA 当时的成功、失败与待办；历史“下一切片”不覆盖上述当前状态。

## 历史 e87edf0（2026-12-11）：Linux C5/C6 与包通过，Windows PTT 失败

精确 `e87edf0d87d130a53ba8e20b6bd19f6d60a9a2cc` 的 [CI 48604355602](https://github.com/YGHFv/LanVox/actions/runs/48604355602) 四 job 均已结束：Linux、Android 签名 APK/AAB、Docker 成功，Windows 失败，**不是全平台通过**。Windows legacy core **137 passed / 1 failed / 0 ignored**，`native_ptt_startup_and_global_gate_stop_actual_encoder_without_soundcard` 在 `tests.rs:3996` 检查编码计数时实际 **2**、预期 **1**；其后根 lint、可选 echo、Tauri 测试/lint、前端、Windows 安装包与 artifact 步骤均 skipped。后继测试同步修正不能改写本轮失败收据。

本 SHA Linux 根工作区 core **150 passed / 0 failed**，FEC 回归明确 `ok`；根严格 lint、legacy core **139 passed**、可选 echo 通过。Tauri **132 passed / 0 failed / 5 ignored** 与严格 lint 通过，四项 C6 纯 observer 测试明确通过；C3/C4 原生测试执行了本 SHA 内的观察通知断言。十次独立 vault runner 各自新建 fixture，每份日志均有两个显式 native 测试通过；C2、C3、C4 各 **1 passed / 0 failed / 0 ignored**，自有进程回收确认。默认 ignored 项不算原生执行，单项测试内部矩阵不虚增通过数。

[C5 PipeWire CI 诊断](LINUX-PIPEWIRE-QUALIFICATION.md) 的 C11 严格编译和四个独立子进程案例实际完成并回收：early `NULL/ENOTSUP(95)`、late `NULL/EEXIST(17)` 均为 `no_eof_in_350ms`；success 显式 disconnect 后在 context/child 仍存活时观察 EOF；halfclose 观察 native error 与显式 disconnect 前 EOF。每例调用前后真实加载库的 path/device/inode/SHA256/build ID/dpkg 归属一致，唯一 native protocol 模块，二进制及源包版本 `0.3.48-1ubuntu3.2`。apt 实际安装记录只含相关库、dev、modules，未安装 pipewire/pipewire-bin/pipewire-pulse/wireplumber daemon 包；此结论仅覆盖安装事务。`production_approved:false`，有界未见 EOF 不提升为生产 FD 所有权保证。[C6](LINUX-PORTAL-SUPERVISION.md) 仍是只读租约观察，不是完整 supervisor 或原生采集。

本 SHA `.deb` 已独立下载并只读检查：`lan-vox` `0.1.3` `amd64`，ELF x64、desktop 与 32/128/256 三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与元数据一致，CI `ldd` 无缺失库；source-head 精确、source-status 为空。包 SHA256 **`22e9dedcc2064014d723033539bd95fec778ce713cbb2f77f6166327d55f1b9b`** 与 `SHA256SUMS` 一致，元数据与 gate 逐字节一致。最终 receipt、完整 Linux/Windows 日志、十份 vault、C2/C3/C4、C5 身份与四案例、只读检查保存在 `.packaging/validation/e87edf0/`；包保存在 `.packaging/archives/20261211-stage24c56-linux-e87edf0/`，未安装或启动。Linux 包通过不覆盖 Windows 失败。

下一切片 [C7a retained join](LINUX-PORTAL-JOIN.md) 和父窗口 dispatcher 接口源码/测试已集成，本轮同时包含 PTT 测试同步修正；未来精确 SHA 的编译、严格 lint、纯测试、C2/C3/C4 新矩阵、十次 vault 与跨平台 CI 仍须独立验证，不能继承 `e87edf0`。这些接口不是完整 supervisor、原生 PipeWire owner 或系统屏幕发送。Linux 发送继续禁用；Wayland、真实帧、D01–D12 与长期性能目标未完成。

## 2026-12-11 精确c904d87：C4 原生门槛与新包核验通过（历史基线）

精确 `c904d87dd4dd8e74937443d86804ce4fe5540b7d` 的 [CI 48600005177](https://github.com/YGHFv/LanVox/actions/runs/48600005177) 已四 job 全结束且全部成功：Windows、Android 签名 APK/AAB、Docker、Linux。Linux 根工作区通过（core **150 passed / 0 failed**），根严格 lint、legacy（core **139 passed**）、可选 echo 通过；Tauri **128 passed / 5 ignored** 与严格 lint 通过，新增纯测试 `remote_fd_wire_shape_index_and_message_ownership` 明确 `ok`。十次独立 vault runner 各自新建 fixture，每份日志均有两个显式 native 测试通过；C2、C3 与新增 C4 `private_bus_owned_remote_fd_lifecycle` 各 **1 passed / 0 failed / 0 ignored**，runner 均确认自有进程回收。默认 ignored 项不计为原生执行；C4 单项测试内的矩阵不另虚增通过项数。

本轮精确 SHA 的 `.deb` 已下载并只读检查：`lan-vox` 版本 `0.1.3`、`amd64`，ELF x64 可执行文件、desktop 入口与三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与元数据一致，CI `ldd` 无缺失库。包 SHA256 为 `3c19e982612c80175bb5eef23ca4dcd838d80794264ef050c6d586a6441ffc16`，与 `SHA256SUMS` 一致；source-head 为本提交，source-status 为空。最终 receipt、完整 Linux 日志、逐份 gate 与包检查保存在 `.packaging/validation/c904d87/`，包在 `.packaging/archives/20261211-stage24c4-linux-c904d87/`，未安装或启动。

[C4 owned remote FD](LINUX-PORTAL-REMOTE.md) 已取得本 SHA 的 Linux 编译、严格 lint、纯解析与显式私有 bus 生命周期证据，覆盖本切片 FD 所有权合同。它未连接原生 PipeWire、未取得像素、未完成 GTK 父窗口监督集成或 native capture thread join。Linux 系统发送继续禁用，Wayland、D01–D12 与长期性能目标仍未完成。

该历史基线之后，C5 CI 诊断与 C6 只读 observer 已在 `e87edf0` 取得独立 Linux 证据，但同轮 Windows PTT 失败；详见顶部当前记录。后续 C7a/父窗口 dispatcher 仍待新精确 SHA 门槛。

历史基线（不含 C4）：精确 `6866ebf82984f30cca9e1ec66f0fde0c0688ebfe` 的 [CI 48595248730](https://github.com/YGHFv/LanVox/actions/runs/48595248730) 已四 job 全结束且全部成功：Windows、Android 签名 APK/AAB、Docker、Linux。Linux 根工作区测试通过，FEC 回归明确 `ok`，core **150 passed / 0 failed / 0 ignored**；根严格 lint、legacy、可选 echo、Tauri **127 passed / 4 ignored** 与严格 lint 均通过。十次独立 vault runner 各创建新 fixture，十份日志每份无服务与私有 keyring 两项 native 测试均显式通过；C2 私有 bus 与 C3 私有 Xvfb 各 **1 passed / 0 failed / 0 ignored**，runner 均确认自有进程回收。普通测试中的 ignored 项不计为原生门槛通过。

该历史 SHA 的 `.deb` 已独立下载并只读检查：`lan-vox` 版本 `0.1.3`、`amd64`，可执行 ELF x64、desktop 入口与三个图标齐全，依赖 `libasound2, libwebkit2gtk-4.1-0, libgtk-3-0` 与包元数据一致，CI `ldd` 无缺失库。包 SHA256 为 `f4593ead1824bb0734a2fd0bc764584eda821c043faf4df6dcdc0417c74171b2`，与 artifact `SHA256SUMS` 一致；source-head 与本提交一致。最终 receipt、完整日志、逐份 gate 日志和检查证据保存在本地 `.packaging/validation/6866ebf/`，包保存在 `.packaging/archives/20261211-stage24-linux-6866ebf/`；未安装或启动。这些历史结果与包哈希仅属于 `6866ebf`，不作为本轮 C4 的证据。

FEC 用例分别保留两 peer 首次事件快照的修正已随本 SHA 执行 Linux 根测试通过；这解决了本轮测试收口，不据此声称复现了旧轮调度或修复了生产 FEC 缺陷。

当前 C5/C6 Linux 证据、Windows 失败及下一 C7a/父窗口接口边界见顶部；历史基线不替代新切片门槛。

## 2026-12-11 精确167f13d：C2/C3与凭据门槛通过，Linux根测试仍失败（历史记录）

精确 `167f13d56d4680c99a16514554c6270f1a41d223` 的 [CI 48589781785](https://github.com/YGHFv/LanVox/actions/runs/48589781785) 四个 job 均已结束：Windows、Android、Docker 成功，Linux 失败。Linux 唯一失败步骤是根工作区测试：core **149 passed / 1 failed**，`codec_quic_fec_recovers_only_for_authenticated_fec_eligible_packets` 在 `voice_session_tests.rs:2827` 的 `no-FEC packets use ordinary PLC` 断言失败。根严格 lint、legacy、可选 echo、Tauri **127 passed / 4 ignored** 和 Tauri 严格 lint 均通过。流程会在前序失败后继续收集独立门槛，不能从后续步骤运行反推根测试成功；本记录纠正此前监控中的该项误判。

十次独立 vault 脚本各自建立新 fixture，每次无服务与私有 keyring 两项 native 测试均实际通过。C2 `private_bus_owned_request_lifecycle` 和 C3 `private_x11_parent_lifecycle` 各 **1 passed / 0 ignored**，自有进程回收确认；C2 fixture 的 unsolicited reply 策略修复已通过真实原生矩阵。收据、完整 Linux 日志与各门槛日志留在 `.packaging/validation/167f13d/`。根测试失败仍阻止打包，`.deb` 步骤 skipped，无该 SHA 新包可下载核验。

FEC 用例原先只等待 FEC peer 恢复，就检查另一个独立 peer 的 PLC；跨连接接收与每 peer jitter 调度不同，属于有源码依据的同步缺口，尚未独立复现该次运行顺序，也不能认定生产 FEC 故障。测试现分别保留两个 peer 各自首次事件快照，保持原 4 秒等待、10ms 轮询、外层 15 秒期限和四项断言；本机旧测试单次通过未复现该调度，修正后十次独立 Cargo 定向运行通过，核心库全量 **149 passed**、all-targets 严格 Clippy 和 fmt 通过。日志位于 `.packaging/validation/stage24-fec-peer-wait/`，不替代新 SHA Linux CI。该历史轮次结束时 C4 仍处于草稿阶段；后续 C4 已在 `c904d87` 通过 Linux 门槛，见顶部记录。Linux 系统发送继续禁用，Wayland、PipeWire、D01–D12 和长期性能目标仍未完成。

## 2026-12-11 阶段24接续：原生门槛核对与 C2 fixture 修复（此前快照）

精确 `8138928e3279e6dcff9dea6060509546259c3ad3` 的 [CI 48507818182](https://github.com/YGHFv/LanVox/actions/runs/48507818182) 已四 job 全结束：Windows、Android、Docker success，Linux failure。Linux 根测试/严格 lint、legacy、可选 echo、Tauri **127 passed / 4 ignored** 和严格 lint 通过；十次独立 vault qualification 每次两个显式 native 测试均通过，首次完成固定 schema 与跨 mtime 回归资格；C3 自有 Xvfb **1 passed / 0 ignored**，进程回收确认。完整日志、十份 vault 日志和 run receipt 保存于本地 `.packaging/validation/8138928/`。

C2 在 `linux_portal_request_tests.rs:765` 等待 foreign Error 实际 client ingress 时失败；dbus-daemon 明确以 `requested_reply=0` 拒收。私有总线 wildcard allow 的默认 requested-reply 限制挡住了测试注入。修复仅为 C2 fixture 的 MethodReturn/Error 显式增加 send/receive unsolicited reply 规则；C3 配置、生产 raw envelope 来源校验、超时与隔离/进程归属门槛保持原行为。后继 Linux 原生结果待收集，不以静态审查替代。该轮 `.deb` skipped，无新包可核验，旧包哈希不可继承。

该历史快照中 OpenPipeWireRemote 的 C4 仅完成所有权设计复审，当时计划先收口 C2，再实现 FD 获取/转交及独立生命周期门槛；当前集成与待验证状态见顶部记录。Linux 系统屏幕发送保持禁用，Wayland、PipeWire、D01–D12 和长期性能目标继续待完成。每十分钟心跳最多十二小时用于本线程恢复检查，最新恢复点保留在 ignored checkpoints；不承诺宿主离线可运行。

本机集中验证：WSL 预装 libdbus/dbus-daemon 的四案例真实 wire probe 复现旧策略拦截 foreign Error/MethodReturn、新策略两者实际抵达客户端，且后续 genuine 同 serial 回复仍抵达；这是总线策略证据，不能替代 Rust C2。两模式 runner 守卫各 **8 项**拒绝用例通过，内嵌 Python 语法、actionlint、diff-check 通过。DrvFS 的 0700/Unix socket 限制首次验证失败已保留；改在自有 WSL 原生临时目录验证并清理，未安装工具或修改用户 bus。源码、补丁、哈希和日志归档于 `.packaging/archives/20261211-stage24c2-policy/`，新提交/CI 状态另记。

## 2026-12-09 路线图顺序0：设备基线与恢复维护

新增 [DEVICE-ACCEPTANCE.md](DEVICE-ACCEPTANCE.md)，固定 Windows↔Windows、Windows↔Android 及 Android 发送方向的 D01–D12 用例、来源校验、授权/停止/重入/旋转/后台/切网/伴音/反复启停/长期测量步骤和逐次记录模板。所有设备项目仍待验收；性能环节缺少计时或拷贝计数时明确记未测，不填入推算的优化收益。核对本地归档中 `a4e6541` 的精确 CI 48288673126 三 job 成功收据，以及远端 main 的文档基线 `cb71e93`；这些均为历史版本证据，不计为本切片的新 CI。

修复恢复记录指出的 `scripts/clean-build-cache.ps1` 问题：原路径遍历使用 `FileInfo.Parent`，遇到 Gradle wrapper 文件会失败，且此前 Cargo 清理已经执行。现共用文件/目录路径校验，检查到卷根、工作区内边界和 reparse point（包括末端尚不存在的路径），并在首次清理前预检完整路径计划。新增 `-CheckOnly`，不启动 Cargo/Go/Gradle、不删除产物；实际清理仍遵守运行进程和工作区边界约束。

本机 PowerShell 7 隔离回归 **15 项通过**，覆盖文件/目录/缺失路径、根目录与相邻目录越界、junction、junction 下缺失末端、含真实 wrapper 文件的完整预检，以及默认清理模式在 wrapper 缺失时提前失败并保留 Cargo/前端 sentinel。实际工作区 `-CheckOnly` 通过；另对当前生成工程真实 `gradlew.bat` 直接调用共用校验成功，没有运行 wrapper 或实际缓存清理。新增回归接入 Windows CI。

发布配置检查、Android 准备脚本 **7 项**、全部 PowerShell parser、actionlint 与 `git diff --check` 通过。初次只读预检遇到 `Split-Path -LiteralPath -Parent` 参数集冲突，已改用 `IO.Path.GetDirectoryName` 后复验通过；此为本切片实现时的失败，不覆盖阶段23原清理失败记录。没有修改 Rust/前端生产代码或依赖锁文件，未重跑媒体构建和设备测试，未操作手机、签名或系统网络。源码/补丁/校验清单及验证摘要本地归档于 `.packaging/archives/20261209-baseline-recovery/`；提交、推送与新 CI 状态单独记录。Linux24A仍是下一源码阶段，真实 Linux runner 门槛尚未完成。

## 2026-12-09 阶段24A：Linux 桌面构建基线（进行中）

Stage24A（进行中）：新增Ubuntu22.04 x64独立CI，串行执行两Rust工作区test/strict Clippy、legacy与可选AEC、前端Linux能力回归、软件H.264/Opus原生依赖及`.deb`检查，保存包control/ELF/依赖/desktop/icon/SHA证据。打包使用锁文件、单target、jobs=2，Secret Service和portal不在此切片。前端禁用Linux发送与凭据记忆并保留观看；已报告不支持凭据库时登录不再尝试写入。本机全量Playwright **172项通过**（相关62项包含其中，不重复累计）（首次Linux新用例发现无效写入，修复后通过），含TypeScript/Vite生产构建；真实Ubuntu结果尚待执行，Windows结果不替代Linux。`f996a6d`精确CI [48321124541](https://github.com/YGHFv/LanVox/actions/runs/48321124541) 三job全部成功，收据已归档，不继承给本阶段。

首轮源码 99813fb 的 CI 48326296755：Linux界面/格式检查通过，根workspace编译因 google/protobuf/timestamp.proto 缺失失败；Android与Docker成功，Windows被后续提交自动取消。修复提交 2efaa3f 增加 libprotobuf-dev 和标准导入预检，并隔离Release artifact收集；对应CI 48327897629进行中。保留首轮失败日志，不借用其它job成功作为Linux门槛。

第三轮 `14135f7` 的 CI [48328692499](https://github.com/YGHFv/LanVox/actions/runs/48328692499)：Windows、Android、Docker 成功；Linux 根工作区测试/strict Clippy、legacy、可选 AEC 通过，Tauri 105 通过、1 失败。失败为 Android 发送双端真实 QUIC fixture 等待连接超时；另发现 HoldPolicy::reset 未被非 Windows 测试覆盖的 dead_code 警告。现将 fixture 的物理 UDP 绑定改为和核心集成测试一致的回环临时端口，保持逻辑 overlay 地址并隔离旧 socket 数据；补充有界失败诊断与 reset 后必须重新释放按键的回归。尚待新 runner 核验，不能据此声称 Linux 门槛通过。第二轮 `2efaa3f` 已确认因 Ubuntu protoc 3.12 不支持 proto3 optional 失败，第三轮使用 protoc29.3 后解除该阻塞；所有失败日志已归档。

## 执行约束

- 仅在 `E:\MTool\Work\LanVox` 内修改项目；不删除、移动或重新初始化工作区根目录，不改外部项目、系统网络、防火墙或签名材料。
- 最多三个子代理，主线程分配互不重叠的文件、集中审查与验证。重型构建串行，Cargo 最多两个编译作业；低于 4 GiB 可用内存暂停新增重型构建。手机默认仅做只读诊断，不安装、不改系统设置。
- 既有未提交改动保留并审查。参考仓库、日志、截图、运行状态与构建产物留在 Git 忽略的 `.packaging/` 或 `dist/`；不得推送二进制、密钥、访问令牌或用户运行配置。
- 门槛通过后才明确列举源码、测试、清单和文档进行提交，检查暂存差异，普通 `git push origin main`；不强推、不打发布标签、不自动发布安装包。
- 每阶段记录命令、结果、提交号和剩余限制。恢复时先读本文件、`.packaging/checkpoints/` 和 Git 状态；已运行的主线程优先，不启动重复构建。
- 心跳每 10 分钟唤醒本线程，最长 12 小时；任务结束删除。心跳是恢复提示，不保证客户端关闭、宿主离线或权限丢失后的执行。
- 本地集中验证先 dot-source `. ./scripts/validation-env.ps1`，关闭增量编译和 dev/test 调试符号，两个 Rust 工作区共用 `CARGO_TARGET_DIR=.packaging/build-target`；每轮构建前调用 `Assert-LanVoxValidationResources` 检查内存和至少 20 GiB 剩余磁盘。阶段归档只保留源码、补丁、校验清单及必要日志；构建结束后用 `scripts/clean-build-cache.ps1` 清理可重建的 Cargo 输出，先核对无运行中构建。不要把多阶段 target 缓存长期累积为归档。

## 阶段与门槛

| 阶段 | 范围 | 当前状态 | 完成门槛 |
| --- | --- | --- | --- |
| A | 约束、参考项目、恢复机制与全项目计划盘点 | 本阶段完成 | 现状、架构缺口、参考提交与本地恢复记录已核查 |
| B | IPv6 监听就绪、地址候选、公网/内网通告、解析、拨号调度与 UDP 错误恢复 | 单机门槛通过，双端待验收 | 定向回归、真实本机 IPv6 通信、Rust 测试与严格 lint 通过 |
| C | 配置记忆、可检查/导入/导出/重置，窗口与观看模式 | 实现及浏览器门槛通过 | 14 项前端回归；原生窗口历史验证及本轮集成检查，完整多屏/实机矩阵仍待验收 |
| D | 观看链路、媒体观测、资源边界与网络诊断 | CPU 路径及本机像素门槛通过 | 时序与正常码率跳帧已回归；原生 GDI 合成像素 smoke 通过，GPU 路径尚未实现 |
| E | 全项目质量审查、Android 客户端构建检查、源码提交和本地归档 | 第一阶段已归档并普通推送 `c9276f2` | 两个 Rust 工作区格式/测试/Clippy、前端及脚本检查；源码暂存审查 |
| F | 跨运营商双真机、弱网、多屏、硬编解码和长期性能验收 | 待设备环境验收 | 真实测量记录，不能以单机/模拟替代 |

## 原有文档计划的真实边界

`ARCHITECTURE.md` 第十章是多周产品路线图，不是已实现功能清单。当前有 EasyTier 用户态组网、QUIC、软件 H.264 屏幕采集、音频、Docker/tsnet 适配和 Windows/Android 工程；下列目标仍需独立实现或实测：

- Phase 1：跨运营商秒连与小于 80ms 双端语音尚需真实设备证据。
- Phase 2：阶段 16 已接通 Windows 严格窗口 WGC CPU 读回与软件 OpenH264，本地源码门槛已完成，真实窗口、设备验收仍待执行；显示器保留 DXGI/GDI。HDR 色调映射、NVENC/AMF/QSV、GPU 硬解尚未实现。Windows 独立观看增加 GDI CPU 子窗口，主窗口/Android 仍为 JPEG IPC/Canvas；所有路径均不可宣称零拷贝。阶段 17 进程 loopback/独立伴音代码已完成源码与自动门槛收口，根全量、Tauri 常规测试和严格 lint、兼容 feature、Android ARM64 Rust check 以及 manager 本机端到端已有通过证据；Android APK/AAB CI 成功；外部设备与音画统一调度器仍未完成，小于 50ms、游戏掉帧指标仍需测量。
- Phase 3：拓扑当前只给推荐，媒体仍 Mesh；阶段 5 已实现 Docker LVSF v2 认证 packet relay，复用客户端间 QUIC，IPv4/IPv6 本机双 engine 音视频门槛已通过，生产适配器入口已开放。v2 不终止 TLS，明确拒绝非空 `sfu_cert_sha256`；codec SFU、自动切流与 simulcast 仍未接通。tsnet 控制与二进制 UDP bridge 已实现，需显式启动授权；Android helper 未集成，Tailnet/DERP/ACL 待验收。TUN+WFP 尚不支持。1 推 6 看与部署时限需要环境测试。
- Phase 4：Windows 全局 PTT 已完成阶段 15 源码和自动门槛，真实输入验收仍待执行；Windows 原生只读 HUD 已完成阶段21本地门槛，DeepFilterNet3 真实后端和 macOS/Linux 完整客户端尚需逐项实施，不得把枚举或接口当成功能完成。
- `DESKTOP-EXPERIENCE.md`：窗口/缓存/观看模式已有实现；配置管理本阶段补齐。多屏热拔插/DPI、硬件媒体管线及双真机列入专门门槛。
- `ANDROID.md`：已有权限/麦克风前台服务与可重复应用的原生插件；网络切换、权限撤销、后台恢复及签名安装必须保留真机验收边界。

## 参考项目

- ZViewer：`Zero-wyc/ZViewer`，本地只读参考固定在提交 `227a2f3e59a388654e471b4cdbc179d38fc6f60a`。重点评估全屏兼容与覆盖层、房间/观看会话分离、质量反馈与断线回退，不整体替换现有 QUIC 协议。
- Tauri 官方 window-state、LiveKit FocusLayout、Moonlight session：沿用 `DESKTOP-EXPERIENCE.md` 中的参考记录。

具体实现、验证结果与剩余事项随阶段完成追加，未通过门槛的条目不标为完成。

## 2026-12-08 本阶段集中验证

日志和产物均在本地忽略目录 `.packaging/validation/`，不推送运行配置、二进制或设备日志。

| 检查 | 结果与证据 |
| --- | --- |
| 根 Rust 工作区 `cargo test --workspace --locked -- --test-threads=1` | 249 通过、2 忽略（显式运行的 GDI smoke 另列、真实显示器采集）；`workspace-gate.log` |
| EasyTier 最新定向真实实例回归 | IPv6 UDP 引导、本机 no-TUN 两项通过；`easytier-final.log` |
| 最新地址迁移回归 | `cargo test -p lanvox-core room_voice --locked -- --test-threads=1` 六项通过，含新增两项缓存地址迁移测试；`core-address-gate.log`。上方 249 项全量统计在这两项新增之前，不累加成未经执行的全量结果 |
| 根工作区严格 Clippy | 最新地址迁移补丁后 `--workspace --all-targets --locked -- -D warnings` 通过；`clippy-address-gate.log` |
| Tauri 独立 Rust 工作区 | 34 测试通过；严格 Clippy 通过。初次 lint 的重复 cfg 属性已移除；`desktop-final.log`、`clippy-desktop-recheck.log` |
| 前端 | 生产构建及 14 项 Playwright 回归通过；`frontend-gate.log`，含迟到全屏请求清理、新旧全屏会话隔离、64 KiB 配置往返和超限导出提示 |
| Go helper | 9 项测试及 `go vet ./...` 通过；`go-gate.log`、`go-vet-gate.log`，含未知/离线目的节点隔离；尚未登录真实 Tailnet |
| Android Kotlin | `:app:compileArm64DebugKotlin` 成功；`android-kotlin.log`。跨 C/E 盘的 Kotlin 增量缓存异常触发无 daemon 回退，最终编译成功；生成代码有弃用警告 |
| Android Rust | 最新地址迁移和 Tailscale 补丁后 Tauri 库 `cargo check --target aarch64-linux-android --locked` 通过；`android-rust-final.log`，NDK 28.2，不等同 APK 打包或安装验收 |
| 格式与脚本 | 两工作区 fmt、版本检查、4 项 Android 准备脚本测试、diff-check 通过 |
| Windows 原生 GDI 实像素 | 显式运行 ignored `native_surface_pixels_fit_clear_and_owner_thread_release` 通过；专属父窗口/子 HWND 的 GetPixel 证明 RGB 顺序、contain 黑边、cover 中心裁剪、clear 隐藏、关闭和 owner 线程释放；不启动网络，不读取其他应用；`native-surface-smoke.log` |

本机 EasyTier 测试曾出现单次首包丢失。核查上游 2.0.3，路由查询表重建存在清空后填充窗口，已发现 peer 的快照并不保证下一 UDP 包必达。测试使用原 10 秒总限内每 200 ms、最多 50 次的探测，逐包校验内容与来源并隔离重复包；生产媒体保持 UDP 语义，由 QUIC 自身管理可靠控制/握手。未以单纯增大超时替代问题分析，也不保证上游永不丢包。

本轮独立观看使用 `com.ygvlive.lanvox.verify` 隔离用户缓存。已观察 `windows_gdi_cpu` 实际帧呈现计数持续增长、contain/cover 和原生全屏/Esc/置顶切换无加载错误，并正常停止采集和关闭窗口。桌面上存在测试程序触发的 Windows 安全中心网络授权提示，未点击授权、未修改防火墙；屏幕截图受遮挡，不能据此认定全部交互验收完成。另以专属合成帧 smoke 验证了原生实际颜色和比例，不把状态计数代替像素证据。截图只留本地。验证后二进制已重建为正常应用标识，仍仅本地保留。

最后审查修复 Tailscale 取消传播：空闲 TCP 帧读取可以取消重用，半帧取消只失效当前 socket，控制房间断开才广播关闭；两个同房 socket 的隔离与关闭回归通过。Go 对不在当前节点列表的目的地丢弃当前数据报，避免某个节点离线关闭其他节点共用的媒体桥。协议格式错误仍关闭当前桥。

第一阶段源码提交 `c9276f2ada24c6dd82653b1599f52cc2756933b1` 已普通推送至 `origin/main`，远端 HEAD 核对一致。共 66 个源码、测试、锁文件及文档文件；源码副本、二进制差异补丁、SHA256 清单与验证日志仅归档到本地 `.packaging/archives/20261208-ipv6-viewer-preferences/`。该次提交不包含构建产物、截图、参考仓库或运行配置。

## 成员状态同步阶段 1、2（已归档并普通推送 `f7f8184`）

已接通纯协议与认证状态机、无媒体 UDP 成员同步及客户端状态展示。停止媒体保留 presence；同次入房身份和 session 稳定，重新入房换代。昵称和音频开关属于发送者，RTT/路由与本地 DSP 不推进远端成员版本。DTO 使用 `member_sync_status`（unknown/fresh/stale）及可空的 `is_muted`、`is_deafened`、`screen_sharing`；仅已确认且未过期状态导出布尔值。QUIC 状态发送、采集首帧发布与视频流代隔离仍未实现，不能据本阶段把共享生命周期标为完成。

| 检查 | 本阶段证据 |
| --- | --- |
| 协议 | 4 项测试通过，最坏 State/Challenge/Response 为 701/706/749 字节；`member-proto.log` |
| 核心 | 54 项完整 core 测试通过；最终新增第 65 节点轮转回归后，8 项 room_voice 定向测试通过；`member-core-final.log`、`member-fanout-final.log`。未把新增回归累计成未经执行的 55 项全量结果 |
| 认证状态机 | 7 项回归通过，含每字节篡改、精确 MAC 向量、挑战 TTL/消费/退避/容量、退休代、来源与身份绑定、版本冲突、stale 高水位、60,001ms nonce 保留边界；包含于上述 core 全量 |
| 真 UDP 无媒体集成 | 独立临时回环端口验证双方 mute/deafen、单次丢包恢复、晚加入、5 秒 stale/恢复、重入房间、旧房间代隔离；未创建媒体 socket 或音频设备 |
| 发送资源窗口 | 每目标 20ms、每轮 100ms、每轮最多 64 次尝试；完整 peer 列表环形游标，慢节点和第 65 个目标均有定向回归。地址迁移在收包前立即清 pending，保留高水位与退休代 |
| 桌面与客户端 | 35 项 Tauri 测试通过，含 fresh/unknown/stale 可空 DTO 契约；生产前端 16 项回归通过，包含 320/390/820px 长名称、图标、滑条与文字边界、本地音量保持；`member-desktop.log`、`member-frontend-gate.log` |
| 严格 lint / Android | 两个 Rust 工作区严格 all-targets Clippy、两个 fmt、diff-check 通过；最终 Android ARM64 Tauri Rust check 通过；`member-clippy-final.log`、`member-desktop-clippy.log`、`member-android-rust.log`。本阶段未修改 Kotlin，沿用上一阶段编译证据，未安装 APK |

本阶段首次精确长度断言计算多加 100 字节，修正为逐字段计算后 codec 不变、边界测试通过。窄屏检查复现长名称溢出并调整成员卡片布局；正式回归随后发现按钮显示“65%”时无完整无障碍名称，补显式 aria-label 后全量通过。日志保留失败与修复证据，不把首次失败隐藏为始终通过。真机跨运营商、Android 权限与后台矩阵仍未验收。

## 成员状态同步阶段 3（已归档并普通推送 `e0ac8f2`）

同一个已签名 State 同时供 UDP 与 QUIC 使用；UDP 挑战仍是新成员会话的唯一安装入口，QUIC 只接受已确认身份、session 和证书 pin。Hello 显式能力协商保留旧协议版本，实际 CBOR 新旧兼容测试通过。每连接只有一个 watch 发送任务，接收队列容量 128，满时丢弃中间状态，不阻塞控制流；旧连接或房间代失效时拒绝排队事件。500 ms 是控制队列入队超时与本机收敛测试目标，不是网络送达承诺。

新成员代确认后退休旧连接，并阻断旧 allowlist 上的再次注册；已确认指纹过滤旧媒体通告，避免重建时恢复旧 pin。真实 QUIC 房间测试阻断 v2 UDP 后验证双向 mute/deafen、非法来源/指纹/房间代/连接 token 拒绝、Bob 重入换 pin、旧 connector 立即拒绝和新连接恢复。无声卡，不改防火墙。

| 检查 | 本阶段证据 |
| --- | --- |
| 协议 | `cargo test -p lanvox-proto --locked`：6 项通过；`member-quic-proto.log` |
| 传输 | `cargo test -p lanvox-transport quic --locked -- --test-threads=1`：5 项通过，含真实 IPv4/IPv6、EasyTier no-TUN QUIC、双端证书 pin 拒绝、媒体优先级与恢复；`member-quic-transport.log` |
| 核心 | `cargo test -p lanvox-core --locked -- --test-threads=1`：63 项通过；`member-quic-core-gate.log`。之后强化队列饱和与 lint 写法，4 项桥接定向回归通过；`member-quic-pressure.log` |
| 桥接与退出 | 四项真实 QUIC / worker 回归验证初始与最新快照、连接替换 token、无 Hello / false 能力旧端媒体、超限报文、矛盾 Hello / 伪身份、128 容量饱和后继续处理控制、持有 connector 时 2 秒内停机；包含于上述记录 |
| 桌面 | 独立 Tauri 工作区 35 测试通过，严格 all-targets Clippy 通过；`member-quic-desktop.log`、`member-quic-desktop-clippy.log` |
| 严格 lint / 格式 | 根工作区 all-targets Clippy、两个工作区 fmt 和 diff-check 通过；`member-quic-clippy-final.log` |
| Android | 最终 ARM64 Tauri Rust `cargo check --locked` 通过；`member-quic-android.log`。Kotlin、前端、Go helper 本阶段未修改，沿用前阶段证据，未安装 APK |

集中测试首先复现真实停机死锁：保留的旧 connector 仍持有视频发送端，运行中的 blocking decoder 不会因 abort 或其余 sender 释放而退出。修复为独立 Notify 唤醒，仍保持单个 blocking worker 与 256 容量媒体队列；真实房间用例在原 15 秒上限内通过。另保留实际已安装媒体记录，以身份变更标记触发重建，防新 pin 暂缺时跳过旧实例清理。新增停机回归首次使用空信任列表被现有 TLS guard 拒绝，补真实远端 pin 后通过；首轮严格 lint 的布尔表达式已按建议简化。失败与修复日志保留，不增加时限掩盖缺陷。

本阶段源代码、补丁、SHA256 清单及日志归档到本地 `.packaging/archives/20261208-member-quic/`，仅经审查的源码、测试与文档进入提交。共享首帧发布、错误/停止回调、流代及旧视频队列门禁属于下一阶段。

## 成员状态同步阶段 4：共享生命周期（本机门槛通过）

本阶段接通实际首个关键帧发布、动态尺寸与编码元数据切代、停止/持续错误/panic/取消撤销，以及跨共享连续帧号和持久接收政策。停止后旧队列 token、旧 datagram 和旧房间回调不能恢复画面；解码器清理或语音实例重建不解除停止门禁。详细语义和过渡版本兼容限制见 `MEMBER-STATE-SYNC.md` 阶段 4。

| 检查 | 本阶段证据 |
| --- | --- |
| 视频 | `cargo test -p lanvox-video --locked -- --test-threads=1`：84 通过、2 忽略（交互式真实显示器采集及另有历史证据的 GDI smoke）；`stream-video.log` |
| 核心 | 最终完整 core 68 项通过；`stream-core-final.log`。含真实 UDP 声明、真实 codec/packetizer/decoder、真实 QUIC 停止与重建、standalone→managed registry 过渡、旧队列及旧包门禁；无物理声卡 |
| 桌面 | 最终 Tauri 库 39 项通过；`stream-desktop-gate.log`。合成采集实际 H.264 161×91→160×90、动态改为 80×60 后新代发布、已发布后持续故障/panic、停止与离房重入 |
| 严格 lint | 根与独立 Tauri 工作区 `--all-targets --locked -- -D warnings` 均通过；`stream-clippy-final.log`、`stream-desktop-clippy-final.log` |
| Android | 最终 ARM64 Tauri Rust check 通过，NDK 28.2；`stream-android.log`。Kotlin、前端及 Go 本阶段未修改，沿用前阶段证据；没有打包、安装或操作手机 |
| 格式与归档 | 两工作区 fmt、diff-check 和显式源码暂存审查；本地归档 `.packaging/archives/20261208-stream-lifecycle/` 保存源码、补丁、SHA256 与日志，不推送构建产物 |

审查额外发现并修复两处缺口：动态窗口改变编码尺寸后首帧声明不更新，现从新关键帧重新签发共享代；先启动 standalone voice 再开启 presence 时两者持不同 registry，现有界停止旧实例后才安装托管 bridge，并补真实 QUIC 回归。桌面严格 lint 曾发现新增测试的锁作用域跨 await 分析问题，改为显式词法作用域后通过；失败日志保留。

上述是本机合成与回环门槛。真实 Windows↔Android、跨运营商 IPv6、多屏热拔插、弱网和长时间性能仍待设备验收，不把它们标成已完成。

## 阶段 5：Docker LVSF v2 认证中继（本机门槛通过）

已实现共享有界二进制协议、独立 HKDF/HMAC 域、来源 cookie、双序列乱序窗口、HTTP 房票预置、虚拟地址成员快照及两个逻辑 socket 上的用户态中继。客户端复用 pinned QUIC、无媒体成员同步和既有音视频管线；服务端不终止 QUIC，不解码媒体。部署与精确信任边界见 [DOCKER-RELAY.md](DOCKER-RELAY.md)。

真实双 engine IPv4/IPv6 回环门槛通过后，生产适配器入口已开放。`sfu_cert_sha256` 为 `None`，非空明确拒绝；不把未消费的服务端证书字段写为 pin 已实施。持 PSK 的服务端可伪造同房认证状态，未增加抵抗恶意服务端的独立成员身份保证。客户端不能随机生成 Docker 房票后直接组网，需先由配置 v2 的 HTTP 服务创建并预置。默认 Compose 控制面不变，使用显式 relay overlay 开启 UDP。

| 检查 | 本阶段证据 |
| --- | --- |
| 根工作区 | `cargo test --workspace --locked -- --test-threads=1`：321 通过、2 忽略；其中 core 73、net 57、proto 12、server 20、HTTP 32、transport 15、audio 28、video 84；`relay-workspace.log` |
| 真实中继链路 | IPv4/IPv6 各两 engine：无声卡 presence、pinned QUIC 双向音频、真实编码/解码逐像素视频、停止旧包拒绝和 Leave 收敛；`relay-engines-final.log`，也包含于上述全量 |
| 服务端生产进程 | 全量之后新增两个 CLI 用例，4 项 `serve_binary_` 定向通过：v2 配对启动并发布 health/session/持久房票，缺一参数拒绝且不创建状态；`relay-server-cli.log`。不累加成未经执行的 323 项全量 |
| 桌面与前端 | Tauri 39 测试通过，独立工作区严格 all-targets Clippy 通过；前端生产构建与 18 项 Playwright 通过（2 workers），含 HTTP 预置后精确房票 join、预置失败不启动媒体；`relay-desktop.log`、`relay-desktop-clippy.log`、`relay-frontend-final.log` |
| 严格 lint | 根工作区 `--workspace --all-targets --locked -- -D warnings` 通过；`relay-clippy-gate.log`。最后新增 CLI 测试的 lint 另见 `relay-clippy-complete.log` |
| Android 与格式 | ARM64 Tauri Rust `cargo check --target aarch64-linux-android --locked` 通过，`relay-android.log`；两个工作区 fmt/diff-check 通过。Kotlin 和 Go 未变，沿用既有证据；未安装或操作手机 |
| IPv6 与手机边界 | 代码支持真实 IPv6 endpoint 与 AAAA；DNS 尚无跨地址族握手回退，NAT／来源变化需重入。真实外网、手机和容器部署未验收 |
| 归档与提交 | 本地 `.packaging/archives/20261208-docker-relay/` 保存阶段源码、补丁、SHA256 与成功及失败日志；普通推送结果以该目录 `push.json` 为准，仅提交源码/测试/锁文件/部署清单/文档 |

集中验证复现并修复退出竞态：原先 Leave 仅入队后 yield 就关闭，远端只能等 15 秒回收。现最多等待 200ms 本机 UDP 发送反馈，然后关闭并等待 worker，取消仍清理。切房预接入由 RAII 覆盖，失联清房间/共享权限且旧事件不能恢复状态。首次测试的非 Send 异步观察改为 LocalSet；服务端测试的新 cookie 交换重置 Join epoch；前端历史手填 SFU 用例改为服务器预置中继流程。严格 lint 的等价表达式整理已完成，失败日志一并保留。

codec SFU、simulcast、自动回落、多人大带宽与外网真机矩阵仍保留为后续任务。

## 阶段 6：实际媒体路径与推荐分离

引擎从成功提交的适配器派生 `selected_media_path`（Mesh＋EasyTier／Tailnet／Docker relay）。规划器仍独立给出建议，房票中继地址不再当作 codec SFU 能力。DTO 新增建议对象并保留旧推荐字段；旧后端缺新路径时前端显示未知。失联／离房清空策略，停止语音但保留房间不清空策略；该字段不证明存在认证媒体连接。

网络面板和成员／顶栏分别展示策略与推荐，Docker 地址标为远端中继端点，零 RTT 显示未测量。导出诊断 schema 2 加入白名单枚举和地址角色，拒绝带节点身份的 Debug 字符串，不导出推荐理由、房票与日志。畸形路径或推荐理由不会导致 UI 崩溃。

| 检查 | 本阶段证据 |
| --- | --- |
| 核心 | `cargo test -p lanvox-core --locked -- --test-threads=1`：75 项通过，含五成员推荐 SuperNode 而实际 Mesh、三 carrier 序列化／旧快照兼容、IPv4／IPv6 双 engine 音视频及停止／离房策略；`topology-core.log` |
| 桌面与 Android | Tauri 40 项通过，两个工作区严格 all-targets Clippy 通过，ARM64 Rust check 通过；`topology-desktop.log`、`topology-clippy.log`、`topology-desktop-clippy.log`、`topology-android.log` |
| 前端 | 生产构建与 23 项 Playwright 通过（2 workers），含旧 DTO／不同推荐／退出／畸形对象的生产 UI 回归和诊断脱敏；`topology-frontend.log` |
| 归档 | 两工作区 fmt 和 diff-check 通过；显式暂存源码，归档 `.packaging/archives/20261208-selected-media-path/` 保存源码、补丁、SHA256、日志和普通推送核对记录 |

本阶段不实现 SuperNode／SFU 转发、自动切流、GCC 带宽闭环或公网／真机验收。

## 阶段 7：有界双栈 Cookie 探测与源会话出站校验

在一次 5 秒预算内，DNS 前 32 项过滤去重后按 IPv6／IPv4 交替进行真实协议 Cookie 探测；非末候选最多 600ms，单候选／末候选保留剩余预算。最多 16 次 Join、20 次 bootstrap 发送，额度用尽停止发送但继续接收在途响应。只有首个合法 Cookie 对应的原 socket 可以进入 Confirm，之后不跨候选回退；ACK 与完整自身成员快照仍是连接提交条件。具体边界见 [DOCKER-RELAY.md](DOCKER-RELAY.md)。

服务端在实际 UDP 发送前复核排队 Data 的源身份、nonce、epoch、地址、虚拟 IP 与在线期限，和接收方及 provisioning 使用同一读锁。源离开、空闲过期或同 nonce 重新加入不能恢复旧副本；不相关成员离开不影响健康源的数据，成员控制包保持原规则。

| 检查 | 本阶段证据 |
| --- | --- |
| 网络与服务端 | net 66、server 库 23、HTTP 集成 34 项全部通过；`fallback-net-server-heap.log` |
| 候选与资源 | 真实 UDP 双向地址族转换、同族黑洞、来源／MAC／身份／时钟校验、Confirm 后黑洞不跨候选、DNS 延迟共享期限、4.05 秒晚 Cookie、三个取消边界无重试且实际源端口可重绑；包含于 net 全量 |
| 最后名额与队列 | 单个生产中继容量 1，失败候选转发至同一实例并丢 Cookie，未发 Confirm，获胜候选可接入且额外客户端被拒；源离开后的实际 UDP 输出只包含有效控制包和其他健康源数据；包含于上述全量 |
| 核心 | 最终完整 75 项通过，含 IPv4／IPv6 双 engine presence、pinned QUIC、合成双向音频、真实编码视频与停流；`fallback-core-final.log` |
| 桌面与 Android | Tauri 40 项、两个 Rust 工作区严格 all-targets Clippy、Android ARM64 Rust check、两个 fmt 与 diff-check 通过；`fallback-desktop.log`、`fallback-clippy.log`、`fallback-desktop-clippy.log`、`fallback-android.log` |
| 复用证据 | 前端、Kotlin、Go 未修改，沿用阶段 6 前端 23 项及既有 Kotlin／Go 证据；未安装 APK，未操作手机 |
| 归档 | `.packaging/archives/20261208-relay-fallback/` 保存源码、补丁、SHA256、成功与失败日志及普通推送核对记录；只推送源码／测试／锁文件／文档 |

集中验证先发现 Windows 测试栈溢出：拆分后的握手 future 中两段 64 KiB 数组占用栈空间。缩小缓冲又被既有超长垃圾包回归捕获，Windows 的 `WSAEMSGSIZE` 会提前中止握手；最终使用固定大小堆缓冲，保留完整 UDP 接收后按协议长度拒绝的行为。Mock Cookie 统一从同一签发时间计算有效期，避免毫秒边界偶发超限。核心首次回归发现恢复等待直接索引瞬时空列表；改为在原 3 秒内寻找目标 peer 且解码至少两帧，未降低恢复门槛，也不据此推断实际连接替换的原因。失败日志均保留。

本阶段支持 Confirm 前的有限候选回退，不能保证所有 DNS 候选均被尝试，也不支持 Confirm／ACK／快照阶段跨地址迁移。取消后的可能服务端占位依赖剩余 Cookie 有效期加 15 秒空闲及调度回收。真实容器、跨运营商双设备与手机生命周期仍待环境验收。

## 阶段 8：登录凭据系统缓存与迁移

Windows 已接入当前用户的 Credential Manager，Android 已接入 Keystore AES-GCM 与固定应用文件；浏览器和不支持可靠消息来源检查的旧 Android WebView 使用内存会话。普通偏好继续记忆，公开缓存仅保存安全 origin、辅助设置和允许恢复标记，真实 token／房票不再落入 WebView 缓存。旧缓存先清理，已有原生记录优先；迁移或恢复经过 `/me` 才激活账户。精确契约与限制见 [SECURE-CACHE.md](SECURE-CACHE.md)。

前后端分别串行处理 vault 操作；已接受的原生写入完整执行后才删除。退出或切服先清内存并禁止自动恢复，迟到的 load／save／账户／房间／昵称回调不能恢复旧授权。系统删除失败及浏览器清理失败均单独提示，提供清除重试。服务器地址表单和合法反代路径保留在内存及凭据槽，普通偏好磁盘只写 origin。

| 检查 | 本阶段证据 |
| --- | --- |
| 桌面原生 | Tauri 44 项通过，含真实 Windows 随机隔离凭据目标的读取／保存／替换／删除、记录及来源限制、调用方取消写入后排队删除；`vault-desktop.log`。测试不读取或覆盖应用实际槽 |
| 前端 | 生产 TypeScript／Vite 构建与 Playwright 40 项通过，2 workers；保留既有 23 项并新增 17 项生产 UI 回归，覆盖旧缓存迁移、损坏／过期、重启恢复、延迟 load／save／me、退出／切服、房间及昵称迟到、双存储失败、草稿与导入导出脱敏、反代路径；`vault-frontend.log` |
| Android | ARM64 Rust check 和 `:app:compileArm64DebugKotlin` 通过；`vault-android-rust.log`、`vault-android-kotlin.log`。只编译，未安装 APK 或操作手机，尚未实测 Keystore |
| 静态与复用证据 | 独立 Tauri 工作区严格 all-targets Clippy、两个 Rust 工作区 fmt 和 diff-check 通过；`vault-desktop-clippy.log`。根 Rust 网络／核心及 Go 未修改，沿用阶段 7 及既有证据 |
| 归档 | `.packaging/archives/20261208-secure-cache/` 保存源码、补丁、SHA256、成功与失败日志及普通推送核对记录；仅提交源码／测试／锁文件／文档 |

交叉审查发现地址草稿仍会经普通 profile 明文写入，现统一净化启动清理、普通保存和配置替换的磁盘表示；另补齐删除失败后登录也失败的残留提示，以及迟到刷新错误的会话门禁。原生首次构建的类型推断与测试闭包问题已修复；Kotlin 启动参数与 SDK 环境错误日志均保留。Tauri 请求来源限制依赖锁定运行时的真实来源检查，窗口 URL 只是附加约束；旧 WebView 缺少该能力时拒绝 vault，未通过局部 AppManifest 改变全部应用命令权限。

阶段 8 不移除 JS 内存 bearer；当时遗留的 SSE query token 已在阶段 10 改为 header。完整原生网络代理尚未实施，不声称可防同系统用户恶意代码，也不把 Android 编译当作实机加密与恢复验收。

## 阶段 9：真实发送压力接入共享编码

已将当前认证 QUIC 的发送/丢包/拥塞/缓冲与含等待中包的队列观测，经有界聚合、共享 lease 和连接 fence 接入实际编码目标。250ms 采样、约 1s 最差路径聚合；Unknown 阻止恢复，连续健康活动允许保守恢复。桌面满队列在采集前跳帧，metadata 保持用户码率上限，前端分别显示输出与目标。完整语义与限制见 [NETWORK-FEEDBACK.md](NETWORK-FEEDBACK.md)。不称 GCC、BWE 或视频 ACK。

| 检查 | 本阶段证据 |
| --- | --- |
| Transport 与 Video | Transport 20 项；Video 91 项通过、2 忽略；真实 QUIC 阻塞/等待队列/优先级与实际 H.264 重建解码；`feedback-transport.log`、`feedback-video.log` |
| Core | 完整 84 项通过，含真实采集编码→带 lease QUIC→首帧解码→阻塞→聚合→目标下降及重连/退休/停止 fence；`feedback-core-complete.log` |
| 桌面与前端 | Tauri 48 项通过；生产构建与 Playwright 40 项通过、2 workers；`feedback-desktop.log`、`feedback-frontend.log` |
| 静态与 Android | 两工作区严格 all-targets Clippy、ARM64 Rust check、fmt/diff 通过；`feedback-clippy.log`、`feedback-desktop-clippy-final.log`、`feedback-android.log`。Kotlin 未改，未安装或操作手机 |
| 归档 | `.packaging/archives/20261208-network-feedback/` 留存显式源码、补丁、SHA256、审查和成功/失败日志；普通推送结果以 `push.json` 为准 |

集中验证发现压力测试首帧默认 1160 字节 payload 超过生产 QUIC 媒体限制，现与生产一致在首次编码前设 1100；保留真实带 lease 发送与完整帧解码，不以伪造反馈绕过测试。审查修复编码器 setter panic 后 publication 锁中毒导致清理二次 panic，并补撤销回归；trait 明确 setter 错误时保配置不变。Tauri lint 首次发现测试 `ok().expect()` 写法，已修复并复验。失败日志保留。

本阶段为本机回环及合成媒体门槛，真实 Windows↔Android、跨运营商 IPv6、弱网、硬件编码及长时间性能仍待验收。

## 阶段 10：事件流 header 鉴权与断线恢复同步

已移除客户端 EventSource query token，使用 fetch streaming 与 Bearer header，服务端事件路由拒绝全部 query；保留反代 base path，拒绝事件请求重定向。补齐有界字节解析、单连接取消与退避、无 reader 时的鉴权轮询及准确侧栏状态。每次 connected 与全局失效都通过纯 GET 同步房间及当前房间公告、IPv6 helper，避免重连意外撤销本机节点。契约、升级要求与限制见 [SERVER-EVENTS.md](SERVER-EVENTS.md)。

| 检查 | 本阶段证据 |
| --- | --- |
| 服务端 | 完整 23 项库测试与 35 项真实 HTTP 集成通过，含双 Bearer 顺序事件、query/重复头拒绝、注销、真实 TTL 过期、CORS 实际流；`sse-server-targeted.log` |
| 前端 | TypeScript/Vite 生产构建及完整 Playwright 56 项通过，2 workers；原有 40 项保留，新增 parser 4、生产 store 5、真实 Node HTTP stream 7；`sse-frontend-final.log`。真实网络流和受控 I/O 状态测试分别记录，不混称实际 WebView 验收 |
| 恢复与取消 | 500 次事件合并单飞/trailing、旧订阅/旧 401/同房间 ID 代次隔离；实际挂 JSON body 退出关闭、新登录立即同步，以及总超时释放后补同步；包含于上述前端全量 |
| 静态及复用 | 根工作区严格 all-targets Clippy、两个 fmt 与 diff-check 通过；`sse-clippy.log`。Tauri Rust、Kotlin、Go 未改，沿用阶段 9/8 及既有证据；未安装或操作手机 |
| 归档 | `.packaging/archives/20261208-sse-header/` 留存源码、补丁、SHA256、审查、成功和失败日志及普通推送核对记录；仅推送源码/测试/清单/文档 |

交叉审查修复旧 JSON 请求响应头后清掉 timeout、跨订阅 running 槽被永久占用的问题：现超时覆盖 body，关闭订阅会 abort 三类 GET，每次订阅拥有独立同步槽并在提交前复核订阅/账户/房间代次。服务端 401/403 在读取错误 body 前按状态处理。第一次前端全量暴露 Node 模拟原生环境被其它 spec 的浏览器 API 模块缓存污染，现独立 Playwright project 隔离 worker 模块缓存，保留全部断言后全量通过；真实重定向测试先错误地要求 OPTIONS 带鉴权，已仅对实际 GET 检查。失败日志保留。

本阶段不移除 JS 内存 bearer，不清理外部历史代理日志；真实 Windows WebView2、Android release streaming/后台、跨运营商网络及设备生命周期仍待验收。同步短响应仍没有新增大小上限，完整原生 HTTP 代理与进一步 HTTP 资源治理留待独立阶段。

## GitHub 自动构建修复（阶段 10 后插入）

用户反馈缺少 Windows、Android、Docker 下载及 CI 报错。已核查运行 `47970918810` 和 `47977565044`：Docker 镜像本身构建成功，失败在旧 smoke 仍要求随机 Docker 邀请码成功；LVSF v2 已改为 HTTP 预置，这个拒绝属于正确行为。现 smoke 保留离线 Docker 邀请拒绝，另验证实际 HTTP 健康、Bearer 注册、服务器预置 Docker 房票、列表一致及注销后拒绝。

main 推送和 main 上手动运行新增 Windows NSIS/MSI、Android ARM64 APK/AAB、Docker 导出镜像三个独立 artifacts；Android 统一复用用户既有四项仓库签名 secrets，不生成替代密钥。PR 不生成包或读取签名；复用 CI 的发布门槛不重复打包。Release 的 Docker 构建不再依赖 Windows/Android 成功，正式草稿仍等待所有正式包。下载、导入及正式发布差异见 [RELEASING.md](RELEASING.md)。

本地 actionlint 1.7.12、版本检查、四项 Android 准备脚本回归、实际生产服务 HTTP smoke、diff-check 通过；主机无 Docker，容器与完整远端安装包必须以新 Actions 的 job/artifacts 为准。没有推送二进制、创建标签、发布 Release 或修改签名材料；该源码修复不包含仍在实施的 Android 生命周期补丁。

源码修复 `15f25c4` 后，远端发现 Android SDK 初始化动作默认安装的旧 `tools` 包已移除。后续 `f7dba75` 显式指定 `platform-tools`，两个工作流均通过 actionlint。运行 [47980755985](https://github.com/YGHFv/LanVox/actions/runs/47980755985) 的 Android APK/AAB 和 Docker 镜像已实际构建、验证并上传；下载的两类 Android 包校验和正确，证书均与用户原有本机 keystore 一致，证据 `github-android-signature-match.json`。Windows 仍在运行，未把它标为已产出。CI 修复分别归档在 `.packaging/archives/20261208-ci-platform-packages/` 和 `20261208-ci-sdk-tools/`。

## 阶段 11：Android 语音操作所有权与中断恢复

核心、音频运行时、Tauri 和 Kotlin 以房间 generation 与进程单调 operation 绑定操作。音频许可 pending/enabled/revoked 不可复活，构造提交与撤权通过短锁复核；旧设备错误、旧拨号和旧 stop 不影响替代操作。Tauri 使用单 worker、最新请求及进程单 Channel，调用方取消、换房、离房和退出先关闭许可；普通停止未获原生确认则拒绝继续准备。Kotlin 增加精确服务 ready、stop tombstone、焦点丢失与通知停止处理。前端准确区分等待连接和设备运行，中断后需用户显式恢复，权限弹窗等待不阻塞离房。契约与限制见 [ANDROID-VOICE-LIFECYCLE.md](ANDROID-VOICE-LIFECYCLE.md)。

| 检查 | 本阶段证据 |
| --- | --- |
| 核心与音频 | 完整 core 92、audio 31 项通过，含真实双端 QUIC 音频与保留 presence、构造屏障撤权、同票跨代、旧设备回调、实际 worker/队列永久门禁；`lifecycle-core-audio-complete.log` |
| Tauri | 完整 55 项通过，新增七项原生适配器/实际 Rust Channel 回归覆盖待权限取消、调用方取消、替换、迟到事件、设备失败、原生停止失败、突发及退出撤权；`lifecycle-desktop.log` |
| 前端 | TypeScript/Vite 生产构建与完整 Playwright 62 项通过，2 workers，新增六项生产 UI 状态/恢复/迟到响应回归；`lifecycle-frontend.log` |
| Android | ARM64 Rust check、`:app:compileArm64DebugKotlin` 及生产纯 Kotlin policy 七项确定性用例通过；`lifecycle-android-rust.log`、`lifecycle-android-kotlin.log`、`lifecycle-kotlin-policy.log`。未安装或操作手机 |
| 静态 | 两工作区严格 all-targets Clippy、两个 fmt 与 diff-check 通过；`lifecycle-clippy.log`、`lifecycle-desktop-clippy.log`、`lifecycle-static.log` |
| 归档 | `.packaging/archives/20261208-android-voice-lifecycle/` 保存 23 项显式源码、补丁、SHA256、审查及成功/失败日志；普通源码推送状态以 `push.json` 为准 |

集中验证先发现新测试引用不存在的快照字段，改为 ticket、endpoint、成员状态和真实 presence 任务断言。真实 QUIC 新用例随后发现测试 UDP 适配器把未绑定远端端口当成本地 socket 断线，导致 Quinn 关闭端点；现按单包丢失处理并增加原 socket 后续双向通信回归，保留 5 秒连接/15 秒整体门槛。测试也通过引擎真实偏好关闭 AGC/DTX，避免仅设置启动 config 被覆盖。交叉审查修复 supervisor 退出两次锁间发布新许可的竞态，并加入 worker 异常清理。失败日志均保留。

本阶段不承诺无缝 Activity 重建：旧系统权限回调未返回时拒绝新准备。Exit 同步关 gate 并派发精确 stop，不阻塞 Android 主线程等 JNI 回执；已进入设备/transport/Quinn/OS 的在途内容不可追回。构造屏障和 fake native 不等于真实 CPAL、权限、来电、锁屏、通知、蓝牙及后台验收，跨运营商双设备也未验收。后续 Opus、FEC、全局 PTT、硬件和平台任务保持未完成。

## 阶段 12：按认证连接协商的 Opus 语音

本阶段已完成真实 libopus 1.6.1（`opus` 0.4.0 / `opusic-sys` 0.7.9）接入。Hello 增加可选 `opus_voice_v1` 能力位，旧客户端仍选择 IMA-ADPCM；每条已认证 QUIC 连接独立处于 pending、legacy 或 OpusV1，支持晚到 Hello、冲突能力关闭、连接替换和同房间混合版本。采集时只处理一次 DSP 与时钟，同时生成有界的 ADPCM/Opus 两个变体；接收端按连接维护独立解码器和 PLC 状态。

音频包在进入解码器前统一校验 marker、长度、单声道、48 kHz、20 ms（960 样本）和最大 512 字节。队列、jitter、混音帧、CPAL 输出游标都携带连接 source token；连接退休会清除已取出的插值缓存，旧 source 的迟到包不能污染替代连接。Tauri 只读导出每个已认证连接的实际发送编码，前端以 pending/兼容/Opus 逐成员显示，旧后端或异常 DTO 显示未知。

| 检查 | 本阶段证据 |
| --- | --- |
| 音频与协议 | Opus feature-on audio 38 项、feature-off audio 38 项、core feature-on 97 项、core feature-off 96 项全部通过；包含真实 Opus 编解码/PLC、三成员混合 QUIC、late Hello、早到 Opus 丢弃、冲突能力、重连 source 隔离和永久 operation gate；日志 `stage12-audio-opus.log`、`stage12-audio-legacy.log`、`stage12-core-opus.log`、`stage12-core-legacy.log` |
| 桌面与前端 | Tauri 测试 56 项、根工作区严格 all-targets Clippy、Tauri 严格 Clippy、生产构建及 Playwright 66 项（2 workers）通过；日志 `stage12-tauri-test.log`、`stage12-clippy-workspace.log`、`stage12-clippy-tauri.log`、`stage12-frontend-build.log`、`stage12-frontend-playwright.log` |
| Android 与原生库 | Android ARM64 Tauri Rust check、`:app:compileArm64DebugKotlin`、CMake 实际 ARM64 Opus `.so` 链接通过；探针 ELF 为 AArch64，LOAD 段 16 KB 对齐，依赖 API 24 公共库；日志 `stage12-android-rust.log`、`stage12-android-kotlin.log`、`opus-probe-android-cdylib.log`、`opus-probe-android-elf.log` |
| 工具链与发布 | `check-release.mjs`、Android 准备脚本 4 项测试、两工作区 fmt/diff-check 通过。CI run [47984943367](https://github.com/YGHFv/LanVox/actions/runs/47984943367) 的 Windows 安装包、签名 Android APK/AAB 和 Docker 镜像均成功；Windows 包已下载到 `.packaging/downloads/ci-stage12-windows/` |
| 限制 | 本阶段关闭 Opus in-band FEC、原生 DTX、AEC、游戏音频和硬件编码；Opus 原生库探针与编译不等于真实手机播放、后台生命周期、跨运营商 IPv6、弱网、CPU/电池或听感验收。未安装 APK、未操作手机。 |

集中验证先修复 close 路径在稳定 Rust 上不可用的 `BTreeMap::drain`，改为 `mem::take` 后逐连接退休；relay 音频 fixture 改用 400 Hz 正弦波，避免 Opus high-pass 消除直流输入，保留两端真实非静音断言。设备输出游标增加 source 退休门禁，清除 PCM、插值和 resampler 状态。失败日志均保留在 `.packaging/validation/`。

后续仍需单独实施接收端 Opus FEC、Windows 全局 PTT、AEC/真实 DeepFilterNet3、硬件媒体、SuperNode/SFU、Android 屏幕共享/helper 及真实双设备和跨运营商验收；不能把本阶段编译或回环测试写成这些能力已完成。

## 阶段 13：按连接协商的 Opus 丢包恢复

Hello 新增可选 `opus_voice_fec_v1`，必须同时协商 Opus；能力绑定到已认证连接，不能由迟到消息或替换连接继承。发送端启用 libopus in-band FEC，使用固定 10% 丢包提示；这不是实测链路丢包率。接收端仅尝试用已入队的下一包恢复缺失的前一帧，下一包继续保留用于正常解码，不额外等待网络到包。每个入队包保存当时的 FEC 资格及连接来源，旧包不能因后续协商而获得恢复资格。

libopus 的 `decode_fec=true` 在没有冗余时可能返回成功的 PLC，因此先通过官方 `opus_packet_has_lbrr` 检查真实冗余；没有 LBRR 时只执行一次 PLC。界面和 telemetry 分别统计 `fec_recovered` 与 `jitter.concealed`，不把 PLC 当作 FEC 成功。真实编解码测试覆盖有冗余恢复、无冗余回退、下一包正常解码及来源隔离。

| 检查 | 本阶段证据 |
| --- | --- |
| 根工作区 | 完整 399 项通过、2 项忽略：audio 52、core 100、net 66、proto 12、server 23、HTTP 35、transport 20、video 91；各项原始计数见 `stage14-workspace.log` |
| 无 Opus 兼容路径 | audio 41、core 97 项通过；`stage13-audio-legacy-final.log`、`stage13-core-legacy-final.log` |
| 原生与静态 | Tauri 57 项及两个 Rust 工作区严格 all-targets Clippy 通过；`stage14-tauri-final.log`、`stage14-clippy-workspace.log`、`stage14-clippy-tauri.log` |

集中审查修复“原生返回成功等于含冗余”的误判。已有 QUIC talkspurt 恢复测试改为在原有有界时限内等待真实播放进展，仍要求实际 RMS 变化；无 Opus 测试按构建能力验证协商结果。以上均为本地门槛，真实弱网、双设备听感、延迟及资源成本仍待验收。

最终复审另将合法无 LBRR 明确区分为 `NoRedundancy`：只记录一次 concealment，不增加 `decode_errors`；真正的报文或原生解码错误仍增加错误计数。原有真实无冗余回归保留逐样本 PLC 一致性，并确认后续正常包解码后的错误计数仍为零。

## 阶段 14：Docker 组网部署与安全自动登录

服务器模式新增默认关闭的“记住账号密码并自动登录”。Windows Credential Manager 与 Android Keystore 兼容原 token-only schema 1，选择记忆时写入 schema 2；密码保持原值，普通缓存及配置导出不保存账号密码或 token。启动先验证有效 token，过期或 401 后执行 `login → /me → 更新系统凭据`。运行中 401 先同步撤销旧账户和事件流，再尝试恢复；自动尝试至少间隔 60 秒，失败后不循环，不重放业务 POST。退出、切服及迟到结果均受会话代数约束。精确限制与 Android 旧密文的实机验收边界见 [SECURE-CACHE.md](SECURE-CACHE.md)。

Docker 增加独立 IPv6 UDP 发布 overlay，以及固定官方镜像摘要的 EasyTier 2.0.3 no-TUN sidecar。两条数据面保持独立：Docker 房间使用 LVSF v2 认证 packet relay，EasyTier 房间可使用显式配置的 bootstrap URI；当前没有两者之间的自动回退。EasyTier 使用非 root、只读根、无额外 capability、独立 cluster secret 文件及真实 RPC 健康检查。上游会输出完整启动配置，包装器校验 secret 后抑制 core 输出并保留退出码。部署、权限预检与日志取舍见 [DOCKER-EASYTIER.md](DOCKER-EASYTIER.md)。

新增生产协议验证器 `relay_smoke`：通过 HTTP 注册合成账户、预置房间，建立两个真实认证 UDP 成员，验证双向 payload 和路由，最后离开、删除房间及注销。服务端没有删除账户 API，因此合成账户会保留。CI 将该验证器用于实际 Docker 容器，并增加固定 EasyTier 镜像的启动和 RPC 门槛；这部分容器结果须以新提交的 Actions 为准。本机生产进程的 IPv4 与 IPv6 两轮均已通过，不能据此声称容器或跨运营商验收完成。

| 检查 | 本阶段证据 |
| --- | --- |
| 前端 | TypeScript/Vite 生产构建及完整 Playwright 92 项通过，2 workers；`stage14-frontend-final.log`。覆盖有效／过期／被拒 token、密码拒绝、网络失败、迟到 load/login/me/save、退出及切服、60 秒自动登录间隔与公开缓存脱敏 |
| Android | ARM64 Rust check、`:app:compileArm64DebugKotlin` 通过；`stage14-android-rust-final.log`、`stage14-android-kotlin.log`。未安装或操作手机 |
| 生产中继 | IPv4 与 IPv6 本机生产进程均通过实际 HTTP 预置及两个认证 UDP 成员双向路由；`stage14-relay-AF_INET.log`、`stage14-relay-AF_INET6.log` |
| 配置与脚本 | 官方 Compose 5.8.1 解析 IPv6 和 LVSF+EasyTier 合并配置通过；两个工作流 actionlint、两工作区 fmt、release contract、Android 准备脚本 4 项及 diff-check 通过；`stage14-compose-*.json`、`stage14-actionlint.log`、`stage14-fmt-*.log` |
| EasyTier 包装器 | 12 项合成文件／退出码／输出抑制检查通过；`easytier-wrapper/results.json`。本机无 Docker Engine，未据此记录容器成功 |

首次前端全量为 91 通过、1 超时：401 处理会主动取消响应体，而 Edge 拦截响应的 `Response.finished()` 不能提供完成屏障。用例改为观察真实 fetch 返回 401 及生产 AbortController 的取消信号，保留旧凭据不能重新登录或保存的全部断言，随后全量 92 项通过。Android 初次命令缺少 NDK 编译器路径，使用进程内显式 NDK 工具变量后重新检查通过；失败日志保留。

Windows、Android、Docker 下载继续由 main 的 CI artifacts 提供，Android 沿用用户原有四项签名 secrets。仅推送源码，不创建标签或发布 Release。公网可达、强制经 EasyTier 转发、真实 IPv6 Docker、Windows↔Android、Keystore 升级及后台生命周期仍需对应环境证据。

## 本轮收口：Windows 停止后的端口释放与用户停止要求

核查 Stage12 提交 `24a4aad` 对应的 Actions [48003305351](https://github.com/YGHFv/LanVox/actions/runs/48003305351)：Android 与 Docker 构建和 artifacts 成功；Windows 在真实 QUIC 语音测试中，Bob 停止后立即重绑 UDP 端口报 Windows 10048，因而没有生成该 SHA 的 Windows 包。`wait_idle` 仅等待 Quinn 连接清空，丢弃 endpoint 后一次 yield 不能证明后台 driver 和两个 datagram pump 已释放 socket。

现增加同步 `close_io` 和等待实际释放确认的 `shutdown_io`。两个 pump 在 spawn 前共同持有 backend guard，最后一个 guard 先丢弃实际 backend 引用，再发布持久 watch 确认；保留 endpoint 或旧 connector 不再保留 transport 的 socket 引用。`VoiceSession::stop` 等待实际确认，并保留未完成的 join handle 与 endpoint，使取消后的再次停止仍可继续等待。原立即重绑断言保留，新增保留双 connector 的真实 QUIC、首次 poll 前关闭、pending I/O 取消／重等及调用方额外 socket 引用边界回归。调用方自行持有的额外引用仍由调用方释放。

最终集中门槛：根工作区 **404 项通过、2 项忽略**（core 102、transport 23，其余计数同前）；无 Opus audio 41／core 99；Tauri 57；两个工作区严格 all-targets Clippy；Android ARM64 Rust check；两个 fmt 与工作流 actionlint 均通过。对应日志为 `stage14-workspace-closeout.log`、`stage14-audio-{opus,legacy}-closeout.log`、`stage14-core-legacy-closeout.log`、`stage14-tauri-closeout.log`、`stage14-clippy-*-closeout.log`、`stage14-android-rust-closeout.log`。前端与 Kotlin 在最后两项原生修正中未变，保留上文 92 项生产前端及 Kotlin 编译通过证据。源码、完整补丁、SHA-256 清单、复审与成功／失败日志本地归档至 `.packaging/archives/20261208-fec-relay-login-closeout/`，仅提交源码、测试和文档。

用户要求完成当前修复后停止所有任务和保活；因此本轮不启动全局 PTT 或其他后续阶段，删除既有恢复心跳，停止全部子任务。本次源码提交使用 `[skip ci]`，避免推送后再触发自动构建；该新提交的 Windows／Android／Docker 远端构建均保留未验收状态，不能沿用旧 SHA 的结果。后续完整文档路线图仍未完成，等待用户明确恢复。

## 2026-12-08 恢复实施：阶段 15 全局按住说话（源码与自动门槛完成）

用户已明确恢复完整路线图的自主实施，并要求心跳保活和意外中断恢复；上文历史收口时的停止要求不再适用。恢复基准为 `2e696cf33695db8c2b077cd1b0e0b229d6db9331`，起始工作区干净。该基准对应 Actions [48055087878](https://github.com/YGHFv/LanVox/actions/runs/48055087878) 已成功，不将旧提交的结果算作本阶段验证。

本阶段按 [GLOBAL-PTT.md](GLOBAL-PTT.md) 接通 Windows 原生全局 hold-to-talk、发送许可与音频代隔离、客户端配置和注册状态。三个子代理分别独占 audio/core、Windows owner 和前端，主线程集成 Tauri、审查并串行集中验证。

| 门槛 | 本地证据 |
| --- | --- |
| 根工作区 | 完整运行 431 项通过、2 项忽略；随后最早启动请求的 stop 竞态修正增加屏障回归，最新 core 单独 110 项通过。未虚构合并后的全量计数 |
| 兼容 codec | 关闭 Opus 的 audio 48 项、core 107 项通过 |
| Windows/Tauri | 63 项通过、2 项忽略；额外真实原生 API smoke 2 项通过，覆盖注册冲突、注销及向本应用 HWND 发送会话/电源消息 |
| 前端 | 生产构建与 Playwright 全量 106 项通过，2 workers；包含配置换代、手动静音和 SSE 房间权威来源回归 |
| 静态门槛 | 两个 Rust 工作区严格 all-targets Clippy、fmt、diff-check、release contract、Android 准备脚本 4 项通过 |
| Android | ARM64 Rust check 通过；本阶段未改 Kotlin，未重新声称 Kotlin 或实机验收 |

集中审查修正最早启动等待会话锁时的停止竞态、跨 hold 的 Opus/FEC 历史、本地 PTT 的最新手动静音恢复、重复退出等待，以及 `/rooms` 恢复列表被迟到 `/auth/me` 旧快照覆盖的问题。Android 首次检查因上游构建脚本下载 protoc 超时失败；显式指定已有 protoc 后重试通过，失败证据保留。

本地证据归档至 `.packaging/archives/20261208-native-global-ptt/`，只提交源码、测试和文档。用户指出构建缓存膨胀后，已清除两处 Cargo target 共约 110.7 GiB，项目从约 113.4 GiB 降至 2.7 GiB 后再集中验证。`scripts/validation-env.ps1` 固定共享 target、关闭增量与开发/测试调试符号，检查空闲内存 4 GiB 与磁盘 20 GiB；`scripts/clean-build-cache.ps1` 在阶段归档后通过原生 Cargo 清理三个固定缓存路径，拒绝活动 Rust 构建及重解析点路径。必要证据与源码保留；补充缓存删除被自动策略拒绝，未绕过。

真实键盘、锁屏/休眠、游戏、麦克风听感与跨运营商仍未验收；已被 transport/Quinn/OS 接纳的在途数据无法追回。阶段 16 接续严格窗口 WGC 捕获与源身份贯穿发送/重传撤权，独立推进，不将本阶段视为完整路线图完成。

本地 `.packaging/checkpoints/stage15-progress.json` 和 `current.md` 保存恢复记录。心跳每 10 分钟唤醒当前会话，最长 12 小时；宿主离线、守护进程关闭或权限失效时无法保证执行。恢复先核对活跃主线程与构建，避免重复任务。

## 2026-12-09 阶段 16：严格窗口 WGC 与原源发送撤权（源码与本地门槛完成）

Windows 窗口选源已接生产 WGC CPU 路径，显示器继续使用 DXGI/GDI；严格窗口不因失败或 Closed 回退桌面裁剪。原 stamp 从 acquisition 前贯穿读回、编码、预览及 publication，resize 先退休旧尺寸再等待新真实帧/关键帧。source root 与 child fence 保留至 transport 等待提交和 NACK 修复；关闭后拒绝旧内容新提交，已进入 Quinn/OS 的在途数据不可追回。线程退出未确认时保留 owner 并拒绝替代捕获，权限撤销与实际 cleanup 分开。完整边界见 [WINDOW-CAPTURE.md](WINDOW-CAPTURE.md)。

前端按实际 backend 与首帧状态显示，缺少新字段时为未知；waiting/resize 不把目标尺寸写成实际尺寸。启动/停止、选源刷新、原生预览、JPEG 返回与浏览器解码分别检查迟到结果。源码审查补齐重复 close 等待 observer 完成、未 join owner 的进程级保留、负尺寸和原生错误分类。上述为源码与合成门槛事实，真实 WGC 窗口捕获仍未验收。

| 门槛 | 截至本次文档更新的状态 |
| --- | --- |
| 前端 | 生产构建与完整 Playwright **113 项通过**，2 workers；`stage16-frontend.log` |
| Core / Transport | 分别 **114 / 30 项通过**；`stage16-core-transport.log`。不将两分项冒充根工作区全量 |
| Video | 复审后 **104 项通过、3 项忽略**；`stage16-video-reviewed.log`。忽略的显式门槛不计通过 |
| 根工作区 | 完整 **456 项通过、3 项忽略**，含上述分项；`stage16-workspace-final.log` |
| Tauri | **65 项通过、2 项忽略**；`stage16-tauri.log` |
| 无 Opus 兼容 | audio **48** / core **111** 项通过；`stage16-audio-legacy.log`、`stage16-core-legacy.log` |
| 严格静态检查 | 两工作区严格 all-targets Clippy、fmt、发布契约与 Android 准备脚本 4 项通过；`stage16-clippy-workspace.log`、`stage16-clippy-tauri.log`、`stage16-fmt-final.log`、`stage16-static.log` |
| 原生资源 smoke | 自有 WARP 2×2 纹理、WinRT 桥接与帧池生命周期 **1 项通过**，未调用 StartCapture；`stage16-wgc-warp.log` |
| Android ARM64 | Tauri Rust check **通过**；`stage16-android-rust.log`。不等于 APK 打包、安装或真机音视频验收 |
| 真实窗口与设备 | **未验收**；遮挡、最小化、resize、关闭、跨屏/DPI/HDR、游戏、锁屏与长时间资源均需独立证据 |
| 本地归档与推送 | 源码与必要日志正在归档至 `.packaging/archives/20261209-strict-window-capture/`；只普通推送通过审查的显式源码、测试与文档，本记录不代表已提交或推送 |
| 新提交 CI | **待运行/核对**，以新 SHA 对应 Actions 为准；不借用旧提交结果 |

Stage15 的 Windows CI 曾因 fixed-tick 播放断言 fixture 失败；本阶段已修复该 fixture，失败运行仍按失败记录，不因本地门槛通过而改写为 CI 成功。新提交是否通过全部 CI 需取得对应 SHA 的独立结果。

下一步完成源码归档与普通推送、核对新提交 CI，再执行显式真实窗口和设备矩阵；GPU 硬件媒体、进程 loopback、Android 屏幕共享/helper、其他平台及拓扑任务继续列为未完成。Stage16 不等于完整文档路线图完成。

## 后续实施队列（未完成）

1. **共享流生命周期闭环**：阶段 4 已实施首帧共享声明、停止/错误/panic、跨共享连续帧号及解码队列门禁，集中门槛和归档状态见后文；真实双端设备验收仍待执行。
2. **Docker 数据面后续门槛**：阶段 5 认证 packet relay 本机门槛通过，继续执行真实容器、外网与手机验收；codec SFU、simulcast 与自动回落分别实施。若未来增加服务端 TLS，应新增对应证书 pin 消费链路，不能把当前 v2 的明确拒绝写成支持。
3. **实际拓扑与带宽反馈**：阶段 6 已分离推荐与已选策略，阶段 9 已接入被动发送压力和保守策略恢复；继续实施 SuperNode/SFU 发送转发、断线回退和真正接收端反馈；当前策略不等于 GCC 闭环。
4. **音频功能**：阶段 12/13 已接入按连接协商的 Opus 和 FEC，保留 IMA-ADPCM 兼容；当前降噪为 RNNoise/轻量扩展器。阶段 15 已实现 Windows 全局 PTT，浏览器/Android 保留窗口内输入。阶段 17 进程 loopback、独立 stereo GameAudio、显式客户端授权已完成源码及自动门槛收口，完成项与缺口见下节及 [GAME-AUDIO.md](GAME-AUDIO.md)；阶段22B已接入软件AEC与最终输出参考（真实设备仍Unaligned），真实 DeepFilterNet3 尚未实现。进程 loopback 专用 API 文档最低 Windows build 20348，旧 20H1 资格不能替代，运行时仍检查实际激活结果。
5. **硬件媒体和平台客户端**：WGC CPU 源码接线后的真实窗口与清理设备验收、HDR/硬编硬解/D3D 显示、Android helper/共享和后台生命周期，以及 macOS/Linux/iOS 工具链与客户端实现分别推进；不能把共用 Rust 编译当完整客户端验收。
6. **凭据与环境验收**：阶段 8 已实施 Windows／Android 系统凭据库迁移，阶段 10 已移除 SSE URL token；继续完善原生网络凭据所有权及 HTTP 资源边界，并执行 Keystore 实机、双真机跨运营商、网络切换、弱网、多屏 DPI、长时间资源与性能测量。继续遵守手机只读授权边界。

## 2026-12-09 阶段 17：进程 loopback 与独立共享伴音（源码及自动门槛收口）

本阶段源码及自动门槛已收口，真实窗口和设备矩阵仍待验收。Stage16 历史记录保留；其源码 `cac5da7` 对应 CI run `48114774532` 三 job 均成功，本地归档为 `.packaging/archives/20261209-strict-window-capture/`；这些结果不代表真实窗口/设备已验收。

已接入 Windows 单 owner `ActivateAudioInterfaceAsync`、真实 FTM completion handler、固定进程身份与有界 PCM，独立 stereo 48kHz/20ms Opus GameAudio 协商/认证/QUIC/接收输出代码，以及七个 IPC 和客户端显式授权界面。启用默认关闭，无缓存授权或自动重启；首 PCM 的 capture live 与 publication committed 分离。首实际编码、新视频 IDR、精确共享替换与 game lease 安装为原生事务，停止/离房/实际 voice 重建/换源/resize 撤旧授权。PTT、麦克风静音不控制伴音，deafen 关闭本地输出但不撤上行；接收显式选一路、独立 0..200% 音量与 mute。

提交前取消只移除匹配 source/fence 的 pending preparation，保留原 `has_game_audio=false` 视频；已提交伴音停止才进入新 IDR 发布 false 的转换。过期检查与关闭当前精确共享在 publication 锁内原子完成，旧取消或旧 deadline 不得关闭后继转换。`can_retry` 除实际清理/worker 结束外，还要求 manager 未关闭且当前 publication ready；清理完成不等于视频共享可接受新授权。

| 分项 | 当前集中验证事实 | 证据与限制 |
| --- | --- | --- |
| 根工作区全量 | **503 项通过、6 项忽略** | `stage17-workspace-final.log`；Audio 93/3 ignored、Core 126、Net 66、Proto 14、Server 23、HTTP 47、Transport 30、Video 104/3 ignored；不与早期定向结果重复累计 |
| 根严格 lint | **最终通过** | `stage17-workspace-clippy-final.log`；两处新增测试 lint 已修正后重验 |
| 无默认 feature | **Audio 73/3 ignored、Core 115 通过** | `stage17-no-features.log`；两项旧测试 unused import 已按 cfg 修正，兼容组合门槛另列 |
| Native COM/FTM | **1 项通过** | `stage17-native-ftm.log`；不能替代真实捕获 |
| 任务自有 include 捕获 | **1 项通过**，L400/R800 stereo 实际采集及 exact stop/join | `stage17-native-owned-tone.log`；仅任务自有音源，未采普通桌面，不代表 exclude 或双设备已验 |
| Core 伴音及语音回归 | 已包含于 **126 项全量通过** | 新增真实 QUIC 协商、换代、PTT/mute/deafen、拥塞取消及策略容量回归；旧 tone RMS 改用实际播放进展并保留原声学阈值，不等于原生设备闭环 |
| Frontend | 生产构建及全量 **124 项通过** | `stage17-frontend-build-final.log`、`stage17-frontend-final.log`；IPC mock 不代替实机 |
| Tauri 常规测试 | **75 项通过、4 项忽略** | `stage17-tauri-final-retry.log`；严格 lint 见 `stage17-tauri-clippy-final-retry.log`，忽略项未自动计通过 |
| 原生 manager 完整端到端 | **1 项通过** | `.packaging/validation/manager-e53e4f6b11194411814d14fe86b8453f/manager.log`；manager 到真实 QUIC peer 的端到端 **1 项通过**：captured=16、encoded=16、admitted=15；记录 L400、L800、R400、R800 四个频率能量值；至少四帧同时满足 L400>10、R800>10、L400>4×L800、R800>4×R400，确认 frames_decoded>0 且视频尺寸为 160×90，并验证 exact join 与 peer metadata false。此前立即查询 peer 视频得到 `None` 是 fixture 未等待实际解码进展；旧失败日志保留。合成视频不证明真实 WGC，receiver stereo PCM 不证明物理扬声器发声。 |
| 兼容 feature | **game-only / voice-only 均通过** | game-only Audio **81 pass/3 ignored**、Core **123 pass**，见 `stage17-game-only-final.log`；voice-only Audio **85 pass/3 ignored**、Core **118 pass**，见 `stage17-voice-only.log`。 |
| Android / 外部端到端 | **CI APK/AAB 构建成功；实机待验** | 精确 SHA CI 见本节末尾；安装与 Windows→Android 实际输出尚未验收 |

后续设备门槛：最终源码冻结后按改动影响重验，不把既有通过记录扩大到后续修改。Windows→Windows/Android 实际设备、exclude 普通环境范围、真实 WGC 伴音身份绑定、系统事件、资源/驱动、弱网、多端播放和长期漂移仍待外部验收。manager E2E 是任务自有音源、真实 QUIC receiver PCM、合成 160×90 视频解码与精确停止的本机证据，不证明真实 WGC 或物理扬声器输出。音画共同 clock 与统一调度器单列后续阶段，当前时间戳及双轨输出不构成同步证明。Stage17 源码归档、普通推送及精确 SHA CI 已收口，见下方记录。

### 2026-12-09 Stage17 结束点清理记录（核对修正）

- 早前 2026-12-08 23:29 已清理根 `target/` 66.20 GiB 和桌面 target 44.5 GiB（见恢复记录）。这些属于历史占用，不能重复算作本轮释放量。
- 本轮脚本首次因 PATH 不含 Cargo 而安全中止；临时加入已安装的 Cargo 路径后，无 Cargo/Rust 活动进程时执行 `scripts/clean-build-cache.ps1`，实际输出仅报告清理 `.packaging/build-target/`：15,344 个文件、约 6.2 GiB。根 target 当时已不存在。磁盘空余约 128.4→134.0 GiB 与此一致；上版“本轮同时删除根 target/约72 GiB”的表述为历史记录误读，现更正。
- 本轮清理后工作区约 2.8 GiB，含 `.packaging` 约 1.99 GiB、`apps` 约 0.45 GiB、`dist` 约 0.32 GiB。源码、日志、归档和其他项目保留。后续每阶段结束复核进程后清理可重建 Cargo 输出，不把 target 当归档。

### Stage17 提交及精确 SHA CI

50 个源码、测试、清单及文档文件已于 `1fdb14f5ab0e049cfb5617b1622ba4117ec9dfba` 普通推送 `origin/main`，远端 SHA 已核对。CI run `48137988577` 对该 SHA 的 Windows quality checks、Signed Android ARM64 APK and AAB、Docker server smoke test 均成功。本地 ignored `.packaging/archives/20261209-stage17-game-audio/` 保存源码、补丁、哈希及 CI 记录。Android 链接/打包门槛现已有 CI 证据；真实 WGC、物理输出、设备生命周期及音画同步验收仍待完成。

## 2026-12-09 阶段 18：同步 HTTP 响应资源边界（本地门槛通过）

Docker 登录、账户、房间、公告与 IPv6 helper 的通用同步入口统一按 Fetch 暴露的解压后字节读取。成功 JSON 上限 2 MiB、错误响应 64 KiB，恰好上限允许，超限拒绝且不解析截断内容。严格 UTF-8、完整 JSON 和对象/数组根类型校验；对象端点不接受空响应或 204。成功状态限 200/201；仅 void logout/delete 可接受 204 或限内 200 空响应。服务端现有接口兼容，超过 2 MiB 的合法大列表将明确报错，需要后续服务端分页，不能静默截断。

fetch 与 body 共用原始总期限，取消/超时先观测者生效。fetch 忽略 signal 仍按期限返回，迟到 Response 取消 body，迟到 rejection 吸收；已锁 reader 由 reader.cancel 清理，不等待不可信 cancel promise。读取在累计字节、单调时钟和有界工作片段上检查，避免无限空块或微任务连续小块饿死定时器。保留体数据复制进有界自有缓冲；不声称限制浏览器网络栈或输入单块的全部分配。

活跃请求收到 401/403 立即返回固定错误，先取消/超时的操作不再按鉴权失败处理。保留 store 原有账户/房间/订阅代次；403 不扩大为账户撤权。资源/解析错误保持 HTTP status、isNetworkError=false，不能触发 demo 网络降级。fetch 收到 HTTP headers 后即使 body 实际断链，也以 response_read_failed 保留该状态并拒绝 demo 替换；headers 前连接失败仍属 network_error。服务端 code 排除客户端保留命名，文案最多 512 Unicode code points。无自动重试；POST 响应超限或取消不证明服务端事务未执行。SSE 协议、系统凭据和媒体路径未修改。

阶段集中门槛已通过：生产 TypeScript/Vite build 和全量 **147 项 Playwright（2 workers）**，其中新增纯流 14、实际 HTTP/API 6、生产 UI 3 项；定向 23 项亦通过，不与全量重复累计。日志为 `stage18-frontend-build-final.log`、`stage18-frontend-final.log`、`stage18-http-final-targeted.log`。旧 fixture 定位及 Edge aborted response.finished 等待失败均保留，完成信号改为真实 fetch 状态、生产 signal cleanup 和后续 task，不放松账户代次断言。浏览器验证不代替 Windows WebView2/Android release 网络释放或真机后台验证。


Stage18 清理脚本新增固定 Opus 探针 target 与 Go build cache，核查无 Cargo/Rust/Go 活动进程及从卷根到候选路径无重解析点后，分别用 Cargo/Go 原生命令清理。实际本轮额外清掉探针 608 文件/103.5 MiB 与 Go cache 约 689.1 MiB，合计约 0.77 GiB；没有重建 Rust 主缓存。源码、工具链、下载模块及必要证据保留。日志 stage18-cleanup.log、stage18-cleanup-final.log。本地 ignored 归档 .packaging/archives/20261209-http-response-bounds/；提交及精确 SHA CI 结果另行记录，不借用 Stage17 成功。

Stage18 已以 `e516817b7e0ceb210ca5cde6702bd61ff742a9ec` 普通推送，远端 main SHA 一致。精确提交 CI run `48148011413` 的 Windows quality checks、Signed Android ARM64 APK and AAB、Docker server smoke test 全部成功，完整结果保存在上述归档的 `ci-final.json`。此前客户端 147 项是本地浏览器门槛，CI 打包成功不扩大为真机运行验收。

## 2026-12-09 阶段 19A：视频采集时间观测（源码及 CI 门槛通过）

新增本机 `CaptureTiming`，随原始 `CaptureSample` 和 stamp 携带 source、acquired、ready 的 QPC 100ns 观测。WGC `SystemRelativeTime` 已为100ns，DXGI `LastPresentTime` 为原始 ticks，按缓存的正 QPC frequency 受检整数换算；GDI 只有 acquired/ready，没有源渲染时间。readback_duration 是取得帧后到 CPU 帧就绪的处理区间，source_age 是原生图像事件到取得图像的年龄，均不是端到端延迟。

DXGI WAIT_TIMEOUT/pointer-only 只继承同 Desktop/region 的可信 source，标记 ReusedImage；异常或缺读数沿复用链保持不可用，直到新有效 LastPresentTime。区域、尺寸、后端或设备重建清比较锚点。时钟倒退、非法先后顺序保留原 raw 并标 Regressed，不钳位掩盖；缺读数不清已有锚点。WGC 按原 stamp epoch reset。观测失败不停止合法捕获，也不改变帧时间戳、编码、预算或发送节奏。

pipeline 的 latest_capture_observation 仅返回最后合法取得样本的内部观测（含编码器跳过的帧），每次读取重验 active 和原 stamp；close/resize 可在下一次 poll 前隐藏旧观测，换源、gate/identity 替换和 stop/start 清理。字段不进入媒体协议、IPC DTO 或 UI；当前不提供共同音视频 timeline、接收调度或真实显示/扬声器播放反馈。

集中门槛：全 workspace **517 pass/6 ignored**（`stage19-workspace-final.log`），workspace strict Clippy 通过（`stage19-workspace-clippy.log`）；Tauri **75 pass/4 ignored**（`stage19-tauri-final.log`），Tauri all-target strict Clippy 通过（`stage19-tauri-clippy-final.log`）；视频 crate 格式排序修正后定向复测 **118 pass/3 ignored**（`stage19-video-format-recheck.log`）及 strict Clippy 通过（`stage19-video-clippy-recheck.log`）。Tauri Android ARM64 `cargo check --lib --locked` 通过（`stage19-android-rust.log`）。workspace 与 Tauri `cargo fmt --check`、`git diff --check` 通过。全量 workspace 统计已包含视频 crate；定向复测不重复累计。

Stage19A 已普通推送 `b6defaf0d639aff262c514fda75a3ea556aed6a7`，远端 main 一致。精确 SHA 的 CI run `48156021910` 中 Windows quality checks（含安装包）、Signed Android ARM64 APK and AAB、Docker server smoke test 全部成功；本地归档 `.packaging/archives/20261209-capture-clock-observations/ci-final.json`。阶段结束清理共享 Cargo target，原生命令报告 15,276 文件、5.5 GiB；磁盘空余实际增加约 5.19 GiB，清理后仓库约 2.01 GiB，源码及证据保留。默认测试只包含合成帧、GDI 自有对象及无设备 QPC 读数，真实 WGC/DXGI 源事件时间关系仍待任务自有窗口/设备专项验证，不能把 API 接线或纯政策测试写成音画同步完成。

## 2026-12-09 阶段 20A：原生音频回调时间观测（本地门槛通过）

每次设备 prepare 创建独立的观测绑定，输入/输出 writer 固定持有该绑定；没有全局“当前 epoch”注册表。设备 stop 在关闭音频和 join 之前永久退役该绑定。未激活 prepare 的事件不累计到 active callbacks/native frames；替换准备失败保留旧设备和旧统计。AudioRuntime getter 仅转发当前 devices，虚拟输入输出与 detach/stop 返回 None。观测不是采集授权，不驱动 PCM、编解码、jitter、播放或媒体时间戳；原 AudioTelemetry/协议/IPC/UI 不增加字段。

每方向预分配 128 条 Copy 事件队列，回调只记录 entry/exit Instant、CPAL 原字段和帧量，单次 try-push；满队列丢观测并饱和计数，不等待 reader、不扩容。非回调 getter 在自身聚合锁内每方向最多取128条；退役在锁前、锁内和返回前检查。计数表示成功观察到的回调和原生完整帧（元素数/声道数），tail samples 单计；不等于编码48k样本、ReleaseBuffer 成功或物理播放。回调工作时间不包含最后 queue push 和 CPAL 后续设备提交。已有 OutputCursor Vec 不在“新增 record 路径不分配”的保证范围内。

工作时间、回调间隔和观测年龄只在 Rust Instant 域计算。WASAPI 跨字段关系标记 WasapiReportedEstimate：input callback-capture，output playback-callback；CPAL 输出字段是 callback+可写frames/rate 的估计，不是首样本 DAC 时间，且未向本层暴露 GetBuffer 时间戳错误标志。Android Oboe callback 为 closure elapsed，capture/playback 为 CLOCK_MONOTONIC，跨字段差恒 None/UnsupportedBackendDomain；其他未审后端同样不开放相减。异常/负值与缺失诚实保留，队列 gap/时间戳倒退中断连续性，不为音频操作返回错误。

源码已冻结并由主控串行完成 audio/core 回归、default/voice/game feature 组合、workspace 与 Tauri 严格 lint/测试及 Android ARM64 兼容检查，实际结果见下方记录。无真实设备 callback 延迟、声学环路或 AV 同步验收结论。

Stage20 当前门槛：Audio `--all-features` 112 pass/3 ignored 与 strict Clippy；workspace 536 pass/6 ignored 与 strict Clippy。兼容回归：legacy Audio 92/3 ignored、Core 115；voice-only Audio 104/3 ignored、Core 118；game-only Audio 100/3 ignored、Core 123，均通过。日志为 `stage20-audio-final.log`、`stage20-audio-clippy-final.log`、`stage20-workspace-final.log`、`stage20-workspace-clippy-final.log` 和 `stage20-{legacy,voice-only,game-only}.log`；各次独立记录，不重复累计。Tauri 75 pass/4 ignored 及 all-target strict Clippy 通过，日志 `stage20-tauri-final.log`、`stage20-tauri-clippy-final.log`；Tauri Android ARM64 library `cargo check --locked` 通过，日志 `stage20-android-rust.log`。两个 Rust 工作区格式、diff 和冻结源码哈希检查均通过。

新增17项 clock 回归及设备/runtime 生命周期覆盖已实际执行，包括成功/满队列/退役后 record 的零新增 alloc/zeroed/realloc/dealloc 计数（含正向 sanity）、锁竞争与 drain 中退役、旧 writer 隔离及准备失败保留非零观测。首次三项失败由 Windows `Instant - 1ns` QPC 舍入导致 fixture 未形成倒序；改为1ms并先断言实际倒序后通过，生产逻辑不变，失败日志 `stage20-audio-first.log` 保留。异常后需要两次有效连续观测重建 continuity；丢观测保留最近有效 Rust entry 年龄，inactive 清除新鲜度。以上软件测试不证明原生设备播放延迟或 AEC。

Stage20A 已普通推送 `5ab1ac9bb98c96261edb16c989ac8126149c5fea`，远端 main 一致。精确 SHA 的 Actions `48169041843` 三项全部成功：Windows quality checks（含安装包）、签名 Android ARM64 APK/AAB 和 Docker smoke。完整结果在 `.packaging/archives/20261209-audio-callback-observations/ci-final.json`。阶段结束原生清理共享 Cargo 输出 6,495,066,041 bytes（约6.05 GiB），磁盘实际增加 6,126,485,504 bytes（约5.71 GiB）；清理后项目 2,147,542,714 bytes（约2.00 GiB），源码、失败日志与证据保留。不会将早先百余 GiB 的清理量重复计入本阶段。

## 2026-12-09 阶段 21：Windows 原生只读 HUD（本地门槛通过）

按 [GAME-OVERLAY.md](GAME-OVERLAY.md) 接入独立 Win32 layered HUD 和主设置显式入口，替换旧禁用占位。默认关闭、不持久化 enabled；恢复、进房和轮询不自动开启。四角仅作用下次显式开启。显示有界净化房间名、已知成员数、有效麦克风／关闭收听／实际语音就绪／全局按住发言状态；没有新 WebView、采集或媒体控制入口。Android、浏览器和其它平台明确不支持。

Core 非序列化绑定固定原 engine、room generation、实际 voice Arc 和现有 PTT incarnation，阻止旧会话和轮询间 None→Some→None ABA；getter 仅 try_read，争用或失效保守关闭。主窗口 IPC 复用 main-local 来源授权；开启在 reservation 内比较真实当前 context，精确关闭只匹配原 operation。前端跨设置页重挂的单队列在实际出队前取消已失效开启；用户已请求的精确关闭继续执行，未知 DTO 不授权重开，busy 后读取失败保留此前可信清理 ID。

原生 owner 自行注册 Ctrl+Alt+Shift+O 关闭键、创建 HWND/GDI 并轮询。默认透明/noactivate/toolwindow/topmost，GDI 字形 mask 转换为预乘 BGRA；画布和 DPI 有界，显示布局变动关闭。准备异步返回，开启3秒超时同步撤操作；线程 handle 保留到实际 join，未确认或清理失败拒绝后继。原生隔离槽只保留清理所有权，不是当前会话全局注册表。现有 PTT 生命周期 observer 组合游戏伴音撤权与 HUD 永久退役；主窗口／应用退出等待后台清理，不在 UI join。

首次只读审查发现旧投影生成后、actual present/show 前缺少原绑定重验，现已在两种 OS 动作的前后复核捕获原绑定并加入确定性屏障回归；失效即退役。状态与 Win32/DWM 无原子提交，不宣称已提交像素即时消失。显式自有窗口 smoke 与物理点击穿透、真实键盘投递、游戏／独占全屏及多显示器实机验收分别记录。

集中门槛：workspace **545 pass/6 ignored** 与 strict Clippy；Core HUD 定向入口所在 core **135 pass**。Tauri 最终 **98 pass/6 ignored** 与 all-target strict Clippy；显式串行 owned-window smoke **2 pass**，覆盖任务自有 HWND/GDI/ULW、注册/释放与受控消息关闭，不扩大为物理输入或游戏兼容结论。前端 TypeScript/Vite production build 与全量 **157 项 Playwright（2 workers）**通过。兼容组合：legacy Audio 92/3 ignored、Core 124；voice-only Audio 104/3 ignored、Core 127；game-only Audio 100/3 ignored、Core 132。Tauri Android ARM64 `cargo check --lib --locked`、两工作区格式与 diff 检查通过；Android check 不是安装或设备运行验收。各组结果独立记录，不重复累计定向或 owned smoke。

日志为 `stage21-workspace-retry.log`、`stage21-workspace-clippy.log`、`stage21-core-first.log`、`stage21-tauri-final.log`、`stage21-tauri-clippy-final.log`、`stage21-owned-hud.log`、`stage21-frontend-{build,all}.log`、`stage21-{legacy,voice-only,game-only}.log`、`stage21-android-rust.log`。首次 workspace 固定18 tick采样的既有语音 RMS 用例失败，提取既有实际进度 helper：保持原0.04声学容差，要求至少8个新接收包及3个连续匹配 PCM 块，3秒超时，不改生产音频。首次 Tauri cast 解析与严格 lint 失败也保留原日志及最终重跑证据。

源码范围20文件，包含旧桌面文档的禁用入口说明及架构中绝对游戏兼容/风险保证的修正；本地 ignored 归档 `.packaging/archives/20261209-native-readonly-hud/`。普通推送和精确 SHA CI 结果另行记录，不借用 Stage20 成功。实际 AEC、DeepFilterNet3、GPU 媒体、其它平台客户端及真实设备/网络/游戏矩阵仍未完成。

## 2026-12-09 阶段 22A：真实软件回声后端离线门槛（本地门槛通过）

引入15个逐 SHA-256／Git blob 核验的 SpeexDSP 1.2.1 上游文件、固定可选 cc 构建、项目 checked C shim、私有唯一 Rust owner 与真实 C 测试，合同与限制见 [ECHO-CANCELLATION.md](ECHO-CANCELLATION.md)。default features 仍为空；Rust adapter 仅在 test＋aec-speex 挂载，普通生产 processor／设备／UI 尚未接入 AEC。此切片是后端离线资格，最终输出参考、原采集上下文、worker 和真实设备配对仍未完成。

首次真实 C 后端 **9 pass**；固定16秒 fixture 未改窗口或阈值，Mono ERLE **28.933 dB**、gain0.9998／corr0.9993；Stereo ERLE **10.058 dB**、gain1.0004／corr0.9230。Stereo 仅超过原10 dB门槛约0.058 dB，不能外推为广泛鲁棒性或真实声学效果。全特性 Audio **121 pass/3 ignored** 与 all-target strict Clippy通过；无特性 Audio **92 pass/3 ignored** 与 strict Clippy通过。定向9项已包含于121，不重复累计。日志 `stage22-a-backend-first.log`、`stage22-a-audio-all.log`、`stage22-a-clippy-first.log`、`stage22-a-audio-off.log`、`stage22-a-clippy-off.log`。

feature-off 额外用同版 rustc 直接编译实际 build.rs，不带 feature cfg 或 --extern cc，再在子进程中将 CC/CXX/AR 置为不存在工具、使用新空 OUT_DIR实际运行：exit0、stdout/stderr为空、无生成文件；证据 `stage22-a-off-probe.log` 与 `stage22-a-off-probe/result.json`，避免仅凭缓存日志断言未编译C。未挂载的内部 feature-off adapter 草稿测试未执行、不计数。

Android NDK 28.2.13676358 实际编译 feature-on 音频及 C 静态库，并将 create/process/destroy 三条 shim ABI 通过导出函数真实链接入 ARM64 cdylib；llvm-readelf确认AArch64、导出符号及每个LOAD段0x4000对齐。日志 `stage22-a-android-build.log`、`stage22-a-android-link.log`、`stage22-a-android-elf.log` 和 `stage22-a-android-link/result.json`。没有在手机执行；NDK保留上游unused-parameter/sign-compare编译警告，没有改vendor或假称C零警告。两种Rust严格lint均通过不等于C源码无警告。

CI新增Windows可选后端全特性音频测试／严格Clippy门槛；本地actionlint、workspace fmt与diff检查通过。Stage21前端157项结果仍只属其源码版本，当前没有前端修改，未重复运行或冒充Stage22新增验收。上游OOM使用明确进程abort政策，未做OOM注入、sanitizer／fuzz或任意长期运行验证；同epoch内部reset和约248天counter继承边界保持记录。

清理规则另纳入本项目Android `:app:clean --offline --no-daemon --max-workers=2`，先验证解析路径在本checkout且无重解析点，只清app生成输出，不操作其它项目daemon、SDK或签名。Stage21实际Gradle clean成功，额外清理307,721,413 bytes（约293.47 MiB）；此前Cargo清理14,884文件／约5.5 GiB，先前百余GiB清理不重复计入。本阶段归档与普通推送结果另行记录，不把全部文档路线图标为完成。


## 2026-12-09 阶段22B：最终输出参考与处理 worker 接线（本地门槛通过）

新增固定240原生帧×64槽引用环，从实际格式转换后的输出 buffer记录；新capture段在填充前取得reserved end，排除整个在途旧callback。原生输入始终推进独立绝对位置，reference gap／退休／溢出只失效AEC metadata，原near partial、插值phase和组帧边界不变。worker按原Copy context的binding ID精确解析runtime局部slot，pending prepare不安装，旧设备退休／join后才安装和激活新设备。AudioProcessor及不可Send的C owner在worker内部构造，初始化错误返回并join。

真实C处理前保留原960浮点PCM，两次480样本全部成功并通过原权限／原binding／gap／slot后检查才提交；参考缺失不补零，显式enable_aec=false、Unaligned及失败均保真旁路。原permits_encoded仍负责发送许可。44.1k参考使用真实Speex resampler的实际消费／产出和latency，保留suffix；生产没有可伪造的Known配对开关。

当前已执行：全特性Audio170 pass/3 ignored，关闭特性123 pass/3 ignored；两种all-target strict Clippy通过。完整48k final-buffer→ring→原InputFramer→AudioProcessor→真实C→原DSP/codec的固定16秒mono/stereo声学门槛通过，ERLE28.933/10.058dB，双讲和尾段固定窗口通过；原A fixture信号及断言未改，文本等价证据保留。立体声原门槛余量仍仅0.058dB，不能扩大鲁棒性结论。新增实际tick中途撤权/旧编码拒发及重新授权与fresh C实例逐bit相等回归通过。真实44.1k C resampler进度／延迟及声道隔离已测，未声称44.1k完整链路声学验收。

已有allocator probe实际验证新增reference writer/input metadata成功、环满和退休路径零新增Rust alloc/zeroed/realloc/dealloc，含正向sanity；不包含C allocator、整个worker或既有CPAL/OutputCursor。实际build.rs再次在无cc extern、缺失编译器子环境和新空OUT_DIR运行exit0／无输出／无生成文件。根workspace 576 pass/6 ignored及严格Clippy通过（stage22-b-workspace.log、stage22-b-workspace-clippy.log）；Tauri 98 pass/6 ignored及all-target严格Clippy通过（stage22-b-tauri.log、stage22-b-tauri-clippy.log）。功能组合分别为legacy Audio123/Core124、voice-only Audio135/Core127、game-only Audio131/Core132，每组Audio另3 ignored，不与workspace重复累计。Android NDK28.2实际链接AEC三条及resampler四条ABI到ARM64 cdylib，AArch64与每个LOAD段0x4000对齐已核实（stage22-b-android-{build,link,elf}.log及对应result.json）；未在手机执行。Tauri Android ARM64兼容性cargo check --lib --locked也通过（stage22-b-android-rust.log）。最终workspace/Tauri fmt、清理脚本PowerShell parser、diff检查均通过，当前不借用历史SHA的结果。

Stage22A源码4a98fe5a5f908e31e2d904237257e0dfc95fc809精确CI48186228708三个平台全部成功，ci-final已归档。阶段清理已删除1890构建文件、635MiB，仓库当时2.002GiB。Stage22B完成集中门槛后继续归档和清理；新增清理范围包含可再生成安装包、前端dist与测试输出。真实设备仍Unaligned／旁路；DFN3、GPU媒体、Android共享/helper、其它客户端、SFU等路线图保持未完成。

## 2026-12-09 阶段23：Android MediaProjection 屏幕共享（源码门槛通过，真机待验收）

已接通 Android 可见 Activity 的 MediaProjection 授权、媒体投影前台服务、单一 owner 线程、ImageReader RGBA 读取、严格 stride/容量检查、JNI 有界复制、原始 operation/generation/ticket 门禁，以及现有软件 H.264/认证 QUIC 发送和前端状态页面。共享不会自动申请麦克风、启动语音或采集系统声音。旋转/尺寸变化先退休旧 generation，停止、系统撤销、房间或 voice 重建先同步撤销原发送 root；Java picker/service/owner 与 Rust worker 分别确认清理后才允许重新开始。显式停止在异步 Java 回调到达前冻结停止意图，迟到的 context/owner 错误不会把正常停止改写为失败；此前已记录的真实错误仍保留。

| 检查 | 本阶段本机证据 |
| --- | --- |
| 根 workspace | `stage23-workspace-tests.log`：Audio 147/3 ignored、Core 147、Net 66、Proto 14、Server 23、HTTP 47、Transport 30、Video 128/3 ignored；最终日志对应本阶段源码，未把分项重复累计 |
| Tauri | `stage23-tauri-final-checked.log`：118 passed、6 ignored；`stage23-tauri-clippy-final-checked.log` 严格 all-targets Clippy 通过，含显式停止与通知停止交错回归 |
| 实际媒体 | `stage23-real-quic-rerun.log`：Android RGBA→软件 H.264→双端真实 QUIC 回环、resize/旧 ticket/context fence 通过；无物理 Android 设备 |
| 前端 | `stage23-frontend-build.log` 生产构建通过；`stage23-frontend-tests.log` Playwright 170 项通过（2 workers），含 `stage23-android-sharing.spec.ts` |
| Android/Kotlin | `stage23-android-kotlin-retry.log` SDK36 `:app:compileArm64DebugKotlin` 成功；`stage23-kotlin-policy-retry.log` 15 项纯 JVM ProjectionLifecyclePolicy 通过；未安装 APK 或操作手机 |
| ARM64/JNI | `stage23-android-link-final.log` 最终 Tauri cdylib ARM64 实际链接成功且无新增 Rust 警告；`stage23-native-verifier.log` 15 类 native verifier 通过，含八个 Projection JNI 导出逐项缺失及 hidden 导出拒绝；`stage23-android-scripts.log` Android 准备脚本 7 项通过 |
| 静态与工作流 | 两工作区 fmt/diff-check、PowerShell parser、actionlint 通过；CI/release 在 Android 包构建后运行 15 项 Kotlin policy。 |

源码路径是 CPU RGBA 和软件编码，不是 HDR、GPU 零拷贝或硬件媒体。系统授权取消、旋转/分屏、受保护内容、OEM 后台和电池策略、真实跨设备 QUIC/帧率/长期资源仍待真机验收；编译、合成帧、IPC mock 和回环不能替代设备证据。该阶段源代码、测试、清单和必要日志归档于本地 `.packaging/archives/20261209-stage23-android-screen-share/`，只提交源码和文档。下一阶段按已归档的 `stage24-linux-design.md` 先做 Linux x64 桌面构建基线，再独立实施 Secret Service 与 XDG ScreenCast/PipeWire；DFN3、硬件媒体、SuperNode/SFU、macOS/iOS 和 Android Tailnet helper 仍未完成。

兼容组合最终通过：legacy Audio127/Core136、voice-only Audio139/Core139、game-only Audio135/Core144，各组 Audio 另3 ignored；全特性 Audio174/3 ignored及严格 all-target Clippy通过。日志为 `stage23-{legacy,voice-only,game-only}.log`、`stage23-audio-all.log` 和 `stage23-audio-all-clippy.log`。这些为独立组合结果，不与根workspace重复累计。

阶段23共55个源码、测试、清单与文档以 `a4e6541d3f022dcb6dd14eed012140835b78da09` 普通推送，远端main核对一致，同时推送此前本地阶段22B提交 `3c41064b421bcc81d074684baa4340993bbd46ba`。精确SHA Actions [48288673126](https://github.com/YGHFv/LanVox/actions/runs/48288673126) Windows、Android和Docker三个job全部成功，并产出对应workflow artifacts；没有创建标签或Release。`3c41064`没有独立CI，仅记录后继组合源码通过。最终实际ARM64库的八个JNI GLOBAL DEFAULT导出、所有LOAD段至少16KiB对齐已检查；本地归档保存最终源码zip、完整patch、文件清单、日志、ELF文本与 `push.json` / `ci-final.json`，不把二进制加入Git。

用户要求在推送后重新梳理进度与计划，现新增 [PROJECT-ROADMAP.md](PROJECT-ROADMAP.md)，按实际模块、平台能力、依赖和验收条件重新排序。Linux24A静态草稿保留本地，尚未作为Linux功能提交；其后Secret Service、portal捕获、Android Tailnet、macOS、弱网反馈、硬件媒体、AV调度和DSP/拓扑分别实施，不把全部路线图标为完成。

## 2026-12-09 阶段24A成功与24B源码门槛

精确源码 `234453f841685b2cd74921e2e9bfddda82425c28` 的 [CI 48332953794](https://github.com/YGHFv/LanVox/actions/runs/48332953794) **四job成功**。Linux真实Ubuntu22.04 x64完成根workspace/legacy/可选AEC/Tauri测试和strict Clippy、前端及`.deb`校验。此前Tauri真实QUIC超时在改用临时物理端口后通过；不放宽超时、不跳过回归。独立下载包解析确认Package=lan-vox、LanVox.desktop、Icon=lanvox-desktop、ELF64x86-64和runtime依赖，SHA256 `50c03021e65222bf619d1d8a2cc32000e660aec8100501163fc39ac139bf1eb4`匹配。打包脚本按实证收紧命名。Stage24A构建基线通过，headless启动、真桌面音视频、Wayland与设备矩阵仍未验收。

Stage24B新增Linux专属Secret Service6/DH固定槽，沿用原生队列/来源检查，schema记录1024字节解码上限，无明文回退。默认/session collection校验、精确归属/重复拒绝、保存回读、删除复查；被动读删无解锁prompt，显式保存可能要求provider确认。15秒变更结果不确定时关闭本进程后端，后续删除失败不能冒充清理成功。Linux界面开放记忆选项，服务锁定/缺失仍可内存登录。依赖仅新增23包，既有版本无升级。真实keyring测试默认ignored，专用脚本自有HOME/bus/foreground daemon/PID校验，涵盖创建替换删除、损坏/重复/歧义/session/锁定及取消接收端后的真实写删顺序。详见 [LINUX-VAULT.md](LINUX-VAULT.md)。本机37项凭据前端回归、TypeScript/Vite、fmt/脚本语法/actionlint通过；**尚未运行新Linux原生keyring门槛**，不从24A继承成功。未操作手机、用户凭据库或发布标签/Release。

2026-12-10 继续记录：`7842795` 的 [CI 48339688159](https://github.com/YGHFv/LanVox/actions/runs/48339688159) Windows、Android、Docker 成功，Linux Tauri 编译失败：zbus 6 `Builder::session()` 返回 Builder，本切片误接 `.map_err`。修复提交 `268410b` 删除该调用，保留实际 build/await 错误处理；后继 [CI 48344127483](https://github.com/YGHFv/LanVox/actions/runs/48344127483) Linux 在此前根 workspace 的自动双向语音真实 QUIC 用例超时，**未执行新 Tauri、keyring 或 deb 门槛**。该轮 Android/Docker 成功，Windows 尚在运行时被后续 push 的 concurrency 取消，run 总状态为 cancelled；不能据此抹去 Linux 实际失败。

`c2baa37` 将该自动语音 fixture 的逻辑 19443/19444 映射到每次绑定的新临时 loopback 端口，精确清理路由并拒绝退休物理来源；新增确定性验证未绑定目的丢包、旧源丢弃及旧 Drop 不删除新路由。原自动发现/认证、双向 PCM、H.264、恢复、停止及 12 秒连接门槛保持。日志只证明 closed/timeout，尚不能唯一认定旧端口复用是本轮根因，真实 CI 结果另记。没有为绕过失败跳过用例或增大超时。

`c2baa37` 的 [CI 48346500987](https://github.com/YGHFv/LanVox/actions/runs/48346500987) 最终 Windows、Android、Docker 成功；Linux 根 workspace 测试与严格 lint、legacy 和可选 AEC 通过，但 Tauri **109 passed / 1 failed / 2 ignored**。失败为 Android 屏幕共享真实 QUIC 回环用例的首次语音连接等待，尚未进入投影、resize 或离房重入；Alice 日志只有一次语音启动与 `QUIC error: closed`。Tauri lint、私有 keyring 和 `.deb` 未执行，阶段24B仍未通过真实凭据库门槛。首次新版成员确认会触发媒体重建，但 `closed` 也可能由 Quinn 的底层发送 I/O 失败引起；当前证据不足以断定是哪条路径，不能把之前的端口隔离当作已确认根因修复。

后续补充 connect 的四阶段、显式关闭标记、首次 I/O 失败阶段/类别/errno，以及 Tauri fixture 双方有限日志与媒体绑定计数；不增加地址、载荷或后端错误正文，未改变重试策略。新增核心回归暂存真实首次 v2 Response，保留 legacy/State/Challenge，先建立双方第一代语音再释放确认，持旧 connector 验证第二次绑定、真实重连、旧 connector 退休、双向 PCM 和离房释放。默认和 legacy 定向各 **1 passed**（2.22/2.25秒），传输层全量 **33 passed**，Tauri 原失败用例本机定向 **1 passed**（2.55秒），core/transport all-targets 严格 Clippy通过。日志为 `stage24b-{first-confirm-core,first-confirm-core-legacy,transport-diagnostics-tests,tauri-quic-diagnostics-final,core-transport-diagnostics-clippy}.log`；这些结果不能替代后续 Linux 精确 SHA 验证。原 12 秒门槛和即时语音启动路径保持。

私有 keyring fixture 另补 PID/starttime/直属子进程身份、pidfd 定向终止及 exec 等待；清理未确认时保留 fixture 并返回失败。脚本语法和八项模拟身份分支通过；新增 Linux 原生身份解析测试与真实 provider 读写仍须 Linux gate 执行。没有访问用户 bus 或操作用户凭据。

`13259d1` 的 [CI 48357258959](https://github.com/YGHFv/LanVox/actions/runs/48357258959) Linux 在根 core 的普通自动语音用例再次失败（148 passed / 1 failed），受控首次确认回归通过。新增诊断明确 Bob 握手失败前出现 `SendBackend / PermissionDenied / errno 1`，且 `explicit_close=false / io_closed=false`；Alice 随后握手超时。Tauri、私有 keyring、`.deb` 尚未执行。Android、Docker 已成功；Windows 结果仍待结束。本机补跑完整 core 149 passed、Tauri 118 passed / 6 ignored，不能代替 Linux 结果。

依据 Linux v6.8 `nf_hook_slow` 的逐 skb `NF_DROP → -EPERM` 及 `ip_local_out → ip_send_skb → udp_sendmsg` 错误传播，后续修复只把 Linux **发送路径原始 errno 1** 当作当前数据报丢失，保留共享端点供 QUIC 重传或超时；接收 EPERM、发送 EACCES(13)、无 errno 的 PermissionDenied 及非 Linux 分类不放宽。持续拒绝仍不能传输，不更改系统策略。Runner 的实际拒绝机制尚未确认，不能宣称已证实某条防火墙规则。四项 Linux 专属回归覆盖分类边界、实际 pump 失败、持续拒绝的队列/退出有界性，以及首次拒绝后同一后端完成真实 QUIC；这些新增用例待 Linux 执行。本机既有传输层 33 passed 与严格 lint 通过。

独立提交 `f1de4ea` 新增可选 Linux CPU/RSS 进程树采样器、18 项合成 fixture 回归和 CI 入口，使用方法见 [LINUX-PERFORMANCE.md](LINUX-PERFORMANCE.md)。本机合成测试、帮助入口、diff/actionlint 通过，没有真实采样。工具保守处理 PID 复用、祖先链、读取间隙与扫描时间；100% CPU 为一个逻辑核，RSS 汇总重复计算共享页。最长单轮 1 小时，不满足连续 4 小时验收；拷贝、IPC、编码、队列和实际性能仍未测。

`13259d1` 最终 Windows 也成功，整轮仍因 Linux 失败。发送 EPERM 修复提交 `2bc262c1c94fd62e0d84c6ca263b94daa956caf0` 的 [CI 48360807247](https://github.com/YGHFv/LanVox/actions/runs/48360807247) 最终 Windows、Android、Docker 成功；Linux 根 workspace、严格 lint、legacy、可选 AEC 及 Tauri 测试通过，其中 core 149 passed、Tauri 111 passed / 2 ignored，四项 Linux EPERM 回归全部实际执行通过。Linux 在 Tauri all-targets strict Clippy 因私有 fixture 的 HOME 比较临时构造 PathBuf（cmp_owned）失败；实际 keyring 和 deb 门槛仍未执行。后续只改为借用 Path 比较，保留相同隔离守卫；本机独立 clippy-driver 比较表达式 probe 与格式/空白检查通过，完整 Linux lint 与 keyring 仍待下一 SHA，不借用 Windows cfg 排除结果。

借用路径修复 `0ab034d0a48ba8a65f8d2efccc19d149432a6530` 的 [CI 48365750758](https://github.com/YGHFv/LanVox/actions/runs/48365750758) 最终 Windows、Android、Docker 成功；Linux 根测试、lint、legacy 和 AEC 通过，Tauri 为 **110 passed / 1 failed / 2 ignored**。Android 合成像素真实 QUIC 用例等待 160×90 远端帧失败，远端 `active_stream=None / state_version=3 / decoder=None`；该日志未区分首次和重入后的同尺寸阶段，不能据此唯一认定根因。Tauri lint、keyring、deb 未执行。

源码核查发现像素 fixture 原连接条件允许在首次成员确认前或重入端点替换前返回；原媒体上下文在重建时会合法撤销共享。后续 fixture 首次先等待双方 Fresh，再请求语音；重入先记录 Bob 原 bind 计数，双方 Fresh 后请求 Alice 语音，再等待 Bob 实际 bind 增加及两端 codec 状态。整个连接过程共用原 **12 秒**预算，像素各阶段 **8 秒**不变；核心受控首次确认回归继续覆盖即时启动与旧 connector 退役。新增阶段、帧提交接受/拒绝、管理器状态及双方有限日志诊断。本机定向 **1 passed（3.23秒）**，Tauri all-targets strict Clippy通过，日志 `stage24b-confirmed-pixels-{test,clippy}.log`；真实 Linux 新 SHA 验证仍待执行。

像素 fixture 修复 `3bac58f4f8de3c7fc1550f836bc8d04e61004b7e` 的 [CI 48372881633](https://github.com/YGHFv/LanVox/actions/runs/48372881633) 最终 Windows、Android、Docker 成功。Linux 根测试与 lint、legacy、AEC、Tauri **111 passed / 2 ignored** 及 Tauri strict Clippy 通过。私有 bus 的无服务回退定向 **1 passed**，脚本核验自有 GNOME keyring 后首次运行真实读写边界用例，在首次正常保存断言失败（0 passed / 1 failed，0.28秒）；deb 未执行。已有日志无法区分写入阶段，后续新增仅测试编译的静态阶段、自有错误类别及项目/属性数量诊断，不记录槽名称、凭据、属性值或提供者错误正文，保留严格归属、15秒期限及不确定变更关闭政策。

安全诊断提交 `3a069c9515a0f779751ce80ad578d13ca940f107` 的 [CI 48376594953](https://github.com/YGHFv/LanVox/actions/runs/48376594953) 最终 **四 job 全部成功**。Linux 两工作区测试与 strict lint、legacy、AEC、前端和 `.deb` 成功；私有无服务测试 **1 passed / 0.02秒**，完整私有 GNOME keyring 读写边界 **1 passed / 1.40秒**。该提交未改变生产存储算法，仅一次通过不能认定前次失败已修复；新增预期错误诊断也可能扰动调度，跨连接删除/搜索时序仍只是未证实假设。保持严格策略，后续 CI 固定十次新 fixture qualification，首次失败即判失败，不用重试覆盖。

上述新 `.deb` 独立下载、只读解析 control/payload/ELF/desktop/icon 并核对 SHA256 `d04be0ba43cbcc62cfd1cef63824960fa8e74e7fcec2200916245d2b2e151b13`，与 artifact 清单一致。证据归档 `.packaging/archives/20261210-stage24c2-ci/` 保存的是 **C2 提交前**的 `3a069c9` 基线；包未安装、启动或发布。D01–D12 和完整路线图仍待设备验收。

## 2026-12-10 阶段24C1：原始像素入口（本机门槛通过，原生集成待实施）

新增 Linux raw slice→owned RGBA 入口与真实 CaptureGate 票据，RGBA/BGRA/RGBx/BGRx 转换、尺寸/stride/chunk 范围检查、单在途票/latest1、跨 resize 原 stamp 退役和回调后复核。每 epoch 绑定尺寸与格式，同尺寸格式变化仍需新 stamp；独立 Instant 原点跨 resize 保留，timing=None，不把 Linux 时间放入 QPC 字段。capturer Drop 关闭原 source，弱 slot 不保留 owner；没有把该关闭当作原生资源 join。详见 [LINUX-RAW-CAPTURE.md](LINUX-RAW-CAPTURE.md)。

本机串行 `lanvox-video` **141 pass/3 ignored**，日志 `stage24c1-video-tests-first.log`，含最初新增13项测试：实际四格式字节、截断/溢出/代际错误、ticket Drop/foreign、pacing/latest、真实线程屏障复制中 resize、close/reentry/panic/exhaustion，真实 LVSC 编码/包化/解码、格式换代强制 keyframe 和编码中撤权。既有10项 Android ingress 回归保持通过。只读审查无阻断发现，建议的第14项实际2×2→3×1尺寸变更测试已补并定向1 pass（`stage24c1-native-size-test.log`），不冒充再次全量；最终all-target strict Clippy通过（`stage24c1-video-clippy-final.log`）。没有改 Cargo/锁文件、Android、Tauri、UI、源描述符或权限入口；Linux生产cfg还需新源码的真实CI。LVSC/合成帧不替代 OpenH264、真实双端QUIC或设备采集。GTK3父窗口导出、可取消portal Request、PipeWire原生单owner与实际join、真实授权/撤销/resize/显示均待后续实施和验收。

`2bc262c` 的 Ubuntu22.04 视频 crate **126 passed** 包含全部14项 raw ingress 回归，根 all-targets strict Clippy通过。独立提交 `816a756` 增加 core Linux raw→OpenH264→固定身份真实 QUIC→实际远端解码回归，覆盖颜色、resize、旧票据/lease/frame floor、真实 voice 退役与清理；此新增测试尚未 Linux 编译/执行，不能据静态审查报通过。

## 2026-12-10 阶段24C2：portal 请求协议层（源码已提交，Linux 门槛待执行）

提交 `81a0eb544b90e7973c36391fd87fdd0ee22da82e` 实现专用 zbus connection 上的 owned ScreenCast CreateSession/SelectSources/Start 与 Session 保留，固定原 unique owner、订阅先行、精确路径/header 校验、同步取消撤权和保留迟到方法后的有限清理。记录远端 Close/Closed、本地 method settled 和断连的不同结果。wire body、动态结构与解释字段有界，Ready 无固定五分钟到期。无 Cargo/锁文件、GTK、PipeWire、manager 或 UI 改动，系统发送继续禁用。合同与覆盖限制见 [LINUX-PORTAL-REQUEST.md](LINUX-PORTAL-REQUEST.md)。

提交 `116743c7b0eb4eb10b56779e5bb14b55beb1aefd` 将自有私有 bus 的精确 ignored 生命周期门禁接入 Linux CI，位于 vault 后、deb 前，日志纳入 always artifact。源码格式和独立静态审查通过；WSL 的脚本语法、隔离守卫、进程组清理及实际私有 bus smoke 不包含 Rust 生命周期测试。真实 Linux 编译、pure test、private bus test 和 strict Clippy 尚待后继精确 SHA；不将 C2 或完整24C标为完成。

## 2026-12-10 阶段24B稳定性根因与固定 schema 修复

`0d3b2cca89ef17ea82b3f0391518bd9156e58a7f` 的 [CI 48386649896](https://github.com/YGHFv/LanVox/actions/runs/48386649896) 最终 Windows、Android、Docker 成功，Linux 失败。Linux 根 workspace、strict lint、legacy、AEC、Tauri **112 passed / 3 ignored** 和 Tauri strict Clippy 通过；C1 新增 raw→OpenH264→认证 QUIC→远端颜色/resize/撤权用例在默认和 legacy core 实际通过（core 分别150/139 passed，视频126 passed）。C2 生产代码与普通解析测试已编译执行通过，私有 bus 生命周期仍 ignored。

随后十次独立 vault 资格验证在 **第1次**失败：队列写入后的 `verify_owned` 返回 CORRUPT，实际属性4、预期3。superset、duplicate、session 测试中的拒绝日志属于预期负例，不能全部算作故障。后续 portal 私有 bus 与 deb 未执行。失败日志保存在 `.packaging/validation/0d3b2cc/linux-job.log`。

核对 runner 的 GNOME keyring **40.0-3ubuntu3** 及其 Ubuntu orig/补丁归档：缺失 `xdg:schema` 的新项在保存时映射兼容类型0，后续文件 tracker 按秒级mtime检测变更并重载时还原为 `org.freedesktop.Secret.Generic`，Attributes 序列化便多出 schema 字段。匹配源文件和归档哈希证据保存在 `.packaging/checkpoints/stage24b-schema-root-cause.md` 与 `gnome-keyring-schema/SHA256-evidence.json`；归档哈希符合 DSC，未独立验证 DSC 签名。运行时日志仅记录数量，未直接记录新增字段键值；源码机制与失败现象一致，不归因于未经证实的 HashMap/Label 顺序。

修复提交 `2c8453d` 创建固定 `com.ygvlive.lanvox.DockerSession.v1` schema，仍用application/service/slot三字段广搜，再严格校验固定四字段，避免schema过滤隐藏冲突。草稿旧三字段、Generic、未知schema及额外字段均拒绝读写删，不自动迁移/删除；不确定变更关闭、队列顺序和15秒期限不放宽。纯归属测试及原生冲突不变性回归已补。新增跨秒mtime回归只等待时钟边界，对原项执行一次不同内容的生产写入，断言私有持久文件实际mtime增长，再以新连接核对唯一原项、精确四字段及完整secret；不重试操作，不冒称直接观察内部reload或已验跨登录恢复。

提交 `611cd0a` 允许 portal 私有bus在未取消且 Tauri strict lint 成功时独立运行，即使vault运行失败也收集结果；vault失败仍使job失败并阻止打包。本机fmt、diff、actionlint及抽取实际归属函数/单元测试的rustc probe **2 passed**；它们不替代Linux完整编译和真实provider验证。上述修复、新mtime回归及独立portal门槛待后继精确SHA CI，设备D01–D12仍全待验收，完整路线图未完成。


## 2026-12-10 新精确SHA结果与阶段24C3 X11切片

`82bb1a139973f9c438bdf837cb0ee50e23774c76` 已通过 GitHub Git Database API 非强制快进 main，三个提交的 blob/tree/commit SHA 均逐项核对与本地一致，保留原提交身份。Git HTTPS 端点反复超时，未修改主机网络。CI [48501052643](https://github.com/YGHFv/LanVox/actions/runs/48501052643) 四job均已结束：Windows、Android、Docker成功，Linux root core **149 passed / 1 failed**，失败为自动双向语音用例在丢失H.264参考帧后等待远端恢复；语音连接、首帧和PLI等待已通过。Tauri、新固定schema、mtime回归、C2私有bus及deb均未运行，不能宣称凭据问题已修复。

源码审查发现该测试忽略delta和恢复帧的发送返回值；当前生产try_lock失败或batch拒绝可以返回0，累计解码计数也可能因连接/策略替换重置。这些仅为有源码依据的候选，原Elapsed日志未唯一证实根因。新增测试诊断要求全部delta/恢复包入队，并在超时记录接收统计、绑定次数、当前lease和有限日志，保持原3秒期限；本机定向1 passed后十次独立Cargo测试进程全部通过，core all-targets strict Clippy通过，未以Windows结果代替Linux。日志在 `.packaging/validation/82bb1a1/`。

新增 [GTK3 X11父窗口租约](LINUX-PORTAL-PARENT.md)，主线程TLS持有原GTK/GDK对象，保留原Tauri窗口dispatcher、操作代、同步撤权、有界32在途和5秒确认；Unconfirmed不伪报释放，按原operation清理并保持同surface隔离。Wayland显式UnsupportedBackend。Linux直接依赖增加已锁定gtk0.19.0(v3_24)/gdkx110.19.0，lock只有根包两条依赖边，无包版本变化；`--locked --offline --no-deps` metadata通过，完整离线metadata因本机缺aes缓存失败，未借此安装包或声称完整解析成功。

8项生产状态纯回归和一个默认ignored真实GTK窗口生命周期门槛已加入。原生用例调用生产GTK acquisition seam，验证实际XID/原surface、冲突、取消、同步撤权、idle清理、unrealize、替代窗口及关闭；未覆盖真实Tauri wrapper循环/Drop或Wayland。`test-linux-portal-request.sh --parent-x11` 复用既有进程监督，新增自有displayfd Xvfb及完整守卫，WSL脚本语法和两个mode各8项守卫通过；没有在本机初始化GTK、连接用户display/bus或运行Rust原生门槛。

C2另增加真实unique-owner替换回归：保留旧A连接，由B接管名，确认旧A撤权且清理仅到A，B仍可创建新操作。已明确记录zbus归约Error envelope后未完整校验原header的缺口；目前失败关闭，不授予Ready或伪报Close成功，raw envelope修复待后续。CI在格式通过后分别收集root、legacy、AEC、Tauri lint/test等独立结果，vault仍需Tauri test/lint通过，C2/C3需lint通过；没有continue-on-error，任一失败仍使job失败并阻止deb。上述新C3与回归结果等待后继精确SHA，不启用Linux屏幕发送，D01–D12和完整路线图仍未完成。

## 2026-12-10 阶段24C3取消守卫与C2原始回复收口

`8d19a5c5c09a1fdd611a4dad6d17ee784ae1d78a` 的 [CI 48504364997](https://github.com/YGHFv/LanVox/actions/runs/48504364997) Linux 根 core **150 passed**、legacy core **139 passed**，Tauri **121 passed / 4 ignored**；随后 Tauri strict lint 在父窗口 `await_parent` 的 `wait.completed` 捕获处失败。此处 future 只捕获布尔字段，会使具有 Drop 的取消守卫提前释放；不是通过放宽 lint 处理。vault 十次资格验证、C2/C3 私有原生门槛和 deb 均未执行。视频恢复用例本轮通过，只记录本轮事实，先前偶发恢复超时仍未唯一定位根因。

后续修复将生产等待抽为真实 Control 与原 dispatcher 回调的 helper，由完成方法消费整个 guard，保留未 poll future 的取消语义；新增四条生产 helper 回归。本机抽取真实状态/等待/实际测试以缓存 Tokio 和 `rustc -D warnings` 验证 **12 passed**，不含 GTK；修正 Xvfb `-displayfd` 不创建锁文件的守卫，改以精确 listening socket inode 与自有 Xvfb fd 表核对，实际解析器纯回归 **1 passed**。完整 Linux lint 与 GTK 原生门槛仍待新 SHA。

C2 四类方法改为发送前订阅原始回复，按 serial、目标 unique name、原 owner 校验，外来同序号 Error/Return 不完成原调用；可信 bus routing Error 失败关闭，应用层解释前检查 body 上限。保留连接方法超时在 send 完成后开始、原15秒外层界限、取消后 method task 与二次 Close。新增纯 envelope 矩阵和原生 genuine/迟到/外来回复回归，待真实 Linux 编译与私有 bus；独立 observer 只证明 client ingress，不冒称 owner 已处理。zbus reader 自身 Error 预解析仍不受应用上限控制。未连接系统 portal/PipeWire，未启用系统发送，D01–D12和性能目标仍待设备与测量证据。
