package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.MediaFileDto

/** Companion-remote next/previous on the detail page follows the drawn order. */
class DetailRemoteOrderTest {
    private val actions = listOf("detail:back", "detail:play", "detail:watchlist", "detail:favorite")
    private val choices = listOf("choice:Version", "choice:Audio", "choice:Subtitles")
    private val detail = ItemDetail(
        item = Item(id = 1, kind = "show", title = "Show"),
        files = listOf(MediaFileDto(id = 10, filename = "a.mkv"), MediaFileDto(id = 11, filename = "b.mkv")),
        editions = listOf(Item(id = 20, kind = "movie", title = "Cut")),
        children = listOf(Item(id = 30, kind = "episode", title = "One"), Item(id = 31, kind = "episode", title = "Two")),
    )

    @Test fun standardAndMeridianKeepThePickersBeforeEditionsAndChildren() {
        assertEquals(
            actions + choices + listOf("detail-edition:20", "detail-episode:30", "detail-episode:31"),
            detailRemoteKeys(marquee = false, actions = actions, choices = choices, detail = detail),
        )
        // The existing index mapping: header 0, media 1, editions 2–3, children from 4.
        assertEquals(listOf(0, 0, 0, 0, 1, 1, 1, 3, 5, 6),
            detailRemoteKeys(false, actions, choices, detail).map { detailRemoteListIndex(it, false, detail) })
    }

    @Test fun marqueePutsThePickersLastBecauseItDrawsThemLast() {
        val keys = detailRemoteKeys(marquee = true, actions = actions, choices = choices, detail = detail)
        assertEquals(actions + listOf("detail-edition:20", "detail-episode:30", "detail-episode:31") + choices, keys)
        val indexes = keys.map { detailRemoteListIndex(it, true, detail) }
        assertEquals(listOf(0, 0, 0, 0, 2, 4, 5, 6, 6, 6), indexes)
        assertTrue("next never scrolls back up", indexes.zipWithNext().all { (a, b) -> b >= a })
    }
}
