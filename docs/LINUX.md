# Linux 桌面构建基线（Stage24A）

新增独立 Ubuntu 22.04 x64 CI 与 `scripts/build-linux.sh`，用于实际测试、链接及 `.deb` 包检查。首轮真实 runner 结果待记录；本机 Windows、Android 和 Docker server 的成功不能作为 Linux 桌面证据。当前不声明 Stage24A 已完成或已有验证成功的 `.deb`。

Stage24A 先建立真实 Ubuntu 22.04 x64 Tauri 检查与 Debian 打包基线。Stage24B 原生 Secret Service 凭据库、Stage24C XDG ScreenCast/PipeWire 发送各自独立实施；本阶段不把这些设计当成已支持功能。

## 源码能力与设备边界

共享 Rust、Tauri/React 与软件编解码代码可以用于 Linux 构建，但当前平台能力仍有明确缺口：

| 范围 | 当前源码事实与待验证项 |
| --- | --- |
| 观看 | 共用软件 H.264 接收与 JPEG IPC/Canvas 存在；Linux GTK/WebKit 启动和实际观看尚无本阶段运行证据，不是 GPU 零拷贝或硬解 |
| 语音 | CPAL 0.15.3 的 Linux 路径依赖 ALSA；原生录音、播放、路由、权限和设备生命周期仍需真实桌面验收，不是已实现的 PipeWire 原生后端 |
| 屏幕发送 | Linux 原生 source 枚举与捕获尚未接入；不显示伪造 LIVE、不使用 Android JNI 或 Windows HWND 代替 portal |
| 账户记忆 | Linux 系统凭据库尚未接入，保持内存会话；普通偏好可使用现有窗口/配置路径，不把明文缓存当凭据库回退 |
| 平台操作 | Windows 全局 PTT、只读 HUD、GDI 子窗口、进程 loopback 不能作为 Linux 实现；macOS/iOS 工具链与客户端独立推进 |
| AEC | Stage22B 可选软件 AEC 已接线；真实设备仍 Unaligned／保真旁路，不从 Linux 构建成功推定声学配对 |

## 构建环境

第一条桌面构建链固定 **Ubuntu 22.04 x86_64**，Rust **1.92.0**、Node.js **22**、pnpm **10.28.0**，使用仓库锁文件。选择较旧 glibc 基线避免用 Ubuntu 24.04 产物冒充 22.04 兼容包；这不意味着已支持所有 Debian/Ubuntu 版本、ARM64、RPM 或 AppImage。

EasyTier 的 proto3 optional 字段需要 `protoc` 3.15 或更新版本；CI 固定 29.3，与 Windows lane 一致。Ubuntu 22.04 自带编译器版本不足，不能仅安装 `protobuf-compiler` 就认为工具链完整；标准 `timestamp.proto` 导入由 `libprotobuf-dev` 提供，并在 CI 和脚本中预检。

以下为 CI/维护者需要预先准备的包清单。配套脚本不会安装软件、下载 SDK 或工具、修改系统网络或启动服务。本机 Windows 不执行这些依赖安装：

```text
build-essential pkg-config cmake ninja-build nasm protobuf-compiler libprotobuf-dev
libwebkit2gtk-4.1-dev libgtk-3-dev libasound2-dev libssl-dev
libxdo-dev libayatana-appindicator3-dev librsvg2-dev
patchelf xdg-utils file binutils dpkg-dev
```

CI 额外安装 `xvfb`、`xauth`、`dbus-x11`，为 Tauri 测试提供独立显示和会话 bus。Stage24A 不为未来 portal 或 keyring 提前安装、启动 PipeWire/Secret Service daemon。OpenH264 需要 NASM，原生 Opus 需要 CMake，EasyTier 构建需要主机 `protoc`；缺工具应报错，不能偷偷降低实现或绕开检查。

依赖安装由 CI 的明确步骤或维护者环境准备负责，前端使用 `pnpm --dir apps/desktop install --frozen-lockfile`。构建依赖可能从已有 Cargo/pnpm 配置解析或下载包；`--locked`/`--frozen-lockfile` 保证锁定解析，不等于离线构建。脚本不执行工具安装，也不执行 pnpm install；完全离线资格需要另有完整缓存证据。

## 集中质量门槛

主控在同一 Linux host 内串行执行 Rust 检查和构建，Cargo jobs=2，关闭增量与 dev/test debug 符号，使用一个 checkout 内 target。低于 4 GiB 可用内存或 20 GiB 空闲磁盘时不启动重型构建。

推荐集中顺序如下；这些命令是待执行门槛，不是通过记录：

```bash
export CARGO_TARGET_DIR="$PWD/.packaging/build-target"
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
node scripts/check-release.mjs
node --test scripts/prepare-android.test.mjs
cargo fmt --all -- --check
cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check
cargo test --workspace --locked -- --test-threads=1
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test -p lanvox-audio --no-default-features --locked -- --test-threads=1
cargo test -p lanvox-core --no-default-features --locked -- --test-threads=1
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked -- --test-threads=1
cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets --locked -- -D warnings
bash scripts/build-linux.sh --check-only
bash scripts/build-linux.sh
```

前端产品能力回归至少包含 Linux 不支持捕获/持久凭据时的准确显示，以及既有接收界面。Tauri `beforeBuildCommand` 执行一次生产 `pnpm build`，打包脚本不重复执行它。Rust 命令都显式 `--locked`，前端预安装用 `--frozen-lockfile`；构建脚本还在成功和失败退出时核对根 Cargo.lock、Tauri Cargo.lock 与 pnpm-lock.yaml，变化即失败，保留实际差异，不自动还原源码。

普通 unit tests 使用 `devices=None` 等无设备 fixture。若真实 GTK 测试需要 display，应明确用自有 `xvfb-run`/`dbus-run-session` 隔离；不能向开发者正在使用的 display、bus、keyring 或音频设备试探。没有专用受控退出入口前，脚本不自动启动 App，也不通过杀死任意 LanVox 进程伪造 launch smoke。

## Debian 包和本地输出

脚本显式调用 Tauri `--target x86_64-unknown-linux-gnu --bundles deb -- --locked`，只接受该轮新生成的单个包，不隐式构建 AppImage/RPM。输出为 Git 忽略的 `dist/releases/linux/`；目录非空就拒绝覆盖，需主控先归档先前产物。构建缓存固定 `.packaging/build-target`，检查文本证据保留在 `.packaging/linux-build/gate-*`，解包 payload 在退出时经精确路径复核后清理，避免保存第二份可再生成程序；路径必须解析在当前 checkout 内，不删除项目根、外部目录或用户配置。

打包后检查：

- `dpkg-deb --info/--contents` 成功，Package 属于 LanVox 的命名范围、Version 与当前配置一致、Architecture 为 `amd64`。
- 显式加入 Ubuntu22.04 的 `libasound2` runtime dependency，并要求控制信息含 GTK3/WebKitGTK4.1 runtime dependencies；首次真实包必须核对 Tauri 自动依赖生成行为，不能只因 configure 成功认为依赖完整。
- 解包存在应用 ELF、desktop entry 和对应图标，desktop Name/Exec 与应用一致；`file` 确认 x86_64 ELF，`readelf` 保存 header 与 NEEDED，`ldd` 只用于本 checkout 刚构建的受信任应用并拒绝 `not found`。
- 所有门槛通过后才复制包到 dist，写 metadata 与 SHA-256 校验清单并实际回读校验；不安装该包，不向仓库提交二进制，不打标签或发布 Release。

Tauri product 名称与 Cargo binary 名称不同。当前脚本允许 `lan-vox`、`lanvox`、`lanvox-desktop` 三个明确的 Debian Package 名称，但要求 payload `usr/bin/lanvox-desktop` 与 desktop entry 指向一致。**首个真实 Ubuntu runner 必须记录实际 Package/desktop/icon 名称，并根据实证收紧命名检查**；草稿语法通过不能证明这些初始假设符合打包器实际结果。标识 `com.ygvlive.lanvox` 由现有版本/标识 contract 检查核对，不假装 Debian control 天然具有 Tauri app-id 字段。

## 验收记录与后续工作

Stage24A 完成条件是新源码精确 SHA 的真实 Linux 桌面 job 通过，并归档平台版本、两工作区门槛、frontend、deb control/payload/ELF/依赖和 SHA 证据。Windows/Android/Docker 继续运行各自门槛，Docker server job 不能替代 Linux desktop job。失败日志保留，不能把未执行、忽略或草稿静态检查计为 Linux 编译通过。

后续 headless launch 使用隔离 XDG_CONFIG_HOME/CACHE_HOME/DATA_HOME、自有 display/bus 和受控退出机制；它只证明 GTK/WebKit 启动，不证明真实 Wayland、portal 授权、麦克风/扬声器、双端音视频、功耗、长期性能或多发行版兼容。Linux vault 与 portal capture 各自实施并验证后，再更新能力描述。
