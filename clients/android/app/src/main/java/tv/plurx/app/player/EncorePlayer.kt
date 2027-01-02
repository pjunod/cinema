package tv.plurx.app.player

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.animateDpAsState
import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.WifiOff
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.media3.common.C
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.PlayerView
import java.util.UUID
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.AudioTrack
import tv.plurx.app.data.Caps
import tv.plurx.app.data.EnhancementStatus
import tv.plurx.app.data.Item
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.Rung
import tv.plurx.app.data.SharedBoundSession
import tv.plurx.app.data.SharedCaptionAsset
import tv.plurx.app.data.SharedSelection
import tv.plurx.app.data.SharedDecisionClient
import tv.plurx.app.data.SharedItems
import tv.plurx.app.data.SharedPlaybackPlan
import tv.plurx.app.data.SharedPlaybackReference
import tv.plurx.app.data.SharedStartedPlayback
import tv.plurx.app.data.SubTrack
import tv.plurx.app.data.SubtitleStream
import tv.plurx.app.data.sharedPlaybackPlan
import tv.plurx.app.data.sharedServerName
import tv.plurx.app.remote.LocalRemoteClient
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.RemoteRestricted
import tv.plurx.app.ui.EncoreButton
import tv.plurx.app.ui.EncoreFrom
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.EncoreReadable
import tv.plurx.app.ui.EncoreTvBottom
import tv.plurx.app.ui.EncoreTvEdge
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.PlaybackMethod
import tv.plurx.app.ui.QualityPill
import tv.plurx.app.ui.components.ItemArt
import tv.plurx.app.ui.components.encoreCompact
import tv.plurx.app.ui.components.ItemArtwork
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.MediaFactKind
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.playerMediaFacts
import tv.plurx.app.ui.components.wideArt
import tv.plurx.app.ui.currentFormFactor
import tv.plurx.app.ui.encoreAudioName
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.encoreEpisodeNumber
import tv.plurx.app.ui.encoreFocusFill
import tv.plurx.app.ui.encoreInk
import tv.plurx.app.ui.encoreSubtitleName
import tv.plurx.app.ui.playbackMethod
import tv.plurx.app.ui.playbackMethodLabel
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.OverPicture
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi
import tv.plurx.app.ui.theme.VideoChrome

/*
 * Encore's player chrome (ENCORE-DESIGN-CONTRACT.md §5.1, rendering
 * gtv-player). It draws; what a key does, what a control does and what plays
 * stay PlayerScreen's. Focus map: ENCORE-TV-FOCUS-MAPS.md §1, "Player".
 */

internal val EncorePlayerButtonSize: Dp = 40.dp

/** One control over the picture: a round one with a time on it, or a pill that names what it opens. */
@Composable
internal fun EncorePlayerButton(
    label: String?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    icon: ImageVector? = null,
    description: String? = null,
    round: Boolean = false,
    primary: Boolean = false,
) {
    var focused by remember { mutableStateOf(false) }
    val ink = encoreInk(focused, if (primary) Palette.onAccent else OnBg)
    Row(
        modifier
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, CircleShape, rest = if (primary) Palette.accentFill else SurfaceColor.copy(alpha = 0.92f), border = Outline, scale = 1.06f)
            .clickable(role = Role.Button, onClick = onClick)
            .then(if (round) Modifier else Modifier.height(EncorePlayerButtonSize).padding(horizontal = 14.dp)),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
    ) {
        icon?.let { Icon(it, contentDescription = description, tint = ink, modifier = Modifier.size(if (label == null) 22.dp else 16.dp)) }
        label?.let { Text(it, color = ink, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1) }
    }
}

/**
 * What is playing at the top, the timeline and one line of controls at the
 * bottom. The shading runs to the screen's edges; everything drawn on it keeps
 * to the television's margins. Nothing at the top takes focus.
 */
@kotlin.OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun EncorePlayerChrome(
    title: String,
    subtitle: String?,
    releaseDate: String?,
    durationMs: Long,
    facts: List<MediaFact>,
    method: PlaybackMethod?,
    reasons: List<String>,
    /** The word for an enhancement that is on its way; its job is in More. */
    enhancement: String?,
    /** The server a shared title comes from. */
    from: String? = null,
    markerAvailable: Boolean,
    onMarkerSlot: (Rect) -> Unit,
    /** The hint after a skip back, in the skip offer's row; never with an offer. */
    replayHint: Boolean = false,
    timeline: @Composable () -> Unit,
    buttons: @Composable () -> Unit,
    /** The About shelf is open: the controls have risen over a deeper shade. */
    aboutOpen: Boolean = false,
    /** The About handle and its shelf, under the controls. */
    about: (@Composable () -> Unit)? = null,
    bounds: EncoreTransportBounds? = null,
    options: @Composable RowScope.() -> Unit,
) = OverPicture {
    val scrim = MaterialTheme.colorScheme.scrim
    val shade by animateDpAsState(if (aboutOpen) 420.dp else 240.dp, label = "player-shade")
    Box(Modifier.fillMaxSize()) {
        Box(Modifier.fillMaxWidth().height(170.dp).background(Brush.verticalGradient(listOf(scrim.copy(alpha = 0.82f), Color.Transparent))))
        Box(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(shade).background(Brush.verticalGradient(0f to Color.Transparent, 0.6f to scrim.copy(alpha = 0.7f), 1f to scrim.copy(alpha = 0.92f))))
        val density = LocalDensity.current
        EncorePlayerTitle(title, subtitle, releaseDate, durationMs, facts, method, reasons, enhancement, from,
            Modifier.onGloballyPositioned { bounds?.headingHeight = with(density) { it.size.height.toDp() } }
                .padding(horizontal = EncoreTvEdge).padding(top = EncoreTvBottom))
        Column(Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(horizontal = EncoreTvEdge).padding(bottom = EncoreTvBottom + 3.dp)) {
            // The skip offer's own row, and its place when it is made with the controls hidden (see Controls).
            val density = LocalDensity.current
            if (durationMs > 0L || markerAvailable) Box(
                Modifier.fillMaxWidth().height(if (markerAvailable || replayHint) MarkerChipHeight else 0.dp)
                    .onGloballyPositioned { if (durationMs > 0L) onMarkerSlot(markerSlotAbove(it.positionInRoot(), it.size, with(density) { MarkerChipHeight.toPx() })) }
                    .testTag("marker-slot"),
                contentAlignment = Alignment.CenterEnd,
            ) { if (replayHint) ReplayHint() }
            timeline()
            Row(Modifier.fillMaxWidth().padding(top = 14.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                buttons()
                Spacer(Modifier.weight(1f))
                options()
            }
            about?.invoke()
        }
    }
}

/** What is playing, and its pills. */
@kotlin.OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun EncorePlayerTitle(
    title: String, subtitle: String?, releaseDate: String?, durationMs: Long,
    facts: List<MediaFact>, method: PlaybackMethod?, reasons: List<String>, enhancement: String?, from: String?,
    modifier: Modifier = Modifier,
) {
    val (headline, line) = encorePlayerHeading(title, subtitle, releaseDate, durationMs)
    @Composable
    fun words() {
        Text(headline, color = OnBg, fontSize = 24.sp, lineHeight = 30.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (line.isNotEmpty()) Text(line, color = Muted, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
    @Composable
    fun pills() {
        FlowRow(
            Modifier.padding(top = 5.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp), itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            facts.forEach { QualityPill(it, OnBg) }
            method?.let { EncoreMethodPill(it, reasons) }
            enhancement?.let { StatePill("Enhancement · $it", Palette.info) }
            from?.let { EncoreFromPill(it) }
        }
    }
    if (LocalEncoreTouch.current) androidx.compose.foundation.layout.BoxWithConstraints(modifier.fillMaxWidth()) {
        val pillWidth = maxWidth * .52f
        if (maxWidth >= 560.dp) Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Column(Modifier.weight(1f)) { words() }
            Column(Modifier.widthIn(max = pillWidth), horizontalAlignment = Alignment.End) { pills() }
        } else Column { words(); pills() }
    } else Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(3.dp)) { words(); pills() }
}

/** [EncoreFrom] as one of the player's pills, on a ground of its own under a finger. */
@Composable
internal fun EncoreFromPill(serverName: String, modifier: Modifier = Modifier) = OverPicture {
    val shape = RoundedCornerShape(6.dp) // the corners of QualityPill
    EncoreFrom(
        serverName,
        modifier.then(if (LocalEncoreTouch.current) Modifier.background(VideoChrome.background, shape) else Modifier)
            .border(1.5.dp, OnBg.copy(alpha = 0.5f), shape).padding(horizontal = 8.dp, vertical = 3.dp),
    )
}

/** What the player's subtitle says of an episode: its show, then `S2 · E4`. Nothing for a film. */
internal fun encorePlayerContext(subtitle: String?): List<String> {
    val number = Regex("^S(\\d+)E(\\d+)$")
    return subtitle?.split("·")?.map { it.trim() }?.filter { it.isNotEmpty() }.orEmpty()
        .mapIndexed { index, part -> if (index == 0) part else part.replace(number, "S$1 · E$2") }
}

/** The show over its episode, or the film over its year and length. */
internal fun encorePlayerHeading(title: String, subtitle: String?, releaseDate: String?, durationMs: Long): Pair<String, String> {
    val context = encorePlayerContext(subtitle)
    return (context.firstOrNull() ?: title) to listOfNotNull(
        *context.drop(1).toTypedArray(),
        title.takeIf { context.isNotEmpty() },
        releaseDate?.trim()?.takeIf { it.isNotEmpty() },
        durationMs.takeIf { it > 0L }?.let(::encoreDuration),
    ).joinToString(" · ")
}

@Composable
private fun EncoreMethodPill(method: PlaybackMethod, reasons: List<String>) {
    val direct = method == PlaybackMethod.DirectPlay
    StatePill(playbackMethodLabel(method, reasons), if (direct) Palette.good else Palette.info, Icons.Filled.Check.takeIf { direct })
}

@Composable
private fun StatePill(label: String, tone: Color, icon: ImageVector? = null) {
    val shape = MaterialTheme.shapes.extraSmall
    Row(
        Modifier.border(1.5.dp, tone, shape).padding(horizontal = 8.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        icon?.let { Icon(it, contentDescription = null, tint = tone, modifier = Modifier.size(13.dp)) }
        Text(label, color = tone, style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold, maxLines = 1)
    }
}

/**
 * Everything the player lets a viewer change, in one panel that opens on what
 * [opener] names. A phone has one control for sound and subtitles; its sheet
 * opens on the first of them.
 */
@Composable
internal fun EncorePlayerPanel(
    opener: PlayerControlId,
    audio: List<RemoteChoice>,
    subtitles: List<RemoteChoice>,
    quality: List<RemoteChoice>,
    more: List<RemoteChoice>,
    /** The sleep timer and a foldable's settings, under More on a phone or a tablet. */
    extra: (@Composable ColumnScope.() -> Unit)? = null,
    bounds: EncoreTransportBounds? = null,
    onClose: () -> Unit,
) = OverPicture {
    val touch = LocalEncoreTouch.current
    if (touch && opener == PlayerControlId.Tracks && bounds != null) {
        bounds.subtitleButton?.let { EncoreSubtitlePicker(it, subtitles, onClose) }
        return@OverPicture
    }
    EncorePanel(
        "Playback",
        listOf(
            EncorePanelTab("Audio", audio, note = "This title has one sound track."),
            EncorePanelTab("Subtitles", subtitles),
            EncorePanelTab("Quality", quality, note = "This title plays as it is."),
            EncorePanelTab("More", more, content = extra?.let { { _ -> Column(Modifier.padding(horizontal = 12.dp)) { it() } } }),
        ),
        onClose,
        initialTab = when (opener) { PlayerControlId.Audio -> 0; PlayerControlId.Tracks -> if (touch) 0 else 1; PlayerControlId.Quality -> 2; else -> 3 },
    )
}

private fun choice(key: String, name: Pair<String, String>, selected: Boolean, act: () -> Unit) =
    RemoteChoice(key, name.first, selected, name.second.ifEmpty { null }) { act(); RemoteOutcome.Applied }

private fun action(key: String, label: String, detail: String? = null, act: () -> Unit) = choice(key, label to detail.orEmpty(), false, act)

private fun onOff(on: Boolean) = if (on) "On" else "Off"

/** The server's sound tracks, in the title page's words; the player's own where the server listed none. */
@OptIn(UnstableApi::class)
internal fun encorePlayerAudio(player: Player, tracks: List<AudioTrack>, selected: Long?, beforeOwn: () -> Unit, onTrack: (Long) -> Unit): List<RemoteChoice> =
    if (tracks.isNotEmpty()) tracks.map {
        choice("audio:${it.index}", encoreAudioName(AudioStream(it.index, it.codec, it.channels, it.language, it.title, it.default, it.object_audio)), it.index == selected) { onTrack(it.index) }
    } else native(player, C.TRACK_TYPE_AUDIO, "audio", ::audioLabel, beforeOwn)

@OptIn(UnstableApi::class)
private fun native(player: Player, type: Int, key: String, label: (androidx.media3.common.Format) -> String, before: () -> Unit): List<RemoteChoice> =
    player.currentTracks.groups.filter { it.type == type }.flatMapIndexed { at, group ->
        (0 until group.length).filter(group::isTrackSupported).map { index ->
            choice("$key-own:$at:$index", label(group.getTrackFormat(index)) to "", group.isTrackSelected(index)) { before(); player.pinTrack(group, index) }
        }
    }

/** Off, the title's subtitles, and what the server or this device can make. */
@Composable
internal fun encorePlayerSubtitles(
    player: Player,
    tracks: List<SubTrack>,
    selected: Long?,
    captions: ProgressiveCaptions,
    device: DeviceCaptionSession?,
    offersDevice: Boolean,
    onDevice: (String?) -> Boolean,
    onAISubtitles: (String, String?) -> Unit,
    onSubtitle: (Long?) -> Unit,
): List<RemoteChoice> {
    LaunchedEffect(captions) { captions.loadAIOptions() }
    var choosingLanguage by remember { mutableStateOf(false) }
    val made = captions.selected != null || captions.aiSelected || device?.selected == true
    return buildList {
        val none = selected == null && !made && (tracks.isNotEmpty() || !player.currentTracks.isTypeSelected(C.TRACK_TYPE_TEXT))
        add(choice("subtitle:off", "Off" to "", none) { if (tracks.isEmpty()) player.dropText(); onSubtitle(null) })
        if (tracks.isEmpty()) addAll(native(player, C.TRACK_TYPE_TEXT, "subtitle", ::subLabel) { captions.off(); device?.deselect() }
            .map { if (made) it.copy(selected = false) else it })
        tracks.forEach { track ->
            val (name, detail) = encoreSubtitleName(SubtitleStream(track.index, track.codec, track.language, track.title, track.default, isForcedSubtitle(track)))
            val how = if (track.ai) "Made by AI" else if (!track.isPgsOverlay && !track.isNativeHls) "Burned into the picture" else null
            add(choice("subtitle:${track.index}", name to listOfNotNull(detail.ifEmpty { null }, how).joinToString(" · "), !made && selected == track.index) { onSubtitle(track.index) })
        }
        if (captions.aiSelected) {
            add(choice("ai", "AI subtitles" to "${captions.status} · select to stop", true) { onAISubtitles("auto", null) })
            if (captions.aiRoute == "text") add(action("ai:audio", "Use the audio instead") { onAISubtitles("audio", null) })
            add(action("ai:language", "Wrong language?", "Name the one being spoken") { choosingLanguage = !choosingLanguage })
            if (choosingLanguage) listOf("en", "de", "es", "fr", "it", "pt", "ja", "ko", "zh", "ar", "tr").forEach { language ->
                add(action("ai:$language", languageName(language) ?: language) { onAISubtitles("audio", language) })
            }
            add(action("ai:earlier", "Earlier by 250 ms") { captions.setOffset(captions.offsetMs - 250) })
            add(action("ai:later", "Later by 250 ms") { captions.setOffset(captions.offsetMs + 250) })
        } else captions.aiOptions?.takeIf { it.allowed && it.existing_index == null && it.route != null }?.let {
            add(action("ai", "AI subtitles", it.label) { onAISubtitles("auto", null) })
        }
        if (device != null && offersDevice) {
            add(choice("device", (if (device.selected) "Stop device captions" else "Caption on this device") to deviceCaptionDetail(device.support, device.language), device.selected) { onDevice(null) })
            if (device.choosingLanguage) device.languages.forEach { language ->
                add(action("device:$language", languageName(language) ?: language, "Spoken language") { onDevice(language) })
            }
        }
    }
}

internal fun encorePlayerQuality(
    options: List<QualityOption>,
    chosen: PlaybackQuality,
    /** Asked for and not delivered; what plays now carries on. */
    waiting: PlaybackQuality?,
    onQuality: (PlaybackQuality) -> Unit,
    onRetry: (PlaybackQuality) -> Unit,
    onRestart: () -> Unit,
): List<RemoteChoice> = options.map { choice("quality:${it.quality.storageValue}", it.label to "", it.quality == chosen) { onQuality(it.quality) } } +
    if (waiting == null) emptyList() else listOf(
        action("quality:retry", "Retry ${waiting.label}", "It did not arrive. Playback continues.") { onRetry(waiting) },
        action("quality:restart", "Apply ${waiting.label} with restart", onRestart),
    )

private fun action(key: String, label: String, act: () -> Unit) = action(key, label, null, act)

@Composable
internal fun encorePlayerMore(
    autoplay: Boolean,
    onAutoplay: (Boolean) -> Unit,
    autoSkip: Boolean,
    onAutoSkip: (Boolean) -> Unit,
    retain: Boolean,
    onRetain: (Boolean, () -> Unit) -> Unit,
    offsetMs: Long,
    declaredOffsetMs: Long?,
    onOffset: (Long) -> Unit,
    onInfo: () -> Unit,
    onPip: (() -> Unit)?,
    enhancement: EnhancementStatus?,
    onViewJob: (String) -> Unit,
    onReport: () -> Unit,
): List<RemoteChoice> {
    var kept by remember(retain) { mutableStateOf(retain) }
    var refused by remember { mutableStateOf(false) }
    return buildList {
        add(action("more:info", "Playback info", act = onInfo))
        add(action("more:autoplay", "Play the next episode", onOff(autoplay)) { onAutoplay(!autoplay) })
        add(action("more:skip", "Skip intros and credits", onOff(autoSkip)) { onAutoSkip(!autoSkip) })
        onPip?.let { add(action("more:pip", "Picture in picture", act = it)) }
        add(action("more:keep", "Keep a reusable copy", if (refused) "Could not change this playback. It continues." else onOff(kept)) {
            kept = !kept; refused = false
            onRetain(kept) { refused = true }
        })
        enhancement?.blocking?.jobId?.let { job -> add(action("more:enhancement", "Enhancement job", enhancement.reason) { onViewJob(job) }) }
        val now = if (offsetMs == 0L) "In sync" else "Now ${if (offsetMs > 0) "+" else ""}$offsetMs ms"
        val declared = declaredOffsetMs?.let { "the file declares ${if (it > 0) "+" else ""}$it ms, already applied" }
        listOf(50L, 250L, -50L, -250L).forEach { step ->
            add(action("more:sync:$step", "Sound ${kotlin.math.abs(step)} ms ${if (step > 0) "later" else "earlier"}", listOfNotNull(now, declared).joinToString(" · ")) {
                onOffset((offsetMs + step).coerceIn(-15_000, 15_000))
            })
        }
        if (offsetMs != 0L) add(action("more:sync:0", "Reset the sound to 0 ms") { onOffset(0) })
        add(action("more:report", "Report a problem", act = onReport))
    }
}

// ---- a title from another server ----

/*
 * The same chrome over a shared title. SharedPlayerController decides, asks
 * the server and moves the picture; this only draws what it holds and passes
 * on what the viewer asked. Its keys go through the player's one adapter, and
 * its rules for them are the ones OfflinePlayerScreen follows.
 */

/** How long a start or a stall may last before the screen says what it is waiting for. */
private const val SHARED_WAIT_MS = 1_000L
private const val SHARED_NOTICE_MS = 8_000L

/**
 * Where a shared title is, on the title's own clock. The owner binds a session
 * and its player together, except while a prepared successor is on screen and
 * not yet accepted: the origin it runs on is not known then, so the last
 * reading stands.
 */
private class SharedFilmClock(resumeMs: Long, private val knownMs: Long) {
    var positionMs by mutableLongStateOf(resumeMs)
    var durationMs by mutableLongStateOf(knownMs)
        private set
    private var session: SharedBoundSession? = null
    private var player: Player? = null

    fun sample(now: SharedBoundSession?, on: Player) {
        if (now == null) return
        if (now !== session) { session = now; player = on }
        if (player !== on) return
        val start = (now as? SharedStartedPlayback)?.start?.response
        positionMs = successorFilmPositionMs(start?.let(::sharedMediaOriginMs) ?: 0L, on.currentPosition)
        val whole = on.duration.takeIf { (start == null || sharedFilmLocalVod(start)) && it != C.TIME_UNSET && it > 0 }
        durationMs = start?.duration_ms ?: whole ?: knownMs
    }
}

/** The title as the player's heading names it, with its show, when a page has met them. */
internal fun sharedPlayerItem(reference: SharedPlaybackReference?): Item? {
    val item = reference?.let { SharedItems.card(SharedItems.id(it)) } ?: return null
    val season = item.parent_id?.let(SharedItems::card)
    val show = item.show_title ?: listOfNotNull(season, season?.parent_id?.let(SharedItems::card)).firstOrNull { it.kind == "show" }?.title
    return item.copy(show_title = show)
}

/** Why the picture is gone, and what is kept. [stillFailing] once Try again has not brought it back. */
internal fun sharedStopWords(serverName: String, errorCode: Int?, started: Boolean, positionMs: Long, stillFailing: Boolean = false): Pair<String, String> {
    val at = tv.plurx.app.ui.components.formatTime(positionMs)
    val carriesOn = if (positionMs > 0) "Try again carries on from $at." else "Try again in a moment."
    val kept = if (positionMs >= 1000) "Your place is saved at $at. You can carry on when it is back." else "You can try again, or close and pick something else."
    val unanswered = errorCode == PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS || errorCode == PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_TIMEOUT
    return when {
        stillFailing && (!started || unanswered || errorCode == null) -> "$serverName is still not answering" to kept
        !started -> "$serverName did not start this title" to kept
        unanswered -> "$serverName stopped answering" to "Your place is saved at $at. You can carry on when it is back."
        // The picture always comes through the viewer's own server.
        errorCode == PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED -> "Can't reach your server" to carriesOn
        else -> "This stopped playing" to carriesOn
    }
}

/** What a start is waiting for. [version] is left out when the server chooses it; a [direct] file has none to get ready. */
internal fun sharedStartWords(serverName: String, version: String?, attached: Boolean, direct: Boolean = false): String = when {
    direct -> "Waiting for $serverName to send the picture"
    attached -> "Waiting for the first picture"
    version != null -> "$serverName is getting the $version version ready"
    else -> "$serverName is getting it ready"
}

/** The other server's sound tracks. The one being heard is not asked for again. */
internal fun sharedPlayerAudio(tracks: List<AudioTrack>, heard: Long?, onTrack: (Int) -> Unit): List<RemoteChoice> =
    tracks.filter { it.index in 0..1024 }.map { track ->
        val name = encoreAudioName(AudioStream(track.index, track.codec, track.channels, track.language, track.title, track.default, track.object_audio))
        choice("audio:${track.index}", name, track.index == heard) { if (track.index != heard) onTrack(track.index.toInt()) }
    }

/** Words for a caption state worth telling the viewer; null when there is nothing to say. */
private fun sharedCaptionState(status: String): String? = when {
    "verifying" in status || status.startsWith("Waiting") -> "Getting ready"
    status.startsWith("No cached coverage") -> "None for this part"
    "unavailable" in status -> "Not available right now"
    else -> null
}

/** Off, the title's own, and those the other server has already made. Nothing here asks for new ones. */
internal fun sharedPlayerSubtitles(
    tracks: List<SubTrack>,
    chosen: Int?,
    made: List<SharedCaptionAsset>,
    chosenMade: SharedCaptionAsset?,
    madeStatus: String,
    offsetMs: Long,
    more: Boolean,
    onSubtitle: (Int?) -> Unit,
    onMade: (SharedCaptionAsset) -> Unit,
    onOffset: (Long) -> Unit,
    onMore: () -> Unit,
): List<RemoteChoice> = buildList {
    add(choice("subtitle:off", "Off" to "", chosen == null && chosenMade == null) { onSubtitle(null) })
    sharedOfferedSubtitles(tracks).forEach { track ->
        val (name, detail) = encoreSubtitleName(SubtitleStream(track.index, track.codec, track.language, track.title, track.default, isForcedSubtitle(track)))
        val index = track.index.toInt()
        add(choice("subtitle:$index", name to listOfNotNull("In this title", detail.ifEmpty { null }).joinToString(" · "), chosen == index && chosenMade == null) { onSubtitle(index) })
    }
    (made + listOfNotNull(chosenMade)).distinctBy { it.asset_id }.forEach { asset ->
        val selected = asset.asset_id == chosenMade?.asset_id
        val spoken = languageName(asset.spoken_language) ?: asset.spoken_language
        val detail = listOfNotNull("Made from the soundtrack", "translated from $spoken".takeIf { asset.task == "translate" }, if (selected) sharedCaptionState(madeStatus) else null)
        add(choice("made:${asset.asset_id}", (languageName(asset.output_language) ?: asset.output_language) to detail.joinToString(" · "), selected) { if (!selected) onMade(asset) })
    }
    if (more) add(action("made:more", "Show more", "Made from the soundtrack", onMore))
    if (chosenMade != null) {
        val now = if (offsetMs == 0L) "In sync" else "Now ${if (offsetMs > 0) "+" else ""}$offsetMs ms"
        add(action("made:earlier", "Earlier by 250 ms", now) { onOffset(offsetMs - 250) })
        add(action("made:later", "Later by 250 ms", now) { onOffset(offsetMs + 250) })
    }
}

internal fun sharedPlayerQuality(ladder: List<Rung>, chosen: PlaybackQuality, onQuality: (PlaybackQuality) -> Unit): List<RemoteChoice> {
    val offered = qualityOptions(ladder)
    val all = if (offered.any { it.quality == chosen }) offered else offered + QualityOption(chosen, chosen.label)
    return encorePlayerQuality(all, chosen, null, { if (it != chosen) onQuality(it) }, {}, {})
}

/** [onExit] stops the playback and leaves; Back, Stop and Close all end there. */
@OptIn(UnstableApi::class)
@Composable
internal fun EncoreSharedPlayer(controller: SharedPlayerController, plan: SharedPlaybackPlan, onExit: () -> Unit) {
    val context = LocalContext.current
    val remoteClient = LocalRemoteClient.current
    val scope = rememberCoroutineScope()
    val owner = controller.owner
    val surface by controller.surfacePlayer.collectAsStateWithLifecycle()
    val retired by controller.retired.collectAsStateWithLifecycle()
    val starting by owner.starting.collectAsStateWithLifecycle()
    val failure by owner.failure.collectAsStateWithLifecycle()
    val status by owner.statusSummary.collectAsStateWithLifecycle()
    val selection by owner.selection.collectAsStateWithLifecycle()
    val reconnecting by owner.reconnecting.collectAsStateWithLifecycle()
    val exhausted by owner.exhausted.collectAsStateWithLifecycle()
    val retiredWhilePlaying by owner.retiredWhilePlaying.collectAsStateWithLifecycle()
    val revoked by owner.revoked.collectAsStateWithLifecycle()
    val direct by owner.direct.collectAsStateWithLifecycle()
    val reading by owner.captionReadBinding.collectAsStateWithLifecycle()
    val playing by controller.playing.collectAsStateWithLifecycle()
    val ended by controller.ended.collectAsStateWithLifecycle()
    val captions = controller.sharedCaptions

    val item = remember(plan) { sharedPlayerItem(plan.subject.context.reference) }
    val serverName = item?.shared?.serverName ?: sharedServerName("")
    val presentation = plan.decision.presentation
    val clock = remember { SharedFilmClock(plan.subject.resumeMs, presentation.source?.duration_ms ?: item?.runtime_ms ?: 0L) }

    // What the player on screen is doing.
    var state by remember { mutableIntStateOf(surface.playbackState) }
    var fault by remember { mutableStateOf(surface.playerError) }
    var shown by remember { mutableStateOf(false) }
    // Try again for a file played as it is carries on with the same address once, then starts afresh.
    var resumed by remember { mutableStateOf(false) }
    // Try again was asked for and no picture has come of it yet.
    var retried by remember { mutableStateOf(false) }
    DisposableEffect(surface) {
        fun read() {
            state = surface.playbackState; fault = surface.playerError
            if (state == Player.STATE_READY) { shown = true; resumed = false; retried = false }
        }
        val listener = object : Player.Listener { override fun onEvents(player: Player, events: Player.Events) = read() }
        surface.addListener(listener); read()
        onDispose { surface.removeListener(listener) }
    }
    var retrying by remember { mutableStateOf(false) }
    val needsFreshStart = exhausted || retiredWhilePlaying || revoked
    val dropped = !retrying && !ended && failure != null && (needsFreshStart || fault != null || !shown && !starting && owner.currentSession == null)
    val opening = !dropped && !ended && (retrying || !shown)
    // Nothing to control: the start, or what went wrong, stands in the controls' place.
    val covered = dropped || opening
    val waiting = !covered && !ended && state != Player.STATE_READY && state != Player.STATE_ENDED
    var slow by remember { mutableStateOf(false) }
    LaunchedEffect(opening, waiting) {
        slow = retrying
        if (opening || waiting) { delay(SHARED_WAIT_MS); slow = true }
    }

    var controlsVisible by remember { mutableStateOf(true) }
    var timelineFocused by remember { mutableStateOf(false) }
    var pendingMs by remember { mutableStateOf<Long?>(null) }
    var panel by remember { mutableStateOf<PlayerControlId?>(null) }
    // The About shelf is open; a menu, to the input contract (EncorePlayerAbout.kt).
    var aboutOpen by remember { mutableStateOf(false) }
    var aboutHeld by remember { mutableStateOf(false) }
    var lastInteraction by remember { mutableLongStateOf(0L) }
    var repeatCount by remember { mutableIntStateOf(0) }
    var lastFocused by remember { mutableStateOf(PlayerControlId.PlayPause) }
    var arrival by remember { mutableStateOf(PlayerControlId.PlayPause) }
    var focusTicket by remember { mutableIntStateOf(0) }
    val focus = remember { PlayerControlFocus() }
    val surfaceFocus = remember { FocusRequester() }
    val television = isTelevision(context)
    // "What was that?" (docs/clients/SUBTITLE-REPLAY.md). The track it borrowed is
    // remembered apart from the replay: the other server answers when it answers,
    // and a track that lands after the replay is over still has to go back.
    val replay = remember(plan.subject) { SubtitleReplaySession() }
    var replayLoan by remember(plan.subject) { mutableStateOf<SharedReplayLoan?>(null) }
    // The hint after a skip back; the ticket restarts its window on another one.
    var skippedBack by remember { mutableStateOf(false) }
    var skipBackTicket by remember { mutableIntStateOf(0) }
    LaunchedEffect(skipBackTicket, controlsVisible) {
        if (controlsVisible && skippedBack) delay(CHIP_MS)
        skippedBack = false
    }
    val transportBounds = remember { EncoreTransportBounds() }
    var playerView by remember { mutableStateOf<PlayerView?>(null) }
    val inputs = playerInputSurfaceFor(currentFormFactor())
    RemoteRestricted(panel != null)

    // A seek the server has not answered yet keeps its place on the bar.
    var seeks by remember { mutableIntStateOf(0) }
    var seeking by remember { mutableStateOf(false) }
    fun sample() { if (!seeking && !covered && !ended) clock.sample(owner.currentSession, surface) }
    fun poke() { controlsVisible = true; lastInteraction += 1 }
    fun focusOn(control: PlayerControlId) { arrival = control; focusTicket += 1 }
    /** The viewer's own subtitles: a track still on loan to a replay is not theirs, what it replaced is. */
    fun viewersSubtitle(): Int? = replayLoan.let { if (it != null) it.replaced else owner.selection.value?.subtitle }
    fun captionsOn() = sharedReplayCaptionsOn(presentation.subtitles, viewersSubtitle(), captions.selected != null)
    fun lending() = replay.state?.subtitles == SubtitleReplaySubtitles.Temporary
    /**
     * What the next ask starts from: every ask is a whole selection, so one made
     * from a selection that is about to change would undo the change. The
     * subtitle is the one wanted now, which under a loan is the replay's track
     * while it runs and what that replaced once it is over.
     */
    fun standing(): SharedSelection? = owner.standingSelection?.let { from ->
        replayLoan?.let { from.copy(subtitle = if (lending()) it.track else it.replaced) } ?: from
    }
    fun request(next: SharedSelection, source: Boolean = false) {
        if (source) controller.changeSourceSubtitle(next) else controller.change(next)
    }
    /** Where the viewer is, for the replay, and how the track it borrowed stands. */
    fun observeReplay() {
        val now = owner.selection.value ?: return
        // What is on the picture, the replay's own track too.
        if (replay.state != null) replay.observe(
            // A finished title has nothing left of the replay to play.
            if (ended) Long.MAX_VALUE else clock.positionMs,
            sharedReplayCaptionsOn(presentation.subtitles, now.subtitle, captions.selected != null),
        )
        // Not under a finished title: a change would open its stream again.
        if (ended) return
        val step = sharedReplayLoanStep(replayLoan, lending(), owner.settling, now.subtitle)
        replayLoan = step.loan
        if (step.refused) replay.enableFailed()
        if (step.ask) owner.restoreSubtitle(step.subtitle)
    }
    /** The viewer chose their subtitles: nothing is on loan any more. */
    fun viewerChoseSubtitles() { replay.viewerChangedSubtitles(); replayLoan = null }
    fun seekTo(target: Long) {
        remoteClient?.physicalInput()
        val to = clampToKnownDuration(target, clock.durationMs)
        val turn = ++seeks
        seeking = true; clock.positionMs = to
        val asked = owner.launch { seek(to) }
        scope.launch { asked.join(); if (turn == seeks) { seeking = false; sample() } }
        // With the seek and not at the next sample: past the end point, the
        // subtitle change queues straight behind it.
        observeReplay()
        poke()
    }
    fun seekBy(deltaMs: Long) { sample(); seekTo(clock.positionMs + deltaMs) }
    /** Every skip by a fixed step, from the buttons and the remote's own keys. */
    fun skip(deltaMs: Long) {
        seekBy(deltaMs)
        if (television && deltaMs < 0) { skippedBack = true; skipBackTicket += 1 }
    }
    fun playPause() { remoteClient?.physicalInput(); controller.togglePlaying(); poke() }
    fun commit() { pendingMs?.let(::seekTo); pendingMs = null; poke() }
    fun transportControl() = lastFocused.takeIf { it.isTransport } ?: PlayerControlId.PlayPause
    // The shelf is left for the control the viewer came from.
    fun closePanel() { val opener = panel ?: transportControl().takeIf { aboutOpen }; if (panel == null) aboutOpen = false; panel = null; poke(); opener?.let(::focusOn) }
    fun leave() { remoteClient?.physicalInput(); onExit() }
    fun retry() {
        remoteClient?.physicalInput()
        poke(); focusOn(PlayerControlId.PlayPause)
        retried = true
        if (owner.currentSession != null && direct && !resumed && !needsFreshStart) {
            // What went wrong is over; left standing it would read as a change refused.
            resumed = true; owner.failure.value = null; surface.prepare(); return
        }
        retrying = true
        val asked = if (owner.currentSession != null) owner.launch { this.retry() } else {
            // Nothing ever started: the same ask again, as a new request.
            owner.begin(sharedPlaybackPlan(plan.subject, SharedDecisionClient.Result(plan.decision, plan.caps), plan.selection, plan.request.playback_id, UUID.randomUUID().toString(), plan.direct))
        }
        scope.launch { asked.join(); fault = surface.playerError; retrying = false }
    }

    /** "What was that?" False when there is nothing to replay, which leaves a held Select the tap it otherwise is. */
    fun startSubtitleReplay(): Boolean {
        if (covered || ended) return false
        sample()
        val now = owner.selection.value
        val heardAudio = now?.audio?.toLong() ?: reading?.audioOrdinal
        val candidate = now?.let {
            sharedReplayCandidate(
                presentation.subtitles, controller.subtitleLanguage,
                (presentation.audio.firstOrNull { track -> track.index == heardAudio } ?: presentation.audio.singleOrNull())?.language,
            )
        }
        val on = captionsOn()
        // No cue timings: there is no WebVTT path to another server's track.
        val theirs = viewersSubtitle()
        val begun = replay.begin(clock.positionMs, on, candidate, cues = null)
        val start = begun.seekToMs ?: return false
        pendingMs = null
        // The seek first: the owner runs what it is asked in order, so the change
        // of subtitles reads the position the seek left.
        seekTo(start)
        begun.enableTrack?.let { track ->
            replayLoan = SharedReplayLoan(track.toInt(), theirs)
            standing()?.let { request(it.copy(subtitle = track.toInt()), source = true) }
        }
        if (!playing) controller.togglePlaying()
        controlsVisible = false
        return true
    }

    fun inputState(): PlayerInputState = when {
        covered || ended -> PlayerInputState.Failed
        panel != null -> PlayerInputState.Menu
        !controlsVisible -> PlayerInputState.Hidden
        aboutOpen -> PlayerInputState.Menu
        timelineFocused && pendingMs != null -> PlayerInputState.Scrub
        timelineFocused -> PlayerInputState.Timeline
        else -> PlayerInputState.Transport
    }

    fun apply(outcome: PlayerInputOutcome, input: PlayerContractInput): Boolean {
        fun focusTransport() { poke(); focusOn(transportControl()) }
        when (outcome) {
            PlayerInputOutcome.Reveal -> { poke(); focusOn(lastFocused) }
            PlayerInputOutcome.FocusTransport -> focusTransport()
            PlayerInputOutcome.TogglePlay -> playPause()
            PlayerInputOutcome.Skip -> skip(if (input == PlayerContractInput.SkipBack) -PlayerInputPolicy.SKIP_STEP_MS else PlayerInputPolicy.SKIP_STEP_MS)
            PlayerInputOutcome.Preview -> {
                if (clock.durationMs > 0L) {
                    val step = PlayerInputPolicy.previewStepMs(repeatCount) * if (input == PlayerContractInput.Left) -1 else 1
                    pendingMs = ((pendingMs ?: clock.positionMs) + step).coerceIn(0L, clock.durationMs)
                }
                poke()
            }
            PlayerInputOutcome.Commit -> commit()
            PlayerInputOutcome.CommitThenTogglePlay -> { commit(); playPause() }
            PlayerInputOutcome.Cancel, PlayerInputOutcome.CancelThenFocusMarkerOrIgnore -> { pendingMs = null; poke() }
            PlayerInputOutcome.CancelThenFocusTransport -> { pendingMs = null; focusTransport() }
            PlayerInputOutcome.CloseMenu, PlayerInputOutcome.CloseInfo -> closePanel()
            PlayerInputOutcome.Hide -> controlsVisible = false
            PlayerInputOutcome.Exit, PlayerInputOutcome.ReturnBrowser -> leave()
            PlayerInputOutcome.ToggleChrome -> if (controlsVisible) controlsVisible = false else { poke(); focusOn(lastFocused) }
            // No other server sends skip markers, so nothing is above the timeline.
            PlayerInputOutcome.FocusMarkerOrIgnore -> Unit
            // The held Select, or its button; a refused one stays the ordinary tap.
            PlayerInputOutcome.Replay -> return startSubtitleReplay()
            PlayerInputOutcome.FocusRow, PlayerInputOutcome.Activate -> { poke(); return false }
            PlayerInputOutcome.MenuFocus -> return false
            PlayerInputOutcome.Ignore -> return input == PlayerContractInput.PlayPause || input == PlayerContractInput.SkipBack || input == PlayerContractInput.SkipForward
        }
        return true
    }
    // About is not in the way of a skip key (EncorePlayerAbout.routed).
    fun inputState(input: PlayerContractInput): PlayerInputState = EncorePlayerAbout.routed(inputState(), aboutOpen && panel == null, input)
    fun route(input: PlayerContractInput) = apply(PlayerInputPolicy.route(inputs, inputState(input), input), input)
    BackHandler { repeatCount = 0; route(PlayerContractInput.Back) }

    LaunchedEffect(surface, covered, ended) { while (true) { sample(); observeReplay(); delay(500) } }
    LaunchedEffect(covered, ended) { if (covered || ended) { panel = null; pendingMs = null } }
    LaunchedEffect(lastInteraction, playing, waiting, panel, aboutOpen, aboutHeld, pendingMs, covered) {
        if (idleHideArmed(playing && !waiting, panel != null || aboutOpen || aboutHeld, pendingMs != null, covered || ended, docked = false)) {
            delay(PlayerInputPolicy.HIDE_AFTER_MS)
            route(PlayerContractInput.Idle)
        }
    }
    val controlsShown = !covered && !ended && (controlsVisible || panel != null)
    LaunchedEffect(controlsShown, covered && !slow && !dropped) {
        if (!controlsShown && !dropped && !(opening && slow)) runCatching { surfaceFocus.requestFocus() }
    }
    // Asked for when the panel is opened, and again when the sound changes under it.
    LaunchedEffect(panel != null, reading) { if (panel != null) captions.loadCatalog() }

    val heard = selection?.audio?.toLong() ?: reading?.audioOrdinal
    val hdrTypes = remember(context) { Caps.displayHdrTypes(context) }
    val current = owner.currentPlan?.decision ?: plan.decision
    val facts = presentation.source.let { source ->
        val delivered = current.presentation.delivered_dynamic_range
        val file = source?.let { MediaFileDto(id = 0, filename = "", video_codec = it.video_codec, video_profile = it.video_profile, width = it.width, height = it.height, bit_depth = it.bit_depth, hdr = it.hdr, hdr_format = it.hdr_format) }
        playerMediaFacts(
            file = file,
            audio = presentation.audio.firstOrNull { it.index == heard } ?: presentation.audio.singleOrNull(),
            delivered = delivered.takeUnless { covered },
            rendered = renderedRange(delivered, surface.videoFormat?.sampleMimeType, surface.videoFormat?.colorInfo?.colorTransfer, hdrTypes).takeUnless { covered },
            deliveredDolbyVisionProfile = current.presentation.delivered_dolby_vision_profile,
            deliveredHdr10Plus = current.presentation.delivered_hdr10plus,
        ).map { it.encoreCompact(file) }
    }
    val title = item?.title ?: plan.subject.title
    val subtitle = item?.takeIf { it.show_title != null }?.let(::playerSubtitle)
    val date = listOfNotNull(item?.takeIf { it.show_title == null }?.let(::encoreEpisodeNumber), playerDateLabel(item?.air_date, item?.year)).joinToString(" · ").ifEmpty { null }

    Box(
        Modifier.fillMaxSize().background(Color.Black).focusRequester(surfaceFocus).focusable()
            .playerInputAdapter(inputs, { inputState(it) }) { outcome, input, repeats -> repeatCount = repeats; apply(outcome, input) },
    ) {
        // About's words lift the picture with the controls, as in the library player.
        val aboutLift = rememberEncoreAboutLift(
            transportBounds, with(LocalDensity.current) { LocalWindowInfo.current.containerSize.let { DpSize(it.width.toDp(), it.height.toDp()) } },
            rememberPictureAspect(surface), stays = inputs == PlayerInputSurface.TenFoot || covered || ended,
        )
        NativeCaptionInsets(playerView, 0.dp, { transportBounds.stripTop }) { aboutLift.value }
        HdrPicture(surface, shown = !covered)
        AndroidView(
            factory = { PlayerView(it).apply { useController = false; setShutterBackgroundColor(android.graphics.Color.BLACK); player = surface } },
            update = { view ->
                playerView = view
                if (view.player !== surface) view.player = surface
                if (retired != null) controller.collectRetired(view.player)
                view.keepScreenOn = playing && !dropped
            },
            modifier = Modifier.encoreAboutLift(aboutLift).fillMaxSize(),
        )
        if (!covered && captions.text.isNotEmpty()) Text(
            captions.text, color = Color.White, textAlign = TextAlign.Center, style = MaterialTheme.typography.headlineSmall,
            modifier = Modifier.align(Alignment.BottomCenter).padding(horizontal = 24.dp).padding(bottom = maxOf(48.dp, transportBounds.stripHeight + 8.dp)).background(Color.Black.copy(alpha = 0.75f)).padding(8.dp),
        )
        if (covered) {
            val version = selection?.quality ?: plan.selection.quality
            val named = when (version) {
                PlaybackQuality.Auto, PlaybackQuality.Original -> facts.firstOrNull { it.kind == MediaFactKind.Resolution && current.method != "transcode" }?.label
                PlaybackQuality.Q2160 -> "4K"
                else -> version.label
            }
            val words = if (dropped && needsFreshStart) sharedStoppedMessage(serverName, revoked) to ""
                else if (dropped) sharedStopWords(serverName, fault?.errorCode, shown, clock.positionMs, stillFailing = retried)
                else "Starting on $serverName" to sharedStartWords(serverName, named, attached = !retrying && !starting && owner.currentSession != null, direct = plan.direct)
            SharedPlayerCover(
                art = item?.wideArt, words = words.takeIf { dropped || slow || retrying }, stopped = dropped, onRetry = ::retry, onLeave = ::leave,
            ) { EncorePlayerTitle(title, subtitle, date, clock.durationMs, facts, null, emptyList(), null, serverName, it) }
            return@Box
        }
        if (!ended) Box(
            Modifier.fillMaxSize().focusProperties { canFocus = false }
                .clickable(remember { MutableInteractionSource() }, indication = null) { route(PlayerContractInput.TapSurface) },
        )
        if (ended || waiting && slow) OverPicture {
            Column(Modifier.align(Alignment.Center), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                CircularProgressIndicator(color = Accent)
                Text(if (ended) "Up next…" else "Waiting for $serverName", color = OnBg, fontSize = 15.sp)
            }
        }
        if (controlsShown) Controls(
            encoreBounds = transportBounds,
            window = with(LocalDensity.current) { LocalWindowInfo.current.containerSize.let { DpSize(it.width.toDp(), it.height.toDp()) } },
            title = title, subtitle = subtitle, releaseDate = date,
            runtimeLabel = clock.durationMs.takeIf { it > 0 }?.let(::playerRuntimeLabel), overview = item?.overview,
            positionMs = clock.positionMs, durationMs = clock.durationMs, pendingMs = pendingMs, isPlaying = playing,
            requestInitialFocus = panel == null, initialFocus = arrival, focusRequestTicket = focusTicket, focus = focus,
            lastFocusedControl = lastFocused, onControlFocused = { lastFocused = it; lastInteraction += 1 }, onTimelineFocused = { timelineFocused = it },
            mediaFacts = facts, marquee = true, from = serverName,
            playbackMethod = playbackMethod(if (direct) "direct" else if (current.method == "transcode") "transcode" else "remux"),
            playbackReasons = current.presentation.reasons,
            onClose = ::leave, onPlayPause = ::playPause,
            onSeekBack30 = { skip(-30_000) }, onSeekBack = { skip(-10_000) }, onSeekForward = { skip(10_000) }, onSeekForward30 = { skip(30_000) },
            onScrub = { remoteClient?.physicalInput(); pendingMs = it.coerceIn(0L, clock.durationMs.coerceAtLeast(0L)) }, onScrubEnd = ::commit,
            onTracks = { panel = PlayerControlId.Tracks }, onAudio = { panel = PlayerControlId.Audio }, onQuality = { panel = PlayerControlId.Quality },
            onSettings = { panel = PlayerControlId.Settings }, onInfo = null, onPip = null,
            about = PlayerAbout(aboutOpen, { aboutOpen = it }, onStartOver = { seekTo(0L) }, onTouched = ::poke, onHeld = { aboutHeld = it }),
            // No skip markers or enhancement chip here, so nothing else claims the hint's place.
            replayHint = television && replayHintOnScreen(
                skippedBack, controlsVisible && panel == null, null, markerOffered = false, enhancementOffered = false, replay.state != null, pendingMs != null,
            ),
            replaySpan = replay.state?.let { it.startMs..it.originMs },
            onReplay = if (television) { { startSubtitleReplay() } } else null,
        )
        // Under the title while the controls are up, and in its place while they are not.
        if (television) ReplayPill(
            replay.state,
            Modifier.align(Alignment.TopStart).padding(start = EncoreTvEdge, top = EncoreTvBottom + if (controlsShown) 100.dp else 0.dp),
        )
        if (reconnecting) SharedReconnectBanner(serverName, Modifier.align(Alignment.TopCenter)
            .padding(top = if (controlsShown) transportBounds.headingHeight else 0.dp))
        // Something asked for was refused; what was playing still is.
        failure?.let { refused ->
            LaunchedEffect(refused) { delay(SHARED_NOTICE_MS); owner.failure.compareAndSet(refused, null) }
            OverPicture {
                Text(
                    "$serverName couldn't do that. Playback carries on.", color = OnBg, fontSize = 14.sp,
                    modifier = Modifier.align(Alignment.Center).padding(top = 120.dp).background(SurfaceColor, MaterialTheme.shapes.medium).padding(horizontal = 16.dp, vertical = 10.dp),
                )
            }
        }
        panel?.let { opener ->
            val now = selection ?: return@let
            fun ask(act: () -> Unit) { remoteClient?.physicalInput(); act(); poke() }
            EncorePlayerPanel(
                opener = opener, bounds = transportBounds,
                audio = sharedPlayerAudio(presentation.audio, heard) { ask { standing()?.let { from -> request(from.copy(audio = it)) } } },
                subtitles = sharedPlayerSubtitles(
                    presentation.subtitles, now.subtitle, captions.assets, captions.selected, captions.status, captions.offsetMs, captions.nextAsset != null,
                    // A choice made here is the viewer's, and the replay's end leaves it.
                    onSubtitle = { ask { viewerChoseSubtitles(); standing()?.let { from -> request(from.copy(subtitle = it), source = true) } } },
                    onMade = {
                        ask {
                            val borrowed = replayLoan != null
                            viewerChoseSubtitles()
                            controller.chooseSharedCaption(it)
                            // A track the replay asked for and has not been given yet would land over these.
                            if (borrowed && owner.selection.value?.subtitle == null) standing()?.let { from -> request(from.copy(subtitle = null)) }
                        }
                    },
                    onOffset = captions::setOffset, onMore = { captions.loadCatalog(more = true) },
                ),
                quality = sharedPlayerQuality(presentation.ladder, now.quality) { ask { standing()?.let { from -> request(from.copy(quality = it)) } } },
                more = listOf(action("more:report", "Report a problem") { closePanel(); tv.plurx.app.diagnostics.openDiagnosticReport("playback", null, null) }),
                extra = {
                    EncoreReadable {
                        Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
                            Text("Playback", color = OnBg, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                            Text(status ?: if (direct) "Direct Play" else "Nothing reported yet", color = Muted, fontSize = 13.sp, lineHeight = 17.sp)
                        }
                    }
                },
                onClose = ::closePanel,
            )
        }
    }
}

/** A start that takes a while, or a stop nobody asked for: the title over its picture, what is happening, and the way on. */
@Composable
private fun SharedPlayerCover(art: ItemArt?, words: Pair<String, String>?, stopped: Boolean, onRetry: () -> Unit, onLeave: () -> Unit, heading: @Composable (Modifier) -> Unit) = OverPicture {
    val scrim = MaterialTheme.colorScheme.scrim
    val touch = LocalEncoreTouch.current
    val first = remember { FocusRequester() }
    RequestInitialFocus(first, enabled = words != null, token = stopped)
    Box(Modifier.fillMaxSize().background(scrim)) {
        art?.let { ItemArtwork(it, Modifier.fillMaxSize()) }
        Box(Modifier.fillMaxSize().background(Brush.verticalGradient(listOf(scrim.copy(alpha = 0.72f), scrim.copy(alpha = 0.66f), scrim.copy(alpha = 0.76f)))))
        heading(Modifier.padding(horizontal = if (touch) 20.dp else EncoreTvEdge).padding(top = if (touch) 20.dp else EncoreTvBottom))
        if (words != null) Column(
            Modifier.align(Alignment.Center).padding(horizontal = 24.dp).padding(top = 40.dp),
            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (stopped) Box(Modifier.size(48.dp).background(SurfaceHi, CircleShape), contentAlignment = Alignment.Center) {
                Icon(Icons.Filled.WifiOff, contentDescription = null, tint = OnBg, modifier = Modifier.size(24.dp))
            } else CircularProgressIndicator(color = Accent, trackColor = OnBg.copy(alpha = 0.22f), modifier = Modifier.size(36.dp))
            Text(words.first, color = OnBg, fontSize = 20.sp, fontWeight = FontWeight.Bold, textAlign = TextAlign.Center, modifier = Modifier.padding(top = 8.dp))
            Text(words.second, color = Muted, fontSize = 14.sp, textAlign = TextAlign.Center)
            Row(Modifier.padding(top = 12.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                if (stopped) {
                    EncoreButton("Try again", onRetry, Modifier.focusRequester(first), icon = Icons.Filled.Refresh, primary = true)
                    EncoreButton("Close", onLeave)
                } else EncoreButton("Stop", onLeave, Modifier.focusRequester(first), icon = Icons.Filled.Close)
            }
        }
    }
}
