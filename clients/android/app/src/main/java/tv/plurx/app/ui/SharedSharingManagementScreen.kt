package tv.plurx.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.input.PasswordVisualTransformation
import kotlinx.coroutines.delay
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import tv.plurx.app.data.*
import tv.plurx.app.ui.components.TvButton as Button
import tv.plurx.app.ui.components.TvTextButton as TextButton
import tv.plurx.app.ui.components.safeDisplayInsets
import tv.plurx.app.ui.components.tvFocusRing

@Composable
internal fun SharedSharingManagementScreen(onBack: () -> Unit) {
    val secrets = remember { SharedSharingSecretDraft() }
    val draftRevision by secrets.invalidations.collectAsState()
    val draft = remember(draftRevision) { secrets.snapshot() }
    var libraries by remember { mutableStateOf<List<SharedSharingLocalLibrary>>(emptyList()) }
    var imports by remember { mutableStateOf<List<SharedSharingImport>>(emptyList()) }
    var unmanagedImports by remember { mutableStateOf<List<SharedSharingUnmanagedImport>>(emptyList()) }
    var exports by remember { mutableStateOf<List<SharedSharingExport>>(emptyList()) }
    var manifest by remember { mutableStateOf<SharedSharingEndpointManifest?>(null) }
    var selected by remember { mutableStateOf<Set<String>>(emptySet()) }
    var olderRecipient by remember { mutableStateOf(false) }
    var nextExport by remember { mutableStateOf<String?>(null) }
    val cursors = remember { mutableSetOf<String>() }
    var invitationId by remember { mutableStateOf<String?>(null) }
    var editingExport by remember { mutableStateOf<SharedSharingExport?>(null) }
    var editingImport by remember { mutableStateOf<SharedSharingImport?>(null) }
    var editingEndpoints by remember { mutableStateOf<SharedSharingEndpointTarget?>(null) }
    var confirmation by remember { mutableStateOf<Pair<String, suspend (SharedSharingManagementClient) -> Unit>?>(null) }
    var message by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val networkSecrets = remember { SharedSharingSecretDraft() }
    val networkDraftRevision by networkSecrets.invalidations.collectAsState()
    val networkDraft = remember(networkDraftRevision) { networkSecrets.snapshot() }
    val uriHandler = LocalUriHandler.current
    var networkLinks by remember { mutableStateOf<List<SharedSharingManagementClient.NetworkShare>>(emptyList()) }
    var networkReasons by remember { mutableStateOf<List<String>>(emptyList()) }
    var networkWaiting by remember { mutableStateOf(false) }
    suspend fun run(operation: suspend (SharedSharingManagementClient) -> Unit) {
        if (secrets.snapshot() == null || busy) return
        busy = true
        try { operation(SharedSharingManagementClient.create()) }
        catch (failure: Exception) { if (failure is CancellationException) throw failure; message = "${failure.message ?: "Management request failed"}. Refresh current generations before retrying explicitly." }
        finally { networkWaiting = false; networkLinks = emptyList(); busy = false }
    }
    // `accept` only for the administrator's own Import: it lets Cinema accept
    // the invitation's Tailscale shares with the saved key.
    suspend fun connect(client: SharedSharingManagementClient, value: String, revision: Long, accept: Boolean = false): Boolean {
        if (!value.startsWith("cinema-connect-v1:")) return true
        val first = if (accept) client.acceptConnection(value) else client.connection(value)
        var connection = first
        if (!secrets.accepts(revision)) return false
        if (!connection.connected && connection.shares.isNotEmpty()) {
            val authorize = "Authorize the private connection using the importing Cinema server's Tailscale account. Import continues automatically."
            networkLinks = first.links; networkReasons = first.reasons(late = false); networkWaiting = true
            message = if (networkLinks.isEmpty()) "Connecting to the other Cinema. Import continues automatically." else authorize
            repeat(100) { attempt ->
                // An accepted share connects within seconds. After that, say
                // what to check.
                if (attempt == 10) networkReasons = first.reasons(late = true)
                delay(3000)
                if (!networkWaiting || !secrets.accepts(revision)) return false
                connection = client.connection(value, probe = true)
                if (connection.connected) { networkWaiting = false; networkLinks = emptyList(); return true }
            }
            networkWaiting = false; networkLinks = emptyList()
            error(if (first.links.isEmpty()) "The other Cinema did not answer. Check that it is running, then retry this invitation" else "Private connection is not ready. Finish Tailscale authorization and retry this invitation.")
        }
        return secrets.accepts(revision)
    }
    suspend fun load() = run { client ->
        val local = client.libraries(); val imported = client.imports(); val page = client.exports(); val endpoints = client.endpoints()
        client.requireCurrent(); if (secrets.snapshot() != null) {
            libraries = local; imports = imported.managed; unmanagedImports = imported.unmanaged; exports = page.rows; nextExport = page.next; cursors.clear(); manifest = endpoints; message = "Current management snapshot loaded."
        }
    }
    DisposableEffect(secrets) { onDispose { networkWaiting = false; networkLinks = emptyList(); networkSecrets.leave(); secrets.leave() } }
    LaunchedEffect(draftRevision) {
        if (secrets.snapshot() == null) { networkWaiting = false; networkLinks = emptyList(); imports = emptyList(); unmanagedImports = emptyList(); exports = emptyList(); invitationId = null; editingExport = null; editingImport = null; editingEndpoints = null; confirmation = null }
    }
    val policies = remember(draft != null, Session.playbackAuthorization().generation) { PlaybackPolicyState() }
    LaunchedEffect(Unit) { load() }
    BackHandler { secrets.leave(); onBack() }
    Column(Modifier.fillMaxSize().windowInsetsPadding(safeDisplayInsets()).verticalScroll(rememberScrollState()).padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        val entry = remember { FocusRequester() }
        val back = remember { FocusRequester() }
        tv.plurx.app.ui.components.RequestInitialFocus(back, reinforce = false)
        TextButton(modifier = Modifier.focusRequester(back).focusProperties { if (policies.draft != null) down = entry },
            onClick = { secrets.leave(); onBack() }) { Text("Back") }
        Text("Sharing management", style = MaterialTheme.typography.headlineMedium)
        if (draft == null) Text("Sharing authorization changed or was refused. Leave and reopen management.")
        else {
            Text("Private network", style = MaterialTheme.typography.titleLarge)
            Text("Connect this server's Tailscale account once. The API key is encrypted on this server and never shared with recipients.")
            TextButton(onClick = { uriHandler.openUri("https://login.tailscale.com/admin/settings/keys") }) { Text("Create a Tailscale user API key") }
            OutlinedTextField(value = networkDraft?.invitation ?: "", onValueChange = { networkSecrets.edit(invitation = it) }, label = { Text("Tailscale API key") }, visualTransformation = PasswordVisualTransformation(), modifier = Modifier.fillMaxWidth())
            Button(enabled = !busy && !networkDraft?.invitation.isNullOrEmpty(), onClick = { scope.launch {
                val requested = networkSecrets.snapshot() ?: return@launch
                networkSecrets.clear(requested.revision)
                run { client -> client.authorizeNetwork(requested.invitation); client.requireCurrent(); message = "Tailscale account connected on this Cinema server." }
            } }) { Text("Connect Tailscale account") }
            if (networkWaiting) {
                networkReasons.forEach { Text(it) }
                Text(if (networkLinks.isEmpty()) (if (networkReasons.isEmpty()) "Cinema authorized the Tailscale connection with the saved API key. " else "") + "Import continues automatically when it can connect." else "Authorize with the Tailscale account used by the importing Cinema server. Import continues automatically.")
                networkLinks.forEach { share -> TextButton(onClick = { uriHandler.openUri(share.url) }) { Text("Authorize connection to ${share.fqdn}") } }
                TextButton(onClick = { networkWaiting = false; networkLinks = emptyList() }) { Text("Cancel connection") }
            }
            PlaybackDefaults(entry, policies)
            Text("Libraries shared with you", style = MaterialTheme.typography.titleLarge)
            Text("From other Cinemas. Choose who on this server can watch each one.")
            imports.forEach { row ->
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(row.`import`.source_name, style = MaterialTheme.typography.titleMedium)
                    LimitPill(if (row.`import`.state == "active") "Active" else row.`import`.state, tone = LimitTone.Good.takeIf { row.`import`.state == "active" })
                }
                if (row.`import`.state == "active") key(row.`import`.id) {
                    ImportScopeSummary(row.`import`)
                    ShareLimitsRow(row.`import`.id, row.`import`.source_name, false, policies,
                        before = {
                            TextButton(enabled = !busy && row.`import`.state == "active", onClick = { editingImport = row }) { Text("Viewers") }
                        },
                        after = {
                            TextButton(enabled = !busy, onClick = { confirmation = "Disconnect ${row.`import`.source_name}" to { client -> client.disconnect(row.`import`.id); client.requireCurrent() } }) { Text("Delete") }
                        })
                } else {
                    TextButton(enabled = !busy, onClick = { confirmation = "Disconnect ${row.`import`.source_name}" to { client -> client.disconnect(row.`import`.id); client.requireCurrent() } }) { Text("Delete") }
                }
                tv.plurx.app.ui.components.Disclosure("Connection details") {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("${row.`import`.source_server_id} · ${row.`import`.catalogue_epoch}")
                Text("${row.`import`.state} · Pairing code: ${row.pairing_code}")
                Text("Compare this code with the exporting server before approval.")
                SharedSharingEndpointSummary(row.`import`.endpoints)
                TextButton(enabled = !busy && row.`import`.state in listOf("claiming", "pending", "active"), onClick = { editingEndpoints = SharedSharingEndpointTarget.Source(row.`import`) }) { Text("Edit Source endpoints") }
                Text("Lifecycle ${row.`import`.lifecycle_generation} · Assignments ${row.`import`.assignment_generation} · Endpoints ${row.`import`.endpoint_generation}")
                TextButton(enabled = !busy && row.`import`.state == "active", onClick = { scope.launch { run { client ->
                    val result = client.rotate(row.`import`); client.requireCurrent(); if (secrets.snapshot() != null) { imports = imports.filterNot { it.`import`.id == result.`import`.id } + result; message = "Credential rotation completed." }
                } } }) { Text("Rotate credential") }
                TextButton(enabled = !busy && draft.invitation.isNotEmpty(), onClick = { scope.launch {
                    val requested = secrets.snapshot() ?: return@launch
                    run { client ->
                        if (!connect(client, requested.invitation, requested.revision)) return@run
                        val result = client.rePair(row.`import`, requested.invitation); client.requireCurrent()
                        if (secrets.snapshot() != null) { imports = imports.filterNot { it.`import`.id == result.`import`.id } + result; secrets.clear(requested.revision); message = "Source re-paired. Compare current pairing code." }
                    }
                } }) { Text("Re-pair using entered invitation") }
                    }
                }
            }
            // Read-only: the app shows that the import exists, so it is neither
            // mistaken for lost nor imported twice, but offers no action it
            // could not check first.
            unmanagedImports.forEach { row ->
                Text(row.sourceName ?: "Imported Source", style = MaterialTheme.typography.titleMedium)
                row.state?.let { Text(it) }
                Text("This app can’t manage this imported Source. Manage it from the web app. Your other Sources are unaffected.")
            }
            if (imports.isEmpty() && unmanagedImports.isEmpty()) Text("No imported Sources.")
            Text("Libraries you are sharing", style = MaterialTheme.typography.titleLarge)
            Text("With other Cinemas. Each one sees only the libraries you choose.")
            exports.forEach { row ->
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(row.recipient_name, style = MaterialTheme.typography.titleMedium)
                    LimitPill(if (row.grant.state == "active") "Sharing" else row.grant.state,
                        tone = LimitTone.Good.takeIf { row.grant.state == "active" })
                }
                val names = libraries.filter { it.id.toString() in row.library_ids }.map { it.name }
                val count = row.library_ids.size
                Text("$count " + (if (count == 1) "library" else "libraries") +
                    if (names.isEmpty()) "" else names.joinToString(", ", " · "))
                @Composable
                fun librariesAction() {
                    TextButton(onClick = { editingExport = row }) { Text("Libraries") }
                }
                @Composable
                fun deleteAction() {
                    TextButton(enabled = !busy, onClick = { confirmation = "Revoke ${row.recipient_name}" to { client -> client.revoke(row.grant.id); client.requireCurrent() } }) { Text("Delete") }
                }
                if (row.grant.state == "active") key(row.grant.id) {
                    ShareLimitsRow(row.grant.id, row.recipient_name, true, policies,
                        before = { librariesAction() }, after = { deleteAction() })
                } else {
                    librariesAction()
                    deleteAction()
                }
            }
            nextExport?.let { cursor -> TextButton(enabled = !busy, onClick = { scope.launch { run { client ->
                require(cursor !in cursors); val page = client.exports(cursor); client.requireCurrent()
                if (secrets.snapshot() != null && nextExport == cursor) { cursors += cursor; val known = exports.map { it.grant.id }.toSet(); exports += page.rows.filter { it.grant.id !in known }; nextExport = page.next?.takeUnless { it in cursors } }
            } } }) { Text("Load more recipients") } }
            Text("Invitations", style = MaterialTheme.typography.titleLarge)
            Text("Select this server's movie/show libraries. An invitation grants no access until the recipient's pairing code is explicitly approved.")
            libraries.forEach { library ->
                Row {
                    Checkbox(checked = library.id.toString() in selected, onCheckedChange = { value ->
                        selected = if (value) selected + library.id.toString() else selected - library.id.toString(); secrets.edit()
                    }, modifier = Modifier.tvFocusRing())
                    Text(library.name, Modifier.padding(top = 12.dp))
                }
            }
            val offersOlder = (manifest?.endpoints?.size ?: 0) > 4
            if (offersOlder) {
                Row {
                    Checkbox(checked = olderRecipient, onCheckedChange = { olderRecipient = it }, modifier = Modifier.tvFocusRing())
                    Text("The other Cinema is an older version", Modifier.padding(top = 12.dp))
                }
                Text("Older versions refuse an invitation with more than four servers. Check this only if they can’t open the invitation: it then names four of this Cinema’s ${manifest?.endpoints?.size}.")
            }
            Button(enabled = !busy && selected.isNotEmpty(), onClick = { scope.launch {
                val requested = secrets.snapshot() ?: return@launch; val selection = selected.sorted()
                run { client ->
                    val result = client.invite(selection, olderRecipient = offersOlder && olderRecipient); client.requireCurrent()
                    if (secrets.snapshot() != null) {
                        invitationId = result.id
                        if (secrets.accepts(requested.revision)) secrets.edit(invitation = result.invitation, packedQr = result.invitation_qr)
                        message = "Invitation created. Compare recipient pairing codes before approval. A newer edit is preserved."
                    }
                }
            } }) { Text("Create one-day invitation") }
            SharedSharingInvitationTools(secrets, draft, invitationId, busy)
            Text("Invitation material is transient and clears on leaving or account changes.")
            invitationId?.let { id -> TextButton(enabled = !busy, onClick = { confirmation = "Cancel invitation" to { client -> client.cancelInvitation(id); client.requireCurrent(); if (secrets.snapshot() != null) { secrets.snapshot()?.let { secrets.clear(it.revision) }; invitationId = null } } }) { Text("Cancel this invitation") } }
            Button(enabled = !busy && draft.invitation.isNotEmpty(), onClick = { scope.launch {
                val requested = secrets.snapshot() ?: return@launch
                run { client ->
                    if (!connect(client, requested.invitation, requested.revision, accept = true)) return@run
                    val result = client.importSource(requested.invitation); client.requireCurrent()
                    if (secrets.snapshot() != null) { imports = imports.filterNot { it.`import`.id == result.`import`.id } + result; secrets.clear(requested.revision); message = "Source imported. Compare pairing code with the exporting server." }
                }
            } }) { Text("Import entered invitation") }
            Text("This server's endpoints", style = MaterialTheme.typography.titleLarge)
            manifest?.let { Text("Revision ${it.revision}"); SharedSharingEndpointSummary(it.endpoints) } ?: Text("No configured endpoint manifest.")
            TextButton(enabled = !busy, onClick = { editingEndpoints = SharedSharingEndpointTarget.Server }) { Text("Edit this server’s endpoints") }
            TextButton(enabled = !busy, onClick = { scope.launch { load() } }) { Text("Refresh management") }
            Text(message)
        }
    }
    confirmation?.let { action -> AlertDialog(onDismissRequest = { confirmation = null }, title = { Text(action.first) }, text = { Text("This changes access for this recipient or Source. Sharing enablement is unchanged.") },
        confirmButton = { Button(enabled = !busy, onClick = { confirmation = null; scope.launch { run { client -> action.second(client); if (secrets.snapshot() != null) message = "Access change saved. Refresh management for current state." } } }) { Text("Confirm") } },
        dismissButton = { TextButton(onClick = { confirmation = null }) { Text("Cancel") } }) }
    editingEndpoints?.let { target -> SharedSharingEndpointEditor(target, onDone = { editingEndpoints = null }) }
    editingImport?.let { row -> SharedSharingAssignmentEditor(row.`import`, onDone = { editingImport = null }) }
    editingExport?.let { row -> SharedSharingExportEditor(row, libraries, onDone = { editingExport = null }) }
}

/** Use the same generation-checked admin data as Viewers. The viewer catalogue can be a subset. */
@Composable
private fun ImportScopeSummary(row: SharedSharingImportSummary) {
    val generation = Session.playbackAuthorization().generation
    val summary = key(row, generation) {
        produceState<String?>(null) {
            value = catchingUnlessCancelled {
                val client = SharedSharingManagementClient.create()
                val libraries = client.sourceLibraries(row).libraries
                val viewers = client.assignments(row).assignments.flatMap { it.user_ids }.distinct().size
                client.requireCurrent()
                val count = libraries.size
                val scope = if (count == 1) "1 library" else "$count libraries"
                val audience = if (viewers == 1) "1 viewer" else "$viewers viewers"
                listOf(scope, libraries.joinToString(", ") { it.name }, audience).filter(String::isNotEmpty).joinToString(" · ")
            }.getOrNull()
        }.value
    }
    summary?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
}

@Composable private fun SharedSharingEndpointSummary(endpoints: List<SharedSharingEndpoint>) {
    endpoints.forEach { Text("${it.ts_fqdn}:${it.port} · ${it.ipv4}"); Text("TLS pin: ${it.spki_sha256}") }
}
@Composable private fun SharedSharingExportEditor(row: SharedSharingExport, libraries: List<SharedSharingLocalLibrary>, onDone: () -> Unit) {
    val secrets = remember(row.grant.id) { SharedSharingSecretDraft() }
    val revision by secrets.invalidations.collectAsState(); val draft = remember(revision) { secrets.snapshot() }
    var selected by remember(row.grant.id) { mutableStateOf(row.library_ids.toSet()) }
    var busy by remember { mutableStateOf(false) }; var message by remember { mutableStateOf("") }; val scope = rememberCoroutineScope()
    DisposableEffect(secrets) { onDispose { secrets.leave() } }
    LaunchedEffect(revision) { if (secrets.snapshot() == null) onDone() }
    suspend fun mutate(approve: Boolean) {
        val requested = secrets.snapshot() ?: return; if (busy) return; busy = true
        val selection = selected.sorted()
        try {
            val client = SharedSharingManagementClient.create()
            if (approve) client.approve(row, requested.pairingCode) else client.scope(row, selection)
            client.requireCurrent(); if (secrets.snapshot() != null) { if (approve) secrets.clear(requested.revision); message = "Saved. Return and refresh current generations before another change." }
        } catch (failure: Exception) { if (failure is CancellationException) throw failure; message = failure.message ?: "Management mutation failed" }
        finally { busy = false }
    }
    AlertDialog(onDismissRequest = onDone, title = { Text(row.recipient_name) }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(row.grant.recipient_server_id); Text("Mutation generation ${row.grant.mutation_generation}")
            if (draft != null) {
                Text("Read the importing server's code and enter it here. Approve only the intended recipient.")
                OutlinedTextField(keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false), value = draft.pairingCode, onValueChange = { secrets.edit(pairingCode = it) }, label = { Text("Recipient's 16-character code") })
                Button(enabled = !busy && row.grant.state == "pending", onClick = { scope.launch { mutate(true) } }) { Text("Approve entered code") }
                libraries.forEach { library -> Row {
                    Checkbox(checked = library.id.toString() in selected, onCheckedChange = { value -> selected = if (value) selected + library.id.toString() else selected - library.id.toString(); secrets.edit() }, modifier = Modifier.tvFocusRing())
                    Text(library.name, Modifier.padding(top = 12.dp))
                } }
                Button(enabled = !busy, onClick = { scope.launch { mutate(false) } }) { Text("Save selected scope") }
                Text(message)
            }
        }
    }, confirmButton = { TextButton(onClick = onDone) { Text("Done") } })
}

/** Complete authenticated admin reads are required before whole-replacement Save. */
@Composable private fun SharedSharingAssignmentEditor(source: SharedSharingImportSummary, onDone: () -> Unit) {
    val authority = remember(source.id) { SharedSharingSecretDraft() }
    val authorizationRevision by authority.invalidations.collectAsState()
    var current by remember { mutableStateOf<SharedSharingImportSummary?>(null) }
    var matrix by remember { mutableStateOf<SharedSharingAssignmentMatrix?>(null) }
    var editRevision by remember { mutableStateOf(0L) }
    var selectedLibrary by remember { mutableStateOf("") }
    var search by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var saved by remember { mutableStateOf(false) }
    var readCurrent by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    val coroutine = rememberCoroutineScope()
    DisposableEffect(authority) { onDispose { authority.leave() } }
    LaunchedEffect(authorizationRevision) { if (authority.snapshot() == null) { matrix = null; current = null } }
    suspend fun load() {
        val requested = authority.snapshot() ?: return; if (busy) return; busy = true; readCurrent = false
        try {
            val client = SharedSharingManagementClient.create()
            val row = client.imports().managed.firstOrNull { it.`import`.id == source.id }?.`import`
            require(row != null && row.source_server_id == source.source_server_id && row.catalogue_epoch == source.catalogue_epoch && row.state == "active")
            val assignments = client.assignments(row); val sourceScope = client.sourceLibraries(row); val viewers = client.viewers()
            val result = SharedSharingAssignmentMatrix(row, assignments, sourceScope, viewers)
            client.requireCurrent(); if (authority.accepts(requested.revision)) {
                current = row; matrix = result; selectedLibrary = result.libraries.firstOrNull()?.id.orEmpty(); editRevision = result.revision; saved = false; readCurrent = true; message = "Complete current matrix loaded."
            }
        } catch (failure: Exception) { if (failure is CancellationException) throw failure; message = "${failure.message}. Existing edits are retained; no empty matrix was inferred." }
        finally { busy = false }
    }
    fun edit(change: (SharedSharingAssignmentMatrix) -> Unit) {
        val draft = matrix ?: return; if (authority.snapshot() == null || busy || saved) return
        try { change(draft); editRevision = draft.revision; authority.edit() }
        catch (failure: Exception) { message = failure.message ?: "Invalid assignment edit" }
    }
    suspend fun save() {
        val requested = authority.snapshot() ?: return; val row = current ?: return; val draft = matrix ?: return
        if (busy || saved || !readCurrent) return; val requestedEdit = draft.revision; val groups = draft.groups.toList(); busy = true
        try {
            val client = SharedSharingManagementClient.create(); client.saveAssignments(draft.snapshot, row, groups)
            client.requireCurrent(); if (authority.accepts(requested.revision) && matrix?.accepts(requestedEdit) == true) { saved = true; message = "Assignments saved. Reload current generations before another change." }
        } catch (failure: Exception) { if (failure is CancellationException) throw failure; message = "${failure.message}. No automatic retry; refresh and review before saving again." }
        finally { busy = false }
    }
    LaunchedEffect(Unit) { load() }
    AlertDialog(onDismissRequest = { authority.leave(); matrix = null; onDone() }, title = { Text("${source.source_name} · Source viewers") }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("${source.source_server_id} · ${source.catalogue_epoch}")
            val draft = matrix
            if (authority.snapshot() == null) Text("Sharing authorization changed or was refused. Close and reopen this Source.")
            else if (draft == null) Text("No replacement matrix is available until all current reads succeed.")
            else {
                Text("Assignment generation ${draft.snapshot.expected_assignment_generation}")
                Text("Libraries outside current Source scope and unavailable viewers remain assigned until explicitly removed.")
                draft.libraries.forEach { library -> TextButton(onClick = { selectedLibrary = library.id }) { Text(if (selectedLibrary == library.id) "Selected: ${library.name}" else library.name) } }
                draft.libraries.firstOrNull { it.id == selectedLibrary }?.let { library ->
                    Text("Source library ID: ${library.id}")
                    if (library.outsideScope) TextButton(enabled = !busy && !saved, onClick = { edit { it.removeOutsideScope(library.id) } }) { Text("Remove this outside-scope assignment group") }
                    OutlinedTextField(value = search, onValueChange = { search = it }, label = { Text("Find B viewer by name or ID") })
                    val visible = remember(draft, editRevision, search) { draft.viewers.filter { search.isEmpty() || it.username.contains(search, ignoreCase = true) || it.id.toString().contains(search) } }
                    visible.take(100).forEach { viewer -> Row {
                        Checkbox(checked = draft.contains(library.id, viewer.id), enabled = !busy && !saved, onCheckedChange = { enabled -> edit { it.set(library.id, viewer.id, enabled) } }, modifier = Modifier.tvFocusRing())
                        Text("${viewer.username} · ${viewer.id}", Modifier.padding(top = 12.dp))
                    } }
                    if (visible.size > 100) Text("Showing 100 of ${visible.size} matching viewers. Refine the search; hidden assignments remain in the complete matrix.")
                }
                if (draft.libraries.isEmpty()) Text("Source scope is explicitly empty and no saved assignment groups exist.")
                Button(enabled = !busy && !saved && readCurrent, onClick = { coroutine.launch { save() } }) { Text("Save complete viewer assignments") }
            }
            Text(message)
            TextButton(enabled = !busy, onClick = { coroutine.launch { load() } }) { Text("Reload current matrix") }
        }
    }, confirmButton = { TextButton(onClick = { authority.leave(); matrix = null; onDone() }) { Text("Done") } })
}

private sealed interface SharedSharingEndpointTarget {
    data object Server : SharedSharingEndpointTarget
    data class Source(val row: SharedSharingImportSummary) : SharedSharingEndpointTarget
}
@Composable private fun SharedSharingEndpointEditor(target: SharedSharingEndpointTarget, onDone: () -> Unit) {
    val authority = remember(target) { SharedSharingSecretDraft() }
    val authorizationRevision by authority.invalidations.collectAsState()
    var fields by remember { mutableStateOf<List<SharedSharingEndpointFields>>(emptyList()) }
    var source by remember { mutableStateOf<SharedSharingImportSummary?>(null) }
    var revision by remember { mutableStateOf(0L) }
    var confirmPins by remember { mutableStateOf(false) }
    var readCurrent by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var saved by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    val coroutine = rememberCoroutineScope()
    val endpoints = runCatching { fields.map { it.validated() } }.getOrNull()
    val oldPins = source?.endpoints?.map { it.spki_sha256 }?.toSet().orEmpty()
    val needsPinConfirmation = target is SharedSharingEndpointTarget.Server || endpoints == null || endpoints.any { it.spki_sha256 !in oldPins }
    fun leave() { authority.leave(); fields = emptyList(); source = null; confirmPins = false; onDone() }
    fun edited() { confirmPins = false; authority.edit() }
    DisposableEffect(authority) { onDispose { authority.leave() } }
    LaunchedEffect(authorizationRevision) { if (authority.snapshot() == null) { fields = emptyList(); source = null; confirmPins = false; readCurrent = false } }
    suspend fun load() {
        val request = authority.snapshot() ?: return; if (busy) return; busy = true; readCurrent = false
        try {
            val client = SharedSharingManagementClient.create()
            when (target) {
                SharedSharingEndpointTarget.Server -> {
                    val manifest = client.endpoints(); client.requireCurrent()
                    if (!authority.accepts(request.revision)) return
                    revision = manifest?.revision ?: 0; fields = manifest?.endpoints?.map(::SharedSharingEndpointFields) ?: listOf(SharedSharingEndpointFields())
                }
                is SharedSharingEndpointTarget.Source -> {
                    val row = client.imports().managed.firstOrNull { it.`import`.id == target.row.id }?.`import`
                    require(row != null && row.source_server_id == target.row.source_server_id && row.catalogue_epoch == target.row.catalogue_epoch && row.state in listOf("claiming", "pending", "active"))
                    client.requireCurrent(); if (!authority.accepts(request.revision)) return
                    source = row; fields = row.endpoints.map(::SharedSharingEndpointFields)
                }
            }
            confirmPins = false; saved = false; readCurrent = true; message = "Current endpoint snapshot loaded. Review exact pins before saving."
        } catch (failure: Exception) { if (failure is CancellationException) throw failure; message = "${failure.message}. Draft retained; Save waits for a successful current read." }
        finally { busy = false }
    }
    suspend fun save() {
        val request = authority.snapshot() ?: return; if (busy || saved || !readCurrent) return; busy = true
        try {
            val values = fields.map { it.validated() }; require(!needsPinConfirmation || confirmPins)
            val client = SharedSharingManagementClient.create()
            when (target) {
                SharedSharingEndpointTarget.Server -> client.saveManifest(revision, values)
                is SharedSharingEndpointTarget.Source -> client.saveSourceEndpoints(requireNotNull(source), values, confirmPins)
            }
            client.requireCurrent(); if (authority.accepts(request.revision)) { saved = true; message = "Endpoints saved. Reload the current revision or generation before another change." }
        } catch (failure: Exception) { if (failure is CancellationException) throw failure; message = "${failure.message}. No automatic retry; reload and review before explicitly saving again." }
        finally { busy = false }
    }
    LaunchedEffect(Unit) { load() }
    AlertDialog(onDismissRequest = ::leave, title = { Text("Sharing endpoints") }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (authority.snapshot() == null) Text("Sharing authorization changed or was refused. Close and reopen endpoint management.")
            else {
                when (target) {
                    SharedSharingEndpointTarget.Server -> {
                        Text("This B server’s advertised private Tailnet endpoints · revision $revision")
                        Text("Use this server’s configured TLS certificate pin. Saving metadata does not change its certificate or network routing.")
                    }
                    is SharedSharingEndpointTarget.Source -> {
                        Text(target.row.source_name); Text("${target.row.source_server_id} · ${target.row.catalogue_epoch}")
                        Text("Current endpoint generation ${source?.endpoint_generation ?: target.row.endpoint_generation}")
                    }
                }
                Text("Enter one or more private Tailnet endpoints. Pins are exact 64-character lowercase SHA-256 SPKI fingerprints.")
                fields.forEach { field -> key(field.id) {
                    fun change(value: SharedSharingEndpointFields) { fields = fields.map { if (it.id == field.id) value else it }; edited() }
                    val enabled = !busy && !saved && readCurrent
                    SharedSharingEndpointField("Tailnet IPv4 (100.64.0.0/10)", field.ipv4, enabled) { change(field.copy(ipv4 = it)) }
                    SharedSharingEndpointField("Tailnet IPv6 (optional)", field.ipv6, enabled) { change(field.copy(ipv6 = it)) }
                    SharedSharingEndpointField("Machine.tailnet.ts.net", field.fqdn, enabled) { change(field.copy(fqdn = it)) }
                    SharedSharingEndpointField("Port", field.port, enabled) { change(field.copy(port = it)) }
                    SharedSharingEndpointField("TLS SPKI SHA-256", field.pin, enabled) { change(field.copy(pin = it)) }
                    Text("Exact pin: ${field.pin}")
                    TextButton(enabled = enabled && fields.size > 1, onClick = { fields = fields.filterNot { it.id == field.id }; edited() }) { Text("Remove endpoint") }
                } }
                TextButton(enabled = !busy && !saved && readCurrent, onClick = { fields = fields + SharedSharingEndpointFields(); edited() }) { Text("Add endpoint") }
                Row {
                    Checkbox(checked = confirmPins, enabled = !busy && !saved && readCurrent, onCheckedChange = { confirmPins = it; authority.edit() }, modifier = Modifier.tvFocusRing())
                    Text("I explicitly checked and confirm the exact TLS pins shown above.", Modifier.padding(top = 12.dp))
                }
                if (!needsPinConfirmation) Text("Pins match current Source pins; a new-pin confirmation is not required.")
                Button(enabled = !busy && !saved && readCurrent && (!needsPinConfirmation || confirmPins), onClick = { coroutine.launch { save() } }) { Text("Save endpoints") }
                TextButton(enabled = !busy, onClick = { coroutine.launch { load() } }) { Text("Reload current endpoints") }
                Text(message)
            }
        }
    }, confirmButton = { TextButton(onClick = ::leave) { Text("Done") } })
}
@Composable private fun SharedSharingEndpointField(label: String, value: String, enabled: Boolean, onChange: (String) -> Unit) {
    OutlinedTextField(value = value, onValueChange = onChange, enabled = enabled, label = { Text(label) },
        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false), modifier = Modifier.fillMaxWidth())
}
