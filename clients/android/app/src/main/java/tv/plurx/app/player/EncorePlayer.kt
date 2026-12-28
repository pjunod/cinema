package tv.plurx.app.player

import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.media3.common.C
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.AudioTrack
import tv.plurx.app.data.EnhancementStatus
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.SubTrack
import tv.plurx.app.data.SubtitleStream
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.EncorePanel
import tv.plurx.app.ui.EncorePanelTab
import tv.plurx.app.ui.EncoreTvBottom
import tv.plurx.app.ui.EncoreTvEdge
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.PlaybackMethod
import tv.plurx.app.ui.QualityPill
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.encoreAudioName
import tv.plurx.app.ui.encoreDuration
import tv.plurx.app.ui.encoreFocusFill
import tv.plurx.app.ui.encoreInk
import tv.plurx.app.ui.encoreSubtitleName
import tv.plurx.app.ui.playbackMethodLabel
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.OverPicture
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.Surface as SurfaceColor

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
) {
    var focused by remember { mutableStateOf(false) }
    val ink = encoreInk(focused)
    Row(
        modifier
            .onFocusChanged { focused = it.isFocused }
            .encoreFocusFill(focused, CircleShape, rest = SurfaceColor.copy(alpha = 0.92f), border = Outline, scale = 1.06f)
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
    markerAvailable: Boolean,
    onMarkerSlot: (Rect) -> Unit,
    timeline: @Composable () -> Unit,
    buttons: @Composable () -> Unit,
    options: @Composable RowScope.() -> Unit,
) = OverPicture {
    val scrim = MaterialTheme.colorScheme.scrim
    val (headline, line) = encorePlayerHeading(title, subtitle, releaseDate, durationMs)
    Box(Modifier.fillMaxSize()) {
        Box(Modifier.fillMaxWidth().height(170.dp).background(Brush.verticalGradient(listOf(scrim.copy(alpha = 0.82f), Color.Transparent))))
        Box(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(240.dp).background(Brush.verticalGradient(0f to Color.Transparent, 0.6f to scrim.copy(alpha = 0.7f), 1f to scrim.copy(alpha = 0.92f))))
        Column(Modifier.fillMaxWidth().padding(horizontal = EncoreTvEdge).padding(top = EncoreTvBottom), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(headline, color = OnBg, fontSize = 24.sp, lineHeight = 30.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (line.isNotEmpty()) Text(line, color = Muted, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            FlowRow(
                Modifier.padding(top = 5.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp), itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                facts.forEach { QualityPill(it, OnBg) }
                method?.let { EncoreMethodPill(it, reasons) }
                enhancement?.let { StatePill("Enhancement · $it", Palette.info) }
            }
        }
        Column(Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(horizontal = EncoreTvEdge).padding(bottom = EncoreTvBottom + 3.dp)) {
            // The skip offer's own row, and its place when it is made with the controls hidden (see Controls).
            val density = LocalDensity.current
            if (durationMs > 0L || markerAvailable) Spacer(
                Modifier.fillMaxWidth().height(if (markerAvailable) MarkerChipHeight else 0.dp)
                    .onGloballyPositioned { if (durationMs > 0L) onMarkerSlot(markerSlotAbove(it.positionInRoot(), it.size, with(density) { MarkerChipHeight.toPx() })) }
                    .testTag("marker-slot"),
            )
            timeline()
            Row(Modifier.fillMaxWidth().padding(top = 14.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                buttons()
                Spacer(Modifier.weight(1f))
                options()
            }
        }
    }
}

/** The show over its episode, or the film over its year and length. */
internal fun encorePlayerHeading(title: String, subtitle: String?, releaseDate: String?, durationMs: Long): Pair<String, String> {
    val context = subtitle?.split("·")?.map { it.trim() }?.filter { it.isNotEmpty() }.orEmpty()
    val number = Regex("^S(\\d+)E(\\d+)$")
    return (context.firstOrNull() ?: title) to listOfNotNull(
        *context.drop(1).map { it.replace(number, "S$1 · E$2") }.toTypedArray(),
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
    onClose: () -> Unit,
) = OverPicture {
    val touch = LocalEncoreTouch.current
    EncorePanel(
        "Playback",
        listOf(
            EncorePanelTab("Audio", audio, note = "This title has one sound track."),
            EncorePanelTab("Subtitles", subtitles),
            EncorePanelTab("Quality", quality, note = "This title plays as it is."),
            EncorePanelTab("More", more, content = extra?.let { { _ -> Column(Modifier.padding(horizontal = 12.dp)) { it() } } }),
        ),
        onClose,
        initialTab = when (opener) { PlayerControlId.Audio -> 0; PlayerControlId.Tracks -> if (touch) 0 else 1; else -> 3 },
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
        if (tracks.isEmpty()) addAll(native(player, C.TRACK_TYPE_TEXT, "subtitle", ::subLabel) { captions.off(); device?.deselect() })
        tracks.forEach { track ->
            val (name, detail) = encoreSubtitleName(SubtitleStream(track.index, track.codec, track.language, track.title, track.default, isForcedSubtitle(track)))
            val how = if (track.ai) "Made by AI" else if (!track.isPgsOverlay && !track.isNativeHls) "Burned into the picture" else null
            add(choice("subtitle:${track.index}", name to listOfNotNull(detail.ifEmpty { null }, how).joinToString(" · "), captions.selected == null && selected == track.index) { onSubtitle(track.index) })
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
