package com.ygvlive.lanvox

import android.graphics.Color
import android.content.Intent
import android.os.Bundle
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.WindowCompat

class MainActivity : TauriActivity() {
    internal var projectionHostResumed = false
        private set
    private var projectionDestroyed = false
    private var pendingProjection: ProjectionOperation? = null
    // Registered during Activity construction, before STARTED, never during IPC.
    private val projectionConsent = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val original = pendingProjection
        pendingProjection = null
        if (!projectionDestroyed && original != null) {
            ProjectionController.get(applicationContext).consentResult(this, original, result.resultCode, result.data)
        }
    }

    internal fun launchProjectionConsent(id: ProjectionOperation, intent: Intent): Boolean {
        if (!projectionHostResumed || projectionDestroyed || pendingProjection != null) return false
        pendingProjection = id
        return try { projectionConsent.launch(intent); true }
        catch (_: Exception) { pendingProjection = null; false }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(SystemBarStyle.dark(Color.TRANSPARENT), SystemBarStyle.dark(Color.TRANSPARENT))
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
    }

    override fun onResume() {
        super.onResume()
        projectionHostResumed = true
    }

    override fun onPause() {
        projectionHostResumed = false
        // Background alone does not revoke a running projection FGS.
        super.onPause()
    }

    override fun onDestroy() {
        projectionHostResumed = false
        projectionDestroyed = true
        projectionConsent.unregister()
        val original = pendingProjection
        pendingProjection = null
        ProjectionController.get(applicationContext).activityDestroyed(this, original)
        super.onDestroy()
    }
}
