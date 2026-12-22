package tv.plurx.app.player

import android.app.Application
import android.os.Looper
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import java.lang.reflect.InvocationTargetException
import java.lang.reflect.Proxy
import java.time.Duration
import kotlin.coroutines.Continuation
import kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import tv.plurx.app.data.ClientInfo
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.DisplayCaps
import tv.plurx.app.data.HlsStart
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.PlurxApi
import tv.plurx.app.data.RefusalException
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
    private val listeners = mutableListOf<Player.Listener>()
    private lateinit var real: ExoPlayer
    private lateinit var controller: Controller

    private fun plan(codec: String?) = object : PlanLike {
        override val title = "Refusal fixture"
        override val videoCodec = codec
        override val requestedQuality = PlaybackQuality.Auto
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
        creates.removeFirst().resume(HlsStart(session_id = id, playlist_url = "/hls/$id/index.m3u8", vod = vod))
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
        // The hard deadline: no control ask stands between the stall and the reopen.
        val event = OpenPlaybackStallTracker.Event(
            durationMs = 20_000, positionMs = controller.realPosition(),
            controlMayDefer = false, establishedPlayback = true,
        )
        call("onStall", event, Continuation<Unit>(Dispatchers.Main) { it.getOrThrow() })
        assertEquals("the reopen was sent", 1, creates.size)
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

    private fun tearDownFirst() {
        controller.release()
        listeners.clear()
        settle()
    }
}
