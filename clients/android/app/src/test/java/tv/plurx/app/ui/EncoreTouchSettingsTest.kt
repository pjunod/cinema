package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onLast
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.AISubtitlePreferences
import tv.plurx.app.data.OfflineQuality
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.User

private const val PHONE = "w412dp-h892dp-port-xhdpi"
private const val TABLET = "sw800dp-w1280dp-h800dp-land-xhdpi"

/** Encore's Settings on a phone and a tablet (ENCORE-DESIGN-CONTRACT.md §5.2, §5.3). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = PHONE)
class EncoreTouchSettingsTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private lateinit var vm: AppViewModel
    private var left = 0
    private var diagnostics = 0
    private var setupChecks = 0

    private fun settings() {
        vm = rig.viewModel { name, given ->
            when (name) {
                "aiSubtitlePreferences" -> AISubtitlePreferences("eng", "auto")
                "me" -> User(id = 1, username = "viewer", is_admin = false)
                "saveAISubtitlePreferences" -> given[0]!!
                else -> error("No $name in this test")
            }
        }
        vm.setPosterSize(PosterSize.Medium)
        rig.host(touch = true) { SettingsScreen(vm, onBack = { left++ }, onOpenDiagnostics = { diagnostics++ }, onOpenSetupCheck = { setupChecks++ }) }
        rig.settle()
    }

    private fun control(text: String) = compose.onAllNodes(hasText(text) and hasClickAction()).onLast()

    @Test fun aPhoneListsTheCategoriesWithWhatTheyHold() {
        settings()
        listOf("Playback", "Subtitles", "Appearance", "Live TV and recordings", "Sharing", "Account", "Help", "About").forEach { control(it).assertHeightIsAtLeast(48.dp) }
        rig.await("Auto · English")
        assertTrue(rig.shows("Encore · "))
        assertTrue(rig.shows("Medium posters"))
        assertFalse(rig.shows("Autoplay next episode"))
    }

    @Test fun aSettingAppliesWhenItIsChosen() {
        settings()
        rig.tap("Playback")
        val was = vm.preferences.value.autoSkip
        rig.tap("Skip intros and credits")
        assertEquals(!was, vm.preferences.value.autoSkip)
        assertEquals(if (was) ToggleableState.Off else ToggleableState.On, control("Skip intros and credits").fetchSemanticsNode().config.getOrNull(SemanticsProperties.ToggleableState))
        val high = vm.preferences.value.offlineQuality == OfflineQuality.High
        rig.tap("Download quality")
        compose.onNode(hasText(vm.preferences.value.offlineQuality.label) and isSelected()).assertExists()
        rig.tap((if (high) OfflineQuality.Standard else OfflineQuality.High).label)
        assertEquals(!high, vm.preferences.value.offlineQuality == OfflineQuality.High)
        rig.tap("Back")
        rig.tap("Subtitles")
        rig.await("Show subtitles")
        assertFalse(rig.shows("Save"))
        rig.tap("Show subtitles")
        rig.tap("Always")
        assertTrue(rig.asked.any { it.first == "saveAISubtitlePreferences" && (it.second[0] as AISubtitlePreferences).mode == "always" })
    }

    @Test fun whatOnlyReportsIsAPageOfItsOwn() {
        settings()
        assertFalse(rig.shows("On-device captions"))
        rig.tap("Help")
        rig.tap("Diagnostics")
        assertEquals(1, diagnostics)
        rig.tap("Setup check")
        assertEquals(1, setupChecks)
    }

    @Test @Config(qualifiers = TABLET) fun aTabletKeepsTheListBesideThePane() {
        settings()
        val pane = hasAnyAncestor(hasTestTag("settings-pane"))
        compose.onNode(hasText("Autoplay next episode") and pane).assertExists()
        rig.tap("Appearance")
        compose.onNode(hasText("Appearance") and isSelected() and !pane).assertExists()
        compose.onNode(hasText("Medium") and isSelected() and pane).assertExists()
        rig.tap("Large")
        assertEquals(PosterSize.Large, vm.preferences.value.posterSize)
    }
}
