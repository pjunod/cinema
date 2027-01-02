package tv.plurx.app.player

import android.media.AudioFormat
import androidx.compose.runtime.mutableStateMapOf

/** Configuration at the Media3 to AudioTrack boundary. The receiver may
 * perform further processing. Compressed masks describe the carrier. */
internal data class AudioTrackOutput(
    val encoding: Int,
    val sampleRate: Int,
    val channelMask: Int,
    val offload: Boolean,
    val tunneled: Boolean = false,
) {
    fun summary(): String {
        val pcm = when (encoding) {
            AudioFormat.ENCODING_PCM_8BIT -> "PCM 8-bit"
            AudioFormat.ENCODING_PCM_16BIT -> "PCM 16-bit"
            AudioFormat.ENCODING_PCM_24BIT_PACKED -> "PCM 24-bit"
            AudioFormat.ENCODING_PCM_32BIT -> "PCM 32-bit"
            AudioFormat.ENCODING_PCM_FLOAT -> "PCM float"
            else -> null
        }
        val format = pcm ?: when (encoding) {
            AudioFormat.ENCODING_AC3 -> "AC-3"
            AudioFormat.ENCODING_E_AC3 -> "E-AC-3"
            AudioFormat.ENCODING_E_AC3_JOC -> "E-AC-3 JOC"
            AudioFormat.ENCODING_DOLBY_TRUEHD -> "TrueHD"
            AudioFormat.ENCODING_DTS -> "DTS"
            AudioFormat.ENCODING_DTS_HD -> "DTS-HD"
            AudioFormat.ENCODING_IEC61937 -> "IEC 61937"
            AudioFormat.ENCODING_AAC_LC -> "AAC-LC"
            else -> "encoding $encoding"
        }
        return listOfNotNull(
            "AudioTrack $format",
            if (pcm != null && channelMask > AudioFormat.CHANNEL_OUT_DEFAULT) "${channelMask.countOneBits()} ch" else null,
            if (sampleRate > 0) "$sampleRate Hz" else null,
            if (offload) "offloaded" else null,
            if (tunneled) "tunnelled" else null,
        ).joinToString(" · ")
    }
}

/** A prepared player can initialize before promotion. Releases can arrive
 * after replacement, with a fresh config object for the same values. */
internal class AudioTrackOutputs<P : Any> {
    private val current = mutableStateMapOf<P, AudioTrackOutput>()
    private val pending = mutableMapOf<P, MutableMap<AudioTrackOutput, Int>>()

    fun initialized(player: P, output: AudioTrackOutput) {
        val counts = pending.getOrPut(player) { mutableMapOf() }
        counts[output] = counts.getOrDefault(output, 0) + 1
        current[player] = output
    }

    fun released(player: P, output: AudioTrackOutput) {
        val counts = pending[player] ?: return
        val count = counts[output] ?: return
        if (count > 1) {
            counts[output] = count - 1
            return
        }
        counts.remove(output)
        if (counts.isEmpty()) pending.remove(player)
        // A late release is bookkeeping only. Never restore an older track.
        if (current[player] == output) current.remove(player)
    }

    fun forget(player: P) {
        current.remove(player)
        pending.remove(player)
    }

    /** How the player's open track was configured; null while it has none. */
    fun tunneled(player: P): Boolean? = current[player]?.tunneled

    fun summary(player: P, route: String?): String? =
        listOfNotNull(route, current[player]?.summary()).joinToString(" · ").ifEmpty { null }
}
