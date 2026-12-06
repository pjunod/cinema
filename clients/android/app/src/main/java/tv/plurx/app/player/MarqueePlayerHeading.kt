package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import tv.plurx.app.ui.PlaybackMethod
import tv.plurx.app.ui.PlaybackMethodBadge
import tv.plurx.app.ui.QualityPill
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.theme.VideoChrome

/**
 * Marquee player heading (contract §5 and `tv-player`): title, quality pills
 * and the playback-method badge, top-leading on a solid-to-clear scrim in
 * the video chrome's dark palette. It is composed only inside [Controls], so
 * it shows and hides with them, and it holds no new state.
 *
 * TV focus map: unchanged from Standard. Nothing here is focusable on
 * Television (Close keeps `canFocus = false` there, as before); default focus
 * stays on Play/Pause, the scrubber is Up from the transport, and Back runs
 * the existing PlayerInputPolicy (hide controls, then exit).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun MarqueePlayerHeading(
    title: String,
    subtitle: String?,
    mediaFacts: List<MediaFact>,
    method: PlaybackMethod?,
    reasons: List<String>,
    television: Boolean,
    compact: Boolean,
    onClose: () -> Unit,
) {
    val chrome = VideoChrome
    Column(
        Modifier
            .fillMaxWidth()
            .background(Brush.verticalGradient(listOf(chrome.background, chrome.background.copy(alpha = 0.92f), Color.Transparent)))
            .padding(horizontal = if (television) 48.dp else if (compact) 12.dp else 28.dp)
            .padding(top = if (television) 27.dp else 12.dp, bottom = 40.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            TvIconButton(onClick = onClose, modifier = Modifier.focusProperties { canFocus = !television }) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Close", tint = chrome.text)
            }
            Text(
                playerHeading(title, subtitle),
                color = chrome.text,
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.Bold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.widthIn(max = 980.dp),
            )
        }
        if (mediaFacts.isNotEmpty() || method != null) {
            FlowRow(
                Modifier.padding(start = if (television) 0.dp else 8.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                mediaFacts.forEach { QualityPill(it, chrome.text) }
                method?.let { PlaybackMethodBadge(it, reasons, chrome) }
            }
        }
    }
}
