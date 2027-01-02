package tv.plurx.app.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import tv.plurx.app.data.*

/** Viewer-safe catalogue facts, scoped to the assignment. Never consult the management API here.
 * Absent on older servers and until the C6 receiver projection is available.
 */
internal data class CatalogueLimits(val effective: SharedLimits, val source: SharedLimits?) {
    val combined = source?.restrict(effective) ?: effective
}

internal val LocalCatalogueLimits = staticCompositionLocalOf<Map<SharedLibraryIdentity, CatalogueLimits>> { emptyMap() }

@Composable
internal fun LibraryLimitsHeading(row: CatalogueLimits) {
    val value = row.combined
    val facts = listOfNotNull(
        value.max_height?.let { "Up to " + pixels(it) }, value.max_bitrate_kbps?.let(::rate),
    )
    if (facts.isNotEmpty()) Text(facts.joinToString(" · ") + " on this share", style = MaterialTheme.typography.labelMedium)
}

/** Only advertised catalogue facts. A missing height or unknown HDR fallback is not a rendition. */
internal fun deliveredBadge(height: Int?, range: String?, row: CatalogueLimits?): String? {
    if (height == null || row == null) return null
    val limit = row.combined
    val target = limit.max_height?.takeIf { height > it }
    val hdr = range in setOf("hdr10", "hlg", "dv")
    val from = buildList {
        if (target != null || !hdr) add(pixels(height))
        if (hdr) add(if (range == "dv") "DV" else "HDR")
    }
    val to = buildList {
        target?.let { add(pixels(it)) }
        if (hdr && limit.allow_hdr == false) add("SDR")
        else if (range == "dv" && limit.allow_dolby_vision == false) add("No DV")
    }
    if (to.isEmpty()) return pixels(height)
    val denied = row.source?.let {
        it.when_over_limit == "dont_offer" && (it.max_height?.let { cap -> height > cap } == true ||
            hdr && it.allow_hdr == false || range == "dv" && it.allow_dolby_vision == false)
    } == true
    return from.joinToString(" ") + " → " + if (denied) "Not offered" else to.joinToString(" ")
}
