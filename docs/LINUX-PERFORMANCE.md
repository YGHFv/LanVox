# Linux 进程 CPU / RSS 测量前置工具

`scripts/measure-linux-process.py` 是使用 Python 3 标准库的可选只读采样工具，采集显式指定的、已经运行的应用根 PID 及可验证后代。它不会启动应用、操作桌面、控制进程或修改系统配置。当前仅有合成 fixture 测试证据，**没有真实 Linux 桌面性能结果**。

这只是 [性能验收规则](DEVICE-ACCEPTANCE.md#性能测量规则) 的 CPU / RSS 前置工具。像素拷贝次数和字节量、IPC、颜色转换、编码、解码、队列、GPU 与物理呈现仍须各自测量；不能由进程 CPU 推断瓶颈或优化收益。

## 使用方法

在 Linux checkout 中，由测试人员确认应用根 PID 后执行。以下命令中的 `APP_PID` 应由测试人员设为该轮应用的实际根 PID；不要用系统服务或无关进程代替。

```bash
python3 -B scripts/measure-linux-process.py "$APP_PID" \
  --duration 60 --interval 1 \
  --output .packaging/measurements/linux-idle-unique-round.json
```

输出文件必须是本 checkout 的 `.packaging/measurements/` 下全新 `.json`，已有文件拒绝覆盖，目录不存在时仅创建该输出目录。输出位于 Git 忽略区，命令不自动安装 Python 或其它依赖。`--help` 可在其它平台查看，实际采样仅接受 Linux。

先记录 60 秒空闲场景，再以相同设备和固定场景记录 60 秒媒体运行。每轮使用不同输出名，并在验收记录中补充源码 SHA、工作区修改情况、OS/硬件、根 PID 的选择方法、原生/输出分辨率、FPS/码率、后端、接收人数和场景。报告的 schema 是工具输出格式版本；源码 SHA 另行记录。采样工具不读取这些业务设置。

最长单轮 3600 秒，间隔 0.1–60 秒，最多 10000 个样本；默认 30 秒、1 秒间隔、最多 256 个进程身份，可通过 `--max-processes` 调到 1–4096。扫描最多读取 65536 个数字 PID，每个 stat 最多 64 KiB，JSON 最多 32 MiB。它**不能完成 D12 的连续 4 小时门槛**；相邻短记录也不能冒充连续长期验收。

## 数值口径

| 字段 / 行为 | 解释 |
| --- | --- |
| `cpu_percent` | 每个 `(pid, start_ticks)` 的 `utime + stime` 增量，除以该进程两次实际读取之间的单调时间与系统 ticks/s；100% 表示一个逻辑核，允许超过 100% |
| `observed_seconds` / `cpu_interval_seconds` | 相对本轮起点的实际读取时刻和 CPU 分母，便于复核；不把全扫描起点当成每个进程的读取时刻 |
| `cpu_percent_observed` | 可计算的单进程 CPU 求和，各进程窗口并非原子同步；仅为近似汇总，必须同时查看 `cpu_aggregate_quality` 和 coverage |
| `rss_bytes` / `rss_sum_bytes` | `/proc/PID/stat` 的 RSS 页数乘系统页大小；汇总会重复计算共享页，不是 PSS 或唯一物理内存，也不是应用堆分配量 |
| `scan_span_seconds` / `scanned_pid_count` | 整轮扫描和验证耗时、扫描 PID 数；全主机 stat 扫描本身有观察开销，应与不开采样的同场景对照 |
| `partial` / `null` | 新进程、退出、读取间隙、身份变化、验证失败、达到容量限制或窗口无效均保守标记；未知 CPU 不填零 |
| `completion` | 正常到期、根进程退出/不可读/复用或采样/输出限额等终止事实；不是性能达标结论 |

首个样本没有 CPU 基线。进程读取恢复后重新建立基线，不能跨未知间隙计算 CPU。扫描跨度达到或超过采样间隔时，汇总 CPU 为 `null` 并标记 partial；仍可保留有各自有效分母的单进程结果。绝对调度会跳过已错过的采样槽，不用连续突发扫描补点。

每轮验证根进程原始身份；根退出、无法读取或 PID 复用即结束。后代通过当前验证完整的祖先链纳入，包含可证明的 WebKit 子进程，不根据进程名称猜测。已经观察的精确身份在 reparent 后继续归属，短暂读取失败保留有界身份记录；尚未证明归属的进程不会仅因与旧子进程同名或 PID 相同而加入。短命且在两次扫描之间退出的进程可能完全漏采。

报告不保存命令行、环境变量、可执行路径、进程名称、账户和应用内容；包含 PID、父 PID 与启动 ticks 等本轮关联字段。工具为解析 stat 必须读取其内容，但不把其中 comm 名称写入报告。不读取 maps、smaps、网络或媒体数据。

## 验证与限制

```bash
python3 -B scripts/test-measure-linux-process.py
```

18 项合成测试覆盖 stat 字段和括号、CPU 分母、完整祖先链、PID 复用、重设父进程、暂时读取失败、容量上限、扫描耗时及输出路径/覆盖保护。测试仅使用临时伪 `/proc`，不操作真实应用。Linux CI 执行同一合成测试；CI 通过只能说明工具回归，不能填入真实桌面测量值。

该工具不测 PSS、cgroup 配额、机器总 CPU、电量、温度、显存或上述媒体阶段成本。全系统扫描不是进程树的原子快照，动态进程和权限限制会降低覆盖率。选择优化前应先补齐缺失阶段的实际计时/字节/队列数据，并记录观察开销；原有延迟、音画漂移、长期内存与多人观看指标继续待设备验收。
