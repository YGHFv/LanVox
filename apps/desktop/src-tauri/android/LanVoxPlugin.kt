package com.ygvlive.lanvox

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.AudioDeviceInfo
import android.net.ConnectivityManager
import android.os.Build
import android.system.OsConstants
import android.webkit.WebView
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.WebViewFeature
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.PermissionState
import app.tauri.plugin.Plugin
import java.net.Inet6Address
import org.json.JSONObject

@InvokeArg
class ThemeArgs { var dark: Boolean = true }

@TauriPlugin(permissions = [Permission(strings = [Manifest.permission.RECORD_AUDIO], alias = "microphone")])
class LanVoxPlugin(private val host: Activity) : Plugin(host) {
    private var webView: WebView? = null
    private var focus: AudioFocusRequest? = null
    private val legacyFocus = AudioManager.OnAudioFocusChangeListener { }
    private val audio get() = host.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val dockerVault by lazy { DockerSessionVault(host.applicationContext) }

    // Errors deliberately carry only a fixed category. Passing an exception to
    // Invoke.reject would log it; credentials must never enter plugin logs.
    private fun vaultCommand(invoke: Invoke, operation: () -> Unit) {
        try {
            // Legacy addJavascriptInterface IPC cannot authenticate the sending
            // frame's origin. Never expose the native credential slot there.
            if (!WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
                throw VaultFailure("vault_unavailable")
            }
            operation()
        }
        catch (failure: VaultFailure) { invoke.reject(failure.category, failure.category) }
        catch (_: Exception) { invoke.reject("vault_unavailable", "vault_unavailable") }
    }

    @Command
    fun readDockerCredential(invoke: Invoke) = vaultCommand(invoke) {
        if (invoke.getArgs().length() != 0) throw VaultFailure("vault_invalid_record")
        val record = dockerVault.read()
        invoke.resolve(JSObject().put("credential", record ?: JSONObject.NULL))
    }

    @Command
    fun writeDockerCredential(invoke: Invoke) = vaultCommand(invoke) {
        val args = invoke.getArgs()
        if (args.length() != 1 || args.opt("credential") !is JSONObject) {
            throw VaultFailure("vault_invalid_record")
        }
        dockerVault.write(args.getJSONObject("credential"))
        invoke.resolve()
    }

    @Command
    fun deleteDockerCredential(invoke: Invoke) = vaultCommand(invoke) {
        if (invoke.getArgs().length() != 0) throw VaultFailure("vault_invalid_record")
        dockerVault.delete()
        invoke.resolve()
    }

    override fun load(webView: WebView) {
        this.webView = webView
        ViewCompat.setOnApplyWindowInsetsListener(webView) { view, insets ->
            applyInsets(insets)
            insets
        }
        ViewCompat.requestApplyInsets(webView)
    }

    private fun applyInsets(insets: WindowInsetsCompat?) {
        val view = webView ?: return
        val bars = insets?.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()) ?: return
        val density = view.resources.displayMetrics.density
        view.evaluateJavascript("""(() => {
            const s = document.documentElement?.style;
            if (s) { s.setProperty('--native-safe-top', '${bars.top / density}px');
              s.setProperty('--native-safe-bottom', '${bars.bottom / density}px');
              s.setProperty('--native-safe-left', '${bars.left / density}px');
              s.setProperty('--native-safe-right', '${bars.right / density}px'); }
        })()""", null)
    }

    @Command
    fun probeIpv6(invoke: Invoke) {
        try {
            val connectivity = host.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
            // Only the default network is usable by the app's unbound sockets.
            // allNetworks also includes inactive cellular/IMS interfaces.
            val network = connectivity.activeNetwork
            val addresses = if (network == null) emptyList() else {
                val properties = connectivity.getLinkProperties(network)
                    ?: throw IllegalStateException("默认网络的 LinkProperties 暂不可用")
                val unusable = OsConstants.IFA_F_OPTIMISTIC or OsConstants.IFA_F_DADFAILED or
                    OsConstants.IFA_F_DEPRECATED or OsConstants.IFA_F_TENTATIVE
                val result = properties.linkAddresses.mapNotNull { link ->
                    val address = link.address
                    if (address is Inet6Address && link.flags and unusable == 0 &&
                        !address.isLoopbackAddress && !address.isLinkLocalAddress) {
                        address.hostAddress?.substringBefore('%')
                    } else null
                }.distinct()
                if (connectivity.activeNetwork != network) {
                    throw IllegalStateException("IPv6 探测期间默认网络已切换")
                }
                result
            }
            // Rust applies the strict public-GUA policy, excludes ULA and
            // special-use prefixes, and caps/deduplicates this snapshot.
            invoke.resolve(JSObject().put("addresses", JSArray(addresses)))
        } catch (error: Exception) {
            invoke.reject("无法读取 Android 默认网络 IPv6：${error.message}")
        }
    }

    @Command
    fun setTheme(invoke: Invoke) {
        val dark = invoke.parseArgs(ThemeArgs::class.java).dark
        host.runOnUiThread {
            @Suppress("DEPRECATION")
            host.window.statusBarColor = Color.TRANSPARENT
            @Suppress("DEPRECATION")
            host.window.navigationBarColor = Color.TRANSPARENT
            if (Build.VERSION.SDK_INT >= 29) host.window.isNavigationBarContrastEnforced = false
            WindowCompat.getInsetsController(host.window, host.window.decorView).apply {
                isAppearanceLightStatusBars = !dark
                isAppearanceLightNavigationBars = !dark
            }
            webView?.setBackgroundColor(if (dark) Color.rgb(17, 18, 20) else Color.rgb(243, 244, 247))
            applyInsets(webView?.let { ViewCompat.getRootWindowInsets(it) })
            invoke.resolve()
        }
    }

    @Command
    fun prepareVoice(invoke: Invoke) {
        if (getPermissionState("microphone") != PermissionState.GRANTED) {
            requestPermissionForAlias("microphone", invoke, "microphoneResult")
        } else microphoneResult(invoke)
    }

    @PermissionCallback
    fun microphoneResult(invoke: Invoke) {
        if (getPermissionState("microphone") != PermissionState.GRANTED) {
            invoke.reject("麦克风权限未授予，语音未启动；请允许录音后重试。")
            return
        }
        host.runOnUiThread {
            try {
                ContextCompat.startForegroundService(host, Intent(host, LanVoxAudioService::class.java))
                audio.mode = AudioManager.MODE_IN_COMMUNICATION
                val attributes = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build()
                if (Build.VERSION.SDK_INT >= 26) {
                    val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                        .setAudioAttributes(attributes).setOnAudioFocusChangeListener { }.build()
                    focus?.let { audio.abandonAudioFocusRequest(it) }
                    if (audio.requestAudioFocus(request) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
                        host.stopService(Intent(host, LanVoxAudioService::class.java))
                        audio.mode = AudioManager.MODE_NORMAL
                        invoke.reject("无法取得语音音频焦点，请结束其他通话后重试。")
                        return@runOnUiThread
                    }
                    focus = request
                } else {
                    @Suppress("DEPRECATION")
                    val granted = audio.requestAudioFocus(legacyFocus, AudioManager.STREAM_VOICE_CALL, AudioManager.AUDIOFOCUS_GAIN)
                    if (granted != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) throw IllegalStateException("无法取得音频焦点")
                }
                val external = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).any {
                    it.type in intArrayOf(AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
                        AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_BLUETOOTH_A2DP,
                        AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_BLE_HEADSET)
                }
                if (!external) {
                    if (Build.VERSION.SDK_INT >= 31) {
                        audio.availableCommunicationDevices.firstOrNull { it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER }
                            ?.let { audio.setCommunicationDevice(it) }
                    } else {
                        @Suppress("DEPRECATION")
                        audio.isSpeakerphoneOn = true
                    }
                }
                invoke.resolve()
            } catch (error: Exception) {
                releaseAudio()
                invoke.reject("无法启动语音服务：${error.message}")
            }
        }
    }

    private fun releaseAudio() {
        if (Build.VERSION.SDK_INT >= 26) focus?.let { audio.abandonAudioFocusRequest(it) }
        else {
            @Suppress("DEPRECATION")
            audio.abandonAudioFocus(legacyFocus)
        }
        focus = null
        if (Build.VERSION.SDK_INT >= 31) audio.clearCommunicationDevice()
        else {
            @Suppress("DEPRECATION")
            audio.isSpeakerphoneOn = false
        }
        audio.mode = AudioManager.MODE_NORMAL
        host.stopService(Intent(host, LanVoxAudioService::class.java))
    }

    @Command
    fun stopVoice(invoke: Invoke) {
        host.runOnUiThread {
            releaseAudio()
            invoke.resolve()
        }
    }
}
