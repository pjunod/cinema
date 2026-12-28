package tv.plurx.app.ui

import androidx.activity.ComponentActivity
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Item
import tv.plurx.app.data.Library
import tv.plurx.app.ui.theme.PlurxTheme

/** The Libraries tab as a phone draws it and as a remote drives it. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w360dp-h780dp-xhdpi")
class LibrariesOverviewScreenTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val libraries = listOf(Library(3, "Movies", "movies"), Library(7, "Series", "shows"), Library(9, "Clips", "home"))
    private val latest = mapOf(
        3L to listOf(Item(id = 31, kind = "movie", title = "Arrival")),
        7L to listOf(Item(id = 71, kind = "show", title = "Severance")),
    )
    private val totals = mapOf(3L to 1284, 7L to 1)
    private val opened = mutableListOf<Long>()
    private lateinit var input: InputModeManager

    @OptIn(ExperimentalComposeUiApi::class)
    private fun show(
        shown: List<Library> = libraries,
        notice: String? = null,
        lastOpened: Set<Long> = emptySet(),
        loading: Boolean = false,
        remote: Boolean = false,
    ) {
        compose.setContent {
            input = LocalInputModeManager.current
            // Cards and posters take focus only outside touch mode.
            if (remote) SideEffect { input.requestInputMode(InputMode.Keyboard) }
            PlurxTheme {
                MeridianLibraries(shown, notice, { opened += it.id }, latest, totals, loading, lastOpened)
            }
        }
        compose.waitForIdle()
    }

    @Test fun eachLibraryIsOneCardThatOpensIt() {
        show(notice = "The selected library is no longer available.", lastOpened = setOf(7))
        compose.onNodeWithText("3 libraries · 1,285 titles").assertIsDisplayed()
        compose.onNodeWithText("The selected library is no longer available.").assertIsDisplayed()
        listOf("Movies, 1,284 movies", "Series, 1 show, last opened", "Clips").forEach {
            compose.onNodeWithContentDescription(it).assertHeightIsAtLeast(48.dp)
        }
        compose.onNodeWithContentDescription("Series, 1 show, last opened").performClick()
        assertEquals(listOf(7L), opened)
    }

    @Test fun anAccountWithoutLibrariesIsToldWhatToDo() {
        show(shown = emptyList())
        compose.onNodeWithText("No libraries available for this account.").assertIsDisplayed()
        compose.onNodeWithText("Ask the server's owner", substring = true).assertIsDisplayed()
    }

    @Test fun aFailedLoadIsNotCalledAnEmptyAccount() {
        compose.setContent { PlurxTheme { MeridianLibraries(emptyList(), null, {}, error = "The server did not answer.") } }
        compose.onNodeWithText("Libraries could not be loaded.").assertIsDisplayed()
        compose.onNodeWithText("The server did not answer.").assertIsDisplayed()
        compose.onNodeWithText("No libraries available for this account.").assertDoesNotExist()
    }

    @Test fun aLoadingTabDoesNotClaimToBeEmpty() {
        show(shown = emptyList(), loading = true)
        compose.onNodeWithText("Libraries").assertIsDisplayed()
        compose.onNodeWithText("No libraries available for this account.").assertDoesNotExist()
    }

    @OptIn(ExperimentalTestApi::class)
    private fun press(key: Key) {
        compose.onRoot().performKeyInput { pressKey(key) }
        compose.waitForIdle()
    }

    @Test @Config(qualifiers = TV) fun aTelevisionStartsOnTheFirstCardAndTheShelfFollowsFocus() {
        show(remote = true)
        compose.onNodeWithContentDescription("Movies, 1,284 movies").assertIsFocused()
        compose.onNodeWithText("Latest in Movies").assertIsDisplayed()
        press(Key.DirectionRight)
        compose.onNodeWithContentDescription("Series, 1 show").assertIsFocused()
        compose.onNodeWithText("Latest in Series").assertIsDisplayed()
        press(Key.DirectionDown)
        compose.onNodeWithText("Severance").assertIsFocused()
        // One Up lands on the card it came from: the card opens the library, so the shelf has no View all.
        press(Key.DirectionUp)
        compose.onNodeWithContentDescription("Series, 1 show").assertIsFocused()
        assertEquals(emptyList<Long>(), opened)
    }

    @Test @Config(qualifiers = TV) fun aTelevisionStartsOnTheLastOpenedLibrary() {
        show(lastOpened = setOf(7), remote = true)
        compose.onNodeWithContentDescription("Series, 1 show, last opened").assertIsFocused()
        compose.onNodeWithText("Latest in Series").assertIsDisplayed()
    }

    @Test @Config(qualifiers = TV) fun aLibraryWithNothingLoadedSaysSoInsteadOfCollapsing() {
        show(lastOpened = setOf(9), remote = true)
        compose.onNodeWithText("Nothing loaded for Clips yet.").assertIsDisplayed()
    }
}

private const val TV = "w960dp-h540dp-land-television-xhdpi-notouch"
