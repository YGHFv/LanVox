# Linux 原始票据与有界帧 IPC

更新：2026-12-12。C8g 源码已接入 opt-in `native-frame-fixture`，新精确 SHA 的 Linux 编译、严格 lint、C ABI 和实际帧门槛待 CI 验证。`production_approved:false`；Linux 产品系统屏幕发送继续禁用。

前置 C8f2 已在精确 `1c11838cf21deb69b907cce49b5f6f7e8732e266` 的 [CI 48773007001](https://github.com/YGHFv/LanVox/actions/runs/48773007001) 通过四平台与独立审计：两个完整 BGRx 图案、source/helper 实际 wait0、held Close、原 Session 清理和精确 Debian 包均通过。该结果不覆盖本切片。

## 原权限与像素路径

内部 factory 一次创建原 CaptureAuthority/raw source、Session admission 和一对非阻塞 SEQPACKET 端点。返回原 capturer、gate 与不可克隆 preparation，后续实际帧携带原 stamp；调用方不能传入或取出替代 authority、ingress、ticket、parent lease 或控制 socket。实际启动继续复用原 GTK parent、portal Session、FD import、child Owner 和 escrow。

父端按原 source generation 在 Slot 外申请实际 `LinuxRawBufferTicket`，再进入第二个 Slot 作用域，重新核对原 child Running、custody、authority、Shared 资源能力和 source 身份，才安装唯一 pending ticket 并发送 credit。发送失败时该 ticket 留在实际 bundle；不能从超时、EOF 或失败发送推断 helper 未读数据并提前释放。

helper 在原创建线程处理 PipeWire。没有 credit 时在 dequeue 前返回；每次真实 dequeue 消耗一次 credit，所有借用 buffer 分支均进入唯一 queue epilogue。原 SPA buffer 受检并复制到固定 owned 数组，指针不进入 IPC。固定 LVFP 控制记录 64 字节、像素记录 3136 字节，其中 BGRx 像素为 3072 字节。op/epoch、request/generation、INPUT node、32×24/stride128、保留位和全部像素都受检；不允许附带 FD、截断记录或额外记录。

父端仅在收到完整匹配帧后消耗原 ticket，调用原 `submit_rows` 完成 BGRx→RGBA。原入口在复制前后复核权限；实际 capturer 负责给出帧和原始采集时间。IPC 不传入替代时间戳。当前仅两次 credit、单 ticket、单 slot 和固定尺寸，尚未实现生产 resize 或任意图像流。

format/reserve 和失败通知在 Slot 外调用，第二次锁内复核原能力。同步 `submit_rows` 与 consumed ticket Drop 存在 Slot→raw 锁边，可能阻塞；此实现不提供严格非阻塞或墙钟上界保证。

## 实际退出与清理

两帧后先 quiesce INPUT，再由原 Python Popen owner 停止 source 并实际 wait0；随后 helper FinalStop。父端只有在原 child Owner 记录实际 spawned/reaped、Cause::Exited、exit0、无 kill/wait error 后才读取最终 Summary 与终结 EOF。最终 drain 仅验证终结事实，不恢复像素授权。

held portal Close 期间，原 parent、admission 和 custody 必须继续保留。Close 解除后原异步清理完成，才释放 parent/admission；runtime 丢失或 wait 不明确时，bundle 仍由原 custody/quarantine 保管。正常场景的证据不能替代 owner/runtime/ECHILD 故障矩阵。

## 集中资格入口

```sh
bash scripts/test-linux-owner-lifecycle.sh \
  --fd-import --portal-child --native-init --native-source --native-stream --owned-frames
```

runner 保留所有旧门槛，并记录 50 项精确源码身份。LVFP codec 7 项、原 socket/ticket 4 项和原 Shared probe 2 项分别在三个串行 fresh test 进程中执行，精确核对全名、数量、无 ignored/failed 和真实退出。两个 preparation 测试仍为 ignored，不计入这 13 项。

独立 `private_x11_parent_portal_owned_frames` 必须证明原 capturer 两个完整 RGBA 图案、原 stamp/单调时间、两次实际 ticket 提交、source/helper 真实 wait、held Close、原清理、库身份和控制 EOF。raw 场景与 owned 场景各自使用独立收据和证据目录，前者成功不授予后者资格。默认 GUI 与 Debian payload 不包含诊断 helper/config，GUI 不应直接链接 PipeWire。

提交前仅本地静态验证不能证明 Linux ABI 或真实 SPA 行为。新精确 CI 必须执行全部旧门槛和新增门槛，随后独立核验包；不得继承 `1c11838` 的结果。后续依次补 node mismatch、真实撤权/owner/runtime/ECHILD 和格式/断连矩阵，再推进 manager/UI、Wayland、设备 D01–D12 与长期性能验收。
