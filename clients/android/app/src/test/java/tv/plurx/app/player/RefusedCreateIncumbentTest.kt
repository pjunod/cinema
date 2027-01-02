package tv.plurx.app.player

import android.app.Application
import android.os.Looper
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import java.io.IOException
import java.lang.reflect.InvocationTargetException
import java.lang.reflect.Proxy
import java.time.Duration
import kotlin.coroutines.Continuation
import kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import retrofit2.HttpException
import retrofit2.Response
import tv.plurx.app.data.ClientInfo
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.DisplayCaps
import tv.plurx.app.data.HlsStart
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.PlaybackSessionStatus
import tv.plurx.app.data.PlurxApi
import tv.plurx.app.data.QualityCandidate
import tv.plurx.app.data.RefusalException
import tv.plurx.app.data.ReopenReason
import tv.plurx.app.data.Session
import tv.plurx.app.data.offline.OfflineBooks
import tv.plurx.app.data.offline.OfflineDownloads
import tv.plurx.app.ui.AppViewModel

/**
 * A create the server refuses while the old stream plays on, through the real
 * [Controller]. Starting an attempt clears `establishedPlayback`; the stream
 * that survives the refusal renders no second first frame, so nothing but the
 * end of the attempt can put the flag back. Auto, the drop detector, the stall
 * deadlines and the fault context all read it.
 */
@UnstableApi
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class RefusedCreateIncumbentTest {
    private val context = RuntimeEnvironment.getApplication()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private val creates = ArrayDeque<Continuation<HlsStart>>()
    private val statusAsks = mutableListOf<String>()
    private val statusAnswers = ArrayDeque<Continuation<PlaybackSessionStatus>>()
    private val listeners = mutableListOf<Player.Listener>()
    private lateinit var real: ExoPlayer
    private lateinit var controller: Controller

    private fun plan(codec: String?) = object : PlanLike {
        override val title = "Refusal fixture"
        override val videoCodec = codec
        override val requestedQuality = PlaybackQuality.Auto
        override val displayAwareAutoProtocol = "route-v1"
        override val fileId = 42L
        override val playUrl = "http://plurx.test/video"
        override val mode = "transcode"
        override val durationMs = 3_600_000L
        override val audio = emptyList<tv.plurx.app.data.AudioTrack>()
        override val subtitles = emptyList<tv.plurx.app.data.SubTrack>()
        override val sourceHeight = 1080
        override val aac = true
        override val preserveDolbyVision = false
        override val deliveredDynamicRange = "sdr"
        override val deliveredDolbyVisionProfile: Int? = null
    }

    /** Session creates wait for the test's answer; every other call never returns. */
    @Suppress("UNCHECKED_CAST")
    private val api = Proxy.newProxyInstance(javaClass.classLoader, arrayOf(PlurxApi::class.java)) { _, method, args ->
        if (method.name.startsWith("createHlsSession")) creates += args.last() as Continuation<HlsStart>
        if (method.name == "hlsSessionStatus") {
            statusAsks += args.first { it is String } as String
            statusAnswers += args.last() as Continuation<PlaybackSessionStatus>
        }
        COROUTINE_SUSPENDED
    } as PlurxApi

    /** A real player that never loads: READY for as long as it holds an item. */
    private fun readyPlayer(): ExoPlayer = Proxy.newProxyInstance(
        javaClass.classLoader, arrayOf(ExoPlayer::class.java),
    ) { _, method, args ->
        when (method.name) {
            "prepare" -> null
            "getPlaybackState" -> if (real.currentMediaItem == null) Player.STATE_IDLE else Player.STATE_READY
            "isPlaying" -> real.currentMediaItem != null && real.playWhenReady
            else -> {
                if (method.name == "addListener") listeners += args[0] as Player.Listener
                try {
                    method.invoke(real, *(args ?: emptyArray()))
                } catch (failure: InvocationTargetException) {
                    throw failure.targetException
                }
            }
        }
    } as ExoPlayer

    @Before fun setUp() {
        OfflineDownloads.initialize(context)
        OfflineBooks.initialize(context)
        build("h264")
    }

    private fun build(codec: String?) {
        real = ExoPlayer.Builder(context).setLooper(Looper.getMainLooper()).build()
        val vm = AppViewModel(context)
        AppViewModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(vm, api)
        controller = Controller(
            context = context,
            builtPlayer = BuiltPlayer(readyPlayer(), ProgressiveMediaOrigin()),
            plan = plan(codec),
            caps = emptyMap(),
            decisionCaps = DeviceCaps(
                v = 2, client = ClientInfo("android", "test", "test"), video = emptyList(),
                audio = emptyList(), containers = emptyList(), transports = emptyList(),
                display = DisplayCaps(hdr = false, dolby_vision = false),
            ),
            playbackIntent = PlaybackIntent(initialQuality = PlaybackQuality.Auto),
            vm = vm,
            scope = scope,
            refreshStoredPlan = { _, _, _, _ -> },
            replan = { _, _, _ -> },
        )
        // An ordinary session, without the continuous enrollment's own network.
        field("continuousUsed").set(controller, true)
    }

    @After fun tearDown() {
        controller.release()
        scope.cancel()
        settle()
        Session.displayAwareAuto = false
        Session.displayAwareAutoProtocol = null
    }

    private fun field(name: String) =
        Controller::class.java.getDeclaredField(name).apply { isAccessible = true }

    private val established get() = field("establishedPlayback").getBoolean(controller)

    private fun call(name: String, vararg args: Any?) {
        Controller::class.java.declaredMethods.single { it.name == name && it.parameterCount == args.size }
            .apply { isAccessible = true }.invoke(controller, *args)
        settle()
    }

    private fun settle(ms: Long = 50) = shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(ms))

    private fun restart(ms: Long = 60_000) = call("restartAt", ms, "selection", monotonicNowMs())

    private fun accept(id: String, vod: Boolean = false) {
        creates.removeFirst().resume(HlsStart(
            session_id = id, playlist_url = "/hls/$id/index.m3u8", vod = vod, encoder = "$id-encoder",
        ))
        settle()
    }

    private fun refuse(status: Int = 409) {
        creates.removeFirst().resumeWithException(RefusalException(status, "refused", "Refused.", null))
        settle()
    }

    private fun frame() {
        listeners.toList().forEach { it.onRenderedFirstFrame() }
        settle()
    }

    private fun play(vod: Boolean = false) {
        controller.startAt(0)
        settle()
        accept("incumbent", vod)
        frame()
        assertTrue("the opened stream presented", established)
    }

    @Test fun aRefusedChangeLeavesThePlayingStreamEstablished() {
        play()
        restart()
        assertFalse("the change is a new attempt", established)
        refuse()
        assertTrue("the old stream is still the one playing", established)
    }

    /** A display mode switched for the start can change the sound output while the session is still being created. */
    @Test fun aRouteThatChangedBeforeTheSessionArrivedIsReadOnceItHas() {
        controller.startAt(0)
        settle()
        call("noteAudioRouteChange")
        settle(AudioRouteReopenState.QUIET_MS + 50)
        assertEquals("nothing is attached yet, so there is nothing to reopen", 1, creates.size)
        accept("incumbent")
        assertNotNull("the attached session's claim is compared", field("routeQuietJob").get(controller))
    }

    @Test fun aRefusedRouteReopenLeavesThePlayingStreamEstablished() {
        play()
        call("startRouteReopen", AudioRouteReopenState.Attempt("incumbent", emptyList()))
        assertFalse(established)
        refuse()
        assertTrue(established)
        assertEquals("incumbent", field("sessionId").get(controller))
    }

    @Test fun aRefusedStallReopenLeavesThePresentedStreamEstablished() {
        play()
        stall()
        assertFalse(established)
        refuse()
        assertTrue(established)
    }

    /** A text or quality choice revokes the request and begins no attempt of its own. */
    private fun revokeRequest() =
        (field("stallGuard").get(controller) as ControllerStallGuard).invalidateForUserAction()

    @Test fun aRevokedRequestThatIsRefusedLeavesThePlayingStreamEstablished() {
        play()
        call("startRouteReopen", AudioRouteReopenState.Attempt("incumbent", emptyList()))
        revokeRequest()
        refuse()
        assertTrue(established)
    }

    @Test fun aRevokedRequestThatIsAnsweredLeavesThePlayingStreamEstablished() {
        play()
        restart()
        revokeRequest()
        accept("dropped")
        assertTrue("nothing was attached over the old stream", established)
    }

    @Test fun aRefusedStartEstablishesNothing() {
        controller.startAt(0)
        settle()
        refuse()
        assertFalse(established)
    }

    @Test fun aStreamThatNeverPresentedIsNotEstablishedByARefusal() {
        controller.startAt(0)
        settle()
        accept("unseen")
        restart()
        refuse()
        assertFalse("the attached stream has shown no frame", established)
    }

    @Test fun anOlderRefusalDoesNotSpeakForTheNewerRequest() {
        play()
        restart(60_000)
        restart(90_000)
        refuse()
        assertFalse("the newer request still owns playback", established)
        // Two attempts deep, the stream on screen is still the first one.
        refuse()
        assertTrue(established)
    }

    @Test fun aReplacementThatHasNotPresentedDoesNotInheritTheOldPicture() {
        play()
        restart()
        accept("successor")
        restart(90_000)
        refuse()
        assertFalse("the replaced stream's frame proves nothing about this one", established)
    }

    @Test fun anInPlaceSeekStillOwesItsOwnFrame() {
        play(vod = true)
        call("executeSeek", 120_000L, 1L)
        restart(120_000)
        refuse()
        assertFalse("no frame has rendered at the new position", established)
    }

    @Test fun aRefusalOverSoundAloneLeavesItEstablished() {
        tearDownFirst()
        build(codec = null)
        controller.startAt(0)
        settle()
        accept("incumbent")
        listeners.toList().forEach { it.onIsPlayingChanged(true) }
        assertTrue(established)
        restart()
        refuse()
        assertTrue(established)
    }

    /** The hard deadline: no control ask stands between the stall and the reopen. */
    private fun stall() {
        val event = OpenPlaybackStallTracker.Event(
            durationMs = 20_000, positionMs = controller.realPosition(),
            controlMayDefer = false, establishedPlayback = true,
        )
        call("onStall", event, Continuation<Unit>(Dispatchers.Main) { it.getOrThrow() })
        assertEquals("the reopen was sent", 1, creates.size)
    }

    /** Auto has evidence against the playing candidate, so the next reopen names its predecessor. */
    private fun recoverAuto() {
        Session.displayAwareAuto = true
        Session.displayAwareAutoProtocol = "route-v1"
        field("autoActiveCandidateId").set(controller, "current")
        field("autoDesiredCandidate").set(controller, QualityCandidate(
            id = "next", recipe_digest = emptyList(), route = "encode", width = 1280, height = 720,
            target_height = 720, grade = "sdr", decoder_compatible = true, complete_cache = false,
            sustainable = true,
        ))
        field("autoRecoveryCause").set(controller, AutoRecoveryCauseTicket(
            "incumbent", controller.player, "current", "next", ReopenReason.Decode, monotonicNowMs(),
        ))
    }

    private fun routeReopen() =
        call("startRouteReopen", AudioRouteReopenState.Attempt("incumbent", emptyList()))

    private fun refuseFresh() {
        statusAsks.clear()
        refuse()
    }

    /** Playback info, the status poll and in-place seeking all still describe the playing session. */
    private fun assertIncumbentDescribed() {
        assertEquals("incumbent", field("sessionId").get(controller))
        assertEquals("incumbent-encoder", controller.encoder)
        assertTrue("the session is still the whole stream", controller.currentSessionIsVod)
        assertEquals("the playing session is polled again", listOf("incumbent"), statusAsks)
        call("executeSeek", 120_000L, 1L)
        assertTrue("a seek moves within the session", creates.isEmpty())
        assertEquals(120_000L, controller.player.currentPosition)
    }

    /** The session is gone or replaced: nothing may bring its description back. */
    private fun assertIncumbentNotRevived() {
        assertNull(controller.encoder)
        assertFalse(controller.currentSessionIsVod)
        assertNull(field("statusPollingJob").get(controller))
    }

    @Test fun aRefusedAutoRecoveryLeavesThePlayingSessionDescribed() {
        play(vod = true)
        recoverAuto()
        restart()
        assertEquals("the predecessor is kept", "incumbent", field("sessionId").get(controller))
        refuseFresh()
        assertIncumbentDescribed()
    }

    @Test fun aRefusedAutoStallRecoveryLeavesThePlayingSessionDescribed() {
        play(vod = true)
        recoverAuto()
        stall()
        assertEquals("the predecessor is kept", "incumbent", field("sessionId").get(controller))
        refuseFresh()
        assertIncumbentDescribed()
    }

    @Test fun aRefusedRouteReopenLeavesThePlayingSessionDescribed() {
        play(vod = true)
        routeReopen()
        refuseFresh()
        assertIncumbentDescribed()
    }

    @Test fun aRevokedRouteReopenThatIsRefusedLeavesThePlayingSessionDescribed() {
        play(vod = true)
        routeReopen()
        revokeRequest()
        refuseFresh()
        assertIncumbentDescribed()
    }

    /** The second request finds the description already cleared by the first. */
    @Test fun twoRefusedReopensLeaveThePlayingSessionDescribed() {
        play(vod = true)
        routeReopen()
        revokeRequest()
        recoverAuto()
        restart()
        refuse()
        assertNull("the newer request still owns playback", controller.encoder)
        refuseFresh()
        assertIncumbentDescribed()
    }

    /** The server replaced the old session when it answered, even though nobody attached the answer. */
    @Test fun aRevokedReopenThatIsAnsweredDoesNotReviveTheReplacedSession() {
        play(vod = true)
        routeReopen()
        revokeRequest()
        accept("dropped")
        assertIncumbentNotRevived()
    }

    @Test fun aRefusalAfterAnAnsweredReopenDoesNotReviveTheReplacedSession() {
        play(vod = true)
        routeReopen()
        revokeRequest()
        recoverAuto()
        restart()
        accept("dropped")
        refuse()
        assertIncumbentNotRevived()
    }

    /** The failover re-attaches the same session, and sends no create that could settle it. */
    @Test fun aNodeFailoverDuringARevokedReopenKeepsThePlayingSessionDescribed() {
        play(vod = true)
        routeReopen()
        revokeRequest()
        Session.configureNodeOrigins(listOf("http://other.test:8080"), "http://plurx.test")
        try {
            call("retryMediaOnNextNode", PlaybackException("lost", null, PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED))
            assertEquals("other.test", controller.player.currentMediaItem?.localConfiguration?.uri?.host)
        } finally {
            Session.configureNodeOrigins(emptyList(), "http://plurx.test")
        }
        refuseFresh()
        assertFalse("the re-attached item owes its own frame", established)
        assertIncumbentDescribed()
    }

    /** The server may have replaced the session before the answer was lost. */
    @Test fun aLostAnswerDoesNotReviveThePossiblyReplacedSession() {
        play(vod = true)
        routeReopen()
        creates.removeFirst().resumeWithException(IOException("reset"))
        settle()
        assertIncumbentNotRevived()
    }

    @Test fun aRefusedChangeDoesNotReviveTheReleasedSession() {
        play(vod = true)
        restart()
        refuse()
        assertNull(field("sessionId").get(controller))
        assertIncumbentNotRevived()
    }

    @Test fun aRefusalAfterReleaseRevivesNothing() {
        play(vod = true)
        routeReopen()
        controller.release()
        refuse()
        assertNull(field("sessionId").get(controller))
        assertIncumbentNotRevived()
    }

    /** With playback info open the next request is two seconds away, before a still playhead counts as a stall. */
    private fun refuseStatus(status: Int) {
        controller.statusPollingVisible = { true }
        // The fixture claims no audio, so the simulated route would count as changed and reopen the stream.
        (field("routeQuietJob").get(controller) as Job?)?.cancel()
        // The status call goes straight through Retrofit, so its refusals arrive in this shape.
        statusAnswers.removeFirst().resumeWithException(HttpException(Response.error<Any>(status, "".toResponseBody())))
        settle()
        assertTrue("playback info says the numbers stopped", controller.serverStatus.failed)
        settle(2_500)
        assertTrue("nothing reopened the stream", creates.isEmpty())
    }

    /** 410 is the server's last word on a session; asking again every two seconds learns nothing. */
    @Test fun anEndedSessionIsNotAskedForItsStatusAgain() {
        play(vod = true)
        assertEquals(listOf("incumbent"), statusAsks)
        refuseStatus(410)
        assertEquals(listOf("incumbent"), statusAsks)
    }

    @Test fun aStatusRequestThatFailedForNowIsSentAgain() {
        play(vod = true)
        refuseStatus(503)
        assertEquals(listOf("incumbent", "incumbent"), statusAsks)
    }

    /** The end of one session says nothing about the one that replaces it. */
    @Test fun theSessionAfterAnEndedOneIsPolled() {
        play(vod = true)
        refuseStatus(410)
        restart()
        accept("successor", vod = true)
        assertEquals(listOf("incumbent", "successor"), statusAsks)
    }

    private fun tearDownFirst() {
        controller.release()
        listeners.clear()
        settle()
    }
}
