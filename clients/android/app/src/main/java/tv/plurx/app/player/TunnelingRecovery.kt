@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.content.Context
import android.os.Build
import androidx.media3.common.Format
import androidx.media3.common.util.StuckPlayerException
import androidx.media3.exoplayer.audio.AudioCapabilities
import tv.plurx.app.data.Caps

/** PCM shares one refusal. A bitstream refusal applies to the sink's exact encoding. */
@ConsistentCopyVisibility
internal data class AudioPathKind private constructor(val encoding: Int?) {
    val wire: String get() = encoding?.let { "passthrough-$it" } ?: "decoded"

    companion object {
        val Decoded = AudioPathKind(null)
        fun passthrough(encoding: Int) = AudioPathKind(encoding)

        fun fromWire(wire: String): AudioPathKind? = when {
            wire == Decoded.wire -> Decoded
            wire.startsWith("passthrough-") -> wire.removePrefix("passthrough-").toIntOrNull()?.let(::passthrough)
            else -> null
        }
    }
}

/** The encoding [format] is expected to be passed through as, by the sink's own rule; null when the app decodes it. */
internal fun expectedPassthroughEncoding(context: Context, format: Format): Int? = runCatching {
    AudioCapabilities.getCapabilities(context, PLURX_MEDIA_AUDIO_ATTRIBUTES, null)
        .getEncodingAndChannelConfigForPassthrough(format, PLURX_MEDIA_AUDIO_ATTRIBUTES)?.first
}.getOrNull()

/** Media3 ended a playback that was ready and asked to play because its playhead did not move. */
internal fun isStuckPlaying(error: Throwable): Boolean =
    generateSequence(error) { it.cause }.take(8)
        .any { it is StuckPlayerException && it.stuckType == StuckPlayerException.STUCK_PLAYING_NO_PROGRESS }

/** How a tunnelled start failed: its clock never ran, or its sound track would not open or write. */
internal enum class TunnelingEvidence(val wire: String) { Stall("stall"), SinkFailure("sink") }

/** What a sound track that failed to open or write says about tunnelling. */
internal enum class SinkBlame {
    /** Not tunnelling's doing, as far as this playback can tell. */
    None,

    /** A tunnelled open failed: play untunnelled, and that playing is evidence. */
    Tunneled,

    /**
     * The open that failed began tunnelled, before a refusal already known
     * was applied to it. Open again; the refusal is in place and there is
     * nothing to prove.
     */
    Overtaken,
}

/** One sound or picture renderer's selected tracks, as the track selector mapped them. */
internal data class RendererTunneling(val sound: Boolean, val supported: Boolean)

/**
 * Whether Media3 runs a selection tunnelled when asked to. Its rule
 * (`DefaultTrackSelector`): exactly one sound renderer and exactly one
 * picture renderer have a selection whose every track supports tunnelling.
 * A request alone is not tunnelling: a picture decoder without the feature
 * leaves the whole playback untunnelled.
 */
internal fun tunnelingInEffect(selected: List<RendererTunneling>): Boolean =
    selected.count { it.sound && it.supported } == 1 && selected.count { !it.sound && it.supported } == 1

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
 * How long a tunnelled sound track may play with media in hand and a still
 * playhead before the start is given up. It is this track's own clock: a
 * quality pick restarts the ordinary stall wait, and on a Ugoos AM9 Pro
 * (2026-12-30) that let Media3's ten-second stuck-player check end the
 * playback before the untunnelled retry was tried.
 */
internal const val TUNNELED_START_DEADLINE_MS = 8_000L

/**
 * How long a sound track that failed to open is left to Media3, once earlier
 * outputs are released ([AudioOutputReleases]), before the
 * failure is taken as it stands. Media3 reports the first failed open, tries
 * again for about a fifth of a second and then fails the playback, which the
 * controller already handles. On a Ugoos AM9 Pro (2026-12-20) a tunnelled
 * mono track failed to open and, two times in three, that second try never
 * came: the player sat buffering with nothing to wait for.
 */
internal const val SOUND_OPEN_RETRY_GRACE_MS = 500L

/**
 * The kinds of sound one playback has stopped tunnelling, whether or not the
 * device remembers them. It outlives the player: a quality change may answer a
 * failed start with a new one. Written on the application thread by
 * [TunnelingRecovery] and read on the playback thread by the track selection
 * of that playback's player.
 */
internal class TunnelingRefusals {
    @Volatile private var kinds: Set<AudioPathKind> = emptySet()
    @Volatile private var all = false

    /** Refuses [kind], or every kind when the failure did not say which. */
    fun refuse(kind: AudioPathKind?) {
        if (kind == null) all = true else kinds = kinds + kind
    }

    fun refuses(kind: AudioPathKind): Boolean = all || kind in kinds

    fun any(): Boolean = all || kinds.isNotEmpty()
}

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
 * * the sound track failed to open or write while its selection was running
 *   tunnelled ([blamesSinkFailure]): as a failed playback, or as a failed
 *   open that Media3 reported and then left where it was ([openStillFailing]).
 *
 * Either is ignored for a kind of sound whose tunnelled playhead and picture have already
 * advanced in this playback: tunnelling worked, so the fault is something else
 * and the existing recovery owns it. A refusal lasts for this playback. It is
 * reported as proved ([proved]) only when the untunnelled reopen that followed
 * it, and nothing else in between, advances the playhead and picture.
 *
 * A refusal already remembered for the device ([remembered]) is applied as
 * early as the kind of sound is known: when the tracks are selected
 * ([anticipates], a prediction) and again when the track opens
 * ([trackOpened], the fact). Both are told after the playback thread has gone
 * on, so the selection itself also withholds it ([RefusedTunnelingAudioRenderer]).
 *
 * What this playback refused itself reaches the selection the same way
 * ([TunnelingRefusals]): tunnelling is requested again for another kind of
 * sound, and the viewer can come back to the refused one.
 *
 * [owner] arguments are the player a fact came from. A prepared successor
 * opens its sound track before it serves, so facts are kept per player and a
 * question about another player has no answer.
 *
 * Not thread-safe; the controller calls it on the application thread.
 */
internal class TunnelingRecovery(
    private val remembered: () -> Set<AudioPathKind>,
    /** What this playback refuses itself; its player's track selection reads the same object. */
    private val here: TunnelingRefusals = TunnelingRefusals(),
    private val proved: (AudioPathKind, TunnelingEvidence) -> Unit,
    /** A tunnelled start showed advancing picture and playhead: tunnelling works for it here. */
    private val worked: (AudioPathKind) -> Unit = {},
) {
    private class Track(
        val owner: Any,
        val kind: AudioPathKind,
        val tunneled: Boolean,
        val openedAtMs: Long,
        var moved: Boolean = false,
        var renderedFrames: Int? = null,
        var stillSinceMs: Long? = null,
    )

    private val proven = mutableSetOf<AudioPathKind>()
    private var track: Track? = null
    private var awaitingProof: Pair<AudioPathKind, TunnelingEvidence>? = null

    /** A kind and route noted by [retryCouldNotOpen], until something plays or a stall settles it. */
    private var outputSuspect: Pair<AudioPathKind, String>? = null

    /** A player's current selection, and whether it runs tunnelled when asked to (null: not known). */
    private var selection: Pair<Any, Boolean?>? = null

    /** The player whose request was turned off at track selection and whose sound track has not opened since. */
    private var withheldBeforeOpen: Any? = null

    /** The kinds tunnelling was turned off for. It is turned back on only for another kind. */
    private val withheldFor = mutableSetOf<AudioPathKind>()

    /** The player whose sound track was reported as failing to open, and the ticket for that report. */
    private var failingOpen: Pair<Any, Any>? = null

    /**
     * Media3 reported that [owner]'s sound track failed to open and is trying
     * again. Returns the ticket to ask [openStillFailing] with once Media3 has
     * had its time ([SOUND_OPEN_RETRY_GRACE_MS]).
     */
    fun openFailing(owner: Any): Any = Any().also { failingOpen = owner to it }

    /**
     * Whether the open reported under [ticket] is still where it was: no
     * sound track has opened on [owner] and no playback attempt has begun
     * since. Media3's own retry succeeding, its failing the playback, a
     * reopen and a seek all answer no; the failure then belongs to them.
     */
    fun openStillFailing(owner: Any, ticket: Any): Boolean =
        failingOpen?.let { it.first === owner && it.second === ticket } == true

    /**
     * Media3 failed the playback. Whatever answers that failure owns the
     * outcome, including a reported open that never recovered; the wait
     * started by [openFailing] must not answer it a second time.
     */
    fun playbackFailed() {
        failingOpen = null
    }

    /** Whether this playback will not tunnel [kind]: refused here, or remembered for the device. */
    fun refuses(kind: AudioPathKind): Boolean = here.refuses(kind) || kind in remembered()

    /** Whether any kind is refused; lets the caller skip predicting the kind when none is. */
    fun refusesAny(): Boolean = here.any() || remembered().isNotEmpty()

    /**
     * Whether to stop requesting tunnelling now, before the sound track
     * opens, because the selected track is predicted to carry [kind].
     * A track that cannot open never reaches [trackOpened]; without this, a
     * device with a remembered refusal would fail and reopen on every title.
     * A wrong prediction is put right by [trackOpened].
     */
    fun anticipates(owner: Any, kind: AudioPathKind, selectorTunneling: Boolean): Boolean {
        if (!selectorTunneling || !refuses(kind)) return false
        // A selection that is already untunnelled opens nothing tunnelled, so
        // a failed open after it is not this request's doing.
        if (selection?.takeIf { it.first === owner }?.second != false) withheldBeforeOpen = owner
        withheldFor += kind
        return true
    }

    /**
     * [owner]'s tracks were selected. [tunneled] is [tunnelingInEffect] for
     * them while tunnelling is requested, or null when that is not known.
     */
    fun tracksSelected(owner: Any, tunneled: Boolean?) {
        selection = owner to tunneled
    }

    /**
     * [owner] opened a sound track. Returns the tunnelling its track selector
     * should now request, or null to leave it alone.
     *
     * [selectorTunneling] is what the selector requests now, and [withheld]
     * whether the controller turned it off on this player. Tunnelling is
     * turned back on only where it was turned off: a prepared successor is
     * untunnelled by construction and must stay so. And only for a kind other
     * than the ones it was turned off for: [remembered] is read per output
     * route, and a route that reads differently for a moment (a cable being
     * replugged) must not undo a refusal for the kind that is playing.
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
        failingOpen = null
        if (withheldBeforeOpen === owner) withheldBeforeOpen = null
        return when {
            selectorTunneling && refuses(kind) -> {
                withheldFor += kind
                false
            }
            !selectorTunneling && withheld && kind !in withheldFor && !refuses(kind) -> {
                withheldFor.clear()
                true
            }
            else -> null
        }
    }

    /** Compare picture output across samples after the clock has started. */
    fun progress(owner: Any, positionMs: Long, playing: Boolean, renderedFrames: Int?) {
        val current = track ?: return
        if (current.owner !== owner || current.moved || !playing) return
        if (positionMs - current.openedAtMs < TUNNELED_START_PROGRESS_MS) return
        val previousFrames = current.renderedFrames
        current.renderedFrames = renderedFrames
        if (renderedFrames == null || previousFrames == null || renderedFrames <= previousFrames) return
        current.moved = true
        // Sound and picture are advancing: the output is not down.
        outputSuspect = null
        if (current.tunneled) {
            if (proven.add(current.kind)) worked(current.kind)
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
     * The kind of sound to stop tunnelling once [owner]'s tunnelled start has
     * been [blamesStall]'s for [TUNNELED_START_DEADLINE_MS] without a break,
     * else null. [requested] is false while the viewer is not asking for
     * playback here, which starts the wait again.
     */
    fun startOverdue(
        owner: Any,
        requested: Boolean,
        selectorTunneling: Boolean,
        positionMs: Long,
        bufferedPositionMs: Long,
        nowMs: Long,
    ): AudioPathKind? {
        val kind = if (requested) blamesStall(owner, selectorTunneling, positionMs, bufferedPositionMs) else null
        val current = track ?: return null
        if (kind == null) {
            if (current.owner === owner) current.stillSinceMs = null
            return null
        }
        val since = current.stillSinceMs ?: nowMs.also { current.stillSinceMs = it }
        return kind.takeIf { nowMs - since >= TUNNELED_START_DEADLINE_MS }
    }

    /**
     * Whether [owner]'s sound track that failed to open or write may be
     * tunnelling's doing. [kind] is read from the failure. A failure that
     * does not say is blamed only while no tunnelled start has been proven.
     *
     * A request is not enough: the failed open has to have been tunnelled
     * ([tracksSelected]). Otherwise the untunnelled retry changes nothing,
     * "cures" a passing fault by the time it takes, and that would be
     * remembered as the device refusing.
     *
     * With tunnelling no longer requested, the failure is still tunnelling's
     * when the request was turned off at track selection and no track has
     * opened since: the open that failed was already under way.
     */
    fun blamesSinkFailure(owner: Any, selectorTunneling: Boolean, kind: AudioPathKind?): SinkBlame {
        if (!selectorTunneling) {
            return if (withheldBeforeOpen === owner) SinkBlame.Overtaken else SinkBlame.None
        }
        val tunneled = selection?.takeIf { it.first === owner }?.second ?: true
        val unproven = if (kind == null) proven.isEmpty() else kind !in proven
        return if (tunneled && unproven) SinkBlame.Tunneled else SinkBlame.None
    }

    /**
     * Stop tunnelling [kind] for this playback; the caller turns the selector
     * off and reopens at the same position. A known kind is reported as
     * proved once that reopen shows progress. An unknown one refuses all
     * kinds here and proves nothing.
     */
    fun refuse(kind: AudioPathKind?, evidence: TunnelingEvidence) {
        here.refuse(kind)
        awaitingProof = kind?.let { it to evidence }
        if (kind != null) withheldFor += kind
        track = null
        failingOpen = null
    }

    /**
     * A playback attempt began: the media was reopened, or the viewer moved
     * the playhead. The old sound track is gone with its timeline. Any
     * attempt but the untunnelled retry itself ends the wait for proof: what
     * plays next (a transcode, a lower rung, another position) is not the
     * retry playing.
     */
    fun reopened(untunneledRetry: Boolean) {
        track = null
        failingOpen = null
        withheldBeforeOpen = null
        if (!untunneledRetry) awaitingProof = null
    }

    /**
     * Notes that a tunnelled start may have taken the output down with it.
     * The evidence is compound, within one playback: a tunnelled track of a
     * kind opened and its clock never ran ([blamesStall]), and the
     * untunnelled retry that followed opened no sound track at all
     * ([failedKind], read from that failure; null when it does not say) on
     * [route], still present and the one the playback was planned for.
     *
     * That alone is a suspicion: an output renegotiating can stall a start
     * and refuse one open. What settles it is what plays next in this
     * playback ([outputStayedDown]). Ask before [abandonProof].
     *
     * On a Ugoos AM9 Pro (2026-12-21) a tunnelled Dolby TrueHD track did
     * this and no sound of any kind played again until the device's audio
     * service was restarted; the same track played untunnelled from a clean
     * service.
     */
    fun retryCouldNotOpen(
        failure: AudioSinkFailure,
        blame: SinkBlame,
        failedKind: AudioPathKind?,
        outputDevicePresent: Boolean,
        routeChangedSinceSnapshot: Boolean,
        route: String,
    ) {
        if (failure != AudioSinkFailure.InitFailed || blame != SinkBlame.None) return
        if (!outputDevicePresent || routeChangedSinceSnapshot || track != null) return
        val (kind, evidence) = awaitingProof ?: return
        if (evidence != TunnelingEvidence.Stall || (failedKind != null && failedKind != kind)) return
        outputSuspect = kind to route
    }

    /**
     * The kind of sound, and the route, whose tunnelled start took the
     * output down, else null. Asked when a later presentation of this
     * playback stalls with media in hand: after [retryCouldNotOpen], nothing has played since
     * (any track whose playhead and picture advance clears the suspicion in
     * [progress]) and what replaced the retry is not playing either. A
     * passing fault does not look like this; its rescue plays. There is no
     * second playback to wait for, since each costs the viewer all sound
     * until the device is restarted, so the caller remembers it at once
     * ([TunnelingMemory.remember]). Answers once.
     */
    fun outputStayedDown(positionMs: Long, bufferedPositionMs: Long): Pair<AudioPathKind, String>? {
        // Without media in hand the wait may be the network's.
        if (bufferedPositionMs - positionMs < TUNNELED_START_MEDIA_IN_HAND_MS) return null
        return outputSuspect.also { outputSuspect = null }
    }

    /** The untunnelled retry failed too; nothing more was shown about tunnelling. */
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
 * * One cured failure is a suspicion, not a memory. Either form can be a
 *   passing fault that any reopen cures (a picture decoder that hung once, an
 *   output renegotiating after a display mode change), and a wrong memory is
 *   silent and lasts until a system update that many devices never get. A
 *   kind is remembered the second time it is cured, on a later playback, with
 *   no tunnelled start of that kind of sound in between ([worked]): a device
 *   that tunnels it between two failures does not refuse it. The price is a
 *   second freeze, once, on a device that really cannot.
 * * A tunnelled start that took the output down with it is remembered the
 *   first time ([remember], [TunnelingRecovery.outputStayedDown]): its
 *   evidence is not one a passing fault gives, and a second look costs the
 *   viewer all sound until the device is restarted.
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

    fun refused(route: String): Set<AudioPathKind> =
        refusedOn(Build.FINGERPRINT, route, entries)

    /** Records a cured failure; returns whether [kind] is now remembered for [route]. */
    fun record(context: Context, route: String, kind: AudioPathKind): Boolean {
        val build = Build.FINGERPRINT?.takeIf { it.isNotBlank() } ?: return false
        val remember = remembersAfter(suspectedBefore = entries[key(SUSPECTED, kind, route)] == build)
        val entry = key(if (remember) REFUSED else SUSPECTED, kind, route)
        synchronized(this) { entries = entries + (entry to build) }
        runCatching {
            context.getSharedPreferences(STORE, Context.MODE_PRIVATE).edit().putString(entry, build).apply()
        }
        return remember
    }

    /** Remembers [kind] for [route] at once; returns whether it could be (the build is known). */
    fun remember(context: Context, route: String, kind: AudioPathKind): Boolean {
        val build = Build.FINGERPRINT?.takeIf { it.isNotBlank() } ?: return false
        val entry = key(REFUSED, kind, route)
        synchronized(this) { entries = entries + (entry to build) }
        runCatching {
            context.getSharedPreferences(STORE, Context.MODE_PRIVATE).edit().putString(entry, build).apply()
        }
        return true
    }

    /** A tunnelled start of [kind] played on [route]: an earlier cured failure there was a passing fault. */
    fun worked(context: Context, route: String, kind: AudioPathKind) {
        val entry = key(SUSPECTED, kind, route)
        if (entry !in entries) return
        synchronized(this) { entries = entries - entry }
        runCatching { context.getSharedPreferences(STORE, Context.MODE_PRIVATE).edit().remove(entry).apply() }
    }

    /** A cured failure is remembered only when an earlier one on this build and route is still suspected. */
    internal fun remembersAfter(suspectedBefore: Boolean): Boolean = suspectedBefore

    /** The kinds whose stored build is [build]; a blank build remembers nothing. */
    internal fun refusedOn(build: String?, route: String, stored: Map<String, String>): Set<AudioPathKind> {
        if (build.isNullOrBlank()) return emptySet()
        val prefix = "$REFUSED:"
        val suffix = ":$route"
        return stored.entries.mapNotNullTo(mutableSetOf()) { (key, fingerprint) ->
            if (fingerprint != build || !key.startsWith(prefix) || !key.endsWith(suffix)) null
            else AudioPathKind.fromWire(key.removePrefix(prefix).removeSuffix(suffix))
        }
    }

    /** The output path sound takes now. Any thread. */
    fun currentRoute(context: Context): String =
        routeKey(Caps.audioOutputRoute(context)?.devices?.map { it.type })

    /**
     * Whether the sound [format] is expected to carry is one this playback
     * refused ([here]) or one remembered as not starting tunnelled on this
     * output. For the track selection on the
     * playback thread, before anything opens; the first call in a process may
     * read the file, so not for the main thread.
     */
    fun refuses(context: Context, format: Format, here: TunnelingRefusals): Boolean {
        load(context)
        val refused = if (entries.isEmpty()) emptySet() else refused(currentRoute(context))
        if (refused.isEmpty() && !here.any()) return false
        val kind = expectedPassthroughEncoding(context, format)?.let(AudioPathKind::passthrough) ?: AudioPathKind.Decoded
        return here.refuses(kind) || kind in refused
    }

    /** The output path an entry is for: the sorted Android device types of the active media route. */
    internal fun routeKey(deviceTypes: Collection<Int>?): String =
        deviceTypes?.distinct()?.sorted()?.joinToString("-")?.ifEmpty { null } ?: "unknown"
}
