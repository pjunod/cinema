package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import kotlinx.coroutines.runBlocking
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
import tv.plurx.app.data.SharedServers
import tv.plurx.app.data.SharedTitles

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

    @After fun signOut() = SharedTitles.signOut()

    private fun read() = runBlocking { readSharedShelves(SharedLibraryClient.forTest(servers.transport), shelves.value) { shelves.value = it } }

    private fun page(touch: Boolean) {
        SharedTitles.signIn()
        servers["Juniper"].titles = listOf(SharedServers.Title("1", "Paper Lanterns"))
        servers["Lakehouse"].libraryName = "Documentaries"
        servers["Lakehouse"].total = null
        read()
        rig.host(touch = touch) {
            MeridianLibraries(
                listOf(Library(id = 3, name = "Movies", kind = "movie")), null, { opened += it.name },
                totals = mapOf(3L to 840), shared = shelves.value.values.flatten(), onShared = { opened += it.name },
                onRetryShared = { retried++; read() },
            )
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

    @Test fun aServerNeverReachedIsOneCardInItsOwnName() {
        SharedTitles.signIn()
        servers["Juniper"].offline = true
        read()
        val juniper = shelves.value.values.first().single()
        assertEquals("Juniper", juniper.name)
        assertTrue(juniper.offline)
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
}
