package tv.plurx.app.ui

import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import tv.plurx.app.data.BINGE_POLL_MS
import tv.plurx.app.data.BingeBadge
import tv.plurx.app.data.BingeCopy
import tv.plurx.app.data.BingeFrom
import tv.plurx.app.data.BingeOp
import tv.plurx.app.data.BingePageContext
import tv.plurx.app.data.BingePauseNotice
import tv.plurx.app.data.BingePerson
import tv.plurx.app.data.BingeRailCard
import tv.plurx.app.data.BingeRole
import tv.plurx.app.data.BingeStatus
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.bingeErrorPlan
import tv.plurx.app.data.bingeMe
import tv.plurx.app.data.bingeMemberChip
import tv.plurx.app.data.bingeOpenToJoin
import tv.plurx.app.data.bingePageContext
import tv.plurx.app.data.bingePauseNotice
import tv.plurx.app.data.bingePersonName
import tv.plurx.app.data.bingeRailLines
import tv.plurx.app.data.bingeRole
import tv.plurx.app.data.bingeSkipAction
import tv.plurx.app.data.bingeStatusLine
import tv.plurx.app.data.bingeStripActions
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.components.MediaCardRow
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvOutlinedButton
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.inFlight
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Warning

// ---- binge plans on the show page: the strip, badges, Skip, and the Home rail ----
//
// docs/features/PIPELINE-CONTRACT-BINGE.md, "Screens". Every decision lives
// in data/Binge.kt; this file reads, draws and wires. Rules it keeps:
//
// - Plan events are asynchronous. A write answers at once and its result
//   shows through the next read, so every write is followed by a re-read, and
//   the `local` overlay draws the pending state ("Asked", "Leaving").
// - Reads poll every 30 s only while the page is on screen and the app is in
//   the foreground (`repeatOnLifecycle(STARTED)`, as OffloadSection does). A
//   failed poll keeps the last answer. A poll changes state, not structure:
//   the focused control stays the same node, so nothing scrolls and focus
//   stays put; if the focused control is gone, focus goes to the strip's
//   first action, else to the page's primary action.
// - `supported: false`, a 404 or a 409 `no_external_ids` draws nothing, and
//   nothing here ever holds up the page or playback.

/** One show page's binge read, shared by the strip, the episode badges and Skip. */
@Stable
internal class BingeShowState(val context: BingePageContext, initial: BingeStatus?) {
    var status by mutableStateOf(initial)
    /** Names that invitations carry (the read has ids only). */
    var people by mutableStateOf<List<BingePerson>>(emptyList())
    /** The strip's message line: what the last action did or why it was refused. */
    var notice by mutableStateOf<String?>(null)
    /**
     * A write (or the re-read after a dialog's write) is in flight. It stays
     * set until the re-read after the write has landed, so no redraw, poll
     * or stale role re-enables a button that would submit twice. Only the
     * write that set it clears it; a poll only ever replaces [status].
     */
    var busy by mutableStateOf(false)

    /** Run [block] as the one write in flight, then re-read; false when another is running. */
    suspend fun exclusive(vm: AppViewModel, block: suspend () -> Unit): Boolean {
        if (busy) return false
        busy = true
        try {
            block()
            try {
                reread(vm)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // The last answer stays; the next poll catches up.
            }
        } finally {
            busy = false
        }
        return true
    }

    suspend fun reread(vm: AppViewModel) = reread(read = { vm.bingeShow(context.showId) }, names = vm::bingePeople)

    /**
     * Draw [read]'s answer the moment it lands, then fetch the names it
     * needs. The read is ordered (a null answer was overtaken by a newer
     * read); the names are not, so nothing may suspend between landing and
     * drawing, or a newer read drawn meanwhile would be overwritten by this
     * older one.
     */
    internal suspend fun reread(read: suspend () -> BingeStatus?, names: suspend () -> List<BingePerson>) {
        val answer = read() ?: return
        status = answer
        if (answer.local.invitations.isNotEmpty() || answer.local.invited.isNotEmpty()) people = names()
    }
}

/**
 * The control that held focus is no longer drawn (a read changed the role
 * under it), so focus must be put somewhere; false while it is still there,
 * so a poll that redraws the same controls never moves focus.
 */
internal fun bingeFocusLost(focused: String?, drawn: List<String>): Boolean = focused != null && focused !in drawn

/**
 * The page's binge read, polled while it is on screen; null for a page that
 * has no binge UI (a movie, a special, anything outside a show).
 */
@Composable
internal fun rememberBingeShow(vm: AppViewModel, detail: ItemDetail): BingeShowState? {
    val context = remember(detail.item.id, detail.ancestors) { bingePageContext(detail) }
    val state = remember(context) { context?.let { BingeShowState(it, vm.bingeCached(it.showId)) } }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(state, lifecycle) {
        val show = state ?: return@LaunchedEffect
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                try {
                    show.reread(vm)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // The last answer stays on screen.
                }
                delay(BINGE_POLL_MS)
            }
        }
    }
    return state
}

/** The strip's controls for the companion remote, in drawn order. */
internal fun bingeRemoteKeys(state: BingeShowState?, viewer: tv.plurx.app.data.BingeViewer): List<String> {
    if (state == null) return emptyList()
    val now = System.currentTimeMillis() / 1000
    return if (state.context.kind == "episode") listOfNotNull(bingeSkipAction(state.status, viewer, state.context.itemId))
    else bingeStripActions(state.status, viewer, now)
}

private sealed interface StripDialog {
    data object Start : StripDialog
    data class Join(val mode: BingeJoinMode, val initial: BingeFrom? = null) : StripDialog
    data class Confirm(val kind: BingeConfirmKind) : StripDialog
}

/**
 * The strip above the season or episode list, by role (PHASE3-PLAN §2.1):
 * the plan's lines, members, sent invitations, the actions, and a message
 * line. Drawn on show and season pages; nothing for role `off`.
 * [primaryFocus] is the page's primary action, focus's last resort.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun BingeSection(vm: AppViewModel, state: BingeShowState, primaryFocus: FocusRequester?) {
    if (state.context.kind == "episode") return
    val scope = rememberCoroutineScope()
    val viewer = vm.bingeViewer
    val status = state.status
    val role = bingeRole(status, viewer)
    val now = System.currentTimeMillis() / 1000
    val keys = bingeStripActions(status, viewer, now)
    val requesters = remember { HashMap<String, FocusRequester>() }
    fun requester(key: String) = requesters.getOrPut(key) { FocusRequester() }
    var focusedKey by remember { mutableStateOf<String?>(null) }
    var dialog by remember { mutableStateOf<StripDialog?>(null) }
    var opener by remember { mutableStateOf<String?>(null) }
    var restore by remember { mutableIntStateOf(0) }

    // The focused control left the strip (its role changed under it): move
    // focus to the strip's first action, else the page's primary action.
    // `before` is read while composing, before the removal clears it.
    val before = focusedKey
    LaunchedEffect(keys) {
        if (!bingeFocusLost(before, keys) || dialog != null) return@LaunchedEffect
        withFrameNanos { }
        val target = keys.firstOrNull()?.let(::requester) ?: primaryFocus
        if (target != null) runCatching { target.requestFocus() }
    }
    // A dialog closed: give focus back to the control that opened it.
    LaunchedEffect(restore) {
        if (restore == 0) return@LaunchedEffect
        withFrameNanos { }
        val target = opener?.takeIf { it in keys }?.let(::requester) ?: keys.firstOrNull()?.let(::requester) ?: primaryFocus
        if (target != null) runCatching { target.requestFocus() }
    }
    if (role == BingeRole.Off || status == null) return

    // A dialog's write has landed: its re-read holds the strip's buttons
    // disabled too, so the stale role cannot offer the same action again.
    fun reread() = scope.launch { if (!state.exclusive(vm) {}) runCatching { state.reread(vm) } }
    fun write(op: BingeOp, success: String? = null, block: suspend () -> Unit) {
        if (state.busy) return
        state.notice = null
        scope.launch {
            state.exclusive(vm) {
                try {
                    block()
                    state.notice = success
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    state.notice = bingeErrorPlan(e, op).text
                }
            }
        }
    }
    fun open(key: String, next: StripDialog) {
        if (state.busy) return
        state.notice = null
        opener = key
        dialog = next
    }
    fun closed(result: BingeDialogResult?) {
        dialog = null
        if (result != null) {
            state.notice = result.notice
            if (result.reread) reread()
        }
        restore++
    }

    val showId = state.context.showId
    val line = bingeStatusLine(status, state.people)
    val pause = bingePauseNotice(status, viewer, now)
    val invitation = status.local.invitations.firstOrNull()
    val people = state.people

    @Composable
    fun StripButton(key: String, label: String, primary: Boolean = false, onClick: () -> Unit) {
        // Busy keeps the button focusable (see inFlight): the D-pad focus on
        // it survives the write, and a click does nothing until it lands.
        val click = { if (!state.busy) onClick() }
        val modifier = Modifier
            .focusRequester(requester(key))
            .onFocusChanged { if (it.isFocused) focusedKey = key }
            .remoteAction(key, label, enabled = !state.busy) { onClick(); RemoteOutcome.Applied }
            .inFlight(state.busy)
            .testTag(key)
        if (primary) TvButton(onClick = click, modifier = modifier) { Text(label, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        else TvOutlinedButton(onClick = click, modifier = modifier) { Text(label, maxLines = 1, overflow = TextOverflow.Ellipsis) }
    }

    Column(
        Modifier
            .fillMaxWidth()
            .testTag("binge-strip")
            .onFocusChanged { if (!it.hasFocus && dialog == null) focusedKey = null }
            .border(1.dp, Outline, MaterialTheme.shapes.medium)
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        // The plan's lines, announced politely when a read changes them.
        Column(Modifier.semantics { liveRegion = LiveRegionMode.Polite }, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            @Composable fun pending(text: String) = Text("◌ $text", color = Accent, style = MaterialTheme.typography.bodyMedium)
            @Composable fun planLines() {
                line.state?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
                line.waiting?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodySmall) }
            }
            when (role) {
                BingeRole.NoPlan -> if (status.state == "ended" || status.state == "declined") planLines()
                BingeRole.Starting -> {
                    pending(BingeCopy.text("local.starting"))
                    status.local.starting.firstOrNull { !it.leaving }?.from?.let {
                        Text(BingeCopy.text("local.from", "s" to it.season, "e" to it.episode), color = Muted, style = MaterialTheme.typography.bodySmall)
                    }
                }
                BingeRole.Invited -> {
                    Text(BingeCopy.text("invite.received", "name" to bingePersonName(invitation?.inviter, people), "show" to state.context.showTitle))
                    planLines()
                }
                BingeRole.Asked -> { pending(BingeCopy.text(if (bingeOpenToJoin(status)) "local.joining" else "local.asked")); planLines() }
                BingeRole.Member -> {
                    planLines()
                    pause?.let { Text("⚠ ${it.text}", color = Warning, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.testTag("binge-pause")) }
                }
                BingeRole.Leaving -> pending(BingeCopy.text("local.leaving"))
                BingeRole.Outsider -> planLines()
                BingeRole.Off -> Unit
            }
        }
        // Members (the read lists them for members, the requester and admins).
        if ((role == BingeRole.Member || role == BingeRole.Outsider) && status.members.isNotEmpty()) {
            val me = bingeMe(status, viewer)
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.semantics { contentDescription = BingeCopy.text("act.members") },
            ) {
                status.members.forEach { member ->
                    val chip = bingeMemberChip(member, me)
                    val paused = member.state == "paused"
                    Text(
                        if (paused) "⏸ $chip" else chip,
                        style = MaterialTheme.typography.labelMedium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .clearAndSetSemantics { contentDescription = chip }
                            .border(1.dp, if (paused) Warning else Outline, MaterialTheme.shapes.small)
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
            }
        }
        // Invitations this person sent, each with Take back.
        if (role == BingeRole.Member) status.local.invited.forEach { sent ->
            val name = bingePersonName(sent.invitee, people)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(BingeCopy.text("invite.sent", "name" to name), modifier = Modifier.weight(1f, fill = false), maxLines = 1, overflow = TextOverflow.Ellipsis)
                StripButton("binge:take-back:${sent.id}", BingeCopy.text("act.take_back")) {
                    write(BingeOp.TakeBack, BingeCopy.text("toast.taken_back")) { vm.bingeTakeBack(sent.id) }
                }
            }
        }
        val actions = keys.filterNot { it.startsWith("binge:take-back:") }
        if (actions.isNotEmpty()) FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            actions.forEach { key ->
                when (key) {
                    "binge:start" -> StripButton(key, BingeCopy.text("act.start"), primary = true) { open(key, StripDialog.Start) }
                    "binge:withdraw" -> StripButton(key, BingeCopy.text("act.withdraw")) { write(BingeOp.Leave) { vm.bingeLeave(showId) } }
                    "binge:accept" -> StripButton(key, BingeCopy.text("act.accept"), primary = true) {
                        invitation?.let { open(key, StripDialog.Join(BingeJoinMode.Accept(it, people))) }
                    }
                    "binge:decline" -> StripButton(key, BingeCopy.text("act.decline")) {
                        invitation?.let { sent -> write(BingeOp.Decline) { vm.bingeDecline(sent.id) } }
                    }
                    "binge:pick-up" -> {
                        val from = (pause as? BingePauseNotice.Paused)?.from ?: BingeFrom(1, 1)
                        StripButton(key, BingeCopy.text("act.pick_up", "s" to from.season, "e" to from.episode), primary = true) {
                            write(BingeOp.Join, BingeCopy.text("toast.asked")) { vm.bingeJoin(showId, from) }
                        }
                    }
                    "binge:leave" -> StripButton(key, BingeCopy.text("act.leave")) { open(key, StripDialog.Confirm(BingeConfirmKind.Leave)) }
                    "binge:end" -> StripButton(key, BingeCopy.text("act.end")) { open(key, StripDialog.Confirm(BingeConfirmKind.End)) }
                    "binge:join" -> StripButton(key, BingeCopy.text("act.join"), primary = true) { open(key, StripDialog.Join(BingeJoinMode.Open)) }
                    "binge:ask" -> StripButton(key, BingeCopy.text("act.ask_join"), primary = true) { open(key, StripDialog.Join(BingeJoinMode.Ask)) }
                }
            }
        }
        state.notice?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("binge-notice").semantics { liveRegion = LiveRegionMode.Polite })
        }
    }

    when (val open = dialog) {
        null -> Unit
        // The dialogs write in this scope, not their own: closing one never
        // cancels a write, and its outcome always comes back here.
        StripDialog.Start -> BingeStartDialog(vm, scope, showId, state.context.showTitle, status, ::closed)
        is StripDialog.Join -> BingeJoinCard(vm, scope, showId, state.context.showTitle, open.mode, open.initial, ::closed)
        is StripDialog.Confirm -> BingeConfirmDialog(vm, scope, showId, open.kind, ::closed)
    }
}

/** An episode row's badge: an icon and text, never colour alone. */
@Composable
internal fun BingeEpisodeBadge(badge: BingeBadge) {
    Row(
        Modifier.testTag("binge-badge").clearAndSetSemantics { contentDescription = badge.text },
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (badge.icon.isNotEmpty()) Text(badge.icon, color = Accent, style = MaterialTheme.typography.labelMedium)
        Text(badge.text, style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/**
 * *Skip this episode* on an episode page, beside the watched controls, for
 * an active member; once skipped, "Skipped" and *Undo skip*. One button for
 * both, so the write's re-read keeps focus on it.
 */
@Composable
internal fun BingeSkipButton(vm: AppViewModel, state: BingeShowState) {
    val scope = rememberCoroutineScope()
    val itemId = state.context.itemId
    val key = bingeSkipAction(state.status, vm.bingeViewer, itemId) ?: return
    val skipped = key == "binge:unskip"
    val label = BingeCopy.text(if (skipped) "act.undo_skip" else "act.skip")
    fun act() {
        if (state.busy) return
        state.notice = null
        scope.launch {
            state.exclusive(vm) {
                try {
                    if (skipped) vm.bingeUnskip(itemId) else vm.bingeSkip(itemId)
                    state.notice = if (skipped) BingeCopy.text("toast.unskipped") else null
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    state.notice = bingeErrorPlan(e, if (skipped) BingeOp.Unskip else BingeOp.Skip).text
                }
            }
        }
    }
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        TvTextButton(
            onClick = ::act,
            modifier = Modifier.remoteAction(key, label, enabled = !state.busy) { act(); RemoteOutcome.Applied }.inFlight(state.busy).testTag("binge:skip"),
        ) { Text(if (skipped) "↷ ${BingeCopy.text("ep.skipped")} · $label" else label) }
        state.notice?.let {
            Text(it, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 12.dp).semantics { liveRegion = LiveRegionMode.Polite })
        }
    }
}

// ---- Home: the Binging rail (frame 4) -----------------------------------------------

/** The rail's companion-remote keys, as MediaCardRow names its cards: one per card, in drawn order. */
internal fun bingeRailRemoteKeys(home: BingeHome?): List<String> =
    home?.cards?.filter { it.show in home.shows }?.map { "row:binging:item:${it.id}" }.orEmpty()

/**
 * One card per invitation ("{inviter} invited you"), then one per plan (the
 * show's poster, its state line, the viewer's next episode), then one per
 * plan the owner opened that the viewer is not in ("Open to join"), as the
 * web draws them: a show can have several. A plan card opens the show; an
 * invitation or an open plan opens the join card, and focus comes back to that card when
 * it closes.
 */
@Composable
internal fun BingeHomeRail(
    vm: AppViewModel,
    home: BingeHome,
    posterWidth: Dp,
    rowFocusRequester: FocusRequester?,
    previousRowFocusRequester: FocusRequester?,
    nextRowFocusRequester: FocusRequester?,
    /** The page's own hold on a card, given the show it stands for. */
    cardModifier: @Composable (Item) -> Modifier = { Modifier },
    onOpenItem: (Long) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    var joining by remember { mutableStateOf<BingeRailCard?>(null) }
    // A card's write has landed but the rail has not re-read yet: its stale
    // invitation must not open a second accept.
    var settling by remember { mutableStateOf(false) }
    var restore by remember { mutableIntStateOf(0) }
    // The card that opened the join card, by its id, to give focus back to.
    var opener by remember { mutableStateOf<String?>(null) }
    val requesters = remember { HashMap<String, FocusRequester>() }
    fun requester(id: String) = requesters.getOrPut(id) { FocusRequester() }
    LaunchedEffect(restore) {
        if (restore == 0) return@LaunchedEffect
        withFrameNanos { }
        // The opener when it is still on the rail (the row has no focus
        // restorer outside Marquee, so the row's requester would land on its
        // first card); else the rail, else a neighbouring row.
        val cards = vm.home.value.binging?.cards.orEmpty()
        val own = opener?.takeIf { id -> cards.any { it.id == id } }?.let(::requester)
        if (own != null && runCatching { own.requestFocus() }.isSuccess) return@LaunchedEffect
        val target = rowFocusRequester?.takeIf { cards.isNotEmpty() } ?: nextRowFocusRequester ?: previousRowFocusRequester
        if (target != null) runCatching { target.requestFocus() }
    }
    val cards = home.cards.filter { it.show in home.shows }
    val me = home.overview.me ?: vm.bingeViewer.id
    MediaCardRow(
        title = BingeCopy.text("rail.title"),
        cards = cards,
        item = { home.shows.getValue(it.show) },
        key = { it.id },
        posterWidth = posterWidth,
        remoteKey = "binging",
        rowFocusRequester = rowFocusRequester,
        previousRowFocusRequester = previousRowFocusRequester,
        nextRowFocusRequester = nextRowFocusRequester,
        captions = { card -> bingeRailLines(card, home.shows.getValue(card.show).title, me, home.people) },
        cardModifier = { card -> Modifier.focusRequester(requester(card.id)).then(cardModifier(home.shows.getValue(card.show))) },
        onOpen = { card ->
            when (card) {
                is BingeRailCard.Plan -> onOpenItem(card.show)
                else -> if (!settling && joining == null) { opener = card.id; joining = card }
            }
        },
    )
    val card = joining
    val show: Item? = card?.let { home.shows[it.show] }
    if (card != null && show != null) {
        val mode = when (card) {
            is BingeRailCard.Invitation -> BingeJoinMode.Accept(card.invitation, home.people)
            else -> BingeJoinMode.Open
        }
        BingeJoinCard(vm, scope, card.show, show.title, mode, null) { result ->
            joining = null
            if (result?.notice != null) android.widget.Toast.makeText(context, result.notice, android.widget.Toast.LENGTH_SHORT).show()
            if (result?.reread == true) {
                settling = true
                scope.launch {
                    try {
                        runCatching { vm.refreshBinging() }
                    } finally {
                        settling = false
                        restore++
                    }
                }
            } else restore++
        }
    }
}
