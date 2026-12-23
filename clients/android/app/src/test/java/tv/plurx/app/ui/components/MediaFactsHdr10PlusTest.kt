package tv.plurx.app.ui.components

import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import tv.plurx.app.data.Decision
import tv.plurx.app.data.DynamicRange
import tv.plurx.app.data.HlsStart
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.SentStream

/**
 * `delivered_hdr10plus` is a label attribute beside `delivered_dynamic_range`,
 * the way `delivered_dolby_vision_profile` is beside `"dolby_vision"`: the
 * grade stays `"hdr10"` and only decides HDR10 against HDR10+.
 */
class MediaFactsHdr10PlusTest {
    private val json = Json { ignoreUnknownKeys = true }

    private val hdr10plusFile = MediaFileDto(id = 1, filename = "plus.mkv", hdr = "hdr10", hdr_format = "HDR10+")
    private val dolbyVisionFile = MediaFileDto(
        id = 2, filename = "dv.mkv", hdr = "dolby_vision", hdr_format = "Dolby Vision · Profile 8", dv_profile = 8,
    )

    private fun fact(file: MediaFileDto, attribute: String?, delivered: String = DynamicRange.HDR10) =
        playerMediaFacts(file, null, delivered = delivered, rendered = delivered, deliveredHdr10Plus = attribute)
            .single { it.kind == MediaFactKind.DynamicRange }

    @Test
    fun copiedHdr10PlusIsAnUnchangedHdr10PlusBadge() {
        val copied = fact(hdr10plusFile, "copied")
        assertEquals("HDR10+", copied.chipText)
        assertEquals(FactState.Active, copied.state)
        assertNull(copied.activeLabel)
        assertEquals("HDR10+", fact(hdr10plusFile, "carried").chipText)
    }

    @Test
    fun anHdr10PlusTitleDeliveredWithoutTheMetadataShowsTheChange() {
        val dropped = fact(hdr10plusFile, "not_carried")
        assertEquals("HDR10+ → HDR10", dropped.chipText)
        assertEquals(FactState.Downgraded, dropped.state)
        assertEquals("HDR10+, playing as HDR10", dropped.accessibilityLabel)
    }

    @Test
    fun generatedHdr10PlusOnADolbyVisionSourceNamesHdr10PlusOnTheDeliveredSide() {
        val generated = fact(dolbyVisionFile, "generated")
        assertEquals("Dolby Vision P8 → HDR10+", generated.chipText)
        assertEquals(FactState.Downgraded, generated.state)
    }

    @Test
    fun anAbsentAttributeReadsExactlyAsBeforeTheField() {
        val absent = fact(hdr10plusFile, null)
        assertEquals("HDR10+", absent.chipText)
        assertEquals(FactState.Active, absent.state)
        assertNull(absent.activeLabel)
        assertEquals(
            playerMediaFacts(hdr10plusFile, null, delivered = DynamicRange.HDR10, rendered = DynamicRange.HDR10),
            playerMediaFacts(hdr10plusFile, null, delivered = DynamicRange.HDR10, rendered = DynamicRange.HDR10, deliveredHdr10Plus = null),
        )
        // A DV source delivered as plain HDR10 stays "Dolby Vision P8 → HDR10".
        assertEquals("Dolby Vision P8 → HDR10", fact(dolbyVisionFile, null).chipText)
    }

    @Test
    fun anUnknownValueIsTreatedAsAbsent() {
        assertEquals(fact(hdr10plusFile, null), fact(hdr10plusFile, "dynamic-ish"))
        assertEquals(fact(dolbyVisionFile, null), fact(dolbyVisionFile, "something_new"))
    }

    @Test
    fun aRawHdr10PlusValueRendersAsHdr10Plus() {
        assertEquals("HDR10+", dynamicRangeLabel("hdr10plus"))
        assertEquals("HDR10", dynamicRangeLabel("hdr10"))
    }

    @Test
    fun theFieldDecodesOnTheDecisionAndTheSessionAndIsAbsentOnAnOlderServer() {
        val decision = json.decodeFromString<Decision>(
            """{"file_id": 1, "method": "remux", "play_url": "/s", "delivered_dynamic_range": "hdr10", "delivered_hdr10plus": "copied"}""",
        )
        assertEquals("hdr10", decision.delivered_dynamic_range)
        assertEquals("copied", decision.delivered_hdr10plus)
        val start = json.decodeFromString<HlsStart>(
            """{"session_id": "s", "playlist_url": "/p", "delivered_hdr10plus": "not_carried"}""",
        )
        assertEquals("not_carried", start.delivered_hdr10plus)
        assertNull(json.decodeFromString<Decision>("""{"file_id": 1, "method": "direct_play", "play_url": "/d"}""").delivered_hdr10plus)
    }

    @Test
    fun theSentStreamReadingKeepsOnlyValuesThisClientKnows() {
        fun video(value: String) = SentStream.fromJson(json.parseToJsonElement(
            """{"session": {"kind": "hls", "id": "s"},
                "video": {"dynamic_range": {"value": "hdr10", "basis": "planned"},
                          "hdr10plus": {"value": "$value", "basis": "sampled"}}}""",
        ))?.video
        assertEquals("not_carried", video("not_carried")?.hdr10plus?.value)
        assertEquals(true, video("not_carried")?.hdr10plus?.sampled)
        assertNull(video("mystery")?.hdr10plus)
        assertEquals("hdr10", video("mystery")?.dynamicRange?.value)
    }
}
