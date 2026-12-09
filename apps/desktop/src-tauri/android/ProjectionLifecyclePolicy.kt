package com.ygvlive.lanvox

/** No OS objects or grant: native manager validates this original opaque ID. */
internal data class ProjectionOperation(val value: String) {
    companion object {
        fun parse(value: Any?): ProjectionOperation? =
            (value as? String)?.takeIf { it.matches(Regex("[0-9a-f]{32}")) }
                ?.let(::ProjectionOperation)
    }
}

internal data class ProjectionSize(val width: Int, val height: Int)

internal data class ProjectionBounds(val width: Int, val height: Int, val fps: Int) {
    fun valid(): Boolean = width in 1..1280 && height in 1..1280 &&
        width.toLong() * height <= 921600L && fps in 1..30

    /** Preserve actual aspect inside strict configured rectangle; never swap bounds. */
    fun fit(contentWidth: Int, contentHeight: Int): ProjectionSize? {
        if (!valid() || contentWidth <= 0 || contentHeight <= 0) return null
        val numerator: Long
        val denominator: Long
        if (contentWidth <= width && contentHeight <= height) {
            numerator = 1L; denominator = 1L
        } else if (width.toLong() * contentHeight <= height.toLong() * contentWidth) {
            numerator = width.toLong(); denominator = contentWidth.toLong()
        } else {
            numerator = height.toLong(); denominator = contentHeight.toLong()
        }
        val w = (contentWidth.toLong() * numerator / denominator).toInt()
        val h = (contentHeight.toLong() * numerator / denominator).toInt()
        if (w !in 1..width || h !in 1..height || w.toLong() * h > 921600L) return null
        return ProjectionSize(w, h)
    }
}

internal enum class ServiceDestructionDisposition { STALE, ALREADY_STOPPING, UNEXPECTED }

/** Short synchronized transitions only; no platform/native calls under this monitor. */
internal class ProjectionLifecyclePolicy {
    enum class Phase { CONSENT_PENDING, STARTING, WAITING_FRAME, RESIZE_PENDING, STOPPING }
    @Volatile var current: ProjectionOperation? = null
        private set
    @Volatile var phase: Phase? = null
        private set
    @Volatile var pickerOutstanding = false
        private set
    @Volatile var foreground = false
        private set
    @Volatile var projectionConsumed = false
        private set
    @Volatile var callbackRegistered = false
        private set
    @Volatile var displayCreated = false
        private set
    @Volatile var generation = 1L
        private set
    private var resourcesClosed = false
    private var lastClosed: ProjectionOperation? = null

    @Synchronized fun begin(id: ProjectionOperation): Boolean {
        if (current != null || pickerOutstanding || id == lastClosed) return false
        current = id
        phase = Phase.CONSENT_PENDING
        pickerOutstanding = true
        foreground = false
        projectionConsumed = false
        callbackRegistered = false
        displayCreated = false
        resourcesClosed = false
        generation = 1L
        return true
    }

    @Synchronized fun current(id: ProjectionOperation): Boolean = current == id && phase != Phase.STOPPING

    /** A rejected different ID owns no resources here; current ID retains every barrier. */
    @Synchronized fun canAcknowledgeUnscheduled(id: ProjectionOperation): Boolean = current != id

    /** Consume actual result once, even if the original operation was cancelled. */
    @Synchronized fun consentResult(id: ProjectionOperation, granted: Boolean, nativeCurrent: Boolean): Boolean {
        if (current != id || !pickerOutstanding) return false
        pickerOutstanding = false
        if (phase != Phase.CONSENT_PENDING || !granted || !nativeCurrent) {
            phase = Phase.STOPPING
            return false
        }
        phase = Phase.STARTING
        return true
    }

    @Synchronized fun foregroundReady(id: ProjectionOperation): Boolean {
        if (!current(id) || phase != Phase.STARTING || foreground) return false
        foreground = true
        return true
    }

    @Synchronized fun consumeProjection(id: ProjectionOperation): Boolean {
        if (!current(id) || !foreground || projectionConsumed) return false
        projectionConsumed = true
        return true
    }

    @Synchronized fun registerCallback(id: ProjectionOperation): Boolean {
        if (!current(id) || !projectionConsumed || callbackRegistered) return false
        callbackRegistered = true
        return true
    }

    @Synchronized fun createDisplay(id: ProjectionOperation): Boolean {
        if (!current(id) || !callbackRegistered || displayCreated) return false
        displayCreated = true
        phase = Phase.WAITING_FRAME
        return true
    }

    @Synchronized fun resize(id: ProjectionOperation, expected: Long, next: Long): Boolean {
        if (!current(id) || !displayCreated || generation != expected ||
            next <= expected || next <= 0L) return false
        generation = next
        phase = Phase.RESIZE_PENDING
        return true
    }

    @Synchronized fun surfaceReady(id: ProjectionOperation, expected: Long): Boolean {
        if (!current(id) || generation != expected || !displayCreated) return false
        phase = Phase.WAITING_FRAME
        return true
    }

    @Synchronized fun stop(id: ProjectionOperation): Boolean {
        if (current != id) return false
        phase = Phase.STOPPING
        return true
    }

    /** Distinguish onDestroy caused by our exact stop from an unexpected loss. */
    @Synchronized fun serviceDestroyed(id: ProjectionOperation): ServiceDestructionDisposition = when {
        current != id -> ServiceDestructionDisposition.STALE
        phase == Phase.STOPPING -> ServiceDestructionDisposition.ALREADY_STOPPING
        else -> ServiceDestructionDisposition.UNEXPECTED
    }

    /** Used only after launcher unregister + original Activity destruction. */
    @Synchronized fun pickerDestroyed(id: ProjectionOperation): Boolean {
        if (current != id || !pickerOutstanding) return false
        pickerOutstanding = false
        phase = Phase.STOPPING
        return true
    }

    @Synchronized fun resourcesClosed(id: ProjectionOperation) {
        if (current == id) resourcesClosed = true
    }

    @Synchronized fun canAcknowledge(id: ProjectionOperation): Boolean = current == id &&
        phase == Phase.STOPPING && !pickerOutstanding && resourcesClosed

    @Synchronized fun finish(id: ProjectionOperation): Boolean {
        if (!canAcknowledge(id)) return false
        lastClosed = id
        current = null
        phase = null
        return true
    }
}
