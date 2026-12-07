# LanVox Android 跨平台构建与打包指南

## 1. 范围与当前状态

LanVox 的 Tauri v2 外壳采用标准的桌面 / 移动端共用入口：

- `apps/desktop/src-tauri/src/lib.rs` 承载应用逻辑，`run()` 使用 `#[cfg_attr(mobile, tauri::mobile_entry_point)]`。
- 桌面 `main.rs` 调用 `lanvox_desktop_lib::run()`；Android 加载 `cdylib`，iOS 可使用 `staticlib`，Rust 测试使用 `rlib`。
- `tauri-build` 提供 `cfg(mobile)` / `cfg(desktop)`。新增菜单、托盘、桌面窗口操作时，应将对应代码和 import 放在 `#[cfg(not(mobile))]` 下；移动端原生集成使用 `#[cfg(mobile)]`，Android 专用实现使用 `#[cfg(target_os = "android")]`。保持 Tauri 默认运行时启用，不要为了移动端直接关闭 `wry`。
- `get_platform_info` 是无参数、无副作用的 Tauri command，返回 `os`、`arch`、`is_mobile`、`supports_tun_mode`。Android ARM64 示例为 `{"os":"android","arch":"aarch64","is_mobile":true,"supports_tun_mode":false}`。当前网络内核仅支持 No-TUN，因此桌面端也返回 `supports_tun_mode: false`；这不是操作系统理论能力或授权状态查询。
- 所有既有命令及 `RoomSnapshotDto` 字段保持原样。桌面窗口保留默认 `1480 × 940`，最小值调整为 `380 × 600`，可拖窄预览响应式界面；这不等于已经实现移动端 UI。

`lanvox-audio` 已接入 cpal 0.15.3，Android 使用 Oboe，ARM64 跨编译检查通过。当前尚未实现原生麦克风运行时授权或 Android 前台 Service，本指南第 5 节列出上线前必须补齐的原生集成。打包发布脚本、正式包名 `com.ygvlive.lanvox`、复用签名密钥及 GitHub Actions 配置以 [RELEASING.md](RELEASING.md) 为准；构建成功不能替代真机音频验收。

## 2. 为什么默认免 Root、免 VpnService

LanVox 只为自身的房间与媒体交换数据，不接管其他 App 的网络：

1. **EasyTier Userspace No-TUN**：当前适配器设置 `flags.no_tun = true`，通过用户态 datagram bridge 收发 overlay 数据，不创建系统虚拟网卡、不修改 Android 路由、不申请 VPN 授权。依赖启用的 EasyTier `tun` 编译 feature 是当前锁定版本的编译兼容要求，不代表运行时启用了 TUN。
2. **quinn QUIC**：媒体传输建立在应用自己的用户态 socket 抽象之上，不需要内核驱动或抓取全机流量。操作系统的 `INTERNET` 权限、实际 UDP 连通性仍然必需；QUIC 的加密传输不替代账户认证与房票校验。
3. **cpal / Oboe / AAudio（待接入）**：Android 的麦克风和播放设备可通过普通 App 的原生音频 API 使用，无需 Root 或 VPN。cpal 0.15.x 使用 Oboe；0.16.0 已改为直接使用 AAudio，不能假定所有版本都走 Oboe。接入时按选定版本检查 Android 后端、最低 API 与 NDK 要求，完成初始化、音频路由和实时线程处理，并按系统规则申请 `RECORD_AUDIO`。

因此默认语音路径不需要 `VpnService`、`BIND_VPN_SERVICE` 或 `su`。这不赋予 Android 系统内录、跨 App 抓包、游戏局域网代理或无限后台运行能力；这些是独立功能及授权议题。前台 Service 也不是 VPN。

## 3. 环境前置（Windows PowerShell）

以下命令从**仓库根目录**执行。桌面端仍需 Rust MSVC 工具链、Visual Studio C++ Build Tools 与 WebView2；Android 开发还需要：

- Node.js 22、pnpm 10.28.0，以及项目 `apps/desktop/pnpm-lock.yaml` 锁定的 Tauri v2 CLI。
- Android Studio 与其内置 JDK/JBR（JDK 21 或更新版本）。
- 在 Android Studio 的 **SDK Manager** 安装 Android SDK Platform、Platform-Tools、Build-Tools、Command-line Tools 和 **NDK (Side by side)**。使用与生成的 Gradle 工程 / Tauri CLI 兼容的 NDK，并安装对应 SDK Platform；不要凭本指南硬编码一个永久不变的“最新”版本。
- 接受 Android SDK licenses。使用真机时启用开发者选项和 USB 调试，确认 `adb devices` 显示为 `device` 而非 `unauthorized`；模拟器需安装匹配架构的系统镜像。

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:JAVA_HOME = "C:\Program Files\Android\Android Studio\jbr"
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"

# 在 SDK Manager 中确认实际安装版本，然后填入该目录名。
$ndkVersion = "28.2.13676358"
$env:NDK_HOME = "$env:ANDROID_HOME\ndk\$ndkVersion"
$env:PATH = "$env:JAVA_HOME\bin;$env:ANDROID_HOME\platform-tools;$env:ANDROID_HOME\cmdline-tools\latest\bin;$env:PATH"

rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
# Tauri 不指定 --target 时默认构建四种 ABI；全架构打包也需要此目标。
rustup target add i686-linux-android

java -version
adb devices
rustup target list --installed
sdkmanager --licenses
pnpm --dir apps/desktop install --frozen-lockfile
```

环境变量只在当前 PowerShell 会话生效；需要持久化时在 Windows 用户环境变量中设置，重开终端后验证。`JAVA_HOME` / SDK / NDK 如安装在其他目录，请使用真实路径。NDK 自带交叉编译器，不要用 Windows 的 MSVC 去链接 Android `.so`。第三方 Rust 依赖若调用 `protoc`、C/C++ 或 CMake，还需按构建日志安装相应的**主机工具**，不要把缺工具误判为 Tauri API 不兼容。

## 4. 初始化、调试与打包

### 4.1 初始化 Android 工程

```powershell
pnpm --dir apps/desktop tauri android init
```

生成的 Android Studio 工程位于 `apps/desktop/src-tauri/gen/android/`。本仓库默认忽略 `src-tauri/gen/`；裸初始化仅生成本地工程；正式构建请使用 scripts/build-android.ps1 自动应用签名与 SDK/NDK 配置。麦克风运行时授权和前台 Service 仍需独立实现。团队需要将后续 Kotlin、Manifest 和 Gradle 定制保存在受版本控制的移动插件 / 模板或可重放补丁中，并在 CI 初始化后应用，不能只改一个开发者的被忽略目录。

不要删除或覆盖已经定制的 `gen/android` 再随意重新初始化。修改 `identifier` 或库名后，需要同步原生工程中的包名 / native library 引用并重新验证。

### 4.2 调试构建

基本命令为：

```powershell
pnpm --dir apps/desktop tauri android dev
# 需要 Android Studio 调试时使用：
pnpm --dir apps/desktop tauri android dev --open
```

仓库已提供 `apps/desktop/src-tauri/tauri.android.conf.json`，Android 调试时让 Vite 监听 `0.0.0.0`。Windows 真机不能访问电脑自己的 `localhost`，需要由 Tauri 选择设备可达的开发机地址。

如果有多个网卡，可加 `--force-ip-prompt` 或 `--host <电脑局域网IP>` 选择手机可达的网卡；手机与电脑需在可互通网络，Windows 防火墙仅对可信开发网络放行 TCP 1420。不要将 Vite 开发服务暴露到公网。必要时检查 HMR 的设备可达地址；后续前端可按 Tauri 官方 Vite 示例使用 `TAURI_DEV_HOST`。

调试时通过 `adb logcat` 查看 Rust / Kotlin / 权限异常，通过 Chrome 的 `chrome://inspect` 检查 WebView 请求与 CSP。浏览器 `pnpm dev` 不具备原生 Tauri IPC，不能作为 `get_platform_info` 或原生麦克风的验收环境。

### 4.3 APK / AAB 构建

```powershell
# 完整 release APK（未指定 target 时构建全部默认 ABI）。
pnpm --dir apps/desktop tauri android build --apk

# 首次联调可缩小到现代 ARM64 真机，并使用 debug 签名。
pnpm --dir apps/desktop tauri android build --apk --debug --target aarch64

# Google Play 发布通常使用 AAB。
pnpm --dir apps/desktop tauri android build --aab
```

CLI 会执行配置中的 `pnpm build`，把前端静态产物打包进 App；release 不依赖开发电脑上的 Vite 服务。APK 查找 `apps/desktop/src-tauri/gen/android/app/build/outputs/apk/`，AAB 查找同级 `outputs/bundle/`，具体 flavor / ABI / 文件名以 CLI 和 Gradle 输出为准。`--split-per-abi` 可生成按架构拆分的产物。

正式签名发布使用仓库脚本，而非上述裸 CLI 命令：

```powershell
./scripts/build-android.ps1 -CheckOnly
./scripts/build-android.ps1
```

脚本默认复用 `E:\MTool\Work\reamicro\signing` 的 keystore，包名固定为 `com.ygvlive.lanvox`，生成 ARM64 APK 与 AAB 并验证包名、签名和证书。两类包还会检查原生库依赖、强符号导入与 16 KB ELF 对齐。Oboe 的 C++ 运行时使用 `cpal/oboe-shared-stdcxx`，必须随包携带 `libc++_shared.so`；漏打包会导致启动时 `UnsatisfiedLinkError`。CI 使用四项 `ANDROID_*` repository secrets。密码只经环境变量传递，生成工程不保存口令。完整依赖、产物目录和发布工作流见 [RELEASING.md](RELEASING.md)。

## 5. 生产上线必补的原生权限与前台 Service

### 5.1 Manifest 声明

初始化后检查最终合并的 Manifest，而不只是模板文件。通常修改入口是 `apps/desktop/src-tauri/gen/android/app/src/main/AndroidManifest.xml`；以下是**必须实现并合并的示意**，不表示当前仓库已有 `LanVoxAudioService` 类。

```xml
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <uses-permission android:name="android.permission.RECORD_AUDIO" />
    <uses-permission android:name="android.permission.INTERNET" />
    <uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MICROPHONE" />
    <!-- Android 13+ 通知体验需要单独处理授权，不是启动 FGS 的硬前提。 -->
    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />

    <application>
        <!-- 实现该 Service 类后再合并到现有 application，不要覆盖原有 Activity。 -->
        <service
            android:name=".LanVoxAudioService"
            android:exported="false"
            android:foregroundServiceType="microphone" />
    </application>
</manifest>
```

| 权限 | 用途与授权规则 |
| --- | --- |
| `RECORD_AUDIO` | 麦克风采集；需要运行时请求，处理拒绝、永久拒绝、系统隐私开关与授权撤销。Manifest 声明本身不够。 |
| `INTERNET` | HTTP / WebSocket / EasyTier / QUIC 的网络访问；普通权限，不弹运行时授权框。 |
| `ACCESS_NETWORK_STATE` | 观察连接与网络切换；普通权限。 |
| `FOREGROUND_SERVICE` | 启动前台服务的基础声明，不授予录音权限。 |
| `FOREGROUND_SERVICE_MICROPHONE` | 面向 Android 14+ 的麦克风前台服务类型权限；与 `microphone` service type、已获准的 `RECORD_AUDIO` 一起使用。 |

Android 13+ 应在合适时机请求 `POST_NOTIFICATIONS`，提供明确的房间状态与“退出房间”通知入口；用户拒绝通知时仍须遵守 FGS 的通知 / 系统任务管理显示规则，不能省略 `startForeground()`。

### 5.2 接入方案与生命周期

建议新增受版本管理的 Tauri Android 移动插件，由 Rust 移动模块调用 Kotlin 原生接口，不改动既有房间命令的参数 / 返回值：

1. Kotlin 插件继承 `app.tauri.plugin.Plugin`，使用 `@TauriPlugin` 注册麦克风 permission alias，通过 Tauri 的权限接口完成 check / request；原生业务入口使用 `@Command`。仅添加 Rust command 或 capability 不会自动弹出 Android 系统录音授权框。
2. 用户在**可见 Activity 内主动加入语音房间**时请求 `RECORD_AUDIO`。确认授权后，通过 `ContextCompat.startForegroundService()` 启动同进程 `LanVoxAudioService`。Service 创建通知 channel，并立即在系统规定时限内调用 `ServiceCompat.startForeground()`，传入合适的 microphone 类型与持续通知，再启动原生音频流。网络入房或录音启动失败也要撤销 Service，避免挂空通知。
3. Android 12+ 限制后台启动前台服务，Android 14+ 对麦克风等 while-in-use 权限还有额外检查。不要等 Activity 已退到后台才启动麦克风服务，也不要从开机广播或后台保活定时器偷偷开始录音。前台服务不是绕过权限、Doze 或厂商进程管理的万能保活手段。
4. Service 与 Tauri / Rust 引擎共用**同一进程**；不要声明独立 `android:process` 再假定能访问同一个 `Arc<LanVoxEngine>`。显式设计原生桥接与会话所有权，使 Activity 重建、切后台、旋转不重复创建 engine / 音频流；不要把引擎生命周期仅绑定到 WebView 可见性。
5. 退出房间、通知“挂断”、权限撤销、音频初始化失败时，幂等停止录音、释放 QUIC / overlay 资源，调用 `stopForeground()` 与 `stopSelf()`。处理音频焦点、来电、耳机 / 蓝牙切换、采样率变化及 Wi-Fi / 蜂窝切换。长时间仅播放而不录音的场景需另行评估 `mediaPlayback` 类型及对应权限，不能滥用麦克风服务。
6. 若实测确需 CPU / Wi-Fi 锁，按最小权限单独评估 `WAKE_LOCK` 等能力，严格配对 acquire / release；不要以“免 Root”为由默认申请所有后台或电池白名单权限。

cpal Android 后端上线前还需验证 Android 上下文初始化、实际录音数据与回放、实时回调不阻塞、设备路由与 AEC 策略。桌面进程内录 / 系统音频捕获不能直接迁移为 Android 功能。

## 6. 自建 Docker 协同服务器的网络边界

Tauri CSP 的 `connect-src` 已保留 `'self'`、`ipc:`、`http://ipc.localhost`，并允许 `http:` / `https:` / `ws:` / `wss:`，以支持用户自建的不同域名 / 端口。未放开 `script-src`、`object-src` 或远程页面的 Tauri IPC capability。

这只解除 **CSP 这一层**限制，不代表任意服务器请求都能成功：

- 生产服务优先使用 `https://` / `wss://` 和受信任证书，保留正常的证书校验；不使用全局 trust-all 或绕过 TLS 校验。
- WebView 的 `fetch` / WebSocket 仍受 CORS、混合内容与平台网络策略约束。服务端需允许 App 的实际 Origin，使用鉴权凭据时正确配置 CORS，不用泛化的 `*` 代替授权。
- Android 对明文 HTTP 有独立限制。局域网开发确需 HTTP 时，使用仅限调试 / 特定域名的 Network Security Config，并检查 WebView 混合内容限制；不要为所有生产域名全局打开 `usesCleartextTraffic`。CSP 中允许 `http:` 本身不会打开 Android 明文访问。
- 真机上的 `localhost` 是手机自己，不是电脑或 Docker 宿主机。使用设备可达的宿主机地址，发布容器端口并配置防火墙；QUIC / EasyTier 使用的 UDP 也要分别验证。

## 7. 验收与其他平台

Windows 回归命令：

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check
```

测试覆盖平台信息的序列化 / 编译目标、既有 `RoomSnapshotDto` 字段契约、窄屏最小尺寸与自建服务器 CSP 来源。Tauri 包有独立 `[workspace]`，避免嵌套 git worktree 被外层仓库误认为其工作区成员，不必修改根 `Cargo.toml`。

Android 上线至少补齐以下验收，不能用 Windows 单元测试替代：

- ARM64 真机及 x86_64 模拟器初始化、编译、安装、冷启动，检查 ABI / native library 加载和 `get_platform_info` 返回值。
- 麦克风允许 / 拒绝 / 撤销、首次入房、退出再加入、静音 / 耳聋切换，确认实际采音与播放，而不只是 UI 状态变化。
- Android 13+ 通知授权、Android 14+ microphone FGS、切后台 / 锁屏 / 恢复、通知挂断与资源释放。
- P2P 与自建服务器路径、真实 HTTPS / WSS 请求、Wi-Fi / 蜂窝切换、弱网与断网恢复。
- 签名 release 的安装 / 更新、权限合并结果、商店 target SDK、所支持 ABI 与 16 KB page-size 等发布要求。

iOS 共用本次库入口，但仍需 **macOS + Xcode** 执行 `tauri ios init` / `dev` / `build`，独立配置签名、`NSMicrophoneUsageDescription`、实际需要的后台音频能力及原生权限生命周期。Android Service 不适用于 iOS；本次改造不表示已完成 iOS 打包或真机验收。

## 官方参考

- Tauri 前置环境：`https://v2.tauri.app/start/prerequisites/`
- Tauri 项目结构与移动入口：`https://v2.tauri.app/start/project-structure/`
- Tauri 开发与移动端 dev server：`https://v2.tauri.app/develop/`
- Tauri Android 构建与分发：`https://v2.tauri.app/distribute/google-play/`
- Tauri Android 签名：`https://v2.tauri.app/distribute/sign/android/`
- Tauri Android 移动插件与权限：`https://v2.tauri.app/develop/plugins/develop-mobile/`
- Android 前台服务类型与权限：`https://developer.android.com/develop/background-work/services/fgs/service-types`
- cpal Android 后端版本说明：`https://docs.rs/crate/cpal/0.15.3`、`https://docs.rs/crate/cpal/0.16.0`
