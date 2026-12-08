package com.ygvlive.lanvox

/** Plain JVM regression entry point: compile with VoiceLifecyclePolicy.kt, then run this main. */
object VoiceLifecyclePolicyTest {
    private val generationA = "a".repeat(32)
    private val generationB = "b".repeat(32)
    private fun id(operation: Long, generation: String = generationA) = VoiceOperation(generation, operation)

    @JvmStatic fun main(args: Array<String>) {
        strictWireIdentity()
        stopBeforePrepareNeverAcquiresResources()
        permissionAndReadinessStayOwned()
        delayedCallbacksCannotStopReplacement()
        readinessTimeoutAndFocusGainCannotRestore()
        sameTicketRejoinUsesNewGenerationAndOperation()
        maximumOperationCannotWrap()
        println("VoiceLifecyclePolicy: 7 deterministic cases passed")
    }

    private fun strictWireIdentity() {
        check(VoiceOperation.parse(generationA, "1") == id(1))
        check(VoiceOperation.parse(generationA, Long.MAX_VALUE.toString()) == id(Long.MAX_VALUE))
        for (bad in listOf("0", "-1", "+1", "01", "1.0", " 1", "1 ", "9223372036854775808", "9".repeat(20))) {
            check(VoiceOperation.parse(generationA, bad) == null)
        }
        check(VoiceOperation.parse(generationA, 1L) == null)
        check(VoiceOperation.parse("A".repeat(32), "1") == null)
        check(VoiceOperation.parse("a".repeat(31), "1") == null)
        check(VoiceOperation.parse(null, "1") == null)
    }

    // This harness uses the actual production policy before any simulated side effect.
    private class Resources {
        val policy = VoiceLifecyclePolicy()
        var acquired = 0
        var released = 0
        var pending: VoiceOperation? = null
        var service: VoiceOperation? = null
        fun prepare(id: VoiceOperation): Boolean {
            if (!policy.canBegin(id)) return false
            val old = policy.current
            if (old != null) stop(old)
            check(policy.begin(id))
            pending = id
            return true
        }
        fun permissionResult(id: VoiceOperation) {
            if (!policy.isCurrent(id) || pending != id) return
            service = id
            acquired++
        }
        fun serviceAck(id: VoiceOperation): Boolean {
            if (service != id || !policy.isCurrent(id)) return false
            return policy.markReady(id)
        }
        fun stop(id: VoiceOperation) {
            if (!policy.stop(id)) return
            if (service != null) { service = null; released++ }
            pending = null
        }
        fun interrupt(id: VoiceOperation) {
            if (!policy.interrupt(id)) return
            if (service != null) { service = null; released++ }
            pending = null
        }
    }

    private fun stopBeforePrepareNeverAcquiresResources() {
        val resources = Resources()
        resources.stop(id(2))
        check(!resources.prepare(id(1)))
        check(!resources.prepare(id(2)))
        resources.permissionResult(id(2))
        check(resources.acquired == 0)
        check(resources.prepare(id(3)))
        resources.permissionResult(id(3))
        check(resources.acquired == 1)
    }

    private fun permissionAndReadinessStayOwned() {
        val resources = Resources()
        check(resources.prepare(id(1)))
        check(!resources.policy.ready)
        check(!resources.serviceAck(id(1))) // Scheduling is not a foreground acknowledgement.
        resources.stop(id(1))
        resources.permissionResult(id(1)) // Late OS permission grant is powerless.
        check(resources.acquired == 0)
        check(!resources.policy.markReady(id(1)))
        check(resources.prepare(id(2)))
        resources.permissionResult(id(2))
        check(!resources.policy.ready)
        check(resources.serviceAck(id(2)))
        check(resources.policy.ready)
    }

    private fun delayedCallbacksCannotStopReplacement() {
        val resources = Resources()
        resources.prepare(id(1))
        resources.permissionResult(id(1))
        check(resources.serviceAck(id(1)))
        resources.prepare(id(2))
        resources.permissionResult(id(2))
        check(resources.serviceAck(id(2)))
        val before = resources.released
        resources.stop(id(1))
        resources.interrupt(id(1)) // Old service destroy, focus listener or notification.
        check(!resources.serviceAck(id(1)))
        check(resources.released == before)
        check(resources.policy.isCurrent(id(2)) && resources.policy.ready)
        resources.stop(id(2))
        resources.stop(id(2))
        check(resources.acquired == resources.released)
    }

    private fun readinessTimeoutAndFocusGainCannotRestore() {
        val resources = Resources()
        resources.prepare(id(1))
        resources.permissionResult(id(1))
        resources.interrupt(id(1)) // 4s readiness timer, focus loss, or Activity destruction.
        check(!resources.serviceAck(id(1)))
        check(!resources.policy.markReady(id(1))) // Later focus GAIN cannot reopen.
        check(!resources.prepare(id(1)))
        check(resources.policy.current == null && !resources.policy.ready)
        check(resources.acquired == resources.released)
        check(resources.prepare(id(2))) // Only explicit new operation resumes.
    }

    private fun sameTicketRejoinUsesNewGenerationAndOperation() {
        val policy = VoiceLifecyclePolicy()
        check(policy.begin(id(1)))
        check(!policy.stop(id(1, generationB)))
        check(policy.isCurrent(id(1)))
        check(policy.begin(id(2, generationB)))
        check(!policy.markReady(id(1)))
        check(!policy.interrupt(id(1)))
        check(!policy.begin(id(2)))
        check(policy.stop(id(3, generationA))) // Cancellation can precede a new prepare.
        check(!policy.begin(id(3, generationA)))
        check(!policy.begin(id(3, generationB)))
    }

    private fun maximumOperationCannotWrap() {
        val policy = VoiceLifecyclePolicy()
        check(policy.begin(id(Long.MAX_VALUE)))
        check(policy.stop(id(Long.MAX_VALUE)))
        check(!policy.begin(id(1)))
        check(!policy.begin(id(Long.MAX_VALUE)))
    }
}
