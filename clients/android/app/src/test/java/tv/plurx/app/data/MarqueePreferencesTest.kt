package tv.plurx.app.data

import android.app.Application
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/**
 * Marquee is a third layout and a fifth theme, chosen in the existing pickers
 * and stored in the existing keys. These pin the contract's §1 rows for
 * Android: selectable, persisted, unknown ids fall back, defaults unchanged,
 * and layout and theme stay independent.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class MarqueePreferencesTest {
    @Test fun marqueeIsSelectableInBothPickersWithTheContractIds() {
        assertTrue(ViewerLayout.Marquee in ViewerLayout.entries)
        assertTrue(ThemeId.Marquee in ThemeId.entries)
        assertEquals("marquee", ViewerLayout.Marquee.storageValue)
        assertEquals("marquee", ThemeId.Marquee.storageValue)
        assertEquals("Marquee", ViewerLayout.Marquee.label)
        assertEquals("Marquee", ThemeId.Marquee.label)
        assertEquals(ViewerLayout.Marquee, ViewerLayout.fromStorage("marquee"))
        assertEquals(ThemeId.Marquee, ThemeId.fromStorage("marquee"))
    }

    @Test fun defaultsAndUnknownIdsAreUnchanged() {
        assertEquals(ViewerLayout.Standard, ViewerPreferences().layout)
        assertEquals(ThemeId.Classic, ViewerPreferences().theme)
        // A value written by a newer build, or a mis-cased one, is not Marquee.
        for (stored in listOf(null, "", "Marquee", "MARQUEE", "marquee-2", "future-layout")) {
            assertEquals(ViewerLayout.Standard, ViewerLayout.fromStorage(stored))
            assertEquals(ThemeId.Classic, ThemeId.fromStorage(stored))
        }
    }

    @Test fun layoutAndThemeAreIndependent() {
        val base = ViewerPreferences(posterSize = PosterSize.Large, homeGrouping = HomeGrouping.Library)
        val layoutOnly = base.copy(layout = ViewerLayout.Marquee)
        assertEquals(ThemeId.Classic, layoutOnly.theme)
        val themeOnly = base.copy(theme = ThemeId.Marquee)
        assertEquals(ViewerLayout.Standard, themeOnly.layout)
        // Switching back restores exactly what was there.
        assertEquals(base, layoutOnly.copy(layout = ViewerLayout.Standard))
        assertEquals(base, themeOnly.copy(theme = ThemeId.Classic))
    }

    @Test fun theSettingsStorePersistsMarqueeAndItsSiblings() = runBlocking {
        val store = SettingsStore(RuntimeEnvironment.getApplication())
        val sibling = ViewerPreferences(posterSize = PosterSize.ExtraLarge, libraryPresentation = LibraryPresentation.Grid, appearance = Appearance.Dark)
        val cases = listOf(
            sibling.copy(layout = ViewerLayout.Marquee, theme = ThemeId.Marquee),
            sibling.copy(layout = ViewerLayout.Marquee, theme = ThemeId.Classic),
            sibling.copy(layout = ViewerLayout.Standard, theme = ThemeId.Marquee),
            sibling.copy(layout = ViewerLayout.Meridian, theme = ThemeId.Marquee),
            sibling,
        )
        for (expected in cases) {
            store.saveViewerPreferences(expected)
            assertEquals(expected, SettingsStore(RuntimeEnvironment.getApplication()).flow.first().preferences)
        }
    }
}
