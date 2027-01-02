@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.app.ActivityManager
import android.content.Context
import android.util.Log
import androidx.media3.common.Timeline
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.LoadControl
import androidx.media3.exoplayer.analytics.PlayerId
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.TrackGroupArray
import androidx.media3.exoplayer.trackselection.ExoTrackSelection
import androidx.media3.exoplayer.upstream.Allocator
import coil.imageLoader

/**
 * Media3's default streaming A/V target is about 138 MiB per player. On a
 * 256 MiB heap that competes with extractors, artwork and a prepared successor.
 * Budget each pipeline independently so two players leave room for those users.
 * This is an allocator target, not a hard cap on all decoder/extractor memory.
 */
internal fun playbackLoadControl(
    context: Context,
    live: Boolean = false,
    role: BufferRole = if (live) BufferRole.Live else BufferRole.Incumbent,
): LoadControl {
    val manager = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
    val memoryClass = manager?.memoryClass ?: 128
    val grantedHeap = Runtime.getRuntime().maxMemory()
    val target = playbackBufferTargetBytes(memoryClass, grantedHeap, role)
    // This is the actual configured Coil bound, not a guessed cache allowance.
    // The line is local and content/account-free; it does not qualify M0's PSS.
    val imageCache = context.imageLoader.memoryCache?.maxSize ?: 0
    Log.i("PlurxBufferBudget", "role=$role memory_class_mb=$memoryClass " +
        "large_memory_class_mb=${manager?.largeMemoryClass} granted_heap_bytes=$grantedHeap " +
        "image_cache_max_bytes=$imageCache target_bytes=$target policy=existing_ceiling_actual_heap_clamp")
    val budgeted = DefaultLoadControl.Builder()
        .setTargetBufferBytes(target)
        // Stop loading at the byte target even when a high-bitrate stream has
        // not accumulated the usual time target. Local playback defaults to
        // prioritizing time, so both modes must explicitly obey this budget.
        .setPrioritizeTimeOverSizeThresholdsForStreaming(false)
        .setPrioritizeTimeOverSizeThresholdsForLocalPlayback(false)
        .apply {
            if (live) setBufferDurationsMsForStreaming(4_000, 12_000, 1_000, 2_000)
        }
        .build()
    return StarvedLoadControl(budgeted, playbackRunwayFloorUs(live), playbackStarvedCeilingBytes(target))
}

/**
 * The byte budget with one exception: a player that was told to play and
 * holds less than [floorUs] keeps loading, up to [ceilingBytes]. A buffer's
 * duration is the shorter of its audio and video, and a fragmented MP4 writes
 * a fragment's pictures ahead of its sound, so the target can fill with
 * nothing to play. A current server ends a progressive copy's fragments after
 * a second; an older one sends whole keyframe groups. Only playback releases buffered media, so stopping there
 * ends playback instead of bounding it. A paused player is not waiting for
 * media and stays at its target.
 */
internal class StarvedLoadControl(
    private val delegate: LoadControl,
    private val floorUs: Long,
    private val ceilingBytes: Long,
) : LoadControl {
    // Kotlin delegation does not forward Java interface default methods. Media3's
    // defaults call obsolete overloads that throw, so forward its current API explicitly.
    override fun onPrepared(playerId: PlayerId) = delegate.onPrepared(playerId)
    override fun onStopped(playerId: PlayerId) = delegate.onStopped(playerId)
    override fun onReleased(playerId: PlayerId) = delegate.onReleased(playerId)
    override fun onTracksSelected(
        parameters: LoadControl.Parameters,
        trackGroups: TrackGroupArray,
        trackSelections: Array<out ExoTrackSelection?>,
    ) = delegate.onTracksSelected(parameters, trackGroups, trackSelections)
    override fun getAllocator(playerId: PlayerId): Allocator = delegate.getAllocator(playerId)
    override fun getBackBufferDurationUs(playerId: PlayerId): Long = delegate.getBackBufferDurationUs(playerId)
    override fun retainBackBufferFromKeyframe(playerId: PlayerId): Boolean = delegate.retainBackBufferFromKeyframe(playerId)
    override fun shouldStartPlayback(parameters: LoadControl.Parameters): Boolean = delegate.shouldStartPlayback(parameters)
    override fun shouldContinuePreloading(
        playerId: PlayerId,
        timeline: Timeline,
        mediaPeriodId: MediaSource.MediaPeriodId,
        bufferedDurationUs: Long,
    ): Boolean = delegate.shouldContinuePreloading(playerId, timeline, mediaPeriodId, bufferedDurationUs)

    override fun shouldContinueLoading(parameters: LoadControl.Parameters): Boolean =
        delegate.shouldContinueLoading(parameters) ||
            (parameters.playWhenReady && parameters.bufferedDurationUs < floorUs &&
                delegate.getAllocator(parameters.playerId).totalBytesAllocated < ceilingBytes)
}
