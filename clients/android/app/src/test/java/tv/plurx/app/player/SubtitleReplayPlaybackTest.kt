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
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import tv.plurx.app.data.AudioTrack
import tv.plurx.app.data.Caps
import tv.plurx.app.data.ClientInfo
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.DisplayCaps
import tv.plurx.app.data.HlsStart
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.PlurxApi
import tv.plurx.app.data.SubTrack
import tv.plurx.app.data.withAudioClaim
import tv.plurx.app.data.offline.OfflineBooks
import tv.plurx.app.data.offline.OfflineDownloads
import tv.plurx.app.ui.AppViewModel

/** What a replay's subtitles cost the stream, through the real [Controller] on an HLS session. */
@UnstableApi
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SubtitleReplayPlaybackTest {
    private val context = RuntimeEnvironment.getApplication()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private val creates = ArrayDeque<Continuation<HlsStart>>()
    private val listeners = mutableListOf<Player.Listener>()
    private var ended = false
    private val seeks = mutableListOf<Long>()
    private val replans = mutableListOf<Long>()
    private lateinit var real: ExoPlayer
    private lateinit var controller: Controller
    private val intent = PlaybackIntent(initialQuality = PlaybackQuality.Auto)
    private val replay = SubtitleReplaySession()

    /** The viewer's retained choice; nobody has made one. */
    private var playbackSubtitle: SubtitleChoice? = null

    private val forcedText = SubTrack(index = 1, codec = "subrip", language = "eng", forced = true, default = true)
    private val fullText = SubTrack(index = 2, codec = "subrip", language = "eng")
    private val forcedPgs = SubTrack(
        index = 3, codec = "hdmv_pgs_subtitle", language = "eng", forced = true, default = true,
        text = false, native = false, overlay = "pgs-v1",
    )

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
            "getPlaybackState" -> if (ended) Player.STATE_ENDED else if (real.currentMediaItem == null) Player.STATE_IDLE else Player.STATE_READY
            "isPlaying" -> real.currentMediaItem != null && real.playWhenReady
            else -> {
                if (method.name == "addListener") listeners += args[0] as Player.Listener
                if (method.name == "seekTo") seeks += args.last() as Long
                try {
                    method.invoke(real, *(args ?: emptyArray()))
                } catch (failure: InvocationTargetException) {
                    throw failure.targetException
                }
            }
        }
    } as ExoPlayer

    /** Plays an encoded title from ten minutes in, as one whole-title session. */
    private fun play(vararg tracks: SubTrack, range: String = "sdr") {
        OfflineDownloads.initialize(context)
        OfflineBooks.initialize(context)
        real = ExoPlayer.Builder(context).setLooper(Looper.getMainLooper()).build()
        val vm = AppViewModel(context)
        AppViewModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(vm, api)
        controller = Controller(
            context = context,
            builtPlayer = BuiltPlayer(readyPlayer(), ProgressiveMediaOrigin()),
            plan = object : PlanLike {
                override val title = "Replay fixture"
                override val videoCodec = "h264"
                override val requestedQuality = PlaybackQuality.Auto
                override val displayAwareAutoProtocol: String? = null
                override val fileId = 42L
                override val playUrl = "http://plurx.test/video"
                override val mode = "transcode"
                override val durationMs = 3_600_000L
                override val audio = emptyList<AudioTrack>()
                override val subtitles = tracks.toList()
                override val sourceHeight = 1080
                override val aac = true
                override val preserveDolbyVision = false
                override val deliveredDynamicRange = range
                override val deliveredDolbyVisionProfile: Int? = null
            },
            caps = emptyMap(),
            decisionCaps = DeviceCaps(
                v = 2, client = ClientInfo("android", "test", "test"), video = emptyList(),
                audio = emptyList(), containers = emptyList(), transports = emptyList(),
                display = DisplayCaps(hdr = false, dolby_vision = false),
                // The device's own sound outputs, as a real start sends them:
                // a claim that differs from the route's reopens the stream.
            ).withAudioClaim(runBlocking { Caps.currentAudioSinkClaims(context) }),
            playbackIntent = intent,
            vm = vm,
            scope = scope,
            refreshStoredPlan = { _, _, _, _ -> },
            replan = { at, _, _ -> replans += at },
        )
        Controller::class.java.getDeclaredField("continuousUsed").apply { isAccessible = true }.set(controller, true)
        controller.startAt(600_000)
        settle()
        answerCreate()
    }

    @After fun tearDown() {
        controller.release()
        scope.cancel()
        settle()
    }

    private fun settle(ms: Long = 1_000) = shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(ms))

    private fun answerCreate() {
        val id = "session-${System.nanoTime()}"
        creates.removeFirst().resume(HlsStart(session_id = id, playlist_url = "/hls/$id/index.m3u8", vod = true, encoder = "test"))
        settle()
        landed()
    }

    /** The stream shows its frame at the destination. This player never has tracks to confirm, so the test says it. */
    private fun landed() {
        listeners.toList().forEach { it.onRenderedFirstFrame() }
        intent.pendingSeek?.let { assertTrue("the destination was never executed", intent.presentedInPlace(it.sequence)) }
        assertNull(intent.pendingSeek)
        settle()
        seeks.clear()
    }

    /** The player's own order: the seek, then the track. */
    private fun startReplay(before: SubtitleChoice = controller.subtitleChoice) {
        val begun = replay.begin(
            600_000, controller.captionsOn, controller.subtitleReplayCandidate(), null, before,
        )
        assertEquals(570_000L, begun.seekToMs)
        controller.seekTo(570_000)
        assertTrue(controller.switchSubtitle(begun.enableTrack))
        replay.observe(570_000, controller.captionsOn)
        settle()
    }

    private fun reachTheOrigin() {
        replay.observe(600_000, controller.captionsOn)?.let(controller::endSubtitleReplay)
        settle()
        assertNull(replay.state)
    }

    @Test fun `a forced track is back at the origin without a reopen`() {
        play(forcedText, fullText)
        assertEquals(1L, controller.selectedSubtitle)
        assertFalse("a forced track alone does not caption the film", controller.captionsOn)
        startReplay()
        assertEquals(2L, controller.selectedSubtitle)
        assertEquals(SubtitleChoice(2), replay.shown(playbackSubtitle))
        assertEquals("one seek, at the start", listOf(570_000L), seeks)
        landed()
        reachTheOrigin()
        assertEquals(1L, controller.selectedSubtitle)
        assertEquals("nothing moved at the end", emptyList<Long>(), seeks)
        assertEquals("nothing was reopened", 0, creates.size)
        assertNull("the viewer's choice was touched", playbackSubtitle)
        assertNull(replay.shown(playbackSubtitle))
    }

    @Test fun `from nothing the replay reopens once at its start and not at its end`() {
        play(fullText)
        assertNull(controller.selectedSubtitle)
        startReplay()
        assertEquals("one reopen", 1, creates.size)
        answerCreate()
        assertTrue(creates.isEmpty())
        reachTheOrigin()
        assertNull(controller.selectedSubtitle)
        assertTrue("the end reopened the stream", creates.isEmpty())
        assertEquals(emptyList<Long>(), seeks)
        // The next one finds the renditions there.
        startReplay()
        assertTrue(creates.isEmpty())
        assertEquals(listOf(570_000L), seeks)
        assertTrue(replans.isEmpty())
    }

    @Test fun `only a track of another delivery costs a reopen on the way back`() {
        play(forcedPgs, fullText)
        assertEquals(3L, controller.selectedSubtitle)
        startReplay()
        assertEquals(1, creates.size)
        answerCreate()
        reachTheOrigin()
        assertEquals(3L, controller.selectedSubtitle)
        assertEquals("a rendition session carries no overlay", 1, creates.size)
    }

    @Test fun `a forced track that can no longer be shown gives way to Off`() {
        val burnt = SubTrack(index = 4, codec = "dvd_subtitle", language = "eng", forced = true, text = false, native = false)
        for ((index, why) in listOf(4L to "refused over HDR", 9L to "gone from the plan")) {
            play(fullText, burnt, range = "hdr10")
            assertTrue(subtitleBurnWouldDiscardHdr(burnt, "hdr10"))
            startReplay(before = SubtitleChoice(index))
            answerCreate()
            assertEquals(2L, controller.selectedSubtitle)
            reachTheOrigin()
            assertNull(why, controller.selectedSubtitle)
            assertTrue(why, creates.isEmpty())
            if (index == 4L) { controller.release(); listeners.clear(); settle() }
        }
    }

    @Test fun `a replay that runs to the end of the title opens nothing there`() {
        play(forcedPgs, fullText)
        startReplay()
        answerCreate()
        ended = true
        reachTheOrigin()
        assertEquals(3L, controller.selectedSubtitle)
        assertTrue("a stream was opened at the end of the title", creates.isEmpty())
        // Seeking back opens it, once.
        controller.seekTo(500_000)
        settle()
        assertEquals(1, creates.size)
    }
}
