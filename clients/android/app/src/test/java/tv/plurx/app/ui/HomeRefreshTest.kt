package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Hubs
import tv.plurx.app.data.Item
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.data.Watch

/** Home asks the server again when the viewer comes back to it. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w412dp-h892dp-port-xhdpi")
class HomeRefreshTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }

    private fun returns(layout: ViewerLayout) {
        var minutes = 40L
        fun hubs() = Hubs(continue_watching = listOf(Item(id = 1, kind = "movie", title = "Harbor", runtime_ms = 100 * 60_000L, watch = Watch(minutes * 60_000, 100 * 60_000L))))
        val vm = rig.viewModel(layout) { name, _ ->
            when (name) { "hubs" -> hubs(); "libraries" -> emptyList<Any>(); else -> error(name) }
        }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = hubs()))
        rig.host(encore = layout == ViewerLayout.Encore, touch = true) {
            HomeScreen(vm, onOpenItem = {}, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {})
        }
        assertTrue("arriving uses what sign-in loaded", rig.asked.none { it.first == "hubs" })
        minutes = 90
        compose.runOnIdle { rig.nav.navigate("detail") }
        rig.settle()
        rig.back()
        compose.waitUntil(10_000) { rig.settle(); vm.home.value.hubs.continue_watching.single().watch?.position_ms == 90 * 60_000L }
        assertEquals(1, rig.asked.count { it.first == "hubs" })
    }

    @Test fun standardHomeShowsWhatWasWatchedSince() = returns(ViewerLayout.Standard)
    @Test fun marqueeHomeShowsWhatWasWatchedSince() = returns(ViewerLayout.Marquee)
    @Test fun encoreHomeShowsWhatWasWatchedSince() = returns(ViewerLayout.Encore)
}
