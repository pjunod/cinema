package tv.plurx.app.ui

import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasText
import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import kotlinx.coroutines.runBlocking
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.geometry.Rect
import tv.plurx.app.remote.LocalRemoteNavigation
import tv.plurx.app.remote.LocalRemoteScope
import tv.plurx.app.remote.RemoteAction
import tv.plurx.app.remote.RemoteNavigationCoordinator
import tv.plurx.app.remote.RemoteOutcome
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Library
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedPlexAccountLink
import tv.plurx.app.data.SharedServers
import tv.plurx.app.data.SharedTitles
import tv.plurx.app.data.sharedKey

private const val PHONE = "w412dp-h892dp-port-xhdpi"

/** Other servers' libraries as cards on Encore's Libraries page. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreSharedLibrariesTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val servers = SharedServers("Juniper", "Lakehouse")
    private val shelves = mutableStateOf<Map<String, List<SharedShelf>>>(emptyMap())
    private val opened = mutableListOf<String>()
    private var retried = 0
    private lateinit var inputMode: androidx.compose.ui.input.InputModeManager

    @After fun signOut() = SharedTitles.signOut()

    private fun read() = runBlocking { readSharedShelves(SharedLibraryClient.forTest(servers.transport), shelves.value) { shelves.value = it } }

    private fun page(touch: Boolean, remote: RemoteNavigationCoordinator? = null) {
        SharedTitles.signIn()
        servers["Juniper"].titles = listOf(SharedServers.Title("1", "Paper Lanterns"))
        servers["Lakehouse"].libraryName = "Documentaries"
        servers["Lakehouse"].total = null
        read()
        rig.host(touch = touch) {
            inputMode = androidx.compose.ui.platform.LocalInputModeManager.current
            CompositionLocalProvider(LocalRemoteNavigation provides remote, LocalRemoteScope provides "page") {
                MeridianLibraries(
                    listOf(Library(id = 3, name = "Movies", kind = "movie")), null, { opened += it.name },
                    totals = mapOf(3L to 840), shared = shelves.value.values.flatten(), onShared = { opened += it.name },
                    onRetryShared = { retried++; read() },
                )
            }
        }
    }

    @Test fun aSharedCardFollowsYourOwnAndSaysWhereItIsFrom() {
        page(touch = false)
        assertTrue(rig.shows("3 libraries · 1,152 titles"))
        assertTrue(rig.shows("Films, 312 movies, From Juniper"))
        assertTrue("no total, no count", rig.shows("Documentaries, From Lakehouse"))
        assertFalse(rig.shows("Shared libraries"))
        rig.press(Key.DirectionRight)
        assertTrue(rig.shows("In Films"))
        assertTrue(rig.shows("Paper Lanterns"))
        rig.press(Key.DirectionCenter)
        assertEquals(listOf("Films"), opened)
    }

    /** A television's card is too narrow for both on one line, and no line ends in a dot. */
    @Test fun aTelevisionsCardPutsItsServerUnderItsCount() {
        page(touch = false)
        val count = compose.onNode(hasText("312 movies"), useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        val from = compose.onNode(hasText("From Juniper"), useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        assertTrue("$from is under $count", from.top >= count.bottom)
        compose.onAllNodes(hasText("312 movies ·"), useUnmergedTree = true).assertCountEquals(0)
    }

    @Test fun anOfflineServersCardStaysAndTriesAgain() {
        page(touch = false)
        servers["Juniper"].offline = true
        read()
        rig.settle()
        assertTrue("the card keeps its name", rig.shows("Films, Can't reach Juniper"))
        rig.press(Key.DirectionRight)
        assertTrue(rig.shows("Your place in every title is kept here."))
        rig.press(Key.DirectionDown)
        assertEquals("Try again", rig.focused)
        servers["Juniper"].offline = false
        rig.press(Key.DirectionCenter)
        rig.await("Paper Lanterns")
        assertEquals(1, retried)
        assertTrue(rig.focused, rig.focused.startsWith("Films"))
    }

    /** The server reads another one for a single request at a time, and refuses the rest. */
    @Test fun everyLibraryOfOneServerIsReadAndSearched() {
        SharedTitles.signIn()
        servers["Juniper"].secondLibrary = "Series"
        servers["Juniper"].titles = listOf(SharedServers.Title("1", "Paper Lanterns"))
        read()
        assertEquals(listOf("Films" to false, "Series" to false), shelves.value.values.first().map { it.name to it.offline })
        var found = SharedSearch("")
        runBlocking { readSharedSearch(SharedLibraryClient.forTest(servers.transport), "lanterns") { found = it } }
        assertEquals(emptyList<String>(), found.failed)
        assertEquals(2, found.items.size)
    }

    @Test fun aServerBeingReadForAnotherDeviceIsAskedAgain() {
        SharedTitles.signIn()
        servers["Juniper"].busyElsewhere = 1
        read()
        assertFalse(shelves.value.values.first().single().offline)
    }

    @Test fun aServerNeverReachedIsOneCardInItsOwnName() {
        SharedTitles.signIn()
        servers["Juniper"].offline = true
        read()
        val juniper = shelves.value.values.first().single()
        assertEquals("Juniper", juniper.name)
        assertTrue(juniper.offline)
    }

    /** A Plex server the viewer has not linked an account for is not away, and is not asked. */
    @Test fun aServerThatWaitsForAPlexAccountSaysToLinkOne() {
        servers["Juniper"].linkRequired = true
        servers["Juniper"].continuing = listOf(SharedServers.Title("1", "Paper Lanterns", watchedAt = 5))
        page(touch = false)
        val juniper = shelves.value.values.first().single()
        assertTrue(juniper.linkRequired)
        assertFalse(juniper.offline)
        assertTrue(rig.shows("Juniper, Link a Plex account"))
        rig.press(Key.DirectionRight)
        assertTrue(rig.shows(SharedPlexAccountLink.MESSAGE))
        assertFalse(rig.shows("Can't reach Juniper"))
        val client = SharedLibraryClient.forTest(servers.transport)
        var found = SharedSearch("")
        runBlocking {
            readSharedSearch(client, "lanterns") { found = it }
            readSharedContinue(client, emptyMap()) { assertEquals(1, it.size) }
        }
        assertEquals(listOf("Lakehouse") to emptyList<String>(), found.searched to found.failed)
        assertTrue(servers.asked.none { servers["Juniper"].library.import_id in it })

        servers["Juniper"].linkRequired = false
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        rig.await("Films, 312 movies, From Juniper")
        assertFalse(rig.shows(SharedPlexAccountLink.MESSAGE))
    }

    /** On Home its tile stays, unnamed and not marked away; its row holds nothing. */
    @Test fun homeDoesNotReadAServerThatWaitsForAPlexAccount() {
        SharedTitles.signIn()
        servers["Juniper"].linkRequired = true
        servers["Lakehouse"].titles = listOf(SharedServers.Title("1", "Paper Lanterns"))
        val (waiting, linked) = listOf("Juniper", "Lakehouse").map { name -> servers[name].library.let { sharedKey(it.import_id, it.library_id) } }
        var home = HomeShared()
        runBlocking { readHomeShared(SharedLibraryClient.forTest(servers.transport), setOf(waiting, linked), setOf(waiting, linked), home) { home = it } }
        assertEquals("" to "Juniper", home.libraries.getValue(waiting).let { it.name to it.sourceName })
        assertEquals(emptySet<String>(), home.away)
        assertEquals(setOf(linked), home.items.keys)
        assertTrue(servers.asked.none { servers["Juniper"].library.import_id in it })
    }

    @Test @Config(qualifiers = PHONE) fun aPhonesCardSaysToLinkAPlexAccount() {
        servers["Juniper"].linkRequired = true
        page(touch = true)
        assertTrue(rig.shows("Link a Plex account"))
        assertTrue(rig.shows(SharedPlexAccountLink.MESSAGE))
        servers["Juniper"].linkRequired = false
        rig.tap("Try again")
        assertTrue(rig.shows("Films, 312 movies, From Juniper"))
    }

    @Test @Config(qualifiers = "w1280dp-h800dp-land-xhdpi") fun aTabletsGridHasTheSharedCards() {
        page(touch = true)
        assertTrue(rig.shows("Films, 312 movies, From Juniper"))
        rig.tap("Films, 312 movies, From Juniper")
        assertEquals(listOf("Films"), opened)
    }

    @Test @Config(qualifiers = PHONE) fun aPhonesOfflineCardOffersTryAgain() {
        page(touch = true)
        servers["Juniper"].offline = true
        read()
        rig.settle()
        assertTrue(rig.shows("Can't reach Juniper"))
        servers["Juniper"].offline = false
        rig.tap("Try again")
        assertEquals(1, retried)
        assertFalse(rig.shows("Can't reach Juniper"))
        assertTrue(rig.shows("Films, 312 movies, From Juniper"))
    }

    private val companion = RemoteNavigationCoordinator().apply { enter("page", "library") { false }; viewport = Rect(0f, 0f, 10_000f, 10_000f) }

    private fun companionSelect() {
        assertEquals(RemoteOutcome.Applied, companion.dispatch(RemoteAction("select"), companion.context))
        rig.settle()
    }

    private fun companionMoves(direction: String) {
        val to = kotlinx.serialization.json.JsonObject(mapOf("direction" to kotlinx.serialization.json.JsonPrimitive(direction)))
        assertEquals(RemoteOutcome.Applied, companion.dispatch(RemoteAction("navigate", to), companion.context))
        rig.settle()
    }

    private fun shelf(server: String) = shelves.value.values.flatten().single { it.serverName == server }

    /** The old Shared libraries button and library rows: their cards are on this page. */
    @Test fun aCompanionReachesASharedLibraryFromYourOwnAndOpensIt() {
        page(touch = false, remote = companion)
        assertEquals("libraries:3", companion.focusedControl)
        companionMoves("right")
        assertEquals("shared-library:" + shelf("Juniper").row!!.identity, companion.focusedControl)
        companionSelect()
        assertEquals(listOf("Films"), opened)
    }

    /** The old Refresh buttons: Try again, under the server's own key. */
    @Test fun aCompanionRefreshesAnOfflineServer() {
        page(touch = false, remote = companion)
        servers["Juniper"].offline = true
        read()
        rig.settle()
        companionMoves("right")
        companionMoves("down")
        assertEquals("shared-source:" + shelf("Juniper").sourceId, companion.focusedControl)
        servers["Juniper"].offline = false
        servers.asked.clear()
        companionSelect()
        rig.await("Paper Lanterns")
        assertEquals(1, retried)
        assertTrue("every server is read again", servers.asked.any { servers["Lakehouse"].library.import_id in it })
    }

    @Test @Config(qualifiers = PHONE) fun aCompanionRefreshesAnOfflineServerOnAPhone() {
        page(touch = true, remote = companion)
        servers["Juniper"].offline = true
        read()
        rig.settle()
        // A companion drives by focus, which a window in touch mode does not give a button.
        androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().setInTouchMode(false)
        compose.runOnIdle { inputMode.requestInputMode(androidx.compose.ui.input.InputMode.Keyboard) }
        rig.settle()
        // Every stop on the way down, Try again among them.
        val stops = List(3) { companionMoves("down"); companion.focusedControl }
        assertTrue(stops.toString(), "shared-source:" + shelf("Juniper").sourceId in stops)
    }
}
