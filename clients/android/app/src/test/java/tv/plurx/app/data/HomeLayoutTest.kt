package tv.plurx.app.data

import kotlinx.serialization.encodeToString
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** docs/features/HOME-LIBRARY-PLACEMENT.md: what Home draws and what Customize Home saves. */
class HomeLayoutTest {
    private val json = Net.json

    private val share = "6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01"
    private val sharedNine = "shared:$share:9"

    private val rowsBody = """
        {"layout":[
          {"key":"shortcuts","kind":"shortcuts"},
          {"key":"row:12","kind":"row","row_id":12},
          {"key":"continue_watching","kind":"builtin","row_id":null},
          {"key":"library:1","kind":"library","library_id":1},
          {"key":"coming_soon","kind":"builtin"},
          {"key":"mystery","kind":"builtin","extra":1},
          {"key":"row:99","kind":"row","row_id":99},
          {"key":"$sharedNine","kind":"shared_library","import_id":"$share","library_id":"9","source_name":"Lakehouse"},
          {"key":"libraries","kind":"builtin"},
          {"key":"recently_added","kind":"builtin"}],
         "shortcuts":[
          {"key":"library:4","kind":"library","library_id":4,"title":"Home videos","library_kind":"homevideos"},
          {"key":"$sharedNine","kind":"shared_library","import_id":"$share","library_id":"9","source_name":"Lakehouse"},
          {"key":"dest:live_tv","kind":"destination"},
          {"key":"dest:recordings","kind":"destination"},
          {"key":"dest:holodeck","kind":"destination"},
          {"key":"row:12","kind":"row","row_id":12,"title":"Date night"}],
         "rows":{"12":{"title":"Date night","total":38,"future":true,"items":[{"id":5,"kind":"movie","title":"A","new_field":"x"}]}},
         "unknown_top":1}
    """.trimIndent()

    private val layoutBody = """
        {"entries":[
          {"key":"shortcuts","hidden":false},
          {"key":"continue_watching","hidden":false},
          {"key":"coming_soon","hidden":false},
          {"key":"row:12","hidden":false},
          {"key":"library:1","hidden":false},
          {"key":"library:4","hidden":true},
          {"key":"$sharedNine","hidden":true}],
         "shortcuts":["library:4","dest:holodeck","dest:live_tv"],
         "libraries":[
          {"key":"library:1","scope":"local","library_id":1,"name":"Movies","kind":"movies","place":"row"},
          {"key":"library:4","scope":"local","library_id":4,"name":"Home videos","kind":"homevideos","place":"shortcut"},
          {"key":"$sharedNine","scope":"shared","import_id":"$share","library_id":"9","source_name":"Lakehouse","place":"off"}],
         "destinations":["dest:live_tv","dest:recordings","dest:channels"],
         "source":"household","rows":[{"id":12,"title":"Date night","matching":0,"spec":{}}],
         "can_manage_household":false,"is_admin":false}
    """.trimIndent()

    private fun editor(features: Features = Features()) = HomeEditor(json.decodeFromString<HomeLayout>(layoutBody), features)

    private fun HomeEditor.hidden(key: String) = entries.single { it.key == key }.hidden

    @Test fun homeRowsDecodeWithStringSharedIds() {
        val rows = json.decodeFromString<HomeRows>(rowsBody)
        assertEquals(10, rows.layout.size)
        assertEquals("Lakehouse", rows.layout[7].source_name)
        assertEquals("Date night", rows.shortcuts.last().title)
        assertEquals(5L, rows.rows.getValue("12").items.single().id)
        assertEquals(setOf(sharedNine), sharedRowKeys(rows))
        assertEquals(setOf(sharedNine), sharedTileKeys(rows))
    }

    @Test fun sectionsFollowTheLayoutAndIgnoreTheLegacyLibrariesEntry() {
        val rows = json.decodeFromString<HomeRows>(rowsBody)
        val sections = homeSections(rows, listOf(Library(1, "Movies", "movies"), Library(2, "Shows", "shows")))
        // `libraries`, coming_soon, an unknown key and a row without its titles draw nothing;
        // library 2 is not in the layout, so it has no row.
        assertEquals(listOf("shortcuts", "row:12", "continue_watching", "library:1", sharedNine, "recently_added"), sections.map { it.key })
        assertEquals(HomeSection.LibraryRow(1), sections[3])
        assertTrue(sections[4] is HomeSection.SharedRow)
    }

    @Test fun anEmptyShortcutsRowAndAnEmptyLayoutDrawNothing() {
        assertTrue(homeSections(HomeRows(layout = listOf(HomeLayoutEntry("shortcuts", "shortcuts"))), emptyList()).isEmpty())
        assertTrue(homeSections(HomeRows(), listOf(Library(1, "Movies", "movies"))).isEmpty())
    }

    @Test fun beforeTheAnswerNoLibraryIsARowAndAfterAFailureHomeIsTheStandardHome() {
        val libraries = listOf(Library(1, "Movies", "movies"), Library(2, "Shows", "shows"))
        assertEquals(DEFAULT_HOME_BUILTINS, homeSections(null, libraries).map { it.key })
        assertEquals(
            DEFAULT_HOME_BUILTINS + listOf("library:1", "library:2"),
            homeSections(null, libraries, failed = true).map { it.key },
        )
    }

    @Test fun tilesCarryTheirWordsAndLeaveOutWhatCannotBeOpened() {
        val rows = json.decodeFromString<HomeRows>(rowsBody)
        val libraries = listOf(Library(4, "Home videos", "homevideos"))
        val named = mapOf(sharedNine to SharedName("Docs", "Lakehouse"))
        val tiles = shortcutTiles(rows.shortcuts, libraries, named, Features(recordings = false))
        assertEquals(listOf("library:4", sharedNine, "dest:live_tv", "row:12"), tiles.map { it.key })
        assertEquals(listOf("On this server", "From Lakehouse", null, null), tiles.map { it.line })
        // With the row's titles, its tile says how many it holds and pictures them.
        val counted = shortcutTiles(rows.shortcuts, libraries, named, Features(), rows = rows.rows).single { it.key == "row:12" }
        assertEquals("38 titles", counted.line)
        assertEquals(emptyList<Item>(), counted.artwork)
        val one = mapOf("12" to HomeRow("Date night", 1, listOf(Item(5, kind = "movie", title = "A", poster = "/p"))))
        val single = shortcutTiles(rows.shortcuts, libraries, named, Features(), rows = one).single { it.key == "row:12" }
        assertEquals("1 title", single.line)
        assertEquals(listOf(5L), single.artwork.map { it.id })
        assertEquals(ShortcutTarget.Row(12, "Date night"), tiles.last().target)
        // Before the other server has said the library's name, the tile is the server's.
        val unnamed = shortcutTiles(rows.shortcuts, libraries, mapOf(sharedNine to SharedName("", "Lakehouse")), Features())
        assertEquals("Lakehouse", unnamed[1].title)
        assertNull(unnamed[1].line)
        assertTrue(shortcutTiles(rows.shortcuts, libraries, named, Features(shared_libraries = false)).none { it.key == sharedNine })
    }

    @Test fun aTilePicturesUpToThreePostersOrOneWidePicture() {
        fun item(id: Long, kind: String, poster: String? = "/p$id", backdrop: String? = null) =
            Item(id, kind = kind, title = "$id", poster = poster, backdrop = backdrop)
        fun pictured(vararg items: Item) = shortcutArtwork(items.toList()).map { it.id }
        // Titles without artwork are skipped; a backdrop counts.
        assertEquals(
            listOf(2L, 3L, 5L),
            pictured(item(1, "movie", null), item(2, "movie"), item(3, "show", null, "/b"), item(4, "video"), item(5, "book"), item(6, "audiobook")),
        )
        assertEquals(listOf(2L), pictured(item(1, "video", null), item(2, "video"), item(3, "movie")))
        assertEquals(listOf(1L), pictured(item(1, "folder"), item(2, "folder")))
        assertEquals(listOf(1L), pictured(item(1, "photo")))
        assertEquals(emptyList<Long>(), pictured(item(1, "movie", null)))
        assertEquals(emptyList<Long>(), pictured())
    }

    @Test fun aShortcutOnlySharedLibraryIsNotARow() {
        val rows = HomeRows(
            layout = listOf(HomeLayoutEntry("shortcuts", "shortcuts")),
            shortcuts = listOf(HomeShortcut(sharedNine, "shared_library")),
        )
        assertEquals(listOf("shortcuts"), homeSections(rows, emptyList()).map { it.key })
        assertTrue(sharedRowKeys(rows).isEmpty())
        assertEquals(setOf(sharedNine), sharedTileKeys(rows))
    }

    @Test fun aLibrarysPlaceFollowsFromShortcutsAndItsEntry() {
        val editor = editor()
        assertEquals(HomePlace.Row, editor.place("library:1"))
        assertEquals(HomePlace.Shortcut, editor.place("library:4"))
        assertEquals(HomePlace.Off, editor.place(sharedNine))
        assertNull(editor.commonPlace)
        assertEquals("You are using the household default.", editor.statusLine)
    }

    @Test fun eachPlaceIsSentAsTheContractSays() {
        val start = editor()
        val row = start.setPlace("library:4", HomePlace.Row)
        assertEquals(false, row.hidden("library:4"))
        assertTrue("library:4" !in row.body().shortcuts)
        val shortcut = start.setPlace("library:1", HomePlace.Shortcut)
        assertEquals(true, shortcut.hidden("library:1"))
        assertEquals(listOf("library:4", "dest:holodeck", "dest:live_tv", "library:1"), shortcut.body().shortcuts)
        val off = start.setPlace("library:4", HomePlace.Off)
        assertEquals(true, off.hidden("library:4"))
        assertEquals(listOf("dest:holodeck", "dest:live_tv"), off.body().shortcuts)
    }

    @Test fun setAllPlacesEveryLibraryLocalAndShared() {
        val keys = listOf("library:1", "library:4", sharedNine)
        val rows = editor().setAll(HomePlace.Row)
        assertEquals(HomePlace.Row, rows.commonPlace)
        assertTrue(keys.none { rows.hidden(it) || it in rows.shortcuts })
        val tiles = editor().setAll(HomePlace.Shortcut)
        assertTrue(keys.all { tiles.hidden(it) && it in tiles.shortcuts })
        // Tiles that are not libraries stay.
        val off = editor().setAll(HomePlace.Off)
        assertTrue(keys.all { off.hidden(it) })
        assertEquals(listOf("dest:holodeck", "dest:live_tv"), off.shortcuts)
    }

    @Test fun theBodyAlwaysSaysHiddenAndShortcuts() {
        assertEquals(
            """{"entries":[{"key":"library:1","hidden":false}],"shortcuts":[]}""",
            json.encodeToString(HomeLayoutBody(listOf(HomeEntry("library:1", false)), emptyList())),
        )
        // Unchanged, it is what the server sent, the destination this app does not know included.
        val body = editor().body()
        assertEquals(json.decodeFromString<HomeLayout>(layoutBody).entries, body.entries)
        assertEquals(listOf("library:4", "dest:holodeck", "dest:live_tv"), body.shortcuts)
    }

    @Test fun theRowsListHoldsBuiltInsCustomRowsAndRowLibraries() {
        val editor = editor()
        assertEquals(listOf("shortcuts", "continue_watching", "coming_soon", "row:12", "library:1"), editor.rowKeys())
        assertEquals("No titles match it right now", editor.detail("row:12"))
        val moved = editor.moveRow("library:1", -1)
        assertEquals(listOf("shortcuts", "continue_watching", "coming_soon", "library:1", "row:12"), moved.rowKeys())
        assertEquals(moved.rowKeys(), moved.moveRow("shortcuts", -1).rowKeys())
        // A library's row switched off is Off; a built-in stays listed, hidden.
        val off = editor.setShown("library:1", false)
        assertEquals(HomePlace.Off, off.place("library:1"))
        assertTrue("library:1" !in off.rowKeys())
        val hidden = editor.setShown("continue_watching", false)
        assertTrue(hidden.hidden("continue_watching"))
        assertTrue("continue_watching" in hidden.rowKeys())
    }

    @Test fun shortcutsAreReorderedRemovedAndAdded() {
        val editor = editor(Features(recordings = false))
        assertEquals(listOf("library:4", "dest:holodeck", "dest:live_tv"), editor.shortcuts)
        assertEquals(listOf("dest:channels", "row:12"), editor.addable())
        assertEquals(listOf("library:4", "dest:live_tv", "dest:holodeck"), editor.moveShortcut("dest:live_tv", -1).shortcuts)
        val removed = editor.removeShortcut("library:4")
        assertEquals(HomePlace.Off, removed.place("library:4"))
        assertEquals(listOf("dest:holodeck", "dest:live_tv", "row:12"), removed.addShortcut("row:12").shortcuts)
    }

    @Test fun aShortcutThatCannotBeOfferedStaysListedAndCanBeRemoved() {
        val editor = editor(Features(live_tv = false, shared_libraries = false)).setPlace(sharedNine, HomePlace.Shortcut)
        assertEquals(listOf("library:4", "dest:holodeck", "dest:live_tv", sharedNine), editor.body().shortcuts)
        assertEquals(listOf("dest:holodeck", "dest:live_tv", sharedNine), editor.shortcuts.filter(editor::unavailable))
        assertEquals("Not available right now", editor.detail("dest:live_tv"))
        assertTrue("dest:live_tv" !in editor.removeShortcut("dest:live_tv").shortcuts)
        // A server that is away.
        val away = editor.copy(features = Features(), away = setOf(sharedNine))
        assertTrue(away.unavailable(sharedNine))
        assertEquals(HomePlace.Off, away.removeShortcut(sharedNine).place(sharedNine))
    }

    @Test fun aSharedLibraryIsNamedByItsServerUntilItAnswers() {
        val editor = editor()
        assertEquals("Lakehouse", editor.title(sharedNine))
        assertEquals("From Lakehouse", editor.detail(sharedNine))
        assertEquals("Docs", editor.copy(shared = mapOf(sharedNine to SharedName("Docs", "Lakehouse"))).title(sharedNine))
    }
}
