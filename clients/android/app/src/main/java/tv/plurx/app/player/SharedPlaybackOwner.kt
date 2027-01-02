package tv.plurx.app.player

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import tv.plurx.app.data.SharedDeliveryAnswer
import tv.plurx.app.data.SharedDeliveryFailure
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonObject
import tv.plurx.app.data.SharedBoundSession
import tv.plurx.app.data.SharedControlChannel
import tv.plurx.app.data.SharedControlOutcome
import tv.plurx.app.data.SharedControlState
import tv.plurx.app.data.SharedDecisionClient
import tv.plurx.app.data.SharedPlaybackPlan
import tv.plurx.app.data.SharedPlaybackSubject
import tv.plurx.app.data.SharedProgressResult
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.SharedSelection
import tv.plurx.app.data.SharedStart
import tv.plurx.app.data.SharedStartedDirect
import tv.plurx.app.data.SharedStartedPlayback
import tv.plurx.app.data.sharedControlCapabilities
import tv.plurx.app.data.sharedPlaybackPlan
import tv.plurx.app.data.frozenControlSelection
import java.util.UUID

/** The renderer half of a Shared player. Only the owner below changes it. */
internal interface SharedRenderer {
    /** Replace the current media with a Shared HLS playlist (account-bearing transport). */
    fun attachHls(url: String, positionMs: Long, playWhenReady: Boolean, start: tv.plurx.app.data.HlsStart)
    /** Replace the current media with B's direct byte URL (no account headers). */
    fun attachDirect(url: String, positionMs: Long, playWhenReady: Boolean)
    fun seekTo(positionMs: Long)
    fun setPlaying(playing: Boolean)
    /** The pipeline on the surface. */
    fun latestTransfer(): AutoCompletedTransfer? = null
    fun snapshot(): SharedRendererSnapshot
    /** Release every pipeline this renderer holds. */
    fun release()

    // A prepared successor: a second pipeline, muted and without a surface
    // until the switch. Positions crossing this interface are always film
    // time; each renderer maps through its own attachment's explicit origin.

    /** Build the successor on [url] at [positionMs], parked (not playing). */
    fun prepareSuccessor(url: String, positionMs: Long, textEnabled: Boolean, start: tv.plurx.app.data.HlsStart)
    /** The successor's own readings, or null when there is none. */
    fun successorSnapshot(): SharedSuccessorSnapshot?
    /** Seek the parked successor to the rendezvous and leave it waiting there. */
    fun parkSuccessor(positionMs: Long)
    /** The successor takes the surface, the volume and the predecessor's
     * transport intent; the predecessor is paused and retained for rollback. */
    fun switchToSuccessor()
    /** Put the retained predecessor back on the surface and drop the successor. */
    fun restorePredecessor()
    /** The commit settled: the retained predecessor is no longer needed. */
    fun releasePredecessor()
    /** Drop a successor that was never switched to. */
    fun releaseSuccessor()
}

internal data class SharedRendererSnapshot(
    val positionMs: Long, val bufferedMs: Long, val durationMs: Long?,
    val playing: Boolean, val renderState: RenderState, val playbackRate: Double = 1.0,
    val framePresented: Boolean = false,
    val seekableFilmRangeMs: LongRange? = null,
)

internal data class SharedSuccessorSnapshot(
    /** Playable: `STATE_READY` with tracks published. */
    val ready: Boolean,
    val positionMs: Long,
    val bufferedMs: Long,
    /** The last park seek has landed, per the successor's own listener. */
    val seekLanded: Boolean,
    val failed: Boolean,
    /** Wall clock of a frame the successor actually rendered after the switch. */
    val firstFrameUnixMs: Long?,
)

/** Frame proof belongs to one renderer attachment, including prepared adoption. */
internal class SharedFrameEvidence {
    var generation: Long = 0; private set
    var presented: Boolean = false; private set
    fun attach(alreadyPresented: Boolean = false): Long {
        generation += 1
        presented = alreadyPresented
        return generation
    }
    fun accepts(attachment: Long): Boolean = attachment == generation
    fun frameRendered(attachment: Long) { if (accepts(attachment)) presented = true }
}

/**
 * One Shared playback, from the first Start to the last DELETE.
 *
 * Local input acts on the renderer immediately. The commands mutex orders
 * its reports with session replacements and prepared commits.
 *
 * A directed change (quality, audio, subtitle) is an ask on the current
 * session. Without [preparedHandoff] the channel declares no actions, B answers
 * `preparation: none`, and the owner makes a fresh Start at the sampled
 * position with the new selection, attaches it, and only then DELETEs the
 * predecessor (P0). With it, the channel declares `prepare_replacement` and
 * `shared_prepare_replacement` plus dual-player preparation, and B may stage
 * the successor itself: `staging` until it is published, then `offered` with a
 * `prepare` naming only B's successor session, playlist and control bootstrap.
 * The owner primes a second pipeline with the Local M6 pieces (the offer wait,
 * the ledger, the rendezvous), acknowledges on the predecessor's channel, and
 * after the commit is accepted moves control, status and Shared progress to the
 * successor. B retires the predecessor on that commit, so it is not DELETEd.
 * `none`, a failure or a refused commit takes the P0 reopen exactly once.
 *
 * Direct play has no control route; its renderer is local, and a byte URL B
 * retired after a long pause earns exactly one fresh direct Start per
 * attachment that reached its timeline.
 *
 * Owned work only: every coroutine here is a child of [job], which [stop]
 * cancels and joins before the renderer is released and the session ended.
 */
internal class SharedPlaybackOwner(
    parent: CoroutineScope,
    clientFactory: () -> SharedDecisionClient,
    private val renderer: SharedRenderer,
    private val preparedHandoff: Boolean = false,
    private val clock: () -> Long = { System.nanoTime() / 1_000_000 },
    /**
     * The sleep-inclusive clock (`SystemClock.elapsedRealtime`) a `prepare`'s
     * `expires_in_ms` is anchored on. Null stamps nothing, so no offer carries
     * a local deadline and the handoff behaves as it did before the field.
     */
    private val deadlineClock: (() -> Long)? = clock,
) {
    /** Captured at the first Start, under the login that opened the player. */
    private val client by lazy(LazyThreadSafetyMode.NONE, clientFactory)
    val failure = MutableStateFlow<String?>(null)
    val reconnecting = MutableStateFlow(false)
    // Retirement while playing needs a visible route to a fresh Start.
    // A viewer who was already paused still has the ordinary Play control.
    val retiredWhilePlaying = MutableStateFlow(false)
    val exhausted = MutableStateFlow(false)
    val revoked = MutableStateFlow(false)
    private val stopped get() = exhausted.value || revoked.value
    private val delivery = PlaybackDeliveryController(clock)
    private var controlWaiting = false
    private var mediaWaiting = false
    private var retryAtMs = 0L
    private var mediaRetryAtMs = 0L
    private var recoveryPending = false
    private var evaluated: AutoCompletedTransfer? = null
    private val intent by lazy(LazyThreadSafetyMode.NONE) {
        val first = requireNotNull(plan)
        PlaybackIntent(first.request.playback_id, first.selection.quality)
    }
    val starting = MutableStateFlow(false)
    val statusSummary = MutableStateFlow<String?>(null)
    val selection = MutableStateFlow<SharedSelection?>(null)
    val direct = MutableStateFlow(false)
    val captionReadBinding = MutableStateFlow<SharedCaptionReadBinding?>(null)

    private val job = SupervisorJob(parent.coroutineContext[Job])
    private val scope = CoroutineScope(parent.coroutineContext + job)
    private val commands = Mutex()
    private val cleanupScope = CoroutineScope(parent.coroutineContext + SupervisorJob())
    private var cleanup: Job? = null
    private var networkOperation: Job? = null
    val remoteStartAvailable: Boolean get() = !closing && plan == null && !commands.isLocked
    val remoteTransportAvailable: Boolean get() = !closing && !stopped && session != null && !sessionEnded && handoff?.settling != true && !commands.isLocked
    /** One identity per player, across reopens and handoffs: the same viewer continuing. */
    private val clientInstanceId = UUID.randomUUID().toString()
    private var plan: SharedPlaybackPlan? = null
    private var session: SharedBoundSession? = null
    private var channel: SharedControlChannel? = null
    private var sessionEnded = false
    // An explicit resume may cross an earlier retirement, never a new one
    // received while its decision or Start is in flight.
    private var retirementGeneration = 0L
    private var directRestartEarned = false
    private var closing = false

    private enum class Origin { VIEWER, REPLAY_RESTORE, STEP_DOWN }
    /** [viewer] is the choice to show, [next] the request sent to the Receiver. */
    private class Change(val origin: Origin, val viewer: SharedSelection, val next: SharedSelection)

    /**
     * The directed change B is preparing a successor for, from the ask to the
     * commit or the one reopen that replaces it. While it lives every exchange
     * on the predecessor carries its selection: an exchange carrying the old
     * ask would tell B the viewer left this one, and B withdraws the successor.
     */
    private class Handoff(val change: Change, val wait: PreparedOfferWait) {
        val next get() = change.next
        val automatic get() = change.origin == Origin.STEP_DOWN
        val ledger = PreparedReplacementLedger()
        // The ledger marks COMMITTED when we construct the acknowledgement.
        // The predecessor reply (and any replay) still belongs to settlement.
        val settling get() = ledger.isSwitched || ledger.phase == PreparationPhase.COMMITTED
        var step: PreparedOfferWait.Step = PreparedOfferWait.Step.KeepWaiting(PREPARED_OFFER_STAGING_CADENCE_MS)
        var offer: JsonObject? = null
        var result: SharedDecisionClient.Result? = null
        var successor: SharedStartedPlayback? = null
        var successorPlan: SharedPlaybackPlan? = null
        var preparedAtMs = 0L
        var hold: RendezvousHold? = null
        /** B answered `none` after the offer: the successor is withdrawn. */
        var withdrawn = false
        var replayAtMs: Long? = null
        var replays = 0
        val interrupted = CompletableDeferred<Unit>()
        val finished = CompletableDeferred<Unit>()
        var transportChanged = false
        var seekTargetMs: Long? = null
        var rollbackTargetMs: Long? = null
        var rollbackGeneration = 0L
    }
    private var handoff: Handoff? = null
    // The predecessor can be retired while the exposed successor still plays.
    private val exposedSuccessor get() = handoff?.takeIf { it.settling && !it.interrupted.isCompleted }
    private val deferredCommit get() = exposedSuccessor?.takeIf { it.replayAtMs != null }
    private class PendingChange(val selection: SharedSelection)
    private var pendingChange: PendingChange? = null
    private var selectionGeneration = 0L
    private var reopening: Change? = null

    // A retired binding can owe a complete change. The same 720p request
    // can stand for manual 720p or for Auto running on a lower rung.
    private var restoreOnResume: Change? = null
    private val retiredChange get() = restoreOnResume?.takeIf { sessionEnded }

    // Edits are whole selections, so inherit even an outstanding choice
    // whose replacement Start failed before the renderer could attach.
    val standingSelection: SharedSelection?
        get() = pendingChange?.selection ?: handoff?.change?.viewer ?: reopening?.viewer
            ?: retiredChange?.viewer ?: selection.value

    // A loan cannot be judged refused from the old binding while it waits
    // for the viewer to retry, or while a change is still outstanding.
    val settling: Boolean get() = sessionEnded || pendingChange != null || handoff != null || commands.isLocked

    val currentSession: SharedBoundSession? get() = session
    val currentPlan: SharedPlaybackPlan? get() = plan

    /** Viewer input retires a pending remote action. Reports take the fair commands mutex. */
    fun launch(block: suspend SharedPlaybackOwner.() -> Unit): Job {
        retireNetworkOperation()
        return scope.launch { if (!closing) runCatching { block() }.onFailure { report(it) } }
    }

    /** First Start, then the owned cadence. */
    fun begin(initial: SharedPlaybackPlan): Job = launch { start(initial); startCadence() }

    private fun report(error: Throwable) {
        if (error is kotlinx.coroutines.CancellationException) throw error
        if (!closing && !stopped) failure.value = error.message ?: "Shared playback failed"
    }

    suspend fun start(initial: SharedPlaybackPlan) = commands.withLock {
        check(plan == null && !closing)
        starting.value = true
        try { attach(initial, initial.subject.resumeMs, playWhenReady = true) } finally { starting.value = false }
    }

    /** Network work never queues behind physical preparation. Admission is rechecked
     * after every B response and immediately before the incumbent renderer changes. */
    suspend fun startRemote(initial: SharedPlaybackPlan, network: Boolean = true, permitted: () -> Boolean): tv.plurx.app.remote.RemoteOutcome {
        if (!remoteStartAvailable || !permitted() || !commands.tryLock()) return tv.plurx.app.remote.RemoteOutcome.Unavailable
        val operation = kotlinx.coroutines.currentCoroutineContext()[Job]
        if (network) networkOperation = operation
        starting.value = true
        try {
            if (!permitted() || closing) return tv.plurx.app.remote.RemoteOutcome.Unavailable
            attach(initial, initial.subject.resumeMs, true) { !closing && permitted() }
            startCadence()
            return tv.plurx.app.remote.RemoteOutcome.Applied
        } finally {
            starting.value = false
            if (networkOperation === operation) networkOperation = null
            commands.unlock()
        }
    }

    suspend fun setPlayingRemote(playing: Boolean, permitted: () -> Boolean): tv.plurx.app.remote.RemoteOutcome {
        if (!remoteTransportAvailable || !permitted() || !commands.tryLock()) return tv.plurx.app.remote.RemoteOutcome.Unavailable
        val operation = kotlinx.coroutines.currentCoroutineContext()[Job]
        networkOperation = operation
        try {
            if (!permitted() || closing) return tv.plurx.app.remote.RemoteOutcome.Unavailable
            val view = renderer.snapshot()
            applyPlaying(playing)
            val outcome = control(state(view).copy(demand = if (playing) PlaybackDemand.ACTIVE else PlaybackDemand.HOLD))
            if (!permitted() || closing) return tv.plurx.app.remote.RemoteOutcome.Unavailable
            if (outcome != null && outcome !is SharedControlOutcome.Accepted) return tv.plurx.app.remote.RemoteOutcome.Unavailable
            return tv.plurx.app.remote.RemoteOutcome.Applied
        } finally {
            if (networkOperation === operation) networkOperation = null
            commands.unlock()
        }
    }

    fun retireNetworkOperation() { networkOperation?.cancel() }

    /** Sample with Controller's clock. Never queue cadence behind a viewer command. */
    fun startCadence(intervalMs: Long = (session as? SharedStartedPlayback)?.start?.response?.control?.nextExchangeMs ?: 5_000L): Job {
        var next = clock() + intervalMs
        var tick = 0L
        return delivery.run(scope, { renderer.snapshot().framePresented }) {
            if (closing || stopped || !commands.tryLock()) return@run
            try {
                val now = clock()
                val due = now >= next
                if (due) next = now + intervalMs
                if (due) tick++
                sample(now, due, due && tick % 2 == 0L)
            } catch (error: Throwable) {
                if (error is kotlinx.coroutines.CancellationException) throw error
            } finally { commands.unlock() }
        }
    }

    suspend fun tickNow(progress: Boolean) = commands.withLock { sample(clock(), true, progress) }

    private suspend fun sample(now: Long, due: Boolean, progress: Boolean) {
        val current = session ?: return
        if (stopped || (sessionEnded && deferredCommit == null)) return
        val view = renderer.snapshot()
        intent.executedSequence()?.let { intent.presentedVideoProgress(view.positionMs, it) }
        val stall = delivery.stalled(view.playing, view.renderState == RenderState.ENDED, view.framePresented, view.positionMs, now)
        if (stall != null || (recoveryPending && due)) {
            if (view.playing) {
                // A transient load can defer a stagnant clock only once.
                // Repeated Retry-After answers never renew the local budget.
                val waiting = now < maxOf(retryAtMs, mediaRetryAtMs)
                if (waiting && stall?.controlMayDefer == true && delivery.tracker.defer(now)) return
                recoverDelivery()
                return
            }
        }
        // The exposed clock still owns its local stall deadline. Never send
        // a cadence exchange over the predecessor's immutable commit.
        if (handoff?.settling == true || (recoveryPending && view.playing)) return
        if (current is SharedStartedPlayback && view.playing && view.bufferedMs > view.positionMs &&
            preparedHandoff && handoff == null && !sessionEnded && !reconnecting.value &&
            selection.value?.quality == PlaybackQuality.Auto) {
            val transfer = renderer.latestTransfer()
            if (transfer != null && transfer !== evaluated) {
                evaluated = transfer
                val next = sharedStepDown(requireNotNull(plan), current, transfer, now, view.playbackRate)
                if (next != null) {
                    stage(requireNotNull(plan).selection.copy(quality = next), Origin.STEP_DOWN)
                    return
                }
            }
        }
        if ((!due && !controlWaiting) || now < retryAtMs) return
        val plan = plan ?: return
        exchange(state(view))
        if (!progress || stopped || sessionEnded || reconnecting.value) return
        if (view.framePresented) runCatching { client.orderedProgress(current, plan.subject.watchSequence, view.positionMs.coerceAtLeast(0), durationOf(current, view)) }
        if (current is SharedStartedPlayback && !sessionEnded) {
            val status = try { client.status(current) } catch (error: SharedDeliveryFailure) {
                answer(error.answer)
                return
            } catch (error: Exception) {
                if (error is kotlinx.coroutines.CancellationException) throw error
                // A stale or malformed informational response cannot replace
                // the retained session's binding or interrupt the picture.
                return
            }
            if (status.sessionId == session?.sessionId) statusSummary.value = status.summary
        }
    }

    /** The commit owns the predecessor's last request until it settles.
     * Wait outside the mutex so cadence and local transport can still run. */
    private suspend fun afterSettlement(block: suspend () -> Unit) {
        while (true) {
            val finished = commands.withLock {
                if (closing) return
                val pending = handoff?.takeIf { it.settling }
                if (pending == null) {
                    block()
                    return
                }
                pending.finished
            }
            finished.await()
        }
    }

    /** Apply supported local transport before waiting for any in-flight network work. */
    suspend fun seek(targetMs: Long) {
        if (stopped || closing || session == null) return
        val target = targetMs.coerceAtLeast(0)
        val settling = exposedSuccessor
        val original = settling?.successor ?: session
        val view = renderer.snapshot()
        val hls = (original as? SharedStartedPlayback)?.start?.response
        val local = (!sessionEnded || settling != null) && (hls == null || sharedFilmLocalVod(hls) || view.seekableFilmRangeMs?.contains(target) == true)
        val turn = intent.beginSeek(target, view.positionMs).sequence
        delivery.guard.viewerSeek {
            if (local) {
                renderer.seekTo(target)
                intent.markExecuted(turn)
            }
        }
        if (local && settling != null) {
            settling.seekTargetMs = target
            settling.transportChanged = true
            return
        }
        commands.withLock {
            if (closing || stopped || turn != intent.generation()) return@withLock
            val playing = renderer.snapshot().playing
            deferredCommit?.let {
                // A destination outside the exposed window cannot wait for
                // the Receiver's permission to resend the old acknowledgement.
                settleUnknown(it, requireNotNull(it.successor), positionMs = target)
                return@withLock
            }
            handoff?.let { live ->
                abandon(live, failed = false)
                if (!live.automatic) {
                    reopen(live.next, target, playing, allowDirect = false, decided = live.result, change = live.change)
                    return@withLock
                }
            }
            if (!local || session !== original || sessionEnded) {
                resumeAt(target, playing)
                return@withLock
            }
            when (val result = control(state(view).copy(renderState = RenderState.SEEKING, seekTargetMs = target))) {
                is SharedControlOutcome.Ended -> if (!stopped && turn == intent.generation())
                    resumeAt(target, renderer.snapshot().playing)
                is SharedControlOutcome.Refused -> refused(result)
                else -> Unit
            }
        }
    }

    /** A finite range ending before the title is not a watched completion. */
    suspend fun rangeEnded(currentAttachment: () -> Boolean) = commands.withLock {
        // A restore or switch ahead of this callback can retire the binding
        // or replace the item, even on the very same ExoPlayer.
        if (stopped || closing || !currentAttachment()) return@withLock
        deferredCommit?.let {
            settleUnknown(it, requireNotNull(it.successor))
            return@withLock
        }
        if (sessionEnded) return@withLock
        val view = renderer.snapshot()
        reopen(requireNotNull(plan).selection, view.positionMs, view.playing, allowDirect = false)
    }

    suspend fun retry() {
        if (closing || session == null) return
        // Issue transport intent before queuing. A later pause must win
        // even when this Retry is waiting behind a previous Start.
        val requestedAt = retirementGeneration
        intent.setPlaybackRequested(true)
        afterSettlement {
            if (closing || (revoked.value && requestedAt != retirementGeneration)) return@afterSettlement
            handoff = null
            delivery.guard.invalidateForUserAction()
            resumeAt(renderer.snapshot().positionMs, intent.playbackRequested, explicitRetry = true)
        }
    }

    private fun applyPlaying(playing: Boolean) {
        delivery.guard.setPlaybackRequested(intent, playing) {
            if (!it || !sessionEnded || exposedSuccessor != null) renderer.setPlaying(it)
        }
    }

    suspend fun setPlaying(playing: Boolean) {
        if (closing || stopped || session == null) return
        applyPlaying(playing)
        exposedSuccessor?.let {
            it.transportChanged = true
            return
        }
        val turn = delivery.guard.observeStall().transport
        afterSettlement {
            if (closing || stopped || turn != delivery.guard.observeStall().transport) return@afterSettlement
            val view = renderer.snapshot()
            val demand = if (playing) PlaybackDemand.ACTIVE else PlaybackDemand.HOLD
            when (val outcome = control(state(view).copy(demand = demand))) {
                is SharedControlOutcome.Ended -> if (playing && !stopped && turn == delivery.guard.observeStall().transport)
                    resumeAt(view.positionMs, true, live = handoff)
                is SharedControlOutcome.Refused -> refused(outcome)
                else -> Unit
            }
        }
    }

    suspend fun change(requested: SharedSelection) {
        selectionGeneration++
        val pending = PendingChange(requested)
        pendingChange = pending
        try {
            commands.withLock {
                if (closing || stopped || pendingChange !== pending) return@withLock
                delivery.guard.invalidateForUserAction()
                stage(requested, Origin.VIEWER)
            }
        } finally {
            if (pendingChange === pending) pendingChange = null
        }
    }

    /** Replay cleanup is not viewer input. Read the other tracks under the
     * lock, after any earlier borrow, refusal or retirement has settled. */
    fun restoreSubtitle(subtitle: Int?): Job {
        val generation = selectionGeneration
        return scope.launch {
            runCatching {
                afterSettlement {
                    // A whole viewer selection made during settlement already
                    // carries the wanted subtitle, including a new replay loan.
                    if (closing || stopped || generation != selectionGeneration) return@afterSettlement
                    val from = handoff?.change?.viewer ?: retiredChange?.viewer ?: selection.value ?: return@afterSettlement
                    stage(from.copy(subtitle = subtitle), Origin.REPLAY_RESTORE)
                }
            }.onFailure { report(it) }
        }
    }

    private suspend fun stage(requested: SharedSelection, origin: Origin) {
        val current = requireNotNull(plan)
        val burn = requested.subtitle?.let { index ->
            current.decision.presentation.subtitles.firstOrNull { it.index == index.toLong() }?.isNativeHls == false
        } ?: false
        // The viewer stays on Auto while the wire carries a specific lower
        // rung. A track edit restages that rung, without making it manual.
        val viewer = requested.copy(burn = burn,
            quality = if (origin == Origin.STEP_DOWN) PlaybackQuality.Auto else requested.quality)
        val standing = handoff?.change ?: retiredChange
        val lower = if (standing != null) standing.next.quality.takeIf { standing.viewer.quality == PlaybackQuality.Auto }
            else current.selection.quality.takeIf { selection.value?.quality == PlaybackQuality.Auto }
        val next = if (origin != Origin.STEP_DOWN && viewer.quality == PlaybackQuality.Auto && lower != null)
            viewer.copy(quality = lower) else requested.copy(burn = burn)
        val change = Change(origin, viewer, next)
        val restoring = origin == Origin.REPLAY_RESTORE
        if (restoring) {
            restoreOnResume = change
            if (sessionEnded) return
        } else if (origin == Origin.VIEWER) {
            deferredCommit?.let {
                settleUnknown(it, requireNotNull(it.successor), change = change)
                return
            }
            restoreOnResume = null
        }
        // A newer ask supersedes an unfinished one, which owes B its abort.
        handoff?.let { abandon(it, failed = false) }
        if (stopped || (restoring && sessionEnded)) return
        if (!sessionEnded && next == current.selection && viewer == selection.value) return
        val view = renderer.snapshot()
        val control = channel
        if (control == null || sessionEnded) {
            reopen(next, view.positionMs, view.playing, allowDirect = false, change = change)
            return
        }
        val live = if (preparedHandoff) Handoff(change,
            PreparedOfferWait(clock(), control.sequence + 1, noneOnTheAskDeclines = true)) else null
        handoff = live
        // The ask itself: the new selection, raw, on the current session.
        val outcome = exchange(state(view), selection = next.controlSelection())
        if (restoring && (sessionEnded || stopped)) {
            handoff = null
            return
        }
        when (outcome) {
            is SharedControlOutcome.Accepted -> when {
                // P0: B carries no successor for this client, so it answers
                // every evaluated preparation as `none`; absence is an older
                // relay saying the same thing. Nothing is being built: reopen.
                live == null ->
                    if (outcome.preparation == null || outcome.preparation == PREPARATION_NONE)
                        reopen(next, view.positionMs, view.playing, allowDirect = false, change = change)
                    else failure.value = "This shared playback change is not available."
                live.step is PreparedOfferWait.Step.Reopen -> fallBack(live)
                else -> scope.launch { drive(live) }
            }
            is SharedControlOutcome.Ended -> {
                handoff = null
                if (!stopped && origin == Origin.VIEWER) reopen(next, view.positionMs, view.playing, allowDirect = false, change = change)
            }
            else -> { handoff = null; if (outcome != null) refused(outcome) }
        }
    }

    /**
     * The handoff from the ask to its settlement. Owned work, and never inside
     * [commands] while it waits: each step takes the lock for what it does, so
     * a seek or a pause still reaches B while a successor primes. The switch
     * and the commit are one locked step, because nothing may run between a
     * successor taking the surface and B being told.
     */
    private suspend fun drive(h: Handoff) {
        try {
            while (true) {
                when (val step = h.step) {
                    is PreparedOfferWait.Step.Offered -> break
                    is PreparedOfferWait.Step.Reopen -> { commands.withLock { if (handoff === h) fallBack(h) }; return }
                    is PreparedOfferWait.Step.KeepWaiting -> {
                        delay(step.nextExchangeMs)
                        commands.withLock {
                            if (handoff !== h) return
                            // A cadence exchange may have carried the offer meanwhile.
                            if (h.step !is PreparedOfferWait.Step.KeepWaiting) return@withLock
                            val bound = h.wait.observe(null, clock())
                            if (bound is PreparedOfferWait.Step.Reopen) h.step = bound
                            else when (val outcome = exchange(state(renderer.snapshot()))) {
                                is SharedControlOutcome.Ended -> h.step = PreparedOfferWait.Step.Reopen("ended")
                                is SharedControlOutcome.Refused -> { handoff = null; refused(outcome); return }
                                else -> Unit
                            }
                        }
                    }
                }
            }
            commands.withLock { if (handoff === h) beginSuccessor(h) }
            while (handoff === h) {
                val replayAt = h.replayAtMs
                if (replayAt == null) {
                    delay(RENDEZVOUS_READY_POLL_MS)
                    commands.withLock { if (handoff === h) primeStep(h) }
                } else {
                    // Revocation and media retirement wake even a u32-max wait.
                    val remaining = replayAt - clock()
                    if (remaining > 0) withTimeoutOrNull(remaining) { h.interrupted.await() }
                    commands.withLock {
                        if (handoff !== h || closing) return
                        if (h.interrupted.isCompleted || stopped) settleCommit(h, null)
                        else if (clock() >= replayAt) settleCommit(h, requireNotNull(channel).replayLast())
                    }
                }
            }
        } catch (error: Throwable) {
            if (error is kotlinx.coroutines.CancellationException) throw error
            if (!h.automatic && !stopped) report(error)
            // A step failed outright (a transport refusal, a Start that could
            // not be read). The change is still the viewer's: settle what the
            // handoff owes and take its one reopen.
            try { commands.withLock { if (handoff === h) recover(h) } } catch (again: Throwable) {
                if (again is kotlinx.coroutines.CancellationException) throw again
                report(again)
            }
        } finally {
            h.finished.complete(Unit)
        }
    }

    private suspend fun recover(h: Handoff) {
        val successor = h.successor
        if (h.settling && successor != null) settleUnknown(h, successor)
        else { abandon(h, failed = true); fallBack(h) }
    }

    /**
     * Nothing is known about the commit: B may have moved to the successor or
     * may still be on the predecessor. A fresh Start with the viewer's
     * selection supersedes both by playback id, and the successor is ended
     * explicitly so neither outcome leaves a session behind.
     */
    private suspend fun settleUnknown(
        h: Handoff,
        successor: SharedStartedPlayback,
        positionMs: Long = intent.positionForPlaybackIntent(renderer.snapshot().positionMs),
        change: Change = h.change,
        recovery: Boolean = false,
    ) {
        // Detach the replay under the command lock before suspending. Its
        // driver wakes, observes that it no longer owns the channel and exits.
        val predecessor = session
        h.interrupted.complete(Unit)
        handoff = null
        renderer.releasePredecessor()
        try {
            if (closing || stopped) return
            if (sessionEnded) {
                retireBinding()
                return
            }
            val decision = h.result.takeIf { change === h.change }
            if (recovery) {
                recoverWithBudget(successor, change, decision, positionMs)
            } else {
                reopen(change.next, positionMs, intent.playbackRequested, allowDirect = false,
                    decided = decision, change = change, requireLive = true)
            }
        } catch (error: Exception) {
            // The range listener enters directly, outside the viewer command
            // wrapper. A failed Start must settle here too.
            if (error is kotlinx.coroutines.CancellationException) throw error
            if (!sessionEnded) report(error)
        } finally {
            // Neither predecessor nor successor is safe to keep using if the
            // replacement failed. Leave a route to an explicit, authorized retry.
            if (!closing && session === predecessor && !revoked.value) {
                restoreOnResume = change
                if (exhausted.value) sessionEnded = true
                else if (!sessionEnded) retireBinding()
            }
            kotlinx.coroutines.withContext(kotlinx.coroutines.NonCancellable) { runCatching { client.end(successor) } }
        }
    }

    /** The offer arrived: bind B's successor and prime a second pipeline on it. */
    private suspend fun beginSuccessor(h: Handoff) {
        val offered = h.step as PreparedOfferWait.Step.Offered
        val current = session as? SharedStartedPlayback
        val offer = h.ledger.offer(offered.action, offered.requestSentAtMs)
        if (offer !is PreparationOffer.Start || current == null) { fallBack(h); return }
        // An offer whose budget is already spent builds nothing: `failed`, and
        // the change takes its one reopen, as any other unprimable offer does.
        if (deadlinePassed(h)) { acknowledge(h.ledger.failed()); fallBack(h); return }
        val view = renderer.snapshot()
        try {
            val plan = successorPlan(h, view.positionMs)
            // Building the plan can suspend on a new decision: fetch nothing
            // if the budget ran out meanwhile.
            check(!stopped && handoff === h && !deadlinePassed(h)) { "the preparation expired while its plan was decided" }
            val successor = SharedStart.successor(requireNotNull(h.offer), current, plan.request)
            h.successorPlan = plan; h.successor = successor; h.preparedAtMs = clock()
            renderer.prepareSuccessor(client.playlistUrl(successor), view.positionMs, h.next.subtitle != null && !h.next.burn, successor.start.response)
        } catch (error: Exception) {
            if (error is kotlinx.coroutines.CancellationException) throw error
            // An offer this client cannot bind, or a device that cannot stand
            // up a second pipeline: `failed`, and the viewer's change is still
            // owed through the ordinary reopen.
            if (h.successor != null) renderer.releaseSuccessor()
            h.successor = null
            acknowledge(h.ledger.failed())
            fallBack(h)
        }
    }

    /** One look at the successor: readiness, the park, the rendezvous. */
    private suspend fun primeStep(h: Handoff) {
        val ready = renderer.successorSnapshot()
        if (ready == null || ready.failed || h.withdrawn || sessionEnded || (h.ledger.deadlineMs == null && clock() - h.preparedAtMs > PREPARED_READINESS_BOUND_MS) ||
            deadlinePassed(h)) {
            abandon(h, failed = true); fallBack(h); return
        }
        if (!ready.ready) return
        h.ledger.metadataReady()?.let { acknowledge(it) }
        // That exchange suspended, and its answer may have tightened the
        // deadline or withdrawn the offer: park nothing for it.
        if (h.withdrawn || sessionEnded || deadlinePassed(h)) { abandon(h, failed = true); fallBack(h); return }
        val hold = h.hold ?: RendezvousHold().also { created ->
            h.hold = created
            renderer.parkSuccessor(created.park(clock(), renderer.snapshot().positionMs).rendezvousFilmMs)
            return
        }
        val target = hold.rendezvousFilmMs ?: return
        if (preparedSeekReady(!h.withdrawn && !sessionEnded, ready.seekLanded, ready.ready, ready.positionMs, target))
            hold.seekReady(clock())
        if (!hold.isReady) {
            if (!ready.seekLanded || !successorIsBuffered(ready.bufferedMs, target)) return
            hold.ready(clock())
            acknowledge(h.ledger.bufferReady(ready.bufferedMs))
            return
        }
        val view = renderer.snapshot()
        when (val step = hold.fire(clock(), view.positionMs, ready.positionMs, hold.isReady, if (view.playing) view.playbackRate else 0.0)) {
            // The last reversible point: the acknowledgements above may have
            // suspended, and once the switch is recorded the deadline no longer
            // applies.
            is RendezvousHold.Step.Commit -> if (deadlinePassed(h)) { abandon(h, failed = true); fallBack(h) } else switchAndSettle(h)
            is RendezvousHold.Step.Wait -> Unit
            is RendezvousHold.Step.Repark -> renderer.parkSuccessor(step.park.rendezvousFilmMs)
            is RendezvousHold.Step.Abandon -> { abandon(h, failed = true); fallBack(h) }
        }
    }

    /**
     * The successor takes the surface, proves a frame, and the commit goes to
     * B on the predecessor's channel. Accepted: control, status and progress
     * move to the successor's B session. Refused: the predecessor is put back
     * and the change takes its reopen. No answer at all after the same bytes
     * were asked again: nothing is known about the commit, so the change takes
     * a reopen that supersedes both sessions.
     */
    private suspend fun switchAndSettle(h: Handoff) {
        renderer.switchToSuccessor()
        delivery.tracker.reset()
        h.ledger.switched()
        val since = clock()
        var frame = renderer.successorSnapshot()?.firstFrameUnixMs
        while (frame == null && clock() - since <= PREPARED_COMMIT_FRAME_BOUND_MS) {
            delay(COMMIT_FRAME_POLL_MS)
            frame = renderer.successorSnapshot()?.firstFrameUnixMs
        }
        if (frame == null) {
            // Never invent a frame: settle `failed` and put the working
            // predecessor back before the change takes its reopen.
            val owed = h.ledger.failedAfterSwitch()
            restorePredecessor(h)
            acknowledge(owed)
            fallBack(h); return
        }
        val commit = requireNotNull(h.ledger.committed(frame))
        settleCommit(h, exchange(state(renderer.snapshot()), commit))
    }

    private suspend fun settleCommit(h: Handoff, outcome: SharedControlOutcome?) {
        val successor = requireNotNull(h.successor)
        if (outcome is SharedControlOutcome.Ended) sessionEnded = true
        if (stopped || h.interrupted.isCompleted) {
            renderer.releasePredecessor()
            handoff = null
            runCatching { client.end(successor) }
            return
        }
        if ((outcome is SharedControlOutcome.Unavailable || outcome is SharedControlOutcome.Ended) &&
            h.replays < COMMIT_REPLAYS) {
            h.replays++
            h.replayAtMs = maxOf(retryAtMs, clock() + PREPARED_OFFER_STAGING_CADENCE_MS)
            return
        }
        when (outcome) {
            is SharedControlOutcome.Accepted -> {
                handoff = null
                val next = requireNotNull(h.successorPlan)
                commit(next, successor, SharedControlChannel(client, successor, clientInstanceId,
                    sharedControlCapabilities(next.caps, true), prepared = true, onAnswer = ::answer), h.change.viewer)
                renderer.releasePredecessor()
                // A local pause or seek during the wait belongs on the new
                // channel, never in a rewrite of the predecessor's commit.
                if (h.transportChanged) {
                    val current = state(renderer.snapshot())
                    control(h.seekTargetMs?.let { current.copy(renderState = RenderState.SEEKING, seekTargetMs = it) } ?: current)
                }
                // No DELETE: B superseded the predecessor on this commit and
                // its retirement owner sends the Source its End.
            }
            is SharedControlOutcome.Refused -> {
                restorePredecessor(h)
                if (sessionEnded && h.change.origin == Origin.REPLAY_RESTORE) retireBinding()
                fallBack(h)
            }
            else -> settleUnknown(h, successor)
        }
    }

    /**
     * The server's staging deadline, less the commit reserve, has passed while
     * this handoff is still reversible. Always false once switched: exposure
     * and settlement are never withdrawn on the deadline.
     */
    private fun deadlinePassed(h: Handoff): Boolean {
        val now = deadlineClock ?: return false
        return h.ledger.reversibleDeadlinePassed(now())
    }

    /** Drop an unswitched preparation and owe B its terminal acknowledgement. */
    private suspend fun abandon(h: Handoff, failed: Boolean) {
        if (h.settling) return
        val owed = if (failed) h.ledger.failed() else h.ledger.aborted()
        if (h.successor != null) renderer.releaseSuccessor()
        h.successor = null
        acknowledge(owed)
        if (!failed && handoff === h) handoff = null
    }

    /** The predecessor has been parked since the switch. A seek on the
     * successor may already have presented, clearing PlaybackIntent's target. */
    private fun restorePredecessor(h: Handoff) {
        val position = if (h.seekTargetMs != null || h.replayAtMs != null)
            intent.positionForPlaybackIntent(renderer.snapshot().positionMs) else null
        renderer.restorePredecessor()
        if (position == null || stopped || sessionEnded) return
        val previous = (session as? SharedStartedPlayback)?.start?.response
        val local = previous == null || sharedFilmLocalVod(previous) ||
            renderer.snapshot().seekableFilmRangeMs?.contains(position) == true
        if (local) renderer.seekTo(position)
        // Media3 may not yet reflect the seek. The fallback needs the captured
        // film position unless another viewer seek supersedes it during ACK.
        if (!local || !h.automatic) {
            h.rollbackTargetMs = position
            h.rollbackGeneration = intent.generation()
        }
    }

    /** The change's one ordinary reopen: a fresh Start with the new selection. */
    private suspend fun fallBack(h: Handoff) {
        if (handoff === h) handoff = null
        if (stopped || sessionEnded) return
        val view = renderer.snapshot()
        val rollback = h.rollbackTargetMs?.takeIf { h.rollbackGeneration == intent.generation() }
        val position = intent.positionForPlaybackIntent(rollback ?: view.positionMs)
        if (h.automatic) {
            // A withdrawn Auto change normally stays on the incumbent.
            if (rollback != null) resumeAt(position, view.playing)
            return
        }
        reopen(h.next, position, view.playing, allowDirect = false, decided = h.result, change = h.change)
    }

    /** The plan the successor stands for, decided as the P0 reopen would decide it. */
    private suspend fun successorPlan(h: Handoff, positionMs: Long): SharedPlaybackPlan {
        val current = requireNotNull(plan)
        val result = h.result ?: client.redecide(current.subject.context, current.caps, h.next.decisionQuery()).also { h.result = it }
        val subject = SharedPlaybackSubject(current.subject.context, current.subject.title, positionMs.coerceAtLeast(0), current.subject.watchSequence)
        // B projects the frozen original request, not this fresh decision's
        // plan flags. Retain its caps/HDR request and replace exactly the ask.
        val request = current.request.copy(
            request_id = UUID.randomUUID().toString(), start = subject.resumeMs.toDouble() / 1000,
            quality_auto = h.next.quality == PlaybackQuality.Auto, height = h.next.quality.rungHeight,
            copy = when { h.next.burn -> false; h.next.quality == PlaybackQuality.Auto -> null; else -> h.next.quality == PlaybackQuality.Original },
            audio = h.next.audio, native_subtitles = h.next.subtitle?.takeUnless { h.next.burn }?.let { true },
            subtitle = h.next.subtitle?.takeUnless { h.next.burn }, subtitle_burn = h.next.subtitle?.takeIf { h.next.burn },
            intent = null, previous_session_id = null, control_sequence = null, reopen_reason = null,
        )
        return SharedPlaybackPlan(subject, result.decision, current.caps, request, adopted = true)
    }

    /** Send an acknowledgement now, on the predecessor's channel. */
    private suspend fun acknowledge(acknowledgement: ActionAcknowledgement?) {
        acknowledgement ?: return
        exchange(state(renderer.snapshot()), acknowledgement)
    }

    private fun answer(reply: SharedDeliveryAnswer) {
        // Retry can cross an existing stop. A new denial from the current
        // attachment, decision or Start must still invalidate that attempt,
        // even if the previous stop was itself a denial.
        if (closing || (stopped && !reply.terminal)) return
        if (reply.retired) {
            // This is the predecessor's control reply. The successor may
            // already own the film. Let settlement replay the same commit.
            if (handoff?.settling != true) retireBinding()
            return
        }
        if (reply.terminal) {
            retirementGeneration++
            handoff?.interrupted?.complete(Unit)
            revoked.value = true
            sessionEnded = true
            handoff?.takeUnless { it.settling }?.let {
                if (it.successor != null) renderer.releaseSuccessor()
                handoff = null
            }
            renderer.setPlaying(false)
            failure.value = "This shared playback has ended."
        }
        if (reply.reconnecting) {
            retryAtMs = clock() + (reply.retryAfterMs ?: 500L)
            controlWaiting = true
        } else if (reply.status == 200) {
            retryAtMs = 0
            controlWaiting = false
        }
        reconnecting.value = !stopped && (controlWaiting || mediaWaiting)
    }

    /** Stop consuming the retired binding. A later Play or seek can ask
     * for a newly authorized Start, but a late decoder failure cannot. */
    private fun retireBinding() {
        retirementGeneration++
        handoff?.interrupted?.complete(Unit)
        sessionEnded = true
        // The retired binding cannot finish a reversible replay restore.
        // Keep the subtitle for Play/Try again, not the dead preparation.
        handoff?.takeIf { it.change.origin == Origin.REPLAY_RESTORE && !it.settling }?.let {
            if (it.successor != null) renderer.releaseSuccessor()
            handoff = null
        }
        controlWaiting = false; mediaWaiting = false
        recoveryPending = false; reconnecting.value = false
        renderer.setPlaying(false)
        if (intent.playbackRequested) {
            retiredWhilePlaying.value = true
            failure.value = "Shared playback stopped responding."
        }
    }

    fun mediaAnswer(reply: SharedDeliveryAnswer) {
        if (reply.terminal) { answer(reply); return }
        if (closing || stopped) return
        if (reply.retired) { retireBinding(); return }
        if (reply.reconnecting) {
            mediaWaiting = true
            mediaRetryAtMs = clock() + (reply.retryAfterMs ?: 500L)
        } else if (reply.status == 200) {
            mediaWaiting = false
            mediaRetryAtMs = 0L
        }
        reconnecting.value = controlWaiting || mediaWaiting
    }

    private fun markExhausted() {
        exhausted.value = true
        renderer.setPlaying(false)
        reconnecting.value = false
        failure.value = "Shared playback stopped responding."
    }

    private suspend fun recoverDelivery() {
        val current = session ?: return
        if (closing || stopped) return
        deferredCommit?.let {
            settleUnknown(it, requireNotNull(it.successor), recovery = true)
            return
        }
        if (sessionEnded) return
        handoff?.let { abandon(it, failed = false) }
        recoverWithBudget(current, null, null, intent.positionForPlaybackIntent(renderer.snapshot().positionMs))
    }

    private suspend fun recoverWithBudget(
        current: SharedBoundSession, change: Change?, decision: SharedDecisionClient.Result?, positionMs: Long,
    ) {
        if (!delivery.admitReopen(::markExhausted)) return
        if (stopped || closing || sessionEnded) return
        val view = renderer.snapshot()
        val previousHeight = (current as? SharedStartedPlayback)?.start?.response?.height
        val viewerAction = delivery.budget.userActionSequence
        delivery.guard.invalidateForPlaybackAttempt()
        try {
            reopen(change?.next ?: requireNotNull(plan).selection, positionMs, view.playing,
                allowDirect = current is SharedStartedDirect, decided = decision, change = change, requireLive = true)
            if (viewerAction != delivery.budget.userActionSequence) return
            delivery.budget.seed(previousHeight)
            delivery.budget.record((session as? SharedStartedPlayback)?.start?.response?.height)
        } catch (error: Exception) {
            if (error is kotlinx.coroutines.CancellationException) throw error
            val refusal = error as? tv.plurx.app.data.RefusalException
            if (refusal != null) answer(SharedDeliveryAnswer(refusal.status, refusal.code))
            if (stopped || viewerAction != delivery.budget.userActionSequence) return
            delivery.budget.record(previousHeight)
            recoveryPending = true
            reconnecting.value = true
            if (!delivery.budget.canReopen()) markExhausted()
        }
    }

    /** Media3 exhausted its per-load retries. Reopen through the same budget as a stagnant clock. */
    fun rendererFailed(httpStatus: Int?, message: String?): Job? {
        val current = session ?: return null
        if (httpStatus == 401 || httpStatus == 403) {
            answer(SharedDeliveryAnswer(httpStatus, null))
            return null
        }
        if (closing || stopped) return null
        val exposed = exposedSuccessor
        if (sessionEnded && exposed == null) return null
        if (current is SharedStartedDirect && (httpStatus == 404 || httpStatus == 410)) {
            if (!directRestartEarned) {
                failure.value = message ?: "Shared playback failed"
                return null
            }
            directRestartEarned = false
        }
        return scope.launch {
            commands.withLock {
                if (closing || stopped) return@withLock
                if (exposed != null && deferredCommit === exposed) {
                    recoverDelivery()
                    return@withLock
                }
                if (session !== (exposed?.successor ?: current) || sessionEnded || handoff?.settling == true) return@withLock
                if (clock() < mediaRetryAtMs) recoveryPending = true
                else recoverDelivery()
            }
        }
    }

    fun framePresented() {
        if (session != null && !closing) intent.presentedVideoFrame(renderer.snapshot().positionMs)
    }

    /** The current attachment reached its timeline. */
    fun timelineReached() { if (session is SharedStartedDirect) directRestartEarned = true }

    private fun refused(outcome: SharedControlOutcome) {
        if (stopped || reconnecting.value) return
        failure.value = when (outcome) {
            is SharedControlOutcome.Refused -> "The server refused this playback change (${outcome.code ?: outcome.status})."
            is SharedControlOutcome.Unavailable -> "The server could not take this playback change right now."
            else -> "Shared playback failed"
        }
    }

    /** The selection every exchange carries: the change B is preparing, else the Start's frozen ask. */
    private fun desiredSelection(): JsonObject = handoff?.next?.controlSelection() ?: requireNotNull(plan).frozenControlSelection()

    /** One exchange on the current channel. While a handoff waits for its
     * offer, every accepted answer is the wait's to read. */
    private suspend fun exchange(state: SharedControlState, acknowledgement: ActionAcknowledgement? = null,
                                 selection: JsonObject? = null): SharedControlOutcome? {
        val control = channel ?: return null
        if (sessionEnded || stopped) return SharedControlOutcome.Ended(null)
        // Stamped before the channel sends. A resend inside the channel only
        // makes this earlier than the true send, which shortens, never lengthens.
        val sentAtMs = deadlineClock?.invoke()
        val outcome = control.exchange(state, selection ?: desiredSelection(), acknowledgement)
        if (outcome is SharedControlOutcome.Ended) sessionEnded = true
        val h = handoff
        if (h != null && outcome is SharedControlOutcome.Accepted) {
            if (h.successor == null && h.step is PreparedOfferWait.Step.KeepWaiting) {
                val step = h.wait.observe(ControlAnswer(outcome.sequence, outcome.action, outcome.preparation, sentAtMs), clock())
                if (step is PreparedOfferWait.Step.Offered) h.offer = outcome.actionWire
                h.step = step
            } else if (h.successor != null && !h.settling) {
                if (outcome.preparation == PREPARATION_NONE) h.withdrawn = true
                // Review F-7: only the first offer reaches the ledger through
                // `beginSuccessor`. Every later accepted exchange for the same
                // handoff (readiness acknowledgements, cadence renewals during
                // priming) lands here, and may carry the same `action_id` with
                // less time left; the ledger keeps the earlier deadline.
                outcome.action?.let { h.ledger.tighten(it, sentAtMs) }
            }
        }
        return outcome
    }

    private suspend fun control(state: SharedControlState): SharedControlOutcome? = exchange(state)

    private fun state(view: SharedRendererSnapshot) = SharedControlState(
        demand = if (view.playing) PlaybackDemand.ACTIVE else PlaybackDemand.HOLD,
        positionMs = view.positionMs.coerceAtLeast(0), bufferedThroughMs = view.bufferedMs.coerceAtLeast(0),
        renderState = view.renderState, playbackRate = view.playbackRate.takeIf { it in 0.25..4.0 } ?: 1.0,
    )

    private fun durationOf(current: SharedBoundSession, view: SharedRendererSnapshot): Long? =
        (current as? SharedStartedPlayback)?.start?.response?.duration_ms ?: view.durationMs?.takeIf { it >= 0 }

    /** Play, Retry and a fresh seek authorize resuming a retired binding's
     * outstanding choice, even when that choice began as replay cleanup. */
    private suspend fun resumeAt(positionMs: Long, playing: Boolean, explicitRetry: Boolean = false, live: Handoff? = null) {
        val change = live?.change ?: retiredChange
        reopen(change?.next ?: requireNotNull(plan).selection, positionMs, playing, allowDirect = false,
            decided = live?.result, explicitRetry = explicitRetry, change = change, requireLive = false)
    }

    /** A fresh Start of the same file under the accepted login, with no lineage. */
    private suspend fun reopen(next: SharedSelection, positionMs: Long, playWhenReady: Boolean, allowDirect: Boolean,
                               decided: SharedDecisionClient.Result? = null, explicitRetry: Boolean = false,
                               change: Change? = null, requireLive: Boolean = change?.origin == Origin.REPLAY_RESTORE) {
        if (requireLive && sessionEnded) return
        if (closing || (stopped && !explicitRetry)) return
        val current = requireNotNull(plan)
        val authorizedAt = retirementGeneration
        // PlaybackIntent owns the destination until output presents it.
        // The retired renderer may never have been able to seek there.
        val destination = intent.positionForPlaybackIntent(positionMs)
        val subject = SharedPlaybackSubject(current.subject.context, current.subject.title, destination.coerceAtLeast(0), current.subject.watchSequence)
        // The same ask keeps its decision (a retired session, an expired direct
        // play); a changed ask is a new question for the Source, asked once.
        // A prepared fallback has already dropped its handoff at this point.
        reopening = change
        try {
            val result = decided ?: if (next == current.selection) SharedDecisionClient.Result(current.decision, current.caps)
                else client.redecide(current.subject.context, current.caps, next.decisionQuery())
            val replacement = sharedPlaybackPlan(subject, result, next, current.request.playback_id, UUID.randomUUID().toString(), allowDirect)
            if (authorizedAt != retirementGeneration || (requireLive && sessionEnded)) return
            attach(replacement, subject.resumeMs, playWhenReady) {
                !closing && authorizedAt == retirementGeneration && (!stopped || explicitRetry) && (!requireLive || !sessionEnded)
            }
        } catch (error: SharedDeliveryFailure) {
            answer(error.answer)
            throw error
        } catch (error: IllegalStateException) {
            // attach released a late Start that lost permission. Keep the
            // retirement message instead of reporting its failed precondition.
            if (error is kotlinx.coroutines.CancellationException || authorizedAt == retirementGeneration) throw error
        } finally {
            if (sessionEnded && !revoked.value && plan === current && change != null) restoreOnResume = change
            reopening = null
        }
    }

    // Media3 listeners can run during setup, before the renderer finishes
    // applying playWhenReady. A denial there must survive the return from
    // attach. The caller releases the uncommitted session on failure.
    private inline fun attachRenderer(attach: () -> Unit) {
        val before = retirementGeneration
        attach()
        if (before != retirementGeneration) {
            renderer.setPlaying(false)
            error("Shared playback ended during renderer setup")
        }
    }

    /** Start, attach, then release the predecessor: make before break. */
    private suspend fun attach(next: SharedPlaybackPlan, positionMs: Long, playWhenReady: Boolean, permitted: () -> Boolean = { !closing }) {
        check(permitted())
        val previous = session
        // The initial Start carries the viewer's start clock and re-posts the
        // same request on B's typed "not yet", as Local's create does. A
        // reopen or change keeps one attempt: its predecessor still plays.
        val ladder = if (previous == null) SharedStartLadder(clock) else null
        var started: SharedBoundSession
        if (next.direct) {
            val direct = startOnce(ladder, permitted) { client.startDirect(next.subject.context, next.request) }
            if (direct.playable) {
                started = direct
                try {
                    check(permitted())
                    attachRenderer {
                        renderer.attachDirect(client.directUrl(direct), positionMs, if (session == null) playWhenReady else intent.playbackRequested)
                    }
                    commit(next, direct, null)
                } catch (error: Throwable) {
                    kotlinx.coroutines.withContext(kotlinx.coroutines.NonCancellable) { runCatching { client.end(direct) } }
                    throw error
                }
            } else {
                // A type ExoPlayer cannot read as a file: release it and take
                // the same decision as Copy HLS once.
                kotlinx.coroutines.withContext(kotlinx.coroutines.NonCancellable) { runCatching { client.end(direct) } }
                val hls = sharedPlaybackPlan(next.subject, SharedDecisionClient.Result(next.decision, next.caps), next.selection,
                    next.request.playback_id, UUID.randomUUID().toString(), allowDirect = false)
                check(permitted())
                started = attachHls(hls, positionMs, playWhenReady, permitted, ladder)
            }
        } else started = attachHls(next, positionMs, playWhenReady, permitted, ladder)
        if (previous != null && previous.sessionId != started.sessionId) runCatching { client.end(previous) }
    }

    /** One Start POST, through [ladder] when this is the initial Start. Only
     *  the POST is retried: nothing attached or committed is ever re-run. */
    private suspend fun <T> startOnce(ladder: SharedStartLadder?, permitted: () -> Boolean, start: suspend () -> T): T =
        if (ladder == null) start() else ladder.run { check(permitted()); start() }

    private suspend fun attachHls(next: SharedPlaybackPlan, positionMs: Long, playWhenReady: Boolean, permitted: () -> Boolean = { !closing },
                                  ladder: SharedStartLadder? = null): SharedStartedPlayback {
        check(permitted())
        val started = startOnce(ladder, permitted) { client.start(next.subject.context, next.request) }
        try {
            check(permitted())
            attachRenderer {
                renderer.attachHls(client.playlistUrl(started), positionMs, if (session == null) playWhenReady else intent.playbackRequested, started.start.response)
            }
            commit(next, started, SharedControlChannel(client, started, clientInstanceId,
                sharedControlCapabilities(next.caps, preparedHandoff), prepared = preparedHandoff, onAnswer = ::answer))
            return started
        } catch (error: Throwable) {
            kotlinx.coroutines.withContext(kotlinx.coroutines.NonCancellable) { runCatching { client.end(started) } }
            throw error
        }
    }

    private fun commit(next: SharedPlaybackPlan, started: SharedBoundSession, control: SharedControlChannel?,
                       preparedViewer: SharedSelection? = null) {
        plan = next; session = started; channel = control
        restoreOnResume = null
        delivery.guard.invalidateForPlaybackAttempt()
        delivery.budget.seed((started as? SharedStartedPlayback)?.start?.response?.height)
        controlWaiting = false; mediaWaiting = false; retryAtMs = 0; mediaRetryAtMs = 0
        recoveryPending = false; reconnecting.value = false; revoked.value = false; exhausted.value = false
        retiredWhilePlaying.value = false
        sessionEnded = false; directRestartEarned = false
        // A newer seek can arrive while this Start is suspended. Attaching
        // the old response cannot mark that newer destination executed.
        intent.pendingSeek?.takeIf { it.targetMs == next.subject.resumeMs }?.let { intent.markExecuted(it.sequence) }
        // Publish the viewer's mode at attachment, before the old session's
        // asynchronous DELETE can expose a lowered Auto rung as manual.
        val keepAuto = (reopening?.viewer ?: selection.value)?.quality == PlaybackQuality.Auto
        selection.value = preparedViewer ?: if (keepAuto) next.selection.copy(quality = PlaybackQuality.Auto) else next.selection
        direct.value = started is SharedStartedDirect
        publishCaptionReadBinding(next, started)
        statusSummary.value = null; failure.value = null
    }

    private fun publishCaptionReadBinding(plan: SharedPlaybackPlan, session: SharedBoundSession) {
        session.validateBound()
        val ordinal = plan.request.audio?.toLong() ?: plan.decision.presentation.delivery?.audio
            ?: plan.decision.presentation.audio.singleOrNull { it.default }?.index
            ?: plan.decision.presentation.audio.singleOrNull()?.index
        captionReadBinding.value = SharedCaptionReadBinding(session.context, ordinal, plan.selection.subtitle != null)
    }

    /** Cancel and join every owned job, send the last ordered beat, release the
     * renderer, then end the B session. Never called from inside [scope]. */
    fun beginStop(watched: Boolean = false): Job {
        cleanup?.let { return it }
        closing = true
        captionReadBinding.value = null
        renderer.setPlaying(false)
        retireNetworkOperation()
        job.cancel()
        return cleanupScope.launch {
            try { kotlinx.coroutines.withTimeout(30_000) { finishStop(watched) } }
            finally { releaseRenderer(); (cleanupScope.coroutineContext[Job])?.cancel() }
        }.also { cleanup = it }
    }

    suspend fun stop(watched: Boolean = false) { beginStop(watched).join() }

    private var rendererReleased = false
    private fun releaseRenderer() { if (!rendererReleased) { rendererReleased = true; renderer.release() } }

    private suspend fun finishStop(watched: Boolean) {
        job.join()
        val current = session; val plan = plan
        // A successor that was switched to but never settled is B's to retire
        // only if the commit landed; end it explicitly so nothing is left.
        val unsettled = handoff?.takeIf { it.settling }?.successor
        handoff = null
        if (current != null && plan != null) {
            val view = renderer.snapshot()
            val position = view.positionMs.coerceAtLeast(0)
            val duration = durationOf(current, view)
            val result = if (view.framePresented) runCatching { client.orderedProgress(current, plan.subject.watchSequence, position, duration, watched) }.getOrNull() else null
            if (result == SharedProgressResult.PreviousBeatAcknowledged) runCatching { client.orderedProgress(current, plan.subject.watchSequence, position, duration, watched) }
        }
        releaseRenderer()
        if (current != null) runCatching { client.end(current) }
        unsettled?.let { runCatching { client.end(it) } }
        session = null; channel = null; statusSummary.value = null
    }

    private companion object {
        /** How often the switch looks for the successor's first rendered frame. */
        const val COMMIT_FRAME_POLL_MS = 50L
        /** How many times a commit with no answer is asked again, byte for byte. */
        const val COMMIT_REPLAYS = 2
    }
}
