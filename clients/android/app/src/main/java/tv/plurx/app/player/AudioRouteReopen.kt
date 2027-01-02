package tv.plurx.app.player

import tv.plurx.app.data.SubTrack
import tv.plurx.app.data.SubtitleReadiness
import tv.plurx.app.data.AudioSinkClaim
import tv.plurx.app.data.CreateSessionReq
import tv.plurx.app.data.ReopenReason
import tv.plurx.app.data.canonicalPaths
import tv.plurx.app.data.withAudioClaim

/**
 * The client half of a route change (AUDIO-TRANSPORT-PARITY-PLAN.md §3.5),
 * the Android twin of Apple's `AudioRouteReopenState`.
 *
 * A route change replaces the running session with a typed reopen,
 * `reopen_reason = "route"`, whose `caps` carry the new canonical claim. It
 * is not a failure. Ordering is client-local and lives here, as plain state
 * the controller drives and tests read:
 *
 *  - Every route notification (an `AudioDeviceCallback` add/remove or an
 *    `ACTION_HDMI_AUDIO_PLUG` broadcast) bumps a monotonic generation; only
 *    the generation that is still the newest once the route has been quiet
 *    for [QUIET_MS] is evaluated, so an HDMI or Bluetooth burst is one
 *    decision.
 *  - A decision compares the canonical claim (`Caps.currentAudioSinkClaims`)
 *    with the claim the installed session was created with. Route facts the
 *    claim does not say never reopen anything.
 *  - At most one route reopen is in flight. When it settles — attached, or
 *    refused (a lost predecessor CAS answers 409) — the claims are compared
 *    again, and a reopen follows only if they still differ.
 *  - A refused attempt is not retried for the same installed session and the
 *    same claim: only a new session or a new claim can make a second attempt
 *    answer differently, and anything else would be a hot loop.
 *
 * Direct and progressive streams have a local attachment revision instead
 * of a server session. That revision never crosses the wire.
 */
internal class AudioRouteReopenState {
    var generation: Long = 0L
        private set
    var inFlight: Attempt? = null
        private set
    private var refused: Attempt? = null

    data class Attempt(
        val session: String?,
        val claim: List<AudioSinkClaim>,
        val localRevision: Long? = null,
    ) {
        fun owns(server: String?, revision: Long?): Boolean =
            session == server && localRevision == revision && (session == null) != (localRevision == null)
    }

    /** A route notification arrived; returns the generation a quiet-period timer must still hold. */
    fun noteRouteChange(): Long = ++generation

    /** Whether a timer armed for [generation] is the newest one. */
    fun isCurrent(generation: Long): Boolean = generation == this.generation

    /**
     * Decide whether to reopen now. Returns the attempt to start (and marks it
     * in flight), or null when nothing should happen: no attachment, no
     * installed claim, claims equal, an attempt already running, or this exact
     * attempt was just refused.
     */
    fun decide(
        session: String?,
        installed: List<AudioSinkClaim>?,
        current: List<AudioSinkClaim>,
        localRevision: Long? = null,
    ): Attempt? {
        if (inFlight != null || (session == null) == (localRevision == null) || installed == null) return null
        if (!differs(installed, current)) return null
        val attempt = Attempt(session, current.canonicalPaths(), localRevision)
        if (attempt == refused) return null
        inFlight = attempt
        return attempt
    }

    /** The in-flight attempt settled. Returns the follow-up when the claims still differ. */
    fun settle(
        attached: Boolean,
        session: String?,
        installed: List<AudioSinkClaim>?,
        current: List<AudioSinkClaim>,
        localRevision: Long? = null,
    ): Attempt? {
        val attempt = inFlight ?: return null
        inFlight = null
        refused = if (attached) null else attempt
        return decide(session, installed, current, localRevision)
    }

    /**
     * The decided attempt never started (another stream change got there
     * first). It is neither settled nor refused: the route is read again once
     * that change is over.
     */
    fun withdraw() {
        inFlight = null
    }

    /** Playback ended: nothing in flight survives. */
    fun reset() {
        generation++
        inFlight = null
        refused = null
    }

    companion object {
        /** How long the route has to be quiet before it is read. */
        const val QUIET_MS = 750L

        /** The installed session was created for a different canonical claim than the route now makes. */
        fun differs(installed: List<AudioSinkClaim>, current: List<AudioSinkClaim>): Boolean =
            installed.canonicalPaths() != current.canonicalPaths()
    }
}

/** The bound half of a route reopen: the session the claim changed under and the claim the successor carries. */
internal data class RouteReopenTicket(
    val previousSessionId: String,
    val requestId: String,
    val claim: List<AudioSinkClaim>,
)

/**
 * Bind a create to a route reopen. The successor carries the route's new
 * claim whether or not the binding survives: an unbound open is still for
 * this route. The typed binding is kept only while [currentSession] is still
 * the session the claim changed under.
 */
internal fun applyRouteReopen(
    body: CreateSessionReq,
    ticket: RouteReopenTicket,
    currentSession: String?,
): CreateSessionReq {
    val claimed = body.copy(caps = body.caps?.withAudioClaim(ticket.claim))
    if (currentSession == null || ticket.previousSessionId != currentSession) return claimed
    return claimed.copy(
        previous_session_id = ticket.previousSessionId,
        reopen_reason = ReopenReason.Route,
        request_id = ticket.requestId,
    )
}

/** Re-evaluate subtitle carriage before leaving the original container. */
internal fun PlaybackMediaRecipe.forAudioRoute(
    mode: String,
    requiresHls: Boolean,
    compatibilityRemux: Boolean,
    track: SubTrack?,
    readiness: SubtitleReadiness,
    hasNativeTrack: Boolean,
    deliveredRange: String?,
    burnKeepsHdr10: Boolean = false,
): PlaybackMediaRecipe? {
    val effectiveMode = when {
        compatibilityTranscode -> "transcode"
        mode == "direct" && (compatibilityRemux || audioOffsetMs != 0L) -> "remux"
        else -> mode
    }
    val delivery = subtitleRoute(track, effectiveMode, subtitleDelivery, readiness, hasNativeTrack).delivery
    if (delivery == SubtitleDelivery.Burn && subtitleBurnWouldDiscardHdr(track, deliveredRange, burnKeepsHdr10)) return null
    return copy(mode = effectiveMode, requiresHls = requiresHls, subtitleDelivery = delivery)
}

/** A seekable player can skip a long gap. A live progressive response must decode it muted. */
internal enum class RouteAlignment { Wait, Seek, Advance, Park, Adopt }

internal fun routeAlignment(
    deltaMs: Long,
    seekable: Boolean,
    incumbentMoving: Boolean,
    frameReady: Boolean,
    frameWindowMs: Double?,
): RouteAlignment {
    val tolerance = (frameWindowMs ?: PREPARED_ALIGNMENT_SLACK_MS.toDouble())
        .coerceAtMost(PREPARED_ALIGNMENT_SLACK_MS.toDouble())
    return when {
        kotlin.math.abs(deltaMs.toDouble()) <= tolerance ->
            if (frameReady) RouteAlignment.Adopt else RouteAlignment.Wait
        seekable && (!incumbentMoving || deltaMs > PREPARED_SWITCH_RUNWAY_MS) -> RouteAlignment.Seek
        deltaMs > 0 -> RouteAlignment.Advance
        else -> RouteAlignment.Park
    }
}
