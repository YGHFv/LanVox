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

/** Projection-only foreground service. Does not request/start microphone or audio. */
class LanVoxProjectionService : Service() {
    private val controller get() = ProjectionController.get(applicationContext)
    private var accepted: ProjectionOperation? = null
    private var latestStartId = 0

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        latestStartId = startId
        val id = try { ProjectionOperation.parse(intent?.getStringExtra("operation")) }
            catch (_: Exception) { null }
        if (id == null) {
            if (accepted == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (intent?.action == ACTION_STOP) {
            // The immutable notification URI pins original op, never a global stop.
            controller.stop(id)
            if (accepted == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (intent?.action != ACTION_START || accepted != null || !controller.claimService(this, id)) {
            if (accepted == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        accepted = id
        try {
            val channel = "lanvox-projection"
            if (Build.VERSION.SDK_INT >= 26) {
                getSystemService(NotificationManager::class.java).createNotificationChannel(
                    NotificationChannel(channel, "屏幕共享", NotificationManager.IMPORTANCE_LOW))
            }
            val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
            val stop = PendingIntent.getService(this, 0, intent(this, id).setAction(ACTION_STOP)
                .setData(Uri.parse("lanvox-projection://stop/${id.value}")),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
            val builder = if (Build.VERSION.SDK_INT >= 26) Notification.Builder(this, channel)
                else Notification.Builder(this)
            val notification = builder.setContentTitle("LanVox 正在共享屏幕")
                .setContentText("共享范围由系统选择；点击停止可立即撤销共享")
                .setSmallIcon(android.R.drawable.ic_menu_slideshow).setContentIntent(open)
                .addAction(Notification.Action.Builder(android.R.drawable.ic_menu_close_clear_cancel,
                    "停止共享", stop).build()).setOngoing(true).build()
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(19444, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
            } else startForeground(19444, notification)
            // This acknowledgement alone permits getMediaProjection, never before it.
            controller.serviceReady(this, id)
        } catch (_: Exception) {
            controller.serviceFailed(id)
            stopOwned(id)
        }
        return START_NOT_STICKY
    }

    internal fun stopOwned(id: ProjectionOperation) {
        if (accepted != id) return
        accepted = null
        try { stopForeground(STOP_FOREGROUND_REMOVE) } catch (_: Exception) { }
        stopSelfResult(latestStartId)
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        accepted?.let { controller.stop(it, ProjectionNativeBridge.ACTIVITY_DESTROYED) }
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        accepted?.let { controller.stop(it, ProjectionNativeBridge.SERVICE_FAILED) }
        accepted = null
        controller.serviceDestroyed(this)
        super.onDestroy()
    }

    companion object {
        private const val ACTION_START = "com.ygvlive.lanvox.PROJECTION_START"
        private const val ACTION_STOP = "com.ygvlive.lanvox.PROJECTION_STOP"
        internal fun intent(context: Context, id: ProjectionOperation): Intent =
            Intent(context, LanVoxProjectionService::class.java).setAction(ACTION_START)
                .putExtra("operation", id.value)
    }
}
