package tv.plurx.app.data

import kotlinx.serialization.Serializable

/**
 * Custom tags (docs/features/CUSTOM-TAGS-CLIENTS.md). Every field has a
 * default and unknown keys are ignored (`Net.json`), so an older or newer
 * server still decodes.
 */
@Serializable
data class Tag(
    val id: Long,
    val name: String,
    /** `household` or `private`. */
    val scope: String = "household",
    val color: String = "slate",
    val suggest_terms: List<String> = emptyList(),
    val archived: Boolean = false,
    val item_count: Long = 0,
    val editable: Boolean = false,
) {
    val isPrivate get() = scope == "private"
}

@Serializable
data class ItemTags(val tags: List<Tag> = emptyList())

@Serializable
data class TagCatalog(
    val tags: List<Tag> = emptyList(),
    val can_manage_household: Boolean = false,
    val colors: List<String> = emptyList(),
)

@Serializable
data class TagIdsBody(val tag_ids: List<Long>)

/** `scope` has no default on purpose: defaults are not encoded and the server needs it. */
@Serializable
data class TagCreateBody(val name: String, val scope: String)

/** Colour name to ARGB, per the contract. Unknown names read as slate. */
fun tagColorArgb(name: String): Long = when (name) {
    "violet" -> 0xFFA78BFA
    "blue" -> 0xFF60A5FA
    "teal" -> 0xFF2DD4BF
    "green" -> 0xFF4ADE80
    "lime" -> 0xFFA3E635
    "amber" -> 0xFFFBBF24
    "orange" -> 0xFFFB923C
    "red" -> 0xFFF87171
    "pink" -> 0xFFF472B6
    else -> 0xFF94A3B8
}

/** Tags the checklist offers: editable and not archived. */
fun checklistTags(catalog: List<Tag>): List<Tag> = catalog.filter { it.editable && !it.archived }

/**
 * The PUT body: every ticked tag the reader may edit. Ids outside the catalog's
 * editable set are never sent (the server leaves those alone); an archived
 * editable tag already on the title stays ticked so saving does not strip it.
 */
fun tagIdsToSend(catalog: List<Tag>, ticked: Set<Long>, current: List<Tag> = emptyList()): List<Long> =
    // The title's own editable tags count even when the catalogue did not
    // load: the server removes every editable tag the body leaves out.
    (catalog + current.filter { c -> catalog.none { it.id == c.id } })
        .filter { it.editable && it.id in ticked }.map { it.id }.sorted()
