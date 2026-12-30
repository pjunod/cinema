package tv.plurx.app.ui

import androidx.compose.material3.Text
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import tv.plurx.app.TelevisionRemote
import tv.plurx.app.TelevisionSurface
import tv.plurx.app.data.Item
import tv.plurx.app.data.LibraryPresentation
import tv.plurx.app.data.Page
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.ViewerPreferences
import tv.plurx.app.ui.components.TvButton

/** The production library inside a real NavHost: open a title, press Back, and be on that title again. */
class LibraryReturnFocusTest {
    @get:Rule val compose = createComposeRule()
    private val remote = TelevisionRemote(compose)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    @Before fun connect() = remote.connect()
    @After fun stop() = scope.cancel()

    private fun open(presentation: LibraryPresentation) {
        val all = (1L..120L).map { id ->
            Item(id = id, kind = "movie", title = "Fixture %04d".format(id), sort_title = "fixture %04d".format(id), year = 1990 + (id / 12).toInt())
        }
        val pager = LibraryPager(listOf(7), "title", scope) { _, offset, _ -> Page(all.drop(offset), total = all.size) }
        compose.setContent {
            TelevisionSurface {
                val nav = rememberNavController()
                NavHost(nav, "library") {
                    composable("library") {
                        LibraryScreen(
                            libraryIds = listOf(7), title = "Controlled library",
                            preferences = ViewerPreferences(posterSize = PosterSize.Small, libraryPresentation = presentation), kind = "movie",
                            pagerFactory = { pager }, onOpenItem = { nav.navigate("title/$it") }, onBack = {},
                        )
                    }
                    composable("title/{id}") { entry ->
                        TvButton(onClick = {}) { Text("Play title ${entry.arguments?.getString("id")}") }
                    }
                }
            }
        }
        remote.awaitFocus("a library arrives on its first title") { it.contains("Fixture 0001") }
    }

    private fun openAndReturn() {
        val title = remote.focused()
        remote.select()
        compose.waitUntil(5_000) { !remote.focused().contains("Fixture") }
        remote.back()
        remote.awaitFocus("Back from a title returns to $title") { it == title }
        remote.settle()
        remote.awaitFocus("and stays there") { it == title }
    }

    @Test fun backFromATitleReturnsToThatTitleInTheGrid() {
        open(LibraryPresentation.Grid)
        remote.right()
        remote.awaitFocus("Right moves along the grid") { it.contains("Fixture 0002") }
        openAndReturn()
    }

    @Test fun backFromATitleDeepInTheGridReturnsToThatTitle() {
        open(LibraryPresentation.Grid)
        repeat(4) { remote.down() }
        remote.right()
        openAndReturn()
    }

    @Test fun backFromATitleReturnsToThatTitleInRows() {
        open(LibraryPresentation.Rows)
        remote.right()
        remote.awaitFocus("Right moves along the row") { it.contains("Fixture 0002") }
        openAndReturn()
    }
}
