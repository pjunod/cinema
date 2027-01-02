package tv.plurx.app.data

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Runnable
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SettingsStoreEditTest {
    private val store by lazy { SettingsStore(ApplicationProvider.getApplicationContext<Application>()) }

    /** Starts one task, then never runs another: a main thread whose queue was thrown away. */
    private class Stopped : CoroutineDispatcher() {
        private val started = AtomicBoolean()
        override fun dispatch(context: CoroutineContext, block: Runnable) {
            if (started.compareAndSet(false, true)) block.run()
        }
    }

    @Test fun anEditWhoseCallerStoppedDoesNotHoldTheNextOne() = runBlocking {
        CoroutineScope(Stopped()).launch { store.rememberSearch("stopped", "first") }
        Thread.sleep(200)
        withTimeout(10_000) { store.rememberSearch("after", "second") }
        assertEquals(listOf("second"), store.recentSearches("after").first())
    }

    @Test fun editsLandInTheOrderTheyWereAskedFor() = runBlocking {
        repeat(20) { round ->
            val scope = CoroutineScope(Dispatchers.Unconfined)
            withTimeout(10_000) { (1..20).map { scope.launch { store.saveLiveTvView("$round-$it") } }.joinAll() }
            assertEquals("$round-20", store.liveTvView.first())
        }
    }
}
