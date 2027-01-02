package tv.plurx.app.ui

import android.app.Application
import android.os.SystemClock
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import retrofit2.HttpException
import tv.plurx.app.ui.components.qualityFacts
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.data.asFile
import java.io.IOException
import java.net.URI
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.Picture
import tv.plurx.app.data.libraryChannelGuide
import tv.plurx.app.data.OffloadAnswer
import tv.plurx.app.data.RetainOutputReq
import tv.plurx.app.data.offloadAnswerOrThrow
import tv.plurx.app.data.PresentationTarget
import tv.plurx.app.data.withPeakFrom
import tv.plurx.app.data.Caps
import tv.plurx.app.data.CapabilitySnapshot
import tv.plurx.app.data.DecisionCapsReq
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.OfflineNetwork
import tv.plurx.app.data.OfflineQuality
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.SubtitleReadiness
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.User
import tv.plurx.app.data.ViewerPreferences
import tv.plurx.app.data.CreateSessionReq
import tv.plurx.app.data.Decision
import tv.plurx.app.data.ClusterFailover
import tv.plurx.app.data.ClusterNode
import tv.plurx.app.data.chosenServerName
import tv.plurx.app.data.DiscoveredCluster
import tv.plurx.app.data.DiscoveredServer
import tv.plurx.app.data.Features
import tv.plurx.app.data.HlsStart
import tv.plurx.app.data.Hubs
import tv.plurx.app.data.Page
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.Library
import tv.plurx.app.data.LoginReq
import tv.plurx.app.data.LoginResp
import tv.plurx.app.data.DeviceSignInClaim
import tv.plurx.app.data.DeviceSignInClaimReq
import tv.plurx.app.data.DeviceSignInNumberReq
import tv.plurx.app.data.DeviceSignInPollReq
import tv.plurx.app.data.DeviceSignInStartReq
import tv.plurx.app.player.isTelevision
import tv.plurx.app.data.Net
import tv.plurx.app.data.PlaybackFileContext
import tv.plurx.app.data.SharedPlaybackReference
import tv.plurx.app.data.SharedPlaybackPlan
import tv.plurx.app.data.SharedLibraryClient
import tv.plurx.app.data.SharedDecisionClient
import tv.plurx.app.data.SharedPlaybackSubject
import tv.plurx.app.data.PlurxApi
import tv.plurx.app.data.parseRefusal
import tv.plurx.app.data.BingeFrom
import tv.plurx.app.data.BingeFromBody
import tv.plurx.app.data.BingeOverview
import tv.plurx.app.data.BingePerson
import tv.plurx.app.data.BingeRailCard
import tv.plurx.app.data.BingeReadOrder
import tv.plurx.app.data.BingeStartBody
import tv.plurx.app.data.BingeStatus
import tv.plurx.app.data.BingeViewer
import tv.plurx.app.data.bingeQuietRefusal
import tv.plurx.app.data.bingeRailCards
import tv.plurx.app.data.bingeRefusal
import tv.plurx.app.data.bingeOnDisk
import tv.plurx.app.data.bingeUpNextMissing
import tv.plurx.app.player.PlaybackClientLog
import tv.plurx.app.player.postPlaybackClientLog
import tv.plurx.app.player.normalizedPlaybackMethod
import tv.plurx.app.data.ProgressReq
import tv.plurx.app.data.HomeEditor
import tv.plurx.app.data.HomeLayoutBody
import tv.plurx.app.data.HomeRows
import tv.plurx.app.data.sharedRowKeys
import tv.plurx.app.data.sharedTileKeys
import tv.plurx.app.data.Tag
import tv.plurx.app.data.TagCatalog
import tv.plurx.app.data.TagIdsBody
import tv.plurx.app.data.TagCreateBody
import tv.plurx.app.data.Session
import tv.plurx.app.data.ServerDiscovery
import tv.plurx.app.data.Server
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.data.SharedItems
import tv.plurx.app.data.capabilities
import tv.plurx.app.data.sameCluster
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.shouldFallBackToLegacyDecision
import tv.plurx.app.data.offline.OfflineBook
import tv.plurx.app.data.offline.OfflineBookQueueRequest
import tv.plurx.app.data.offline.OfflineBooks
import tv.plurx.app.data.offline.OfflineDownloads
import tv.plurx.app.data.offline.OfflineQueueRequest
import tv.plurx.app.data.offline.OfflineRecord
import tv.plurx.app.data.offline.authoritativeOfflineNetwork
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.decisionForce
import tv.plurx.app.player.preplayQueryParams

/** Top-level app state: which screen the shell should show. */
sealed interface Phase {
    data object Loading : Phase      // checking a saved session on launch
    data object NeedServer : Phase   // no server yet, or the saved one is gone
    data object NeedLogin : Phase    // server reachable, needs credentials
    data object Ready : Phase        // authenticated
}

data class HomeState(
    val hubs: Hubs = Hubs(),
    val watchlist: List<Item> = emptyList(),
    val favorites: List<Item> = emptyList(),
    val libraries: List<Library> = emptyList(),
    val libraryItems: Map<Long, List<Item>> = emptyMap(),
    /** Each library's whole size, from the same response as its preview. */
    val libraryTotals: Map<Long, Int> = emptyMap(),
    /** What Home draws, from the reader's layout; null until it lands or when the server has none. */
    val homeRows: HomeRows? = null,
    /** The layout request failed: with no [homeRows] to hold, Home is the standard one. */
    val homeRowsFailed: Boolean = false,
    /** The shared libraries [homeRows] draws, as rows or as shortcuts. */
    val homeShared: HomeShared = HomeShared(),
    /** The Binging rail; null when the person has no plan or invitation, or binge is off or failed. */
    val binging: BingeHome? = null,
    val loading: Boolean = true,
    val error: String? = null,
    /**
     * Whether what is in progress and newly added has been answered once.
     * Libraries land first and end [loading]; a page led by the title in
     * progress has to know it does not have its subject yet.
     */
    val hubsLanded: Boolean = false,
    /** Encore: titles in progress on other servers, by server. */
    val sharedContinue: Map<String, List<Item>> = emptyMap(),
    /** Encore: other servers' libraries, by server, for the Libraries page. */
    val sharedShelves: Map<String, List<SharedShelf>> = emptyMap(),
) {
    /** Anything worth painting. A spinner over real content is a regression. */
    val hasContent: Boolean
        get() = libraries.isNotEmpty() || hubs.continue_watching.isNotEmpty() ||
            hubs.next_up.isNotEmpty() || hubs.recently_added.isNotEmpty()
}

/** A server decision and the one live route probe that produced it. */
internal data class PlaybackDecision(
    val decision: Decision,
    val capabilities: CapabilitySnapshot,
)

/** What a cluster's public identity endpoint said about its picker row. */
data class ClusterFacts(val name: String?, val presentsNodes: Boolean)

data class PlaybackTarget(val itemId: Long, val fileId: Long, val startMs: Long = 0)

/**
 * The episode after the one that ended, whether or not its file is here: the
 * Up next card names it either way. `playback` is null when there is nothing
 * to play (offloaded, missing, not yet downloaded).
 */
data class UpNextTarget(
    val episode: Item,
    val showId: Long?,
    val playback: PlaybackTarget?,
    /** The episode just watched, which the plan's list is read from. */
    val after: UpNextAfter? = null,
    /** Only the plan knows this episode: [episode] stands in for one the library does not have yet. */
    val missing: Boolean = false,
    /** How many polls it has been on disk in Curator and not in the library. */
    val landed: Int = 0,
)

/** Where the episode just watched sits. */
data class UpNextAfter(val itemId: Long, val showId: Long?, val season: Int, val episode: Int)

/** The library's answer to what follows an episode; [next] is null at its end. */
data class UpNextLibrary(val after: UpNextAfter, val next: UpNextTarget?)

/**
 * The episode the card should offer: the one the plan is still fetching
 * ([bingeUpNextMissing]), or the library's. Null when there is neither.
 */
internal fun upNextPlace(
    status: BingeStatus?,
    viewer: BingeViewer,
    after: UpNextAfter?,
    library: UpNextTarget?,
    landing: BingeFrom? = null,
): UpNextTarget? {
    if (after == null) return library
    val next = library?.let { BingeFrom(it.episode.season_number ?: 0, it.episode.episode_number ?: 0) }
    val gap = bingeUpNextMissing(status, viewer, BingeFrom(after.season, after.episode), next, landing) ?: return library
    // Never a server id, and stable for the episode.
    val item = Item(
        id = -(gap.season * 100_000L + gap.episode), kind = "episode", title = "",
        season_number = gap.season, episode_number = gap.episode,
    )
    return UpNextTarget(item, after.showId, playback = null, after = after, missing = true)
}

/**
 * How many polls the card keeps naming an episode Curator has on disk and the
 * library still does not list. It is usually scanned within one; it never is
 * when its file is filed under another episode.
 */
internal const val UP_NEXT_LANDING_POLLS = 4

/**
 * What the card shows after a poll of [shown]: [library] is the library's
 * answer now. Null when nothing is coming after all.
 */
internal fun upNextRefreshed(status: BingeStatus?, viewer: BingeViewer, shown: UpNextTarget, library: UpNextTarget?): UpNextTarget? {
    if (status == null) return library ?: shown
    val at = BingeFrom(shown.episode.season_number ?: 0, shown.episode.episode_number ?: 0)
    val onDisk = shown.missing && bingeOnDisk(status.episodes.firstOrNull { it.season == at.season && it.episode == at.episode })
    val landed = shown.landed + if (onDisk) 1 else 0
    val next = upNextPlace(status, viewer, shown.after, library, at.takeIf { shown.missing && landed <= UP_NEXT_LANDING_POLLS })
    return if (next?.missing == true && next.episode.id == shown.episode.id) next.copy(landed = landed) else next
}

/** The shared routes take at most 512 bytes of words. */
private const val SHARED_QUERY_CHARS = 128

/** How long the end of the library's episodes waits for the plan's read. */
private const val UP_NEXT_PLAN_WAIT_MS = 3_000L

/** What the Home rail draws: the overview, the show items its cards open, and the names invitations carry. */
data class BingeHome(
    val overview: BingeOverview,
    val cards: List<BingeRailCard>,
    val shows: Map<Long, Item>,
    val people: List<BingePerson>,
)

data class EpisodePlaybackTarget(val episode: Item, val playback: PlaybackTarget)

internal enum class OfflineResumeTrigger(val explicitUserAction: Boolean) {
    Lifecycle(false),
    UserControl(true),
}

/**
 * Single view-model for the whole app (manual DI — no Hilt). Owns the session
 * lifecycle (silent reconnect, connect, login, logout) and exposes suspend
 * loaders the screens call from `LaunchedEffect`. [Session] is the source of
 * truth the OkHttp interceptor reads, so setting a field here changes auth for
 * every subsequent request, image load, and video stream at once.
 */
class AppViewModel(app: Application) : AndroidViewModel(app) {

    private val settings = SettingsStore(app)
    private val serverBrowser = ServerDiscovery(app)

    private val _phase = MutableStateFlow<Phase>(Phase.Loading)
    val phase: StateFlow<Phase> = _phase.asStateFlow()

    private val _busy = MutableStateFlow(false)
    val busy: StateFlow<Boolean> = _busy.asStateFlow()

    private val _authError = MutableStateFlow<String?>(null)
    val authError: StateFlow<String?> = _authError.asStateFlow()

    val serverDiscovery = serverBrowser.state

    /** By cluster id. Nodes are shown, and can be pinned, only while the server
     *  presents them. */
    private val _clusterFacts = MutableStateFlow<Map<String, ClusterFacts>>(emptyMap())
    val clusterFacts: StateFlow<Map<String, ClusterFacts>> = _clusterFacts.asStateFlow()

    /** Node labels learned while signed in, kept for the picker after leaving a
     *  server. In memory only: the saved copy goes with the server. */
    private val knownNodes = mutableMapOf<String, List<ClusterNode>>()

    /** By cluster id: the addresses a signed-in session has used or been given.
     *  Kept like [knownNodes], and tried before anything merely discovered. */
    private val heldOrigins = mutableMapOf<String, List<String>>()

    private val _home = MutableStateFlow(HomeState())
    val home: StateFlow<HomeState> = _home.asStateFlow()

    private val _preferences = MutableStateFlow(ViewerPreferences())
    val preferences: StateFlow<ViewerPreferences> = _preferences.asStateFlow()

    /**
     * Which optional sections the server has switched on (`GET features`).
     * Starts all-on and is refreshed with every [loadHome], so an admin's
     * change shows up on pull-to-refresh, Refresh, or the next return home.
     * A failed fetch keeps the last answer rather than hiding or revealing
     * anything on a transport blip.
     */
    private val _features = MutableStateFlow(Features())
    val features: StateFlow<Features> = _features.asStateFlow()
    val offlineRecords = OfflineDownloads.records
    val offlineBookRecords = OfflineBooks.records

    /** The node serving this session. It moves when another node of the same
     *  cluster takes over; [identityOrigin] does not. */
    var origin: String = ""
        private set
    /** Keys what is stored for this account, and the identity of the screens
     *  that show it, so a change of node neither loses nor rebuilds them. */
    var identityOrigin: String = ""
        private set
    var username: String? = null
        private set
    var serverName: String? = null
        private set
    var serverHostname: String? = null
        private set
    var audioLang: String = "eng"
        private set
    var subLang: String = "eng"
        private set
    var currentUser: User? = null
        private set
    var currentUserId: Long? = null
        private set
    var serverInstanceId: String? = null
        private set

    private var api: PlurxApi? = null
    fun api(): PlurxApi = api ?: error("not connected")

    /** One dashboard load at a time — a refresh replaces the one in flight. */
    private var homeJob: Job? = null
    /** A return to Home that waits its turn ([refreshHome]). */
    private var homeReturn: Job? = null
    private var homeAskedAt: Long? = null
    private var featuresJob: Job? = null
    private var sharedContinueJob: Job? = null
    private var sharedShelvesJob: Job? = null
    private var homeSharedJob: Job? = null

    /** The signed-in way to other servers' titles; a test answers in its place. */
    internal var sharedClient: () -> SharedLibraryClient = { SharedLibraryClient.create() }

    private val originMoves = Session.observeOriginMoves {
        // Whatever read noticed the move is on a network thread.
        viewModelScope.launch { followOrigin() }
    }

    override fun onCleared() {
        Session.removeOriginMoveObserver(originMoves)
        super.onCleared()
    }

    init {
        viewModelScope.launch {
            val saved = settings.flow.first()
            val pin = saved.cluster.pinInForce
            origin = if (saved.origin.isBlank()) "" else pin?.url ?: saved.origin
            identityOrigin = saved.identityOrigin
            username = saved.username
            currentUserId = saved.userId
            serverInstanceId = saved.instanceId
            audioLang = saved.audioLang
            subLang = saved.subLang
            _preferences.value = saved.preferences.copy(
                offlineNetwork = authoritativeOfflineNetwork(
                    OfflineDownloads.currentNetworkPolicy(),
                    saved.preferences.offlineNetwork,
                ),
            )
            if (_preferences.value.offlineNetwork != saved.preferences.offlineNetwork) {
                settings.saveViewerPreferences(_preferences.value)
            }

            if (
                OfflineDownloads.catalog.profile(saved.instanceId, saved.userId).isNotEmpty() ||
                OfflineBooks.profile(saved.instanceId, saved.userId).isNotEmpty()
            ) {
                // Downloads is a local library. Do not hold it behind the
                // saved server's reachability check on an airplane launch.
                _phase.value = Phase.Ready
            }

            when {
                saved.origin.isNotBlank() && saved.token != null -> {
                    // Until this launch has read the node list itself, the
                    // saved one stands in: a read that cannot reach the last
                    // origin that worked tries those nodes in order.
                    bindOrigin(origin, saved.token)
                    installSavedCluster(saved)
                    // A persisted bearer is enough to restore the app shell.
                    // Reachability is not: after Android reclaimed the process,
                    // waiting here left a resumed app on the otherwise-empty
                    // Loading surface for the whole validation window whenever
                    // the server was asleep. Paint Home immediately and let its
                    // existing error + refresh surface own transport failures.
                    _phase.value = Phase.Ready
                    // Ask the saved address who it is before Home does. If it
                    // has been given to another server, that one's refusal must
                    // not sign this account out.
                    withContext(Dispatchers.IO) { ClusterFailover.reach() }
                    if (Session.token != saved.token) return@launch
                    followOrigin()
                    loadHome()
                    // Several unavailable nodes, asked for up to four seconds
                    // each, can hold recovery for most of a minute on a TV
                    // whose network is coming up. Bound the background check
                    // even though it no longer gates first paint.
                    val validation = withTimeoutOrNull(LAUNCH_VALIDATION_TIMEOUT_MS) {
                        var result = validateSavedSession(attempts = 2) { api().me() }
                        if (result == SavedSessionValidation.ServerUnavailable) {
                            // None of the saved nodes answered. Look for the
                            // cluster on this network, then try once more.
                            rediscoverSavedServer()
                            result = validateSavedSession { api().me() }
                        }
                        result
                    } ?: SavedSessionValidation.ServerUnavailable
                    // A sign-out or another server chosen meanwhile wins.
                    if (Session.token != saved.token) return@launch
                    followOrigin()
                    when (validation) {
                        is SavedSessionValidation.Authenticated -> {
                            if (currentUserId != validation.user.id) invalidateLibraryPager()
                            bingeRetire()
                            currentUser = validation.user
                            currentUserId = validation.user.id
                            settings.saveSession(
                                origin,
                                saved.token,
                                validation.user.username,
                                validation.user.id,
                            )
                            username = validation.user.username
                            backfillServerIdentity()
                            _phase.value = Phase.Ready
                            loadHome()
                            resumeOfflineProfile()
                            syncOfflineProgress()
                        }
                        SavedSessionValidation.InvalidToken -> {
                            invalidateLibraryPager()
                            Session.token = null
                            settings.clearToken()
                            _phase.value = Phase.NeedLogin
                        }
                        is SavedSessionValidation.Expired -> {
                            invalidateLibraryPager()
                            // Same sign-out, but the login screen says why:
                            // "Signed out after 90 days of inactivity."
                            Session.token = null
                            settings.clearToken()
                            _authError.value = validation.message
                            _phase.value = Phase.NeedLogin
                        }
                        SavedSessionValidation.ServerUnavailable -> {
                            // Google TV often launches before networking has fully resumed.
                            // Keep the saved credentials and the Home request already in
                            // flight instead of incorrectly demanding a login or replacing
                            // its error with another long request.
                        }
                    }
                }
                saved.origin.isNotBlank() -> {
                    bindOrigin(origin, null)
                    installSavedCluster(saved)
                    _phase.value = Phase.NeedLogin
                }
                else -> _phase.value = Phase.NeedServer
            }
        }
    }

    fun connect(raw: String) {
        val normalized = normalizeOrigin(raw)
        if (normalized.isBlank()) return
        _authError.value = null
        _busy.value = true
        viewModelScope.launch {
            try {
                connectToOrigin(normalized)
            } catch (_: Exception) {
                _authError.value = "Couldn't reach a Cinema server at $normalized"
            } finally {
                _busy.value = false
            }
        }
    }

    /**
     * Connect to a picker row. The row is the cluster, so any of its nodes will
     * do: each is asked, without credentials, until one answers with the row's
     * cluster id, addresses already signed in through first. Naming a [node]
     * instead pins the saved server to it, and choosing the row again unpins it.
     */
    fun connect(cluster: DiscoveredCluster, node: DiscoveredServer? = null) {
        _authError.value = null
        _busy.value = true
        viewModelScope.launch {
            try {
                connectToAnyNode(cluster, node)
            } catch (e: Exception) {
                _authError.value = e.message
                    ?: "The discovered server stopped responding. Try scanning again."
            } finally {
                _busy.value = false
            }
        }
    }

    private suspend fun connectToAnyNode(cluster: DiscoveredCluster, node: DiscoveredServer?) {
        var failure: Exception? = null
        for (candidate in if (node == null) cluster.connectionOrder(heldFor(cluster.clusterId)) else listOf(node)) {
            try {
                val address = serverBrowser.resolve(candidate)
                val expected = cluster.clusterId
                if (expected != null && !sameCluster(expected, probe(address)?.instance_id)) {
                    val name = if (node == null) clusterTitle(cluster) else nodeLabel(cluster, node)
                    throw IOException("Couldn't reach $name")
                }
                connectToOrigin(address, expected, node?.let { nodeLabel(cluster, it) }, clusterTitle(cluster))
                return
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (e: Exception) {
                failure = e
            }
        }
        throw failure ?: IOException("The discovered server stopped responding.")
    }

    private suspend fun probe(address: String): Server? =
        withContext(Dispatchers.IO) { Net.probeServer(address) }

    /** Learn a row's server name and whether its nodes may be shown: one public
     *  request per cluster, to the first node that answers. */
    suspend fun describe(cluster: DiscoveredCluster) {
        val clusterId = cluster.clusterId ?: return
        if (clusterId in _clusterFacts.value) return
        for (node in cluster.connectionOrder(heldFor(clusterId))) {
            val address = catchingUnlessCancelled { serverBrowser.resolve(node) }.getOrNull() ?: continue
            val info = probe(address) ?: continue
            if (!sameCluster(clusterId, info.instance_id)) continue
            _clusterFacts.value += clusterId to ClusterFacts(info.name, info.present_nodes)
            return
        }
    }

    fun clusterTitle(cluster: DiscoveredCluster): String =
        cluster.title(cluster.clusterId?.let { _clusterFacts.value[it] }?.name)

    /** The cluster's own label for a node, when an earlier sign-in learned one
     *  for its address, before its discovered name. */
    fun nodeLabel(cluster: DiscoveredCluster, node: DiscoveredServer): String {
        val host = node.address?.let(ClusterNode::hostLabel)
        return knownNodes[cluster.clusterId.orEmpty()]
            ?.firstOrNull { host != null && ClusterNode.hostLabel(it.url) == host }?.label
            ?: node.nodeLabel
    }

    fun startServerDiscovery() = serverBrowser.start()

    fun stopServerDiscovery() = serverBrowser.stop()

    fun restartServerDiscovery() {
        serverBrowser.stop()
        serverBrowser.clear()
        _clusterFacts.value = emptyMap()
        viewModelScope.launch {
            delay(350)
            if (_phase.value == Phase.NeedServer) serverBrowser.start()
        }
    }

    fun login(user: String, pass: String) {
        _authError.value = null
        _busy.value = true
        viewModelScope.launch {
            try {
                // A login is never retried at another node, so first find one
                // that answers. The password goes only to the chosen address or
                // a node on this cluster's own list, never to a discovered one.
                // Either answer is dropped if another sign-in or another
                // server has overtaken it.
                val reached = signIns.fence { reachChosenCluster() } ?: return@launch
                if (!reached) throw IOException("No node answered")
                val resp = signIns.fence { api().login(LoginReq(username = user.trim(), password = pass)) }
                    ?: return@launch
                completeSignIn(resp)
            } catch (_: IOException) {
                _authError.value = unreachableMessage()
            } catch (_: Exception) {
                _authError.value = "Wrong username or password"
            } finally {
                _busy.value = false
            }
        }
    }

    private val signIns = AuthGeneration()
    private val nearby = NearbySignIn(signIns, System::currentTimeMillis)
    internal val nearbySignIn: StateFlow<NearbySignInState> = nearby.state.asStateFlow()

    /** Ask for nearby sign-ins for as long as the caller stays active. */
    suspend fun runNearbySignIn() {
        if (_phase.value != Phase.Ready || isTelevision(getApplication())) return
        nearby.muteUntil(settings.nearbySignInMutedUntil.first())
        pollNearbySignIns(
            list = {
                signIns.fence { api().nearbyDeviceSignIns() }
                    ?: throw CancellationException("Sign-in superseded")
            },
            mutedForMs = nearby::mutedForMs,
            show = nearby::offer,
            wait = { delay(it) },
        )
    }

    internal fun pickNearbyNumber(number: Int) {
        viewModelScope.launch {
            nearby.pick(
                number,
                claim = { id, picked -> api().claimNearbyDeviceSignIn(id, DeviceSignInNumberReq(picked)) },
                wait = { delay(it) },
            )
        }
    }

    /** "Not me": never that request again here, and quiet for a while once no
     *  other is listed. The server is not told. */
    internal fun muteNearbySignIn() {
        val until = nearby.notMe() ?: return
        viewModelScope.launch { settings.saveNearbySignInMutedUntil(until) }
    }

    internal fun hideNearbyOffer() = nearby.hideOffer()

    internal fun closeNearbySignIn() = nearby.reset()

    private fun unreachableMessage(): String {
        val pin = Session.pinnedNode()
        return if (pin == null) "Couldn't reach ${serverName ?: origin}. Check this network and the server."
        else "Couldn't reach ${pin.label}, the node this server is pinned to. Try again, or choose the server itself to use any node."
    }

    /** Everything that follows the server handing over a token and its user,
     *  however the sign-in was proved. */
    private suspend fun completeSignIn(resp: LoginResp) {
        signIns.advance()
        forgetDeviceSignIn()
        _authError.value = null
        invalidateLibraryPager()
        bingeRetire()
        Session.token = resp.token
        currentUser = resp.user
        currentUserId = resp.user.id
        username = resp.user.username
        settings.saveSession(origin, resp.token, resp.user.username, resp.user.id)
        hold(serverInstanceId, listOf(origin) + heldFor(serverInstanceId))
        _phase.value = Phase.Ready
        // An expired saved login did not pass through connect, so its
        // capability bootstrap is empty. Refresh after first paint;
        // an unavailable server must not hold Home on the login screen.
        viewModelScope.launch { backfillServerIdentity() }
        // Now, not at connect: the ingress list is signed-in only.
        refreshClusterIngress()
        loadHome()
        resumeOfflineProfile()
        syncOfflineProgress()
    }

    private val _deviceSignIn = MutableStateFlow<DeviceSignInState>(DeviceSignInState.Hidden)
    internal val deviceSignIn: StateFlow<DeviceSignInState> = _deviceSignIn.asStateFlow()

    /** Outlives the login screen's effect, so a rotation or a spell in the
     *  background resumes the same code instead of starting another. */
    private var pendingDeviceSignIn: PendingDeviceSignIn? = null

    private fun forgetDeviceSignIn() {
        pendingDeviceSignIn = null
        _deviceSignIn.value = DeviceSignInState.Hidden
        nearby.reset()
    }

    /** Offer QR sign-in for as long as the caller stays active. The login
     *  screen cancels this when it leaves or the app goes to the background. */
    suspend fun runDeviceSignIn() {
        // A declined request waits for the person to ask for a new code.
        if (_phase.value != Phase.NeedLogin || _deviceSignIn.value == DeviceSignInState.Denied) return
        val resume = pendingDeviceSignIn?.takeIf { it.origin == origin }
        if (resume == null) forgetDeviceSignIn()
        val approved = awaitDeviceSignIn(
            resume = resume,
            start = ::startDeviceSignInRequest,
            // An approval that a password sign-in or a change of server has
            // overtaken ends this wait.
            poll = {
                signIns.fence { api().pollDeviceSignIn(it.id, DeviceSignInPollReq(it.secret)) }
                    ?: throw CancellationException("Sign-in superseded")
            },
            keep = { pendingDeviceSignIn = it },
            show = { _deviceSignIn.value = it },
            now = SystemClock::elapsedRealtime,
            wait = { delay(it) },
        ) ?: return
        // The token exists now. Saving it belongs to the view model, so that a
        // screen going away cannot leave the sign-in half done.
        viewModelScope.launch {
            if (_phase.value != Phase.NeedLogin) return@launch
            try {
                completeSignIn(approved)
            } catch (_: IOException) {
                // The session could not be saved. Whatever is asked next is
                // asked signed out.
                Session.token = null
                _authError.value = unreachableMessage()
            }
        }.join()
    }

    fun retryDeviceSignIn() = forgetDeviceSignIn()

    private suspend fun startDeviceSignInRequest(): PendingDeviceSignIn {
        // As for a password: only the chosen address or a node on this
        // cluster's own list may hold the secret.
        if (!reachChosenCluster()) throw IOException("No node answered")
        val device = if (isTelevision(getApplication())) "Android TV" else "Android"
        val started = api().startDeviceSignIn(DeviceSignInStartReq(device, nearby = true))
        val instance = serverInstanceId
            ?: catchingUnlessCancelled { api().server().instance_id }.getOrNull()
        return PendingDeviceSignIn(
            origin = origin,
            id = started.id,
            code = started.code,
            secret = started.secret,
            expiresAtMs = SystemClock.elapsedRealtime() + started.expires_in * 1_000,
            intervalMs = started.interval.coerceIn(1, 30) * 1_000,
            qr = instance?.takeIf { it.isNotBlank() }
                ?.let { DeviceSignInLink.payload(origin, started.code, it) },
            match = started.match,
        )
    }

    internal suspend fun claimDeviceSignIn(code: String): DeviceSignInClaim = claimOrDeny(
        viewModelScope,
        claim = { api().claimDeviceSignIn(DeviceSignInClaimReq(code)) },
        deny = { decideDeviceSignIn(it, false) },
    )

    /** The approver walked away from a claimed request; best effort. */
    internal fun abandonDeviceSignIn(id: String) {
        viewModelScope.launch { catchingUnlessCancelled { decideDeviceSignIn(id, false) } }
    }

    internal suspend fun decideDeviceSignIn(id: String, approve: Boolean) {
        val response = if (approve) api().approveDeviceSignIn(id) else api().denyDeviceSignIn(id)
        if (!response.isSuccessful) throw HttpException(response)
    }

    /**
     * Load the dashboard, painting each answer as it lands.
     *
     * The old shape was hubs → libraries → one preview request per library,
     * strictly in series: 2 + N round trips before a single poster appeared,
     * and the slowest library held the whole screen. All of it is issued at
     * once now and each result is published on arrival, so first paint is the
     * *first* response rather than the last. The state keeps whatever it
     * already had — a refresh never blanks a populated dashboard, and a failed
     * refresh leaves the previous content up with an error beside it.
     */
    fun loadHome() {
        homeReturn?.cancel()
        homeAskedAt = SystemClock.elapsedRealtime()
        loadFeatures()
        loadSharedContinue()
        homeJob?.cancel()
        _home.value = _home.value.copy(loading = true, error = null)
        homeJob = viewModelScope.launch {
            try {
                coroutineScope {
                    val hubs = async { api().hubs() }
                    // Beside the hubs, never behind them. A 404 or any error
                    // leaves Home exactly as it was without custom tags.
                    launch {
                        val rows = catchingUnlessCancelled { api().homeRows() }.getOrNull()
                        if (rows != null) {
                            _home.value = _home.value.copy(homeRows = rows, homeRowsFailed = false)
                            loadHomeShared()
                        } else {
                            _home.value = _home.value.copy(homeRowsFailed = true)
                        }
                    }
                    // The Binging rail, the same way: a failure is no rail.
                    launch { refreshBinging() }
                    // The reader's lists never cost Home its load, and a list
                    // that does not answer keeps the row it had.
                    val watchlist = async { catchingUnlessCancelled { api().list("watchlist").items }.getOrNull() }
                    val favorites = async { catchingUnlessCancelled { api().list("favorite").items }.getOrNull() }
                    val libraries = async { api().libraries() }
                    val libs = libraries.await()
                    _home.value = _home.value.copy(libraries = libs, loading = false)
                    // A failure costs the library rows, not the dashboard.
                    val previews = async { catchingUnlessCancelled { api().homePreviews().libraries }.getOrNull() }
                    // Every answer first: a row that lands while these are awaited must not be written over.
                    val landed = hubs.await()
                    val watching = watchlist.await()
                    val liked = favorites.await()
                    _home.value = _home.value.copy(
                        hubs = landed, hubsLanded = true, loading = false,
                        watchlist = watching ?: _home.value.watchlist,
                        favorites = liked ?: _home.value.favorites,
                    )
                    // A failed refresh keeps what Home already shows.
                    previews.await()?.let { pages ->
                        _home.value = _home.value.copy(
                            libraryItems = pages.associate { it.library.id to it.items },
                            libraryTotals = pages.associate { it.library.id to it.total },
                        )
                    }
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (e: Exception) {
                val expired = (e as? HttpException)?.let(::sessionExpiry)
                if (expired != null) {
                    endExpiredSession(expired.message)
                } else {
                    // A load that failed may have cancelled the layout request before it answered.
                    _home.value = _home.value.copy(loading = false, error = e.message ?: "Failed to load", homeRowsFailed = true)
                }
            }
        }
    }

    /**
     * Home is on screen again. One load asks for eight things and every
     * library's newest, so they are at least [HOME_REFRESH_MS] apart: a return
     * sooner than that is answered once, when the time is over. It is not
     * dropped, because what changed may have changed since the last one.
     */
    fun refreshHome() {
        val wait = homeAskedAt?.let { it + HOME_REFRESH_MS - SystemClock.elapsedRealtime() } ?: 0
        if (wait <= 0) return loadHome()
        if (homeReturn?.isActive == true) return
        val signedIn = Session.token
        homeReturn = viewModelScope.launch {
            delay(wait)
            homeReturn = null
            if (Session.token == signedIn) loadHome()
        }
    }

    /**
     * Refresh [features] beside the dashboard. Separate from [homeJob] so a
     * failed shelf load cannot cancel it and a failed features call cannot
     * fail the dashboard; any failure (older server, 404, transport) keeps
     * the last value.
     */
    private fun loadFeatures() {
        featuresJob?.cancel()
        featuresJob = viewModelScope.launch {
            catchingUnlessCancelled { api().features() }
                .onSuccess { _features.value = it }
        }
    }

    /**
     * Encore's Continue Watching from other servers, apart from [homeJob] so
     * that this server's page never waits for theirs.
     */
    private fun loadSharedContinue() {
        sharedContinueJob?.cancel()
        if (preferences.value.layout != tv.plurx.app.data.ViewerLayout.Encore) return
        if (!features.value.shared_libraries) {
            _home.value = _home.value.copy(sharedContinue = emptyMap())
            return
        }
        sharedContinueJob = viewModelScope.launch {
            // A refusal from this server keeps what was last shown.
            catchingUnlessCancelled {
                readSharedContinue(sharedClient(), _home.value.sharedContinue) {
                    _home.value = _home.value.copy(sharedContinue = it)
                }
            }
        }
    }

    /** Other servers' rows and shortcuts, apart from [homeJob] so that Home never waits for them. */
    private fun loadHomeShared() {
        homeSharedJob?.cancel()
        val rows = _home.value.homeRows ?: return
        val wanted = sharedRowKeys(rows) + sharedTileKeys(rows)
        if (wanted.isEmpty() || !features.value.shared_libraries) {
            _home.value = _home.value.copy(homeShared = HomeShared())
            return
        }
        homeSharedJob = viewModelScope.launch {
            // A refusal from this server keeps the names last shown, never the titles.
            catchingUnlessCancelled {
                readHomeShared(sharedClient(), wanted, wanted, _home.value.homeShared) {
                    _home.value = _home.value.copy(homeShared = it)
                }
            }
        }
    }

    // ---- Customize Home ----

    /** The layout to edit. Shared libraries arrive unnamed; see [sharedLibraryNames]. */
    internal suspend fun homeEditor(): HomeEditor = HomeEditor(api().homeLayout(), features.value)

    /** What each shared library is called, published as each server answers. */
    internal suspend fun sharedLibraryNames(publish: (HomeShared) -> Unit) {
        if (!features.value.shared_libraries) return
        catchingUnlessCancelled {
            readHomeShared(sharedClient(), null, emptySet(), _home.value.homeShared, publish)
        }
    }

    internal suspend fun saveHomeLayout(body: HomeLayoutBody) = changeHomeLayout(api().setHomeLayout(body))

    internal suspend fun resetHomeLayout() = changeHomeLayout(api().resetHomeLayout())

    private fun changeHomeLayout(response: retrofit2.Response<Unit>) {
        if (!response.isSuccessful) throw HttpException(response)
        loadHome()
    }

    /** Encore's Libraries page asks on each visit, and on Try again. */
    internal fun loadSharedShelves() {
        sharedShelvesJob?.cancel()
        if (preferences.value.layout != tv.plurx.app.data.ViewerLayout.Encore) return
        if (!features.value.shared_libraries) {
            _home.value = _home.value.copy(sharedShelves = emptyMap())
            return
        }
        sharedShelvesJob = viewModelScope.launch {
            catchingUnlessCancelled {
                readSharedShelves(sharedClient(), _home.value.sharedShelves) {
                    _home.value = _home.value.copy(sharedShelves = it)
                }
            }
        }
    }

    /**
     * The server signed this device out for sitting unused past its idle
     * window. Land on the login screen with its sentence rather than leave a
     * "HTTP 401" on Home; the saved token is dead, so it goes with it.
     */
    private suspend fun endExpiredSession(message: String) {
        tv.plurx.app.diagnostics.DiagnosticRuntime.signOut()
        if (Session.token == null) return
        signIns.advance()
        nearby.reset()
        settings.clearToken()
        invalidateLibraryPager()
        Session.token = null
        currentUser = null
        currentUserId = null
        _home.value = HomeState()
        bingeRetire()
        _features.value = Features()
        _authError.value = message
        _phase.value = Phase.NeedLogin
    }

    fun logout() = logout(removeDownloads = false)

    fun logoutAndRemoveDownloads() = logout(removeDownloads = true)

    private fun logout(removeDownloads: Boolean) {
        // Until this is over the session keeps its node, so a different origin
        // below can only be a different sign-in.
        val originHold = Session.holdOrigin()
        viewModelScope.launch {
            val instance = serverInstanceId
            val user = currentUserId
            val capturedOrigin = Session.origin
            val capturedToken = Session.token
            _busy.value = true
            invalidateLibraryPager()
            OfflineBooks.interruptProfile(instance, user)
            var cancellation: CancellationException? = null
            tv.plurx.app.diagnostics.DiagnosticRuntime.revokeEnrollment()
            val confirmed = try {
                if (capturedOrigin.isBlank() || capturedToken == null) false else {
                    val boundApi = Net.api(capturedOrigin, Net.profileClient(capturedToken))
                    withTimeoutOrNull(5_000L) {
                        try {
                            boundApi.logout()
                            true
                        } catch (cancelled: CancellationException) {
                            throw cancelled
                        } catch (error: HttpException) {
                            error.code() == 401
                        } catch (_: Exception) {
                            false
                        }
                    } ?: false
                }
            } catch (cancelled: CancellationException) {
                // Leaving the screen or destroying the view model cannot undo
                // the user's choice to discard this local credential.
                cancellation = cancelled
                false
            }
            var cleared = false
            withContext(NonCancellable) {
                // Never let a late response clear a newer login or a different
                // server. The captured client above likewise never borrows it.
                if (Session.origin == capturedOrigin && Session.token == capturedToken) {
                    tv.plurx.app.diagnostics.DiagnosticRuntime.signOut()
                    signIns.advance()
                    nearby.reset()
                    settings.clearToken()
                    Session.token = null
                    currentUser = null
                    currentUserId = null
                    _home.value = HomeState()
                    bingeRetire()
                    _features.value = Features()
                    _authError.value = if (confirmed) {
                        "Sign-out was confirmed by the server."
                    } else {
                        "Signed out on this device. The server could not confirm revocation."
                    }
                    _phase.value = Phase.NeedLogin
                    cleared = true
                }
                _busy.value = false
                if (cleared && removeDownloads && instance != null && user != null) {
                    // These objects own application-lifetime supervisor scopes.
                    // Local package deletion must not delay or share cancellation
                    // with leaving the authenticated session.
                    OfflineDownloads.removeProfile(instance, user)
                    OfflineBooks.removeProfile(instance, user)
                }
            }
            cancellation?.let { throw it }
        }.invokeOnCompletion { originHold.close() }
    }

    /**
     * Forget this server. The persisted token goes with the origin in the
     * same write — a bearer belongs to the server that issued it, and a
     * relaunch before the next login must not offer it to a different one.
     */
    fun changeServer() {
        signIns.advance()
        tv.plurx.app.diagnostics.DiagnosticRuntime.signOut()
        invalidateLibraryPager()
        OfflineBooks.interruptProfile(serverInstanceId, currentUserId)
        Session.token = null
        Session.configureCluster(null)
        Session.displayModeMatch = false
        Session.displayAwareAuto = false
        Session.autoAbr = false
        Session.displayAwareAutoProtocol = null
        Session.decoderCompactionContract = null
        Session.capabilityFeatures = emptyList()
        currentUser = null
        currentUserId = null
        serverInstanceId = null
        identityOrigin = ""
        forgetDeviceSignIn()
        _home.value = HomeState()
        bingeRetire()
        _features.value = Features()
        viewModelScope.launch { settings.clearServer() }
        _phase.value = Phase.NeedServer
    }

    fun setLanguages(audio: String, sub: String) {
        audioLang = audio
        subLang = sub
        viewModelScope.launch { settings.saveLangs(audio, sub) }
    }

    fun setLayout(layout: tv.plurx.app.data.ViewerLayout) {
        updatePreferences { copy(layout = layout) }
        if (phase.value == Phase.Ready) loadSharedContinue()
    }

    fun setTheme(theme: ThemeId) = updatePreferences { copy(theme = theme) }

    fun setAppearance(appearance: Appearance) = updatePreferences { copy(appearance = appearance) }

    fun setLibraryPresentation(value: tv.plurx.app.data.LibraryPresentation) = updatePreferences { copy(libraryPresentation = value) }
    fun setLibraryPresence(value: tv.plurx.app.data.LibraryPresence) = updatePreferences { copy(libraryPresence = value) }

    fun setPosterSize(size: PosterSize) = updatePreferences { copy(posterSize = size) }


    fun setHdrDisplayPeak(peak: tv.plurx.app.data.HdrDisplayPeak) = updatePreferences { copy(hdrDisplayPeak = peak) }

    fun setPlaybackQuality(quality: PlaybackQuality) = updatePreferences { copy(playbackQuality = quality) }

    fun setSubtitleReadiness(readiness: SubtitleReadiness) =
        updatePreferences { copy(subtitleReadiness = readiness) }

    fun setPgsHdrColors(enabled: Boolean) = updatePreferences { copy(pgsHdrColors = enabled) }

    fun setAutoSkip(enabled: Boolean) = updatePreferences { copy(autoSkip = enabled) }

    fun setAutoplayNext(enabled: Boolean) = updatePreferences { copy(autoplayNext = enabled) }

    fun setPlaybackInfoMode(mode: String) = updatePreferences { copy(playbackInfoMode = mode) }
    fun setNearbySignIn(offered: Boolean) = updatePreferences { copy(nearbySignIn = offered) }
    fun setPlayerCompanion(shown: Boolean) = updatePreferences { copy(playerCompanion = shown) }
    fun setPlayerTouchpad(on: Boolean) = updatePreferences { copy(playerTouchpad = on) }
    fun setCloseBehaviour(behaviour: tv.plurx.app.data.CloseBehaviour) = updatePreferences { copy(closeBehaviour = behaviour) }
    fun setTabletNavigation(navigation: tv.plurx.app.data.TabletNavigation) = updatePreferences { copy(tabletNavigation = navigation) }
    fun setBedsideOnTent(remember: Boolean) = updatePreferences { copy(bedsideOnTent = remember) }

    /**
     * Settings → Playback → "Prepared replacement".
     *
     * The switch is never gated on the requirements shown beside it: they are
     * measurements, and an operator who can read them is better placed than a
     * literal to decide what their own device should claim. It takes effect on
     * the next playback, because the capability document is sent on the first
     * exchange of a session and retained by the server thereafter.
     */
    fun setPreparedReplacement(enabled: Boolean) =
        updatePreferences { copy(preparedReplacement = enabled) }

    fun setOfflineQuality(quality: OfflineQuality) =
        updatePreferences { copy(offlineQuality = quality) }

    fun setOfflineNetwork(network: OfflineNetwork) = applyOfflineNetworkChange(
        persistRecovery = { OfflineDownloads.setNetworkPolicy(network) },
        publishPreferences = { updatePreferences { copy(offlineNetwork = network) } },
    )

    fun queueOffline(item: Item, file: MediaFileDto): String? {
        if (SharedItems.isShared(item.id) || SharedItems.isShared(file.id)) return "A title from another server cannot be downloaded"
        val instance = serverInstanceId
            ?: return "Reconnect to this Cinema server before downloading"
        val user = currentUserId
            ?: return "Sign in again before downloading"
        val preferences = _preferences.value
        OfflineDownloads.enqueue(
            OfflineQueueRequest(
                api = api(),
                origin = origin,
                serverInstanceId = instance,
                userId = user,
                itemId = item.id,
                fileId = file.id,
                title = item.title,
                context = buildList {
                    item.show_title?.takeIf(String::isNotBlank)?.let(::add)
                    if (item.season_number != null && item.episode_number != null) {
                        add("S${item.season_number}E${item.episode_number}")
                    }
                }.takeIf(List<String>::isNotEmpty)?.joinToString(" · "),
                posterPath = item.poster,
                durationMs = file.duration_ms ?: item.runtime_ms,
                audioLanguage = audioLang,
                subtitleLanguage = subLang,
                maximumHeight = preferences.offlineQuality.maximumHeight,
                network = preferences.offlineNetwork,
            ),
        )
        return null
    }

    fun queueOfflineBook(item: Item, file: MediaFileDto): String? = queueOfflineBook(
        itemId = item.id,
        file = file,
        title = item.title,
        posterPath = item.poster,
    )

    fun retryOfflineBook(book: OfflineBook): String? = queueOfflineBook(
        itemId = book.itemId,
        file = MediaFileDto(
            id = book.fileId,
            filename = book.originalFilename,
            size = book.revision?.size ?: book.bytesTotal,
            container = "epub",
        ),
        title = book.title,
        posterPath = null,
    )

    private fun queueOfflineBook(
        itemId: Long,
        file: MediaFileDto,
        title: String,
        posterPath: String?,
    ): String? {
        if (SharedItems.isShared(itemId) || SharedItems.isShared(file.id)) return "A title from another server cannot be downloaded"
        if (!file.supportsOfflineBookReader) {
            return "Cinema cannot download this ebook format for in-app reading"
        }
        val instance = serverInstanceId
            ?: return "Reconnect to this Cinema server before downloading"
        val user = currentUserId
            ?: return "Sign in again before downloading"
        val token = Session.token
            ?: return "Sign in again before downloading"
        OfflineBooks.enqueue(
            OfflineBookQueueRequest(
                origin = origin,
                token = token,
                serverInstanceId = instance,
                userId = user,
                itemId = itemId,
                file = file,
                title = title,
                posterPath = posterPath,
                network = _preferences.value.offlineNetwork,
            ),
        )
        return null
    }

    fun resumeOffline(record: OfflineRecord) =
        resumeOffline(record, OfflineResumeTrigger.UserControl)

    private fun resumeOffline(record: OfflineRecord, trigger: OfflineResumeTrigger) {
        val instance = serverInstanceId ?: return
        val user = currentUserId ?: return
        val preferences = _preferences.value
        OfflineDownloads.resumePending(
            OfflineQueueRequest(
                api = api(),
                origin = origin,
                serverInstanceId = instance,
                userId = user,
                itemId = record.itemId,
                fileId = record.fileId,
                title = record.title,
                context = record.context,
                posterPath = null,
                durationMs = record.durationMs,
                audioLanguage = audioLang,
                subtitleLanguage = subLang,
                maximumHeight = preferences.offlineQuality.maximumHeight,
                network = preferences.offlineNetwork,
            ),
            explicitResumeId = record.id.takeIf { trigger.explicitUserAction },
        )
    }

    fun resumeOfflineProfile() {
        val instance = serverInstanceId ?: return
        val user = currentUserId ?: return
        OfflineDownloads.catalog.profile(instance, user).firstOrNull()?.let { record ->
            resumeOffline(record, OfflineResumeTrigger.Lifecycle)
        }
    }

    fun onForeground() {
        if (_phase.value != Phase.Ready || api == null) return
        resumeOfflineProfile()
        syncOfflineProgress()
        syncOfflineBookProgress()
    }

    fun removeOffline(record: OfflineRecord) = OfflineDownloads.remove(record, api)

    fun removeOfflineBook(book: OfflineBook) = OfflineBooks.remove(book)

    private fun syncOfflineProgress() {
        val instance = serverInstanceId ?: return
        val user = currentUserId ?: return
        viewModelScope.launch {
            val pending = OfflineDownloads.catalog.profile(instance, user)
                .filter { it.pendingProgress }
                .groupBy { it.itemId }
                .mapNotNull { (_, records) -> records.maxByOrNull { it.progressRecordedAt ?: 0 } }
            for (record in pending) {
                try {
                    api().progress(
                        record.itemId,
                        ProgressReq(
                            record.positionMs,
                            record.durationMs,
                            record.progressRecordedAt,
                        ),
                    )
                    OfflineDownloads.catalog.update(record.id) { it.copy(pendingProgress = false) }
                } catch (_: Exception) {
                    break
                }
            }
        }
    }

    private fun syncOfflineBookProgress() {
        val instance = serverInstanceId ?: return
        val user = currentUserId ?: return
        val boundApi = api ?: return
        viewModelScope.launch { OfflineBooks.syncPending(boundApi, instance, user) }
    }

    private fun updatePreferences(change: ViewerPreferences.() -> ViewerPreferences) {
        val updated = _preferences.value.change()
        _preferences.value = updated
        viewModelScope.launch { settings.saveViewerPreferences(updated) }
    }

    private data class LibraryPagerProfile(
        val origin: String,
        val serverInstanceId: String?,
        val userId: Long?,
        val token: String?,
    )

    private var activeLibraryPager: LibraryPager? = null
    private var activeLibraryPagerProfile: LibraryPagerProfile? = null
    private var activeLibraryPresence = tv.plurx.app.data.LibraryPresence.Disk

    private fun invalidateLibraryPager() {
        activeLibraryPager?.invalidate()
        activeLibraryPager = null
        activeLibraryPagerProfile = null
    }

    internal fun libraryPager(
        ids: List<Long>,
        sort: String,
        presence: tv.plurx.app.data.LibraryPresence = tv.plurx.app.data.LibraryPresence.Disk,
    ): LibraryPager {
        val profile = LibraryPagerProfile(identityOrigin, serverInstanceId, currentUserId, Session.token)
        val active = activeLibraryPager
        if (active != null && activeLibraryPagerProfile == profile && active.ids == ids && active.sort == sort && activeLibraryPresence == presence) {
            return active
        }
        invalidateLibraryPager()
        // Never let an in-flight page borrow the next profile's global bearer.
        val boundApi = profile.token?.let { Net.api(Session.origin, Net.profileClient(it)) }
        return LibraryPager(ids, sort, viewModelScope) { id, offset, order ->
            if (activeLibraryPagerProfile != profile) throw CancellationException("Library profile changed")
            val source = boundApi ?: error("Sign in to load this library")
            // The server's default is what is on disk, so only a different
            // choice is sent: an older server never sees the parameter.
            source.libraryItems(
                id, limit = 200, offset = offset, sort = order,
                presence = presence.storageValue.takeIf { presence != tv.plurx.app.data.LibraryPresence.Disk },
            )
        }.also {
            activeLibraryPresence = presence
            activeLibraryPager = it
            activeLibraryPagerProfile = profile
        }
    }

    // ---- Suspend loaders used by individual screens --------------------------

    /**
     * Walk every page of one library in the server's order, handing each page
     * over as it arrives.
     *
     * No screen calls this any more. The library grid pages on demand through
     * [LibraryPager] (built by [libraryPager]): it sends the grid's own sort to
     * the server, merges the server-sorted cursors by the DTO's `sort_title`,
     * and a sort change builds a new pager that re-fetches. `sortMerged` no
     * longer exists. The whole-walk path for a server without `sort_title` is
     * `LibraryPager.loadLegacyWholeCollection`, not this function.
     * NATIVE-LIBRARY-PAGING §6 deletes that legacy walk one release after the
     * 5.1 server; this function should go with it.
     */
    suspend fun libraryPages(id: Long, sort: String = "title", onPage: (List<Item>) -> Unit) {
        var offset = 0
        do {
            val page = api().libraryItems(id, limit = 200, offset = offset, sort = sort)
            if (page.items.isNotEmpty()) onPage(page.items)
            offset += page.items.size
        } while (page.items.isNotEmpty() && offset < page.total)
    }

    suspend fun search(query: String): List<Item> = api().search(query.trim()).results

    /** The shared libraries' answers to [query], published as they arrive. Cancelling it cancels their requests. */
    internal suspend fun searchShared(query: String, publish: (SharedSearch) -> Unit) {
        if (!features.value.shared_libraries) return publish(SharedSearch(query, done = true))
        // This server cannot say which libraries are shared: nothing was searched.
        catchingUnlessCancelled { readSharedSearch(sharedClient(), query.trim().take(SHARED_QUERY_CHARS)) { publish(it.copy(query = query)) } }
            .onFailure { publish(SharedSearch(query, done = true)) }
    }

    // ---- one title or file of this server ------------------------------------
    //
    // Everything below that takes an id refuses a shared title's: it would
    // name nothing here, or worse. A shared title goes by its reference, to
    // SharedLibraryClient; [markWatched] is the one call that takes either.

    suspend fun itemDetail(id: Long): ItemDetail = api().item(SharedItems.requireLocal(id))

    /** The quality pills of a title's file, read from the server that has it. */
    internal suspend fun titleFacts(id: Long): List<MediaFact>? {
        if (!SharedItems.isShared(id)) return itemDetail(id).files.firstOrNull { it.available }?.let(::qualityFacts)
        val link = SharedItems.link(id) ?: return null
        return sharedClient().detail(link.reference).files.firstOrNull { it.file_base != null }?.asFile()?.let(::qualityFacts)
    }

    suspend fun libraryChannelGuide(ids: List<String>, startMs: Long, endMs: Long): List<tv.plurx.app.data.LibraryChannelProgramme> =
        api().libraryChannelGuide(ids, startMs, endMs)

    /**
     * `force` is a verdict override, not a height: the server parses anything
     * outside `auto|original|transcode` as Auto, so sending a bare rung meant
     * an explicit "720p" silently did nothing. The height rides on the session
     * create instead (`sessionHeight`).
     */
    suspend fun decision(
        fileId: Long,
        tracks: PreplayTracks = PreplayTracks.NONE,
    ): Decision = playbackDecision(fileId, tracks).decision

    /** Bind the route-dependent probe to the player that owns the answer.
     * Detail preflights may finish between this decision and session create. */
    internal suspend fun playbackDecision(
        fileId: Long,
        tracks: PreplayTracks = PreplayTracks.NONE,
        quality: PlaybackQuality = _preferences.value.playbackQuality,
        presentationTarget: PresentationTarget? = null,
        audioOffsetMs: Long = 0,
        fileContext: PlaybackFileContext = PlaybackFileContext.local(fileId),
        linkReceipt: String? = null,
        retainedPeak: tv.plurx.app.data.DisplayCaps? = null,
    ): PlaybackDecision {
        SharedItems.requireLocal(fileId)
        fileContext.localId(fileId)
        val measured = Caps.snapshot(getApplication<Application>())
        val snapshot = measured.copy(document = measured.document.copy(
            display = measured.document.display.withPeakFrom(retainedPeak).copy(
                presentation_target = presentationTarget.takeIf { Session.displayAwareAuto },
            ),
        ))
        // Request-local only. Omitting a parameter keeps the shared playback-
        // default policy and the response older clients get; the server never
        // writes a Playback setting from these.
        val request = mapOf("force" to decisionForce(quality)) +
            preplayQueryParams(tracks) + if (Session.displayAwareAuto && Session.displayAwareAutoProtocol == "route-v1")
                mapOf("audio_offset_ms" to audioOffsetMs.toString()) else emptyMap()
        val decision = try {
            api().decisionV2ForContext(
                fileContext,
                tv.plurx.app.data.decisionDocumentQuery(request, snapshot.diagnostics),
                DecisionCapsReq(snapshot.document),
                validLinkReceipt(linkReceipt),
            )
        } catch (error: HttpException) {
            if (!shouldFallBackToLegacyDecision(error.code(), snapshot.document)) throw error
            api().decisionForContext(fileContext, snapshot.legacyQuery + request)
        }
        return PlaybackDecision(decision, snapshot)
    }

    suspend fun annotations(itemId: Long): ItemAnnotations = api().annotations(SharedItems.requireLocal(itemId))

    suspend fun itemTags(itemId: Long): List<Tag> = api().itemTags(SharedItems.requireLocal(itemId)).tags

    suspend fun tagCatalog(): TagCatalog = api().tags()

    /** PUT the ticked editable ids; the answer is the title's tags as the reader now sees them. */
    suspend fun setItemTags(itemId: Long, tagIds: List<Long>): List<Tag> =
        api().setItemTags(SharedItems.requireLocal(itemId), TagIdsBody(tagIds)).tags

    /** Create a private tag; a 409 means the name exists, so return that tag instead. */
    suspend fun createPrivateTag(name: String): Tag = try {
        api().createTag(TagCreateBody(name.trim(), "private"))
    } catch (e: HttpException) {
        if (e.code() != 409) throw e
        api().tags().tags.firstOrNull { it.name.equals(name.trim(), ignoreCase = true) } ?: throw e
    }

    suspend fun rowItems(rowId: Long, offset: Int = 0, limit: Int = 60): Page =
        api().rowItems(rowId, offset, limit)

    /** Admin: ask Curator for an offloaded title back. Throws with the server's own sentence on a refusal. */
    suspend fun getItBack(itemId: Long): OffloadAnswer = offloadAnswerOrThrow(api().getItBack(SharedItems.requireLocal(itemId)))

    suspend fun offloadStatus(itemId: Long): OffloadAnswer = api().offloadStatus(SharedItems.requireLocal(itemId))

    /** Re-read the reader's lists after a toggle so Home matches on return. */
    suspend fun refreshLists() {
        val watchlist = catchingUnlessCancelled { api().list("watchlist").items }.getOrNull()
        val favorites = catchingUnlessCancelled { api().list("favorite").items }.getOrNull()
        _home.value = _home.value.copy(
            watchlist = watchlist ?: _home.value.watchlist,
            favorites = favorites ?: _home.value.favorites,
        )
    }

    /** Put an item on, or take it off, the reader's `watchlist` or `favorite` list. */
    suspend fun setListed(itemId: Long, list: String, listed: Boolean) {
        SharedItems.requireLocal(itemId)
        if (listed) api().addToList(itemId, list) else api().removeFromList(itemId, list)
    }

    /**
     * Ask the server to prepare this file's enhancements (a one-time title
     * scan request). 200 and 202 are both acceptance; the Picture row is then
     * re-asked rather than guessed.
     */
    internal suspend fun prepareEnhancements(fileId: Long): tv.plurx.app.ui.components.PrepareOutcome {
        val response = api().prepareEnhancements(SharedItems.requireLocal(fileId))
        return if (response.isSuccessful) tv.plurx.app.ui.components.PrepareOutcome(true, null)
        else tv.plurx.app.ui.components.PrepareOutcome(false, tv.plurx.app.ui.components.prepareRefusalMessage(
            runCatching { response.errorBody()?.string() }.getOrNull()))
    }

    /**
     * This device's Picture row, planned by the server from stored evidence
     * (nothing is probed by opening an item). Null for a file without video.
     */
    suspend fun picture(fileId: Long): Picture? =
        api().picture(SharedItems.requireLocal(fileId), DecisionCapsReq(Caps.snapshot(getApplication<Application>()).document)).picture

    suspend fun enhancementWork(jobId: String): tv.plurx.app.data.EnhancementWork = api().enhancementWork(jobId)

    suspend fun prioritizeEnhancementWork(jobId: String): Boolean = api().prioritizeClusterJob(jobId).isSuccessful

    suspend fun cancelEnhancementWork(jobId: String): Boolean = api().cancelClusterJob(jobId).isSuccessful

    suspend fun setWatched(itemId: Long, watched: Boolean): Int = if (watched) {
        api().markWatched(SharedItems.requireLocal(itemId)).updated
    } else {
        api().markUnwatched(SharedItems.requireLocal(itemId)).updated
    }

    /** Mark any title a page shows. A shared one keeps its history on this server, under its own reference. */
    internal suspend fun markWatched(item: Item, watched: Boolean) {
        val shared = item.shared
        if (shared == null) { setWatched(item.id, watched); return }
        require(item.capabilities.markWatched) { "Only a movie or an episode from another server can be marked." }
        sharedClient().setWatched(shared.reference, watched)
        _sharedWatchChanges.value++
    }

    private val _sharedWatchChanges = MutableStateFlow(0L)

    private var sharedStart: Pair<Long, Boolean>? = null

    /** Home's Resume or Start over on a title from another server: its page starts it on arrival. */
    internal fun startSharedOnArrival(itemId: Long, fromStart: Boolean) { sharedStart = itemId to fromStart }

    /** A page left before it could start the title: opening it later is only looking. */
    internal fun dropSharedStart(itemId: Long) { if (sharedStart?.first == itemId) sharedStart = null }

    /** The start waiting for [itemId], once: true is from the beginning, null is none. */
    internal fun takeSharedStart(itemId: Long): Boolean? =
        sharedStart?.takeIf { it.first == itemId }?.second?.also { sharedStart = null }

    /**
     * Moves each time this device has changed where the viewer is with a title
     * from another server: it was marked, or its player closed and stored its
     * last position. Whatever lists such titles reads them again when this is
     * not the number it last read under.
     */
    internal val sharedWatchChanges: StateFlow<Long> = _sharedWatchChanges

    /** A player of a shared title was left. Its page may be gone before the last position is stored, so this does not depend on it. */
    internal fun sharedTitleStopped(controller: tv.plurx.app.player.SharedPlayerController) {
        viewModelScope.launch { kotlinx.coroutines.withTimeoutOrNull(30_000) { controller.stop() }; _sharedWatchChanges.value++ }
    }

    // What Home and the Libraries page hold of other servers is read again in place.
    init {
        viewModelScope.launch {
            sharedWatchChanges.drop(1).collect {
                loadSharedContinue()
                loadHomeShared()
                if (_home.value.sharedShelves.isNotEmpty()) loadSharedShelves()
            }
        }
    }

    suspend fun nextEpisode(itemId: Long): PlaybackTarget? = libraryNext(itemId)?.next?.playback

    /**
     * What the Up next card offers after [itemId]: the library's next episode,
     * or one before it (or after its last) that the show's plan is still
     * fetching. Null at the end or for a non-episode.
     */
    suspend fun upNext(itemId: Long): UpNextTarget? {
        val found = libraryNext(itemId) ?: return null
        val status = found.after.showId?.let { show ->
            // With an episode to show, the card reads the plan itself: it
            // never waits. With none there is nothing else to draw, so this
            // one read is worth a short wait.
            if (found.next != null) bingeCached(show)
            else withTimeoutOrNull(UP_NEXT_PLAN_WAIT_MS) { bingeShow(show) }
        }
        return upNextPlace(status, bingeViewer, found.after, found.next)
    }

    /** The episode after [itemId] in its show, with its file when it has one; null for a non-episode. */
    suspend fun libraryNext(itemId: Long): UpNextLibrary? {
        val current = itemDetail(itemId)
        if (current.item.kind != "episode") return null
        val season = current.ancestors.lastOrNull() ?: return null
        val show = current.ancestors.dropLast(1).lastOrNull()

        val seasonDetail = itemDetail(season.id)
        val episodes = seasonDetail.children.filter { it.kind == "episode" }
        val index = episodes.indexOfFirst { it.id == itemId }
        var next = episodes.getOrNull(index + 1)

        if (next == null && show != null) {
            val showDetail = itemDetail(show.id)
            val seasons = showDetail.children.filter { it.kind == "season" }
            val seasonIndex = seasons.indexOfFirst { it.id == season.id }
            val nextSeason = seasons.getOrNull(seasonIndex + 1)
            if (nextSeason != null) {
                next = itemDetail(nextSeason.id).children.firstOrNull { it.kind == "episode" }
            }
        }

        val after = UpNextAfter(itemId, show?.id, current.item.season_number ?: 0, current.item.episode_number ?: 0)
        val item = next ?: return UpNextLibrary(after, null)
        val detail = itemDetail(item.id)
        val file = detail.files.firstOrNull { it.available }
        return UpNextLibrary(after, UpNextTarget(detail.item, show?.id, file?.let { PlaybackTarget(detail.item.id, it.id) }, after))
    }

    /**
     * The library's answer for the card's episode, read again: its file may
     * have landed since. One only the plan knows is looked for from the
     * episode just watched, since its item is new when it lands; null while
     * the library still ends there.
     */
    suspend fun upNextLibrary(target: UpNextTarget): UpNextTarget? {
        if (target.missing) return target.after?.let { libraryNext(it.itemId) }?.next
        val detail = itemDetail(target.episode.id)
        val file = detail.files.firstOrNull { it.available }
        return target.copy(episode = detail.item, playback = file?.let { PlaybackTarget(detail.item.id, it.id) })
    }

    // ---- binge plans (PIPELINE-CONTRACT-BINGE.md, "Screens") ----------------
    //
    // Thin calls; every decision is in data/Binge.kt. A read never throws to
    // a screen: a failure keeps the last answer (null when there is none), and
    // 404 or 409 `no_external_ids` is an answer with `supported = false`, so
    // nothing here ever holds up a page or playback. A write throws the
    // refusal it got, as a `RefusalException` when the server explained it.

    //
    // Binge answers belong to one person on one server: every cache lives in
    // a [BingeCaches] keyed by both, so a read made for one account can never
    // be shown to the next (an answer arriving after the switch is dropped),
    // and [bingeRetire] empties it on every sign-out and sign-in.
    //
    // Reads of one show are sequenced, and the overview's likewise: an answer
    // overtaken by a newer read of the same thing (a slow poll finishing after
    // a write's re-read) is neither cached nor drawn.

    private class BingeCaches(val owner: String) {
        val shows = java.util.concurrent.ConcurrentHashMap<Long, BingeStatus>()
        val showItems = java.util.concurrent.ConcurrentHashMap<Long, Item>()
        @Volatile var people: Pair<Long, List<BingePerson>>? = null
        val showReads = BingeReadOrder<Long>()
        val overviewReads = BingeReadOrder<Unit>()
    }

    @Volatile private var bingeCaches = BingeCaches("")

    private val bingeOwner: String get() = "${Session.origin}|${currentUserId ?: currentUser?.id}"

    /** The current person's caches; a new, empty set when the person changed. */
    private fun bingeCaches(): BingeCaches {
        val owner = bingeOwner
        val caches = bingeCaches
        if (caches.owner == owner) return caches
        return synchronized(this) {
            bingeCaches.takeIf { it.owner == owner } ?: BingeCaches(owner).also { bingeCaches = it }
        }
    }

    /** Forget every binge answer: sign-out, sign-in and account switch. */
    internal fun bingeRetire() {
        bingeCaches = BingeCaches("")
        _home.value = _home.value.copy(binging = null)
    }

    /** The viewer the binge model derives roles for. */
    internal val bingeViewer: BingeViewer
        get() = BingeViewer(currentUserId ?: currentUser?.id, currentUser?.is_admin == true)

    /** The last answer for a show, or null. */
    internal fun bingeCached(showId: Long): BingeStatus? = bingeCaches().shows[showId]

    /**
     * The show's binge read. Null when there is nothing to draw: the read
     * failed with no earlier answer, it was overtaken by a newer read of the
     * same show, or the person changed while it was in flight.
     */
    internal suspend fun bingeShow(showId: Long): BingeStatus? {
        SharedItems.requireLocal(showId)
        val caches = bingeCaches()
        val seq = caches.showReads.issue(showId)
        val answer = try {
            api().bingeShow(showId)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (e: Exception) {
            if (bingeQuietRefusal(e)) BingeStatus(supported = false, reason = "no_show")
            else return caches.shows[showId].takeIf { caches === bingeCaches() && !caches.showReads.overtaken(showId, seq) }
        }
        return bingeApplyShow(caches, showId, seq, answer)
    }

    /** Cache [answer] unless a newer read of the show already landed or the person changed. */
    private fun bingeApplyShow(caches: BingeCaches, showId: Long, seq: Long, answer: BingeStatus): BingeStatus? = synchronized(caches) {
        if (caches !== bingeCaches || caches.owner != bingeOwner) return null
        if (!caches.showReads.land(showId, seq)) return null
        caches.shows[showId] = answer
        answer
    }

    /** Who the caller may invite, read at most every five minutes; the last list (or none) when it fails. */
    internal suspend fun bingePeople(): List<BingePerson> {
        val caches = bingeCaches()
        val now = System.currentTimeMillis()
        caches.people?.takeIf { now - it.first < 300_000L }?.let { return it.second }
        val people = catchingUnlessCancelled { api().bingePeople() }.getOrNull()
            ?.takeIf { it.supported }?.people ?: return caches.people?.second.orEmpty()
        if (caches !== bingeCaches) return emptyList()
        caches.people = now to people
        return people
    }

    private suspend fun <T> bingeWrite(block: suspend () -> T): T = try {
        block()
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (e: Exception) {
        throw bingeRefusal(e)
    }

    internal suspend fun bingeStart(showId: Long, from: BingeFrom?, invite: List<Long>) =
        bingeWrite { api().bingeStart(SharedItems.requireLocal(showId), BingeStartBody(from, invite)) }
    internal suspend fun bingeJoin(showId: Long, from: BingeFrom?) = bingeWrite { api().bingeJoin(SharedItems.requireLocal(showId), BingeFromBody(from)) }
    internal suspend fun bingeLeave(showId: Long) = bingeWrite { api().bingeLeave(SharedItems.requireLocal(showId)) }
    internal suspend fun bingeEnd(showId: Long) = bingeWrite { api().bingeEnd(SharedItems.requireLocal(showId)) }
    internal suspend fun bingeSkip(episodeId: Long) = bingeWrite { api().bingeSkip(SharedItems.requireLocal(episodeId)) }
    internal suspend fun bingeUnskip(episodeId: Long) = bingeWrite { api().bingeUnskip(SharedItems.requireLocal(episodeId)) }
    internal suspend fun bingeAccept(invitationId: String, from: BingeFrom?) =
        bingeWrite { api().bingeAccept(invitationId, BingeFromBody(from)) }
    internal suspend fun bingeDecline(invitationId: String) = bingeWrite { api().bingeDecline(invitationId) }
    internal suspend fun bingeTakeBack(invitationId: String) = bingeWrite {
        val answer = api().bingeTakeBack(invitationId)
        if (!answer.isSuccessful) throw HttpException(answer)
    }

    /**
     * Re-read the Binging rail into [home]. A failure keeps what is drawn; a
     * `supported = false` answer, or no plan and no invitation, draws none.
     * A show's title and poster are read once per app run, not every poll.
     */
    internal suspend fun refreshBinging() {
        val caches = bingeCaches()
        val seq = caches.overviewReads.issue(Unit)
        val overview = try {
            api().bingeOverview()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            return
        }
        val cards = bingeRailCards(overview)
        // Draw only the newest overview, and only for the person it was read for.
        fun current() = caches === bingeCaches && caches.owner == bingeOwner && caches.overviewReads.land(Unit, seq)
        if (cards.isEmpty()) {
            synchronized(caches) {
                if (!current()) return
                _home.value = _home.value.copy(binging = null)
            }
            return
        }
        val shows = coroutineScope {
            cards.map { it.show }.distinct().take(24).map { id ->
                async {
                    caches.showItems[id]?.let { return@async id to it }
                    val item = catchingUnlessCancelled { itemDetail(id).item }.getOrNull() ?: return@async null
                    caches.showItems[id] = item
                    id to item
                }
            }.awaitAll().filterNotNull().toMap()
        }
        val people = if (overview.local.invitations.isNotEmpty()) bingePeople() else emptyList()
        val drawn = cards.filter { it.show in shows }
        synchronized(caches) {
            if (!current()) return
            _home.value = _home.value.copy(binging = if (drawn.isEmpty()) null else BingeHome(overview, drawn, shows, people))
        }
    }

    suspend fun seriesPlayback(detail: ItemDetail): EpisodePlaybackTarget? = when (detail.item.kind) {
        "season" -> playableEpisode(orderedEpisodeCandidates(detail.children))
        "show" -> {
            // Another server does not say how much of a season is watched. Its episodes do.
            val read = if (detail.item.shared != null) sharedSeasons(detail.children) else emptyMap()
            val children = detail.children.map { season -> read[season.id]?.let { season.copy(rollup = watchedOf(it)) } ?: season }
            val seasons = orderedSeasonCandidates(children)
            if (seasons.isEmpty()) {
                playableEpisode(directShowEpisodeCandidates(children))
            } else {
                var target: EpisodePlaybackTarget? = null
                for (season in seasons) {
                    target = playableEpisode(orderedEpisodeCandidates(read[season.id] ?: itemDetail(season.id).children))
                    if (target != null) break
                }
                target
            }
        }
        else -> null
    }

    suspend fun episodePlayback(episode: Item): EpisodePlaybackTarget? = playableEpisode(listOf(episode))

    /** Home delegates to the same series/file/resume selectors as the detail screen. */
    /** [startOver] plays from the beginning whatever the watch position is. */
    internal suspend fun homePlayback(itemId: Long, startOver: Boolean = false): PlaybackTarget? {
        val detail = itemDetail(itemId)
        seriesPlayback(detail)?.let { return it.playback }
        val item = detail.item
        if (!item.isPlayable) return null
        val position = if (startOver) 0L else item.watch?.position_ms ?: 0L
        val file = playbackFile(item, detail.files, position) ?: return null
        val start = resumableStartMs(position, file.duration_ms ?: item.runtime_ms)
        return PlaybackTarget(item.id, file.id, if (item.isAudiobook) audiobookLocalPosition(start, file.part_offset_ms) else start)
    }

    private suspend fun playableEpisode(episodes: List<Item>): EpisodePlaybackTarget? {
        for (episode in episodes) {
            val detail = if (episode.shared != null) sharedEpisode(episode.id) else itemDetail(episode.id)
            val file = detail.files.firstOrNull { it.available } ?: continue
            val positionMs = detail.item.watch?.position_ms ?: episode.watch?.position_ms ?: 0L
            val durationMs = file.duration_ms ?: detail.item.runtime_ms ?: episode.runtime_ms
            return EpisodePlaybackTarget(
                episode = detail.item,
                playback = PlaybackTarget(
                    itemId = detail.item.id,
                    fileId = file.id,
                    startMs = resumableStartMs(positionMs, durationMs),
                ),
            )
        }
        return null
    }

    private fun validLinkReceipt(receipt: String?): String? = receipt?.takeIf {
        Regex("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").matches(it)
    }

    /** A Shared Start from fresh B details. A null [fileId] takes the first
     * launchable file of those details (the next episode); either way the
     * context, decision and playback id are new, never inherited. */
    internal suspend fun prepareSharedPlayback(reference: SharedPlaybackReference, fileId: String?,
        fromStart: Boolean = false, audio: Int? = null, subtitle: Int? = null, permitted: () -> Boolean = { true }): SharedPlaybackPlan {
        check(permitted())
        val catalogue = SharedLibraryClient.create()
        val detail = catalogue.detail(reference); catalogue.requireCurrent(); check(permitted())
        val chosen = fileId ?: detail.files.firstOrNull { it.file_base != null }?.file_id
        require(detail.delivery_status == "available" && chosen != null && detail.files.any { it.file_id == chosen && it.file_base != null }) { "Playback is unavailable for this Shared title." }
        val fileId: String = chosen
        val context = PlaybackFileContext.authenticatedDetail(reference, fileId)
        require(context.lifecycleGeneration == detail.lifecycle_generation)
        val selection = tv.plurx.app.data.SharedSelection(_preferences.value.playbackQuality, audio, subtitle)
        check(permitted())
        val result = SharedDecisionClient.create().decision(context, getApplication<Application>(), selection.decisionQuery())
        check(permitted())
        val position = detail.watch?.takeUnless { fromStart }?.let { if (it.watched) 0 else it.position_ms } ?: 0
        val subject = SharedPlaybackSubject(context, detail.item.title, position, detail.watch?.sequence ?: 0)
        // Direct play when the Source's decision says these caps take the file
        // as it is; Copy or encoded HLS otherwise.
        return tv.plurx.app.data.sharedPlaybackPlan(subject, result, selection, java.util.UUID.randomUUID().toString(),
            java.util.UUID.randomUUID().toString(), allowDirect = true)
    }

    /**
     * Shared next episode: Source order resolved through B's viewer routes, then
     * a fresh authorized Start of it. Null when the series has no next episode.
     */
    internal suspend fun prepareNextSharedEpisode(current: SharedPlaybackReference, permitted: () -> Boolean = { true }): Pair<SharedPlaybackReference, SharedPlaybackPlan>? {
        val catalogue = SharedLibraryClient.create()
        check(permitted())
        val next = catalogue.nextEpisode(current) ?: return null
        check(permitted())
        catalogue.requireCurrent()
        return next to prepareSharedPlayback(next, null, permitted = permitted)
    }

    suspend fun createHlsSession(fileId: Long, body: CreateSessionReq, fileContext: PlaybackFileContext = PlaybackFileContext.local(fileId), linkReceipt: String? = null): HlsStart {
        SharedItems.requireLocal(fileId)
        fileContext.localId(fileId)
        requireNotNull(body.caps) {
            "Playback session is missing its decision capabilities."
        }
        val started = try {
            api().createHlsSessionForContext(fileContext, body, validLinkReceipt(linkReceipt))
        } catch (error: HttpException) {
            // The surface adapter (PLAYBACK-SURFACE-CONTRACT.md §3.5): a
            // refusal the server explained reaches the presenter as its own
            // {code, message, film_position_ms} instead of a bare status, so a
            // 503 "still building" stops reading as fatal. A bodiless or
            // unparseable answer keeps HttpException, which is what every
            // existing status matcher on this path matches.
            throw parseRefusal(error.code(), error.response()?.errorBody()?.string()) ?: error
        }
        return acceptHlsSessionPresentation(started)
    }

    suspend fun hlsSessionStatus(sessionId: String) = api().hlsSessionStatus(sessionId)

    suspend fun progressiveStreamStatus(streamId: String) = api().progressiveStreamStatus(streamId)

    /** Throws on failure; the caller decides how small the notice is. */
    suspend fun retainHlsOutputOff(sessionId: String) {
        api().retainHlsOutput(sessionId, RetainOutputReq(retain_output = false))
    }

    /**
     * Fire-and-forget session release, on [viewModelScope] for the same reason
     * as [postProgress]: teardown can't await, and the scope outlives the
     * screen. Best-effort — the route is idempotent, and the stream is over
     * either way.
     */
    fun endHlsSession(sessionId: String) {
        viewModelScope.launch {
            try {
                api().endHlsSession(sessionId)
            } catch (_: Exception) {
                // The reaper remains the backstop.
            }
        }
    }

    /** Diagnostic delivery survives player-screen dismissal, like final progress. */
    internal fun postPlaybackDiagnostic(event: PlaybackClientLog) {
        postPlaybackClientLog(viewModelScope, event)
    }

    suspend fun reportProgress(itemId: Long, positionMs: Long, durationMs: Long?, method: String? = null) {
        try {
            api().progress(SharedItems.requireLocal(itemId), ProgressReq(positionMs, durationMs, deliveryMethod = normalizedPlaybackMethod(method)))
        } catch (_: Exception) {
            // A shared title's id ends here too: its player reports by reference.
            // Progress is best-effort; a dropped beat shouldn't surface an error.
        }
    }

    /**
     * Fire-and-forget progress post for teardown (the player leaving composition
     * can't await a suspend call). Runs on [viewModelScope], which outlives the
     * screen, so the final position — and the server-side Trakt scrobble it
     * drives — still lands.
     */
    fun postProgress(itemId: Long, positionMs: Long, durationMs: Long?, method: String? = null) {
        viewModelScope.launch { reportProgress(itemId, positionMs, durationMs, method) }
    }

    /** [title] is what the picker called this server, for one that reports no chosen name. */
    private suspend fun connectToOrigin(
        normalized: String,
        expecting: String? = null,
        pinLabel: String? = null,
        title: String? = null,
    ) {
        signIns.advance()
        invalidateLibraryPager()
        // In memory and on disk, the token travels with the origin: this
        // server has not authenticated us yet, so nothing may be sent as if
        // it had.
        Session.token = null
        Session.configureCluster(null)
        currentUser = null
        Session.origin = normalized
        val candidate = Net.api(normalized)
        val info = candidate.server()
        if (expecting != null && !sameCluster(expecting, info.instance_id)) throw IOException("Another server answered")
        origin = normalized
        api = candidate
        adoptServerFacts(info)
        serverName = serverName ?: title
        serverHostname = null
        if (identityOrigin.isEmpty() || !sameCluster(serverInstanceId, info.instance_id)) identityOrigin = normalized
        serverInstanceId = info.instance_id
        // Only a server that presents its nodes can be pinned to one.
        val pin = pinLabel?.takeIf { info.present_nodes }?.let { ClusterNode(normalized, it) }
        Session.configureCluster(info.instance_id, identityOrigin)
        Session.configureNodeOrigins(heldFor(info.instance_id), normalized)
        Session.pin(pin)
        settings.saveOrigin(normalized, info.instance_id, info.present_nodes, pin)
        _phase.value = Phase.NeedLogin
    }

    private fun bindOrigin(value: String, token: String?) {
        invalidateLibraryPager()
        origin = value
        // Named before the token is there to be sent.
        Session.token = null
        Session.origin = value
        Session.configureCluster(serverInstanceId, identityOrigin)
        Session.token = token
        api = Net.api(value)
    }

    /** The saved pin and node list, once [bindOrigin] has named the cluster. */
    private fun installSavedCluster(saved: SettingsStore.Saved) {
        val nodes = saved.cluster.nodes
        Session.pin(saved.cluster.pinInForce)
        Session.configureNodeOrigins(nodes.map { it.url }, origin)
        if (saved.token != null) hold(saved.instanceId, listOf(origin) + nodes.map { it.url })
    }

    private fun heldFor(clusterId: String?): List<String> = heldOrigins[clusterId.orEmpty().lowercase()].orEmpty()

    private fun hold(clusterId: String?, origins: List<String>) {
        if (clusterId.isNullOrEmpty()) return
        heldOrigins[clusterId.lowercase()] = origins.mapNotNull { Session.canonicalOrigin(it) }.distinct()
            .take(ClusterNode.MAXIMUM_COUNT + 1)
    }

    private fun adoptServerFacts(info: Server) {
        serverName = chosenServerName(info.name)
        Session.displayModeMatch = info.display_mode_match
        Session.displayAwareAuto = info.playback_display_aware_auto
        Session.autoAbr = info.playback_auto_abr
        Session.displayAwareAutoProtocol = info.display_aware_auto_protocol
        Session.decoderCompactionContract = info.decoder_compaction_contract
        Session.capabilityFeatures = info.capability_features
    }

    /** Another verified node took over this session ([Session.moveOrigin]). */
    private fun followOrigin() {
        val current = Session.origin
        // Leaving the server forgets its id, and any move still on its way here.
        if (serverInstanceId.isNullOrEmpty() || current.isEmpty() || current == origin) return
        origin = current
        api = Net.api(current)
        viewModelScope.launch {
            settings.recordWorkingOrigin(current)
            if (_phase.value == Phase.Ready) backfillServerIdentity()
        }
    }

    /** Whether the chosen address or a node on the cluster's list answers,
     *  moving to it. A server that named no id is used as it is. */
    private suspend fun reachChosenCluster(): Boolean {
        if (Session.clusterId() == null) return true
        val reached = withContext(Dispatchers.IO) { ClusterFailover.reach() }
        followOrigin()
        return reached
    }

    /**
     * Find the saved cluster again after its addresses moved, and move the
     * session to the first service that proves to be it. A pinned server has
     * one address, so there is nothing to look for. Not for a login: see
     * [ClusterFailover.reach].
     *
     * `availableServers()` starts NSD to do it. Whoever starts multicast
     * discovery owns stopping it, and this path is not the connect screen — no
     * one else was ever going to — so a successful recovery used to leave the
     * browser resolving for the rest of the process's life. The `finally` is
     * the whole point of the function's shape.
     */
    private suspend fun rediscoverSavedServer(): Boolean {
        if (Session.pinnedNode() != null) return false
        try {
            val expected = serverInstanceId
            for (candidate in DiscoveredCluster.recoveryOrder(serverBrowser.availableServers(expected), expected)) {
                val address = catchingUnlessCancelled { serverBrowser.resolve(candidate) }.getOrNull()
                    ?: continue
                if (expected.isNullOrEmpty()) {
                    // Saved before servers had an id: its host name says which.
                    val id = probe(address)?.instance_id ?: continue
                    if (!matchesSavedServer(id, null, origin)) continue
                    serverInstanceId = id
                    Session.configureCluster(id, identityOrigin)
                }
                if (withContext(Dispatchers.IO) { ClusterFailover.adopt(address) }) {
                    followOrigin()
                    return true
                }
            }
            return false
        } finally {
            serverBrowser.stop()
        }
    }

    private suspend fun backfillServerIdentity() {
        val expectedOrigin = origin
        refreshAuthenticatedServerInfo(
            authorization = Session::playbackAuthorization,
            fetch = { api().server() },
            apply = { info ->
                val known = serverInstanceId
                // An address that now names another server says nothing about
                // this one.
                if (!known.isNullOrEmpty() && !sameCluster(known, info.instance_id)) return@refreshAuthenticatedServerInfo
                val node = catchingUnlessCancelled { api().serverNode() }.getOrNull()
                if (known != info.instance_id) invalidateLibraryPager()
                serverInstanceId = info.instance_id
                adoptServerFacts(info)
                serverName = chosenServerName(node?.display_name) ?: serverName
                serverHostname = node?.hostname
                Session.configureCluster(info.instance_id, identityOrigin)
                settings.saveServerIdentity(expectedOrigin, info.instance_id, expectedOrigin = expectedOrigin)
                // The server's switch decides whether a stored pin is in force.
                val pin = settings.savePresentNodes(info.present_nodes)
                // One that moves the session is asked who it is first.
                if (pin != null && pin != Session.pinnedNode()) withContext(Dispatchers.IO) { ClusterFailover.prove(pin.url) }
                if (Session.token == null) return@refreshAuthenticatedServerInfo
                Session.pin(pin)
                followOrigin()
                refreshClusterIngress()
            },
        )
    }

    /**
     * Ask the server which nodes may serve this session, and remember them for
     * a launch when this one is down.
     *
     * Signed-in only, and deliberately not part of `/server`: that endpoint is
     * how an unknown candidate is identified before anyone has decided to
     * trust it, so it is probed without a credential and must not carry the
     * cluster's addresses. The request carries the token, so it can only have
     * gone to an origin that satisfies the trust rule. A single-node server
     * answers with an empty list and everything below simply never fires; a
     * failure leaves the last list in place.
     */
    private suspend fun refreshClusterIngress() {
        val captured = Session.playbackAuthorization()
        val ingress = catchingUnlessCancelled { api().clusterIngress() }.getOrNull() ?: return
        if (captured.token == null || Session.playbackAuthorization() != captured) return
        followOrigin()
        val members = ingress.members
        serverInstanceId?.lowercase()?.let { knownNodes[it] = members }
        hold(serverInstanceId, listOf(origin) + members.map { it.url })
        Session.configureNodeOrigins(members.map { it.url }, origin)
        settings.saveClusterNodes(members)
        // The answering node comes first, so this names the pinned one.
        val pin = Session.pinnedNode()
        val label = members.firstOrNull()?.label
        if (pin != null && label != null && label != pin.label) {
            Session.pin(pin.copy(label = label))
            settings.relabelPin(label)
        }
    }
}

/** `vod` is presentation telemetry, not a compatibility gate. */
internal fun acceptHlsSessionPresentation(started: HlsStart): HlsStart = started

/**
 * The longest a launch looks for the saved cluster behind Home, which is
 * already on screen: its last node, the saved list, then this network.
 */
private const val LAUNCH_VALIDATION_TIMEOUT_MS = 60_000L

/** Long enough that stepping in and out of titles is one load, short enough to go unnoticed after a player. */
internal const val HOME_REFRESH_MS = 5_000L

/** Apply a capability response only to the authenticated profile that fetched it. */
internal suspend fun refreshAuthenticatedServerInfo(
    authorization: () -> Session.PlaybackAuthorization,
    fetch: suspend () -> Server,
    apply: suspend (Server) -> Unit,
): Boolean {
    val owner = authorization()
    if (owner.token == null) return false
    val info = catchingUnlessCancelled { fetch() }.getOrNull() ?: return false
    if (authorization() != owner) return false
    apply(info)
    return true
}

internal sealed interface SavedSessionValidation<out T> {
    data class Authenticated<T>(val user: T) : SavedSessionValidation<T>
    data object InvalidToken : SavedSessionValidation<Nothing>
    /** The server signed this device out for sitting unused past its idle
     *  window (`session_expired`); [message] is its sentence for the login
     *  screen. */
    data class Expired(val message: String) : SavedSessionValidation<Nothing>
    data object ServerUnavailable : SavedSessionValidation<Nothing>
}

/**
 * `runCatching`, minus the bug.
 *
 * `runCatching` catches `Throwable`, and inside a coroutine that includes the
 * `CancellationException` the machinery throws to unwind a cancelled job — so
 * a screen that has already left composition keeps running, "recovers" from
 * its own cancellation, and writes state nobody is watching. Cancellation is
 * not a failure to handle; it is the caller saying stop.
 */
internal inline fun <T> catchingUnlessCancelled(block: () -> T): Result<T> = try {
    Result.success(block())
} catch (cancelled: CancellationException) {
    throw cancelled
} catch (error: Throwable) {
    Result.failure(error)
}

/**
 * Validate a persisted login without confusing a waking network with an
 * expired token. Only an explicit authentication response may discard the
 * session; transport and server failures get a few brief retries.
 */
internal suspend fun <T> validateSavedSession(
    attempts: Int = 4,
    waitBeforeRetry: suspend (Long) -> Unit = { delay(it) },
    request: suspend () -> T,
): SavedSessionValidation<T> {
    require(attempts > 0)
    var retryDelayMs = 500L
    repeat(attempts) { attempt ->
        try {
            return SavedSessionValidation.Authenticated(request())
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: HttpException) {
            if (error.code() == 401 || error.code() == 403) {
                return sessionExpiry(error) ?: SavedSessionValidation.InvalidToken
            }
        } catch (_: Exception) {
            // Connection, timeout, and decoding failures do not invalidate a token.
        }

        if (attempt == attempts - 1) return SavedSessionValidation.ServerUnavailable
        waitBeforeRetry(retryDelayMs)
        retryDelayMs *= 2
    }
    return SavedSessionValidation.ServerUnavailable
}

/** The server's stable code for a sign-in that sat unused past its idle window. */
internal const val SESSION_EXPIRED_CODE = "session_expired"

/**
 * A 401 that explains itself as an idle expiry, or `null` for every other
 * refusal (which stays an ordinary [SavedSessionValidation.InvalidToken]).
 * Reading the body can fail; that is an ordinary sign-out too.
 */
internal fun sessionExpiry(error: HttpException): SavedSessionValidation.Expired? {
    if (error.code() != 401) return null
    val body = runCatching { error.response()?.errorBody()?.string() }.getOrNull()
    val refusal = parseRefusal(error.code(), body) ?: return null
    return if (refusal.code == SESSION_EXPIRED_CODE) {
        SavedSessionValidation.Expired(refusal.message)
    } else {
        null
    }
}

/** Normalize the manual server field to the same origin contract as Apple. */
internal fun applyOfflineNetworkChange(
    persistRecovery: () -> Unit,
    publishPreferences: () -> Unit,
) {
    persistRecovery()
    publishPreferences()
}

internal fun normalizeOrigin(raw: String): String {
    val trimmed = raw.trim().trimEnd('/')
    if (trimmed.isEmpty()) return trimmed

    val suppliedScheme = trimmed.startsWith("http://") || trimmed.startsWith("https://")
    val candidate = if (suppliedScheme) trimmed else "http://$trimmed"
    val uri = runCatching { URI(candidate) }.getOrNull() ?: return candidate
    if (uri.scheme != "http" || uri.port != -1 || uri.host == null) return candidate

    return URI(
        uri.scheme,
        uri.userInfo,
        uri.host,
        32400,
        uri.path,
        uri.query,
        uri.fragment,
    ).toString()
}

internal fun connectionOriginFromQr(payload: String): String? {
    var candidate = payload.trim()
    if (candidate.isEmpty()) return null
    // A sign-in code scanned on the connect screen still says where the server is.
    DeviceSignInLink.parse(candidate)?.let { return it.origin }

    val code = runCatching { URI(candidate) }.getOrNull()
    if (code?.scheme.equals("plurx", ignoreCase = true)) {
        if (!code?.host.equals("connect", ignoreCase = true)) return null
        val query = code?.rawQuery.orEmpty().split('&').mapNotNull { part ->
            val pieces = part.split('=', limit = 2)
            if (pieces.size != 2) null
            else java.net.URLDecoder.decode(pieces[0], Charsets.UTF_8.name()) to
                java.net.URLDecoder.decode(pieces[1], Charsets.UTF_8.name())
        }.toMap()
        candidate = query.entries.firstOrNull {
            it.key.lowercase() in setOf("origin", "server", "address")
        }?.value ?: return null
    }

    val normalized = normalizeOrigin(candidate)
    val origin = runCatching { URI(normalized) }.getOrNull() ?: return null
    if (origin.scheme !in setOf("http", "https") ||
        origin.host.isNullOrBlank() ||
        origin.userInfo != null ||
        origin.path.orEmpty().isNotEmpty()
    ) return null
    return normalized
}

internal fun matchesSavedServer(
    candidateInstanceId: String?,
    expectedInstanceId: String?,
    savedOrigin: String,
): Boolean {
    val candidate = candidateInstanceId?.lowercase()?.takeIf { it.isNotEmpty() } ?: return false
    val expected = expectedInstanceId?.lowercase()?.takeIf { it.isNotEmpty() }
    if (expected != null) return candidate == expected

    val host = runCatching { URI(savedOrigin).host?.lowercase() }.getOrNull() ?: return false
    if (!host.startsWith("plurx-") || !host.endsWith(".local")) return false
    val savedPrefix = host.removePrefix("plurx-").removeSuffix(".local")
    val candidatePrefix = candidate.filter(Char::isLetterOrDigit).take(12)
    return savedPrefix.isNotEmpty() && savedPrefix == candidatePrefix
}
