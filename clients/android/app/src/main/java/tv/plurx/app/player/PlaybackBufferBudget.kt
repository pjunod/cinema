package tv.plurx.app.player

/** A committed successor retains its priming load control until replacement. */
internal enum class BufferRole { Incumbent, Successor, Live }

internal const val PLAYBACK_MIB = 1024 * 1024

/** Existing measured-OOM containment ceiling, not a proposed larger allocation. */
internal fun playbackBufferTargetBytes(memoryClassMb: Int): Int =
    (memoryClassMb.coerceAtLeast(16) / 8).coerceAtMost(64) * PLAYBACK_MIB

/**
 * Runtime.maxMemory is the actual process grant; largeMemoryClass is not.
 * Until the three-device idle/playing/primed matrix exists, every role retains
 * its existing ceiling. A smaller actual grant can only reduce that ceiling.
 * No image-cache reserve or larger incumbent share is inferred from this clamp.
 */
internal fun playbackBufferTargetBytes(
    memoryClassMb: Int,
    grantedHeapBytes: Long,
    role: BufferRole,
): Int {
    require(grantedHeapBytes > 0) { "A granted process heap must be positive" }
    val existingCeiling = when (role) {
        BufferRole.Incumbent, BufferRole.Successor, BufferRole.Live ->
            playbackBufferTargetBytes(memoryClassMb)
    }
    return minOf(existingCeiling.toLong(), (grantedHeapBytes / 8).coerceAtLeast(1)).toInt()
}

/**
 * Under this much buffered media Media3 calls the buffer empty: the player
 * cannot advance, and it fails playback as stuck if loading has stopped too.
 */
internal const val PLAYBACK_STARVED_BUFFER_US = 500_000L

/**
 * How far a starved player may load past its target. A buffer's duration is
 * the shorter of its audio and video, and a fragmented MP4 writes a keyframe
 * group's pictures ahead of its sound, so a group larger than the target
 * fills the budget with nothing to play. Twice the target holds a ten-second
 * group at 100 Mbit/s on a 256 MiB heap and is still a quarter of that heap.
 */
internal fun playbackStarvedCeilingBytes(targetBytes: Int): Long = 2L * targetBytes
