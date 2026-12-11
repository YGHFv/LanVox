# Linux portal 子进程原生初始化资格

## 当前进展（2026-12-11）：bda7838 四平台/source 八项/精确包闭合；C8f2 待新 SHA

精确 `bda783841311c7ffc5241560da3633e7cd8469e4` 的 [CI 48748483781](https://github.com/YGHFv/LanVox/actions/runs/48748483781) 四 job 全部成功，无失败或跳过步骤。全部旧门槛、vault 十次、pure control1、native-init 两场景及35项源码哈希均独立核验；source 八项实际有序场景取得精确收据、wait0/74、EOF、运行目录清理和稳定库身份。source stop计数全0，只资格启动/控制，不是帧交付。

精确0.1.3/amd64 Debian只读审计通过：13,370,998字节、21项payload无fixture，默认GUI17项直接动态依赖无PipeWire；source server/helper有PipeWire，feature test无。Debian SHA256 `d9f5b96f045f09b29dd7abbed1203538d10a4a7ceb1ff35c4f0822a2c56d3a28`；未安装或启动。证据 `.packaging/validation/bda7838/AUDIT.md`，本地包归档 `.packaging/archives/20261211-stage24c8f1-linux-bda7838/`。

新切片 [C8f2原Session真实流复制](LINUX-NATIVE-STREAM.md) 已接入opt-in源码：保留原authority/Session/FD import/escrow/实际Owner wait，核对原PortalStream.node，关联实际Client/INPUT与Link，helper验证两个完整固定BGRx图案。正常停止先quiesce，server实际wait0后才helper最终清理，并验证held Close期间parent/准入保留及原async cleanup。额外LVSC/LVSB严格协议复用唯一固定记录传输，终结双端halfclose/EOF，不承载像素。43份源码哈希、全部旧门槛及新精确SHA Linux编译/strict lint/真实流资格/四job/新包仍须取得，不能继承bda7838。

本切片只实现正常linked-two-patterns场景；原node不匹配、authority-after-first-frame、真实unsupported format/layout和servergone负向资格仍待追加。Linux系统屏幕发送继续禁用；生产frame IPC/原Ingress准入、manager/UI、Wayland、D01–D12真机与长期性能未完成。下文历次“当前”段保留为历史。

本阶段把实际 Session 的 portal remote 经既有 C8a FD 导入器交给独立诊断 helper，再调用公开 PipeWire C API。精确 `263761cb4eba0acf5c24dca8136b82a3a148c79e` 的 [CI 48740834102](https://github.com/YGHFv/LanVox/actions/runs/48740834102) 已完成四平台全部成功，Linux C编译、严格lint、helper/test/默认GUI直接链接隔离、pure control1/0/0与两个有序native案例（enclosing1/0/0，1.90s）、实际回收及三份稳定库快照均独立核验。30份source哈希精确对应提交；完整记录在 `.packaging/validation/263761c/AUDIT.md`。这仍只资格初始化/对象disconnect，不证明真实server协商、stream或像素。后继 [C8f1 source启动](LINUX-NATIVE-SOURCE.md) 使用独立特性/可执行文件，新资格待新SHA。Linux 系统屏幕发送继续禁用。

`native-init-fixture` 显式依赖既有 `fd-import-fixture`。C shim 只编入 Linux 下的 opt-in `lanvox-fd-import-fixture`；构建脚本关闭 cc/pkg-config 的自动链接元数据，使用该 binary 专属链接参数。library test 仅注册纯协议模块，不注册 FFI wrapper。CI 必须实际检查 helper 的 `libpipewire-0.3.so.0` 动态依赖，以及 feature library test 没有 PipeWire 动态依赖。普通产品构建没有启用该特性，不安装诊断 helper。

## 实际资源与原生边界

诊断分支共用原 Session 的 parent/portal 获取、原始 authority、同一准入额度和资源清理路径。原始 portal FD 仍由父进程 escrow 保留，子进程接收的是内核传递的引用。原始资源必须等实际 child wait 后才可取回并异步清理；ECHILD 或失证保持既有隔离规则。

helper 是 fresh exec，仍使用既有父进程绑定、PDEATHSIG、独立 alarm 和 C8a ARMED/SCM_RIGHTS parser。fd0 导入通道被原 parser 消费并关闭；另一个私有非阻塞 Unix SEQPACKET 端点独占 fd1，承载固定 32 字节的 `LVNI` v1 控制记录及 operation/epoch。构造 fd1 owner 前检查资源不占用 fd1、fd1 确实存在；之后不使用 stdout 或复制该端点。

顺序为 ContextReady → Call → Connected → Disconnect → Disconnected → Exit。父端异步接收和子端同步等待共用同一个解码器。每次接收先释放所有暴露的附带 FD，再检查截断、长度和完整记录。只有 EAGAIN 表示 Pending。零长度 SEQPACKET 记录与 EOF 无法由该接口区分，两者都终止协议；本私有 writer 只发送非空固定记录，实际 wait 和退出码另作证据。

C shim 在原始线程创建 loop/context，核验私有配置的 marker、禁用 daemon/DBus 的属性，以及恰好一个 native protocol module。Rust 在 `into_raw_fd` 后立即调用 `pw_context_connect_fd`。返回 NULL 时直接终止整个 helper，不重建 FD owner、不猜测关闭整数、不发送事件或执行析构。成功路径只调用一次 disconnect，再销毁 context/loop。没有 loop dispatch、服务端握手、stream 或像素资格。

## 两项组合案例

| 案例 | 必须观察的事实 |
| --- | --- |
| missing-protocol | 实际 GTK/FakePortal/Session 交接；ContextReady 库身份快照成功后 Call；缺失协议的实际 NULL 边界退出 84，无 Connected，实际 wait 成功且没有 kill |
| object-disconnect | 实际交接后返回非 NULL 对象；Disconnect/Disconnected 后再次核验相同加载库；Exit 后退出 0，实际 wait 成功且没有 kill |

两项均在 held Session.Close 处核验 parent 和准入仍保留，释放后要求真实异步 join、parent release 和额度归零。由于父进程仍持有原始 FD，子进程 disconnect 不意味着 peer EOF。组合测试在真实 child wait 和父端 remote cancel 后，有界排空可能存在的初始化协议字节再验证 EOF；原 C5 的无父端副本 disconnect/EOF 证据保持独立。

库快照由固定 Python wrapper 复用 C5 `library_identity`，校验已知 child 的 UID、PPID、starttime 和前后稳定性，核对实际 maps、文件哈希、Build ID 和发行版包归属。脚本软总预算 1.3 秒，父端从屏障事件起执行 1.5 秒绝对超时，低于每条命令的 2 秒预算；失败不发送 Call/Exit，并尝试 kill 和实际 wait。Plan 总限 10 秒，helper alarm 为 9 秒。文件读取的软期限不构成内核抢占，失败时仍依靠父端和外层自有进程回收。

运行入口：

```sh
bash scripts/test-linux-owner-lifecycle.sh --fd-import --portal-child --native-init
```

runner 先执行既有 lifecycle、escrow 12、import 四项、parent-death、ARMED 三项、共享准入和 portal-child 五项，再独立运行纯控制协议矩阵及新原生两项。测试与 helper 使用 Cargo 完成后生成的私有单链接 `0500` 副本，消费端原路径、权限和哈希约束保持不变。只有一个实际 passing test、零 ignored、两项有序标记、完整回执、三份稳定库快照及确认的进程回收全部通过，才记录新门槛成功；所有回执保持 `production_approved:false`。

原生 runner 的外层 100 秒超时使用 SIGKILL，不能保证内层 finally 执行。该失败路径由外层实际 wait 和 subreaper 回收自有后代，保留 fixture，且不发布成功收据。诊断 stderr 在事后审核中限制为 32 KiB；这不是内核写入配额。CI 只归档文本日志、JSON 和源码身份，不上传诊断 executable。

## 下一阶段

两项原生初始化通过后，继续实现公开 `pw_stream` 输入连接、受约束的 raw SPA 格式与 buffer 回调，并建立有界 owned-frame IPC，再接入已有 LinuxRawCaptureIngress。FakePortal socket 不能完成真实协议协商，必须补充独立的真实 server/compositor 证据。只读单 plane、格式/stride/chunk 边界、一次 requeue、operation/epoch 和原 authority 校验均是后续条件。

生产 PipeWire/SPA 像素、帧 IPC、manager/UI、helper 安装信任、Wayland、D01–D12 真机验收和长期性能仍未完成。本阶段不启用系统发送能力。
