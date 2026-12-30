package tv.plurx.app.data

import com.sun.net.httpserver.HttpServer
import java.io.IOException
import java.net.InetSocketAddress
import java.util.Collections
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import okhttp3.ConnectionPool
import okhttp3.Dispatcher
import okhttp3.EventListener
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** The server is the cluster and a node is an address inside it. Requests run
 * through the production client against loopback nodes. */
@OptIn(ExperimentalCoroutinesApi::class)
class ClusterIdentityTest {
    private data class Seen(val method: String, val path: String, val bearer: String?)

    private class Node(clusterId: String, presentsNodes: Boolean) {
        private val server: HttpServer = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 8)
        val origin = "http://127.0.0.1:${server.address.port}"
        val seen: MutableList<Seen> = Collections.synchronizedList(mutableListOf<Seen>())
        /** What the account API saw, without the public identity probes. */
        val api: List<Seen> get() = synchronized(seen) { seen.filter { it.path != "/api/v1/server" } }

        /** Accepts connections and closes them unanswered. */
        @Volatile var isDown = false

        init {
            server.createContext("/") { exchange ->
                if (isDown) { exchange.close(); return@createContext }
                exchange.requestBody.use { it.readBytes() }
                seen.add(Seen(exchange.requestMethod, exchange.requestURI.path, exchange.requestHeaders.getFirst("Authorization")))
                val body = "{\"instance_id\":\"$clusterId\",\"present_nodes\":$presentsNodes}".toByteArray()
                exchange.sendResponseHeaders(200, body.size.toLong())
                exchange.responseBody.use { it.write(body) }
                exchange.close()
            }
            server.start()
        }
        private var running = true
        fun stop() {
            if (running) server.stop(0)
            running = false
        }
    }

    private val nodes = mutableListOf<Node>()
    private lateinit var client: OkHttpClient
    private fun node(clusterId: String = CLUSTER, presentsNodes: Boolean = false) =
        Node(clusterId, presentsNodes).also { nodes.add(it) }

    @Before fun setup() {
        Dispatchers.setMain(StandardTestDispatcher())
        client = Net.authenticatedClient { System.nanoTime() / 1_000_000 }.newBuilder()
            .dispatcher(Dispatcher()).connectionPool(ConnectionPool()).eventListener(EventListener.NONE).build()
    }

    @After fun tearDown() {
        ClusterFailover.nanoTime = System::nanoTime
        ClusterFailover.answered()
        Session.pin(null)
        Session.configureCluster(null)
        Session.token = null
        Session.origin = ""
        client.connectionPool.evictAll()
        client.dispatcher.executorService.shutdown()
        nodes.forEach { it.stop() }
        Dispatchers.resetMain()
    }

    private fun signIn(primary: String, vararg peers: String) {
        Session.origin = primary
        Session.configureCluster(CLUSTER)
        Session.token = TOKEN
        Session.configureNodeOrigins(peers.toList(), primary)
    }

    private fun get(url: String): String =
        client.newCall(Request.Builder().url(url).build()).execute().use { it.request.url.toString() }

    private fun post(url: String) =
        client.newCall(Request.Builder().url(url).post("{}".toRequestBody()).build()).execute().close()

    // ---- Discovery ---------------------------------------------------------

    private fun service(id: String, clusterId: String?, label: String? = null) =
        DiscoveredServer(id = id, name = id, detail = "", clusterId = clusterId, pickerLabel = label)

    @Test fun servicesOfOneClusterAreOneRow() {
        val rows = DiscoveredCluster.group(listOf(
            service("lab1", CLUSTER, "Cinema · 10.42.1.10"), service("other", "cluster-b"),
            service("lab2", CLUSTER, "Cinema · 10.42.1.11"), service("old1", null), service("old2", null),
        ))
        assertEquals(listOf(listOf("lab1", "lab2"), listOf("other"), listOf("old1"), listOf("old2")),
            rows.map { row -> row.nodes.map { it.id } })
        assertEquals("Cinema", rows.first().fallbackTitle)
        assertEquals("old1", rows[2].fallbackTitle)
    }

    /** Every server nobody named reports "plurx", so that answer must not
     *  replace the hostname each one announces. */
    @Test fun serversOnTheDefaultNameAreListedByHostname() {
        val rows = DiscoveredCluster.group(listOf(
            service("one", CLUSTER, "lab1 · 10.42.1.10"), service("two", "cluster-b", "lab2 · 10.42.1.11"),
        ))
        for (reported in listOf("plurx", " PLURX ", "", null)) {
            assertEquals(listOf("lab1", "lab2"), rows.map { it.title(reported) })
            assertNull(chosenServerName(reported))
        }
        assertEquals("Living Room", rows.first().title(" Living Room "))
        val nameless = DiscoveredCluster.group(listOf(service("three", "cluster-c", "plurx · 10.42.1.12"))).single()
        assertEquals("only the address tells it apart", "plurx · 10.42.1.12", nameless.title("plurx"))
    }

    @Test fun onlyAnAddressIsRemovedFromALabel() {
        assertEquals("Cinema", DiscoveredServer.withoutAddress("Cinema · 10.42.1.10"))
        assertEquals("Cinema", DiscoveredServer.withoutAddress("Cinema · fe80::1"))
        assertEquals("Cinema · Upstairs", DiscoveredServer.withoutAddress("Cinema · Upstairs"))
    }

    @Test fun unusableTxtValuesAreAbsent() {
        assertEquals(CLUSTER, DiscoveredServer.txt(mapOf("ID" to " $CLUSTER ".toByteArray()), "id"))
        assertNull(DiscoveredServer.txt(mapOf("id" to null), "id"))
        assertNull(DiscoveredServer.txt(mapOf("id" to " ".toByteArray()), "id"))
        assertNull(DiscoveredServer.txt(mapOf("id" to ByteArray(129) { 'a'.code.toByte() }), "id"))
    }

    @Test fun recoveryAsksTheSavedClusterThenServicesWithoutAnId() {
        val found = listOf(service("old", null), service("other", "cluster-b"), service("lab1", CLUSTER))
        assertEquals(listOf("lab1", "old"), DiscoveredCluster.recoveryOrder(found, "CLUSTER-A").map { it.id })
        assertEquals(found, DiscoveredCluster.recoveryOrder(found, null))
    }

    @Test fun addressesAlreadySignedInThroughAreTriedBeforeDiscoveredOnes() {
        fun at(id: String, address: String?) =
            DiscoveredServer(id = id, name = id, detail = "", clusterId = CLUSTER, address = address)
        val row = DiscoveredCluster("cluster:$CLUSTER", CLUSTER, listOf(
            at("a-rogue", "http://10.42.1.66:32400"), at("b-unresolved", null),
            at("lab2", "http://10.42.1.11:32400"), at("lab3", "http://10.42.1.12:32400"),
        ))
        val held = listOf("http://10.42.1.10:32400", "http://10.42.1.11:32400")
        assertEquals(listOf("http://10.42.1.11:32400", "http://10.42.1.10:32400", "http://10.42.1.66:32400", null, "http://10.42.1.12:32400"),
            row.connectionOrder(held).map { it.address })
        assertEquals(row.nodes, row.connectionOrder(emptyList()))
    }

    // ---- Wire --------------------------------------------------------------

    @Test fun ingressReadsLabelsAndFallsBackToHosts() {
        val labelled = Net.json.decodeFromString<ClusterIngress>(
            """{"node_urls":["http://10.42.1.10:32400"],"nodes":[{"url":"http://10.42.1.10:32400/","label":"lab1"},{"url":"http://10.42.1.11:32400","label":" "},{"label":"no address"}]}""")
        assertEquals(listOf(ClusterNode("http://10.42.1.10:32400", "lab1"), ClusterNode("http://10.42.1.11:32400", "10.42.1.11")),
            labelled.members)
        val older = Net.json.decodeFromString<ClusterIngress>("""{"node_urls":["http://10.42.1.10:32400"]}""")
        assertEquals(listOf(ClusterNode("http://10.42.1.10:32400", "10.42.1.10")), older.members)
        assertEquals(emptyList<ClusterNode>(), Net.json.decodeFromString<ClusterIngress>("""{"node_urls":[],"nodes":[]}""").members)
    }

    @Test fun nodeListIsBoundedAndDeduplicated() {
        val many = (1..12).flatMap { n -> List(2) { ClusterNode("http://10.42.1.$n:32400", "lab$n") } }
        assertEquals((1..8).map { "lab$it" }, ClusterNode.canonical(many).map { it.label })
    }

    @Test fun nodesAreNotPresentedUnlessTheServerSaysSo() {
        assertFalse(Net.json.decodeFromString<Server>("""{"name":"Cinema"}""").present_nodes)
        val server = Net.json.decodeFromString<Server>("""{"instance_id":"$CLUSTER","node_id":"n1","present_nodes":true}""")
        assertTrue(server.present_nodes)
        assertEquals("n1", server.node_id)
    }

    // ---- Trust -------------------------------------------------------------

    @Test fun onlyAnOriginThatNamedTheClusterMayReceiveTheToken() {
        signIn("http://10.42.1.10:32400", "http://10.42.1.11:32400")
        assertTrue("the signed-in origin", Session.mayReceiveToken("http://10.42.1.10:32400"))
        assertFalse(Session.mayReceiveToken("http://10.42.1.11:32400"))
        assertTrue(Session.recordProof("http://10.42.1.11:32400", "CLUSTER-A", CLUSTER))
        assertTrue(Session.mayReceiveToken("http://10.42.1.11:32400"))
        assertFalse(Session.recordProof("http://10.42.1.11:32400", "cluster-b", CLUSTER))
        assertFalse(Session.mayReceiveToken("http://10.42.1.11:32400"))
        assertNull("an impostor is not a media candidate", Session.nextMediaFailoverUrl("/x"))
        Session.recordProof("http://10.42.1.11:32400", CLUSTER, CLUSTER)
        Session.configureCluster("cluster-b")
        assertFalse(Session.mayReceiveToken("http://10.42.1.11:32400"))
        Session.recordProof("http://10.42.1.10:32400", CLUSTER, "cluster-b")
        assertFalse("it named another cluster", Session.mayReceiveToken("http://10.42.1.10:32400"))
    }

    @Test fun aServerWithoutAnIdIsTrustedByItsAddressAlone() {
        Session.origin = "http://10.42.1.10:32400"
        assertTrue(Session.mayReceiveToken("http://10.42.1.10:32400"))
        assertFalse(Session.mayReceiveToken("http://10.42.1.11:32400"))
    }

    @Test fun anotherHostNeverReceivesTheToken() {
        val primary = node(); val provider = node("provider")
        signIn(primary.origin)
        get("${provider.origin}/poster.jpg")
        assertEquals(listOf<String?>(null), provider.seen.map { it.bearer })
    }

    @Test fun theSignedInOriginNeedsNoProbeButAPeerDoes() {
        val primary = node(); val peer = node()
        signIn(primary.origin, peer.origin)
        post("${primary.origin}/api/v1/items/7/progress")
        assertEquals(listOf(Seen("POST", "/api/v1/items/7/progress", "Bearer $TOKEN")), primary.seen.toList())
        get("${peer.origin}/api/v1/files/7/content")
        assertEquals(listOf(Seen("GET", "/api/v1/server", null), Seen("GET", "/api/v1/files/7/content", "Bearer $TOKEN")),
            peer.seen.toList())
    }

    @Test fun aSpellingOfTheSignedInOriginIsTheSameServer() {
        Session.origin = "http://Media1.test:80/"
        assertTrue(Session.isSameServer("http://media1.test"))
        assertFalse(Session.isSameServer("http://media2.test"))
    }

    @Test fun anAddressNowHeldByAnotherServerIsLeftAtLaunch() {
        val stranger = node("cluster-b"); val peer = node()
        signIn(stranger.origin, peer.origin)
        assertTrue(ClusterFailover.reach())
        get("${stranger.origin}/api/v1/libraries")
        assertEquals(emptyList<Seen>(), stranger.api)
        assertEquals(1, peer.api.size)
        assertEquals(peer.origin, Session.origin)
    }

    // ---- Failover ----------------------------------------------------------

    @Test fun aReadMovesTheSessionToTheNextNodeThatIsThisCluster() {
        val primary = node(); val stranger = node("cluster-b"); val peer = node()
        signIn(primary.origin, stranger.origin, peer.origin)
        get("${primary.origin}/api/v1/libraries")
        primary.stop()
        val generation = Session.playbackAuthorization().generation
        // The caller still sees the answer to the request it made.
        assertEquals("${primary.origin}/api/v1/hubs", get("${primary.origin}/api/v1/hubs"))
        assertEquals(peer.origin, Session.origin)
        assertEquals(generation, Session.playbackAuthorization().generation)
        assertEquals(emptyList<Seen>(), stranger.api)
        assertEquals(listOf(Seen("GET", "/api/v1/hubs", "Bearer $TOKEN")), peer.api)
        // A write captured at the old origin follows the session, once.
        post("${primary.origin}/api/v1/items/7/progress")
        assertEquals(1, peer.api.count { it.method == "POST" })
    }

    @Test fun aWriteIsNeverReplayed() {
        val primary = node(); val peer = node()
        signIn(primary.origin, peer.origin)
        get("${primary.origin}/api/v1/libraries")
        primary.stop()
        assertThrows(IOException::class.java) { post("${primary.origin}/api/v1/items/7/progress") }
        assertEquals(emptyList<Seen>(), peer.seen.toList())
        assertEquals(primary.origin, Session.origin)
    }

    @Test fun aLoginNeverReachesAMerelyDiscoveredNode() {
        val chosen = node(); val advertiser = node(); val listed = node()
        signIn(chosen.origin)
        Session.token = null
        chosen.isDown = true
        // It announces and even answers with the right id, but is on no list.
        assertFalse(ClusterFailover.reach())
        assertEquals(emptyList<Seen>(), advertiser.seen.toList())
        assertEquals(chosen.origin, Session.origin)
        Session.configureNodeOrigins(listOf(listed.origin), chosen.origin)
        assertTrue(ClusterFailover.reach())
        assertEquals(listed.origin, Session.origin)
        assertEquals(emptyList<Seen>(), advertiser.seen.toList())
    }

    @Test fun aFruitlessSearchIsRememberedUntilSomethingAnswers() {
        var now = 0L
        ClusterFailover.nanoTime = { now }
        val primary = node(); val stranger = node("cluster-b")
        signIn(primary.origin, stranger.origin)
        fun failingRead() { assertThrows(IOException::class.java) { get("${primary.origin}/api/v1/libraries") } }
        primary.isDown = true
        failingRead(); failingRead()
        assertEquals(1, stranger.seen.size)
        now += 21_000_000_000L
        failingRead()
        assertEquals("it expires", 2, stranger.seen.size)
        primary.isDown = false
        get("${primary.origin}/api/v1/libraries")
        primary.isDown = true
        failingRead()
        assertEquals("a success ends it", 3, stranger.seen.size)
        Session.token = "another-sign-in"
        failingRead()
        assertEquals("a new sign-in starts afresh", 4, stranger.seen.size)
    }

    @Test fun anOpenStreamKeepsTheOrigin() {
        val primary = node(); val peer = node()
        signIn(primary.origin, peer.origin)
        primary.stop()
        Session.holdOrigin().use {
            assertThrows(IOException::class.java) { get("${primary.origin}/api/v1/libraries") }
            assertEquals(primary.origin, Session.origin)
            assertEquals("${peer.origin}/x", Session.nextMediaFailoverUrl("/x"))
        }
        get("${primary.origin}/api/v1/libraries")
        assertEquals(peer.origin, Session.origin)
    }

    @Test fun aPinnedNodeIsTheOnlyOneAndIsNamedWhenItFails() {
        val primary = node(); val peer = node(presentsNodes = true)
        signIn(primary.origin, peer.origin)
        Session.pin(ClusterNode(primary.origin, "lab1"))
        assertNull(Session.nextMediaFailoverUrl("/x"))
        primary.stop()
        val failure = assertThrows(IOException::class.java) { get("${primary.origin}/api/v1/libraries") }
        assertTrue(failure.message.orEmpty().startsWith("lab1 didn't answer."))
        // The other node is only asked, publicly, whether pins still count.
        assertEquals(listOf(Seen("GET", "/api/v1/server", null)), peer.seen.toList())
        assertEquals("lab1", Session.pinnedNode()?.label)
        Session.pin(null)
        get("${primary.origin}/api/v1/libraries")
        assertEquals(peer.origin, Session.origin)
    }

    @Test fun aPinOnADeadNodeIsLiftedWhenTheServerStoppedPresentingNodes() {
        val pinned = node(); val stranger = node("cluster-b"); val peer = node(presentsNodes = false)
        signIn(pinned.origin, stranger.origin, peer.origin)
        Session.pin(ClusterNode(pinned.origin, "lab1"))
        pinned.stop()
        get("${pinned.origin}/api/v1/libraries")
        assertNull(Session.pinnedNode())
        assertEquals(peer.origin, Session.origin)
        assertEquals(emptyList<Seen>(), stranger.api)
        assertEquals(listOf(Seen("GET", "/api/v1/libraries", "Bearer $TOKEN")), peer.api)
    }

    @Test fun aPinIsInForceOnlyWhileNodesArePresented() {
        val pin = ClusterNode("http://10.42.1.10:32400", "lab1")
        assertNull(SavedCluster(pinnedNode = pin, presentNodes = false).pinInForce)
        assertEquals(pin, SavedCluster(pinnedNode = pin, presentNodes = true).pinInForce)
    }

    @Test fun cleartextNeverStandsInForHttps() {
        signIn("https://media1.test", "http://10.42.1.11:32400", "https://media2.test")
        val generation = Session.playbackAuthorization().generation
        assertEquals(listOf("https://media2.test"), Session.failoverCandidates("https://media1.test", generation))
        Session.recordProof("http://10.42.1.11:32400", CLUSTER, CLUSTER)
        assertFalse(Session.moveOrigin("https://media1.test", "http://10.42.1.11:32400", generation))
    }

    private companion object {
        const val CLUSTER = "cluster-a"
        const val TOKEN = "fixture-token"
    }
}
