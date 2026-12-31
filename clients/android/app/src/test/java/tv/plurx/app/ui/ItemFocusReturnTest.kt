package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.performSemanticsAction
import androidx.navigation.NavHostController
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowLooper
import tv.plurx.app.data.Item
import tv.plurx.app.data.LibraryPresentation
import tv.plurx.app.data.Page
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.SearchResponse
import tv.plurx.app.data.ViewerPreferences
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * A television goes back to the poster it opened: in a library, in Grid and in
 * Rows, in a row's "View all" page and in search results. The page is left and
 * returned to through a navigation host, so what is saved is what a real page saves.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class ItemFocusReturnTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var input: InputModeManager
    private lateinit var nav: NavHostController

    @After fun stop() = scope.cancel()

    private fun titles(count: Int) = (0 until 26).flatMap { letter ->
        (1..count / 26).map { Item(id = letter * 1000L + it, kind = "movie", title = "${'A' + letter}lpha %03d".format(it), sort_title = "${'a' + letter}lpha %03d".format(it)) }
    }

    private fun library(presentation: LibraryPresentation, pagers: () -> LibraryPager) {
        host {
            LibraryScreen(
                listOf(1), "Movies", ViewerPreferences(posterSize = PosterSize.Small, libraryPresentation = presentation), "movie",
                { pagers() }, onOpenItem = { nav.navigate("detail") }, onBack = {},
            )
        }
        waitFor("Alpha 001")
    }

    private fun pager() = titles(1_040).let { all ->
        LibraryPager(listOf(1), "title", scope) { _, offset, _ -> Page(all.drop(offset).take(200), total = all.size) }
    }

    private fun host(page: @androidx.compose.runtime.Composable () -> Unit) {
        compose.setContent {
            input = LocalInputModeManager.current
            SideEffect { useKeys() }
            nav = rememberNavController()
            PlurxTheme {
                NavHost(nav, "page") {
                    composable("page") { page() }
                    composable("detail") { androidx.compose.material3.Text("The title page") }
                }
            }
        }
    }

    @OptIn(ExperimentalComposeUiApi::class)
    private fun useKeys() { input.requestInputMode(InputMode.Keyboard) }

    private fun waitFor(text: String) {
        compose.waitUntil(UI_WAIT_MS) { ShadowLooper.idleMainLooper(); compose.onAllNodesWithText(text).fetchSemanticsNodes().isNotEmpty() }
        settle()
    }

    private fun settle() {
        compose.mainClock.advanceTimeBy(1_000)
        compose.waitForIdle()
    }

    /** Opens a title with the remote, watches it, and comes back. */
    private fun openAndReturn(title: String) {
        compose.onNodeWithText(title).performSemanticsAction(SemanticsActions.RequestFocus)
        compose.onNodeWithText(title).assertIsFocused()
        compose.onNodeWithText(title).performSemanticsAction(SemanticsActions.OnClick)
        waitFor("The title page")
        compose.runOnIdle { nav.popBackStack() }
        waitFor(title)
        compose.onNodeWithText(title).assertIsFocused()
        assertEquals(1, compose.onAllNodes(isFocused()).fetchSemanticsNodes().size)
    }

    private fun scrollTo(title: String) = compose.onNode(hasScrollToIndexAction() and hasAnyDescendant(hasText("Alpha 001"))).performScrollToNode(hasText(title))

    @Test fun aGridReturnsToTheOpenedPoster() {
        val shared = pager()
        library(LibraryPresentation.Grid) { shared }
        compose.onNodeWithText("Alpha 001").assertIsFocused()
        scrollTo("Clpha 020")
        openAndReturn("Clpha 020")
    }

    @Test fun rowsReturnToTheOpenedPoster() {
        val shared = pager()
        library(LibraryPresentation.Rows) { shared }
        compose.onNodeWithText("Alpha 001").assertIsFocused()
        // Page one ends at E. Wait until the background grouping has reached
        // the rendered rows, not just until the pager has received page two.
        val rows = hasScrollToIndexAction() and hasAnyDescendant(hasText("Alpha 001")) and hasAnyDescendant(hasText("Blpha 001"))
        val hasSixthRow = SemanticsMatcher("group F at index 5") {
            it.config.getOrNull(SemanticsProperties.IndexForKey)?.invoke("F") == 5
        }
        compose.waitUntil(UI_WAIT_MS) {
            ShadowLooper.idleMainLooper()
            compose.onAllNodes(rows and hasSixthRow).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(rows).performScrollToIndex(5)
        openAndReturn("Flpha 003")
    }

    @Test fun aGridWhoseTitlesLeftMemoryStillReturnsToTheOpenedPoster() {
        // Another library took the one pager the view model keeps.
        library(LibraryPresentation.Grid) { pager() }
        compose.waitForIdle()
        scrollTo("Clpha 020")
        openAndReturn("Clpha 020")
    }

    private fun viewModel(answer: (String) -> Any): AppViewModel {
        val app = ApplicationProvider.getApplicationContext<Application>()
        tv.plurx.app.data.offline.OfflineDownloads.initialize(app)
        tv.plurx.app.data.offline.OfflineBooks.initialize(app)
        val vm = AppViewModel(app)
        compose.waitUntil(UI_WAIT_MS) { ShadowLooper.idleMainLooper(); vm.phase.value != Phase.Loading }
        val api = java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(tv.plurx.app.data.PlurxApi::class.java)) { _, method, _ -> answer(method.name) }
        AppViewModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(vm, api)
        return vm
    }

    @Test fun aRowsViewAllPageStartsOnItsFirstPosterAndReturnsToTheOpenedOne() {
        val items = titles(52)
        val vm = viewModel { name -> if (name == "rowItems") Page(items, total = items.size) else error(name) }
        host { RowScreen(vm, 7, "Picked for tonight", onOpenItem = { nav.navigate("detail") }, onBack = {}) }
        waitFor("Alpha 001")
        compose.onNodeWithText("Alpha 001").assertIsFocused()
        openAndReturn("Clpha 002")
    }

    @Test fun searchReturnsToTheOpenedResultWithoutLosingTheResults() {
        val items = titles(26)
        var searches = 0
        val vm = viewModel { name -> if (name == "search") { searches++; SearchResponse(items) } else error(name) }
        host { SearchScreen(vm, onOpenItem = { nav.navigate("detail") }, onBack = {}) }
        settle()
        compose.onNode(hasSetTextAction()).assertIsFocused()
        compose.onNode(hasSetTextAction()).performTextInput("alpha")
        waitFor("Alpha 001")
        assertTrue(searches >= 1)
        openAndReturn("Clpha 001")
    }
}
