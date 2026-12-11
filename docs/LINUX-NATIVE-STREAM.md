# Linux 原 Session 真实流复制资格

C8f2集成一个opt-in正常场景 `private_x11_parent_portal_raw_stream`。源码已接入；新精确SHA的Linux Rust/C编译、strict lint、实际Link/SPA双图案、两进程真实wait、原Session清理与包隔离均待CI。production_approved:false。Linux系统屏幕发送继续禁用。

前一精确bda783841311c7ffc5241560da3633e7cd8469e4的[CI48748483781](https://github.com/YGHFv/LanVox/actions/runs/48748483781)四job、全部旧门槛/source八项/35份源码哈希和精确Debian只读审计已闭合。那个source stop的dequeued/filled全0，不能提供外部client、Link或图像资格。

## 原资源路径

测试先验证既有privatebus/Xvfb隔离，预热GTK/current-thread Tokio并取得原Session reservation和ParentLease，再通过单一factory SEQPACKET发送Prepared。Python随后才开始私有source的8秒总预算。Rust测试从SourceReady获得实际source node/port，连接一次已核路径的native listener；FakePortal只将这个真实endpoint通过普通D-Bus h回复移交一次，不保留额外引用，不制造socketpair“图像”。

原Session继续acquire_remote，原PortalStream.node必须等于SourceReady node，且在发import ticket或spawn helper之前检查。helper仍只有原C8d1 Owner/escrow；实际Running、ARMED后才由原borrowed-rights import送入held remote。没有新Session生命周期实现、公开FD getter或数字进程监督权限。

内核SO_PEERCRED/pipewire.sec.pid属于原连接者Rust测试进程。SCM_RIGHTS和D-Bus移交不会把它变成helperPID；helperPID来自实际Owner announcement，server同时核对原connector、Client与INPUT Node自述PID、marker、operation与client/node/port关联。数字只用于关联，不授予signal/wait权限。

## Native INPUT与两帧

native-stream-fixture只链接诊断helper；新的stream-client.conf仅启用native protocol/client-node，禁用daemon/DBus/context objects/exec。默认产品GUI不启用feature，不安装helper或config。C创建单个原线程opaque context/core，在原FD不可逆转移前预分配身份属性；连接之后不另开core绕过原remote。

固定INPUT为BGRx32×24/30fps，non-RT callback只接受已核格式、一个READABLE MemFd/MemPtr映射plane，正stride128..4096、maxsize≤1MiB，拒绝modifier/wrap/未知flags以及非法offset/size。每次成功dequeue在唯一epilogue里恰好queue一次，包括full/reject路径；任何queue失败保持失败。SPA指针不逃逸。C仅存一个3072字节owned slot；Rust在实际注册节点的极早frame时最多额外预取一个固定数组，不建立增长队列。

SourceReady只证明OUTPUT实际Node/Port。InputStarted必须等真实INPUT node注册，不声称format/Link ready。Python核对server实际LinkActive的input client/node/port/link，Rust再与实际INPUT node及原source端点关联；六个global ID互异。helper逐字节验证两帧：B=x+n，G=y xor n，R=x+y+3n，第四字节255；两个ordinal满足0<n1<n2，服务器最终filled<256排除8位回绕歧义。每帧全3072字节验证后才计算已有锁定sha2的SHA256前16字节作诊断摘要，摘要不授予authority，不替代全帧验证。没有像素IPC或parent Ingress提交。

## 正常停止和两个真实owner

两次PatternVerified后，helper健康quiesce：清slot、移除stream listener且禁止后续step/take，不清除错误，不消耗最后stop。Quiesced后完全停止native dispatch，仅在原绝对截止内等控制。这避免先拆server时core EPIPE与先拆INPUT时Link UNLINKED互相触发错误；活跃阶段任何native错误仍失败，没有宽泛忽略EPIPE。

Python保有实际source Popen，仅它发送Stop、验证Stopped计数、实际wait0及控制EOF。它之后才发送SourceWait。helper收到FinalStop才在原线程直接stream stop/core disconnect/context destroy，不再iterate，发送Finished并退出。Finished不是wait证明：测试仍须原Owner实际Finished/Cause::Exited/code0/reaped、无kill/无waiterror。

FakePortal故意hold Close；实际helper wait后必须看到原parent registry仍在、release0、Session admission1、custody Pending和无cleanup receipt。解除Close之后，原异步portal Join和parent cleanup才完成，registry移除、release1、admission0/custody Completed。真实native endpoint没有socketpair peer_eof替代；server退出或控制EOF也不证明原parent FD提前关闭。

## 控制与期限

共享linux_fixed_control是LVNI32/LVSC64/LVSB64唯一recv/drain/length机制；所有暴露rights在header判断前drop，截断/ancillary/空记录或EOF均终结，只有EAGAIN为Pending。旧LVNI原测试主体保留。LVSC用独立magic、固定op7/epoch11、零保留位与typed payload，按ContextReady→ConnectStart→InputStarted→两次TakePattern→Quiesce→FinalStop严格顺序；记录不承载FD/路径/像素/指针。

LVSB factory bridge只协调Prepared、SourceReady、HelperAnnounced、LinkActive、StopSource、SourceWait。实际调用方逐阶段校验，parser本身不是独立生命周期引擎。SourceWait后Python shutdown写端；Rust实际helperwait及原cleanup后验证真正EOF，任何额外记录失败，才drop factory endpoint；Python独立检查对端EOF。EOF不会把失败test status变为成功。零长度SEQPACKET与EOF在该接口下无法区分，二者均视为终结；EOF断言只适用于本工厂两端仅发送非空64字节记录的受控协议，不推广为任意peer的关闭证明。

source从spawn前开始单调8秒/alarm9；helper在fresh main最早记录start+8秒绝对截止/alarm9，原Owner Plan10秒和startup2秒保留。各命令/取帧最多min(总截止,now+2秒)，不按阶段重置。Prepared前允许独立8秒冷启动；native已实际结束后的terminal EOF使用独立最多2秒清理预算，不延长native运行。hash软deadline不抢占文件I/O；stderr32KiB是事后接受限额，不是实时写盘配额。错误保留现场，只由各自实际owner处理已知child；外层subreaper救援仍令门槛失败。

## 验证入口与缺口

```sh
bash scripts/test-linux-owner-lifecycle.sh --fd-import --portal-child --native-init --native-source --native-stream
```

runner保留原全部矩阵/source八项，记录43份精确源码哈希。新纯LVSC actual socket matrix和LVSB metadata/socket测试须各取得独立1pass；它们不替代真实combined场景。新正常场景必须实际Link、两次完整图案、source/helper库身份、两实际wait、终结EOF、held Close/原清理全部通过。source/helper readelf需有PipeWire，feature library test无；默认Debian不含fixture、GUI无直接PipeWire依赖。源码归档/独立审查/本地适用检查后普通推送；新四job/精确包资格不能继承bda7838。

当前只写入一个linked-two-patterns正常场景。source-node mismatch虽有pre-spawn回滚源码，尚无新实际负例资格；authority-after-first-frame、真实格式/layout拒绝、servergone仍待追加。生产owned-frame IPC必须先由原parent reserve Ingress Ticket、持有到原submit_rows，并做copy前后authority复核，不能事后补ticket。manager/UI、Wayland、D01–D12真机、GPU媒体与长期性能仍未完成。
