package tv.plurx.app.player

import android.app.Application
import android.os.Looper
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.session.MediaSession
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Playing the next episode composes the next player while the last one is
 * still composed, so two player media sessions are alive at once. With
 * Media3's default empty id the second threw and the app crashed.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class PlayerMediaSessionIdTest {
    @Test
    fun twoPlayersCanHoldSessionsAtOnce() {
        val context = RuntimeEnvironment.getApplication()
        val first = ExoPlayer.Builder(context).setLooper(Looper.getMainLooper()).build()
        val second = ExoPlayer.Builder(context).setLooper(Looper.getMainLooper()).build()
        val a = MediaSession.Builder(context, first).setId(playerMediaSessionId()).build()
        val b = MediaSession.Builder(context, second).setId(playerMediaSessionId()).build()
        a.release(); b.release(); first.release(); second.release()
        shadowOf(Looper.getMainLooper()).idle()
    }
}
