package tv.plurx.app.livetv

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.double
import kotlinx.serialization.json.float
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.Net

/**
 * `tests/playback/live-tv-guide-cases.json` is the same fixture the web and
 * Apple suites read. Three reducers, one truth: if this file and
 * `tests/web/live-tv.test.js` disagree, one of the clients is lying about what
 * is on.
 */
class LiveTvGuideTest {
    private val fixture = checkNotNull(
        javaClass.classLoader?.getResource("live-tv-guide-cases.json"),
    ) { "tests/playback/live-tv-guide-cases.json is not on the JVM test classpath" }
        .readText()

    private val cases: JsonObject = Json.parseToJsonElement(fixture).jsonObject
    private val guide: LiveTvGuide = Net.json.decodeFromString(cases.getValue("guide").toString())
    private val lineup: List<LiveTvChannel> =
        Net.json.decodeFromString(cases.getValue("lineup").toString())

    @Test
    fun airingAnswersEverySharedNowNextProgressCase() {
        val rows = cases.getValue("programme_at").jsonArray
        assertTrue("the fixture lost its airing cases", rows.isNotEmpty())
        rows.forEach { element ->
            val row = element.jsonObject
            val name = row.getValue("name").jsonPrimitive.content
            val expect = row.getValue("expect").jsonObject
            val answer = LiveTvGuideReducer.airing(
                guide,
                row.getValue("channel").jsonPrimitive.content,
                row.getValue("now").jsonPrimitive.long,
            )
            assertEquals(name, expect["now_title"]?.jsonPrimitive?.contentOrNullSafe(), answer.now?.title)
            assertEquals(name, expect["next_title"]?.jsonPrimitive?.contentOrNullSafe(), answer.next?.title)
            val wanted = expect["progress"]?.jsonPrimitive?.doubleOrNullSafe()
            if (wanted == null) {
                assertNull(name, answer.progress)
            } else {
                assertEquals(name, wanted, (answer.progress ?: Float.NaN).toDouble(), 1e-6)
            }
        }
    }

    /**
     * The station-logo rule is the web's, transcribed. Until 2026-10-04 it
     * lived only in the web page, outside this fixture — which is how both
     * native guides shipped without logos and no suite noticed.
     */
    @Test
    fun stationLogoAnswersEverySharedCase() {
        val logos = cases.getValue("station_logo").jsonObject
        val match = logos.getValue("match").jsonArray
        val values = logos.getValue("values").jsonArray
        assertTrue("the fixture lost its station-logo cases", match.isNotEmpty() && values.isNotEmpty())
        match.forEach { element ->
            val row = element.jsonObject
            assertEquals(
                row.getValue("name").jsonPrimitive.content,
                row.getValue("expect").jsonPrimitive.contentOrNullSafe(),
                LiveTvGuideReducer.stationLogoUrl(guide, row.getValue("channel").jsonPrimitive.content),
            )
        }
        val cold = logos.getValue("no_guide").jsonObject
        assertEquals(
            cold.getValue("name").jsonPrimitive.content,
            cold.getValue("expect").jsonPrimitive.contentOrNullSafe(),
            LiveTvGuideReducer.stationLogoUrl(null, cold.getValue("channel").jsonPrimitive.content),
        )
        values.forEach { element ->
            val row = element.jsonObject
            val single = LiveTvGuide(
                channels = listOf(
                    LiveTvGuideChannel(
                        id = "logo",
                        guide_number = "0.1",
                        image_url = row["image_url"]?.jsonPrimitive?.contentOrNullSafe(),
                    ),
                ),
            )
            assertEquals(
                row.getValue("name").jsonPrimitive.content,
                row.getValue("expect").jsonPrimitive.contentOrNullSafe(),
                LiveTvGuideReducer.stationLogoUrl(single, "logo"),
            )
        }
    }

    /**
     * Reducer cases cannot see whether a screen draws what the reducer says.
     * The logo rule once existed on the web alone and both native guides
     * shipped without it, so the wiring is pinned too: every surface that
     * names a station draws [LiveTvStationChip] with the guide's logo.
     */
    @Test
    fun everyStationSurfaceDrawsTheGuideLogo() {
        fun source(name: String): String = listOf(
            java.io.File("app/src/main/java/tv/plurx/app/livetv/$name"),
            java.io.File("src/main/java/tv/plurx/app/livetv/$name"),
            java.io.File("clients/android/app/src/main/java/tv/plurx/app/livetv/$name"),
        ).firstOrNull(java.io.File::isFile)?.readText() ?: error("$name source not found")
        val guideUi = source("LiveTvGuideUi.kt")
        val screen = source("LiveTvScreen.kt")
        fun chips(text: String) = text.split("LiveTvStationChip(").size - 1
        assertEquals("list row and grid header", 2, chips(guideUi.substringAfter("fun LiveTvChannelRow(")))
        assertTrue("the grid header draws the row's logo", guideUi.contains("row.logo?.let { logo ->"))
        assertTrue(
            "browser row, focused details, picture badges and fullscreen overlay",
            chips(screen) >= 5,
        )
        assertEquals(
            "both channel lists pass the logo",
            2,
            screen.split("logo = controller.stationLogo(channel)").size - 1,
        )
    }

    /**
     * Coil keeps no record of failures; without this a blocked logo host is
     * asked again on every recomposition of a 50-row guide.
     */
    @Test
    fun aFailedStationLogoBacksOffAndASuccessClearsIt() {
        val address = "https://example.invalid/backoff-${System.nanoTime()}.png"
        assertTrue("an address never tried is loaded", LiveTvStationLogos.shouldLoad(address, 1_000))
        LiveTvStationLogos.failed(address, nowMs = 1_000)
        assertTrue(
            "a failure backs off",
            !LiveTvStationLogos.shouldLoad(address, 1_000 + LiveTvStationLogos.FAILURE_RETRY_MS - 1),
        )
        assertTrue(
            "and is tried again once the window has passed",
            LiveTvStationLogos.shouldLoad(address, 1_000 + LiveTvStationLogos.FAILURE_RETRY_MS),
        )
        LiveTvStationLogos.succeeded(address)
        assertTrue("a success clears the failure", LiveTvStationLogos.shouldLoad(address, 1_001))
        assertTrue("and draws from the first frame next time", LiveTvStationLogos.wasDecoded(address))
    }

    /** The grid header draws the logo the layout carries, row by row. */
    @Test
    fun gridRowsCarryTheirStationLogo() {
        val grid = cases.getValue("grid").jsonObject
        val layout = LiveTvGuideReducer.gridLayout(
            guide = guide,
            channels = lineup,
            window = LiveTvGuideWindow(
                grid.getValue("window").jsonObject.getValue("start").jsonPrimitive.long,
                grid.getValue("window").jsonObject.getValue("end").jsonPrimitive.long,
            ),
            now = grid.getValue("now").jsonPrimitive.long,
            pxPerSlot = grid.getValue("px_per_slot").jsonPrimitive.float,
        )
        layout.rows.forEach { row ->
            assertEquals(row.channel.id, LiveTvGuideReducer.stationLogoUrl(guide, row.channel.id), row.logo)
        }
        assertEquals("https://example.invalid/cbs.png", layout.rows.first { it.channel.id == "2.1" }.logo)
        assertNull(layout.rows.first { it.channel.id == "4.1" }.logo)
    }

    @Test
    fun gridLayoutPlacesEveryCellWhereTheSharedCasesSay() {
        val grid = cases.getValue("grid").jsonObject
        val window = LiveTvGuideWindow(
            grid.getValue("window").jsonObject.getValue("start").jsonPrimitive.long,
            grid.getValue("window").jsonObject.getValue("end").jsonPrimitive.long,
        )
        val now = grid.getValue("now").jsonPrimitive.long
        val expect = grid.getValue("expect").jsonObject
        val layout = LiveTvGuideReducer.gridLayout(
            guide = guide,
            channels = lineup,
            window = window,
            now = now,
            slotSeconds = grid.getValue("slot_seconds").jsonPrimitive.long,
            pxPerSlot = grid.getValue("px_per_slot").jsonPrimitive.float,
        )
        assertEquals(expect.getValue("now_line_x").jsonPrimitive.float, layout.nowX!!, 1e-4f)
        assertEquals(expect.getValue("total_width").jsonPrimitive.float, layout.totalWidth, 1e-4f)
        assertEquals("a channel never loses its row", lineup.size, layout.rows.size)
        expect.getValue("rows").jsonArray.forEach { element ->
            val wanted = element.jsonObject
            val channelId = wanted.getValue("channel").jsonPrimitive.content
            val row = layout.rows.first { it.channel.id == channelId }
            val cells = wanted.getValue("cells").jsonArray
            assertEquals(channelId, cells.size, row.cells.size)
            cells.forEachIndexed { index, cellElement ->
                val cell = cellElement.jsonObject
                val actual = row.cells[index]
                val where = "$channelId/${cell.getValue("title").jsonPrimitive.content}"
                assertEquals(where, cell.getValue("title").jsonPrimitive.content, actual.programme.title)
                assertEquals(where, cell.getValue("left").jsonPrimitive.float, actual.left, 1e-4f)
                assertEquals(where, cell.getValue("width").jsonPrimitive.float, actual.width, 1e-4f)
                assertEquals(where, cell.getValue("airing").jsonPrimitive.boolean, actual.airing)
                assertEquals(where, cell.getValue("clipped").jsonPrimitive.boolean, actual.clipped)
            }
            // Geometry the fixture cannot state row by row: cells advance and
            // never overlap, so a grid can never draw two programmes over one
            // another.
            var edge = -Float.MAX_VALUE
            row.cells.forEach { cell ->
                assertTrue("$channelId: cells overlap", cell.left >= edge - 1e-4f)
                assertTrue("$channelId: a zero-width cell", cell.width > 0f)
                edge = cell.left + cell.width
            }
        }
        // A lineup channel the guide does not carry keeps its row, empty.
        assertTrue(layout.rows.first { it.channel.id == "68.1" }.cells.isEmpty())
        assertEquals(4, LiveTvGuideReducer.gridSlots(window, LiveTvGuideReducer.SLOT_SECONDS).size)
        assertNotNull(LiveTvGuideReducer.guideEnds(guide, "11.1", window))
        assertNull(LiveTvGuideReducer.guideEnds(guide, "7.1", window))
    }

    @Test
    fun filteringAndChannelAdjacencyAnswerTheSharedCases() {
        val now = cases.getValue("grid").jsonObject.getValue("now").jsonPrimitive.long
        cases.getValue("filters").jsonArray.forEach { element ->
            val row = element.jsonObject
            val name = row.getValue("name").jsonPrimitive.content
            val opts = row.getValue("opts").jsonObject
            val visible = LiveTvGuideReducer.filter(
                channels = lineup,
                guide = guide,
                options = LiveTvChannelFilter(
                    query = opts.getValue("query").jsonPrimitive.content,
                    favoritesOnly = opts.getValue("filter").jsonPrimitive.content == "favorites",
                    hideProtected = opts.getValue("hide_protected").jsonPrimitive.boolean,
                ),
                now = now,
            )
            assertEquals(
                name,
                row.getValue("expect").jsonArray.map { it.jsonPrimitive.content },
                visible.map { it.id },
            )
        }
        cases.getValue("adjacent").jsonArray.forEach { element ->
            val row = element.jsonObject
            assertEquals(
                row.getValue("name").jsonPrimitive.content,
                row.getValue("expect").jsonPrimitive.contentOrNullSafe(),
                LiveTvGuideReducer.adjacent(
                    row.getValue("visible").jsonArray.map { it.jsonPrimitive.content },
                    row.getValue("current").jsonPrimitive.content,
                    row.getValue("delta").jsonPrimitive.int,
                ),
            )
        }
    }

    @Test
    fun aGuideThatIsOffOrEmptyIsARenderedStateRatherThanAFailure() {
        val empty = LiveTvGuide()
        assertEquals(false, empty.hasProgrammes)
        assertEquals(LiveTvAiring(), LiveTvGuideReducer.airing(empty, "7.1", 1789000800))
        assertEquals(LiveTvAiring(), LiveTvGuideReducer.airing(null, "7.1", 0))
        // Every channel still renders, with a row and no cells, and filtering
        // still works with no guide behind it.
        val window = LiveTvGuideReducer.window(1789000800)
        val layout = LiveTvGuideReducer.gridLayout(empty, lineup, window, 1789000800, pxPerSlot = 240f)
        assertEquals(lineup.size, layout.rows.size)
        assertTrue(layout.rows.all { it.cells.isEmpty() })
        assertEquals(
            listOf("7.1"),
            LiveTvGuideReducer
                .filter(lineup, empty, LiveTvChannelFilter(query = "wabc"), 0)
                .map { it.id },
        )
    }

    @Test
    fun verticalGuideFocusKeepsItsUtcAnchorAcrossDifferentProgrammeLengths() {
        fun cell(start: Long, end: Long, title: String) = LiveTvGridCell(
            LiveTvProgramme(start, end, title), 0f, 100f, airing = false, clipped = false,
        )
        val layout = LiveTvGridLayout(
            rows = listOf(
                LiveTvGridRow(lineup[0], listOf(cell(0, 3_600, "Hour"))),
                LiveTvGridRow(lineup[1], listOf(cell(0, 1_800, "Early"), cell(1_800, 2_700, "Short"), cell(2_700, 5_400, "Long"))),
                LiveTvGridRow(lineup[2], listOf(cell(0, 1_200, "A"), cell(1_200, 2_400, "B"), cell(2_400, 3_600, "C"))),
            ),
            totalWidth = 480f,
            nowX = null,
        )
        val first = LiveTvGuideReducer.moveGuideFocus(
            layout,
            LiveTvGuideFocusTarget(lineup[0].id, 0),
            anchorTime = 3_000,
            direction = LiveTvGuideFocusDirection.Down,
        )
        assertEquals(2_700L, first.target?.programmeStart)
        val second = LiveTvGuideReducer.moveGuideFocus(
            layout,
            checkNotNull(first.target),
            anchorTime = first.anchorTime,
            direction = LiveTvGuideFocusDirection.Down,
        )
        assertEquals(2_400L, second.target?.programmeStart)
        assertEquals(3_000L, second.anchorTime)
    }

    @Test
    fun guideFocusReachesHeadersEmptyRowsAndTheToolbarBoundary() {
        val layout = LiveTvGridLayout(
            rows = listOf(
                LiveTvGridRow(
                    lineup[0],
                    listOf(LiveTvGridCell(LiveTvProgramme(0, 1_800, "Now"), 0f, 100f, false, false)),
                ),
                LiveTvGridRow(lineup[1], emptyList()),
            ),
            totalWidth = 320f,
            nowX = null,
        )
        val cell = LiveTvGuideFocusTarget(lineup[0].id, 0)
        val header = LiveTvGuideReducer.moveGuideFocus(
            layout, cell, 900, LiveTvGuideFocusDirection.Left,
        )
        assertEquals(true, header.target?.channelHeader)
        val empty = LiveTvGuideReducer.moveGuideFocus(
            layout, cell, 900, LiveTvGuideFocusDirection.Down,
        )
        assertEquals(lineup[1].id, empty.target?.channelId)
        assertEquals(null, empty.target?.programmeStart)
        assertEquals(false, empty.target?.channelHeader)
        assertTrue(
            LiveTvGuideReducer.moveGuideFocus(
                layout, cell, 900, LiveTvGuideFocusDirection.Up,
            ).toolbarBoundary,
        )
    }

    @Test
    fun aGuideComingOnScreenFocusesThePlaceLastUsedElseWhatTheWatchedChannelShows() {
        fun cell(start: Long, end: Long, airing: Boolean = false) =
            LiveTvGridCell(LiveTvProgramme(start, end, "P$start"), 0f, 100f, airing, false)
        val layout = LiveTvGridLayout(
            rows = listOf(
                LiveTvGridRow(lineup[0], listOf(cell(0, 1_800), cell(1_800, 3_600, airing = true))),
                LiveTvGridRow(lineup[1], listOf(cell(0, 2_400, airing = true), cell(2_400, 4_800))),
                LiveTvGridRow(lineup[2], emptyList()),
            ),
            totalWidth = 320f,
            nowX = null,
        )
        fun arrive(restored: LiveTvGuideFocusTarget?, anchor: Long? = null, watched: String? = null) =
            LiveTvGuideReducer.arrivalFocus(layout, restored, anchor, watched)
        val header = LiveTvGuideFocusTarget(lineup[1].id, channelHeader = true)
        assertEquals(header, arrive(header, watched = lineup[0].id))
        assertEquals(LiveTvGuideFocusTarget(lineup[1].id, 2_400), arrive(LiveTvGuideFocusTarget(lineup[1].id, 2_400)))
        // The window moved on: the programme standing at the same time.
        assertEquals(LiveTvGuideFocusTarget(lineup[1].id, 2_400), arrive(LiveTvGuideFocusTarget(lineup[1].id, 9_000), anchor = 3_000))
        // Nothing used yet, or that channel is gone: what the watched channel shows now, else the first.
        assertEquals(LiveTvGuideFocusTarget(lineup[1].id, 0), arrive(null, watched = lineup[1].id))
        assertEquals(LiveTvGuideFocusTarget(lineup[0].id, 1_800), arrive(LiveTvGuideFocusTarget("gone", 0)))
        assertEquals(LiveTvGuideFocusTarget(lineup[2].id), arrive(null, watched = lineup[2].id))
        assertEquals(null, LiveTvGuideReducer.arrivalFocus(layout.copy(rows = emptyList()), header, null, null))

        // Programmes that load after the guide opened replace the empty tile focus was on.
        val second = layout.rows[1]
        assertEquals(LiveTvGuideFocusTarget(lineup[1].id, 0), LiveTvGuideReducer.keptFocus(second, LiveTvGuideFocusTarget(lineup[1].id), null))
        assertEquals(LiveTvGuideFocusTarget(lineup[1].id, 2_400), LiveTvGuideReducer.keptFocus(second, LiveTvGuideFocusTarget(lineup[1].id, 9_000), 3_000))
        assertEquals(header, LiveTvGuideReducer.keptFocus(second, header, null))
        val empty = LiveTvGuideFocusTarget(lineup[2].id)
        assertEquals(empty, LiveTvGuideReducer.keptFocus(layout.rows[2], empty, null))
    }

    @Test
    fun theGuideWireShapeIgnoresFieldsThisClientShouldNotSee() {
        // `Net.json` ignores unknown keys, which is what lets a server grow a
        // field without breaking an older build — and what keeps a credential
        // the server must never send from becoming a field here if it did.
        val decoded: LiveTvGuide = Net.json.decodeFromString(
            """
            {"source":"hdhomerun","freshness":"fresh","age_seconds":412,"fetched_at":1789000000,
             "window":{"start":1788996400,"end":1789086400},"refresh_error":null,
             "matched_channels":12,"lineup_channels":12,"device_auth":"MUST-NOT-BE-READ",
             "channels":[{"id":"7.1","guide_number":"7.1","affiliate":"ABC",
               "programmes":[{"start":1789000800,"end":1789002600,"title":"City Beat",
                 "episode_title":"Pier 40","episode":"S3E14","filters":["News"]}]}]}
            """.trimIndent(),
        )
        assertEquals(12, decoded.matched_channels)
        assertEquals("ABC", decoded.channels.first().affiliate)
        assertEquals("Pier 40", decoded.channels.first().programmes.first().episode_title)
        assertTrue(decoded.hasProgrammes)
    }
}

private fun kotlinx.serialization.json.JsonPrimitive.contentOrNullSafe(): String? =
    if (this is kotlinx.serialization.json.JsonNull) null else content

private fun kotlinx.serialization.json.JsonPrimitive.doubleOrNullSafe(): Double? =
    if (this is kotlinx.serialization.json.JsonNull) null else double
