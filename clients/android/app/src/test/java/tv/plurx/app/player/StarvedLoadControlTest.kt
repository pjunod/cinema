@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.Timeline
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.LoadControl
import androidx.media3.exoplayer.analytics.PlayerId
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.SinglePeriodTimeline
import androidx.media3.exoplayer.source.TrackGroupArray
import androidx.media3.exoplayer.trackselection.ExoTrackSelection
import androidx.media3.exoplayer.upstream.Allocation
import androidx.media3.exoplayer.upstream.DefaultAllocator
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class StarvedLoadControlTest {
    // The real budget reads the period's media item to tell local from network playback.
    private val timeline = SinglePeriodTimeline(
        120_000_000L, true, false, false, null, MediaItem.fromUri("https://example.invalid/movie.mp4"))
    private val period = MediaSource.MediaPeriodId(timeline.getUidOfPeriod(0))
    private fun request(bufferedUs: Long, play: Boolean = true) = LoadControl.Parameters(
        PlayerId.UNSET, timeline, period, 0, bufferedUs, 1f, play, false, C.TIME_UNSET, C.TIME_UNSET)

    /** The app's own budget, as [playbackLoadControl] builds it, for a 256 MB class device. */
    private val target = playbackBufferTargetBytes(256, 512L * PLAYBACK_MIB, BufferRole.Incumbent)
    private fun budget() = DefaultLoadControl.Builder()
        .setTargetBufferBytes(target)
        .setPrioritizeTimeOverSizeThresholdsForStreaming(false)
        .setPrioritizeTimeOverSizeThresholdsForLocalPlayback(false)
        .build()

    /** WandaVision S01E02 at 0:38: 42 MB of pictures precede their sound; the target is 32 MiB. */
    @Test fun aPlayerShortOfItsRunwayLoadsPastTheTargetUntilTheCeiling() {
        val floor = playbackRunwayFloorUs(live = false)
        val ceiling = playbackStarvedCeilingBytes(target)
        assertEquals(64L * PLAYBACK_MIB, ceiling)
        val budget = budget()
        val control = StarvedLoadControl(budget, floor, ceiling)
        control.onPrepared(PlayerId.UNSET)
        val allocator = control.getAllocator(PlayerId.UNSET)
        val held = mutableListOf<Allocation>()
        fun fill(bytes: Long) { while (allocator.totalBytesAllocated < bytes) held += allocator.allocate() }
        try {
            assertTrue(control.shouldContinueLoading(request(0)))
            fill(target.toLong())
            assertFalse("the budget alone stops here", budget.shouldContinueLoading(request(0)))
            assertTrue("a playing player with nothing to play keeps loading", control.shouldContinueLoading(request(0)))
            assertTrue("and so does one whose runway is short", control.shouldContinueLoading(request(floor - 1)))
            assertFalse("the budget holds once the runway is there", control.shouldContinueLoading(request(floor)))
            assertFalse("a paused player is not waiting for media",
                control.shouldContinueLoading(request(0, play = false)))
            fill(42_000_000)
            assertTrue(control.shouldContinueLoading(request(0)))
            fill(ceiling)
            assertFalse("the ceiling holds even for an empty buffer", control.shouldContinueLoading(request(0)))
        } finally {
            held.forEach(allocator::release)
            control.onReleased(PlayerId.UNSET)
        }
    }

    @Test fun liveKeepsAShorterRunwayThanItsMinimumBuffer() {
        assertEquals(2_000_000L, playbackRunwayFloorUs(live = true))
        assertTrue(playbackRunwayFloorUs(live = true) < 4_000_000L)
        assertTrue(playbackRunwayFloorUs(live = false) > playbackRunwayFloorUs(live = true))
    }

    @Test fun everythingElseIsTheBudgetsOwnAnswer() {
        val events = mutableListOf<String>()
        val allocator = DefaultAllocator(true, 64 * 1024)
        val budget = object : LoadControl {
            override fun getAllocator(playerId: PlayerId) = allocator
            override fun onPrepared(playerId: PlayerId) { events += "prepared" }
            override fun onTracksSelected(parameters: LoadControl.Parameters,
                trackGroups: TrackGroupArray, trackSelections: Array<out ExoTrackSelection?>) { events += "tracks" }
            override fun onStopped(playerId: PlayerId) { events += "stopped" }
            override fun onReleased(playerId: PlayerId) { events += "released" }
            override fun getBackBufferDurationUs(playerId: PlayerId) = 7_000_000L
            override fun retainBackBufferFromKeyframe(playerId: PlayerId) = true
            override fun shouldStartPlayback(parameters: LoadControl.Parameters) = true
            override fun shouldContinuePreloading(playerId: PlayerId, timeline: Timeline,
                mediaPeriodId: MediaSource.MediaPeriodId, bufferedDurationUs: Long) = bufferedDurationUs == 1234L
            override fun shouldContinueLoading(parameters: LoadControl.Parameters) = true
        }
        val control = StarvedLoadControl(budget, 1, 1)
        control.onPrepared(PlayerId.UNSET)
        control.onTracksSelected(request(0), TrackGroupArray.EMPTY, emptyArray())
        control.onStopped(PlayerId.UNSET)
        control.onReleased(PlayerId.UNSET)
        assertEquals(listOf("prepared", "tracks", "stopped", "released"), events)
        assertSame(allocator, control.getAllocator(PlayerId.UNSET))
        assertEquals(7_000_000L, control.getBackBufferDurationUs(PlayerId.UNSET))
        assertTrue(control.retainBackBufferFromKeyframe(PlayerId.UNSET))
        assertTrue(control.shouldStartPlayback(request(0)))
        assertTrue(control.shouldContinuePreloading(PlayerId.UNSET, Timeline.EMPTY, period, 1234))
        assertTrue("a budget with room is not second-guessed", control.shouldContinueLoading(request(60_000_000)))
    }
}
