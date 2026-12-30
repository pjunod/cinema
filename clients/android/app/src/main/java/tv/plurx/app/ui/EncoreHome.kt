package tv.plurx.app.ui

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.BringIntoViewSpec
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import tv.plurx.app.data.Item
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.itemResolutionFact
import tv.plurx.app.ui.components.qualityFacts
import tv.plurx.app.ui.components.wideArt
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import kotlin.math.roundToInt

/*
 * Encore's Home on a television (ENCORE-DESIGN-CONTRACT.md §5.1). HomeScreen
 * still owns the shelves; this owns the band over them: the featured title
 * with its actions on arrival, the focused card's own facts while browsing.
 *
 * Focus map: docs/clients/ENCORE-TV-FOCUS-MAPS.md §1, "Home".
 */

/** The band's height with its actions, and while the shelves have focus. */
internal val EncoreBandArrival: Dp = 370.dp
internal val EncoreBandBrowsing: Dp = 246.dp

/** A 16:9 card in a shelf. */
internal val EncoreStillWidth: Dp = 176.dp

/** How long focus rests on a card before the artwork and its file's facts are asked for. */
internal const val ENCORE_BAND_SETTLE_MS = 250L

/** The band's actions, by the name that is saved when one of them opens a page. */
internal const val FEATURE_PLAY = "play"
internal const val FEATURE_DETAILS = "details"
internal const val FEATURE_START_OVER = "start-over"

/** The title Home leads with: the first one in progress, else the newest addition. */
internal data class EncoreFeature(val item: Item, val inProgress: Boolean) {
    val eyebrow get() = if (inProgress) "CONTINUE WATCHING" else "NEW IN YOUR LIBRARY"
}

internal fun encoreFeature(continueWatching: List<Item>, recentlyAdded: List<Item>): EncoreFeature? =
    continueWatching.firstOrNull()?.let { EncoreFeature(it, true) } ?: recentlyAdded.firstOrNull()?.let { EncoreFeature(it, false) }

/** What is under a Continue Watching card: "S1 · E7 · 31 min left". */
internal fun encoreContinueCaption(item: Item): String =
    listOfNotNull(encoreEpisodeNumber(item), encoreRemaining(item)).joinToString(" · ").ifEmpty { encoreMeta(item) }

/** Under a Next up card, whose title is its show: "S2 · E4" and the episode's own name, on one line or two. */
internal fun encoreNextCaptions(item: Item, lines: Int): List<String> {
    val parts = if (item.kind == "episode") listOfNotNull(encoreEpisodeNumber(item), item.title.takeIf { item.show_title != null }) else emptyList()
    return parts.ifEmpty { listOf(encoreMeta(item)) }.let { if (lines == 1) listOf(it.joinToString(" · ")) else it }
}

/** What the band describes when it is not the featured title: a card and its row. */
private data class BandCard(val eyebrow: String, val item: Item)

/**
 * Which part of Home holds the remote. Saved with the page, so a title opened
 * from a shelf returns to its card with the band as it was, and one opened
 * from the band returns to its action.
 */
@Stable
internal class EncoreHomeState(shelf: String? = null, action: String = FEATURE_PLAY, private val card: ItemFocus = ItemFocus()) {
    /** The shelf with focus, or null while the band's actions have it. */
    var shelf by mutableStateOf(shelf)
        private set
    var action by mutableStateOf(action)
        internal set
    private var shown by mutableStateOf<BandCard?>(null)

    /** The shelf this page was left on; only its cards are waited for. */
    internal val arrivalShelf = shelf
    internal val tops = mutableStateMapOf<String, Int>()
    internal val actions = mapOf(FEATURE_PLAY to FocusRequester(), FEATURE_DETAILS to FocusRequester(), FEATURE_START_OVER to FocusRequester())

    /** Up from the first shelf. */
    val feature: FocusRequester get() = actions.getValue(FEATURE_PLAY)

    internal fun onAction(name: String) { shelf = null; action = name }

    /** Reports the shelf's place on the page and when focus is in it. */
    fun shelf(key: String): Modifier = Modifier
        .onPlaced { tops[key] = it.positionInParent().y.roundToInt() }
        .onFocusChanged { if (it.hasFocus) shelf = key }

    /** Holds a shelf's card: the band shows it while it has focus, and a returning page gives focus back to it. */
    @Composable
    fun card(shelf: String, eyebrow: String, item: Item, index: Int): Modifier =
        (if (shelf == arrivalShelf) card.card(item.id, index) else Modifier).onFocusChanged {
            if (it.isFocused) { shown = BandCard(eyebrow.uppercase(), item); card.keep(item.id, index) }
        }

    /** The card its shelf scrolls to when the page is shown again. */
    fun reveal(shelf: String): Long? = card.id.takeIf { shelf == arrivalShelf && card.returning }

    internal val described: Pair<String, Item>? get() = shown?.takeIf { shelf != null }?.let { it.eyebrow to it.item }

    /**
     * The page's first focus, once: the card or action it was left on, else
     * the main action, else the first shelf when Home has nothing to feature.
     */
    @Composable
    internal fun Arrive(featured: Boolean, shelves: Map<String, FocusRequester>, ids: List<Long>) {
        val held = arrivalShelf?.takeIf { it in shelves }
        card.Arrive(ids, enabled = held != null) {}
        val ready = featured || shelves.isNotEmpty()
        LaunchedEffect(ready) {
            if (card.settled || !ready || held != null && ids.isNotEmpty()) return@LaunchedEffect
            val target = held?.let(shelves::get) ?: actions[action].takeIf { featured } ?: shelves.values.firstOrNull() ?: return@LaunchedEffect
            withFrameNanos { }
            runCatching { target.requestFocus() }
            card.settled = true
        }
    }

    companion object {
        val Saver = listSaver<EncoreHomeState, Any?>(
            save = { listOf(it.shelf, it.action, it.card.id, it.card.index) },
            restore = { EncoreHomeState(it[0] as String?, it[1] as String, ItemFocus(it[2] as Long?, it[3] as Int)) },
        )
    }
}

@Composable
internal fun rememberEncoreHome(): EncoreHomeState = rememberSaveable(saver = EncoreHomeState.Saver) { EncoreHomeState() }

/** Leaves the scroll position to the page, which lines a whole shelf up under the band. */
@OptIn(ExperimentalFoundationApi::class)
internal val PageScrollsItself = object : BringIntoViewSpec {
    override fun calculateScrollDistance(offset: Float, size: Float, containerSize: Float): Float = 0f
}

/**
 * The band and the shelves under it. [feature] null means Home has nothing in
 * progress and nothing new: the shelves then lead, and the band follows them.
 * [facts] reads a title's file for its full pills.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun EncoreHome(
    state: EncoreHomeState,
    feature: EncoreFeature?,
    shelves: Map<String, FocusRequester>,
    arrivalIds: List<Long>,
    facts: suspend (Long) -> List<MediaFact>?,
    onPlay: (startOver: Boolean) -> Unit,
    onDetails: () -> Unit,
    content: @Composable () -> Unit,
) {
    val browsing = state.shelf != null || feature == null
    val described = state.described ?: feature?.let { it.eyebrow to it.item }
    val item = described?.second
    // Text follows focus at once; the picture and the file's facts wait until
    // focus rests, so running along a shelf fetches neither.
    var art by remember { mutableStateOf(item?.wideArt) }
    val known = remember { mutableStateMapOf<Long, List<MediaFact>>() }
    // The page's first subject waits for nothing.
    var settled by remember { mutableStateOf(false) }
    LaunchedEffect(item) {
        val subject = item ?: return@LaunchedEffect
        val picture = subject.wideArt
        if (settled) delay(ENCORE_BAND_SETTLE_MS)
        settled = true
        art = picture
        if (subject.id !in known) catchingUnlessCancelled { facts(subject.id) }.getOrNull()?.let { known[subject.id] = it }
    }
    state.Arrive(featured = feature != null, shelves = shelves, ids = arrivalIds)

    val scroll = rememberScrollState()
    LaunchedEffect(state.shelf, state.shelf?.let { state.tops[it] }) {
        val shelf = state.shelf
        if (shelf == null) scroll.animateScrollTo(0) else state.tops[shelf]?.let { scroll.animateScrollTo(it) }
    }
    val band by animateDpAsState(if (browsing) EncoreBandBrowsing else EncoreBandArrival, tween(300), label = "encore-band")

    Box(Modifier.fillMaxSize()) {
        EncoreBackdrop(art)
        Column(Modifier.fillMaxSize()) {
            Box(Modifier.fillMaxWidth().height(band).testTag("encore-home-band")) {
                if (item != null) Column(
                    Modifier.padding(start = EncoreTvEdge, top = if (browsing) 97.dp else 103.dp, end = EncoreTvEdge).widthIn(max = 480.dp),
                    verticalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    Text(described.first, color = Muted, style = MaterialTheme.typography.labelMedium.copy(letterSpacing = 0.12.em), fontWeight = FontWeight.SemiBold, maxLines = 1)
                    EncoreHeadline(item.show_title ?: item.title, if (browsing) 32 else 44)
                    encoreEpisodeLine(item)?.let { Text(it, color = OnBg, style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                    EncoreFactsLine(encoreMeta(item), known[item.id] ?: listOfNotNull(itemResolutionFact(item.resolution)), from = item.shared?.serverName)
                    item.overview?.takeIf { it.isNotBlank() }?.let {
                        Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium.copy(lineHeight = 19.sp), maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 400.dp))
                    }
                }
                // Always here, so Up from the first shelf has somewhere to go;
                // drawn only when the band is theirs.
                if (feature != null) Column(
                    Modifier.align(Alignment.BottomStart).padding(start = EncoreTvEdge, bottom = 16.dp).alpha(if (browsing) 0f else 1f),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    episodeProgress(feature.item)?.let { EncoreProgress(it, encoreRemaining(feature.item)) }
                    val resumes = (feature.item.watch?.position_ms ?: 0L) > 3_000
                    val below = shelves.values.firstOrNull()
                    @Composable fun action(name: String, label: String, primary: Boolean = false, press: () -> Unit) = EncoreButton(
                        label, press, primary = primary, icon = if (primary) Icons.Filled.PlayArrow else null,
                        modifier = Modifier
                            .focusRequester(state.actions.getValue(name))
                            .onFocusChanged { if (it.isFocused) state.onAction(name) }
                            .focusProperties { below?.let { down = it } }
                            .remoteAction("home:feature:$name", label) { press(); RemoteOutcome.Applied },
                    )
                    // Down from the pill reaches the action last used, not the one below the tab.
                    Row(
                        Modifier.focusProperties { onEnter = { state.actions[state.action]?.requestFocus() } }.focusGroup(),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        action(FEATURE_PLAY, if (resumes) "Resume" else "Play", primary = true) { onPlay(false) }
                        action(FEATURE_DETAILS, "Details") { onDetails() }
                        if (resumes) action(FEATURE_START_OVER, "Start over") { onPlay(true) }
                    }
                }
            }
            val rows = LocalBringIntoViewSpec.current
            CompositionLocalProvider(LocalBringIntoViewSpec provides PageScrollsItself) {
                Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(scroll)) {
                    // A row still scrolls its own cards into view.
                    CompositionLocalProvider(LocalBringIntoViewSpec provides rows) { content() }
                    Spacer(Modifier.height(27.dp))
                }
            }
        }
    }
}
