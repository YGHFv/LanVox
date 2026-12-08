package com.ygvlive.lanvox

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.Uri
import android.os.Build
import android.os.IBinder

class LanVoxAudioService : Service() {
    private var accepted: VoiceOperation? = null
    private var latestStartId = 0
    private val controller get() = VoiceLifecycleController.get(applicationContext)

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        latestStartId = startId
        val id = try {
            VoiceOperation.parse(intent?.getStringExtra("generation"), intent?.getStringExtra("operation"))
        } catch (_: Exception) { null }
        if (id == null) {
            if (accepted == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (intent?.action == ACTION_STOP) {
            // A replayed notification cannot tear down a replacement operation.
            controller.notificationStop(id)
            if (accepted == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (intent?.action != ACTION_START || !controller.acceptsService(id)) {
            if (accepted == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        accepted = id
        try {
            val channel = "lanvox-voice"
            if (Build.VERSION.SDK_INT >= 26) {
                getSystemService(NotificationManager::class.java).createNotificationChannel(
                    NotificationChannel(channel, "房间语音", NotificationManager.IMPORTANCE_LOW))
            }
            val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
            val stop = PendingIntent.getService(this, 0, LanVoxAudioService.intent(this, id).setAction(ACTION_STOP)
                .setData(Uri.parse("lanvox-voice://stop/${id.generation}/${id.operation}")),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
            val builder = if (Build.VERSION.SDK_INT >= 26) Notification.Builder(this, channel)
                else Notification.Builder(this)
            val notification = builder.setContentTitle("LanVox 语音房间")
                .setContentText("语音服务已启用，点击返回房间")
                .setSmallIcon(android.R.drawable.stat_sys_headset).setContentIntent(open)
                .addAction(Notification.Action.Builder(android.R.drawable.ic_menu_close_clear_cancel, "停止语音", stop).build())
                .setOngoing(true).build()
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(19443, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE)
            } else startForeground(19443, notification)
            controller.serviceReady(this, id)
        } catch (_: Exception) {
            controller.serviceFailed(id)
            stopOwned(id)
        }
        return START_NOT_STICKY
    }

    internal fun stopOwned(id: VoiceOperation) {
        if (accepted != id) return
        accepted = null
        try {
            if (Build.VERSION.SDK_INT >= 24) stopForeground(STOP_FOREGROUND_REMOVE)
            else {
                @Suppress("DEPRECATION")
                stopForeground(true)
            }
        } catch (_: Exception) { }
        // Scoped to the latest accepted service start, never a global stopService.
        stopSelfResult(latestStartId)
    }

    override fun onDestroy() {
        val id = accepted
        accepted = null
        controller.serviceDestroyed(this, id)
        super.onDestroy()
    }

    companion object {
        private const val ACTION_START = "com.ygvlive.lanvox.VOICE_START"
        private const val ACTION_STOP = "com.ygvlive.lanvox.VOICE_STOP"
        internal fun intent(context: Context, id: VoiceOperation): Intent =
            Intent(context, LanVoxAudioService::class.java).setAction(ACTION_START)
                .putExtra("generation", id.generation).putExtra("operation", id.operation.toString())
    }
}
