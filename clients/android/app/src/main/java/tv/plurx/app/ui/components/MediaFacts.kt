package tv.plurx.app.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.AutoAwesome
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material.icons.filled.Movie
import androidx.compose.material.icons.filled.Tv
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.unit.dp
import androidx.compose.ui.text.font.FontWeight
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.AudioTrack
import tv.plurx.app.data.DynamicRange
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.viewerColors
import kotlin.math.min

internal enum class MediaFactKind {
    Resolution, Video, DynamicRange, Audio, Container,

    /** One active Dolby Vision enhancement — `FEL`, `RPU` or `DYN`. */
    Enhancement,

    /** Cinema is mapping the active session to its output luminance target. */
    ToneMapping,
}

/**
 * How a fact relates to what is actually happening right now
 * (MEDIA-BADGES-PLAN.md §2.3). The chip's text always names what the *source*
 * carries; the state says whether the viewer is getting it.
 *
 * The mechanics are deliberately generic — resolution and audio have the same
 * shape of lie to tell (4K source on a 1080p rung, Atmos downmixed to AAC) —
 * but this pass wires only the dynamic-range fact. Everything else keeps
 * emitting [Source].
 */
internal enum class FactState {
    /** No live session to compare against: the detail screens, and pre-play. */
    Source,

    /** The session is delivering and this device is rendering exactly this. */
    Active,

    /** Something weaker is on screen; [MediaFact.activeLabel] names it. */
    Downgraded,
}

internal data class MediaFact(
    val kind: MediaFactKind,
    val label: String,
    val accessibilityLabel: String = label,
    val state: FactState = FactState.Source,
    /** What is really on screen, when [state] is [FactState.Downgraded]. */
    val activeLabel: String? = null,
)

/**
 * Compact media facts using Google's Material icons rather than emoji.
 * [ground] is what the chip sits on: the brand colours are pale for video and
 * dark rooms, and take their deep variants on a light page.
 */
@Composable
internal fun MediaFactChip(fact: MediaFact, ground: Color, modifier: Modifier = Modifier, maxLines: Int = Int.MAX_VALUE) {
    // A downgraded chip keeps its border and dims its content — the same "off"
    // treatment as the web player's `.vbadge.off`, so the row reads at a glance
    // as "these are lit, that one isn't".
    // Marquee marks it with its muted text colour and no wash: a 45 % fade is about 2:1.
    val off = fact.state == FactState.Downgraded
    val lightGround = ground.luminance() > 0.5f
    val marqueeOff = off && Palette.isMarquee
    val color = when {
        marqueeOff -> viewerColors(ThemeId.Marquee, dark = !lightGround).muted
        else -> fact.brandColor(lightGround).copy(alpha = if (off) 0.45f else 1f)
    }
    Row(
        modifier = modifier
            .background(color.copy(alpha = if (marqueeOff) 0f else 0.12f), CircleShape)
            .border(0.5.dp, color.copy(alpha = 0.5f), CircleShape)
            .padding(horizontal = 7.dp, vertical = 3.dp)
            .clearAndSetSemantics { contentDescription = fact.accessibilityLabel },
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        fact.icon?.let { icon ->
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = color,
                modifier = Modifier.size(13.dp),
            )
        }
        Text(
            text = fact.chipText,
            color = color,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.Bold,
            maxLines = maxLines,
        )
    }
}

/** The arrow rides inside the one chip — never a second chip beside it. */
internal val MediaFact.chipText: String
    get() = if (state != FactState.Source && activeLabel != null) "$label → $activeLabel" else label

/**
 * @param delivered `delivered_dynamic_range` from the decision, overridden by
 *   the open session's answer. Null on a server that doesn't send it — the
 *   dynamic-range chip then stays source-only, exactly as before this feature.
 * @param rendered [tv.plurx.app.player.renderedRange]'s verdict for this device.
 * @param deliveredHdr10Plus `delivered_hdr10plus`, overridden the same way.
 *   Decides only whether an `"hdr10"` grade is spelled HDR10 or HDR10+; null
 *   (or a value this client does not know) leaves the chip as it was.
 */
internal fun playerMediaFacts(
    file: MediaFileDto?,
    audio: AudioTrack?,
    delivered: String? = null,
    rendered: String? = null,
    deliveredDolbyVisionProfile: Int? = null,
    effectiveProcessing: tv.plurx.app.data.EffectiveProcessingReport? = null,
    activeGeneration: String? = null,
    enhancement: tv.plurx.app.data.PlaybackEnhancement? = null,
    selectedCodecMime: String? = null,
    toneMapPeakNits: Long? = null,
    toneMapPeakSource: String? = null,
    toneMapped: Boolean? = null,
    deliveredHdr10Plus: String? = null,
): List<MediaFact> = buildList {
    resolutionFact(file)?.let(::add)
    dynamicRangeFact(file, delivered, rendered, deliveredDolbyVisionProfile, effectiveProcessing, activeGeneration, deliveredHdr10Plus)?.let(::add)
    addAll(enhancementFacts(enhancement?.shown(effectiveProcessing, activeGeneration, delivered, rendered, selectedCodecMime)))
    // The session's own word decides: every pipeline that maps HDR to SDR sets
    // it, while only some graphs expose a peak. A server too old to send it
    // is read from the peak it does send.
    val serverMapping = toneMapped ?: ((toneMapPeakNits ?: 0) > 0 &&
        toneMapPeakSource?.lowercase(java.util.Locale.US) in setOf("cll", "mdcv", "default"))
    val effectiveMapping = effectiveProcessing?.takeIf { it.matches(activeGeneration, delivered) }
        ?.appliedOperations?.any { it == "TargetMapping" || it.startsWith("DisplayTargetMapping:") } == true
    if (serverMapping || effectiveMapping) {
        add(MediaFact(MediaFactKind.ToneMapping, "Tone mapping", "Cinema tone mapping active", FactState.Active))
    }

    audio?.let { audioFact(it.codec, it.channels, it.object_audio) }?.let(::add)
}

internal fun detailMediaFacts(file: MediaFileDto): List<MediaFact> = buildList {
    resolutionFact(file)?.let(::add)
    file.video_codec?.takeIf { it.isNotBlank() }?.let {
        val label = videoCodecLabel(it)
        add(MediaFact(MediaFactKind.Video, label, "$label video"))
    }
    dynamicRangeFact(file)?.let(::add)
    if (file.video_codec != null && none { it.kind == MediaFactKind.DynamicRange }) add(MediaFact(MediaFactKind.DynamicRange, "SDR"))
    file.container?.takeIf { it.isNotBlank() }?.let { add(MediaFact(MediaFactKind.Container, it.uppercase())) }
}

/**
 * What Encore calls a title's quality, one fact per pill: resolution, HDR
 * format, audio format, channels (ENCORE-DESIGN-CONTRACT.md §3, "Full facts").
 * The codec, the container and an SDR picture are technical detail and stay
 * with it.
 */
internal fun qualityFacts(file: MediaFileDto): List<MediaFact> = qualityFacts(file, comparing = false)

internal fun qualityFacts(file: MediaFileDto, comparing: Boolean): List<MediaFact> = buildList {
    resolutionFact(file)?.let(::add)
    val sdr = (file.hdr ?: file.hdr_format).equals("sdr", ignoreCase = true) && file.hdr_format?.contains("Dolby", true) != true
    if (sdr && comparing) add(MediaFact(MediaFactKind.DynamicRange, "SDR"))
    else if (!sdr) dynamicRangeFact(file)?.let { add(it.encoreCompact(file)) }
    val stream = preferredAudioStream(file.audio_streams) ?: return@buildList
    audioMark(stream.codec, stream.object_audio)?.let { (mark, spoken) -> add(MediaFact(MediaFactKind.Audio, audioPill(mark), spoken)) }
    channelLabel(stream.channels)?.let { add(MediaFact(MediaFactKind.Audio, it, "$it channels")) }
}

/** Compact the visible halves independently. The accessibility copy still describes delivery. */
internal fun MediaFact.encoreCompact(file: MediaFileDto? = null): MediaFact {
    if (kind != MediaFactKind.DynamicRange || !label.startsWith("Dolby Vision")) return this
    fun mark(text: String): String = text.replace("Dolby Vision P", "DVP").replace("Dolby Vision", "DV")
    val source = mark(label)
    val subtype = if (source == "DVP8") {
        if (file?.dv_bl_compat_id == 1) ".1"
        else Regex("""(?i)profile\s*8(\.\d+)""").find(file?.hdr_format ?: accessibilityLabel)?.groupValues?.get(1).orEmpty()
    } else ""
    val compact = source + subtype
    val spoken = when (compact) {
        "DVP7", "DVP8.1" -> "Dolby Vision Profile " + compact.removePrefix("DVP") + " (HDR10-compatible)"
        else -> null
    }
    return copy(
        label = compact, activeLabel = activeLabel?.let(::mark),
        accessibilityLabel = if (spoken != null) accessibilityLabel.replaceFirst(Regex("""^Dolby Vision Profile \d+(?:\.\d+)?"""), spoken) else accessibilityLabel,
    )
}

/** An [audioMark] as a pill names it. */
internal fun audioPill(mark: String): String = when (mark) { "ATMOS" -> "Atmos"; "TRUEHD" -> "TrueHD"; else -> mark }

/**
 * One compact pill per active enhancement, right after the dynamic-range
 * chip. Inactive enhancements get nothing here — their reasons live only in
 * the info panel's "Enhancement" row ([enhancementLines]).
 */
internal fun enhancementFacts(enhancement: tv.plurx.app.data.PlaybackEnhancement?): List<MediaFact> =
    enhancement?.active.orEmpty().map { badge ->
        MediaFact(MediaFactKind.Enhancement, badge.name, enhancementSpokenName(badge), FactState.Active)
    }

/**
 * The info panel's "Enhancement" row value, the same copy web and Apple show:
 * the active badges joined by " · " ("FEL · RPU"), "None active" when the
 * enhancement applies but nothing is active, or null when there is no
 * enhancement to show (no row).
 */
internal fun enhancementSummary(enhancement: tv.plurx.app.data.PlaybackEnhancement?): String? =
    enhancement?.let { shown ->
        if (shown.active.isEmpty()) "None active" else shown.active.joinToString(" · ") { it.name }
    }

/** The info panel's "Enhancement" row detail lines: one per server detail, or null. */
internal fun enhancementLines(enhancement: tv.plurx.app.data.PlaybackEnhancement?): List<String>? =
    enhancement?.details?.map { it.text }?.takeIf { it.isNotEmpty() }

/** One Playback info row of server-written text: [value] and its sub-row [note] lines. */
internal data class DvInfoRow(val value: String, val note: String)

internal data class DvInfoRows(val metadata: DvInfoRow? = null, val target: DvInfoRow? = null)

/** Sub-row labels, in order; PlaybackInfoContractTest verifies them against the shared contract. */
internal val DvMetadataSubRowLabels = listOf("In the file", "Applied by Cinema", "Left for the display")
internal val DisplayTargetSubRowLabels = listOf("Reported peak", "Mapped for", "Title peak")

/** Non-blank, at most 512 characters, no control characters. */
internal fun dvRowText(text: String?): String? = text?.takeIf { value ->
    value.isNotBlank() && value.length <= 512 &&
        value.none { it.code <= 0x1F || it.code in 0x7F..0x9F }
}

private fun dvInfoRow(labels: List<String>, texts: List<String?>, value: String?): DvInfoRow? {
    if (texts.any { dvRowText(it) == null }) return null
    return DvInfoRow(value ?: return null, labels.zip(texts).joinToString("\n") { (label, text) -> "$label: $text" })
}

internal val Hdr10PlusSubRowLabels = listOf("Delivered", "For the display")

/** The HDR10+ metadata row: the delivered text, with both sub-rows as its note. */
internal fun hdr10plusInfoRow(texts: tv.plurx.app.data.Hdr10PlusTexts?): DvInfoRow? = texts?.let {
    dvInfoRow(Hdr10PlusSubRowLabels, listOf(it.delivered, it.forDisplay), dvRowText(it.delivered))
}

/**
 * The Dolby Vision metadata and display target rows. A processed delivery's come
 * only from its current, generation-matching report; any other delivery's
 * metadata rides the enhancement and it has no display target.
 */
internal fun dvInfoRows(
    enhancement: tv.plurx.app.data.PlaybackEnhancement?,
    report: tv.plurx.app.data.EffectiveProcessingReport?,
    activeGeneration: String?,
    delivered: String?,
): DvInfoRows {
    enhancement ?: return DvInfoRows()
    val current = report?.takeIf { it.matches(activeGeneration, delivered) }
    val metadata = if (enhancement.requiresEffectiveProcessing) current?.dvMetadata else enhancement.dvMetadata
    val target = current?.displayTarget.takeIf { enhancement.requiresEffectiveProcessing }
    return DvInfoRows(
        metadata = metadata?.let {
            dvInfoRow(DvMetadataSubRowLabels, listOf(it.inFile, it.applied, it.leftForDisplay), dvRowText(it.applied))
        },
        target = target?.let {
            dvInfoRow(DisplayTargetSubRowLabels, listOf(it.reportedPeak, it.mappedFor, it.titlePeak), dvRowText(it.mappedFor))
        },
    )
}

private fun enhancementSpokenName(badge: tv.plurx.app.data.EnhancementBadge): String = when (badge) {
    tv.plurx.app.data.EnhancementBadge.FEL -> "Dolby Vision full enhancement layer active"
    tv.plurx.app.data.EnhancementBadge.RPU -> "Dolby Vision RPU reshaping active"
    tv.plurx.app.data.EnhancementBadge.DYN -> "Dolby Vision dynamic metadata active"
}

private val MediaFact.icon: ImageVector?
    get() = when (kind) {
        MediaFactKind.Resolution -> Icons.Filled.Tv
        MediaFactKind.Video -> Icons.Filled.Movie
        MediaFactKind.DynamicRange -> Icons.Filled.AutoAwesome
        MediaFactKind.Container -> Icons.Filled.Movie
        MediaFactKind.Audio -> Icons.Filled.GraphicEq
        MediaFactKind.Enhancement, MediaFactKind.ToneMapping -> null
    }

/** Each kind's colour; on a light ground the same hue deep enough to read (4.5:1). */
private fun MediaFact.brandColor(lightGround: Boolean): Color = when (kind) {
        MediaFactKind.Resolution -> if (lightGround) Color(0xFF1A55AB) else Color(0xFF66A8FF)
        MediaFactKind.Video -> if (lightGround) Color(0xFF4F5869) else Color(0xFFABB6CA)
        MediaFactKind.DynamicRange -> if (label.startsWith("Dolby Vision")) {
            if (lightGround) Color(0xFF7A5300) else Color(0xFFE7B94D)
        } else {
            if (lightGround) Color(0xFF0A625A) else Color(0xFF62CBBE)
        }
        MediaFactKind.Container -> if (lightGround) Color(0xFF4F5869) else Color(0xFFABB6CA)
        MediaFactKind.Audio -> if (lightGround) Color(0xFF3B47B8) else Color(0xFFA9B5FF)
        // The single active accent: every enhancement pill is the same teal.
        MediaFactKind.Enhancement, MediaFactKind.ToneMapping -> if (lightGround) Color(0xFF0A625A) else Color(0xFF62CBBE)
    }

private fun resolutionFact(file: MediaFileDto?): MediaFact? {
    val label = resolutionLabel(file?.width, file?.height) ?: return null
    return MediaFact(MediaFactKind.Resolution, label)
}

/** A lightweight resolution badge for an item before its full media file is loaded. */
internal fun itemResolutionFact(height: Long?): MediaFact? {
    val label = resolutionLabel(null, height) ?: return null
    return MediaFact(MediaFactKind.Resolution, label)
}

/**
 * What every badge, pill and line calls a picture's size: "4K", "1080p".
 * Uses both edges so 1080×1920 stays 1080p and cropped 3840-wide video stays 4K.
 */
internal fun resolutionLabel(width: Long?, height: Long?): String? {
    val w = width?.takeIf { it > 0 }
    val h = height?.takeIf { it > 0 }
    val shortEdge = when {
        w != null && h != null -> min(w, h)
        h != null -> h
        else -> w
    } ?: return null
    val longEdge = if (w != null && h != null) maxOf(w, h) else shortEdge
    return when {
        longEdge >= 3_200 || shortEdge >= 1_700 -> "4K"
        longEdge >= 2_300 || shortEdge >= 1_300 -> "1440p"
        longEdge >= 1_600 || shortEdge >= 900 -> "1080p"
        longEdge >= 1_100 || shortEdge >= 650 -> "720p"
        longEdge >= 700 || shortEdge >= 400 -> "480p"
        else -> "${shortEdge}p"
    }
}

/**
 * The one chip that answers two questions at once: what the file carries, and
 * what this playback is actually putting on screen. `delivered == null` (no
 * session, or a server that predates the field) keeps the old source-only chip.
 */
private fun dynamicRangeFact(
    file: MediaFileDto?,
    delivered: String? = null,
    rendered: String? = null,
    deliveredDolbyVisionProfile: Int? = null,
    effectiveProcessing: tv.plurx.app.data.EffectiveProcessingReport? = null,
    activeGeneration: String? = null,
    deliveredHdr10Plus: String? = null,
): MediaFact? {
    val value = file?.hdr_format ?: file?.hdr ?: return null
    val plusAttribute = tv.plurx.app.data.Hdr10PlusDelivery.normalized(deliveredHdr10Plus)
    val source = sourceDynamicRange(file) ?: return null
    val (label, spoken) = if (source == DynamicRange.DOLBY_VISION) {
        val profile = sourceDolbyVisionProfile(file)
        (profile?.let { "Dolby Vision P$it" } ?: "Dolby Vision") to
            (profile?.let { "Dolby Vision Profile $it" } ?: "Dolby Vision")
    } else {
        (if (value.equals("HDR10+", ignoreCase = true)) "HDR10+" else dynamicRangeLabel(source)) to value
    }
    if (delivered == null) return MediaFact(MediaFactKind.DynamicRange, label, spoken)

    val onScreen = rendered ?: delivered
    if (effectiveProcessing?.matches(activeGeneration, delivered) == true && onScreen == delivered) {
        return MediaFact(MediaFactKind.DynamicRange,
            if (source == delivered) effectiveProcessing.mark else label, effectiveProcessing.detail,
            if (source == DynamicRange.HDR10) FactState.Active else FactState.Downgraded,
            if (source == delivered) null else effectiveProcessing.mark)
    }
    // HDR10 and HDR10+ share the grade `"hdr10"`, so the grade alone cannot say
    // a re-encode dropped the metadata. Only when the server answered
    // `delivered_hdr10plus` does the comparison look closer: an HDR10+ source
    // is then HDR10+ and the screen is HDR10+ only when the metadata is on the
    // wire. Without the answer both sides stay plain grades, as before.
    val sourceGrade = if (plusAttribute != null && source == DynamicRange.HDR10 &&
        value.equals("HDR10+", ignoreCase = true)) tv.plurx.app.data.Hdr10PlusDelivery.HDR10_PLUS else source
    val onScreenGrade = tv.plurx.app.data.Hdr10PlusDelivery.grade(onScreen, plusAttribute)
    if (onScreenGrade == sourceGrade) {
        // Same grade — but possibly not the same profile. A Profile 7 disc
        // remux reaching a device that takes 8 is converted on the fly: every
        // picture byte is copied and only the per-frame metadata is rewritten,
        // so the grade really is unchanged and what is on screen really is
        // Dolby Vision.
        //
        // NEITHER HALF DIMS, and that is the whole reason this is its own
        // state rather than a spelling of the downgrade below. A dimmed source
        // half means "this capability is unavailable"; here it is *active*.
        // Dimming it would say the opposite of what happened.
        val converted = convertedDolbyVisionMark(file, source, deliveredDolbyVisionProfile)
        if (converted != null) {
            return MediaFact(
                kind = MediaFactKind.DynamicRange,
                label = label,
                accessibilityLabel = "$spoken, playing as Dolby Vision Profile $deliveredDolbyVisionProfile",
                state = FactState.Active,
                activeLabel = converted,
            )
        }
        return MediaFact(MediaFactKind.DynamicRange, label, spoken, FactState.Active)
    }
    val arrow = dynamicRangeLabel(onScreenGrade)
    return MediaFact(
        kind = MediaFactKind.DynamicRange,
        label = label,
        accessibilityLabel = "$spoken, playing as $arrow",
        state = FactState.Downgraded,
        activeLabel = arrow,
    )
}

/**
 * The arrow half for a Dolby Vision title whose profile changed on the way to
 * this device — `"Dolby Vision P8"` — or null when nothing changed.
 *
 * Null on every one of: a non-Dolby-Vision source, a server that sent no
 * profile (absent means "no answer", not "not Dolby Vision"), a library row
 * scanned before the profile columns existed so the source profile is
 * unreadable, and a delivery whose profile matches the disk's. The last is the
 * preserved case: a device that genuinely decodes dual-layer gets the stream
 * untouched and there is nothing to announce.
 *
 * Both halves name Dolby Vision and its profile, just as the other clients
 * retain the profile in their source and delivered badges.
 */
private fun convertedDolbyVisionMark(
    file: MediaFileDto?,
    source: String,
    deliveredProfile: Int?,
): String? {
    if (source != DynamicRange.DOLBY_VISION) return null
    val delivered = deliveredProfile ?: return null
    val onDisk = sourceDolbyVisionProfile(file) ?: return null
    if (onDisk == delivered) return null
    return "Dolby Vision P$delivered"
}

/**
 * The profile the file itself carries: the column first, the prose second.
 *
 * The same order and the same fallback as the web chip's
 * `sourceDolbyVisionProfile`, deliberately. The number labels the source and
 * decides whether the delivered profile differs from the disk's. So if the
 * two clients read it differently, the same file shows an arrow on one and
 * not the other, which is a worse answer than either rule alone.
 *
 * A row scanned before the profile columns existed carries the bare string
 * "Dolby Vision" with no number in it, and then there is no answer and no
 * arrow — the badge stays exactly what it was before this feature.
 */
internal fun sourceDolbyVisionProfile(file: MediaFileDto?): Int? {
    file?.dv_profile?.let { return it }
    val match = Regex("""profile\s*(\d+)""", RegexOption.IGNORE_CASE)
        .find(file?.hdr_format.orEmpty())
    return match?.groupValues?.get(1)?.toIntOrNull()
}

/**
 * The source's grade in the server's own vocabulary, so it compares against
 * `delivered_dynamic_range` with string equality. `hdr_format` is the rich
 * label ("Dolby Vision · Profile 7 (HDR10-compatible)", "HDR10+"), `hdr` the
 * coarse one; a DV format string mentions HLG/HDR10 compatibility of its *base*
 * layer, so Dolby Vision has to be decided first.
 */
internal fun sourceDynamicRange(file: MediaFileDto?): String? {
    val hdr = file?.hdr?.takeIf { it.isNotBlank() }
    val format = file?.hdr_format?.takeIf { it.isNotBlank() }
    if (hdr == null && format == null) return null
    return when {
        hdr.equals(DynamicRange.DOLBY_VISION, ignoreCase = true) -> DynamicRange.DOLBY_VISION
        format?.contains("dolby", ignoreCase = true) == true -> DynamicRange.DOLBY_VISION
        hdr.equals(DynamicRange.HLG, ignoreCase = true) -> DynamicRange.HLG
        hdr == null && format?.contains("hlg", ignoreCase = true) == true -> DynamicRange.HLG
        hdr.equals(DynamicRange.SDR, ignoreCase = true) -> null
        else -> DynamicRange.HDR10
    }
}

/** How the arrow suffix and the info panel spell a grade. */
internal fun dynamicRangeLabel(range: String?): String = when (range) {
    DynamicRange.DOLBY_VISION -> "Dolby Vision"
    DynamicRange.HDR10 -> "HDR10"
    // Not a wire grade (that is `"hdr10"` plus `delivered_hdr10plus`); the
    // spelling a caller composes, and what a raw value renders as if one leaks.
    tv.plurx.app.data.Hdr10PlusDelivery.HDR10_PLUS -> "HDR10+"
    DynamicRange.HLG -> "HLG"
    DynamicRange.SDR -> "SDR"
    else -> range?.replace('_', ' ')?.uppercase().orEmpty().ifBlank { "Unknown" }
}

private fun preferredAudioFact(streams: List<AudioStream>): MediaFact? =
    preferredAudioStream(streams)?.let { audioFact(it.codec, it.channels, it.object_audio) }

private fun preferredAudioStream(streams: List<AudioStream>): AudioStream? =
    streams.firstOrNull { objectAudioMark(it.object_audio) != null }
        ?: streams.firstOrNull { it.default }
        ?: streams.firstOrNull()

/** Object audio by the server's probe fact (API.md, `object_audio`); a track's title is only what someone typed. */
internal fun objectAudioMark(objectAudio: String?): Pair<String, String>? = when (objectAudio) {
    "truehd_atmos", "eac3_joc" -> "ATMOS" to "Dolby Atmos"
    "dts_x" -> "DTS:X" to "DTS:X"
    else -> null
}

/** An audio format's short mark and how it is said aloud. */
internal fun audioMark(codec: String?, objectAudio: String?): Pair<String, String>? {
    objectAudioMark(objectAudio)?.let { return it }
    val normalized = codec?.lowercase().orEmpty()
    return when {
        normalized in setOf("eac3", "e-ac-3") -> "DD+" to "Dolby Digital Plus"
        normalized in setOf("ac3", "ac-3") -> "DD" to "Dolby Digital"
        normalized == "truehd" -> "TRUEHD" to "Dolby TrueHD"
        normalized in setOf("dts", "dca") -> "DTS" to "DTS"
        normalized == "aac" -> "AAC" to "AAC"
        normalized == "flac" -> "FLAC" to "FLAC"
        normalized == "opus" -> "OPUS" to "Opus"
        normalized.isNotBlank() -> normalized.uppercase() to normalized.uppercase()
        else -> null
    }
}

private fun audioFact(codec: String?, channels: Int?, objectAudio: String?): MediaFact? {
    val (mark, spoken) = audioMark(codec, objectAudio) ?: return null
    val channelMark = channelLabel(channels)
    val label = listOfNotNull(mark, channelMark).joinToString(" ")
    val accessibility = listOfNotNull(spoken, channelMark).joinToString(" ")
    return MediaFact(MediaFactKind.Audio, label, accessibility)
}

private fun channelLabel(channels: Int?): String? = when (channels) {
    8 -> "7.1"
    7 -> "6.1"
    6 -> "5.1"
    2 -> "2.0"
    1 -> "Mono"
    null -> null
    else -> "${channels}ch"
}

private fun videoCodecLabel(codec: String): String = when (codec.lowercase()) {
    "hevc", "h265" -> "HEVC"
    "h264", "avc1" -> "H.264"
    "av1" -> "AV1"
    "vp9" -> "VP9"
    "vc1" -> "VC-1"
    "mpeg2video" -> "MPEG-2"
    else -> codec.uppercase()
}
