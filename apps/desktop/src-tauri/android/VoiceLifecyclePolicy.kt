package com.ygvlive.lanvox

/** Strict private wire identity. Decimal strings avoid JS/JSON precision loss. */
internal data class VoiceOperation(val generation: String, val operation: Long) {
    companion object {
        fun parse(generation: Any?, operation: Any?): VoiceOperation? {
            if (generation !is String || generation.length != 32 ||
                !generation.matches(Regex("[0-9a-f]{32}"))) return null
            if (operation !is String || operation.length !in 1..19 ||
                !operation.matches(Regex("[1-9][0-9]{0,18}"))) return null
            val value = operation.toLongOrNull() ?: return null
            return VoiceOperation(generation, value)
        }
    }
}

/** Main-looper confined, Android-free authority. A retired operation never opens again. */
internal class VoiceLifecyclePolicy {
    private var highWater = 0L
    private var highWaterGeneration: String? = null
    var current: VoiceOperation? = null
        private set
    var ready = false
        private set

    fun canBegin(id: VoiceOperation): Boolean = id.operation > highWater

    fun begin(id: VoiceOperation): Boolean {
        if (!canBegin(id)) return false
        highWater = id.operation
        highWaterGeneration = id.generation
        current = id
        ready = false
        return true
    }

    fun isCurrent(id: VoiceOperation): Boolean = current == id

    fun markReady(id: VoiceOperation): Boolean {
        if (!isCurrent(id)) return false
        ready = true
        return true
    }

    /** Returns false for stale/mismatched stop; higher stop records a pre-prepare tombstone. */
    fun stop(id: VoiceOperation): Boolean {
        if (id.operation < highWater ||
            (id.operation == highWater && id.generation != highWaterGeneration)) return false
        highWater = id.operation
        highWaterGeneration = id.generation
        current = null
        ready = false
        return true
    }

    fun interrupt(id: VoiceOperation): Boolean {
        if (!isCurrent(id)) return false
        return stop(id)
    }
}
