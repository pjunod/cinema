package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test
import tv.plurx.app.data.Item
import tv.plurx.app.data.UpNextState
import tv.plurx.app.ui.PlaybackTarget
import tv.plurx.app.ui.UpNextTarget

/** The Up next card's poll and focus rules. */
class UpNextCardTest {
    private fun target(id: Long, file: Long? = null) =
        UpNextTarget(Item(id = id, kind = "episode", title = "E$id"), showId = 1, playback = file?.let { PlaybackTarget(id, it) })

    @Test
    fun aPollThatReadTheEpisodeBeforeASkipDoesNotUndoTheSkip() {
        val skippedTo = target(8)
        // The poll read episode 7, Skip moved the card to 8 meanwhile.
        assertSame(skippedTo, upNextAfterRefresh(skippedTo, readFor = 7, refreshed = target(7, file = 70)))
    }

    @Test
    fun aPollOfTheEpisodeStillShownReplacesIt() {
        val refreshed = target(7, file = 70)
        assertSame("the file landed: Almost ready turns Ready", refreshed, upNextAfterRefresh(target(7), readFor = 7, refreshed = refreshed))
    }

    @Test
    fun anEpisodeOnlyThePlanKnewIsReplacedWhenItLands() {
        val waiting = UpNextTarget(Item(id = -100_008, kind = "episode", title = ""), showId = 1, playback = null, missing = true)
        val landed = target(8, file = 80)
        assertSame(landed, upNextAfterRefresh(waiting, readFor = -100_008, refreshed = landed))
        assertSame("a Skip moved the card on meanwhile", landed, upNextAfterRefresh(landed, readFor = -100_008, refreshed = waiting))
    }

    @Test
    fun theCardsButtonsByState() {
        assertEquals(listOf("up-next-play", "up-next-cancel"), upNextKeys(UpNextState.Ready, skippable = false))
        assertEquals(listOf("up-next-skip", "up-next-close"), upNextKeys(UpNextState.Almost, skippable = true))
        assertEquals(listOf("up-next-close"), upNextKeys(UpNextState.Group, skippable = false))
    }
}
