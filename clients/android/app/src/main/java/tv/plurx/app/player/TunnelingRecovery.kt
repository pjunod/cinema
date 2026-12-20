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

/** How a tunnelled start failed. A frozen clock is stronger evidence than a track that would not open. */
internal enum class TunnelingEvidence(val wire: String) { Stall("stall"), SinkFailure("sink") }

/**
 * A tunnelled sound track counts as stalled only with this much media already
 * buffered past the playhead: enough that sound should have started, so the
 * wait is the device's and not the network's.
 */
internal const val TUNNELED_START_MEDIA_IN_HAND_MS = 2_000L

/**
 * A playing playhead this far past where the sound track opened is a running
 * clock. Media3's "position advancing" callback is not used for this: it also
 * fires for a playhead that never moves (it compares with `>=`, and a
 * timestamp that fails to advance is given up on after two seconds).
 */
internal const val TUNNELED_START_PROGRESS_MS = 1_000L

/**
 * Tunnelled playback that cannot start falls back to ordinary playback.
 *
 * In tunnelled playback the device's audio output is the clock the picture
 * follows. On a Ugoos AM9 Pro (Android 14, 2026-12-20) the tunnelled output
 * takes sound the app decoded and never starts that clock: stereo and 5.1
 * AAC froze with the playhead at the start, mono could not open its track at
 * all, and the same files played with tunnelling off. Tunnelled passthrough
 * played. The fault is below the app, so the app cannot know it in advance;
 * it finds out, plays the title untunnelled at the same position, and
 * remembers.
 *
 * Nothing here reads a device name. Blame needs evidence from this playback:
 *
 * * a tunnelled sound track opened and the playhead never moved a second past
 *   that point, with media in hand ([blamesStall]); or
 * * the sound track failed to open or write while tunnelling was requested
 *   ([blamesSinkFailure]).
 *
 * Either is ignored for a kind of sound whose tunnelled playhead has already
 * moved in this playback: tunnelling worked, so the fault is something else
 * and the existing recovery owns it. A refusal lasts for this playback. It is
 * reported as proved ([proved]) only when the untunnelled reopen that followed
 * it, and nothing else in between, moves the playhead.
 *
 * A refusal already remembered for the device ([remembered]) is applied as
 * early as the kind of sound is known: when the tracks are selected
 * ([anticipates], a prediction) and again when the track opens
 * ([trackOpened], the fact).
 *
 * [owner] arguments are the player a fact came from. A prepared successor
 * opens its sound track before it serves, so facts are kept per player and a
 * question about another player has no answer.
 *
 * Not thread-safe; the controller calls it on the application thread.
 */
internal class TunnelingRecovery(
    private val remembered: () -> Set<AudioPathKind>,
    private val proved: (AudioPathKind, TunnelingEvidence) -> Unit,
) {
    private class Track(
        val owner: Any,
        val kind: AudioPathKind,
        val tunneled: Boolean,
        val openedAtMs: Long,
        var moved: Boolean = false,
    )

    private val refusedHere = mutableSetOf<AudioPathKind>()
    private val proven = mutableSetOf<AudioPathKind>()
    private var track: Track? = null
    private var awaitingProof: Pair<AudioPathKind, TunnelingEvidence>? = null

    /** Whether this playback will not tunnel [kind]: refused here, or remembered for the device. */
    fun refuses(kind: AudioPathKind): Boolean = kind in refusedHere || kind in remembered()

    /** Whether any kind is refused; lets the caller skip predicting the kind when none is. */
    fun refusesAny(): Boolean = refusedHere.isNotEmpty() || remembered().isNotEmpty()

    /**
     * Whether to stop requesting tunnelling now, before the sound track
     * opens, because the selected track is predicted to carry [kind].
     * A track that cannot open never reaches [trackOpened]; without this, a
     * device with a remembered refusal would fail and reopen on every title.
     * A wrong prediction is put right by [trackOpened].
     */
    fun anticipates(kind: AudioPathKind, selectorTunneling: Boolean): Boolean =
        selectorTunneling && refuses(kind)

    /**
     * [owner] opened a sound track. Returns the tunnelling its track selector
     * should now request, or null to leave it alone.
     *
     * [selectorTunneling] is what the selector requests now, and [withheld]
     * whether the controller turned it off on this player. Tunnelling is
     * turned back on only where it was turned off: a prepared successor is
     * untunnelled by construction and must stay so.
     */
    fun trackOpened(
        owner: Any,
        kind: AudioPathKind,
        tunneled: Boolean,
        positionMs: Long,
        selectorTunneling: Boolean,
        withheld: Boolean,
    ): Boolean? {
        track = Track(owner, kind, tunneled, positionMs)
        return when {
            selectorTunneling && refuses(kind) -> false
            !selectorTunneling && withheld && !refuses(kind) -> true
            else -> null
        }
    }

    /** A periodic sample of [owner]'s playhead. */
    fun progress(owner: Any, positionMs: Long, playing: Boolean) {
        val current = track ?: return
        if (current.owner !== owner || current.moved || !playing) return
        if (positionMs - current.openedAtMs < TUNNELED_START_PROGRESS_MS) return
        current.moved = true
        if (current.tunneled) {
            proven += current.kind
            return
        }
        val (kind, evidence) = awaitingProof ?: return
        awaitingProof = null
        if (kind == current.kind) proved(kind, evidence)
    }

    /**
     * The kind of sound to stop tunnelling when [owner]'s presentation stall
     * at [positionMs] is its tunnelled sound track never starting, else null.
     */
    fun blamesStall(owner: Any, selectorTunneling: Boolean, positionMs: Long, bufferedPositionMs: Long): AudioPathKind? {
        val current = track ?: return null
        return current.kind.takeIf {
            current.owner === owner && selectorTunneling && current.tunneled && !current.moved &&
                current.kind !in proven &&
                positionMs - current.openedAtMs < TUNNELED_START_PROGRESS_MS &&
                bufferedPositionMs - positionMs >= TUNNELED_START_MEDIA_IN_HAND_MS
        }
    }

    /**
     * Whether a sound track that failed to open or write may be tunnelling's
     * doing. [kind] is read from the failure. A failure that does not say is
     * blamed only while no tunnelled playhead has moved at all.
     */
    fun blamesSinkFailure(selectorTunneling: Boolean, kind: AudioPathKind?): Boolean =
        selectorTunneling && if (kind == null) proven.isEmpty() else kind !in proven

    /**
     * Stop tunnelling [kind] for this playback; the caller turns the selector
     * off and reopens at the same position. A known kind is reported as
     * proved once that reopen moves the playhead. An unknown one refuses both
     * kinds here and proves nothing.
     */
    fun refuse(kind: AudioPathKind?, evidence: TunnelingEvidence) {
        if (kind == null) {
            refusedHere += AudioPathKind.entries
            awaitingProof = null
        } else {
            refusedHere += kind
            awaitingProof = kind to evidence
        }
        track = null
    }

    /**
     * The media was reopened. The old sound track is gone with its timeline.
     * Any reopen but the untunnelled retry itself ends the wait for proof:
     * what plays next (a transcode, another track) is not the same sound.
     */
    fun reopened(untunneledRetry: Boolean) {
        track = null
        if (!untunneledRetry) awaitingProof = null
    }

    /** The untunnelled retry failed too; nothing was shown about tunnelling. */
    fun abandonProof() {
        awaitingProof = null
    }
}

/**
 * The kinds of sound this device's tunnelled playback could not start, kept
 * across launches.
 *
 * * A system update can repair the fault, so an entry holds the build it was
 *   learned on and counts only while the device still runs it.
 * * The fault belongs to an output path, so an entry is for one audio route
 *   (HDMI, Bluetooth, the device's own speaker).
 * * A frozen clock that the untunnelled retry cured is remembered at once. A
 *   track that would not open can be a passing fault (an output renegotiating
 *   after a display mode change), so that is remembered only the second time
 *   it is cured, on a later playback.
 *
 * Reads come from memory: [load] fills it off the main thread.
 */
internal object TunnelingMemory {
    private const val STORE = "cinema-playback-device"
    private const val REFUSED = "tunneling-refused"
    private const val SUSPECTED = "tunneling-suspected"

    @Volatile private var entries: Map<String, String> = emptyMap()

    private fun key(prefix: String, kind: AudioPathKind, route: String) = "$prefix:${kind.wire}:$route"

    @Volatile private var loaded = false

    /** Blocking the first time in a process; call off the main thread. */
    fun load(context: Context) {
        if (loaded) return
        val stored = runCatching {
            context.getSharedPreferences(STORE, Context.MODE_PRIVATE).all
                .mapNotNull { (key, value) -> (value as? String)?.let { key to it } }.toMap()
        }.getOrDefault(emptyMap())
        synchronized(this) {
            // Anything recorded while the read ran is newer than the file.
            entries = stored + entries
            loaded = true
        }
    }

    fun refused(route: String): Set<AudioPathKind> = refusedOn(Build.FINGERPRINT) { entries[key(REFUSED, it, route)] }

    /** Records a cured failure; returns whether [kind] is now remembered for [route]. */
    fun record(context: Context, route: String, kind: AudioPathKind, evidence: TunnelingEvidence): Boolean {
        val build = Build.FINGERPRINT?.takeIf { it.isNotBlank() } ?: return false
        val remember = remembersAfter(evidence, suspectedBefore = entries[key(SUSPECTED, kind, route)] == build)
        val entry = key(if (remember) REFUSED else SUSPECTED, kind, route)
        synchronized(this) { entries = entries + (entry to build) }
        runCatching {
            context.getSharedPreferences(STORE, Context.MODE_PRIVATE).edit().putString(entry, build).apply()
        }
        return remember
    }

    internal fun remembersAfter(evidence: TunnelingEvidence, suspectedBefore: Boolean): Boolean =
        evidence == TunnelingEvidence.Stall || suspectedBefore

    /** The kinds whose stored build is [build]; a blank build remembers nothing. */
    internal fun refusedOn(build: String?, stored: (AudioPathKind) -> String?): Set<AudioPathKind> =
        if (build.isNullOrBlank()) emptySet()
        else AudioPathKind.entries.filterTo(mutableSetOf()) { stored(it) == build }

    /** The output path an entry is for: the sorted Android device types of the active media route. */
    internal fun routeKey(deviceTypes: Collection<Int>?): String =
        deviceTypes?.distinct()?.sorted()?.joinToString("-")?.ifEmpty { null } ?: "unknown"
}
