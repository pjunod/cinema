@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
@file:kotlin.OptIn(androidx.compose.ui.ExperimentalComposeUiApi::class)

package tv.plurx.app.player

import tv.plurx.app.remote.*
import kotlinx.serialization.json.*
import java.util.UUID

import android.Manifest
import android.content.Context
import android.hardware.display.DisplayManager
import android.os.Handler
import android.os.Looper
import android.app.PictureInPictureParams
import android.content.pm.PackageManager
import android.graphics.Rect
import android.os.Build
import android.util.Log
import android.util.Rational
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.ClosedCaption
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Flag
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Replay
import androidx.compose.material.icons.filled.SkipNext
import androidx.compose.material.icons.filled.PictureInPictureAlt
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.filled.VerticalSplit
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import tv.plurx.app.data.SharedItems
import tv.plurx.app.data.linkFit
import tv.plurx.app.data.limitDecision
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.geometry.Rect as ComposeRect
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.Player
import androidx.media3.common.VideoSize
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.ui.AspectRatioFrameLayout
import androidx.media3.ui.PlayerView
import androidx.core.app.PictureInPictureModeChangedInfo
import androidx.core.util.Consumer
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.text.SimpleDateFormat
import java.util.Locale
import kotlin.math.roundToInt
import tv.plurx.app.BuildConfig
import tv.plurx.app.data.AudioTrack
import tv.plurx.app.data.DynamicRange
import tv.plurx.app.data.AudioOutputRoute
import tv.plurx.app.data.PresentationTarget
import tv.plurx.app.data.Caps
import tv.plurx.app.data.Decision
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.Marker
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.PlaybackSessionStatus
import tv.plurx.app.data.SentStream
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.Rung
import tv.plurx.app.data.Session
import tv.plurx.app.data.SubTrack
import tv.plurx.app.ui.AppViewModel
import tv.plurx.app.ui.FormFactor
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.LocalEncoreTv
import tv.plurx.app.ui.PlaybackTarget
import tv.plurx.app.ui.catchingUnlessCancelled
import tv.plurx.app.ui.currentFormFactor
import tv.plurx.app.ui.components.EnhancementJobRef
import tv.plurx.app.ui.components.LoadingBox
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.MediaFactChip
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.components.dynamicRangeLabel
import tv.plurx.app.ui.components.enhancementLines
import tv.plurx.app.ui.components.enhancementSummary
import tv.plurx.app.ui.components.formatTime
import tv.plurx.app.ui.components.encoreCompact
import tv.plurx.app.ui.components.playerMediaFacts
import tv.plurx.app.ui.components.sourceDynamicRange
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Surface
import tv.plurx.app.ui.theme.VideoChrome
import tv.plurx.app.ui.theme.Palette

// Each accepted load owns a new controller, even when a refreshed session's
// decision fields match and only its newly generated HLS master has changed.
private class Plan(
    override val title: String,
    val subtitle: String?,
    val releaseDate: String?,
    val overview: String?,
    override val durationMs: Long,
    override val videoCodec: String?,
    override val fileId: Long,
    override val playUrl: String,
    override val mode: String,
    override val requiresHls: Boolean,
    override val sourceHeight: Int?,
    override val sourceFrameRate: Double?,
    override val aac: Boolean,
    override val preserveDolbyVision: Boolean,
    override val deliveredDynamicRange: String?,
    override val deliveredDolbyVisionProfile: Int?,
    override val deliveredHdr10Plus: String? = null,
    override val burnKeepsHdr10: Boolean = false,
    override val enhancement: tv.plurx.app.data.PlaybackEnhancement?,
    /** Both protocol spellings from the route probe that produced the plan. */
    val legacyCaps: Map<String, String>,
    val decisionCaps: DeviceCaps,
    override val audioOutputRoute: AudioOutputRoute?,
    /**
     * `delivery.audio` — the audio index this plan already carries. Executed as
     * given rather than re-derived: it is what the server actually applied to
     * the remux URL, and what the HLS session body has to repeat.
     */
    val deliveryAudio: Long?,
    val markers: List<Marker>,
    val reasons: List<String>,
    val videoWidth: Int?,
    val videoHeight: Int?,
    val source: MediaFileDto?,
    override val audio: List<AudioTrack>,
    override val subtitles: List<SubTrack>,
    val ladder: List<Rung>,
    override val qualityCandidates: List<tv.plurx.app.data.QualityCandidate>,
    override val qualityCandidateId: String?,
    override val displayAwareAutoProtocol: String?,
    val declaredOffsetMs: Long?,
    val progressOffsetMs: Long,
    val itemDurationMs: Long?,
    val nextAudiobookPartId: Long?,
    override val isAudioOnly: Boolean,
    /** Quality captured by the exact request that produced this plan. */
    override val requestedQuality: PlaybackQuality,
    /**
     * The decision's `sent_stream` (API §9.7): what a direct-play response
     * sends. HLS sessions describe theirs on the session status instead.
     */
    val decisionSentStream: kotlinx.serialization.json.JsonElement? = null,
    /** The poster the listening view shows. */
    val artwork: String? = null,
    /** Series metadata already returned with the playing episode. */
    val series: tv.plurx.app.data.Item? = null,
) : PlanLike {
    fun globalPosition(localPositionMs: Long): Long =
        audiobookGlobalPosition(localPositionMs, progressOffsetMs)
    val progressDurationMs: Long get() = itemDurationMs ?: durationMs
}

internal class PlanLoadException(
    val stage: String,
    cause: Throwable,
) : Exception(cause)

private suspend fun <T> planLoadStage(stage: String, block: suspend () -> T): T = try {
    block()
} catch (cancelled: CancellationException) {
    throw cancelled
} catch (error: Exception) {
    throw PlanLoadException(stage, error)
}

private suspend fun loadPlan(
    vm: AppViewModel,
    itemId: Long,
    fileId: Long,
    tracks: PreplayTracks,
    requestedQuality: PlaybackQuality,
    presentationTarget: PresentationTarget?,
    audioOffsetMs: Long,
    retainedPeak: tv.plurx.app.data.DisplayCaps?,
): Plan {
    val detail = planLoadStage("item_detail") { vm.itemDetail(itemId) }
    // The pre-play choice reaches the *first* decision, so the plan that comes
    // back already carries it. Starting on the policy default and switching
    // afterwards is what criterion 4 forbids: it is a visible re-buffer to
    // apply something the viewer chose before playback began.
    val playbackDecision = planLoadStage("decision") {
        vm.playbackDecision(fileId, tracks, requestedQuality, presentationTarget, audioOffsetMs, retainedPeak = retainedPeak)
    }
    val decision: Decision = playbackDecision.decision
    val file = detail.files.firstOrNull { it.id == fileId } ?: detail.files.firstOrNull()
    val mode = decision.delivery?.mode ?: when (decision.method) {
        "direct_play" -> "direct"
        "remux" -> "remux"
        else -> "transcode"
    }
    return planLoadStage("plan") {
        Plan(
            title = detail.item.title,
            subtitle = playerSubtitle(detail.item),
            releaseDate = playerDateLabel(detail.item.air_date, detail.item.year),
            overview = detail.item.overview,
            durationMs = file?.duration_ms ?: detail.item.runtime_ms ?: 0L,
            videoCodec = decision.source?.video_codec ?: file?.video_codec,
            fileId = fileId,
            playUrl = Session.url(decision.delivery?.url ?: decision.play_url),
            mode = mode,
            requiresHls = decision.delivery?.requires_hls ?: false,
            // The decision's own reading of the source: the number every height
            // promise is made of. The item's file row is the fallback for a
            // server too old to send `source`.
            sourceHeight = (decision.source?.height ?: file?.height)?.toInt(),
            sourceFrameRate = parseFrameRateRational(decision.source?.frame_rate),
            aac = decision.delivery?.aac ?: decision.transcode_audio,
            // Direct delivery has no remux-specific field, but the flattened
            // decision still says whether these exact source bytes are DV. Keep
            // that fact so a decoder failure can try a DV-preserving MP4 remux
            // before the final SDR compatibility transcode.
            preserveDolbyVision = decision.delivery?.preserve_dolby_vision
                ?: decision.preserve_dolby_vision,
            deliveredDynamicRange = decision.delivered_dynamic_range,
            deliveredDolbyVisionProfile = decision.delivered_dolby_vision_profile,
            deliveredHdr10Plus = decision.delivered_hdr10plus,
            burnKeepsHdr10 = decision.subtitle_burn_keeps_hdr10,
            enhancement = tv.plurx.app.data.PlaybackEnhancement.fromJson(decision.enhancement),
            legacyCaps = playbackDecision.capabilities.legacyQuery,
            decisionCaps = playbackDecision.capabilities.document,
            audioOutputRoute = playbackDecision.capabilities.audioOutputRoute,
            deliveryAudio = decision.delivery?.audio,
            markers = decision.markers,
            reasons = decision.reasons,
            videoWidth = file?.width?.toInt(),
            videoHeight = file?.height?.toInt(),
            source = file,
            audio = decision.audio,
            subtitles = decision.subtitles,
            ladder = if (decision.display_aware_auto_protocol == "route-v1" && decision.quality_candidates.isNotEmpty()) {
                tv.plurx.app.data.manualCatalogHeights(decision.quality_candidates).map { Rung(height = it) }
            } else decision.ladder,
            qualityCandidates = decision.quality_candidates,
            qualityCandidateId = decision.quality_candidate_id,
            displayAwareAutoProtocol = decision.display_aware_auto_protocol,
            declaredOffsetMs = decision.declared_offset_ms,
            progressOffsetMs = if (detail.item.isAudiobook) file?.part_offset_ms ?: 0L else 0L,
            itemDurationMs = if (detail.item.isAudiobook) detail.item.runtime_ms else null,
            nextAudiobookPartId = if (detail.item.isAudiobook) {
                nextAudiobookPartId(detail.files, fileId)
            } else null,
            isAudioOnly = detail.item.isAudiobook,
            requestedQuality = requestedQuality,
            decisionSentStream = decision.sent_stream,
            artwork = tv.plurx.app.ui.components.imageUrl(detail.item.poster ?: detail.item.backdrop),
            series = detail.ancestors.firstOrNull { it.kind == "show" },
        )
    }
}

internal fun audiobookGlobalPosition(localPositionMs: Long, partOffsetMs: Long): Long =
    partOffsetMs.coerceAtLeast(0L) + localPositionMs.coerceAtLeast(0L)

internal fun nextAudiobookPartId(files: List<MediaFileDto>, currentFileId: Long): Long? {
    val index = files.indexOfFirst { it.id == currentFileId }
    return if (index >= 0) files.drop(index + 1).firstOrNull { it.available }?.id else null
}

internal fun playerSubtitle(item: tv.plurx.app.data.Item): String? = buildList {
    item.show_title?.takeIf { it.isNotBlank() }?.let(::add)
    if (item.season_number != null && item.episode_number != null) {
        add("S${item.season_number}E${item.episode_number}")
    }
}.takeIf { it.isNotEmpty() }?.joinToString("   ·   ")

internal fun playerDateLabel(airDate: String?, year: Int?): String? {
    val raw = airDate?.trim().orEmpty()
    if (raw.isNotEmpty()) {
        val parsed = runCatching {
            SimpleDateFormat("yyyy-MM-dd", Locale.US).apply { isLenient = false }
                .parse(raw.take(10))
        }.getOrNull()
        if (parsed != null) {
            return SimpleDateFormat("MMM d, yyyy", Locale.US).format(parsed)
        }
        return raw
    }
    return year?.toString()
}

internal fun playerRuntimeLabel(milliseconds: Long): String {
    val totalMinutes = milliseconds / 60_000
    val hours = totalMinutes / 60
    val minutes = totalMinutes % 60
    return if (hours > 0) "${hours}h ${minutes}m" else "${minutes}m"
}

internal enum class PlayerPanel { Tracks, Settings, Info }
internal enum class TrackMenuOrigin {
    Local, Companion;

    // The physical D-pad needs TrackMenu, which loads AI options. Only the
    // paired companion uses the TV's restricted list of remote choices.
    fun remoteMenu(television: Boolean): RemoteTrackMenuKind? =
        if (this == Companion && television) RemoteTrackMenuKind.All else null
}

internal enum class RemoteTrackMenuKind(val wireName: String) {
    All("all"), Audio("audio"), Subtitles("subtitles"), Quality("quality");
    companion object { fun fromWire(kind: String) = entries.firstOrNull { it != All && it.wireName == kind } }
}

internal enum class PlayerControlId {
    /** "What was that?", the subtitle replay; a television's library player only. */
    Replay,
    SkipBack30,
    SkipBack,
    PlayPause,
    SkipForward,
    SkipForward30,
    Tracks,
    Settings,
    Info,
    PictureInPicture,
    Timeline,
    Marker,
    /** The pending upgrade's chip, among the facts above the timeline. */
    Enhancement,
    /** Encore's own Audio control; the other layouts reach audio through [Tracks]. */
    Audio,
    /** Encore's Quality control, for a title from another server. */
    Quality,
    ;

    val isTransport: Boolean get() = this !in setOf(Timeline, Marker, Enhancement)
}

/** A marker the player offers to skip; one it skips by itself shows no chip. */
internal fun List<Marker>.offeredAt(positionMs: Long, autoSkip: Boolean): Marker? =
    firstOrNull { positionMs in it.start_ms until it.end_ms }?.takeUnless { autoSkip && it.isAutoSkipEligible }

/** What Up from the timeline reaches, or null when nothing is shown above it. */
internal fun aboveTimeline(markerOffered: Boolean, enhancementPending: Boolean): PlayerControlId? = when {
    markerOffered -> PlayerControlId.Marker
    enhancementPending -> PlayerControlId.Enhancement
    else -> null
}

internal class PlayerControlFocus {
    val replay = FocusRequester()
    val skipBack30 = FocusRequester()
    val skipBack = FocusRequester()
    val playPause = FocusRequester()
    val skipForward = FocusRequester()
    val skipForward30 = FocusRequester()
    val tracks = FocusRequester()
    val settings = FocusRequester()
    val info = FocusRequester()
    val pictureInPicture = FocusRequester()
    val timeline = FocusRequester()
    val marker = FocusRequester()
    val enhancement = FocusRequester()
    val audio = FocusRequester()
    val quality = FocusRequester()

    fun requester(control: PlayerControlId): FocusRequester = when (control) {
        PlayerControlId.Replay -> replay
        PlayerControlId.SkipBack30 -> skipBack30
        PlayerControlId.SkipBack -> skipBack
        PlayerControlId.PlayPause -> playPause
        PlayerControlId.SkipForward -> skipForward
        PlayerControlId.SkipForward30 -> skipForward30
        PlayerControlId.Tracks -> tracks
        PlayerControlId.Settings -> settings
        PlayerControlId.Info -> info
        PlayerControlId.PictureInPicture -> pictureInPicture
        PlayerControlId.Timeline -> timeline
        PlayerControlId.Marker -> marker
        PlayerControlId.Enhancement -> enhancement
        PlayerControlId.Audio -> audio
        PlayerControlId.Quality -> quality
    }
}

internal enum class PlaybackStatsMode(val storageValue: String, val label: String) {
    Mini("mini", "Compact"),
    Standard("standard", "Overview"),
    Details("details", "Details"),
    Debug("debug", "Diagnostics"),
    ;

    companion object {
        fun fromStorage(value: String?): PlaybackStatsMode = entries.firstOrNull {
            it.storageValue == value
        } ?: Standard
    }
}

private const val MAX_PIP_ASPECT_RATIO = 2.39

/** Returns an Android-supported PiP aspect ratio, using 16:9 when media metadata is unusable. */
internal fun calculatePipAspectRatio(
    width: Int,
    height: Int,
    pixelWidthHeightRatio: Float = 1f,
): Rational {
    if (width <= 0 || height <= 0 || !pixelWidthHeightRatio.isFinite() || pixelWidthHeightRatio <= 0f) {
        return Rational(16, 9)
    }

    val adjustedWidth = (width.toDouble() * pixelWidthHeightRatio).roundToInt()
    if (adjustedWidth <= 0) return Rational(16, 9)

    val aspectRatio = adjustedWidth.toDouble() / height
    val minimumAspectRatio = 1.0 / MAX_PIP_ASPECT_RATIO
    return if (aspectRatio in minimumAspectRatio..MAX_PIP_ASPECT_RATIO) {
        Rational(adjustedWidth, height)
    } else {
        Rational(16, 9)
    }
}

private fun pictureInPictureParams(
    aspectRatio: Rational,
    sourceRect: Rect?,
    autoEnter: Boolean,
): PictureInPictureParams? {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return null

    val builder = PictureInPictureParams.Builder().setAspectRatio(aspectRatio)
    if (sourceRect != null && !sourceRect.isEmpty) builder.setSourceRectHint(sourceRect)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        builder
            .setAutoEnterEnabled(autoEnter)
            .setSeamlessResizeEnabled(true)
    }
    return builder.build()
}

private fun setPictureInPictureParams(
    activity: android.app.Activity,
    params: PictureInPictureParams?,
) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && params != null) {
        activity.setPictureInPictureParams(params)
    }
}

private fun enterPictureInPicture(
    activity: android.app.Activity,
    params: PictureInPictureParams?,
) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && params != null) {
        activity.enterPictureInPictureMode(params)
    }
}

private fun isInPictureInPicture(activity: android.app.Activity): Boolean =
    Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && activity.isInPictureInPictureMode

@Composable
fun PlayerScreen(
    vm: AppViewModel,
    itemId: Long,
    fileId: Long,
    startMs: Long,
    /**
     * What the viewer chose on the detail screen, before pressing play. It is a
     * property of this one playback: nothing here writes a server setting, and
     * the next item starts from its own route with no memory of it.
     */
    preplayTracks: PreplayTracks = PreplayTracks.NONE,
    returnChannelId: String? = null,
    onReturnToChannel: () -> Unit = {},
    onPlayNext: (PlaybackTarget) -> Unit,
    onUpNextSeries: ((Long) -> Unit)? = null,
    onExit: () -> Unit,
) {
    fun exitBeforePlayer(origin: PlaybackExitOrigin) {
        vm.postPlaybackDiagnostic(PlaybackClientLog(level = "info", event = "playback_exit_requested",
            message = "Playback exit requested before player attachment.", fileId = fileId,
            detail = playbackExitDetail(origin), ua = "Android Media3"))
        onExit()
    }
    // The sleep timer, listening and the bedside view live as long as this
    // screen, through loading and every replan; the next item continues them.
    HoldPlaybackCarry()
    // The control channel, the session and the transfer measurements of a
    // delivery are bound to the API origin, so it stays put while this is open.
    // Media keeps its own per-stream failover.
    tv.plurx.app.ui.HoldApiOrigin()
    val presentationLifecycle = LocalLifecycleOwner.current
    var presentationTarget by remember(itemId, fileId) { mutableStateOf<PresentationTarget?>(null) }
    var presentationRevision by remember(itemId, fileId) { mutableLongStateOf(0L) }
    var plan by remember(itemId, fileId) { mutableStateOf<Plan?>(null) }
    // The presentation survives quality reloads, including an Unknown peak.
    var admittedDisplayPeak by remember(itemId, fileId) {
        mutableStateOf<tv.plurx.app.data.DisplayCaps?>(null)
    }
    var failed by remember(itemId, fileId) { mutableStateOf(false) }
    var generation by remember(itemId, fileId) { mutableIntStateOf(0) }
    var resumeAt by remember(itemId, fileId) { mutableLongStateOf(startMs) }
    var startReason by remember(itemId, fileId) {
        mutableStateOf(if (startMs > 0) "resume" else "cold-start")
    }
    var attemptOpenedAtMs by remember(itemId, fileId) { mutableLongStateOf(monotonicNowMs()) }
    var requestedQuality by remember(itemId, fileId) {
        mutableStateOf(vm.preferences.value.playbackQuality)
    }
    // Survives the plan, like the A/V correction beside it: a quality change
    // reloads the plan and rebuilds the controller, and the viewer's audio and
    // subtitle picks must come back with them.
    var playbackAudioOffset by remember(itemId, fileId) { mutableLongStateOf(0) }
    // Seeded from the pre-play choice, so a quality change mid-playback keeps
    // the tracks the viewer picked on the detail screen rather than falling
    // back to the server's policy default.
    var playbackAudio by remember(itemId, fileId) { mutableStateOf(preplayTracks.audio) }
    var playbackSubtitle by remember(itemId, fileId) {
        mutableStateOf(preplayTracks.subtitle)
    }
    val progressiveCaptionIntent = remember(itemId, fileId) { ProgressiveCaptionIntent() }
    DisposableEffect(progressiveCaptionIntent) { onDispose { progressiveCaptionIntent.retire() } }
    val captionScope = rememberCoroutineScope()
    val deviceCaptions = remember(itemId, fileId) { DeviceCaptionSession(captionScope) }
    DisposableEffect(deviceCaptions) { onDispose { deviceCaptions.retire() } }
    val subtitleTextIntent = remember(itemId, fileId) { SubtitleTextTranslationIntent() }
    val replay = remember(itemId, fileId) { SubtitleReplaySession() }
    val replayCues = remember(itemId, fileId) { SubtitleReplayCues(captionScope) }
    DisposableEffect(replayCues) { onDispose { replayCues.cancel() } }
    // Identity and outstanding destination belong to the presentation. A
    // quality change replaces both the plan and Controller, but not the viewer
    // or the seek that caused the replacement.
    val playbackIntent = remember(itemId, fileId) {
        PlaybackIntent(initialQuality = vm.preferences.value.playbackQuality)
    }
    // The player a quality change builds must not try again the sound output
    // that just failed to start for this presentation.
    val tunnelingRefusals = remember(itemId, fileId) { TunnelingRefusals() }

    tv.plurx.app.ui.ImmersiveSystemBars()

    LaunchedEffect(itemId, fileId, generation) {
        failed = false
        // Anchor TTFF before the detail and decision requests. This is the
        // Android equivalent of the web click timestamp, not merely decoder
        // preparation latency.
        attemptOpenedAtMs = monotonicNowMs()
        try {
            // Wait only for the actual player container's first layout. A
            // hidden/unlaid-out surface remains unknown rather than using the panel.
            val measuredTarget = withTimeoutOrNull(250L) {
                snapshotFlow { presentationTarget }.first { it != null }
            }?.takeIf {
                presentationLifecycle.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
            }
            val loadedPlan = loadPlan(
                vm,
                itemId,
                fileId,
                PreplayTracks(audio = playbackAudio, subtitle = replay.shown(playbackSubtitle)),
                requestedQuality = requestedQuality,
                presentationTarget = measuredTarget,
                audioOffsetMs = playbackAudioOffset,
                retainedPeak = admittedDisplayPeak,
            )
            if (admittedDisplayPeak == null) admittedDisplayPeak = loadedPlan.decisionCaps.display
            plan = loadedPlan
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            val failure = error as? PlanLoadException
            val cause = failure?.cause ?: error
            val stage = failure?.stage ?: "unknown"
            postPlaybackClientLog(
                this,
                planLoadFailureEvent(fileId, startReason, stage, cause),
            )
            Log.w(
                "plurx-playback",
                "file=$fileId playback plan failed stage=$stage type=${cause.javaClass.simpleName}",
                cause,
            )
            failed = true
        }
    }

    Box(Modifier.fillMaxSize().background(Color.Black).onGloballyPositioned { coordinates ->
        // Compose layout sizes are physical backing pixels, before FIT letterboxing.
        val visible = coordinates.isAttached && !coordinates.boundsInWindow().isEmpty &&
            presentationLifecycle.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
        val width = coordinates.size.width
        val height = coordinates.size.height
        if (!visible || width !in 1..16384 || height !in 1..16384) {
            presentationTarget = null
        } else if (presentationTarget?.width_px != width || presentationTarget?.height_px != height) {
            presentationRevision = (presentationRevision + 1L).coerceAtMost(9_007_199_254_740_991L)
            presentationTarget = PresentationTarget(width, height, presentationRevision)
        }
    }) {
        when {
            failed -> PlaybackFailed(
                fault = preplayerStoppedFault("Couldn't start playback."),
                onAction = { action ->
                    if (action == SurfaceAction.Retry) {
                        startReason = "fallback"
                        generation++
                    } else {
                        exitBeforePlayer(PlaybackExitOrigin.PlanFailure)
                    }
                },
            )
            plan == null -> {
                LoadingBox()
                BackChip { exitBeforePlayer(PlaybackExitOrigin.LoadingBack) }
            }
            else -> PlayerContent(
                vm = vm,
                itemId = itemId,
                plan = plan!!,
                startMs = resumeAt,
                startReason = startReason,
                attemptOpenedAtMs = attemptOpenedAtMs,
                playbackIntent = playbackIntent,
                tunnelingRefusals = tunnelingRefusals,
                presentationTarget = presentationTarget,
                audioOffsetMs = playbackAudioOffset,
                onAudioOffsetChanged = { playbackAudioOffset = it },
                // The plan's own answer wins over the request that produced it:
                // `delivery.audio` is the index the server actually applied,
                // and the HLS session body has to repeat exactly that.
                retainedAudio = plan!!.deliveryAudio ?: playbackAudio,
                onAudioChanged = { playbackAudio = it },
                retainedSubtitle = replay.shown(playbackSubtitle),
                progressiveCaptionIntent = progressiveCaptionIntent,
                subtitleTextIntent = subtitleTextIntent,
                deviceCaptions = deviceCaptions,
                // Every choice the viewer makes of a server track, Off, AI or
                // device captions is kept here, and a replay's own track never is.
                onSubtitleChanged = {
                    playbackSubtitle = it
                    replay.viewerChangedSubtitles()
                },
                replay = replay,
                replayCues = replayCues,
                onStoredPlan = refresh@{ incumbent, choice, id, embeddedIndex ->
                    val previous = plan ?: return@refresh
                    val refreshed = loadPlan(vm, itemId, fileId, PreplayTracks(playbackAudio, SubtitleChoice(null)),
                        requestedQuality, presentationTarget, playbackAudioOffset, admittedDisplayPeak)
                    if (plan !== previous || !incumbent.progressiveCaptions.ownsAI(choice)) return@refresh
                    val stored = refreshed.subtitles.singleOrNull { it.matchesAITrack(id, embeddedIndex) } ?: return@refresh
                    choice.storedTrack = stored
                    resumeAt = incumbent.positionForPlaybackIntent()
                    startReason = "ai-subtitles"
                    attemptOpenedAtMs = monotonicNowMs()
                    progressiveCaptionIntent.prepareOwnerTransfer()
                    plan = refreshed
                },
                onReload = { position, reason, quality ->
                    progressiveCaptionIntent.prepareOwnerTransfer()
                    resumeAt = position
                    startReason = reason
                    requestedQuality = quality
                    plan = null
                    generation++
                },
                onPlayNext = { target ->
                    PlaybackCarry.handOn()
                    onPlayNext(target)
                },
                onUpNextSeries = onUpNextSeries,
                onExit = onExit,
            )
        }
        if (returnChannelId != null) {
            TvButton(
                onClick = onReturnToChannel,
                modifier = Modifier.align(Alignment.TopEnd).padding(16.dp),
            ) { Text("Return to channel") }
        }
    }
}

/**
 * A blocking surface the viewer has to answer: the `exhausted` prompt or a
 * `stopped` terminal (PLAYBACK-SURFACE-CONTRACT.md §3.1).
 *
 * Opaque, because the player behind it is stopped by the time this is drawn —
 * the recovery owner stops it before raising, and the presenter refuses to
 * render the fault at all otherwise. The transparent version of this view over
 * a stream that was still playing is the defect the contract exists to close.
 */
@Composable
private fun PlaybackFailed(
    fault: PlaybackFault,
    onAction: (SurfaceAction) -> Unit,
) {
    val firstFocusRequester = remember { FocusRequester() }
    val actions = surfaceActions(fault)
    RequestInitialFocus(firstFocusRequester, enabled = actions.isNotEmpty())
    Column(
        Modifier.fillMaxSize().background(Color.Black),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        fault.title?.let { title ->
            Text(title, color = Color.White, fontWeight = FontWeight.SemiBold)
            Spacer(Modifier.size(8.dp))
        }
        fault.detail?.let { detail -> Text(detail, color = Color.White) }
        Spacer(Modifier.size(12.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            actions.forEachIndexed { index, action ->
                TvButton(
                    onClick = { onAction(action) },
                    modifier = if (index == 0) {
                        Modifier.focusRequester(firstFocusRequester)
                    } else {
                        Modifier
                    },
                ) { Text(surfaceActionLabel(action)) }
            }
        }
    }
}

/**
 * The actions this client draws, from the ones the fault carries.
 *
 * `force_transcode` is the web's diagnosed-stall affordance (contract §3.3 row
 * 2): no Android owner ever puts it on a fault, and a button that does nothing
 * is worse than no button. Dropped HERE, once, rather than in each render —
 * this function is the single fact that makes it unreachable, which is what
 * [PlayerScreen]'s action handler points at instead of quietly swallowing one.
 */
private fun surfaceActions(fault: PlaybackFault): List<SurfaceAction> =
    fault.actions.filter { it != SurfaceAction.ForceTranscode }

/** Today's words for each action, moved rather than rewritten. */
private fun surfaceActionLabel(action: SurfaceAction): String = when (action) {
    SurfaceAction.KeepWaiting -> "Keep waiting"
    SurfaceAction.Retry -> "Retry"
    SurfaceAction.Close -> "Back"
    SurfaceAction.SignIn -> "Sign in"
    SurfaceAction.ForceTranscode -> "Force transcode"
}

/**
 * The ledger's `surface_kind`: what is over the picture now. Nothing over it is
 * no reading, not "None": every start raises a preparing surface, so a "None"
 * row would sit in Diagnostics through every healthy play.
 */
internal fun surfaceKindLabel(surface: PlaybackSurface): String? = when (surface) {
    is PlaybackSurface.None -> null
    is PlaybackSurface.Indicator -> "Indicator"
    is PlaybackSurface.Banner -> "Banner"
    is PlaybackSurface.Blocking -> "Blocking"
}

/**
 * The ledger's `surface_history` as Diagnostics draws it: one line a fault,
 * newest first, so "what was that overlay" is answered by the first. Times
 * count from [epochMs], the start of this player. A demoted fault says so: it
 * was raised over a moving picture. The sources, retirements and player samples
 * are for the phone's report ([surfaceHistoryRecord]) and the client log.
 */
internal fun surfaceHistoryLine(rows: List<SurfaceLedgerRow>, epochMs: Long): String? {
    if (rows.isEmpty()) return null
    fun at(ms: Long) = formatSeconds((ms - epochMs) / 1_000.0)
    return rows.asReversed().joinToString("\n") { row ->
        val name = row.cls.wire.replaceFirstChar { it.uppercase() }
        val cleared = row.clearedAtMs
        val span = if (cleared == null) "since ${at(row.raisedAtMs)}" else "${at(row.raisedAtMs)} → ${at(cleared)}"
        if (row.disagreed) "$name · $span · demoted" else "$name · $span"
    }
}

/**
 * The same faults with the contract's whole content, in the Apple ledger's
 * words, for the shared report.
 */
internal fun surfaceHistoryRecord(rows: List<SurfaceLedgerRow>, epochMs: Long): String? {
    if (rows.isEmpty()) return null
    return rows.asReversed().joinToString("\n") { row ->
        buildString {
            append(row.cls.wire).append(" · ").append(row.source)
            append(" · ").append(row.raisedAtMs - epochMs).append(" ms → ")
            append(row.clearedAtMs?.let { "${it - epochMs} ms (${row.clearedBy ?: "unknown"})" } ?: "open")
            if (row.disagreed) append(" · demoted")
            append(" · rate ").append(String.format(Locale.US, "%.1f", row.playerAtRaise.rate))
            append(" · ").append(row.playerAtRaise.positionMs).append(" ms")
            append(" · ").append(if (row.playerAtRaise.presenting) "presenting" else "not presenting")
            append(" · ").append(if (row.playerAtRaise.stoppedByOwner) "owner stopped" else "owner running")
        }
    }
}

@Composable
private fun PlayerContent(
    vm: AppViewModel,
    itemId: Long,
    plan: Plan,
    startMs: Long,
    startReason: String,
    attemptOpenedAtMs: Long,
    playbackIntent: PlaybackIntent,
    tunnelingRefusals: TunnelingRefusals,
    presentationTarget: PresentationTarget?,
    audioOffsetMs: Long,
    onAudioOffsetChanged: (Long) -> Unit,
    retainedAudio: Long?,
    onAudioChanged: (Long) -> Unit,
    retainedSubtitle: SubtitleChoice?,
    progressiveCaptionIntent: ProgressiveCaptionIntent,
    subtitleTextIntent: SubtitleTextTranslationIntent,
    deviceCaptions: DeviceCaptionSession,
    onSubtitleChanged: (SubtitleChoice) -> Unit,
    replay: SubtitleReplaySession,
    replayCues: SubtitleReplayCues,
    onStoredPlan: suspend (Controller, AISubtitlePlayback, String?, Long?) -> Unit,
    onReload: (Long, String, PlaybackQuality) -> Unit,
    onPlayNext: (PlaybackTarget) -> Unit,
    onUpNextSeries: ((Long) -> Unit)? = null,
    onExit: () -> Unit,
) {
    val context = androidx.compose.ui.platform.LocalContext.current
    val playbackLifecycleOwner = LocalLifecycleOwner.current
    val activity = androidx.activity.compose.LocalActivity.current
    val componentActivity = activity as? ComponentActivity
    val canUsePip = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)
    val scope = rememberCoroutineScope()
    val displayModeMatcher = remember(activity) { activity?.let(::DisplayModeMatcher) }
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val notificationPermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { /* Media3 still owns playback if notification permission is denied. */ }
    LaunchedEffect(plan.isAudioOnly) {
        if (plan.isAudioOnly && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
    val controller = remember(plan) {
        // The decision and its session body must describe the same quality,
        // even if the stored preference changes between request and compose.
        playbackIntent.adoptQuality(plan.requestedQuality)
        Controller(
            context,
            buildPlayer(context, vm, plan.isAudioOnly, tunnelingRefusals),
            plan,
            plan.legacyCaps,
            plan.decisionCaps,
            playbackIntent,
            vm,
            scope,
            displayModeMatcher = displayModeMatcher,
            displayModeMatchEnabled = Session.displayModeMatch,
            initialAudioOffsetMs = audioOffsetMs,
            retainedAudio = retainedAudio,
            retainedSubtitle = retainedSubtitle,
            progressiveCaptionIntent = progressiveCaptionIntent,
            subtitleTextIntent = subtitleTextIntent,
            deviceCaptions = deviceCaptions,
            refreshStoredPlan = onStoredPlan,
            replan = onReload,
        )
    }
    SideEffect { controller.updatePresentationTarget(presentationTarget) }
    LaunchedEffect(controller) { controller.configureDeviceCaptions() }
    // Android asks every SpeechRecognizer caller for the microphone permission;
    // ask only when the viewer chooses device captions, and say why if refused.
    val microphonePermission = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) controller.startDeviceCaptions(deviceCaptions.languageAwaitingPermission, onSubtitleChanged)
        else controller.showCaptionNotice(deviceCaptionPermissionNotice(
            activity?.shouldShowRequestPermissionRationale(DeviceSpeechEngine.PERMISSION) != false))
    }
    // Captions are fetched and recognized only while they can be drawn.
    DisposableEffect(playbackLifecycleOwner, deviceCaptions) {
        val observer = LifecycleEventObserver { owner, _ ->
            deviceCaptions.setStarted(owner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))
        }
        playbackLifecycleOwner.lifecycle.addObserver(observer)
        onDispose { playbackLifecycleOwner.lifecycle.removeObserver(observer) }
    }
    // The one surface, projected from the player by the presenter.
    val collectedSurface by controller.surface.collectAsStateWithLifecycle()
    // A plain local, because a delegated property cannot be smart-cast.
    val surface: PlaybackSurface = collectedSurface
    // The input contract's `failed` state: a blocking surface with an answer
    // the viewer has to give. A full-screen progress surface covers pixels,
    // not routing (PLAYBACK-SURFACE-CONTRACT.md §4).
    val blockingFault = surface.fault?.takeIf { surface.entersFailedRouting }
    val bannerFault = (surface as? PlaybackSurface.Banner)?.fault
    // §3.1's progress rule: `preparing`/`buffering`/`recovering` are full-screen
    // while the attached picture is not presenting and an in-chrome indicator
    // while it is. Both halves are the waiting block below — the same spinner
    // this screen already draws for `isPlaybackWaiting`, which is the in-chrome
    // indicator by construction and covers the picture only because there is no
    // picture to cover when nothing is presenting.
    val progressFault = when (surface) {
        is PlaybackSurface.Indicator -> surface.fault
        is PlaybackSurface.Blocking -> surface.fault.takeUnless { surface.entersFailedRouting }
        is PlaybackSurface.Banner, is PlaybackSurface.None -> null
    }
    val surfaceFocusRequester = remember { FocusRequester() }
    // HDMI hot-plug can change while this screen survives. Refresh display
    // truth for badges; decisionCaps and prepared successors remain immutable.
    var displayHdrTypes by remember(context) { mutableStateOf(Caps.displayHdrTypes(context)) }
    // The mode in effect, for playback info: it follows a mode switch and its return.
    var displayOutput by remember(context) { mutableStateOf(Caps.displayOutput(context)) }
    DisposableEffect(context) {
        val manager = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
        fun refreshDisplay() {
            displayHdrTypes = Caps.displayHdrTypes(context)
            displayOutput = Caps.displayOutput(context)
            Log.i("plurx-capabilities", "display changed: desiredMaxLuminance=" +
                Caps.displayDesiredMaxLuminance(context) + "; applies to next playback")
        }
        val listener = object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(displayId: Int) = refreshDisplay()
            override fun onDisplayRemoved(displayId: Int) = refreshDisplay()
            override fun onDisplayChanged(displayId: Int) = refreshDisplay()
        }
        manager?.registerDisplayListener(listener, Handler(Looper.getMainLooper()))
        // A switch that landed before the listener was registered.
        displayOutput = Caps.displayOutput(context)
        refreshDisplay()
        onDispose { manager?.unregisterDisplayListener(listener) }
    }

    var positionMs by remember { mutableLongStateOf(startMs) }
    var pendingMs by remember(controller) { mutableStateOf<Long?>(null) }
    var timelineFocused by remember { mutableStateOf(false) }
    var isPlaying by remember(controller) { mutableStateOf(playbackIntent.playbackRequested) }
    // What the viewer asked for; what is on screen is `controlsVisible` below.
    val chromeRequest = remember { mutableStateOf(true) }
    var panel by remember { mutableStateOf<PlayerPanel?>(null) }
    var statsMode by remember(preferences.playbackInfoMode) {
        mutableStateOf(PlaybackStatsMode.fromStorage(preferences.playbackInfoMode))
    }
    // The stats strip is pinned for this playback only (design §3, "Stats strip").
    var stripPinned by remember { mutableStateOf(false) }
    // A fresh navigator each time Info opens; see [infoOpening].
    var infoNavigator by remember { mutableStateOf(PlaybackInfoNavigator()) }
    var lastFocusedControl by rememberSaveable { mutableStateOf(PlayerControlId.PlayPause) }
    var panelOpener by rememberSaveable { mutableStateOf(PlayerControlId.PlayPause) }
    var focusAfterComposition by remember { mutableStateOf<PlayerControlId?>(null) }
    /** The enhancement chip's stages are open: a menu, so the controls stay. */
    var enhancementOpen by remember { mutableStateOf(false) }
    // Bumped by every focus() call. Two requests for the SAME control are two
    // moves — `focus_transport` from the timeline asks for the control it is
    // already remembering — so the request has to carry something that changes.
    var focusRequestTicket by remember { mutableIntStateOf(0) }
    // One surface for every producer on this screen — see OfflinePlayerScreen.
    val playerSurface = playerInputSurfaceFor(currentFormFactor())
    var repeatCount by remember { mutableIntStateOf(0) }
    val controlFocus = remember { PlayerControlFocus() }
    var playerView by remember { mutableStateOf<PlayerView?>(null) }
    val encoreBounds = remember { EncoreTransportBounds() }
    val screenOn = remember(controller) {
        PlayerScreenOn(view = { playerView }, player = { controller.player }, isVideo = !plan.isAudioOnly, listening = { PlaybackCarry.listen != null })
    }
    var isInPip by remember(activity) {
        mutableStateOf(
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
                activity?.isInPictureInPictureMode == true,
        )
    }
    var pipAspectRatio by remember(plan) {
        mutableStateOf(calculatePipAspectRatio(plan.videoWidth ?: 0, plan.videoHeight ?: 0))
    }
    var videoAspectRatio by remember(plan) {
        mutableStateOf(
            if ((plan.videoWidth ?: 0) > 0 && (plan.videoHeight ?: 0) > 0) {
                (plan.videoWidth ?: 1).toFloat() / (plan.videoHeight ?: 1).toFloat()
            } else {
                16f / 9f
            },
        )
    }
    // The picture's shape for About's lift: the plan's or the player's, never the 16:9 guess above.
    var pictureAspect by remember(plan) {
        mutableStateOf(if ((plan.videoWidth ?: 0) > 0 && (plan.videoHeight ?: 0) > 0) (plan.videoWidth ?: 1).toFloat() / (plan.videoHeight ?: 1).toFloat() else null)
    }
    var lastInteraction by remember { mutableLongStateOf(0L) }
    // Encore's About shelf is open; a menu, to the input contract (EncorePlayerAbout.kt).
    var aboutOpen by remember { mutableStateOf(false) }
    // A hand holds the About bar mid-drag: the controls wait under it.
    var aboutHeld by remember { mutableStateOf(false) }
    var lastAutoSkipped by remember(plan) { mutableLongStateOf(-1L) }
    var lastMarkerSkipEndMs by remember(plan) { mutableLongStateOf(-1L) }
    val markerOfferLedger = remember(controller, plan) { MarkerOfferLedger() }
    val markerOfferGeneration = remember(controller, plan) {
        java.util.UUID.randomUUID().toString()
    }
    var findingNext by remember { mutableStateOf(false) }
    // Where the picture and the transport sit on a foldable or a tall window
    // (PlayerStage.kt). The same video surface in every arrangement: only its
    // padding changes.
    val (stageNodeModifier, stageNode) = tv.plurx.app.ui.rememberNodeFold()
    val television = isTelevision(context)
    val stageEdges = stageInsets.asPaddingValues()
    fun stageFor(companionShown: Boolean): PlayerStage = stageNode?.let { node ->
        playerStage(
            node.width, node.height, node.span, videoAspectRatio, television, isInPip, plan.isAudioOnly, companionShown,
            cutoutTop = stageEdges.calculateTopPadding(), cutoutBottom = stageEdges.calculateBottomPadding(),
        )
    } ?: PlayerStage.Overlay
    val stage = stageFor(preferences.playerCompanion).withTouchpad(preferences.playerTouchpad)
    val touchpad = rememberDockTouchpad(
        stage, preferences.playerTouchpad, vm::setPlayerTouchpad,
        onScrubCancel = { pendingMs = null; lastInteraction += 1 },
        chapters = plan.source?.chapters.orEmpty(), fileId = plan.fileId,
    )
    val dimmer = remember { DockDimmer() }
    // A stage change disposes the timeline a finger may be dragging, and the
    // drag then never ends. Nothing was chosen, so the preview is dropped.
    LaunchedEffect(stage::class) { pendingMs = null }
    val shortOverlay = stage == PlayerStage.Overlay && stageNode != null && shortWindow(stageNode.width, stageNode.height, television)
    // The sleep timer, the bedside view and listening (PlayerNight.kt).
    val coverWindow = stageNode != null && shortWindow(stageNode.width, stageNode.height, television)
    val night = rememberFoldNight(
        target = remember(controller) {
            object : ListenTarget {
                override fun setListening(on: Boolean) {
                    controller.setListening(on)
                    screenOn.sync()
                }
                override fun holdBackground(hold: Boolean) = controller.holdBackgroundService(hold)
            }
        },
        eligible = !television && !plan.isAudioOnly,
        coverWindow = coverWindow,
        pictureInPicture = isInPip,
        behaviour = preferences.closeBehaviour,
        bedsideOnTent = preferences.bedsideOnTent,
    )
    val bedsideUp = PlaybackCarry.bedside != null && coverWindow && PlaybackCarry.listen == null
    val sleepItem = sleepItemNoun(episode = plan.subtitle != null, audio = plan.isAudioOnly)
    val sleepTarget = remember(controller) {
        object : SleepTarget {
            override val positionMs get() = controller.realPosition()
            // The player's own length where it knows it: the plan's is the
            // catalogue's, and an end-of-item timer must stop where the item does.
            override val durationMs get() = controller.knownDurationMs() ?: plan.durationMs
            override val playing get() = controller.player.isPlaying
            override var volume: Float
                get() = controller.player.volume
                set(value) { controller.player.volume = value }
            override fun pause() { if (playbackIntent.playbackRequested) controller.playPause() }
        }
    }
    if (!television) SleepTimerDriver(sleepTarget)
    val companionHidden = !stage.hasCompanion && stageFor(companionShown = true).hasCompanion
    // The transport is on screen while docked or while the viewer's chrome is
    // up. Read through a State, so a timer or callback started in another
    // stage sees the stage as it is now (docs/clients/ANDROID-FOLDABLES.md §3).
    val dockedNow = rememberUpdatedState(stage.docked)
    val dockedChrome = remember { DockedChrome(chromeRequest, dockedNow) }
    var controlsVisible by dockedChrome
    // Leaving a docked stage shows the overlay chrome, and the idle timer
    // below hides it again.
    LaunchedEffect(stage.docked) { if (!stage.docked) controlsVisible = true }
    // On a table the dock offers the next episode, found by the same lookup
    // autoplay uses; nothing is offered for a film or a last episode, nor
    // where the season itself is in the dock.
    val offersNext = stage is PlayerStage.Tabletop && !stage.hasCompanion
    val tabletopNext by produceState<PlaybackTarget?>(null, itemId, offersNext) {
        value = if (offersNext && plan.nextAudiobookPartId == null) {
            catchingUnlessCancelled { vm.nextEpisode(itemId) }.getOrNull()
        } else null
    }
    // The Up next card, raised at the natural end of an episode.
    var upNext by remember { mutableStateOf<tv.plurx.app.ui.UpNextTarget?>(null) }
    // The panel, its quality chip, and the wait overlay consume session status.
    // Prepared replacement is also checked by the controller itself.
    SideEffect {
        controller.statusPollingVisible = {
            !isInPip && (panel != null || stripPinned || controlsVisible || findingNext || progressFault != null)
        }
    }

    fun poke() {
        controlsVisible = true
        lastInteraction += 1
    }

    fun recordMarkerEvent(event: String, detail: String, message: String) {
        postPlaybackClientLog(
            scope,
            PlaybackClientLog(
                level = "info",
                event = event,
                message = message,
                method = plan.mode,
                fileId = plan.fileId,
                detail = detail,
                ua = "Android Media3",
            ),
        )
    }

    // The hint after a skip back; the ticket restarts its window on another one.
    var skippedBack by remember { mutableStateOf(false) }
    var skipBackTicket by remember { mutableIntStateOf(0) }
    LaunchedEffect(skipBackTicket, controlsVisible) {
        if (controlsVisible && skippedBack) delay(CHIP_MS)
        skippedBack = false
    }

    /** Where the viewer is, for the replay; its end puts back what was on before its own subtitles. */
    fun observeReplay() {
        if (replay.state == null) return
        // At rest on the last frame there is nothing left of the replay to play.
        val atEnd = controller.player.playbackState == Player.STATE_ENDED && playbackIntent.pendingSeek == null
        val position = if (atEnd) Long.MAX_VALUE else controller.positionForPlaybackIntent()
        replay.observe(position, controller.captionsOn)?.let(controller::endSubtitleReplay)
    }

    fun seekWithMarkerUndo(targetMs: Long) {
        if (lastMarkerSkipEndMs > 0 &&
            targetMs < lastMarkerSkipEndMs - 1_000 &&
            controller.realPosition() >= lastMarkerSkipEndMs - 1_000
        ) {
            recordMarkerEvent(
                "marker_seek_back",
                "undo",
                "viewer sought behind the last marker destination",
            )
            lastMarkerSkipEndMs = -1
        }
        controller.seekTo(targetMs)
        // With the seek and not at the next sample: past the end point, the
        // subtitles then go off in the same seek.
        observeReplay()
    }

    /** Every skip by a fixed step, from the buttons and the remote's own keys. */
    fun skip(deltaMs: Long, seek: () -> Unit) {
        seek()
        observeReplay()
        poke()
        if (television && deltaMs < 0) {
            skippedBack = true
            skipBackTicket += 1
        }
    }

    fun hideControls() {
        controlsVisible = false
        focusAfterComposition = null
    }

    /**
     * "What was that?" False when there is nothing to replay, which leaves a
     * held Select the tap it otherwise is.
     */
    fun startSubtitleReplay(): Boolean {
        // The Up next card has the viewer; its countdown would run on under a replay.
        if (upNext != null) return false
        // A fault waiting for an answer has the viewer too, and nothing can play under it.
        if (blockingFault != null) return false
        val candidate = controller.subtitleReplayCandidate()
        val begun = replay.begin(
            controller.positionForPlaybackIntent(), controller.captionsOn,
            candidate, replayCues.timesFor(controller.subtitleReplayCuePath(candidate)), controller.subtitleChoice,
        )
        val start = begun.seekToMs ?: return false
        pendingMs = null
        // The seek first. The switch then takes over the destination it finds
        // pending, so the two are one seek, or one reopen, at the start.
        seekWithMarkerUndo(start)
        if (begun.enableTrack != null && !controller.switchSubtitle(begun.enableTrack)) replay.enableFailed()
        // For the next one: this replay is already on its way.
        if (television) replayCues.request(controller.subtitleReplayCuePath())
        if (!playbackIntent.playbackRequested) controller.playPause()
        hideControls()
        return true
    }

    /**
     * The viewer answered a surface.
     *
     * The reducer clears the fault the action belonged to; the EFFECT is the
     * recovery owner's and this screen's. Shared by the blocking prompt and the
     * banner, so one action cannot come to mean two things.
     */
    fun exitPlayback(origin: PlaybackExitOrigin, input: PlayerContractInput? = null, repeats: Int = 0) {
        controller.reportExit(origin, input, repeats)
        onExit()
    }

    fun onSurfaceAction(action: SurfaceAction) {
        controller.surfaceAction(action)
        when (action) {
            SurfaceAction.KeepWaiting -> controller.keepWaiting()
            // Re-issuing a failed change and retrying a spent ladder are the
            // same call: the reload carries the position and the quality the
            // viewer asked for, which is what the change was.
            SurfaceAction.Retry -> onReload(
                controller.prepareViewerRetry(),
                "fallback",
                playbackIntent.desiredQuality,
            )
            SurfaceAction.Close -> exitPlayback(PlaybackExitOrigin.SurfaceClose)
            // The credential the server refused is the one this app is holding;
            // dropping it lands on the sign-in screen.
            SurfaceAction.SignIn -> {
                vm.logout()
                exitPlayback(PlaybackExitOrigin.SignIn)
            }
            // Unreachable: `surfaceActions` is the only thing that builds a
            // button, and it drops `force_transcode` — which no Android owner
            // raises in the first place. The arm exists because `when` over an
            // enum must be exhaustive, not because there is anything to do.
            SurfaceAction.ForceTranscode -> Unit
        }
    }

    fun inputState(): PlayerInputState = when {
        blockingFault != null -> PlayerInputState.Failed
        panel == PlayerPanel.Info -> PlayerInputState.Info
        panel != null && panel != PlayerPanel.Info -> PlayerInputState.Menu
        // Chrome-hidden outranks the timeline flag. `hide` removes Controls
        // from composition, and the flag is cleared by a focus callback the
        // runtime does not promise to deliver before the next key arrives —
        // so asking it first let a direction scrub chrome nobody could see,
        // which is the one thing ruling 1 forbids.
        !controlsVisible -> PlayerInputState.Hidden
        aboutOpen -> PlayerInputState.Menu
        timelineFocused && pendingMs != null -> PlayerInputState.Scrub
        timelineFocused -> PlayerInputState.Timeline
        else -> PlayerInputState.Transport
    }
    // About is not in the way of a skip key or a companion's seek (EncorePlayerAbout.routed).
    fun aboutMenu() = aboutOpen && panel == null
    fun inputState(input: PlayerContractInput): PlayerInputState = EncorePlayerAbout.routed(inputState(), aboutMenu(), input)

    // Encore writes the pending upgrade among its facts, where nothing opens.
    val encoreTv = LocalEncoreTv.current
    // Encore's touch header presents a status pill, not a focus target.
    val statusOnly = encoreTv || (LocalEncoreTouch.current && !stage.docked)
    fun enhancementChipOffered() = !statusOnly && controller.enhancementStatus?.chipWord != null
    fun markerOffered() = plan.markers.offeredAt(positionMs, preferences.autoSkip) != null

    fun focus(control: PlayerControlId) {
        // The marker chip is composed only while a marker is offered, and the
        // enhancement chip only while an upgrade is pending; asking for one
        // after it has gone is asking for a node that is not there.
        val onScreen = when (control) {
            PlayerControlId.Marker -> markerOffered()
            PlayerControlId.Enhancement -> enhancementChipOffered()
            else -> true
        }
        focusAfterComposition = if (onScreen) control else PlayerControlId.PlayPause
        focusRequestTicket += 1
    }

    fun applyOutcome(routed: PlayerInputOutcome, input: PlayerContractInput,
        exitOrigin: PlaybackExitOrigin = PlaybackExitOrigin.Input): Boolean {
        val outcome = if (dockedNow.value) dockedOutcome(routed, input) else routed
        fun commitPreview() {
            pendingMs?.let(::seekWithMarkerUndo)
            pendingMs = null
            poke()
        }

        fun focusTransport() {
            val target = lastFocusedControl.takeIf { it.isTransport }
                ?: PlayerControlId.PlayPause
            controlsVisible = true
            focus(target)
        }

        fun focusMarkerOrIgnore() {
            aboveTimeline(markerOffered(), enhancementChipOffered())?.let(::focus)
        }

        return when (outcome) {
            PlayerInputOutcome.Reveal -> {
                controlsVisible = true
                poke()
                focus(lastFocusedControl)
                true
            }
            // These three want the focus engine or the button's own click, so
            // the event is deliberately not consumed.
            PlayerInputOutcome.FocusRow,
            PlayerInputOutcome.Activate,
            -> {
                poke()
                false
            }
            PlayerInputOutcome.MenuFocus -> false
            // `ignore` is "nothing happens", not "somebody else may act" — for
            // the media keys, which the Media3 session would otherwise act on,
            // seeking the player the contract just said to leave alone. A
            // directional or Select `ignore` stays unconsumed: on a touch
            // surface with a keyboard attached every direction is `ignore`,
            // and swallowing those would leave the focus engine with nothing.
            PlayerInputOutcome.Ignore -> input == PlayerContractInput.PlayPause ||
                input == PlayerContractInput.SkipBack ||
                input == PlayerContractInput.SkipForward
            PlayerInputOutcome.FocusMarkerOrIgnore -> {
                focusMarkerOrIgnore()
                true
            }
            PlayerInputOutcome.FocusTransport -> {
                focusTransport()
                true
            }
            PlayerInputOutcome.TogglePlay -> {
                controller.playPause()
                poke()
                true
            }
            PlayerInputOutcome.Replay -> startSubtitleReplay()
            PlayerInputOutcome.Skip -> {
                val delta = if (input == PlayerContractInput.SkipBack || input == PlayerContractInput.Left) {
                    -PlayerInputPolicy.SKIP_STEP_MS
                } else {
                    PlayerInputPolicy.SKIP_STEP_MS
                }
                skip(delta) { seekWithMarkerUndo(controller.realPosition() + delta) }
                true
            }
            PlayerInputOutcome.Preview -> {
                // No trustworthy total means no position to preview against,
                // and no timeline row on screen either — the press is spent
                // waking the chrome, as it is on every other client.
                val ceiling = plan.durationMs
                if (ceiling > 0L) {
                    val direction = if (input == PlayerContractInput.Left) -1 else 1
                    pendingMs = ((pendingMs ?: controller.realPosition()) +
                        direction * PlayerInputPolicy.previewStepMs(repeatCount)).coerceIn(0L, ceiling)
                }
                poke()
                true
            }
            PlayerInputOutcome.Commit -> {
                commitPreview()
                true
            }
            PlayerInputOutcome.Cancel -> {
                pendingMs = null
                poke()
                true
            }
            PlayerInputOutcome.CancelThenFocusTransport -> {
                pendingMs = null
                focusTransport()
                poke()
                true
            }
            PlayerInputOutcome.CancelThenFocusMarkerOrIgnore -> {
                pendingMs = null
                focusMarkerOrIgnore()
                poke()
                true
            }
            PlayerInputOutcome.CommitThenTogglePlay -> {
                commitPreview()
                controller.playPause()
                true
            }
            PlayerInputOutcome.CloseMenu,
            PlayerInputOutcome.CloseInfo,
            -> {
                if (panel == null && aboutOpen) {
                    // The shelf is left for the control the viewer came from.
                    aboutOpen = false
                    focusTransport()
                    poke()
                } else {
                    panel = null
                    poke()
                    focus(panelOpener)
                }
                true
            }
            PlayerInputOutcome.Hide -> {
                hideControls()
                true
            }
            PlayerInputOutcome.Exit, PlayerInputOutcome.ReturnBrowser -> {
                exitPlayback(exitOrigin, input, repeatCount)
                true
            }
            PlayerInputOutcome.ToggleChrome -> {
                if (controlsVisible) controlsVisible = false else {
                    poke()
                    focus(lastFocusedControl)
                }
                true
            }
        }
    }

    val remoteClient = LocalRemoteClient.current
    val remoteNavigation = LocalRemoteNavigation.current
    val remoteScope = LocalRemoteScope.current
    val remoteOwnerToken = remember(controller, remoteScope) { UUID.randomUUID().toString() }
    val remotePreview = remember(controller) { RemotePreviewOwnership() }
    var remoteTrackMenu by remember(controller) { mutableStateOf<RemoteTrackMenuKind?>(null) }
    data class OwnedTrack(val kind: String, val id: String, val label: String, val selected: Boolean, val choose: () -> RemoteOutcome)
    fun ownedTracks(): List<OwnedTrack> {
        val result = mutableListOf<OwnedTrack>()
        if (controller.deliveryMode != "direct" && plan.audio.isNotEmpty()) {
            plan.audio.forEach { track -> result += OwnedTrack("audio", "server-audio:${track.index}", track.title ?: track.language ?: "Audio ${track.index}", controller.selectedAudio == track.index) {
                controller.switchAudio(track.index); onAudioChanged(track.index); RemoteOutcome.Applied
            } }
        } else controller.player.currentTracks.groups.filter { it.type == androidx.media3.common.C.TRACK_TYPE_AUDIO }.forEachIndexed { groupIndex, group ->
            for (index in 0 until group.length) if (group.isTrackSupported(index)) result += OwnedTrack("audio", "native-audio:" + UUID.nameUUIDFromBytes((group.mediaTrackGroup.id + ":" + index + ":" + group.getTrackFormat(index).id).toByteArray()), group.getTrackFormat(index).label ?: group.getTrackFormat(index).language ?: "Audio ${index + 1}", group.isTrackSelected(index)) {
                if (group !in controller.player.currentTracks.groups) RemoteOutcome.Unavailable else {
                    controller.player.trackSelectionParameters = controller.player.trackSelectionParameters.buildUpon().setOverrideForType(androidx.media3.common.TrackSelectionOverride(group.mediaTrackGroup, index)).setTrackTypeDisabled(androidx.media3.common.C.TRACK_TYPE_AUDIO, false).build(); RemoteOutcome.Applied
                }
            }
        }
        if (plan.subtitles.isNotEmpty()) {
            result += OwnedTrack("subtitles", "subtitles-off", "Off", controller.selectedSubtitle == null && controller.progressiveCaptions.selected == null && !controller.progressiveCaptions.aiSelected) { if (controller.switchSubtitle(null)) { onSubtitleChanged(SubtitleChoice(null)); RemoteOutcome.Applied } else RemoteOutcome.Unavailable }
            plan.subtitles.forEach { track -> result += OwnedTrack("subtitles", "server-subtitle:${track.index}", track.title ?: track.language ?: "Subtitle ${track.index}", controller.selectedSubtitle == track.index) {
                if (controller.switchSubtitle(track.index)) { onSubtitleChanged(SubtitleChoice(track.index, track.downloaded_subtitle_id)); RemoteOutcome.Applied } else RemoteOutcome.Unavailable
            } }
        } else {
            val text = controller.player.currentTracks.groups.filter { it.type == androidx.media3.common.C.TRACK_TYPE_TEXT }
            if (text.isNotEmpty()) result += OwnedTrack("subtitles", "subtitles-off", "Off", !controller.player.currentTracks.isTypeSelected(androidx.media3.common.C.TRACK_TYPE_TEXT)) {
                controller.player.trackSelectionParameters = controller.player.trackSelectionParameters.buildUpon().clearOverridesOfType(androidx.media3.common.C.TRACK_TYPE_TEXT).setTrackTypeDisabled(androidx.media3.common.C.TRACK_TYPE_TEXT, true).build(); RemoteOutcome.Applied
            }
            text.forEachIndexed { groupIndex, group -> for (index in 0 until group.length) if (group.isTrackSupported(index)) result += OwnedTrack("subtitles", "native-subtitle:" + UUID.nameUUIDFromBytes((group.mediaTrackGroup.id + ":" + index + ":" + group.getTrackFormat(index).id).toByteArray()), group.getTrackFormat(index).label ?: group.getTrackFormat(index).language ?: "Subtitle ${index + 1}", group.isTrackSelected(index)) {
                if (group !in controller.player.currentTracks.groups) RemoteOutcome.Unavailable else {
                    controller.player.trackSelectionParameters = controller.player.trackSelectionParameters.buildUpon().setOverrideForType(androidx.media3.common.TrackSelectionOverride(group.mediaTrackGroup, index)).setTrackTypeDisabled(androidx.media3.common.C.TRACK_TYPE_TEXT, false).build(); RemoteOutcome.Applied
                }
            } }
        }
        qualityOptions(plan.ladder, controller.originalRefused).forEach { option -> result += OwnedTrack("quality", "quality:${option.quality.storageValue}", option.label, preferences.playbackQuality == option.quality) {
            vm.setPlaybackQuality(option.quality)
            controller.prepareReplacement(option.quality) { position, quality -> onReload(position, "quality", quality) }
            RemoteOutcome.Applied
        } }
        return result.take(64)
    }

    fun cancelNetworkPreview() {
        val owned = remotePreview.owns(pendingMs)
        pendingMs = remotePreview.cancel(pendingMs)
        if (owned) repeatCount = 0
    }
    fun remoteCapabilities(): Set<String> = if (!controller.remoteCommandsAvailable() || blockingFault != null || isInPip || panel != null) emptySet() else
        setOf("navigate", "select", "back", "set_playing", "stop") +
            (if (ownedTracks().isNotEmpty()) setOf("open_tracks", "choose_track") else emptySet()) +
            if (plan.durationMs > 0) setOf("seek_relative", "seek_absolute") else emptySet()
    fun remoteDispatch(action: RemoteAction): RemoteOutcome {
        if (action.type !in remoteCapabilities()) return RemoteOutcome.Unsupported
        if (action.type == "open_tracks") {
            val kind = action.text("kind") ?: return RemoteOutcome.Invalid
            if (remoteTrackMenu != null || ownedTracks().none { it.kind == kind }) return RemoteOutcome.Unsupported
            cancelNetworkPreview(); remoteNavigation?.changedContext(); remoteTrackMenu = RemoteTrackMenuKind.fromWire(kind) ?: return RemoteOutcome.Unsupported; return RemoteOutcome.Applied
        }
        if (action.type == "choose_track") {
            val kind = action.text("kind")
            if (remoteNavigation?.ownedChoicesReady != true || remoteTrackMenu == null || (remoteTrackMenu != RemoteTrackMenuKind.All && remoteTrackMenu?.wireName != kind)) return RemoteOutcome.Unsupported
            val choice = ownedTracks().firstOrNull { it.kind == kind && it.id == action.text("option_id") } ?: return RemoteOutcome.Unavailable
            val result = choice.choose(); if (result == RemoteOutcome.Applied) { remoteNavigation?.dispatch(RemoteAction("back", buildJsonObject {}), remoteNavigation.context); remoteTrackMenu = null }
            return result
        }
        if (remoteTrackMenu != null && action.type in setOf("navigate", "select", "back"))
            return remoteNavigation?.dispatch(action, remoteNavigation.context) ?: RemoteOutcome.Unavailable
        if (action.type == "set_playing") {
            // Desired state still observes the existing pending-scrub commit boundary.
            if (pendingMs != null) applyOutcome(PlayerInputOutcome.Commit, PlayerContractInput.PlayPause)
            return if (controller.requestRemotePlaying(action.fields.getValue("playing").jsonPrimitive.boolean)) RemoteOutcome.Applied else RemoteOutcome.Unavailable
        }
        if (action.type == "stop") {
            if (!controller.requestRemotePlaying(false)) return RemoteOutcome.Unavailable
            cancelNetworkPreview(); exitPlayback(PlaybackExitOrigin.RemoteStop); return RemoteOutcome.Applied
        }
        if (action.type == "seek_relative" || action.type == "seek_absolute") {
            if (EncorePlayerAbout.seeking(inputState(), aboutMenu()) in setOf(PlayerInputState.Failed, PlayerInputState.Menu, PlayerInputState.Info)) return RemoteOutcome.Unsupported
            if (pendingMs != null) applyOutcome(PlayerInputOutcome.Commit, PlayerContractInput.PlayPause)
            val destination = if (action.type == "seek_absolute") action.fields.getValue("position_ms").jsonPrimitive.long
                else controller.realPosition() + action.fields.getValue("seconds").jsonPrimitive.long * 1000
            if (destination !in 0..plan.durationMs) return RemoteOutcome.Invalid
            seekWithMarkerUndo(destination); poke(); return RemoteOutcome.Applied
        }
        val input = when (action.type) {
            "navigate" -> when (action.text("direction")) { "left" -> PlayerContractInput.Left; "right" -> PlayerContractInput.Right; "up" -> PlayerContractInput.Up; else -> PlayerContractInput.Down }
            "select" -> PlayerContractInput.Select
            "back" -> PlayerContractInput.Back
            else -> return RemoteOutcome.Unsupported
        }
        val outcome = PlayerInputPolicy.route(playerSurface, inputState(), input)
        if (outcome in setOf(PlayerInputOutcome.FocusRow, PlayerInputOutcome.Activate, PlayerInputOutcome.MenuFocus))
            return remoteNavigation?.dispatch(action, remoteNavigation.context) ?: RemoteOutcome.Unavailable
        if (outcome == PlayerInputOutcome.Ignore) return RemoteOutcome.Unsupported
        val before = pendingMs
        repeatCount = 0
        val applied = applyOutcome(outcome, input, PlaybackExitOrigin.RemoteNavigation)
        remotePreview.claim(before, pendingMs)
        return if (applied && !(outcome == PlayerInputOutcome.Preview && pendingMs == before)) RemoteOutcome.Applied else RemoteOutcome.Unsupported
    }
    SideEffect {
        controller.onPhysicalTransport = { remoteClient?.physicalInput() }
        remoteClient?.playback?.attach(RemotePlaybackAdapter.Owner(remoteOwnerToken, remoteScope, ::remoteCapabilities, {
            buildJsonObject {
                put("media", buildJsonObject { put("type", "item"); put("item_id", itemId) })
                put("title", RemoteWire.safeLabel(plan.title, fallback = "Playing")); put("playing", playbackIntent.playbackRequested)
                put("position_ms", controller.realPosition().coerceAtLeast(0)); put("duration_ms", plan.durationMs.coerceAtLeast(0))
                put("tracks", JsonArray(ownedTracks().map { track -> buildJsonObject { put("kind", track.kind); put("option_id", track.id); put("label", RemoteWire.safeLabel(track.label)) } }))
            }
        }, ::remoteDispatch, ::cancelNetworkPreview, { controller.remoteCommandsAvailable() && panel == null && blockingFault == null && !isInPip && (remoteTrackMenu == null || remoteNavigation?.ownedChoicesReady == true) }))
    }
    DisposableEffect(remoteClient, remoteOwnerToken) { onDispose { controller.onPhysicalTransport = null; remoteClient?.playback?.detach(remoteOwnerToken) } }
    if (panel != null || blockingFault != null || isInPip) RemoteRestricted()
    if (remoteTrackMenu != null) {
        val kind = remoteTrackMenu
        RemoteChoiceDialog(if (kind == RemoteTrackMenuKind.All) "Audio and subtitles" else "Choose ${kind?.wireName}", ownedTracks().filter { kind == RemoteTrackMenuKind.All && it.kind != "quality" || it.kind == kind?.wireName }.map { track ->
            RemoteChoice(track.id, RemoteWire.safeLabel(track.label), track.selected, activate = track.choose)
        }) { remoteTrackMenu = null; poke(); focus(panelOpener) }
    }

    BackHandler(enabled = !isInPip) {
        repeatCount = 0
        applyOutcome(
            PlayerInputPolicy.route(
                playerSurface,
                inputState(),
                PlayerContractInput.Back,
            ),
            PlayerContractInput.Back,
            PlaybackExitOrigin.BackHandler,
        )
    }

    // Keyed on the controller alone. Keying it on the preference too meant
    // toggling "Autoplay next episode" mid-play disposed the effect,
    // released the live player, and re-registered on the corpse — restarting
    // the episode at its original position. The listener reads the current
    // value instead of being rebuilt for it.
    val autoplayNext by rememberUpdatedState(preferences.autoplayNext)
    val playNext by rememberUpdatedState(onPlayNext)
    DisposableEffect(controller, playbackLifecycleOwner, componentActivity) {
        val lifecycle = playbackLifecycleOwner.lifecycle
        fun updateForeground() {
            night.beforeForeground(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))
            controller.setPresentationForeground(
                lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED),
                inPictureInPicture = componentActivity?.let(::isInPictureInPicture) == true,
            )
        }
        val observer = LifecycleEventObserver { _, _ -> updateForeground() }
        lifecycle.addObserver(observer)
        updateForeground()
        onDispose { lifecycle.removeObserver(observer) }
    }
    DisposableEffect(controller) {
        fun saveWatchProgress() {
            val position = controller.watchPositionAfterOpeningMs() ?: return
            vm.postProgress(itemId, plan.globalPosition(position), plan.progressDurationMs, method = controller.deliveryMode)
        }
        val listener = object : Player.Listener {
            override fun onIsPlayingChanged(playing: Boolean) {
                isPlaying = playing
                if (!playing) saveWatchProgress()
            }

            override fun onPlaybackStateChanged(state: Int) {
                // No screen-held copy of "the player is buffering": that is the
                // presenter's `media_waiting` now, and one of it is the point.
                if (state == Player.STATE_ENDED) {
                    vm.postProgress(itemId, plan.globalPosition(plan.durationMs), plan.progressDurationMs, method = controller.deliveryMode)
                    controlsVisible = true
                    // A sleep timer set for the end of this item stops here.
                    sleepTarget.take(sleepItemEnded(PlaybackCarry.sleep))
                    if (PlaybackCarry.sleep.holdsNext) Unit
                    else if (plan.nextAudiobookPartId != null) {
                        playNext(PlaybackTarget(itemId, plan.nextAudiobookPartId, 0))
                    } else if (!findingNext && upNext == null) {
                        // One end-of-episode path for every show: the Up next
                        // card names what comes next, whatever the autoplay
                        // setting (which only decides whether its countdown
                        // runs). In picture-in-picture there is no room for a
                        // card: autoplay plays a playable next episode as it
                        // always did; otherwise the card is kept and shows
                        // when the viewer comes back to full screen.
                        findingNext = true
                        scope.launch {
                            val next = catchingUnlessCancelled { vm.upNext(itemId) }.getOrNull()
                            findingNext = false
                            when {
                                next == null -> Unit
                                // Seeked back while the next episode was looked up.
                                !controller.restsAtEnd -> Unit
                                isInPip && autoplayNext && next.playback != null -> playNext(next.playback)
                                else -> upNext = next
                            }
                        }
                    }
                }
            }

            override fun onVideoSizeChanged(videoSize: VideoSize) {
                pipAspectRatio = calculatePipAspectRatio(
                    videoSize.width,
                    videoSize.height,
                    videoSize.pixelWidthHeightRatio,
                )
                if (videoSize.width > 0 && videoSize.height > 0) {
                    videoAspectRatio =
                        videoSize.width * videoSize.pixelWidthHeightRatio / videoSize.height
                    pictureAspect = videoAspectRatio
                }
            }
        }
        // Registered through the controller, not on the player: a committed
        // prepared replacement swaps the ExoPlayer instance, and a listener
        // bound directly to the one that was current here would silently stop
        // firing at exactly the moment the screen most needs to hear from it.
        controller.addPlayerListener(screenOn)
        controller.addPlayerListener(listener)
        controller.startAt(startMs, startReason, attemptOpenedAtMs)
        onDispose {
            controller.reportScreenDisposed()
            saveWatchProgress()
            controller.removePlayerListener(listener)
            controller.removePlayerListener(screenOn)
            controller.release()
        }
    }

    fun currentPipParams(autoEnter: Boolean = isPlaying): PictureInPictureParams? {
        val sourceRect = playerView?.let { view ->
            Rect().takeIf { view.getGlobalVisibleRect(it) && !it.isEmpty }
        }
        return pictureInPictureParams(pipAspectRatio, sourceRect, autoEnter)
    }

    val canEnterPip = canUsePip && pictureCanFloat(controller.pgsOverlayIsActive, PlaybackCarry.listen)

    DisposableEffect(componentActivity, canEnterPip) {
        if (!canEnterPip || componentActivity == null) {
            onDispose { }
        } else {
            val pipModeListener = Consumer<PictureInPictureModeChangedInfo> { info ->
                isInPip = info.isInPictureInPictureMode
                controller.setPresentationForeground(
                    playbackLifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED),
                    inPictureInPicture = info.isInPictureInPictureMode,
                )
                panel = null
                if (info.isInPictureInPictureMode) {
                    controlsVisible = false
                } else {
                    controlsVisible = true
                    lastInteraction += 1
                }
            }
            componentActivity.addOnPictureInPictureModeChangedListener(pipModeListener)
            onDispose {
                componentActivity.removeOnPictureInPictureModeChangedListener(pipModeListener)
            }
        }
    }

    // Android 12+ reads auto-enter from the current PiP parameters. Android 8–11
    // instead needs an explicit request when the user leaves the activity.
    DisposableEffect(componentActivity, canEnterPip, isPlaying, pipAspectRatio, playerView) {
        if (
            !canEnterPip || componentActivity == null ||
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.S
        ) {
            onDispose { }
        } else {
            val leaveHintListener = Runnable {
                if (isPlaying && !isInPictureInPicture(componentActivity)) {
                    controlsVisible = false
                    panel = null
                    enterPictureInPicture(componentActivity, currentPipParams(autoEnter = false))
                }
            }
            componentActivity.addOnUserLeaveHintListener(leaveHintListener)
            onDispose { componentActivity.removeOnUserLeaveHintListener(leaveHintListener) }
        }
    }

    DisposableEffect(activity, canEnterPip, isPlaying, pipAspectRatio, playerView) {
        if (!canEnterPip || activity == null) {
            onDispose { }
        } else {
            val updateParams = Runnable {
                setPictureInPictureParams(activity, currentPipParams())
            }
            val layoutListener = android.view.View.OnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
                updateParams.run()
            }
            playerView?.addOnLayoutChangeListener(layoutListener)
            playerView?.post(updateParams) ?: updateParams.run()
            onDispose {
                playerView?.removeOnLayoutChangeListener(layoutListener)
                playerView?.removeCallbacks(updateParams)
            }
        }
    }

    // Do not leave automatic PiP armed after navigating away from the player.
    DisposableEffect(activity, canEnterPip) {
        onDispose {
            if (canUsePip && activity != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                setPictureInPictureParams(
                    activity,
                    pictureInPictureParams(pipAspectRatio, null, autoEnter = false),
                )
            }
        }
    }

    // The seek bar's pictures. Asked for after the first frame, so the asking
    // never competes with the start.
    val previews = remember(controller) {
        if (plan.isAudioOnly) null else ScrubPreviews(ServerScrubSource(plan.fileContext), scope)
    }
    LaunchedEffect(previews) {
        if (previews == null) return@LaunchedEffect
        while (!controller.presentedFirstFrame) delay(500)
        previews.refresh()
    }
    ConsiderScrub(previews, pendingMs)

    // The wait's runway, sampled on the same half-second as the position. The
    // player's buffered position is not Compose state, so reading it inside
    // the wait block below only ever showed whatever it was when something
    // else happened to recompose — in practice the 0.0 s of the wait's start.
    var waitRunwayMs by remember(controller) { mutableLongStateOf(0L) }
    LaunchedEffect(controller) {
        controller.resumeAISubtitles(onSubtitleChanged)
        while (true) {
            if (pendingMs == null) positionMs = controller.realPosition()
            waitRunwayMs = (controller.player.bufferedPosition - controller.player.currentPosition)
                .coerceAtLeast(0)
            observeReplay()
            delay(500)
        }
    }
    LaunchedEffect(controller) {
        while (true) {
            delay(10_000)
            if (isPlaying) {
                controller.watchPositionAfterOpeningMs()?.let { position ->
                    vm.reportProgress(itemId, plan.globalPosition(position), plan.progressDurationMs, method = controller.deliveryMode)
                }
            }
        }
    }
    // The upgrade can start or be declined while its chip holds focus; the chip
    // goes with it, and the remote must not be left on nothing.
    val enhancementChip = enhancementChipOffered()
    LaunchedEffect(enhancementChip) {
        if (!enhancementChip && controlsVisible && lastFocusedControl == PlayerControlId.Enhancement) focus(PlayerControlId.PlayPause)
    }
    LaunchedEffect(lastInteraction, isPlaying, panel, enhancementOpen, aboutOpen, aboutHeld, pendingMs, blockingFault, stage.docked) {
        if (idleHideArmed(isPlaying, panel != null || enhancementOpen || aboutOpen || aboutHeld, pendingMs != null, blockingFault != null, stage.docked)) {
            delay(PlayerInputPolicy.HIDE_AFTER_MS)
            applyOutcome(
                PlayerInputPolicy.route(
                    playerSurface,
                    inputState(),
                    PlayerContractInput.Idle,
                ),
                PlayerContractInput.Idle,
            )
        }
    }

    val activeMarker = plan.markers.firstOrNull { positionMs in it.start_ms until it.end_ms }
    LaunchedEffect(
        activeMarker?.kind,
        activeMarker?.start_ms,
        activeMarker?.isAutoSkipEligible,
        isInPip,
        pendingMs,
        preferences.autoSkip,
    ) {
        val marker = activeMarker ?: return@LaunchedEffect
        val automatic = preferences.autoSkip && marker.isAutoSkipEligible
        if (!isInPip && pendingMs == null && !automatic &&
            markerOfferLedger.shouldReport(markerOfferGeneration, marker.kind, marker.start_ms)
        ) {
            recordMarkerEvent("marker_offer", marker.kind, "playback marker offered")
        }
    }
    LaunchedEffect(activeMarker?.start_ms, activeMarker?.isAutoSkipEligible, preferences.autoSkip) {
        val marker = activeMarker
        if (preferences.autoSkip && marker?.isAutoSkipEligible == true && marker.start_ms != lastAutoSkipped) {
            lastAutoSkipped = marker.start_ms
            recordMarkerEvent("marker_automatic_skip", marker.kind, "playback marker skipped")
            recordMarkerEvent("marker_prewarm", "miss", "skip destination was not prewarmed")
            lastMarkerSkipEndMs = marker.end_ms
            seekWithMarkerUndo(marker.end_ms)
        }
    }

    // The chip outlives the controls by MARKER_LINGER_MS, and a new offer
    // made while they are hidden gets the same window.
    val skipOffered = markerOffered()
    val offerStart = activeMarker?.start_ms?.takeIf { skipOffered }
    var markerLingering by remember { mutableStateOf(false) }
    LaunchedEffect(controlsVisible, offerStart) {
        markerLingering = controlsVisible || offerStart != null
        if (!controlsVisible) {
            delay(MARKER_LINGER_MS)
            markerLingering = false
        }
    }
    // Where the overlay transport keeps the chip, in root coordinates. It is
    // remembered while the controls are hidden so the chip does not move, and
    // forgotten when the layout changes with nothing on screen to measure it
    // again. With the controls up the transport reports the new place itself.
    var markerSlot by remember { mutableStateOf<ComposeRect?>(null) }
    LaunchedEffect(stageNode?.width, stageNode?.height, stage) { if (!controlsVisible) markerSlot = null }
    var rootOrigin by remember { mutableStateOf(Offset.Zero) }

    // `reveal` and `close_menu` re-enter Controls from scratch, and Controls
    // asks for its own initial focus a frame later — so a request made here
    // was overwritten every time. The target now travels into Controls as
    // `initialFocus` and there is one requester; this effect only parks focus
    // on the invisible surface when the chrome is gone.
    LaunchedEffect(controlsVisible, panel, isInPip) {
        if (!isInPip && !controlsVisible && panel == null) {
            surfaceFocusRequester.requestFocus()
        }
    }

    val infoSurface = rememberInfoSurface()
    fun storeInfoMode(mode: PlaybackStatsMode) {
        if (mode == statsMode) return
        statsMode = mode
        vm.setPlaybackInfoMode(mode.storageValue)
    }
    val infoOpen = panel == PlayerPanel.Info && !isInPip && blockingFault == null
    // The phone sheet leaves the picture clear and the picture refits above it;
    // the television panel lies over the picture and only moves captions.
    val stageInsets = if (bedsideUp) androidx.compose.foundation.layout.PaddingValues() else stage.pictureInsets(stageNode?.height ?: 0.dp)
    val pictureInsets = combinedInsets(stageInsets, playbackInfoPictureInsets(infoOpen, infoSurface))
    val captionInsets = playbackInfoCaptionInsets(infoOpen, infoSurface)
    // About's words push a phone's or a tablet's controls up and the picture
    // goes with them (EncorePlayerAbout.kt). A docked, fitted or television
    // picture stays put, and so does one whose size nobody has said yet.
    val aboutLift = rememberEncoreAboutLift(
        encoreBounds, stageNode?.let { DpSize(it.width, it.height) }, pictureAspect,
        stays = stage != PlayerStage.Overlay || television || bedsideUp || infoOpen || isInPip || plan.isAudioOnly,
    )
    NativeCaptionInsets(playerView, captionInsets.calculateEndPadding(LayoutDirection.Ltr), { encoreBounds.stripTop }) { aboutLift.value }
    // A progressive remux describes what it sends at /stream/{id}/status, keyed
    // to the id this player opened it with. Read while the panel or strip
    // shows, and only until the first description arrives: that assumes every
    // value in it is planned (the server records a remux's plan once and
    // samples nothing today). Once the server samples a remux, poll it.
    val progressiveStreamId = controller.progressiveStreamId
    var progressiveSent by remember { mutableStateOf<SentStream?>(null) }
    // The open remux's status has answered (with or without a description) or failed.
    var progressiveAnswered by remember(progressiveStreamId) { mutableStateOf(false) }
    LaunchedEffect(progressiveStreamId, infoOpen || stripPinned) {
        if (progressiveSent?.forSession("progressive", progressiveStreamId) == null) progressiveSent = null
        val id = progressiveStreamId ?: return@LaunchedEffect
        while ((infoOpen || stripPinned) && progressiveSent == null) {
            val answer = try {
                vm.progressiveStreamStatus(id)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                null
            }
            progressiveAnswered = true
            progressiveSent = SentStream.fromJson(answer?.sent_stream)?.forSession("progressive", id)
            if (progressiveSent == null) delay(2_000)
        }
    }
    val playbackInfo = if (infoOpen || stripPinned) {
        val startingMs = controller.startingElapsedMs
        playerPlaybackInfo(
            plan = plan,
            controller = controller,
            positionMs = positionMs,
            displayHdrTypes = displayHdrTypes,
            displayOutput = displayOutput,
            phase = playerInfoPhase(
                failed = blockingFault != null,
                presented = controller.presentedFirstFrame,
                buffering = progressFault?.cls == SurfaceClass.Buffering,
                ended = controller.player.playbackState == Player.STATE_ENDED,
                playing = isPlaying,
            ),
            startingElapsedMs = startingMs,
            waitingFor = progressFault?.detail?.takeIf { (startingMs ?: 0L) >= 10_000L },
            progressiveSent = progressiveSent,
            progressiveAnswered = progressiveAnswered,
        )
    } else null
    Box(
        Modifier.fillMaxSize()
            .then(stageNodeModifier)
            .onGloballyPositioned { rootOrigin = it.positionInRoot() }
            .semantics { testTagsAsResourceId = true }
            .testTag(controller.lastTimeToFirstFrameMs?.let { "plurx-first-frame-$it" } ?: "plurx-first-frame-pending")
            .sleepTimerTouches { sleepTarget }
            .focusRequester(surfaceFocusRequester)
            .focusable()
            .dockDimInput(dimmer)
            .playerInputAdapter(surface = playerSurface, state = { inputState(it) }) { outcome, input, repeats ->
                repeatCount = repeats
                applyOutcome(outcome, input)
            },
    ) {
        HdrPicture(
            format = rememberVideoFormat(controller::addPlayerListener, controller::removePlayerListener, controller.player) { controller.player.videoFormat },
            delivered = controller.deliveredRange,
            shown = !isInPip && blockingFault == null && PlaybackCarry.listen == null,
        )
        AndroidView(
            factory = {
                PlayerView(it).apply {
                    player = controller.presentationPlayer
                    useController = false
                    resizeMode = AspectRatioFrameLayout.RESIZE_MODE_FIT
                    setShutterBackgroundColor(android.graphics.Color.BLACK)
                    // Warm promotion has already rendered offscreen; it must
                    // not wait for a second first-frame event to drop a shutter.
                    setKeepContentOnPlayerReset(controller.keepsWarmVideoOutputs)
                    screenOn.sync(this)
                    playerView = this
                }
            },
            // The presentation delegate follows the actual player for cues
            // and tracks. Warm outputs keep their application-owned Surfaces;
            // older platforms use PlayerView's ordinary SurfaceView binding.
            update = { view ->
                if (view.player !== controller.presentationPlayer) {
                    view.player = controller.presentationPlayer
                    // Collection waits for warm exposure and first-frame
                    // ownership when either receipt is still outstanding.
                    controller.collectRetiredPlayer()
                }
                screenOn.sync(view)
                playerView = view
                // The bedside view's picture fills the window under its scrim.
                view.resizeMode = if (bedsideUp) AspectRatioFrameLayout.RESIZE_MODE_ZOOM else AspectRatioFrameLayout.RESIZE_MODE_FIT
            },
            // The refit changes this view's size only; the player, its track
            // selection and its position are untouched (design §1, rule 6).
            modifier = Modifier.encoreAboutLift(aboutLift).fillMaxSize().padding(pictureInsets),
        )

        SideEffect { deviceCaptions.setPictureInPicture(isInPip) }
        val drawnCaption = deviceCaptions.text.ifEmpty { controller.progressiveCaptions.text }
        if (!isInPip && drawnCaption.isNotEmpty()) {
            Box(Modifier.fillMaxSize().padding(pictureInsets).padding(captionInsets).padding(horizontal = 24.dp).padding(bottom = maxOf(48.dp, encoreBounds.stripHeight + 8.dp))) {
                Text(drawnCaption, modifier = Modifier.align(Alignment.BottomCenter)
                    .background(Color.Black.copy(alpha = 0.75f)).padding(8.dp), color = Color.White,
                    textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                    style = MaterialTheme.typography.headlineSmall)
            }
        }
        if (!isInPip) {
            // Picture subtitles are placed in the picture, so they rise with it.
            Box(Modifier.encoreAboutLift(aboutLift).fillMaxSize().padding(pictureInsets).padding(captionInsets)) {
                PGSBitmapOverlay(
                    frame = controller.pgsOverlayFrame,
                    videoAspectRatio = videoAspectRatio,
                    transportHeight = { (encoreBounds.stripHeight - aboutLift.value).coerceAtLeast(0.dp) },
                )
            }
        }

        if (!isInPip && blockingFault == null) {
            Box(
                Modifier.fillMaxSize().focusProperties { canFocus = false }.clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                ) {
                    val input = PlayerContractInput.TapSurface
                    applyOutcome(
                        PlayerInputPolicy.route(playerSurface, inputState(), input),
                        input,
                    )
                },
            )
        }

        // One owner for this pixel. `controller.isPlaybackWaiting` used to draw
        // here as well, which meant two things decided what covered the picture
        // and the `buffering` class could never be drawn on Android at all —
        // §2.3's defect wearing the contract's clothes. The wait now reaches
        // this block the same way every other reason does: as a fault the
        // presenter raised, debounced by its class and retired by the picture.
        if (!isInPip && (findingNext || progressFault != null)) {
            val waiting = playbackWaitPresentation(
                runwaySeconds = waitRunwayMs / 1_000.0,
                httpWaitCount = controller.sessionStatus?.http_wait_count,
                buffering = progressFault?.cls == SurfaceClass.Buffering,
            )
            // A typed fault says what the player is working on ("Reconnecting
            // on another server address."); `playbackWaitPresentation` only
            // knows that it is waiting. The fault wins when there is one.
            val title = when {
                findingNext -> "Up next…"
                progressFault?.detail != null -> progressFault.detail
                // A `client_preparing` or a `media_waiting` carries no sentence
                // of its own: "Loading…" before the picture has started,
                // "Buffering…" once a started stream has run dry.
                else -> waiting.title
            }
            Column(Modifier.align(Alignment.Center).padding(stageInsets), horizontalAlignment = Alignment.CenterHorizontally) {
                CircularProgressIndicator(color = Accent)
                Text(
                    title,
                    color = Color.White,
                    modifier = Modifier.padding(top = 12.dp),
                )
                // The runway and the server's wait count, as before. They were
                // drawn whenever the player was buffering, and a progress fault
                // is what that state is now: `preparing` while the stream is
                // opening, `buffering` once it has, `recovering` while the owner
                // is working on it. "Up next…" is the screen's own errand and
                // has no player runway to report.
                if (progressFault != null && !findingNext) {
                    Text(waiting.detail, color = Color.White.copy(alpha = 0.72f))
                }
            }
        }

        if (stage.docked && !isInPip && !bedsideUp) PlayerDockBackdrop(stage)
        if (stage.hasCompanion && !isInPip && panel == null && blockingFault == null) {
            PlayerCompanionPanel(
                vm = vm,
                itemId = itemId,
                heading = playerHeading(plan.title, plan.subtitle),
                context = playerContextLine(plan.releaseDate, plan.durationMs.takeIf { it > 0 }?.let(::playerRuntimeLabel)),
                overview = plan.overview,
                positionMs = positionMs,
                durationMs = plan.durationMs,
                onHide = { vm.setPlayerCompanion(false) },
                onPlayEpisode = onPlayNext,
                modifier = stage.companionModifier(),
            )
        }

        upNext?.let { target ->
            UpNextCard(
                vm = vm,
                initial = target,
                series = plan.series,
                onCancel = { show ->
                    upNext = null
                    controller.reportExit(PlaybackExitOrigin.CloseControl)
                    if (show != null && onUpNextSeries != null) onUpNextSeries(show) else onExit()
                },
                autoplay = autoplayNext,
                visible = !isInPip,
                onPlay = { next -> upNext = null; playNext(next) },
                onClose = {
                    // Back to what the viewer was on before the episode ended.
                    upNext = null
                    controlsVisible = true
                    focus(PlayerControlId.PlayPause)
                },
            )
        }

        // A job reference, never message text: the sheet reads the job itself.
        var enhancementJob by remember { mutableStateOf<EnhancementJobRef?>(null) }
        enhancementJob?.let { job ->
            tv.plurx.app.ui.components.EnhancementWorkSheet(
                jobId = job.id,
                load = vm::enhancementWork,
                prioritize = vm::prioritizeEnhancementWork,
                cancel = vm::cancelEnhancementWork,
                onDismiss = { enhancementJob = null },
            )
        }
        val openPip: (() -> Unit)? = if (canUsePip && activity != null) {
            {
                if (controller.allowsPictureInPictureCommand()) {
                    controlsVisible = false
                    panel = null
                    val params = currentPipParams(autoEnter = false)
                    setPictureInPictureParams(activity, params)
                    enterPictureInPicture(activity, params)
                }
            }
        } else null
        val openInfo = {
            when (val opening = infoOpening(statsMode, isTelevision(context), live = false, pages = InfoPage.entries)) {
                InfoOpening.PinStrip -> stripPinned = true
                is InfoOpening.Open -> {
                    infoNavigator = PlaybackInfoNavigator(opening.page)
                    panelOpener = PlayerControlId.Info
                    panel = PlayerPanel.Info
                }
            }
        }
        // Encore's panel stands beside the transport, or its sheet over it, not in its place.
        val encorePanel = (LocalEncoreTv.current || LocalEncoreTouch.current) && (panel == PlayerPanel.Tracks || panel == PlayerPanel.Settings) && !isInPip && blockingFault == null
        if (playbackTransportOnScreen(isInPip, controlsVisible, panel, blockingFault != null) && !nightCovers(coverWindow) || encorePanel) {
            Controls(
                stage = stage,
                foldOptions = nightPlayerOptions(nightOptions(night.hinge, coverWindow, stage.docked && stage !is PlayerStage.Cover), night.propped, vm::setBedsideOnTent),
                window = stageNode?.let { DpSize(it.width, it.height) } ?: DpSize.Zero,
                onNextEpisode = tabletopNext?.let { next -> { playNext(next) } },
                onShowCompanion = if (companionHidden) { { vm.setPlayerCompanion(true) } } else null,
                touchpad = touchpad,
                diagnosticGeneration = controller.diagnosticAuthorizationGeneration,
                title = plan.title,
                subtitle = plan.subtitle,
                releaseDate = plan.releaseDate,
                runtimeLabel = plan.durationMs.takeIf { it > 0 }?.let(::playerRuntimeLabel),
                overview = plan.overview,
                positionMs = positionMs,
                durationMs = plan.durationMs,
                pendingMs = pendingMs,
                previews = previews,
                isPlaying = isPlaying,
                requestInitialFocus = panel == null,
                initialFocus = focusAfterComposition ?: PlayerControlId.PlayPause,
                focusRequestTicket = focusRequestTicket,
                focus = controlFocus,
                markerAvailable = skipOffered,
                onMarkerSlot = { markerSlot = it },
                replayHint = television && replayHintOnScreen(
                    skippedBack, controlsVisible, panel, skipOffered, enhancementChip, replay.state != null, pendingMs != null,
                ),
                replaySpan = replay.state?.let { it.startMs..it.originMs },
                onReplay = if (television) { { startSubtitleReplay() } } else null,
                encoreBounds = encoreBounds,
                about = PlayerAbout(aboutOpen, { aboutOpen = it }, onStartOver = { seekWithMarkerUndo(0L); poke() }, onTouched = ::poke, onHeld = { aboutHeld = it }),
                lastFocusedControl = lastFocusedControl,
                onControlFocused = { control ->
                    lastFocusedControl = control
                    lastInteraction += 1
                },
                onTimelineFocused = { timelineFocused = it },
                mediaFacts = playerMediaFacts(
                    file = plan.source,
                    audio = plan.audio.firstOrNull { it.index == controller.selectedAudio }
                        ?: plan.audio.firstOrNull { it.default },
                    delivered = controller.deliveredRange,
                    rendered = renderedRange(
                        delivered = controller.deliveredRange,
                        decoderMime = controller.player.videoFormat?.sampleMimeType,
                        decoderColorTransfer = controller.player.videoFormat?.colorInfo?.colorTransfer,
                        hdrTypes = displayHdrTypes,
                    ),
                    deliveredDolbyVisionProfile = controller.deliveredDolbyVisionProfile,
                    deliveredHdr10Plus = controller.deliveredHdr10Plus,
                    effectiveProcessing = controller.effectiveProcessing,
                    activeGeneration = controller.effectiveProcessingGeneration,
                    enhancement = controller.enhancement,
                    selectedCodecMime = controller.selectedVideoCodecMime,
                    toneMapPeakNits = controller.sessionStatus?.takeIf { it.id == controller.currentSessionId }?.tone_map_peak_nits,
                    toneMapPeakSource = controller.sessionStatus?.takeIf { it.id == controller.currentSessionId }?.tone_map_peak_source,
                    toneMapped = controller.sessionStatus?.takeIf { it.id == controller.currentSessionId }?.tone_mapped,
                ).let { facts -> if (LocalEncoreTv.current || LocalEncoreTouch.current) facts.map { it.encoreCompact(plan.source) } else facts },
                enhancementStatus = controller.enhancementStatus,
                onEnhancementOpen = { enhancementOpen = it },
                onViewJob = { enhancementJob = EnhancementJobRef(it) },
                marquee = preferences.layout.marqueeFamily,
                playbackMethod = tv.plurx.app.ui.playbackMethod(controller.deliveryMode),
                playbackReasons = plan.reasons,
                // The arrow is the `close` control, not the BACK key: `Back`
                // in `Transport` is `Hide`, so the arrow hid the chrome it was
                // drawn in. `closeSteps` closes what is open, then exits.
                onClose = {
                    PlayerInputPolicy.closeSteps(inputState()).forEach { outcome ->
                        applyOutcome(outcome, PlayerContractInput.Select, PlaybackExitOrigin.CloseControl)
                    }
                },
                onPlayPause = { controller.playPause(); poke() },
                onSeekBack30 = { skip(-30_000) { controller.seekBy(-30_000) } },
                onSeekBack = { skip(-10_000) { controller.seekBy(-10_000) } },
                onSeekForward = { skip(10_000) { controller.seekBy(10_000) } },
                onSeekForward30 = { skip(30_000) { controller.seekBy(30_000) } },
                onScrub = { remoteNavigation?.physicalInput(); pendingMs = it.coerceIn(0L, plan.durationMs.coerceAtLeast(0L)) },
                onScrubEnd = {
                    pendingMs?.let(::seekWithMarkerUndo)
                    pendingMs = null
                    poke()
                },
                onTracks = { origin ->
                    panelOpener = PlayerControlId.Tracks
                    val menu = origin.remoteMenu(isTelevision(context))
                    if (menu != null) remoteTrackMenu = menu else panel = PlayerPanel.Tracks
                },
                onAudio = { panelOpener = PlayerControlId.Audio; panel = PlayerPanel.Tracks },
                onSettings = {
                    panelOpener = PlayerControlId.Settings
                    panel = PlayerPanel.Settings
                },
                onInfo = openInfo,
                onPip = openPip,
            )
        }

        // Under the title while the controls are up, and in its place while they are not.
        if (television && !isInPip && blockingFault == null) ReplayPill(
            replay.state,
            Modifier.align(Alignment.TopStart).padding(
                start = tv.plurx.app.ui.EncoreTvEdge,
                top = tv.plurx.app.ui.EncoreTvBottom + if (controlsVisible || panel != null) 100.dp else 0.dp,
            ),
        )

        // After the transport, so its scrim and buttons never paint over the
        // chip. Not while a panel is open: like the transport row, the chip
        // would be a focus target outside the panel (on a television, under it).
        val slot = markerSlot
        val overlayChip = !stage.docked && !shortOverlay
        // Not over the Up next card either: credits can still be offered at the end.
        if (activeMarker != null && upNext == null && markerChipOnScreen(
                isInPip, controlsVisible, markerLingering, panel, blockingFault != null, skipOffered, pendingMs != null,
            ) && (!overlayChip || slot != null)
        ) {
            val chip: @Composable (Modifier) -> Unit = { placement ->
                TvButton(
                    onClick = {
                        recordMarkerEvent("marker_manual_skip", activeMarker.kind, "playback marker skipped")
                        recordMarkerEvent("marker_prewarm", "miss", "skip destination was not prewarmed")
                        lastMarkerSkipEndMs = activeMarker.end_ms
                        seekWithMarkerUndo(activeMarker.end_ms)
                        poke()
                    },
                    modifier = placement
                        .focusRequester(controlFocus.marker)
                        // The enhancement chip sits above this one.
                        .focusProperties { if (enhancementChip && controlsVisible && overlayChip) up = controlFocus.enhancement }
                        .onFocusChanged {
                            if (it.isFocused) lastFocusedControl = PlayerControlId.Marker
                        },
                ) { Text(activeMarker.displayLabel, fontWeight = FontWeight.SemiBold) }
            }
            if (overlayChip && slot != null) {
                MarkerChipPlacement(slot.translate(-rootOrigin)) {
                    // A large font may grow past the slot, into the gaps around it.
                    chip(Modifier.wrapContentHeight(unbounded = true))
                }
            } else {
                chip(
                    Modifier
                        .align(Alignment.BottomEnd)
                        .padding(stageInsets)
                        .padding(
                            end = 28.dp,
                            bottom = if (stage.docked) 16.dp else CoverTransportHeight + stageEdges.calculateBottomPadding() + 16.dp,
                        ),
                )
            }
        }

        DockDimLayer(
            dimmer,
            armed = dockDimArmed(
                tabletop = stage is PlayerStage.Tabletop, playing = isPlaying,
                waiting = findingNext || progressFault != null, failed = blockingFault != null,
                panelOpen = panel != null || PlaybackCarry.listen != null || remoteTrackMenu != null || enhancementJob != null || stripPinned,
                scrubbing = pendingMs != null,
                skipOffered = skipOffered,
                touchExploration = touchExplorationOn(),
            ),
            interaction = lastInteraction, stage = stage, title = playerHeading(plan.title, plan.subtitle),
            positionMs = positionMs, durationMs = plan.durationMs, touchpad = touchpad.on,
        )
        if (!isInPip && blockingFault == null && !television) PlayerNightLayer(
            night = night,
            coverWindow = coverWindow,
            playback = NightPlayback(
                title = plan.title, series = plan.subtitle, artwork = plan.artwork, item = sleepItem,
                positionMs = positionMs, durationMs = plan.durationMs, isPlaying = isPlaying,
                onPlayPause = { controller.playPause() }, onSeekBy = controller::seekBy,
            ),
            onRememberBedside = vm::setBedsideOnTent,
        )

        val pickDeviceCaptions: (String?) -> Boolean = { picked ->
            val tap = deviceCaptionTap(deviceCaptions.selected, deviceCaptions.probed, deviceCaptions.support,
                picked, deviceCaptions.language, DeviceSpeechEngine.permitted(context))
            when (tap) {
                DeviceCaptionTap.Stop -> { deviceCaptions.deselect(); true }
                DeviceCaptionTap.Wait -> {
                    controller.showCaptionNotice("Still checking what this device can do. Try again in a moment.")
                    true
                }
                is DeviceCaptionTap.Explain -> { controller.showCaptionNotice(tap.reason); true }
                DeviceCaptionTap.AskLanguage -> {
                    deviceCaptions.choosingLanguage = !deviceCaptions.choosingLanguage
                    if (deviceCaptions.choosingLanguage) deviceCaptions.start()
                    false
                }
                DeviceCaptionTap.RequestPermission, DeviceCaptionTap.Start -> {
                    deviceCaptions.choosingLanguage = false
                    if (tap == DeviceCaptionTap.Start) {
                        controller.startDeviceCaptions(picked, onSubtitleChanged)
                    } else {
                        deviceCaptions.languageAwaitingPermission = picked
                        microphonePermission.launch(DeviceSpeechEngine.PERMISSION)
                    }
                    true
                }
            }
        }
        val changeQuality: (String, PlaybackQuality) -> Unit = { reason, quality ->
            // Publish the new rung on the old reporter and wait for the
            // server to offer a successor. The position is deliberately
            // not carried in: a rung change is not a seek, and a
            // fallback samples the playhead when it actually reopens.
            // The next controller inherits the same intent and identity.
            controller.prepareReplacement(quality) { preparedPosition, preparedQuality ->
                onReload(preparedPosition, reason, preparedQuality)
            }
        }
        val qualities = qualityOptions(plan.ladder, controller.originalRefused)
        val closePanel = { panel = null; poke(); focus(panelOpener) }
        val nightSettings: @Composable ColumnScope.() -> Unit = {
            if (!television) NightSettings(
                hinge = night.hinge, item = sleepItem,
                behaviour = preferences.closeBehaviour, onBehaviour = vm::setCloseBehaviour,
                onTimerChosen = { choice ->
                    if (bedsideAfterTimer(choice, night.hinge, coverWindow, PlaybackCarry.listen != null)) {
                        PlaybackCarry.bedside = BedsideReason.Manual
                        vm.setBedsideOnTent(true)
                    }
                },
                onDismiss = { panel = null },
            )
        }
        if (encorePanel) EncorePlayerPanel(
            opener = panelOpener, bounds = encoreBounds,
            audio = encorePlayerAudio(controller.player, plan.audio, controller.selectedAudio, { controller.progressiveCaptions.off(); deviceCaptions.deselect() }) { onAudioChanged(it); controller.switchAudio(it) },
            subtitles = encorePlayerSubtitles(
                controller.player, plan.subtitles, controller.selectedSubtitle, controller.progressiveCaptions, deviceCaptions, controller.offersDeviceCaptions, pickDeviceCaptions,
                onAISubtitles = { route, language -> onSubtitleChanged(SubtitleChoice(null)); controller.toggleAISubtitles(route, language, onSubtitleChanged) },
                onSubtitle = {
                    if (controller.switchSubtitle(it)) onSubtitleChanged(SubtitleChoice(it,
                        plan.subtitles.firstOrNull { track -> track.index == it }?.downloaded_subtitle_id))
                },
            ),
            quality = encorePlayerQuality(
                qualities, preferences.playbackQuality, controller.retainedQualityRequest,
                onQuality = { vm.setPlaybackQuality(it); changeQuality("quality", it) },
                onRetry = { changeQuality("quality", it) }, onRestart = controller::applyRetainedQualityWithRestart,
            ),
            more = encorePlayerMore(
                autoplay = preferences.autoplayNext, onAutoplay = vm::setAutoplayNext,
                autoSkip = preferences.autoSkip, onAutoSkip = vm::setAutoSkip,
                retain = controller.retainOutput, onRetain = controller::setRetainOutput,
                offsetMs = controller.audioOffsetMs, declaredOffsetMs = plan.declaredOffsetMs,
                onOffset = { controller.setAudioOffset(it); onAudioOffsetChanged(it) },
                onInfo = { closePanel(); openInfo() },
                onPip = openPip?.let { open -> { closePanel(); open() } },
                enhancement = controller.enhancementStatus, onViewJob = { closePanel(); enhancementJob = EnhancementJobRef(it) },
                onReport = { closePanel(); tv.plurx.app.diagnostics.openDiagnosticReport("playback", plan.title, controller.diagnosticAuthorizationGeneration) },
            ),
            extra = if (television) null else nightSettings,
            onClose = closePanel,
        )
        when (if (isInPip || blockingFault != null || encorePanel) null else panel) {
            PlayerPanel.Tracks -> TrackMenu(
                player = controller.player,
                serverAudio = plan.audio,
                serverSubtitles = plan.subtitles,
                serverControlledAudio = true,
                selectedServerAudio = controller.selectedAudio,
                selectedServerSubtitle = controller.selectedSubtitle,
                progressiveCaptions = controller.progressiveCaptions,
                deviceCaptions = deviceCaptions,
                offersDeviceCaptions = controller.offersDeviceCaptions,
                onDeviceCaptions = pickDeviceCaptions,
                onAISubtitles = { route, language -> onSubtitleChanged(SubtitleChoice(null)); controller.toggleAISubtitles(route, language, onSubtitleChanged) },
                onServerAudio = {
                    onAudioChanged(it)
                    controller.switchAudio(it)
                    panel = null
                    poke()
                    focus(panelOpener)
                },
                onServerSubtitle = {
                    if (controller.switchSubtitle(it)) onSubtitleChanged(SubtitleChoice(it,
                        plan.subtitles.firstOrNull { track -> track.index == it }?.downloaded_subtitle_id))
                    panel = null
                    poke()
                    focus(panelOpener)
                },
                onDismiss = {
                    panel = null
                    poke()
                    focus(panelOpener)
                },
            )
            PlayerPanel.Settings -> PlayerSettings(
                vm = vm,
                qualityOptions = qualities,
                retainedQuality = controller.retainedQualityRequest,
                onApplyWithRestart = controller::applyRetainedQualityWithRestart,
                audioOffsetMs = controller.audioOffsetMs,
                declaredOffsetMs = plan.declaredOffsetMs,
                currentPosition = controller::positionForPlaybackIntent,
                onReload = { _, reason, quality -> changeQuality(reason, quality) },
                onAudioOffset = {
                    controller.setAudioOffset(it)
                    onAudioOffsetChanged(it)
                },
                retainOutput = controller.retainOutput,
                onRetainOutput = controller::setRetainOutput,
                onDismiss = {
                    panel = null
                    poke()
                    focus(panelOpener)
                },
                extra = nightSettings,
            )
            PlayerPanel.Info -> if (playbackInfo != null) PlaybackInfoHost(
                info = playbackInfo,
                navigator = infoNavigator,
                onClose = {
                    panel = null
                    poke()
                    focus(PlayerControlId.Info)
                },
                surface = infoSurface,
                stripPinned = stripPinned,
                onToggleStrip = { stripPinned = !stripPinned },
                onPin = {
                    stripPinned = true
                    storeInfoMode(storedModeAfterPin(true))
                    panel = null
                    poke()
                    focus(PlayerControlId.Info)
                },
                onVisit = { page -> storeInfoMode(storedModeAfterVisit(page, statsMode, isTelevision(context))) },
            ) else Unit
            null -> Unit
        }

        // The pinned strip stays over the picture; on a phone the open sheet replaces it.
        if (playbackInfo != null && stripPinned && !isInPip && blockingFault == null &&
            !(panel == PlayerPanel.Info && infoSurface != InfoSurface.Television)
        ) {
            PlaybackStatsStrip(
                info = playbackInfo,
                surface = infoSurface,
                onExpand = {
                    infoNavigator = PlaybackInfoNavigator(InfoPage.Overview)
                    panelOpener = PlayerControlId.Info
                    panel = PlayerPanel.Info
                },
                onClose = {
                    stripPinned = false
                    if (infoSurface != InfoSurface.Television) storeInfoMode(storedModeAfterPin(false))
                },
            )
        }

        blockingFault?.let { fault ->
            PlaybackFailed(fault = fault, onAction = { action -> onSurfaceAction(action) })
        }

        bannerFault?.let { fault ->
            // The title first, because the one fault that has both is a
            // blocking surface the agreement rule demoted: "Playback recovered"
            // is the news, and the sentence under it is about the failure that
            // lost. The actions come with it — a failed change that offers no
            // Retry is the dead end this contract exists to remove.
            val notice = fault.title ?: fault.detail
            val actions = surfaceActions(fault)
            if (notice != null || actions.isNotEmpty()) {
                Column(
                    Modifier
                        .align(Alignment.TopCenter)
                        .padding(top = 24.dp, start = 40.dp, end = 40.dp)
                        .background(Color.Black.copy(alpha = 0.82f), MaterialTheme.shapes.medium)
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    if (notice != null) {
                        Text(
                            text = notice,
                            color = Color.White,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                    if (actions.isNotEmpty()) {
                        Spacer(Modifier.size(8.dp))
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            actions.forEach { action ->
                                TvButton(onClick = { onSurfaceAction(action) }) {
                                    Text(surfaceActionLabel(action))
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** Authored bitmap composition, above video and below every player control. */
@Composable
internal fun PGSBitmapOverlay(
    frame: PGSOverlayFrame?,
    videoAspectRatio: Float,
    modifier: Modifier = Modifier,
    /** The strip's height over this overlay, read as the overlay is drawn: it moves with the About bar. */
    transportHeight: () -> Dp = { 0.dp },
) {
    val composition = frame ?: return
    Canvas(
        modifier
            .fillMaxSize()
            .focusProperties { canFocus = false }
            .semantics {
                contentDescription = "PGS subtitle overlay"
                stateDescription = composition.cue.id
            },
    ) {
        val video = PGSOverlayPolicy.videoRect(size.width, size.height, videoAspectRatio)
        if (video.width <= 0 || video.height <= 0) return@Canvas
        clipRect(
            left = video.x,
            top = video.y,
            right = video.x + video.width,
            bottom = video.y + video.height,
        ) {
            val destinations = composition.objects.map { rendered ->
                PGSOverlayPolicy.objectRect(rendered.object_, composition.cue.canvasWidth, composition.cue.canvasHeight, video)
            }
            // Keep authored placement unless the actual control strip intersects the caption.
            val bottom = destinations.maxOfOrNull { it.y + it.height } ?: return@clipRect
            val top = destinations.minOf { it.y }
            val strip = transportHeight()
            val lift = if (strip > 0.dp) (bottom - (size.height - strip.toPx())).coerceIn(0f, (top - video.y).coerceAtLeast(0f)) else 0f
            composition.objects.forEachIndexed { index, rendered ->
                val destination = destinations[index]
                drawImage(
                    image = rendered.bitmap.asImageBitmap(),
                    dstOffset = IntOffset(destination.x.roundToInt(), (destination.y - lift).roundToInt()),
                    dstSize = IntSize(
                        destination.width.roundToInt().coerceAtLeast(1),
                        destination.height.roundToInt().coerceAtLeast(1),
                    ),
                )
            }
        }
    }
}

@Composable
internal fun Controls(
    /** Where the transport sits: over the picture, or docked in regions of its own (PlayerStage.kt, PlayerDock.kt). */
    stage: PlayerStage = PlayerStage.Overlay,
    /** The player's own size, which the docked regions divide. */
    window: DpSize = DpSize.Zero,
    /** Shown when the companion panel would fit but the viewer hid it. */
    onShowCompanion: (() -> Unit)? = null,
    encoreBounds: EncoreTransportBounds? = null,
    /** Tabletop, for an episode with a next one. */
    onNextEpisode: (() -> Unit)? = null,
    /** Tabletop: the switch to the touchpad and the pad's state (PlayerTouchpad.kt). */
    touchpad: DockTouchpad? = null,
    /** A foldable's Listen and Bedside (PlayerNight.kt): in the overlay's options and the cover's buttons row. */
    foldOptions: List<PlayerOption> = emptyList(),
    diagnosticGeneration: Long? = null,
    title: String,
    subtitle: String? = null,
    releaseDate: String? = null,
    runtimeLabel: String? = null,
    overview: String? = null,
    positionMs: Long,
    durationMs: Long,
    pendingMs: Long? = null,
    /** The file's seek bar pictures (ScrubPreviews.kt). */
    previews: ScrubPreviews? = null,
    isPlaying: Boolean,
    requestInitialFocus: Boolean,
    initialFocus: PlayerControlId = PlayerControlId.PlayPause,
    focusRequestTicket: Int = 0,
    mediaFacts: List<MediaFact> = emptyList(),
    /** The pending upgrade's stage; its one chip sits with the facts until active or declined. */
    enhancementStatus: tv.plurx.app.data.EnhancementStatus? = null,
    onEnhancementOpen: (Boolean) -> Unit = {},
    onViewJob: ((String) -> Unit)? = null,
    /** A manual skip is offered: the chip is above the timeline. */
    markerAvailable: Boolean = false,
    /** Where the overlay transport keeps the chip, in root coordinates. */
    onMarkerSlot: (ComposeRect) -> Unit = {},
    /** The hint after a skip back, in the skip chip's row; never with that chip. */
    replayHint: Boolean = false,
    /** What a subtitle replay is replaying, marked on the timeline. */
    replaySpan: LongRange? = null,
    /** "What was that?"; null where there is no subtitle replay, and then no button. */
    onReplay: (() -> Unit)? = null,
    focus: PlayerControlFocus? = null,
    lastFocusedControl: PlayerControlId = PlayerControlId.PlayPause,
    onControlFocused: (PlayerControlId) -> Unit = {},
    onTimelineFocused: (Boolean) -> Unit = {},
    onClose: () -> Unit,
    onPlayPause: () -> Unit,
    onSeekBack30: () -> Unit,
    onSeekBack: () -> Unit,
    onSeekForward: () -> Unit,
    onSeekForward30: () -> Unit,
    onScrub: (Long) -> Unit,
    onScrubEnd: () -> Unit,
    onTracks: ((TrackMenuOrigin) -> Unit)?,
    onSettings: (() -> Unit)?,
    /** Null where there is no playback info to open. */
    onInfo: (() -> Unit)?,
    onPip: (() -> Unit)?,
    /**
     * Marquee layout: title, quality pills and the playback-method badge sit
     * top-leading on their own scrim and show and hide with these controls.
     * Placement only — every value comes from state the player already holds.
     */
    marquee: Boolean = false,
    playbackMethod: tv.plurx.app.ui.PlaybackMethod? = null,
    playbackReasons: List<String> = emptyList(),
    /** Encore's Audio control, which opens the track panel on audio. */
    onAudio: (() -> Unit)? = null,
    /** Encore's Quality control; without it, quality is a list of the panel only. */
    onQuality: (() -> Unit)? = null,
    /** The server a shared title comes from, named with the pills. */
    from: String? = null,
    /** Encore's About shelf (EncorePlayerAbout.kt); the other layouts have none. */
    about: PlayerAbout? = null,
) {
    // Set by the buttons row (see Buttons): a row too narrow for the ±30 s
    // skips leaves them out, and the remote's order must not keep keys that
    // nothing on screen answers to, or navigating past ±10 s stops on nothing.
    var transportCompact by remember { mutableStateOf(false) }
    RemoteOrder(buildList {
        if (durationMs > 0) add("player:Timeline")
        if (onReplay != null) add("player:Replay")
        addAll(
            (if (transportCompact) listOf("SkipBack", "PlayPause", "SkipForward")
            else listOf("SkipBack30", "SkipBack", "PlayPause", "SkipForward", "SkipForward30")).map { "player:$it" },
        )
        if (onTracks != null) add("player:Tracks")
    })
    val ownFocus = remember { PlayerControlFocus() }
    val resolvedFocus = focus ?: ownFocus
    val formFactor = currentFormFactor()
    RequestInitialFocus(
        resolvedFocus.requester(initialFocus),
        enabled = requestInitialFocus,
        token = focusRequestTicket,
        // Navigation, not arrival: a second request 80 ms later would undo a
        // press the viewer made in between.
        reinforce = false,
    )
    // The timeline row is composed only when a duration is known, so pointing
    // `up` at its requester on an unknown-duration stream aimed focus at a
    // node that was never attached.
    val pad = touchpad?.takeIf { stage is PlayerStage.Tabletop }
    // The pad's thin timeline takes no focus.
    val timelineAbove = durationMs > 0L && pad?.on != true
    // The pending upgrade's chip is a row of its own above the timeline (and
    // above a skip marker's chip). The docked and short transports are a
    // touch screen's and place the chip elsewhere.
    val short = shortWindow(window.width, window.height, formFactor == FormFactor.Television) && window != DpSize.Zero
    val aboveTimeline = if (enhancementStatus?.chipWord != null && !stage.docked && !short && !LocalEncoreTv.current && !LocalEncoreTouch.current) resolvedFocus.enhancement else FocusRequester.Cancel
    val upFromTransport = if (timelineAbove) resolvedFocus.timeline else aboveTimeline
    // Without a timeline the chip is one press above the buttons, and Down goes back to the one left.
    var chipReturn by remember { mutableStateOf(PlayerControlId.PlayPause) }
    SideEffect { if (lastFocusedControl.isTransport) chipReturn = lastFocusedControl }
    val enhancementChipModifier = Modifier
        .focusRequester(resolvedFocus.enhancement)
        .focusProperties {
            down = when {
                markerAvailable && durationMs > 0L -> resolvedFocus.marker
                timelineAbove -> resolvedFocus.timeline
                else -> resolvedFocus.requester(chipReturn)
            }
        }
        .onFocusChanged { if (it.hasFocus) onControlFocused(PlayerControlId.Enhancement) }

    // Encore's About handle is the one thing under a television's controls.
    val aboutFocus = remember { FocusRequester() }
    val belowTransport = if (about != null && LocalEncoreTv.current) aboutFocus else FocusRequester.Default

    @Composable
    fun transportModifier(control: PlayerControlId): Modifier = Modifier
        .focusRequester(resolvedFocus.requester(control))
        .focusProperties { up = upFromTransport; down = belowTransport }
        .onFocusChanged { if (it.isFocused) onControlFocused(control) }

    // The shared Tracks → Settings → Info → PiP transport order, once for
    // every arrangement.
    // Keep the shared transport options contiguous in their contract
    // order; reporting follows them without intercepting D-pad steps.
    val tracksOption = onTracks?.let { tracks ->
        PlayerOption(
            Icons.Filled.ClosedCaption, "Audio and subtitles", "Subtitles",
            transportModifier(PlayerControlId.Tracks)
                .then(if (LocalEncoreTouch.current && encoreBounds != null) Modifier.onGloballyPositioned {
                    encoreBounds.subtitleButton = it.boundsInWindow()
                } else Modifier)
                .remoteAction("player:Tracks", "Audio and subtitles") {
                tracks(TrackMenuOrigin.Companion)
                RemoteOutcome.Applied
            },
            { tracks(TrackMenuOrigin.Local) },
        )
    }
    val nextOption = onNextEpisode?.let { PlayerOption(Icons.Filled.SkipNext, "Next episode", "Next", onClick = it) }
    val options = buildList {
        tracksOption?.let(::add)
        onQuality?.let { add(PlayerOption(Icons.Filled.Tune, "Quality", "Quality", transportModifier(PlayerControlId.Quality), it)) }
        onSettings?.let {
            // Beside Quality the sliders are taken, and this opens the rest.
            add(if (onQuality != null) PlayerOption(Icons.Filled.MoreHoriz, "More", "More", transportModifier(PlayerControlId.Settings), it)
            else PlayerOption(Icons.Filled.Tune, "Playback settings", "Settings", transportModifier(PlayerControlId.Settings), it))
        }
        onInfo?.let { add(PlayerOption(Icons.Filled.Info, "Playback info", "Info", transportModifier(PlayerControlId.Info), it)) }
        onPip?.let { add(PlayerOption(Icons.Filled.PictureInPictureAlt, "Picture in picture", "Mini", transportModifier(PlayerControlId.PictureInPicture), it)) }
    }
    val dockExtras = buildList {
        nextOption?.let(::add)
        onShowCompanion?.let { add(PlayerOption(Icons.Filled.VerticalSplit, "Show panel", "Panel", onClick = it)) }
    }

    @Composable
    fun TransportOptions() {
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            (options + dockExtras + foldOptions).forEach { option ->
                TvIconButton(onClick = option.onClick, modifier = option.modifier) {
                    Icon(option.icon, contentDescription = option.description, tint = Color.White)
                }
            }
            // Encore's sheet has it under More (AND-23).
            if (!LocalEncoreTouch.current || onSettings == null) tv.plurx.app.diagnostics.DiagnosticReportButton(category="playback",positiveTitle=title,generation=diagnosticGeneration)
        }
    }

    @Composable
    fun Timeline(touchHeight: Dp, modifier: Modifier = Modifier) {
        if (durationMs > 0L) {
            TimelineRow(
                positionMs = positionMs,
                durationMs = durationMs,
                pendingMs = pendingMs,
                focusRequester = resolvedFocus.timeline,
                upRequester = if (markerAvailable) resolvedFocus.marker else aboveTimeline,
                downRequester = resolvedFocus.requester(
                    lastFocusedControl.takeIf { it.isTransport } ?: PlayerControlId.PlayPause,
                ),
                onFocusChanged = { focused ->
                    onTimelineFocused(focused)
                    if (focused) onControlFocused(PlayerControlId.Timeline)
                },
                onTouchPreview = onScrub,
                onTouchCommit = onScrubEnd,
                touchHeight = touchHeight,
                previews = previews,
                tip = stage !is PlayerStage.Tabletop,
                countsDown = LocalEncoreTv.current || LocalEncoreTouch.current,
                marked = replaySpan,
                modifier = modifier.remoteAction("player:Timeline", "Playback timeline") { RemoteOutcome.Unsupported },
            )
        }
    }

    @Composable
    fun Buttons(scale: Float = 1f, filled: Boolean = false, compact: Boolean = false) {
        SideEffect { transportCompact = compact }
        TransportButtons(
            scale = scale,
            filled = filled,
            compact = compact,
            isPlaying = isPlaying,
            above = if (durationMs > 0L) resolvedFocus.timeline else aboveTimeline,
            below = belowTransport,
            focus = resolvedFocus,
            onFocused = onControlFocused,
            onReplay = onReplay,
            onPlayPause = onPlayPause,
            onSeekBack30 = onSeekBack30,
            onSeekBack = onSeekBack,
            onSeekForward = onSeekForward,
            onSeekForward30 = onSeekForward30,
        )
    }

    val context = playerContextLine(releaseDate, runtimeLabel)
    val notice: @Composable () -> Unit = {
        enhancementStatus?.let { tv.plurx.app.ui.components.EnhancementPendingChip(it, ringOnly = true, onViewJob = onViewJob) }
    }
    val aboutWords = about?.let { EncorePlayerAbout.text(title, subtitle, releaseDate, durationMs, overview) }
    if (LocalEncoreTv.current) {
        EncorePlayerChrome(
            bounds = encoreBounds, title = title, subtitle = subtitle, releaseDate = releaseDate, durationMs = durationMs,
            facts = mediaFacts, method = playbackMethod, reasons = playbackReasons, enhancement = enhancementStatus?.chipWord, from = from,
            markerAvailable = markerAvailable, onMarkerSlot = onMarkerSlot, replayHint = replayHint,
            timeline = { Timeline(24.dp) }, buttons = { Buttons() },
            aboutOpen = about?.open == true,
            about = if (about != null && aboutWords != null) ({
                // Up, or Select on the handle, returns to the control the viewer came from, which closes the shelf.
                val back = resolvedFocus.requester(chipReturn)
                val up = Modifier.focusProperties { up = back }
                EncoreAboutShelf(aboutWords, about, startOver = durationMs > 0L, handle = Modifier.focusRequester(aboutFocus).then(up), beside = up) { back.requestFocus() }
            }) else null,
        ) {
            tracksOption?.let { EncorePlayerButton("Subtitles", it.onClick, it.modifier, icon = it.icon) }
            onAudio?.let { EncorePlayerButton("Audio", it, transportModifier(PlayerControlId.Audio), icon = Icons.AutoMirrored.Filled.VolumeUp) }
            onInfo?.let { EncorePlayerButton("Info", it, transportModifier(PlayerControlId.Info), icon = Icons.Filled.Info) }
            onQuality?.let { EncorePlayerButton("Quality", it, transportModifier(PlayerControlId.Quality), icon = Icons.Filled.Tune) }
            val more = onSettings
            // A download has nothing else to open, so its report stands alone.
            if (more != null) EncorePlayerButton("More", more, transportModifier(PlayerControlId.Settings), icon = Icons.Filled.MoreHoriz)
            else EncorePlayerButton("Report a problem", { tv.plurx.app.diagnostics.openDiagnosticReport("playback", title, diagnosticGeneration) }, transportModifier(PlayerControlId.Settings), icon = Icons.Filled.Flag)
        }
        return
    }
    if (LocalEncoreTouch.current && !stage.docked) {
        val sideActions = buildList {
            onQuality?.let { add(PlayerOption(Icons.Filled.Tune, "Quality", "Quality", transportModifier(PlayerControlId.Quality), it)) }
            onInfo?.let { add(PlayerOption(Icons.Filled.Info, "Playback info", "Info", transportModifier(PlayerControlId.Info), it)) }
            onSettings?.let { add(PlayerOption(Icons.Filled.MoreHoriz, "More", "More", transportModifier(PlayerControlId.Settings), it)) }
            // Downloads have their own settings sheet without the report action.
            if (onSettings == null || onTracks == null) add(PlayerOption(Icons.Filled.Flag, "Report a problem", "Report") {
                tv.plurx.app.diagnostics.openDiagnosticReport("playback", title, diagnosticGeneration)
            })
            addAll(dockExtras)
            addAll(foldOptions)
        }
        EncoreTouchTransport(
            encoreBounds, onClose, tracksOption, sideActions,
            heading = { EncorePlayerTitle(title, subtitle, releaseDate, durationMs, mediaFacts, playbackMethod, playbackReasons, enhancementStatus?.chipWord, from, it) },
            timeline = {
                val density = LocalDensity.current
                if (durationMs > 0L || markerAvailable) Spacer(Modifier.fillMaxWidth().height(if (markerAvailable) MarkerChipHeight else 0.dp)
                    .onGloballyPositioned { if (durationMs > 0L) onMarkerSlot(markerSlotAbove(it.positionInRoot(), it.size, with(density) { MarkerChipHeight.toPx() })) }
                    .testTag("marker-slot"))
                Timeline(32.dp)
            },
            buttons = { Buttons() },
            about = if (about != null && aboutWords != null) ({ EncoreAboutSheet(aboutWords, about, startOver = durationMs > 0L, bounds = encoreBounds) }) else null,
        )
        return
    }
    if (stage.docked) {
        val report = PlayerOption(
            Icons.Filled.Flag, "Report a problem", "Report", Modifier.testTag("diagnostics-open"),
        ) { tv.plurx.app.diagnostics.openDiagnosticReport("playback", title, diagnosticGeneration) }
        val switchInRow = pad != null && !pad.on && touchpadSwitchInRow(window.width - 48.dp, options.size + dockExtras.size + 1)
        DockedTransport(
            stage = stage,
            window = window,
            onClose = onClose,
            // A cover screen has room for the options beside the title only.
            options = when {
                stage is PlayerStage.Cover -> options
                pad?.on == true -> listOfNotNull(tracksOption, nextOption, touchpadSwitch(pad))
                switchInRow -> options + dockExtras + report + touchpadSwitch(pad!!)
                else -> options + dockExtras + report
            },
            title = playerHeading(title, subtitle),
            heading = { modifier, wide ->
                DockHeading(
                    title = playerHeading(title, subtitle),
                    context = context,
                    // The panel beside or under the dock already tells the story.
                    overview = overview.takeUnless { stage.hasCompanion },
                    wide = wide,
                    onClose = onClose,
                    modifier = modifier,
                    hasFacts = mediaFacts.isNotEmpty() || enhancementStatus != null || marquee && playbackMethod != null,
                    action = pad?.takeIf { !it.on && !switchInRow }?.let(::touchpadSwitch),
                ) {
                    mediaFacts.forEach { if (marquee) tv.plurx.app.ui.QualityPill(it, VideoChrome.text) else MediaFactChip(it, ground = VideoChrome.background) }
                    if (marquee) playbackMethod?.let { tv.plurx.app.ui.PlaybackMethodBadge(it, playbackReasons, VideoChrome) }
                    enhancementStatus?.let { tv.plurx.app.ui.components.EnhancementPendingChip(it, onViewJob = onViewJob) }
                }
            },
            timeline = { Timeline(it) },
            buttons = { scale -> if (stage is PlayerStage.Cover) ButtonsBetween(foldOptions) { compact -> Buttons(scale, filled = true, compact = compact) } else Buttons(scale, filled = true) },
            notice = notice,
            pad = pad?.takeIf { it.on }?.let { touch ->
                { modifier ->
                    TouchPad(
                        positionMs, durationMs, pendingMs, isPlaying, onScrub, onScrubEnd, touch.onScrubCancel,
                        onPlayPause, onSeekBack, onSeekForward, touch.brightness,
                        transportModifier(PlayerControlId.PlayPause), modifier,
                    )
                }
            },
            thinTimeline = { ThinTimeline(positionMs, durationMs, pendingMs, it) },
            preview = pendingMs?.takeIf { stage is PlayerStage.Tabletop }?.let { target ->
                { modifier -> ScrubPreviewCard(target, positionMs, pad?.chapterAt?.invoke(target), modifier, previews) }
            },
        )
        return
    }
    if (short) {
        // Too short for the ordinary transport and no strip to dock in: the
        // short one over the picture, on solid ground.
        Box(Modifier.fillMaxSize()) {
            ShortTransport(
                title = playerHeading(title, subtitle),
                onClose = onClose,
                options = options,
                timeline = { Timeline(it) },
                buttons = { scale -> ButtonsBetween(foldOptions) { compact -> Buttons(scale, filled = true, compact = compact) } },
                notice = notice,
                modifier = Modifier.align(Alignment.BottomCenter).fillMaxWidth().background(VideoChrome.background),
            )
        }
        return
    }

    @Composable
    fun OverlayTransport(modifier: Modifier) {
        Column(
            modifier
                .fillMaxWidth()
                .background(
                    Brush.verticalGradient(
                        listOf(Color.Transparent, Color.Black.copy(alpha = 0.9f)),
                    ),
                )
                .padding(horizontal = if (formFactor == FormFactor.Compact) 12.dp else 28.dp)
                .padding(top = if (marquee && formFactor != FormFactor.Television) 24.dp else 72.dp, bottom = 22.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (!marquee) Text(
                playerHeading(title, subtitle),
                color = Color.White,
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.Bold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            // Under Marquee the facts move up beside the title; the pending
            // enhancement chip (an action) stays here with the controls.
            if (marquee && enhancementStatus != null) {
                tv.plurx.app.ui.components.EnhancementPendingChip(enhancementStatus, enhancementChipModifier, onOpenChange = onEnhancementOpen, onViewJob = onViewJob)
            } else if (!marquee && (mediaFacts.isNotEmpty() || enhancementStatus != null)) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    mediaFacts.forEach { fact -> MediaFactChip(fact, ground = VideoChrome.background) }
                    enhancementStatus?.let { tv.plurx.app.ui.components.EnhancementPendingChip(it, enhancementChipModifier, onOpenChange = onEnhancementOpen, onViewJob = onViewJob) }
                }
            }

            context?.let {
                Text(
                    it,
                    color = Color.White.copy(alpha = 0.74f),
                    style = MaterialTheme.typography.bodyMedium,
                    maxLines = 1,
                )
            }

            overview?.trim()?.takeIf { it.isNotEmpty() }?.let { summary ->
                // Gives up its lines before the controls give up any height.
                FittedText(
                    summary,
                    color = Color.White.copy(alpha = 0.88f),
                    style = MaterialTheme.typography.bodyMedium,
                    maxLines = 3,
                    modifier = Modifier.weight(1f, fill = false).widthIn(max = 980.dp),
                )
            }

            // Nothing at all without a timeline or an offer, as before: an
            // empty child would still take the column's spacing.
            if (durationMs > 0L || markerAvailable) Column {
                // The chip's own row while offered, so it covers nothing. It
                // reports its place either way (the timeline does not move), so
                // an offer made with the controls hidden knows where to go.
                // Not before the timeline exists: the place would be its own.
                val density = LocalDensity.current
                Box(
                    Modifier
                        .fillMaxWidth()
                        .height(if (markerAvailable || replayHint) MarkerChipHeight else 0.dp)
                        .onGloballyPositioned {
                            if (durationMs > 0L) onMarkerSlot(markerSlotAbove(it.positionInRoot(), it.size, with(density) { MarkerChipHeight.toPx() }))
                        }
                        .testTag("marker-slot"),
                    contentAlignment = Alignment.CenterEnd,
                ) { if (replayHint) ReplayHint() }
                Timeline(24.dp, Modifier.padding(top = 4.dp))
            }

            BoxWithConstraints(Modifier.fillMaxWidth().padding(top = 4.dp)) {
                if (formFactor != FormFactor.Compact || maxWidth >= 700.dp) {
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Buttons()
                        Spacer(Modifier.weight(1f))
                        TransportOptions()
                    }
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) { Buttons() }
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) { TransportOptions() }
                    }
                }
            }
        }
    }

    if (marquee) {
        // One column, so the transport starts where the heading ends whatever
        // height its pills take.
        Column(Modifier.fillMaxSize()) {
            MarqueePlayerHeading(
                title = title,
                subtitle = subtitle,
                mediaFacts = mediaFacts,
                method = playbackMethod,
                reasons = playbackReasons,
                television = formFactor == FormFactor.Television,
                compact = formFactor == FormFactor.Compact,
                onClose = onClose,
                from = from,
            )
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.BottomCenter) {
                OverlayTransport(Modifier)
            }
        }
    } else {
        Box(Modifier.fillMaxSize()) {
            Row(
                Modifier.align(Alignment.TopStart).fillMaxWidth().padding(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TvIconButton(
                    onClick = onClose,
                    modifier = Modifier.focusProperties {
                        canFocus = formFactor != FormFactor.Television
                    },
                ) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Close", tint = Color.White)
                }
            }
            OverlayTransport(Modifier.align(Alignment.BottomCenter))
        }
    }
}

internal fun playerHeading(title: String, subtitle: String?): String =
    listOfNotNull(subtitle?.trim()?.takeIf { it.isNotEmpty() }, title.trim())
        .joinToString("   ·   ")

internal fun playerContextLine(releaseDate: String?, runtimeLabel: String?): String? =
    listOfNotNull(
        releaseDate?.trim()?.takeIf { it.isNotEmpty() },
        runtimeLabel?.trim()?.takeIf { it.isNotEmpty() },
    ).takeIf { it.isNotEmpty() }?.joinToString("   ·   ")

@Composable
private fun SeekArrows(count: Int, backward: Boolean, label: String, extent: Dp = 34.dp) {
    Canvas(Modifier.size(extent).semantics { contentDescription = label }) {
        val scale = size.width / 32f
        val top = (size.height - 24f * scale) / 2f
        fun x(value: Float): Float = (if (backward) 32f - value else value) * scale
        repeat(count) { index ->
            val start = (if (count == 2) 7f else 2f) + index * 10f
            val arrow = Path().apply {
                moveTo(x(start), top + 5f * scale)
                lineTo(x(start + 8f), top + 12f * scale)
                lineTo(x(start), top + 19f * scale)
                close()
            }
            drawPath(arrow, Color.White)
        }
    }
}

@Composable
private fun TransportButtons(
    /** 1 everywhere but a roomy dock; see PlayerStage.transportScale. */
    scale: Float = 1f,
    /** In a dock the play button is the screen's one primary action and carries the accent. */
    filled: Boolean = false,
    /**
     * Too narrow for all five ([transportCompact]): the ±30 s skips are left
     * out and their focus requesters move onto the ±10 s ones, so focus sent
     * to a ±30 s skip (restored, or from the timeline) lands beside it.
     */
    compact: Boolean = false,
    isPlaying: Boolean,
    /** Where Up goes: the timeline, the chip above it, or nowhere. */
    above: FocusRequester,
    /** Where Down goes: Encore's About handle on a television, or wherever is nearest. */
    below: FocusRequester = FocusRequester.Default,
    focus: PlayerControlFocus,
    onFocused: (PlayerControlId) -> Unit,
    /** First in the row, whatever the width; null draws none. */
    onReplay: (() -> Unit)? = null,
    onPlayPause: () -> Unit,
    onSeekBack30: () -> Unit,
    onSeekBack: () -> Unit,
    onSeekForward: () -> Unit,
    onSeekForward30: () -> Unit,
) {
    @Composable
    fun modifier(control: PlayerControlId, size: Dp?, standsIn: PlayerControlId? = null): Modifier = Modifier
        .remoteAction("player:${control.name}", when (control) { PlayerControlId.Replay -> SUBTITLE_REPLAY_BUTTON_LABEL; PlayerControlId.SkipBack30 -> "Back 30 seconds"; PlayerControlId.SkipBack -> "Back 10 seconds"; PlayerControlId.PlayPause -> if (isPlaying) "Pause" else "Play"; PlayerControlId.SkipForward -> "Forward 10 seconds"; PlayerControlId.SkipForward30 -> "Forward 30 seconds"; else -> "Playback control" }) {
            when (control) {
                PlayerControlId.Replay -> onReplay?.invoke() ?: return@remoteAction RemoteOutcome.Unsupported
                PlayerControlId.SkipBack30 -> onSeekBack30()
                PlayerControlId.SkipBack -> onSeekBack()
                PlayerControlId.PlayPause -> onPlayPause()
                PlayerControlId.SkipForward -> onSeekForward()
                PlayerControlId.SkipForward30 -> onSeekForward30()
                else -> return@remoteAction RemoteOutcome.Unsupported
            }
            RemoteOutcome.Applied
        }
        .then(size?.let { Modifier.size(it) } ?: Modifier)
        .focusRequester(focus.requester(control))
        .then(standsIn?.let { Modifier.focusRequester(focus.requester(it)) } ?: Modifier)
        .focusProperties { up = above; down = below }
        .onFocusChanged { if (it.isFocused) onFocused(control) }

    // The row ends here, so Left stops on it.
    @Composable
    fun replayModifier(size: Dp?) = modifier(PlayerControlId.Replay, size)
        .focusProperties { left = FocusRequester.Cancel }
        .testTag("player-replay")

    val touch = LocalEncoreTouch.current
    if (LocalEncoreTv.current || touch) {
        Row(horizontalArrangement = Arrangement.spacedBy(if (touch) 4.dp else 10.dp), verticalAlignment = Alignment.CenterVertically) {
            @Composable
            fun skip(control: PlayerControlId, text: String, spoken: String, act: () -> Unit) =
                EncorePlayerButton(text, act, modifier(control, if (touch) 48.dp else EncorePlayerButtonSize).semantics { contentDescription = spoken }, round = true)
            onReplay?.let { EncorePlayerButton(SUBTITLE_REPLAY_BUTTON_LABEL, it, replayModifier(null), icon = Icons.Filled.Replay) }
            skip(PlayerControlId.SkipBack30, "-30", "Back 30 seconds", onSeekBack30)
            skip(PlayerControlId.SkipBack, "-10", "Back 10 seconds", onSeekBack)
            EncorePlayerButton(
                null, onPlayPause, modifier(PlayerControlId.PlayPause, 48.dp), round = true, primary = touch,
                icon = if (isPlaying) Icons.Filled.Pause else Icons.Filled.PlayArrow, description = if (isPlaying) "Pause" else "Play",
            )
            skip(PlayerControlId.SkipForward, "+10", "Forward 10 seconds", onSeekForward)
            skip(PlayerControlId.SkipForward30, "+30", "Forward 30 seconds", onSeekForward30)
        }
        return
    }
    val skip = transportSkipSize(scale)
    val arrows = 34.dp * (skip / 48.dp)
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp * scale),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        onReplay?.let {
            TvIconButton(onClick = it, modifier = replayModifier(skip)) {
                Icon(Icons.Filled.Replay, contentDescription = SUBTITLE_REPLAY_BUTTON_LABEL, tint = Color.White, modifier = Modifier.size(arrows))
            }
        }
        if (!compact) TvIconButton(onClick = onSeekBack30, modifier = modifier(PlayerControlId.SkipBack30, skip)) {
            SeekArrows(
                count = 3,
                backward = true,
                label = "Back 30 seconds",
                extent = arrows,
            )
        }
        TvIconButton(onClick = onSeekBack, modifier = modifier(PlayerControlId.SkipBack, skip, PlayerControlId.SkipBack30.takeIf { compact })) {
            SeekArrows(
                count = 2,
                backward = true,
                label = "Back 10 seconds",
                extent = arrows,
            )
        }
        TvIconButton(
            onClick = onPlayPause,
            modifier = modifier(PlayerControlId.PlayPause, 56.dp * scale)
                .then(if (filled) Modifier.background(Palette.accentFill, CircleShape) else Modifier),
        ) {
            Icon(
                if (isPlaying) Icons.Filled.Pause else Icons.Filled.PlayArrow,
                contentDescription = if (isPlaying) "Pause" else "Play",
                tint = if (filled) Palette.onAccent else Color.White,
                modifier = Modifier.size((if (filled) 32.dp else 42.dp) * scale),
            )
        }
        TvIconButton(onClick = onSeekForward, modifier = modifier(PlayerControlId.SkipForward, skip, PlayerControlId.SkipForward30.takeIf { compact })) {
            SeekArrows(
                count = 2,
                backward = false,
                label = "Forward 10 seconds",
                extent = arrows,
            )
        }
        if (!compact) TvIconButton(onClick = onSeekForward30, modifier = modifier(PlayerControlId.SkipForward30, skip)) {
            SeekArrows(
                count = 3,
                backward = false,
                label = "Forward 30 seconds",
                extent = arrows,
            )
        }
    }
}

@Composable
private fun PlayerSettings(
    vm: AppViewModel,
    qualityOptions: List<QualityOption>,
    retainedQuality: PlaybackQuality?,
    onApplyWithRestart: () -> Unit,
    audioOffsetMs: Long,
    declaredOffsetMs: Long?,
    currentPosition: () -> Long,
    onReload: (Long, String, PlaybackQuality) -> Unit,
    onAudioOffset: (Long) -> Unit,
    retainOutput: Boolean,
    onRetainOutput: (Boolean, () -> Unit) -> Unit,
    onDismiss: () -> Unit,
    /** The sleep timer and, on a foldable, Listen and the close preference. */
    extra: @Composable ColumnScope.() -> Unit = {},
) {
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    var retain by remember(retainOutput) { mutableStateOf(retainOutput) }
    var retainFailed by remember { mutableStateOf(false) }
    val initialFocusRequester = remember { FocusRequester() }
    var offset by remember(audioOffsetMs) { mutableLongStateOf(audioOffsetMs) }
    val focusIndex = playerSettingsFocusIndex(preferences.playbackQuality, qualityOptions)
    RequestInitialFocus(initialFocusRequester, enabled = qualityOptions.isNotEmpty())
    PlayerPanelSurface("Playback settings", onDismiss) {
        Text("Quality", color = Muted, style = MaterialTheme.typography.labelMedium)
        retainedQuality?.let { quality ->
            Text("The requested quality did not arrive. Current playback continues.", color = Muted)
            PanelRow("Retry ${quality.label}", false) { onReload(currentPosition(), "quality", quality) }
            PanelRow("Apply ${quality.label} with restart", false) { onApplyWithRestart() }
        }
        // The rungs are the server's, filtered to what this source can feed —
        // a 1080p file never offers to upscale itself to 4K.
        qualityOptions.forEachIndexed { index, option ->
            val quality = option.quality
            PanelRow(
                label = option.label,
                selected = preferences.playbackQuality == quality,
                modifier = if (index == focusIndex) {
                    Modifier.focusRequester(initialFocusRequester)
                } else {
                    Modifier
                },
            ) {
                val position = currentPosition()
                vm.setPlaybackQuality(quality)
                onReload(position, "quality", quality)
            }
        }
        Text("Audio sync", color = Muted, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(top = 12.dp))
        Text(offsetLabel(offset), color = OnBg, style = MaterialTheme.typography.bodyMedium)
        declaredOffsetMs?.let {
            Text("Container declares ${if (it > 0) "+" else ""}$it ms (already honored)", color = Muted, style = MaterialTheme.typography.labelMedium)
        }
        listOf(-250L, -50L, 50L, 250L).forEach { delta ->
            PanelRow("${if (delta > 0) "+" else ""}$delta ms · audio ${if (delta > 0) "later" else "earlier"}", false) {
                offset = (offset + delta).coerceIn(-15_000, 15_000)
                onAudioOffset(offset)
            }
        }
        if (offset != 0L) {
            PanelRow("Reset sync to 0 ms", false) {
                offset = 0
                onAudioOffset(0)
            }
        }
        PanelSwitch("Skip intros and credits", preferences.autoSkip, vm::setAutoSkip)
        PanelSwitch("Autoplay next episode", preferences.autoplayNext, vm::setAutoplayNext)
        PanelSwitch("Keep a reusable copy of this playback", retain) {
            retain = it
            retainFailed = false
            onRetainOutput(it) { retainFailed = true }
        }
        if (retainFailed) {
            Text("Could not update this playback. Playback continues.", color = Muted, style = MaterialTheme.typography.labelMedium)
        }
        extra()
    }
}

internal fun playerSettingsFocusIndex(
    storedQuality: tv.plurx.app.data.PlaybackQuality,
    qualityOptions: List<QualityOption>,
): Int = qualityOptions.indexOfFirst { it.quality == storedQuality }.coerceAtLeast(0)

/**
 * The library player's readings, as the playback-info model takes them. The
 * session kind comes from what is attached: direct play, a copy (remux), or a
 * transcode, which is a cached transcode when the session's first status
 * answer shows a finished, admitted VOD encode ([librarySessionKind]). The sent stream is the session's own description,
 * checked against the session being played, and never filled from the player.
 */
@Composable
private fun playerPlaybackInfo(
    plan: Plan,
    controller: Controller,
    positionMs: Long,
    displayHdrTypes: Set<Int>,
    displayOutput: String?,
    phase: InfoPhase,
    startingElapsedMs: Long?,
    waitingFor: String?,
    progressiveSent: SentStream? = null,
    progressiveAnswered: Boolean = false,
): PlaybackInfo {
    val player = controller.player
    // Diagnostics' Surface group.
    val surface by controller.surface.collectAsStateWithLifecycle()
    val surfaceFault = surface.fault
    // `surfaceRevision` is Compose state and moves on every ring change, which
    // the collected surface does not: a fault cleared underneath the one being
    // drawn changes the history and nothing else.
    val surfaceRevision = controller.surfaceRevision
    val surfaceHistory = remember(surfaceRevision) { controller.surfaceHistory }
    val selectedAudio = player.audioFormat?.let { format ->
        val playing = audioLabel(format)
        controller.confirmedSplitAudio?.let { "$playing · a$it" } ?: playing
    }
    // The track playing, on a split session the confirmed one: a requested
    // switch is not what the server's description is compared against yet.
    val playingAudio = playingAudioIndex(controller.switchedSplitAudio, controller.selectedAudio)
    val selectedServerAudio = plan.audio.firstOrNull { it.index == playingAudio }
        ?: plan.audio.firstOrNull { it.default }
    val captions = controller.progressiveCaptions.selected
    val deviceCaptioned = controller.deviceCaptionsSelected
    val burntSubtitle = plan.subtitles.firstOrNull { it.index == controller.selectedSubtitle }
        ?.takeIf { controller.deliveryMode == "transcode" && !it.text }
    val selectedSubtitle = if (deviceCaptioned) "Captions on this device" else captions?.let {
        "${if (it.task == "transcribe") "Generated captions" else "English translation"} (${it.spokenLanguage}) · ${controller.progressiveCaptions.status}"
    } ?: selectedSubtitleLabel(player, plan.subtitles, controller.selectedSubtitle).let { label ->
        controller.pgsOverlayStatus.label?.let { "$label · $it" } ?: label
    }
    val videoFormat = player.videoFormat
    val rendered = renderedRange(
        delivered = controller.deliveredRange,
        decoderMime = videoFormat?.sampleMimeType,
        decoderColorTransfer = videoFormat?.colorInfo?.colorTransfer,
        hdrTypes = displayHdrTypes,
    )
    val shownEnhancement = controller.enhancement?.shown(
        controller.effectiveProcessing,
        controller.effectiveProcessingGeneration,
        controller.deliveredRange,
        rendered,
        controller.selectedVideoCodecMime,
    )
    val file = plan.source
    val sessionId = controller.currentSessionId
    val kind = librarySessionKind(controller.deliveryMode, sessionId, controller.currentSessionIsVod, controller.serverStatus)
    // Direct play describes its response on the decision; an HLS session on its
    // status, for the rendition presenting when the player knows it; a
    // progressive remux on /stream/{id}/status, keyed to its own stream id.
    val sentStream = when {
        kind == SessionKind.DirectPlay ->
            SentStream.fromJson(plan.decisionSentStream)?.forSession("direct_file", plan.fileId.toString())
        sessionId != null ->
            SentStream.fromJson(controller.sessionStatus?.sent_stream)?.forSession("hls", sessionId, controller.presentingRenditionId)
        // Discarded unless it describes the remux open now (design §2.7, late).
        else -> progressiveSent?.forSession("progressive", controller.progressiveStreamId)
    }
    val sentStreamGap = when {
        sentStream != null -> null
        kind == SessionKind.DirectStream && sessionId == null && controller.progressiveStreamId == null ->
            "This player has no stream id for the progressive copy, so what it sends is not described."
        else -> null
    }
    val sourceStreams = file?.audio_streams.orEmpty()
    val sourceTrack = selectedServerAudio?.let { selected -> sourceStreams.firstOrNull { it.index == selected.index } }
        ?: sourceStreams.firstOrNull { it.default } ?: sourceStreams.firstOrNull()
    val details = PlaybackInfoDetails(
        kind = kind,
        title = plan.title,
        phase = phase,
        startingElapsedMs = startingElapsedMs,
        waitingFor = waitingFor,
        fileId = plan.fileId,
        reasons = plan.reasons,
        position = "${formatTime(positionMs)} / ${formatTime(plan.durationMs)}",
        clientLoadedSeconds = ((player.bufferedPosition - player.currentPosition).coerceAtLeast(0) / 1_000.0)
            .takeIf { phase != InfoPhase.Starting || player.bufferedPosition > 0 },
        presentationAgeMs = controller.presentationProgressAgeMs,
        frames = videoFramesSummary(player),
        sourceFile = file?.filename,
        source = file?.let {
            SourcePicture(
                width = it.width,
                height = it.height,
                codec = it.video_codec,
                profile = it.video_profile?.takeIf(String::isNotBlank),
                bitDepth = it.bit_depth?.takeIf { depth -> depth > 0 },
                range = sourceDynamicRange(it) ?: it.hdr?.takeIf { hdr -> hdr.equals("sdr", ignoreCase = true) }?.let { "sdr" },
                hdr10plus = it.hdr_format.equals("HDR10+", ignoreCase = true),
                dolbyVisionProfile = it.dv_profile,
                dolbyVisionLevel = it.dv_level,
                bitrateBps = it.bitrate?.takeIf { rate -> rate > 0 },
                container = it.container,
                frameRate = plan.sourceFrameRate,
            )
        },
        sourceAudio = sourceTrack?.let {
            SourceAudioTrack(index = it.index, codec = it.codec, channels = it.channels, language = it.language, title = it.title, objectAudio = it.object_audio)
        },
        sourceAudioTracks = sourceStreams.size,
        playerSize = pictureReadings(player.videoSize).playerSize,
        renderedRange = rendered,
        deliveredHdr10Plus = controller.deliveredHdr10Plus,
        streamPixelAspect = pictureReadings(player.videoSize).streamPixelAspect,
        // What the player decodes, once it has reported a format. Not the
        // plan's track label: that names the source track, and before the
        // first audio format it would stand in for what is delivered.
        playerAudio = selectedAudio,
        deviceAudio = controller.currentDeviceAudio,
        deviceAudioNote = controller.currentDeviceAudioNote,
        deliveredAudio = controller.deliveredAudio,
        subtitles = selectedSubtitle,
        subtitlesShownBy = when {
            selectedSubtitle == "Off" -> null
            burntSubtitle != null -> "Burned in by the server"
            else -> "Drawn by this device"
        },
        toneMapNote = toneMapPeakSummary(controller.sessionStatus),
        enhancementSummary = enhancementSummary(shownEnhancement),
        enhancement = enhancementLines(shownEnhancement),
        dvRows = tv.plurx.app.ui.components.dvInfoRows(
            controller.enhancement,
            controller.effectiveProcessing,
            controller.effectiveProcessingGeneration,
            controller.deliveredRange,
        ),
        hdr10plusRow = tv.plurx.app.ui.components.hdr10plusInfoRow(controller.hdr10plus),
        decoder = decoderReading(
            controller.selectedVideoDecoderName,
            controller.selectedVideoDecoderHardware,
            videoFormat?.codecs ?: videoFormat?.sampleMimeType,
        ),
        tunneled = controller.currentTunneling,
        displayOutput = displayOutput,
        displayHdr = displayHdrLabel(displayHdrTypes),
        stalls = controller.playbackStallCount,
        finding = if (controller.framesKeepDropping) {
            FrameDropReading(lowerQualityOffered(qualityOptions(plan.ladder, controller.originalRefused), player.videoSize.height))
        } else null,
        observedRate = controller.observedBitsPerSecond?.let(::formatBitrate),
        streamRate = videoFormat?.bitrate?.takeIf { it != Format.NO_VALUE && it > 0 }?.toLong()?.let(::formatBitrate),
        startedIn = controller.lastTimeToFirstFrameMs?.let { String.format(Locale.US, "%.1f s", it / 1_000.0) },
        encoder = controller.sessionStatus?.encoder ?: controller.encoder,
        audioSync = controller.audioOffsetMs.takeIf { it != 0L }?.let(::offsetLabel),
        build = "${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE})",
        transport = if (sessionId != null) "Segmented HLS · Android Media3" else "Continuous file · range requests · Android Media3",
        sessionId = sessionId,
        sentStream = sentStream,
        sentStreamGap = sentStreamGap,
        sentStreamAnswered = sentStreamAnswered(
            kind, sessionId, controller.sessionStatus?.id,
            failedSessionId = controller.serverStatus.sessionId.takeIf { controller.serverStatus.failed },
            progressiveAnswered = progressiveAnswered,
        ),
        control = sessionId?.let { "Client reporting active" },
        surfaceKind = surfaceKindLabel(surface),
        surfaceClass = surfaceFault?.cls?.wire,
        surfaceSource = surfaceFault?.source,
        surfaceIds = surfaceFault?.let { fault -> "${fault.attached} / ${fault.intent?.toString() ?: "—"}" },
        surfaceHistory = surfaceHistoryLine(surfaceHistory, controller.surfaceEpochMs),
        surfaceHistoryRecord = surfaceHistoryRecord(surfaceHistory, controller.surfaceEpochMs),
        preparedSwitch = controller.preparedSwitchReading,
    )
    // The server status sample, its age and a failed last request (design §2.7).
    return buildPlaybackInfo(details.withServerStatus(controller.serverStatus))
}

/**
 * Whether the bottom transport block ([Controls]) is composed right now. Any
 * open panel replaces it, playback info included; the pinned stats strip does
 * not.
 */
internal fun playbackTransportOnScreen(
    isInPip: Boolean,
    controlsVisible: Boolean,
    panel: PlayerPanel?,
    faulted: Boolean,
): Boolean = !isInPip && controlsVisible && panel == null && !faulted

/** How long the skip chip stays after the controls hide. */
internal const val MARKER_LINGER_MS = 5_000L

/** The row the overlay transport reserves for the skip chip. */
internal val MarkerChipHeight = 48.dp

/** The skip chip's own rule: it shows with the controls and for a while after. */
internal fun markerChipOnScreen(
    isInPip: Boolean,
    controlsVisible: Boolean,
    lingering: Boolean,
    panel: PlayerPanel?,
    faulted: Boolean,
    manualSkipOffered: Boolean,
    scrubbing: Boolean,
): Boolean = !isInPip && (controlsVisible || lingering) && panel == null && !faulted && manualSkipOffered && !scrubbing

/** The chip's slot: [chipHeight] tall, ending where the reserved spacer ends (the timeline's top). */
internal fun markerSlotAbove(origin: Offset, spacer: IntSize, chipHeight: Float): ComposeRect =
    ComposeRect(origin.x, origin.y + spacer.height - chipHeight, origin.x + spacer.width, origin.y + spacer.height)

/** Puts [content] at the end of [slot], which is relative to this box. */
@Composable
internal fun BoxScope.MarkerChipPlacement(slot: ComposeRect, content: @Composable () -> Unit) {
    val size = with(LocalDensity.current) { DpSize(slot.width.toDp(), slot.height.toDp()) }
    Box(
        Modifier
            .align(AbsoluteAlignment.TopLeft)
            .absoluteOffset { IntOffset(slot.left.roundToInt(), slot.top.roundToInt()) }
            .size(size),
        contentAlignment = Alignment.CenterEnd,
    ) { content() }
}

internal data class PictureReadings(
    /** The picture the stream carries: the decoder's cropped output, in coded pixels. */
    val streamFrame: String? = null,
    val streamPixelAspect: String? = null,
    /** The size the player presents that picture at, pixel aspect applied. */
    val playerSize: String? = null,
)

/**
 * What an attached player's video size says, kept as separate facts.
 *
 * Neither is read from `player.videoFormat`: on HLS, Media3 replaces that
 * format's width and height with the master playlist's `RESOLUTION`, which is
 * an advertisement rather than a measurement.
 */
internal fun pictureReadings(size: VideoSize): PictureReadings {
    if (size.width <= 0 || size.height <= 0 || size.unappliedRotationDegrees != 0) return PictureReadings()
    val ratio = size.pixelWidthHeightRatio.takeIf { it.isFinite() && it > 0f }
    return PictureReadings(
        streamFrame = "${size.width}×${size.height}",
        streamPixelAspect = ratio?.let { if (it == 1f) "1:1" else String.format(Locale.US, "≈%.4f:1", it) },
        playerSize = ratio?.let { "${(size.width * it).roundToInt()}×${size.height}" },
    )
}

internal data class PlaybackWaitPresentation(
    val title: String,
    val detail: String,
)

/**
 * Visible waiting copy that keeps client runway distinct from server response
 * waits. `buffering` is a `buffering`-class fault — a started stream that ran
 * dry; anything else on this screen is the open, and says "Loading…".
 */
internal fun playbackWaitPresentation(
    runwaySeconds: Double,
    httpWaitCount: Long?,
    buffering: Boolean,
): PlaybackWaitPresentation {
    val waits = httpWaitCount?.coerceAtLeast(0)
    val waitText = when (waits) {
        null -> "server wait state unavailable"
        0L -> "no server HTTP waits"
        1L -> "1 server HTTP wait"
        else -> "$waits server HTTP waits"
    }
    return PlaybackWaitPresentation(
        title = if (buffering) "Buffering…" else "Loading…",
        detail = String.format(Locale.US, "%.1f s client loaded · %s", runwaySeconds, waitText),
    )
}

internal fun toneMapPeakSummary(status: PlaybackSessionStatus?): String? {
    val nits = status?.tone_map_peak_nits?.takeIf { it > 0 } ?: return null
    val provenance = when (status.tone_map_peak_source?.lowercase(Locale.US)) {
        "cll" -> "source MaxCLL"
        "mdcv" -> "source mastering metadata"
        "default" -> "policy default"
        else -> return null
    }
    return "Tone-map peak ${String.format(Locale.US, "%,d", nits)} nits · $provenance"
}

private fun selectedSubtitleLabel(
    player: Player,
    serverTracks: List<SubTrack>,
    selectedServerTrack: Long?,
): String {
    // The controller's selection is the truth now that one menu row covers
    // both deliveries: a burnt track has no selected text track to read back,
    // and a rendition's own label is the less informative of the two.
    serverTracks.firstOrNull { it.index == selectedServerTrack }?.let { return serverSubtitleLabel(it) }
    player.currentTracks.groups.filter { it.type == C.TRACK_TYPE_TEXT }.forEach { group ->
        repeat(group.length) { index ->
            if (group.isTrackSelected(index)) return subLabel(group.getTrackFormat(index))
        }
    }
    return "Off"
}

internal fun formatBitrate(bitsPerSecond: Long): String = when {
    bitsPerSecond >= 10_000_000 -> String.format(Locale.US, "%.0f Mb/s", bitsPerSecond / 1_000_000.0)
    bitsPerSecond >= 1_000_000 -> String.format(Locale.US, "%.1f Mb/s", bitsPerSecond / 1_000_000.0)
    else -> String.format(Locale.US, "%.0f kb/s", bitsPerSecond / 1_000.0)
}

internal fun playerStateLabel(player: Player): String = when (player.playbackState) {
    Player.STATE_IDLE -> "Idle"
    Player.STATE_BUFFERING -> "Buffering"
    Player.STATE_READY -> if (player.isPlaying) "Playing" else "Ready / paused"
    Player.STATE_ENDED -> "Ended"
    else -> "Unknown"
}

internal fun videoFramesSummary(player: ExoPlayer): String? {
    val counters = player.videoDecoderCounters ?: return null
    counters.ensureUpdated()
    val dropped = counters.droppedBufferCount.coerceAtLeast(0)
    val total = dropped.toLong() + counters.renderedOutputBufferCount.coerceAtLeast(0)
    fun count(value: Long): String = String.format(Locale.US, "%,d", value).replace(',', ' ')
    return "${count(dropped.toLong())} / ${count(total)} frames"
}

@Composable
internal fun PlayerPanelSurface(title: String, onDismiss: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    Box(
        Modifier
            .fillMaxSize()
            .background(Color(0x99000000))
            .focusProperties { canFocus = false }
            .clickable(onClick = onDismiss),
    ) {
        Column(
            Modifier.align(Alignment.CenterEnd).fillMaxHeight().widthIn(max = 420.dp).fillMaxWidth(0.92f)
                .background(Surface).verticalScroll(rememberScrollState()).padding(24.dp)
                .focusGroup()
                .focusProperties { onExit = { cancelFocusChange() } }
                .clickable(onClick = {}),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(title, style = MaterialTheme.typography.titleLarge)
            content()
        }
    }
}

@Composable
internal fun PanelRow(
    label: String,
    selected: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    Text(
        (if (selected) "●  " else "    ") + label,
        color = if (selected) Accent else OnBg,
        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
        modifier = modifier
            .fillMaxWidth()
            .tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.02f)
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 9.dp),
    )
}

@Composable
internal fun PanelSwitch(label: String, checked: Boolean, onCheckedChange: (Boolean) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .padding(top = 8.dp)
            .tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.02f)
            .clickable { onCheckedChange(!checked) }
            .padding(horizontal = 8.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, color = OnBg, modifier = Modifier.weight(1f))
        Switch(checked = checked, onCheckedChange = null)
    }
}

private fun offsetLabel(ms: Long): String = if (ms == 0L) {
    "0 ms (no correction)"
} else {
    "${if (ms > 0) "+" else ""}$ms ms — audio plays ${if (ms > 0) "later" else "earlier"}"
}

@Composable
private fun BackChip(onExit: () -> Unit) {
    TvIconButton(onClick = onExit, modifier = Modifier.padding(4.dp)) {
        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back", tint = Color.White)
    }
}


/** Explicit Shared dispatch, without a numeric Local PlanLike sentinel. Every
 * control here asks the server first; the picture moves only after B accepts. */
@Composable
internal fun PlayerScreen(vm: AppViewModel, plan: tv.plurx.app.data.SharedPlaybackPlan, incumbent: SharedPlayerController? = null, onEnded: () -> Unit = {}, onExit: () -> Unit) {
    val context = androidx.compose.ui.platform.LocalContext.current
    val controller = remember(vm, plan, incumbent) { incumbent ?: SharedPlayerController(context, vm) }
    val remoteClient = LocalRemoteClient.current
    val remoteNavigation = LocalRemoteNavigation.current
    val remoteToken = remember(controller) { "shared-player:" + UUID.randomUUID().toString() }
    var remoteLive by remember(controller) { mutableStateOf(true) }
    val currentExit by rememberUpdatedState(onExit)
    fun remoteOwned() = remoteLive && remoteNavigation?.scope == remoteToken
    fun exitOwned(home: Boolean): RemoteOutcome {
        if (!remoteOwned()) return RemoteOutcome.StaleContext
        controller.beginStop(); remoteLive = false
        if (home) remoteNavigation?.onHome?.invoke() else currentExit()
        return RemoteOutcome.Applied
    }
    DisposableEffect(remoteNavigation, remoteToken) {
        remoteNavigation?.enter(remoteToken, "playback") { exitOwned(false); true }
        onDispose { remoteLive = false; remoteNavigation?.releaseScope(remoteToken) }
    }
    SideEffect {
        remoteClient?.playback?.attach(RemotePlaybackAdapter.Owner(remoteToken, remoteToken,
            { setOf("set_playing", "stop", "back", "home") }, { null }, { action ->
                when (action.type) { "stop", "back" -> exitOwned(false); "home" -> exitOwned(true); else -> RemoteOutcome.Unsupported }
            }, controller::retireNetworkOperation, ::remoteOwned, { action ->
                if (action.type != "set_playing") null else RemoteDeferredEffect(
                    RemoteDeferredBinding(remoteToken, remoteToken, plan.subject.context.toString()), ::remoteOwned,
                    { check -> controller.setPlayingRemote(action.boolean("playing") == true) { remoteOwned() && check() } })
            }))
    }
    DisposableEffect(remoteClient, remoteToken) { onDispose { remoteClient?.playback?.detach(remoteToken) } }
    val starting by controller.owner.starting.collectAsStateWithLifecycle()
    val failure by controller.owner.failure.collectAsStateWithLifecycle()
    val reconnecting by controller.owner.reconnecting.collectAsStateWithLifecycle()
    val exhausted by controller.owner.exhausted.collectAsStateWithLifecycle()
    val retiredWhilePlaying by controller.owner.retiredWhilePlaying.collectAsStateWithLifecycle()
    val revoked by controller.owner.revoked.collectAsStateWithLifecycle()
    val statusSummary by controller.owner.statusSummary.collectAsStateWithLifecycle()
    val selection by controller.owner.selection.collectAsStateWithLifecycle()
    val playing by controller.playing.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    BackHandler { remoteClient?.physicalInput(); controller.beginStop(); onExit() }
    LaunchedEffect(plan) { controller.start(plan) }
    val ended by controller.ended.collectAsStateWithLifecycle()
    val finished by rememberUpdatedState(onEnded)
    LaunchedEffect(ended) { if (ended) finished() }
    DisposableEffect(controller) { onDispose { controller.close() } }
    if (LocalEncoreTv.current || LocalEncoreTouch.current) {
        androidx.compose.runtime.key(controller) { EncoreSharedPlayer(controller, plan) { controller.beginStop(); onExit() } }
        return
    }
    val serverName = sharedPlayerItem(plan.subject.context.reference)?.shared?.serverName ?: tv.plurx.app.data.sharedServerName("")
    Column(Modifier.fillMaxSize()) {
        Text(plan.subject.title, style = MaterialTheme.typography.headlineSmall)
        // A prepared handoff moves the surface to the successor (and a rollback
        // back); the view releases the pipeline it left once it no longer
        // points at it.
        val surface by controller.surfacePlayer.collectAsStateWithLifecycle()
        val retired by controller.retired.collectAsStateWithLifecycle()
        HdrPicture(surface)
        Box(Modifier.weight(1f).fillMaxWidth()) {
            AndroidView(factory = { androidx.media3.ui.PlayerView(it).apply { useController = false; player = surface } },
                update = { view -> if (view.player !== surface) view.player = surface; if (retired != null) controller.collectRetired(view.player) },
                modifier = Modifier.fillMaxSize())
            if (reconnecting) SharedReconnectBanner(serverName, Modifier.align(Alignment.TopCenter))
            if (controller.sharedCaptions.text.isNotEmpty()) Text(controller.sharedCaptions.text,
                modifier = Modifier.align(Alignment.BottomCenter).padding(24.dp).background(Color.Black.copy(alpha = 0.75f)).padding(8.dp),
                color = Color.White, textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                style = MaterialTheme.typography.headlineSmall)
        }
        if (starting) Text("Starting Shared playback")
        statusSummary?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
        if (exhausted || retiredWhilePlaying || revoked) {
            Text(sharedStoppedMessage(serverName, revoked))
            androidx.compose.material3.TextButton(onClick = { controller.owner.launch { retry() } }) { Text("Try again") }
        } else failure?.let { Text(it) }
        if (controller.sharedCaptions.selected != null) Text(controller.sharedCaptions.status, style = MaterialTheme.typography.bodySmall)
        Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
            androidx.compose.material3.TextButton(onClick = { remoteClient?.physicalInput(); controller.seekBy(-10_000) }, enabled = !starting) { Text("−10 s") }
            androidx.compose.material3.TextButton(onClick = { remoteClient?.physicalInput(); controller.togglePlaying() }, enabled = !starting) { Text(if (playing) "Pause" else "Play") }
            androidx.compose.material3.TextButton(onClick = { remoteClient?.physicalInput(); controller.seekBy(30_000) }, enabled = !starting) { Text("+30 s") }
            val decision = controller.owner.currentPlan?.decision ?: plan.decision
            val sharer = plan.subject.context.reference?.let { SharedItems.link(SharedItems.id(it)) }?.serverName ?: "The sharer"
            selection?.let { current ->
                SharedChoiceMenu("Quality", current.quality.label, qualityOptions(decision.presentation.ladder).map {
                    listOfNotNull(it.quality.label, decision.qualityDetail(it.quality)).joinToString(" · ") to current.copy(quality = it.quality)
                }, !starting, { choice -> remoteClient?.physicalInput(); controller.change(choice) },
                    restriction = { decision.qualityRestriction(it.quality, sharer) }, footer = decision.qualityFooter(sharer))
                val audio = plan.decision.presentation.audio
                if (audio.size > 1) SharedChoiceMenu("Audio", audio.firstOrNull { it.index.toInt() == current.audio }?.let(::sharedTrackLabel) ?: "Default",
                    audio.filter { it.index in 0..1024 }.map { sharedTrackLabel(it) to current.copy(audio = it.index.toInt()) }, !starting, { choice -> remoteClient?.physicalInput(); controller.change(choice) })
                val subtitles = plan.decision.presentation.subtitles.filter { it.native == true && it.index in 0..1024 }
                if (subtitles.isNotEmpty()) SharedChoiceMenu("Source subtitles", subtitles.firstOrNull { it.index.toInt() == current.subtitle }?.let { sharedTrackLabel(it.language, it.title, it.codec) } ?: "Off",
                    listOf("Off" to current.copy(subtitle = null)) + subtitles.map { sharedTrackLabel(it.language, it.title, it.codec) to current.copy(subtitle = it.index.toInt()) }, !starting, { choice -> remoteClient?.physicalInput(); controller.changeSourceSubtitle(choice) })
            }
            SharedCachedCaptionMenu(controller, !starting)
            var showInfo by remember { mutableStateOf(false) }
            androidx.compose.material3.TextButton(onClick = { showInfo = true }) { Text("Playback info") }
            if (showInfo) androidx.compose.material3.AlertDialog(
                onDismissRequest = { showInfo = false },
                title = { Text("Playback info") },
                text = { SharedPlaybackInfoRows(decision.limitDecision(), decision.linkFit(), sharer) },
                confirmButton = { androidx.compose.material3.TextButton(onClick = { showInfo = false }) { Text("Close") } },
            )
            tv.plurx.app.diagnostics.DiagnosticReportButton(category="playback")
            androidx.compose.material3.TextButton(onClick = { remoteClient?.physicalInput(); controller.beginStop(); onExit() }) { Text("Close") }
        }
    }
}

@Composable
private fun SharedCachedCaptionMenu(controller: SharedPlayerController, enabled: Boolean) {
    var open by remember(controller) { mutableStateOf(false) }
    val captions = controller.sharedCaptions
    val remoteClient = LocalRemoteClient.current
    RemoteRestricted(open)
    Box {
        androidx.compose.material3.TextButton(onClick = { remoteClient?.physicalInput(); open = true; captions.loadCatalog() }, enabled = enabled) {
            Text(if (captions.selected == null) "Cached generated captions" else "Cached captions: ${captions.selected!!.output_language}")
        }
        androidx.compose.material3.DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            androidx.compose.material3.DropdownMenuItem(text = { Text("Off") }, onClick = { remoteClient?.physicalInput(); captions.off(); open = false })
            captions.assets.forEach { asset ->
                androidx.compose.material3.DropdownMenuItem(text = { Text("${if (asset.task == "transcribe") "Spoken-language captions" else "English speech translation"} · ${asset.spoken_language}") },
                    onClick = { remoteClient?.physicalInput(); controller.chooseSharedCaption(asset); open = false })
            }
            if (captions.nextAsset != null) androidx.compose.material3.DropdownMenuItem(text = { Text("More cached captions") }, onClick = { captions.loadCatalog(more = true) })
            if (captions.selected != null) {
                androidx.compose.material3.DropdownMenuItem(text = { Text("Caption delay ${captions.offsetMs} ms: −250 ms") }, onClick = { captions.setOffset(captions.offsetMs - 250) })
                androidx.compose.material3.DropdownMenuItem(text = { Text("Caption delay: +250 ms") }, onClick = { captions.setOffset(captions.offsetMs + 250) })
            }
            Text(captions.status, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(16.dp))
        }
    }
}

private fun sharedTrackLabel(track: tv.plurx.app.data.AudioTrack): String =
    sharedTrackLabel(track.language, track.title, track.codec) + (track.channels?.let { " · ${it}ch" } ?: "")

private fun sharedTrackLabel(language: String?, title: String?, codec: String): String =
    listOfNotNull(title?.takeIf { it.isNotBlank() }, language?.takeIf { it.isNotBlank() }).joinToString(" · ").ifEmpty { codec }

/** A directed change: the choice is an ask, and the reopen it causes is the owner's. */
@Composable
private fun SharedChoiceMenu(
    label: String, current: String, options: List<Pair<String, tv.plurx.app.data.SharedSelection>>, enabled: Boolean,
    onChoose: (tv.plurx.app.data.SharedSelection) -> Unit,
    footer: String? = null,
    restriction: (tv.plurx.app.data.SharedSelection) -> String? = { null },
) {
    var open by remember { mutableStateOf(false) }
    val remoteClient = LocalRemoteClient.current
    RemoteRestricted(open)
    Box {
        androidx.compose.material3.TextButton(onClick = { remoteClient?.physicalInput(); open = true }, enabled = enabled) { Text("$label: $current") }
        androidx.compose.material3.DropdownMenu(expanded = open, onDismissRequest = { remoteClient?.physicalInput(); open = false }) {
            options.forEach { (text, choice) ->
                val reason = restriction(choice)
                androidx.compose.material3.DropdownMenuItem(enabled = reason == null, text = {
                    Column {
                        Text(text)
                    }
                }, onClick = { open = false; onChoose(choice) })
            }
            footer?.let { Text(it, Modifier.padding(12.dp), style = MaterialTheme.typography.bodySmall) }
        }
    }
}

/**
 * Whether the status a description of the sent stream comes from has
 * answered, so a missing description is missing rather than pending (§2.7).
 * Only this session's status counts, and only this session's failed poll:
 * an answer or a failure left from the previous session is not one for this
 * session (design §4). [failedSessionId] is the session whose poll failed.
 */
/**
 * The library player's session kind (design §2.7). A whole-file (VOD) HLS
 * encode is a cached transcode only when its session's first status answer
 * was already a finished, admitted encode, decided once for [sessionId]: VOD
 * says how the server encodes, not that it has finished. Before that answer
 * the session reads as a transcode, and a previous session's answer never
 * decides it. The web decides the same way (`cachedTranscodeSessions`).
 */
internal fun librarySessionKind(
    deliveryMode: String,
    sessionId: String?,
    sessionIsVod: Boolean,
    status: ServerStatusSample,
): SessionKind = when (deliveryMode) {
    "direct" -> SessionKind.DirectPlay
    "remux" -> SessionKind.DirectStream
    else -> if (sessionIsVod && status.finishedAtFirstAnswer(sessionId)) SessionKind.CachedTranscode else SessionKind.Transcode
}

internal fun sentStreamAnswered(
    kind: SessionKind,
    sessionId: String?,
    statusSessionId: String?,
    failedSessionId: String?,
    progressiveAnswered: Boolean,
): Boolean = when {
    kind == SessionKind.DirectPlay -> true
    sessionId != null -> statusSessionId == sessionId || failedSessionId == sessionId
    else -> progressiveAnswered
}
