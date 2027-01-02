package tv.plurx.app.player

import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.SharedDecisionClient
import tv.plurx.app.data.SharedFixture
import tv.plurx.app.data.SharedSelection
import tv.plurx.app.data.SharedStartedDirect

// Synthetic B through the actual authenticated client and a recording renderer.
// Protocol and ordering evidence only: no Source, relay or device playback.
class SharedPlaybackOwnerTest {
    private class Renderer(private val log: MutableList<String>, private val rejectAttach: Boolean = false) : SharedRenderer {
        var position = 0L; var active = false; var presented = true
        var startDescriptor: tv.plurx.app.data.HlsStart? = null
        var window: LongRange? = null
        var durationMs = 90_000L
        override fun attachHls(url: String, positionMs: Long, playWhenReady: Boolean, start: tv.plurx.app.data.HlsStart) { if (rejectAttach) error("decoder allocation failed"); log += "attach hls $url @$positionMs"; position = positionMs; active = playWhenReady; startDescriptor = start }
        override fun attachDirect(url: String, positionMs: Long, playWhenReady: Boolean) { if (rejectAttach) error("decoder allocation failed"); log += "attach direct $url @$positionMs"; position = positionMs; active = playWhenReady }
        override fun seekTo(positionMs: Long) { log += "seek $positionMs"; position = positionMs }
        override fun setPlaying(playing: Boolean) { log += "playing $playing"; active = playing }
        override fun snapshot() = SharedRendererSnapshot(position, position + 4_000, durationMs, active, RenderState.RENDERING, framePresented = presented, seekableFilmRangeMs = window)
        override fun release() { log += "release" }
        // These owners never declare a Shared successor, so nothing primes one.
        override fun prepareSuccessor(url: String, positionMs: Long, textEnabled: Boolean, start: tv.plurx.app.data.HlsStart) = error("no successor without the declaration")
        override fun successorSnapshot(): SharedSuccessorSnapshot? = null
        override fun parkSuccessor(positionMs: Long) = error("no successor")
        override fun switchToSuccessor() = error("no successor")
        override fun restorePredecessor() = error("no successor")
        override fun releasePredecessor() = error("no successor")
        override fun releaseSuccessor() = error("no successor")
    }

    @Test fun boundedRangeStartPassesItsDescriptorAndOutsideSeekReopens(): Unit = runBlocking {
        val f = SharedFixture("207"); f.login()
        f.startReply = { index, _ ->
            val legacy = Json.parseToJsonElement(f.hlsReply(index)).jsonObject
            JsonObject(legacy + mapOf("vod" to JsonPrimitive(false), "start_seconds" to JsonPrimitive(5_398.0),
                "media_origin_ms" to JsonPrimitive(5_398_000), "duration_ms" to JsonPrimitive(7_200_000))).toString()
        }
        val renderer = Renderer(f.log)
        renderer.window = 5_398_000L..5_428_000L
        renderer.durationMs = 7_200_000
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        owner.start(f.plan(f.context(), resumeMs = 5_400_000))
        assertEquals(5_398_000L, renderer.startDescriptor?.media_origin_ms)
        assertEquals(5_400_000L, renderer.position)
        owner.seek(5_405_000)
        assertTrue(f.log.contains("seek 5405000"))
        val starts = f.starts
        owner.seek(6_000_000)
        assertEquals(starts + 1, f.starts)
        assertFalse(f.log.contains("seek 6000000"))
        owner.stop()
    }

    @Test fun admittedSharedStartKeepsActualPlayFocusThroughOwnerBusyAndRecordsBeforeTransfer(): Unit = runBlocking {
        val f = SharedFixture("211"); f.login()
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, Renderer(f.log))
        val navigation = tv.plurx.app.remote.RemoteNavigationCoordinator()
        navigation.enter("preplay", "details") { true }
        navigation.viewport = androidx.compose.ui.geometry.Rect(0f, 0f, 100f, 100f)
        navigation.setOrder("preplay", listOf("back", "play"))
        navigation.register("preplay", "play", tv.plurx.app.remote.RemoteNavigationCoordinator.Entry("actual-play", "Play", androidx.compose.ui.geometry.Rect(0f, 0f, 50f, 50f), {}) { tv.plurx.app.remote.RemoteOutcome.Unsupported })
        navigation.nativeFocus("preplay", "play", "actual-play", true)
        val snapshot = navigation.context
        val guard = tv.plurx.app.remote.RemoteReceiverGuard()
        val grant = java.util.UUID.randomUUID().toString()
        val target = tv.plurx.app.remote.RemoteTarget(java.util.UUID.randomUUID().toString(), java.util.UUID.randomUUID().toString(), java.util.UUID.randomUUID().toString())
        val control = java.util.UUID.randomUUID().toString()
        val context = tv.plurx.app.remote.RemoteReceiverGuard.Context(grant, target, control, snapshot.revision, snapshot.focusRevision, null)
        guard.setContext(context)
        val credit = guard.mint(tv.plurx.app.remote.RemoteCreditKind.Interaction, 100)!!
        val command = tv.plurx.app.remote.RemoteCommand(target, grant, control, 1, credit.nonce, snapshot.revision, snapshot.focusRevision, tv.plurx.app.remote.RemoteAction("select"))
        val binding = tv.plurx.app.remote.RemoteDeferredBinding("preplay", "controller", "full-reference")
        val permit = (guard.reserve(command, binding, 200) as tv.plurx.app.remote.RemoteReservation.Admitted).permit
        f.startReply = { index, _ ->
            assertTrue(owner.starting.value)
            assertEquals(snapshot, navigation.context)
            assertEquals("play", navigation.focusedControl)
            assertNull(navigation.requestedFocus)
            f.hlsReply(index)
        }
        assertEquals(tv.plurx.app.remote.RemoteOutcome.Applied, owner.startRemote(f.plan(f.context())) { navigation.context == snapshot && guard.permits(permit, binding, 300) })
        assertEquals(snapshot, navigation.context)
        assertEquals("play", navigation.focusedControl)
        assertFalse(owner.starting.value)
        assertEquals("applied", guard.complete(permit, binding, 400, tv.plurx.app.remote.RemoteOutcome.Applied)?.outcome)
        navigation.enter("player", "playback") { true }
        guard.setContext(context.copy(contextRevision = navigation.context.revision, focusRevision = navigation.context.focusRevision))
        assertEquals("applied", guard.retainedResult(command, 500)?.outcome)
        owner.stop()
    }
    @Test fun expiredRemoteStartCleansLateOfferWithoutRendererAndFreshRetryUsesNewRequest(): Unit = runBlocking {
        val f = SharedFixture("209"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        var admitted = true
        f.startReply = { index, _ -> admitted = false; f.hlsReply(index) }
        val first = f.plan(f.context())
        assertTrue(runCatching { owner.startRemote(first) { admitted } }.isFailure)
        assertNull(owner.currentSession)
        assertFalse(f.log.any { it.startsWith("attach") })
        assertTrue(f.log.contains("delete ${f.session(1)}"))
        assertTrue(owner.remoteStartAvailable)
        admitted = true
        f.startReply = { index, _ -> f.hlsReply(index) }
        val prepared = f.plan(f.context())
        val retry = tv.plurx.app.data.sharedPlaybackPlan(prepared.subject, SharedDecisionClient.Result(prepared.decision, prepared.caps), prepared.selection, prepared.request.playback_id, java.util.UUID.randomUUID().toString(), false)
        assertNotEquals(first.request.request_id, retry.request.request_id)
        assertEquals(tv.plurx.app.remote.RemoteOutcome.Applied, owner.startRemote(retry) { admitted })
        owner.stop()
    }

    @Test fun remotePauseChecksAfterControlAndLocalStopPausesBeforeCleanupRuns(): Unit = runBlocking {
        val f = SharedFixture("210"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        owner.start(f.plan(f.context()))
        var admitted = true
        f.control = { _, body -> admitted = false; 200 to f.accepted(body) }
        assertEquals(tv.plurx.app.remote.RemoteOutcome.Unavailable, owner.setPlayingRemote(false) { admitted })
        assertFalse(renderer.active)
        val cleanup = owner.beginStop()
        assertFalse(renderer.active)
        assertFalse(cleanup.isCompleted)
        assertSame(cleanup, owner.beginStop())
        cleanup.join()
        assertTrue(f.log.contains("delete ${f.session(1)}"))
    }

    @Test fun rendererSetupFailureEndsTheStartedSessionForHlsAndDirect(): Unit = runBlocking {
        for (direct in listOf(false, true)) {
            val f = SharedFixture(if (direct) "206" else "205"); f.login()
            val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, Renderer(f.log, rejectAttach = true))
            val plan = f.plan(f.context(), if (direct) "direct_play" else "remux", allowDirect = direct)
            assertTrue(runCatching { owner.start(plan) }.isFailure)
            assertEquals(listOf("start", "delete ${f.session(1)}"), f.log)
            assertNull(owner.currentSession)
            owner.stop()
        }
    }

    @Test fun noRenderedFrameNeverWritesZeroHistoryOnTickOrClose(): Unit = runBlocking {
        val f = SharedFixture("207"); f.login()
        val renderer = Renderer(f.log).also { it.presented = false }
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        owner.start(f.plan(f.context()))
        renderer.position = 0
        owner.tickNow(progress = true)
        owner.stop()
        assertFalse(f.log.any { it.startsWith("progress") })
        assertEquals("delete ${f.session(1)}", f.log.last())
    }

    @Test fun frameEvidenceCarriesPreparedProofAndRejectsOldAttachmentCallbacks() {
        val evidence = SharedFrameEvidence()
        val predecessor = evidence.attach()
        evidence.frameRendered(predecessor)
        val retained = evidence.presented
        val successor = evidence.attach(alreadyPresented = true)
        assertTrue(evidence.presented) // No second callback is required after a proven switch.
        val rollback = evidence.attach(alreadyPresented = retained)
        assertTrue(evidence.presented)
        assertFalse(evidence.accepts(successor))
        val reopened = evidence.attach()
        evidence.frameRendered(predecessor)
        evidence.frameRendered(successor)
        evidence.frameRendered(rollback)
        assertFalse(evidence.presented) // Late old-item callbacks cannot save a new session's zero.
        evidence.frameRendered(reopened)
        assertTrue(evidence.presented)
    }

    @Test fun pauseDuringBlockedReportPreservesTheNewerIntent(): Unit = runBlocking {
        val f = SharedFixture("215"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        val release = java.util.concurrent.CountDownLatch(1)
        try {
            owner.start(f.plan(f.context()))
            f.control = { _, body -> release.await(5, java.util.concurrent.TimeUnit.SECONDS); 200 to f.accepted(body) }
            val beat = owner.launch { tickNow(false) }
            kotlinx.coroutines.withTimeout(2_000) { while (f.controls == 0) kotlinx.coroutines.yield() }
            val pause = owner.launch { setPlaying(false) }
            kotlinx.coroutines.yield()
            assertFalse(renderer.active)
            release.countDown()
            beat.join(); pause.join()
            assertFalse(renderer.active)
            assertEquals("hold", f.body("control ${f.session(1)}", 1)["demand"]!!.jsonPrimitive.content)
        } finally { release.countDown(); owner.stop() }
    }

    @Test fun reconnectingPlaysBufferUntilTheSameExchangeSucceeds(): Unit = runBlocking {
        val f = SharedFixture("216"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        try {
            owner.start(f.plan(f.context()))
            f.control = { n, body ->
                if (n == 1) 503 to """{"code":"sharing_source_reconnecting","retry_after_ms":100}"""
                else 200 to f.accepted(body)
            }
            val tick = owner.launch { tickNow(false) }
            kotlinx.coroutines.withTimeout(2_000) { owner.reconnecting.first { it } }
            assertTrue(renderer.active)
            assertNull(owner.failure.value)
            tick.join()
            assertFalse(owner.reconnecting.value)
            assertEquals(2, f.controls)
            assertEquals(1, f.bodies.filter { it.first.startsWith("control") }.map { it.second }.distinct().size)
            assertEquals(1, f.starts)
        } finally { owner.stop() }
    }

    @Test fun confirmedEndImmediatelyStopsBufferedPlaybackAndForbidsAutomaticReopen(): Unit = runBlocking {
        val f = SharedFixture("218"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        try {
            owner.start(f.plan(f.context()))
            f.control = { _, _ -> 404 to """{"code":"title_removed","persistence":"terminal"}""" }
            owner.tickNow(false)
            assertFalse(renderer.active)
            assertTrue(owner.revoked.value)
            owner.setPlaying(true)
            owner.seek(20_000)
            assertNull(owner.rendererFailed(502, "late failure"))
            assertFalse(renderer.active)
            assertEquals(1, f.starts)
        } finally { owner.stop() }
    }

    @Test fun queuedRangeEndCannotRestartRetiredReplay() = queuedRangeEnd(retire = true)

    @Test fun queuedRangeEndIgnoresReplacedAttachment() = queuedRangeEnd(retire = false)

    private fun queuedRangeEnd(retire: Boolean): Unit = runBlocking {
        val f = SharedFixture("432"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        val release = java.util.concurrent.CountDownLatch(1)
        val frames = SharedFrameEvidence()
        try {
            f.startReply = { index, _ ->
                val wire = Json.parseToJsonElement(f.hlsReply(index)).jsonObject
                JsonObject(wire + mapOf("vod" to JsonPrimitive(false), "media_origin_ms" to JsonPrimitive(0L))).toString()
            }
            owner.start(f.plan(f.context(), selection = SharedSelection(PlaybackQuality.Auto, subtitle = 4)))
            val original = frames.attach()
            f.control = { _, body ->
                release.await(5, java.util.concurrent.TimeUnit.SECONDS)
                if (retire) 410 to """{"code":"session_ended"}""" else 200 to f.accepted(body)
            }
            val restore = owner.restoreSubtitle(null)
            kotlinx.coroutines.withTimeout(2_000) { while (f.controls == 0) kotlinx.coroutines.yield() }
            renderer.position = 42_000
            assertFalse(sharedTitleEnded(false, renderer.position, renderer.durationMs))
            val ended = async(start = CoroutineStart.UNDISPATCHED) {
                owner.rangeEnded { frames.accepts(original) }
            }
            assertFalse(ended.isCompleted)
            if (!retire) frames.attach()
            release.countDown()
            restore.join()
            ended.await()
            if (retire) {
                assertEquals(1, f.starts)
                assertTrue(owner.retiredWhilePlaying.value)
                assertFalse(renderer.active)
                owner.retry()
                assertEquals(2, f.starts)
                assertEquals(42_000L, renderer.position)
            } else {
                assertEquals(2, f.starts)
                // A subsequent end from the replacement itself still moves
                // the range forward from that attachment's own film clock.
                val current = frames.generation
                renderer.position = 61_000
                owner.rangeEnded { frames.accepts(current) }
                assertEquals(3, f.starts)
                assertEquals(61_000L, renderer.position)
            }
            assertNull(owner.selection.value?.subtitle)
            assertTrue(renderer.active)
        } finally { release.countDown(); owner.stop() }
    }

    @Test fun replayRestoreCannotRestartRetiredPlayback(): Unit = runBlocking {
        val f = SharedFixture("425"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        try {
            owner.start(f.plan(f.context()))
            owner.change(SharedSelection(PlaybackQuality.Auto, subtitle = 4))
            assertEquals(4, owner.selection.value?.subtitle)
            renderer.position = 42_000
            val before = f.starts
            f.control = { _, _ -> 410 to """{"code":"session_ended"}""" }
            owner.restoreSubtitle(null).join()
            assertEquals(before, f.starts)
            assertTrue(owner.retiredWhilePlaying.value)
            assertFalse(renderer.active)
            owner.retry()
            assertEquals(before + 1, f.starts)
            assertEquals(42_000L, renderer.position)
            assertTrue(renderer.active)
            assertNull(owner.selection.value?.subtitle)
        } finally { owner.stop() }
    }

    @Test fun replayRestoreQueuedBehindRetirementCannotStart(): Unit = runBlocking {
        val f = SharedFixture("426"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        val release = java.util.concurrent.CountDownLatch(1)
        try {
            owner.start(f.plan(f.context(), selection = SharedSelection(PlaybackQuality.Auto, subtitle = 4)))
            f.control = { _, _ ->
                release.await(5, java.util.concurrent.TimeUnit.SECONDS)
                410 to """{"code":"session_ended"}"""
            }
            val beat = owner.launch { tickNow(false) }
            kotlinx.coroutines.withTimeout(2_000) { while (f.controls == 0) kotlinx.coroutines.yield() }
            val restore = owner.restoreSubtitle(null)
            kotlinx.coroutines.yield()
            release.countDown()
            beat.join(); restore.join()
            assertEquals(1, f.starts)
            assertEquals(1, f.controls)
            assertTrue(owner.retiredWhilePlaying.value)
            assertFalse(renderer.active)
            owner.retry()
            assertEquals(2, f.starts)
            assertNull(owner.selection.value?.subtitle)
        } finally { release.countDown(); owner.stop() }
    }

    @Test fun replayRestoreKeepsRecoveryBudget(): Unit = runBlocking {
        val f = SharedFixture("427"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        try {
            owner.start(f.plan(f.context(), selection = SharedSelection(PlaybackQuality.Auto, subtitle = 4)))
            repeat(2) { owner.rendererFailed(502, "fragment")?.join() }
            owner.restoreSubtitle(null).join()
            assertNull(owner.selection.value?.subtitle)
            repeat(2) { owner.rendererFailed(502, "fragment")?.join() }
            assertTrue(owner.exhausted.value)
        } finally { owner.stop() }
    }

    @Test fun retiredMediaWaitsForViewerAuthorization(): Unit = runBlocking {
        val f = SharedFixture("220"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        try {
            owner.start(f.plan(f.context()))
            owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(410, "session_ended"))
            assertFalse(renderer.active)
            assertFalse(owner.revoked.value)
            assertTrue(owner.retiredWhilePlaying.value)
            assertNotNull(owner.failure.value)
            assertNull(owner.rendererFailed(410, "late error"))
            owner.tickNow(true)
            assertEquals(1, f.starts)
            owner.setPlaying(true)
            assertEquals(2, f.starts)
            assertTrue(renderer.active)
            assertFalse(owner.retiredWhilePlaying.value)
            assertNull(owner.failure.value)
        } finally { owner.stop() }
    }

    @Test fun deniedRecoveryStartStopsImmediatelyWithoutSpendingAnotherAttempt(): Unit = runBlocking {
        for (status in listOf(401, 403, 404)) {
            val f = SharedFixture("219"); f.login()
            val renderer = Renderer(f.log)
            val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
            try {
                owner.start(f.plan(f.context()))
                f.startStatus = { status }
                f.startReply = { _, _ -> """{"code":"title_removed","persistence":"terminal"}""" }
                owner.rendererFailed(502, "fragment")!!.join()
                assertTrue(owner.revoked.value)
                assertFalse(renderer.active)
                assertFalse(owner.reconnecting.value)
                assertNull(owner.rendererFailed(502, "late failure"))
                assertEquals(2, f.starts)
            } finally { owner.stop() }
        }
    }

    @Test fun repeatedFragmentFailureExhaustsTheLocalBudget(): Unit = runBlocking {
        val f = SharedFixture("217"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        try {
            owner.start(f.plan(f.context()))
            repeat(4) { owner.rendererFailed(502, "fragment")?.join() }
            assertEquals(4, f.starts)
            assertTrue(owner.exhausted.value)
            assertFalse(renderer.active)
            owner.retry()
            assertTrue(renderer.active)
            assertFalse(owner.exhausted.value)
        } finally { owner.stop() }
    }

    @Test fun fifteenSecondSupplyStallUsesLocalReopenBudget(): Unit = runBlocking {
        val f = SharedFixture("214"); f.login()
        val renderer = Renderer(f.log)
        var now = 0L
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer, clock = { now })
        try {
            owner.start(f.plan(f.context()))
            owner.tickNow(false)
            now += 15_000
            owner.tickNow(false)
            assertEquals(2, f.starts)
            assertEquals(12_500L, renderer.position)
            assertTrue(renderer.active)
        } finally { owner.stop() }
    }

    @Test fun failedFragmentRecoversAtPlayhead(): Unit = runBlocking {
        val f = SharedFixture("204"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        try {
            owner.start(f.plan(f.context()))
            renderer.position = 42_000
            owner.rendererFailed(502, "fragment")?.join()
            assertEquals(2, f.starts)
            assertNull(owner.failure.value)
            assertEquals(42_000L, renderer.position)
        } finally { owner.stop() }
    }

    @Test fun seekPauseAndPlayActBeforeReporting(): Unit = runBlocking {
        val f = SharedFixture("201"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        owner.start(f.plan(f.context()))
        assertEquals(listOf("start", "attach hls https://b.test/api/v1/hls/${f.session(1)}/master.m3u8 @12500"), f.log)
        val control = "control ${f.session(1)}"

        f.control = { _, body -> assertTrue(f.log.contains("seek 30000")); 200 to f.accepted(body) }
        owner.seek(30_000)
        assertEquals(listOf("seek 30000", control), f.log.drop(2))
        val seek = f.body(control)
        assertEquals("seeking", seek.getValue("render_state").jsonPrimitive.content); assertEquals(30_000L, seek.getValue("seek_target_ms").jsonPrimitive.long)
        assertEquals(1L, seek.getValue("sequence").jsonPrimitive.long); assertNotNull(seek["capabilities"])

        // A refused report cannot undo the local pause.
        f.control = { _, _ -> 409 to "{\"code\":\"stale_control\"}" }
        owner.setPlaying(false)
        assertEquals(control, f.log.last()); assertFalse(renderer.active)
        assertTrue(owner.failure.value!!.contains("stale_control"))

        f.control = { _, body -> assertFalse(renderer.active); 200 to f.accepted(body) }
        owner.setPlaying(false)
        assertEquals(listOf("playing false", control), f.log.takeLast(2)); assertFalse(renderer.active)
        assertEquals("hold", f.body(control, 2).getValue("demand").jsonPrimitive.content)
        f.control = { _, body -> assertTrue(renderer.active); 200 to f.accepted(body) }
        owner.setPlaying(true)
        assertEquals(listOf("playing true", control), f.log.takeLast(2))
        assertEquals(listOf(1L, 2L, 3L, 4L), f.bodies.filter { it.first == control }.map { Json.parseToJsonElement(it.second).jsonObject.getValue("sequence").jsonPrimitive.long })
        assertEquals(1, f.bodies.filter { it.first == control }.map { Json.parseToJsonElement(it.second).jsonObject.getValue("client_instance_id") }.toSet().size)

        // An idle session can retire during a pause. Play needs a fresh authorized Start.
        f.control = { _, body -> 200 to f.accepted(body) }
        owner.setPlaying(false)
        f.control = { _, _ -> 410 to "{\"code\":\"session_ended\"}" }
        owner.tickNow(progress = false)
        assertFalse(owner.retiredWhilePlaying.value)
        val before = f.log.size
        owner.setPlaying(true)
        assertEquals(listOf("start", "attach hls https://b.test/api/v1/hls/${f.session(2)}/master.m3u8 @30000", "delete ${f.session(1)}"), f.log.drop(before))
        assertEquals(30.0, f.body("start", 1).getValue("start").jsonPrimitive.double, 0.0)
        owner.stop()
        assertEquals(listOf("playing false", "progress", "release", "delete ${f.session(2)}"), f.log.takeLast(4))
    }

    @Test fun directedChangeReopensOnNoneCarriesProgressAndReleasesThePredecessorAfterAttach(): Unit = runBlocking {
        val f = SharedFixture("202"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        owner.start(f.plan(f.context()))
        owner.tickNow(progress = true)
        assertEquals(8L, f.body("progress").getValue("sequence").jsonPrimitive.long)
        assertEquals("Shared HLS · 720p · copy · ready", owner.statusSummary.value)
        renderer.position = 40_000
        f.decisionWire = { query -> assertEquals("force=transcode&audio=2", query); f.decision("transcode") }
        val before = f.log.size
        owner.change(SharedSelection(PlaybackQuality.Q720, audio = 2))
        assertEquals(listOf("control ${f.session(1)}", "decision?force=transcode&audio=2", "start",
            "attach hls https://b.test/api/v1/hls/${f.session(2)}/master.m3u8 @40000", "delete ${f.session(1)}"), f.log.drop(before))
        // The ask went to the old session raw; the reopen is a plain initial Start.
        val ask = f.body("control ${f.session(1)}", 1).getValue("selection").jsonObject
        assertEquals(buildJsonObject { put("mode", "manual"); put("height", 720) }, ask.getValue("quality")); assertEquals(2, ask.getValue("audio_track").jsonPrimitive.int)
        val first = f.body("start"); val reopen = f.body("start", 1)
        assertEquals(first.getValue("playback_id"), reopen.getValue("playback_id"))
        assertNotEquals(first.getValue("request_id"), reopen.getValue("request_id"))
        listOf("previous_session_id", "control_sequence", "reopen_reason", "intent").forEach { assertNull(it, reopen[it]) }
        assertEquals(40.0, reopen.getValue("start").jsonPrimitive.double, 0.0); assertEquals(720, reopen.getValue("height").jsonPrimitive.int)
        assertEquals(false, reopen.getValue("copy").jsonPrimitive.boolean); assertEquals(2, reopen.getValue("audio").jsonPrimitive.int)
        assertEquals(SharedSelection(PlaybackQuality.Q720, audio = 2), owner.selection.value)

        // The new session controls from sequence 1 with the new frozen ask, and the
        // ordered progress sequence carries on rather than restarting.
        owner.tickNow(progress = true)
        val renewal = f.body("control ${f.session(2)}")
        assertEquals(1L, renewal.getValue("sequence").jsonPrimitive.long); assertEquals(f.generation(2), renewal.getValue("generation").jsonPrimitive.content)
        assertEquals(720, renewal.getValue("selection").jsonObject.getValue("quality").jsonObject.getValue("height").jsonPrimitive.int)
        val beat = f.body("progress", 1)
        assertEquals(f.session(2), beat.getValue("session_id").jsonPrimitive.content); assertEquals(9L, beat.getValue("sequence").jsonPrimitive.long)

        // A refused change keeps the current session and selection.
        f.control = { _, _ -> 409 to "{\"code\":\"owner_changed\"}" }
        val starts = f.starts
        owner.change(SharedSelection(PlaybackQuality.Original))
        assertEquals(starts, f.starts); assertEquals(SharedSelection(PlaybackQuality.Q720, audio = 2), owner.selection.value)
        assertFalse(f.log.contains("delete ${f.session(2)}"))
        owner.stop()
    }

    @Test fun directPlayHasNoControlAndRestartsOnceAfterExpiry(): Unit = runBlocking {
        val f = SharedFixture("203"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer)
        owner.start(f.plan(f.context(), "direct_play", allowDirect = true))
        val url = { n: Int -> "https://b.test${f.base}/direct?session=${f.session(n)}" }
        assertEquals(listOf("start", "attach direct ${url(1)} @12500"), f.log)
        assertTrue(owner.direct.value && owner.currentSession is SharedStartedDirect)
        owner.seek(50_000); owner.setPlaying(false); owner.setPlaying(true)
        owner.tickNow(progress = true)
        assertEquals(listOf("seek 50000", "playing false", "playing true", "progress"), f.log.drop(2))
        assertEquals(f.session(1), f.body("progress").getValue("session_id").jsonPrimitive.content)

        // Before the attachment reached its timeline there is no allowance.
        assertNull(owner.rendererFailed(410, "gone"))
        owner.timelineReached()
        val before = f.log.size
        owner.rendererFailed(410, "gone")!!.join()
        assertEquals(listOf("start", "attach direct ${url(2)} @50000", "delete ${f.session(1)}"), f.log.drop(before))
        assertEquals("direct", f.body("start", 1).getValue("presentation").jsonPrimitive.content)
        assertEquals(50.0, f.body("start", 1).getValue("start").jsonPrimitive.double, 0.0)
        // The new attachment has not reached its timeline: the allowance is spent.
        assertNull(owner.rendererFailed(404, "gone"))
        assertEquals(2, f.starts)

        // A directed change from direct play goes to Copy HLS.
        f.decisionWire = { f.decision("direct_play") }
        owner.change(SharedSelection(PlaybackQuality.Auto, audio = 2))
        assertEquals(listOf("decision?audio=2", "start"), f.log.takeLast(4).take(2))
        assertEquals("vod", f.body("start", 2).getValue("presentation").jsonPrimitive.content)
        assertEquals(true, f.body("start", 2).getValue("copy").jsonPrimitive.boolean)
        assertEquals("delete ${f.session(2)}", f.log.last())
        assertFalse(owner.direct.value)
        owner.stop()
        assertEquals("delete ${f.session(3)}", f.log.last())
    }

    @Test fun aDirectTypeExoPlayerCannotReadIsReleasedAndPlayedAsCopyHls(): Unit = runBlocking {
        val f = SharedFixture("204"); f.login()
        f.startReply = { n, body -> if (body["presentation"]?.jsonPrimitive?.content == "direct") f.directReply(n, "audio/x-ms-wma") else f.hlsReply(n) }
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, Renderer(f.log))
        owner.start(f.plan(f.context(), "direct_play", allowDirect = true))
        assertEquals(listOf("start", "delete ${f.session(1)}", "start", "attach hls https://b.test/api/v1/hls/${f.session(2)}/master.m3u8 @12500"), f.log)
        assertEquals(true, f.body("start", 1).getValue("copy").jsonPrimitive.boolean)
        assertEquals(f.body("start").getValue("playback_id"), f.body("start", 1).getValue("playback_id"))
        owner.stop()
    }
    /** Only the initial Start carries the start clock and re-posts B's "not
     *  yet"; a reopen keeps one clockless attempt, because its predecessor
     *  still plays. */
    @Test fun onlyTheInitialStartRetriesAndAReopenPostsOnceWithoutTheClock(): Unit = runBlocking {
        val f = SharedFixture("208"); f.login()
        val notYet = buildJsonObject { put("code", "startup_timeout"); put("message", "The sharing host is still preparing this stream.") }.toString()
        var now = 0L
        f.startStatus = { index -> if (index == 1 || index == 3) 503 else 200 }
        f.startReply = { index, _ -> if (index == 1) { now += 1_000; notYet } else if (index == 3) notYet else f.hlsReply(index) }
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer, clock = { now })
        owner.start(f.plan(f.context()))
        assertEquals(2, f.starts)
        assertEquals(listOf("60000", "59000"), f.startClocks)
        assertEquals(f.body("start").getValue("request_id"), f.body("start", 1).getValue("request_id"))
        f.decisionWire = { f.decision("transcode") }
        runCatching { owner.change(SharedSelection(PlaybackQuality.Q720, audio = 2)) }
        assertEquals(3, f.starts)
        assertEquals(listOf("60000", "59000", null), f.startClocks)
        assertNotEquals(f.body("start").getValue("request_id"), f.body("start", 2).getValue("request_id"))
        owner.stop()
    }
}
