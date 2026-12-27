package tv.plurx.app.data

import android.app.Application
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** What a viewer searched for goes with their session. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class RecentSearchesTest {
    private val store = SettingsStore(RuntimeEnvironment.getApplication())
    private val here = "http://10.42.1.10:32400"
    private suspend fun kept() = listOf("cluster-a:7", "cluster-a:8", "cluster-b:7").associateWith { store.recentSearches(it).first() }.filterValues { it.isNotEmpty() }.keys

    private suspend fun signedIn() {
        store.clearServer()
        store.saveOrigin(here, "cluster-a")
        store.saveSession(here, "token", "viewer", 7)
        listOf("cluster-a:7", "cluster-a:8", "cluster-b:7").forEach { store.rememberSearch(it, "night") }
    }

    /** The store outlives the test: a server left in it is the next app model's server. */
    @After fun leaveNoServer() = runBlocking {
        store.clearServer()
        store.rememberSearch("cluster-b:7", null)
    }

    @Test fun signingOutForgetsTheViewersOwn() = runBlocking {
        signedIn()
        store.clearToken()
        assertEquals(setOf("cluster-a:8", "cluster-b:7"), kept())
    }

    @Test fun changingServerForgetsEveryViewersOnIt() = runBlocking {
        signedIn()
        store.clearServer()
        assertEquals(setOf("cluster-b:7"), kept())
    }

    @Test fun nobodyInParticularHasNone() {
        assertNull(searchProfile(null, 1))
        assertNull(searchProfile("cluster-a", null))
        assertEquals("cluster-a:1", searchProfile("cluster-a", 1))
    }
}
