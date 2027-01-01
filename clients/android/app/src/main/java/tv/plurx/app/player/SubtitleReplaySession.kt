package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import java.io.IOException
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.plus
import kotlinx.coroutines.suspendCancellableCoroutine
import okhttp3.Call
import okhttp3.Callback
import okhttp3.Request
import okhttp3.Response
import tv.plurx.app.data.Net
import tv.plurx.app.data.PlaybackFileContext
import tv.plurx.app.data.Session
import tv.plurx.app.data.SubTrack

/*
 * What the library player holds for a subtitle replay
 * (docs/clients/SUBTITLE-REPLAY.md). The rules are SubtitleReplay.kt's.
 */

/**
 * One title's replay. It belongs to the presentation, above the [Controller]:
 * turning the replay's own track on can rebuild the plan and with it the
 * controller, and the replay has to be there afterwards.
 *
 * The replay's track is kept here and never in the viewer's retained choice,
 * so there is nothing to put back when the title changes or the player closes.
 */
@Stable
internal class SubtitleReplaySession {
    var state by mutableStateOf<SubtitleReplayState?>(null)
        private set
    private var temporary: SubtitleChoice? = null
    /** What was on when the replay turned its own track on: a forced track, or nothing. */
    private var before = SubtitleChoice(null)

    fun begin(
        positionMs: Long,
        captionsOn: Boolean,
        candidate: SubTrack?,
        cues: List<SubtitleReplayCue>?,
        current: SubtitleChoice = SubtitleChoice(null),
    ): SubtitleReplayBegin = beginSubtitleReplay(state, positionMs, captionsOn, candidate?.index, cues).also { begun ->
        if (begun.enableTrack != null) {
            temporary = candidate?.let { SubtitleChoice(it.index, it.downloaded_subtitle_id) }
            before = current
        }
        state = begun.state
    }

    /** The player refused the track. */
    fun enableFailed() {
        state = subtitleReplayEnableFailed(state)
    }

    fun viewerChangedSubtitles() {
        state = subtitleReplayUserChangedSubtitles(state)
    }

    /**
     * Feeds one position; answers what to go back to when the replay's own
     * track has to go off now, and null when nothing changes.
     *
     * A replay that found no subtitles turned none on, so captions showing
     * during it are the viewer's, made here or found in the file: choices that
     * are not server tracks and never reach the retained one.
     */
    fun observe(positionMs: Long, captionsOn: Boolean): SubtitleChoice? {
        if (captionsOn && state?.subtitles == SubtitleReplaySubtitles.Unavailable) viewerChangedSubtitles()
        val answer = subtitleReplayPosition(state, positionMs)
        state = answer.state
        return before.takeIf { answer.disableSubtitles }
    }

    /** What a rebuilt plan and controller show: the replay's own track while it is up, else the viewer's choice. */
    fun shown(viewers: SubtitleChoice?): SubtitleChoice? =
        if (state?.subtitles == SubtitleReplaySubtitles.Temporary) temporary else viewers
}

/** What turning each track on would do now. One that [Controller.switchSubtitle] would refuse is left out. */
internal fun subtitleReplayTracks(
    tracks: List<SubTrack>,
    deliveredRange: String?,
    delivery: (SubTrack) -> SubtitleDelivery,
): List<SubtitleReplayTrack> = tracks.filterNot { subtitleBurnWouldDiscardHdr(it, deliveredRange) }.map { track ->
    SubtitleReplayTrack(
        index = track.index,
        language = DeviceCaptionLanguage.normalized(track.language),
        forced = isForcedSubtitle(track),
        kind = when (delivery(track)) {
            SubtitleDelivery.Burn -> SubtitleReplayTrackKind.Burn
            SubtitleDelivery.BitmapOverlay -> SubtitleReplayTrackKind.Overlay
            SubtitleDelivery.Plan, SubtitleDelivery.NativeSession -> SubtitleReplayTrackKind.Text
        },
    )
}

/** The title's own tracks the shared-library player offers: the ones another server can render as text. */
internal fun sharedOfferedSubtitles(tracks: List<SubTrack>): List<SubTrack> =
    tracks.filter { it.native == true && it.index in 0..1024 }

/**
 * Whether the shared-library player already shows captions: ones [made] from the
 * soundtrack, or a chosen track that is not forced. A choice the plan no longer
 * lists counts as on, so a replay never covers something it cannot name.
 */
internal fun sharedReplayCaptionsOn(tracks: List<SubTrack>, chosen: Int?, made: Boolean): Boolean =
    made || chosen != null && tracks.firstOrNull { it.index == chosen.toLong() }?.let(::isForcedSubtitle) != true

/** The offered track a shared-library replay turns on. All are native text, so none costs more to leave. */
internal fun sharedReplayCandidate(tracks: List<SubTrack>, preferred: String?, audio: String?): SubTrack? {
    val offered = sharedOfferedSubtitles(tracks)
    val pick = pickReplayTrack(
        subtitleReplayTracks(offered, deliveredRange = null) { SubtitleDelivery.NativeSession },
        preferred = DeviceCaptionLanguage.normalized(preferred),
        audio = DeviceCaptionLanguage.normalized(audio),
    )
    return offered.firstOrNull { it.index == pick }
}

/**
 * The track a shared-library replay turned on, and what it has to put back;
 * null for [replaced] is subtitles off. [asks] counts the times it has been
 * asked back.
 */
internal data class SharedReplayLoan(val track: Int, val replaced: Int?, val asks: Int = 0)

/**
 * One look at a loan: how it stands now, the subtitle to [ask] the other
 * server for, and whether the track was [refused] the replay.
 */
internal data class SharedLoanStep(val loan: SharedReplayLoan?, val ask: Boolean = false, val subtitle: Int? = null, val refused: Boolean = false)

/**
 * The other server answers when it answers, so a loan is followed by what is
 * [selected] once nothing is [settling], never by what was asked.
 *
 * While the replay is [lending] the track, an ask that settled without it was
 * refused. Once the replay is over the track is asked back at once, which
 * also overtakes a loan still on its way. If it is still on the picture when
 * that has settled, Off is asked once more: the replay's own track has to go
 * even where the old one will not come back. After that the loan stands, so
 * the track is never taken for the viewer's.
 */
internal fun sharedReplayLoanStep(loan: SharedReplayLoan?, lending: Boolean, settling: Boolean, selected: Int?): SharedLoanStep = when {
    loan == null -> SharedLoanStep(null)
    lending -> SharedLoanStep(loan, refused = !settling && selected != loan.track)
    loan.asks == 0 -> SharedLoanStep(loan.copy(asks = 1), ask = true, subtitle = loan.replaced)
    settling -> SharedLoanStep(loan)
    selected != loan.track -> SharedLoanStep(null)
    loan.asks == 1 -> SharedLoanStep(loan.copy(asks = 2), ask = true, subtitle = null)
    else -> SharedLoanStep(loan)
}

/**
 * [pickReplayTrack], and then among the tracks of the language it picked, one
 * that [returns] to the forced track on now without a reopen, if there is any.
 */
internal fun pickReturningReplayTrack(
    tracks: List<SubtitleReplayTrack>,
    preferred: String?,
    audio: String?,
    returns: (Long) -> Boolean,
): Long? {
    val pick = pickReplayTrack(tracks, preferred, audio) ?: return null
    if (returns(pick)) return pick
    val language = tracks.first { it.index == pick }.language
    return pickReplayTrack(tracks.filter { it.language == language && returns(it.index) }, preferred, audio) ?: pick
}

/**
 * Cue timings by WebVTT path, asked for only once a replay is showing that
 * track: a server may have to extract the whole track to answer. Each path is
 * asked for once; without an answer a replay is simply not snapped.
 */
internal class SubtitleReplayCues(
    scope: CoroutineScope,
    private val load: suspend (String) -> List<SubtitleReplayCue>? = { path ->
        Net.client.newCall(Request.Builder().url(Session.url(path)).build()).subtitleReplayCues()
    },
) {
    private val job = SupervisorJob(scope.coroutineContext[Job])
    private val scope = scope + job
    private val asked = mutableSetOf<String>()
    private val times = mutableMapOf<String, List<SubtitleReplayCue>>()

    fun timesFor(path: String?): List<SubtitleReplayCue>? = times[path]

    /** The title is gone, and a request still out goes with it. */
    fun cancel() = job.cancel()

    fun request(path: String?) {
        if (path == null || !asked.add(path)) return
        scope.launch {
            try {
                load(path)?.let { times[path] = it }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                // No timings: the replay starts at its plain 30 seconds.
            }
        }
    }
}

/** Cancelling ends the request itself, and with it the server's work on the track. */
internal suspend fun Call.subtitleReplayCues(): List<SubtitleReplayCue>? = suspendCancellableCoroutine { waiting ->
    waiting.invokeOnCancellation { cancel() }
    enqueue(object : Callback {
        override fun onFailure(call: Call, e: IOException) = waiting.resumeWithException(e)

        override fun onResponse(call: Call, response: Response) = waiting.resumeWith(runCatching {
            response.use { if (it.isSuccessful) it.body?.string()?.let(::webVttCueTimes) else null }
        })
    })
}

/** A subtitle track of this file as WebVTT. A downloaded one is named by its own id, which outlives its index. */
internal fun subtitleVttPath(context: PlaybackFileContext, track: SubTrack): String {
    val id = track.downloaded_subtitle_id
    return if (id != null && context.reference == null) context.path("subs/stored.vtt", mapOf("track_id" to id))
    else context.path("subs/${track.index}.vtt")
}

internal const val SUBTITLE_REPLAY_HINT = "Missed it? Hold OK to replay with subtitles"

/** The hint after a skip back: it goes with the controls, and gives way to the chips above the timeline. */
internal fun replayHintOnScreen(
    skippedBack: Boolean,
    controlsVisible: Boolean,
    panel: PlayerPanel?,
    markerOffered: Boolean,
    enhancementOffered: Boolean,
    replaying: Boolean,
    scrubbing: Boolean,
): Boolean = skippedBack && controlsVisible && panel == null && !markerOffered && !enhancementOffered && !replaying && !scrubbing

@Composable
internal fun ReplayHint(modifier: Modifier = Modifier) = ReplayLabel(SUBTITLE_REPLAY_HINT, modifier.testTag("player-replay-hint"))

/** What the replay is doing, over the picture. */
@Composable
internal fun ReplayPill(state: SubtitleReplayState?, modifier: Modifier = Modifier) {
    subtitleReplayPillLabel(state)?.let { ReplayLabel(it, modifier.testTag("player-replay-pill")) }
}

/** Words on the picture; nothing here takes focus. */
@Composable
private fun ReplayLabel(text: String, modifier: Modifier) = Text(
    text,
    color = Color.White,
    fontWeight = FontWeight.SemiBold,
    style = MaterialTheme.typography.labelLarge,
    maxLines = 1,
    modifier = modifier.background(Color.Black.copy(alpha = 0.75f), CircleShape).padding(horizontal = 14.dp, vertical = 7.dp),
)
