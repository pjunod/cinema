@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package tv.plurx.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.selection.selectable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.semantics.Role
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import tv.plurx.app.data.*
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.tvFocusRing

internal fun pixels(height: Int) = if (height == 2160) "4K" else "${height}p"
internal fun rate(kbps: Long) = "${(kbps / 1000.0).toString().removeSuffix(".0")} Mb/s"

internal enum class LimitTone(val light: Color, val dark: Color) {
    Accent(Color(0xFF2F6FE0), Color(0xFF6EA8FE)),
    Good(Color(0xFF147D47), Color(0xFF4ADE80)),
    Warning(Color(0xFFB45309), Color(0xFFFBBF24)),
    Error(Color(0xFFC23E48), Color(0xFFF87171)),
    Hdr(Color(0xFF0E9C91), Color(0xFF12B3A6)),
    Vision(Color(0xFFA87A12), Color(0xFFC99A2B));

    @Composable fun ink() = if (MaterialTheme.colorScheme.background.luminance() < .5f) dark else light
}

@Composable
internal fun LimitPill(label: String, denied: Boolean = false, tone: LimitTone? = null) {
    val colors = MaterialTheme.colorScheme
    val ink = if (denied) colors.onSurfaceVariant else tone?.ink() ?: colors.onSurface
    Surface(shape = MaterialTheme.shapes.extraLarge, color = ink.copy(alpha = .09f), contentColor = ink,
        border = BorderStroke(1.dp, ink.copy(alpha = .36f))) {
        Text(label, Modifier.padding(horizontal = 9.dp, vertical = 3.dp), style = MaterialTheme.typography.labelMedium,
            textDecoration = if (denied) TextDecoration.LineThrough else null)
    }
}

@Composable
internal fun LimitSummary(value: SharedLimits, suffix: String? = null) {
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(5.dp)) {
        value.max_height?.let { LimitPill("Up to " + pixels(it), tone = LimitTone.Accent) }
        value.max_bitrate_kbps?.let { LimitPill(rate(it)) }
        value.allow_hdr?.let { LimitPill("HDR", !it, LimitTone.Hdr) }
        value.allow_dolby_vision?.let { LimitPill("DV", !it, LimitTone.Vision) }
        value.allow_dv_processing?.let { LimitPill("DV processing", !it, LimitTone.Hdr) }
        value.max_streams?.let { LimitPill(if (it == 1) "1 stream" else "$it streams") }
        when (value.when_over_limit) {
            "dont_offer" -> LimitPill("Don't offer", tone = LimitTone.Warning)
            "convert" -> LimitPill("Convert")
        }
        if (value == SharedLimits()) LimitPill("No limits")
        suffix?.let { Text(it, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant) }
    }
}

@Composable
private fun LimitModes(first: String, second: String, selected: Boolean, enabled: Boolean = true, entry: FocusRequester? = null, change: (Boolean) -> Unit) {
    FlowRow(Modifier.focusGroup(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        listOf(first, second).forEachIndexed { index, label ->
            val active = selected == (index == 1)
            val ink = if (active) LimitTone.Accent.ink() else MaterialTheme.colorScheme.onSurfaceVariant
            val focus = if (entry != null && index == 0) Modifier.focusRequester(entry) else Modifier
            Surface(focus.tvFocusRing().semantics { contentDescription = label }
                .selectable(active, enabled, Role.RadioButton) { change(index == 1) },
                color = if (active) ink.copy(alpha = .12f) else MaterialTheme.colorScheme.surface,
                border = BorderStroke(1.dp, if (active) ink else MaterialTheme.colorScheme.outlineVariant),
                shape = MaterialTheme.shapes.small) {
                Text(label, Modifier.padding(horizontal = 12.dp, vertical = 10.dp), color = ink)
            }
        }
    }
}

@Composable
private fun <T : Any> LimitChoice(
    title: String, selected: T?, options: List<T>, onChange: (T?) -> Unit,
    inherit: Boolean = false, default: T? = null, empty: String = "No limit",
    entry: FocusRequester? = null, describe: (T) -> String = { it.toString() },
) {
    var open by remember { mutableStateOf(false) }
    val unset = if (inherit) "Use my default (${default?.let(describe) ?: empty})" else empty
    FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, itemVerticalAlignment = Alignment.CenterVertically) {
        Text(title, style = MaterialTheme.typography.bodyMedium)
        Box {
            TvTextButton(modifier = entry?.let { Modifier.focusRequester(it) } ?: Modifier, onClick = { open = true }) { Text((selected?.let(describe) ?: unset) + "  ▾") }
            DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                DropdownMenuItem(text = { Text(unset) }, onClick = { open = false; onChange(null) }, modifier = Modifier.tvFocusRing())
                options.forEach { choice ->
                    DropdownMenuItem(text = { Text(describe(choice)) }, onClick = { open = false; onChange(choice) }, modifier = Modifier.tvFocusRing())
                }
            }
        }
    }
}

@Composable
internal fun LimitFields(
    value: SharedLimits, source: Boolean, defaults: SharedLimits? = null, entry: FocusRequester? = null, numbers: Boolean = true, formats: Boolean = true, change: (SharedLimits) -> Unit,
) {
    val inherit = defaults != null
    val policy = remember { FocusRequester() }
    if (numbers) {
        LimitChoice("Maximum resolution", value.max_height, listOf(2160, 1440, 1080, 720, 480),
            { change(value.copy(max_height = it)) }, inherit, defaults?.max_height, entry = entry, describe = ::pixels)
        LimitChoice("Maximum bitrate", value.max_bitrate_kbps, listOf(2L, 4L, 6L, 8L, 10L, 12L, 15L, 20L, 25L, 30L, 40L, 50L, 60L, 80L).map { it * 1000 },
            { change(value.copy(max_bitrate_kbps = it)) }, inherit, defaults?.max_bitrate_kbps, describe = ::rate)
        if (source) LimitChoice(if (inherit) "Streams at once" else "Streams at once, per share", value.max_streams,
            (1..4).toList(), { change(value.copy(max_streams = it)) }, inherit, defaults?.max_streams)
        if (source && inherit) LimitChoice("Over-limit titles",
            value.when_over_limit, listOf("convert", "dont_offer"), { change(value.copy(when_over_limit = it)) },
            inherit, defaults?.when_over_limit ?: "convert", "Convert it on this server") {
            if (it == "dont_offer") "Don't offer it" else "Convert it on this server"
        }
    }
    if (!formats) return
    @Composable fun flag(label: String, enabled: Boolean?, fallback: Boolean?, note: String?, below: FocusRequester? = null, set: (Boolean?) -> Unit) {
        if (inherit) {
            LimitChoice(label, enabled, listOf(true, false), set, true, fallback ?: true) { if (it) "Allow" else "Don't allow" }
        } else {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(label, style = MaterialTheme.typography.bodyMedium)
                    note?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                }
                Switch(checked = enabled != false, onCheckedChange = set,
                    modifier = Modifier.focusProperties { if (below != null) down = below }
                        .semantics { contentDescription = label }.tvFocusRing())
            }
        }
    }
    flag("Allow HDR", value.allow_hdr, defaults?.allow_hdr, if (source) "Off sends SDR, tone-mapped on this server." else null) { change(value.copy(allow_hdr = it)) }
    flag("Allow Dolby Vision", value.allow_dolby_vision, defaults?.allow_dolby_vision, if (source) "Off sends the HDR10 layer when a file has one." else null) { change(value.copy(allow_dolby_vision = it)) }
    flag("Allow Dolby Vision processing", value.allow_dv_processing, defaults?.allow_dv_processing,
        if (source) "FEL and display-targeted upgrades. Uses this server's GPU for each viewer." else "Only when the sharer also allows it.", below = if (source && !inherit) policy else null) {
        change(value.copy(allow_dv_processing = it))
    }
    if (source && !inherit) {
        Text("When a title is over these limits")
        LimitModes("Convert it on this server", "Don't offer it", value.when_over_limit == "dont_offer", entry = policy) {
            change(value.copy(when_over_limit = if (it) "dont_offer" else "convert"))
        }
    }
}

@Composable
internal fun DefaultLimitFields(value: SharedDefaults, entry: FocusRequester, change: (SharedDefaults) -> Unit) {
    Text("Playback limits", style = MaterialTheme.typography.titleLarge)
    Text("Optional. Shared titles travel over the internet, so a limit can keep playback smooth. Each share can have its own.")
    @Composable fun fields(source: Boolean, modifier: Modifier) {
        Column(modifier, verticalArrangement = Arrangement.spacedBy(10.dp)) {
            if (source) {
                Text("When others watch your libraries", style = MaterialTheme.typography.titleMedium)
                LimitFields(value.source_default, true, entry = entry) { change(value.copy(source_default = it)) }
            } else {
                Text("When this server watches shared libraries", style = MaterialTheme.typography.titleMedium)
                LimitFields(value.receiver_default, false) { change(value.copy(receiver_default = it)) }
            }
        }
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        if (maxWidth >= 840.dp) {
            Row(horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                fields(true, Modifier.weight(1f))
                fields(false, Modifier.weight(1f))
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                fields(true, Modifier.fillMaxWidth())
                HorizontalDivider()
                fields(false, Modifier.fillMaxWidth())
            }
        }
    }
    Text("Applies to everyone on this server. Each person can still pick a lower Quality on their own device. The other Cinema's limits apply as well; the stricter one wins.")
}

/** Initial defaults populate the editor. Only later changes can supersede a share reply. */
internal class PlaybackPolicyState {
    var saved by mutableStateOf<SharedDefaults?>(null)
        private set
    var draft by mutableStateOf<SharedDefaults?>(null)
    var revision by mutableLongStateOf(0L)
        private set
    private val refresh = Mutex()
    var saving by mutableStateOf(false)
    var conflict by mutableStateOf(false)
        private set

    fun accept(value: SharedDefaults, replaceDraft: Boolean) {
        // The first defaults GET and share GETs run independently. There is no ordering
        // between those snapshots. Recovery after a failed check is a new publication.
        val firstLoad = saved == null && !conflict
        if (!firstLoad && saved != value) revision++
        if (replaceDraft || draft == saved) {
            draft = value
            conflict = false
        } else if (saved != value) {
            conflict = true
        }
        saved = value
    }

    suspend fun reconcile(
        client: SharedSharingManagementClient, expectedRevision: Long, confirmMismatch: Boolean = false,
    ) {
        refresh.withLock {
            // Several rows may discover the same mismatch. A newer save or successful
            // confirmation supersedes the other comparisons made at this revision.
            if (saving || revision != expectedRevision || saved == null) return
            try {
                val result = client.defaults()
                client.requireCurrent()
                if (saving || revision != expectedRevision) return
                accept(result, replaceDraft = false)
                // Even an unchanged confirmation supersedes a stale effective reply.
                if (confirmMismatch && revision == expectedRevision) revision++
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                if (!saving && revision == expectedRevision) {
                    saved = null
                    conflict = true
                }
            }
        }
    }
}

@Composable
internal fun PlaybackDefaults(entry: FocusRequester, policies: PlaybackPolicyState) {
    val client = remember(Session.playbackAuthorization().generation) { SharedSharingManagementClient.create() }
    val saved = policies.saved
    val draft = policies.draft
    val saving = policies.saving
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    suspend fun update(value: SharedDefaults?) {
        policies.saving = true
        try {
            val result = client.defaults(value)
            client.requireCurrent()
            policies.accept(result, replaceDraft = true)
            error = null
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            error = if (value == null) "Couldn't load playback limits." else "Couldn't save limits."
        } finally { policies.saving = false }
    }
    LaunchedEffect(client) { update(null) }
    OutlinedCard(Modifier.fillMaxWidth().focusGroup()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            val current = draft
            if (current != null) {
                DefaultLimitFields(current, entry) { if (!saving) policies.draft = it }
                TvButton(enabled = !saving && !policies.conflict && saved != current, onClick = { scope.launch { update(current) } }) { Text("Save limits") }
            } else Text("Playback limits", style = MaterialTheme.typography.titleLarge)
            val issue = error ?: "Playback defaults changed or could not be checked. Reload before overwriting them.".takeIf { policies.conflict }
            issue?.let {
                Text(it, color = MaterialTheme.colorScheme.error)
                TvTextButton(onClick = { scope.launch { update(null) } }, enabled = !saving) { Text("Reload limits") }
            }
        }
    }
}

internal fun SharedDefaults.forSide(source: Boolean) = if (source) source_default else receiver_default

/** Only presentation inherits edits to the saved policy. PUT must use the generation the editor opened. */
internal fun ShareLimitsReply.withDefaults(defaults: SharedDefaults?, source: Boolean): ShareLimitsReply {
    if (defaults == null) return this
    val base = defaults.forSide(source)
    return copy(effective = limits?.inherit(base) ?: base)
}

@Composable
internal fun ShareLimitsSummary(name: String, source: Boolean, row: ShareLimitsReply) {
    val status = if (row.limits == null) "Your default" else "Set for this share"
    if (source) {
        LimitSummary(row.effective, status)
        return
    }
    Text("They allow", style = MaterialTheme.typography.labelLarge)
    val remote = row.source
    if (remote == null) {
        Text("Not shown. $name is on an older version, so its limits still apply but cannot be listed here.")
        return
    }
    LimitSummary(remote)
    val link = row.link
    Text("Link", style = MaterialTheme.typography.labelLarge)
    Text(link?.down_kbps?.let { speed ->
        rate(speed) + (link.age_ms?.let {
            val minutes = it / 60_000
            when (minutes) {
                0L -> ", measured just now"
                1L -> ", measured 1 minute ago"
                else -> ", measured $minutes minutes ago"
            }
        } ?: "")
    } ?: "Not measured yet. It is measured the first time something plays.")
    Text("Your limits", style = MaterialTheme.typography.labelLarge)
    val cap = row.effective.max_bitrate_kbps
    if (row.limits == null && cap != null && row.effective == SharedLimits(max_bitrate_kbps = cap)) {
        Text("$status (${rate(cap)})")
    } else LimitSummary(row.effective, status)
}

@Composable
internal fun ShareLimitsRow(
    id: String, name: String, source: Boolean, policies: PlaybackPolicyState,
    before: @Composable () -> Unit, after: @Composable () -> Unit,
) {
    val client = remember(id, source, Session.playbackAuthorization().generation) { SharedSharingManagementClient.create() }
    var rowRevision by remember(client) { mutableLongStateOf(0L) }
    var row by remember(client) { mutableStateOf<ShareLimitsReply?>(null) }
    var editing by remember(client) { mutableStateOf(false) }
    var draft by remember(client) { mutableStateOf<SharedLimits?>(null) }
    var busy by remember(client) { mutableStateOf(false) }
    var error by remember(client) { mutableStateOf<String?>(null) }
    var stale by remember(client) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    suspend fun update(save: Boolean) {
        if (busy) return
        busy = true
        try {
            // A defaults save may finish while this request is suspended. Never stamp
            // an older reply with the revision that happened to be current on arrival.
            val requestRevision = policies.revision
            val result = client.limits(id, source, if (save) requireNotNull(row).update(draft) else null)
            client.requireCurrent()
            // Refresh inherited labels after a conflict or mutation, but keep the exact reply
            // and generation from this request. Other open editors own their drafts.
            if (save || stale || row != null) policies.reconcile(client, requestRevision)
            client.requireCurrent()
            rowRevision = requestRevision
            row = result
            draft = result.limits
            editing = false
            error = null
            stale = false
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            stale = stale || (failure as? RefusalException)?.status == 409
            error = when {
                stale -> "These limits changed on another device. Reload before saving."
                save -> "Couldn't save limits."
                else -> "Couldn't load limits."
            }
        } finally { busy = false }
    }
    val trigger = remember(client) { FocusRequester() }
    var wasEditing by remember(client) { mutableStateOf(false) }
    LaunchedEffect(editing) {
        if (wasEditing && !editing && !stale && !busy) trigger.requestFocus()
        wasEditing = editing
    }
    LaunchedEffect(client) { update(false) }
    Column(Modifier.fillMaxWidth().focusGroup(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        val defaults = policies.saved
        val current = row
        val dispatchedAt = rowRevision
        val mismatch = current != null && defaults != null && dispatchedAt == policies.revision &&
            current.withDefaults(defaults, source).effective != current.effective
        if (mismatch && !policies.saving) {
            // A new page or a retry can first observe a remote change after a local save.
            // Confirm against the revision at dispatch, leaving the open draft intact.
            LaunchedEffect(client, current, dispatchedAt) {
                policies.reconcile(client, dispatchedAt, confirmMismatch = true)
            }
        }
        if (current != null) {
            val shown = if (dispatchedAt == policies.revision) current else current.withDefaults(defaults, source)
            ShareLimitsSummary(name, source, shown)
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            before()
            if (current != null && !editing) TvTextButton(
                modifier = Modifier.focusRequester(trigger), enabled = !busy && !stale,
                onClick = { editing = true },
            ) { Text("Limits") }
            after()
        }
        if (editing && current != null) {
            OutlinedCard(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    ShareLimitsEditor(name, source, current, defaults.takeUnless { mismatch }, draft, busy, stale,
                        change = { draft = it }, save = { scope.launch { update(true) } },
                        cancel = { editing = false; draft = current.limits })
                }
            }
        }
        error?.let {
            Text(it, color = MaterialTheme.colorScheme.error)
            TvTextButton(onClick = { scope.launch { update(false) } }, enabled = !busy) { Text("Reload limits") }
        }
    }
}

@Composable
internal fun ShareLimitsEditor(
    name: String, source: Boolean, current: ShareLimitsReply, defaults: SharedDefaults?,
    draft: SharedLimits?, busy: Boolean, stale: Boolean,
    change: (SharedLimits?) -> Unit, save: () -> Unit, cancel: () -> Unit,
) {
    val entry = remember { FocusRequester() }
    tv.plurx.app.ui.components.RequestInitialFocus(entry, reinforce = false)
    Text("Limits for $name", style = MaterialTheme.typography.titleMedium)
    LimitModes("Use my default", "Set for this share", draft != null, !busy, entry) { override ->
        change(if (override) draft ?: current.limits ?: SharedLimits() else null)
    }
    draft?.let { value ->
        val base = defaults?.forSide(source)
        if (base == null) Text("Reload playback limits to see inherited values.")
        else BoxWithConstraints(Modifier.fillMaxWidth()) {
            if (maxWidth >= 840.dp) {
                Row(horizontalArrangement = Arrangement.spacedBy(24.dp)) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        LimitFields(value, source, base, numbers = true, formats = false) { if (!busy) change(it) }
                    }
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        LimitFields(value, source, base, numbers = false) { if (!busy) change(it) }
                    }
                }
            } else Column { LimitFields(value, source, base) { if (!busy) change(it) } }
        }
    }
    Text(if (source) "Applies from the next title they start." else "Applies from the next title you start.")
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        TvButton(enabled = !busy && !stale && draft != current.limits, onClick = save) { Text("Save limits") }
        TvTextButton(enabled = !busy, onClick = cancel) { Text("Cancel") }
    }
}
