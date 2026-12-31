package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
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

private const val TELEVISION = "w960dp-h540dp-land-television-xhdpi-notouch"

/** Home asks the server again when the viewer comes back to it. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w412dp-h892dp-port-xhdpi")
class HomeRefreshTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }

    private fun home(vm: AppViewModel, layout: ViewerLayout, touch: Boolean = true) = rig.host(encore = layout == ViewerLayout.Encore, touch = touch) {
        HomeScreen(vm, onOpenItem = {}, onOpenCollection = { _, _ -> }, onSearch = {}, onOpenDownloads = {}, onOpenSettings = {})
    }

    private fun leaveAndReturn() {
        compose.runOnIdle { rig.nav.navigate("detail") }
        rig.settle()
        rig.back()
    }

    private fun returns(layout: ViewerLayout, touch: Boolean = true) {
        var minutes = 40L
        fun hubs() = Hubs(continue_watching = listOf(Item(id = 1, kind = "movie", title = "Harbor", runtime_ms = 100 * 60_000L, watch = Watch(minutes * 60_000, 100 * 60_000L))))
        val vm = rig.viewModel(layout) { name, _ ->
            when (name) { "hubs" -> hubs(); "libraries" -> emptyList<Any>(); else -> error(name) }
        }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = hubs()))
        home(vm, layout, touch)
        assertTrue("arriving uses what sign-in loaded", rig.asked.none { it.first == "hubs" })
        minutes = 90
        leaveAndReturn()
        compose.waitUntil(UI_WAIT_MS) { rig.settle(); vm.home.value.hubs.continue_watching.single().watch?.position_ms == 90 * 60_000L }
        assertEquals(1, rig.asked.count { it.first == "hubs" })
    }

    @Test fun standardHomeShowsWhatWasWatchedSince() = returns(ViewerLayout.Standard)
    @Test fun marqueeHomeShowsWhatWasWatchedSince() = returns(ViewerLayout.Marquee)
    @Test fun encoreHomeShowsWhatWasWatchedSince() = returns(ViewerLayout.Encore)
    @Test @Config(qualifiers = TELEVISION) fun aTelevisionsStandardHomeShowsWhatWasWatchedSince() = returns(ViewerLayout.Standard, touch = false)
    @Test @Config(qualifiers = TELEVISION) fun aTelevisionsEncoreHomeShowsWhatWasWatchedSince() = returns(ViewerLayout.Encore, touch = false)

    @Test fun steppingInAndOutOfTitlesAsksOnceAndStillShowsTheLastChange() {
        var title = "Harbor"
        fun hubs() = Hubs(recently_added = listOf(Item(id = 1, kind = "movie", title = title)))
        val vm = rig.viewModel(ViewerLayout.Standard) { name, _ ->
            when (name) { "hubs" -> hubs(); "libraries" -> emptyList<Any>(); else -> error(name) }
        }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, hubs = hubs()))
        home(vm, ViewerLayout.Standard)
        fun loads() = rig.asked.count { it.first == "hubs" }
        leaveAndReturn()
        assertEquals("the first return asks at once", 1, loads())
        repeat(3) { leaveAndReturn() }
        title = "Tide"
        leaveAndReturn()
        assertEquals("the others wait", 1, loads())
        org.robolectric.shadows.ShadowLooper.idleMainLooper(HOME_REFRESH_MS, java.util.concurrent.TimeUnit.MILLISECONDS)
        rig.settle()
        assertEquals("and are one", 2, loads())
        assertEquals("Tide", vm.home.value.hubs.recently_added.single().title)
        org.robolectric.shadows.ShadowLooper.idleMainLooper(HOME_REFRESH_MS, java.util.concurrent.TimeUnit.MILLISECONDS)
        assertEquals("with nothing left waiting", 2, loads())
    }

    @Test fun aListThatDoesNotAnswerKeepsItsRow() {
        val vm = rig.viewModel(ViewerLayout.Standard) { name, _ ->
            when (name) { "hubs" -> Hubs(); "libraries" -> emptyList<Any>(); else -> error(name) }
        }
        rig.home(vm, HomeState(loading = false, hubsLanded = true, watchlist = listOf(Item(id = 1, kind = "movie", title = "Harbor")), favorites = listOf(Item(id = 2, kind = "movie", title = "Tide"))))
        home(vm, ViewerLayout.Standard)
        leaveAndReturn()
        rig.settle()
        assertEquals(listOf("watchlist", "favorite"), rig.asked.filter { it.first == "list" }.map { it.second.first() })
        assertEquals("Harbor", vm.home.value.watchlist.single().title)
        assertEquals("Tide", vm.home.value.favorites.single().title)
        assertTrue(rig.shows("Harbor"))
    }
}
