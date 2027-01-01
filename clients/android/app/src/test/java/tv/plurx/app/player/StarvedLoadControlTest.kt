@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import androidx.media3.common.C
import androidx.media3.common.Timeline
import androidx.media3.exoplayer.LoadControl
import androidx.media3.exoplayer.analytics.PlayerId
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.TrackGroupArray
import androidx.media3.exoplayer.trackselection.ExoTrackSelection
import androidx.media3.exoplayer.upstream.Allocation
import androidx.media3.exoplayer.upstream.DefaultAllocator
import org.junit.Assert.*
import org.junit.Test

class StarvedLoadControlTest {
    private val period = MediaSource.MediaPeriodId(Any())
    private fun request(bufferedUs: Long) = LoadControl.Parameters(
        PlayerId.UNSET, Timeline.EMPTY, period, 0, bufferedUs, 1f, true, false, C.TIME_UNSET, C.TIME_UNSET)

    /** WandaVision S01E02 at 0:38: 42 MB of pictures precede their sound; the target is 32 MiB. */
    @Test fun anEmptyBufferLoadsPastTheTargetUntilTheCeiling() {
        val target = playbackBufferTargetBytes(256, 512L * PLAYBACK_MIB, BufferRole.Incumbent)
        val ceiling = playbackStarvedCeilingBytes(target)
        assertEquals(64L * PLAYBACK_MIB, ceiling)
        val allocator = DefaultAllocator(true, 64 * 1024)
        val budget = object : LoadControl {
            override fun getAllocator(playerId: PlayerId) = allocator
            override fun shouldContinueLoading(parameters: LoadControl.Parameters) =
                allocator.totalBytesAllocated < target
        }
        val control = StarvedLoadControl(budget, ceiling)
        val held = mutableListOf<Allocation>()
        fun fill(bytes: Long) { while (allocator.totalBytesAllocated < bytes) held += allocator.allocate() }

        assertTrue(control.shouldContinueLoading(request(0)))
        fill(target.toLong())
        assertTrue("an empty buffer keeps loading at the target", control.shouldContinueLoading(request(0)))
        assertTrue(control.shouldContinueLoading(request(PLAYBACK_STARVED_BUFFER_US - 1)))
        assertFalse("the budget holds once there is media to play",
            control.shouldContinueLoading(request(PLAYBACK_STARVED_BUFFER_US)))
        fill(42_000_000)
        assertTrue(control.shouldContinueLoading(request(0)))
        fill(ceiling)
        assertFalse("the ceiling holds even for an empty buffer", control.shouldContinueLoading(request(0)))
        held.forEach(allocator::release)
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
        val control = StarvedLoadControl(budget, 1)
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
