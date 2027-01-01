package tv.plurx.app.data

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.MediaType.Companion.toMediaType
import tv.plurx.app.BuildConfig

internal class SharedSharingManagementClient private constructor(private val auth: Session.PlaybackAuthorization, private val transport: OkHttpClient) {
    fun requireCurrent() { require(Session.playbackAuthorization() == auth && !auth.token.isNullOrEmpty()) }
    private fun id(value: String): String { require(PlaybackFileContext.canonicalUuid(value)); return value }
    private suspend fun request(path: String, method: String = "GET", body: JsonObject? = null, after: String? = null): JsonElement = withContext(Dispatchers.IO) {
        requireCurrent()
        val builder = auth.origin.toHttpUrl().newBuilder().encodedPath("/api/v1/$path")
        if (after != null) builder.addQueryParameter("after", id(after))
        val url = builder.build()
        val request = Request.Builder().url(url).header("Authorization", "Bearer ${auth.token}")
        val payload = body?.toString()?.toByteArray()?.also { require(it.size <= 131_072) { "Sharing update exceeds the server’s 128 KiB mutation limit. No request was sent." } }?.toRequestBody("application/json".toMediaType())
        request.method(method, payload)
        transport.newCall(request.build()).execute().use { response ->
            requireCurrent(); require(response.request.url == url && response.priorResponse == null)
            if (response.code == 401 || response.code == 403) SharedSharingSecretDraft.retireAuthorization(auth.generation)
            val source = requireNotNull(response.body).source()
            val limit = if (path == "libraries" || path == "users" || path == "sharing/imports" || path.endsWith("/assignments")) 4_194_304L else 131_072L
            source.request(limit + 1); val bytes = source.buffer.readByteArray(source.buffer.size.coerceAtMost(limit + 1))
            require(bytes.size <= limit)
            val text = bytes.toString(Charsets.UTF_8)
            if (!response.isSuccessful) {
                if (response.code == 409 && path.endsWith("/limits")) throw RefusalException(409, "limits_conflict", "Reload limits", null)
                throw (parseRefusal(response.code, text) ?: IllegalStateException("Server returned ${response.code}"))
            }
            Json.parseToJsonElement(text)
        }
    }
    suspend fun defaults(value: SharedDefaults? = null): SharedDefaults {
        val body = value?.let { Json.encodeToJsonElement(it).jsonObject }
        return json.decodeFromJsonElement(request("sharing/limits", if (body == null) "GET" else "PUT", body))
    }

    suspend fun limits(id: String, source: Boolean, update: JsonObject? = null): ShareLimitsReply {
        val path = shareLimitsPath(id, source)
        return json.decodeFromJsonElement(request(path, if (update == null) "GET" else "PUT", update))
    }

    suspend fun libraries(): List<SharedSharingLocalLibrary> = json.decodeFromJsonElement<List<SharedSharingLocalLibrary>>(request("libraries")).also {
        require(it.size <= 4096 && it.map { row -> row.id }.toSet().size == it.size && it.all { row -> row.id >= 0 })
    }.filter { it.kind in listOf("movies", "shows") }
    suspend fun viewers(): List<SharedSharingViewer> = json.decodeFromJsonElement<List<SharedSharingViewer>>(request("users")).also {
        require(it.size <= 4096 && it.map { row -> row.id }.toSet().size == it.size && it.all { row -> row.id >= 0 })
    }
    private fun decodeImport(wire: JsonElement): SharedSharingImport = json.decodeFromJsonElement<SharedSharingImport>(wire).also { it.validate() }
    /** A row of an import kind the app does not manage (null pairing code) is
     *  kept read-only; any other row that fails its shape fails the list. */
    suspend fun imports(): SharedSharingImports {
        val wire = request("sharing/imports").jsonObject.getValue("imports").jsonArray
        require(wire.size <= 32)
        val managed = mutableListOf<SharedSharingImport>(); val unmanaged = mutableListOf<SharedSharingUnmanagedImport>()
        for (row in wire) {
            if (row is JsonObject && row["pairing_code"] is JsonNull) unmanaged += SharedSharingUnmanagedImport.from(row)
            else managed += decodeImport(row)
        }
        val ids = managed.map { it.`import`.id } + unmanaged.map { it.id }
        require(ids.toSet().size == ids.size)
        return SharedSharingImports(managed, unmanaged)
    }
    data class ExportPage(val rows: List<SharedSharingExport>, val next: String?)
    suspend fun exports(after: String? = null): ExportPage {
        val wire = request("sharing/exports", after = after).jsonObject
        val rows = wire.getValue("exports").jsonArray.map { value ->
            val objectValue = value.jsonObject
            objectValue.getValue("library_ids").jsonArray.forEach { require(it.jsonPrimitive.isString) }
            json.decodeFromJsonElement<SharedSharingExport>(objectValue).also { it.validate() }
        }
        require(rows.size <= 32 && rows.map { it.grant.id }.toSet().size == rows.size)
        val next = wire["next"]?.takeUnless { it == JsonNull }?.jsonPrimitive?.let { require(it.isString); id(it.content) }
        require(next == null || next != after); return ExportPage(rows, next)
    }
    private fun invitation(value: String): String {
        require(SharedSharingValidation.invitation(value)) { "Paste a valid Cinema invitation." }; return value
    }
    /** [olderRecipient]: the other Cinema refuses an invitation with more than four servers. */
    suspend fun invite(libraries: List<String>, ttlSeconds: Long = 86400, olderRecipient: Boolean = false): SharedSharingInvitation {
        SharedSharingValidation.ids(libraries); require(libraries.isNotEmpty() && ttlSeconds in 1..604800)
        val wire = request("sharing/invitations", "POST", buildJsonObject {
            put("library_ids", JsonArray(libraries.map(::JsonPrimitive))); put("ttl_seconds", ttlSeconds)
            if (olderRecipient) put("older_recipient", true)
        })
        return json.decodeFromJsonElement<SharedSharingInvitation>(wire).also { id(it.id); invitation(it.invitation) }
    }
    data class NetworkShare(val fqdn: String, val url: String)
    /** What Cinema did with one Tailscale share and its saved API key. */
    data class ShareOutcome(val fqdn: String, val outcome: String) {
        val accepted: Boolean get() = outcome == "accepted" || outcome == "already_shared"
        val reason: String get() = when (outcome) {
            "accepted" -> "Cinema authorized this Tailscale connection, but the other Cinema still does not answer. Check that it is running with sharing turned on."
            "already_shared" -> "This Tailscale share was already accepted, but the other Cinema still does not answer. Check that it is running. If another person in your tailnet accepted the share, ask for a fresh invitation."
            "no_key" -> "No Tailscale API key is saved, so Cinema can’t authorize this connection for you."
            "key_refused" -> "Tailscale refused the saved API key. It may have expired. Replace it, or use the link."
            "different_account" -> "The saved API key belongs to a different Tailscale account than the one this Cinema connects with, so Cinema did not use it."
            "account_unconfirmed" -> "Cinema couldn’t confirm that the saved API key and this Cinema’s Tailscale device belong to the same user, so it did not use the key."
            "not_connected" -> "This Cinema isn’t connected to Tailscale yet, so it can’t authorize the connection."
            "refused" -> "Tailscale refused this share. It may have expired, been used already, or be meant for someone else. If the link doesn’t work either, ask for a fresh invitation."
            "unexpected_device" -> "The invitation’s link added a different device to your Tailscale network than the one it names. Check with the other owner, and remove that device in Tailscale if you don’t recognize it."
            "holder_unreachable" -> "The server that keeps your Tailscale API key did not answer, so Cinema couldn’t authorize this connection."
            "holder_outdated" -> "The server that keeps your Tailscale API key runs an older Cinema version. Update it so Cinema can authorize connections for you."
            "rate_limited" -> "Tailscale or the server that keeps the key is limiting requests. Wait a minute and try again, or use the link."
            "unavailable" -> "Cinema couldn’t reach Tailscale to authorize this connection."
            "outcome_unknown" -> "Tailscale did not confirm whether it authorized this connection."
            else -> "Cinema couldn’t authorize this connection for you."
        }
    }
    data class Connection(val shares: List<NetworkShare>, val connected: Boolean, val acceptance: List<ShareOutcome> = emptyList()) {
        /** The shares whose link may still work. A link Tailscale accepted,
         *  even for another device, works only once. */
        val links: List<NetworkShare> get() = shares.filter { share -> acceptance.none { it.fqdn == share.fqdn && (it.accepted || it.outcome == "unexpected_device") } }
        /** Why shares are not connected, each reason once. An accepted share
         *  has one only when the other Cinema is [late] to answer. */
        fun reasons(late: Boolean): List<String> = acceptance.filter { late || !it.accepted }.map { it.reason }.distinct()
    }
    /** Check an invitation the administrator just accepted, letting Cinema
     *  authorize its Tailscale shares. A server from before that refuses the
     *  request; it is then asked as before and the links are used. */
    suspend fun acceptConnection(value: String): Connection {
        val body = buildJsonObject { put("invitation", invitation(value)); put("probe", true); put("accept", true) }
        val wire = try { request("sharing/connection", "POST", body) }
        catch (refused: RefusalException) { if (refused.status != 400) throw refused; return connection(value) }
        return parseConnection(wire.jsonObject)
    }
    suspend fun connection(value: String, probe: Boolean = false): Connection =
        parseConnection(request("sharing/connection", "POST", buildJsonObject { put("invitation", invitation(value)); put("probe", probe) }).jsonObject)
    private fun parseConnection(wire: JsonObject): Connection {
        val shares = wire.getValue("network").jsonArray.map { item ->
            val row = item.jsonObject
            val url = row.getValue("invite_url").jsonPrimitive.content
            require(url.matches(Regex("^https://login\\.tailscale\\.com/admin/invite/[A-Za-z0-9_-]{1,256}$")))
            NetworkShare(row.getValue("ts_fqdn").jsonPrimitive.content, url)
        }
        require(shares.map { it.fqdn }.toSet().size == shares.size)
        val acceptance = wire["acceptance"]?.takeUnless { it == JsonNull }?.jsonArray.orEmpty().map { item ->
            ShareOutcome(item.jsonObject.getValue("ts_fqdn").jsonPrimitive.content, item.jsonObject.getValue("outcome").jsonPrimitive.content)
        }
        return Connection(shares, wire.getValue("connected").jsonPrimitive.boolean, acceptance)
    }
    suspend fun authorizeNetwork(token: String) {
        require(request("sharing/network-authorization", "PUT", buildJsonObject { put("token", token) }).jsonObject.getValue("configured").jsonPrimitive.boolean)
    }
    suspend fun importSource(value: String): SharedSharingImport = decodeImport(request("sharing/imports", "POST", buildJsonObject { put("invitation", invitation(value)) }))
    suspend fun rePair(row: SharedSharingImportSummary, value: String): SharedSharingImport {
        require(row.lifecycle_generation >= 1)
        return decodeImport(request("sharing/imports/${id(row.id)}/re-pair", "POST", buildJsonObject {
            put("expected_lifecycle_generation", row.lifecycle_generation); put("invitation", invitation(value))
        })).also { require(it.`import`.id == row.id && it.`import`.source_server_id == row.source_server_id && it.`import`.catalogue_epoch == row.catalogue_epoch) }
    }
    suspend fun rotate(row: SharedSharingImportSummary): SharedSharingImport {
        require(row.state == "active") { "Source must be active to rotate its credential." }
        return decodeImport(request("sharing/imports/${id(row.id)}/rotate", "POST", buildJsonObject {})).also { require(it.`import`.id == row.id && it.`import`.source_server_id == row.source_server_id && it.`import`.catalogue_epoch == row.catalogue_epoch) }
    }
    private suspend fun mutation(path: String, method: String, body: JsonObject? = null, resultKey: String = "updated") {
        require(request(path, method, body).jsonObject.getValue(resultKey).jsonPrimitive.boolean)
    }
    suspend fun approve(row: SharedSharingExport, enteredCode: String) {
        row.validate(); require(SharedSharingValidation.code(enteredCode) && enteredCode == row.pairing_code) { "Enter the matching 16-character pairing code shown on the importing server." }
        mutation("sharing/exports/${id(row.grant.id)}/approve", "POST", buildJsonObject {
            put("expected_mutation_generation", row.grant.mutation_generation); put("pairing_code", enteredCode)
        })
    }
    suspend fun scope(row: SharedSharingExport, libraries: List<String>) {
        row.validate(); SharedSharingValidation.ids(libraries)
        mutation("sharing/exports/${id(row.grant.id)}/libraries", "PUT", buildJsonObject {
            put("expected_mutation_generation", row.grant.mutation_generation); put("library_ids", JsonArray(libraries.map(::JsonPrimitive)))
        })
    }
    suspend fun cancelInvitation(value: String) { mutation("sharing/invitations/${id(value)}", "DELETE", resultKey = "cancelled") }
    suspend fun revoke(value: String) { mutation("sharing/exports/${id(value)}", "DELETE", resultKey = "revoked") }
    suspend fun disconnect(value: String) { mutation("sharing/imports/${id(value)}", "DELETE", resultKey = "disabled") }
    suspend fun endpoints(): SharedSharingEndpointManifest? {
        val wire = request("sharing/endpoints").jsonObject["manifest"]?.takeUnless { it == JsonNull } ?: return null
        return json.decodeFromJsonElement<SharedSharingEndpointManifest>(wire).also {
            require(it.revision >= 0 && it.endpoints.isNotEmpty()); it.endpoints.forEach { endpoint -> endpoint.validate() }
        }
    }
    private fun endpointBody(endpoints: List<SharedSharingEndpoint>): JsonArray {
        require(endpoints.isNotEmpty()); endpoints.forEach { it.validate() }
        return JsonArray(endpoints.map { endpoint -> buildJsonObject {
            put("ipv4", endpoint.ipv4); put("ipv6", endpoint.ipv6?.let(::JsonPrimitive) ?: JsonNull)
            put("ts_fqdn", endpoint.ts_fqdn); put("port", endpoint.port); put("spki_sha256", endpoint.spki_sha256)
        } })
    }
    suspend fun saveManifest(expectedRevision: Long, endpoints: List<SharedSharingEndpoint>) {
        require(expectedRevision in 0 until Long.MAX_VALUE)
        mutation("sharing/endpoints", "PUT", buildJsonObject { put("expected_revision", expectedRevision); put("endpoints", endpointBody(endpoints)) })
    }
    suspend fun saveSourceEndpoints(row: SharedSharingImportSummary, endpoints: List<SharedSharingEndpoint>, confirmNewPins: Boolean) {
        require(row.endpoint_generation in 1 until Long.MAX_VALUE && row.state in listOf("claiming", "pending", "active"))
        val oldPins = row.endpoints.map { it.spki_sha256 }.toSet()
        require(confirmNewPins || endpoints.all { it.spki_sha256 in oldPins }) { "Review and explicitly confirm every new TLS pin before saving." }
        mutation("sharing/imports/${id(row.id)}/endpoints", "PUT", buildJsonObject {
            put("expected_endpoint_generation", row.endpoint_generation); put("endpoints", endpointBody(endpoints)); put("confirm_new_pins", confirmNewPins)
        })
    }
    suspend fun assignments(row: SharedSharingImportSummary): SharedSharingAssignmentSnapshot {
        val wire = request("sharing/imports/${id(row.id)}/assignments")
        wire.jsonObject.getValue("assignments").jsonArray.forEach { require(it.jsonObject.getValue("library_id").jsonPrimitive.isString) }
        return json.decodeFromJsonElement<SharedSharingAssignmentSnapshot>(wire).also { it.validate(row) }
    }
    suspend fun sourceLibraries(row: SharedSharingImportSummary): SharedSharingSourceLibrariesSnapshot {
        require(row.state == "active")
        val wire = request("sharing/imports/${id(row.id)}/libraries")
        wire.jsonObject.getValue("libraries").jsonArray.forEach { require(it.jsonObject.getValue("library_id").jsonPrimitive.isString) }
        return json.decodeFromJsonElement<SharedSharingSourceLibrariesSnapshot>(wire).also { it.validate(row) }
    }
    suspend fun saveAssignments(snapshot: SharedSharingAssignmentSnapshot, row: SharedSharingImportSummary, groups: List<SharedSharingAssignmentGroup>) {
        snapshot.validate(row); SharedSharingValidation.assignments(groups)
        mutation("sharing/imports/${id(row.id)}/assignments", "PUT", buildJsonObject {
            put("expected_assignment_generation", snapshot.expected_assignment_generation)
            put("assignments", JsonArray(groups.map { group -> buildJsonObject {
                put("library_id", group.library_id); put("user_ids", JsonArray(group.user_ids.map(::JsonPrimitive)))
            } }))
        })
    }
    companion object {
        private val json = Json { ignoreUnknownKeys = true }
        fun create(): SharedSharingManagementClient {
            val auth = Session.playbackAuthorization(); require(Session.canonicalOrigin(auth.origin) != null && !auth.token.isNullOrEmpty())
            return SharedSharingManagementClient(auth, Net.capturedReceiptClient(auth, Net.profileClient(requireNotNull(auth.token))))
        }
        fun forTest(transport: OkHttpClient): SharedSharingManagementClient {
            check(BuildConfig.DEBUG); val auth = Session.playbackAuthorization()
            require(Session.canonicalOrigin(auth.origin) != null && !auth.token.isNullOrEmpty()); return SharedSharingManagementClient(auth, Net.capturedReceiptClient(auth, transport))
        }
    }
}
