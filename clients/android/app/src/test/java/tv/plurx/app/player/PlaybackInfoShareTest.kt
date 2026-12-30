package tv.plurx.app.player

import android.content.Intent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class PlaybackInfoShareTest {
    @Test
    fun nothingHandedToAnotherAppNamesWhatIsPlaying() {
        val info = buildPlaybackInfo(
            PlaybackInfoDetails(
                kind = SessionKind.DirectPlay,
                title = "Sentinel Programme 7Q",
                phase = InfoPhase.Playing,
                sourceFile = "Sentinel.File.9S.mkv",
                build = "0.3.0 (65)",
            ),
        )
        val send = playbackInfoShareIntent(info)
        assertEquals(setOf(Intent.EXTRA_SUBJECT, Intent.EXTRA_TEXT), send.extras!!.keySet())
        for (key in send.extras!!.keySet()) {
            val text = send.getStringExtra(key).orEmpty()
            assertFalse("$key: $text", text.contains("Sentinel") || text.contains("7Q") || text.contains("9S"))
        }
        assertTrue(send.getStringExtra(Intent.EXTRA_TEXT)!!.contains("0.3.0 (65)"))
    }
}
