# LanVox 打包与发布

应用 ID 为 `com.ygvlive.lanvox`。当前发布目标为 Windows x64（NSIS EXE、MSI）、Android ARM64（签名 APK、AAB）和 Linux amd64 Docker Server。

Linux 桌面另有 Ubuntu 22.04 x64 测试与 `.deb` 构建检查，当前阶段与真实 runner 结果见 [LINUX.md](LINUX.md)。普通 CI 的 Linux 包仅作 workflow artifact；可复用 Release 检查不导出 Linux 分发包，诊断证据也不进入 Release 的 `lanvox-*` 资产收集。

## 自动化流程

- `.github/workflows/ci.yml`：main 提交、PR、手动运行时，执行两个 Rust 工作区的格式检查、测试和严格 Clippy，前端生产构建、打包脚本契约测试，以及 Docker 构建与实际 HTTP 预置房间检查。main 提交与 main 上手动运行还生成 Windows NSIS/MSI、使用现有正式签名 secrets 的 Android ARM64 APK/AAB，以及可导入的 Docker 镜像。三个平台独立运行，成功后各自上传 artifacts；PR 不接触签名 secrets 或生成分发包。
- `.github/workflows/release.yml`：推送 `v*` 标签后先执行相同质量检查，再构建 Windows 和 Android 包，校验 SHA-256，推送 GHCR 镜像并创建 GitHub Release **草稿**。草稿可审核后正式发布。
- 手动运行 Release 工作流需要输入与清单一致的版本标签；默认只上传 Actions artifacts。选中 `publish` 后才推送镜像和创建草稿。已有标签必须指向本次运行的提交，工作流拒绝覆盖正式发布的 Release。

打包 artifacts 保留 14 天。GitHub Release 草稿中附带安装包和两个平台各自的 `SHA256SUMS-*.txt`。Docker 地址为 `ghcr.io/yghfv/lanvox/server:<version>`；正式版本还生成主次版本标签。当前工作流只支持数字形式的 `major.minor.patch`，以兼容 Android 与 MSI 版本规则。

### 下载 main 自动构建

进入仓库 **Actions → CI → 对应提交的运行 → Artifacts**，按平台下载：

- `lanvox-windows-x64-<commit>`：EXE、MSI 和 SHA-256。
- `lanvox-android-arm64-<commit>`：APK、AAB 和 SHA-256，复用仓库中原有四项 Android 签名 secrets。不会创建或替换签名密钥；本地与 CI 正式包应使用同一密钥。可升级还要求 Android versionCode 满足系统规则，同版本提交不会自动递增产品版本。
- `lanvox-docker-linux-amd64-<commit>`：gzip 镜像、Compose 文件、EasyTier 启动脚本和镜像 SHA-256。解压 artifacts ZIP 后执行 `docker load -i lanvox-server-linux-amd64.tar.gz`，导入标签为 `lanvox-server:local`；同目录运行 `docker compose -f docker-compose.yml up -d --no-build`。启用 IPv4 媒体中继叠加 `docker-compose.relay.yml`；在 IPv6 发布中继 UDP 时叠加 `docker-compose.relay-ipv6.yml` 并配置 Docker bridge 的未占用 `/64`，HTTP 仍沿用基础监听。详见 [DOCKER-RELAY.md](DOCKER-RELAY.md)。EasyTier 组网中继使用独立 sidecar，按 [DOCKER-EASYTIER.md](DOCKER-EASYTIER.md) 配置集群 secret 后另行拉取固定镜像。

main 自动构建不创建 Release、标签或推送 GHCR。正式镜像发布使用上述 Release 工作流；Docker 镜像任务通过质量检查后即可构建，不再等待 Windows/Android 安装包。下载区域只显示已经成功上传的平台；仍在运行或失败的平台需要查看相应 job 日志。

手动 Release 的 `publish=false` 同样导出 `lanvox-docker-linux-amd64` artifact，导入后使用镜像内的 `ghcr.io/yghfv/lanvox/server:<version>` 标签；Compose 用户需把 `image` 改为该标签。main CI 的下载包仍使用上文的 `lanvox-server:local` 标签。

## 固定依赖与版本

Android SDK 初始化显式指定 `platform-tools`，不使用 `setup-android@v3` 默认的 `tools platform-tools`；旧 `tools` 已从 SDK 仓库移除，会导致准备环境阶段失败。平台 36、Build Tools 36.0.0 和 NDK 仍由后续步骤按版本安装。

使用 Rust 1.92.0、Node.js 22、`packageManager` 指定的 pnpm 10.28.0。根工作区和独立 Tauri 工作区的 `Cargo.lock` 均受版本管理，桌面端构建使用 `--locked`，Android 构建在导出产物前检查锁文件未发生改变。

发布前同步以下四处版本：根 `Cargo.toml` 的 `[workspace.package]`、`apps/desktop/package.json`、`apps/desktop/src-tauri/Cargo.toml`、`apps/desktop/src-tauri/tauri.conf.json`。修改 Rust 清单后更新两个锁文件并完成检查。

```powershell
node scripts/check-release.mjs v0.1.1
git tag v0.1.1
git push origin v0.1.1
```

`check-release.mjs` 校验四处版本、标签与应用 ID。Android versionCode 由 Tauri 根据版本生成；版本必须持续递增，Play Console 已使用过的 versionCode 不可复用。

## Windows 本地打包

需要 PowerShell 7、Rust MSVC、Visual Studio C++ Build Tools、CMake 3.16 或更新版本、Node.js、pnpm。CMake 需要位于当前构建进程的 PATH，用于静态编译随源码构建的 Opus。首次运行 Tauri bundler 会下载 WiX、NSIS 和 WebView2 引导程序，需要访问其下载地址。

```powershell
pnpm --dir apps/desktop install --frozen-lockfile
cargo fetch --locked --manifest-path apps/desktop/src-tauri/Cargo.toml
./scripts/build-windows.ps1 -CheckOnly
./scripts/build-windows.ps1
```

输出目录：`dist/releases/windows/`。安装包包含 EasyTier 2.0.3 的 `Packet.dll`，从 Cargo registry 原始依赖中定位，不要求用户另行安装 Npcap。自定义 Cargo vendor 可通过 `EASYTIER_WINDOWS_LIB_DIR` 指定包含 `Packet.lib`、`Packet.dll` 的目录。NSIS 安装程序支持简体中文和英文，MSI 默认英文，并在需要时安装 WebView2。

当前未配置 Windows Authenticode 代码签名证书；生成的 Windows 安装包未签名。Android 签名密钥不适用于 Windows 签名。

## Android 本地签名打包

需要 JDK 21 或更新版本，Android SDK Platform 36、Build Tools 36.0.0、NDK 28.2.13676358，以及 `aarch64-linux-android` Rust target。EasyTier 构建还需要主机 protobuf 工具，原生音频依赖需要 CMake 3.16 或更新版本并位于 PATH。SDK 安装的 CMake 可将对应 `cmake/<版本>/bin` 加入当前构建终端的 PATH。构建脚本为 Opus 设置与 CPAL 相同的 NDK、API 24 和共享 C++ 运行时，并在退出时恢复这些变量。详细说明见 [ANDROID.md](ANDROID.md)。

```powershell
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:JAVA_HOME = 'C:\Program Files\Android\Android Studio1\jbr'
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:JAVA_HOME\bin;$env:PATH"
rustup target add aarch64-linux-android
pnpm --dir apps/desktop install --frozen-lockfile
./scripts/build-android.ps1 -CheckOnly
./scripts/build-android.ps1
```

本机默认复用 `E:\MTool\Work\reamicro\signing\reamicro-release.jks` 和同目录的 `reamicro-release-secrets.txt`，不会修改原文件。可用 `-SigningDirectory` 覆盖目录。脚本从 secrets 文件读取 `REAMICRO_RELEASE_KEY_ALIAS`、`REAMICRO_RELEASE_STORE_PASSWORD`、`REAMICRO_RELEASE_KEY_PASSWORD`，不把密码写入 Gradle 配置或命令参数。

也可直接设置环境变量 `ANDROID_KEYSTORE_FILE`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS`、`ANDROID_KEY_PASSWORD`；CI 使用 `ANDROID_KEYSTORE_BASE64` 代替文件路径。

脚本在未初始化时生成 `gen/android`，随后运行 `scripts/prepare-android.mjs`，重复应用 SDK/NDK、签名配置与网络状态权限。该脚本检测到旧包名或已有自定义签名配置会报错，防止覆盖手工改造。生成工程仍不提交，任何新增原生定制应保存为可重复应用的代码或插件。

输出目录：`dist/releases/android/`。脚本会校验 APK 的包名、版本、ARM64 ABI、16 KB ZIP 对齐、APK/AAB 签名完整性，以及证书 SHA-256 与指定 keystore 一致，随后生成校验和。两个平台脚本都要求输出目录为空，避免混入旧版本；重新构建前请归档旧产物。Android 允许 Gradle 复用已验证的构建缓存。

APK 与 AAB 导出前还会运行 `scripts/verify-android-native.ps1`：检查每个原生库的 ARM64 架构、16 KB ELF LOAD 对齐、`DT_NEEDED` 依赖及强符号导入。依赖必须存在于包内或 NDK 的 Android API 24 公共系统库中。Oboe 使用 `cpal/oboe-shared-stdcxx`，主库必须声明并随包携带 `libc++_shared.so`；该运行时不能由手机系统提供。Android 链接同时启用 `--no-undefined`，在构建阶段拦截缺失符号。

构建脚本还会先执行 `scripts/test-android-native.ps1`，使用 NDK 编译最小 ELF 测试包，验证检查器能拒绝缺少运行时依赖声明、漏打包运行时、未解析强符号和 4 KB ELF 对齐，并接受正确的 APK/AAB 原生库布局。

可单独复查已有包（APK 和 AAB 均支持）：

```powershell
./scripts/verify-android-native.ps1 -Package dist/releases/android/LanVox-arm64-app-universal-release.apk -NdkDirectory "$env:ANDROID_HOME/ndk/28.2.13676358"
```

0.1.0 的 Android 包曾在 `System.loadLibrary` 阶段因 `__cxa_pure_virtual` 未解析而闪退，原因是 Oboe 的 C++ 运行时未完整链接和打包。0.1.1 改为共享 C++ 运行时并加入上述检查。原生库检查只覆盖静态依赖与符号名称，不替代设备动态加载、JNI 初始化和音频功能验收。

## GitHub Android Secrets

仓库 Actions 使用以下四个 Repository secrets：

| Secret | 内容 |
| --- | --- |
| `ANDROID_KEYSTORE_BASE64` | JKS 原始字节的 Base64 |
| `ANDROID_KEYSTORE_PASSWORD` | keystore 密码 |
| `ANDROID_KEY_ALIAS` | 签名条目别名 |
| `ANDROID_KEY_PASSWORD` | 私钥密码 |

密钥通过环境变量传给单个构建步骤，JKS 临时文件保存在忽略的 `.packaging/` 下，在成功和异常退出时清理。密码和密钥禁止写入日志、提交或 artifacts。GHCR 使用当前工作流的 `GITHUB_TOKEN`，不需要额外个人 token。

## Docker Server

```powershell
docker build -f deploy/Dockerfile -t lanvox-server:local .
docker compose -f deploy/docker-compose.yml up -d --build
docker exec lanvox-node lanvox-server healthcheck
```

Docker 使用根锁文件，仅构建 `lanvox-server`，镜像不包含桌面前端或 Android 密钥。现有 Compose 保留本地 build 模式；使用 GHCR 镜像时可通过自己的 Compose 覆盖 `image`，并使用 `--no-build` 启动。镜像提供 HTTP 控制平面，外部 EasyTier 中继、Tailscale 和 SFU 的配置边界见现有部署文档与 Compose 注释。

## 阶段 16 源码验证状态

2026-12-09 的本地集中门槛已完成：根工作区 456 项通过、3 项忽略；Video 分项 104 项通过、3 项忽略（已包含于根工作区，不重复相加）；Tauri 65 项通过、2 项忽略；前端生产构建和 113 项回归；无 Opus audio 48 项、core 111 项；两个工作区严格 Clippy，以及 Android ARM64 Rust check 均通过。自有 WARP 纹理 smoke 1 项通过，未调用 StartCapture，不是实际窗口捕获证明。

源码与必要日志正在归档至本地 ignored `.packaging/archives/20261209-strict-window-capture/`；仅普通推送通过审查的源码、测试与文档。新 SHA 的 CI 与分发 artifacts 仍待实际运行，不将当前源码写成已发布安装包。Stage15 的 Windows CI 曾因 fixed-tick 播放测试 fixture 失败，相关 fixture 本阶段已修复；原失败运行仍按失败记录，新提交须独立验证。

## 发布验收边界

自动构建和签名校验之外，正式发布前仍需要 Windows 安装/卸载、Android 签名安装/升级、实际联网与音频设备验收。Android 0.1.2 已实现麦克风运行时授权及前台 Service；打包通过仍不能替代权限、路由、系统栏和后台行为的真机验收。具体原生生命周期工作列在 [ANDROID.md](ANDROID.md)。


0.1.2 协议升级要求两端同时升级。桌面屏幕共享使用 OpenH264 软件编码，分辨率上限按 1080p / 1440p 实际传入，保留源宽高比且不放大小窗口，I420 最多裁去一个奇数边缘像素。例如 16:10 显示器在 1080p 上限下输出 1728×1080。60/120 FPS 是采集目标，不是所有 CPU 上的性能保证。界面移除尚未实现的 AV1 / HEVC 选择。显示器保留 DXGI Desktop Duplication / GDI 兼容采集与有界重试。阶段 16 当前源码将窗口改为严格 WGC CPU 读回；失败或关闭不自动回退桌面矩形，本地源码门槛已完成，新提交 CI 与真实窗口和设备验收仍待完成，不能把当前源码写成已发布安装包能力，见 [WINDOW-CAPTURE.md](WINDOW-CAPTURE.md)。此前版本的窗口路径按桌面可见内容裁剪，不能把新版严格源语义追溯到旧安装包。当前仍有 GPU 到 CPU 读回和软件编码，并非硬件编码或零拷贝。`LVH4` 是携带尺寸和时间戳的 H.264 Annex-B 封装，由 LanVox Screen 流分发；旧 `LVSC` 解码路径保留。接收端在调用原生解码器前检查 SPS 尺寸，帧丢失会经认证 QUIC 控制通道请求关键帧。WebView 预览使用 JPEG 压缩与约 30 Hz 拉取，与网络视频帧率分开。

`cargo run --release -p lanvox-video --example screen_benchmark` 在本机显示器上只读取并编码 120 帧，不保存或发送画面。测量包含采集与编码，不包含网络和 WebView 绘制，不能作为两端端到端 FPS。Windows 构建需要 NASM 才能启用 OpenH264 x64 SIMD；本地打包脚本缺少 NASM 时会明确报错，CI 也会安装。

媒体 UDP 与 EasyTier 本地桥接申请 1 MiB 接收缓冲（操作系统可限制实际大小），接收泵每 16 包让出执行机会，避免视频突发在默认较小的系统缓冲或内部队列中连续丢包。该调整保留有界队列和不可靠数据报语义，不能保证弱网零丢包；关键帧恢复仍负责重建视频参考。
