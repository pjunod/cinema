package tv.plurx.app.data

import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** `sent_stream` (docs/API.md §9.7), decoded value by value. */
class SentStreamTest {
    private fun parse(text: String) = SentStream.fromJson(Json.parseToJsonElement(text))

    private val transcode = """
        {"session":{"kind":"hls","id":"s-1"},"rendition":"a1",
         "packaging":{"value":"hls","basis":"planned"},"container":{"value":"fmp4","basis":"planned"},
         "video":{"action":{"value":"encode","basis":"planned"},"codec":{"value":"h264","basis":"sampled"},
                  "width":{"value":1920,"basis":"sampled"},"height":{"value":1080,"basis":"sampled"},
                  "dynamic_range":{"value":"sdr","basis":"planned"},"bitrate_bps":{"value":12000000,"basis":"planned"},
                  "frame_rate":{"value":{"numerator":24000,"denominator":1001},"basis":"planned"}},
         "audio":{"action":{"value":"encode","basis":"planned"},"source_index":{"value":1,"basis":"planned"},
                  "codec":{"value":"aac","basis":"planned"},"channels":{"value":2,"basis":"planned"}}}
    """.trimIndent()

    @Test
    fun aFullDescriptionDecodesWithItsBasis() {
        val sent = checkNotNull(parse(transcode))
        assertEquals(SentSession("hls", "s-1"), sent.session)
        assertEquals(1920L, sent.video?.width?.value)
        assertTrue(sent.video?.width?.sampled == true)
        assertEquals(24000.0 / 1001, sent.video?.frameRate?.value?.perSecond ?: 0.0, 1e-9)
        assertEquals(1L, sent.audio?.sourceIndex?.value)
        assertTrue(sent.sampled)
        assertFalse(sent.sendsFileUnchanged)
    }

    @Test
    fun aMismatchedSessionOrRenditionIsDiscarded() {
        val sent = checkNotNull(parse(transcode))
        assertEquals(sent, sent.forSession("hls", "s-1"))
        assertEquals(sent, sent.forSession("hls", "s-1", "a1"))
        assertNull(sent.forSession("hls", "s-2"))
        assertNull(sent.forSession("live_tv", "s-1"))
        assertNull(sent.forSession("hls", null))
        assertNull(sent.forSession("hls", "s-1", "a2"))
    }

    @Test
    fun aProgressiveRemuxIsKeyedToTheStreamIdThePlayerOpenedWith() {
        // GET /stream/{id}/status answers with the remux's registry entry; only
        // a description of the stream open now is drawn.
        val status = kotlinx.serialization.json.Json { ignoreUnknownKeys = true }.decodeFromString(
            ProgressiveStreamStatus.serializer(),
            """{"file_id":9,"delivered_bytes":1,"readrate":1.0,
                "sent_stream":{"session":{"kind":"progressive","id":"open-2"},"packaging":{"value":"progressive","basis":"planned"}}}""",
        )
        val sent = checkNotNull(SentStream.fromJson(status.sent_stream))
        assertEquals(sent, sent.forSession("progressive", "open-2"))
        assertNull("an earlier open's answer", sent.forSession("progressive", "open-1"))
        assertNull("not an HLS description", sent.forSession("hls", "open-2"))
        assertNull("no remux open", sent.forSession("progressive", null))
    }

    @Test
    fun malformedValuesDropAloneAndNeverFailTheDescription() {
        val sent = checkNotNull(
            parse(
                """{"session":{"kind":"hls","id":"s"},"packaging":{"value":"hls"},
                    "video":{"width":{"value":"1920","basis":"sampled"},"height":{"value":-4,"basis":"sampled"},
                             "codec":{"value":"hevc","basis":"guessed"},"action":{"value":"mangle","basis":"planned"},
                             "frame_rate":{"value":{"numerator":0,"denominator":1},"basis":"planned"},
                             "profile":{"value":"main","basis":"planned"}},
                    "future":{"x":1}}""",
            ),
        )
        assertNull(sent.packaging)
        val video = checkNotNull(sent.video)
        assertNull(video.width)
        assertNull(video.height)
        assertNull(video.codec)
        assertNull(video.action)
        assertNull(video.frameRate)
        assertEquals("main", video.profile?.value)
        assertFalse(sent.sampled)
        assertNull(parse("""{"packaging":{"value":"file","basis":"planned"}}"""))
        assertNull(parse("""[1]"""))
        assertNull(SentStream.fromJson(null))
    }

    @Test
    fun aCopyCarriesItsDolbyVisionProfile() {
        val sent = checkNotNull(parse(
            """{"session":{"kind":"hls","id":"s-1"},"video":{"action":{"value":"copy","basis":"planned"},""" +
                """"dynamic_range":{"value":"dolby_vision","basis":"planned"},"dolby_vision_profile":{"value":8,"basis":"planned"}}}""",
        ))
        assertEquals(8L, sent.video?.dolbyVisionProfile?.value)
        assertEquals("dolby_vision", sent.video?.dynamicRange?.value)
        assertEquals(false, sent.sampled)
    }

    @Test
    fun directPlaySendsTheFileUnchanged() {
        val sent = checkNotNull(parse("""{"session":{"kind":"direct_file","id":"42"},"packaging":{"value":"file","basis":"planned"}}"""))
        assertTrue(sent.sendsFileUnchanged)
        assertEquals(sent, sent.forSession("direct_file", "42"))
    }

    @Test
    fun theStatusDecisionAndLiveStatusCarryItOptionally() {
        val json = Json { ignoreUnknownKeys = true }
        val status = json.decodeFromString(PlaybackSessionStatus.serializer(), """{"id":"s-1","sent_stream":$transcode}""")
        assertEquals("s-1", SentStream.fromJson(status.sent_stream)?.session?.id)
        assertNull(json.decodeFromString(PlaybackSessionStatus.serializer(), """{"id":"s-1"}""").sent_stream)
        val live = json.decodeFromString(tv.plurx.app.livetv.LiveTvStatus.serializer(), """{"state":"active"}""")
        assertNull(live.sent_stream)
    }
}
