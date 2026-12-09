# LanVox Android 跨平台构建与打包指南

## 1. 范围与当前状态

LanVox 的 Tauri v2 外壳采用标准的桌面 / 移动端共用入口：

- `apps/desktop/src-tauri/src/lib.rs` 承载应用逻辑，`run()` 使用 `#[cfg_attr(mobile, tauri::mobile_entry_point)]`。
- 桌面 `main.rs` 调用 `lanvox_desktop_lib::run()`；Android 加载 `cdylib`，iOS 可使用 `staticlib`，Rust 测试使用 `rlib`。
- `tauri-build` 提供 `cfg(mobile)` / `cfg(desktop)`。新增菜单、托盘、桌面窗口操作时，应将对应代码和 import 放在 `#[cfg(not(mobile))]` 下；移动端原生集成使用 `#[cfg(mobile)]`，Android 专用实现使用 `#[cfg(target_os = "android")]`。保持 Tauri 默认运行时启用，不要为了移动端直接关闭 `wry`。
- `get_platform_info` 是无参数、无副作用的 Tauri command，返回 `os`、`arch`、`is_mobile`、`supports_tun_mode`。Android ARM64 示例为 `{"os":"android","arch":"aarch64","is_mobile":true,"supports_tun_mode":false}`。当前网络内核仅支持 No-TUN，因此桌面端也返回 `supports_tun_mode: false`；这不是操作系统理论能力或授权状态查询。
- 桌面主窗口首次启动按当前显示器工作区最大化，后续恢复窗口尺寸、位置与最大化状态；`1480 × 940` 是配置中的初始几何值，最小值为 `380 × 600`。桌面窗口状态插件不在 Android 加载，Android 配置保持主 WebView 可见启动。移动端使用响应式页面和原生安全边距，不能把桌面窗口几何验证当作手机布局验收。

`lanvox-audio` 已接入 cpal 0.15.3，Android 使用 Oboe；此前阶段完成过 ARM64 跨编译检查，本轮验证记录见第 7.1 节。0.1.2 已通过受版本控制的 Kotlin 插件实现录音授权、同进程麦克风前台服务和通信音频路由；第 5 节说明实现与真机验收边界。打包发布脚本、正式包名 `com.ygvlive.lanvox`、复用签名密钥及 GitHub Actions 配置以 [RELEASING.md](RELEASING.md) 为准；构建成功不能替代真机音频验收。

## 2. 为什么默认免 Root、免 VpnService

LanVox 只为自身的房间与媒体交换数据，不接管其他 App 的网络：

1. **EasyTier Userspace No-TUN**：当前适配器设置 `flags.no_tun = true`，通过用户态 datagram bridge 收发 overlay 数据，不创建系统虚拟网卡、不修改 Android 路由、不申请 VPN 授权。依赖启用的 EasyTier `tun` 编译 feature 是当前锁定版本的编译兼容要求，不代表运行时启用了 TUN。
2. **quinn QUIC**：媒体传输建立在应用自己的用户态 socket 抽象之上，不需要内核驱动或抓取全机流量。操作系统的 `INTERNET` 权限、实际 UDP 连通性仍然必需；QUIC 的加密传输不替代账户认证与房票校验。
3. **cpal / Oboe**：Android 的麦克风和播放设备可通过普通 App 的原生音频 API 使用，无需 Root 或 VPN。cpal 0.15.x 使用 Oboe；0.16.0 已改为直接使用 AAudio，不能假定所有版本都走 Oboe。接入时按选定版本检查 Android 后端、最低 API 与 NDK 要求，完成初始化、音频路由和实时线程处理，并按系统规则申请 `RECORD_AUDIO`。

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

生成的 Android Studio 工程位于 `apps/desktop/src-tauri/gen/android/`。本仓库默认忽略 `src-tauri/gen/`；裸初始化仅生成本地工程；正式构建请使用 scripts/build-android.ps1 自动应用签名与 SDK/NDK 配置。`scripts/prepare-android.mjs` 每次构建都会重放 `src-tauri/android/` 中的 Kotlin 插件、Activity 与服务、权限声明以及由桌面图标生成的 Android 图标。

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

## 5. 原生权限与前台 Service

### 5.1 Manifest 声明

初始化后检查最终合并的 Manifest，而不只是模板文件。通常修改入口是 `apps/desktop/src-tauri/gen/android/app/src/main/AndroidManifest.xml`；以下列出所需声明；当前仓库的类位于 `src-tauri/android/LanVoxAudioService.kt`，由构建脚本合并。

```xml
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <uses-permission android:name="android.permission.RECORD_AUDIO" />
    <uses-permission android:name="android.permission.INTERNET" />
    <uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MICROPHONE" />
    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PROJECTION" />
    <!-- Android 13+ 通知体验需要单独处理授权，不是启动 FGS 的硬前提。 -->
    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />

    <application>
        <!-- 实现该 Service 类后再合并到现有 application，不要覆盖原有 Activity。 -->
        <service
            android:name=".LanVoxAudioService"
            android:exported="false"
            android:foregroundServiceType="microphone" />
        <service
            android:name=".LanVoxProjectionService"
            android:exported="false"
            android:stopWithTask="true"
            android:foregroundServiceType="mediaProjection" />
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
| `FOREGROUND_SERVICE_MEDIA_PROJECTION` | 面向 Android 14+ 的屏幕共享前台服务类型权限；与 `mediaProjection` service type 和当次系统 MediaProjection 授权一起使用，不授予麦克风或系统声音权限。 |

Android 13+ 应在合适时机请求 `POST_NOTIFICATIONS`，提供明确的房间状态与“退出房间”通知入口；用户拒绝通知时仍须遵守 FGS 的通知 / 系统任务管理显示规则，不能省略 `startForeground()`。

### 5.2 接入方案与生命周期

当前通过 `lanvox-native` 移动插件桥接 Rust 与 Kotlin。语音使用核心生成的房间代次和操作许可、单 worker 原生协调、按操作精确停止及永久撤权门禁；焦点丢失、通知停止、Activity/Service 销毁后不自动恢复录音。详细状态、权限等待边界和验证范围见 [ANDROID-VOICE-LIFECYCLE.md](ANDROID-VOICE-LIFECYCLE.md)。以下仍是设备验收要求，不能仅凭构建通过认定全部设备行为已验证：

1. Kotlin 插件继承 `app.tauri.plugin.Plugin`，使用 `@TauriPlugin` 注册麦克风 permission alias，通过 Tauri 的权限接口完成 check / request；原生业务入口使用 `@Command`。仅添加 Rust command 或 capability 不会自动弹出 Android 系统录音授权框。
2. 用户在**可见 Activity 内主动加入语音房间**时请求 `RECORD_AUDIO`。确认授权后，通过 `ContextCompat.startForegroundService()` 启动同进程 `LanVoxAudioService`。Service 创建通知 channel，并立即在系统规定时限内调用 `startForeground()`，传入合适的 microphone 类型与持续通知；实际 ready 确认后才请求核心媒体启动。网络入房或录音启动失败也要撤销对应操作，避免挂空通知。
3. Android 12+ 限制后台启动前台服务，Android 14+ 对麦克风等 while-in-use 权限还有额外检查。不要等 Activity 已退到后台才启动麦克风服务，也不要从开机广播或后台保活定时器偷偷开始录音。前台服务不是绕过权限、Doze 或厂商进程管理的万能保活手段。
4. Service 与 Tauri / Rust 引擎共用**同一进程**；不要声明独立 `android:process` 再假定能访问同一个 `Arc<LanVoxEngine>`。显式设计原生桥接与会话所有权，使 Activity 重建、切后台、旋转不重复创建 engine / 音频流；不要把引擎生命周期仅绑定到 WebView 可见性。
5. 退出房间、通知“挂断”、权限撤销、音频初始化失败时，幂等停止录音、释放 QUIC / overlay 资源，调用 `stopForeground()` 与 `stopSelf()`。处理音频焦点、来电、耳机 / 蓝牙切换、采样率变化及 Wi-Fi / 蜂窝切换。长时间仅播放而不录音的场景需另行评估 `mediaPlayback` 类型及对应权限，不能滥用麦克风服务。
6. 若实测确需 CPU / Wi-Fi 锁，按最小权限单独评估 `WAKE_LOCK` 等能力，严格配对 acquire / release；不要以“免 Root”为由默认申请所有后台或电池白名单权限。

cpal Android 后端上线前还需验证 Android 上下文初始化、实际录音数据与回放、实时回调不阻塞、设备路由与 AEC 策略。桌面进程内录 / 系统音频捕获不能直接迁移为 Android 功能。

### 5.3 Android MediaProjection 屏幕共享

Android 屏幕发送使用独立的 [ANDROID-PROJECTION.md](ANDROID-PROJECTION.md) 路径：用户在可见 Activity 中主动授权 MediaProjection，前台服务和单一 owner 线程管理 VirtualDisplay/ImageReader；Rust manager 绑定当前 room/voice 身份、原始 operation 和发送撤权 root。ImageReader 图像经过严格 stride/容量检查后，以有界 RGBA ingress 进入现有软件 H.264/QUIC 媒体路径。共享不会自动申请麦克风、启动语音或采集系统声音。

状态中的采集 `active` 需要当前原始身份、真实 preview 和 capture telemetry，首个 IDR 的 `publication=committed` 单独报告；停止、系统撤销、Activity/Service 销毁、房间或 voice 重建会先撤销原始发送许可，Java owner/picker/service 与 Rust worker 均确认清理后才允许重新开始。旋转和尺寸变化退休旧 generation，等待实际新帧和关键帧，不重新使用旧 ticket。当前实现是 CPU RGBA 和软件编码，不是 GPU 零拷贝、HDR 或硬件编码。Android 系统授权、受保护内容、OEM 后台策略、旋转/锁屏、功耗、跨设备 QUIC 与真实帧率仍需真机验收；编译、合成帧和 IPC mock 不替代设备证据。

## 6. 自建 Docker 协同服务器的网络边界

Tauri CSP 的 `connect-src` 已保留 `'self'`、`ipc:`、`http://ipc.localhost`，并允许 `http:` / `https:` / `ws:` / `wss:`，以支持用户自建的不同域名 / 端口。未放开 `script-src`、`object-src` 或远程页面的 Tauri IPC capability。

这只解除 **CSP 这一层**限制，不代表任意服务器请求都能成功：

- 生产服务优先使用 `https://` / `wss://` 和受信任证书，保留正常的证书校验；不使用全局 trust-all 或绕过 TLS 校验。
- WebView 的 `fetch` / WebSocket 仍受 CORS、混合内容与平台网络策略约束。服务端需允许 App 的实际 Origin，使用鉴权凭据时正确配置 CORS，不用泛化的 `*` 代替授权。
- Android 对明文 HTTP 有独立限制。局域网开发确需 HTTP 时，使用仅限调试 / 特定域名的 Network Security Config，并检查 WebView 混合内容限制；不要为所有生产域名全局打开 `usesCleartextTraffic`。CSP 中允许 `http:` 本身不会打开 Android 明文访问。
- 真机上的 `localhost` 是手机自己，不是电脑或 Docker 宿主机。使用设备可达的宿主机地址，发布容器端口并配置防火墙；QUIC / EasyTier 使用的 UDP 也要分别验证。

### 6.1 IPv6 探测、监听提示与网络变化

早期 0.1.2 的 Android IPv6 探测由读取 proc 文件改为原生接口枚举，以避开普通应用不能访问 `/proc/net/if_inet6` 的限制。本轮进一步采用 **Android 默认网络的 `LinkProperties` 作为新鲜权威快照**，避免把同时存在、但并非应用默认出站网络的蜂窝或 IMS 地址当成当前可用路径。

- Kotlin 的 `probeIpv6` 只读取 `ConnectivityManager.activeNetwork`，不遍历 `allNetworks`。取回 `LinkProperties` 后再次确认默认网络没有切换；中途变化或属性不可读时返回错误。
- 仅候选 IPv6 地址进入 Rust；先排除 loopback、link-local，以及带 `IFA_F_OPTIMISTIC`、`IFA_F_DADFAILED`、`IFA_F_DEPRECATED`、`IFA_F_TENTATIVE` 标志的地址。Rust 再按公网 GUA 规则排除 ULA、特殊用途和文档地址，规范化、去重，最多保留 8 个。
- 插件在应用 Ready 后每 5 秒监测一次，单次调用限时 2 秒；退出时取消任务。平台快照有效期为 15 秒，后台挂起后不会永久沿用旧值。这是周期监测，不承诺在 Wi-Fi / 蜂窝切换的瞬间完成恢复。
- **成功的空快照是有效结果**：无默认网络或默认网络没有公网 IPv6 时，记录空值，不能用其他接口的蜂窝 / IMS 地址覆盖。查询异常与超时则清除平台快照，向引擎日志写入去重 warning，并回退原生接口枚举；未初始化或快照超过 15 秒也回退原生枚举。回退枚举可能包含多个接口，因此错误回退不代表已经确认默认路由可达。
- 所用 `activeNetwork` API 始于 Android API 23，`LinkProperties`、`LinkAddress.flags` 和上述地址标志常量在 API 21 已可用，满足当前 minSdk 24；`ACCESS_NETWORK_STATE` 仍须出现在最终 Manifest 中。

本机拥有公网 IPv6 只说明存在地址，不证明监听端口能被远端拨通。EasyTier 的公网提示只从实际 IPv6 TCP / UDP 监听地址与非零端口生成，不能由 IPv4 wildcard 推断 IPv6 监听；LAN 提示可包含私有 IPv4 与 ULA，link-local 地址不跨设备写入邀请码。配置节点、公网 IPv6、LAN 三组候选公平合并，总量限制为 24，避免多虚拟网卡候选挤掉公网候选。LAN 枚举仍可能纳入虚拟 VPN 接口，尚不是完整的路由可达性排序。

创建者会在监听 endpoint 变化、主动探测、IPv6 辅助开关变化及周期重新探测后更新本地房票与 URI，移除已过期的自动生成地址，保留房间 ID、主密钥和显式配置节点。加入者的本机网络变化不会把远端创建者的房票改写为自己的地址。已经复制出去的邀请码不会自动更新；地址变化后应重新获取创建者当前邀请码。

### 6.2 房间通告与有界拨号

应用入房后使用 UDP 19444 每 750 ms 重发昵称，以及可用的 QUIC 指纹和 UDP 19443 媒体地址。通告由房间 PSK 的 HMAC 校验，匹配当前组网 peer ID 与源 IP，允许 30 秒时钟误差；拒绝未经认证的指纹。没有录音权限时仍可同步昵称。

媒体拨号独立于通告接收：同时最多 4 个拨号，单次握手限时 5 秒，失败使用 750 ms 至 30 秒的指数退避。拨号等待不持有整个房间 session 锁；退出房间会使旧拨号失效。音频初始化失败时保留通告、记录错误并退避重试，不把麦克风问题显示为组网成功后的永久静默状态。

通告每轮读取最新 endpoint，改变 IPv6 端口时保留 scope ID；已认证媒体地址或本地 endpoint 变化会触发媒体会话重建。这些措施改善已发现节点的恢复，不保证底层 overlay 在所有移动网络切换中自动重连。弱网、高延迟、运营商入站限制、路由器和主机防火墙仍需两端实测。

### 6.3 当前可用模式与观看边界

- **EasyTier** 是当前 Android 可使用的内嵌组网路径，可与 Docker 的账户、常驻房及辅助服务共存。
- **Docker 媒体使用 LVSF v2 认证 packet relay**：阶段 5 已接通客户端间 pinned QUIC，阶段 7 增加双栈 Cookie 探测回退。本机 IPv4/IPv6 双 engine 音视频已验证；必须由已配置 v2 的服务器预置房票，不能把 HTTP 登录或中继端点配置当作已连接媒体。Android ARM64 编译通过，Android 真机、跨运营商及正式容器部署仍待验收；它不是终止媒体加密的 codec SFU。详见 [DOCKER-RELAY.md](DOCKER-RELAY.md)。
- **Android 尚未集成 Tailscale tsnet helper 的打包与启动**。现有适配器需要真实可达的本地 helper IPC，缺失时返回错误；桌面 sidecar 的实现或回环测试不代表 Android 已具备此模式。
- **全屏观看依次尝试 native → 浏览器 Fullscreen API → CSS 应用内沉浸布局**。Android WebView 拒绝原生或浏览器全屏时仍可使用 CSS 观看；CSS 沉浸布局不保证隐藏系统栏、启用画中画或绕过系统后台限制。桌面独立置顶窗口也不等于 Android 系统小窗。双击、退出控制、系统返回、屏幕旋转与后台恢复仍须逐设备验证。

Activity 使用透明系统栏与原生 WindowInsets，WebView 将安全边距传到 CSS，抽屉背景延伸到系统栏下；深浅主题同步系统栏图标颜色。实际系统栏和安全边距效果由设备系统、WebView 及导航模式共同决定。

## 7. 验收与其他平台

Windows 回归命令：

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check
```

测试覆盖平台信息的序列化 / 编译目标、既有 `RoomSnapshotDto` 字段契约、窄屏最小尺寸与自建服务器 CSP 来源。Tauri 包有独立 `[workspace]`，避免嵌套 git worktree 被外层仓库误认为其工作区成员，不必修改根 `Cargo.toml`。

### 7.1 本轮验证记录的边界

本轮对连接手机仅进行只读日志和 connectivity 检查，没有安装、升级、启动或操作手机上的 LanVox。只读信息确认手机默认网络为 Wi-Fi，wlan0 存在公网 IPv6；其他蜂窝 / IMS 接口同时存在地址，这正是默认网络筛选需要避免的误判。该信息不能证明新版 App 的手机与电脑已成功组网或交换音视频。

Kotlin 编译、Android Rust 检查、桌面及根工作区回归由主线程集中执行，具体命令、通过状态和失败边界写入本轮 [实施与验证计划](IMPLEMENTATION-PLAN.md) 及本地归档；本节不预先宣称编译通过、已产出安装包或已完成真机联通。历史上观察到的六分钟发现延迟没有通过真机复测锁定唯一根因，不能仅因增加候选或通过单元测试就宣称已经消除。

## 官方参考

- Tauri 前置环境：`https://v2.tauri.app/start/prerequisites/`
- Tauri 项目结构与移动入口：`https://v2.tauri.app/start/project-structure/`
- Tauri 开发与移动端 dev server：`https://v2.tauri.app/develop/`
- Tauri Android 构建与分发：`https://v2.tauri.app/distribute/google-play/`
- Tauri Android 签名：`https://v2.tauri.app/distribute/sign/android/`
- Tauri Android 移动插件与权限：`https://v2.tauri.app/develop/plugins/develop-mobile/`
- Android 前台服务类型与权限：`https://developer.android.com/develop/background-work/services/fgs/service-types`
- cpal Android 后端版本说明：`https://docs.rs/crate/cpal/0.15.3`、`https://docs.rs/crate/cpal/0.16.0`

## 真机验收边界

Android 上线至少补齐以下验收，不能用 Windows 测试、Kotlin / Rust 编译或只读设备信息替代：

- ARM64 真机及 x86_64 模拟器初始化、编译、安装、升级、冷启动，检查 ABI / native library 加载、JNI 初始化及 `get_platform_info` 返回值。
- 麦克风允许 / 拒绝 / 永久拒绝 / 撤销、系统录音隐私开关、首次入房与退出再加入、静音 / 耳聋 / PTT 切换，确认真实采音与播放。共用核心已接通认证 mute / deafen / 共享状态和视频代门禁，但未完成 Android 真机状态与音视频验收；不能把本机控制或共用库回环测试写成手机验证完成。
- Android 13+ 通知授权、Android 14+ microphone FGS、切后台 / 锁屏 / 恢复、通知挂断、来电与焦点丢失、耳机 / 蓝牙路由切换及资源释放。
- 手机与电脑均为 IPv6、IPv4-only、双栈、同 LAN 与跨网络的两端联通，分别检查真实监听、直连 / 中继、房票候选和已认证媒体；覆盖防火墙拒绝、节点不可达、Wi-Fi / 蜂窝切换、临时 IPv6 轮换、无默认网络、探测异常、15 秒快照过期、弱网与断网恢复。
- EasyTier 与 Docker 账户 / 常驻房共存、真实 HTTPS / WSS 请求、LVSF v2 预置媒体房间，以及未配置 v2 或缺少 Android tsnet helper 时的明确失败。两端使用兼容版本，不能以 HTTP 在线或 overlay 成员出现代替音视频双向可用。
- native / 浏览器 / CSS 全屏回退、应用内小窗、横竖屏、系统返回、系统栏与手势 / 三键导航安全边距；小米 Android 17 等目标设备分别做视觉和交互验收。验证共享停止 / 恢复、远端冻结提示、后台观看与手机实际解码性能。
- 签名 release 的安装 / 更新、最终合并权限、商店 target SDK、支持 ABI、16 KB ELF / ZIP 对齐及原生依赖完整性；没有新安装包或性能测量时不宣称已经完成发布或延迟 / FPS 目标。

iOS 共用库入口，但仍需 **macOS + Xcode** 执行 `tauri ios init` / `dev` / `build`，独立配置签名、`NSMicrophoneUsageDescription`、实际需要的后台音频能力及原生权限生命周期。Android Service 不适用于 iOS；本轮改造不表示已完成 iOS 打包或真机验收。
