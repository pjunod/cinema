package tv.plurx.app.ui

import android.view.accessibility.AccessibilityManager
import androidx.activity.ComponentActivity
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotDisplayed
import androidx.compose.ui.test.assertLeftPositionInRootIsEqualTo
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Item
import tv.plurx.app.data.LibraryPresentation
import tv.plurx.app.data.Page
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.ViewerPreferences
import tv.plurx.app.ui.components.LocalTvFocusStyle
import tv.plurx.app.ui.components.TvFocusStyle
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * The real library screen: a phone's toolbar leaves with the posters and comes
 * back, a television's stays, and a television starts on the first poster in
 * Grid and in Rows.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = PHONE)
class LibraryToolbarScreenTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    private lateinit var input: InputModeManager
    private var presentation by mutableStateOf(LibraryPresentation.Grid)

    @After fun stopPaging() = scope.cancel()

    private fun show(presentation: LibraryPresentation, count: Long = 120, letters: Int = 1, remote: Boolean = false, shellStart: Dp = 0.dp, focus: TvFocusStyle = TvFocusStyle.Standard, titles: Job? = null) {
        this.presentation = presentation
        val all = (0 until letters).flatMap { letter ->
            val word = if (letter == 0) "Alpha" else "${'A' + letter}lpha"
            (1L..count / letters).map { Item(id = letter * 1000 + it, kind = "movie", title = "$word %03d".format(it), sort_title = "${word.lowercase()} %03d".format(it)) }
        }
        val pager = LibraryPager(listOf(1), "title", scope) { _, offset, _ -> titles?.join(); Page(all.drop(offset).take(200), total = all.size) }
        compose.setContent {
            input = LocalInputModeManager.current
            // Buttons and posters take focus only outside touch mode.
            if (remote) SideEffect { useKeys() }
            PlurxTheme {
                CompositionLocalProvider(LocalShellStartInset provides shellStart, LocalTvFocusStyle provides focus) {
                    LibraryScreen(
                        listOf(1), "Movies", ViewerPreferences(posterSize = PosterSize.Small, libraryPresentation = this@LibraryToolbarScreenTest.presentation),
                        "movie", { pager }, {}, {},
                    )
                }
            }
        }
        if (titles != null) return
        awaitTitles()
    }

    private fun awaitTitles() {
        compose.waitUntil(UI_WAIT_MS) { compose.onAllNodesWithText("Alpha 001").fetchSemanticsNodes().isNotEmpty() }
        compose.waitForIdle()
    }

    @OptIn(ExperimentalComposeUiApi::class)
    private fun useKeys() { input.requestInputMode(InputMode.Keyboard) }

    private fun drag(dp: Int) {
        val pixels = dp * compose.density.density
        compose.onRoot().performTouchInput {
            swipe(start = center, end = center.copy(y = center.y + pixels), durationMillis = 600)
        }
        compose.waitForIdle()
    }

    @Test fun aPhoneToolbarLeavesWithThePostersAndReturnsOnTheWayBack() {
        show(LibraryPresentation.Grid)
        compose.onNodeWithContentDescription("Back").assertIsDisplayed()
        repeat(4) { drag(-300) }
        compose.onNodeWithContentDescription("Back").assertIsNotDisplayed()
        compose.onNodeWithText("Sort").assertIsNotDisplayed()
        drag(200)
        // Back at once, with the first posters still far above.
        compose.onNodeWithText("Alpha 001").assertDoesNotExist()
        compose.onNodeWithContentDescription("Back").assertIsDisplayed()
        compose.onNodeWithText("Sort").assertIsDisplayed()
    }

    @Test fun focusMovingIntoAHiddenToolbarBringsItBack() {
        show(LibraryPresentation.Grid)
        drag(-250)
        compose.onNodeWithContentDescription("Back").assertIsNotDisplayed()
        compose.runOnIdle { useKeys() }
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Find a title").performSemanticsAction(SemanticsActions.RequestFocus)
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Find a title").assertIsDisplayed()
        // It holds the focused control on screen while the posters move on.
        drag(-250)
        compose.onNodeWithContentDescription("Find a title").assertIsDisplayed()
    }

    @Test fun switchingTheViewKeepsTheToolbarThatHoldsFocus() {
        show(LibraryPresentation.Grid, letters = 20)
        compose.runOnIdle { useKeys() }
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Find a title").performSemanticsAction(SemanticsActions.RequestFocus)
        compose.runOnIdle { presentation = LibraryPresentation.Rows }
        compose.waitForIdle()
        compose.onNodeWithContentDescription("View all A · 6").assertExists()
        repeat(2) { drag(-300) }
        compose.onNodeWithContentDescription("Find a title").assertIsDisplayed()
    }

    @Test @Config(qualifiers = SIDEWAYS_PHONE) fun aSidewaysPhoneToolbarLeavesAndReturns() {
        show(LibraryPresentation.Grid)
        repeat(4) { drag(-150) }
        compose.onNodeWithContentDescription("Back").assertIsNotDisplayed()
        drag(120)
        compose.onNodeWithContentDescription("Back").assertIsDisplayed()
    }

    @Test @Config(qualifiers = TABLET) fun aTabletToolbarStays() {
        show(LibraryPresentation.Grid)
        repeat(4) { drag(-300) }
        compose.onNodeWithText("Alpha 001").assertDoesNotExist()
        compose.onNodeWithContentDescription("Back").assertIsDisplayed()
    }

    @Test fun aPhoneToolbarLeavesInRowsToo() {
        show(LibraryPresentation.Rows, letters = 20)
        repeat(2) { drag(-300) }
        compose.onNodeWithContentDescription("Back").assertIsNotDisplayed()
        drag(200)
        compose.onNodeWithContentDescription("Back").assertIsDisplayed()
    }

    @Test fun aScreenReaderKeepsThePhoneToolbar() {
        val manager = compose.activity.getSystemService(AccessibilityManager::class.java)
        shadowOf(manager).setTouchExplorationEnabled(true)
        show(LibraryPresentation.Grid)
        repeat(4) { drag(-300) }
        compose.onNodeWithText("Alpha 001").assertDoesNotExist()
        compose.onNodeWithContentDescription("Back").assertIsDisplayed()
    }

    @Test fun titlesThatAlreadyFitLeaveThePhoneToolbarAlone() {
        show(LibraryPresentation.Grid, count = 2)
        drag(-250)
        compose.onNodeWithContentDescription("Back").assertIsDisplayed()
    }

    // Two rows that overflow this screen by less than the toolbar is tall.
    @Test @Config(qualifiers = "w360dp-h680dp-xhdpi") fun aListWithLittleRoomScrollsUnderAWholeToolbar() {
        show(LibraryPresentation.Grid, count = 4)
        val back = compose.onNodeWithContentDescription("Back").getUnclippedBoundsInRoot()
        val poster = firstPoster().getUnclippedBoundsInRoot()
        repeat(2) { drag(-250) }
        assertTrue(firstPoster().getUnclippedBoundsInRoot().top < poster.top)
        assertEquals(back, compose.onNodeWithContentDescription("Back").getUnclippedBoundsInRoot())
    }

    @Test fun aHiddenToolbarStaysHiddenWhenItsHeightChanges() {
        val collapse = LibraryToolbarCollapse { Float.POSITIVE_INFINITY }
        assertEquals(0, collapse.layOut(100, held = false))
        collapse.onPreScroll(Offset(0f, -500f), NestedScrollSource.UserInput)
        assertEquals(100, collapse.layOut(100, held = false))
        assertEquals(180, collapse.layOut(180, held = false))
        assertEquals(60, collapse.layOut(60, held = false))
    }

    @Test @Config(qualifiers = TELEVISION) fun returningToBackIsNotUndoneOnceTheViewerHasLeftIt() {
        val titles = Job()
        show(LibraryPresentation.Rows, remote = true, titles = titles)
        compose.mainClock.advanceTimeBy(500)
        compose.onNodeWithContentDescription("Back").assertIsFocused()
        compose.onNodeWithContentDescription("Find a title").performSemanticsAction(SemanticsActions.RequestFocus)
        compose.waitForIdle()
        titles.complete()
        awaitTitles()
        compose.onNodeWithContentDescription("Back").performSemanticsAction(SemanticsActions.RequestFocus)
        compose.mainClock.advanceTimeBy(500)
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Back").assertIsFocused()
    }

    @Test @Config(qualifiers = TELEVISION) fun aMarqueeTelevisionStartsOnTheFirstPosterInRows() {
        show(LibraryPresentation.Rows, remote = true, focus = TvFocusStyle.Marquee)
        compose.mainClock.advanceTimeBy(200)
        compose.waitForIdle()
        compose.onNodeWithText("Alpha 001").assertIsFocused()
    }

    @Test @Config(qualifiers = TELEVISION) fun aTelevisionToolbarStays() {
        show(LibraryPresentation.Grid)
        repeat(4) { drag(-200) }
        compose.onNodeWithText("Alpha 001").assertDoesNotExist()
        compose.onNodeWithContentDescription("Back").assertIsDisplayed()
    }

    @Test @Config(qualifiers = TELEVISION) fun aTelevisionStartsOnTheFirstPosterInTheGrid() {
        show(LibraryPresentation.Grid, remote = true)
        compose.mainClock.advanceTimeBy(200)
        compose.waitForIdle()
        compose.onNodeWithText("Alpha 001").assertIsFocused()
    }

    @Test @Config(qualifiers = TELEVISION) fun aTelevisionStartsOnTheFirstPosterInRows() {
        show(LibraryPresentation.Rows, remote = true)
        compose.mainClock.advanceTimeBy(200)
        compose.waitForIdle()
        compose.onNodeWithText("Alpha 001").assertIsFocused()
    }

    private fun firstPoster() = compose.onAllNodesWithTag("poster-artwork", useUnmergedTree = true)[0]

    @Test @Config(qualifiers = TELEVISION) fun televisionRowsStartInsideTheSafeArea() {
        show(LibraryPresentation.Rows)
        firstPoster().assertLeftPositionInRootIsEqualTo(56.dp)
    }

    @Test @Config(qualifiers = TELEVISION) fun televisionRowsAddNoMarginBesideASideMenu() {
        show(LibraryPresentation.Rows, shellStart = 88.dp)
        firstPoster().assertLeftPositionInRootIsEqualTo(20.dp)
    }

    @Test fun phoneRowsKeepTheirMargin() {
        show(LibraryPresentation.Rows)
        firstPoster().assertLeftPositionInRootIsEqualTo(20.dp)
    }

    private fun focusGrowth(style: TvFocusStyle): Float {
        show(LibraryPresentation.Grid, remote = true, focus = style)
        compose.mainClock.advanceTimeBy(1_000)
        compose.waitForIdle()
        compose.onNodeWithText("Alpha 001").assertIsFocused()
        // By size, not place: a raised poster is listed after its neighbours.
        val widths = compose.onAllNodesWithTag("poster-artwork", useUnmergedTree = true).fetchSemanticsNodes().map { it.boundsInRoot.width }
        return widths.max() / widths.min()
    }

    @Test @Config(qualifiers = TELEVISION) fun aFocusedMarqueePosterGrowsNoMoreThanTheContractAllows() {
        assertEquals(1.06f, focusGrowth(TvFocusStyle.Marquee), 0.01f)
    }

    @Test @Config(qualifiers = TELEVISION) fun otherLayoutsKeepTheirPosterFocus() {
        assertEquals(1.08f, focusGrowth(TvFocusStyle.Standard), 0.01f)
    }
}

private const val PHONE = "w360dp-h780dp-xhdpi"
private const val SIDEWAYS_PHONE = "w780dp-h360dp-land-xhdpi"
private const val TABLET = "w1280dp-h800dp-land-xhdpi"
private const val TELEVISION = "w960dp-h540dp-land-television-xhdpi-notouch"
