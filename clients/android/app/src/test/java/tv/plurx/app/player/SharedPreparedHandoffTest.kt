package tv.plurx.app.player

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestCoroutineScheduler
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.SharedDecisionClient
import tv.plurx.app.data.SharedDeliveryAnswer
import tv.plurx.app.data.SharedFixture
import tv.plurx.app.data.SharedSelection
import java.io.IOException

/**
 * The Shared prepared successor (P1/P2) through the actual authenticated
 * client, a synthetic B and a recording two-pipeline renderer. Protocol and
 * ordering evidence only: no Source, relay or device playback.
 */
class SharedPreparedHandoffTest {
    /** An incumbent whose film clock runs in real time while playing, and a parked successor. */
    private class Renderer(private val log: MutableList<String>, private val now: () -> Long = { System.nanoTime() / 1_000_000 }) : SharedRenderer {
        private var base = 0L; private var since = now(); var active = false
        var transfer: AutoCompletedTransfer? = null
        override fun latestTransfer() = transfer
        var durationMs = 900_000L
        var seekable: LongRange? = null
        var successorDescriptor: tv.plurx.app.data.HlsStart? = null
        var successorAt: Long? = null; var switched = false; var successorReady = true; var frame: Long? = 1_800_000_000_000
        private var parked = 0L
        var frozen = false
        fun position() = if (active && !frozen) base + (now() - since) else base
        private fun moveTo(value: Long) { base = value; since = now() }
        var onAttach: () -> Unit = {}
        override fun attachHls(url: String, positionMs: Long, playWhenReady: Boolean, start: tv.plurx.app.data.HlsStart) {
            log += "attach hls $url @$positionMs"
            moveTo(positionMs)
            onAttach()
            active = playWhenReady
        }
        override fun attachDirect(url: String, positionMs: Long, playWhenReady: Boolean) { log += "attach direct $url" }
        override fun seekTo(positionMs: Long) { log += "seek $positionMs"; moveTo(positionMs) }
        override fun setPlaying(playing: Boolean) { moveTo(position()); active = playing }
        override fun snapshot() = SharedRendererSnapshot(position(), position() + 30_000, durationMs, active, RenderState.RENDERING,
            framePresented = active && frame != null, seekableFilmRangeMs = seekable)
        override fun release() { log += "release" }
        override fun prepareSuccessor(url: String, positionMs: Long, textEnabled: Boolean, start: tv.plurx.app.data.HlsStart) { log += "prepare successor $url"; successorAt = positionMs; successorDescriptor = start }
        override fun successorSnapshot() = successorAt?.let { at ->
            // A parked successor holds still on its rendezvous with runway through it.
            SharedSuccessorSnapshot(successorReady, if (switched) position() else at, at + 10_000, seekLanded = true, failed = false,
                firstFrameUnixMs = if (switched) frame else null)
        }
        override fun parkSuccessor(positionMs: Long) { log += "park"; successorAt = positionMs }
        var onSwitch: () -> Unit = {}
        override fun switchToSuccessor() {
            log += "switch"
            parked = position()
            moveTo(requireNotNull(successorAt))
            switched = true
            onSwitch()
        }
        override fun restorePredecessor() {
            log += "restore predecessor"
            moveTo(parked)
            switched = false
            successorAt = null
        }
        override fun releasePredecessor() { log += "release predecessor"; successorAt = null }
        override fun releaseSuccessor() { log += "release successor"; successorAt = null }
    }

    private val actionId = "a1a1a1a1-a1a1-41a1-81a1-a1a1a1a1a1a1"
    private fun offer(f: SharedFixture, body: JsonObject, preparation: String = "offered", originMs: Long = 0, expiresInMs: Long? = null) = buildJsonObject {
        val session = f.session(9)
        put("protocol", "plurx-playback-control-v1"); put("generation", body.getValue("generation")); put("control_epoch", body.getValue("control_epoch"))
        put("accepted_sequence", body.getValue("sequence"))
        put("action", buildJsonObject {
            put("type", "prepare"); put("action_id", actionId); put("session_id", session); put("playlist_url", "/api/v1/hls/$session/index.m3u8")
            put("control", buildJsonObject { put("protocol", "plurx-playback-control-v1"); put("url", "/api/v1/hls/$session/control"); put("generation", f.generation(9))
                put("control_epoch", 1); put("next_exchange_ms", 5_000); put("lease_timeout_ms", 300_000) })
            put("media_origin_ms", originMs)
            expiresInMs?.let { put("expires_in_ms", it) }
            put("effective_selection", buildJsonObject { put("quality_auto", false); put("height", 720); put("audio_offset_ms", 0); put("codec", "server_selected") })
        })
        put("delivery", buildJsonObject { put("preparation", preparation) })
    }.toString()
    private fun ack(body: JsonObject) = body["acknowledgement"]?.jsonObject
    private val manual720 = SharedSelection(PlaybackQuality.Q720)

    private fun owner(scope: kotlinx.coroutines.CoroutineScope, f: SharedFixture, renderer: Renderer, deadlineClock: (() -> Long)? = null) =
        SharedPlaybackOwner(scope, { SharedDecisionClient.forTest(f.transport()) }, renderer, preparedHandoff = true, deadlineClock = deadlineClock)

    private suspend fun until(what: String, condition: () -> Boolean) {
        withTimeout(15_000) { while (!condition()) delay(20) }
        assertTrue(what, condition())
    }

    @Test fun boundedSuccessorKeepsItsOwnOriginThroughThePreparedHandoff(): Unit = runBlocking {
        val f = SharedFixture("208"); f.login()
        f.startReply = { index, _ ->
            val wire = Json.parseToJsonElement(f.hlsReply(index)).jsonObject
            JsonObject(wire + ("duration_ms" to JsonPrimitive(7_200_000))).toString()
        }
        val renderer = Renderer(f.log)
        renderer.durationMs = 7_200_000
        val owner = owner(this, f, renderer)
        owner.start(f.plan(f.context(), resumeMs = 5_400_000))
        f.decisionWire = { f.decision("transcode") }
        f.control = { _, body ->
            when {
                ack(body) == null && body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
                ack(body)?.get("state")?.jsonPrimitive?.content == "committed" -> 200 to f.accepted(body, "none")
                else -> 200 to offer(f, body, originMs = 5_398_000)
            }
        }
        owner.change(manual720)
        until("bounded successor settles") { owner.currentSession?.sessionId == f.session(9) }
        val descriptor = requireNotNull(renderer.successorDescriptor)
        assertEquals(5_398_000L, descriptor.media_origin_ms)
        assertFalse(descriptor.vod)
        assertEquals(2_000L, successorAttachPositionMs(sharedMediaOriginMs(descriptor), 5_400_000))
        assertEquals(5_400_000L, successorFilmPositionMs(sharedMediaOriginMs(descriptor), 2_000))
        assertEquals(1, f.starts)
        owner.stop()
    }

    @Test fun replayRestoreCannotReopenAfterCommitReplaysRetire() = replayRestoreCommit(410, 410, 410)

    @Test fun replayRestoreRemembersRetirementBetweenUnavailableReplies() = replayRestoreCommit(502, 410, 502)

    @Test fun replayRestoreRemembersRetirementBetweenReconnects() = replayRestoreCommit(503, 410, 503)

    @Test fun replayRestoreAcceptsCommitAfterMiddleRetirement() = replayRestoreCommit(502, 410, 200)

    @Test fun exceptionalCommitReplayAfterRetirementStopsUntilRetry() = replayRestoreCommit(502, 410, 504)

    private fun replayRestoreCommit(vararg replies: Int): Unit = runBlocking {
        val f = SharedFixture("431"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer)
        try {
            owner.start(f.plan(f.context(), selection = SharedSelection(PlaybackQuality.Auto, subtitle = 4)))
            var attempts = 0
            f.control = { _, body ->
                if (ack(body)?.get("state")?.jsonPrimitive?.content == "committed") {
                    when (val status = replies[attempts++]) {
                        200 -> 200 to f.accepted(body)
                        410 -> 410 to """{"code":"session_ended"}"""
                        503 -> 503 to """{"code":"sharing_source_reconnecting","retry_after_ms":8000}"""
                        else -> status to "{}"
                    }
                } else 200 to offer(f, body)
            }
            owner.restoreSubtitle(null).join()
            if (replies.last() == 200) {
                until("successor wins") { owner.currentSession?.sessionId == f.session(9) }
                assertFalse(f.log.contains("delete ${f.session(9)}"))
                assertNull(owner.selection.value?.subtitle)
            } else {
                until("commit replays finish") { f.log.contains("delete ${f.session(9)}") }
            }
            assertEquals(replies.size, attempts)
            assertEquals(1, f.starts)
            assertEquals(replies.last() != 200, owner.retiredWhilePlaying.value)
            assertEquals(replies.last() == 200, renderer.active)
            if (replies.last() == 504) {
                assertEquals("Shared playback stopped responding.", owner.failure.value)
                owner.retry()
                assertEquals(2, f.starts)
                assertNull(owner.selection.value?.subtitle)
                assertFalse(owner.retiredWhilePlaying.value)
                assertTrue(renderer.active)
            }
        } finally { owner.stop() }
    }

    @Test fun commitReplaysWaitForEachReconnectDeadline() = deferredCommit(8_000)

    @Test fun shortCommitDeferralAlsoReleasesCommands() = deferredCommit(2_000, transport = true)

    @Test fun commitWaitLeavesLocalTransportAndCadenceFree() = deferredCommit(8_000, transport = true)

    @Test fun revocationInterruptsMaximumCommitDelay() = deferredCommit(4_294_967_295L, revoke = true)

    @Test fun stopInterruptsMaximumCommitDelay() = deferredCommit(4_294_967_295L, stop = true)

    /** Drive only playback time. The real authenticated client still runs its I/O on worker threads. */
    @OptIn(ExperimentalCoroutinesApi::class)
    private fun deferredCommit(waitMs: Long, transport: Boolean = false, revoke: Boolean = false, stop: Boolean = false): Unit = runBlocking {
        val scheduler = TestCoroutineScheduler()
        val f = SharedFixture("433"); f.login()
        val renderer = Renderer(f.log) { scheduler.currentTime }
        val owner = SharedPlaybackOwner(CoroutineScope(coroutineContext + StandardTestDispatcher(scheduler)),
            { SharedDecisionClient.forTest(f.transport()) }, renderer, preparedHandoff = true, clock = { scheduler.currentTime })
        val sent = java.util.concurrent.CopyOnWriteArrayList<Long>()
        fun pump() = scheduler.runCurrent()
        try {
            owner.start(f.plan(f.context(), selection = SharedSelection(PlaybackQuality.Auto, subtitle = 4)))
            f.control = { _, body ->
                if (ack(body)?.get("state")?.jsonPrimitive?.content == "committed") {
                    sent += scheduler.currentTime
                    if (sent.size < 3) (if (waitMs == 2_000L) 429 else 503) to """{"code":"sharing_source_reconnecting","retry_after_ms":$waitMs}"""
                    else 200 to f.accepted(body)
                } else if (renderer.switched) 200 to f.accepted(body)
                else 200 to offer(f, body)
            }
            owner.restoreSubtitle(null)
            until("first commit deferred") {
                pump()
                if (!renderer.switched) scheduler.advanceTimeBy(50)
                owner.reconnecting.value
            }
            val first = scheduler.currentTime
            assertEquals(listOf(first), sent.toList())
            if (stop) {
                val pending = owner.restoreSubtitle(4)
                pump()
                assertFalse(pending.isCompleted)
                val cleanup = owner.beginStop()
                withTimeout(1_000) {
                    until("stop cleans both sessions") { pump(); cleanup.isCompleted }
                }
                assertTrue(pending.isCancelled)
                assertTrue(f.log.contains("delete ${f.session(1)}"))
                assertTrue(f.log.contains("delete ${f.session(9)}"))
                assertFalse(renderer.active)
                assertEquals(first, scheduler.currentTime)
                assertEquals(1, sent.size)
                return@runBlocking
            }
            if (revoke) {
                owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(403, null))
                assertFalse(renderer.active)
                assertTrue(owner.revoked.value)
                withTimeout(1_000) {
                    until("revocation releases both pipelines without advancing time") {
                        pump()
                        f.log.contains("delete ${f.session(9)}")
                    }
                }
                assertEquals(first, scheduler.currentTime)
                assertEquals(1, sent.size)
                assertEquals(1, f.starts)
                return@runBlocking
            }
            if (transport) {
                val before = f.controls
                renderer.seekable = 0L..60_000L
                withTimeout(1_000) {
                    owner.setPlaying(false)
                    owner.seek(32_000)
                    owner.tickNow(true)
                }
                assertFalse(renderer.active)
                assertEquals(32_000L, renderer.position())
                assertEquals(before, f.controls)
            }
            repeat(2) { index ->
                // Hold time at the old staging deadline until either the queued
                // sample runs or an early replay actually reaches the I/O thread.
                scheduler.advanceTimeBy(1_000)
                pump()
                val sample = owner.launch { tickNow(false) }
                until("sample or early send") { pump(); sample.isCompleted || sent.size > index + 1 }
                assertEquals(listOf(first, first + waitMs).take(index + 1), sent.toList())
                scheduler.advanceTimeBy(waitMs - 1_001)
                pump()
                assertEquals(index + 1, sent.size)
                scheduler.advanceTimeBy(1)
                until("commit retry reaches Receiver") { pump(); sent.size == index + 2 }
                // Queue behind the response before advancing the clock again.
                val barrier = owner.launch { tickNow(false) }
                until("response settles") { pump(); barrier.isCompleted }
            }
            until("successor committed") { pump(); owner.currentSession?.sessionId == f.session(9) }
            assertEquals(listOf(first, first + waitMs, first + 2 * waitMs), sent.toList())
            val commits = f.bodies.filter { it.first == "control ${f.session(1)}" }.takeLast(3).map { it.second }
            assertEquals(1, commits.distinct().size)
            assertEquals(1, f.starts)
            assertFalse(owner.reconnecting.value)
            assertEquals(!transport, renderer.active)
            if (transport) {
                val report = f.body("control ${f.session(9)}")
                assertEquals("hold", report.getValue("demand").jsonPrimitive.content)
                assertEquals(32_000L, report.getValue("seek_target_ms").jsonPrimitive.long)
            }
        } finally {
            val stopped = owner.beginStop()
            until("stop cancels any remaining delay") { pump(); stopped.isCompleted }
        }
    }

    /** Real HTTP and owner state machine, virtual playback time and two distinct film clocks. */
    @OptIn(ExperimentalCoroutinesApi::class)
    private inner class Switched(scope: CoroutineScope) {
        val time = TestCoroutineScheduler()
        val f = SharedFixture("434")
        val renderer = Renderer(f.log) { time.currentTime }.apply { seekable = 0L..60_000L }
        val owner = SharedPlaybackOwner(CoroutineScope(scope.coroutineContext + StandardTestDispatcher(time)),
            { SharedDecisionClient.forTest(f.transport()) }, renderer, preparedHandoff = true, clock = { time.currentTime })
        val commits = java.util.concurrent.CopyOnWriteArrayList<String>()
        fun advance(ms: Long) { time.advanceTimeBy(ms); time.runCurrent() }
        suspend fun await(condition: () -> Boolean) = withTimeout(2_000) {
            while (true) {
                time.runCurrent()
                if (condition()) break
                delay(2)
            }
        }
        suspend fun open(firstFrame: Boolean, retryMs: Long, priorRecoveries: Int, lowerAuto: Boolean) {
            f.login()
            if (lowerAuto) {
                f.startReply = { i, _ ->
                    if (i != 1) f.hlsReply(i) else
                        JsonObject(Json.parseToJsonElement(f.hlsReply(i)).jsonObject + ("height" to JsonPrimitive(1080))).toString()
                }
                f.decisionWire = { f.decision("transcode") }
            }
            owner.start(f.plan(f.context(), selection = SharedSelection(PlaybackQuality.Auto, subtitle = 4)))
            repeat(priorRecoveries) {
                val recovery = requireNotNull(owner.rendererFailed(502, "prior failure"))
                await { recovery.isCompleted }
            }
            if (!firstFrame) renderer.frame = null
            f.control = { _, body ->
                when (ack(body)?.get("state")?.jsonPrimitive?.content) {
                    "committed" -> {
                        commits += f.bodies.last().second
                        if (commits.size == 1) 503 to """{"code":"sharing_source_reconnecting","retry_after_ms":$retryMs}"""
                        else 409 to """{"code":"stale_control"}"""
                    }
                    "failed" -> 200 to f.accepted(body)
                    else -> 200 to offer(f, body)
                }
            }
            if (lowerAuto) {
                renderer.transfer = slowTransfer(1)
                owner.tickNow(false)
            } else owner.restoreSubtitle(null)
            await {
                if (!renderer.switched) advance(50)
                renderer.switched && (!firstFrame || owner.reconnecting.value)
            }
        }
        // Hold only the HTTP worker. Pump the owner's dispatcher so the
        // intervening command issues before the Start response returns.
        suspend fun interruptStart(index: Int, start: suspend SharedPlaybackOwner.() -> Unit, during: () -> Unit) {
            val release = java.util.concurrent.CountDownLatch(1)
            f.startReply = { i, _ ->
                if (i == index) check(release.await(5, java.util.concurrent.TimeUnit.SECONDS))
                f.hlsReply(i)
            }
            val request = owner.launch(start)
            try {
                await { f.starts == index }
                during()
                advance(0)
            } finally { release.countDown() }
            await { request.isCompleted }
        }

        fun checkAttached(at: Long, playing: Boolean) {
            assertEquals(at / 1000.0, f.body("start", f.starts - 1).getValue("start").jsonPrimitive.double, 0.0)
            assertEquals(at, renderer.position())
            assertEquals(playing, renderer.active)
            assertNull(owner.selection.value?.subtitle)
            assertEquals(1, commits.size)
        }

        fun slowTransfer(index: Int) = AutoCompletedTransfer(
            1_000_000, 4_000, time.currentTime, "https://b.test", true, false, null,
            "https://b.test/api/v1/hls/${f.session(index)}/seg01.m4s", 2_000,
        )

        suspend fun failedOutsideSeek(held: Boolean) {
            if (held) owner.setPlaying(false)
            f.startStatus = { if (it == 2) 502 else 200 }
            owner.seek(72_000)
            assertEquals(72.0, f.body("start", 1).getValue("start").jsonPrimitive.double, 0.0)
            assertFalse(renderer.active)
            assertEquals(!held, owner.retiredWhilePlaying.value)
            owner.framePresented() // A late frame on the old item cannot land this seek.
        }

        suspend fun replacement(at: Long? = null) {
            await { owner.currentSession?.sessionId == f.session(2) && f.log.contains("delete ${f.session(1)}") }
            assertEquals(2, f.starts)
            assertNull(owner.selection.value?.subtitle)
            if (at != null) {
                assertEquals(at, renderer.position())
                assertEquals(at / 1000.0, f.body("start", 1).getValue("start").jsonPrimitive.double, 0.0)
            }
        }
    }

    private fun switched(firstFrame: Boolean = true, retryMs: Long = 4_294_967_295L, priorRecoveries: Int = 0, lowerAuto: Boolean = false,
                         check: suspend Switched.() -> Unit): Unit = runBlocking {
        val rig = Switched(this)
        try {
            rig.open(firstFrame, retryMs, priorRecoveries, lowerAuto)
            rig.check()
        } finally {
            val stopped = rig.owner.beginStop()
            rig.await { stopped.isCompleted }
        }
    }

    @Test fun refusedCommitKeepsTheLatestSeekAcrossDistinctClocks() = switched(retryMs = 8_000) {
        owner.setPlaying(false)
        owner.seek(24_000)
        owner.seek(32_000)
        owner.framePresented()
        advance(7_999)
        assertEquals(1, commits.size)
        advance(1)
        replacement(32_000)
        assertEquals(2, commits.size)
        assertEquals(commits.first(), commits.last())
        assertFalse(renderer.active)
    }

    @Test fun missingFirstFrameKeepsTheSuccessorSeekOnRollback() = switched(firstFrame = false) {
        owner.setPlaying(false)
        owner.seek(32_000)
        advance(PREPARED_COMMIT_FRAME_BOUND_MS + 100)
        replacement(32_000)
        assertTrue(commits.isEmpty())
        assertTrue(f.log.contains("restore predecessor"))
        assertFalse(renderer.active)
    }

    @Test fun stalledDeferredSuccessorUsesTheAbsoluteLocalBudget() = switched {
        renderer.frozen = true
        owner.tickNow(false)
        advance(8_000)
        owner.tickNow(false)
        assertEquals(1, f.starts)
        advance(12_000)
        owner.tickNow(false)
        replacement()
        await { f.log.contains("delete ${f.session(9)}") }
        assertEquals(1, commits.size)
        assertTrue(renderer.active)
    }

    @Test fun exhaustedRendererLoadInterruptsDeferredCommitOnce() = switched {
        owner.rendererFailed(502, "load failed")
        owner.rendererFailed(502, "late duplicate")
        replacement()
        await { f.log.contains("delete ${f.session(9)}") }
        assertEquals(1, commits.size)
        assertTrue(renderer.active)
    }

    @Test fun drainedRangeInterruptsDeferredCommit() = switched {
        val ended = owner.launch { rangeEnded { true } }
        await { ended.isCompleted }
        replacement()
        assertEquals(1, commits.size)
    }

    @Test fun drainedRangeStartFailureStopsUntilExplicitRetry() = switched {
        f.startStatus = { if (it == 2) 502 else 200 }
        // The attachment listener calls rangeEnded directly on its scope.
        owner.rangeEnded { true }
        assertFalse(renderer.active)
        assertTrue(owner.retiredWhilePlaying.value)
        assertEquals(1, commits.size)
        assertEquals(2, f.starts)
        owner.retry()
        assertEquals(3, f.starts)
        assertNull(owner.selection.value?.subtitle)
    }

    @Test fun outsideSeekInterruptsDeferredCommitAndPreservesHold() = switched {
        owner.setPlaying(false)
        val seek = owner.launch { seek(72_000) }
        await { seek.isCompleted }
        replacement(72_000)
        assertFalse(renderer.active)
        assertEquals(1, commits.size)
    }

    @Test fun failedOutsideSeekRetryRestoresTargetAndTracks() = switched {
        failedOutsideSeek(held = false)
        owner.retry()
        assertEquals(3, f.starts)
        checkAttached(72_000, playing = true)
    }

    @Test fun failedOutsideSeekHeldUntilPlayRestoresTarget() = switched {
        failedOutsideSeek(held = true)
        owner.tickNow(false)
        assertEquals(2, f.starts)
        owner.setPlaying(true)
        checkAttached(72_000, playing = true)
    }

    @Test fun failedOutsideSeekSupersededByNewerHeldSeek() = switched {
        failedOutsideSeek(held = true)
        owner.seek(42_000)
        checkAttached(42_000, playing = false)
    }

    @Test fun failedOutsideSeekSurvivesNewerTrackSelectionAndHold() = switched {
        failedOutsideSeek(held = true)
        f.decisionWire = { f.decision("transcode") }
        owner.change(manual720.copy(audio = 2))
        checkAttached(72_000, playing = false)
        assertEquals(manual720.copy(audio = 2), owner.selection.value)
    }

    @Test fun failedManualChoiceRetryKeepsManualAndDisablesStepDown() = switched {
        f.decisionWire = { f.decision("transcode") }
        f.startStatus = { if (it == 2) 502 else 200 }
        owner.change(manual720)
        assertFalse(renderer.active)
        owner.retry()
        assertEquals(3, f.starts)
        assertEquals(720, f.body("start", 2).getValue("height").jsonPrimitive.int)
        assertEquals(manual720, owner.selection.value)
        f.control = { _, body -> 200 to f.accepted(body) }
        renderer.transfer = slowTransfer(3)
        owner.tickNow(false)
        val ask = f.body("control ${f.session(3)}").getValue("selection").jsonObject
        assertEquals(720, ask.getValue("quality").jsonObject.getValue("height").jsonPrimitive.int)
        assertEquals(3, f.starts)
        assertEquals(1, commits.size)
    }

    @Test fun failedManualChoiceHeldUntilPlayKeepsManual() = switched {
        owner.setPlaying(false)
        f.decisionWire = { f.decision("transcode") }
        f.startStatus = { if (it == 2) 502 else 200 }
        owner.change(manual720)
        assertFalse(renderer.active)
        owner.setPlaying(true)
        assertEquals(manual720, owner.selection.value)
        assertTrue(renderer.active)
    }

    @Test fun failedManualChoiceUsesNewerSeekAndTrackWithoutBecomingAuto() = switched {
        f.decisionWire = { f.decision("transcode") }
        f.startStatus = { if (it in 2..3) 502 else 200 }
        owner.change(manual720)
        val newer = owner.launch { seek(80_000) }
        await { newer.isCompleted }
        owner.change(requireNotNull(owner.standingSelection).copy(audio = 2))
        assertEquals(manual720.copy(audio = 2), owner.selection.value)
        checkAttached(80_000, playing = true)
    }

    @Test fun failedLoweredAutoTrackEditKeepsWireRungAndHold() = switched(lowerAuto = true) {
        owner.setPlaying(false)
        f.startStatus = { if (it == 2) 502 else 200 }
        owner.seek(72_000)
        owner.change(requireNotNull(owner.standingSelection).copy(audio = 2, subtitle = null))
        checkAttached(72_000, playing = false)
        assertEquals(720, f.body("start", 2).getValue("height").jsonPrimitive.int)
        assertEquals(SharedSelection(PlaybackQuality.Auto, audio = 2), owner.selection.value)
    }

    @Test fun failedLoweredAutoRetryKeepsStepDownEligible() = switched(lowerAuto = true) {
        f.startStatus = { if (it == 2) 502 else 200 }
        owner.seek(72_000)
        owner.retry()
        assertEquals(720, f.body("start", 2).getValue("height").jsonPrimitive.int)
        assertEquals(PlaybackQuality.Auto, owner.selection.value?.quality)
        f.control = { _, body -> 200 to f.accepted(body) }
        renderer.transfer = slowTransfer(3)
        owner.tickNow(false)
        // A declined Auto offer stays on the incumbent. Check the actual ask.
        val ask = f.body("control ${f.session(3)}").getValue("selection").jsonObject
        assertTrue(ask.getValue("quality").jsonObject.getValue("height").jsonPrimitive.int < 720)
        assertEquals(PlaybackQuality.Auto, owner.selection.value?.quality)
    }

    @Test fun interruptedOutsideSeekWaitsForPlayAndPreservesTarget() = switched {
        owner.setPlaying(false)
        interruptStart(2, { seek(72_000) }) {
            owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(410, "session_ended"))
        }
        assertFalse(renderer.active)
        assertTrue(f.log.contains("delete ${f.session(2)}"))
        assertEquals(2, f.starts)
        owner.setPlaying(true)
        checkAttached(72_000, playing = true)
    }

    @Test fun interruptedManualChoiceSurvivesRetirementAndReplayCleanup() = switched {
        f.decisionWire = { f.decision("transcode") }
        interruptStart(2, { change(manual720.copy(audio = 2)) }) {
            owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(410, "session_ended"))
        }
        val cleanup = owner.restoreSubtitle(null)
        await { cleanup.isCompleted }
        assertEquals(2, f.starts)
        assertFalse(renderer.active)
        owner.retry()
        assertEquals(manual720.copy(audio = 2), owner.selection.value)
        assertEquals(1, commits.size)
    }

    @Test fun interruptedQueuedRetryCannotCrossNewRevocation() = switched {
        lateinit var retry: kotlinx.coroutines.Job
        interruptStart(2, { seek(72_000) }) {
            retry = owner.launch { retry() }
            advance(0)
            owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(403, null))
        }
        await { retry.isCompleted }
        assertTrue(owner.revoked.value)
        assertFalse(renderer.active)
        assertEquals(2, f.starts)
    }

    @Test fun interruptedRetryCannotAttachAfterNewRevocation() = switched {
        failedOutsideSeek(held = false)
        interruptStart(3, { retry() }) {
            owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(403, null))
        }
        assertTrue(owner.revoked.value)
        assertFalse(renderer.active)
        assertTrue(f.log.contains("delete ${f.session(3)}"))
        assertEquals(1, commits.size)
    }

    @Test fun interruptedPlayCannotAttachAfterNewRetirement() = switched {
        failedOutsideSeek(held = true)
        interruptStart(3, { setPlaying(true) }) {
            owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(410, "session_ended"))
        }
        assertFalse(renderer.active)
        assertTrue(f.log.contains("delete ${f.session(3)}"))
        owner.retry()
        checkAttached(72_000, playing = true)
    }

    @Test fun interruptedRetryHonorsNewerPauseDuringStart() = switched {
        failedOutsideSeek(held = false)
        f.control = { _, body -> 200 to f.accepted(body) }
        interruptStart(3, { retry() }) {
            owner.launch { setPlaying(false) }
        }
        checkAttached(72_000, playing = false)
    }

    @Test fun interruptedQueuedRetryHonorsNewerPauseBeforeStart() = switched {
        f.startStatus = { if (it == 2) 502 else 200 }
        f.control = { _, body -> 200 to f.accepted(body) }
        lateinit var retry: kotlinx.coroutines.Job
        interruptStart(2, { seek(72_000) }) {
            retry = owner.launch { retry() }
            owner.launch { setPlaying(false) }
        }
        await { retry.isCompleted }
        checkAttached(72_000, playing = false)
    }

    @Test fun interruptedSeekUsesNewerDestinationAfterFailedStart() = switched {
        f.startStatus = { if (it == 2) 502 else 200 }
        lateinit var newer: kotlinx.coroutines.Job
        interruptStart(2, { seek(72_000) }) {
            owner.launch { setPlaying(false) }
            newer = owner.launch { seek(83_000) }
        }
        await { newer.isCompleted }
        assertEquals(3, f.starts)
        checkAttached(83_000, playing = false)
    }

    @Test fun interruptedNewerChoiceSurvivesSecondFailedStart() = switched {
        f.decisionWire = { f.decision("transcode") }
        f.startStatus = { if (it in 2..3) 502 else 200 }
        val latest = SharedSelection(PlaybackQuality.Q1080, audio = 2)
        lateinit var newer: kotlinx.coroutines.Job
        interruptStart(2, { change(manual720) }) {
            newer = owner.launch { change(latest) }
        }
        await { newer.isCompleted }
        assertEquals(3, f.starts)
        assertEquals(latest, owner.standingSelection)
        owner.retry()
        assertEquals(4, f.starts)
        assertEquals(latest, owner.selection.value)
        assertEquals(1080, f.body("start", 3).getValue("height").jsonPrimitive.int)
    }

    @Test fun deferredRefusalPreservesFilmProgressWithoutASeek() = switched(retryMs = 8_000) {
        val switchedAt = renderer.position()
        advance(8_000)
        replacement(switchedAt + 8_000)
        assertTrue(renderer.active)
    }

    private suspend fun Switched.exhaustRenderer() {
        assertEquals(4, f.starts)
        val recovery = requireNotNull(owner.rendererFailed(502, "load failed"))
        await { recovery.isCompleted }
        assertTrue(f.log.contains("delete ${f.session(9)}"))
        assertEquals(4, f.starts)
        assertTrue(owner.exhausted.value)
        assertFalse(renderer.active)
    }

    private fun Switched.checkDeniedRetry() {
        assertTrue(owner.revoked.value)
        assertFalse(renderer.active)
        assertFalse(owner.reconnecting.value)
        assertEquals(f.session(4), owner.currentSession?.sessionId)
        assertEquals(5, f.starts)
        assertEquals(1, commits.size)
        assertFalse(f.log.any { it.startsWith("attach hls") && it.contains(f.session(5)) })
        assertEquals(1, f.log.count { it == "delete ${f.session(5)}" })
    }

    @Test fun exhaustedRetryReleasesLateStartAfterMediaDenial() = switched(priorRecoveries = 3) {
        exhaustRenderer()
        interruptStart(5, { retry() }) {
            owner.mediaAnswer(SharedDeliveryAnswer(403, null))
        }
        checkDeniedRetry()
    }

    @Test fun exhaustedRetryRejectsRendererAuthorizationErrors() {
        for (status in listOf(401, 403)) switched(priorRecoveries = 3) {
            exhaustRenderer()
            interruptStart(5, { retry() }) {
                assertNull(owner.rendererFailed(status, "access denied"))
            }
            checkDeniedRetry()
        }
    }

    @Test fun exhaustedRetryHonorsTypedTerminalMediaResponses() {
        for (code in listOf("revoked", "ended", "superseded", "title_removed", "session_ended", "sharing_revoked")) {
            switched(priorRecoveries = 3) {
                exhaustRenderer()
                interruptStart(5, { retry() }) {
                    val status = if (code == "session_ended") 410 else 404
                    owner.mediaAnswer(SharedDeliveryAnswer(status, code, persistence = "terminal"))
                    // The same player error also reaches the decoder callback.
                    assertNull(owner.rendererFailed(status, code))
                    owner.mediaAnswer(SharedDeliveryAnswer(200, null))
                }
                checkDeniedRetry()
            }
        }
    }

    @Test fun exhaustedRetryRecordsDenialFromStartItself() {
        for (status in listOf(401, 403, 404)) switched(priorRecoveries = 3) {
            exhaustRenderer()
            f.startStatus = { status }
            f.startReply = { _, _ -> """{"code":"title_removed","persistence":"terminal"}""" }
            val request = owner.launch { retry() }
            await { request.isCompleted }
            assertTrue(owner.revoked.value)
            assertFalse(renderer.active)
            assertEquals(5, f.starts)
            assertFalse(f.log.contains("delete ${f.session(5)}"))
        }
    }

    @Test fun exhaustedRetryDenialDuringDecisionPreventsStart() = switched(priorRecoveries = 3) {
        exhaustRenderer()
        val deciding = java.util.concurrent.CountDownLatch(1)
        val release = java.util.concurrent.CountDownLatch(1)
        f.decisionWire = {
            deciding.countDown()
            check(release.await(5, java.util.concurrent.TimeUnit.SECONDS))
            f.decision("remux")
        }
        val request = owner.launch { retry() }
        try {
            await { deciding.count == 0L }
            owner.mediaAnswer(SharedDeliveryAnswer(401, null))
        } finally { release.countDown() }
        await { request.isCompleted }
        assertTrue(owner.revoked.value)
        assertFalse(renderer.active)
        assertEquals(4, f.starts)
    }

    @Test fun exhaustedRetryDropsQueuedRequestOnNewDenial() = switched(priorRecoveries = 3) {
        exhaustRenderer()
        lateinit var queued: kotlinx.coroutines.Job
        interruptStart(5, { retry() }) {
            queued = owner.launch { retry() }
            advance(0)
            owner.mediaAnswer(SharedDeliveryAnswer(403, null))
            owner.rendererFailed(403, "same denial")
        }
        await { queued.isCompleted }
        checkDeniedRetry()
    }

    @Test fun exhaustedRetryHonorsRepeatedDenialThenAllowsFreshAuthorization() = switched(priorRecoveries = 3) {
        exhaustRenderer()
        owner.mediaAnswer(SharedDeliveryAnswer(403, null))
        interruptStart(5, { retry() }) {
            owner.mediaAnswer(SharedDeliveryAnswer(403, null))
        }
        checkDeniedRetry()
        owner.retry()
        assertEquals(f.session(6), owner.currentSession?.sessionId)
        assertFalse(owner.revoked.value)
        assertFalse(owner.exhausted.value)
        assertTrue(renderer.active)
        assertNull(owner.selection.value?.subtitle)
    }

    @Test fun exhaustedRetryCannotCommitDenialDuringRendererSetup() = switched(priorRecoveries = 3) {
        exhaustRenderer()
        // A listener can run synchronously during prepare, before the
        // renderer finishes applying the requested playWhenReady.
        renderer.onAttach = { owner.mediaAnswer(SharedDeliveryAnswer(403, null)) }
        val request = owner.launch { retry() }
        await { request.isCompleted }
        assertTrue(owner.revoked.value)
        assertFalse(renderer.active)
        assertEquals(f.session(4), owner.currentSession?.sessionId)
        assertEquals(1, f.log.count { it == "delete ${f.session(5)}" })
    }

    @Test fun resumedAttachmentRejectsOldDenialAndStopsOnCurrentDenial() = switched(priorRecoveries = 3) {
        exhaustRenderer()
        val frames = SharedFrameEvidence()
        val old = frames.attach(alreadyPresented = true)
        renderer.onAttach = { frames.attach() }
        owner.retry()
        assertEquals(f.session(5), owner.currentSession?.sessionId)
        // Same player, different media item. Mirror the listener's attachment
        // check using the production evidence object on either side of Retry.
        fun denied(generation: Long) {
            if (frames.accepts(generation)) owner.mediaAnswer(SharedDeliveryAnswer(403, null))
        }
        denied(old)
        assertFalse(owner.revoked.value)
        assertTrue(renderer.active)
        denied(frames.generation)
        assertTrue(owner.revoked.value)
        assertFalse(renderer.active)
        assertNull(owner.rendererFailed(502, "late load failure"))
        assertEquals(5, f.starts)
    }

    @Test fun exhaustedRetryIgnoresTransientMediaErrorsAndResumes() = switched(priorRecoveries = 3) {
        exhaustRenderer()
        interruptStart(5, { retry() }) {
            owner.mediaAnswer(SharedDeliveryAnswer(503, "sharing_source_reconnecting", 8_000))
            owner.mediaAnswer(SharedDeliveryAnswer(404, "title_removed"))
            assertNull(owner.rendererFailed(502, "old load failed"))
            assertFalse(owner.reconnecting.value)
            assertFalse(renderer.active)
        }
        assertEquals(f.session(5), owner.currentSession?.sessionId)
        assertTrue(renderer.active)
        assertFalse(owner.exhausted.value)
        assertFalse(owner.revoked.value)
        assertNull(owner.selection.value?.subtitle)
        assertFalse(f.log.contains("delete ${f.session(5)}"))
    }

    @Test fun spentBudgetStopsDeferredRendererAndRetryUsesRestoredTrack() = switched(priorRecoveries = 3) {
        exhaustRenderer()
        owner.retry()
        assertEquals(5, f.starts)
        assertNull(owner.selection.value?.subtitle)
        assertTrue(renderer.active)
        assertFalse(owner.exhausted.value)
    }

    @Test fun newerViewerChoiceSupersedesQueuedReplayCleanup() = switched {
        val stale = owner.restoreSubtitle(null)
        advance(0)
        assertFalse(stale.isCompleted)
        f.control = { _, body -> 200 to f.accepted(body) }
        owner.change(SharedSelection(PlaybackQuality.Auto, audio = 2, subtitle = 4))
        await { stale.isCompleted }
        assertEquals(SharedSelection(PlaybackQuality.Auto, audio = 2, subtitle = 4), owner.selection.value)
        assertEquals(2, f.starts)
        assertEquals(1, commits.size)
    }

    @Test fun deferredRecoveryStartFailureRequiresExplicitRetry() = switched {
        f.startStatus = { if (it == 2) 502 else 200 }
        val recovery = requireNotNull(owner.rendererFailed(502, "load failed"))
        await { recovery.isCompleted }
        assertTrue(f.log.contains("delete ${f.session(9)}"))
        assertFalse(renderer.active)
        assertTrue(owner.retiredWhilePlaying.value)
        assertEquals(2, f.starts)
        owner.tickNow(false)
        assertEquals(2, f.starts)
        owner.retry()
        assertEquals(3, f.starts)
        assertNull(owner.selection.value?.subtitle)
    }

    @Test fun retirementDuringCommitPreventsRendererRestart() = switched(retryMs = 8_000) {
        f.control = { _, body ->
            assertEquals("committed", ack(body)?.get("state")?.jsonPrimitive?.content)
            commits += f.bodies.last().second
            if (commits.size == 2) 410 to """{"code":"session_ended"}"""
            else 503 to """{"code":"sharing_source_reconnecting","retry_after_ms":4294967295}"""
        }
        advance(8_000)
        await { commits.size == 2 }
        val sample = owner.launch { tickNow(false) }
        await { sample.isCompleted }
        // The predecessor retired, but the successor may still confirm.
        // A failed decoder cannot ask for a fresh session in the meantime.
        val recovery = requireNotNull(owner.rendererFailed(502, "load failed"))
        await { recovery.isCompleted }
        assertTrue(f.log.contains("delete ${f.session(9)}"))
        assertEquals(1, f.starts)
        assertEquals(2, commits.size)
        assertEquals(commits.first(), commits.last())
        assertTrue(owner.retiredWhilePlaying.value)
        assertFalse(renderer.active)
        owner.retry()
        replacement()
    }

    @Test fun retiredSuccessorCannotBeRestartedByQueuedRecovery() = switched {
        owner.rendererFailed(502, "load failed")
        owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(410, "session_ended"))
        await { f.log.contains("delete ${f.session(9)}") }
        assertEquals(1, f.starts)
        assertEquals(1, commits.size)
        assertTrue(owner.retiredWhilePlaying.value)
        assertFalse(renderer.active)
    }

    @Test fun pausedReplayRestoreRetirementWaitsForExplicitPlay(): Unit = runBlocking {
        val f = SharedFixture("429"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer)
        try {
            owner.start(f.plan(f.context(), selection = SharedSelection(PlaybackQuality.Auto, subtitle = 4)))
            owner.setPlaying(false)
            f.control = { _, body -> 200 to f.accepted(body, "staging") }
            owner.restoreSubtitle(null).join()
            owner.mediaAnswer(tv.plurx.app.data.SharedDeliveryAnswer(410, "session_ended"))
            assertEquals(1, f.starts)
            assertFalse(renderer.active)
            assertFalse(owner.retiredWhilePlaying.value)
            owner.setPlaying(true)
            assertEquals(2, f.starts)
            assertTrue(renderer.active)
            assertNull(owner.selection.value?.subtitle)
        } finally { owner.stop() }
    }

    @Test fun pendingSelectionSurvivesPreparationFallbackUntilStart(): Unit = runBlocking {
        val f = SharedFixture("430"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer)
        val deciding = java.util.concurrent.CountDownLatch(1)
        val release = java.util.concurrent.CountDownLatch(1)
        try {
            owner.start(f.plan(f.context()))
            f.control = { index, body -> 200 to f.accepted(body, if (index == 1) "staging" else "none") }
            f.decisionWire = {
                deciding.countDown()
                release.await(5, java.util.concurrent.TimeUnit.SECONDS)
                f.decision("transcode")
            }
            owner.change(manual720)
            assertEquals(manual720, owner.standingSelection)
            until("fallback is deciding") { deciding.count == 0L }
            assertEquals(manual720, owner.standingSelection)
            val tracks = requireNotNull(owner.standingSelection).copy(audio = 2)
            release.countDown()
            owner.change(tracks)
            assertEquals(manual720.copy(audio = 2), owner.selection.value)
        } finally { release.countDown(); owner.stop() }
    }

    @Test fun audioAfterRefusalKeepsAutoStepDown(): Unit = runBlocking {
        val f = SharedFixture("428"); f.login()
        val renderer = Renderer(f.log)
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer,
            preparedHandoff = true, clock = { 0L })
        try {
            f.startReply = { index, _ ->
                JsonObject(Json.parseToJsonElement(f.hlsReply(index)).jsonObject + ("height" to JsonPrimitive(1080))).toString()
            }
            owner.start(f.plan(f.context()))
            f.decisionWire = { f.decision("transcode") }
            f.control = { _, _ -> 409 to """{"code":"owner_changed"}""" }
            val rejected = SharedSelection(PlaybackQuality.Q1080)
            owner.change(rejected)
            assertEquals(PlaybackQuality.Auto, owner.selection.value?.quality)
            f.control = { _, body -> 200 to offer(f, body, expiresInMs = 60_000) }
            renderer.successorReady = false
            renderer.transfer = AutoCompletedTransfer(1_000_000, 4_000, 0L, "https://b.test", true, false, null,
                "https://b.test/api/v1/hls/${f.session(1)}/seg01.m4s", 2_000)
            owner.tickNow(false)
            until("Auto stages a lower height") { renderer.successorAt != null }
            f.control = { _, body -> 200 to f.accepted(body, "none") }
            val standing = requireNotNull(owner.standingSelection)
            assertEquals(PlaybackQuality.Auto, standing.quality)
            owner.change(standing.copy(audio = 2))
            val asked = f.body("control ${f.session(1)}", f.controls - 1).getValue("selection").jsonObject
            assertEquals(2, asked.getValue("audio_track").jsonPrimitive.int)
            assertEquals(720, asked.getValue("quality").jsonObject.getValue("height").jsonPrimitive.int)
            assertEquals(SharedSelection(PlaybackQuality.Auto, audio = 2), owner.selection.value)
            assertEquals(720, owner.currentPlan?.selection?.quality?.rungHeight)
        } finally { owner.stop() }
    }

    @Test fun slowFragmentStagesLowerHeightWithBufferAndUsesOfferedDeadline(): Unit = runBlocking {
        val f = SharedFixture("421"); f.login()
        val renderer = Renderer(f.log)
        var now = 0L
        val owner = SharedPlaybackOwner(this, { SharedDecisionClient.forTest(f.transport()) }, renderer,
            preparedHandoff = true, clock = { now }, deadlineClock = { now })
        try {
            f.startReply = { index, _ ->
                JsonObject(Json.parseToJsonElement(f.hlsReply(index)).jsonObject + ("height" to JsonPrimitive(1080))).toString()
            }
            owner.start(f.plan(f.context()))
            f.decisionWire = { f.decision("transcode") }
            f.control = { _, body -> 200 to offer(f, body, expiresInMs = 60_000) }
            renderer.successorReady = false
            val fast = AutoCompletedTransfer(1_000_000, 900, now, "https://b.test", true, false, null,
                "https://b.test/api/v1/hls/${f.session(1)}/seg01.m4s", 2_000)
            renderer.transfer = fast
            owner.tickNow(false)
            assertNull(renderer.successorAt)
            renderer.transfer = fast.copy(bodyDurationMs = 4_000)
            owner.tickNow(false)
            until("stages while playing") { renderer.successorAt != null }
            assertTrue(renderer.active)
            assertEquals(1, f.starts)
            assertEquals(720, f.body("control ${f.session(1)}", 1)["selection"]!!.jsonObject["quality"]!!.jsonObject["height"]!!.jsonPrimitive.int)
            now = 25_000
            delay(RENDEZVOUS_READY_POLL_MS * 3)
            assertNotNull("server granted more than the old 20 seconds", renderer.successorAt)
            now = 60_000
            until("expired offer releases only the successor") { renderer.successorAt == null }
            assertEquals(1, f.starts)
            assertTrue(renderer.active)
            assertEquals(PlaybackQuality.Auto, owner.selection.value?.quality)
        } finally { owner.stop() }
    }

    @Test fun retiredPredecessorDuringCommitReplaysWithoutDeletingTheSuccessor(): Unit = runBlocking {
        val f = SharedFixture("411"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer)
        try {
            owner.start(f.plan(f.context()))
            f.decisionWire = { f.decision("transcode") }
            var attempts = 0
            f.control = { _, body -> when {
                ack(body)?.get("state")?.jsonPrimitive?.content == "committed" ->
                    if (++attempts == 1) 410 to """{"code":"session_ended"}""" else 200 to f.accepted(body)
                else -> 200 to offer(f, body)
            } }
            owner.change(manual720)
            until("commit replay settles on the successor") { owner.currentSession?.sessionId == f.session(9) }
            assertEquals(2, attempts)
            assertFalse(owner.revoked.value)
            assertTrue(renderer.active)
            assertFalse(f.log.contains("delete ${f.session(9)}"))
            assertEquals(1, f.starts)
        } finally { owner.stop() }
    }

    @Test fun offeredSuccessorPrimesCommitsOnThePredecessorAndMovesControlAndProgress(): Unit = runBlocking {
        val f = SharedFixture("401"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer)
        owner.start(f.plan(f.context()))
        f.decisionWire = { query -> assertEquals("force=transcode", query); f.decision("transcode") }
        var lostCommit = true
        f.control = { _, body ->
            val ack = ack(body)
            when {
                ack == null && body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
                ack?.get("state")?.jsonPrimitive?.content == "committed" -> {
                    // The first commit's answer is lost; the same bytes go again.
                    if (lostCommit) { lostCommit = false; throw IOException("lost answer") }
                    200 to f.accepted(body, "none")
                }
                else -> 200 to offer(f, body)
            }
        }
        owner.change(manual720)
        until("the handoff settles") { owner.currentSession?.sessionId == f.session(9) }
        val predecessor = f.bodies.filter { it.first == "control ${f.session(1)}" }.map { Json.parseToJsonElement(it.second).jsonObject }
        // Sequence 1 declared both names and dual-player preparation.
        val first = predecessor.first()
        assertEquals(listOf("prepare_replacement", "shared_prepare_replacement"), first.getValue("supported_actions").jsonArray.map { it.jsonPrimitive.content })
        assertTrue(first.getValue("capabilities").jsonObject.getValue("dual_player_preparation").jsonPrimitive.boolean)
        // Every exchange on the predecessor carried the new ask, so B kept the successor.
        predecessor.forEach { assertEquals(720, it.getValue("selection").jsonObject.getValue("quality").jsonObject.getValue("height").jsonPrimitive.int) }
        val states = predecessor.mapNotNull { ack(it)?.getValue("state")?.jsonPrimitive?.content }
        assertEquals(listOf("metadata_ready", "buffer_ready", "committed", "committed"), states)
        val commits = f.bodies.filter { it.first == "control ${f.session(1)}" && it.second.contains("\"committed\"") }.map { it.second }
        assertEquals("a lost commit answer is asked again byte for byte", 1, commits.toSet().size)
        val commit = ack(Json.parseToJsonElement(commits.first()).jsonObject)!!
        assertEquals(actionId, commit.getValue("action_id").jsonPrimitive.content)
        assertEquals(0L, commit.getValue("committed_media_origin_ms").jsonPrimitive.long)
        assertEquals(1_800_000_000_000L, commit.getValue("first_frame_unix_ms").jsonPrimitive.long)
        assertTrue(f.log.contains("prepare successor https://b.test/api/v1/hls/${f.session(9)}/index.m3u8"))
        assertEquals(listOf("switch", "release predecessor"), f.log.filter { it == "switch" || it.startsWith("release") || it.startsWith("restore") })
        // No reopen, and B (not this client) retires the predecessor.
        assertEquals(1, f.starts); assertFalse(f.log.contains("delete ${f.session(1)}"))
        assertEquals(manual720, owner.selection.value)

        // Control and progress follow the successor's B tuple, from sequence 1.
        owner.tickNow(progress = true)
        val renewal = f.body("control ${f.session(9)}")
        assertEquals(1L, renewal.getValue("sequence").jsonPrimitive.long); assertEquals(f.generation(9), renewal.getValue("generation").jsonPrimitive.content)
        assertNotNull(renewal["capabilities"])
        assertEquals(720, renewal.getValue("selection").jsonObject.getValue("quality").jsonObject.getValue("height").jsonPrimitive.int)
        val beat = f.body("progress")
        assertEquals(f.session(9), beat.getValue("session_id").jsonPrimitive.content); assertEquals(8L, beat.getValue("sequence").jsonPrimitive.long)
        owner.stop()
        assertEquals("delete ${f.session(9)}", f.log.last())
        assertFalse(f.log.contains("delete ${f.session(1)}"))
    }

    @Test fun noneOnTheAskDeclinesAtOnceAndReopens(): Unit = runBlocking {
        val f = SharedFixture("402"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer)
        owner.start(f.plan(f.context()))
        f.decisionWire = { f.decision("transcode") }
        f.control = { _, body -> 200 to f.accepted(body, "none") }
        val before = f.log.size
        owner.change(manual720)
        assertEquals(listOf("control ${f.session(1)}", "decision?force=transcode", "start"), f.log.drop(before).take(3))
        assertEquals("delete ${f.session(1)}", f.log.last())
        assertFalse(f.log.any { it.startsWith("prepare successor") })
        owner.stop()
    }

    @Test fun aWithdrawnSuccessorIsAcknowledgedFailedAndTheChangeReopens(): Unit = runBlocking {
        val f = SharedFixture("403"); f.login()
        val renderer = Renderer(f.log).apply { successorReady = false }
        val owner = owner(this, f, renderer)
        owner.start(f.plan(f.context()))
        f.decisionWire = { f.decision("transcode") }
        var withdrawn = false
        f.control = { _, body -> when {
            body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
            withdrawn -> 200 to f.accepted(body, "none")
            else -> 200 to offer(f, body)
        } }
        owner.change(manual720)
        until("the successor primes") { f.log.any { it.startsWith("prepare successor") } }
        // B withdraws it (its deadline, the Source's refusal); the next exchange says so.
        withdrawn = true
        owner.tickNow(progress = false)
        until("the change reopens") { f.starts == 2 }
        until("the predecessor is released") { f.log.contains("delete ${f.session(1)}") }
        val states = f.bodies.filter { it.first == "control ${f.session(1)}" }.mapNotNull { ack(Json.parseToJsonElement(it.second).jsonObject)?.getValue("state")?.jsonPrimitive?.content }
        assertEquals(listOf("failed"), states)
        assertTrue(f.log.indexOf("release successor") < f.log.lastIndexOf("start"))
        assertEquals(720, f.body("start", 1).getValue("height").jsonPrimitive.int)
        assertEquals(manual720, owner.selection.value)
        owner.stop()
    }

    @Test fun aRefusedCommitPutsThePredecessorBackAndTakesTheReopen(): Unit = runBlocking {
        val f = SharedFixture("404"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer)
        owner.start(f.plan(f.context()))
        f.decisionWire = { f.decision("transcode") }
        f.control = { _, body -> when {
            body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
            ack(body)?.get("state")?.jsonPrimitive?.content == "committed" -> 409 to "{\"code\":\"stale_control\"}"
            else -> 200 to offer(f, body)
        } }
        owner.change(manual720)
        until("the change reopens") { f.starts == 2 }
        until("the predecessor is released") { f.log.contains("delete ${f.session(1)}") }
        val order = f.log.drop(2).filter { it in setOf("switch", "restore predecessor", "start") }
        assertEquals(listOf("switch", "restore predecessor", "start"), order)
        assertEquals(f.session(2), owner.currentSession?.sessionId)
        owner.stop()
    }

    @Test fun aSeekWhileStagingAbandonsTheHandoffAndReopensAtTheTarget(): Unit = runBlocking {
        val f = SharedFixture("405"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer)
        owner.start(f.plan(f.context()))
        f.decisionWire = { f.decision("transcode") }
        f.control = { _, body -> 200 to f.accepted(body, "staging") }
        owner.change(manual720)
        val before = f.log.size
        owner.seek(60_000)
        assertEquals(listOf("seek 60000", "decision?force=transcode", "start", "attach hls https://b.test/api/v1/hls/${f.session(2)}/master.m3u8 @60000", "delete ${f.session(1)}"), f.log.drop(before))
        assertEquals(720, f.body("start", 1).getValue("height").jsonPrimitive.int)
        owner.stop()
    }

    /**
     * Review F-7: only the first offer reaches the ledger from `beginSuccessor`;
     * a later accepted exchange for the same action with less time left must
     * still tighten the bound while priming, and priming past it withdraws.
     * The deadline clock is driven by hand, standing in for `elapsedRealtime`.
     */
    @Test fun aSameActionExchangeWithLessTimeDuringPrimingTightensTheDeadlineAndWithdraws(): Unit = runBlocking {
        val f = SharedFixture("406"); f.login()
        val renderer = Renderer(f.log).apply { successorReady = false }
        var elapsed = 7_000_000L
        val owner = owner(this, f, renderer) { elapsed }
        owner.start(f.plan(f.context()))
        f.decisionWire = { f.decision("transcode") }
        var ttl = 300_000L
        f.control = { _, body -> when {
            body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
            else -> 200 to offer(f, body, expiresInMs = ttl)
        } }
        owner.change(manual720)
        until("the successor primes") { f.log.any { it.startsWith("prepare successor") } }
        fun states() = f.bodies.filter { it.first == "control ${f.session(1)}" }
            .mapNotNull { ack(Json.parseToJsonElement(it.second).jsonObject)?.getValue("state")?.jsonPrimitive?.content }
        // B re-renders the same action with 5 s left on a cadence exchange.
        ttl = 5_000
        owner.tickNow(progress = false)
        // One millisecond short of send + 5 s - the 3 s reserve: still priming.
        elapsed += 1_999
        delay(400)
        assertEquals(emptyList<String>(), states())
        assertEquals(1, f.starts)
        // The tightened bound passes; the original 300 s would not have.
        elapsed += 1
        until("the change reopens") { f.starts == 2 }
        assertEquals(listOf("failed"), states())
        assertTrue(f.log.contains("release successor"))
        assertFalse("the incumbent was never switched away from", f.log.contains("switch"))
        assertTrue(f.log.indexOf("release successor") < f.log.lastIndexOf("start"))
        owner.stop()
    }

    /** The first offer alone, across a simulated sleep: the reversible phase withdraws. */
    @Test fun theFirstOffersDeadlineLapsingBeforeTheSwitchWithdrawsWithFailed(): Unit = runBlocking {
        val f = SharedFixture("407"); f.login()
        val renderer = Renderer(f.log).apply { successorReady = false }
        var elapsed = 1_000L
        val owner = owner(this, f, renderer) { elapsed }
        owner.start(f.plan(f.context()))
        f.decisionWire = { f.decision("transcode") }
        f.control = { _, body -> when {
            body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
            else -> 200 to offer(f, body, expiresInMs = 60_000)
        } }
        owner.change(manual720)
        until("the successor primes") { f.log.any { it.startsWith("prepare successor") } }
        // Deep sleep: the sleep-inclusive clock runs on, nothing else does.
        elapsed += 600_000
        until("the change reopens") { f.starts == 2 }
        val states = f.bodies.filter { it.first == "control ${f.session(1)}" }
            .mapNotNull { ack(Json.parseToJsonElement(it.second).jsonObject)?.getValue("state")?.jsonPrimitive?.content }
        assertEquals(listOf("failed"), states)
        assertFalse(f.log.contains("switch"))
        owner.stop()
    }

    /** Deciding the successor's plan suspends: an offer that runs out meanwhile fetches nothing. */
    @Test fun anOfferThatExpiresWhileItsPlanIsDecidedFetchesNothing(): Unit = runBlocking {
        val f = SharedFixture("409"); f.login()
        val renderer = Renderer(f.log)
        var elapsed = 1_000L
        var offered = false
        val owner = owner(this, f, renderer) { elapsed }
        owner.start(f.plan(f.context()))
        // 4 s left clears the 3 s reserve on arrival; the decision takes 2 s.
        f.decisionWire = { if (offered) elapsed += 2_000; f.decision("transcode") }
        f.control = { _, body -> when {
            body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
            else -> { offered = true; 200 to offer(f, body, expiresInMs = 4_000) }
        } }
        owner.change(manual720)
        until("the change reopens") { f.starts == 2 }
        val states = f.bodies.filter { it.first == "control ${f.session(1)}" }
            .mapNotNull { ack(Json.parseToJsonElement(it.second).jsonObject)?.getValue("state")?.jsonPrimitive?.content }
        assertTrue("the decision ran after the offer", elapsed >= 3_000L)
        assertEquals(listOf("failed"), states)
        assertFalse(f.log.any { it.startsWith("prepare successor") })
        assertFalse(f.log.contains("switch"))
        owner.stop()
    }

    /** The answer to `metadata_ready` can spend the budget: nothing is parked for it. */
    @Test fun aMetadataAnswerThatSpendsTheBudgetParksNothing(): Unit = runBlocking {
        val f = SharedFixture("410"); f.login()
        val renderer = Renderer(f.log)
        val owner = owner(this, f, renderer) { 1_000L }
        owner.start(f.plan(f.context()))
        f.decisionWire = { f.decision("transcode") }
        f.control = { _, body -> when {
            body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
            ack(body) != null -> 200 to offer(f, body, expiresInMs = 3_000)
            else -> 200 to offer(f, body, expiresInMs = 60_000)
        } }
        owner.change(manual720)
        until("the change reopens") { f.starts == 2 }
        val states = f.bodies.filter { it.first == "control ${f.session(1)}" }
            .mapNotNull { ack(Json.parseToJsonElement(it.second).jsonObject)?.getValue("state")?.jsonPrimitive?.content }
        assertEquals(listOf("metadata_ready", "failed"), states)
        assertTrue(f.log.any { it.startsWith("prepare successor") })
        assertFalse("no park past the deadline", f.log.contains("park"))
        assertTrue(f.log.contains("release successor"))
        owner.stop()
    }

    /** Once the switch is recorded, the deadline passing changes nothing: settlement decides. */
    @Test fun theDeadlineLapsingAfterTheSwitchLeavesTheCommitToSettlement(): Unit = runBlocking {
        val f = SharedFixture("408"); f.login()
        val renderer = Renderer(f.log)
        var elapsed = 1_000L
        renderer.onSwitch = { elapsed += 10_000_000 }
        val owner = owner(this, f, renderer) { elapsed }
        owner.start(f.plan(f.context()))
        f.decisionWire = { f.decision("transcode") }
        f.control = { _, body -> when {
            body.getValue("sequence").jsonPrimitive.long == 1L -> 200 to f.accepted(body, "staging")
            ack(body)?.get("state")?.jsonPrimitive?.content == "committed" -> 200 to f.accepted(body, "none")
            else -> 200 to offer(f, body, expiresInMs = 60_000)
        } }
        owner.change(manual720)
        until("the handoff settles") { owner.currentSession?.sessionId == f.session(9) }
        val states = f.bodies.filter { it.first == "control ${f.session(1)}" }
            .mapNotNull { ack(Json.parseToJsonElement(it.second).jsonObject)?.getValue("state")?.jsonPrimitive?.content }
        assertEquals(listOf("metadata_ready", "buffer_ready", "committed"), states)
        assertEquals(1, f.starts)
        owner.stop()
    }
}
