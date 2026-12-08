package com.ygvlive.lanvox

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.core.content.ContextCompat
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import java.lang.ref.WeakReference

/** One application owner; all mutations and platform callbacks run on the main looper. */
internal class VoiceLifecycleController private constructor(private val context: Context) {
    private val main = Handler(Looper.getMainLooper())
    private val policy = VoiceLifecyclePolicy()
    private val audio get() = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private var channel: Channel? = null
    private var activity = WeakReference<Activity>(null)
    private var pending: Preparation? = null
    // Keep this until the actual OS callback, even if its Invoke has already been rejected.
    private var permission: Preparation? = null
    private var service: LanVoxAudioService? = null
    private var focusRequest: AudioFocusRequest? = null
    private var legacyFocus: AudioManager.OnAudioFocusChangeListener? = null
    private var audioOwned = false
    private var timeout: Runnable? = null

    private class Preparation(val id: VoiceOperation, val invoke: Invoke) {
        var completed = false
        fun reject(category: String) {
            if (completed) return
            completed = true
            invoke.reject(category, category)
        }
        fun resolve() {
            if (completed) return
            completed = true
            invoke.resolve(JSObject().put("generation", id.generation)
                .put("operation", id.operation.toString()).put("ready", true))
        }
    }

    fun bind(host: Activity, target: Channel, invoke: Invoke) = onMain {
        val existing = channel
        if (existing != null && existing.id != target.id) {
            invoke.reject("voice_channel_conflict", "voice_channel_conflict")
        } else if (policy.current != null && activity.get() !== host) {
            invoke.reject("voice_busy", "voice_busy")
        } else {
            channel = target
            activity = WeakReference(host)
            invoke.resolve(JSObject().put("bound", true))
        }
    }

    fun prepare(host: Activity, id: VoiceOperation, invoke: Invoke,
                requestPermission: () -> Unit) = onMain {
        if (channel == null || activity.get() !== host) {
            invoke.reject("voice_unavailable", "voice_unavailable")
            return@onMain
        }
        if (permission != null) {
            invoke.reject("voice_permission_pending", "voice_permission_pending")
            return@onMain
        }
        if (!policy.canBegin(id)) {
            invoke.reject("voice_stale_operation", "voice_stale_operation")
            return@onMain
        }
        val old = policy.current
        if (old != null) terminate(old, "native_stopped", "native_error")
        check(policy.begin(id))
        val preparation = Preparation(id, invoke)
        pending = preparation
        if (!microphoneGranted()) {
            permission = preparation
            try { requestPermission() }
            catch (_: Exception) {
                permission = null
                fail(id, "permission_revoked")
            }
        } else startService(id)
    }

    fun permissionResult(invoke: Invoke) = onMain {
        val waiting = permission
        if (waiting == null || waiting.invoke !== invoke) return@onMain
        permission = null
        if (!policy.isCurrent(waiting.id) || pending !== waiting || waiting.completed) return@onMain
        if (!microphoneGranted()) fail(waiting.id, "permission_revoked")
        else startService(waiting.id)
    }

    fun stop(id: VoiceOperation, invoke: Invoke) = onMain {
        val old = policy.current
        if (policy.stop(id) && old != null) {
            cleanup(old)
            emit(old, "native_stopped", "native_error")
        }
        invoke.resolve(JSObject().put("stopped", true))
    }

    fun activityDestroyed(host: Activity) = onMain {
        if (activity.get() !== host) return@onMain
        activity.clear()
        policy.current?.let { terminate(it, "interrupted", "activity_destroyed") }
    }

    fun activityResumed(host: Activity) = onMain {
        if (activity.get() === host && permission == null && !microphoneGranted()) {
            policy.current?.let { terminate(it, "interrupted", "permission_revoked") }
        }
    }

    fun acceptsService(id: VoiceOperation): Boolean {
        check(Looper.myLooper() == Looper.getMainLooper())
        return policy.isCurrent(id) && (pending?.id == id || policy.ready) && microphoneGranted()
    }

    /** Called only after service.startForeground succeeded, never after scheduling its intent. */
    fun serviceReady(source: LanVoxAudioService, id: VoiceOperation) {
        check(Looper.myLooper() == Looper.getMainLooper())
        if (policy.isCurrent(id) && policy.ready && service === source) return
        if (!acceptsService(id)) {
            source.stopOwned(id)
            return
        }
        service = source
        cancelTimeout()
        try {
            if (!microphoneGranted()) {
                fail(id, "permission_revoked")
                return
            }
            audioOwned = true
            audio.mode = AudioManager.MODE_IN_COMMUNICATION
            val listener = AudioManager.OnAudioFocusChangeListener { change ->
                onMain {
                    val reason = when (change) {
                        AudioManager.AUDIOFOCUS_LOSS -> "focus_loss"
                        AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> "focus_transient"
                        AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> "focus_duck"
                        else -> null // GAIN deliberately cannot restore a revoked operation.
                    }
                    if (reason != null) terminate(id, "interrupted", reason)
                }
            }
            val granted: Int
            if (Build.VERSION.SDK_INT >= 26) {
                val attributes = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build()
                val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                    .setAudioAttributes(attributes).setOnAudioFocusChangeListener(listener, main).build()
                focusRequest = request
                granted = audio.requestAudioFocus(request)
            } else {
                legacyFocus = listener
                @Suppress("DEPRECATION")
                granted = audio.requestAudioFocus(listener, AudioManager.STREAM_VOICE_CALL,
                    AudioManager.AUDIOFOCUS_GAIN)
            }
            if (granted != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
                fail(id, "focus_loss")
                return
            }
            if (!policy.isCurrent(id)) return
            // Presence of A2DP is not proof it is a communication route. Preserve system
            // headset selection; choose speaker only when no external output is present.
            val external = audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).any {
                it.type in intArrayOf(AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
                    AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_BLUETOOTH_A2DP,
                    AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_USB_DEVICE,
                    AudioDeviceInfo.TYPE_BLE_HEADSET)
            }
            if (!external) {
                if (Build.VERSION.SDK_INT >= 31) {
                    val speaker = audio.availableCommunicationDevices.firstOrNull {
                        it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER
                    }
                    if (speaker != null && !audio.setCommunicationDevice(speaker)) {
                        fail(id, "native_error")
                        return
                    }
                } else {
                    @Suppress("DEPRECATION")
                    audio.isSpeakerphoneOn = true
                }
            }
            if (!policy.markReady(id)) return
            pending?.takeIf { it.id == id }?.resolve()
            pending = null
        } catch (_: Exception) { fail(id, "native_error") }
    }

    fun serviceFailed(id: VoiceOperation) = onMain { fail(id, "native_error") }

    fun serviceDestroyed(source: LanVoxAudioService, id: VoiceOperation?) = onMain {
        if (service !== source || id == null || !policy.isCurrent(id)) return@onMain
        service = null
        terminate(id, "interrupted", "service_destroyed")
    }

    fun notificationStop(id: VoiceOperation) = onMain {
        terminate(id, "interrupted", "notification_stop")
    }

    private fun startService(id: VoiceOperation) {
        if (!policy.isCurrent(id)) return
        try {
            val task = Runnable { fail(id, "native_error") }
            timeout = task
            main.postDelayed(task, 4_000L)
            ContextCompat.startForegroundService(context, LanVoxAudioService.intent(context, id))
        } catch (_: Exception) { fail(id, "native_error") }
    }

    private fun microphoneGranted() = ContextCompat.checkSelfPermission(context,
        Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    private fun fail(id: VoiceOperation, reason: String) = terminate(id, "interrupted", reason)

    private fun terminate(id: VoiceOperation, kind: String, reason: String) {
        if (!policy.interrupt(id)) return
        // Deliver the synchronous Rust gate revocation before releasing native resources.
        emit(id, kind, reason)
        cleanup(id)
    }

    private fun emit(id: VoiceOperation, kind: String, reason: String) {
        try {
            channel?.send(JSObject().put("generation", id.generation)
                .put("operation", id.operation.toString()).put("kind", kind).put("reason", reason))
        } catch (_: Exception) { /* Native resources still close if Rust has exited. */ }
    }

    private fun cleanup(id: VoiceOperation) {
        cancelTimeout()
        pending?.takeIf { it.id == id }?.reject("voice_interrupted")
        if (pending?.id == id) pending = null
        // permission remains occupied until its actual system callback arrives.
        val ownedService = service
        service = null
        if (audioOwned) {
            audioOwned = false
            try {
                if (Build.VERSION.SDK_INT >= 26) focusRequest?.let { audio.abandonAudioFocusRequest(it) }
                else {
                    @Suppress("DEPRECATION")
                    legacyFocus?.let { audio.abandonAudioFocus(it) }
                }
            } catch (_: Exception) { }
            focusRequest = null
            legacyFocus = null
            try {
                if (Build.VERSION.SDK_INT >= 31) audio.clearCommunicationDevice()
                else {
                    @Suppress("DEPRECATION")
                    audio.isSpeakerphoneOn = false
                }
            } catch (_: Exception) { }
            try { audio.mode = AudioManager.MODE_NORMAL } catch (_: Exception) { }
        }
        ownedService?.stopOwned(id)
        // A dispatched start without a service instance is not stopped globally: its
        // late onStartCommand checks the tombstone before startForeground and stops itself.
    }

    private fun cancelTimeout() {
        timeout?.let { main.removeCallbacks(it) }
        timeout = null
    }

    private fun onMain(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) block() else main.post { block() }
    }

    companion object {
        @Volatile private var instance: VoiceLifecycleController? = null
        fun get(context: Context): VoiceLifecycleController = instance ?: synchronized(this) {
            instance ?: VoiceLifecycleController(context.applicationContext).also { instance = it }
        }
    }
}
