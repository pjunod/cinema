package tv.plurx.app.data

/** One sound output as a refusal is remembered for it: the device types in use and the bitstreams they advertise. */
internal data class SoundOutputKey(val deviceTypes: Set<Int>, val encodings: Set<Int>)

/**
 * Bitstream formats an output advertised and then would not play.
 *
 * What an output advertises and what it opens are different facts, and only
 * the second is an observation. While a refusal stands the format is not
 * claimed at all, not even as decodable: Media3 picks passthrough whenever
 * the output advertises it, so any copy of the format would be sent the same
 * way and fail the same way. The server then converts that sound and leaves
 * the picture as it was.
 *
 * It is for this output only. An output that starts advertising something else
 * (another receiver, another input mode) is asked again; one that drops off
 * HDMI and returns unchanged is not, or a display mode switch would make the
 * same failure repeat.
 *
 * It lasts [STANDS_MS]. A failure cannot say whether the output never plays
 * the format or was busy for a moment (an AM9 Pro refused E-AC-3 once and
 * played it before and after), so the format is tried again later. Only
 * planning a title ([forgetOld]) ends a refusal: a claim that changed by the
 * clock would reopen a film that is playing.
 */
internal class PassthroughRefusals(private val nowMs: () -> Long = { System.nanoTime() / 1_000_000 }) {
    private var output: SoundOutputKey? = null
    private val refusedAt = mutableMapOf<String, Long>()

    /** Records that [output] would not play [codec]. False while an earlier refusal stands. */
    @Synchronized
    fun refuse(output: SoundOutputKey, codec: String): Boolean {
        if (this.output != output) refusedAt.clear()
        this.output = output
        if (codec in standing(output)) return false
        refusedAt[codec] = nowMs()
        return true
    }

    /** The formats [output] refused that are not claimed now. */
    @Synchronized
    fun standing(output: SoundOutputKey): Set<String> =
        if (this.output != output) emptySet() else refusedAt.keys.toSet()

    /** Lets the next plan try again what was refused [STANDS_MS] ago. */
    @Synchronized
    fun forgetOld() {
        refusedAt.values.removeAll { nowMs() - it >= STANDS_MS }
    }

    /** [claims] without the formats [output] has refused. */
    @Synchronized
    fun remaining(output: SoundOutputKey, claims: List<AudioSinkClaim>): List<AudioSinkClaim> =
        standing(output).let { refused -> claims.filterNot { it.codec in refused } }

    companion object {
        const val STANDS_MS = 30 * 60_000L
        val process = PassthroughRefusals()
    }
}

/** The claim codec a bitstream MIME type belongs to; null for PCM and anything never passed through. */
internal fun passthroughCodec(sampleMimeType: String?): String? = when (sampleMimeType) {
    "audio/ac3" -> "ac3"
    "audio/eac3", "audio/eac3-joc" -> "eac3"
    "audio/true-hd" -> "truehd"
    "audio/vnd.dts", "audio/vnd.dts.hd" -> "dts"
    else -> null
}
