package tv.plurx.app.player

import android.app.Activity
import android.content.Context
import android.media.AudioManager
import android.provider.Settings
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.plus
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.BrightnessMedium
import androidx.compose.material.icons.filled.Gamepad
import androidx.compose.material.icons.filled.TouchApp
import androidx.compose.material.icons.filled.VolumeUp
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import kotlinx.coroutines.CancellationException
import tv.plurx.app.data.BookChapter
import tv.plurx.app.data.PlaybackFileContext
import tv.plurx.app.data.Session
import tv.plurx.app.ui.components.formatTime
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.VideoChrome
import kotlin.math.abs
import kotlin.math.roundToInt

/*
 * The dock below the hinge as one touchpad (docs/clients/ANDROID-FOLDABLES.md §3).
 *
 * Half folded on a table the viewer can trade the buttons for a pad the size
 * of the dock: a swipe across it seeks relative to where the film is, a tap
 * plays or pauses, and the two edge strips set this window's brightness and
 * the media volume. A seek goes through the player's one pending-seek path
 * (the timeline's preview and commit), so the preview card, Back and a stage
 * change treat it exactly as a timeline drag.
 */

/** How much of the film one full swipe across the pad covers. */
internal const val PadSpanMs = 5 * 60_000L

/** Each edge strip's width; a finger landing in it adjusts a level. */
internal val PadStripWidth = 72.dp

/** What the middle of the pad keeps when the strips widen for their words. */
internal val PadMiddleMin = 360.dp

/**
 * The strips' width for words [labelWidth] wide: a pad with room to spare
 * gives the words their natural width; otherwise the strip keeps its own,
 * and a word wider than that is left out (the strip still says it aloud).
 */
internal fun padStripWidth(padWidth: Dp, labelWidth: Dp): Dp =
    if (labelWidth > PadStripWidth && padWidth - labelWidth * 2 >= PadMiddleMin) labelWidth else PadStripWidth

private val StripWords = listOf("Brightness", "Volume")

private val PadCorner = 24.dp
private val PadMargin = 16.dp

/**
 * The season list gives its room to the pad: with the touchpad on, an
 * upright clamshell's dock reaches the bottom of the window.
 */
internal fun PlayerStage.withTouchpad(on: Boolean): PlayerStage =
    if (on && this is PlayerStage.Tabletop && companionTop != null) copy(companionTop = null) else this

internal enum class PadZone { Brightness, Middle, Volume }

/** Where a finger landed: an edge strip, or the middle. */
internal fun padZone(x: Float, width: Float, strip: Float): PadZone = when {
    x < strip -> PadZone.Brightness
    x > width - strip -> PadZone.Volume
    else -> PadZone.Middle
}

/** A drag keeps the axis it first moved along past the touch slop. */
internal fun padHorizontal(dx: Float, dy: Float): Boolean = abs(dx) >= abs(dy)

/**
 * The seek a swipe asks for: relative to [fromMs], [PadSpanMs] per pad
 * width, never outside the film. With no known duration nothing moves.
 */
internal fun padScrubMs(fromMs: Long, dx: Float, width: Float, durationMs: Long): Long {
    if (durationMs <= 0L || width <= 0f) return fromMs
    return (fromMs + (dx / width * PadSpanMs).toLong()).coerceIn(0L, durationMs)
}

/** A strip's level after a vertical drag of [dy]; up is more, one strip height is the whole range. */
internal fun padLevel(from: Float, dy: Float, height: Float): Float =
    if (height <= 0f) from else (from - dy / height).coerceIn(0f, 1f)

/** "+3:10", "−0:42": how far a scrub is from where the film is. */
internal fun signedTime(deltaMs: Long): String = (if (deltaMs < 0) "−" else "+") + formatTime(abs(deltaMs))

/** The chapter that holds [positionMs], by its place in the file's list (the thumbnail's index). */
internal fun chapterIndexAt(chapters: List<BookChapter>, positionMs: Long): Int? =
    chapters.indexOfFirst { positionMs >= it.start_ms && positionMs < it.end_ms }.takeIf { it >= 0 }

/** What the preview card can say about a target: its chapter's title and still. */
internal data class ScrubChapter(val title: String, val thumbUrl: String?)

/**
 * This window's own brightness, never the system's setting. The first change
 * remembers what the window had; [restore] puts it back.
 */
internal class WindowBrightness(private val activity: Activity?) {
    private var original: Float? = null

    fun level(): Float {
        val window = activity?.window ?: return 0.5f
        window.attributes.screenBrightness.takeIf { it >= 0f }?.let { return it }
        // The window follows the system: start from the system's level, read only.
        return runCatching { Settings.System.getInt(window.context.contentResolver, Settings.System.SCREEN_BRIGHTNESS) / 255f }
            .getOrDefault(0.5f).coerceIn(0f, 1f)
    }

    fun set(level: Float) {
        val window = activity?.window ?: return
        val attributes = window.attributes
        if (original == null) original = attributes.screenBrightness
        // Zero turns some panels off entirely.
        attributes.screenBrightness = level.coerceIn(0.01f, 1f)
        window.attributes = attributes
    }

    fun restore() {
        val before = original ?: return
        original = null
        val window = activity?.window ?: return
        val attributes = window.attributes
        attributes.screenBrightness = before
        window.attributes = attributes
    }
}

private class MediaVolume(context: Context) {
    private val audio = context.getSystemService(AudioManager::class.java)
    private val max = audio?.getStreamMaxVolume(AudioManager.STREAM_MUSIC)?.coerceAtLeast(1) ?: 1

    fun level(): Float = (audio?.getStreamVolume(AudioManager.STREAM_MUSIC) ?: 0) / max.toFloat()

    fun set(level: Float) {
        runCatching { audio?.setStreamVolume(AudioManager.STREAM_MUSIC, (level * max).roundToInt().coerceIn(0, max), 0) }
    }
}

/** The touchpad's part of a docked transport, held by the screen so a panel opening keeps it. */
@Stable
internal class DockTouchpad(
    val on: Boolean,
    val onChange: (Boolean) -> Unit,
    val brightness: WindowBrightness,
    /** Ends a pad scrub without seeking: the pending preview is dropped. */
    val onScrubCancel: () -> Unit,
    val chapterAt: (Long) -> ScrubChapter?,
)

/**
 * The screen's touchpad state. Brightness set on the pad is the window's and
 * is put back when the player leaves or the stage stops being a table.
 */
@Composable
internal fun rememberDockTouchpad(
    stage: PlayerStage,
    on: Boolean,
    onChange: (Boolean) -> Unit,
    onScrubCancel: () -> Unit,
    chapters: List<BookChapter> = emptyList(),
    fileId: Long? = null,
): DockTouchpad {
    val activity = androidx.activity.compose.LocalActivity.current
    val brightness = remember(activity) { WindowBrightness(activity) }
    DisposableEffect(brightness, stage is PlayerStage.Tabletop) {
        onDispose { brightness.restore() }
    }
    return DockTouchpad(on, onChange, brightness, onScrubCancel) { positionMs ->
        chapterIndexAt(chapters, positionMs)?.let { index ->
            ScrubChapter(
                chapters[index].title,
                fileId?.let { id -> runCatching { Session.url(PlaybackFileContext.local(id).path("chapters/$index/thumb")) }.getOrNull() },
            )
        }
    }
}

/** The least width each option keeps before the switch moves out of the options row. */
internal val OptionRowMinWidth = 56.dp

/**
 * Whether the touchpad switch joins the options row: only where every option
 * keeps [OptionRowMinWidth] with it (a book foldable's 560 dp row holds eight).
 * Otherwise, as on a clamshell's 376 dp row of up to seven, it sits at the end
 * of the title's line, where an upright clamshell's heading band has the height.
 */
internal fun touchpadSwitchInRow(rowWidth: Dp, options: Int): Boolean =
    min(rowWidth, 560.dp) / (options + 1) >= OptionRowMinWidth

/** The switch between the buttons and the pad: an option like the others. */
internal fun touchpadSwitch(touchpad: DockTouchpad): PlayerOption = if (touchpad.on) {
    PlayerOption(Icons.Filled.Gamepad, "Use the buttons", "Buttons") { touchpad.onChange(false) }
} else {
    PlayerOption(Icons.Filled.TouchApp, "Use the touchpad", "Touchpad") { touchpad.onChange(true) }
}

/**
 * The docked transport in touchpad mode. What is playing and a thin timeline
 * stay above the hinge on an upright clamshell, at the top of the dock on a
 * wide screen; the pad fills the dock and a slim row of options sits under it.
 */
@Composable
internal fun TouchpadDock(
    stage: PlayerStage.Tabletop,
    margin: Dp,
    wide: Boolean,
    heading: @Composable (Modifier, wide: Boolean) -> Unit,
    timeline: @Composable (Modifier) -> Unit,
    pad: @Composable (Modifier) -> Unit,
    options: List<PlayerOption>,
) {
    Box(Modifier.fillMaxSize()) {
        if (stage.headingAboveHinge) {
            Column(
                Modifier.padding(top = stage.pictureBottom).fillMaxWidth().height(stage.hinge - stage.pictureBottom)
                    .edgePadding(WindowInsetsSides.Horizontal)
                    .padding(horizontal = margin).padding(bottom = 8.dp),
                // Words above keep clear of the times; the overview gives up a line first.
                verticalArrangement = Arrangement.spacedBy(TimesClearance),
            ) {
                heading(Modifier.fillMaxWidth().weight(1f), wide)
                timeline(Modifier)
            }
        }
        Column(
            Modifier.padding(top = stage.dockTop).fillMaxSize()
                .edgePadding(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom)
                .padding(top = 8.dp, bottom = 12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            if (!stage.headingAboveHinge) {
                heading(Modifier.padding(horizontal = margin).fillMaxWidth().heightIn(max = 128.dp), wide)
                timeline(Modifier.padding(horizontal = margin).padding(top = TimesClearance))
            }
            pad(Modifier.weight(1f).fillMaxWidth().padding(PadMargin))
            DockOptions(options, Modifier.padding(horizontal = margin))
        }
    }
}

/** What is written above the thin timeline keeps this clear of its times. */
private val TimesClearance = 8.dp

/** Elapsed, a thin line and the total: where the film is, with nothing to grab. */
@Composable
internal fun ThinTimeline(positionMs: Long, durationMs: Long, pendingMs: Long?, modifier: Modifier = Modifier) {
    if (durationMs <= 0L) return
    val shown = pendingMs ?: positionMs
    val chrome = VideoChrome
    val accent = chrome.accent
    Row(
        modifier.fillMaxWidth().semantics(mergeDescendants = true) {},
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(formatTime(shown), color = chrome.text, style = MaterialTheme.typography.labelMedium, modifier = Modifier.testTag(TimelineElapsedTag))
        Canvas(Modifier.weight(1f).height(4.dp)) {
            val fraction = (shown.toFloat() / durationMs).coerceIn(0f, 1f)
            val radius = CornerRadius(size.height / 2f)
            drawRoundRect(Color.White.copy(alpha = 0.34f), cornerRadius = radius)
            drawRoundRect(accent, size = size.copy(width = size.width * fraction), cornerRadius = radius)
        }
        Text(formatTime(durationMs), color = chrome.text, style = MaterialTheme.typography.labelMedium)
    }
}

/**
 * The pad. One gesture at a time, locked to the axis it first moved along:
 * across the middle it scrubs and seeks once on lift; up or down an edge
 * strip it sets a level; a tap plays or pauses. A gesture that is cancelled
 * (a second finger, the pad leaving) seeks nowhere. With touch exploration on
 * the pad takes no gestures and is driven through its accessibility actions.
 */
@Composable
internal fun TouchPad(
    positionMs: Long,
    durationMs: Long,
    pendingMs: Long?,
    isPlaying: Boolean,
    onScrub: (Long) -> Unit,
    onScrubEnd: () -> Unit,
    onScrubCancel: () -> Unit,
    onPlayPause: () -> Unit,
    onSeekBack: () -> Unit,
    onSeekForward: () -> Unit,
    brightness: WindowBrightness,
    focusModifier: Modifier,
    modifier: Modifier = Modifier,
) {
    val chrome = VideoChrome
    val context = LocalContext.current
    val volume = remember(context) { MediaVolume(context) }
    var light by remember(brightness) { mutableFloatStateOf(brightness.level()) }
    var sound by remember(volume) { mutableFloatStateOf(volume.level()) }
    val gestures = !touchExplorationOn()
    val now by rememberUpdatedState(pendingMs ?: positionMs)
    val duration by rememberUpdatedState(durationMs)
    val scrub by rememberUpdatedState(onScrub)
    val commit by rememberUpdatedState(onScrubEnd)
    val cancel by rememberUpdatedState(onScrubCancel)
    val toggle by rememberUpdatedState(onPlayPause)
    val shape = RoundedCornerShape(PadCorner)
    val labelStyle = MaterialTheme.typography.labelMedium
    val measurer = rememberTextMeasurer()
    val labelWidth = with(LocalDensity.current) {
        StripWords.maxOf { measurer.measure(it, labelStyle, softWrap = false).size.width }.toDp()
    } + StripLabelPadding * 2
    BoxWithConstraints(modifier) {
    val stripWidth = padStripWidth(maxWidth, labelWidth)
    val labelled = labelWidth <= stripWidth
    Box(
        Modifier.fillMaxSize()
            .clip(shape)
            .background(chrome.surface)
            .border(1.dp, chrome.outline, shape)
            // The strips run along the screen's edges, where Back's swipe starts.
            .systemGestureExclusion()
            .pointerInput(gestures, stripWidth) {
                if (!gestures) return@pointerInput
                val strip = stripWidth.toPx()
                awaitEachGesture {
                    val down = awaitFirstDown()
                    val zone = padZone(down.position.x, size.width.toFloat(), strip)
                    val slop = viewConfiguration.touchSlop
                    var moved = Offset.Zero
                    var horizontal: Boolean? = null
                    var scrubFrom = 0L
                    var levelFrom = 0f
                    var scrubbing = false
                    var finished = false
                    try {
                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == down.id }
                            if (change == null || event.changes.size > 1 || change.isConsumed) break
                            if (!change.pressed) {
                                change.consume()
                                if (horizontal == null) toggle()
                                if (scrubbing) commit()
                                finished = true
                                break
                            }
                            moved += change.positionChange()
                            if (horizontal == null && moved.getDistance() > slop) {
                                horizontal = padHorizontal(moved.x, moved.y)
                                if (horizontal == true) {
                                    scrubFrom = now
                                    scrubbing = duration > 0L
                                } else {
                                    if (zone == PadZone.Middle) {
                                        finished = true
                                        break
                                    }
                                    levelFrom = if (zone == PadZone.Brightness) light else sound
                                }
                            }
                            when (horizontal) {
                                true -> if (scrubbing) scrub(padScrubMs(scrubFrom, moved.x, size.width.toFloat(), duration))
                                false -> {
                                    val level = padLevel(levelFrom, moved.y, size.height.toFloat())
                                    if (zone == PadZone.Brightness) { light = level; brightness.set(level) } else { sound = level; volume.set(level) }
                                }
                                null -> Unit
                            }
                            if (horizontal != null) change.consume()
                        }
                    } catch (cancelled: CancellationException) {
                        if (scrubbing && !finished) cancel()
                        throw cancelled
                    }
                    if (scrubbing && !finished) cancel()
                }
            },
    ) {
        PadStrip(Icons.Filled.BrightnessMedium, "Brightness", light, stripWidth, labelled, Modifier.align(Alignment.CenterStart)) {
            light = it
            brightness.set(it)
        }
        Box(
            Modifier.fillMaxSize().padding(horizontal = stripWidth)
                .then(focusModifier)
                .semantics {
                    contentDescription = "Touchpad"
                    stateDescription = if (isPlaying) "Playing" else "Paused"
                    onClick(if (isPlaying) "Pause" else "Play") { toggle(); true }
                    customActions = listOf(
                        CustomAccessibilityAction("Back 10 seconds") { onSeekBack(); true },
                        CustomAccessibilityAction("Forward 10 seconds") { onSeekForward(); true },
                    )
                }
                .playerPadSelect { toggle() }
                .tvFocusRing(shape, focusedScale = 1f)
                .focusable(),
            contentAlignment = Alignment.Center,
        ) {
            FittedText(
                "Swipe to move through the film. Tap to ${if (isPlaying) "pause" else "play"}.",
                chrome.muted, MaterialTheme.typography.bodyMedium, maxLines = 3,
                Modifier.padding(horizontal = 8.dp).clearAndSetSemantics {},
            )
        }
        PadStrip(Icons.Filled.VolumeUp, "Volume", sound, stripWidth, labelled, Modifier.align(Alignment.CenterEnd)) {
            sound = it
            volume.set(it)
        }
    }
    }
}

private val StripLabelPadding = 4.dp

/** An edge strip: its icon, its level and, when it fits whole, its word; a slider to a screen reader. */
@Composable
private fun PadStrip(icon: ImageVector, word: String, level: Float, width: Dp, labelled: Boolean, modifier: Modifier, onSet: (Float) -> Unit) {
    val chrome = VideoChrome
    val accent = chrome.accent
    Column(
        modifier.width(width).fillMaxHeight().padding(vertical = 12.dp)
            .semantics(mergeDescendants = true) {
                if (!labelled) contentDescription = word
                stateDescription = "${(level * 100).roundToInt()}%"
                progressBarRangeInfo = ProgressBarRangeInfo(level, 0f..1f)
                setProgress(word) { onSet(it.coerceIn(0f, 1f)); true }
            },
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically),
    ) {
        Icon(icon, contentDescription = null, tint = chrome.text)
        Canvas(Modifier.width(6.dp).weight(1f, fill = false).heightIn(max = 120.dp).fillMaxHeight()) {
            val radius = CornerRadius(size.width / 2f)
            drawRoundRect(Color.White.copy(alpha = 0.24f), cornerRadius = radius)
            val filled = size.height * level
            drawRoundRect(accent, topLeft = Offset(0f, size.height - filled), size = size.copy(height = filled), cornerRadius = radius)
        }
        if (labelled) Text(
            word, color = chrome.muted, style = MaterialTheme.typography.labelMedium, textAlign = TextAlign.Center,
            maxLines = 1, modifier = Modifier.padding(horizontal = StripLabelPadding),
        )
    }
}

/** The preview card's width, with a still or without. */
private val CardWidth = 288.dp

/**
 * Over the picture while a seek is pending: the target time, how far it is
 * from where the film is, and the target chapter's title and still when the
 * file has chapters. The picture is the target's own tile where the server has
 * made one, else its chapter's still. Without either (no chapters, a 404,
 * still loading) the card is the same size with the words alone.
 */
@Composable
internal fun ScrubPreviewCard(
    targetMs: Long,
    fromMs: Long,
    chapter: ScrubChapter?,
    modifier: Modifier = Modifier,
    previews: ScrubPreviews? = null,
) {
    val chrome = VideoChrome
    BoxWithConstraints(modifier, contentAlignment = Alignment.Center) {
        val tile = scrubTile(previews, targetMs, DpSize(128.dp, 72.dp))
        val painter = chapter?.thumbUrl?.takeIf { tile == null }?.let { url ->
            coil.compose.rememberAsyncImagePainter(
                coil.request.ImageRequest.Builder(LocalContext.current).data(url).size(320, 180).build(),
            )
        }
        val still = painter?.takeIf { it.state is coil.compose.AsyncImagePainter.State.Success }
        Row(
            Modifier.width(min(CardWidth, maxWidth - 32.dp)).heightIn(min = 96.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(chrome.background)
                .border(1.dp, chrome.outline, RoundedCornerShape(16.dp))
                .padding(12.dp)
                .testTag(ScrubPreviewTag),
            horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            tile?.let { Box(Modifier.size(128.dp, 72.dp).clip(RoundedCornerShape(8.dp)), contentAlignment = Alignment.Center) { it() } }
            still?.let {
                Image(it, contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.size(128.dp, 72.dp).clip(RoundedCornerShape(8.dp)))
            }
            Column(
                Modifier.weight(1f),
                horizontalAlignment = if (still != null || tile != null) Alignment.Start else Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(formatTime(targetMs), color = chrome.text, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold, maxLines = 1)
                Text(signedTime(targetMs - fromMs), color = chrome.muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1)
                chapter?.let {
                    Text(it.title, color = chrome.muted, style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }
}

internal const val ScrubPreviewTag = "player-scrub-preview"
