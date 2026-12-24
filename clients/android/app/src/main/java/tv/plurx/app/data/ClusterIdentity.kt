package tv.plurx.app.data

import java.io.EOFException
import java.io.IOException
import java.net.ConnectException
import java.net.SocketException
import java.net.SocketTimeoutException
import java.net.URI
import java.net.UnknownHostException
import java.util.concurrent.Callable
import java.util.concurrent.ExecutionException
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import kotlinx.serialization.Serializable
import okhttp3.Interceptor
import okhttp3.Request
import okhttp3.Response

/**
 * One node of the cluster a person signed in to: an address and a label. It is
 * never an identity of its own — that is the cluster id (`instance_id`), which
 * every committed voter answers with.
 */
@Serializable
data class ClusterNode(val url: String, val label: String) {
    companion object {
        /** The server's own ceiling for the list; anything longer is not one. */
        const val MAXIMUM_COUNT = 8

        /** Canonical, de-duplicated and bounded, in the server's order. An entry
         *  that could not become a request authority is dropped. */
        fun canonical(nodes: List<ClusterNode>): List<ClusterNode> = nodes.mapNotNull { node ->
            Session.canonicalOrigin(node.url)?.let { origin ->
                ClusterNode(origin, node.label.trim().ifEmpty { hostLabel(origin) })
            }
        }.distinctBy { it.url }.take(MAXIMUM_COUNT)

        fun hostLabel(url: String): String = runCatching { URI(url).host }.getOrNull() ?: url

        /** A cleartext peer never stands in for an HTTPS origin: it would put
         *  the account token on the wire. */
        fun mayReplace(primary: String, candidate: String): Boolean =
            Session.canonicalOrigin(primary)?.startsWith("https://") != true ||
                Session.canonicalOrigin(candidate)?.startsWith("https://") == true
    }
}

/**
 * `GET /api/v1/cluster/ingress` (signed in). `nodes` is absent on servers that
 * predate labels; the URL's host stands in for the label there.
 */
@Serializable
data class ClusterIngress(
    val node_urls: List<String> = emptyList(),
    val nodes: List<ClusterIngressNode> = emptyList(),
) {
    val members: List<ClusterNode>
        get() = ClusterNode.canonical(
            if (nodes.isEmpty()) node_urls.map { ClusterNode(it, "") }
            else nodes.mapNotNull { node -> node.url?.let { ClusterNode(it, node.label.orEmpty()) } },
        )
}

@Serializable
data class ClusterIngressNode(val url: String? = null, val label: String? = null)

/**
 * Verifies nodes and moves the session between them. Every call blocks on the
 * network, so none belongs on the main thread.
 *
 * The trust rule lives in [Session]; this only gathers the proof it needs and
 * shares the work, so ten reads that fail together cost one walk.
 */
internal object ClusterFailover {
    private class Walk(val origin: String?, val refused: Set<String>)

    /** What a search depended on. Any difference makes it a new search. */
    private data class Search(val failed: String, val generation: Long, val pin: ClusterNode?, val nodes: List<String>)

    /** The last search that found no node, and when. While it is fresh, further
     *  reads fail with their own node instead of asking every other one again. */
    @Volatile private var fruitless: Pair<Search, Long>? = null
    internal var nanoTime: () -> Long = System::nanoTime

    private val proofs = SharedWork<String, Server?>("plurx-node-proof")
    private val walks = SharedWork<Search, Walk>("plurx-node-walk")
    private val pinChecks = SharedWork<Search, Boolean>("plurx-pin-check")

    /**
     * Ask one origin, without credentials, which cluster it belongs to. Only the
     * saved cluster id makes it usable; any other answer bars it.
     */
    fun prove(origin: String): Server? = proofs.run(origin) {
        val expected = Session.clusterId()
        val info = if (expected == null) null else Net.probeServer(origin)
        if (expected != null && info != null && Session.recordProof(origin, info.instance_id, expected)) {
            answered()
            info
        } else {
            null
        }
    }

    /** A node of this cluster answered, so an earlier fruitless search is over. */
    fun answered() { fruitless = null }

    /** Whether a recent search from [origin] found nobody. */
    fun isExhausted(origin: String, generation: Long): Boolean =
        fruitless?.let { (search, at) ->
            search.failed == origin && search.generation == generation && nanoTime() - at < FRUITLESS_NANOS
        } == true

    private fun isFruitless(search: Search): Boolean =
        fruitless?.first == search && isExhausted(search.failed, search.generation)

    /** Whether [origin] may be sent the token, asking it first when this run
     *  has not heard from it yet. */
    fun admit(origin: String): Boolean = Session.mayReceiveToken(origin) || prove(origin) != null

    /**
     * The origin a failed read should be sent to next, or null to let it fail.
     * [tried] is this request's own memory, which bounds it to one pass.
     *
     * A pinned node has no successor while the pin counts. But that node may be
     * the only one that could have said the server stopped presenting nodes, so
     * the others are asked that first, without credentials.
     */
    fun successor(failed: String, generation: Long, tried: MutableSet<String>): String? {
        tried.add(failed)
        if (Session.pinnedNode() != null && !pinIsLifted(failed, generation)) return null
        val candidates = Session.failoverCandidates(failed, generation) ?: return null
        val current = Session.canonicalPrimaryOrigin() ?: return null
        // Another read already moved the session.
        if (current != failed) return current.takeIf { it !in tried }
        val remaining = candidates.filter { it !in tried }
        val search = Search(failed, generation, null, remaining)
        if (remaining.isEmpty() || isFruitless(search)) return null
        val walk = walks.run(search) {
            walk(failed, generation, remaining).also { if (it.origin == null) fruitless = search to nanoTime() }
        } ?: return null
        tried.addAll(walk.refused)
        return walk.origin?.takeIf { it !in tried }
    }

    /** The first node that proves to be this cluster decides. */
    private fun pinIsLifted(failed: String, generation: Long): Boolean {
        val pin = Session.pinnedNode() ?: return true
        val witnesses = Session.pinWitnesses(failed, generation) ?: return false
        val search = Search(failed, generation, pin, witnesses)
        if (witnesses.isEmpty() || isFruitless(search)) return false
        return pinChecks.run(search) {
            val server = witnesses.firstNotNullOfOrNull { prove(it) }
            val lifted = server != null && !server.present_nodes && Session.liftPin(pin)
            if (!lifted) fruitless = search to nanoTime()
            lifted
        } == true
    }

    private fun walk(failed: String, generation: Long, candidates: List<String>): Walk {
        val refused = mutableSetOf<String>()
        for (candidate in candidates) {
            val current = Session.canonicalPrimaryOrigin()
            if (current != failed) return Walk(current, refused)
            if (prove(candidate) != null && Session.moveOrigin(failed, candidate, generation)) {
                return Walk(candidate, refused)
            }
            refused.add(candidate)
        }
        return Walk(null, refused)
    }

    /** Move the session to a node found another way, such as by discovery. */
    fun adopt(origin: String): Boolean {
        val target = Session.canonicalOrigin(origin) ?: return false
        if (prove(target) == null) return false
        val primary = Session.canonicalPrimaryOrigin() ?: return false
        return primary == target ||
            Session.moveOrigin(primary, target, Session.playbackAuthorization().generation)
    }

    /**
     * Whether the cluster answers: at the session's origin, else at a node on
     * its list that it can move to. Always asks again. For a request that must
     * not be retried, such as a login: it never takes a service that was merely
     * discovered, because anyone on the network can announce a cluster's id.
     */
    fun reach(): Boolean {
        answered()
        val primary = Session.canonicalPrimaryOrigin() ?: return false
        return prove(primary) != null ||
            successor(primary, Session.playbackAuthorization().generation, mutableSetOf()) != null
    }

    /**
     * Failures of the transport, not answers: only these say that this node,
     * rather than the cluster, is the problem. A refused certificate is not one.
     */
    fun isNodeFailure(error: IOException): Boolean =
        error is SocketException || error is SocketTimeoutException || error is UnknownHostException ||
            error is EOFException || error.message?.startsWith("unexpected end of stream") == true

    private const val FRUITLESS_NANOS = 20_000_000_000L
}

/**
 * One result for everyone asking the same question at the same moment. The work
 * has its own thread, so a caller that is cancelled cannot spoil it for the rest.
 */
private class SharedWork<K : Any, V>(private val name: String) {
    private val running = HashMap<K, FutureTask<V>>()

    /** Null when the work failed or this caller was interrupted. */
    fun run(key: K, work: () -> V): V? {
        val fresh = FutureTask(Callable { try { work() } finally { synchronized(running) { running.remove(key) } } })
        val shared = synchronized(running) {
            running[key] ?: fresh.also { running[key] = it }
        }
        if (shared === fresh) Thread(fresh, name).apply { isDaemon = true }.start()
        return try {
            shared.get()
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
            null
        } catch (_: ExecutionException) {
            null
        }
    }
}

/** A node that did not answer with this cluster's id. Nothing was sent to it. */
internal class NodeNotVerifiedException(origin: String) :
    ConnectException("$origin didn't answer as your saved server.")

/**
 * Applies the cluster's rules to one request that carries the account token:
 * it follows the session to the node serving it now, it is held back until that
 * node satisfies the trust rule, and a GET or HEAD that could not reach its
 * node is retried at the next verified one, each node at most once. A mutation
 * is never replayed: the node may have applied it before the connection died.
 *
 * [attaches] is true on the app-wide client, whose next interceptor adds the
 * token itself. Every other client is matched on the token it already carries,
 * so a capability or another profile's bearer passes through untouched.
 */
internal class ClusterNodeInterceptor(private val attaches: Boolean) : Interceptor {
    /** Marks a request that an outer client's interceptor already owns. */
    private object Routed

    override fun intercept(chain: Interceptor.Chain): Response {
        val original = chain.request()
        val owner = Session.playbackAuthorization()
        val token = owner.token
        if (Session.clusterId() == null || token.isNullOrEmpty() || original.tag(Routed::class.java) != null ||
            original.url.encodedPath == PUBLIC_IDENTITY_PATH
        ) return chain.proceed(original)
        val carries = if (attaches) Session.isNode(Session.originOf(original.url))
        else original.header("Authorization") == "Bearer $token"
        if (!carries) return chain.proceed(original)

        val reads = original.method == "GET" || original.method == "HEAD"
        val tried = mutableSetOf<String>()
        var failure: IOException? = null
        var request = original.newBuilder().url(Session.relocated(original.url) ?: original.url)
            .tag(Routed::class.java, Routed).build()
        while (true) {
            val origin = Session.originOf(request.url)
            try {
                if (!ClusterFailover.admit(origin)) throw NodeNotVerifiedException(origin)
                // Nobody answered a moment ago: notice a node that is back, but
                // do not hold this request for a full connect timeout.
                val attempt = if (ClusterFailover.isExhausted(origin, owner.generation)) {
                    chain.withConnectTimeout(4, TimeUnit.SECONDS)
                } else {
                    chain
                }
                val response = attempt.proceed(request)
                ClusterFailover.answered()
                return answered(response, request, original)
            } catch (error: IOException) {
                if (!ClusterFailover.isNodeFailure(error)) throw error
                val first = failure ?: error
                failure = first
                val next = if (reads && !chain.call().isCanceled()) {
                    ClusterFailover.successor(origin, owner.generation, tried)
                } else {
                    null
                }
                val target = next?.let { Session.rebase(request.url, it) }
                if (target == null || chain.call().isCanceled() ||
                    Session.playbackAuthorization().generation != owner.generation
                ) throw named(origin, first)
                request = request.newBuilder().url(target).build()
            }
        }
    }

    /**
     * An answer from the node that took over is this request's answer, so it is
     * reported under the URL the caller asked for. Callers compare the two to
     * refuse redirects; one that really was redirected keeps the URL it ended at.
     */
    private fun answered(response: Response, sent: Request, original: Request): Response =
        if (sent.url == original.url || response.request.url != sent.url) response
        else response.newBuilder().request(response.request.newBuilder().url(original.url).build()).build()

    /** A pinned server has no other node to fall back to, so say which one did
     *  not answer. The kind of failure stays, because players act on it. */
    private fun named(origin: String, error: IOException): IOException {
        val pin = Session.pinnedNode()?.takeIf { Session.canonicalOrigin(it.url) == origin } ?: return error
        val message = "${pin.label} didn't answer. ${error.message.orEmpty()}".trim()
        val labelled = if (error is SocketTimeoutException) SocketTimeoutException(message) else ConnectException(message)
        labelled.initCause(error)
        return labelled
    }

    companion object {
        /** `/server` is public and identifies candidates before they are trusted. */
        const val PUBLIC_IDENTITY_PATH = "/api/v1/server"
    }
}
