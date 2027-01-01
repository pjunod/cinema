@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package tv.plurx.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import tv.plurx.app.data.*
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.tvFocusRing

internal fun pixels(height: Int) = if (height == 2160) "4K" else "${height}p"
internal fun rate(kbps: Long) = "${(kbps / 1000.0).toString().removeSuffix(".0")} Mb/s"

@Composable
internal fun LimitPill(label: String, denied: Boolean = false, accent: Boolean = false) {
    val colors = MaterialTheme.colorScheme
    val ink = when {
        denied -> colors.onSurfaceVariant
        accent -> colors.primary
        else -> colors.onSurface
    }
    Surface(shape = MaterialTheme.shapes.extraLarge, color = ink.copy(alpha = .09f), contentColor = ink,
        border = BorderStroke(1.dp, ink.copy(alpha = .36f))) {
        Text(label, Modifier.padding(horizontal = 10.dp, vertical = 4.dp), style = MaterialTheme.typography.labelMedium,
            textDecoration = if (denied) TextDecoration.LineThrough else null)
    }
}

@Composable
internal fun LimitSummary(value: SharedLimits) {
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(5.dp)) {
        value.max_height?.let { LimitPill("Up to " + pixels(it), accent = true) }
        value.max_bitrate_kbps?.let { LimitPill(rate(it)) }
        if (value.max_height == null && value.max_bitrate_kbps == null && value.allow_hdr != false &&
            value.allow_dolby_vision != false && value.allow_dv_processing != false) {
            LimitPill("No limits")
        } else {
            LimitPill("HDR", value.allow_hdr == false)
            LimitPill("DV", value.allow_hdr == false || value.allow_dolby_vision == false)
            LimitPill("DV processing", value.allow_hdr == false || value.allow_dolby_vision == false || value.allow_dv_processing == false)
        }
        value.max_streams?.let { LimitPill("$it at once") }
        if (value.when_over_limit == "dont_offer") LimitPill("Don't offer")
    }
}

@Composable
private fun <T : Any> LimitChoice(
    title: String, selected: T?, options: List<T>, onChange: (T?) -> Unit,
    inherit: Boolean = false, default: T? = null, empty: String = "No limit",
    describe: (T) -> String = { it.toString() },
) {
    var open by remember { mutableStateOf(false) }
    val unset = if (inherit) "Use my default (${default?.let(describe) ?: empty})" else empty
    FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, itemVerticalAlignment = Alignment.CenterVertically) {
        Text(title, style = MaterialTheme.typography.bodyMedium)
        Box {
            TvTextButton(onClick = { open = true }) { Text((selected?.let(describe) ?: unset) + "  ▾") }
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
    value: SharedLimits, source: Boolean, defaults: SharedLimits? = null, change: (SharedLimits) -> Unit,
) {
    val inherit = defaults != null
    LimitChoice("Maximum resolution", value.max_height, listOf(2160, 1440, 1080, 720, 480),
        { change(value.copy(max_height = it)) }, inherit, defaults?.max_height, describe = ::pixels)
    LimitChoice("Maximum bitrate", value.max_bitrate_kbps, listOf(2L, 4L, 6L, 8L, 10L, 12L, 15L, 20L, 25L, 30L, 40L, 50L, 60L, 80L).map { it * 1000 },
        { change(value.copy(max_bitrate_kbps = it)) }, inherit, defaults?.max_bitrate_kbps, describe = ::rate)
    if (source) LimitChoice(if (inherit) "Streams at once" else "Streams at once, per share", value.max_streams,
        (1..4).toList(), { change(value.copy(max_streams = it)) }, inherit, defaults?.max_streams)
    @Composable fun flag(label: String, enabled: Boolean?, fallback: Boolean?, note: String?, set: (Boolean?) -> Unit) {
        if (inherit) {
            LimitChoice(label, enabled, listOf(true, false), set, true, fallback ?: true) { if (it) "Allow" else "Don't allow" }
        } else {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(label, style = MaterialTheme.typography.bodyMedium)
                    note?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                }
                Switch(checked = enabled != false, onCheckedChange = set, modifier = Modifier.tvFocusRing())
            }
        }
    }
    flag("Allow HDR", value.allow_hdr, defaults?.allow_hdr, if (source) "Off sends SDR, tone-mapped on this server." else null) { change(value.copy(allow_hdr = it)) }
    flag("Allow Dolby Vision", value.allow_dolby_vision, defaults?.allow_dolby_vision, if (source) "Off sends the HDR10 layer when a file has one." else null) { change(value.copy(allow_dolby_vision = it)) }
    flag("Allow Dolby Vision processing", value.allow_dv_processing, defaults?.allow_dv_processing,
        if (source) "FEL and display-targeted upgrades. Uses this server's GPU for each viewer." else "Only when the sharer also allows it.") {
        change(value.copy(allow_dv_processing = it))
    }
    if (source) LimitChoice(if (inherit) "Over-limit titles" else "When a title is over these limits",
        value.when_over_limit, listOf("convert", "dont_offer"), { change(value.copy(when_over_limit = it)) },
        inherit, defaults?.when_over_limit ?: "convert", "Convert it on this server") {
        if (it == "dont_offer") "Don't offer it" else "Convert it on this server"
    }
}

@Composable
internal fun DefaultLimitFields(value: SharedDefaults, change: (SharedDefaults) -> Unit) {
    Text("Playback limits", style = MaterialTheme.typography.titleLarge)
    Text("Optional. Shared titles travel over the internet, so a limit can keep playback smooth. Each share can have its own.")
    Text("When others watch your libraries", style = MaterialTheme.typography.titleMedium)
    LimitFields(value.source_default, true) { change(value.copy(source_default = it)) }
    HorizontalDivider()
    Text("When this server watches shared libraries", style = MaterialTheme.typography.titleMedium)
    LimitFields(value.receiver_default, false) { change(value.copy(receiver_default = it)) }
    Text("Applies to everyone on this server. Each person can still pick a lower Quality on their own device. The other Cinema's limits apply as well; the stricter one wins.")
}

@Composable
internal fun PlaybackDefaults(onSaved: (SharedDefaults) -> Unit) {
    val client = remember(Session.playbackAuthorization().generation) { SharedSharingManagementClient.create() }
    var saved by remember(client) { mutableStateOf<SharedDefaults?>(null) }
    var draft by remember(client) { mutableStateOf<SharedDefaults?>(null) }
    var saving by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    suspend fun update(value: SharedDefaults?) {
        saving = true
        try {
            val result = client.defaults(value)
            client.requireCurrent()
            saved = result
            draft = result
            onSaved(result)
            error = null
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            error = if (value == null) "Couldn't load playback limits." else "Couldn't save limits."
        } finally { saving = false }
    }
    LaunchedEffect(client) { update(null) }
    OutlinedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            val current = draft
            if (current != null) {
                DefaultLimitFields(current) { if (!saving) draft = it }
                TvButton(enabled = !saving && saved != current, onClick = { scope.launch { update(current) } }) { Text("Save limits") }
            } else Text("Playback limits", style = MaterialTheme.typography.titleLarge)
            error?.let {
                Text(it, color = MaterialTheme.colorScheme.error)
                TvTextButton(onClick = { scope.launch { update(null) } }, enabled = !saving) { Text("Reload limits") }
            }
        }
    }
}

@Composable
internal fun ShareLimitsSummary(name: String, source: Boolean, row: ShareLimitsReply) {
    if (!source) {
        Text("They allow", style = MaterialTheme.typography.labelLarge)
        val remote = row.source
        if (remote == null) Text("Not shown. $name is on an older version, so its limits still apply but cannot be listed here.")
        else LimitSummary(remote)
        Text("Link", style = MaterialTheme.typography.labelLarge)
        val link = row.link
        Text(link?.down_kbps?.let { speed ->
            rate(speed) + (link.age_ms?.let { ", measured ${it / 60_000} minutes ago" } ?: "")
        } ?: "Not measured yet. It is measured the first time something plays.")
        Text("Your limits", style = MaterialTheme.typography.labelLarge)
    }
    LimitSummary(row.effective)
    LimitPill(if (row.limits == null) "Your default" else "Set for this share", accent = row.limits != null)
}

@Composable
internal fun ShareLimitsRow(id: String, name: String, source: Boolean, defaults: SharedDefaults?) {
    val client = remember(id, source, Session.playbackAuthorization().generation) { SharedSharingManagementClient.create() }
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
            val result = client.limits(id, source, if (save) requireNotNull(row).update(draft) else null)
            client.requireCurrent()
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
    LaunchedEffect(client) { update(false) }
    OutlinedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val current = row
            if (current != null) {
                ShareLimitsSummary(name, source, current)
                if (editing) {
                    HorizontalDivider()
                    ShareLimitsEditor(name, source, current, defaults, draft, busy, stale,
                        change = { draft = it }, save = { scope.launch { update(true) } },
                        cancel = { editing = false; draft = current.limits })
                } else TvTextButton(onClick = { editing = true }, enabled = !busy && !stale) { Text("Limits") }
            }
            error?.let {
                Text(it, color = MaterialTheme.colorScheme.error)
                TvTextButton(onClick = { scope.launch { update(false) } }, enabled = !busy) { Text("Reload limits") }
            }
        }
    }
}

@Composable
internal fun ShareLimitsEditor(
    name: String, source: Boolean, current: ShareLimitsReply, defaults: SharedDefaults?,
    draft: SharedLimits?, busy: Boolean, stale: Boolean,
    change: (SharedLimits?) -> Unit, save: () -> Unit, cancel: () -> Unit,
) {
    Text("Limits for $name", style = MaterialTheme.typography.titleMedium)
    FlowRow {
        TvTextButton(onClick = { change(null) }, enabled = !busy && draft != null) { Text("Use my default") }
        TvTextButton(onClick = { change(SharedLimits()) }, enabled = !busy && draft == null) { Text("Set for this share") }
    }
    draft?.let { value ->
        val base = if (source) defaults?.source_default else defaults?.receiver_default
        LimitFields(value, source, base ?: current.effective) { if (!busy) change(it) }
    }
    if (source) {
        current.link?.down_kbps?.let { Text("Recent link to $name: " + rate(it)) }
    }
    Text(if (source) "Applies from the next title they start." else "Applies from the next title you start.")
    FlowRow {
        TvButton(enabled = !busy && !stale && draft != current.limits, onClick = save) { Text("Save limits") }
        TvTextButton(enabled = !busy, onClick = cancel) { Text("Cancel") }
    }
}
