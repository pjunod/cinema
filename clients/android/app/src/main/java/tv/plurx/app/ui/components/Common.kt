package tv.plurx.app.ui.components

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.indication
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.zIndex
import coil.compose.AsyncImage
import coil.request.ImageRequest
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.platform.testTag
import tv.plurx.app.data.Item
import tv.plurx.app.data.Session
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.SurfaceHi
import tv.plurx.app.ui.theme.VideoChrome
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Palette
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.foundation.lazy.rememberLazyListState
import kotlinx.coroutines.launch
import tv.plurx.app.ui.FormFactor
import tv.plurx.app.ui.currentFormFactor
import tv.plurx.app.ui.EncoreChip
import tv.plurx.app.ui.EncoreHeading
import tv.plurx.app.ui.EncoreRow
import tv.plurx.app.ui.EncoreSharedMark
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.encoreCorner
import tv.plurx.app.ui.encoreGap
import tv.plurx.app.ui.EncoreSettingHeight
import tv.plurx.app.ui.EncoreSettingScale
import tv.plurx.app.ui.LocalEncoreTv
import tv.plurx.app.ui.LocalShellStartInset
import tv.plurx.app.ui.rowSide
import tv.plurx.app.remote.*

enum class PosterResolutionPlacement {
    ArtworkOverlay,
    /** Beside the year or episode number where the caption has room, on the artwork otherwise. */
    BelowArtwork,
}

/** Absolute image URL for a server-relative poster/backdrop path (or null). */
fun imageUrl(path: String?): String? = path?.let { Session.url(it) }


@Composable
fun NetworkImage(
    url: String?,
    modifier: Modifier = Modifier,
    contentScale: androidx.compose.ui.layout.ContentScale = androidx.compose.ui.layout.ContentScale.Crop,
) {
    if (url == null) {
        Box(modifier.background(SurfaceHi))
        return
    }
    AsyncImage(
        model = ImageRequest.Builder(LocalContext.current).data(url).crossfade(true).build(),
        contentDescription = null,
        modifier = modifier,
        contentScale = contentScale,
    )
}

/** Marquee's contract (§5) caps focus growth at 1.06; the other layouts keep 1.08. */
internal fun posterFocusScale(marquee: Boolean): Float = if (marquee) 1.06f else 1.08f

/**
 * A poster tile that grows and gains a red outline when focused — the D-pad
 * affordance on Android TV, and a pleasant hover on touch. For episodes it
 * shows "S1 E3", for everything else the year.
 */
@Composable
internal fun PosterCard(
    item: Item,
    modifier: Modifier = Modifier,
    width: Dp = 128.dp,
    resolutionPlacement: PosterResolutionPlacement = PosterResolutionPlacement.ArtworkOverlay,
    landscape: Boolean = false,
    remoteEnabled: Boolean = true,
    remoteActivate: (() -> RemoteOutcome)? = null,
    /** Lines in place of the year or episode number under the title (the Binging rail's state lines). */
    captions: List<String>? = null,
    /** How many lines each of [captions] may take. */
    captionLines: Int = 2,
    /** The card's companion-remote id after the row's prefix; the item id unless one item has two cards. */
    remoteId: String = item.id.toString(),
    /** Marks a title from another server, where such cards stand among this server's own. */
    markShared: Boolean = false,
    /** The whole companion-remote id, for a card that has one of its own wherever it stands. */
    remoteName: String? = null,
    shareLimits: tv.plurx.app.ui.CatalogueLimits? = null,
    captionColor: Color = Muted,
    onClick: () -> Unit,
) {
    var focused by remember { mutableStateOf(false) }
    val palette = Palette
    val badges = posterBadgeMetrics(width)
    // A caption too narrow for the chip lost its year or episode number to it.
    val captionBadge = resolutionPlacement == PosterResolutionPlacement.BelowArtwork && captions == null && captionHoldsResolution(width)
    val focusRing = tvFocusGradient()
    // Encore on a phone or a tablet: smaller corners, a larger title, and an answer to a press.
    val touch = LocalEncoreTouch.current
    val shape = if (touch) encoreCorner(8.dp) else MaterialTheme.shapes.medium
    val badgeShape = if (touch) encoreCorner(6.dp) else MaterialTheme.shapes.small
    val press = remember { MutableInteractionSource() }
    val marqueeFocus = LocalTvFocusStyle.current == TvFocusStyle.Marquee
    val scale by animateFloatAsState(if (focused) posterFocusScale(marqueeFocus) else 1f, label = "poster-scale")

    Column(
        modifier
            // Above its neighbours, or the next poster would cover the shadow.
            .zIndex(if (focused && marqueeFocus) 1f else 0f)
            .remoteAction(remoteName ?: (LocalRemoteItemPrefix.current + ":" + remoteId), item.title, enabled = remoteEnabled) { remoteActivate?.invoke() ?: run { onClick(); RemoteOutcome.Applied } }
            .width(width)
            .scale(scale)
            // Offloaded: the files are gone, the title stays — dimmed, not hidden.
            .then(if (item.offloaded && !palette.isMarquee) Modifier.alpha(0.5f) else Modifier)
            .onFocusChanged { focused = it.isFocused }
            // One focus target, not two. `clickable` already delegates a
            // focusable node, so the trailing `focusable()` was a second focus
            // target on the same layout node. Removing it is hygiene, not a
            // bug fix: the outer target is the one focus search collects, so
            // the ring still lit and centre press still worked. The behaviour
            // that *is* pinned by a test is that the focused card is the node
            // carrying the click — see ShelfFocusTest.
            .clickable(interactionSource = press, indication = null) { onClick() }
    ) {
        Box(
            Modifier
                .fillMaxWidth()
                .testTag("poster-artwork")
                .aspectRatio(if (landscape) 16f / 9f else 2f / 3f)
                .then(if (focused && marqueeFocus) Modifier.shadow(12.dp, shape, clip = false) else Modifier)
                .clip(shape)
                .then(if (touch) Modifier.indication(press, androidx.compose.foundation.LocalIndication.current) else Modifier)
                .background(SurfaceHi)
                .then(
                    if (focused && marqueeFocus) {
                        // Marquee (contract §5): white, never amber; the dark outer
                        // edge keeps it visible on a light surface or light artwork.
                        Modifier.border(4.dp, MarqueeFocusWhite, shape).border(1.dp, MarqueeFocusEdge, shape)
                    } else if (focused) {
                        Modifier.border(2.dp, focusRing, shape)
                    } else {
                        Modifier
                    },
                )
        ) {
            ItemArtwork(
                if (landscape) item.wideArt else item.posterArt,
                // Marquee dims the picture alone, so the badge and title still read.
                Modifier.fillMaxSize().then(if (item.offloaded && palette.isMarquee) Modifier.alpha(0.5f) else Modifier),
            )
            if (item.hasOffloadedLeaves) {
                Text(
                    if (item.offloaded) "Offloaded" else "${item.rollup?.offloaded ?: 0} offloaded",
                    color = Color.White,
                    style = MaterialTheme.typography.labelSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier
                        .testTag("poster-offloaded")
                        .align(Alignment.BottomStart)
                        .padding(badges.inset)
                        .background(Color(0xB3000000), badgeShape)
                        .padding(horizontal = badges.padding, vertical = 2.dp),
                )
            }
            val badge = item.shared?.let { tv.plurx.app.ui.deliveredBadge(item.resolution?.toInt(), it.dynamicRange, shareLimits) }
            if (badge != null) {
                Text(badge, color = Color.White, style = MaterialTheme.typography.labelSmall, maxLines = 1,
                    modifier = Modifier.align(Alignment.BottomStart).padding(6.dp)
                        .background(Color(0xDC10131C), badgeShape).padding(horizontal = 6.dp, vertical = 3.dp))
            }
            val overlayResolution = if (badge != null || captionBadge) null else resolutionLabel(null, item.resolution)
            val watched = item.watch?.watched == true
            if (watched || overlayResolution != null) {
                val horizontalPadding = if (badges.compact) 3.dp else badges.padding
                // Measure both badges in one row so the resolution gets only the width left by the checkmark.
                Row(Modifier.fillMaxWidth().padding(badges.inset)) {
                    if (watched) {
                        Text(
                            "✓",
                            color = palette.accentBadgeInk,
                            fontWeight = FontWeight.Bold,
                            style = if (badges.compact) MaterialTheme.typography.labelSmall else LocalTextStyle.current,
                            modifier = Modifier
                                .testTag("poster-watched")
                                .background(palette.accentFill, badgeShape)
                                .padding(horizontal = horizontalPadding, vertical = 2.dp),
                        )
                    }
                    if (overlayResolution != null) {
                        Spacer(Modifier.weight(1f))
                        Text(
                            overlayResolution,
                            color = Color.White,
                            fontWeight = if (touch) FontWeight.Bold else null,
                            style = if (badges.compact) MaterialTheme.typography.labelSmall else MaterialTheme.typography.labelMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier
                                .testTag("poster-resolution-overlay")
                                .background(Color(0xB3000000), badgeShape)
                                .padding(horizontal = horizontalPadding, vertical = if (badges.compact) 2.dp else 3.dp),
                        )
                    }
                }
            }
            if (markShared && badge == null) item.shared?.let {
                EncoreSharedMark(it.serverName, Modifier.align(Alignment.BottomStart).padding(start = 6.dp, bottom = if (landscape) 9.dp else 6.dp), size = if (landscape) 22.dp else 20.dp)
            }
            item.watch?.let { w ->
                val pct = progressFraction(w.position_ms, w.duration_ms ?: item.runtime_ms)
                if (pct > 0f) {
                    if (touch) Box(Modifier.align(Alignment.BottomStart).fillMaxWidth().height(3.dp).background(VideoChrome.text.copy(alpha = 0.25f)))
                    Box(
                        Modifier
                            .align(Alignment.BottomStart)
                            .fillMaxWidth(pct)
                            .height(3.dp)
                            .background(Accent)
                    )
                }
            }
        }
        Text(
            item.title,
            style = if (touch) MaterialTheme.typography.labelLarge else MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(top = 6.dp),
        )
        if (captions != null) {
            captions.forEach { caption ->
                Text(caption, style = MaterialTheme.typography.labelMedium, color = captionColor, maxLines = captionLines, overflow = TextOverflow.Ellipsis)
            }
            return@Column
        }
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(
                if (landscape) homeMediaMetadata(item) else subtitleFor(item),
                style = MaterialTheme.typography.labelMedium,
                color = Muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (captionBadge && shareLimits == null) item.resolution?.let { height ->
                itemResolutionFact(height)?.let { fact ->
                    MediaFactChip(
                        fact,
                        ground = tv.plurx.app.ui.theme.Bg,
                        Modifier.testTag("poster-resolution-metadata").padding(start = 6.dp),
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

@Composable
fun MediaRow(
    title: String,
    items: List<Item>,
    posterWidth: Dp = 128.dp,
    resolutionPlacement: PosterResolutionPlacement = PosterResolutionPlacement.ArtworkOverlay,
    onViewAll: (() -> Unit)? = null,
    landscape: Boolean = false,
    rowFocusRequester: FocusRequester? = null,
    previousRowFocusRequester: FocusRequester? = null,
    nextRowFocusRequester: FocusRequester? = null,
    remoteKey: String = title,
    cardModifier: @Composable (Item) -> Modifier = { Modifier },
    /** A card to scroll to when the row is first drawn, by item id. */
    revealItem: Long? = null,
    /** Puts the revealed card at the start of the row, even when it was in sight. */
    revealAtStart: Boolean = false,
    /** The card a remote enters the row on before it has been in it (rows that remember, below). */
    enterItem: Long? = null,
    /** Lines under each card's title instead of its year; null keeps the year. */
    captions: ((Item) -> List<String>)? = null,
    captionLines: Int = 2,
    /** The item as its card draws it, when that differs from what it opens. */
    shown: (Item) -> Item = { it },
    /** As [PosterCard]'s. */
    markShared: Boolean = false,
    /** As [PosterCard]'s. */
    remoteName: (Item) -> String? = { null },
    /** Words beside the title, such as whose library the row is. */
    note: String? = null,
    onOpen: (Item) -> Unit,
) = MediaCardRow(
    title = title,
    note = note,
    cards = items,
    item = shown,
    key = { it.id.toString() },
    captions = captions,
    captionLines = captionLines,
    posterWidth = posterWidth,
    resolutionPlacement = resolutionPlacement,
    onViewAll = onViewAll,
    landscape = landscape,
    rowFocusRequester = rowFocusRequester,
    previousRowFocusRequester = previousRowFocusRequester,
    nextRowFocusRequester = nextRowFocusRequester,
    remoteKey = remoteKey,
    cardModifier = cardModifier,
    revealKey = revealItem?.toString(),
    revealAtStart = revealAtStart,
    enterKey = enterItem?.toString(),
    markShared = markShared,
    remoteName = remoteName,
    onOpen = onOpen,
)

/**
 * A shelf of poster cards, one per [cards] entry. [MediaRow] is the common
 * case, one card per item; a row whose item can appear twice (the Binging
 * rail: an invitation and a plan on one show) keys its cards by [key], which
 * is also each card's companion-remote id. [cardModifier] lets the row's
 * owner hold a card (to give focus back to it).
 */
@Composable
internal fun <T> MediaCardRow(
    title: String,
    cards: List<T>,
    item: (T) -> Item,
    key: (T) -> String,
    posterWidth: Dp = 128.dp,
    resolutionPlacement: PosterResolutionPlacement = PosterResolutionPlacement.ArtworkOverlay,
    onViewAll: (() -> Unit)? = null,
    landscape: Boolean = false,
    rowFocusRequester: FocusRequester? = null,
    previousRowFocusRequester: FocusRequester? = null,
    nextRowFocusRequester: FocusRequester? = null,
    remoteKey: String = title,
    /** Lines under each card's title instead of its year; null keeps the year. */
    captions: ((T) -> List<String>)? = null,
    captionLines: Int = 2,
    cardModifier: @Composable (T) -> Modifier = { Modifier },
    /** A card to scroll to when it is named, by its [key]. */
    revealKey: String? = null,
    revealAtStart: Boolean = false,
    enterKey: String? = null,
    markShared: Boolean = false,
    remoteName: (T) -> String? = { null },
    note: String? = null,
    onOpen: (T) -> Unit,
) {
    if (cards.isEmpty()) return
    val side = rowSide()
    val viewAllFocusRequester = remember { FocusRequester() }
    val remotePrefix = "row:" + remoteKey + ":item"
    val remoteRowState = rememberLazyListState()
    val remoteScope = rememberCoroutineScope()
    LaunchedEffect(revealKey) {
        val index = if (revealKey == null) -1 else cards.indexOfFirst { key(it) == revealKey }
        if (index >= 0 && revealAtStart || index >= 0 && remoteRowState.layoutInfo.visibleItemsInfo.none { it.index == index }) remoteRowState.scrollToItem(index)
    }
    RemoteRealizer { wanted ->
        val index = cards.indexOfFirst { (remoteName(it) ?: (remotePrefix + ":" + key(it))) == wanted }
        if (index >= 0) remoteScope.launch { remoteRowState.scrollToItem(index) }
    }
    val touch = LocalEncoreTouch.current
    Column(if (touch) Modifier.padding(top = 4.dp, bottom = 8.dp) else Modifier.padding(vertical = 10.dp)) {
        androidx.compose.foundation.layout.Row(
            // On touch the heading is as tall as View all is to a finger, with or without it.
            if (touch) Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(start = side, end = side - 8.dp)
            else Modifier.fillMaxWidth().padding(start = side, end = side - 8.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            androidx.compose.foundation.layout.Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                if (touch) EncoreHeading(title, Modifier.weight(1f, fill = false))
                else Text(title, style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f, fill = false))
                if (note != null) Text(note, color = Muted, style = MaterialTheme.typography.labelMedium, maxLines = 1, modifier = Modifier.padding(start = 10.dp))
            }
            if (onViewAll != null) {
                Text(
                    "View all",
                    // Encore keeps amber for progress and the selected tab.
                    color = if (LocalEncoreTv.current || touch) Muted else Accent,
                    style = MaterialTheme.typography.labelLarge,
                    modifier = Modifier
                        .remoteAction("row:" + remoteKey + ":all", "View all " + title) { onViewAll(); RemoteOutcome.Applied }
                        .semantics { contentDescription = "View all $title" }
                        .focusRequester(viewAllFocusRequester)
                        .focusProperties {
                            if (previousRowFocusRequester != null) up = previousRowFocusRequester
                            if (rowFocusRequester != null) down = rowFocusRequester
                        }
                        .tvFocusRing(MaterialTheme.shapes.small)
                        .clickable(onClick = onViewAll)
                        .then(if (touch) Modifier.heightIn(min = 48.dp).wrapContentHeight() else Modifier)
                        .padding(8.dp),
                )
            }
        }
        // The two halves of a shelf's focus wiring live in different places,
        // and they have to.
        //
        // *The requester* belongs on the row container. It used to ride on the
        // card at index 0, which a `LazyRow` disposes the moment the viewer
        // scrolls past it; every neighbour aiming `up`/`down` at this shelf was
        // then calling `requestFocus()` on a requester attached to nothing —
        // `IllegalStateException: FocusRequester is not initialized`. The row
        // survives scrolling because the row is what exists, and `focusGroup()`
        // gives the requester a focus target of our own to bind to, which then
        // hands focus to whichever card is on screen.
        //
        // *The `up`/`down` overrides* cannot follow it out here. A card's
        // `FocusTargetNode` resolves its properties with
        // `visitSelfAndAncestors(FocusProperties, untilType = FocusTarget)` —
        // the walk stops at the first ancestor focus target. `LazyRow` carries
        // `Modifier.scrollable` internally, and `ScrollableNode` delegates a
        // `FocusTargetModifierNode` (`Focusability.Never`), which sits between
        // the cards and anything the caller hangs on the row. A
        // `focusProperties` block declared out here is therefore invisible to
        // every card inside it. It goes on the card — where it costs nothing,
        // because what it points at is the neighbour's *container*, and
        // containers do not dispose.
        val upTarget = if (onViewAll != null) viewAllFocusRequester else previousRowFocusRequester
        val cardFocusOrder = remember(upTarget, nextRowFocusRequester) {
            Modifier.focusProperties {
                upTarget?.let { up = it }
                nextRowFocusRequester?.let { down = it }
            }
        }
        // The row holds its last card itself. `focusRestorer` keeps only this
        // group's direct child, which is the lazy list's own focus target, so
        // it gave focus back to the list and the list chose a card by position.
        val remembers = LocalTvFocusStyle.current == TvFocusStyle.Marquee
        val lastCard = remember { mutableStateOf<FocusRequester?>(null) }
        val railBeside = LocalShellStartInset.current > 0.dp
        // A remote's Left and Right are the screen's; a right-to-left row ends at the left.
        val leftToRight = LocalLayoutDirection.current == LayoutDirection.Ltr
        val pastLast = if (leftToRight) FocusDirection.Right else FocusDirection.Left
        val pastFirst = if (leftToRight) FocusDirection.Left else FocusDirection.Right
        CompositionLocalProvider(LocalRemoteItemPrefix provides remotePrefix) {
        LazyRow(
            state = remoteRowState,
            modifier = Modifier
                .testTag(shelfTestTag(title))
                .then(rowFocusRequester?.let { Modifier.focusRequester(it) } ?: Modifier)
                // Marquee asks every row to remember its last-focused card
                // (design reference §3 rule 5); Standard and Meridian keep the
                // container's own hand-off unchanged.
                .focusProperties {
                    if (remembers) onEnter = { if (requestedFocusDirection != FocusDirection.Enter) lastCard.value?.requestFocus() }
                    // The row ends at its last card. Android's search by position
                    // would go on to whatever is furthest right on the page, in
                    // another section. Only a rail beside the page is past the first.
                    onExit = {
                        if (requestedFocusDirection == pastLast || requestedFocusDirection == pastFirst && !railBeside) cancelFocusChange()
                    }
                }
                .focusGroup(),
            contentPadding = PaddingValues(horizontal = side),
            horizontalArrangement = Arrangement.spacedBy(if (touch) encoreGap() else 14.dp),
        ) {
            items(cards, key = key) { card ->
                PosterCard(
                    item(card),
                    modifier = cardModifier(card).then(if (remembers) heldAsLast(lastCard, first = key(card) == enterKey) else Modifier).then(cardFocusOrder),
                    captions = captions?.invoke(card),
                    captionLines = captionLines,
                    remoteId = key(card),
                    width = posterWidth,
                    resolutionPlacement = resolutionPlacement,
                    landscape = landscape,
                    markShared = markShared,
                    remoteName = remoteName(card),
                ) { onOpen(card) }
            }
        }
        }
    }
}

/** Makes [last] this card while it was the row's last with focus, until it scrolls out of the row. */
@Composable
internal fun heldAsLast(last: MutableState<FocusRequester?>, first: Boolean): Modifier {
    val own = remember { FocusRequester() }
    // [first] stands in until the row has been entered.
    LaunchedEffect(own, first) { if (first && last.value == null) last.value = own }
    DisposableEffect(own) { onDispose { if (last.value === own) last.value = null } }
    return Modifier.focusRequester(own).onFocusChanged { if (it.isFocused) last.value = own }
}

/** Stable handle on a shelf's scrolling row, for the D-pad focus tests. */
internal fun shelfTestTag(title: String): String = "shelf-$title"

@Composable
fun <T> ChoicePicker(
    label: String,
    value: T,
    options: List<T>,
    optionLabel: (T) -> String,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
    /** A second line under each option in the open list; null for none. */
    optionDetail: (T) -> String? = { null },
    /**
     * One chip reading "Label  Value" instead of a label over a full-width
     * selector: toolbar size, for screens whose controls sit above content
     * (UI design reference §4, "sort and filters are visible chips"). The
     * remote key, the picker it opens and the choice it makes are the same.
     */
    compact: Boolean = false,
    /** The value as the chip, or Encore's television row, names it, where the list's own words are longer. */
    chipLabel: (T) -> String = optionLabel,
    /** One line saying what the setting does, where the layout has room for it (Encore's television rows). */
    help: String? = null,
) {
    var open by remember { mutableStateOf(false) }
    val television = currentFormFactor() == FormFactor.Television
    if (LocalEncoreTv.current || LocalEncoreTouch.current) {
        val control = modifier.remoteAction("choice:" + label, label) { open = true; RemoteOutcome.Applied }
        if (compact) EncoreChip(label, { open = true }, control, value = chipLabel(value))
        else EncoreRow(label, help, { open = true }, control, value = chipLabel(value), chevron = true, minHeight = EncoreSettingHeight, scale = EncoreSettingScale)
        if (open) RemoteChoiceDialog(label, options.mapIndexed { index, option ->
            RemoteChoice(index.toString(), optionLabel(option), option == value, optionDetail(option)) { onSelect(option); RemoteOutcome.Applied }
        }) { open = false }
        return
    }
    val selectorShape = if (compact) CircleShape else MaterialTheme.shapes.small
    Column(modifier) {
        if (!compact) Text(label, color = Muted, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(bottom = 6.dp))
        Box {
            val selector = Modifier
                // The focus transform must wrap the painted selector so the ring, surface,
                // outline, and label scale as one shape without side gaps.
                .tvFocusRing(selectorShape, focusedScale = if (compact) 1.05f else 1.03f)
                .background(SurfaceHi, selectorShape)
                .border(1.dp, Outline, selectorShape)
                // `clickable` carries the focus target; see PosterCard.
                .remoteAction("choice:" + label, label) { open = true; RemoteOutcome.Applied }
                .clickable { open = true }
            if (compact) {
                Row(
                    selector.heightIn(min = 32.dp).padding(horizontal = 12.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(label, color = Muted, style = MaterialTheme.typography.labelLarge, maxLines = 1)
                    Text(optionLabel(value), fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.labelLarge, maxLines = 1)
                }
            } else {
                Text(
                    optionLabel(value),
                    fontWeight = FontWeight.SemiBold,
                    modifier = selector
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 14.dp),
                )
            }
            if (open && television) {
                RemoteChoiceDialog(label, options.mapIndexed { index, option ->
                    RemoteChoice(index.toString(), optionLabel(option), option == value, optionDetail(option)) { onSelect(option); RemoteOutcome.Applied }
                }) { open = false }
            }
            if (!television) {
                if (open) RemoteRestricted()
                DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                    options.forEach { option ->
                        DropdownMenuItem(modifier = Modifier.tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.02f),
                            text = {
                                Column {
                                    Text(optionLabel(option), color = if (option == value) Accent else MaterialTheme.colorScheme.onSurface)
                                    optionDetail(option)?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelMedium) }
                                }
                            },
                            onClick = { onSelect(option); open = false })
                    }
                }
            }
        }
    }
}

@Composable
fun LoadingBox(modifier: Modifier = Modifier) {
    Box(modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        CircularProgressIndicator(color = Accent)
    }
}

internal fun homeMediaMetadata(item: Item): String = listOfNotNull(
    item.recorded_at?.take(10),
    item.runtime_ms?.takeIf { it > 0 }?.let { "${maxOf(1, it / 60_000)} min" },
).joinToString(" · ").ifEmpty { subtitleFor(item) }

private fun subtitleFor(item: Item): String = when {
    (item.isBook || item.isAudiobook) && !item.author.isNullOrBlank() -> item.author
    item.kind == "folder" && item.child_count != null -> "${item.child_count} items"
    item.kind == "episode" && item.season_number != null && item.episode_number != null ->
        "S${item.season_number} E${item.episode_number}"
    item.year != null -> item.year.toString()
    item.show_title != null -> item.show_title
    else -> item.kind.replaceFirstChar { it.uppercase() }
}

/**
 * Badges drawn on the artwork. A narrow card (a television poster at Small or
 * Medium is 64-78 dp) uses smaller type and tighter padding so the
 * resolution badge and the watched check both fit across the top.
 */
internal data class PosterBadgeMetrics(val compact: Boolean, val inset: Dp, val padding: Dp)

internal val NarrowPosterWidth = 96.dp

internal fun posterBadgeMetrics(width: Dp): PosterBadgeMetrics =
    if (width < NarrowPosterWidth) PosterBadgeMetrics(compact = true, inset = 3.dp, padding = 4.dp)
    else PosterBadgeMetrics(compact = false, inset = 5.dp, padding = 6.dp)

/**
 * Whether the line under a poster this wide holds an episode number and the
 * widest resolution chip side by side. It is asked of the card's size and the
 * text size, not of one title, so every card in a row puts its badge in the
 * same place.
 */
@Composable
private fun captionHoldsResolution(width: Dp): Boolean {
    val measurer = rememberTextMeasurer(cacheSize = 2)
    val caption = MaterialTheme.typography.labelMedium
    val chip = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold)
    val density = LocalDensity.current
    return remember(measurer, caption, chip, density, width) {
        val text = measurer.measure("S10 E12", caption).size.width + measurer.measure("1080p", chip).size.width
        with(density) { text.toDp() } + CaptionChipFrame <= width
    }
}

/** The caption chip without its label: gap 6, padding 7 + 7, icon 13, gap 4, and 2 for rounding. */
private val CaptionChipFrame = 39.dp

private fun progressFraction(positionMs: Long, durationMs: Long?): Float {
    if (durationMs == null || durationMs <= 0) return 0f
    return (positionMs.toFloat() / durationMs).coerceIn(0f, 1f)
}

/** mm:ss or h:mm:ss for the player scrubber. */
fun formatTime(ms: Long): String {
    if (ms <= 0) return "0:00"
    val totalSec = ms / 1000
    val h = totalSec / 3600
    val m = (totalSec % 3600) / 60
    val s = totalSec % 60
    return if (h > 0) "%d:%02d:%02d".format(h, m, s) else "%d:%02d".format(m, s)
}
