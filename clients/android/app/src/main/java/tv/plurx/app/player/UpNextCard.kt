package tv.plurx.app.player

import android.animation.ValueAnimator
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.material3.LocalContentColor
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import tv.plurx.app.data.Item
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.LocalEncoreTv
import tv.plurx.app.ui.components.ItemArtwork
import tv.plurx.app.ui.components.wideArt
import tv.plurx.app.ui.theme.OverPicture
import tv.plurx.app.ui.theme.OnBg
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import tv.plurx.app.data.BINGE_POLL_MS
import tv.plurx.app.data.BingeCopy
import tv.plurx.app.data.BingeOp
import tv.plurx.app.data.BingePerson
import tv.plurx.app.data.BingeStatus
import tv.plurx.app.data.UP_NEXT_COUNTDOWN_SEC
import tv.plurx.app.data.UpNextFacts
import tv.plurx.app.data.UpNextState
import tv.plurx.app.data.bingeErrorPlan
import tv.plurx.app.data.bingeUpNextState
import tv.plurx.app.remote.RemoteRestricted
import tv.plurx.app.ui.AppViewModel
import tv.plurx.app.ui.FormFactor
import tv.plurx.app.ui.PlaybackTarget
import tv.plurx.app.ui.UpNextTarget
import tv.plurx.app.ui.upNextRefreshed
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.inFlight
import tv.plurx.app.ui.bingeFocusLost
import tv.plurx.app.ui.currentFormFactor
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted

// ---- the Up next card (PIPELINE-CONTRACT-BINGE.md "Screens", frame 3) ----
//
// At the natural end of an episode the player shows what comes next, for
// every show: one end-of-episode path, with a binge plan's states as extra
// states (PHASE3-PLAN §2.5):
//
//   Ready              a playable file: 10 s countdown (autoplay on), Play now, Cancel
//   Almost ready       Curator is fetching it: progress, countdown held, what happens then, Skip, Close
//   Not available yet  searching, not aired, removed…: the reason, Skip, Close
//   Waiting on group   the plan waits for someone: their names, why, Close
//
// The next episode is found by AppViewModel.upNext, as autoplay always did. The
// library learns of an episode only once its file is scanned, so the plan's own
// list says when one before it, or after its last, is still on its way
// (bingeUpNextMissing): the card then names that one, and becomes the library's
// episode when it lands.
// The card is drawn from the library at once; the binge read arrives beside
// it, so playback never waits on Curator. While the card is up the plan and
// the episode are re-read every 30 s, and "Almost ready" turns into "Ready"
// (starting the countdown) when the file lands. The countdown runs only while
// the app is resumed. The card is a Dialog: its own window takes the D-pad,
// so the player's key adapter is never involved, and Back closes it (except
// while Skip's write is in flight: closing then would cancel it).
//
// In picture-in-picture the card stays composed but draws nothing, so an
// episode that ends there (or a Skip in flight when PiP starts) keeps its
// state and the card is up when the viewer comes back.

/** The card's title line: "S1 E8 · Title". */
internal fun upNextTitle(target: UpNextTarget): String {
    val ep = target.episode
    val number = if ((ep.season_number ?: 0) > 0 && (ep.episode_number ?: 0) > 0) "S${ep.season_number} E${ep.episode_number}" else null
    return listOfNotNull(number, ep.title.takeIf { it.isNotBlank() }).joinToString(" · ")
}

/** What the library says about the card's episode, for the model. */
internal fun upNextFacts(target: UpNextTarget): UpNextFacts = UpNextFacts(
    season = target.episode.season_number ?: 0,
    episode = target.episode.episode_number ?: 0,
    itemId = target.episode.id,
    playable = target.playback != null,
    offloaded = target.episode.offloaded,
    missing = target.missing,
)

/**
 * A poll re-read the card's episode while Skip may have moved the card on:
 * the refreshed episode replaces the card's only if the card still shows the
 * episode the poll read ([readFor]); otherwise the poll would undo the Skip.
 * An episode only the plan knew comes back under its own id once it lands,
 * and one before the library's takes the card over from it.
 */
internal fun upNextAfterRefresh(current: UpNextTarget, readFor: Long, refreshed: UpNextTarget): UpNextTarget =
    if (current.episode.id == readFor && (current.missing || refreshed.missing || refreshed.episode.id == readFor)) refreshed else current

/** The card's buttons, in drawn order, for keeping focus on one that is still there. */
internal fun upNextKeys(state: UpNextState, skippable: Boolean): List<String> =
    if (state == UpNextState.Ready) listOf("up-next-play", "up-next-cancel")
    else listOfNotNull("up-next-skip".takeIf { skippable }, "up-next-close")

/**
 * The card for [initial]. [onPlay] plays an episode; [onClose] takes the
 * card down (the player then gives focus back to its transport).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun UpNextCard(
    vm: AppViewModel,
    initial: UpNextTarget,
    series: Item?,
    onCancel: (Long?) -> Unit,
    autoplay: Boolean,
    onPlay: (PlaybackTarget) -> Unit,
    onClose: () -> Unit,
    /** False in picture-in-picture: the card keeps its state but draws nothing. */
    visible: Boolean = true,
) {
    val scope = rememberCoroutineScope()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val encore = LocalEncoreTouch.current || LocalEncoreTv.current
    val tv = currentFormFactor() == FormFactor.Television
    var target by remember { mutableStateOf(initial) }
    var status by remember { mutableStateOf<BingeStatus?>(initial.showId?.let(vm::bingeCached)) }
    var people by remember { mutableStateOf<List<BingePerson>>(emptyList()) }
    var countdown by remember { mutableStateOf<Int?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var focusedKey by remember { mutableStateOf<String?>(null) }
    val view = bingeUpNextState(status, upNextFacts(target), vm.bingeViewer, people, autoplay)
    val play by rememberUpdatedState(onPlay)
    val primary = remember { FocusRequester() }
    val skippable = view.state != UpNextState.Ready && view.canSkip && view.state != UpNextState.Group
    val keys = upNextKeys(view.state, skippable)

    // The plan now, then the plan and the episode every 30 s.
    LaunchedEffect(target.episode.id) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            var first = true
            while (true) {
                try {
                    val shown = target
                    shown.showId?.let { show ->
                        // Drawn the moment it lands (an overtaken read is
                        // null); the names come after, so a newer read drawn
                        // while they load is never overwritten by this one.
                        vm.bingeShow(show)?.let { read ->
                            status = read
                            if (read.waiting == "group") people = vm.bingePeople()
                        }
                    }
                    // The library's episode was read just before the card
                    // opened; one only the plan knows is checked at once.
                    val library = if (first && !shown.missing) shown else vm.upNextLibrary(shown)
                    val next = upNextRefreshed(status, vm.bingeViewer, shown, library)
                    if (next != null) target = upNextAfterRefresh(target, shown.episode.id, next)
                    // Nothing is coming after all: the episode ends as it would have.
                    else if (target.episode.id == shown.episode.id && !busy) onClose()
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // The card stays as it was.
                }
                first = false
                delay(BINGE_POLL_MS)
            }
        }
    }
    // The countdown: only Ready, only with autoplay on, only while resumed.
    val counting = view.state == UpNextState.Ready && autoplay
    LaunchedEffect(counting, target.episode.id) {
        if (!counting) { countdown = null; return@LaunchedEffect }
        lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            var left = countdown ?: UP_NEXT_COUNTDOWN_SEC
            countdown = left
            while (left > 0) {
                delay(1_000)
                left -= 1
                countdown = left
            }
            target.playback?.let(play)
        }
    }

    fun skip() {
        if (busy || target.missing) return
        busy = true
        error = null
        scope.launch {
            try {
                val skipped = target.episode.id
                vm.bingeSkip(skipped)
                target.showId?.let { show -> vm.bingeShow(show)?.let { status = it } }
                val next = vm.upNext(skipped)
                if (next == null) { onClose(); return@launch }
                countdown = null
                target = next
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                // Inline or "toast", the card stays up, so it says it here.
                error = bingeErrorPlan(e, BingeOp.Skip).text
            } finally {
                busy = false
            }
        }
    }

    // A read changed the buttons and took away the one with focus (Almost
    // ready turning Ready): focus goes to the primary one. A poll that draws
    // the same buttons never moves focus.
    val before = focusedKey
    LaunchedEffect(keys) {
        if (!visible || !bingeFocusLost(before, keys)) return@LaunchedEffect
        withFrameNanos { }
        runCatching { primary.requestFocus() }
    }

    if (!visible) return
    fun close() { if (!busy) onClose() }
    Dialog(
        onDismissRequest = ::close,
        properties = DialogProperties(usePlatformDefaultWidth = false, dismissOnBackPress = !busy, dismissOnClickOutside = !busy, decorFitsSystemWindows = !encore),
    ) {
        RemoteRestricted()
        @Composable
        fun content() {
            Column(
                Modifier.padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
                horizontalAlignment = if (encore) Alignment.CenterHorizontally else Alignment.Start,
            ) {
                // Focus goes into the card when it opens and when it moves on
                // to another episode; a state change refocuses only if it
                // took the focused button away (above).
                RequestInitialFocus(primary, token = target.episode.id)
                val ep = target.episode
                val kicker = BingeCopy.text("upnext.kicker")
                if (encore) (series?.title ?: ep.show_title)?.takeIf { it.isNotBlank() }?.let {
                    Text(it, color = OnBg, style = MaterialTheme.typography.titleLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                val number = listOfNotNull(ep.season_number?.let { "Season $it" }, ep.episode_number?.let { "Episode $it" }).joinToString(" · ")
                Text(if (encore && number.isNotEmpty() && ep.title.isNotBlank()) "$kicker  /  $number" else kicker,
                    color = Accent, style = MaterialTheme.typography.labelLarge)
                Text(
                    if (encore && ep.title.isNotBlank()) ep.title else upNextTitle(target),
                    style = if (encore) MaterialTheme.typography.headlineMedium else MaterialTheme.typography.titleLarge,
                    color = if (encore) OnBg else LocalContentColor.current,
                    maxLines = 2, overflow = TextOverflow.Ellipsis,
                    textAlign = if (encore) TextAlign.Center else TextAlign.Start,
                    modifier = Modifier.semantics { heading() },
                )
                val line = when {
                    view.state != UpNextState.Ready -> view.line
                    encore -> null // The button carries the only countdown.
                    countdown != null -> BingeCopy.text("upnext.ready", "n" to countdown!!)
                    else -> kicker
                }
                line?.let { Text(it, color = if (encore) OnBg else LocalContentColor.current, modifier = Modifier.testTag("up-next-line").semantics { liveRegion = LiveRegionMode.Polite }) }
                view.reason?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium) }
                if (view.state == UpNextState.Almost && view.pct != null) {
                    LinearProgressIndicator(
                        progress = { view.pct / 100f },
                        modifier = Modifier.fillMaxWidth().semantics { contentDescription = BingeCopy.text("upnext.almost_plain") },
                        color = Accent,
                    )
                }
                error?.let {
                    Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                }
                FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp, if (encore) Alignment.CenterHorizontally else Alignment.End), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    fun Modifier.tracked(key: String) = onFocusChanged { if (it.isFocused) focusedKey = key }.testTag(key)
                    if (view.state == UpNextState.Ready) {
                        TvButton(
                            onClick = { target.playback?.let(play) },
                            modifier = Modifier.focusRequester(primary).tracked("up-next-play").semantics {
                                if (encore && countdown != null) stateDescription = BingeCopy.text("upnext.ready", "n" to countdown!!)
                            },
                        ) {
                            Text(BingeCopy.text("upnext.play"))
                            if (encore && counting) countdown?.let {
                                Spacer(Modifier.width(8.dp))
                                UpNextSeconds(it)
                            }
                        }
                        TvTextButton(onClick = { if (encore) onCancel(target.showId) else close() }, modifier = Modifier.tracked("up-next-cancel")) { Text(BingeCopy.text("upnext.cancel")) }
                    } else {
                        // While Skip is in flight its button and Close read as
                        // disabled but keep their focus (see inFlight).
                        if (skippable) {
                            TvButton(onClick = ::skip, modifier = Modifier.focusRequester(primary).inFlight(busy).tracked("up-next-skip")) {
                                Text(BingeCopy.text("act.skip"))
                            }
                        }
                        TvTextButton(
                            onClick = ::close,
                            modifier = (if (skippable) Modifier else Modifier.focusRequester(primary)).inFlight(busy).tracked("up-next-close"),
                        ) { Text(BingeCopy.text("act.close")) }
                    }
                }
            }
        }
        if (encore) OverPicture {
            val art = series?.wideArt ?: target.episode.wideArt
            Box(Modifier.fillMaxSize().background(Brush.verticalGradient(listOf(Color(0xFF513B34), Color(0xFF141116)))).testTag("up-next-card")) {
                art?.let { ItemArtwork(it, Modifier.fillMaxSize()) }
                Box(Modifier.fillMaxSize().background(Brush.verticalGradient(
                    0f to Color.Black.copy(alpha = .12f), .48f to Color.Black.copy(alpha = .44f), 1f to Color(0xFF111015),
                )))
                Column(
                    Modifier.align(Alignment.BottomCenter).edgePadding(WindowInsetsSides.Horizontal + WindowInsetsSides.Vertical)
                        .widthIn(max = 560.dp).fillMaxWidth().padding(bottom = if (tv) 32.dp else 16.dp).verticalScroll(rememberScrollState()),
                ) { content() }
            }
        } else Surface(
            shape = MaterialTheme.shapes.large,
            modifier = Modifier.fillMaxWidth(if (tv) .45f else .92f).widthIn(max = 560.dp).testTag("up-next-card"),
        ) { content() }
    }
}

/** The text is also present when motion is reduced. TalkBack reads the button's state. */
@Composable
private fun UpNextSeconds(seconds: Int) {
    val ink = LocalContentColor.current
    Box(Modifier.size(28.dp).clearAndSetSemantics {}, contentAlignment = Alignment.Center) {
        if (ValueAnimator.areAnimatorsEnabled()) Canvas(Modifier.fillMaxSize().padding(2.dp)) {
            val stroke = Stroke(width = 2.dp.toPx())
            drawCircle(ink.copy(alpha = .25f), style = stroke)
            drawArc(ink, -90f, 360f * seconds / UP_NEXT_COUNTDOWN_SEC, false, style = stroke)
        }
        Text("$seconds", style = MaterialTheme.typography.labelSmall)
    }
}
