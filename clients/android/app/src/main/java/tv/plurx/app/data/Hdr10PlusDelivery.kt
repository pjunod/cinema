package tv.plurx.app.data

/**
 * `delivered_hdr10plus` (and `sent_stream.video.hdr10plus`): whether the
 * HDR10+ per-picture metadata survives a delivery. The sibling of
 * `delivered_dolby_vision_profile`: `delivered_dynamic_range` keeps saying
 * `"hdr10"` for both HDR10 and HDR10+ and stays the only control token; this
 * only decides which of the two a LABEL spells.
 */
internal object Hdr10PlusDelivery {
    const val COPIED = "copied"
    const val CARRIED = "carried"
    const val GENERATED = "generated"
    const val NOT_CARRIED = "not_carried"

    private val known = setOf(COPIED, CARRIED, GENERATED, NOT_CARRIED)

    /** The wire value when this client knows it; null (absent) for anything else. */
    fun normalized(value: String?): String? = value?.takeIf { it in known }

    /** HDR10+ metadata is on the wire. */
    fun present(value: String?): Boolean =
        normalized(value).let { it == COPIED || it == CARRIED || it == GENERATED }

    /** The title is HDR10+ and this delivery drops the metadata. */
    fun dropped(value: String?): Boolean = normalized(value) == NOT_CARRIED

    /** A grade as a label: `"hdr10"` with metadata on the wire reads HDR10+; absent changes nothing. */
    fun grade(range: String?, value: String?): String? =
        if (range == DynamicRange.HDR10 && present(value)) HDR10_PLUS else range

    /** The spelling [grade] answers for an HDR10 grade carrying the metadata. */
    const val HDR10_PLUS = "hdr10plus"
}
