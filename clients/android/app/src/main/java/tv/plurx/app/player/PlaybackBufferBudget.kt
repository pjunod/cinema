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
 * The runway the byte budget leaves a playing player. Media3 fails a player
 * as stuck once it holds under half a second and is not loading, so the
 * exception has to open well before that: the rest of a fragment has to
 * arrive before the playhead does. A fragment at the ceiling leaves one
 * target's worth to load, and five seconds at the film's own bitrate
 * covers it. Live keeps under its four-second minimum buffer.
 */
internal fun playbackRunwayFloorUs(live: Boolean): Long = if (live) 2_000_000L else 5_000_000L

/**
 * How far a player short of its runway may load past its target: twice it.
 * On a 256 MiB heap that is 64 MiB. A larger fragment still ends playback:
 * WandaVision S01E02 from a server that sent whole keyframe groups did, at
 * 64.6 MiB. The server's one-second fragments keep below it
 * unless copied sound starts seconds after the pictures. Only a player told to play
 * takes it, so with a paused successor at its own target the two hold at
 * most three targets, three eighths of the heap.
 */
internal fun playbackStarvedCeilingBytes(targetBytes: Int): Long = 2L * targetBytes
