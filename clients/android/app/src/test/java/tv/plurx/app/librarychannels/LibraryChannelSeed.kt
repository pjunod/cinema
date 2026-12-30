package tv.plurx.app.librarychannels

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.MutableStateFlow
import org.robolectric.shadows.ShadowLooper
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.data.LibraryChannelRecipe

/** The server's own channels and what is on them, put into the player's state. */
internal object LibraryChannelSeed {
    private val names = listOf("Harbor Nights", "Space Documentaries", "Nineties Comedy", "Film Noir", "Slow Television", "Ghost Stories", "Westerns", "Matinee", "Short Films")
    private val shows = listOf("The Crossing", "Far Side", "Tin Stars", "Night Ferry", "Low Water", "The Lamp Room", "Salt Road", "Glasshouse", "Clay")

    val channels = names.mapIndexed { i, name -> LibraryChannel(id = "l$i", owner_user_id = 1, name = name, enabled = i != 7, revision = 1, recipe = LibraryChannelRecipe(), favourite = i == 2) }
    private val now = System.currentTimeMillis()
    private val programmes = channels.flatMapIndexed { i, channel ->
        (0 until 3).map { n ->
            val start = now - 900_000L * (i % 4 + 1) + n * 5_400_000L
            LibraryChannelProgramme("library", channel.id, "g", 0, n, start, start + 5_400_000L, 1, 1, if (n == 0) shows[i] else "${shows[i]} ${n + 1}")
        }
    }

    @Suppress("UNCHECKED_CAST")
    fun apply(watching: Int? = null) {
        val player = LibraryChannelPlayer.get(ApplicationProvider.getApplicationContext<Application>())
        val state = LibraryChannelPlayer::class.java.getDeclaredField("mutableState").apply { isAccessible = true }.get(player) as MutableStateFlow<LibraryChannelPlayerState>
        state.value = LibraryChannelPlayerState(channels, programmes, watching?.let(channels::get), title = watching?.let(shows::get), message = if (watching == null) "${channels.size} scheduled channels" else "On schedule")
        ShadowLooper.idleMainLooper()
    }
}
