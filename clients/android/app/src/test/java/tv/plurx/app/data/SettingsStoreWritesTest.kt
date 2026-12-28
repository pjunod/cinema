package tv.plurx.app.data

import android.app.Application
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLooper

/** The store takes one write at a time, and every screen and test in the process shares it. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SettingsStoreWritesTest {
    private val store = SettingsStore(RuntimeEnvironment.getApplication())
    private val main = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val viewer = "writes-test:1"

    @After fun leaveNothing() = runBlocking {
        main.cancel()
        ShadowLooper.idleMainLooper()
        store.rememberSearch(viewer, null)
    }

    @Test fun aWriteFromABusyMainThreadHoldsUpNoOther() {
        // Nothing runs the main looper from here on, as when a test ends or the thread is busy.
        main.launch { store.rememberSearch(viewer, "asked on the main thread") }
        val kept = runBlocking {
            withTimeoutOrNull(5_000) {
                store.rememberSearch(viewer, "asked elsewhere")
                store.recentSearches(viewer).first()
            }
        }
        assertEquals(listOf("asked elsewhere", "asked on the main thread"), kept)
    }
}
