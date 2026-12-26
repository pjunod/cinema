package tv.plurx.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Checkbox
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import tv.plurx.app.data.BINGE_MAX_INVITES
import tv.plurx.app.data.BingeCopy
import tv.plurx.app.data.BingeErrorMode
import tv.plurx.app.data.BingeFrom
import tv.plurx.app.data.BingeInvitation
import tv.plurx.app.data.BingeOp
import tv.plurx.app.data.BingePerson
import tv.plurx.app.data.BingeStatus
import tv.plurx.app.data.bingeCount
import tv.plurx.app.data.bingeErrorPlan
import tv.plurx.app.data.bingePersonName
import tv.plurx.app.remote.RemoteRestricted
import tv.plurx.app.ui.components.ChoicePicker
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvOutlinedButton
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.inFlight
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.Muted

// ---- binge dialogs: start (frame 1), the join card (frame 5), leave and end ----
//
// One frame for all of them: a modal Dialog (its own window, so the D-pad
// moves inside it with no key handler), half the width on a television and
// nearly all of it on a phone, scrolling when it is taller than the screen,
// with the companion remote restricted while it is up. Focus moves to the
// dialog's first control on arrival; the host gives it back to the opener on
// close. A refusal never leaves a dead dialog: an inline one is said inside
// it (a polite live region), the primary button comes back as "Try again"
// with focus on it; a "toast" one closes the dialog and the host says it.
//
// A dialog's write runs in its host's scope, never the dialog's own, and the
// dialog cannot be dismissed (Back, outside, its secondary button) while the
// write is in flight: closing it can neither cancel a write the server may
// already have taken nor lose its outcome, and the host re-reads after it.

/** How a dialog ended, for its host: what to say where the person is, and whether to re-read. */
internal data class BingeDialogResult(val notice: String? = null, val reread: Boolean = true)

/**
 * A dialog closed without a write landing (Back, Cancel, Stay). Nothing to
 * say; but when an inline refusal in it asked for a re-read (the plan moved
 * under the person), the host must still re-read, as the web's
 * `bingeDialogRefused` does.
 */
internal fun bingeDismissed(refusedReread: Boolean): BingeDialogResult? = if (refusedReread) BingeDialogResult(reread = true) else null

@Composable
private fun BingeDialogFrame(title: String, tag: String, busy: Boolean, onDismiss: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    val tv = currentFormFactor() == FormFactor.Television
    Dialog(
        onDismissRequest = { if (!busy) onDismiss() },
        properties = DialogProperties(usePlatformDefaultWidth = false, dismissOnBackPress = !busy, dismissOnClickOutside = !busy),
    ) {
        RemoteRestricted()
        Surface(
            shape = MaterialTheme.shapes.large,
            modifier = Modifier.fillMaxWidth(if (tv) .5f else .92f).widthIn(max = 640.dp).testTag(tag),
        ) {
            Column(
                Modifier.verticalScroll(rememberScrollState()).padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    title,
                    style = MaterialTheme.typography.titleLarge,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.semantics { heading() },
                )
                content()
            }
        }
    }
}

/** The refusal line inside a dialog, announced when it changes. */
@Composable
private fun BingeErrorLine(text: String?) {
    if (text.isNullOrEmpty()) return
    Text(
        text,
        color = MaterialTheme.colorScheme.error,
        style = MaterialTheme.typography.bodyMedium,
        modifier = Modifier.testTag("binge-dialog-error").semantics { liveRegion = LiveRegionMode.Polite },
    )
}

/** The consent notice: one line, unabridged, directly above the primary button. */
@Composable
private fun BingeConsent() {
    Text(BingeCopy.text("consent"), style = MaterialTheme.typography.bodyMedium, modifier = Modifier.testTag("binge-consent"))
}

/**
 * A primary and a secondary button, the way every binge dialog ends. While
 * [busy] both read as disabled and do nothing, but stay focusable, so the
 * focus on the pressed button survives the write.
 */
@Composable
private fun BingeDialogActions(
    primary: String,
    busy: Boolean,
    primaryFocus: FocusRequester,
    onPrimary: () -> Unit,
    secondary: String,
    onSecondary: () -> Unit,
) {
    @OptIn(ExperimentalLayoutApi::class)
    FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        TvButton(onClick = { if (!busy) onPrimary() }, modifier = Modifier.focusRequester(primaryFocus).inFlight(busy).testTag("binge-primary")) {
            Text(primary, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        TvTextButton(onClick = { if (!busy) onSecondary() }, modifier = Modifier.inFlight(busy).testTag("binge-secondary")) {
            Text(secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

// ---- Start at ------------------------------------------------------------------

private data class SeasonChoice(val id: Long, val number: Int, val unfinished: Boolean)
private data class EpisodeChoice(val number: Int, val title: String, val watched: Boolean)

/**
 * The Start at picker: season, then episode, from the show's own seasons and
 * episodes. The default is [initial] when given, else the viewer's next
 * unwatched episode, else S1 E1. A failed read leaves S1 E1, which the server
 * also defaults to. [onChange] hears every choice, the default included.
 */
@Composable
private fun BingeStartAt(vm: AppViewModel, showId: Long, initial: BingeFrom?, focus: FocusRequester, onChange: (BingeFrom) -> Unit) {
    var seasons by remember(showId) { mutableStateOf<List<SeasonChoice>>(emptyList()) }
    var season by remember(showId) { mutableIntStateOf(initial?.season ?: 1) }
    var episodes by remember(showId) { mutableStateOf<List<EpisodeChoice>>(emptyList()) }
    var episode by remember(showId) { mutableIntStateOf(initial?.episode ?: 1) }
    // Only the first season load picks the episode from what is unwatched;
    // a season the person chose starts at its first unwatched one.
    var wantEpisode by remember(showId) { mutableStateOf(initial?.episode) }
    LaunchedEffect(showId) {
        val children = catchingUnlessCancelled { vm.itemDetail(showId).children }.getOrNull() ?: return@LaunchedEffect
        val list = children.filter { it.kind == "season" && (it.season_number ?: 0) > 0 }.map {
            SeasonChoice(it.id, it.season_number ?: 0, (it.rollup?.leaves ?: 0) > (it.rollup?.watched ?: 0))
        }
        if (list.isEmpty()) return@LaunchedEffect
        seasons = list
        season = initial?.season?.takeIf { want -> list.any { it.number == want } }
            ?: (list.firstOrNull { it.unfinished } ?: list.first()).number
    }
    LaunchedEffect(showId, season, seasons) {
        val chosen = seasons.firstOrNull { it.number == season } ?: run { onChange(BingeFrom(season, episode)); return@LaunchedEffect }
        val children = catchingUnlessCancelled { vm.itemDetail(chosen.id).children }.getOrNull() ?: return@LaunchedEffect
        val list = children.filter { it.kind == "episode" && it.episode_number != null }
            .map { EpisodeChoice(it.episode_number ?: 0, it.title, it.watch?.watched == true) }
        if (list.isEmpty()) return@LaunchedEffect
        episodes = list
        episode = wantEpisode?.takeIf { want -> list.any { it.number == want } }
            ?: (list.firstOrNull { !it.watched } ?: list.first()).number
        wantEpisode = null
        onChange(BingeFrom(season, episode))
    }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(BingeCopy.text("act.start_at"), style = MaterialTheme.typography.labelLarge)
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            ChoicePicker(
                label = BingeCopy.text("act.season"),
                value = season,
                options = seasons.map { it.number }.ifEmpty { listOf(season) },
                optionLabel = { it.toString() },
                onSelect = { if (it != season) { season = it; wantEpisode = null } },
                modifier = Modifier.weight(1f).focusRequester(focus),
            )
            ChoicePicker(
                label = BingeCopy.text("act.episode"),
                value = episode,
                options = episodes.map { it.number }.ifEmpty { listOf(episode) },
                optionLabel = { n -> episodes.firstOrNull { it.number == n }?.let { "$n · ${it.title}" } ?: n.toString() },
                onSelect = { episode = it; onChange(BingeFrom(season, it)) },
                modifier = Modifier.weight(1f),
            )
        }
    }
}

// ---- start (frame 1) ---------------------------------------------------------------

/**
 * Start a binge: the viewer's own row with its Start at picker, then the
 * people to invite (each chooses their own start when they accept), the
 * rules from the read's defaults, the consent line, and *Ask {approver}*.
 */
@Composable
internal fun BingeStartDialog(
    vm: AppViewModel,
    scope: CoroutineScope,
    showId: Long,
    showTitle: String,
    status: BingeStatus,
    onClose: (BingeDialogResult?) -> Unit,
) {
    var from by remember { mutableStateOf<BingeFrom?>(null) }
    var people by remember { mutableStateOf<List<BingePerson>?>(null) }
    var invite by remember { mutableStateOf(emptySet<Long>()) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var retry by remember { mutableStateOf(false) }
    var refusedReread by remember { mutableStateOf(false) }
    val first = remember { FocusRequester() }
    val primaryFocus = remember { FocusRequester() }
    LaunchedEffect(Unit) { people = vm.bingePeople() }
    val lookahead = status.defaults?.lookahead ?: status.lookahead ?: 0
    val keepAfter = status.defaults?.keep_after ?: status.keep_after ?: 0
    val pauseDays = status.defaults?.pause_days ?: status.pause_days ?: 21
    val approver = status.approver?.takeIf { it.isNotEmpty() }

    fun submit() {
        if (busy) return
        busy = true
        error = null
        scope.launch {
            try {
                vm.bingeStart(showId, from, invite.sorted())
                onClose(BingeDialogResult(BingeCopy.text("toast.asked")))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val plan = bingeErrorPlan(e, BingeOp.Start)
                if (plan.mode == BingeErrorMode.Toast) { onClose(BingeDialogResult(plan.text, plan.reread)); return@launch }
                error = plan.text
                retry = plan.retry
                refusedReread = refusedReread || plan.reread
                busy = false
                runCatching { primaryFocus.requestFocus() }
            }
        }
    }

    BingeDialogFrame(BingeCopy.text("start.title", "show" to showTitle), "binge-start-dialog", busy, onDismiss = { onClose(bingeDismissed(refusedReread)) }) {
        RequestInitialFocus(first)
        Text(BingeCopy.text("act.members"), style = MaterialTheme.typography.titleSmall)
        Text(BingeCopy.text("member.you"), style = MaterialTheme.typography.bodyLarge)
        BingeStartAt(vm, showId, null, first) { from = it }
        when (val list = people) {
            null -> Text("…", color = Muted)
            else -> list.forEach { person ->
                val on = person.id in invite
                val full = invite.size >= BINGE_MAX_INVITES
                Column(
                    Modifier.fillMaxWidth()
                        .tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.02f)
                        .toggleable(value = on, enabled = !busy && (on || !full), role = Role.Checkbox) {
                            invite = if (it) invite + person.id else invite - person.id
                        }
                        .padding(vertical = 4.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        Checkbox(checked = on, onCheckedChange = null, enabled = on || !full)
                        Text(person.username, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    if (on) Text(BingeCopy.text("act.invite_note"), color = Muted, style = MaterialTheme.typography.bodySmall)
                }
            }
        }
        if (invite.size >= BINGE_MAX_INVITES) {
            Text(
                BingeCopy.text("act.invite_limit", "max" to BINGE_MAX_INVITES),
                color = Muted,
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
        Text(
            BingeCopy.text(
                "rules.window",
                "lookahead" to bingeCount(lookahead, "episode", "episodes"),
                "keep_after" to bingeCount(keepAfter, "episode", "episodes"),
            ),
            color = Muted,
            style = MaterialTheme.typography.bodySmall,
        )
        Text(BingeCopy.text("rules.removal"), color = Muted, style = MaterialTheme.typography.bodySmall)
        Text(BingeCopy.text("pause_rule", "pause_days" to pauseDays), color = Muted, style = MaterialTheme.typography.bodySmall)
        Text(
            if (approver != null) BingeCopy.text("rules.approval", "approver" to approver) else BingeCopy.text("rules.approval_unnamed"),
            color = Muted,
            style = MaterialTheme.typography.bodySmall,
        )
        BingeConsent()
        BingeErrorLine(error)
        BingeDialogActions(
            primary = when {
                retry -> BingeCopy.text("act.try_again")
                approver != null -> BingeCopy.text("act.ask", "approver" to approver)
                else -> BingeCopy.text("act.start_submit")
            },
            busy = busy,
            primaryFocus = primaryFocus,
            onPrimary = ::submit,
            secondary = BingeCopy.text("act.cancel"),
            onSecondary = { onClose(bingeDismissed(refusedReread)) },
        )
    }
}

// ---- the join card (frame 5) -------------------------------------------------------

/** The join card's three openings: ask, accept and open. */
internal sealed interface BingeJoinMode {
    /** An outsider asks to join the show's open plan. */
    data object Ask : BingeJoinMode
    /** An invitation someone sent. */
    data class Accept(val invitation: BingeInvitation, val people: List<BingePerson>) : BingeJoinMode
    /**
     * A plan the owner opened, from the show strip or the Home rail: the join
     * is taken at once, with no invitation id and nobody's OK.
     */
    data object Open : BingeJoinMode
}

/**
 * The join card: who invited you (when someone did), the Start at picker,
 * what comes back (asking), the consent line, and *Ask to join* or *Join*.
 * *Just watch, don't join* makes no call and stores nothing: it swaps the
 * body for the hold notice and one *OK*. *Decline* answers the invitation.
 */
@Composable
internal fun BingeJoinCard(
    vm: AppViewModel,
    scope: CoroutineScope,
    showId: Long,
    showTitle: String,
    mode: BingeJoinMode,
    initial: BingeFrom? = null,
    onClose: (BingeDialogResult?) -> Unit,
) {
    var from by remember { mutableStateOf(initial) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var retry by remember { mutableStateOf(false) }
    var refusedReread by remember { mutableStateOf(false) }
    var justWatching by remember { mutableStateOf(false) }
    val first = remember { FocusRequester() }
    val primaryFocus = remember { FocusRequester() }
    val okFocus = remember { FocusRequester() }

    fun refused(e: Exception, op: BingeOp) {
        val plan = bingeErrorPlan(e, op)
        if (plan.mode == BingeErrorMode.Toast) { onClose(BingeDialogResult(plan.text, plan.reread)); return }
        error = plan.text
        retry = plan.retry
        refusedReread = refusedReread || plan.reread
        busy = false
        runCatching { primaryFocus.requestFocus() }
    }

    fun submit() {
        if (busy) return
        busy = true
        error = null
        val op = if (mode is BingeJoinMode.Accept) BingeOp.Accept else BingeOp.Join
        scope.launch {
            try {
                when (mode) {
                    is BingeJoinMode.Accept -> vm.bingeAccept(mode.invitation.id, from)
                    else -> vm.bingeJoin(showId, from)
                }
                // Curator takes a join on an opened plan at once; the strip says
                // Joining until the poller sees the person active.
                onClose(BingeDialogResult(BingeCopy.text(if (mode == BingeJoinMode.Open) "local.joining" else "toast.asked")))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                refused(e, op)
            }
        }
    }

    fun decline(invitation: BingeInvitation) {
        if (busy) return
        busy = true
        error = null
        scope.launch {
            try {
                vm.bingeDecline(invitation.id)
                onClose(BingeDialogResult())
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                refused(e, BingeOp.Decline)
            }
        }
    }

    BingeDialogFrame(showTitle, "binge-join-card", busy, onDismiss = { onClose(bingeDismissed(refusedReread)) }) {
        if (justWatching) {
            RequestInitialFocus(okFocus)
            Text(BingeCopy.text("just_watch_title"), style = MaterialTheme.typography.titleMedium, modifier = Modifier.semantics { heading() })
            Text(BingeCopy.text("just_watch_body"), modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TvButton(onClick = { onClose(BingeDialogResult(reread = refusedReread)) }, modifier = Modifier.focusRequester(okFocus).testTag("binge-ok")) {
                    Text(BingeCopy.text("act.ok"))
                }
            }
            return@BingeDialogFrame
        }
        RequestInitialFocus(first)
        when (mode) {
            is BingeJoinMode.Accept -> Text(BingeCopy.text("invite.received", "name" to bingePersonName(mode.invitation.inviter, mode.people), "show" to showTitle))
            BingeJoinMode.Open -> Text(BingeCopy.text("invite.open_plan", "show" to showTitle))
            BingeJoinMode.Ask -> Unit
        }
        BingeStartAt(vm, showId, initial, first) { from = it }
        if (mode == BingeJoinMode.Ask || mode == BingeJoinMode.Open) Text(BingeCopy.text("what_comes_back"), color = Muted, style = MaterialTheme.typography.bodySmall)
        BingeConsent()
        BingeErrorLine(error)
        BingeDialogActions(
            primary = when {
                retry -> BingeCopy.text("act.try_again")
                mode == BingeJoinMode.Ask -> BingeCopy.text("act.ask_join")
                else -> BingeCopy.text("act.join")
            },
            busy = busy,
            primaryFocus = primaryFocus,
            onPrimary = ::submit,
            secondary = when (mode) {
                BingeJoinMode.Ask, BingeJoinMode.Open -> BingeCopy.text("just_watch_title")
                is BingeJoinMode.Accept -> BingeCopy.text("act.decline")
            },
            onSecondary = {
                when (mode) {
                    BingeJoinMode.Ask, BingeJoinMode.Open -> justWatching = true
                    is BingeJoinMode.Accept -> decline(mode.invitation)
                }
            },
        )
    }
}

// ---- leave and end -----------------------------------------------------------------

internal enum class BingeConfirmKind { Leave, End }

/** Leave or End, focus on the safe choice (*Stay*, *Keep*). */
@Composable
internal fun BingeConfirmDialog(
    vm: AppViewModel,
    scope: CoroutineScope,
    showId: Long,
    kind: BingeConfirmKind,
    onClose: (BingeDialogResult?) -> Unit,
) {
    val leave = kind == BingeConfirmKind.Leave
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var refusedReread by remember { mutableStateOf(false) }
    val safe = remember { FocusRequester() }
    BingeDialogFrame(BingeCopy.text(if (leave) "act.leave" else "act.end"), "binge-confirm-dialog", busy, onDismiss = { onClose(bingeDismissed(refusedReread)) }) {
        RequestInitialFocus(safe)
        Text(BingeCopy.text(if (leave) "act.leave_confirm" else "act.end_confirm"))
        BingeErrorLine(error)
        @OptIn(ExperimentalLayoutApi::class)
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            TvButton(onClick = { if (!busy) onClose(bingeDismissed(refusedReread)) }, modifier = Modifier.focusRequester(safe).inFlight(busy).testTag("binge-safe")) {
                Text(BingeCopy.text(if (leave) "act.stay" else "act.keep"))
            }
            TvOutlinedButton(
                modifier = Modifier.inFlight(busy).testTag("binge-confirm"),
                onClick = {
                    if (busy) return@TvOutlinedButton
                    busy = true
                    error = null
                    scope.launch {
                        try {
                            if (leave) vm.bingeLeave(showId) else vm.bingeEnd(showId)
                            onClose(BingeDialogResult())
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            val plan = bingeErrorPlan(e, if (leave) BingeOp.Leave else BingeOp.End)
                            if (plan.mode == BingeErrorMode.Toast) { onClose(BingeDialogResult(plan.text, plan.reread)); return@launch }
                            error = plan.text
                            refusedReread = refusedReread || plan.reread
                            busy = false
                            runCatching { safe.requestFocus() }
                        }
                    }
                },
            ) { Text(BingeCopy.text(if (leave) "act.leave" else "act.end"), color = MaterialTheme.colorScheme.error) }
        }
    }
}
