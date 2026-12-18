package tv.plurx.app

import android.app.Application
import android.content.ComponentName
import android.content.pm.ActivityInfo
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/**
 * Folding or unfolding a foldable moves the app to a screen with another
 * density (and possibly another colour mode). A relaunch disposes the player
 * screen, which releases the player: playback restarted on every fold
 * (docs/clients/ANDROID-FOLDABLES.md §2). The activity handles these itself.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class FoldKeepsActivityTest {
    @Test
    fun foldingDoesNotRelaunchTheActivity() {
        val context = RuntimeEnvironment.getApplication()
        val info = context.packageManager.getActivityInfo(ComponentName(context, MainActivity::class.java), 0)
        val fold = ActivityInfo.CONFIG_DENSITY or ActivityInfo.CONFIG_COLOR_MODE or
            ActivityInfo.CONFIG_SCREEN_SIZE or ActivityInfo.CONFIG_SMALLEST_SCREEN_SIZE or
            ActivityInfo.CONFIG_SCREEN_LAYOUT or ActivityInfo.CONFIG_ORIENTATION
        assertEquals(fold, info.configChanges and fold)
    }
}
