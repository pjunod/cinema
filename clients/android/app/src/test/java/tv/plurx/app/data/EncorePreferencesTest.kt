package tv.plurx.app.data

import android.app.Application
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** ENCORE-DESIGN-CONTRACT.md §1 for Android: a fourth layout, no new theme, no changed default. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class EncorePreferencesTest {
    @Test fun encoreIsTheFourthLayoutAndAddsNoTheme() {
        assertEquals(
            listOf("standard" to "Standard", "meridian" to "Meridian", "marquee" to "Marquee", "encore" to "Encore"),
            ViewerLayout.entries.map { it.storageValue to it.label },
        )
        assertEquals(emptyList<ThemeId>(), ThemeId.entries.filter { it.storageValue == "encore" })
        assertEquals(ViewerLayout.Standard, ViewerPreferences().layout)
    }

    @Test fun onlyMarqueeAndEncoreShareMarqueesBlocks() {
        assertEquals(setOf(ViewerLayout.Marquee, ViewerLayout.Encore), ViewerLayout.entries.filter { it.marqueeFamily }.toSet())
    }

    @Test fun anUnknownStoredLayoutFallsBackToStandard() {
        for (stored in listOf(null, "", "Encore", "encore-2")) assertEquals(ViewerLayout.Standard, ViewerLayout.fromStorage(stored))
    }

    @Test fun theChoiceIsStoredAndLeavingItRestoresEverything() = runBlocking {
        val before = ViewerPreferences(theme = ThemeId.Noirr, posterSize = PosterSize.Large, layout = ViewerLayout.Meridian)
        val store = SettingsStore(RuntimeEnvironment.getApplication())
        for (expected in listOf(before.copy(layout = ViewerLayout.Encore), before)) {
            store.saveViewerPreferences(expected)
            assertEquals(expected, SettingsStore(RuntimeEnvironment.getApplication()).flow.first().preferences)
        }
    }
}
