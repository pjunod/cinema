package tv.plurx.app.player

import tv.plurx.app.data.CreateSessionReq
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.PresentationTarget
import tv.plurx.app.data.SessionOverrides
import java.util.UUID
import kotlin.math.abs

/**
 * Viewer intent whose lifetime is the presentation, not one ExoPlayer or
 * server session.
 *
 * Quality changes rebuild the plan and controller. Keeping identity and the
 * pending target here prevents that replacement from looking like a new
 * viewer and from erasing the seek that caused it.
 */
class PlaybackIntent(
    val playbackId: String = UUID.randomUUID().toString(),
    initialQuality: PlaybackQuality,
) {
    internal val targetPresentationDeadline = PlaybackTargetDeadline()
    data class PendingSeek(
        val sequence: Long,
        val targetMs: Long,
        val originMs: Long,
        val frameFloor: Long?,
    )

    /** The newest quality the viewer asked for, even before its plan exists. */
    var desiredQuality: PlaybackQuality = initialQuality
        private set
    /** A failed optional choice preserves the incumbent's standing wire recipe. */
    var retainedControlQuality: QualitySelection? = null
        private set
    private var retainedExecutionQuality: PlaybackQuality? = null

    @Synchronized
    fun qualityForMedia(): PlaybackQuality = retainedExecutionQuality ?: desiredQuality

    /**
     * "Keep a reusable copy of this playback". Lives with the presentation, so
     * every create of this playback (initial, fallback, seek, audio switch)
     * carries it and the next title starts on.
     */
    @Volatile
    var retainOutput: Boolean = true
        private set

    fun setRetainOutput(retain: Boolean) {
        retainOutput = retain
    }

    /** Sends `overrides.retain_output = false` only when the viewer turned it off. */
    internal fun applyRetention(body: CreateSessionReq): CreateSessionReq =
        if (retainOutput) body else body.copy(overrides = SessionOverrides(retain_output = false))

    /**
     * The device refused this title's own bytes and playback moved to a
     * re-encode. A quality change rebuilds the controller, and without this
     * the rebuilt one asked for the refused bytes again and failed again.
     */
    @Volatile
    var originalRefused: Boolean = false
        private set

    fun noteOriginalRefused() {
        originalRefused = true
    }

    /** The audio output changed: the refusal was the old output's. */
    fun clearOriginalRefused() {
        originalRefused = false
    }

    /** Viewer transport intent survives plan/controller replacement too. */
    var playbackRequested: Boolean = true
        private set
    var pendingSeek: PendingSeek? = null
        private set
    var controlSequenceFloor: Long? = null
        private set
    internal val rejectedAutoCandidateIds = mutableSetOf<String>()
    private var nextSequence = 0L
    var automaticCandidateId: String? = null
        private set
    var automaticCandidateHeight: Int? = null
        private set
    private var automaticCandidateRevision = 0L
    private var envelopeRecipeRevision = 1L
    private var envelopeDestinationRevision = 1L
    private var envelopeTransportRevision = 1L
    private var envelopeSelection: ClientSelection? = null

    @Synchronized
    fun noteViewerDestination() {
        envelopeDestinationRevision = (envelopeDestinationRevision + 1).coerceAtMost(9_007_199_254_740_991L)
    }

    @Synchronized
    fun requestAutomaticCandidate(id: String?, height: Int?): Long {
        automaticCandidateId = id
        automaticCandidateHeight = height
        automaticCandidateRevision += 1
        return automaticCandidateRevision
    }

    @Synchronized
    internal fun automaticCandidateOwner(): Long = automaticCandidateRevision

    @Synchronized
    internal fun requestOptionalAutomaticCandidate(id: String, height: Int): Long? {
        if (desiredQuality != PlaybackQuality.Auto || pendingQualityChange != null || retainedControlQuality != null)
            return null
        return requestAutomaticCandidate(id, height)
    }

    /** A failed optional target cannot erase the recipe that still executes. */
    @Synchronized
    internal fun restoreOptionalAutomaticCandidate(
        expectedOwner: Long,
        requestedId: String,
        executing: QualitySelection.AutoCandidate?,
    ): Boolean {
        if (automaticCandidateRevision != expectedOwner || automaticCandidateId != requestedId ||
            desiredQuality != PlaybackQuality.Auto || pendingQualityChange != null || retainedControlQuality != null
        ) return false
        requestAutomaticCandidate(executing?.candidateId, executing?.height)
        return true
    }

    /** Only a durably committed route may replace standing Auto's candidate. */
    @Synchronized
    internal fun adoptCommittedAutomaticCandidate(
        candidateId: String?,
        height: Long,
        qualityAuto: Boolean,
        expectedOwner: Long = automaticCandidateRevision,
    ): Boolean {
        if (expectedOwner != automaticCandidateRevision || !qualityAuto || desiredQuality != PlaybackQuality.Auto ||
            pendingQualityChange != null || retainedControlQuality != null ||
            candidateId.isNullOrBlank() || height !in PlaybackControl.MIN_HEIGHT.toLong()..PlaybackControl.MAX_HEIGHT.toLong()
        ) return false
        requestAutomaticCandidate(candidateId, height.toInt())
        return true
    }

    @Synchronized
    fun mediaIntent(selection: ClientSelection): tv.plurx.app.data.MediaIntentEnvelope {
        if (envelopeSelection != null && envelopeSelection != selection) {
            envelopeRecipeRevision = (envelopeRecipeRevision + 1).coerceAtMost(9_007_199_254_740_991L)
        }
        envelopeSelection = selection
        return tv.plurx.app.data.MediaIntentEnvelope(playbackId, envelopeRecipeRevision,
            envelopeDestinationRevision, envelopeTransportRevision,
            tv.plurx.app.data.MediaIntentSelection(selection.quality, selection.codec,
                selection.dynamicRange, selection.audioTrack, selection.audioOffsetMs, selection.subtitle))
    }

    /** Manual media ownership is negotiated independently of Auto policy. */
    @Synchronized
    internal fun bindSessionIntent(
        body: CreateSessionReq,
        caps: DeviceCaps,
        serverProtocol: String?,
        planProtocol: String?,
        displayAwareAuto: Boolean,
        selection: ClientSelection,
        presentationTarget: PresentationTarget?,
        freshRoute: Boolean = false,
    ): CreateSessionReq {
        if (serverProtocol != "route-v1" || planProtocol != "route-v1") return body
        // A candidate names one catalogue. A new route can replace that
        // catalogue even if its advertised heights have not changed.
        val reset = freshRoute && desiredQuality == PlaybackQuality.Auto &&
            (selection.quality == QualitySelection.Auto || selection.quality is QualitySelection.AutoCandidate)
        val current = if (reset) selection.copy(quality = QualitySelection.Auto) else selection
        return body.copy(
            caps = if (displayAwareAuto) caps.copy(
                display = caps.display.copy(presentation_target = presentationTarget),
            ) else caps,
            intent = mediaIntent(current),
            height = if (reset) body.height else if (displayAwareAuto && desiredQuality == PlaybackQuality.Auto)
                automaticCandidateId?.let {
                    automaticCandidateHeight?.takeIf { height ->
                        height in PlaybackControl.MIN_HEIGHT..PlaybackControl.MAX_HEIGHT
                    }
                } ?: if (automaticCandidateId == null) body.height else null
            else body.height,
        )
    }

    private var presentedFrames = 0L
    private var lastAudioPositionMs: Long? = null
    private var audioObservedAtMs = 0L
    private var audioActiveElapsedMs = 0L
    private var audioMediaElapsedMs = 0.0
    private var audioWasActive = false
    private var audioRate = 1.0

    /**
     * A rung the viewer asked for, with no destination of its own.
     *
     * [tappedAtMs] is the wait's anchor: the bound on a prepared offer is
     * measured from the tap, and every later reading of it — the dispatch
     * exchange, the server's admission, the offer — happens inside it.
     */
    data class PendingQualityChange(
        val sequence: Long,
        val quality: PlaybackQuality,
        val tappedAtMs: Long,
        val incumbentQuality: PlaybackQuality,
    )

    var pendingQualityChange: PendingQualityChange? = null
        private set

    /** Adopt the quality carried by the exact decision that a successor opens. */
    @Synchronized
    fun adoptQuality(quality: PlaybackQuality) {
        automaticCandidateRevision += 1
        desiredQuality = quality
        retainedControlQuality = null
        retainedExecutionQuality = null
    }

    /**
     * The viewer chose a different rung, and only that.
     *
     * Deliberately not a seek. Recording a quality change as a pending seek
     * freezes the destination at the tap, and a prepared handoff spends seconds
     * between the tap and the outcome — so a fallback would reopen at the
     * position the viewer was at when they tapped, throwing away everything
     * that played while they waited. Leaving the position intent alone means
     * the fallback samples the playhead when the reopen actually starts.
     *
     * A viewer seek during that wait still goes through [beginSeek] and owns
     * the position outright; the rung rides along with it, because
     * [desiredQuality] is already part of the intent either way.
     */
    @Synchronized
    fun beginQualityChange(
        quality: PlaybackQuality,
        tappedAtMs: Long = monotonicNowMs(),
    ): PendingQualityChange {
        val incumbentQuality = qualityForMedia()
        automaticCandidateRevision += 1
        desiredQuality = quality
        retainedControlQuality = null
        retainedExecutionQuality = null
        return PendingQualityChange(++nextSequence, quality, tappedAtMs, incumbentQuality)
            .also { pendingQualityChange = it }
    }

    /** Complete a quality-change publication only if it still owns the intent. */
    @Synchronized
    fun retainQualityChange(
        pending: PendingQualityChange,
        controlSequence: Long?,
    ): Boolean {
        if (pendingQualityChange?.sequence != pending.sequence) return false
        if (desiredQuality != pending.quality) return false
        if (controlSequence != null && controlSequence > 0L) {
            controlSequenceFloor = maxOf(controlSequenceFloor ?: 0L, controlSequence)
        }
        return true
    }

    /** Settle only the exact failed request; the saved preference remains intact. */
    @Synchronized
    fun retainFailedQuality(pending: PendingQualityChange, incumbent: QualitySelection): Boolean {
        if (!retainQualityChange(pending, null)) return false
        retainedControlQuality = incumbent
        retainedExecutionQuality = pending.incumbentQuality
        pendingQualityChange = null
        return true
    }

    /** The change was honoured, or a newer one replaced it. */
    @Synchronized
    fun clearQualityChange(pending: PendingQualityChange) {
        if (pendingQualityChange?.sequence == pending.sequence) pendingQualityChange = null
    }

    @Synchronized
    fun setPlaybackRequested(requested: Boolean) {
        if (playbackRequested != requested) envelopeTransportRevision =
            (envelopeTransportRevision + 1).coerceAtMost(9_007_199_254_740_991L)
        playbackRequested = requested
    }

    @Synchronized
    fun beginSeek(
        targetMs: Long,
        originMs: Long,
        quality: PlaybackQuality = desiredQuality,
    ): PendingSeek {
        desiredQuality = quality
        lastAudioPositionMs = null
        return PendingSeek(
            ++nextSequence,
            targetMs.coerceAtLeast(0),
            originMs.coerceAtLeast(0),
            null,
        )
            .also { pendingSeek = it }
    }

    /**
     * Coalesce transport nudges against the newest optimistic destination,
     * not the player clock that remains at the old frame during the 100 ms
     * publication window.
     */
    @Synchronized
    fun beginRelativeSeek(
        deltaMs: Long,
        observedMs: Long,
        durationMs: Long,
        quality: PlaybackQuality = desiredQuality,
    ): PendingSeek {
        val ceiling = durationMs.takeIf { it > 0 } ?: Long.MAX_VALUE
        val base = pendingSeek?.targetMs ?: observedMs
        val target = if (deltaMs > 0 && base > Long.MAX_VALUE - deltaMs) {
            Long.MAX_VALUE
        } else if (deltaMs < 0 && base < Long.MIN_VALUE - deltaMs) {
            Long.MIN_VALUE
        } else {
            base + deltaMs
        }.coerceIn(0, ceiling)
        return beginSeek(target, observedMs, quality)
    }

    /** The media mutation for this generation has landed; departing frames do not count. */
    @Synchronized
    fun markExecuted(
        sequence: Long,
        observedAtMs: Long = monotonicNowMs(),
        playbackActive: Boolean = true,
        playbackRate: Double = 1.0,
    ): Boolean {
        val pending = pendingSeek ?: return false
        if (sequence != pending.sequence) return false
        lastAudioPositionMs = null
        audioObservedAtMs = observedAtMs
        audioActiveElapsedMs = 0
        audioMediaElapsedMs = 0.0
        audioWasActive = playbackActive
        audioRate = playbackRate.takeIf { it.isFinite() && it > 0 } ?: 0.0
        pendingSeek = pending.copy(frameFloor = presentedFrames)
        return true
    }

    @Synchronized
    fun isCurrent(sequence: Long): Boolean = pendingSeek?.sequence == sequence

    @Synchronized
    fun generation(): Long = nextSequence

    /** Stream changes inherit a pending seek or initial destination until output presents. */
    @Synchronized
    fun positionForPlaybackIntent(observedMs: Long, openingDestinationMs: Long? = null): Long =
        pendingSeek?.targetMs ?: openingDestinationMs ?: observedMs

    /** An in-place track change cannot acknowledge a seek it inherited. */
    @Synchronized
    fun needsSeekForInPlaceSelection(): Boolean = pendingSeek != null

    /** The current destination only becomes presentation-owned after mutation. */
    @Synchronized
    fun executedSequence(): Long? = pendingSeek
        ?.takeIf { it.frameFloor != null }
        ?.sequence

    /**
     * A later seek supersedes the old one. Only a new frame from the executed
     * generation, at the requested film position, may clear the destination.
     */
    @Synchronized
    fun presentedVideoFrame(positionMs: Long, sequence: Long? = pendingSeek?.sequence): Boolean {
        presentedFrames += 1
        val pending = pendingSeek ?: return false
        val frameFloor = pending.frameFloor ?: return false
        if (sequence != pending.sequence ||
            presentedFrames <= frameFloor ||
            abs(positionMs - pending.targetMs) > LANDING_TOLERANCE_MS
        ) {
            return false
        }
        pendingSeek = null
        controlSequenceFloor = null
        lastAudioPositionMs = null
        return true
    }

    /**
     * A remux can render its first frame just before the requested position.
     * Once that frame has been seen, the controller may prove that later video
     * output advanced through the target without relaxing the first-frame
     * landing window for other transports.
     */
    @Synchronized
    fun presentedVideoProgress(positionMs: Long, sequence: Long): Boolean {
        val pending = pendingSeek ?: return false
        val frameFloor = pending.frameFloor ?: return false
        if (sequence != pending.sequence || presentedFrames <= frameFloor ||
            positionMs < pending.targetMs
        ) return false
        pendingSeek = null
        controlSequenceFloor = null
        lastAudioPositionMs = null
        return true
    }

    /**
     * Audio-only equivalent: land at the target, then prove that the active
     * post-execution clock advances. Media3's `isPlaying` is only a state
     * predicate; a READY player can still freeze at the target.
     *
     * The second sample need not remain inside the 250 ms landing window. The
     * controller's shared monitor samples once a second, so requiring that
     * would make healthy audio-only playback impossible to settle.
     */
    @Synchronized
    fun presentedAudio(
        positionMs: Long,
        sequence: Long? = pendingSeek?.sequence,
        observedAtMs: Long = monotonicNowMs(),
        playbackActive: Boolean = true,
        playbackRate: Double = 1.0,
        presentationReady: Boolean = true,
    ): Boolean {
        val pending = pendingSeek ?: return false
        if (sequence != pending.sequence || pending.frameFloor == null) {
            return false
        }
        val elapsed = (observedAtMs - audioObservedAtMs).coerceAtLeast(0)
        audioObservedAtMs = maxOf(audioObservedAtMs, observedAtMs)
        if (audioWasActive) {
            val active = elapsed.coerceAtMost((AUDIO_PRESENTATION_DEADLINE_MS - audioActiveElapsedMs).coerceAtLeast(0))
            audioActiveElapsedMs += active
            audioMediaElapsedMs += active * audioRate
        }
        audioWasActive = playbackActive
        audioRate = playbackRate.takeIf { it.isFinite() && it > 0 } ?: 0.0
        if (!playbackActive || audioRate == 0.0 || !presentationReady) {
            lastAudioPositionMs = null
            return false
        }
        // The monitor can first observe healthy audio a second after it
        // starts. Admit only the target-relative distance that the active
        // monotonic clock could have traversed, capped at the presentation
        // deadline. Paused/buffering time never widens this interval.
        val delta = positionMs.toDouble() - pending.targetMs.toDouble()
        if (delta < -LANDING_TOLERANCE_MS ||
            delta > audioMediaElapsedMs + LANDING_TOLERANCE_MS
        ) return false
        val previous = lastAudioPositionMs
        if (previous == null) {
            lastAudioPositionMs = positionMs
            return false
        }
        if (positionMs <= previous) return false
        pendingSeek = null
        controlSequenceFloor = null
        lastAudioPositionMs = null
        return true
    }

    /**
     * An in-place track mutation leaves the already-presenting video output
     * attached. Once the exact mutation has executed, no replacement frame
     * generation exists to wait for.
     */
    @Synchronized
    fun presentedInPlace(sequence: Long): Boolean {
        val pending = pendingSeek ?: return false
        if (pending.sequence != sequence || pending.frameFloor == null) return false
        pendingSeek = null
        controlSequenceFloor = null
        lastAudioPositionMs = null
        return true
    }

    @Synchronized
    fun retainControlSequence(sequence: Long?) {
        if (sequence != null && sequence > 0L) {
            controlSequenceFloor = maxOf(controlSequenceFloor ?: 0L, sequence)
        }
    }

    /** Complete a replacement publication only if this exact command still owns it. */
    @Synchronized
    fun retainReplacementSequence(
        pending: PendingSeek,
        quality: PlaybackQuality,
        controlSequence: Long?,
    ): Boolean {
        if (pendingSeek?.sequence != pending.sequence || desiredQuality != quality) return false
        if (controlSequence != null && controlSequence > 0L) {
            controlSequenceFloor = maxOf(controlSequenceFloor ?: 0L, controlSequence)
        }
        return true
    }

    @Synchronized
    fun orderedControlSequence(current: Long?): Long? =
        listOfNotNull(current, controlSequenceFloor).maxOrNull()

    @Synchronized
    fun clear() {
        pendingSeek = null
        controlSequenceFloor = null
        lastAudioPositionMs = null
        targetPresentationDeadline.reset()
    }

    companion object {
        const val LANDING_TOLERANCE_MS = 250L
        const val AUDIO_PRESENTATION_DEADLINE_MS = 8_000L
    }
}

/** Immutable command recipe; native selections are distinct from encoded media. */
internal data class PlaybackMediaRecipe(
    val quality: PlaybackQuality,
    val mode: String,
    val requiresHls: Boolean = false,
    val audioIndex: Long?,
    val subtitleIndex: Long?,
    val subtitleDelivery: SubtitleDelivery,
    val audioOffsetMs: Long,
    val compatibilityTranscode: Boolean = false,
) {
    val desiredTransport: PlaybackMediaTransport
        get() = desiredPlaybackTransport(mode, requiresHls, subtitleDelivery)

    fun hasSameMedia(other: PlaybackMediaRecipe): Boolean =
        quality == other.quality && mode == other.mode && requiresHls == other.requiresHls &&
            audioIndex == other.audioIndex &&
            audioOffsetMs == other.audioOffsetMs && compatibilityTranscode == other.compatibilityTranscode &&
            mediaSubtitleDelivery == other.mediaSubtitleDelivery &&
            (subtitleDelivery != SubtitleDelivery.Burn || subtitleIndex == other.subtitleIndex)

    private val mediaSubtitleDelivery: SubtitleDelivery
        get() = if (subtitleDelivery == SubtitleDelivery.BitmapOverlay) SubtitleDelivery.Plan else subtitleDelivery
}

/** Only the captured recipe that actually attached can acknowledge a command. */
internal class PlaybackRecipeOwnership {
    data class Claim(val revision: Long, val recipe: PlaybackMediaRecipe)
    private var revision = 0L
    private var desired: Claim? = null
    var attached: Claim? = null
        private set
    var attachedTransport: PlaybackMediaTransport? = null
        private set
    private var appliedSelectionRevision: Long? = null

    fun request(recipe: PlaybackMediaRecipe): Claim {
        if (desired?.recipe != recipe) desired = Claim(++revision, recipe)
        return desired!!
    }

    fun attach(claim: Claim, transport: PlaybackMediaTransport = claim.recipe.desiredTransport) {
        attached = claim
        attachedTransport = transport
        appliedSelectionRevision = null
    }

    fun needsMediaReplacement(claim: Claim): Boolean =
        attached?.recipe?.hasSameMedia(claim.recipe) != true

    fun selectionApplied(claim: Claim): Boolean {
        if (claim != desired || needsMediaReplacement(claim)) return false
        attached = claim
        appliedSelectionRevision = claim.revision
        return true
    }

    fun canPresent(claim: Claim): Boolean =
        claim == desired && attached == claim && appliedSelectionRevision == claim.revision
}

/**
 * Publishes one controller-replacement intent, then proves that the command
 * still owns the destination and immutable quality after the suspension.
 */
internal suspend fun publishReplacementIntent(
    intent: PlaybackIntent,
    pending: PlaybackIntent.PendingSeek,
    quality: PlaybackQuality,
    isActive: () -> Boolean = { true },
    publish: suspend () -> Long?,
): Boolean {
    if (!isActive() || !intent.retainReplacementSequence(pending, quality, null)) return false
    val sequence = publish()
    return isActive() && intent.retainReplacementSequence(pending, quality, sequence)
}

/**
 * The same publication for a rung change that carries no destination.
 *
 * Separate from [publishReplacementIntent] because the ownership it proves is
 * different: there is no pending seek to still own, and the thing that must not
 * have changed across the suspension is the rung itself.
 */
internal suspend fun publishQualityChangeIntent(
    intent: PlaybackIntent,
    pending: PlaybackIntent.PendingQualityChange,
    isActive: () -> Boolean = { true },
    publish: suspend () -> Long?,
): Boolean {
    if (!isActive() || !intent.retainQualityChange(pending, null)) return false
    val sequence = publish()
    return isActive() && intent.retainQualityChange(pending, sequence)
}

/** Fences delayed control work to its session and the owning controller's lifetime. */
internal class PlaybackControlBootstrapFence {
    class Claim internal constructor(val sessionId: String, val generation: Long)

    private var generation = 0L
    private var released = false

    @Synchronized
    fun claim(sessionId: String): Claim = Claim(sessionId, ++generation)

    @Synchronized
    fun snapshot(sessionId: String): Claim = Claim(sessionId, generation)

    @Synchronized
    fun invalidate() {
        generation += 1
    }

    @Synchronized
    fun release() {
        released = true
        generation += 1
    }

    @Synchronized
    fun isActive(): Boolean = !released

    @Synchronized
    fun isCurrent(claim: Claim, currentSessionId: String?): Boolean =
        !released && claim.generation == generation && claim.sessionId == currentSessionId
}

/** A later transport/track command carries an outstanding plan change with it. */
internal class PlaybackPlanReplacement(private var activeQuality: PlaybackQuality) {
    private var reload: ((Long, PlaybackQuality) -> Unit)? = null
    private var publishedGeneration: Long? = null

    fun retain(callback: (Long, PlaybackQuality) -> Unit) {
        reload = callback
    }

    /** A retained source may present a new quality without replacing its plan. */
    fun presented(quality: PlaybackQuality) { activeQuality = quality }

    fun route(intent: PlaybackIntent, force: Boolean = false, retry: Boolean = false): Boolean {
        val pending = intent.pendingSeek ?: return false
        val desired = intent.qualityForMedia()
        if (!force && desired == activeQuality) return false
        val callback = reload ?: return false
        if (retry || publishedGeneration != pending.sequence) {
            publishedGeneration = pending.sequence
            callback(pending.targetMs, desired)
        }
        return true
    }

    fun release() {
        reload = null
    }
}

/** A copied progressive or HLS stream may begin at a preceding keyframe.
 * Keep first-frame, generation, selection and later-output evidence together
 * before allowing the film clock to prove arrival at the requested target. */
internal fun copyPrerollHasRenderedProgress(
    transport: PlaybackMediaTransport?,
    pending: PlaybackIntent.PendingSeek,
    firstFrame: Triple<Long, Long, Int>,
    foreground: Boolean,
    playing: Boolean,
    selectionReady: Boolean,
    renderedOutputCount: Int,
): Boolean =
    (transport == PlaybackMediaTransport.ProgressiveRemux || transport == PlaybackMediaTransport.HlsCopy) &&
        firstFrame.first == pending.sequence &&
        firstFrame.second in (pending.targetMs - 2_000L)..pending.targetMs &&
        foreground && playing && selectionReady && renderedOutputCount > firstFrame.third

/**
 * Deadline for a requested destination, independent of the departing clock.
 * One bounded recovery is allowed for each viewer command. Pause/background
 * time is excluded, and stale callbacks cannot reset the successor's clock.
 */
internal class PlaybackTargetDeadline(private val timeoutMs: Long = 8_000) {
    data class Event(val sequence: Long, val targetMs: Long, val terminal: Boolean)

    private var generation: Long? = null
    private var observedAtMs = 0L
    private var elapsedActiveMs = 0L
    private var wasActive = false
    private var recovered = false
    private var fired = false
    private var owner = 0L

    fun claimOwner(nowMs: Long): Long {
        suspendOwner(owner, nowMs)
        owner += 1
        fired = false
        return owner
    }

    fun suspendOwner(expectedOwner: Long, nowMs: Long) {
        if (owner != expectedOwner) return
        if (wasActive && !fired) {
            elapsedActiveMs += (nowMs - observedAtMs).coerceAtLeast(0)
                .coerceAtMost((timeoutMs - elapsedActiveMs).coerceAtLeast(0))
        }
        observedAtMs = maxOf(nowMs, observedAtMs)
        wasActive = false
    }

    fun sample(
        pending: PlaybackIntent.PendingSeek?,
        playbackRequested: Boolean,
        foreground: Boolean,
        nowMs: Long,
        expectedOwner: Long? = null,
    ): Event? {
        if (expectedOwner != null && expectedOwner != owner) return null
        if (pending == null) {
            reset()
            return null
        }
        val active = playbackRequested && foreground
        if (generation != pending.sequence) {
            generation = pending.sequence
            observedAtMs = nowMs
            elapsedActiveMs = 0
            wasActive = active
            recovered = false
            fired = false
            return null
        }
        val elapsed = (nowMs - observedAtMs).coerceAtLeast(0)
        observedAtMs = maxOf(observedAtMs, nowMs)
        if (wasActive && !fired) {
            elapsedActiveMs += elapsed.coerceAtMost((timeoutMs - elapsedActiveMs).coerceAtLeast(0))
        }
        wasActive = active
        if (!active || fired || elapsedActiveMs < timeoutMs) return null
        fired = true
        return Event(pending.sequence, pending.targetMs, terminal = recovered)
    }

    fun recover(event: Event, nowMs: Long, expectedOwner: Long? = null): Boolean {
        if (expectedOwner != null && expectedOwner != owner) return false
        if (generation != event.sequence || !fired || recovered || event.terminal) return false
        recovered = true
        fired = false
        elapsedActiveMs = 0
        observedAtMs = nowMs
        return true
    }

    /**
     * Starts the wait again without spending the one recovery. For a caller
     * that answers the deadline by opening something different (the same
     * media without tunnelling) and bounds that itself. A deadline that was
     * already terminal stays terminal the next time it fires.
     */
    fun restartWait(event: Event, nowMs: Long, expectedOwner: Long? = null): Boolean {
        if (expectedOwner != null && expectedOwner != owner) return false
        if (generation != event.sequence || !fired) return false
        fired = false
        elapsedActiveMs = 0
        observedAtMs = nowMs
        return true
    }

    fun nextSampleDelayMs(nowMs: Long): Long {
        if (generation == null || !wasActive || fired) return 1_000
        val elapsedSinceSample = (nowMs - observedAtMs).coerceAtLeast(0)
        return (timeoutMs - elapsedActiveMs - elapsedSinceSample).coerceIn(1, 1_000)
    }

    fun reset() {
        generation = null
        wasActive = false
        recovered = false
        fired = false
        elapsedActiveMs = 0
    }
}

/** The server's exact accepted commit, not a local picture swap or any 200 response. */
internal data class PreparedControlHandoff(
    val action: ControlAction,
    val standingSelection: ClientSelection,
    val candidateOwner: Long,
) {
    /**
     * Set once the successor's first frame is on screen and its COMMITTED
     * acknowledgement is owed. From then on the viewer is watching the
     * committed candidate: a session created before the receipt arrives (a
     * seek held behind the switch) must carry it, not [standingSelection],
     * which exists only for the predecessor reporter's own exchanges.
     */
    var framePresented: Boolean = false

    /** Whether this handoff owns [acknowledgement]'s action. */
    fun owns(acknowledgement: ActionAcknowledgement): Boolean = acknowledgement.actionId == action.actionId

    /** Adopt the committed effective selection into [intent]; true when the intent now names it. */
    fun adoptInto(intent: PlaybackIntent): Boolean = action.effectiveSelection?.let {
        intent.adoptCommittedAutomaticCandidate(it.candidateId, it.height, it.qualityAuto, candidateOwner)
    } ?: false

    val bootstrap: ControlBootstrap? get() = action.control?.takeIf {
        it.isValid && it.url == "/api/v1/hls/${action.sessionId}/control"
    }

    // The receipt carries the predecessor's effective selection, not the
    // successor's. Exact request identity is checked by the reporter before
    // this callback; the server consumes the bound commit with preparation:none.
    fun receiptAccepted(acknowledgement: ActionAcknowledgement, preparation: String?, responseAction: String,
        attachedSession: String?): Boolean =
        acknowledgement.isValid && acknowledgement.state == AcknowledgementState.COMMITTED &&
            acknowledgement.actionId == action.actionId &&
            acknowledgement.committedMediaOriginMs == action.mediaOriginMs && attachedSession == action.sessionId &&
            preparation == "none" && responseAction in setOf("none", "hold")

    fun accepted(acknowledgement: ActionAcknowledgement, preparation: String?, responseAction: String,
        attachedSession: String?): Boolean = bootstrap != null &&
        receiptAccepted(acknowledgement, preparation, responseAction, attachedSession)

}

/** Finite diagnostic vocabulary: never accepts key text, URLs, or remote payloads. */
internal enum class PlaybackExitOrigin(val wire: String) {
    Input("input"), BackHandler("back_handler"), RemoteNavigation("remote_navigation"),
    RemoteStop("remote_stop"), CloseControl("close_control"), SurfaceClose("surface_close"),
    SignIn("sign_in"), PlanFailure("plan_failure"), LoadingBack("loading_back"),
}

internal fun playbackExitDetail(origin: PlaybackExitOrigin, input: PlayerContractInput? = null,
    repeatCount: Int = 0): String =
    "origin=${origin.wire} input=${input?.contractName ?: "none"} repeat=${repeatCount.coerceIn(0, 9999)}"

/**
 * What was standing before an optional Auto target was published, so a failed
 * attempt is withdrawn to exactly that.
 *
 * Ownership of the wire is the intent's candidate revision plus the requested
 * id: while both are still this attempt's, nothing newer (a viewer quality
 * change, a committed route, another Auto request) exists to protect, so the
 * target is withdrawn even when the player, session or media epoch moved under
 * it. Withdrawing restores the standing selection: the named executing
 * candidate, or unnamed Auto when unnamed Auto was standing.
 */
internal class OptionalAutoAttempt private constructor(
    val requestedId: String,
    private val candidateOwner: Long,
    private val standing: QualitySelection.AutoCandidate?,
) {
    companion object {
        /**
         * Null when standing is not Auto, or names a candidate that is not the
         * one executing: an unknown execution must never be restored as
         * something it was not.
         */
        fun capture(
            intent: PlaybackIntent,
            activeCandidateId: String?,
            standing: QualitySelection,
            requestedId: String,
            requestedHeight: Int,
        ): OptionalAutoAttempt? {
            val restore = when (standing) {
                is QualitySelection.AutoCandidate -> standing.takeIf { it.candidateId == activeCandidateId }
                    ?: return null
                // Unnamed Auto restores to unnamed Auto, whatever the server
                // chose to execute under it.
                QualitySelection.Auto -> null
                else -> return null
            }
            val owner = intent.requestOptionalAutomaticCandidate(requestedId, requestedHeight) ?: return null
            return OptionalAutoAttempt(requestedId, owner, restore)
        }
    }

    /** Withdraw the target to what was standing; false when a newer intent owns the wire. */
    fun withdraw(intent: PlaybackIntent): Boolean =
        intent.restoreOptionalAutomaticCandidate(candidateOwner, requestedId, standing)
}
