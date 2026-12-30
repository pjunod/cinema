package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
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

/** The heading band's opacity behind the title and the pill row: solid, so contrast holds over white video. */
internal const val MarqueeHeadingBandAlpha = 1f

/**
 * Marquee player heading (contract §5 and `tv-player`): title, quality pills
 * and the playback-method badge, top-leading on a solid band in the video
 * chrome's dark palette, with the fade to clear only below the content
 * (contract §5: pills never on unscrimmed video; `tv-player`: nothing
 * translucent). It is composed only inside [Controls], so it shows and hides
 * with them, and it holds no new state.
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
    /** The server a shared title comes from: the pills' last. */
    from: String? = null,
) {
    val chrome = VideoChrome
    Column(Modifier.fillMaxWidth()) {
        Column(
            Modifier
                .fillMaxWidth()
                .background(chrome.background.copy(alpha = MarqueeHeadingBandAlpha))
                .padding(horizontal = if (television) 48.dp else if (compact) 12.dp else 28.dp)
                .padding(top = if (television) 27.dp else 12.dp, bottom = 12.dp),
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
            if (mediaFacts.isNotEmpty() || method != null || from != null) {
                FlowRow(
                    Modifier.padding(start = if (television) 0.dp else 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    itemVerticalAlignment = Alignment.CenterVertically,
                ) {
                    mediaFacts.forEach { QualityPill(it, chrome.text) }
                    method?.let { PlaybackMethodBadge(it, reasons, chrome) }
                    from?.let { EncoreFromPill(it) }
                }
            }
        }
        // The fade sits below the content only: no text or pill is ever drawn on it.
        Box(
            Modifier
                .fillMaxWidth()
                .height(28.dp)
                .background(Brush.verticalGradient(listOf(chrome.background.copy(alpha = MarqueeHeadingBandAlpha), Color.Transparent))),
        )
    }
}
