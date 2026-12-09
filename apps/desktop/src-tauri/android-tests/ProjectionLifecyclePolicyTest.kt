package com.ygvlive.lanvox

/** Pure JVM tests of the production policy, not proof of MediaProjection/OS behaviour. */
object ProjectionLifecyclePolicyTest {
    private fun id(number: Int) = checkNotNull(ProjectionOperation.parse(number.toString(16).padStart(32, '0')))

    @JvmStatic fun main(args: Array<String>) {
        wireAndBounds()
        realConsentRequired()
        cancelledPickerRetainsBarrier()
        lateAndDuplicateResultsCannotAcquire()
        foregroundBeforeProjectionAndCallbackBeforeDisplay()
        adapterSequenceAndResizeDoNotAcquireAgain()
        foregroundFailureCannotStart()
        resizeUsesOriginalDisplayAndNewEpoch()
        delayedNotificationCannotStopSuccessor()
        actualCleanupAndPickerBothRequired()
        destructionResolvesOnlyOriginalPicker()
        noAutomaticRestartOrTokenReuse()
        maximumGenerationCannotWrap()
        rejectedUnscheduledAcknowledgesOnlyOriginalWithoutResources()
        serviceDestructionPreservesStopAndFailsUnexpectedLoss()
        println("ProjectionLifecyclePolicy: 15 deterministic cases passed")
    }

    private fun wireAndBounds() {
        check(ProjectionOperation.parse("a".repeat(32)) != null)
        for (bad in listOf(null, 1L, "A".repeat(32), "a".repeat(31), "a".repeat(33), " "+"a".repeat(32))) {
            check(ProjectionOperation.parse(bad) == null)
        }
        val landscape = ProjectionBounds(1280, 720, 15)
        check(landscape.valid())
        check(landscape.fit(1920, 1080) == ProjectionSize(1280, 720))
        check(landscape.fit(1080, 1920) == ProjectionSize(405, 720))
        check(landscape.fit(320, 240) == ProjectionSize(320, 240))
        check(landscape.fit(Int.MAX_VALUE, Int.MAX_VALUE) == ProjectionSize(720, 720))
        check(landscape.fit(1, Int.MAX_VALUE) == null) // cannot preserve aspect as positive integer pixels
        check(landscape.fit(0, 100) == null)
        check(landscape.fit(-1, 100) == null)
        check(ProjectionBounds(720, 1280, 30).fit(1080, 1920) == ProjectionSize(720, 1280))
        for (bad in listOf(ProjectionBounds(1280, 1280, 15), ProjectionBounds(1281, 1, 1),
            ProjectionBounds(1, 1, 0), ProjectionBounds(1, 1, 31), ProjectionBounds(0, 1, 1))) {
            check(!bad.valid())
            check(bad.fit(1920, 1080) == null)
        }
    }

    private fun realConsentRequired() {
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        check(!p.foregroundReady(a))
        check(!p.consumeProjection(a))
        check(p.begin(a))
        check(p.pickerOutstanding)
        check(!p.foregroundReady(a))
        check(!p.consumeProjection(a))
        check(!p.consentResult(a, granted = false, nativeCurrent = true))
        check(!p.foregroundReady(a))
        check(!p.consumeProjection(a))
        check(p.phase == ProjectionLifecyclePolicy.Phase.STOPPING)
        check(!p.pickerOutstanding)
    }

    private fun cancelledPickerRetainsBarrier() {
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        check(p.begin(a))
        check(p.stop(a)) // local timeout/room departure cannot dismiss OS picker
        p.resourcesClosed(a)
        check(!p.finish(a))
        check(!p.begin(id(2)))
        check(!p.consentResult(a, granted = true, nativeCurrent = false))
        check(p.canAcknowledge(a))
        check(p.finish(a))
        check(p.begin(id(2)))
    }

    private fun lateAndDuplicateResultsCannotAcquire() {
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        check(p.begin(a))
        check(!p.consentResult(id(2), true, true))
        check(p.pickerOutstanding)
        check(p.consentResult(a, true, true))
        check(!p.consentResult(a, true, true))
        check(p.foregroundReady(a))
        check(p.consumeProjection(a))
        check(!p.consumeProjection(a))
        check(!p.foregroundReady(a))
    }

    private fun foregroundBeforeProjectionAndCallbackBeforeDisplay() {
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        check(p.begin(a)); check(p.consentResult(a, true, true))
        check(!p.consumeProjection(a))
        check(!p.registerCallback(a))
        check(!p.createDisplay(a))
        check(p.foregroundReady(a))
        check(!p.registerCallback(a))
        check(p.consumeProjection(a))
        check(!p.createDisplay(a))
        check(p.registerCallback(a))
        check(p.createDisplay(a))
        check(!p.registerCallback(a))
        check(!p.createDisplay(a))
        check(p.phase == ProjectionLifecyclePolicy.Phase.WAITING_FRAME)
    }

    private fun adapterSequenceAndResizeDoNotAcquireAgain() {
        // Injected effects use the production policy. This does not execute Android APIs.
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        val calls = mutableListOf<String>()
        fun effect(name: String, transition: () -> Boolean) {
            check(transition()); calls += name
        }
        effect("picker") { p.begin(a) }
        check(p.consentResult(a, true, true))
        effect("foreground_ack") { p.foregroundReady(a) }
        effect("get_projection") { p.consumeProjection(a) }
        effect("register_callback") { p.registerCallback(a) }
        calls += "surface_ready_1"
        effect("create_virtual_display") { p.createDisplay(a) }
        effect("retire_epoch_1") { p.resize(a, 1, 2) }
        calls += "set_surface_null"
        calls += "reader_close_1"
        calls += "reader_create_2"
        calls += "surface_ready_2"
        calls += "resize_original_display"
        calls += "set_surface_2"
        check(p.surfaceReady(a, 2))
        check(!p.createDisplay(a)); check(!p.consumeProjection(a))
        check(calls == listOf("picker", "foreground_ack", "get_projection", "register_callback",
            "surface_ready_1", "create_virtual_display", "retire_epoch_1", "set_surface_null",
            "reader_close_1", "reader_create_2", "surface_ready_2", "resize_original_display", "set_surface_2"))
        check(p.stop(a)); calls += "revoke"
        check(!p.canAcknowledge(a)); check(!p.begin(id(2)))
        calls += "resources_released_and_owner_exited"
        p.resourcesClosed(a)
        check(p.finish(a)); calls += "owner_closed"
        check(calls.indexOf("revoke") < calls.indexOf("resources_released_and_owner_exited"))
        check(calls.last() == "owner_closed")
    }

    private fun foregroundFailureCannotStart() {
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        check(p.begin(a)); check(p.consentResult(a, true, true))
        check(p.stop(a)) // real startForeground throws before acknowledgement
        check(!p.foregroundReady(a))
        check(!p.consumeProjection(a))
        check(!p.registerCallback(a))
        check(!p.createDisplay(a))
    }

    private fun running(): Pair<ProjectionLifecyclePolicy, ProjectionOperation> {
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        check(p.begin(a)); check(p.consentResult(a, true, true)); check(p.foregroundReady(a))
        check(p.consumeProjection(a)); check(p.registerCallback(a)); check(p.createDisplay(a))
        return p to a
    }

    private fun resizeUsesOriginalDisplayAndNewEpoch() {
        val (p, a) = running()
        check(p.resize(a, 1, 2))
        check(p.generation == 2L)
        check(!p.surfaceReady(a, 1))
        check(!p.resize(a, 1, 3))
        check(!p.createDisplay(a)) // resize cannot acquire a second VD
        check(!p.consumeProjection(a)) // or reuse token for a second projection
        check(p.surfaceReady(a, 2))
        check(p.resize(a, 2, 3))
        check(p.surfaceReady(a, 3))
        check(p.stop(a))
        check(!p.resize(a, 3, 4))
        check(!p.surfaceReady(a, 3))
    }

    private fun delayedNotificationCannotStopSuccessor() {
        val (p, a) = running()
        check(p.stop(a)); p.resourcesClosed(a); check(p.finish(a))
        val b = id(2)
        check(p.begin(b)); check(p.consentResult(b, true, true)); check(p.foregroundReady(b))
        check(!p.stop(a))
        check(p.current(b))
        check(p.consumeProjection(b))
        check(!p.consentResult(a, true, true))
        check(!p.pickerDestroyed(a))
        check(p.current(b))
    }

    private fun actualCleanupAndPickerBothRequired() {
        val (p, a) = running()
        p.resourcesClosed(a)
        check(!p.canAcknowledge(a)) // normal activity is not stopping
        check(p.stop(a))
        // A separate policy has an owner that never actually exits: no acknowledgement.
        val (blocked, b) = running()
        check(blocked.stop(b))
        check(!blocked.finish(b))
        blocked.resourcesClosed(id(2))
        check(!blocked.finish(b))
        check(!blocked.begin(id(2)))
        check(p.finish(a))
    }

    private fun destructionResolvesOnlyOriginalPicker() {
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        check(p.begin(a))
        check(!p.pickerDestroyed(id(2)))
        check(p.pickerOutstanding)
        check(p.pickerDestroyed(a))
        check(!p.pickerOutstanding)
        check(!p.consentResult(a, true, true))
        p.resourcesClosed(a)
        check(p.finish(a))
    }

    private fun noAutomaticRestartOrTokenReuse() {
        val (p, a) = running()
        check(p.stop(a)); p.resourcesClosed(a); check(p.finish(a))
        check(!p.begin(a))
        check(!p.foregroundReady(a))
        check(!p.consumeProjection(a))
        check(p.current == null)
        val b = id(2)
        check(p.begin(b))
        check(!p.consentResult(b, true, false)) // new room/native media mismatch is terminal
        check(!p.consumeProjection(b))
    }

    private fun maximumGenerationCannotWrap() {
        val (p, a) = running()
        check(p.resize(a, 1, Long.MAX_VALUE))
        check(!p.resize(a, Long.MAX_VALUE, Long.MIN_VALUE))
        check(!p.resize(a, Long.MAX_VALUE, 0))
        check(!p.resize(a, Long.MAX_VALUE, Long.MAX_VALUE))
        check(p.generation == Long.MAX_VALUE)
    }

    private fun rejectedUnscheduledAcknowledgesOnlyOriginalWithoutResources() {
        val p = ProjectionLifecyclePolicy()
        val a = id(1)
        val b = id(2)
        check(p.canAcknowledgeUnscheduled(a)) // late prepare, already native-revoked
        check(p.begin(a))
        check(!p.canAcknowledgeUnscheduled(a)) // duplicate while actual chooser outstanding
        check(p.canAcknowledgeUnscheduled(b)) // rejected new ID has no Java resources
        check(p.current == a && p.pickerOutstanding)
        check(p.stop(a))
        p.resourcesClosed(a)
        check(!p.canAcknowledgeUnscheduled(a)) // local cancellation cannot dismiss picker
        check(!p.finish(a))
        check(!p.consentResult(a, true, false))
        check(p.finish(a))
        check(p.canAcknowledgeUnscheduled(a)) // exact stopped/released late repeat is harmless
        check(p.begin(b))
        check(p.canAcknowledgeUnscheduled(a))
        check(!p.canAcknowledgeUnscheduled(b))
        check(p.current == b && p.pickerOutstanding)
    }

    private fun serviceDestructionPreservesStopAndFailsUnexpectedLoss() {
        val (stopping, a) = running()
        check(stopping.serviceDestroyed(a) == ServiceDestructionDisposition.UNEXPECTED)
        check(stopping.stop(a))
        check(stopping.serviceDestroyed(a) == ServiceDestructionDisposition.ALREADY_STOPPING)
        check(stopping.phase == ProjectionLifecyclePolicy.Phase.STOPPING)
        check(!stopping.canAcknowledge(a)) // destruction does not claim resource cleanup
        stopping.resourcesClosed(a)
        check(stopping.canAcknowledge(a))

        val (unexpected, b) = running()
        check(unexpected.serviceDestroyed(b) == ServiceDestructionDisposition.UNEXPECTED)
        check(unexpected.stop(b)) // controller turns unexpected destruction into exact-op failure
        check(unexpected.phase == ProjectionLifecyclePolicy.Phase.STOPPING)
        check(!unexpected.canAcknowledge(b))
        unexpected.resourcesClosed(b)
        check(unexpected.canAcknowledge(b))

        val (successor, current) = running()
        check(successor.serviceDestroyed(id(99)) == ServiceDestructionDisposition.STALE)
        check(successor.current(current))
    }
}
