package tv.plurx.app.ui

import androidx.compose.foundation.border
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.ui.components.FactState
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.audioStreamLabel
import tv.plurx.app.ui.components.chipText
import tv.plurx.app.ui.components.subtitleStreamLabel
import tv.plurx.app.ui.theme.ViewerColors
import tv.plurx.app.ui.theme.Palette

/*
 * Marquee shared components (contract §5) for Android. Colours are always
 * passed in or read from the theme: the detail page draws on the app
 * surface, the player on its black scrim.
 */

private val PillShape = RoundedCornerShape(6.dp)

/** Quality pill: an outlined chip at secondary text size, one per fact. */
@Composable
internal fun QualityPill(fact: MediaFact, ink: Color) {
    // 0.85 is the weakest fade that keeps every Marquee ground at 4.5:1.
    val alpha = if (fact.state != FactState.Downgraded) 1f else if (Palette.isMarquee) 0.85f else 0.6f
    Text(
        fact.chipText,
        color = ink.copy(alpha = alpha),
        style = MaterialTheme.typography.labelMedium,
        fontWeight = FontWeight.SemiBold,
        maxLines = 1,
        modifier = Modifier
            .border(1.5.dp, ink.copy(alpha = 0.5f * alpha), PillShape)
            .padding(horizontal = 8.dp, vertical = 3.dp)
            .clearAndSetSemantics { contentDescription = fact.accessibilityLabel },
    )
}

/** The three methods the contract names, from the delivery mode the player already holds. */
internal enum class PlaybackMethod(val label: String) { DirectPlay("Direct Play"), DirectStream("Direct Stream"), Transcode("Transcode") }

internal fun playbackMethod(deliveryMode: String): PlaybackMethod? = when (deliveryMode) {
    "direct" -> PlaybackMethod.DirectPlay
    "remux" -> PlaybackMethod.DirectStream
    "transcode" -> PlaybackMethod.Transcode
    else -> null
}

/**
 * The badge's words. Transcode names its reason: the first reason the
 * server's decision gave, when it gave one.
 */
internal fun playbackMethodLabel(method: PlaybackMethod, reasons: List<String>): String =
    if (method == PlaybackMethod.Transcode) {
        reasons.firstOrNull { it.isNotBlank() }?.let { "Transcode · ${it.trim()}" } ?: method.label
    } else method.label

/**
 * Playback-method badge: icon in the status colour, label in the chrome's
 * text colour, on the chrome's raised surface — status is never colour alone.
 */
@Composable
internal fun PlaybackMethodBadge(method: PlaybackMethod, reasons: List<String>, colors: ViewerColors) {
    val (icon, tone) = when (method) {
        PlaybackMethod.DirectPlay -> Icons.Filled.CheckCircle to colors.good
        PlaybackMethod.DirectStream -> Icons.Filled.SwapHoriz to colors.info
        PlaybackMethod.Transcode -> Icons.Filled.Info to colors.info
    }
    val label = playbackMethodLabel(method, reasons)
    Row(
        Modifier
            .background(colors.surfaceHigh, PillShape)
            .padding(horizontal = 8.dp, vertical = 3.dp)
            .clearAndSetSemantics { contentDescription = label },
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, contentDescription = null, tint = tone, modifier = Modifier.size(14.dp))
        Text(
            label,
            color = colors.text,
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
        )
    }
}

/**
 * The detail page's selection line: the audio, subtitle and version that
 * Play would use now — the viewer's pre-play choice where one was made, the
 * server's default otherwise — in the same words the track picker uses.
 */
internal fun marqueeSelectionLine(file: MediaFileDto, tracks: PreplayTracks, versionLabel: String?): String {
    val defaults = file.playback_defaults
    val chosenAudio = tracks.audio ?: defaults?.audio?.selected_index
    val chosenSubtitle = if (tracks.subtitle != null) tracks.subtitle.index else defaults?.subtitle?.selected_index
    val audio = file.audio_streams.find { it.index == chosenAudio }?.let(::audioStreamLabel)
        ?: if (file.audio_streams.isEmpty()) "None" else "Server default"
    val subtitles = file.subtitle_streams.find { it.index == chosenSubtitle }?.let(::subtitleStreamLabel) ?: "Off"
    return listOfNotNull("Audio $audio", "Subtitles $subtitles", versionLabel?.let { "Version $it" }).joinToString("   ·   ")
}
