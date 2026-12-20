package tv.plurx.app.player

import android.content.Context
import android.os.Build

/**
 * What the audio renderer hands the device's output: samples it decoded
 * itself, or the coded bitstream for the receiver to decode. A device's
 * tunnelled path can work for one and not the other.
 */
internal enum class AudioPathKind(val wire: String) {
    Decoded("decoded"),
    Passthrough("passthrough");

    companion object {
        fun of(linearPcm: Boolean): AudioPathKind = if (linearPcm) Decoded else Passthrough
    }
}

/**
 * A tunnelled sound track counts as stalled only with this much media already
 * buffered past the playhead: enough that sound should have started, so the
 * wait is the device's and not the network's.
 */
internal const val TUNNELED_START_MEDIA_IN_HAND_MS = 2_000L

/** A playhead this far past where the sound track opened has a running clock. */
internal const val TUNNELED_START_PROGRESS_MS = 1_000L

/**
 * Tunnelled playback that cannot start falls back to ordinary playback.
 *
 * In tunnelled playback the device's audio output is the clock the picture
 * follows. On a Ugoos AM9 Pro (Android 14, 2026-12-20) the tunnelled output
 * takes sound the app decoded and never starts that clock: stereo and 5.1
 * AAC froze after 23 frames, mono could not open its track at all, and the
 * same files played with tunnelling off. Tunnelled passthrough played. The
 * fault is below the app, so the app cannot know it in advance; it finds out
 * once, plays the title untunnelled at the same position, and remembers.
 *
 * Nothing here reads a device name. Blame needs evidence from this playback:
 *
 * * a tunnelled sound track opened, its clock never started and the playhead
 *   never moved, with media in hand ([blamesStall]); or
 * * the sound track failed to open or write while tunnelling was requested
 *   ([blamesSinkFailure]).
 *
 * Either is ignored for a kind of sound whose tunnelled clock has already run
 * in this playback: tunnelling worked, so the fault is something else and the
 * existing recovery owns it. A refusal lasts for this playback. It becomes a
 * remembered one ([remember]) only when the untunnelled retry's clock then
 * starts, which is what shows tunnelling was the cause.
 *
 * Not thread-safe; the controller calls it on the application thread.
 */
internal class TunnelingRecovery(
    remembered: Set<AudioPathKind>,
    private val remember: (AudioPathKind) -> Unit,
) {
    private class Track(val kind: AudioPathKind, val tunneled: Boolean, val openedAtMs: Long, var clockStarted: Boolean)

    private val refused = remembered.toMutableSet()
    private val proven = mutableSetOf<AudioPathKind>()
    private var track: Track? = null
    private var awaitingProof: AudioPathKind? = null

    /** The kinds this playback will not tunnel, remembered ones included. */
    val refusedKinds: Set<AudioPathKind> get() = refused

    /**
     * The serving player opened a sound track. Returns the tunnelling its
     * track selector should now request, or null to leave it alone.
     *
     * [selectorTunneling] is what the selector requests now, and [withheld]
     * whether this class turned it off on this player. Tunnelling is turned
     * back on only where this class turned it off: a prepared successor is
     * untunnelled by construction and must stay so.
     */
    fun trackOpened(
        kind: AudioPathKind,
        tunneled: Boolean,
        positionMs: Long,
        selectorTunneling: Boolean,
        withheld: Boolean,
    ): Boolean? {
        track = Track(kind, tunneled, positionMs, clockStarted = false)
        return when {
            selectorTunneling && kind in refused -> false
            !selectorTunneling && withheld && kind !in refused -> true
            else -> null
        }
    }

    /** The current sound track's playout position started advancing. */
    fun clockStarted() {
        val current = track ?: return
        current.clockStarted = true
        if (current.tunneled) {
            proven += current.kind
        } else if (awaitingProof == current.kind) {
            awaitingProof = null
            remember(current.kind)
        }
    }

    /**
     * The kind of sound to stop tunnelling when a presentation stall at
     * [positionMs] is the tunnelled sound track never starting, else null.
     */
    fun blamesStall(selectorTunneling: Boolean, positionMs: Long, bufferedPositionMs: Long): AudioPathKind? {
        val current = track ?: return null
        return current.kind.takeIf {
            selectorTunneling && current.tunneled && !current.clockStarted &&
                current.kind !in proven &&
                positionMs - current.openedAtMs < TUNNELED_START_PROGRESS_MS &&
                bufferedPositionMs - positionMs >= TUNNELED_START_MEDIA_IN_HAND_MS
        }
    }

    /**
     * Whether a sound track that failed to open or write may be tunnelling's
     * doing. [kind] is read from the failure; unknown is still blamed once,
     * for this playback only.
     */
    fun blamesSinkFailure(selectorTunneling: Boolean, kind: AudioPathKind?): Boolean =
        selectorTunneling && (kind == null || kind !in proven)

    /**
     * Stop tunnelling [kind] for this playback; the caller turns the selector
     * off and reopens at the same position. A known kind is remembered once
     * its untunnelled clock starts. An unknown one refuses both kinds here and
     * is never remembered.
     */
    fun refuse(kind: AudioPathKind?) {
        if (kind == null) {
            refused += AudioPathKind.entries
            awaitingProof = null
        } else {
            refused += kind
            awaitingProof = kind
        }
        track = null
    }
}

/**
 * The kinds of sound this device's tunnelled playback could not start, kept
 * across launches. A system update can repair the fault, so each entry holds
 * the build it was learned on and counts only while the device still runs it.
 */
internal object TunnelingMemory {
    private const val STORE = "cinema-playback-device"
    private fun key(kind: AudioPathKind) = "tunneling-refused-${kind.wire}"

    fun refused(context: Context): Set<AudioPathKind> = runCatching {
        val store = context.getSharedPreferences(STORE, Context.MODE_PRIVATE)
        refusedOn(Build.FINGERPRINT) { store.getString(key(it), null) }
    }.getOrDefault(emptySet())

    fun remember(context: Context, kind: AudioPathKind) {
        runCatching {
            context.getSharedPreferences(STORE, Context.MODE_PRIVATE).edit()
                .putString(key(kind), Build.FINGERPRINT).apply()
        }
    }

    /** The kinds whose stored build is [build]; a blank build remembers nothing. */
    internal fun refusedOn(build: String?, stored: (AudioPathKind) -> String?): Set<AudioPathKind> =
        if (build.isNullOrBlank()) emptySet()
        else AudioPathKind.entries.filterTo(mutableSetOf()) { stored(it) == build }
}
