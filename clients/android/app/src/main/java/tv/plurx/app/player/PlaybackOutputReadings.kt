package tv.plurx.app.player

import android.view.Display
import java.util.Locale

/*
 * Playback info's words for what the device reports about its output path.
 * Each is null when nothing was observed, so no row is drawn.
 */

/** "c2.vendor.hevc.decoder · Hardware · hvc1…"; the kind needs a named decoder. */
internal fun decoderReading(name: String?, hardwareAccelerated: Boolean?, codec: String?): String? =
    listOfNotNull(
        name,
        hardwareAccelerated?.takeIf { name != null }?.let { if (it) "Hardware" else "Software" },
        codec,
    ).joinToString(" · ").ifEmpty { null }

/** "3840×2160 · 23.976 Hz", the display mode's own pixels and rate. */
internal fun displayOutputLabel(width: Int, height: Int, refreshHz: Float): String? {
    if (width <= 0 || height <= 0 || !(refreshHz > 0f)) return null
    val rate = String.format(Locale.US, "%.3f", refreshHz).trimEnd('0').trimEnd('.')
    return "$width×$height · $rate Hz"
}

private val HDR_TYPE_NAMES = listOf(
    Display.HdrCapabilities.HDR_TYPE_DOLBY_VISION to "Dolby Vision",
    Display.HdrCapabilities.HDR_TYPE_HDR10 to "HDR10",
    Display.HdrCapabilities.HDR_TYPE_HDR10_PLUS to "HDR10+",
    Display.HdrCapabilities.HDR_TYPE_HLG to "HLG",
)

/** The reported `Display.HdrCapabilities` types; an empty set may mean unreadable, so it says nothing. */
internal fun displayHdrLabel(types: Set<Int>): String? =
    HDR_TYPE_NAMES.filter { it.first in types }.joinToString(" · ") { it.second }.ifEmpty { null }
