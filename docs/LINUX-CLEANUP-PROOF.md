# Linux 原生命周期清理证明

本片为内部资格路径补齐原清理事实，未开放 Linux 产品系统屏幕发送。`ProductionOperation::original_cleanup_status(&self)` 只读取自己仍保留的原 Session/Child 观察；调用方不能传入复制收据、operation 数字或成功布尔值要求确认。

| 状态 | 含义 |
| --- | --- |
| Pending | 原 retained 清理尚未返回 |
| OriginalLifecycleComplete | 同一原 operation 的 Session/Child 生命周期证据闭合 |
| Unconfirmed | 原工作失败、阶段/身份冲突、清理不能确认或等待隔离等 |

`OriginalLifecycleComplete` 不确认媒体工作已经结束。未来 manager 必须另外等待同一编码线程、同一发送任务和当前 publication/lease 的实际退休，再允许下一次分享。窗口关闭、room_changed、发送 fence 失效、线程退出标签或 telemetry 都不能单独代替这些事实。

原清理已返回但 custody 尚未 Completed 时仍为 Unconfirmed，不能把局部完成提升为生命周期完成。

原 portal Owner 在现有唯一 raw-call 引擎上记录有界 journal：三个 Request、四个 mutator、每个 Request 最多两个 Close 和一个 Session Close。记录保留原路径、专用 client、固定 portal owner 和发送 serial 等元数据，不保留 FD、图像或完整 Message，不新增接收任务或等待引擎。

Request 必须有原成功方法返回，以及原有效终结 Response 或在方法返回后发出的原成功 Close。Close 必须是成功 Unit 返回、空 body、零 FD。历史 Request 的重复/矛盾 Response 仍会使证明失败。Session Close 需要在所有实际 mutator/Request 终结后发出；发出时的因果条件与序号均被保留，之后迟到的 Response 无法倒补条件。

真正没有 dispatch 的回滚，或真实 Create Response 1/2 且没有 session_handle/后继请求，可以按原协议的 no-grant 分支闭合。Error、UnknownObject、超时、连接断开、仅观察到 Session.Closed 都不自动证明资源已关闭。原有四个清理布尔值保留其历史含义，新增事实不是把全部布尔值变为 true。

Session 在原资源取得/转移点记录阶段，并用原 reservation 的同一 Arc 身份绑定最终清理结果。Child 分类读取原返回点的 disposition、原 Owner wait/finalizer 和 custody；未知、运行时失效和实际等待隔离保持 Unconfirmed。原 cancel、child.finished、custody.wait/try_take、bundle.cleanup 顺序和唯一清理所有权保持不变。

资格用例在原 private-bus/GTK 流程中检查未 dispatch、真实 no-grant、正常清理、迟到方法/响应、Close 错误/超时、历史重复、runtime loss 和 quarantine。三个已有 production 正例及 control-disconnect 用例还要求同一仍持有的原 operation 自读其生命周期完成。源码断言不算运行通过；每次变更都需要重建、安装精确源码并收集新 CI 证据。

本地主控仅取得七个实际原模块及真实 lanvox-video 依赖的 Linux 库严格 Clippy，另有组合源码 Windows 严格 Clippy。Linux 库检查不包含 cfg(test)、GTK、Session/Child、完整应用或原生运行。完整 Linux 目标、安装与运行结果应以对应精确提交的 CI 和审计记录为准。
