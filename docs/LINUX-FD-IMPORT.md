# Linux 私有单 FD 导入层（C8a）

## 当前进展（2026-12-11）：bda7838 四平台/source 八项/精确包闭合；C8f2 待新 SHA

精确 `bda783841311c7ffc5241560da3633e7cd8469e4` 的 [CI 48748483781](https://github.com/YGHFv/LanVox/actions/runs/48748483781) 四 job 全部成功，无失败或跳过步骤。全部旧门槛、vault 十次、pure control1、native-init 两场景及35项源码哈希均独立核验；source 八项实际有序场景取得精确收据、wait0/74、EOF、运行目录清理和稳定库身份。source stop计数全0，只资格启动/控制，不是帧交付。

精确0.1.3/amd64 Debian只读审计通过：13,370,998字节、21项payload无fixture，默认GUI17项直接动态依赖无PipeWire；source server/helper有PipeWire，feature test无。Debian SHA256 `d9f5b96f045f09b29dd7abbed1203538d10a4a7ceb1ff35c4f0822a2c56d3a28`；未安装或启动。证据 `.packaging/validation/bda7838/AUDIT.md`，本地包归档 `.packaging/archives/20261211-stage24c8f1-linux-bda7838/`。

新切片 [C8f2原Session真实流复制](LINUX-NATIVE-STREAM.md) 已接入opt-in源码：保留原authority/Session/FD import/escrow/实际Owner wait，核对原PortalStream.node，关联实际Client/INPUT与Link，helper验证两个完整固定BGRx图案。正常停止先quiesce，server实际wait0后才helper最终清理，并验证held Close期间parent/准入保留及原async cleanup。额外LVSC/LVSB严格协议复用唯一固定记录传输，终结双端halfclose/EOF，不承载像素。43份源码哈希、全部旧门槛及新精确SHA Linux编译/strict lint/真实流资格/四job/新包仍须取得，不能继承bda7838。

本切片只实现正常linked-two-patterns场景；原node不匹配、authority-after-first-frame、真实unsupported format/layout和servergone负向资格仍待追加。Linux系统屏幕发送继续禁用；生产frame IPC/原Ingress准入、manager/UI、Wayland、D01–D12真机与长期性能未完成。下文历次“当前”段保留为历史。

当前资格状态见 [项目路线图](PROJECT-ROADMAP.md)。C8a 已随精确 152900b 通过 Linux 测试和严格 lint；以下 2022e68 记录保留为历史。新增 opt-in 受信继承适配见 [C8d2a](LINUX-CHILD-IMPORT.md)，尚待新 SHA Linux 资格。

本切片仅为 Linux 私有 IPC 导入原语。精确 `2022e68` 的 Linux CI 已编译并执行下述十项实际测试，均显式通过；整轮之后的严格 Tauri Clippy 因本文件多余的内部 Linux cfg 与父模块条件重复而失败。该内部属性已在下一工作树切片中删除，父模块条件保留，完整 lint 和原生门槛仍待新精确 SHA 验证。Linux 系统屏幕发送继续禁用。

内部工厂创建匿名 AF_UNIX/SOCK_SEQPACKET、CLOEXEC、非阻塞 socketpair。两个不可克隆端点各只能消费一次，默认构建不开放继承 FD、原始 socket、选项修改或复制接口。仅 fd-import-fixture 显式特性增加私有受信 Stdio/fd0 诊断入口，仍不接受任意外部 socket。固定 32 字节记录包含魔数、版本、类型、非零 operation/epoch 和保留位；这些字段只做关联校验，不能替代原 parent/portal 授权。

发送消费一个 OwnedFd，仅尝试一次。成功仅证明内核已排队记录和描述符引用；失败（包括 EAGAIN/EINTR）是本操作终止，不自动重试。返回时本地发送端与原 FD 均释放。未读的排队引用由接收或接收端关闭释放，中止交接的调用方仍须释放配对接收端。

接收使用固定记录及控制缓冲区和八个栈上 OwnedFd 槽。先接管并排空全部已交付描述符，超出槽位立即释放，再判定截断、可见非 rights 控制消息、完整记录、精确单 FD 和实际 CLOEXEC。所有拒绝路径释放收到的资源与端点。成功结果持有唯一 OwnedFd；不转换裸整数、不调用 PipeWire，也不代表 CaptureReady。

rustix1.1.6 会过滤其不认识的控制消息类型。因此本合同仅适用于工厂创建、无选项扩展的私有 socketpair；不能直接推广成任意继承 socket 的通用恶意消息解析器。PASSCRED 只在测试内开启，以验证实际可见 SCM_CREDENTIALS 的拒绝及 FD 释放。

十项 Rust 测试覆盖真实 socket 能力双向字节交换、CLOEXEC/EOF、operation/epoch/头部错误、零/多/截断 rights、PASSCRED、无记录 EOF、负载截断、未读队列释放、关闭及空队列失败、实际队列满 EAGAIN。所有测试调用同一生产实现；测试中有界注入接口不向产品开放。CI 日志逐项确认十项均实际执行并通过。

集成仅为桌面 Linux 目标增加精确 rustix1.1.6/net，桌面锁增加现有版本的依赖边；根锁不变。fresh-exec helper、打包、父死亡约束、保留的 spawn/wait owner、ACK/超时、原生库 FD 所有权及有界帧传输均留给后续切片。
