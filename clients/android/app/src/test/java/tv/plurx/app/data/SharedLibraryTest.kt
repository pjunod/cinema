package tv.plurx.app.data

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.test.resetMain
import kotlinx.serialization.json.*
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.*
import org.junit.After
import org.junit.Before
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SharedLibraryTest {
    private val first = SharedLibraryIdentity("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333", "9007199254740993")
    private val other = SharedLibraryIdentity("44444444-4444-4444-8444-444444444444", "55555555-5555-4555-8555-555555555555", "66666666-6666-4666-8666-666666666666", "9007199254740993")
    private val item = "9223372036854775807"
    private val revision = "a".repeat(64)
    private val requests = mutableListOf<Request>()
    private var handler: (Request) -> Pair<Int, JsonObject> = { 500 to buildJsonObject {} }
    private var commitIndex: String? = null
    private var transportFailure = false
    @Before fun setup() {
        Dispatchers.setMain(StandardTestDispatcher())
        Session.origin = "https://b.test"; Session.token = "fixture-bearer"
    }
    @After fun teardown() {
        Session.token = null; Session.origin = ""
        Dispatchers.resetMain()
    }
    private fun client(): SharedLibraryClient = SharedLibraryClient.forTest(OkHttpClient.Builder().addInterceptor { chain ->
        val request = chain.request(); requests += request
        if (transportFailure) throw java.io.IOException("owned failed-write fixture")
        assertEquals("b.test", request.url.host); assertEquals("Bearer fixture-bearer", request.header("Authorization"))
        val (status, body) = handler(request)
        Response.Builder().request(request).protocol(Protocol.HTTP_1_1).code(status).message("Fixture")
            .apply { commitIndex?.let { header("X-Plurx-Commit-Index", it) } }.body(body.toString().toResponseBody()).build()
    }.build())

    @Test fun actualWatchedWritesAdvanceAndRetireTheCommonAccountReceipt(): Unit = runBlocking {
        handler = { request ->
            assertEquals("POST", request.method); assertTrue(request.url.encodedPath.endsWith("/watched"))
            200 to buildJsonObject {
                put("updated", 1); put("watch", buildJsonObject {
                    put("watched", true); put("position_ms", 0); put("sequence", 1); put("updated_at_ms", 1)
                })
            }
        }
        val account = client()
        fun floor(): String? {
            var result: String? = null
            val owned = Net.authenticatedClient { 0L }.newBuilder().dispatcher(okhttp3.Dispatcher()).connectionPool(okhttp3.ConnectionPool())
                .eventListener(okhttp3.EventListener.NONE).addInterceptor { chain ->
                    result = chain.request().header("X-Plurx-Read-After")
                    Response.Builder().request(chain.request()).protocol(Protocol.HTTP_1_1).code(200).message("Fixture")
                        .body("[]".toResponseBody()).build()
                }.build()
            try { owned.newCall(Request.Builder().url("https://b.test/api/v1/libraries").build()).execute().close() }
            finally { owned.connectionPool.evictAll(); owned.dispatcher.executorService.shutdown() }
            return result
        }
        commitIndex = "41"; account.setWatched(first.reference(item), true); assertEquals("41", floor())
        commitIndex = null; account.setWatched(first.reference(item), true); assertNull(floor())
        commitIndex = "42"; account.setWatched(first.reference(item), true); assertEquals("42", floor())
        transportFailure = true
        try { account.setWatched(first.reference(item), true); fail("accepted failed write") } catch (_: java.io.IOException) {}
        assertNull(floor())
    }
    private fun assignment(source: SharedLibraryIdentity) = JsonObject(Json.encodeToJsonElement(source).jsonObject + mapOf("source_name" to JsonPrimitive(if (source == first) "Source A" else "Source C"), "availability" to JsonPrimitive("unverified")))
    private fun wireItem(source: SharedLibraryIdentity, id: String = item) = buildJsonObject {
        put("source", "shared"); put("reference", Json.encodeToJsonElement(source.reference(id))); put("title", "Distinct Source title"); put("kind", "movie"); put("genres", buildJsonArray {})
    }
    private fun page(source: SharedLibraryIdentity, cursor: String?, ids: List<String>): SharedLibraryPage = Json.decodeFromJsonElement(buildJsonObject {
        put("items", buildJsonArray { ids.forEach { add(wireItem(source, it)) } }); put("next_cursor", cursor?.let(::JsonPrimitive) ?: JsonNull)
        put("catalogue_revision", 2); put("scope_generation", 3); put("catalogue_generation", 4)
    })
    private fun detail(source: SharedLibraryIdentity) = buildJsonObject {
        put("item", wireItem(source)); put("files", buildJsonArray { add(buildJsonObject {
            put("file_id", "9007199254740993"); put("revision", revision); put("size", "9007199254740993"); put("container", "mkv"); put("video_codec", "hevc")
            put("reference", buildJsonObject { put("item", Json.encodeToJsonElement(source.reference(item))); put("file_id", "9007199254740993"); put("revision", revision) })
        }) })
        put("watch", buildJsonObject { put("position_ms", 12000); put("watched", false); put("sequence", 1); put("updated_at_ms", 1) })
        put("delivery_status", "unavailable")
    }
    @Test fun actualBOnlyBrowsePreservesIdsAndIndependentSourceFailure(): Unit = runBlocking {
        handler = { request -> when {
            request.url.encodedPath == "/api/v1/shared/libraries" -> 200 to buildJsonObject { put("libraries", buildJsonArray { add(assignment(first)); add(assignment(other)) }) }
            first.import_id in request.url.encodedPath -> 503 to buildJsonObject { put("code", "sharing_source_unavailable"); put("message", "Source unavailable") }
            else -> 200 to buildJsonObject {
                put("import_id", other.import_id); put("server_id", other.server_id); put("catalogue_epoch", other.catalogue_epoch)
                put("libraries", buildJsonArray {
                    add(buildJsonObject { put("library_id", other.library_id); put("name", "Remote movies"); put("kind", "movie"); put("anime", false) })
                    add(buildJsonObject { put("library_id", "7"); put("name", "Unassigned"); put("kind", "movie"); put("anime", false) })
                })
            }
        } }
        val api = client(); val assigned = api.assignments()
        assertEquals(first.library_id, assigned[0].library_id); assertNotEquals(assigned[0].id, assigned[1].id)
        val error = runCatching { api.libraries(listOf(assigned[0])) }.exceptionOrNull() as RefusalException
        assertEquals("sharing_source_unavailable", error.code)
        val working = api.libraries(listOf(assigned[1])); assertEquals(1, working.size); assertEquals(other, working[0].identity)
        assertTrue(requests.all { it.url.encodedPath.startsWith("/api/v1/shared/") })
    }
    /** `tests/sharing/protocol-cases.json` `assigned_libraries`, the rows Rust,
     * web and Swift read too: `availability` is decoded as a plain string, so
     * every row (B's `account_link_required` and a word added later alike) is
     * listed as sent, and a link-required import's read keeps B's typed 409. */
    @Test fun fixtureAssignedLibrariesDecodeEveryAvailabilityWordAndKeepTheLinkRefusal(): Unit = runBlocking {
        val group = Json.parseToJsonElement(checkNotNull(javaClass.classLoader?.getResource("protocol-cases.json")).readText())
            .jsonObject.getValue("assigned_libraries").jsonObject
        val rows = group.getValue("rows").jsonArray.map { it.jsonObject }
            .filter { it.getValue("layer").jsonPrimitive.content in setOf("client", "both") }
        assertTrue(rows.any { it.getValue("link_required").jsonPrimitive.boolean })
        val refusal = group.getValue("refusal").jsonObject
        val linkImport = rows.first { it.getValue("link_required").jsonPrimitive.boolean }
            .getValue("row").jsonObject.getValue("import_id").jsonPrimitive.content
        handler = { request -> when {
            request.url.encodedPath == "/api/v1/shared/libraries" -> 200 to buildJsonObject { put("libraries", JsonArray(rows.map { it.getValue("row") })) }
            else -> { assertTrue(linkImport in request.url.encodedPath); refusal.getValue("status").jsonPrimitive.int to refusal.getValue("body").jsonObject }
        } }
        val api = client(); val assigned = api.assignments()
        assertEquals(rows.map { it.getValue("row").jsonObject.getValue("availability").jsonPrimitive.content }, assigned.map { it.availability })
        val link = assigned.first { it.import_id == linkImport }
        val error = runCatching { api.libraries(listOf(link)) }.exceptionOrNull() as RefusalException
        assertEquals(refusal.getValue("body").jsonObject.getValue("code").jsonPrimitive.content, error.code)
        // The Source group shows the link sentence and never reads a link-required import's libraries.
        val (readable, linkRequired) = SharedPlexAccountLink.split(assigned)
        assertTrue(linkRequired)
        assertTrue(readable.none { it.import_id == linkImport })
        assertEquals(assigned.count { it.availability != SharedPlexAccountLink.AVAILABILITY }, readable.size)
        assertTrue(SharedPlexAccountLink.split(listOf(link)).first.isEmpty())
        assertTrue("Settings → Account" in SharedPlexAccountLink.MESSAGE)
    }
    /** `tests/sharing/protocol-cases.json` `item_watch`, the rows Rust, web and
     * Swift read too: a detail's `watch` with `sequence` 0 (the viewer's own
     * Plex resume point, T4d), with or without a time and a duration, decodes
     * and validates like Cinema's history, and the first beat follows it. */
    @Test fun fixtureItemWatchDecodesEverySequenceFromZero(): Unit = runBlocking {
        val rows = Json.parseToJsonElement(checkNotNull(javaClass.classLoader?.getResource("protocol-cases.json")).readText())
            .jsonObject.getValue("item_watch").jsonObject.getValue("rows").jsonArray.map { it.jsonObject }
            .filter { it.getValue("layer").jsonPrimitive.content in setOf("client", "both") }
        assertTrue(rows.any { it.getValue("watch").jsonObject.getValue("sequence").jsonPrimitive.long == 0L })
        val api = client()
        for (row in rows) {
            val watch = row.getValue("watch").jsonObject
            handler = { 200 to JsonObject(detail(first) + ("watch" to watch)) }
            val result = api.detail(first.reference(item))
            val id = row.getValue("id").jsonPrimitive.content
            assertEquals(id, watch.getValue("sequence").jsonPrimitive.long, result.watch?.sequence)
            assertEquals(id, watch.getValue("position_ms").jsonPrimitive.long, result.watch?.position_ms)
            assertEquals(id, watch.getValue("watched").jsonPrimitive.boolean, result.watch?.watched)
            assertEquals(id, watch.getValue("duration_ms").jsonPrimitive.longOrNull, result.watch?.duration_ms)
            assertEquals(id, watch.getValue("updated_at_ms").jsonPrimitive.long, result.watch?.updated_at_ms)
            // The progress order seeds from the detail's sequence: the first
            // beat is the row's first_beat_sequence.
            val beat = SharedProgressOrder(checkNotNull(result.watch).sequence)
                .beat("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", 1000, 90000, false)
            assertEquals(id, row.getValue("first_beat_sequence").jsonPrimitive.long, beat.sequence)
        }
    }

    @Test fun aSharedShowAndItsSeasonsHaveChildren() {
        fun item(kind: String) = Json.decodeFromJsonElement<SharedLibraryItem>(JsonObject(wireItem(first) + ("kind" to JsonPrimitive(kind))))
        // The kinds the server sends (SourceItemKind): movie, show, season, episode.
        assertEquals(listOf("show", "season"), listOf("movie", "show", "season", "episode").filter { item(it).hasChildren })
    }

    @Test fun cursorAdvancesAcrossDuplicatesWithoutCrossSourceCollision() {
        var browse = SharedBrowseAccumulator()
        browse = browse.append(page(first, "opaque-1", listOf(item)), null, first)
        browse = browse.append(page(first, "opaque-2", listOf(item)), "opaque-1", first)
        assertEquals(1, browse.items.size); assertEquals("opaque-2", browse.nextCursor)
        browse = browse.append(page(first, null, listOf("9007199254740993")), "opaque-2", first)
        assertEquals(2, browse.items.size)
        assertNotEquals(page(first, null, listOf(item)).items[0].id, page(other, null, listOf(item)).items[0].id)
        assertThrows(IllegalArgumentException::class.java) { browse.append(page(other, null, listOf(item)), null, first) }
    }
    @Test fun actualDetailUsesStringFileReferenceWithoutLocalFallback(): Unit = runBlocking {
        handler = { request ->
            assertEquals("/api/v1/shared/imports/${first.import_id}/items/$item", request.url.encodedPath)
            200 to detail(first)
        }
        val api = client(); val result = api.detail(first.reference(item))
        assertEquals("9007199254740993", result.files[0].file_id); assertEquals(item, result.item.reference.item_id)
        assertEquals("unavailable", result.delivery_status); assertEquals(12000L, result.watch?.position_ms)
        handler = { 200 to detail(other) }
        assertNotNull(runCatching { api.detail(first.reference(item)) }.exceptionOrNull())
        handler = {
            val value = detail(first); val file = value.getValue("files").jsonArray.single().jsonObject
            200 to JsonObject(value + ("files" to buildJsonArray { add(JsonObject(file + ("file_id" to JsonPrimitive(9007199254740993L)))) }))
        }
        assertNotNull(runCatching { api.detail(first.reference(item)) }.exceptionOrNull())
    }
    @Test fun actualPageRouteQueryAndRetiredAuthorizationFence(): Unit = runBlocking {
        handler = { request ->
            assertEquals("/api/v1/shared/imports/${first.import_id}/libraries/${first.library_id}/items", request.url.encodedPath)
            assertEquals("A+B & 雪/?", request.url.queryParameter("q")); assertEquals("opaque+=/", request.url.queryParameter("cursor")); assertTrue(request.url.encodedQuery!!.contains("opaque%2B"))
            200 to buildJsonObject { put("items", buildJsonArray { add(wireItem(first)) }); put("catalogue_revision", 1); put("scope_generation", 1); put("catalogue_generation", 1) }
        }
        val api = client(); val result = api.page(first, q = "A+B & 雪/?", cursor = "opaque+=/")
        assertEquals(item, result.items[0].reference.item_id)
        handler = { Session.token = "other-account"; 200 to buildJsonObject { put("libraries", buildJsonArray { add(assignment(first)) }) } }
        assertNotNull(runCatching { api.assignments() }.exceptionOrNull())
    }
    @Test fun savedChoiceAndPendingEditSurviveUnknownReadiness(): Unit = runBlocking {
        handler = { request -> when {
            request.url.encodedPath == "/api/v1/sharing/status" -> 503 to buildJsonObject { put("code", "sharing_authority_unavailable"); put("message", "Unknown readiness") }
            request.method == "PUT" -> {
                val buffer = okio.Buffer(); requireNotNull(request.body).writeTo(buffer)
                assertFalse(Json.parseToJsonElement(buffer.readUtf8()).jsonObject.getValue("enabled").jsonPrimitive.boolean)
                200 to buildJsonObject { put("enabled", false) }
            }
            else -> 200 to buildJsonObject { put("enabled", true) }
        } }
        val api = client(); var draft = SharedSharingDraft().received(api.settings(), 0)
        assertTrue(draft.enabled); assertNotNull(runCatching { api.management("status") }.exceptionOrNull()); assertTrue(draft.enabled)
        draft = draft.choose(false); val revision = draft.revision
        assertFalse(api.save(draft.enabled)); draft = draft.choose(true).received(false, revision)
        assertTrue(draft.enabled)
    }
    @Test fun sharedContinueWatchingKeepsFullSourceIdentityOrderAndRefusesOfflineMetadata(): Unit = runBlocking {
        fun group(source: SharedLibraryIdentity) = buildJsonObject {
            put("import_id", source.import_id); put("server_id", source.server_id); put("catalogue_epoch", source.catalogue_epoch)
            put("source_name", "Configured Source"); put("count", 2)
        }
        var offline = false
        handler = { request -> when (request.url.encodedPath) {
            "/api/v1/shared/libraries" -> 200 to buildJsonObject { put("libraries", buildJsonArray { add(assignment(first)); add(assignment(other)) }) }
            "/api/v1/shared/continue-watching" -> 200 to buildJsonObject { put("groups", buildJsonArray { add(group(first)); add(group(other)) }) }
            else -> {
                val source = if (first.import_id in request.url.encodedPath) first else other
                200 to JsonObject(group(source) + mapOf(
                    "availability" to JsonPrimitive(if (offline) "unavailable" else "online"),
                    "items" to buildJsonArray { listOf(item, "9007199254740993").forEach { id -> add(buildJsonObject {
                        put("item", wireItem(source, id)); put("watch", buildJsonObject {
                            put("position_ms", 12000); put("duration_ms", 90000); put("watched", false); put("sequence", 7); put("updated_at_ms", 8)
                        })
                    }) } },
                ))
            }
        } }
        val api = client(); val assigned = api.assignments(); val groups = api.continueGroups()
        val a = api.continueItems(groups[0], assigned); val c = api.continueItems(groups[1], assigned)
        assertEquals(listOf(item, "9007199254740993"), a.items.map { it.item.reference.item_id })
        assertNotEquals(a.items[0].item.reference, c.items[0].item.reference)
        assertTrue(runCatching { api.continueItems(groups[0], listOf(assigned[1])) }.isFailure)
        offline = true
        assertTrue(runCatching { api.continueItems(groups[0], assigned) }.isFailure)
    }


    private fun listWire(extra: JsonObjectBuilder.() -> Unit = {}, itemExtra: JsonObjectBuilder.() -> Unit = {}) = buildJsonObject {
        put("items", buildJsonArray { add(JsonObject(wireItem(first) + buildJsonObject(itemExtra))) })
        put("next_cursor", JsonNull); put("catalogue_revision", 2); put("scope_generation", 3); put("catalogue_generation", 4)
        extra()
    }
    @Test fun defaultsSendNothingNewAndSortAndShowUseServerValues(): Unit = runBlocking {
        handler = { 200 to listWire() }
        val api = client()
        api.page(first)
        assertEquals(setOf("q", "limit"), requests.last().url.queryParameterNames)
        api.page(first, sort = SharedSort.TITLE, show = SharedShow.ALL, cursor = "c")
        assertEquals(setOf("q", "limit", "cursor"), requests.last().url.queryParameterNames)
        listOf("added", "year", "resolution").zip(listOf(SharedSort.ADDED, SharedSort.YEAR, SharedSort.RESOLUTION)).forEach { (wire, sort) ->
            api.page(first, sort = sort, show = SharedShow.UNWATCHED)
            assertEquals(wire, requests.last().url.queryParameter("sort")); assertEquals("unwatched", requests.last().url.queryParameter("show"))
        }
        assertEquals(listOf("title", "added", "year", "resolution"), SharedSort.entries.map { it.wire })
        assertEquals(listOf("all", "unwatched", "inprogress", "watched"), SharedShow.entries.map { it.wire })
        val sent = requests.size
        for (refused in listOf<suspend () -> Unit>(
            { api.page(first, parent = first.reference("1"), sort = SharedSort.YEAR) },
            { api.page(first, show = SharedShow.WATCHED, cursor = "c") })) {
            try { refused(); fail("sent a query the server ignores or refuses") } catch (_: IllegalArgumentException) {}
        }
        assertEquals(sent, requests.size)
    }
    @Test fun currentServerListFieldsDecode(): Unit = runBlocking {
        handler = { 200 to listWire({ put("total", 41); put("sorts", buildJsonArray { add("title"); add("added") }) }) {
            put("sort_title", "distinct source title"); put("resolution", 2160)
            put("watch", buildJsonObject { put("position_ms", 5); put("duration_ms", JsonNull); put("watched", false) })
        } }
        val page = client().page(first)
        assertEquals(41L, page.total); assertEquals(listOf("title", "added"), page.sorts)
        val row = page.items.single()
        assertEquals("distinct source title", row.sort_title); assertEquals(2160, row.resolution)
        assertEquals(SharedListWatch(5, null, false), row.watch)
    }
    @Test fun olderServerListRepliesOmitTheNewFields(): Unit = runBlocking {
        handler = { 200 to listWire() }
        val page = client().page(first)
        assertNull(page.total); assertNull(page.sorts)
        val row = page.items.single()
        assertNull(row.sort_title); assertNull(row.resolution); assertNull(row.watch); assertNull(row.presentation)
    }
    @Test fun onlyWatchListsMayOmitCounters(): Unit = runBlocking {
        handler = { 200 to buildJsonObject {
            put("items", buildJsonArray { add(wireItem(first)) }); put("next_cursor", JsonNull); put("sorts", buildJsonArray {})
        } }
        val api = client()
        listOf(SharedShow.INPROGRESS, SharedShow.WATCHED).forEach {
            val page = api.page(first, show = it)
            assertEquals(emptyList<String>(), page.sorts); assertNull(page.catalogue_revision)
            assertEquals(1, SharedBrowseAccumulator().append(page, null, first, show = it).items.size)
        }
        try { api.page(first); fail("accepted a catalogue page without counters") } catch (_: IllegalArgumentException) {}
    }
    @Test fun aCursorNeverCrossesSortOrShow() {
        val head = page(first, "next", listOf("1")).copy(total = 2, sorts = listOf("title"))
        val held = SharedBrowseAccumulator().append(head, null, first, sort = SharedSort.YEAR)
        assertEquals("next", held.cursorFor(SharedSort.YEAR, SharedShow.ALL))
        assertNull(held.cursorFor(SharedSort.ADDED, SharedShow.ALL)); assertNull(held.cursorFor(SharedSort.YEAR, SharedShow.UNWATCHED))
        val tail = page(first, null, listOf("2"))
        for ((sort, show) in listOf(SharedSort.ADDED to SharedShow.ALL, SharedSort.YEAR to SharedShow.UNWATCHED)) {
            try { held.append(tail, "next", first, sort, show); fail("mixed two queries") } catch (_: IllegalArgumentException) {}
        }
        val done = held.append(tail, "next", first, sort = SharedSort.YEAR)
        assertEquals(2, done.items.size); assertEquals(2L, done.total); assertEquals(listOf("title"), done.sorts)
    }
    @Test fun currentServerDetailKeepsFilePictureSoundAndPresentationFacts(): Unit = runBlocking {
        val base = detail(first)
        val file = JsonObject(base.getValue("files").jsonArray.single().jsonObject + Json.parseToJsonElement("""{
            "video_codec_tag":"dvh1","video_profile":"Main 10","field_order":"progressive","width":3840,"height":2160,"bit_depth":10,
            "hdr":"pq","hdr_format":"Dolby Vision","bitrate":60000000,"max_cll":1000,"max_fall":400,"mastering_max_luminance":1000,
            "luminance_source":"container","dolby_vision":{"profile":7,"level":6,"bl_compat_id":6,"el_present":true,"rpu_present":null},
            "audio_offset_ms":-40,"probed":true,
            "audio_streams":[{"index":1,"codec":"truehd","channels":8,"sample_rate":48000,"language":"eng","title":null,"default":true}],
            "subtitle_streams":[{"index":2,"codec":"subrip","language":"eng","title":null,"default":false,"forced":true,"hearing_impaired":true}],
            "chapters":[{"index":0,"title":"One","start_ms":0,"end_ms":10}],
            "skip_regions":[{"kind":"intro","start_ms":1,"end_ms":9}]}""").jsonObject)
        val source = JsonObject(base.getValue("item").jsonObject + ("presentation" to Json.parseToJsonElement(
            """{"runtime_ms":100,"air_date":null,"tmdb_id":"9","imdb_id":"tt1","ratings":[{"source":"imdb","value":8.1,"scale":10}]}""")))
        handler = { 200 to JsonObject(base + mapOf("item" to source, "files" to JsonArray(listOf(file)))) }
        val result = client().detail(first.reference(item))
        val decoded = result.files.single()
        assertEquals("pq", decoded.hdr); assertEquals("Dolby Vision", decoded.hdr_format); assertEquals(10, decoded.bit_depth)
        assertEquals(SharedDolbyVision(7, 6, 6, true, null), decoded.dolby_vision)
        assertEquals(60_000_000L, decoded.bitrate); assertEquals(-40L, decoded.audio_offset_ms); assertEquals(true, decoded.probed)
        assertEquals(48000, decoded.audio_streams.single().sample_rate); assertEquals(8, decoded.audio_streams.single().channels)
        assertTrue(decoded.subtitle_streams.single().hearing_impaired)
        assertEquals("One", decoded.chapters.single().title); assertEquals("intro", decoded.skip_regions.single().kind)
        assertEquals("tt1", result.item.presentation?.imdb_id); assertEquals(8.1, result.item.presentation!!.ratings.single().value, 0.0)
    }
    @Test fun olderServerDetailOmitsFileFacts(): Unit = runBlocking {
        handler = { 200 to detail(first) }
        val file = client().detail(first.reference(item)).files.single()
        assertNull(file.hdr); assertNull(file.dolby_vision); assertNull(file.probed); assertNull(file.audio_offset_ms)
        assertTrue(file.audio_streams.isEmpty() && file.subtitle_streams.isEmpty() && file.chapters.isEmpty() && file.skip_regions.isEmpty())
    }
}
