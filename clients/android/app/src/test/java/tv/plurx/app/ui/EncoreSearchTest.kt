package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.Item
import tv.plurx.app.data.SearchResponse

/** Search in Encore on a television (contract §5.1). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreSearchTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private var refuse = false

    private fun search() {
        val found = (1..11L).map { Item(id = it, kind = "movie", title = "Tide $it", year = 2020) } +
            Item(id = 12, kind = "episode", title = "Slack Tide", show_title = "Harbor Lights", season_number = 2, episode_number = 7)
        val vm = rig.viewModel { _, _ -> if (refuse) error("The server is away") else SearchResponse(found) }
        rig.host { SearchScreen(vm, { rig.nav.navigate("detail") }, {}) }
    }

    @Test fun theFieldClearAndCountAreOneLineAboveTheResults() {
        search()
        assertTrue(rig.typing)
        assertFalse(rig.shows("Back"))
        rig.type("tide")
        assertTrue(rig.shows("12 results"))
        assertTrue(rig.shows("S2 · E7 · Harbor Lights"))
        rig.press(Key.DirectionRight)
        assertEquals("Clear", rig.focused)
        rig.press(Key.DirectionCenter)
        assertTrue(rig.typing)
        assertFalse(rig.shows("12 results"))
    }

    @Test fun comingBackFindsTheResultsAndTheCardThatWasOpened() {
        search()
        rig.type("tide")
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionRight)
        val opened = rig.focused
        assertTrue(opened, opened.startsWith("Tide"))
        rig.press(Key.DirectionCenter)
        assertTrue(rig.shows("The title page"))
        rig.back()
        assertEquals(opened, rig.focused)
        assertTrue(rig.shows("12 results"))
    }

    @Test fun aFailedSearchCanBeTriedAgainWithoutTakingFocusFromTheField() {
        refuse = true
        search()
        rig.type("tide")
        assertTrue(rig.shows("The server is away"))
        assertTrue(rig.typing)
        rig.press(Key.DirectionDown)
        assertEquals("Try again", rig.focused)
        refuse = false
        rig.press(Key.DirectionCenter)
        assertTrue(rig.shows("12 results"))
        assertTrue(rig.typing)
    }

    @Test fun aCappedAnswerSaysSo() {
        assertEquals("First 200 results", searchCount(200))
        assertEquals("1 result", searchCount(1))
    }
}
