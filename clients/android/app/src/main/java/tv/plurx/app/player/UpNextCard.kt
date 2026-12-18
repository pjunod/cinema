package tv.plurx.app.player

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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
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
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvTextButton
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
//   Almost ready       Curator is fetching it: progress, countdown held, Skip, Close
//   Not available yet  searching, not aired, removed…: the reason, Skip, Close
//   Waiting on group   the plan waits for someone: their names, Close
//
// The next episode is found by AppViewModel.upNext, as autoplay always did.
// The card is drawn from the library at once; the binge read arrives beside
// it, so playback never waits on Curator. While the card is up the plan and
// the episode are re-read every 30 s, and "Almost ready" turns into "Ready"
// (starting the countdown) when the file lands. The countdown runs only while
// the app is resumed. The card is a Dialog: its own window takes the D-pad,
// so the player's key adapter is never involved, and Back closes it.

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
)

/**
 * The card for [initial]. [onPlay] plays an episode; [onClose] takes the
 * card down (the player then gives focus back to its transport).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun UpNextCard(
    vm: AppViewModel,
    initial: UpNextTarget,
    autoplay: Boolean,
    onPlay: (PlaybackTarget) -> Unit,
    onClose: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val tv = currentFormFactor() == FormFactor.Television
    var target by remember { mutableStateOf(initial) }
    var status by remember { mutableStateOf<BingeStatus?>(initial.showId?.let(vm::bingeCached)) }
    var people by remember { mutableStateOf<List<BingePerson>>(emptyList()) }
    var countdown by remember { mutableStateOf<Int?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val view = bingeUpNextState(status, upNextFacts(target), vm.bingeViewer, people)
    val play by rememberUpdatedState(onPlay)
    val primary = remember { FocusRequester() }

    // The plan now, then the plan and the episode every 30 s.
    LaunchedEffect(target.episode.id) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            var first = true
            while (true) {
                try {
                    if (!first) target = vm.upNextRefresh(target)
                    target.showId?.let { show ->
                        vm.bingeShow(show)?.let { read ->
                            if (read.waiting == "group") people = vm.bingePeople()
                            status = read
                        }
                    }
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
        if (busy) return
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

    Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        RemoteRestricted()
        Surface(
            shape = MaterialTheme.shapes.large,
            modifier = Modifier.fillMaxWidth(if (tv) .45f else .92f).widthIn(max = 560.dp).testTag("up-next-card"),
        ) {
            Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                // Focus goes into the card when it opens, and again when its
                // state changes the buttons under the viewer's focus.
                RequestInitialFocus(primary, token = view.state to target.episode.id)
                Text(BingeCopy.text("upnext.kicker"), color = Accent, style = MaterialTheme.typography.labelLarge)
                Text(
                    upNextTitle(target),
                    style = MaterialTheme.typography.titleLarge,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.semantics { heading() },
                )
                val line = when {
                    view.state == UpNextState.Ready && countdown != null -> BingeCopy.text("upnext.ready", "n" to countdown!!)
                    view.state == UpNextState.Ready -> BingeCopy.text("upnext.kicker")
                    else -> view.line
                }
                Text(line, modifier = Modifier.testTag("up-next-line").semantics { liveRegion = LiveRegionMode.Polite })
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
                FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (view.state == UpNextState.Ready) {
                        TvButton(
                            onClick = { target.playback?.let(play) },
                            modifier = Modifier.focusRequester(primary).testTag("up-next-play"),
                        ) { Text(BingeCopy.text("upnext.play")) }
                        TvTextButton(onClick = onClose, modifier = Modifier.testTag("up-next-cancel")) { Text(BingeCopy.text("upnext.cancel")) }
                    } else {
                        val skippable = view.canSkip && view.state != UpNextState.Group
                        if (skippable) {
                            TvButton(onClick = ::skip, enabled = !busy, modifier = Modifier.focusRequester(primary).testTag("up-next-skip")) {
                                Text(BingeCopy.text("act.skip"))
                            }
                        }
                        TvTextButton(
                            onClick = onClose,
                            modifier = (if (skippable) Modifier else Modifier.focusRequester(primary)).testTag("up-next-close"),
                        ) { Text(BingeCopy.text("act.close")) }
                    }
                }
            }
        }
    }
}
