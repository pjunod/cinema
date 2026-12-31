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
 * It lasts for the life of the process and for this output only. An output
 * that starts advertising something else (another receiver, another input
 * mode) is asked again; one that drops off HDMI and returns unchanged is not,
 * or a display mode switch would make the same failure repeat.
 */
internal class PassthroughRefusals {
    private var output: SoundOutputKey? = null
    private val refused = mutableSetOf<String>()

    /** Records that [output] would not play [codec]. False when that was already known. */
    @Synchronized
    fun refuse(output: SoundOutputKey, codec: String): Boolean {
        if (this.output != output) refused.clear()
        this.output = output
        return refused.add(codec)
    }

    /** [claims] without the formats [output] has refused. */
    @Synchronized
    fun remaining(output: SoundOutputKey, claims: List<AudioSinkClaim>): List<AudioSinkClaim> =
        if (this.output != output) claims else claims.filterNot { it.codec in refused }

    companion object {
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
