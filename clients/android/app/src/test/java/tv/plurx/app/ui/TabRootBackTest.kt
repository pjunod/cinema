package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.pressKey
import androidx.navigation.NavHostController
import androidx.navigation.compose.rememberNavController
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.MainNav
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * Back on the production navigation host, in every layout: a tab's first page
 * goes to the shell's navigation on a television and to Home everywhere, the
 * app closes only from Home, and a first page draws no Back control.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w408dp-h900dp-port-xhdpi")
class TabRootBackTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private lateinit var vm: AppViewModel
    private lateinit var nav: NavHostController
    private lateinit var input: InputModeManager
    private lateinit var layout: ViewerLayout

    @Before
    fun setUp() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        tv.plurx.app.data.offline.OfflineDownloads.initialize(app)
        tv.plurx.app.data.offline.OfflineBooks.initialize(app)
        vm = AppViewModel(app)
    }

    private fun show(layout: ViewerLayout) {
        choose(layout)
        compose.setContent {
            input = LocalInputModeManager.current
            nav = rememberNavController()
            PlurxTheme {
                Surface(color = MaterialTheme.colorScheme.background) {
                    MainNav(vm, MutableStateFlow(null), {}, MutableStateFlow(null), {}, controller = nav)
                }
            }
        }
        compose.waitForIdle()
    }

    /** The view model's own work runs on the main looper, which the Compose rule does not drive. */
    private fun settled(condition: () -> Boolean) = compose.waitUntil(UI_WAIT_MS) {
        org.robolectric.shadows.ShadowLooper.idleMainLooper()
        condition()
    }

    /** Through the setting itself, after the saved preferences have loaded over the defaults. */
    private fun choose(layout: ViewerLayout) {
        this.layout = layout
        settled { vm.phase.value != Phase.Loading }
        compose.runOnIdle { vm.setLayout(layout) }
        settled { vm.preferences.value.layout == layout }
        compose.waitForIdle()
    }

    private val primaries = listOf("home", "libraries", "search", "live-tv", "recordings", "library-channels", "downloads", "settings")
    private fun open(tab: String) {
        assertEquals(layout, vm.preferences.value.layout)
        compose.runOnIdle { nav.navigatePrimary(tab, primaries) }
        compose.waitForIdle()
        assertEquals(tab, primaryOf(nav.currentDestination?.route, primaries))
    }

    private fun systemBack() {
        compose.runOnIdle { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
    }

    private val route get() = nav.currentDestination?.route

    @OptIn(ExperimentalComposeUiApi::class)
    private fun useKeys() {
        compose.runOnIdle { input.requestInputMode(InputMode.Keyboard) }
        compose.waitForIdle()
    }

    private fun backGoesHomeFromEveryTab(layout: ViewerLayout) {
        show(layout)
        listOf("search", "settings", "downloads").forEach { tab ->
            open(tab)
            assertEquals("$tab: a tab's first page draws no Back", 0, compose.onAllNodesWithContentDescription("Back").fetchSemanticsNodes().size)
            systemBack()
            assertEquals(tab, "home", route)
            assertFalse(tab, compose.activity.isFinishing)
        }
        systemBack()
        assertTrue("Back on Home leaves the app", compose.activity.isFinishing)
    }

    @Test fun aPhoneTabGoesHomeInMarquee() = backGoesHomeFromEveryTab(ViewerLayout.Marquee)
    @Test fun aPhoneTabGoesHomeInMeridian() = backGoesHomeFromEveryTab(ViewerLayout.Meridian)
    @Test fun aPhoneTabGoesHomeInEncore() = backGoesHomeFromEveryTab(ViewerLayout.Encore)

    /**
     * Standard has no tabs, so a tab's first page left by a change of layout
     * has nothing else on screen to leave it by. Changing back takes the
     * control away again.
     */
    private fun aRootLeftBehindByALayoutChangeHasItsBackControl() {
        show(ViewerLayout.Encore)
        open("settings")
        fun backs() = compose.onAllNodesWithContentDescription("Back").fetchSemanticsNodes().size
        assertEquals(0, backs())
        choose(ViewerLayout.Standard)
        assertEquals("settings", route)
        assertEquals(1, backs())
        choose(ViewerLayout.Marquee)
        assertEquals(0, backs())
        choose(ViewerLayout.Standard)
        compose.onAllNodesWithContentDescription("Back").onFirst().performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        assertEquals("home", route)
        assertFalse(compose.activity.isFinishing)
        compose.runOnIdle { nav.navigate("settings") }
        compose.waitForIdle()
        systemBack()
        assertEquals("home", route)
        systemBack()
        assertTrue("Back on Home leaves the app", compose.activity.isFinishing)
    }

    @Test fun aRootLeftBehindOnAPhoneHasItsBackControlInStandard() = aRootLeftBehindByALayoutChangeHasItsBackControl()
    @Test @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun aRootLeftBehindOnATelevisionHasItsBackControlInStandard() = aRootLeftBehindByALayoutChangeHasItsBackControl()

    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-xhdpi")
    fun aTabletTabGoesHomeInEncore() = backGoesHomeFromEveryTab(ViewerLayout.Encore)

    /** The nearest layer first: a category of Encore's Settings is one on a phone, and not beside its list. */
    @Test fun anOpenCategoryClosesBeforeSettingsIsLeft() {
        show(ViewerLayout.Encore)
        open("settings")
        compose.onNode(hasText("Appearance") and hasClickAction()).performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        assertEquals("the category has its own Back", 1, compose.onAllNodesWithContentDescription("Back").fetchSemanticsNodes().size)
        systemBack()
        assertEquals("settings", route)
        compose.onNode(hasText("Playback") and hasClickAction()).assertExists()
        systemBack()
        assertEquals("home", route)
    }

    /**
     * The shell's Back follows the activity's lifecycle and a page's its own.
     * Leaving the app and returning restarts both, and must not put the
     * shell's in front of the page's.
     */
    private fun theNearestLayerClosesFirstAfterAnotherApp(arrive: () -> Unit) {
        show(ViewerLayout.Encore)
        arrive()
        compose.onNode(hasText("Appearance") and hasClickAction()).performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        compose.activityRule.scenario.moveToState(androidx.lifecycle.Lifecycle.State.CREATED)
        compose.activityRule.scenario.moveToState(androidx.lifecycle.Lifecycle.State.RESUMED)
        compose.waitForIdle()
        systemBack()
        assertEquals("settings", route)
        compose.onNode(hasText("Playback") and hasClickAction()).assertExists()
        systemBack()
        assertEquals("home", route)
    }

    @Test fun aTabsOpenLayerClosesFirstAfterAnotherApp() = theNearestLayerClosesFirstAfterAnotherApp { open("settings") }
    @Test fun aPushedPagesOpenLayerClosesFirstAfterAnotherApp() = theNearestLayerClosesFirstAfterAnotherApp {
        compose.runOnIdle { nav.navigate("settings") }
        compose.waitForIdle()
    }

    @Test @Config(qualifiers = "sw800dp-w1280dp-h800dp-land-xhdpi")
    fun aCategoryBesideItsListIsNotALayer() {
        show(ViewerLayout.Encore)
        open("settings")
        compose.onNode(hasText("Appearance") and hasClickAction()).performSemanticsAction(SemanticsActions.OnClick)
        compose.waitForIdle()
        systemBack()
        assertEquals("home", route)
    }

    @Test fun aPageOpenedOverHomeKeepsItsBackControl() {
        show(ViewerLayout.Standard)
        compose.runOnIdle { nav.navigate("settings") }
        compose.waitForIdle()
        assertEquals(1, compose.onAllNodesWithContentDescription("Back").fetchSemanticsNodes().size)
        systemBack()
        assertEquals("home", route)
    }

    @Test @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun aTelevisionTabStopsAtThePillAndThenGoesHome() {
        for (layout in listOf(ViewerLayout.Marquee, ViewerLayout.Encore)) {
            if (!::nav.isInitialized) show(layout) else choose(layout)
            useKeys()
            open("search")
            systemBack()
            assertEquals("search", route)
            compose.onNode(hasText("Search") and isSelected()).assertIsFocused()
            systemBack()
            assertEquals("home", route)
        }
    }

    @Test @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun aTelevisionSettingsPageStopsAtTheSettingsControl() {
        show(ViewerLayout.Marquee)
        useKeys()
        open("settings")
        compose.mainClock.advanceTimeBy(200)
        compose.waitForIdle()
        assertEquals("the first setting has focus on arrival", 1, compose.onAllNodes(isFocused()).fetchSemanticsNodes().size)
        systemBack()
        compose.onNodeWithTag("marquee-tv-settings").assertIsFocused()
        systemBack()
        assertEquals("home", route)
    }

    @Test @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun aTelevisionTabStopsAtMeridiansRail() {
        show(ViewerLayout.Meridian)
        useKeys()
        open("search")
        systemBack()
        assertEquals("search", route)
        systemBack()
        assertEquals("home", route)
    }

    /** GTV-08: Back from Recordings stopped the channel and left Live TV. */
    private fun recordingsGoBackToTheViewTheyWereOpenedFrom() {
        open("live-tv")
        // Not the shell's own tab of the same name.
        fun view(name: String) = hasText(name) and hasClickAction() and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Button)
        // The view shown last is saved, and may be another test's.
        compose.onNode(view("On now")).performSemanticsAction(SemanticsActions.OnClick)
        compose.onNode(view("Recordings")).performSemanticsAction(SemanticsActions.OnClick)
        compose.onNode(view("Recordings") and isSelected()).assertExists()
        systemBack()
        assertEquals("live-tv", primaryOf(route, primaries))
        compose.onNode(view("On now") and isSelected()).assertExists()
    }

    @Test @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun aTelevisionsRecordingsGoBackToTheChannelList() {
        show(ViewerLayout.Marquee)
        recordingsGoBackToTheViewTheyWereOpenedFrom()
    }

    @Test fun aPhonesRecordingsGoBackToTheChannelList() {
        show(ViewerLayout.Standard)
        recordingsGoBackToTheViewTheyWereOpenedFrom()
    }

    /** Down from the pill went nowhere in Encore, whose page reaches up behind it. */
    @OptIn(androidx.compose.ui.test.ExperimentalTestApi::class)
    @Test @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun aRemoteGoesDownFromThePillIntoThePage() {
        // Encore's line of views is entered at its first; Marquee's toolbar at what lies under the tab.
        for ((layout, first) in listOf(ViewerLayout.Encore to "On now", ViewerLayout.Marquee to "★ Favorites")) {
            if (!::nav.isInitialized) show(layout) else choose(layout)
            useKeys()
            for (tab in listOf(Triple("search", "Search", hasSetTextAction()), Triple("live-tv", "Live TV", hasText(first)))) {
                open(tab.first)
                val pill = hasText(tab.second) and SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Tab)
                compose.onNode(pill).performSemanticsAction(SemanticsActions.RequestFocus)
                compose.waitForIdle()
                compose.onNode(pill).assertIsFocused()
                compose.onNode(pill).performKeyInput { pressKey(androidx.compose.ui.input.key.Key.DirectionDown) }
                compose.waitForIdle()
                compose.onNode(isFocused()).assert(tab.third) { "$layout: Down from ${tab.second}" }
            }
        }
    }
}
