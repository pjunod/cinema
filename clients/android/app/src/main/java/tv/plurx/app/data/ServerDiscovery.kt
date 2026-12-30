package tv.plurx.app.data

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import java.io.IOException
import java.net.Inet4Address
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelChildren
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeoutOrNull

private const val PlurxServiceType = "_plurx._tcp."

/** A LAN mDNS resolution that takes longer than this is not coming back. */
private const val RESOLVE_TIMEOUT_MS = 5_000L

/** How often a resolve waits out another one still holding the framework. */
private const val RESOLVE_ATTEMPTS = 4

/**
 * One service returned by discovery: one node, with what its TXT record says.
 * [clusterId] is the TXT `id`, which every node of a cluster shares.
 */
class DiscoveredServer internal constructor(
    val id: String,
    val name: String,
    val detail: String,
    val clusterId: String? = null,
    val pickerLabel: String? = null,
    internal val serviceKey: String = id,
    internal val serviceInfo: NsdServiceInfo? = null,
    /** Where it answers, once this browse has resolved it. */
    internal val address: String? = null,
) {
    /** What to call this one node until the cluster's own list names it. */
    val nodeLabel: String get() = withoutAddress(name)

    internal companion object {
        /** A TXT value, or null when the record has none that can be used. */
        fun txt(attributes: Map<String, ByteArray?>, key: String): String? = attributes.entries
            .firstOrNull { it.key.equals(key, ignoreCase = true) }?.value
            ?.takeIf { it.size <= 128 }?.toString(Charsets.UTF_8)?.trim()?.takeIf { it.isNotEmpty() }

        /** Servers add " · <address>" so that rows with one name can be told
         *  apart. A row for a whole cluster has no one address. */
        fun withoutAddress(label: String): String {
            val separator = label.lastIndexOf(" · ")
            if (separator <= 0) return label
            val address = label.substring(separator + 3)
            val isAddress = IPV4.matches(address) || (':' in address && IPV6.matches(address))
            return if (isAddress) label.substring(0, separator) else label
        }

        private val IPV4 = Regex("[0-9]{1,3}(\\.[0-9]{1,3}){3}")
        private val IPV6 = Regex("[0-9A-Fa-f:.]+(%[0-9A-Za-z]+)?")
    }
}

/**
 * One picker row: the server a person signs in to, and the nodes that announce
 * it. A service without a usable TXT `id` is a row of its own.
 */
class DiscoveredCluster internal constructor(
    val id: String,
    val clusterId: String?,
    val nodes: List<DiscoveredServer>,
) {
    /** The announced name, which carries the hostname of a server nobody named.
     *  Shown until, and unless, the server reports a chosen name. */
    val fallbackTitle: String
        get() {
            val first = nodes.firstOrNull() ?: return "Cinema"
            if (clusterId == null) return first.name
            val label = first.pickerLabel ?: first.name
            // A machine with no hostname announces the default; its address is
            // all that tells it from another.
            return chosenServerName(DiscoveredServer.withoutAddress(label)) ?: label
        }

    /** What to call this row, given the name `/api/v1/server` [reported]. */
    fun title(reported: String?): String = chosenServerName(reported) ?: fallbackTitle

    /**
     * The order to connect in. Addresses this app has signed in through before
     * ([held]) come first, whether or not they are announced now: any device on
     * the network can announce this id. Nodes known only from discovery keep
     * their order.
     */
    fun connectionOrder(held: List<String>): List<DiscoveredServer> {
        val (known, others) = nodes.partition { node ->
            node.address?.let(Session::canonicalOrigin)?.let { it in held } == true
        }
        val announced = known.mapNotNull { node -> node.address?.let(Session::canonicalOrigin) }
        val silent = held.filter { it !in announced }.map { address ->
            DiscoveredServer(id = "held|$address", name = ClusterNode.hostLabel(address), detail = "",
                clusterId = clusterId, address = address)
        }
        return known + silent + others
    }

    companion object {
        fun group(servers: List<DiscoveredServer>): List<DiscoveredCluster> = servers
            .groupBy { server -> server.clusterId?.let { "cluster:$it" } ?: "service:${server.id}" }
            .map { (key, nodes) -> DiscoveredCluster(key, nodes.first().clusterId, nodes) }

        /** Discovered services that may be the saved cluster: those announcing
         *  its id, then those too old to announce one. A service announcing
         *  another id is another server. */
        fun recoveryOrder(servers: List<DiscoveredServer>, clusterId: String?): List<DiscoveredServer> {
            val expected = clusterId?.lowercase()?.takeIf { it.isNotEmpty() } ?: return servers
            return servers.filter { it.clusterId == expected } + servers.filter { it.clusterId == null }
        }
    }
}

/**
 * The name an operator gave a server, or null when `/api/v1/server` only
 * reported the shipped default. Every unnamed server reports that one, so it
 * names none of them (`is_default_server_name` in plurx-core).
 */
internal fun chosenServerName(name: String?): String? =
    name?.trim()?.takeIf { it.isNotEmpty() && !it.equals("plurx", ignoreCase = true) }

data class ServerDiscoveryState(
    val servers: List<DiscoveredServer> = emptyList(),
    val isSearching: Boolean = false,
    val error: String? = null,
)

/**
 * Finds the `_plurx._tcp` services published by plurxd. Discovery is scoped to
 * the connect screen and to finding a saved server again.
 *
 * Each service is resolved once as it is found. Browsing used to stop at the
 * service name, which made every node of a cluster look like a server of its
 * own: Android delivers the TXT record, whose `id` says which services belong
 * together, only with the resolve. A service is listed when that has finished,
 * so a row does not change under the remote's focus; one that cannot be
 * resolved is listed by itself.
 */
class ServerDiscovery(context: Context) {
    private val manager = context.applicationContext
        .getSystemService(Context.NSD_SERVICE) as NsdManager
    private val lock = Any()
    private val found = linkedMapOf<String, DiscoveredServer>()
    /** The ids in [found] whose record has been read, or could not be. */
    private val listed = mutableSetOf<String>()
    private var listener: NsdManager.DiscoveryListener? = null
    private var nextResultId = 0L
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    /** The framework resolves one service at a time. */
    private val resolving = Mutex()

    private val _state = MutableStateFlow(ServerDiscoveryState())
    val state: StateFlow<ServerDiscoveryState> = _state.asStateFlow()

    fun start() {
        synchronized(lock) {
            if (listener != null) return
            // A new browse reports everything again.
            found.clear()
            listed.clear()
        }

        val discoveryListener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(serviceType: String) {
                updateState(isSearching = true, error = null)
            }

            override fun onServiceFound(serviceInfo: NsdServiceInfo) {
                if (!isPlurxService(serviceInfo.serviceType)) return
                val server = synchronized(lock) {
                    nextResultId += 1
                    describe(serviceInfo, "${serviceKey(serviceInfo)}|$nextResultId", serviceInfo, null)
                        .also { found[it.id] = it }
                }
                scope.launch { learn(server) }
            }

            override fun onServiceLost(serviceInfo: NsdServiceInfo) {
                val key = serviceKey(serviceInfo)
                synchronized(lock) {
                    val exact = found.entries.firstOrNull {
                        it.value.serviceKey == key &&
                            it.value.serviceInfo.toString() == serviceInfo.toString()
                    }
                    val match = exact ?: found.entries.firstOrNull { it.value.serviceKey == key }
                    if (match != null) { found.remove(match.key); listed.remove(match.key) }
                }
                updateState()
            }

            override fun onDiscoveryStopped(serviceType: String) {
                updateState(isSearching = false)
            }

            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                synchronized(lock) { listener = null }
                updateState(
                    isSearching = false,
                    error = "Couldn't search this network. You can still add a server manually.",
                )
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
                synchronized(lock) { listener = null }
                updateState(isSearching = false)
            }
        }

        synchronized(lock) { listener = discoveryListener }
        updateState(isSearching = true, error = null)
        try {
            manager.discoverServices(
                PlurxServiceType,
                NsdManager.PROTOCOL_DNS_SD,
                discoveryListener,
            )
        } catch (_: SecurityException) {
            synchronized(lock) { listener = null }
            updateState(
                isSearching = false,
                error = "Allow local-network access to find Cinema servers automatically.",
            )
        } catch (_: RuntimeException) {
            synchronized(lock) { listener = null }
            updateState(
                isSearching = false,
                error = "Couldn't search this network. You can still add a server manually.",
            )
        }
    }

    /** Read one found service's TXT record and address, then list it. */
    private suspend fun learn(server: DiscoveredServer) {
        val service = server.serviceInfo ?: return
        val resolved = catchingResolve { resolveService(service) }
        val learned = if (resolved == null) server
        else describe(service, server.id, resolved, catchingResolve { originOf(resolved) })
        synchronized(lock) {
            // It may have been lost, or the browse restarted, meanwhile.
            if (server.id !in found) return
            found[server.id] = learned
            listed.add(server.id)
        }
        updateState()
    }

    private inline fun <T> catchingResolve(block: () -> T): T? = try {
        block()
    } catch (_: IOException) {
        null
    } catch (_: IllegalArgumentException) {
        null
    }

    fun stop() {
        scope.coroutineContext.cancelChildren()
        val current = synchronized(lock) {
            val value = listener
            listener = null
            value
        } ?: return
        try {
            manager.stopServiceDiscovery(current)
        } catch (_: RuntimeException) {
            // The framework can report an already-stopped listener after a
            // network handoff. The screen is leaving either way.
        }
        updateState(isSearching = false)
    }

    fun clear() {
        synchronized(lock) { found.clear(); listed.clear() }
        updateState(error = null)
    }

    /** The origin a discovered service answers at. */
    suspend fun resolve(server: DiscoveredServer): String {
        server.address?.let { return it }
        val service = server.serviceInfo ?: throw IOException(STOPPED_RESPONDING)
        return originOf(resolveService(service))
    }

    /**
     * Resolve one service, one at a time.
     *
     * Bounded, because `NsdManager.resolveService` is a callback with no
     * timeout of its own: a service that vanished between discovery and
     * selection — a server that just went to sleep, a stale multicast record —
     * never calls either callback, and the suspension never ends. The caller
     * sets `busy = true` before this and clears it in a `finally`, so an
     * unbounded wait wedges the connect screen with a spinner and no way out.
     *
     * An abandoned resolve can hold the framework a little longer, so a busy
     * answer is asked again rather than taken as the service's.
     */
    private suspend fun resolveService(service: NsdServiceInfo): NsdServiceInfo = resolving.withLock {
        withTimeoutOrNull(RESOLVE_TIMEOUT_MS) {
            var resolved: NsdServiceInfo? = null
            var attempt = 0
            while (resolved == null) {
                try {
                    resolved = awaitResolve(service)
                } catch (busy: ResolverBusyException) {
                    if (++attempt >= RESOLVE_ATTEMPTS) throw busy
                    delay(250L * attempt)
                }
            }
            resolved
        } ?: throw IOException(STOPPED_RESPONDING)
    }

    private class ResolverBusyException : IOException(STOPPED_RESPONDING)

    @Suppress("DEPRECATION")
    private suspend fun awaitResolve(service: NsdServiceInfo): NsdServiceInfo = suspendCancellableCoroutine { continuation ->
        manager.resolveService(service, object : NsdManager.ResolveListener {
            override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                val failure = if (errorCode == NsdManager.FAILURE_ALREADY_ACTIVE) ResolverBusyException()
                else IOException(STOPPED_RESPONDING)
                if (continuation.isActive) continuation.resumeWith(Result.failure(failure))
            }

            override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                if (continuation.isActive) continuation.resumeWith(Result.success(serviceInfo))
            }
        })
    }

    @Suppress("DEPRECATION")
    private fun originOf(service: NsdServiceInfo): String {
        val addresses = if (Build.VERSION.SDK_INT >= 34) {
            service.hostAddresses
        } else {
            listOfNotNull(service.host)
        }
        val address = addresses.firstOrNull { it is Inet4Address }
            ?: addresses.firstOrNull()
        val host = address?.hostAddress
        if (host == null || service.port <= 0) {
            throw IOException("The discovered server did not publish a usable address.")
        }
        return nsdOrigin(host, service.port)
    }

    /**
     * Wait briefly for NSD after launch or a network handoff. With a
     * [clusterId], another server on the same network does not end the wait.
     */
    suspend fun availableServers(clusterId: String?, timeoutMs: Long = 3_000): List<DiscoveredServer> {
        val expected = clusterId?.lowercase()?.takeIf { it.isNotEmpty() }
        start()
        var waitedMs = 0L
        while (_state.value.servers.none { expected == null || it.clusterId == expected } && waitedMs < timeoutMs) {
            delay(150)
            waitedMs += 150
        }
        return _state.value.servers
    }

    private fun updateState(
        isSearching: Boolean = _state.value.isSearching,
        error: String? = _state.value.error,
    ) {
        val servers = synchronized(lock) {
            found.values.filter { it.id in listed }.sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER) { it.name })
        }
        _state.value = ServerDiscoveryState(servers, isSearching, error)
    }

    private fun isPlurxService(type: String): Boolean =
        type.substringBefore(',').trimEnd('.').equals("_plurx._tcp", ignoreCase = true)

    private fun serviceKey(service: NsdServiceInfo): String =
        "${service.serviceName}|${service.serviceType.trimEnd('.')}"

    /** [service] is the framework's own handle; [record] carries the TXT. */
    private fun describe(service: NsdServiceInfo, id: String, record: NsdServiceInfo, address: String?): DiscoveredServer {
        val attributes: Map<String, ByteArray?> = record.attributes
        val clusterId = DiscoveredServer.txt(attributes, "id")?.lowercase()
        return DiscoveredServer(
            id = id,
            name = service.serviceName.ifBlank { "Cinema" },
            detail = address?.substringAfter("://")?.substringBeforeLast(':')
                ?: clusterId?.let { "Server …${it.takeLast(6)}" }
                ?: "Cinema server",
            clusterId = clusterId,
            pickerLabel = DiscoveredServer.txt(attributes, "name"),
            serviceKey = serviceKey(service),
            serviceInfo = service,
            address = address,
        )
    }

    private companion object {
        const val STOPPED_RESPONDING = "The discovered server stopped responding."
    }
}

internal fun nsdOrigin(rawHost: String, port: Int): String {
    require(port in 1..65535) { "Invalid server port" }
    val host = rawHost.trim().trimEnd('.')
    require(host.isNotEmpty()) { "Missing server host" }
    val formatted = if (':' in host && !host.startsWith('[')) {
        "[${host.replace("%", "%25")}]"
    } else {
        host
    }
    return "http://$formatted:$port"
}
