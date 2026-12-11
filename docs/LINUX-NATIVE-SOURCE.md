# Linux 私有 source 启动与控制资格

C8f1 把公开 PipeWire API 的私有 listener/context、connect_self OUTPUT、registry Node/Port 和受控停止接到独立 fresh executable。源码及精确bda7838资格已闭合；[CI48748483781](https://github.com/YGHFv/LanVox/actions/runs/48748483781)四job与精确Debian只读审计通过。production_approved:false，Linux系统屏幕发送继续禁用。

前一阶段精确263761cb4eba0acf5c24dca8136b82a3a148c79e的 [CI48740834102](https://github.com/YGHFv/LanVox/actions/runs/48740834102) 四job全部成功，C8e初始化两案例与精确Debian只读审计闭合。它不提供本阶段source graph、协议负例或图像证据。

native-source-fixture依赖既有native-init-fixture，重用锁定的cc/pkg-config。新C archive只链接进lanvox-native-source-fixture，原初始化shim仍只链接原helper；产品GUI和feature library test不接入这些archive。普通打包不启用该feature，也不安装诊断程序或配置。

## 实际对象与身份

server使用单个原始main thread创建loop/context、native listener、自身core、OUTPUT stream和registry。配置只加载native protocol、client-node、link-factory、access四个模块；没有context objects、exec、硬件设备或session manager。逐一核对实际模块集合和私有marker、禁用DBus属性。源码中的source固定BGRx32×24、128stride、3072字节、30fps。无INPUT时，本阶段不要求协商、buffer填充或LinkActive；SourceReady只证明实际core sync后找到source Node和唯一OUTPUT Port。

父runner将新工厂SEQPACKET的一个非阻塞端点通过pass_fds交给fresh server，关闭父端持有的child endpoint，不复用stdin/stdout。launcher恢复exec前清除的CLOEXEC，绑定真实parent、设置PDEATHSIG、9秒alarm和8秒单调总期限。C create失败时端点仍由Rust唯一owner回收，成功才转移C。原线程按server→PipeWire顺序析构；Stopped是析构前本地报告，实际process wait独立验证。

server配置复制到当前资格输出的私有目录，runtime由已核验RUNNER_TEMP下原子创建的短目录承载，避免Unix socket pathname108字节限制。父runner固定子进程环境，不继承任意module、loader、DBus或session变量。实际Cargo产物在构建全部结束后冻结为0500、单链接副本，核对UID/权限/祖先/精确SHA。SourceReady屏障处检查实际child UID/PPID/starttime、/proc/exe哈希，以及C5共用library_identity返回的maps/文件hash/BuildID/发行包身份，并要求四个实际模块在maps中。一次live快照不证明teardown前后库身份相同。

## 八项受控案例

| 案例 | 必须取得的实际证据 |
| --- | --- |
| stop | SourceReady，Stop，Stopped，dequeued==queued、queue_error0、filled<=dequeued，实际wait0，控制EOF |
| wrong-header / wrong-epoch / reserved / short / unknown-kind | 各自独立fresh server，SourceReady后发送一个畸形记录，精确EPROTO Error，实际wait74和EOF |
| rights | 畸形附带SCM_RIGHTS同样得到EPROTO、wait74，测试capability在wait后EOF |
| eof | SourceReady后shutdown父写端，得到EPROTO、wait74和EOF |

独立LVFS v1固定64字节，带非零operation/epoch和零保留位，不复用C8e的LVNI，不承载帧。C接收先释放所有已暴露rights再判断长度、截断、header；Python父解码器同样先释放rights。仅EAGAIN是Pending；send无重试或隐藏队列。rights案例在wait后的EOF只证明退出后无剩余引用，不能单凭该条证明live parser已先drain；源码顺序与后续受控barrier资格须分别陈述。

任一错误都保留现场并令整个矩阵失败；只对实际Popen拥有的child执行kill/wait。runtime清理只在实际wait后删除该工厂目录内已知socket和单链接lock，拒绝外来类型或entry；全部清理完成后才写passed:true。正常回执必须cleanup_required:false、实际wait、control/capability EOF、runtime removed。外层既有subreaper再次确认无adopted child；任何救援回收令外层失败。stderr32KiB是事后验收限额，不是实时磁盘写入上限。软deadline不抢占文件hash；外层100秒拥有进程回收是最后失败边界。

运行入口：

```sh
bash scripts/test-linux-owner-lifecycle.sh --fd-import --portal-child --native-init --native-source
```

bda7838 runner保留全部旧门槛，记录35份source身份、新server readelf、八项有序标记和精确收据；新stream feature继续保留它们，并扩展至43份source。每项receipt含实际库身份。只有源码归档/复审及本地适用检查后普通源码推送，随后新精确SHA必须实际编译执行并核验四job/全部旧门槛/精确Debian；不得继承前一提交。bda7838八场景已实际通过，七项负例的EPROTO来自精确runner成功分支，原JSON没有独立保存raw errno；rights EOF在wait后，非live drain屏障。stop全零计数没有像素证据。该精确Debian SHA256为d9f5b96f045f09b29dd7abbed1203538d10a4a7ceb1ff35c4f0822a2c56d3a28。

## 明确未完成

本阶段没有资格外部client access grant、helper Client/Node身份绑定、显式Link ACTIVE、协商格式、SPA buffer读取或确定图案复制。source现有graph代码不等于这些路径已执行。内核SEC_PID对应原connector，SCM_RIGHTS不会把它变成helper；后续helperPID须来自实际Owner宣告，并与Client/Node自述PID、marker和operation关联，数字不授予kill/wait权限。

[C8f2](LINUX-NATIVE-STREAM.md)已接入独立opt-in真实原Session与双图案复制源码，精确新SHA Linux资格仍待取得；本阶段bda7838不提供这些证据。正常stop源码不替代格式拒绝、authority loss或servergone负向资格。生产frame IPC还需原父Ingress Ticket先reserve再发单credit并一直持有到原submit_rows；没有后补ticket或helper数字授权。manager/UI、Wayland、D01–D12设备验收与长期性能仍未完成。
