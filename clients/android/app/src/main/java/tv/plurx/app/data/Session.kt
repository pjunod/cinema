package tv.plurx.app.data

import java.net.URLEncoder
import java.nio.charset.StandardCharsets
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.distinctUntilChanged
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

/**
 * Live connection state, read by the OkHttp auth interceptor (and the image /
 * player data sources) on every request. Set at connect and after login; kept
 * as a plain holder so a single OkHttpClient serves the whole app and the
 * token can change without rebuilding it.
 *
 * The person signed in to a cluster. [origin] is whichever of its nodes serves
 * this session now, and a verified node can take over ([moveOrigin]) without
 * changing the account or the server.
 */
object Session {
    private val authorizationLock = Any()
    private var credentialOrigin = ""
    private var credentialToken: String? = null
    private var credentialGeneration = 0L
    private var readAfterPeers: List<String> = emptyList()
    private var authorizationObserverId = 0L
    private val authorizationObservers = mutableMapOf<Long, (Long) -> Unit>()
    data class AuthorizationObservation(val id: Long, val generation: Long)
    fun observeAuthorizationChanges(observer: (Long) -> Unit): AuthorizationObservation = synchronized(authorizationLock) {
        val id = ++authorizationObserverId; authorizationObservers[id] = observer
        AuthorizationObservation(id, credentialGeneration)
    }
    fun removeAuthorizationObserver(id: Long) { synchronized(authorizationLock) { authorizationObservers.remove(id) } }
    /**
     * One sign-in, and the node that served it when this was captured. Equal
     * captures are the same sign-in: the generation changes with the account or
     * the server, and not when another node of the same cluster takes over, so
     * [origin] takes no part in the comparison.
     */
    data class PlaybackAuthorization(val origin: String, val token: String?, val generation: Long) {
        override fun equals(other: Any?): Boolean =
            other is PlaybackAuthorization && other.token == token && other.generation == generation
        override fun hashCode(): Int = 31 * generation.hashCode() + token.hashCode()
    }
    fun playbackAuthorization(): PlaybackAuthorization = synchronized(authorizationLock) {
        PlaybackAuthorization(credentialOrigin, credentialToken, credentialGeneration)
    }
    internal fun readAfterAuthorization(): ReadAfterAuthorization = synchronized(authorizationLock) {
        ReadAfterAuthorization(credentialOrigin, credentialToken, credentialGeneration, readAfterPeers)
    }
    /** Media failover refreshes are not generation-fenced ingress receipts. */
    internal fun recordReadAfterPeers(peers: List<String>, captured: ReadAfterAuthorization) = synchronized(authorizationLock) {
        val primary = canonicalOrigin(credentialOrigin) ?: return@synchronized
        if (captured.generation != credentialGeneration || captured.token != credentialToken ||
            credentialToken == null || canonicalOrigin(captured.origin) != primary) return@synchronized
        readAfterPeers = peers.mapNotNull(::canonicalOrigin).filter {
            it != primary && (!primary.startsWith("https://") || it.startsWith("https://"))
        }.distinct().sorted()
    }
    /** Server origin, no trailing slash, e.g. `http://192.168.1.10:32400`. */
    var origin: String
        get() = synchronized(authorizationLock) { credentialOrigin }
        set(value) {
            val notification = synchronized(authorizationLock) {
                val changed = credentialOrigin != value
                if (changed) { credentialGeneration++; readAfterPeers = emptyList(); movedFrom.clear() }
                credentialOrigin = value
                credentialGeneration to if (changed) authorizationObservers.values.toList() else emptyList()
            }
            notification.second.forEach { observer -> runCatching { observer(notification.first) } }
        }

    /** Bearer token, or null when signed out. */
    var token: String?
        get() = synchronized(authorizationLock) { credentialToken }
        set(value) {
            val notification = synchronized(authorizationLock) {
                val changed = credentialToken != value
                if (changed) { credentialGeneration++; readAfterPeers = emptyList() }
                credentialToken = value
                credentialGeneration to if (changed) authorizationObservers.values.toList() else emptyList()
            }
            notification.second.forEach { observer -> runCatching { observer(notification.first) } }
        }

    /** Replicated Android-TV refresh matching policy from `/api/v1/server`. */
    @Volatile
    var displayModeMatch: Boolean = false

    /** Optional create-time geometry is emitted only for the advertised feature. */
    @Volatile
    var displayAwareAuto: Boolean = false
    @Volatile var autoAbr: Boolean = false
    @Volatile var displayAwareAutoProtocol: String? = null
    @Volatile var decoderCompactionContract: String? = null
    /** `capability_features` of the signed-in server ([tv.plurx.app.data.claimableDecoderLimits]). */
    @Volatile var capabilityFeatures: List<String> = emptyList()

    // ---- The cluster behind the sign-in, guarded by [authorizationLock] ------

    private var clusterId: String? = null
    private var identity: String? = null
    private var pinned: ClusterNode? = null
    /** Every node this session knows, the one serving it first. */
    private var nodeOrigins: List<String> = emptyList()
    private var mediaFailoverOrigins: List<String> = emptyList()
    private var mediaFailoverIndex: Int = 0
    /** Origins whose public `/api/v1/server` answered with [clusterId] in this
     *  app run, and those that answered with something else. */
    private val verifiedOrigins = mutableSetOf<String>()
    private val foreignOrigins = mutableSetOf<String>()
    /** Where this same sign-in was served before it moved. Work captured at one
     *  of these follows the session instead of asking a dead node. */
    private val movedFrom = mutableSetOf<String>()
    private var originHolds = 0
    private var moveObserverId = 0L
    private val moveObservers = mutableMapOf<Long, () -> Unit>()

    /**
     * Install the server-advertised nodes of this exact cluster.
     *
     * Origins are re-validated here because they become request authorities.
     * A candidate whose scheme is weaker than the one this session is already
     * using is refused outright: an `http` voter in an `https` deployment
     * would put the household bearer on the wire in cleartext.
     *
     * A pinned session gets no media alternatives: it has one origin for API
     * and media.
     */
    fun configureNodeOrigins(peers: List<String>, primary: String) = synchronized(authorizationLock) {
        val canonicalPrimary = canonicalOrigin(primary)
        val origins = peers.mapNotNull(::canonicalOrigin)
            .filter { it != canonicalPrimary && ClusterNode.mayReplace(primary, it) }
            .distinct()
        nodeOrigins = listOfNotNull(canonicalPrimary) + origins
        mediaFailoverOrigins = if (pinned == null) origins else emptyList()
        mediaFailoverIndex = 0
    }

    fun resetMediaFailover() = synchronized(authorizationLock) {
        mediaFailoverIndex = 0
    }

    /**
     * Rebind a relative capability to another ingress, for one stream, without
     * spending the playback compatibility ladder. It never moves the
     * API/account origin.
     *
     * The trust rule, which every credential path here obeys: the token goes to
     * an origin only if (a) it is the origin the person signed in to, or (b)
     * that origin's public `/api/v1/server` has answered, in this app run, with
     * the saved cluster id. An origin that answered with another id is never
     * used at all. So neither a media retry nor a moved API origin can become a
     * login at a different server.
     *
     * Media3's data source is built on the app-wide client, and
     * [ClusterNodeInterceptor] applies the rule there: a node returned from
     * here that has not been verified yet is asked before the request is sent.
     */
    fun nextMediaFailoverUrl(path: String): String? {
        if (!path.startsWith('/') || path.startsWith("//")) return null
        return synchronized(authorizationLock) {
            var next: String? = null
            while (next == null && mediaFailoverIndex < mediaFailoverOrigins.size) {
                next = mediaFailoverOrigins[mediaFailoverIndex++].takeIf { it !in foreignOrigins }
            }
            next?.let { it + path }
        }
    }

    /**
     * Name the cluster this session belongs to. Proof gathered for another
     * cluster id does not survive the change, and neither does its pin.
     * [identityOrigin] is the address first signed in to.
     */
    fun configureCluster(id: String?, identityOrigin: String? = null) = synchronized(authorizationLock) {
        val next = id?.lowercase()?.takeIf { it.isNotEmpty() }
        if (next != clusterId) {
            verifiedOrigins.clear(); foreignOrigins.clear()
            nodeOrigins = emptyList(); mediaFailoverOrigins = emptyList(); mediaFailoverIndex = 0
            pinned = null
        }
        clusterId = next
        identity = identityOrigin?.takeIf { it.isNotEmpty() }
    }

    internal fun clusterId(): String? = synchronized(authorizationLock) { clusterId }

    /** Keys what is stored per account (remote pairings, invitations). It is the
     *  address first signed in to and does not change when a node takes over. */
    val identityOrigin: String get() = synchronized(authorizationLock) { identity ?: credentialOrigin }

    /**
     * The pin in force, or null for ordinary cluster behaviour. The caller
     * applies the server's `present_nodes` switch. A pinned session is served
     * by that node alone, so its origin becomes the node's at once. An open
     * stream keeps its origin, and the pin is applied when the server is next
     * asked.
     */
    fun pin(node: ClusterNode?) {
        val observers = synchronized(authorizationLock) {
            val primary = canonicalOrigin(credentialOrigin)
            val target = node?.let { canonicalOrigin(it.url) }
            val moves = target != null && target != primary
            if (moves && originHolds > 0) return
            pinned = node?.takeIf { target != null }
            if (moves && target != null) relocateTo(target, primary)
            mediaFailoverOrigins = if (pinned == null) nodeOrigins.filter { it != primary } else emptyList()
            mediaFailoverIndex = 0
            if (moves) moveObservers.values.toList() else emptyList()
        }
        observers.forEach { it() }
    }

    fun pinnedNode(): ClusterNode? = synchronized(authorizationLock) { pinned }

    /** The other nodes to ask whether the pin on a failed node still counts.
     *  Null when this session is not pinned to [failed], or may not move. */
    internal fun pinWitnesses(failed: String, generation: Long): List<String>? = synchronized(authorizationLock) {
        val pin = pinned?.let { canonicalOrigin(it.url) }
        if (clusterId == null || pin != failed || originHolds > 0 || generation != credentialGeneration) null
        else nodeOrigins.filter { it != failed }
    }

    /** The server no longer presents its nodes, so [node] stops being the only
     *  one. The stored pin is not this object's to change, and stays. */
    internal fun liftPin(node: ClusterNode): Boolean = synchronized(authorizationLock) {
        if (pinned != node || originHolds > 0) return@synchronized false
        val primary = canonicalOrigin(credentialOrigin)
        pinned = null
        mediaFailoverOrigins = nodeOrigins.filter { it != primary }
        mediaFailoverIndex = 0
        true
    }

    /** Record what an origin's public identity endpoint said. True only when it
     *  named the cluster [expected], and that is still this session's. */
    fun recordProof(origin: String, instanceId: String?, expected: String): Boolean = synchronized(authorizationLock) {
        val canonical = canonicalOrigin(origin)
        val cluster = clusterId
        if (canonical == null || cluster == null || cluster != expected.lowercase()) return@synchronized false
        if (instanceId?.lowercase() == cluster) {
            foreignOrigins.remove(canonical); verifiedOrigins.add(canonical)
            true
        } else {
            verifiedOrigins.remove(canonical); foreignOrigins.add(canonical)
            false
        }
    }

    /**
     * The trust rule itself (see [nextMediaFailoverUrl]). The origin the person
     * signed in to needs no answer first, so one missed probe cannot fail a
     * write there. It loses that once it answers with another id.
     */
    fun mayReceiveToken(origin: String): Boolean = synchronized(authorizationLock) {
        val canonical = canonicalOrigin(origin)
        canonical != null && canonical !in foreignOrigins &&
            (canonical == canonicalOrigin(credentialOrigin) || canonical in movedFrom || canonical in verifiedOrigins)
    }

    /** Whether [origin] is this session's, or one of its cluster's known nodes. */
    internal fun isNode(origin: String): Boolean = synchronized(authorizationLock) {
        val canonical = canonicalOrigin(origin)
        canonical != null && (canonical == canonicalOrigin(credentialOrigin) ||
            canonical in movedFrom || canonical in nodeOrigins)
    }

    /** Whether [origin] is where this sign-in is, or was, served. */
    fun isSameServer(origin: String): Boolean = synchronized(authorizationLock) {
        val canonical = canonicalOrigin(origin)
        canonical != null && (canonical == canonicalOrigin(credentialOrigin) || canonical in movedFrom)
    }

    /** The nodes a read that failed at [failed] may move to, in the server's
     *  order. Null when this session may not move: pinned, held by an open
     *  stream, or no longer the session that sent the read. */
    internal fun failoverCandidates(failed: String, generation: Long): List<String>? = synchronized(authorizationLock) {
        val primary = canonicalOrigin(credentialOrigin)
        if (!mayMove(generation) || (failed != primary && failed !in movedFrom)) null
        else nodeOrigins.filter { it != primary }
    }

    /** Caller holds [authorizationLock]. */
    private fun mayMove(generation: Long): Boolean =
        clusterId != null && pinned == null && originHolds == 0 && generation == credentialGeneration

    /** Caller holds [authorizationLock]. The credential generation stays: same
     *  account, same cluster, same token. So do the read-after receipts, whose
     *  index is the cluster's commit index and means the same at every voter. */
    private fun relocateTo(target: String, primary: String?) {
        if (primary != null) {
            movedFrom.add(primary)
            readAfterPeers = (readAfterPeers + primary).filter { it != target }.distinct().sorted()
        }
        movedFrom.remove(target)
        credentialOrigin = target
    }

    /** Make a verified node this session's API origin. */
    internal fun moveOrigin(failed: String, to: String, generation: Long): Boolean {
        val observers = synchronized(authorizationLock) {
            val primary = canonicalOrigin(credentialOrigin)
            val target = canonicalOrigin(to)
            if (target == null || primary == null || primary != failed || target == primary ||
                !mayMove(generation) || target !in verifiedOrigins || !ClusterNode.mayReplace(primary, target)
            ) return false
            relocateTo(target, primary)
            mediaFailoverOrigins = nodeOrigins.filter { it != target }
            mediaFailoverIndex = 0
            moveObservers.values.toList()
        }
        observers.forEach { it() }
        return true
    }

    /** Called, on whatever thread moved it, after [origin] became another node. */
    fun observeOriginMoves(observer: () -> Unit): Long = synchronized(authorizationLock) {
        val id = ++moveObserverId
        moveObservers[id] = observer
        id
    }
    fun removeOriginMoveObserver(id: Long) { synchronized(authorizationLock) { moveObservers.remove(id) } }

    /** Follow the session: a request captured at an origin it has since left
     *  goes to the current one. Null when the request is already right. */
    internal fun relocated(url: HttpUrl): HttpUrl? = synchronized(authorizationLock) {
        if (originOf(url) in movedFrom) rebase(url, credentialOrigin) else null
    }

    internal fun rebase(url: HttpUrl, origin: String): HttpUrl? {
        val target = origin.toHttpUrlOrNull() ?: return null
        return url.newBuilder().scheme(target.scheme).host(target.host).port(target.port).build()
    }

    /** The canonical origin of a request URL. */
    internal fun originOf(url: HttpUrl): String {
        val host = if (':' in url.host) "[${url.host}]" else url.host
        val port = if (url.port == HttpUrl.defaultPort(url.scheme)) "" else ":${url.port}"
        return "${url.scheme}://$host$port"
    }

    /** Keeps the API origin where it is while something bound to it is open: a
     *  stream's control channel, its session and its measurements all name one
     *  origin. Closing it twice is closing it once. */
    class OriginHold internal constructor() : AutoCloseable {
        private val open = AtomicBoolean(true)
        override fun close() { if (open.compareAndSet(true, false)) Session.releaseOrigin() }
    }
    fun holdOrigin(): OriginHold {
        synchronized(authorizationLock) { originHolds++ }
        return OriginHold()
    }
    /** Hold the origin whenever [open] last said true, until cancelled. */
    suspend fun holdOriginWhile(open: Flow<Boolean>) {
        var hold: OriginHold? = null
        try {
            open.distinctUntilChanged().collect { isOpen ->
                hold?.close()
                hold = if (isOpen) holdOrigin() else null
            }
        } finally {
            hold?.close()
        }
    }
    private fun releaseOrigin() { synchronized(authorizationLock) { originHolds-- } }

    /**
     * The origin this session is bound to, in the same canonical form the
     * failover list uses, or null when it is unusable. Callers compare
     * absolute URLs against this rather than against the raw [origin]
     * string, so `https://h` and `https://h:443` do not read as two servers.
     */
    fun canonicalPrimaryOrigin(): String? = canonicalOrigin(origin)

    /**
     * Scheme and host lowercased, default ports removed, IPv6 re-bracketed —
     * so two spellings of one address compare equal. Userinfo, a path, a
     * query, a fragment, or a non-HTTP scheme make it unusable: this string
     * becomes a request authority.
     */
    fun canonicalOrigin(raw: String): String? = runCatching {
        val uri = java.net.URI(raw)
        val scheme = uri.scheme?.lowercase()
        if (scheme != "http" && scheme != "https") return null
        if (uri.userInfo != null || uri.query != null || uri.fragment != null) return null
        if (uri.path.isNotEmpty() && uri.path != "/") return null
        // `URI` only exposes host/port for names it recognises, and a
        // container hostname with an underscore is not one of them — it lands
        // in `authority` whole. Splitting it here keeps `http://plurx_b:32400`
        // from silently canonicalising to `http://plurx_b`.
        val authority = uri.authority?.takeIf { it.isNotEmpty() && '@' !in it } ?: return null
        val closingBracket = authority.lastIndexOf(']')
        val colon = authority.lastIndexOf(':')
        val hasPort = colon > closingBracket && colon >= 0
        val rawHost = if (hasPort) authority.substring(0, colon) else authority
        val port = if (hasPort) {
            authority.substring(colon + 1).toIntOrNull() ?: return null
        } else {
            -1
        }
        if (rawHost.isEmpty()) return null
        if (hasPort && (port < 1 || port > 65_535)) return null
        val lowered = rawHost.lowercase().removeSurrounding("[", "]")
        if (lowered.isEmpty()) return null
        val host = if (':' in lowered) "[$lowered]" else lowered
        val defaultPort = if (scheme == "https") 443 else 80
        val suffix = if (port >= 0 && port != defaultPort) ":$port" else ""
        "$scheme://$host$suffix"
    }.getOrNull()

    /** Absolute URL for a server-relative path (`/api/v1/images/…`). */
    fun url(path: String): String =
        if (path.startsWith("http")) path else origin + path

    /** URL for Plurx-owned media consumers that cannot attach a bearer header.
     * Never put this URL in an external intent: its query grants full account
     * authority. Books opened inside Plurx use the authenticated reader path.
     */
    fun mediaUrl(path: String): String {
        val base = url(path)
        val credential = token ?: return base
        if (base.toHttpUrlOrNull()?.let { mayReceiveToken(originOf(it)) } != true) return base
        val joiner = if ('?' in base) '&' else '?'
        return base + joiner + "token=" + URLEncoder.encode(credential, StandardCharsets.UTF_8.toString())
    }
}
