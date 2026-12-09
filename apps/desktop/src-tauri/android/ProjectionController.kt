package com.ygvlive.lanvox

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.SystemClock
import android.util.DisplayMetrics
import android.view.Display
import androidx.core.content.ContextCompat
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import java.lang.ref.WeakReference
import java.util.concurrent.atomic.AtomicBoolean

/** Application owner. Main coordinates one picker/service; Owner serializes OS objects. */
internal class ProjectionController private constructor(private val context: Context) {
    private val main = Handler(Looper.getMainLooper())
    private val policy = ProjectionLifecyclePolicy()
    private var operation: Operation? = null

    private class Consent(val code: Int, val data: Intent)
    private class Operation(val id: ProjectionOperation, val bounds: ProjectionBounds,
                            host: MainActivity) {
        val activity = WeakReference(host)
        var consent: Consent? = null
        var service: LanVoxProjectionService? = null
        var owner: Owner? = null
        var stopping = false
        var awaitingService = false
        var serviceStopRequested = false
        var pollScheduled = false
        var cleanupStartedAt = 0L
    }

    fun prepare(host: MainActivity, id: ProjectionOperation, bounds: ProjectionBounds,
                invoke: Invoke) = onMain {
        if (!bounds.valid() || !host.projectionHostResumed || !nativeCurrent(id)) {
            rejectPreparation(id)
            invoke.reject("projection_unavailable", "projection_unavailable")
            return@onMain
        }
        if (operation != null || !policy.begin(id)) {
            rejectPreparation(id)
            invoke.reject("projection_busy", "projection_busy")
            return@onMain
        }
        val original = Operation(id, bounds, host)
        operation = original
        try {
            val manager = context.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
            if (!host.launchProjectionConsent(id, manager.createScreenCaptureIntent())) {
                policy.pickerDestroyed(id)
                terminate(original, ProjectionNativeBridge.OWNER_FAILED)
                invoke.reject("projection_activity_unavailable", "projection_activity_unavailable")
                return@onMain
            }
        } catch (_: Exception) {
            policy.pickerDestroyed(id)
            terminate(original, ProjectionNativeBridge.OWNER_FAILED)
            invoke.reject("projection_owner_failed", "projection_owner_failed")
            return@onMain
        }
        // A reply failure after launch must not pretend the real picker ended.
        // Plugin rejection cleanup preserves the original outstanding barrier.
        try { invoke.resolve(JSObject().put("scheduled", true)) }
        catch (_: Exception) { rejectPreparation(id) }
    }

    /** Called before Invoke.reject, which itself may throw. Never acknowledges
     *  an original operation with a picker/queued service/owner still outstanding. */
    fun rejectPreparation(id: ProjectionOperation) {
        revoke(id, ProjectionNativeBridge.OWNER_FAILED)
        onMain {
            val original = operation?.takeIf { it.id == id }
            if (original != null) {
                terminate(original, ProjectionNativeBridge.OWNER_FAILED)
                return@onMain
            }
            if (!policy.canAcknowledgeUnscheduled(id)) return@onMain
            // No Java resources were ever installed for this exact rejected ID.
            // Another current operation is unrelated and must remain untouched.
            try { ProjectionNativeBridge.nativeOwnerClosed(id.value) }
            catch (_: Exception) { } catch (_: LinkageError) { }
        }
    }

    /** Called with the launcher's original ID, never derived from current operation. */
    fun consentResult(host: MainActivity, id: ProjectionOperation, code: Int, data: Intent?) = onMain {
        val original = operation?.takeIf { it.id == id && it.activity.get() === host } ?: return@onMain
        val valid = code == Activity.RESULT_OK && data != null
        if (!policy.consentResult(id, valid, nativeCurrent(id))) {
            terminate(original, if (valid) ProjectionNativeBridge.CONTEXT_CHANGED
                else ProjectionNativeBridge.CONSENT_DENIED)
            return@onMain
        }
        // No Intent in service extras, disk, saved state or JS. Used only once after foreground.
        original.consent = Consent(code, checkNotNull(data))
        original.awaitingService = true
        try {
            ContextCompat.startForegroundService(context, LanVoxProjectionService.intent(context, id))
            main.postDelayed({
                if (operation === original && original.awaitingService) {
                    // A timeout does not prove the queued service start was cancelled.
                    // Keep its barrier until this exact instance arrives/destroys.
                    terminate(original, ProjectionNativeBridge.SERVICE_FAILED)
                }
            }, 5000L)
        } catch (_: Exception) {
            original.awaitingService = false
            terminate(original, ProjectionNativeBridge.SERVICE_FAILED)
        }
    }

    /** Launcher has been unregistered and this exact Activity is destroyed. */
    fun activityDestroyed(host: MainActivity, picker: ProjectionOperation?) {
        val id = operation?.takeIf { it.activity.get() === host }?.id
        if (id != null) revoke(id, ProjectionNativeBridge.ACTIVITY_DESTROYED)
        onMain {
            val original = operation?.takeIf { it.activity.get() === host } ?: return@onMain
            if (picker == original.id) policy.pickerDestroyed(original.id)
            original.activity.clear()
            terminate(original, ProjectionNativeBridge.ACTIVITY_DESTROYED)
        }
    }

    fun stop(id: ProjectionOperation, reason: Int = ProjectionNativeBridge.EXPLICIT_STOP) {
        // Revoke BEFORE main/owner dispatch, including native stop while owner is in JNI.
        revoke(id, reason)
        onMain { operation?.takeIf { it.id == id }?.let { terminate(it, reason) } }
    }

    fun acceptsService(id: ProjectionOperation): Boolean {
        check(Looper.myLooper() == Looper.getMainLooper())
        val original = operation ?: return false
        return original.id == id && !original.stopping && original.awaitingService &&
            original.consent != null && policy.current(id) && nativeCurrent(id)
    }

    fun claimService(source: LanVoxProjectionService, id: ProjectionOperation): Boolean {
        check(Looper.myLooper() == Looper.getMainLooper())
        val original = operation?.takeIf { it.id == id && it.awaitingService } ?: return false
        if (original.service != null) return false
        // Even a late rejected service is tracked until its actual onDestroy.
        original.service = source
        original.awaitingService = false
        return !original.stopping && original.consent != null && policy.current(id) && nativeCurrent(id)
    }

    /** Service calls this only AFTER startForeground returned successfully. */
    fun serviceReady(service: LanVoxProjectionService, id: ProjectionOperation) {
        check(Looper.myLooper() == Looper.getMainLooper())
        val original = operation
        if (original == null || original.id != id || original.service !== service ||
            original.stopping || !nativeCurrent(id) || !policy.foregroundReady(id)) {
            if (original != null && original.id == id && original.service === service)
                terminate(original, ProjectionNativeBridge.CONTEXT_CHANGED)
            service.stopOwned(id)
            return
        }
        original.service = service
        original.awaitingService = false
        val consent = original.consent
        original.consent = null
        if (consent == null || !nativeCurrent(id)) {
            terminate(original, ProjectionNativeBridge.CONTEXT_CHANGED)
            return
        }
        try {
            original.owner = Owner(context, id, original.bounds, consent, policy,
                onFailure = { reason -> stop(id, reason) })
            original.owner?.start()
        } catch (_: Exception) { terminate(original, ProjectionNativeBridge.OWNER_FAILED) }
    }

    fun serviceFailed(id: ProjectionOperation) {
        revoke(id, ProjectionNativeBridge.SERVICE_FAILED)
        onMain {
            operation?.takeIf { it.id == id }?.let {
                it.awaitingService = false
                terminate(it, ProjectionNativeBridge.SERVICE_FAILED)
            }
        }
    }

    fun serviceDestroyed(source: LanVoxProjectionService) {
        check(Looper.myLooper() == Looper.getMainLooper())
        val original = operation?.takeIf { it.service === source } ?: return
        val disposition = policy.serviceDestroyed(original.id)
        original.service = null
        when (disposition) {
            ServiceDestructionDisposition.ALREADY_STOPPING -> pollCleanup(original)
            ServiceDestructionDisposition.UNEXPECTED,
            ServiceDestructionDisposition.STALE -> terminate(original, ProjectionNativeBridge.SERVICE_FAILED)
        }
    }

    private fun terminate(original: Operation, reason: Int) {
        if (operation !== original) return
        revoke(original.id, reason)
        policy.stop(original.id)
        original.consent = null
        if (!original.stopping) original.cleanupStartedAt = SystemClock.uptimeMillis()
        original.stopping = true
        original.owner?.requestStop()
        pollCleanup(original)
    }

    private fun pollCleanup(original: Operation) {
        if (operation !== original || original.pollScheduled) return
        val owner = original.owner
        if (original.awaitingService || (owner != null && !owner.isFinished())) {
            original.pollScheduled = true
            // No join on main or owner. After6s native remains cleanup_unconfirmed;
            // eventual real exit still resolves this exact tombstone.
            val delay = if (SystemClock.uptimeMillis() - original.cleanupStartedAt < 6000L) 25L else 250L
            main.postDelayed({ original.pollScheduled = false; pollCleanup(original) }, delay)
            return
        }
        if (owner != null && !owner.cleanupSucceeded()) return // permanent honest tombstone
        if (original.service != null) {
            if (!original.serviceStopRequested) {
                original.serviceStopRequested = true
                original.service?.stopOwned(original.id)
            }
            return // onDestroy exact instance acknowledgement completes this path.
        }
        policy.resourcesClosed(original.id)
        if (!policy.canAcknowledge(original.id)) return // real chooser still outstanding
        try {
            ProjectionNativeBridge.nativeOwnerClosed(original.id.value)
        } catch (_: Exception) { return }
        catch (_: LinkageError) { return }
        if (policy.finish(original.id)) operation = null
    }

    private fun onMain(action: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) action() else main.post(action)
    }

    /** Owns every projection object on a dedicated serialized looper. */
    private class Owner(private val context: Context, private val id: ProjectionOperation,
                        private val bounds: ProjectionBounds, consent: Consent,
                        private val policy: ProjectionLifecyclePolicy,
                        private val onFailure: (Int) -> Unit) {
        private val thread = HandlerThread("LanVoxProjection")
        private var handler: Handler? = null
        private var consent: Consent? = consent
        private val stopped = AtomicBoolean(false)
        private val cleaned = AtomicBoolean(false)
        private val cleanupAttempted = AtomicBoolean(false)
        private var projection: MediaProjection? = null
        private var display: VirtualDisplay? = null
        private var reader: ImageReader? = null
        private var generation = 1L
        private var size: ProjectionSize? = null
        private var densityDpi = 0
        private var nextFrameNs = 0L
        private var generationFirstFrame = false
        private var geometryListener: DisplayManager.DisplayListener? = null
        private var registered = false
        private var retryScheduled = false

        private val callback = object : MediaProjection.Callback() {
            override fun onStop() { fail(ProjectionNativeBridge.PROJECTION_REVOKED) }
            override fun onCapturedContentResize(width: Int, height: Int) {
                if (Build.VERSION.SDK_INT >= 34) resize(width, height)
            }
        }

        fun start() {
            try { thread.start() }
            catch (error: Exception) { consent = null; cleaned.set(true); throw error }
            val owner = Handler(thread.looper)
            handler = owner
            if (!owner.post { initialize() }) {
                thread.quitSafely()
                throw IllegalStateException("projection_owner_failed")
            }
        }

        fun requestStop() {
            stopped.set(true)
            handler?.post { cleanup() }
        }

        fun isFinished(): Boolean = !thread.isAlive
        fun cleanupSucceeded(): Boolean = cleaned.get()

        private fun initialize() {
            try {
                if (stopped.get() || !nativeCurrent(id) || !policy.consumeProjection(id)) {
                    fail(ProjectionNativeBridge.CONTEXT_CHANGED); return
                }
                val token = consent ?: run { fail(ProjectionNativeBridge.OWNER_FAILED); return }
                consent = null
                val manager = context.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
                // Exactly once; FGS foreground was already acknowledged on main.
                projection = manager.getMediaProjection(token.code, token.data)
                    ?: run { fail(ProjectionNativeBridge.OWNER_FAILED); return }
                if (stopped.get() || !nativeCurrent(id)) {
                    fail(ProjectionNativeBridge.CONTEXT_CHANGED); return
                }
                projection?.registerCallback(callback, checkNotNull(handler))
                registered = true
                if (!policy.registerCallback(id)) { fail(ProjectionNativeBridge.OWNER_FAILED); return }
                val metrics = currentMetrics() ?: run { fail(ProjectionNativeBridge.SURFACE_FAILED); return }
                densityDpi = metrics.densityDpi
                val initial = bounds.fit(metrics.widthPixels, metrics.heightPixels)
                    ?: run { fail(ProjectionNativeBridge.SURFACE_FAILED); return }
                val initialReader = makeReader(generation, initial)
                reader = initialReader
                size = initial
                if (!ProjectionNativeBridge.nativeSurfaceReady(id.value, generation, initial.width, initial.height)) {
                    fail(ProjectionNativeBridge.SURFACE_FAILED); return
                }
                if (!policy.createDisplay(id) || stopped.get() || !nativeCurrent(id)) {
                    fail(ProjectionNativeBridge.CONTEXT_CHANGED); return
                }
                display = projection?.createVirtualDisplay("LanVox shared screen", initial.width,
                    initial.height, densityDpi, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                    initialReader.surface, null, checkNotNull(handler))
                    ?: run { fail(ProjectionNativeBridge.SURFACE_FAILED); return }
                if (Build.VERSION.SDK_INT < 34) registerGeometryListener()
                armFirstFrameDeadline(generation)
                checkNotNull(handler).postDelayed(watchdog, 250L)
            } catch (_: Exception) { fail(ProjectionNativeBridge.OWNER_FAILED) }
            catch (_: LinkageError) { fail(ProjectionNativeBridge.OWNER_FAILED) }
        }

        private val watchdog = object : Runnable {
            override fun run() {
                if (stopped.get()) return
                if (!nativeCurrent(id)) { fail(ProjectionNativeBridge.CONTEXT_CHANGED); return }
                handler?.postDelayed(this, 250L)
            }
        }

        private fun makeReader(epoch: Long, expected: ProjectionSize): ImageReader {
            val original = ImageReader.newInstance(expected.width, expected.height, PixelFormat.RGBA_8888, 2)
            try {
                original.setOnImageAvailableListener({ available ->
                    // Captured original reader + epoch. Never read a successor's generation.
                    imageAvailable(original, available, epoch, expected)
                }, checkNotNull(handler))
            } catch (error: Exception) { original.close(); throw error }
            return original
        }

        private fun imageAvailable(original: ImageReader, available: ImageReader,
                                   epoch: Long, expected: ProjectionSize) {
            if (stopped.get() || original !== available || reader !== original || generation != epoch) return
            var ticket = 0L
            var image: android.media.Image? = null
            try {
                // Reserve ORIGINAL stamp before acquire. Native permits only one copy.
                ticket = ProjectionNativeBridge.nativeReserveImage(id.value, epoch)
                if (ticket == 0L) {
                    if (!nativeCurrent(id)) fail(ProjectionNativeBridge.CONTEXT_CHANGED)
                    else if (!retryScheduled) {
                        // A transient native try-lock rejection must not leave maxImages2
                        // full forever with no new listener callback. One bounded retry.
                        retryScheduled = true
                        handler?.postDelayed({
                            retryScheduled = false
                            imageAvailable(original, original, epoch, expected)
                        }, maxOf(1L, 1000L / bounds.fps))
                    }
                    return
                }
                image = original.acquireLatestImage() ?: return
                if (stopped.get() || image.format != PixelFormat.RGBA_8888 ||
                    image.width != expected.width || image.height != expected.height ||
                    image.planes.size != 1 || image.timestamp <= 0L) {
                    if (!stopped.get()) fail(ProjectionNativeBridge.INVALID_FRAME)
                    return
                }
                val now = SystemClock.elapsedRealtimeNanos()
                if (now < nextFrameNs) return // close and exact-drop; never burst catchup.
                nextFrameNs = now + 1_000_000_000L / bounds.fps
                val plane = image.planes[0]
                val buffer = plane.buffer
                if (!buffer.isDirect || plane.pixelStride != 4 || plane.rowStride < expected.width * 4) {
                    fail(ProjectionNativeBridge.INVALID_FRAME); return
                }
                val offset = buffer.position()
                val limit = buffer.limit()
                if (offset < 0 || limit < offset || limit > buffer.capacity()) {
                    fail(ProjectionNativeBridge.INVALID_FRAME); return
                }
                val admitted = ProjectionNativeBridge.nativeSubmitImage(id.value, epoch, ticket,
                    buffer, offset, limit, expected.width, expected.height, plane.rowStride,
                    plane.pixelStride, image.format, image.timestamp)
                // Native consumed ticket even on rejected/malformed submit.
                ticket = 0L
                if (admitted) generationFirstFrame = true
                else if (!nativeCurrent(id)) fail(ProjectionNativeBridge.CONTEXT_CHANGED)
            } catch (_: Exception) { fail(ProjectionNativeBridge.OWNER_FAILED) }
            catch (_: LinkageError) { fail(ProjectionNativeBridge.OWNER_FAILED) }
            finally {
                try { image?.close() } catch (_: Exception) { fail(ProjectionNativeBridge.OWNER_FAILED) }
                if (ticket != 0L) {
                    try { ProjectionNativeBridge.nativeDropImage(id.value, epoch, ticket) }
                    catch (_: Exception) { fail(ProjectionNativeBridge.OWNER_FAILED) }
                    catch (_: LinkageError) { fail(ProjectionNativeBridge.OWNER_FAILED) }
                }
            }
        }

        private fun resize(contentWidth: Int, contentHeight: Int) {
            if (stopped.get()) return
            val target = bounds.fit(contentWidth, contentHeight)
                ?: run { fail(ProjectionNativeBridge.SURFACE_FAILED); return }
            if (target == size) return
            try {
                val old = generation
                // Synchronously retire old epoch+observer BEFORE any surface mutation.
                val next = ProjectionNativeBridge.nativeBeginResize(id.value, old)
                if (next <= old || !policy.resize(id, old, next)) {
                    fail(ProjectionNativeBridge.SURFACE_FAILED); return
                }
                display?.surface = null
                val previous = reader
                previous?.setOnImageAvailableListener(null, null)
                previous?.close() // serialized after previous image finally block.
                reader = null
                generation = next
                generationFirstFrame = false
                nextFrameNs = 0L
                val replacement = makeReader(next, target)
                reader = replacement
                size = target
                if (!ProjectionNativeBridge.nativeSurfaceReady(id.value, next, target.width, target.height)) {
                    fail(ProjectionNativeBridge.SURFACE_FAILED); return
                }
                val originalDisplay = display ?: run { fail(ProjectionNativeBridge.SURFACE_FAILED); return }
                originalDisplay.resize(target.width, target.height, densityDpi)
                originalDisplay.surface = replacement.surface
                if (!policy.surfaceReady(id, next)) { fail(ProjectionNativeBridge.CONTEXT_CHANGED); return }
                armFirstFrameDeadline(next)
            } catch (_: Exception) { fail(ProjectionNativeBridge.SURFACE_FAILED) }
            catch (_: LinkageError) { fail(ProjectionNativeBridge.SURFACE_FAILED) }
        }

        private fun armFirstFrameDeadline(epoch: Long) {
            handler?.postDelayed({
                if (!stopped.get() && generation == epoch && !generationFirstFrame)
                    fail(ProjectionNativeBridge.FIRST_FRAME_TIMEOUT)
            }, 10000L)
        }

        @Suppress("DEPRECATION")
        private fun currentMetrics(): DisplayMetrics? {
            val manager = context.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager
            val display = manager.getDisplay(Display.DEFAULT_DISPLAY) ?: return null
            val metrics = DisplayMetrics()
            display.getRealMetrics(metrics)
            return metrics.takeIf { it.widthPixels > 0 && it.heightPixels > 0 && it.densityDpi > 0 }
        }

        private fun registerGeometryListener() {
            val manager = context.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager
            val listener = object : DisplayManager.DisplayListener {
                override fun onDisplayAdded(displayId: Int) { }
                override fun onDisplayRemoved(displayId: Int) {
                    if (displayId == Display.DEFAULT_DISPLAY) fail(ProjectionNativeBridge.SURFACE_FAILED)
                }
                override fun onDisplayChanged(displayId: Int) {
                    if (displayId != Display.DEFAULT_DISPLAY || stopped.get()) return
                    val metrics = currentMetrics()
                    if (metrics == null) { fail(ProjectionNativeBridge.SURFACE_FAILED); return }
                    densityDpi = metrics.densityDpi
                    resize(metrics.widthPixels, metrics.heightPixels)
                }
            }
            geometryListener = listener
            manager.registerDisplayListener(listener, checkNotNull(handler))
        }

        private fun fail(reason: Int) {
            // Native source retirement is immediate even if main cleanup is delayed.
            revoke(id, reason)
            stopped.set(true)
            onFailure(reason)
            handler?.post { cleanup() }
        }

        private fun cleanup() {
            if (!cleanupAttempted.compareAndSet(false, true)) return
            stopped.set(true)
            consent = null
            var success = true
            fun release(action: () -> Unit) {
                try { action() } catch (_: Exception) { success = false }
            }
            handler?.removeCallbacksAndMessages(null)
            geometryListener?.let { listener ->
                release { (context.getSystemService(Context.DISPLAY_SERVICE) as DisplayManager)
                    .unregisterDisplayListener(listener) }
            }
            geometryListener = null
            release { display?.surface = null }
            release { display?.release() }
            display = null
            release { reader?.setOnImageAvailableListener(null, null) }
            release { reader?.close() }
            reader = null
            if (registered) release { projection?.unregisterCallback(callback) }
            registered = false
            release { projection?.stop() }
            projection = null
            cleaned.set(success)
            thread.quitSafely()
        }
    }

    companion object {
        @Volatile private var instance: ProjectionController? = null
        fun get(context: Context): ProjectionController = instance ?: synchronized(this) {
            instance ?: ProjectionController(context.applicationContext).also { instance = it }
        }

        private fun nativeCurrent(id: ProjectionOperation): Boolean = try {
            ProjectionNativeBridge.nativeOperationCurrent(id.value)
        } catch (_: Exception) { false } catch (_: LinkageError) { false }

        private fun revoke(id: ProjectionOperation, reason: Int) {
            try { ProjectionNativeBridge.nativeRevoke(id.value, reason) }
            catch (_: Exception) { } catch (_: LinkageError) { }
        }
    }
}
