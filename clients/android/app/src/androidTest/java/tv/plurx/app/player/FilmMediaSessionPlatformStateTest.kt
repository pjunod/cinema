@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.content.Context
import android.media.MediaMetadata
import android.media.session.MediaController
import android.media.session.PlaybackState
import android.os.Looper
import android.os.SystemClock
import androidx.media3.common.MediaItem
import androidx.media3.common.Player
import androidx.media3.common.SimpleBasePlayer
import androidx.media3.session.MediaSession
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * What the system sees of a film's media session, read back through the
 * platform's own controller: the state a voice assistant acts on.
 *
 * A server session that is still being produced reaches the player as a
 * growing playlist, which Media3 presents as a live item. Published as it is,
 * the platform session has no position, no length and no seek action, so
 * "rewind 30 seconds" has nothing to act on. Published as the film, it has all
 * three, and a platform seek arrives at the viewer's seek in film time.
 */
@RunWith(AndroidJUnit4::class)
class FilmMediaSessionPlatformStateTest {
    private val context: Context
        get() = InstrumentationRegistry.getInstrumentation().targetContext

    /** A growing server session, as the player reports one. */
    private class GrowingDelivery : SimpleBasePlayer(Looper.getMainLooper()) {
        override fun getState(): State = State.Builder()
            .setAvailableCommands(Player.Commands.Builder().addAll(
                Player.COMMAND_PLAY_PAUSE, Player.COMMAND_GET_CURRENT_MEDIA_ITEM,
                Player.COMMAND_GET_TIMELINE, Player.COMMAND_GET_METADATA,
            ).build())
            .setPlaylist(listOf(
                MediaItemData.Builder("delivery")
                    .setIsDynamic(true)
                    .setLiveConfiguration(MediaItem.LiveConfiguration.UNSET)
                    .setIsSeekable(false)
                    .build(),
            ))
            .setContentPositionMs(4_000L)
            .setPlaybackState(Player.STATE_READY)
            .setPlayWhenReady(true, Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST)
            .build()
    }

    private class Film : FilmTransport {
        val seeks = mutableListOf<String>()
        override fun positionMs() = 3_604_000L
        override fun durationMs() = 7_200_000L
        @Synchronized override fun seekTo(filmMs: Long) { seeks.add("to $filmMs") }
        @Synchronized override fun seekBy(deltaMs: Long) { seeks.add("by $deltaMs") }
        @Synchronized fun seen(): List<String> = seeks.toList()
    }

    private fun <T> onMain(block: () -> T): T {
        var result: Result<T>? = null
        InstrumentationRegistry.getInstrumentation().runOnMainSync { result = runCatching(block) }
        return result!!.getOrThrow()
    }

    private fun <T : Any> eventually(what: String, read: () -> T?): T {
        val deadline = SystemClock.elapsedRealtime() + 5_000
        while (true) {
            read()?.let { return it }
            check(SystemClock.elapsedRealtime() < deadline) { "timed out waiting for $what" }
            SystemClock.sleep(50)
        }
    }

    private fun withSession(present: (Player) -> Player, body: (MediaController) -> Unit) {
        val delivery = onMain { GrowingDelivery() }
        val session = onMain {
            MediaSession.Builder(context, present(delivery)).setId(playerMediaSessionId()).build()
        }
        try {
            body(MediaController(context, session.platformToken))
        } finally {
            onMain { session.release(); delivery.release() }
        }
    }

    @Test
    fun aGrowingDeliveryPublishedAsItIsCannotBeSought() = withSession({ it }) { controller ->
        val state = eventually("a playing state") {
            controller.playbackState?.takeIf { it.state == PlaybackState.STATE_PLAYING }
        }
        assertEquals("no seek action", 0L, state.actions and PlaybackState.ACTION_SEEK_TO)
        // Unknown, which the platform's controller reads back as zero.
        assertTrue("no position, read ${state.position}", state.position <= 0L)
        val duration = controller.metadata?.getLong(MediaMetadata.METADATA_KEY_DURATION) ?: -1L
        assertTrue("no length, read $duration", duration <= 0L)
    }

    @Test
    fun theSameDeliveryPublishedAsTheFilmIsSoughtInFilmTime() {
        val film = Film()
        withSession({ autoViewerTransport(it, { true }, film) {} }) { controller ->
            val state = eventually("a seekable playing state") {
                controller.playbackState?.takeIf {
                    it.state == PlaybackState.STATE_PLAYING && it.actions and PlaybackState.ACTION_SEEK_TO != 0L
                }
            }
            for (action in listOf(PlaybackState.ACTION_REWIND, PlaybackState.ACTION_FAST_FORWARD)) {
                assertNotEquals("action $action", 0L, state.actions and action)
            }
            // The platform advances a playing position by the time since it was published.
            assertTrue("film position, read ${state.position}", state.position in 3_604_000L..3_606_000L)
            eventually("the film's length") {
                controller.metadata?.getLong(MediaMetadata.METADATA_KEY_DURATION)?.takeIf { it == 7_200_000L }
            }
            // "Rewind 30 seconds" from the reported position, then the two keys.
            controller.transportControls.seekTo(3_574_000L)
            controller.transportControls.rewind()
            controller.transportControls.fastForward()
            val seeks = eventually("three seeks") { film.seen().takeIf { it.size == 3 } }
            assertEquals(listOf("to 3574000", "by -10000", "by 10000"), seeks)
        }
    }
}
