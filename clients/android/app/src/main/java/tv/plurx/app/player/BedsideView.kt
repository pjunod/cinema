package tv.plurx.app.player

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bedtime
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.VideoChrome
import java.util.Date
import java.util.Locale

/*
 * The bedside view (docs/clients/ANDROID-FOLDABLES.md, "Bedside view").
 *
 * A clamshell propped like a tent on its cover screen is a bedside clock that
 * plays something. This is another arrangement of the same player over the
 * same video surface: the picture fills the window under a scrim, a clock and
 * the sleep timer above, the one control that matters below. Nothing here
 * owns playback.
 */

/** The scrim: half dark, darker over the timer's last ten minutes. */
internal fun bedsideScrimAlpha(remainingMs: Long?): Float {
    if (remainingMs == null || remainingMs >= BedsideDimMs) return 0.5f
    return 0.5f + 0.35f * (1f - remainingMs.coerceAtLeast(0).toFloat() / BedsideDimMs)
}

internal const val BedsideDimMs = 10 * 60_000L

/** How long the fixed elements stay in one place before moving a little. */
internal const val BurnInStepMs = 2 * 60_000L

private val BurnInSteps = listOf(0 to 0, 3 to 1, 4 to -2, 1 to -4, -2 to -3, -4 to 0, -3 to 3, 0 to 4)

/** Where the fixed elements sit now, in dp from their place: a slow loop within 4 dp, so an OLED does not keep one pattern. */
internal fun burnInShift(nowMs: Long): Pair<Int, Int> = BurnInSteps[((nowMs / BurnInStepMs) % BurnInSteps.size).toInt()]

/** "29 min left", whole minutes rounded up; under one minute, seconds. */
internal fun timeLeftLabel(positionMs: Long, durationMs: Long): String? {
    if (durationMs <= 0) return null
    val left = (durationMs - positionMs).coerceAtLeast(0)
    return if (left < 60_000) "${left / 1000} s left" else "${(left + 59_999) / 60_000} min left"
}

/** The clock's two parts: "10:42" and "PM" (empty in 24-hour time), and the full date. */
internal data class BedsideClock(val time: String, val marker: String, val date: String)

internal fun bedsideClock(atMs: Long, twentyFourHour: Boolean, locale: Locale): BedsideClock {
    val date = Date(atMs)
    fun format(pattern: String) = java.text.SimpleDateFormat(pattern, locale).format(date)
    return BedsideClock(
        time = format(if (twentyFourHour) "H:mm" else "h:mm"),
        marker = if (twentyFourHour) "" else format("a"),
        date = format(android.text.format.DateFormat.getBestDateTimePattern(locale, "EEEEMMMMd")),
    )
}

/** The clock, read every few seconds while the view is up. */
@Composable
internal fun rememberBedsideClock(): BedsideClock {
    val context = LocalContext.current
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(5_000)
            now = System.currentTimeMillis()
        }
    }
    return bedsideClock(now, android.text.format.DateFormat.is24HourFormat(context), androidx.compose.ui.platform.LocalLocale.current.platformLocale)
}

/**
 * The view itself, drawn over the picture. [insets] keep it clear of a
 * camera; [timerLabel] is the pill's words while a timer runs.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun BedsideView(
    clock: BedsideClock,
    title: String,
    positionMs: Long,
    durationMs: Long,
    isPlaying: Boolean,
    timerLabel: String?,
    remainingMs: Long?,
    shiftAtMs: Long,
    insets: PaddingValues,
    onPlayPause: () -> Unit,
    onTimer: () -> Unit,
    onWatch: () -> Unit,
) {
    BackHandler(onBack = onWatch)
    val chrome = VideoChrome
    val (dx, dy) = burnInShift(shiftAtMs)
    // The clock is a face, not body text: it keeps its size at any text
    // scale, which is already larger than any scaled text around it.
    val clockSize = with(LocalDensity.current) { 72.dp.toSp() }
    val markerSize = with(LocalDensity.current) { 24.dp.toSp() }
    Box(
        Modifier.fillMaxSize()
            .background(Color.Black.copy(alpha = bedsideScrimAlpha(remainingMs)))
            // Taps between the controls reach nothing under the view.
            .pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent().changes.forEach { it.consume() } } },
    ) {
        Column(Modifier.fillMaxSize().padding(insets).padding(16.dp).offset(dx.dp, dy.dp)) {
            FlowRow(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Column(Modifier.semantics(mergeDescendants = true) { heading() }) {
                    Row(verticalAlignment = Alignment.Bottom) {
                        Text(clock.time, color = chrome.text, fontSize = clockSize, lineHeight = clockSize, fontWeight = FontWeight.Light, maxLines = 1)
                        if (clock.marker.isNotEmpty()) {
                            Text(clock.marker, color = chrome.text, fontSize = markerSize, maxLines = 1, modifier = Modifier.padding(start = 6.dp, bottom = 10.dp))
                        }
                    }
                    Text(clock.date, color = chrome.muted, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                TimerPill(timerLabel ?: "Sleep timer", running = timerLabel != null, onClick = onTimer)
            }
            Spacer(Modifier.weight(1f))
            Row(verticalAlignment = Alignment.CenterVertically) {
                TvIconButton(
                    onClick = onPlayPause,
                    modifier = Modifier.size(64.dp).background(MaterialTheme.colorScheme.primary, CircleShape),
                ) {
                    Icon(
                        if (isPlaying) Icons.Filled.Pause else Icons.Filled.PlayArrow,
                        contentDescription = if (isPlaying) "Pause" else "Play",
                        tint = MaterialTheme.colorScheme.onPrimary,
                        modifier = Modifier.size(36.dp),
                    )
                }
                Column(Modifier.weight(1f).padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(title, color = chrome.text, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    ProgressLine(positionMs, durationMs)
                    timeLeftLabel(positionMs, durationMs)?.let {
                        Text(it, color = chrome.muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1)
                    }
                }
                ChromeTextButton("Watch", onWatch)
            }
        }
    }
}

/** A thin line of progress, read as words by a screen reader. */
@Composable
internal fun ProgressLine(positionMs: Long, durationMs: Long, modifier: Modifier = Modifier) {
    val fraction = if (durationMs > 0) (positionMs.toFloat() / durationMs).coerceIn(0f, 1f) else 0f
    val chrome = VideoChrome
    Box(
        modifier.fillMaxWidth().height(4.dp).clip(CircleShape).background(chrome.text.copy(alpha = 0.3f))
            .clearAndSetSemantics { },
    ) {
        Box(Modifier.fillMaxWidth(fraction).height(4.dp).background(MaterialTheme.colorScheme.primary))
    }
}

/** The accent pill that opens the timer's choices. */
@Composable
private fun TimerPill(label: String, running: Boolean, onClick: () -> Unit) {
    val fill = if (running) MaterialTheme.colorScheme.primary else VideoChrome.background
    val ink = if (running) MaterialTheme.colorScheme.onPrimary else VideoChrome.text
    Row(
        Modifier.heightIn(min = 48.dp).clip(CircleShape).tvFocusRing(CircleShape).background(fill)
            .clickable(role = Role.Button, onClickLabel = "Change the sleep timer", onClick = onClick)
            .padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(Icons.Filled.Bedtime, contentDescription = null, tint = ink, modifier = Modifier.size(20.dp))
        Text(label, color = ink, style = MaterialTheme.typography.labelLarge, maxLines = 1)
    }
}

/** A plain labelled control on the video chrome, at least 48 dp. */
@Composable
internal fun ChromeTextButton(label: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    Box(
        modifier.heightIn(min = 48.dp).clip(MaterialTheme.shapes.medium).tvFocusRing(MaterialTheme.shapes.medium)
            .background(VideoChrome.surface)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        // Large text wraps to a second line rather than cutting the words off.
        Text(label, color = VideoChrome.text, style = MaterialTheme.typography.labelLarge, maxLines = 2,
            overflow = TextOverflow.Ellipsis, textAlign = androidx.compose.ui.text.style.TextAlign.Center)
    }
}

/**
 * Offered while the phone stands propped like a tent and the ordinary player
 * shows: the moon and its word, never the icon alone.
 */
@Composable
internal fun BedsideOffer(onClick: () -> Unit, modifier: Modifier = Modifier) {
    Row(
        modifier.heightIn(min = 48.dp).clip(CircleShape).tvFocusRing(CircleShape).background(VideoChrome.background)
            .clickable(role = Role.Button, onClick = onClick)
            .semantics(mergeDescendants = true) { contentDescription = "Bedside view" }
            .padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(Icons.Filled.Bedtime, contentDescription = null, tint = VideoChrome.text, modifier = Modifier.size(20.dp))
        Text("Bedside", color = VideoChrome.text, style = MaterialTheme.typography.labelLarge, maxLines = 1)
    }
}
