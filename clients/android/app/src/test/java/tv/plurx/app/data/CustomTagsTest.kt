package tv.plurx.app.data

import kotlinx.serialization.encodeToString
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class CustomTagsTest {
    private val json = Net.json

    @Test
    fun tagDecodesAndColoursMap() {
        val tags = json.decodeFromString<TagCatalog>(
            """{"tags":[{"id":1,"name":"a","scope":"private","color":"violet","editable":true,"zzz":1}],"colors":["violet"]}""",
        )
        assertTrue(tags.tags.single().isPrivate)
        assertEquals(0xFFA78BFAL, tagColorArgb("violet"))
        assertEquals(0xFF94A3B8L, tagColorArgb("nonsense"))
    }

    @Test
    fun putBodyHoldsOnlyEditableTickedIds() {
        val catalog = listOf(
            Tag(1, "a", editable = true),
            Tag(2, "b", editable = false),
            Tag(3, "c", editable = true),
            Tag(4, "old", editable = true, archived = true),
        )
        assertEquals(listOf(1L, 3L, 4L), tagIdsToSend(catalog, setOf(1, 2, 3, 4, 77)))
        assertEquals(listOf(1L), tagIdsToSend(catalog, setOf(1, 2)))
        // The catalogue failed to load: the title's own editable tags still count.
        assertEquals(listOf(7L), tagIdsToSend(emptyList(), setOf(7, 8), listOf(Tag(7, "on title", editable = true))))
        assertEquals(listOf(1L, 3L), checklistTags(catalog).map { it.id }.filter { it != 4L })
        assertTrue(checklistTags(catalog).none { it.archived || !it.editable })
        assertEquals("""{"tag_ids":[1,3]}""", json.encodeToString(TagIdsBody(listOf(1, 3))))
        assertEquals("""{"name":"x","scope":"private"}""", json.encodeToString(TagCreateBody("x", "private")))
    }
}
