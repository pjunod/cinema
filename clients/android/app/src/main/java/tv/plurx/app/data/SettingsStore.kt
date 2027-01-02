package tv.plurx.app.data

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.MutablePreferences
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.longPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.withContext
import kotlinx.serialization.encodeToString

private val Context.dataStore: DataStore<Preferences> by preferencesDataStore(name = "plurx")

/** Where edits run, one at a time and in the order they were asked for. */
private val settingsEdits = Dispatchers.Default.limitedParallelism(1)

/** How many searches a profile keeps. */
private const val RECENT_SEARCHES = 8
private const val RECENT_SEARCHES_KEY = "recent_searches:"

/** Whose recent searches they are; null until both the server and the viewer are known, when there is nobody to keep them for. */
internal fun searchProfile(instance: String?, viewer: Long?): String? = if (instance == null || viewer == null) null else "$instance:$viewer"

/**
 * Small persisted state: the last server + token (so the app reconnects
 * silently on launch) and the default audio/subtitle languages. The languages
 * mirror the server's Settings → Playback defaults and feed ExoPlayer's track
 * selector so the right embedded track is chosen on direct play — English out
 * of the box.
 */
class SettingsStore(private val context: Context) {

    data class Saved(
        val origin: String = "",
        val instanceId: String? = null,
        val token: String? = null,
        val username: String? = null,
        val userId: Long? = null,
        val audioLang: String = "eng",
        val subLang: String = "eng",
        val preferences: ViewerPreferences = ViewerPreferences(),
        val cluster: SavedCluster = SavedCluster(),
    ) {
        /** The address first signed in to, which keys per-account storage. It
         *  stays when another node of the same cluster becomes [origin]. */
        val identityOrigin: String get() = cluster.identityOrigin ?: origin
    }

    private object Keys {
        val ORIGIN = stringPreferencesKey("origin")
        val INSTANCE_ID = stringPreferencesKey("instance_id")
        val TOKEN = stringPreferencesKey("token")
        val USERNAME = stringPreferencesKey("username")
        val USER_ID = longPreferencesKey("user_id")
        val AUDIO_LANG = stringPreferencesKey("audio_lang")
        val SUB_LANG = stringPreferencesKey("sub_lang")
        val VIEWER_LAYOUT = stringPreferencesKey("viewer_layout")
        val THEME = stringPreferencesKey("theme")
        val APPEARANCE = stringPreferencesKey("appearance")
        val LIBRARY_PRESENTATION = stringPreferencesKey("library_presentation")
        val LIBRARY_PRESENCE = stringPreferencesKey("library_presence")
        val POSTER_SIZE = stringPreferencesKey("poster_size")
        val PLAYBACK_QUALITY = stringPreferencesKey("playback_quality")
        val HDR_DISPLAY_PEAK = stringPreferencesKey("hdr_display_peak")
        val SUBTITLE_READINESS = stringPreferencesKey("subtitle_readiness")
        val PGS_HDR_COLORS = booleanPreferencesKey("pgs_hdr_colors")
        val AUTO_SKIP = booleanPreferencesKey("auto_skip")
        val AUTOPLAY_NEXT = booleanPreferencesKey("autoplay_next")
        val PLAYBACK_INFO_MODE = stringPreferencesKey("playback_info_mode")
        val PLAYER_COMPANION = booleanPreferencesKey("player_companion")
        val PLAYER_TOUCHPAD = booleanPreferencesKey("player_touchpad")
        val OFFLINE_QUALITY = stringPreferencesKey("offline_quality")
        val OFFLINE_NETWORK = stringPreferencesKey("offline_network")
        /**
         * Live TV's browse view. Deliberately not part of ViewerPreferences:
         * that record is written as one transaction by the settings screen,
         * and a switch tapped on the Live TV screen has no business rewriting
         * eleven unrelated preferences to record itself.
         */
        val LIVE_TV_VIEW = stringPreferencesKey("live_tv_view")
        val LIVE_TV_LAYOUT = stringPreferencesKey("live_tv_layout")
        val LIVE_TV_MOBILE_GUIDE = stringPreferencesKey("live_tv_mobile_guide")
        val LIVE_TV_GUIDE_EXPANDED = booleanPreferencesKey("live_tv_guide_expanded")
        val PREPARED_REPLACEMENT = booleanPreferencesKey("prepared_replacement")
        val CLOSE_BEHAVIOUR = stringPreferencesKey("close_behaviour")
        val TABLET_NAVIGATION = stringPreferencesKey("tablet_navigation")
        val BEDSIDE_ON_TENT = booleanPreferencesKey("bedside_on_tent")
        val NEARBY_SIGN_IN = booleanPreferencesKey("nearby_sign_in")
        val NEARBY_SIGN_IN_MUTED_UNTIL = longPreferencesKey("nearby_sign_in_muted_until")
        val SETUP_CHECK_RESULTS = stringPreferencesKey("setup_check_results")
    }

    /** DataStore runs an edit on its caller's dispatcher, and every later edit in
     *  the process waits for it. A caller whose dispatcher has stopped would hold
     *  them all, so none runs on the caller's. */
    private suspend fun edit(change: suspend (MutablePreferences) -> Unit): Preferences =
        withContext(settingsEdits) { context.dataStore.edit(change) }

    val flow: Flow<Saved> = context.dataStore.data.map { p ->
        Saved(
            origin = p[Keys.ORIGIN] ?: "",
            instanceId = p[Keys.INSTANCE_ID],
            token = p[Keys.TOKEN],
            username = p[Keys.USERNAME],
            userId = p[Keys.USER_ID],
            audioLang = p[Keys.AUDIO_LANG] ?: "eng",
            subLang = p[Keys.SUB_LANG] ?: "eng",
            cluster = SavedCluster.read(p),
            preferences = ViewerPreferences(
                theme = ThemeId.fromStorage(p[Keys.THEME]),
                layout = ViewerLayout.fromStorage(p[Keys.VIEWER_LAYOUT]),
                appearance = Appearance.fromStorage(p[Keys.APPEARANCE]),
                posterSize = PosterSize.fromStorage(p[Keys.POSTER_SIZE]),
                libraryPresentation = LibraryPresentation.fromStorage(p[Keys.LIBRARY_PRESENTATION]),
                libraryPresence = LibraryPresence.fromStorage(p[Keys.LIBRARY_PRESENCE]),
                playbackQuality = PlaybackQuality.fromStorage(p[Keys.PLAYBACK_QUALITY]),
                hdrDisplayPeak = HdrDisplayPeak.fromStorage(p[Keys.HDR_DISPLAY_PEAK]),
                subtitleReadiness = SubtitleReadiness.fromStorage(p[Keys.SUBTITLE_READINESS]),
                pgsHdrColors = p[Keys.PGS_HDR_COLORS] ?: false,
                autoSkip = p[Keys.AUTO_SKIP] ?: false,
                autoplayNext = p[Keys.AUTOPLAY_NEXT] ?: true,
                playbackInfoMode = p[Keys.PLAYBACK_INFO_MODE] ?: "standard",
                playerCompanion = p[Keys.PLAYER_COMPANION] ?: true,
                playerTouchpad = p[Keys.PLAYER_TOUCHPAD] ?: false,
                offlineQuality = OfflineQuality.fromStorage(p[Keys.OFFLINE_QUALITY]),
                offlineNetwork = OfflineNetwork.fromStorage(p[Keys.OFFLINE_NETWORK]),
                preparedReplacement = p[Keys.PREPARED_REPLACEMENT] ?: true,
                closeBehaviour = CloseBehaviour.fromStorage(p[Keys.CLOSE_BEHAVIOUR]),
                tabletNavigation = TabletNavigation.fromStorage(p[Keys.TABLET_NAVIGATION]),
                bedsideOnTent = p[Keys.BEDSIDE_ON_TENT] ?: false,
                nearbySignIn = p[Keys.NEARBY_SIGN_IN] ?: true,
            ),
        )
    }

    /**
     * Point the app at a server the *user* chose. The only writer of a new
     * origin, and therefore the one owner of the pairing invariant: a token
     * belongs to the origin that issued it, so a different origin drops it in
     * the same write. Without that, killing the app between connecting to B
     * and logging in sends server A's bearer to server B in clear text — and
     * A's still-valid session dies when B answers 401.
     *
     * Another node of the same cluster keeps the node list and the identity
     * origin. Any other server starts without them. Choosing a server also
     * chooses its pin, so [pinned] replaces the stored one either way.
     */
    suspend fun saveOrigin(origin: String, instanceId: String?, presentNodes: Boolean = false, pinned: ClusterNode? = null) {
        edit { p ->
            SavedCluster.point(p, sameCluster = sameCluster(p[Keys.INSTANCE_ID], instanceId), origin = origin,
                previousOrigin = p[Keys.ORIGIN])
            SavedCluster.present(p, presentNodes, pinned)
            val sameOrigin = p[Keys.ORIGIN] == origin
            val kept = credentialsForNewOrigin(
                stored = StoredCredentials(p[Keys.ORIGIN], p[Keys.TOKEN], p[Keys.USERNAME]),
                origin = origin,
            )
            p[Keys.ORIGIN] = origin
            if (instanceId == null) p.remove(Keys.INSTANCE_ID) else p[Keys.INSTANCE_ID] = instanceId
            kept.token?.let { p[Keys.TOKEN] = it } ?: p.remove(Keys.TOKEN)
            kept.username?.let { p[Keys.USERNAME] = it } ?: p.remove(Keys.USERNAME)
            if (!sameOrigin) p.remove(Keys.USER_ID)
        }
    }

    /**
     * Record where a *known* server now lives — Bonjour recovery found the
     * same instance on a new address. The token still belongs to it, so this
     * deliberately keeps it; that is the whole difference from [saveOrigin].
     */
    suspend fun saveServerIdentity(origin: String, instanceId: String?, expectedOrigin: String? = null) {
        edit { p ->
            if (expectedOrigin != null && p[Keys.ORIGIN] != expectedOrigin) return@edit
            SavedCluster.moved(p, p[Keys.ORIGIN])
            p[Keys.ORIGIN] = origin
            if (instanceId == null) p.remove(Keys.INSTANCE_ID) else p[Keys.INSTANCE_ID] = instanceId
        }
    }

    /** The session moved to another verified node of the same cluster. */
    suspend fun recordWorkingOrigin(origin: String) {
        edit { p ->
            SavedCluster.moved(p, p[Keys.ORIGIN])
            p[Keys.ORIGIN] = origin
        }
    }

    /** The nodes the cluster last listed, for a launch when `origin` is down. */
    suspend fun saveClusterNodes(nodes: List<ClusterNode>) {
        edit { SavedCluster.nodes(it, nodes) }
    }

    /** What the server says about `present_nodes`. A stored pin is kept either
     *  way; the one returned is in force. */
    suspend fun savePresentNodes(presentNodes: Boolean): ClusterNode? =
        SavedCluster.read(edit { SavedCluster.present(it, presentNodes, SavedCluster.read(it).pinnedNode) })
            .pinInForce

    /** The cluster's own label for the pinned node replaces a discovered one. */
    suspend fun relabelPin(label: String) {
        edit { p ->
            val saved = SavedCluster.read(p)
            saved.pinnedNode?.let { SavedCluster.present(p, saved.presentNodes, it.copy(label = label)) }
        }
    }

    /** Forget the server entirely — origin, identity, and credentials in one write. */
    suspend fun clearServer() {
        edit { p ->
            p.forgetSearches(p[Keys.INSTANCE_ID], viewer = null)
            SavedCluster.clear(p)
            p.remove(Keys.ORIGIN)
            p.remove(Keys.INSTANCE_ID)
            p.remove(Keys.TOKEN)
            p.remove(Keys.USERNAME)
            p.remove(Keys.USER_ID)
        }
    }

    suspend fun saveSession(origin: String, token: String, username: String, userId: Long) {
        edit { p ->
            SavedCluster.moved(p, p[Keys.ORIGIN])
            p[Keys.ORIGIN] = origin
            p[Keys.TOKEN] = token
            p[Keys.USERNAME] = username
            p[Keys.USER_ID] = userId
        }
    }

    /** Drop the token (sign out) but keep the origin so the login screen is pre-filled. */
    /** Signs out: the session goes, and with it what this viewer searched for. */
    suspend fun clearToken() {
        edit { p ->
            p.forgetSearches(p[Keys.INSTANCE_ID], p[Keys.USER_ID])
            p.remove(Keys.TOKEN)
        }
    }

    /** What is not known widens it: every viewer of the server, or everything. */
    private fun MutablePreferences.forgetSearches(instance: String?, viewer: Long?) {
        val own = searchProfile(instance, viewer)?.let { RECENT_SEARCHES_KEY + it }
        val server = if (instance == null) RECENT_SEARCHES_KEY else "$RECENT_SEARCHES_KEY$instance:"
        asMap().keys.filter { if (own != null) it.name == own else it.name.startsWith(server) }.forEach { remove(it) }
    }

    suspend fun saveLangs(audio: String, sub: String) {
        edit { p ->
            p[Keys.AUDIO_LANG] = audio
            p[Keys.SUB_LANG] = sub
        }
    }

    /** The persisted Live TV browse view, or null when the viewer has none. */
    val liveTvView: Flow<String?> = context.dataStore.data.map { it[Keys.LIVE_TV_VIEW] }

    suspend fun saveLiveTvView(storage: String) {
        edit { it[Keys.LIVE_TV_VIEW] = storage }
    }

    /** Television presentation only; the phone list/grid choice stays separate. */
    val liveTvLayout: Flow<String?> = context.dataStore.data.map { it[Keys.LIVE_TV_LAYOUT] }

    suspend fun saveLiveTvLayout(storage: String) {
        edit { it[Keys.LIVE_TV_LAYOUT] = storage }
    }

    /** The answers given to Setup check. They describe this device and its room, so no profile owns them and they are sent nowhere. */
    val setupCheckResults: Flow<String?> = context.dataStore.data.map { it[Keys.SETUP_CHECK_RESULTS] }

    suspend fun changeSetupCheckResults(change: (String?) -> String) {
        context.dataStore.edit { it[Keys.SETUP_CHECK_RESULTS] = change(it[Keys.SETUP_CHECK_RESULTS]) }
    }

    /** What [profile] searched for and found on this device, the latest first. A query is one line. */
    fun recentSearches(profile: String): Flow<List<String>> =
        context.dataStore.data.map { p -> p[stringPreferencesKey(RECENT_SEARCHES_KEY + profile)].orEmpty().lines().filter { it.isNotBlank() } }

    /** Puts [query] first; null forgets them all. */
    suspend fun rememberSearch(profile: String, query: String?) {
        val key = stringPreferencesKey(RECENT_SEARCHES_KEY + profile)
        edit { p ->
            if (query == null) p.remove(key)
            else p[key] = (listOf(query) + p[key].orEmpty().lines().filter { it.isNotBlank() && !it.equals(query, ignoreCase = true) }).take(RECENT_SEARCHES).joinToString("\n")
        }
    }

    val liveTvMobileGuide: Flow<String?> = context.dataStore.data.map { it[Keys.LIVE_TV_MOBILE_GUIDE] }

    suspend fun saveLiveTvMobileGuide(storage: String) {
        edit { it[Keys.LIVE_TV_MOBILE_GUIDE] = storage }
    }

    /** Whether Live TV's guide has the page on this device, with the picture in a strip over it. */
    val liveTvGuideExpanded: Flow<Boolean> = context.dataStore.data.map { it[Keys.LIVE_TV_GUIDE_EXPANDED] ?: false }

    suspend fun saveLiveTvGuideExpanded(expanded: Boolean) {
        edit { it[Keys.LIVE_TV_GUIDE_EXPANDED] = expanded }
    }

    /** When "Not me" on the nearby sign-in card stops hiding it. */
    val nearbySignInMutedUntil: Flow<Long> = context.dataStore.data.map { it[Keys.NEARBY_SIGN_IN_MUTED_UNTIL] ?: 0L }

    suspend fun saveNearbySignInMutedUntil(epochMs: Long) {
        edit { it[Keys.NEARBY_SIGN_IN_MUTED_UNTIL] = epochMs }
    }

    suspend fun saveViewerPreferences(value: ViewerPreferences) {
        edit { p ->
            p[Keys.THEME] = value.theme.storageValue
            p[Keys.VIEWER_LAYOUT] = value.layout.storageValue
            p[Keys.APPEARANCE] = value.appearance.storageValue
            p[Keys.POSTER_SIZE] = value.posterSize.storageValue
            p[Keys.LIBRARY_PRESENTATION] = value.libraryPresentation.storageValue
            p[Keys.LIBRARY_PRESENCE] = value.libraryPresence.storageValue
            p[Keys.PLAYBACK_QUALITY] = value.playbackQuality.storageValue
            p[Keys.HDR_DISPLAY_PEAK] = value.hdrDisplayPeak.storageValue
            p[Keys.SUBTITLE_READINESS] = value.subtitleReadiness.storageValue
            p[Keys.PGS_HDR_COLORS] = value.pgsHdrColors
            p[Keys.AUTO_SKIP] = value.autoSkip
            p[Keys.AUTOPLAY_NEXT] = value.autoplayNext
            p[Keys.PLAYBACK_INFO_MODE] = value.playbackInfoMode
            p[Keys.PLAYER_COMPANION] = value.playerCompanion
            p[Keys.PLAYER_TOUCHPAD] = value.playerTouchpad
            p[Keys.OFFLINE_QUALITY] = value.offlineQuality.storageValue
            p[Keys.OFFLINE_NETWORK] = value.offlineNetwork.storageValue
            p[Keys.PREPARED_REPLACEMENT] = value.preparedReplacement
            p[Keys.CLOSE_BEHAVIOUR] = value.closeBehaviour.storageValue
            p[Keys.TABLET_NAVIGATION] = value.tabletNavigation.storageValue
            p[Keys.BEDSIDE_ON_TENT] = value.bedsideOnTent
            p[Keys.NEARBY_SIGN_IN] = value.nearbySignIn
        }
    }
}

/**
 * What is saved about the cluster behind a server. The saved server is the
 * cluster (`instance_id`); `origin` is the node that last served it. Everything
 * here is optional: a server saved by an earlier build has none of it and loads
 * unchanged.
 */
data class SavedCluster(
    val identityOrigin: String? = null,
    val nodes: List<ClusterNode> = emptyList(),
    /** The one node this server was pinned to. Stored while the server hides
     *  its nodes, but in force only while it presents them. */
    val pinnedNode: ClusterNode? = null,
    val presentNodes: Boolean = false,
) {
    val pinInForce: ClusterNode? get() = pinnedNode?.takeIf { presentNodes }

    internal companion object {
        private val IDENTITY_ORIGIN = stringPreferencesKey("identity_origin")
        private val NODES = stringPreferencesKey("cluster_nodes")
        private val PINNED_NODE = stringPreferencesKey("pinned_node")
        private val PRESENT_NODES = booleanPreferencesKey("present_nodes")

        fun read(p: Preferences): SavedCluster = SavedCluster(
            identityOrigin = p[IDENTITY_ORIGIN],
            nodes = p[NODES]?.let { stored ->
                runCatching { ClusterNode.canonical(Net.json.decodeFromString<List<ClusterNode>>(stored)) }.getOrNull()
            }.orEmpty(),
            pinnedNode = p[PINNED_NODE]?.let { stored ->
                // It becomes the launch origin, so it is held to the same form.
                runCatching { ClusterNode.canonical(listOf(Net.json.decodeFromString<ClusterNode>(stored))).firstOrNull() }
                    .getOrNull()
            },
            presentNodes = p[PRESENT_NODES] ?: false,
        )

        fun nodes(p: MutablePreferences, nodes: List<ClusterNode>) {
            val kept = ClusterNode.canonical(nodes)
            if (kept.isEmpty()) p.remove(NODES) else p[NODES] = Net.json.encodeToString(kept)
        }

        fun present(p: MutablePreferences, presentNodes: Boolean, pinned: ClusterNode?) {
            p[PRESENT_NODES] = presentNodes
            if (pinned == null) p.remove(PINNED_NODE) else p[PINNED_NODE] = Net.json.encodeToString(pinned)
        }

        /** The same sign-in at another address: remember the first one. */
        fun moved(p: MutablePreferences, previousOrigin: String?) {
            if (p[IDENTITY_ORIGIN] == null && !previousOrigin.isNullOrBlank()) p[IDENTITY_ORIGIN] = previousOrigin
        }

        fun point(p: MutablePreferences, sameCluster: Boolean, origin: String, previousOrigin: String?) {
            if (sameCluster) return moved(p, previousOrigin)
            clear(p)
            p[IDENTITY_ORIGIN] = origin
        }

        fun clear(p: MutablePreferences) {
            p.remove(IDENTITY_ORIGIN)
            p.remove(NODES)
            p.remove(PINNED_NODE)
            p.remove(PRESENT_NODES)
        }
    }
}

/** Two answers name one cluster only when both name it. */
internal fun sameCluster(saved: String?, answered: String?): Boolean =
    !saved.isNullOrEmpty() && saved.equals(answered, ignoreCase = true)

/** The credential half of a persisted server record. */
internal data class StoredCredentials(
    val origin: String?,
    val token: String?,
    val username: String?,
)

/**
 * What survives pointing the app at [origin]. Credentials survive only when
 * the origin is unchanged; anything else is a different server, and its
 * predecessor's bearer must never reach it.
 */
internal fun credentialsForNewOrigin(
    stored: StoredCredentials,
    origin: String,
): StoredCredentials {
    val sameServer = !stored.origin.isNullOrBlank() && stored.origin == origin
    return if (sameServer) {
        StoredCredentials(origin, stored.token, stored.username)
    } else {
        StoredCredentials(origin, null, null)
    }
}
