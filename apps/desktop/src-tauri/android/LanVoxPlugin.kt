package com.ygvlive.lanvox

import android.Manifest
import android.app.Activity
import android.content.Context
import android.graphics.Color
import android.net.ConnectivityManager
import android.os.Build
import android.system.OsConstants
import android.webkit.WebView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.WebViewFeature
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.net.Inet6Address
import org.json.JSONObject
import androidx.appcompat.app.AppCompatActivity

@InvokeArg
class ThemeArgs { var dark: Boolean = true }

@InvokeArg
class VoiceLifecycleBinding { var channel: Channel? = null }

@TauriPlugin(permissions = [Permission(strings = [Manifest.permission.RECORD_AUDIO], alias = "microphone")])
class LanVoxPlugin(private val host: Activity) : Plugin(host) {
    private var webView: WebView? = null
    private val voice get() = VoiceLifecycleController.get(host.applicationContext)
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
    fun bindVoiceLifecycle(invoke: Invoke) {
        try {
            val args = invoke.getArgs()
            if (args.length() != 1 || !args.has("channel")) throw IllegalArgumentException()
            val wire = args.opt("channel") as? String ?: throw IllegalArgumentException()
            if (wire.length !in 13..22 || !wire.matches(Regex("__CHANNEL__:[0-9]{1,10}")) ||
                wire.substring(12).toLongOrNull()?.let { it > 0xffff_ffffL } != false) {
                throw IllegalArgumentException()
            }
            val channel = invoke.parseArgs(VoiceLifecycleBinding::class.java).channel
                ?: throw IllegalArgumentException()
            voice.bind(host, channel, invoke)
        } catch (_: Exception) { invoke.reject("voice_invalid_args", "voice_invalid_args") }
    }

    private fun voiceOperation(invoke: Invoke): VoiceOperation? {
        return try {
            val args = invoke.getArgs()
            if (args.length() != 2) null
            else VoiceOperation.parse(args.opt("generation"), args.opt("operation"))
        } catch (_: Exception) { null }
    }

    @Command
    fun prepareVoice(invoke: Invoke) {
        val id = voiceOperation(invoke)
        if (id == null) {
            invoke.reject("voice_invalid_args", "voice_invalid_args")
            return
        }
        voice.prepare(host, id, invoke) {
            requestPermissionForAlias("microphone", invoke, "microphoneResult")
        }
    }

    @PermissionCallback
    fun microphoneResult(invoke: Invoke) { voice.permissionResult(invoke) }

    @Command
    fun stopVoice(invoke: Invoke) {
        val id = voiceOperation(invoke)
        if (id == null) {
            invoke.reject("voice_invalid_args", "voice_invalid_args")
            return
        }
        voice.stop(id, invoke)
    }

    @Command
    fun prepareProjection(invoke: Invoke) {
        var original: ProjectionOperation? = null
        try {
            val args = invoke.getArgs()
            val id = ProjectionOperation.parse(args.opt("operation")) ?: throw IllegalArgumentException()
            original = id
            if (args.length() != 4) throw IllegalArgumentException()
            val width = args.opt("max_width") as? Int ?: throw IllegalArgumentException()
            val height = args.opt("max_height") as? Int ?: throw IllegalArgumentException()
            val fps = args.opt("target_fps") as? Int ?: throw IllegalArgumentException()
            val bounds = ProjectionBounds(width, height, fps)
            val activity = host as? MainActivity ?: throw IllegalArgumentException()
            if (!bounds.valid()) throw IllegalArgumentException()
            ProjectionController.get(host.applicationContext).prepare(activity, id, bounds, invoke)
        } catch (_: Exception) {
            original?.let { ProjectionController.get(host.applicationContext).rejectPreparation(it) }
            invoke.reject("projection_invalid_args", "projection_invalid_args")
        }
    }

    @Command
    fun stopProjection(invoke: Invoke) {
        try {
            val args = invoke.getArgs()
            if (args.length() != 1) throw IllegalArgumentException()
            val id = ProjectionOperation.parse(args.opt("operation")) ?: throw IllegalArgumentException()
            ProjectionController.get(host.applicationContext).stop(id)
            invoke.resolve(JSObject().put("requested", true))
        } catch (_: Exception) { invoke.reject("projection_invalid_args", "projection_invalid_args") }
    }

    override fun onDestroy(activity: AppCompatActivity) {
        voice.activityDestroyed(host)
        webView = null
        super.onDestroy(activity)
    }

    override fun onResume(activity: AppCompatActivity) {
        voice.activityResumed(host)
        super.onResume(activity)
    }
}
