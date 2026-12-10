# Linux PipeWire 原生 FD 诊断

当前状态：C5 CI-only 诊断已在精确 `e87edf0` 实际完成 C11 严格编译、四个独立原生案例与子进程回收；原“尚未编译或执行”的初始状态已被该证据替代。精确 `9f124a7` 的四 job 与 `.deb` 独立审核已通过，C5 四案例、实际加载库前后身份、三份源码哈希及子进程回收均重新核验；详情见[实施台账](IMPLEMENTATION-PLAN.md)。诊断始终 `production_approved:false`，不接入产品 UI、Rust FFI、真实 portal、daemon 或设备。

[C7c 联合会话](LINUX-PORTAL-SESSION.md) 在 `54ca0c5` 因重复注册匿名 GTK Application 失败；共享 Application 修复已在 `123478e` 的实际联合原生门槛通过，六个完成标记及进程回收均核验。同轮 C5 独立诊断通过；Linux 根/legacy 另有测试失败，因此无新 Debian 包。C7c 持有 portal FD，不创建 PipeWire stream。Linux 系统屏幕发送仍禁用。

## 目的与所有权边界

`pw_context_connect_fd` 的 NULL 返回不能普遍解释为“已接管”或“仍由调用者持有”。已审 Ubuntu `0.3.48-1ubuntu3.2` 源码在早期 `core_new` 失败及旧 support.loop 注册失败时保留传入 FD；新版 upstream `9ffdf0a6bca29ac82500a3b9546107f9a7dcb3dc` 的早期失败仍保留，但后期 support.loop 失败会关闭。因此不能统一在 NULL 后 close，也不能用整数是否有效、errno 或版本字符串推断归属。

本诊断对每个案例启动短命 C 子进程，用自有非阻塞 AF_UNIX socketpair 调用真实原生库。NULL 后子进程不再读写、探测、关闭或回收归属不明的整数；父进程在子进程仍存活时观察 peer EOF，随后命令退出并 reap，由 OS 回收该进程剩余资源。诊断结果不控制任何猜测所有权的 close 分支。

成功返回后的 disconnect 和 native error 使用实际库清理路径。此时测试的是原生资源生命周期，不是已完成服务器握手或获取屏幕像素。

## 源码与运行门槛

源码在 `scripts/pipewire-qualification/`：

- `native-diagnostic.c`：仅使用公开 PipeWire/SPA API，四个独立诊断案例。
- `client-diagnostic.conf`：只加载 native protocol 模块，明确 `core.daemon=false`、`support.dbus=false`，无 objects/exec/devices/streams。
- `run-diagnostic.py`：Python 标准库 supervisor，串行编译与运行、超时、子进程回收和证据记录；所有文本文件与文本子进程输出显式使用 UTF-8。

脚本仅允许 Linux、`CI=true` 和显式 `--linux-ci-tools-ready` 同时满足时运行，并要求已具备 git、cc、pkg-config、readelf、dpkg-query 及发行版 PipeWire 开发/运行库。脚本不安装依赖。

运行前由脚本确定实际 Git 根目录并核验 LanVox workspace 标记；若存在 `GITHUB_WORKSPACE`，必须与该根目录一致。`.packaging` 必须属于该 checkout、已被 Git 忽略且不能重定向到其他目录；输出必须解析为 `.packaging` 内一个尚不存在的新目录。固定锁 `.packaging/pipewire-qualification.lock` 用于同 checkout 非阻塞串行互斥，避免在源码目录产生锁文件。输出经过检查才 mkdir，已有目录不覆盖。主控仍负责避免其他构建争用资源窗口。

编译前要求可用内存至少 4 GiB、输出磁盘可用空间至少 20 GiB；同时检查 host MemAvailable 与常见 cgroup 内存限制。门槛不足直接失败，不降低标准。编译使用 `cc -std=c11 -O1 -g -Wall -Wextra -Werror` 和发行库 pkg-config flags，不增加 Rust 依赖。

在明确具备工具的 Linux CI 中，命令为：

```sh
python3 -B scripts/pipewire-qualification/run-diagnostic.py \
  --linux-ci-tools-ready \
  --output "$GITHUB_WORKSPACE/.packaging/pipewire-qualification/ci-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT"
```

这是 CI 操作门槛，不是对未知库的生产批准。不要在本机安装依赖或绕过资源门槛来取得结果。

## 四个实际原生案例

| 案例 | 原生路径 | 判定边界 |
| --- | --- | --- |
| early | 显式不存在的 protocol，要求实际 NULL/ENOTSUP | 子进程存活时记录 EOF 或 `no_eof_in_350ms`，不回收整数 |
| late | 同一个默认 main loop 先以 close=false 注册同一 socket，再由 connect_fd 实际触发 epoll ADD/EEXIST | 要求 NULL/EEXIST；原注册不 dispatch，不在模糊归属后通过旧整数销毁注册 |
| success | 实际 nonNULL 返回，再由父进程命令 `pw_core_disconnect` | context、loop 和子进程仍存活时必须看到 peer EOF |
| halfclose | nonNULL 后，父进程仅关闭 peer 写半边；子进程 dispatch main loop | 必须得到真实 native error 事件及 peer 读端 EOF，之后才显式 disconnect |

固定 precall marker 证明 socket 通路在调用前可用，内容不输出。父进程立即关闭 child endpoint 的副本，避免自己持有副本掩盖 EOF；peer 读端保持打开，最多丢弃读取 1 MiB 协议数据。写半关闭本身不会导致同一 socket 读端 EOF。

主循环只在 halfclose 的成功返回屏障后 enter/iterate，单 owner dispatch。context 可以具有库自身的 data-loop 线程，但本切片不创建流或设备。native callback 只设置标记，通知和清理在 iterate 返回后进行。父进程每案例 9 秒观测预算、子进程独立 12 秒 alarm、native error 等待 2.5 秒；正常退出等待 2 秒，finally 只终止自己的 Popen child 并限时 reap。超时就是失败，不是释放证明。

`no_eof_in_350ms` 仅表示该窗口未观察到 EOF，不能证明无限期存活。旧版与新版 NULL 语义均可能完成该诊断；结果始终含 `production_approved:false`。这不是 Rust OwnedFd guard 的测试，也未覆盖每个分配失败、FD 重用、所有 OOM 分支或真实服务端握手。

## 配置与实际加载库证据

child 使用环境白名单和独立 HOME/XDG 配置/runtime 目录，不继承外部 PIPEWIRE/SPA/LD_* 配置或 activation socket。配置通过临时目录内的绝对 `PIPEWIRE_CONFIG_NAME` 指定，临时目录没有相邻 `.conf.d`。

固定旧源码中，`src/pipewire/conf.c` 的 `get_config_path` 先处理绝对路径，`get_config_dir` 对绝对 `.conf.d` 的成功或失败立即返回；`pw_conf_load_conf` 在其结果 <=0 时停止，因此该路径不会继续搜索系统/user drop-ins。该结论针对已审版本，不能假定任意未知库保持相同行为。

child 不只检查属性 marker：还用公开 `pw_context_for_each_global`、`pw_global_is_type`、`pw_global_get_object`、`pw_impl_module_get_info` 枚举已注册 Module，要求恰好一个 `libpipewire-module-protocol-native`。父进程记录实际 `/proc/<owned-child>/maps` 中所有 PipeWire/SPA 映射及要求的 native/support/core 库。

每个案例调用前后记录 canonical path、映射 device/inode、SHA256、ELF build ID 与 dpkg ownership；对打开的文件句柄在 hash 前后 fstat，并核对 path metadata，重读相关 maps，变化或 deleted/unowned 映射直接失败。此检查缩小路径替换竞争窗口，但不冻结文件或进程，也不是敌对宿主机上的密码学证明。CI 中应保持库稳定，并将实际 binary package 与对应 source/patches 进一步绑定；版本号、build ID 或诊断成功均不能单独批准生产适配。

源码参考：

- [旧 core.c](https://github.com/PipeWire/pipewire/blob/6c4d3a51583f823b789b0de2df1e36d6c2f8dff8/src/pipewire/core.c)
- [旧绝对配置搜索](https://github.com/PipeWire/pipewire/blob/6c4d3a51583f823b789b0de2df1e36d6c2f8dff8/src/pipewire/conf.c)
- [新版 support.loop 错误关闭路径](https://github.com/PipeWire/pipewire/blob/9ffdf0a6bca29ac82500a3b9546107f9a7dcb3dc/spa/plugins/support/loop.c)

## CI 门槛与归档

Linux apt 增量只有 `libpipewire-0.3-dev`、`libspa-0.2-dev`、`libpipewire-0.3-modules`、`libspa-0.2-modules`，继续 `--no-install-recommends`；不加入 `pipewire` daemon/service 包，不启动服务。实际依赖解析仍以该次 Ubuntu 安装 receipt 为准。

独立诊断步骤位于既有 vault/C2/C4/C3 步骤之后、Debian 打包之前，条件为 `!cancelled()` 且 Tauri strict lint 成功。已有 vault 十次、C2 私有总线、C3 私有 Xvfb、C4 remote FD 门槛与条件保持不变。诊断失败使 Linux job 失败并通过打包步骤的默认 `success()` 阻止 `.deb`；不使用 `continue-on-error`。

本地证据包含完整 compiler argv、源码/config/executable hash、编译可执行文件、OS/kernel/architecture、发行包/source 版本、CI SHA/run/attempt、调用前后库身份、有限事件、失败阶段与子进程 reap 状态。每个案例最多保存 32 KiB stderr，观测输出超过 1 MiB 则失败。stdout 仅有限状态事件，不打印 raw fd、协议内容或本地库路径。

CI artifact 只选择 manifest、compiler.log、每案例 stderr.log 和现有 linux-logs；**不上传原生诊断 exe**，也不把 `.packaging` 当源码推送。stderr 可能包含 native 诊断详情，归档到对应 CI evidence 而不复制到普通状态输出。临时配置目录完成后删除；本地 executable 仅用于该次证据复核。

精确 `e87edf0` 的 [CI48604355602](https://github.com/YGHFv/LanVox/actions/runs/48604355602) 已完成 Ubuntu C11 严格编译及四案例诊断，四个子进程均回收。early `NULL/ENOTSUP(95)` 和 late `NULL/EEXIST(17)` 都只是在 350ms 窗口内未见 EOF；success 显式 disconnect 后观察 EOF，halfclose 观察 native error 及显式 disconnect 前 EOF。每例前后加载库身份一致，实际 binary/source package 对应 `pipewire 0.3.48-1ubuntu3.2`。apt 本次事务安装相关库/dev/modules，没有安装 daemon 包；不据此判断 runner 原有进程。

该历史 `e87edf0` 的 Linux job 和精确 `.deb` 通过审计，但 Windows 因独立 PTT 测试失败，详见[实施台账](IMPLEMENTATION-PLAN.md)。诊断继续标记 `production_approved:false`，上述有界观测不能给任意 NULL 路径赋予生产所有权契约。窄旧版所有权适配、有明确契约的上游修复或进程隔离方案仍需单独选择、实现和验证。C4 socketpair 测试、C5 诊断完成和产品 CaptureReady 仍是不同门槛。
