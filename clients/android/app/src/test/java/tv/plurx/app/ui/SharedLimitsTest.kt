package tv.plurx.app.ui

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.*
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import org.junit.Assert.*
import org.junit.Test
import tv.plurx.app.data.*
import tv.plurx.app.player.qualityFooter
import tv.plurx.app.player.sharedInfoRows
import tv.plurx.app.player.sharedQualityRows

internal fun limitsFixture(): JsonObject = requireNotNull(SharedLimitsTest::class.java.classLoader?.getResourceAsStream("limits-fixtures.json"))
    .bufferedReader().use { Json.parseToJsonElement(it.readText()).jsonObject }

internal fun sampleDecision(case: String): SharedDecision {
    val row = limitsFixture().getValue("decisions").jsonObject.getValue(case).jsonObject
    val text = SharedFixture("114").decision(if (case == "original") "direct_play" else "transcode")
    val original = Json.parseToJsonElement(text).jsonObject
    return SharedDecision.decode(buildJsonObject {
        original.forEach { (field, value) -> put(field, value) }
        put("source", buildJsonObject { put("height", 2160); put("hdr_format", if (case == "link_bound") "hdr10" else "dolby_vision"); put("bitrate", 78000000L) })
        put("delivered_dynamic_range", if (case == "original") "dolby_vision" else "hdr10")
        put("ladder", buildJsonArray {
            add(buildJsonObject { put("height", if (case == "limited") 1080 else 2160); put("total_kbps", row.getValue("fit").jsonObject.getValue("delivered_kbps")) })
        })
        row.forEach { (field, value) -> put(field, value) }
    }.toString())
}

class SharedLimitsTest {
    @Test fun limitsMutationUsesExactGenerationAndNullResets() = runBlocking {
        val id = "11111111-1111-4111-8111-111111111111"
        val generation = ULong.MAX_VALUE
        Session.origin = "https://b.test"
        Session.token = "example"
        val requests = mutableListOf<okhttp3.Request>()
        val transport = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            requests += request
            val stale = request.method == "PUT"
            Response.Builder().request(request).protocol(Protocol.HTTP_1_1).code(if (stale) 409 else 200).message("fixture")
                .body((if (stale) """{"code":"stale","message":"Reload"}""" else
                    """{"limits":null,"effective":{},"generation":$generation}""").toResponseBody()).build()
        }.build()
        val api = SharedSharingManagementClient.forTest(transport)
        val row = api.limits(id, true)
        assertEquals(generation, row.generation)
        assertTrue(row.update(null).getValue("limits") === JsonNull)
        val failure = runCatching { api.limits(id, true, row.update(SharedLimits(max_height = 1080))) }.exceptionOrNull()
        assertEquals(409, (failure as RefusalException).status)
        assertEquals(listOf("GET", "PUT"), requests.map { it.method })
        assertEquals("/api/v1/sharing/exports/$id/limits", requests.last().url.encodedPath)
        val bytes = Buffer()
        requests.last().body!!.writeTo(bytes)
        val sent = Json.parseToJsonElement(bytes.readUtf8()).jsonObject
        assertEquals(generation.toString(), sent.getValue("generation").jsonPrimitive.content)
        assertEquals(setOf("max_height"), sent.getValue("limits").jsonObject.keys)
        assertTrue(runCatching { shareLimitsPath("../limits", false) }.isFailure)
    }

    @Test fun fixtureDefaultsUnknownSharerAndCatalogueProjection() {
        val fixture = limitsFixture()
        val defaults = sharingJson.decodeFromJsonElement<SharedDefaults>(fixture.getValue("defaults"))
        fun row(name: String) = sharingJson.decodeFromJsonElement<ShareLimitsReply>(fixture.getValue("imports").jsonObject.getValue(name))
        val dana = sharingJson.decodeFromJsonElement<ShareLimitsReply>(fixture.getValue("exports").jsonObject.getValue("dana"))
        // T7 owns the evolving default. A share without an override follows it in either revision.
        assertNotNull(defaults.source_default.allow_dolby_vision)
        assertNull(dana.limits)
        assertEquals(false, row("maya").source?.allow_dolby_vision)
        assertEquals(defaults.source_default, dana.effective)
        val measured = row("maya")
        assertEquals(38000L, measured.link?.down_kbps)
        assertEquals(20000L, measured.combined.max_bitrate_kbps)
        val viewer = CatalogueLimits(measured.effective, measured.source)
        assertEquals("4K → 1080p", deliveredBadge(2160, "sdr", viewer))
        assertEquals("720p", deliveredBadge(720, "sdr", viewer))
        assertNull(deliveredBadge(2160, null, null))
        assertNull(row("alex").source)
        assertEquals(SharedLimits(), row("tom").source)
        val override = sharingJson.decodeFromJsonElement<ShareLimitsReply>(fixture.getValue("exports").jsonObject.getValue("rob"))
        assertEquals(override.effective, requireNotNull(override.limits).inherit(defaults.source_default))
    }

    @Test fun olderLimitsAndProcessingOnlyRemainHonest() {
        val original = sampleDecision("original")
        fun decision(limits: JsonElement?) = SharedDecision.decode(buildJsonObject {
            original.wire.forEach { (name, value) -> if (name != "limits") put(name, value) }
            limits?.let { put("limits", it) }
        }.toString())
        val legacy = decision(null)
        assertTrue(legacy.preview("Rob", true).detail.orEmpty().contains(LegacyLimits))
        assertEquals(LegacyLimits, sharedInfoRows(null, legacy.linkFit(), "Rob").toMap()["Limited by"])
        val processing = decision(buildJsonObject {
            put("effective", buildJsonObject { put("allow_dv_processing", false) })
            put("bound_by", buildJsonObject { put("allow_dv_processing", "source") })
            put("reduced", buildJsonArray { add("dv_processing") })
        })
        assertTrue(sharedQualityRows(processing, PlaybackQuality.Auto, "Rob") {}.first { it.label == "Original" }.enabled)
        val refusal = refusalPreview("sharing_limits_not_offered", "Dana's Cinema", SharedLimits(max_height = 1080), 2160)
        assertEquals("Over Dana's limits", refusal.badge)
        val unnamedCap = refusalPreview("sharing_limits_not_offered", "Dana's Cinema", height = 2160)
        assertTrue(unnamedCap.detail.orEmpty().contains("allow 4K or conversion"))
        assertFalse(unnamedCap.detail.orEmpty().contains("1080p"))
        assertTrue(refusal.detail.orEmpty().contains("allow 4K or conversion"))
    }

    @Test fun verdictAndQualityFollowDecision() {
        val original = sampleDecision("original").preview("Rob", true)
        assertTrue(original.title.contains("original"))
        assertFalse(original.offerOriginal)
        val limited = sampleDecision("limited")
        val preview = limited.preview("Maya", true)
        assertTrue(preview.title.contains("1080p"))
        assertTrue(preview.badge.orEmpty().contains("Maya"))
        assertTrue(preview.detail.orEmpty().contains("Dolby Vision"))
        assertFalse(preview.offerOriginal)
        val auto = sampleDecision("link_bound")
        assertTrue(auto.preview("Tom", true).offerOriginal)
        assertFalse(auto.preview("Tom", false).offerOriginal)
        assertTrue(refusalPreview("sharing_limits_not_offered", "Dana").refused)
        assertFalse(refusalPreview("sharing_share_streams_full", "Dana").refused)
        assertFalse(sampleDecision("unmeasured").preview("Alex", true).fit!!.measured)
        val info = sharedInfoRows(limited.limitDecision(), limited.linkFit(), "Maya").toMap()
        assertTrue(info.getValue("Limited by").contains("Maya"))
        assertTrue(info.getValue("Link from sharer").contains("38 Mb/s"))
        var changes = 0
        val choices = sharedQualityRows(limited, PlaybackQuality.Auto, "Maya") { changes++ }
        val blocked = choices.first { it.label.startsWith("Original") }
        assertFalse(blocked.enabled)
        assertTrue(blocked.detail.orEmpty().contains("4K Dolby Vision 78 Mb/s"))
        assertEquals("Maya allows up to 1080p, 20 Mb/s.", limited.qualityFooter("Maya"))
        assertTrue(choices.first().detail.orEmpty().contains("1080p · 12 Mb/s"))
        assertFalse(choices.any { it.label.contains("1440p") || it.label.startsWith("4K") })
        assertTrue(info.getValue("Limited by").contains("This server (none)"))
        blocked.activate()
        assertEquals(0, changes)
        choices.first { it.label.startsWith("1080p") }.activate()
        assertEquals(1, changes)
    }
}
