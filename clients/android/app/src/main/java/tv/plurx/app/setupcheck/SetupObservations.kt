package tv.plurx.app.setupcheck

import android.media.AudioFormat
import tv.plurx.app.data.HdrType
import tv.plurx.app.player.AudioTrackOutput
import java.util.Locale

/** What the player and the platform said while one clip played. Null is something they did not say. */
internal data class ClipSample(
    val videoDecoder: String? = null,
    /** The MIME type the video decoder was opened as, which can differ from the clip's. */
    val videoDecoderMime: String? = null,
    /** `C.COLOR_TRANSFER_*` of the picture the player read. */
    val transfer: Int? = null,
    val firstFrame: Boolean = false,
    val displayMode: DisplayModeFact? = null,
    val hdrTypes: Set<Int> = emptySet(),
    val soundDecoder: String? = null,
    val soundTrack: AudioTrackOutput? = null,
    val soundRoute: String? = null,
)

internal data class DisplayModeFact(val width: Int, val height: Int, val hertz: Float) {
    override fun toString() = "$width × $height at ${hertzLabel(hertz)} Hz"
}

/** "23.976", "59.94", "60": the rate as people write it. */
internal fun hertzLabel(hertz: Float): String =
    String.format(Locale.US, "%.3f", hertz).trimEnd('0').trimEnd('.')

internal fun hdrTypeNames(types: Set<Int>): String = types.sorted().joinToString(", ") {
    when (it) {
        HdrType.DOLBY_VISION -> "Dolby Vision"
        HdrType.HDR10 -> "HDR10"
        HdrType.HLG -> "HLG"
        HdrType.HDR10_PLUS -> "HDR10+"
        else -> "type $it"
    }
}.ifEmpty { "None reported" }

private const val NOT_REPORTED = "This device did not report it."
private const val DOLBY_VISION_MIME = "video/dolby-vision"

/**
 * [sample] in words, for the page to show under the viewer's answer. It states
 * what was reported and what no app can see, and draws no conclusion.
 */
internal fun observations(check: SetupCheck, sample: ClipSample): List<SetupObserved> =
    if (check.sound) soundObservations(sample) else pictureObservations(check, sample)

private fun reported(label: String, value: String?, missing: String = NOT_REPORTED) =
    SetupObserved(label, value, missing.takeIf { value == null })

private fun soundObservations(sample: ClipSample): List<SetupObserved> {
    val encoded = sample.soundTrack?.let { it.encoding !in PCM } == true
    return listOf(
        reported("Sound decoder", if (encoded) "None here: sent encoded, for the TV or receiver to decode" else sample.soundDecoder),
        reported("Sound sent out as", sample.soundTrack?.summary()),
        reported("Sound output", sample.soundRoute, "Android did not name one output."),
        SetupObserved("What each speaker played", null, "No app can see this. Only you can hear it."),
    )
}

private fun pictureObservations(check: SetupCheck, sample: ClipSample): List<SetupObserved> {
    val dolbyVision = check.needs == ClipNeeds.DolbyVision7
    return listOfNotNull(
        reported("Picture decoder", sample.videoDecoder),
        reported("Decoder opened for", sample.videoDecoderMime?.let { if (it.equals(DOLBY_VISION_MIME, ignoreCase = true)) "Dolby Vision" else "The base picture only ($it)" })
            .takeIf { dolbyVision },
        reported("Range of the clip as read", sample.transfer?.let(::transferName)),
        reported("Screen mode during the clip", sample.displayMode?.toString()),
        SetupObserved("HDR the screen says it takes", hdrTypeNames(sample.hdrTypes)),
        SetupObserved("Signal the TV received", null, "No app can see this. Many TVs show it on their info button."),
        SetupObserved("Enhancement layer used", null, "No app can see this, and a Dolby Vision badge does not show it. Only the plus does.")
            .takeIf { dolbyVision },
    )
}

private val PCM = setOf(
    AudioFormat.ENCODING_PCM_8BIT, AudioFormat.ENCODING_PCM_16BIT, AudioFormat.ENCODING_PCM_24BIT_PACKED,
    AudioFormat.ENCODING_PCM_32BIT, AudioFormat.ENCODING_PCM_FLOAT,
)

/** `C.COLOR_TRANSFER_*`, as PlaybackPolicy.kt restates them. */
private fun transferName(transfer: Int): String = when (transfer) {
    3 -> "SDR"
    6 -> "PQ (HDR)"
    7 -> "HLG (HDR)"
    else -> "transfer $transfer"
}
