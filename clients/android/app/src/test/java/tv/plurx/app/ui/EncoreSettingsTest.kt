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
import tv.plurx.app.data.AISubtitlePreferences
import tv.plurx.app.data.AISubtitleReadiness
import tv.plurx.app.data.AISubtitleSettings
import tv.plurx.app.data.AISubtitleSettingsWrite
import tv.plurx.app.data.AISubtitleSummary
import tv.plurx.app.data.User
import tv.plurx.app.data.ViewerLayout

/** Encore's Settings on a television (contract §5.1): categories, one pane, and choices that apply when made. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreSettingsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private var refuse = false
    private var server = AISubtitleSettings(1, "r1", download_match = false, translate_text = false, from_audio = false, ahead_of_time = false, who = "everyone", quality = "balanced")

    private fun settings(encore: Boolean = true) {
        val vm = rig.viewModel(if (encore) ViewerLayout.Encore else ViewerLayout.Marquee) { name, given ->
            when (name) {
                "aiSubtitlePreferences" -> AISubtitlePreferences("eng", "auto")
                "me" -> User(id = 1, username = "viewer", is_admin = true)
                "aiSubtitleSettings" -> server
                "saveAISubtitlePreferences" -> if (refuse) error("The server is away") else given[0]!!
                "saveAISubtitleSettings" -> (given[0] as AISubtitleSettingsWrite).let {
                    check(it.expected_revision == server.revision) { "stale revision" }
                    server = server.copy(revision = server.revision + "+", download_match = it.download_match, translate_text = it.translate_text)
                    server
                }
                else -> error("No $name in this test")
            }
        }
        rig.host(encore) { SettingsScreen(vm, onBack = {}, onOpenSharing = { rig.nav.navigate("detail") }, onOpenSetupCheck = { rig.nav.navigate("detail") }) }
    }

    @Test fun theRemoteWalksCategoriesAndThePaneFollows() {
        settings()
        assertEquals("Playback", rig.focused)
        assertTrue(rig.shows("Autoplay next episode"))
        rig.press(Key.DirectionDown, 2)
        assertEquals("Appearance", rig.focused)
        assertFalse(rig.shows("Autoplay next episode"))
        rig.press(Key.DirectionRight)
        assertEquals("Layout How Cinema is arranged on this TV Encore", rig.focused)
        rig.press(Key.DirectionDown, 2)
        rig.press(Key.DirectionLeft)
        assertEquals("Left goes to the category on screen, not the nearest", "Appearance", rig.focused)
        rig.press(Key.DirectionRight)
        assertTrue("the row last used: ${rig.focused}", rig.focused.startsWith("Appearance Light or dark"))
    }

    @Test fun aRowThatOpenedAPageTakesFocusBack() {
        settings()
        rig.press(Key.DirectionDown, 4)
        rig.press(Key.DirectionCenter)
        assertTrue(rig.focused, rig.focused.startsWith("Shared libraries"))
        rig.press(Key.DirectionCenter)
        assertTrue(rig.shows("The title page"))
        rig.back()
        assertTrue(rig.focused, rig.focused.startsWith("Shared libraries"))
    }

    @Test fun setupCheckOpensFromHelpAndFocusComesBackToIt() {
        settings()
        rig.press(Key.DirectionDown, 6)
        assertEquals("Help", rig.focused)
        rig.press(Key.DirectionRight)
        rig.press(Key.DirectionDown, 2)
        assertTrue(rig.focused, rig.focused.startsWith("Setup check"))
        rig.press(Key.DirectionCenter)
        assertTrue(rig.shows("The title page"))
        rig.back()
        assertTrue(rig.focused, rig.focused.startsWith("Setup check"))
    }

    @Test fun aPaneWithNothingToSetKeepsFocusOnItsCategory() {
        settings()
        rig.press(Key.DirectionDown, 7)
        assertEquals("About", rig.focused)
        rig.press(Key.DirectionRight)
        assertEquals("About", rig.focused)
    }

    @Test fun subtitleChoicesAreStoredWhenTheyAreMade() {
        settings()
        rig.press(Key.DirectionDown)
        assertFalse(rig.shows("Save"))
        rig.press(Key.DirectionRight)
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        assertTrue(rig.focused, rig.focused.startsWith("Show subtitles") && rig.focused.endsWith("Always"))
        assertEquals(AISubtitlePreferences("eng", "always"), rig.asked.single { it.first == "saveAISubtitlePreferences" }.second.first())
        // Two in a row: the second carries the revision the first one made.
        rig.press(Key.DirectionDown, 3)
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        assertTrue(server.download_match && server.translate_text)
    }

    /** The answer to the first comes back, with the servers' readiness, while the second waits its turn. */
    @Test fun aChoiceMadeWhileTheOneBeforeItIsBeingStoredIsStoredToo() {
        server = server.copy(readiness = AISubtitleReadiness(emptyList(), AISubtitleSummary(nodes = 2, ready = 1)))
        val vm = rig.viewModel { name, _ -> error(name) }
        val stored = mutableListOf<AISubtitleSettingsWrite>()
        var first: kotlin.coroutines.Continuation<Any?>? = null
        fun store(write: AISubtitleSettingsWrite): AISubtitleSettings {
            stored += write
            server = server.copy(revision = "r${stored.size + 1}", download_match = write.download_match, translate_text = write.translate_text,
                readiness = AISubtitleReadiness(emptyList(), AISubtitleSummary(nodes = 2, ready = 2)))
            return server.copy(readiness = null)
        }
        val api = java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(tv.plurx.app.data.PlurxApi::class.java)) { _, method, given ->
            when (method.name) {
                "aiSubtitleSettings" -> server
                "saveAISubtitleSettings" -> if (first != null) store(given[0] as AISubtitleSettingsWrite) else {
                    @Suppress("UNCHECKED_CAST")
                    first = given.last() as kotlin.coroutines.Continuation<Any?>
                    kotlin.coroutines.intrinsics.COROUTINE_SUSPENDED
                }
                else -> error(method.name)
            }
        }
        AppViewModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(vm, api)
        val shown = SubtitleDefaults(vm)
        compose.runOnIdle {
            shown.choose(server.copy(download_match = true))
            shown.choose(shown.settings!!.copy(translate_text = true))
            first!!.resumeWith(Result.success(store(shown.settings!!.copy(translate_text = false).update())))
        }
        rig.settle()
        assertEquals(listOf(false, true), stored.map { it.translate_text })
        assertEquals("the second carries what the first one made", "r2", stored.last().expected_revision)
        assertTrue(shown.settings!!.download_match && shown.settings!!.translate_text)
        assertEquals(2, shown.readiness?.summary?.ready)
    }

    @Test fun aRefusedChoiceGoesBackToWhatIsStoredAndSaysWhy() {
        refuse = true
        settings()
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionRight)
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        assertTrue(rig.focused, rig.focused.endsWith("Auto"))
        assertTrue(rig.shows("The server is away"))
    }

    @Test fun theOtherLayoutsStillSave() {
        settings(encore = false)
        assertTrue(rig.shows("Save defaults"))
        assertTrue(rig.shows("Save server settings"))
        assertTrue(rig.shows("On-device captions"))
        assertTrue(rig.asked.none { it.first.startsWith("saveAI") })
    }
}
