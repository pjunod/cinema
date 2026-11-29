package tv.plurx.app.player

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okio.Buffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.Net
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.ProgressReq
import tv.plurx.app.data.Session

class PlaybackTelemetryTest {

    private class StubTelemetryPlayer : PlaybackTelemetryPlayer {
        override var buffering = false
        override var playbackRequested = true
        override var playerPositionMs = 2_000L
        override var mediaPositionMs = 122_000L
        override var bufferedPositionMs = 5_000L
        override var videoHeight = 1080
    }

    private val fakePlan = object : PlanLike {
        override val title = "Wiring Fixture"
        override val videoCodec = "hevc"
        override val requestedQuality = PlaybackQuality.Auto
        override val fileId = 42L
        override val playUrl = "http://plurx.test/video"
        override val mode = "transcode"
        override val durationMs = 300_000L
        override val audio = emptyList<tv.plurx.app.data.AudioTrack>()
        override val subtitles = emptyList<tv.plurx.app.data.SubTrack>()
        override val sourceHeight = 2160
        override val aac = true
        override val preserveDolbyVision = false
        override val deliveredDynamicRange = "sdr"
        override val deliveredDolbyVisionProfile: Int? = null
    }

    @Test
    fun ttffIsTheFirstFrameAfterPrepareAndOnlyThatFrame() {
        val tracker = PlaybackTTFFTracker()
        val attempt = tracker.begin("cold-start", observedAtMs = 1_000)

        // A departing item's last frame cannot satisfy the new attempt.
        assertNull(tracker.firstFrame(observedAtMs = 1_100))
        tracker.prepared(attempt)

        val measurement = tracker.firstFrame(observedAtMs = 1_725)
        assertEquals("a1", measurement?.attempt?.id)
        assertEquals("cold-start", measurement?.attempt?.reason)
        assertEquals(725L, measurement?.elapsedMs)
        assertNull(tracker.firstFrame(observedAtMs = 1_900))

        val retry = tracker.begin("fallback", observedAtMs = 2_000)
        tracker.prepared(retry)
        assertEquals("a2", tracker.firstFrame(observedAtMs = 2_300)?.attempt?.id)
    }

    @Test
    fun aSupersededAttemptCannotCancelTheCurrentOne() {
        val tracker = PlaybackTTFFTracker()
        val old = tracker.begin("seek", observedAtMs = 10)
        val current = tracker.begin("audio", observedAtMs = 20)

        tracker.cancel(old)
        tracker.prepared(current)

        assertEquals("audio", tracker.firstFrame(observedAtMs = 45)?.attempt?.reason)
    }

    @Test
    // client-fix: android.perf2-n0-telemetry-wiring source=clients/android/app/src/main/java/tv/plurx/app/player/Controller.kt anchor="playbackTelemetry.firstFrame(monotonicNowMs())"
    fun controllerWiringPostsResumeTtffFromStartThroughFirstFrame() {
        val player = StubTelemetryPlayer()
        val events = mutableListOf<PlaybackClientLog>()
        val telemetry = ControllerPlaybackTelemetry(
            plan = fakePlan,
            player = player,
            context = {
                PlaybackTelemetryContext(
                    method = "transcode",
                    encoder = "qsv",
                    sessionId = "session-7",
                )
            },
            emit = events::add,
        )

        val attempt = telemetry.begin("resume", observedAtMs = 100)
        telemetry.prepared(attempt)
        telemetry.firstFrame(observedAtMs = 850)

        val event = events.single()
        assertEquals("ttff", event.event)
        assertEquals("resume", event.reason)
        assertEquals("a1", event.attempt)
        assertEquals(750L, event.ms)
        assertEquals("Android Media3", event.ua)
        assertEquals("transcode", event.method)
        assertEquals("session-7", event.sessionId)
        assertEquals(3.0, event.runway)
        assertEquals(1080, event.height)
    }

    private fun telemetry(events: MutableList<PlaybackClientLog>) = ControllerPlaybackTelemetry(
        fakePlan,
        StubTelemetryPlayer(),
        { PlaybackTelemetryContext("remux", null, null) },
        events::add,
    )

    @Test
    // client-fix: android.seek-picture-does-not-inflate-ttff source=clients/android/app/src/main/java/tv/plurx/app/player/PlaybackTelemetry.kt anchor="if (ttffTracker.currentAttempt()?.reason == \"seek\") return null"
    fun seekReportsPresentedPictureOnceWithoutInflatingTtff() {
        val events = mutableListOf<PlaybackClientLog>()
        val telemetry = telemetry(events)
        val intent = PlaybackIntent(initialQuality = PlaybackQuality.Auto)
        val pending = intent.beginSeek(10_000, 0)
        val attempt = telemetry.begin("seek", 100, pending.sequence)
        assertNull(telemetry.firstFrame(120))
        telemetry.prepared(attempt)
        intent.markExecuted(pending.sequence, observedAtMs = 100)
        assertNull(telemetry.firstFrame(450)) // Startup renderer edge is not the seek proof.
        assertFalse(telemetry.presentedVideoFrame(intent, 7_000, pending.sequence, 450))
        assertTrue(events.isEmpty())
        assertTrue(telemetry.presentedVideoFrame(intent, 10_000, pending.sequence, 450))
        assertFalse(telemetry.presentedVideoFrame(intent, 10_000, pending.sequence, 500))
        telemetry.cancel(attempt)
        telemetry.cancelPending()
        assertEquals(listOf("seek_resumed"), events.map { it.event })
        assertEquals(350L, events.single().ms)
        assertEquals("remux", events.single().method)
        assertEquals(42L, events.single().fileId)
    }

    @Test
    fun supersededAndClosedSeeksEachEndOnceAndStaleCancellationCannotEndTheNextSeek() {
        val events = mutableListOf<PlaybackClientLog>()
        val telemetry = telemetry(events)
        val intent = PlaybackIntent(initialQuality = PlaybackQuality.Auto)
        val first = intent.beginSeek(10_000, 0)
        val old = telemetry.begin("seek", 100, first.sequence)
        telemetry.prepared(old)
        intent.markExecuted(first.sequence, observedAtMs = 100)
        val next = intent.beginSeek(20_000, 0)
        telemetry.supersedeForIntent(next.sequence) // Only the old dispatched command ends.
        telemetry.supersedeForIntent(next.sequence)
        val current = telemetry.begin("seek", 200, next.sequence)
        telemetry.cancel(old)
        telemetry.prepared(current)
        intent.markExecuted(next.sequence, observedAtMs = 200)
        assertFalse(telemetry.presentedVideoFrame(intent, 10_000, first.sequence, 400))
        assertTrue(telemetry.presentedVideoFrame(intent, 20_000, next.sequence, 500))
        val closing = intent.beginSeek(30_000, 20_000)
        val closed = telemetry.begin("seek", 600, closing.sequence)
        telemetry.prepared(closed)
        telemetry.cancelPending()
        telemetry.cancel(closed)
        assertNull(telemetry.firstFrame(800))
        assertEquals(listOf("seek_abandoned", "seek_resumed", "seek_abandoned"), events.map { it.event })
        assertEquals(listOf(old.id, current.id, closed.id), events.map { it.attempt })
        assertNull(events.first().ms)
        assertEquals(300L, events[1].ms)
    }

    @Test
    fun remuxKeyframeBeforeTargetWaitsForRenderedProgressAcrossTheDestination() {
        val events = mutableListOf<PlaybackClientLog>()
        val telemetry = telemetry(events)
        val intent = PlaybackIntent(initialQuality = PlaybackQuality.Auto)
        val pending = intent.beginSeek(10_000, 0)
        val attempt = telemetry.begin("seek", 100, pending.sequence)
        telemetry.prepared(attempt)
        intent.markExecuted(pending.sequence, observedAtMs = 100)
        assertNull(telemetry.firstFrame(200))
        assertFalse(telemetry.presentedVideoFrame(intent, 8_900, pending.sequence, 200))
        assertFalse(telemetry.presentedVideoProgress(intent, 9_999, pending.sequence, 300))
        assertTrue(events.isEmpty())
        assertTrue(telemetry.presentedVideoProgress(intent, 10_100, pending.sequence, 500))
        assertEquals("seek_resumed", events.single().event)
        assertEquals(400L, events.single().ms)
    }

    @Test
    // client-fix: android.same-intent-recovery-retains-seek source=clients/android/app/src/main/java/tv/plurx/app/player/PlaybackTelemetry.kt anchor="if (pendingSeekSequence != null && pendingSeekSequence == intentSequence) {"
    fun sameIntentRecoveryKeepsTheOriginalSeekClockAndCannotBecomeStartupTtff() {
        val events = mutableListOf<PlaybackClientLog>()
        val telemetry = telemetry(events)
        val intent = PlaybackIntent(initialQuality = PlaybackQuality.Auto)
        val pending = intent.beginSeek(10_000, 0)
        val attempt = telemetry.begin("seek", 100, pending.sequence)
        telemetry.prepared(attempt)
        intent.markExecuted(pending.sequence, observedAtMs = 100)
        for (reason in listOf("presentation-recovery", "fallback", "stall")) {
            telemetry.supersedeForIntent(pending.sequence)
            val repairing = telemetry.begin(reason, 400, pending.sequence)
            assertEquals(attempt.id, repairing.id)
            assertEquals(attempt.startedAtMs, repairing.startedAtMs)
            telemetry.cancel(attempt) // A cancelled predecessor repair no longer owns the seek.
            telemetry.prepared(attempt) // Its late readiness cannot arm this replacement.
            telemetry.prepared(repairing)
            intent.markExecuted(pending.sequence, observedAtMs = 400)
            assertNull(telemetry.firstFrame(450))
            assertFalse(telemetry.presentedVideoFrame(intent, 10_000, pending.sequence, 450, expectedAttempt = attempt))
            assertFalse(telemetry.presentedVideoFrame(intent, 1_000, pending.sequence, 450))
        }
        assertTrue(events.isEmpty())
        assertTrue(telemetry.presentedVideoFrame(intent, 10_000, pending.sequence, 650))
        assertEquals(listOf("seek_resumed"), events.map { it.event })
        assertEquals(550L, events.single().ms)
        assertEquals(attempt.id, events.single().attempt)
    }

    @Test
    fun audioSeekRequiresAnActiveReadyAdvancingDestinationClockAcrossRecovery() {
        val events = mutableListOf<PlaybackClientLog>()
        val telemetry = telemetry(events)
        val intent = PlaybackIntent(initialQuality = PlaybackQuality.Auto)
        val pending = intent.beginSeek(10_000, 0)
        val attempt = telemetry.begin("seek", 100, pending.sequence)
        telemetry.prepared(attempt)
        intent.markExecuted(pending.sequence, observedAtMs = 100)
        assertFalse(telemetry.presentedAudio(intent, 10_000, pending.sequence, 600, true, 1.0, false))
        assertFalse(telemetry.presentedAudio(intent, 10_000, pending.sequence, 800, false, 1.0, true))
        val repaired = telemetry.begin("presentation-recovery", 900, pending.sequence)
        assertEquals(attempt.id, repaired.id)
        assertEquals(attempt.startedAtMs, repaired.startedAtMs)
        telemetry.cancel(attempt)
        telemetry.prepared(repaired)
        intent.markExecuted(pending.sequence, observedAtMs = 900)
        assertFalse(telemetry.presentedAudio(intent, 10_030, pending.sequence, 1200, true, 1.0, true))
        assertFalse(telemetry.presentedAudio(intent, 10_030, pending.sequence, 1400, true, 1.0, true))
        assertTrue(events.isEmpty())
        assertTrue(telemetry.presentedAudio(intent, 10_100, pending.sequence, 1600, true, 1.0, true))
        assertEquals(listOf("seek_resumed"), events.map { it.event })
        assertEquals(1500L, events.single().ms)
    }

    @Test
    fun coldStartStillReportsTtffAndItsCancellationNeverReportsASeek() {
        val events = mutableListOf<PlaybackClientLog>()
        val telemetry = telemetry(events)
        val cold = telemetry.begin("cold-start", 100)
        telemetry.prepared(cold)
        telemetry.firstFrame(900)
        val next = telemetry.begin("resume", 1000)
        telemetry.cancel(next)
        assertEquals(listOf("ttff"), events.map { it.event })
        assertEquals(800L, events.single().ms)
    }

    @Test
    // client-fix: android.live-progress-method-is-encoded source=clients/android/app/src/main/java/tv/plurx/app/data/Models.kt anchor="@kotlinx.serialization.EncodeDefault"
    fun liveProgressNamesNormalizedDeliveryWhileRecordedReplayAlwaysOmitsMethod() {
        for ((delivery, expected) in listOf("direct" to "direct_play", "direct_play" to "direct_play", "remux" to "remux", "transcode" to "transcode")) {
            val live = ProgressReq(2000, 9000, deliveryMethod = normalizedPlaybackMethod(delivery))
            val json = Net.json.parseToJsonElement(Net.json.encodeToString(live)).jsonObject
            assertEquals(expected, json.getValue("method").jsonPrimitive.content)
            assertFalse(json.containsKey("recorded_at"))
            val replay = ProgressReq(2000, 9000, 1234, deliveryMethod = delivery)
            val offline = Net.json.parseToJsonElement(Net.json.encodeToString(replay)).jsonObject
            assertNull(replay.method)
            assertFalse(offline.containsKey("method"))
            assertEquals("1234", offline.getValue("recorded_at").jsonPrimitive.content)
            assertFalse(offline.containsKey("deliveryMethod"))
        }
        assertNull(normalizedPlaybackMethod("unknown"))
    }

    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    @Test
    // client-fix: android.seek-abandonment-survives-dismissal source=clients/android/app/src/main/java/tv/plurx/app/ui/AppViewModel.kt anchor="postPlaybackClientLog(viewModelScope, event)"
    fun dismissalCannotCancelQueuedAbandonmentOrRebindItToTheNextProfile() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val appScope = CoroutineScope(SupervisorJob() + dispatcher)
        val screenScope = CoroutineScope(SupervisorJob() + dispatcher)
        val transportReady = CompletableDeferred<Unit>()
        val delivered = mutableListOf<okhttp3.Request>()
        val origin = Session.origin
        val token = Session.token
        try {
            Session.origin = "http://original.test:32400"
            Session.token = "original-test-profile"
            val bridge = ControllerPlaybackTelemetry(fakePlan, StubTelemetryPlayer(),
                { PlaybackTelemetryContext("remux", null, null) },
                { event ->
                    postPlaybackClientLog(appScope, event, dispatcher) { request ->
                        transportReady.await()
                        delivered.add(request)
                    }
                },
            )
            val seek = bridge.begin("seek", 100)
            bridge.prepared(seek)
            bridge.cancelPending()
            runCurrent() // The real diagnostic coroutine has reached its transport.
            screenScope.cancel() // Composition's scope ends before HTTP delivery.
            Session.origin = "http://next.test:32400"
            Session.token = "next-test-profile"
            transportReady.complete(Unit)
            runCurrent()
            bridge.cancelPending()
            runCurrent()
            val request = delivered.single()
            assertEquals("http://original.test:32400/api/v1/client-log", request.url.toString())
            assertEquals("Bearer original-test-profile", request.header("Authorization"))
            val body = Buffer().also { request.body!!.writeTo(it) }.readUtf8()
            assertEquals("seek_abandoned", Net.json.parseToJsonElement(body).jsonObject.getValue("event").jsonPrimitive.content)
            assertFalse(body.contains("test-profile"))
        } finally {
            Session.origin = origin
            Session.token = token
            screenScope.cancel()
            appScope.cancel()
        }
    }

    @Test
    fun stallReportsFinalDurationAtRecoveryAndProgressRearmsIt() {
        val tracker = BufferingStallTracker()

        assertNull(tracker.sample(true, true, true, positionMs = 5_000, observedAtMs = 0))
        assertNull(tracker.sample(true, true, true, positionMs = 5_000, observedAtMs = 5_999))
        // Crossing the threshold does not freeze the reported value at 6 s.
        assertNull(tracker.sample(true, true, true, positionMs = 5_000, observedAtMs = 6_000))
        assertEquals(
            StallMeasurement(durationMs = 8_000, positionMs = 5_000),
            tracker.sample(false, true, true, positionMs = 5_000, observedAtMs = 8_000),
        )

        // Progress ends one stagnant interval and begins a fresh one even if
        // Media3 still says buffering.
        assertNull(tracker.sample(true, true, true, positionMs = 5_000, observedAtMs = 10_000))
        assertEquals(
            StallMeasurement(durationMs = 7_000, positionMs = 5_250),
            tracker.sample(true, true, true, positionMs = 5_250, observedAtMs = 17_000),
        )
        assertNull(tracker.sample(true, true, true, positionMs = 5_250, observedAtMs = 22_999))
        assertEquals(
            StallMeasurement(durationMs = 6_000, positionMs = 5_250),
            tracker.sample(false, true, true, positionMs = 5_250, observedAtMs = 23_000),
        )
    }

    @Test
    fun startupAndPausedBufferingNeverBecomeStalls() {
        val tracker = BufferingStallTracker()

        assertNull(tracker.sample(true, true, false, positionMs = 0, observedAtMs = 0))
        assertNull(tracker.sample(true, true, false, positionMs = 0, observedAtMs = 20_000))

        assertNull(tracker.sample(true, true, true, positionMs = 5_000, observedAtMs = 21_000))
        assertNull(tracker.sample(true, true, true, positionMs = 5_000, observedAtMs = 27_000))
        // Pausing cancels the in-flight interval instead of emitting it later.
        assertNull(tracker.sample(true, false, true, positionMs = 5_000, observedAtMs = 28_000))
        assertNull(tracker.sample(false, false, true, positionMs = 5_000, observedAtMs = 35_000))

        assertNull(tracker.sample(true, true, true, positionMs = 5_000, observedAtMs = 36_000))
        assertNull(tracker.sample(false, true, true, positionMs = 5_000, observedAtMs = 41_999))
    }

    @Test
    // client-fix: android.open-buffering-recovery-deadline source=clients/android/app/src/main/java/tv/plurx/app/player/PlaybackTelemetry.kt anchor="internal class OpenPlaybackStallTracker("
    fun openBufferingFiresWhileStillFrozenAndControlGetsOnlyOneBoundedDeferral() {
        val tracker = OpenPlaybackStallTracker()

        assertNull(tracker.sample(true, false, true, 12_000, 0))
        assertNull(tracker.sample(true, false, true, 12_000, 7_999))
        val first = tracker.sample(true, false, true, 12_000, 8_000)
        assertEquals(8_000L, first?.durationMs)
        assertTrue(first?.controlMayDefer == true)
        assertTrue("the first verdict may defer inside the absolute cap", tracker.defer(9_500))

        assertNull(tracker.sample(true, false, true, 12_000, 19_999))
        assertEquals(1L, tracker.nextSampleDelayMs(19_999, establishedPlayback = true))
        val deadline = tracker.sample(true, false, true, 12_000, 20_000)
        assertEquals(20_000L, deadline?.durationMs)
        assertFalse(deadline?.controlMayDefer ?: true)
        assertFalse("control cannot restart the twenty-second clock", tracker.defer(20_000))
    }

    @Test
    // client-fix: android.loaded-wait-native-reevaluation-episode source=clients/android/app/src/main/java/tv/plurx/app/player/PlaybackTelemetry.kt anchor="nativeReevaluationSpent = false"
    fun lifecycleRefillLoadedWaitClaimsOneReevaluationWithoutCreatingAnotherDeadline() {
        val tracker = OpenPlaybackStallTracker()

        assertNull(tracker.sample(true, false, true, 12_000, 0))
        val first = tracker.sample(true, false, true, 12_000, 8_000)
        assertTrue(first?.controlMayDefer == true)
        assertTrue("the loaded wait spends one native reevaluation", tracker.claimNativeReevaluation())
        assertFalse("a repeated callback cannot nudge twice", tracker.claimNativeReevaluation())

        assertNull("presentation progress closes the old episode", tracker.sample(true, false, true, 12_300, 12_000))
        assertNull(tracker.sample(true, false, true, 12_300, 13_000))
        assertTrue("the next genuine episode owns a fresh allowance", tracker.claimNativeReevaluation())

        tracker.reset()
        assertNull(tracker.sample(true, false, true, 12_300, 20_000))
        tracker.sample(true, false, true, 12_300, 28_000)
        assertTrue(tracker.claimNativeReevaluation())
        assertNull("the fired episode awaits its owner's action, not another timer", tracker.sample(true, false, true, 12_300, 40_000))
    }

    @Test
    fun progressPauseAndStartupCancelAnOpenBufferingDeadline() {
        val tracker = OpenPlaybackStallTracker()
        assertNull(tracker.sample(true, false, true, 5_000, 0))
        assertNull("real progress rearms", tracker.sample(true, false, true, 5_300, 7_000))
        assertNull("pause cancels", tracker.sample(false, false, true, 5_300, 20_000))
        assertNull(tracker.sample(true, false, true, 5_300, 41_000))
        assertNull(tracker.sample(true, false, true, 5_300, 48_999))
        assertEquals(8_000L, tracker.sample(true, false, true, 5_300, 49_000)?.durationMs)
    }

    @Test
    fun presentationProgressAgeIsUnknownUntilTheFirstActualAdvance() {
        val tracker = OpenPlaybackStallTracker()
        assertNull(tracker.progressAgeMs(5_000))
        assertNull(tracker.sample(true, false, true, 5_000, 5_000))
        assertNull(tracker.progressAgeMs(5_250))
        assertNull(tracker.sample(true, false, true, 5_300, 5_300))
        assertEquals(200L, tracker.progressAgeMs(5_500))
    }

    @Test
    // client-fix: android.paused-buffering-is-not-an-active-wait source=clients/android/app/src/main/java/tv/plurx/app/player/PlaybackTelemetry.kt anchor="internal fun playbackIsWaiting"
    fun pausedBufferingIsNotPresentedAsAnActiveWait() {
        assertTrue(playbackIsWaiting(true, androidx.media3.common.Player.STATE_BUFFERING))
        assertFalse(playbackIsWaiting(false, androidx.media3.common.Player.STATE_BUFFERING))
        assertFalse(playbackIsWaiting(true, androidx.media3.common.Player.STATE_READY))
    }

    @Test
    fun startupReadyFreezeAndStateFlapsHaveFiniteDeadlines() {
        val tracker = OpenPlaybackStallTracker()

        assertNull(tracker.sample(true, false, false, 0, 0))
        // No Media3 state is an input: READY/BUFFERING flaps cannot reset the
        // monotonic no-progress episode.
        assertNull(tracker.sample(true, false, false, 0, 29_999))
        val startup = tracker.sample(true, false, false, 0, 30_000)
        assertEquals(30_000L, startup?.durationMs)
        assertFalse(startup?.controlMayDefer ?: true)
        assertFalse(startup?.establishedPlayback ?: true)
    }

    @Test
    fun endedPlaybackCancelsAnOpenDeadline() {
        val tracker = OpenPlaybackStallTracker()
        assertNull(tracker.sample(true, false, true, 5_000, 0))
        assertNull(tracker.sample(true, true, true, 5_000, 20_000))
        assertNull(tracker.sample(true, false, true, 5_000, 21_000))
        assertNull(tracker.sample(true, false, true, 5_000, 28_999))
    }

    @Test
    fun clientLogRequestMatchesTheTypedServerContractWithoutSecretsOrMediaUrls() {
        val request = clientLogRequest(
            origin = "http://plurx.test:32400/",
            event = PlaybackClientLog(
                level = "info",
                event = "ttff",
                message = "first frame after 900 ms",
                method = "transcode",
                title = "Example",
                fileId = 42,
                vcodec = "hevc",
                ua = "Android Media3",
                attempt = "a1",
                reason = "cold-start",
                runway = 3.2,
                ms = 900,
                height = 1080,
                encoder = "qsv",
                sessionId = "session-7",
            ),
        )
        val buffer = Buffer()
        request.body!!.writeTo(buffer)
        val body = buffer.readUtf8()
        val json = Net.json.parseToJsonElement(body).jsonObject

        assertEquals("POST", request.method)
        assertEquals("http://plurx.test:32400/api/v1/client-log", request.url.toString())
        assertEquals("application", request.body!!.contentType()?.type)
        assertEquals("json", request.body!!.contentType()?.subtype)
        assertEquals("ttff", json.getValue("event").jsonPrimitive.content)
        assertEquals("transcode", json.getValue("method").jsonPrimitive.content)
        assertEquals("42", json.getValue("file_id").jsonPrimitive.content)
        assertEquals("session-7", json.getValue("session_id").jsonPrimitive.content)
        assertEquals("900", json.getValue("ms").jsonPrimitive.content)
        assertEquals("Android Media3", json.getValue("ua").jsonPrimitive.content)
        assertFalse(json.containsKey("src"))
        assertFalse(json.containsKey("session"))
        assertFalse(body.contains("Bearer "))
        assertNull(request.header("Authorization"))
    }

    @Test
    fun markerOffersAreReportedOncePerPlaybackGenerationAndBoundary() {
        val ledger = MarkerOfferLedger()

        assertTrue(ledger.shouldReport("generation-a", "intro", 1_000))
        assertFalse(ledger.shouldReport("generation-a", "intro", 1_000))
        assertTrue(ledger.shouldReport("generation-b", "intro", 1_000))
        assertTrue(ledger.shouldReport("generation-b", "credits", 80_000))
    }

    @Test
    // client-fix: android.pre-media3-failure-telemetry source=clients/android/app/src/main/java/tv/plurx/app/player/PlaybackTelemetry.kt anchor="internal fun redactedFailureDetail("
    fun preMediaFailureNamesItsStageWithoutLeakingExceptionText() {
        val event = planLoadFailureEvent(
            fileId = 5209,
            reason = "cold-start",
            stage = "decision",
            error = IllegalStateException(
                "request https://plurx.test/file?token=do-not-send failed",
            ),
        )

        assertEquals("playback_error", event.event)
        assertEquals("Android preflight", event.ua)
        assertEquals("cold-start", event.reason)
        assertEquals("stage=decision type=IllegalStateException", event.detail)
        assertFalse(event.detail.orEmpty().contains("do-not-send"))
    }

    /**
     * The server's `ClientRecoverySample` requires `cause` and `age_ms`.
     * `Net.json` omits default values, so a zero age or a "decode" cause must
     * still reach the wire, or every Android sample is refused with 422.
     */
    @Test
    // client-fix: android.recovery-sample-encodes-cause-and-age source=clients/android/app/src/main/java/tv/plurx/app/player/PlaybackTelemetry.kt anchor="internal fun rejectFailedDecoderCandidate(rejected: MutableSet<String>, candidateId: String): Boolean ="
    fun candidateRecoverySampleAlwaysEncodesCauseAndAge() {
        val sample = CandidateRecoverySample(
            cause = "decode", event_id = "12345678-1234-1234-1234-123456789abc",
            candidate_id = "candidate-a", recipe_digest = List(32) { it }, age_ms = 0,
            decoder_failed = true, rendered_elapsed_ms = 0, position_progress_ms = 0,
            dropped_frames = 0, runway_ms = 0,
        )
        val log = PlaybackClientLog(level = "warn", event = "candidate_recovery",
            message = "Candidate decoder evidence", ua = "Android Media3", candidateRecovery = sample)

        val wire = Net.json.parseToJsonElement(Net.json.encodeToString(log))
            .jsonObject.getValue("candidate_recovery").jsonObject

        assertEquals("decode", wire.getValue("cause").jsonPrimitive.content)
        assertEquals("0", wire.getValue("age_ms").jsonPrimitive.content)
        for (key in listOf("event_id", "candidate_id", "recipe_digest", "decoder_failed",
                "rendered_elapsed_ms", "position_progress_ms", "dropped_frames", "runway_ms")) {
            assertTrue("missing $key", wire.containsKey(key))
        }
    }

    @Test
    // client-fix: android.auto-decoder-accepted-event-original-budget source=clients/android/app/src/main/java/tv/plurx/app/player/PlaybackTelemetry.kt anchor="internal fun rejectFailedDecoderCandidate(rejected: MutableSet<String>" supplements=apple.auto-typed-candidate-recovery-pressure
    fun decoderFailureRejectsTheCandidateLocallyOnceWithoutServerAcknowledgement() {
        val rejected = mutableSetOf<String>()

        assertTrue(rejectFailedDecoderCandidate(rejected, "candidate-a"))
        assertEquals(setOf("candidate-a"), rejected)
        assertFalse(rejectFailedDecoderCandidate(rejected, "candidate-a"))
        assertTrue(rejectFailedDecoderCandidate(rejected, "candidate-b"))
    }
}
