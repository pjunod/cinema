package tv.plurx.app.player

import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.runTest
import okhttp3.OkHttpClient
import okhttp3.Request
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.SubTrack
import tv.plurx.app.data.SubtitleReadiness

/** What the library player holds for a replay; the replay's own rules are SubtitleReplayTest's. */
class SubtitleReplaySessionTest {
    private val english = SubTrack(index = 3, codec = "subrip", language = "eng", downloaded_subtitle_id = "a1")
    private val session = SubtitleReplaySession()

    private fun begin(captionsOn: Boolean = false, candidate: SubTrack? = english) =
        session.begin(600_000, captionsOn, candidate, null)

    @Test fun `the replay's track is what a rebuilt player shows, and only until the end`() {
        begin()
        assertEquals(SubtitleChoice(3, "a1"), session.shown(null))
        assertEquals(SubtitleChoice(3, "a1"), session.shown(SubtitleChoice(null)))
        assertNull(session.observe(575_000, true))
        assertEquals(SubtitleChoice(null), session.observe(600_000, true))
        assertNull(session.state)
        assertNull(session.shown(null))
        assertEquals(SubtitleChoice(null), session.shown(SubtitleChoice(null)))
    }

    @Test fun `the viewer's own choice during the replay is theirs`() {
        begin()
        session.viewerChangedSubtitles()
        assertEquals(SubtitleChoice(9), session.shown(SubtitleChoice(9)))
        session.observe(575_000, true)
        assertNull(session.observe(600_000, true))
    }

    @Test fun `a refused track is not shown and nothing is turned off`() {
        begin()
        session.enableFailed()
        assertNull(session.shown(null))
        session.observe(575_000, false)
        assertEquals(SubtitleReplaySubtitles.Unavailable, session.state?.subtitles)
        assertNull(session.observe(600_000, false))
    }

    @Test fun `captions that appear where the replay found none are the viewer's`() {
        begin(candidate = null)
        session.observe(575_000, true)
        assertEquals(SubtitleReplaySubtitles.AlreadyOn, session.state?.subtitles)
    }

    @Test fun `over a forced track the pick keeps its language and prefers a way back without a reopen`() {
        val tracks = listOf(
            SubtitleReplayTrack(1, "en", forced = true, kind = SubtitleReplayTrackKind.Overlay),
            SubtitleReplayTrack(2, "en", forced = false, kind = SubtitleReplayTrackKind.Text),
            SubtitleReplayTrack(3, "en", forced = false, kind = SubtitleReplayTrackKind.Overlay),
            SubtitleReplayTrack(4, "fr", forced = false, kind = SubtitleReplayTrackKind.Overlay),
        )
        fun pick(from: List<SubtitleReplayTrack>, vararg returning: Long) =
            pickReturningReplayTrack(from, "en", null) { it in returning.toList() }
        assertEquals(2L, pick(tracks, 2, 3, 4))
        assertEquals(3L, pick(tracks, 3, 4))
        assertEquals("another language is no substitute", 2L, pick(tracks.filter { it.index != 3L }, 4))
        assertNull(pick(tracks.take(1), 1))
    }

    @Test fun `tracks are classified by the route turning them on would take`() {
        val tracks = listOf(
            english,
            SubTrack(index = 4, codec = "ass", language = "en", native = false),
            SubTrack(index = 5, codec = "hdmv_pgs_subtitle", text = false, native = false, overlay = "pgs-v1"),
            SubTrack(index = 6, codec = "dvd_subtitle", text = false, native = false),
            SubTrack(index = 7, codec = "subrip", language = "fre", title = "Forced"),
        )
        fun kinds(mode: String, range: String?) = subtitleReplayTracks(tracks, range) {
            subtitleRoute(it, mode, SubtitleDelivery.Plan, hasNativeTrack = true).delivery
        }.associate { it.index to it.kind }
        val text = SubtitleReplayTrackKind.Text
        val overlay = SubtitleReplayTrackKind.Overlay
        val burn = SubtitleReplayTrackKind.Burn
        assertEquals(mapOf(3L to text, 4L to text, 5L to overlay, 6L to burn, 7L to text), kinds("direct", null))
        assertEquals(mapOf(3L to text, 4L to burn, 5L to overlay, 6L to burn, 7L to text), kinds("remux", "sdr"))
        // Over HDR the player refuses these two on every route, direct play included.
        assertEquals(mapOf(3L to text, 5L to overlay, 7L to text), kinds("direct", "hdr10"))
        val listed = subtitleReplayTracks(tracks, null) { SubtitleDelivery.Plan }
        assertEquals("en", listed.first().language)
        assertTrue(listed.last().forced)
    }

    @Test fun `ending in a rendition session stays in it`() {
        val off = subtitleRoute(null, "remux", SubtitleDelivery.NativeSession, hasNativeTrack = true)
        assertEquals(SubtitleRoute(SubtitleDelivery.Plan, reopen = true), off)
        assertEquals(SubtitleRoute(SubtitleDelivery.NativeSession, reopen = false), subtitleReplayOffRoute(off, SubtitleDelivery.NativeSession))
        for (current in listOf(SubtitleDelivery.Plan, SubtitleDelivery.BitmapOverlay)) {
            val route = subtitleRoute(null, "remux", current, hasNativeTrack = true)
            assertEquals(SubtitleRoute(SubtitleDelivery.Plan, reopen = false), subtitleReplayOffRoute(route, current))
            // Instant's own Off would open a rendition session here.
            val instant = subtitleRoute(null, "remux", current, SubtitleReadiness.Instant, hasNativeTrack = true)
            assertEquals(SubtitleRoute(SubtitleDelivery.NativeSession, reopen = true), instant)
            assertEquals(SubtitleRoute(SubtitleDelivery.Plan, reopen = false), subtitleReplayOffRoute(instant, current))
        }
    }

    @Test fun `the hint gives way to everything else above the timeline`() {
        fun shown(
            skipped: Boolean = true, controls: Boolean = true, panel: PlayerPanel? = null, marker: Boolean = false,
            enhancement: Boolean = false, replaying: Boolean = false, scrubbing: Boolean = false,
        ) = replayHintOnScreen(skipped, controls, panel, marker, enhancement, replaying, scrubbing)
        assertTrue(shown())
        assertFalse(shown(skipped = false))
        assertFalse(shown(controls = false))
        assertFalse(shown(panel = PlayerPanel.Tracks))
        assertFalse(shown(marker = true))
        assertFalse(shown(enhancement = true))
        assertFalse(shown(replaying = true))
        assertFalse(shown(scrubbing = true))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun `cue timings are asked for once and missing ones mean nothing`() = runTest(UnconfinedTestDispatcher()) {
        val asked = mutableListOf<String>()
        val cue = SubtitleReplayCue(1, 2)
        val cues = SubtitleReplayCues(this) { path ->
            asked += path
            if (path == "bad") throw IOException("no") else listOf(cue)
        }
        assertNull(cues.timesFor("a"))
        cues.request(null)
        repeat(3) { cues.request("bad") }
        repeat(3) { cues.request("a") }
        assertEquals(listOf("bad", "a"), asked)
        assertNull(cues.timesFor("bad"))
        assertNull(cues.timesFor(null))
        assertEquals(listOf(cue), cues.timesFor("a"))
        cues.cancel()
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test fun `a request does not outlive its title`() = runTest(UnconfinedTestDispatcher()) {
        val waiting = CompletableDeferred<List<SubtitleReplayCue>?>()
        var stopped = false
        val asked = mutableListOf<String>()
        val cues = SubtitleReplayCues(this) { path ->
            asked += path
            try { waiting.await() } catch (cancelled: CancellationException) { stopped = true; throw cancelled }
        }
        cues.request("a")
        assertFalse(stopped)
        cues.cancel()
        assertTrue(stopped)
        waiting.complete(listOf(SubtitleReplayCue(1, 2)))
        assertNull(cues.timesFor("a"))
        cues.request("b")
        assertEquals(listOf("a"), asked)
        assertTrue("the scope it was given went with it", isActive)
    }

    @Test fun `cancelling ends the request on the network`() = runBlocking {
        val sent = CountDownLatch(1)
        val answer = CountDownLatch(1)
        val call = OkHttpClient.Builder().addInterceptor { chain ->
            sent.countDown()
            answer.await(10, TimeUnit.SECONDS)
            chain.proceed(chain.request())
        }.build().newCall(Request.Builder().url("http://plurx.test/subs/1.vtt").build())
        try {
            val load = launch(Dispatchers.IO) { call.subtitleReplayCues() }
            assertTrue(sent.await(10, TimeUnit.SECONDS))
            assertFalse(call.isCanceled())
            load.cancelAndJoin()
            assertTrue(call.isCanceled())
        } finally {
            answer.countDown()
        }
    }
}
