package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import java.util.concurrent.CountDownLatch
import org.junit.After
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
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedServers
import tv.plurx.app.data.SharedTitles

/** Search reaching every shared library in Encore. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreSharedSearchTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val servers = SharedServers("Juniper", "Lakehouse")
    private var own = listOf(Item(id = 1, kind = "movie", title = "Slack Tide", year = 2020))

    @After fun signOut() {
        servers.servers.forEach { it.held?.countDown() }
        SharedTitles.signOut()
    }

    private fun search(touch: Boolean = false) {
        SharedTitles.signIn()
        val vm = rig.viewModel { _, _ -> SearchResponse(own) }
        vm.sharedClient = { SharedLibraryClient.forTest(servers.transport) }
        rig.host(touch = touch) { SearchScreen(vm, { rig.nav.navigate("detail") }, {}) }
    }

    @Test fun localResultsDoNotWaitAndSharedOnesFollow() {
        val held = CountDownLatch(1)
        servers["Juniper"].held = held
        servers["Juniper"].titles = listOf(SharedServers.Title("1", "The Long Tide"), SharedServers.Title("2", "Marrow"))
        servers["Lakehouse"].titles = listOf(SharedServers.Title("1", "Tide Tables"))
        search()
        rig.type("tide")
        rig.await("2 results · 1 from shared libraries")
        assertTrue(rig.shows("Slack Tide"))
        assertFalse(rig.shows("The Long Tide"))
        held.countDown()
        rig.await("3 results · 2 from shared libraries")
        assertTrue(rig.shows("The Long Tide"))
        assertTrue(rig.shows("From Juniper"))
        assertEquals(2, servers.asked.count { "/items?" in it && "q=tide" in it })
    }

    @Test fun aServerThatCannotBeSearchedIsNamedAndTheRestStay() {
        servers["Juniper"].offline = true
        servers["Lakehouse"].titles = listOf(SharedServers.Title("1", "Tide Tables"))
        search()
        rig.type("tide")
        rig.await("2 results · Juniper could not be searched")
        assertTrue(rig.shows("Tide Tables"))
        assertFalse(rig.shows("Try again"))
    }

    /** Each library of a server that is away took the whole deadline to say so, one after another. */
    @Test fun aServerThatIsAwayIsAskedOnce() {
        servers["Juniper"].secondLibrary = "Documentaries"
        servers["Juniper"].offline = true
        own = emptyList()
        search()
        rig.type("tide")
        rig.await("Juniper could not be searched")
        assertEquals(1, servers.asked.count { "/items?" in it && servers["Juniper"].library.import_id in it })
    }

    @Test fun nothingAnywhereSaysWhereItLooked() {
        own = emptyList()
        search()
        rig.type("tide")
        rig.await("Nothing found for “tide”")
        assertTrue(rig.shows("Searched your libraries, Juniper and Lakehouse."))
        assertTrue(rig.typing)
    }

    @Test @Config(qualifiers = "w412dp-h892dp-port-xhdpi") fun aPhoneSearchesThemToo() {
        servers["Lakehouse"].titles = listOf(SharedServers.Title("1", "Tide Tables"))
        search(touch = true)
        rig.type("tide")
        rig.await("2 results · 1 from shared libraries")
        assertTrue(rig.shows("Tide Tables"))
    }

    @Test fun theLineCountsBoth() {
        assertEquals("12 results · 4 from shared libraries", searchLine(8, 4, emptyList()))
        assertEquals("8 results · Juniper and Lakehouse could not be searched", searchLine(8, 0, listOf("Juniper", "Lakehouse")))
    }
}
