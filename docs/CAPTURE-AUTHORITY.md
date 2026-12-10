# 原始采集来源的同步撤权

C8b 为共享视频库增加不可重新开启的 `CaptureAuthority`，把外部采集所有者的撤权状态绑定到原始 `SourceIdentity`。源码和测试已集成，本地 Windows 上的视频库测试通过；Linux、Android 和下一精确 SHA 的完整 CI 尚待验证。现有产品调用仍使用原构造入口；后续 C8c 已在内部 GTK/portal 联合会话接入同一绑定，尚待其自己的 Linux CI 验证，产品发送仍未启用。

## 一次绑定与原始身份

`CaptureAuthority::pair()` 返回可克隆的撤权句柄和唯一的 `CaptureAuthorityBinding`。句柄只能查询或 `invalidate()`，没有重置、裸原子访问或重新创建 binding 的接口。binding 不可克隆，只能消费一次：

- `CaptureGate::new_with_authority(binding)` 将同一 authority 安装到原始 source，早于任何 epoch 或 stamp。
- `prepare_linux_raw_capture_with_authority(options, binding)` 使用同一构造路径；无效参数会丢弃尚未消费的 binding，关闭原 authority。
- 丢弃未使用的 binding 同样关闭 authority。丢弃一个普通句柄副本不会撤权；实际生命周期所有者仍需显式撤销或独立的 Drop 守卫。

原 `CaptureGate::new()` 与 `prepare_linux_raw_capture()` 保留不带外部 authority 的行为。新旧来源仍通过 source/epoch 指针身份区分，不能用相同尺寸、窗口名称或 IPC operation/epoch 数字替代原始授权。新的 pair 属于新操作，旧 actor 只能关闭其持有的旧 authority。

## 撤权与清理分别完成

`invalidate()` 只进行单向原子写入，不获取状态锁、不调用 observer、不等待资源清理。原有 stamp 查询、resize、raw format、reserve、复制前后票据校验、sample 消费和编码后发布检查均读取同一原始 source。撤权后不能通过 resize、重试或替换 slot 恢复有效 stamp。构造或检查与撤权并发时，返回值可能已经过期；后续每个授权检查仍读取同一单向状态。

`terminal_reason()` 在外部 authority 已关闭而结构化原因尚未发布时保守返回 `OwnerFailed`。该返回值不锁存首因、不触发通知；后续显式 close 仍记录原有合同下的首个原因，并执行清理。原 gate close 在获取状态锁和调用 observer 之前关闭绑定的 authority，保留现有 observer 重入与 panic 完成处理。

原子撤权不会立即释放已经分配的像素、清空待消费 slot、关闭 portal 或回收原生进程。后续 poll、显式 close 或实际 capturer Drop 负责原有资源清理；已取得的 sample 字节仍可能存在，但其 stamp 无效。撤权状态不是 join 回执。

## 验证范围

新增十项实际路径测试覆盖唯一绑定、不同来源隔离、原子撤权不等待 gate 锁或调用 observer、原因后续发布、构造失败、format/reserve/resize 拒绝、复制前后精确 ticket accounting、held sample、待消费 slot、实际编码成功后的 packet/preview 拒绝和 capturer Drop。另有两项编译失败文档测试检查 binding 不可克隆与重复消费。编码撤权测试明确检查真实 codec 成功、类型正确且负载非空，再触发撤权，避免编码错误被 stamp 拒绝掩盖。

本地视频库完整测试为 **152 passed / 0 failed / 3 ignored**，另有 **2 doctests passed**；强化编码断言后的精确用例 **1 passed / 0 failed**。随后根工作区完整回归通过（core **149 passed**、video **152 passed / 3 ignored** 和两项 doctest），视频库 all-target/all-feature 严格 clippy 通过。忽略的设备用例不算真机通过。Windows 上通过 `cfg(test)` 执行的 Linux raw 逻辑也不代表 GTK、portal 或 PipeWire 原生验收。

## C8c 桌面接入（已集成，Linux 待验）

内部 `OwnedPortalSession::begin_authorized` 在原 parent dispatch 前创建唯一 pair，将不可克隆 binding 交给原 raw source，session 从实际 ParentLease 取得同一 handle，再传入 portal actor。原独立入口仍使用无外部绑定行为。构造失败、原 GTK revoke/release、portal revoke/cancel/cleanup 和 owned remote FD 丢弃均先关闭 authority，再等待各自状态锁、通知或释放已持有资源。

安全的 `AuthorityFuture` 使用 `Pin<Box<F>>`，显式 Drop 在 work 与尾部 completion sender 析构前撤权。worker 和 reaper 各自持有 wrapper；session Owner 在 spawn 外预构造且首字段为撤权守卫，portal Owner 的 Drop 覆盖自身资源。普通 completion 不是 join，实际 JoinHandle 仍是回执依据；runtime 销毁或 sender 丢失不能记为清理成功。wrapper 不承诺在任意 future 内部 panic 的所有局部析构前撤权，原生产 owner 仍有自己的守卫边界。

共同 token 不携带原因。session 使用原 parent 的 `original_failure`/`original_invalidated` 与原 portal 状态决定原因；共同 token 关闭本身只返回不锁存的保守失败，避免 portal 尚未发布具体原因时被误报成父窗口失效。单独丢弃 binding 会撤销采集授权，但不会发出清理通知；不能据此声称资源已立即回收。

原六组 GTK/private-bus 案例新增真实 raw ingress 的预先领取票据：unmap 后、首次 await/pump/status/cancel 前必须拒绝；Closed/换主在原 actor 处理或真实清理回执后验证，仍保留原 join、原父窗口释放及 socket EOF。合成 raw 字节不算原生采集帧。

本地使用实际源码和真实核心 authority 执行 helper/retainer **11 passed / 0 failed**；抽取实际 parent control/dispatcher/lease 的 **23 项纯测试通过**，同一探针另含两项守卫测试，共 **25 passed / 0 failed**。未替换 GTK/Tauri 为假实现，探针也未编译这些原生部分。

精确 `2022e68` 的 [CI 48622916122](https://github.com/YGHFv/LanVox/actions/runs/48622916122) 已完成四个 job：Linux root core **150 passed**、legacy core **139 passed**、video **136 passed**，C8b authority **10 项测试与 2 项编译失败 doctest**、C8a FD import **10 项实际测试**均通过；Tauri 普通测试 **160 passed / 6 ignored**。Linux strict Tauri Clippy 随后因 `linux_fd_import.rs` 内部 Linux cfg 与父模块 cfg 重复而失败，vault10、C2/C3/C4、联合六案例、C5 和 `.deb` 均未执行。Windows、Android、Docker job 成功。工作树已移除该重复内部属性，保留父模块 Linux cfg；该最小修复和 C8c 仍需在下一精确 SHA 重新验证，不能把本轮 Tauri 普通测试当作联合原生门槛。

本切片提供逐次授权检查，不构成与网络写入的全局原子事务。当前桌面传输在取得 `LocalStreamLease` 后还会等待发送，不能据此保证撤权后零数据包，也不能撤回已交付给传输的字节。原生 worker、进程回收、Wayland、D01–D12 与长期性能仍需独立完成。
