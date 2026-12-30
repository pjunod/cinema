package tv.plurx.app.ui.components

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.NonSkippableComposable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.ContentScale
import tv.plurx.app.data.Item
import tv.plurx.app.data.SharedArtworkDescriptor
import tv.plurx.app.data.SharedArtworkSubject
import tv.plurx.app.ui.SharedArtworkImage

/**
 * One picture of a title, whichever server has it: every Encore page draws a
 * title's artwork as [ItemArtwork], and none reads [Item.poster] or
 * [Item.backdrop] itself.
 *
 * Equal means the same picture. A shared title's address is signed again with
 * every read, so its address does not count: a refreshed page keeps what it shows.
 */
@Immutable
internal class ItemArt private constructor(
    val path: String?,
    val subject: SharedArtworkSubject?,
    private val picture: SharedArtworkDescriptor?,
) {
    private val identity: Any = path ?: listOf(subject?.key, picture?.kind, picture?.cache_key)

    val isBackdrop get() = picture?.kind == "backdrop"

    override fun equals(other: Any?) = other is ItemArt && other.identity == identity
    override fun hashCode() = identity.hashCode()

    companion object {
        /** [item]'s poster or its backdrop, whichever is [wide]; the other one stands in when [either]. Null when there is none. */
        fun of(item: Item, wide: Boolean, either: Boolean): ItemArt? {
            val shared = item.shared ?: return when {
                wide -> item.backdrop ?: item.poster.takeIf { either }
                else -> item.poster ?: item.backdrop.takeIf { either }
            }?.let { ItemArt(it, null, null) }
            val subject = shared.artwork ?: return null
            // Refused once the account that read the title has gone.
            fun picture(backdrop: Boolean) = runCatching { subject.descriptor(backdrop) }.getOrNull()
            return (picture(wide) ?: if (either) picture(!wide) else null)?.let { ItemArt(null, subject, it) }
        }
    }
}

/** Its picture for a wide place: the backdrop, else the poster. */
internal val Item.wideArt: ItemArt? get() = ItemArt.of(this, wide = true, either = true)

/** Its poster, and nothing in place of one. */
internal val Item.posterArt: ItemArt? get() = ItemArt.of(this, wide = false, either = false)

/** Its poster, else the backdrop. */
internal val Item.tallArt: ItemArt? get() = ItemArt.of(this, wide = false, either = true)

/** [art], or the neutral block [NetworkImage] draws where there is none. */
@Composable
@NonSkippableComposable // The address of this server's picture follows the session, which an equal [art] does not show.
internal fun ItemArtwork(art: ItemArt?, modifier: Modifier = Modifier, contentScale: ContentScale = ContentScale.Crop) {
    // The first of equal ones, so that a refresh does not load the picture again.
    val held = remember(art) { art }
    val subject = held?.subject
    if (subject == null) NetworkImage(imageUrl(held?.path), modifier, contentScale)
    else SharedArtworkImage(subject, backdrop = held.isBackdrop, modifier = modifier, contentScale = contentScale, waits = true)
}
