package tv.plurx.app.player

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Forward10
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Replay10
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import tv.plurx.app.ui.components.NetworkImage
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.components.formatTime
import tv.plurx.app.ui.theme.VideoChrome
import tv.plurx.app.ui.theme.Palette

/*
 * Listening with the picture off (docs/clients/ANDROID-FOLDABLES.md, "Close
 * it and keep listening"). Drawn over the player's own surface, which stays
 * composed under it, so Watch brings the picture back at once: nothing is
 * recreated and nothing is reopened.
 */

/** Below this height the artwork and its details sit side by side, as on a cover screen. */
internal val ListeningColumnMinHeight = 560.dp

internal fun listeningSideBySide(height: Dp): Boolean = height < ListeningColumnMinHeight

@Composable
internal fun ListeningView(
    output: OutputKind,
    artwork: String?,
    title: String,
    series: String?,
    positionMs: Long,
    durationMs: Long,
    isPlaying: Boolean,
    timerLabel: String?,
    sideBySide: Boolean,
    insets: PaddingValues,
    onBack10: () -> Unit,
    onPlayPause: () -> Unit,
    onForward10: () -> Unit,
    onWatch: () -> Unit,
    onTimer: () -> Unit,
) {
    BackHandler(onBack = onWatch)
    val chrome = VideoChrome
    Box(
        Modifier.fillMaxSize().background(chrome.background)
            .pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent().changes.forEach { it.consume() } } },
        contentAlignment = Alignment.Center,
    ) {
        val line: @Composable () -> Unit = {
            Text(
                "Picture off. Sound continues ${outputPhrase(output)}.",
                color = chrome.muted,
                style = MaterialTheme.typography.bodyMedium,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
        val details: @Composable ColumnScope.() -> Unit = {
            Text(title, color = chrome.text, style = MaterialTheme.typography.titleMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            series?.let { Text(it, color = chrome.muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis) }
            Spacer(Modifier.height(4.dp))
            ProgressLine(positionMs, durationMs)
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                Text(formatTime(positionMs), color = chrome.muted, style = MaterialTheme.typography.labelMedium, maxLines = 1)
                if (durationMs > 0) Text(formatTime(durationMs), color = chrome.muted, style = MaterialTheme.typography.labelMedium, maxLines = 1)
            }
        }
        val actions: @Composable () -> Unit = {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                ChromeTextButton("Watch on this screen", onWatch, Modifier.weight(1f))
                ChromeTextButton(timerLabel ?: "Sleep timer", onTimer, Modifier.weight(1f))
            }
        }
        if (sideBySide) {
            Column(Modifier.fillMaxSize().padding(insets).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                line()
                Row(Modifier.weight(1f, fill = false).heightIn(max = 150.dp), horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    NetworkImage(artwork, Modifier.fillMaxHeight().aspectRatio(2f / 3f, matchHeightConstraintsFirst = true).clip(MaterialTheme.shapes.small))
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) { details() }
                }
                ListenTransport(isPlaying, onBack10, onPlayPause, onForward10)
                actions()
            }
        } else {
            Column(
                Modifier.fillMaxHeight().widthIn(max = 480.dp).verticalScroll(rememberScrollState()).padding(insets).padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
            ) {
                line()
                NetworkImage(artwork, Modifier.height(240.dp).aspectRatio(2f / 3f).clip(MaterialTheme.shapes.small))
                Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) { details() }
                ListenTransport(isPlaying, onBack10, onPlayPause, onForward10)
                actions()
            }
        }
    }
}

/** Back 10, the accent play or pause, forward 10. */
@Composable
private fun ListenTransport(isPlaying: Boolean, onBack10: () -> Unit, onPlayPause: () -> Unit, onForward10: () -> Unit) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(24.dp, Alignment.CenterHorizontally), verticalAlignment = Alignment.CenterVertically) {
        TvIconButton(onClick = onBack10, modifier = Modifier.size(48.dp)) {
            Icon(Icons.Filled.Replay10, contentDescription = "Back 10 seconds", tint = VideoChrome.text)
        }
        TvIconButton(onClick = onPlayPause, modifier = Modifier.size(72.dp).clip(CircleShape).background(Palette.accentFill, CircleShape)) {
            Icon(
                if (isPlaying) Icons.Filled.Pause else Icons.Filled.PlayArrow,
                contentDescription = if (isPlaying) "Pause" else "Play",
                tint = Palette.onAccent,
                modifier = Modifier.size(40.dp),
            )
        }
        TvIconButton(onClick = onForward10, modifier = Modifier.size(48.dp)) {
            Icon(Icons.Filled.Forward10, contentDescription = "Forward 10 seconds", tint = VideoChrome.text)
        }
    }
}
