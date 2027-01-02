package tv.plurx.app.player

import tv.plurx.app.data.CreateSessionReq
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.ReopenReason
import tv.plurx.app.data.SubTrack
import tv.plurx.app.data.SubtitleReadiness
import java.util.Locale

/**
 * The subtitle half of the playback contract, as pure functions.
 *
 * Everything here is deliberately free of ExoPlayer and Android so the arm a
 * selection lands in, the body that arm sends, and the one automatic-selection
 * veto are all decidable in a JVM unit test. [Controller] is then only the
 * plumbing that carries these answers to the player.
 *
 * Three facts anchor the whole file, and each is the server's, not ours:
 *
 *  1. A track is servable as a native WebVTT rendition iff the server says so
 *     (`SubTrack.isNativeHls`). Not iff it carries text — ASS/SSA carry text
 *     and are refused with "the selected subtitle requires burn-in".
 *  2. *Which* track to show at cold start is decided by `/decision`, which runs
 *     the same `select_tracks` the transcoder burns by and stamps `default` on
 *     its pick. This client applies that pick; it does not re-derive it. The
 *     Apple client re-derived and thereby behaved as subtitle mode `Always`
 *     against a server configured for `Auto`.
 *  3. The master playlist advertises native tracks only, in source order
 *     (`master_playlist_with`, crates/plurxd/src/http/hls.rs), so a rendition's
 *     ordinal is its position among the *native* tracks — bitmap and styled
 *     tracks interleaved in the menu do not shift it.
 */

/** What is carrying the picture while a given subtitle selection is up. */
internal enum class SubtitleDelivery {
    /** The plan's own delivery: direct file, progressive remux, or a plain session. */
    Plan,

    /** An HLS session opened with `native_subtitles` — the video recipe is untouched. */
    NativeSession,

    /** Authenticated PNG compositions drawn above the unchanged video surface. */
    BitmapOverlay,

    /** A transcode session with the track drawn into the frames. */
    Burn,
}

internal val SubtitleDelivery.usesPlanTransport: Boolean
    get() = this == SubtitleDelivery.Plan || this == SubtitleDelivery.BitmapOverlay

/** The media envelope the player should attach for one immutable recipe. */
internal enum class PlaybackMediaTransport {
    Direct,
    ProgressiveRemux,
    HlsCopy,
    HlsTranscode,
}

/**
 * Resolve the plan and subtitle route into one transport decision.
 *
 * `requiresHls` is an execution constraint, not a feature gate: the setting
 * still decides whether conversion is enabled, while this rule selects the
 * producer capable of executing the already-selected operation.
 */
internal fun desiredPlaybackTransport(
    mode: String,
    requiresHls: Boolean,
    subtitleDelivery: SubtitleDelivery,
): PlaybackMediaTransport = when {
    subtitleDelivery == SubtitleDelivery.Burn -> PlaybackMediaTransport.HlsTranscode
    subtitleDelivery == SubtitleDelivery.NativeSession -> {
        if (mode == "transcode") PlaybackMediaTransport.HlsTranscode
        else PlaybackMediaTransport.HlsCopy
    }
    mode == "direct" -> PlaybackMediaTransport.Direct
    mode == "remux" && requiresHls -> PlaybackMediaTransport.HlsCopy
    mode == "remux" -> PlaybackMediaTransport.ProgressiveRemux
    else -> PlaybackMediaTransport.HlsTranscode
}

internal data class PreparedTransportAdoption(
    val transport: PlaybackMediaTransport,
    val modeOverride: String,
    val requiresHlsOverride: Boolean,
)

/** The transport an already-prepared server successor actually owns. */
internal fun preparedTransportAdoption(effectiveCodec: String?): PreparedTransportAdoption =
    if (effectiveCodec == "source") {
        PreparedTransportAdoption(
            transport = PlaybackMediaTransport.HlsCopy,
            modeOverride = "remux",
            requiresHlsOverride = true,
        )
    } else {
        PreparedTransportAdoption(
            transport = PlaybackMediaTransport.HlsTranscode,
            modeOverride = "transcode",
            requiresHlsOverride = false,
        )
    }

/**
 * [delivery] is where the selection belongs; [reopen] is whether getting there
 * costs a new server session (or, on direct play, a new media item).
 */
internal data class SubtitleRoute(val delivery: SubtitleDelivery, val reopen: Boolean)

/**
 * The server tried to extract this track and failed, and its memo still
 * stands. Said plainly rather than left as silence: "warming" is a wait, this
 * is not, and the difference is the whole reason the server reports them
 * separately.
 */
internal const val SUBTITLE_UNAVAILABLE_NOTICE =
    "That subtitle could not be prepared. Playback was kept unchanged."

internal const val HDR_SUBTITLE_NOTICE =
    "That subtitle requires an SDR burn-in. HDR playback was kept unchanged."

internal const val PGS_OVERLAY_PIP_NOTICE =
    "PGS overlays stay in the app and are not available in Picture in Picture. HDR playback was kept unchanged."

/**
 * Whether this plan is an HDR10 encode the server can draw a subtitle into
 * without losing the grade. A copied or original picture is not an encode.
 */
internal val PlanLike.burnKeepsHdr10Encode: Boolean
    get() = burnKeepsHdr10 && mode.lowercase(Locale.ROOT) == "transcode" &&
        deliveredDynamicRange?.lowercase(Locale.ROOT) == "hdr10"

/** [burnKeepsHdr10Encode] for the picture actually attached: a copy is refused. */
internal fun burnKeepsHdr10Now(
    planKeeps: Boolean,
    deliveryMode: String,
    quality: PlaybackQuality,
    videoAction: String?,
): Boolean = planKeeps && deliveryMode == "transcode" &&
    quality != PlaybackQuality.Original && videoAction != "copy"

/**
 * A bitmap/styled burn costs HDR unless the picture is an HDR10 encode the
 * server can draw into ([burnKeepsHdr10]). A selection must not silently
 * replace HDR already on the wire; native text and SDR playback keep their
 * existing routes.
 */
internal fun subtitleBurnWouldDiscardHdr(
    track: SubTrack?,
    deliveredRange: String?,
    burnKeepsHdr10: Boolean = false,
): Boolean =
    track != null &&
        !(burnKeepsHdr10 && deliveredRange?.lowercase(Locale.ROOT) == "hdr10") &&
        !track.isNativeHls &&
        !track.isPgsOverlay &&
        deliveredRange?.lowercase(Locale.ROOT) in setOf("dolby_vision", "hdr10", "hlg")

/**
 * Whether "Off" still rides an HLS session that advertises the file's text
 * renditions. The whole of the Settings → Playback → "Subtitle switching"
 * preference is this function; nothing else branches on it. It is the
 * counterpart of the Apple client's `needsNativeSubtitleSession`, with one
 * difference that is Media3's, not ours: on direct play the text tracks are
 * already in the file the player is reading, so switching is free under either
 * setting and a session would only trade an untouched stream for a segmented
 * one. The preference therefore only decides remux and transcode plays.
 *
 * [SubtitleReadiness.Instant] answers yes for any file carrying a native text
 * track: the very first session is opened with `native_subtitles`, every
 * track exists as a rendition before the menu is ever opened, and turning one
 * on or off is a media selection rather than a restart.
 * [SubtitleReadiness.OnDemand], the default, keeps today's behaviour — the
 * plan's own delivery until a subtitle is actually chosen, and the first
 * choice pays for exactly one reopen at the same film position.
 *
 * A file with no native text track answers no under either setting: there is
 * nothing a session could publish. Bitmap and styled tracks are not native,
 * so they cannot drag a plan into a session it gains nothing from.
 */
internal fun subtitlesReadyFromFirstFrame(
    readiness: SubtitleReadiness,
    planMode: String,
    hasNativeTrack: Boolean,
): Boolean =
    readiness == SubtitleReadiness.Instant && hasNativeTrack && planMode != "direct"

/**
 * Route one selection. [planMode] is the *effective* delivery the plan would
 * use with no subtitle at all — "direct", "remux" or "transcode" — and
 * [current] is what is on screen now. [readiness] and [hasNativeTrack] feed
 * [subtitlesReadyFromFirstFrame], which decides only where "Off" lands.
 */
internal fun subtitleRoute(
    track: SubTrack?,
    planMode: String,
    current: SubtitleDelivery,
    readiness: SubtitleReadiness = SubtitleReadiness.OnDemand,
    hasNativeTrack: Boolean = false,
): SubtitleRoute {
    val delivery = when {
        // Off. Renditions and embedded text tracks both switch off in place;
        // only escaping a burn needs the stream rebuilt, which [reopen] says.
        // Under "Instant" the renditions stay published while nothing is
        // selected, so the next selection is a media selection, not a reopen.
        track == null -> if (subtitlesReadyFromFirstFrame(readiness, planMode, hasNativeTrack)) {
            SubtitleDelivery.NativeSession
        } else {
            SubtitleDelivery.Plan
        }
        // A recognized overlay is an application layer. It never enters a
        // video session and therefore never changes the current video bytes.
        track.isPgsOverlay -> SubtitleDelivery.BitmapOverlay
        // A picture, not text. There is nothing to hand a renderer on any
        // route, so this is the one class that burns even on direct play:
        // Media3 does not draw PGS or VobSub out of the container reliably.
        !track.text -> SubtitleDelivery.Burn
        // Direct play already has the tracks — they are in the file the player
        // is reading, and the demuxer has surfaced them. Opening a session for
        // them would trade an untouched stream for a segmented one to show
        // cues the player already has.
        //
        // This is tested BEFORE the rendition question, and the order is the
        // fix: asking `!isNativeHls` first sent an embedded ASS or `mov_text`
        // track on direct play to a full re-encode, for cues the container was
        // already carrying. CLIENTS-REMEDIATION-PLAN.md §5.4 says it stays in
        // the plan, and it now does.
        planMode == "direct" -> SubtitleDelivery.Plan
        // Off direct play there is no container to read from, and styled text
        // has no rendition the master can publish. A burn is what is left.
        !track.isNativeHls -> SubtitleDelivery.Burn
        // Remux and transcode: the same session the plan would have opened
        // anyway, plus the rendition flags.
        else -> SubtitleDelivery.NativeSession
    }
    // A burn is baked into the frames, so changing which track is burnt is a
    // different encode and unavoidably a new session. Every other transition
    // between like states — two renditions of one live session, two embedded
    // tracks of one file — is a selection change and nothing more, which is
    // the acceptance criterion "toggling between two text tracks does not
    // create a new server session".
    val reopen = when {
        delivery == SubtitleDelivery.Burn -> true
        delivery == current -> false
        // Plan <-> overlay changes only the application layer. Leaving a
        // rendition/burn session must still restore the plan transport first.
        delivery == SubtitleDelivery.BitmapOverlay ->
            current != SubtitleDelivery.Plan && current != SubtitleDelivery.BitmapOverlay
        current == SubtitleDelivery.BitmapOverlay -> delivery != SubtitleDelivery.Plan
        else -> true
    }
    return SubtitleRoute(delivery, reopen)
}

/**
 * Where the track a subtitle replay turned on by itself goes off to.
 *
 * [off] is the ordinary route to Off, which from a rendition session is the
 * plan's own stream: a reopen in the middle of the film, for a track the viewer
 * never chose. The session keeps its renditions instead, unselected, as
 * [SubtitleReadiness.Instant] opens it, and the next replay finds them there.
 */
internal fun subtitleReplayOffRoute(off: SubtitleRoute, current: SubtitleDelivery): SubtitleRoute = when (current) {
    SubtitleDelivery.NativeSession -> SubtitleRoute(current, reopen = false)
    // Instant's Off is a rendition session, which this stream is not.
    SubtitleDelivery.Plan, SubtitleDelivery.BitmapOverlay -> SubtitleRoute(SubtitleDelivery.Plan, reopen = false)
    SubtitleDelivery.Burn -> off
}

/**
 * Position of [index] in the HLS master's rendition order, or null when the
 * track is not advertised there at all. The server publishes native tracks
 * only and preserves source order, so filtering the menu's list the same way
 * reproduces its numbering exactly.
 */
internal fun nativeSubtitleOrdinal(index: Long, tracks: List<SubTrack>): Int? =
    tracks.filter { it.isNativeHls }
        .indexOfFirst { it.index == index }
        .takeIf { it >= 0 }

/**
 * The track to show without being asked, or null for none.
 *
 * The server already chose — `/decision` runs `select_tracks` (anime
 * dual-audio, the server's language preferences, the configured subtitle mode)
 * and stamps `default` on exactly one track or none. Re-deriving that here
 * would put a second, differently-configured policy in front of the viewer's.
 *
 * One veto survives, and it is about cost rather than choice: an automatic
 * selection must never start a burn, because a burn re-encodes a stream the
 * viewer never asked to have re-encoded. A *forced* track is the carve-out —
 * a handful of signage cues the film is unwatchable without — and when that
 * burn alone replaces copyable video, it preserves source height
 * (docs/clients/CLIENTS-REMEDIATION-PLAN.md §3.1, owner policy).
 */
internal fun autoSubtitleSelection(tracks: List<SubTrack>): Long? {
    val pick = tracks.firstOrNull { it.default } ?: return null
    if (pick.isNativeHls || pick.isPgsOverlay) return pick.index
    return pick.index.takeIf { isForcedSubtitle(pick) }
}

/**
 * Both signals count. The server's own `track_is_forced` reads the title too,
 * because real files carry `disposition.forced = false` on a track titled
 * "Forced" — and here the forced arm is the only path by which automatic
 * selection may spend an encoder, so the two must agree.
 */
internal fun isForcedSubtitle(track: SubTrack): Boolean =
    track.forced || track.title?.let(::titleMarksForced) == true

/**
 * Replica of the server's `title_marks_forced` (crates/plurxd/src/http/hls.rs).
 * A plain substring test is too eager: "Non-Forced" and "Unforced" are titles
 * that exist, and reading either as forced would auto-burn an ordinary track
 * on every play. Match on word boundaries and reject a negated one; "Unforced"
 * and "Reinforced" fall out for free because the letter in front is not a
 * boundary.
 */
internal fun titleMarksForced(title: String): Boolean {
    val lower = title.lowercase(Locale.ROOT)
    var from = 0
    while (from <= lower.length - FORCED.length) {
        val at = lower.indexOf(FORCED, from)
        if (at < 0) return false
        val end = at + FORCED.length
        val bounded = lower.getOrNull(at - 1)?.isLetterOrDigit() != true &&
            lower.getOrNull(end)?.isLetterOrDigit() != true
        if (bounded && !negatedBefore(lower.substring(0, at))) return true
        from = end
    }
    return false
}

private const val FORCED = "forced"

private val NEGATIONS = setOf("non", "not", "no", "never")

private fun negatedBefore(prefix: String): Boolean {
    val word = prefix.trimEnd { !it.isLetterOrDigit() }.takeLastWhile { it.isLetterOrDigit() }
    return word in NEGATIONS
}

/**
 * The `height` a session create should carry.
 *
 * §3.2: a height that is a *promise* rather than a rung — a burn that is the
 * only reason copyable video must be encoded, or Quality = Original — sends
 * the source's own height, which `hls.rs` recognises and passes through
 * unsnapped. A plan that already needed video transcoding keeps genuine Auto:
 * the subtitle must not promote that session from the server's 720/1080 rung
 * back to a 4K encode. An explicit rung retains the established burn promise.
 */
internal fun sessionHeight(
    quality: PlaybackQuality,
    delivery: SubtitleDelivery,
    sourceHeight: Int?,
    copyableVideo: Boolean,
): Int? = when {
    delivery == SubtitleDelivery.Burn &&
        (copyableVideo || quality != PlaybackQuality.Auto) -> sourceHeight
    quality == PlaybackQuality.Original -> sourceHeight
    else -> quality.storageValue.toIntOrNull()
}

/**
 * Whether the viewer selected Auto. New clients always send this Boolean:
 * omission belongs only to legacy clients, whose server-side fallback treats
 * a heightless copy session as automatic. Explicit false is therefore what
 * keeps Original distinct from Auto on that exact body shape.
 * See docs/streaming/ADAPTIVE-QUALITY.md §"Native stall-reopen server boundary".
 */
internal fun qualityAuto(
    quality: PlaybackQuality,
    @Suppress("UNUSED_PARAMETER") delivery: SubtitleDelivery,
): Boolean = quality == PlaybackQuality.Auto

/**
 * The exact body each routing arm posts to `/files/{id}/hls/sessions`.
 *
 * [copyableVideo] is whether the server's verdict permits copying the video
 * (direct or remux, i.e. anything but a transcode verdict): a native-rendition
 * session on such a plan is a copy session, so the SRT costs the stream no
 * encoder, no downscale and no tone-map. A burn is never a copy — drawing into
 * the frames is exactly what a copy refuses to do.
 */
internal fun subtitleSessionBody(
    playbackId: String,
    requestId: String,
    startSeconds: Double,
    delivery: SubtitleDelivery,
    subtitleIndex: Long?,
    copyableVideo: Boolean,
    aac: Boolean,
    preserveDolbyVision: Boolean,
    audioIndex: Long?,
    audioOffsetMs: Long,
    quality: PlaybackQuality,
    sourceHeight: Int?,
    previousSessionId: String? = null,
    reopenReason: ReopenReason? = null,
    controlSequence: Long? = null,
): CreateSessionReq {
    val copy = copyableVideo && delivery != SubtitleDelivery.Burn
    val native = delivery == SubtitleDelivery.NativeSession
    return CreateSessionReq(
        playback_id = playbackId,
        request_id = requestId,
        control_sequence = controlSequence,
        // `height` is ignored under `copy`; sending it anyway would suggest a
        // rung this session is not going to honour.
        height = if (copy) {
            null
        } else {
            sessionHeight(quality, delivery, sourceHeight, copyableVideo)
        },
        start = startSeconds,
        audio = audioIndex?.toInt(),
        subtitle_burn = subtitleIndex?.toInt().takeIf { delivery == SubtitleDelivery.Burn },
        native_subtitles = true.takeIf { native },
        subtitle = subtitleIndex?.toInt().takeIf { native },
        audio_offset_ms = audioOffsetMs.takeIf { it != 0L },
        copy = true.takeIf { copy },
        aac = aac.takeIf { copy },
        preserve_dolby_vision = true.takeIf { copy && preserveDolbyVision },
        previous_session_id = previousSessionId,
        reopen_reason = reopenReason,
        quality_auto = qualityAuto(quality, delivery),
    )
}

/**
 * Build the exact HLS create body for one effective media recipe.
 *
 * Start, seek, track changes and recovery all enter through this seam. Keeping
 * copy-vs-transcode here prevents one reopen path from re-deriving transport
 * from `mode` and dropping a server-required HLS copy.
 */
internal fun playbackSessionBody(
    playbackId: String,
    requestId: String,
    startSeconds: Double,
    recipe: PlaybackMediaRecipe,
    aac: Boolean,
    preserveDolbyVision: Boolean,
    sourceHeight: Int?,
    previousSessionId: String? = null,
    reopenReason: ReopenReason? = null,
    controlSequence: Long? = null,
): CreateSessionReq = subtitleSessionBody(
    playbackId = playbackId,
    requestId = requestId,
    startSeconds = startSeconds,
    delivery = recipe.subtitleDelivery,
    subtitleIndex = recipe.subtitleIndex,
    copyableVideo = recipe.desiredTransport == PlaybackMediaTransport.HlsCopy,
    aac = aac,
    preserveDolbyVision = preserveDolbyVision,
    audioIndex = recipe.audioIndex,
    audioOffsetMs = recipe.audioOffsetMs,
    quality = recipe.quality,
    sourceHeight = sourceHeight,
    previousSessionId = previousSessionId,
    reopenReason = reopenReason,
    controlSequence = controlSequence,
)

/** Whether this create repeats an HDR10 transcode selected by `/decision`.
 * A compatibility rescue deliberately produces universal SDR bytes, and so does
 * a burn the server cannot draw in HDR10; neither may inherit HDR10 merely
 * because the route it replaces was HDR. */
internal fun sessionHDR10Request(
    decisionMode: String,
    deliveredDynamicRange: String?,
    compatibilityTranscode: Boolean,
    delivery: SubtitleDelivery,
    burnKeepsHdr10: Boolean = false,
): Boolean =
    !compatibilityTranscode &&
        (delivery != SubtitleDelivery.Burn || burnKeepsHdr10) &&
        decisionMode.lowercase(Locale.ROOT) == "transcode" &&
        deliveredDynamicRange?.lowercase(Locale.ROOT) == "hdr10"

/** Every session carries the viewer's word on image colours: a later burn inherits it. */
internal fun CreateSessionReq.withSubtitleColors(madeForHdr: Boolean): CreateSessionReq =
    copy(subtitle_burn_pq = true.takeIf { madeForHdr })

/**
 * Repeat the immutable decision facts and its already-classified HDR10 ask.
 *
 * A burn into an HDR10 encode keeps the chosen rung. The source's own height,
 * which [sessionHeight] promises other burns, is one most servers can only
 * encode as SDR.
 */
internal fun bindDecisionPlan(
    body: CreateSessionReq,
    caps: DeviceCaps,
    requestHDR10: Boolean,
    quality: PlaybackQuality? = null,
): CreateSessionReq {
    val hdr10 = requestHDR10 && body.copy != true
    val rung = quality?.storageValue?.toIntOrNull()
    return body.copy(
        height = if (hdr10 && body.subtitle_burn != null && rung != null) rung else body.height,
        hdr10 = true.takeIf { hdr10 },
        caps = caps,
    )
}

/**
 * Which of the player's own text tracks is the server's track [serverIndex] —
 * the map that lets the menu show one row per subtitle instead of two.
 *
 * [embeddedLanguages] is the player's text tracks flattened in order.
 *
 * Matching is by language *and then* order within that language, rather than
 * by raw position: the two lists are not guaranteed to be the same length,
 * because the decision names every subtitle stream in the file while the
 * player only publishes the ones its renderers accepted. Raw position is the
 * tempting rule and it fails silently — drop one track and every row after it
 * points at its neighbour, so the menu says "Italian" and the screen shows
 * English. Counting within a language degrades to the right answer instead:
 * a track whose language is absent from the player resolves to nothing, and
 * nothing is the honest answer for a track the player does not have.
 * Untagged tracks are matched against untagged tracks by the same rule.
 */
internal fun embeddedTextTrackIndex(
    serverIndex: Long,
    serverTracks: List<SubTrack>,
    embeddedLanguages: List<String?>,
): Int? = embeddedTrackOrdinal(
    serverIndex,
    serverTracks.filter { it.source == "embedded" }.map { it.index to it.language },
    embeddedLanguages,
)

/**
 * ISO 639-2/T for comparison, because the two sides spell languages
 * differently: ffprobe hands the server "eng", and Media3 normalizes a
 * `Format.language` to "en".
 */
internal fun normalizedLanguage(code: String?): String? {
    val trimmed = code?.trim()?.lowercase(Locale.ROOT)
        ?.takeIf { it.isNotEmpty() && it != "und" }
        ?: return null
    val primary = trimmed.substringBefore('-').substringBefore('_')
    return runCatching {
        Locale.forLanguageTag(primary).isO3Language.ifBlank { primary }
    }.getOrDefault(primary)
}

/** Stable renderer identity; downloaded indices never masquerade as embedded ordinals. */
internal fun downloadedCaptionId(index: Long, stableId: String? = null): String =
    if (stableId != null) "plurx-stored-$stableId" else "plurx-downloaded-$index"
