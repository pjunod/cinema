package tv.plurx.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import tv.plurx.app.data.SharedPlaybackPlan
import tv.plurx.app.data.SharedPlaybackReference
import tv.plurx.app.player.SharedPlayerController
import tv.plurx.app.remote.LocalRemoteNavigation
import tv.plurx.app.remote.LocalRemoteScope
import tv.plurx.app.remote.RemoteDeferredBinding
import tv.plurx.app.remote.RemoteDeferredEffect
import tv.plurx.app.remote.RemoteNavigationCoordinator
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.RemoteOwnedAttempt

/** What a page asks to be started, by the names the other server gave it. */
internal data class SharedStartRequest(
    val reference: SharedPlaybackReference,
    /** Null takes the first file that can be launched. */
    val fileId: String?,
    /** From the beginning, wherever the viewer left it. */
    val fromStart: Boolean = false,
    /** Stream indexes the viewer chose; null leaves the audio to the server and the subtitles off. */
    val audio: Int? = null,
    val subtitle: Int? = null,
    val quality: tv.plurx.app.data.PlaybackQuality? = null,
)

/**
 * Starting a title from another server, and what follows from it: the
 * player, the next episode, and the companion remote's confirmation. Each
 * page that can start such a title holds one, and it draws the player in that
 * page's place.
 */
@Stable
internal class SharedTitlePlayback(
    private val vm: AppViewModel,
    private val scope: CoroutineScope,
    private val navigation: RemoteNavigationCoordinator?,
    private val remoteScope: String,
    preplayState: MutableState<SharedStartRequest?>,
    playingState: MutableState<SharedPlaybackReference>,
) {
    var plan by mutableStateOf<SharedPlaybackPlan?>(null)
        private set
    private var preplay by preplayState
    private var childOpener by mutableStateOf<String?>(null)
    private var incumbent by mutableStateOf<SharedPlayerController?>(null)

    /** The full Shared reference of what is playing; next episode resolves from it. */
    private var playing by playingState

    /** Why the last start or read failed; the page draws it. */
    var error by mutableStateOf<String?>(null)
    var loading by mutableStateOf(false)
    private val ownerToken = UUID.randomUUID().toString()
    private var live by mutableStateOf(true)
    private var preparation by mutableLongStateOf(0)
    private val remotePreparation = RemoteOwnedAttempt()
    private val autoplay = RemoteOwnedAttempt()

    /** Gives the page its remote scope back, with focus on the control that opened the player. */
    var restoreParent: (String?) -> Unit = {}

    /** Reads the page again as soon as the player has closed. */
    var reload: suspend () -> Unit = {}

    fun retire() { live = false; preparation++; remotePreparation.retire(); autoplay.retire() }

    private suspend fun prepare(request: SharedStartRequest, permitted: () -> Boolean): SharedPlaybackPlan =
        vm.prepareSharedPlayback(request.reference, request.fileId, request.fromStart, request.audio, request.subtitle, request.quality, permitted)

    /** The companion's Select on a control that plays [request]: it prepares, and the viewer confirms. */
    fun fileEffect(request: SharedStartRequest): RemoteDeferredEffect {
        val binding = RemoteDeferredBinding(remoteScope, ownerToken, request.reference.toString() + "|" + request.fileId)
        var selected: SharedStartRequest? = null
        fun owned() = live && navigation?.scope == remoteScope && preplay == null && plan == null
        return RemoteDeferredEffect(binding, ::owned, { check ->
            if (loading || remotePreparation.busy || !owned() || !check()) RemoteOutcome.Unavailable else {
                val operation = ++preparation
                val busyOwner = remotePreparation.begin()
                try {
                    val prepared = prepare(request) { owned() && operation == preparation && check() }
                    if (!owned() || operation != preparation || !check()) RemoteOutcome.Unavailable
                    else { selected = request.copy(fileId = prepared.subject.context.sourceFileId); RemoteOutcome.Applied }
                } finally { remotePreparation.finish(busyOwner) }
            }
        }, { outcome -> if (outcome == RemoteOutcome.Applied && owned()) { childOpener = navigation?.focusedControl; preplay = selected } })
    }

    /** A press of Play. */
    fun play(request: SharedStartRequest) {
        if (loading) return
        loading = true
        scope.launch {
            try {
                val operation = ++preparation
                fun current() = live && navigation?.scope == remoteScope && operation == preparation
                val prepared = prepare(request, ::current)
                if (current()) { incumbent = null; plan = prepared; playing = request.reference; error = null }
            } catch (failure: Exception) {
                if (failure is CancellationException) throw failure
                error = failure.message ?: "Shared playback unavailable"
            } finally { loading = false }
        }
    }

    private fun close() { plan = null; incumbent = null; restoreParent(childOpener) }

    /** Draws the player or the confirmation while there is one. False: the page is to be drawn. */
    @Composable
    fun Screen(): Boolean {
        val preferences by vm.preferences.collectAsState()
        plan?.let { shown ->
            val context = LocalContext.current
            val controller = remember(shown, incumbent) { incumbent ?: SharedPlayerController(context, vm) }
            // However the player is left, the position it stores last is what pages have to read.
            DisposableEffect(controller) { onDispose { vm.sharedTitleStopped(controller) } }
            tv.plurx.app.player.PlayerScreen(vm, shown, incumbent = controller, onEnded = {
                // A finished episode continues with the next one in Source order,
                // started from fresh details under the current login.
                if (!preferences.autoplayNext) { close(); scope.launch { reload() } }
                else scope.launch {
                    val attempt = autoplay.begin(markBusy = false)
                    val reference = playing
                    fun currentPlayer() = live && autoplay.accepts(attempt) && plan === shown && playing == reference
                    val next = try { vm.prepareNextSharedEpisode(reference, ::currentPlayer) } catch (failure: Exception) {
                        if (failure is CancellationException) throw failure
                        if (currentPlayer()) error = failure.message ?: "The next shared episode is not available."
                        null
                    }
                    if (!currentPlayer()) return@launch
                    if (next == null) { close(); reload() } else { incumbent = null; playing = next.first; plan = next.second }
                }
            }) { autoplay.retire(); close(); scope.launch { reload() } }
            return true
        }
        preplay?.let { request ->
            SharedRemotePreplay(
                vm, request.reference, requireNotNull(request.fileId),
                onBack = { preplay = null; restoreParent(childOpener) }, prepare = { prepare(request, it) },
            ) { prepared, controller ->
                incumbent = controller; playing = request.reference; plan = prepared; preplay = null
            }
            return true
        }
        return false
    }
}

/** The playback of [title]'s page. A waiting confirmation is kept with the page while another tab is open. */
@Composable
internal fun rememberSharedTitlePlayback(
    vm: AppViewModel, title: SharedPlaybackReference, restoreParent: (String?) -> Unit, reload: suspend () -> Unit,
): SharedTitlePlayback {
    val scope = rememberCoroutineScope()
    val navigation = LocalRemoteNavigation.current
    val remoteScope = LocalRemoteScope.current
    val preplay = rememberEntryPresentation("shared:preplayFile", title) { mutableStateOf<SharedStartRequest?>(null) }
    val playing = rememberEntryPresentation("shared:playing", title) { mutableStateOf(title) }
    val playback = remember(vm, title, navigation, remoteScope) { SharedTitlePlayback(vm, scope, navigation, remoteScope, preplay, playing) }
    SideEffect { playback.restoreParent = restoreParent; playback.reload = reload }
    DisposableEffect(playback) { onDispose { playback.retire() } }
    return playback
}
