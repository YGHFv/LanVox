# 原始采集来源的同步撤权

C8b 为共享视频库增加不可重新开启的 `CaptureAuthority`，把外部采集所有者的撤权状态绑定到原始 `SourceIdentity`。源码和测试已集成，本地 Windows 上的视频库测试通过；Linux、Android 和下一精确 SHA 的完整 CI 尚待验证。现有产品调用仍使用原构造入口，GTK/portal 尚未接入此绑定，Linux 系统屏幕发送继续禁用。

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

## 后续接入

桌面 supervisor 必须在原 parent dispatch 和 portal spawn 之前创建并绑定同一 authority；构造失败、实际 GTK 失效、portal Closed/OwnerChanged 和 actor 终止须在锁、通知及 completion sender 关闭之前撤权。首次 poll 前的取消也必须由在 spawn 外创建的守卫覆盖。这些桌面接入和真实联合 fixture 仍待实施。

本切片提供逐次授权检查，不构成与网络写入的全局原子事务。当前桌面传输在取得 `LocalStreamLease` 后还会等待发送，不能据此保证撤权后零数据包，也不能撤回已交付给传输的字节。原生 worker、进程回收、Wayland、D01–D12 与长期性能仍需独立完成。
