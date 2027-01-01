package tv.plurx.app.livetv

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.MutableStateFlow
import org.robolectric.shadows.ShadowLooper

/** A lineup and its guide, put into the player's state after its own load has been refused. */
internal object LiveTvSeed {
    val names = listOf("Bay News", "Harbor 7", "Kestrel TV", "Northfield", "Open Kitchen", "Public Eye", "Retro Reel", "Sable Sports", "Tidewater", "Vista", "Westerly", "Kiln")
    private val shows = listOf("Evening Report", "The Long Tide", "Ferry Tales", "Snow Fence", "Bread and Salt", "City Hall Live", "Night Ferry", "Quarter Final: Rovers at Northfield", "Harvest Radio", "Glasshouse", "Low Winter Sun", "Clay")

    /**
     * When the guide was laid out. The screen reads the real clock, and this object outlives one test, so a guide laid
     * out once has its "upcoming" programme on air for every test after the next half hour. [apply] lays it out again.
     */
    var now: Long = System.currentTimeMillis() / 1000
        private set
    private val slot get() = now - now.mod(LiveTvGuideReducer.SLOT_SECONDS)

    val channels: List<LiveTvChannel> = names.mapIndexed { i, name ->
        LiveTvChannel(id = "c$i", guide_number = "${2 + i}.1", guide_name = name, favorite = i in listOf(3, 5), hd = true)
    }

    /** Programme [n] of a channel is called "Show n", after its own first one. */
    fun programmes(channel: Int): List<LiveTvProgramme> {
        val length = listOf(3600L, 7200L, 1800L, 5400L)[channel % 4]
        return (0 until 12).map { n ->
            val start = slot - 1800 + n * length
            LiveTvProgramme(start, start + length, if (n == 0) shows[channel] else "${shows[channel]} ${n + 1}", synopsis = "The strike enters its second week and the pilots name their price.")
        }
    }

    val guide get() = LiveTvGuide(
        source = "test", freshness = "fresh", fetched_at = now, window = LiveTvGuideWindow(slot, slot + 6 * 3600),
        channels = channels.mapIndexed { i, it -> LiveTvGuideChannel(it.id, it.guide_number, programmes = programmes(i)) },
    )

    @Suppress("UNCHECKED_CAST")
    private val state: MutableStateFlow<LiveTvPlayerState> get() =
        LiveTvPlayer::class.java.getDeclaredField("mutableState").apply { isAccessible = true }
            .get(LiveTvPlayer.get(ApplicationProvider.getApplicationContext<Application>())) as MutableStateFlow<LiveTvPlayerState>

    val shown: LiveTvPlayerState get() = state.value

    /** Before the screen is drawn: lets a half hour that is about to end do so, rather than end in the middle of a test. */
    fun awaitClock() {
        val slotMs = LiveTvGuideReducer.SLOT_SECONDS * 1000
        val left = slotMs - System.currentTimeMillis().mod(slotMs)
        if (left < 30_000) Thread.sleep(left + 1)
    }

    /** The player's own load talks to a server that is not there; wait for it to say so first. */
    fun apply(watching: Int? = null, change: (LiveTvPlayerState) -> LiveTvPlayerState = { it }) {
        val until = System.currentTimeMillis() + 20_000
        while (state.value.busy && System.currentTimeMillis() < until) { ShadowLooper.idleMainLooper(); Thread.sleep(20) }
        now = System.currentTimeMillis() / 1000
        state.value = change(LiveTvPlayerState(channels = channels, guide = guide, playing = watching != null, watching = watching?.let(channels::get), message = if (watching == null) "Select a channel" else "Playing live"))
        ShadowLooper.idleMainLooper()
    }
}
