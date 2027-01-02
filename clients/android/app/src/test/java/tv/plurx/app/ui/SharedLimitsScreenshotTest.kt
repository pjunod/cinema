package tv.plurx.app.ui

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.ui.input.key.Key
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import java.io.File
import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.*
import tv.plurx.app.ui.theme.PlurxTheme

/** The management page uses its normal authenticated client against local fixture replies. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
@OptIn(androidx.compose.ui.ExperimentalComposeUiApi::class)
class SharedLimitsScreenshotTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()
    private val out = System.getenv("PLURX_SCREENSHOT_DIR")?.let(::File)
    private val data = limitsFixture()
    private var server: com.sun.net.httpserver.HttpServer? = null
    private val rig by lazy { EncoreTvRig(compose) }
    private var mode by mutableStateOf(Appearance.Dark)
    private val names = listOf("maya", "tom", "alex", "dana", "rob")
    private fun id(name: String) = "11111111-1111-4111-8111-11111111111" + names.indexOf(name)
    @Volatile private var savedDefaults: String? = null
    @Volatile private var remoteShare: String? = null
    @Volatile private var danaSnapshot: String? = null
    private val shareWrites = java.util.concurrent.atomic.AtomicInteger()
    private val defaultsReads = java.util.concurrent.atomic.AtomicInteger()
    private val started = java.util.concurrent.CountDownLatch(1)
    private val finishRead = java.util.concurrent.CountDownLatch(1)
    private var workers: java.util.concurrent.ExecutorService? = null
    @Volatile private var rejectNextRead = false
    private val changes = java.util.concurrent.CopyOnWriteArrayList<JsonObject>()
    private fun endpoint(
        path: String, page: List<String> = names.takeLast(2), next: String? = null,
    ): String {
        val key = names.firstOrNull { path.endsWith("/${id(it)}/limits") }
        val code = "0123456789abcdef"
        return when {
            key == "dana" && danaSnapshot != null -> requireNotNull(danaSnapshot)
            key == "rob" && remoteShare != null -> requireNotNull(remoteShare)
            key != null -> data.getValue(if ("exports" in path) "exports" else "imports").jsonObject.getValue(key).toString()
            path.endsWith("/sharing/limits") -> savedDefaults ?: data.getValue("defaults").toString()
            "/sharing/imports/" in path && (path.endsWith("/assignments") || path.endsWith("/libraries")) -> {
                val uuid = path.substringBeforeLast('/').substringAfterLast('/')
                val users = if (uuid == id("maya")) "[1,2,3]" else if (uuid == id("tom")) "[1]" else "[1,2]"
                val libraries = if (uuid == id("tom")) listOf("Movies") else listOf("Movies", "TV")
                val rows = libraries.mapIndexed { index, label ->
                    val kind = if (index == 0) "movies" else "shows"
                    """{"library_id":"${index + 1}","name":"$label","kind":"$kind","anime":false}"""
                }
                """{"state":"active","import_id":"$uuid","server_id":"$uuid","catalogue_epoch":"$uuid",
                    "lifecycle_generation":1,"expected_assignment_generation":1,"libraries":[${rows.joinToString(",")}],
                    "assignments":[{"library_id":"1","user_ids":$users}]}"""
            }
            path.endsWith("/libraries") -> """[{"id":1,"name":"Movies","kind":"movies"},{"id":2,"name":"TV","kind":"shows"}]"""
            path.endsWith("/sharing/imports") -> names.take(3).joinToString(",", """{"imports":[""", "]}") {
                val uuid = id(it)
                val name = it.replaceFirstChar { c -> c.uppercase() } + "'s Cinema"
                """{"import":{"id":"$uuid","source_server_id":"$uuid","catalogue_epoch":"$uuid","source_name":"$name",
                    "claim_id":"$uuid","remote_grant_id":"$uuid","state":"active","assignment_generation":1,
                    "lifecycle_generation":1,"endpoint_generation":1,"endpoints":[{"ipv4":"100.64.0.1","ts_fqdn":"fixture.home.ts.net",
                    "port":8443,"spki_sha256":"${"a".repeat(64)}"}]},"pairing_code":"$code"}"""
            }
            path.endsWith("/sharing/exports") -> page.joinToString(
                ",", """{"exports":[""", if (next == null) "]}" else """],"next":"$next"}""",
            ) {
                val uuid = id(it)
                val name = it.replaceFirstChar { c -> c.uppercase() } + "'s Cinema"
                val libraries = if (it == "rob") """["1"]""" else """["1","2"]"""
                """{"grant":{"id":"$uuid","recipient_server_id":"$uuid","state":"active","scope_generation":1,
                    "credential_generation":1,"catalogue_generation":1,"mutation_generation":1,"pending_expires_at_ms":0},
                    "recipient_name":"$name","invitation_id":"$uuid","claim_id":"$uuid","library_ids":$libraries,"pairing_code":"$code"}"""
            }
            else -> "{}"
        }
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun manualQualityDisclosesUnknownLimitsInEveryPreviewLayout() {
        val sample = sampleDecision("link_bound")
        val old = listOf(true, false).map { measured ->
            val decision = SharedDecision.decode(JsonObject(sample.wire.filterKeys {
                it != "limits" && (measured || it != "fit")
            }).toString())
            decision.preview("Tom", PlaybackQuality.Q480).also {
                org.junit.Assert.assertNull(it.fit)
                assertTrue(it.title.contains("480p"))
            }
        }
        rig.host { PlurxTheme(ThemeId.Classic, mode) { Surface {
            androidx.compose.foundation.layout.Column {
                for (layout in PreviewLayout.entries) for (preview in old) PlayPreviewCard(preview, layout) {}
            }
        } } }
        rig.settle()
        compose.onAllNodesWithText(LegacyLimits, substring = true).assertCountEquals(6)
        compose.onAllNodesWithText("Requested 480p").assertCountEquals(6)
    }

    private fun sourceHeight(height: Int): String {
        val defaults = data.getValue("defaults").jsonObject
        val source = defaults.getValue("source_default").jsonObject
        return JsonObject(defaults + ("source_default" to JsonObject(source + ("max_height" to JsonPrimitive(height))))).toString()
    }

    private fun save720p() {
        compose.onAllNodesWithText("1080p  ▾")[0].performScrollTo().performClick()
        compose.onNodeWithText("720p").performClick()
        compose.onAllNodesWithText("Save limits")[0].performScrollTo().performClick()
        rig.await("720p  ▾")
        compose.waitUntil(12_000) {
            rig.settle()
            savedDefaults != null && compose.onAllNodesWithText("Save limits")[0].fetchSemanticsNode().config
                .contains(androidx.compose.ui.semantics.SemanticsProperties.Disabled)
        }
    }

    private fun loadDanaAfterSave(retry: Boolean = false, height: Int = 480) {
        save720p()
        val remote = sourceHeight(height)
        savedDefaults = remote
        val effective = Json.parseToJsonElement(remote).jsonObject.getValue("source_default")
        danaSnapshot = """{"limits":null,"effective":$effective,"generation":19}"""
        compose.onNodeWithText(if (retry) "Reload limits" else "Load more recipients").performScrollTo().performClick()
        compose.waitUntil(12_000) {
            rig.settle()
            compose.onAllNodesWithText("Limits").fetchSemanticsNodes().size == 5
        }
        compose.onNodeWithText("Up to ${height}p").assertExists()
        // On retry Dana precedes Rob. On the second page she follows him.
        compose.onAllNodesWithText("Limits")[if (retry) 3 else 4].performScrollTo().performClick()
        rig.await("Limits for Dana's Cinema")
        compose.onNode(hasClickAction() and hasText("Set for this share")).performScrollTo().performClick()
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun newPageConfirmsInheritedLimitsAfterSavingDefaults() {
        management(paginate = true)
        loadDanaAfterSave()
        rig.await("Use my default (480p)")
        compose.onNodeWithText("Up to 480p").assertExists()
        compose.onNodeWithText("480p  ▾").assertExists()
        assertEquals(2, defaultsReads.get())
        assertEquals(0, shareWrites.get())
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun retryOfFirstShareReadChecksCurrentDefaultsAfterLocalSave() {
        management(failDana = true)
        rig.await("Reload limits")
        loadDanaAfterSave(retry = true)
        rig.await("Use my default (480p)")
        compose.onNodeWithText("Up to 480p").assertExists()
        assertEquals(2, defaultsReads.get())
        assertEquals(0, shareWrites.get())
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun lateConfirmationFromSecondPageCannotOverwriteNextSave() {
        management(paginate = true, holdCheck = true)
        loadDanaAfterSave(height = 1440)
        assertTrue(started.await(5, java.util.concurrent.TimeUnit.SECONDS))
        compose.onNodeWithText("720p  ▾").performScrollTo().performClick()
        compose.onNodeWithText("480p").performClick()
        compose.onAllNodesWithText("Save limits")[0].performScrollTo().performClick()
        rig.await("Up to 480p")
        finishRead.countDown()
        rig.await("Use my default (480p)")
        compose.onNodeWithText("Up to 480p").assertExists()
        assertEquals(2, defaultsReads.get())
        assertEquals(0, shareWrites.get())
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun failedPageConfirmationRecoversWithoutLosingDraft() {
        management(paginate = true)
        rejectNextRead = true
        loadDanaAfterSave()
        rig.await("Reload playback limits to see inherited values.")
        compose.onNodeWithText("Reload limits").performScrollTo().performClick()
        rig.await("Use my default (480p)")
        compose.onNodeWithText("Up to 480p").assertExists()
        compose.onNodeWithText("Limits for Dana's Cinema").assertExists()
        assertEquals(3, defaultsReads.get())
        assertEquals(0, shareWrites.get())
    }

    private fun management(
        holdDana: Boolean = false, holdDefaults: Boolean = false, holdCheck: Boolean = false,
        paginate: Boolean = false, failDana: Boolean = false,
    ) {
        var rejectDana = failDana
        val calls = java.util.concurrent.CopyOnWriteArrayList<String>()
        val http = com.sun.net.httpserver.HttpServer.create(java.net.InetSocketAddress("127.0.0.1", 0), 0)
        if (holdDana || holdDefaults || holdCheck) {
            workers = java.util.concurrent.Executors.newFixedThreadPool(3)
            http.executor = workers
        }
        http.createContext("/") { exchange ->
            val path = exchange.requestURI.path
            calls += path
            if (rejectDana && path.endsWith("/${id("dana")}/limits")) {
                rejectDana = false
                exchange.sendResponseHeaders(503, -1)
                exchange.close()
                return@createContext
            }
            if (exchange.requestMethod == "PUT" && exchange.requestURI.path.endsWith("/limits") &&
                !exchange.requestURI.path.endsWith("/sharing/limits")) shareWrites.incrementAndGet()
            if (exchange.requestMethod == "GET" && exchange.requestURI.path.endsWith("/sharing/limits")) {
                defaultsReads.incrementAndGet()
            }
            if (rejectNextRead && exchange.requestMethod == "GET" && exchange.requestURI.path.endsWith("/sharing/limits")) {
                rejectNextRead = false
                exchange.sendResponseHeaders(503, -1)
                exchange.close()
                return@createContext
            }
            if ((holdDefaults && defaultsReads.get() == 1 || holdCheck && defaultsReads.get() == 2) &&
                exchange.requestMethod == "GET" && exchange.requestURI.path.endsWith("/sharing/limits") && started.count > 0L) {
                val snapshot = endpoint(exchange.requestURI.path)
                started.countDown()
                check(finishRead.await(30, java.util.concurrent.TimeUnit.SECONDS))
                val bytes = snapshot.toByteArray()
                exchange.responseHeaders.add("Content-Type", "application/json")
                exchange.sendResponseHeaders(200, bytes.size.toLong())
                exchange.responseBody.use { it.write(bytes) }
                return@createContext
            }
            if (holdDana && exchange.requestMethod == "GET" && exchange.requestURI.path.endsWith("/${id("dana")}/limits")) {
                // Capture the old server response here. The local defaults PUT must finish first.
                started.countDown()
                check(finishRead.await(30, java.util.concurrent.TimeUnit.SECONDS))
            }
            if (exchange.requestMethod == "PUT" && exchange.requestURI.path.endsWith("/sharing/limits")) {
                savedDefaults = exchange.requestBody.bufferedReader().use { it.readText() }
            }
            if (exchange.requestMethod == "PUT" && exchange.requestURI.path.endsWith("/${id("rob")}/limits")) {
                changes += Json.parseToJsonElement(exchange.requestBody.bufferedReader().use { it.readText() }).jsonObject
                if (changes.size == 1) {
                    exchange.sendResponseHeaders(409, -1)
                    exchange.close()
                    return@createContext
                }
            }
            val bytes = when {
                !paginate || !path.endsWith("/sharing/exports") -> endpoint(path)
                exchange.requestURI.query == "after=${id("rob")}" -> endpoint(path, listOf("dana"))
                else -> endpoint(path, listOf("rob"), next = id("rob"))
            }.toByteArray()
            exchange.responseHeaders.add("Content-Type", "application/json")
            exchange.sendResponseHeaders(200, bytes.size.toLong())
            exchange.responseBody.use { it.write(bytes) }
        }
        http.start()
        server = http
        Session.origin = "http://127.0.0.1:${http.address.port}"
        Session.token = "fixture"
        rig.host { PlurxTheme(ThemeId.Classic, mode) { Surface { SharedSharingManagementScreen {} } } }
        try {
            compose.waitUntil(12_000) {
                rig.settle()
                compose.onAllNodesWithText("Limits").fetchSemanticsNodes().size == (if (holdDana || paginate || failDana) 4 else 5)
            }
        } catch (timeout: Throwable) {
            val words = compose.onAllNodes(hasText("", substring = true)).fetchSemanticsNodes().map {
                it.config.getOrNull(androidx.compose.ui.semantics.SemanticsProperties.Text)
            }
            throw AssertionError("Sharing management routes $calls visible $words", timeout)
        }
        rig.settle()
    }

    @org.junit.After fun close() {
        finishRead.countDown()
        server?.stop(0)
        workers?.shutdownNow()
        Session.token = ""
    }

    private fun capture(name: String, row: String) {
        compose.onNodeWithText("This server's endpoints").performScrollTo()
        compose.onNodeWithText(row).performScrollTo()
        rig.settle()
        for (theme in listOf(Appearance.Dark, Appearance.Light)) {
            compose.runOnIdle { mode = theme }
            rig.settle()
            val root = compose.activity.window.decorView
            val bitmap = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
            root.draw(android.graphics.Canvas(bitmap))
            out?.let { folder ->
                folder.mkdirs()
                File(folder, "$name-${theme.name.lowercase()}.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
        }
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun openEditorSeesNewerShareWhenOldDefaultsArriveLast() {
        danaSnapshot = """{"limits":null,"effective":{"max_height":720},"generation":18}"""
        management(holdDefaults = true)
        assertTrue(started.await(5, java.util.concurrent.TimeUnit.SECONDS))
        compose.onAllNodesWithText("Limits")[3].performScrollTo().performClick()
        rig.await("Limits for Dana's Cinema")
        compose.onNode(hasClickAction() and hasText("Set for this share")).performScrollTo().performClick()
        rig.await("Reload playback limits to see inherited values.")
        compose.onNodeWithText("Up to 720p").assertExists()
        savedDefaults = sourceHeight(720)
        finishRead.countDown()
        rig.await("Use my default (720p)")
        compose.onNodeWithText("Up to 720p").assertExists()
        compose.onNodeWithText("Limits for Dana's Cinema").assertExists()
        compose.onNodeWithText("Use my default (1080p)  ▾").assertDoesNotExist()
        assertEquals(2, defaultsReads.get())
        assertEquals(0, shareWrites.get())
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun lateInitialInheritedShareUsesTheReconfirmedUnchangedDefaults() {
        savedDefaults = sourceHeight(720)
        management(holdDana = true)
        assertTrue(started.await(5, java.util.concurrent.TimeUnit.SECONDS))
        rig.await("720p  ▾")
        compose.onNodeWithText("Up to 720p").assertDoesNotExist()
        finishRead.countDown()
        compose.waitUntil(12_000) { rig.settle(); compose.onAllNodesWithText("Limits").fetchSemanticsNodes().size == 5 }
        // The share response was stale. A second GET of the already displayed 720p
        // defaults must supersede it even without a click or a change to the snapshot.
        rig.await("Up to 720p")
        compose.onAllNodesWithText("Limits")[3].performScrollTo().performClick()
        rig.await("Limits for Dana's Cinema")
        compose.onNode(hasClickAction() and hasText("Set for this share")).performScrollTo().performClick()
        rig.await("Use my default (720p)")
        compose.onNodeWithText("Up to 720p").assertExists()
        assertEquals(2, defaultsReads.get())
        assertEquals(0, shareWrites.get())
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun lateInitialDefaultsCannotReplaceTheCurrentShareResponse() {
        danaSnapshot = """{"limits":null,"effective":{"max_height":720},"generation":1}"""
        management(holdDefaults = true)
        assertTrue(started.await(5, java.util.concurrent.TimeUnit.SECONDS))
        // The initial GET has already read 1080p. A second admin set 720p before
        // this share was read. Hold the old snapshot until the share is visible.
        compose.onNodeWithText("Up to 720p").assertExists()
        savedDefaults = sourceHeight(720)
        finishRead.countDown()
        rig.await("720p  ▾")
        compose.onNodeWithText("Up to 720p").assertExists()
        compose.onAllNodesWithText("Limits")[3].performScrollTo().performClick()
        rig.await("Limits for Dana's Cinema")
        compose.onNode(hasClickAction() and hasText("Set for this share")).performScrollTo().performClick()
        rig.await("Use my default (720p)")
        compose.onNodeWithText("Up to 720p").assertExists()
        assertEquals(0, shareWrites.get())
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun confirmingAnInitialConflictCannotOverwriteANewerDefaultsPut() {
        danaSnapshot = """{"limits":null,"effective":{"max_height":720},"generation":18}"""
        management(holdCheck = true)
        assertTrue(started.await(5, java.util.concurrent.TimeUnit.SECONDS))
        // The confirming GET has the old panel's 1080p. While the GET is outstanding
        // the local administrator commits a different default.
        save720p()
        finishRead.countDown()
        rig.await("Up to 720p")
        compose.onAllNodesWithText("Limits")[3].performScrollTo().performClick()
        rig.await("Limits for Dana's Cinema")
        compose.onNode(hasClickAction() and hasText("Set for this share")).performScrollTo().performClick()
        rig.await("Use my default (720p)")
        compose.onNodeWithText("Use my default (1080p)  ▾").assertDoesNotExist()
        assertEquals(2, defaultsReads.get())
        assertEquals(0, shareWrites.get())
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun delayedShareReadCannotUndoANewerDefaultsSave() {
        management(holdDana = true)
        assertTrue(started.await(5, java.util.concurrent.TimeUnit.SECONDS))
        save720p()
        finishRead.countDown()
        compose.waitUntil(12_000) { rig.settle(); compose.onAllNodesWithText("Limits").fetchSemanticsNodes().size == 5 }
        compose.onAllNodesWithText("Limits")[3].performScrollTo().performClick()
        rig.await("Limits for Dana's Cinema")
        compose.onNode(hasClickAction() and hasText("Set for this share")).performScrollTo().performClick()
        rig.await("Use my default (720p)")
        compose.onAllNodesWithText("Up to 720p").assertCountEquals(1)
        compose.onNodeWithText("Limits for Dana's Cinema").assertExists()
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun failedDefaultsReconciliationRecomputesSiblingsOnRecovery() {
        management()
        compose.onAllNodesWithText("Limits")[3].performScrollTo().performClick()
        rig.await("Limits for Dana's Cinema")
        compose.onNode(hasClickAction() and hasText("Set for this share")).performScrollTo().performClick()
        // Keep an unsubmitted explicit choice while another row reloads its generation.
        compose.onNodeWithText("Use my default (1080p)  ▾").performScrollTo().performClick()
        compose.onNodeWithText("480p").performClick()
        compose.onAllNodesWithText("Limits")[3].performScrollTo().performClick()
        rig.await("Limits for Rob's Cinema")
        compose.onAllNodesWithText("Use my default")[1].performScrollTo().performClick()
        compose.onAllNodesWithText("Save limits")[2].performScrollTo().performClick()
        rig.await("Reload limits")
        savedDefaults = buildJsonObject {
            put("source_default", buildJsonObject { put("max_height", 720) })
            put("receiver_default", buildJsonObject { put("max_bitrate_kbps", 40000) })
        }.toString()
        remoteShare = """{"limits":{"max_height":2160},"effective":{"max_height":2160},"generation":4}"""
        rejectNextRead = true
        compose.onNodeWithText("Reload limits").performScrollTo().performClick()
        rig.await("Reload playback limits to see inherited values.")
        compose.onNodeWithText("Reload limits").performScrollTo().performClick()
        rig.await("720p  ▾")
        compose.onNodeWithText("Limits for Dana's Cinema").assertExists()
        compose.onNodeWithText("480p  ▾").assertExists()
        compose.onAllNodesWithText("Up to 720p").assertCountEquals(1)
        compose.onNodeWithText("Up to 4K").assertExists()
        assertEquals(listOf("3"), changes.map { it.getValue("generation").jsonPrimitive.content })
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun saveDefaultsUpdatesExistingSummaryWithoutClosingTheEditor() {
        management()
        compose.onAllNodesWithText("Limits")[3].performScrollTo().performClick()
        rig.await("Limits for Dana's Cinema")
        compose.onNode(hasClickAction() and hasText("Set for this share")).performScrollTo().performClick()
        compose.onNodeWithText("Use my default (1080p)  ▾").performScrollTo().assertExists()
        compose.onAllNodesWithText("1080p  ▾")[0].performScrollTo().performClick()
        compose.onNodeWithText("720p").performClick()
        compose.onAllNodesWithText("Save limits")[0].performScrollTo().performClick()
        rig.await("Use my default (720p)  ▾")
        compose.onAllNodesWithText("Up to 720p").assertCountEquals(1)
        compose.onNodeWithText("Limits for Dana's Cinema").assertExists()
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun summariesIncludeSingleFieldPoliciesFromTheOtherServer() {
        rig.host { PlurxTheme(ThemeId.Classic, mode) { Surface {
            androidx.compose.foundation.layout.Column {
                listOf(SharedLimits(max_streams = 1), SharedLimits(allow_dv_processing = false),
                    SharedLimits(when_over_limit = "dont_offer"), SharedLimits()).forEach { policy ->
                    ShareLimitsSummary("Maya", false, ShareLimitsReply(effective = SharedLimits(max_height = 720),
                        generation = 1uL, source_limits = sharingJson.encodeToJsonElement(policy)))
                }
            }
        } } }
        rig.settle()
        for (fact in listOf("1 stream", "DV processing", "Don't offer", "No limits")) {
            compose.onAllNodesWithText(fact).assertCountEquals(1)
        }
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun newerShareRepliesWinAfterConflictReloadAndOverrideReset() {
        management()
        fun remote(height: Int, generation: Int, override: Boolean) {
            savedDefaults = buildJsonObject {
                put("source_default", buildJsonObject { put("max_height", height) })
                put("receiver_default", buildJsonObject { put("max_bitrate_kbps", 40000) })
            }.toString()
            remoteShare = buildJsonObject {
                put("generation", generation)
                put("limits", if (override) buildJsonObject { put("max_streams", 1) } else JsonNull)
                put("effective", buildJsonObject {
                    put("max_height", height)
                    if (override) put("max_streams", 1)
                })
            }.toString()
        }
        fun reset() {
            compose.onAllNodesWithText("Limits")[4].performScrollTo().performClick()
            rig.await("Limits for Rob's Cinema")
            compose.onNodeWithText("Use my default").performScrollTo().performClick()
            compose.onAllNodesWithText("Save limits")[1].performScrollTo().performClick()
        }
        remote(720, 4, true)
        reset()
        rig.await("Reload limits")
        compose.onNodeWithText("Reload limits").performScrollTo().performClick()
        rig.await("Up to 720p")
        compose.onAllNodesWithText("Limits")[4].performScrollTo().performClick()
        rig.await("Use my default (720p)")
        remote(480, 5, false)
        compose.onNodeWithText("Use my default").performScrollTo().performClick()
        compose.onAllNodesWithText("Save limits")[1].performScrollTo().performClick()
        rig.await("Up to 480p")
        // Both the reset share and the existing default-backed share now inherit 480p.
        compose.onAllNodesWithText("Up to 480p").assertCountEquals(2)
        compose.onNodeWithText("480p  ▾").assertExists()
        assertEquals(listOf("3", "4"), changes.map { it.getValue("generation").jsonPrimitive.content })
        assertTrue(changes.all { it.getValue("limits") == JsonNull })
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h1400dp-port-mdpi")
    fun managementPages() {
        management()
        capture("01", "Playback limits")
        capture("03", "Libraries shared with you")
        compose.onAllNodesWithText("Limits")[4].performScrollTo().performClick()
        rig.await("Limits for Rob's Cinema")
        capture("02", "Libraries you are sharing")
    }

    @Test @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
    fun tvTraversesManagementEditors() {
        management()
        fun reach(label: String) {
            val route = mutableListOf<String>()
            repeat(35) {
                if (route.lastOrNull() != rig.focused) route.add(rig.focused)
                if (label in rig.focused) return
                if (label == "Convert it on this server" && "Don't offer it" in rig.focused) {
                    rig.press(Key.DirectionLeft)
                    assertTrue(rig.focused.contains(label))
                    return
                }
                rig.press(Key.DirectionDown)
            }
            fail("Remote path $route stopped on the way to $label")
        }
        assertEquals("Back", rig.focused)
        reach("Convert it on this server")
        rig.press(Key.DirectionRight)
        assertTrue(rig.focused.contains("Don't offer it"))
        rig.press(Key.DirectionCenter)
        reach("Viewers")
        rig.press(Key.DirectionRight)
        assertEquals("Limits", rig.focused)
        rig.press(Key.DirectionCenter)
        rig.await("Limits for Maya's Cinema")
        reach("Use my default")
        rig.press(Key.DirectionRight)
        assertTrue(rig.focused.contains("Set for this share"))
        rig.press(Key.DirectionCenter)
        reach("Cancel")
        rig.press(Key.DirectionCenter)
        rig.settle()
        reach("Libraries")
        rig.press(Key.DirectionRight)
        assertEquals("Limits", rig.focused)
        rig.press(Key.DirectionCenter)
        rig.await("Limits for Dana's Cinema")
        reach("Use my default")
    }
}
