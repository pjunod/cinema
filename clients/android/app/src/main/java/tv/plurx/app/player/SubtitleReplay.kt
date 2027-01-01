package tv.plurx.app.player

import java.util.Locale

/**
 * The "What was that?" subtitle replay, as pure functions.
 *
 * The specification and its cases are tests/playback/subtitle-replay-cases.json,
 * shared by every native client; see docs/clients/SUBTITLE-REPLAY.md.
 */

internal const val REPLAY_MS = 30_000L
internal const val MAX_SNAP_BACK_MS = 10_000L
internal const val MIN_POSITION_MS = 1_000L
internal const val HOLD_MS = 1_000L
internal const val CHIP_MS = 5_000L

internal const val SUBTITLE_REPLAY_BUTTON_LABEL = "What was that?"
internal const val SUBTITLE_REPLAY_PILL_TEMPORARY = "Replaying · subtitles on"
internal const val SUBTITLE_REPLAY_PILL_ALREADY_ON = "Replaying"
internal const val SUBTITLE_REPLAY_PILL_UNAVAILABLE = "Replaying · no subtitles for this title"

/** One subtitle cue on the film clock. The end is exclusive. */
internal data class SubtitleReplayCue(val startMs: Long, val endMs: Long)

/** Move [targetMs] back to the start of the line on screen there, if it began recently enough. */
internal fun snapReplayStart(targetMs: Long, cues: List<SubtitleReplayCue>?): Long =
    cues.orEmpty()
        .filter {
            it.startMs <= targetMs && targetMs < it.endMs && targetMs - it.startMs <= MAX_SNAP_BACK_MS
        }
        .minOfOrNull { it.startMs }
        ?: targetMs

private const val WEBVTT_TIMESTAMP = """(?:(\d{1,6}):)?([0-5]\d):([0-5]\d)\.(\d{3})"""
private val webVttTiming =
    Regex("""[ \t]*$WEBVTT_TIMESTAMP[ \t]+-->[ \t]+$WEBVTT_TIMESTAMP(?:[ \t].*)?""")
private val webVttSignature = Regex("""WEBVTT(?:[ \t].*)?""")
private val webVttNonCueBlock = Regex("""(?:NOTE|STYLE|REGION)(?:[ \t].*)?""")

/** The cue timings of a WebVTT document, sorted by start. Text is not kept. */
internal fun webVttCueTimes(text: String): List<SubtitleReplayCue> {
    val lines = text.removePrefix("\uFEFF").replace("\r\n", "\n").replace('\r', '\n').split('\n')
    if (!webVttSignature.matches(lines.first())) return emptyList()
    val cues = mutableListOf<SubtitleReplayCue>()
    // A timing line is only ever the first line of a block, or the second after
    // a cue identifier; anything later is cue text.
    var lineInBlock = 0
    var skipBlock = true // the header
    for (line in lines) {
        if (line.isEmpty()) {
            lineInBlock = 0
            skipBlock = false
            continue
        }
        if (lineInBlock == 0 && webVttNonCueBlock.matches(line)) skipBlock = true
        if (!skipBlock && lineInBlock < 2 && "-->" in line) {
            webVttTiming.matchEntire(line)?.let { match ->
                val start = webVttMillis(match.groupValues, 1)
                val end = webVttMillis(match.groupValues, 5)
                if (end > start) cues += SubtitleReplayCue(start, end)
            }
            skipBlock = true
        }
        lineInBlock++
    }
    return cues.sortedBy { it.startMs }
}

private fun webVttMillis(groups: List<String>, first: Int): Long {
    val hours = groups[first].ifEmpty { "0" }.toLong()
    val minutes = groups[first + 1].toLong()
    val seconds = groups[first + 2].toLong()
    return ((hours * 60 + minutes) * 60 + seconds) * 1_000 + groups[first + 3].toLong()
}

internal enum class SubtitleReplayTrackKind { Text, Overlay, Burn }

internal data class SubtitleReplayTrack(
    val index: Long,
    val language: String?,
    val forced: Boolean,
    val kind: SubtitleReplayTrackKind,
)

/**
 * The track to show for a temporary replay, or null if none may be shown.
 * Forced and burn-only tracks are never picked.
 */
internal fun pickReplayTrack(
    tracks: List<SubtitleReplayTrack>,
    preferred: String?,
    audio: String?,
): Long? {
    val wanted = replayLanguage(preferred)?.takeUnless { it == "off" }
    val heard = replayLanguage(audio)
    fun languageRank(track: SubtitleReplayTrack): Int {
        val language = replayLanguage(track.language) ?: return 2
        return when (language) {
            wanted -> 0
            heard -> 1
            else -> 2
        }
    }
    return tracks
        .filter { !it.forced && it.kind != SubtitleReplayTrackKind.Burn }
        .minWithOrNull(compareBy(::languageRank, { it.kind }, { it.index }))
        ?.index
}

private fun replayLanguage(language: String?): String? =
    language?.trim()?.lowercase(Locale.ROOT)?.takeIf { it.isNotEmpty() }

/** What the replay did about subtitles when it began, or what the viewer has done since. */
internal enum class SubtitleReplaySubtitles { Temporary, AlreadyOn, Unavailable }

/** An active replay; no replay is a null state, so dropping it is how a replay is reset. */
internal data class SubtitleReplayState(
    /** Where the viewer was; playback reaching it again ends the replay. */
    val originMs: Long,
    val startMs: Long,
    val subtitles: SubtitleReplaySubtitles,
    /** A position below the origin has been seen since the latest begin. */
    val armed: Boolean,
)

internal data class SubtitleReplayBegin(
    val state: SubtitleReplayState?,
    val seekToMs: Long?,
    val enableTrack: Long?,
)

internal data class SubtitleReplayPosition(
    val state: SubtitleReplayState?,
    val ended: Boolean,
    val disableSubtitles: Boolean,
)

internal fun beginSubtitleReplay(
    state: SubtitleReplayState?,
    positionMs: Long,
    captionsOn: Boolean,
    candidate: Long?,
    cues: List<SubtitleReplayCue>?,
): SubtitleReplayBegin {
    if (state == null && positionMs < MIN_POSITION_MS) return SubtitleReplayBegin(null, null, null)
    val start = snapReplayStart((positionMs - REPLAY_MS).coerceAtLeast(0L), cues)
    if (state != null) {
        val again = state.copy(
            originMs = maxOf(state.originMs, positionMs),
            startMs = start,
            armed = false,
        )
        return SubtitleReplayBegin(again, start, null)
    }
    val subtitles = when {
        captionsOn -> SubtitleReplaySubtitles.AlreadyOn
        candidate != null -> SubtitleReplaySubtitles.Temporary
        else -> SubtitleReplaySubtitles.Unavailable
    }
    return SubtitleReplayBegin(
        state = SubtitleReplayState(positionMs, start, subtitles, armed = false),
        seekToMs = start,
        enableTrack = candidate.takeIf { subtitles == SubtitleReplaySubtitles.Temporary },
    )
}

/**
 * Feed one playback position. The replay ends on crossing the origin from
 * below, so a stale position from before the rewind landed cannot end it.
 */
internal fun subtitleReplayPosition(state: SubtitleReplayState?, ms: Long): SubtitleReplayPosition = when {
    state == null -> SubtitleReplayPosition(null, ended = false, disableSubtitles = false)
    ms < state.originMs ->
        SubtitleReplayPosition(state.copy(armed = true), ended = false, disableSubtitles = false)
    !state.armed -> SubtitleReplayPosition(state, ended = false, disableSubtitles = false)
    else -> SubtitleReplayPosition(
        state = null,
        ended = true,
        disableSubtitles = state.subtitles == SubtitleReplaySubtitles.Temporary,
    )
}

/** The viewer chose a subtitle selection themselves, so the replay no longer owns it. */
internal fun subtitleReplayUserChangedSubtitles(state: SubtitleReplayState?): SubtitleReplayState? =
    state?.copy(subtitles = SubtitleReplaySubtitles.AlreadyOn)

/** The player could not turn the picked track on: the replay goes on without subtitles, and says so. */
internal fun subtitleReplayEnableFailed(state: SubtitleReplayState?): SubtitleReplayState? =
    if (state?.subtitles == SubtitleReplaySubtitles.Temporary) {
        state.copy(subtitles = SubtitleReplaySubtitles.Unavailable)
    } else {
        state
    }

internal fun subtitleReplayPillLabel(state: SubtitleReplayState?): String? = when (state?.subtitles) {
    null -> null
    SubtitleReplaySubtitles.Temporary -> SUBTITLE_REPLAY_PILL_TEMPORARY
    SubtitleReplaySubtitles.AlreadyOn -> SUBTITLE_REPLAY_PILL_ALREADY_ON
    SubtitleReplaySubtitles.Unavailable -> SUBTITLE_REPLAY_PILL_UNAVAILABLE
}
