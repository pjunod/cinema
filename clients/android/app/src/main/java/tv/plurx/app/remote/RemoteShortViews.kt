package tv.plurx.app.remote

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.ClosedCaption
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Forward10
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Replay10
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.serialization.json.*
import tv.plurx.app.ui.components.formatTime

/** Lists in the short remote that may run past their box; layout tests read only what shows. */
internal const val RemoteScrollTag = "remote-scroll"

/**
 * The remote in a short window: heading, then the pad (or what stands in for
 * it) beside the buttons, then the last command's outcome. Whatever the TV
 * can be asked is here or in the menu beside the heading.
 */
@Composable
internal fun RemoteShortCompanion(remote: RemoteCompanionModel, input: RemoteCompanionInput, insets: WindowInsets) {
    val selected = remote.selected
    Column(Modifier.fillMaxSize().windowInsetsPadding(insets).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (selected == null || !remote.isPaired) {
            RemoteShortHeading("Cinema remote", selected?.name ?: "Choose a screen") {
                RemoteRoundButton("Close", Icons.Filled.Close, 48.dp, enabled = true, tonal = false) { remote.releaseControl(); remote.remotePresented = false }
            }
            Column(Modifier.weight(1f).fillMaxWidth().testTag(RemoteScrollTag).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (selected == null) RemoteScreenChoice(remote)
                else {
                    TextButton(onClick = { remote.closeController() }) { Text("Choose another screen") }
                    RemotePairing(remote, input)
                }
                Text(remote.commandStatus)
            }
        } else RemoteShortControls(remote, input, selected)
    }
}

@Composable
private fun ColumnScope.RemoteShortControls(remote: RemoteCompanionModel, input: RemoteCompanionInput, selected: RemoteDevice) {
    val state = remote.state
    val playback = state?.get("playback")?.takeUnless { it == JsonNull }?.jsonObject
    val tracks = playback?.get("tracks")?.jsonArray?.map { it.jsonObject }.orEmpty()
    val kinds = tracks.map { it.string("kind") }.distinct()
    val nonce = state?.get("text_nonce")?.takeUnless { it == JsonNull }?.jsonPrimitive?.contentOrNull
    val textAvailable = nonce != null && remote.supports("text_replace")
    val panel = remotePanel(
        controlling = remote.controlling,
        tracksOpen = state?.get("route")?.jsonPrimitive?.contentOrNull == "tracks" && remote.supports("choose_track") && tracks.isNotEmpty(),
        textWanted = textAvailable && input.padOverText != nonce,
    )
    // The grid's track button opens subtitles where there are any; other kinds are in the menu.
    val gridKind = if ("subtitles" in kinds) "subtitles" else kinds.firstOrNull() ?: "subtitles"
    val focused = state?.get("focused_label")?.takeUnless { it == JsonNull }?.jsonPrimitive?.contentOrNull
    RemoteShortHeading(
        title = playback?.string("title") ?: focused ?: "Waiting for safe TV focus",
        subtitle = if (playback != null) "Playing on " + selected.name else selected.name,
    ) {
        RemoteOverflow(remote, input, kinds - gridKind, typeText = textAvailable && panel != RemotePanel.Text)
    }
    BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
        val metrics = remotePadMetrics(maxWidth, maxHeight)
        // Room short of the least pad (the keyboard is up) scrolls instead of squeezing.
        val cramped = maxHeight < metrics.pad
        val body = Modifier.fillMaxWidth().then(if (cramped) Modifier.verticalScroll(rememberScrollState()) else Modifier.fillMaxHeight())
        Row(body, horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.width(metrics.pad).then(if (cramped) Modifier.height(metrics.pad) else Modifier.fillMaxHeight()), contentAlignment = Alignment.Center) {
                when (panel) {
                    RemotePanel.Pad -> RemoteIconPad(remote, metrics)
                    RemotePanel.Control -> RemoteControlOffer(remote)
                    RemotePanel.Tracks -> RemoteTrackChoices(remote, tracks)
                    RemotePanel.Text -> RemoteTextEntry(remote, input, nonce!!)
                }
            }
            RemoteButtonColumn(remote, playback, gridKind, kinds.isNotEmpty(), metrics)
        }
    }
    Text(remote.commandStatus, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

@Composable
private fun RemoteShortHeading(title: String, subtitle: String, actions: @Composable () -> Unit) {
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Column(Modifier.weight(1f)) {
            Text(title, fontSize = 16.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.semantics { heading() })
            Text(subtitle, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        actions()
    }
}

private fun kindLabel(kind: String) = when (kind) { "audio" -> "Audio"; "quality" -> "Quality"; else -> "Subtitles" }
private fun kindIcon(kind: String) = when (kind) { "audio" -> Icons.Filled.GraphicEq; "quality" -> Icons.Filled.Tune; else -> Icons.Filled.ClosedCaption }

/** Stop, the other track kinds, typing, another screen and Close: what the grid has no room for. */
@Composable
private fun RemoteOverflow(remote: RemoteCompanionModel, input: RemoteCompanionInput, otherKinds: List<String>, typeText: Boolean) {
    var open by remember { mutableStateOf(false) }
    Box {
        RemoteRoundButton("More remote actions", Icons.Filled.MoreVert, 48.dp, enabled = true, tonal = false) { open = true }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            @Composable
            fun item(label: String, enabled: Boolean = true, action: () -> Unit) =
                DropdownMenuItem(text = { Text(label) }, enabled = enabled, onClick = { open = false; action() })
            if (remote.supports("stop")) item("Stop", remote.controlling) { remote.send(RemoteAction("stop")) }
            if (typeText) item("Type text for the TV") { input.padOverText = null }
            if (remote.supports("open_tracks")) otherKinds.forEach { kind ->
                item("Choose " + kindLabel(kind).lowercase(), remote.controlling) { remote.send(RemoteAction("open_tracks", buildJsonObject { put("kind", kind) })) }
            }
            item("Choose another screen") { remote.closeController() }
            item("Close") { remote.releaseControl(); remote.remotePresented = false }
        }
    }
}

/** Back and forward 10 s, play or pause; Back, Home and the track list; under them how far it has played. */
@Composable
private fun RemoteButtonColumn(remote: RemoteCompanionModel, playback: JsonObject?, gridKind: String, hasTracks: Boolean, metrics: RemotePadMetrics) {
    val controlling = remote.controlling
    val playing = playback?.get("playing")?.jsonPrimitive?.booleanOrNull
    val duration = playback?.get("duration_ms")?.jsonPrimitive?.longOrNull ?: 0L
    val position = playback?.get("position_ms")?.jsonPrimitive?.longOrNull ?: 0L
    val seek = controlling && playback != null && remote.supports("seek_relative")
    fun seekBy(seconds: Int) = remote.send(RemoteAction("seek_relative", buildJsonObject { put("seconds", seconds) }))
    Column(
        Modifier.width(metrics.gridWidth).height(metrics.pad),
        verticalArrangement = if (duration > 0) Arrangement.SpaceBetween else Arrangement.Center,
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(RemoteGridGap)) {
            Row(horizontalArrangement = Arrangement.spacedBy(RemoteGridGap)) {
                RemoteRoundButton("Back 10 seconds", Icons.Filled.Replay10, metrics.button, seek) { seekBy(-10) }
                RemoteRoundButton(if (playing == true) "Pause" else "Play", if (playing == true) Icons.Filled.Pause else Icons.Filled.PlayArrow, metrics.button,
                    controlling && playing != null && remote.supports("set_playing")) { remote.send(RemoteAction("set_playing", buildJsonObject { put("playing", playing != true) })) }
                RemoteRoundButton("Forward 10 seconds", Icons.Filled.Forward10, metrics.button, seek) { seekBy(10) }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(RemoteGridGap)) {
                RemoteRoundButton("Back", Icons.AutoMirrored.Filled.ArrowBack, metrics.button, controlling && remote.supports("back")) { remote.send(RemoteAction("back")) }
                RemoteRoundButton("Home", Icons.Filled.Home, metrics.button, controlling && remote.supports("home")) { remote.send(RemoteAction("home")) }
                RemoteRoundButton(kindLabel(gridKind), kindIcon(gridKind), metrics.button, controlling && hasTracks && remote.supports("open_tracks")) {
                    remote.send(RemoteAction("open_tracks", buildJsonObject { put("kind", gridKind) }))
                }
            }
        }
        if (duration > 0) RemoteProgress(position, duration)
    }
}

/** A thin line with the times; the wire carries no volume, so nothing stands above it. */
@Composable
private fun RemoteProgress(position: Long, duration: Long) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        val share = (position.toFloat() / duration).coerceIn(0f, 1f)
        Box(Modifier.fillMaxWidth().height(4.dp).clip(CircleShape).background(MaterialTheme.colorScheme.surfaceVariant)) {
            Box(Modifier.fillMaxWidth(share).fillMaxHeight().background(MaterialTheme.colorScheme.primary))
        }
        // Large text puts the length under the position rather than cut either.
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            val style = MaterialTheme.typography.labelSmall
            val muted = MaterialTheme.colorScheme.onSurfaceVariant
            Text(formatTime(position), style = style, color = muted, maxLines = 1)
            Text(formatTime(duration), style = style, color = muted, maxLines = 1)
        }
    }
}

@Composable
internal fun RemoteRoundButton(label: String, icon: ImageVector, size: Dp, enabled: Boolean, tonal: Boolean = true, onClick: () -> Unit) {
    Surface(
        onClick = onClick, enabled = enabled, shape = CircleShape,
        color = if (tonal) MaterialTheme.colorScheme.surfaceVariant else androidx.compose.ui.graphics.Color.Transparent,
        modifier = Modifier.size(size),
    ) {
        Box(contentAlignment = Alignment.Center) {
            Icon(icon, contentDescription = label, tint = MaterialTheme.colorScheme.onSurface.copy(alpha = if (enabled) 1f else 0.38f), modifier = Modifier.size(size * 0.5f))
        }
    }
}

/** The round pad: four arrows that repeat while held, Select in the accent in the middle. */
@Composable
internal fun RemoteIconPad(remote: RemoteCompanionModel, metrics: RemotePadMetrics) {
    Box(
        Modifier.size(metrics.pad).clip(CircleShape).background(MaterialTheme.colorScheme.surface)
            .border(1.dp, MaterialTheme.colorScheme.outline, CircleShape),
    ) {
        RemoteArrow(remote, "up", "Up", 0f, metrics.arrow, Modifier.align(Alignment.TopCenter))
        RemoteArrow(remote, "left", "Left", 270f, metrics.arrow, Modifier.align(Alignment.CenterStart))
        RemoteArrow(remote, "right", "Right", 90f, metrics.arrow, Modifier.align(Alignment.CenterEnd))
        RemoteArrow(remote, "down", "Down", 180f, metrics.arrow, Modifier.align(Alignment.BottomCenter))
        val enabled = remote.controlling && remote.supports("select")
        Surface(
            onClick = { remote.send(RemoteAction("select")) }, enabled = enabled, shape = CircleShape,
            color = MaterialTheme.colorScheme.primary.copy(alpha = if (enabled) 1f else 0.38f),
            modifier = Modifier.size(metrics.select).align(Alignment.Center),
        ) {
            Box(contentAlignment = Alignment.Center) {
                Text("OK", color = MaterialTheme.colorScheme.onPrimary, style = MaterialTheme.typography.titleMedium, maxLines = 1,
                    modifier = Modifier.clearAndSetSemantics { contentDescription = "Select" })
            }
        }
    }
}

@Composable
private fun RemoteArrow(remote: RemoteCompanionModel, direction: String, label: String, turn: Float, size: Dp, modifier: Modifier) {
    val enabled = remote.controlling && remote.supports("navigate")
    val send = { remote.send(RemoteAction("navigate", buildJsonObject { put("direction", direction) })) }
    Box(modifier.size(size).pointerInput(direction, enabled) {
        if (enabled) detectTapGestures(onPress = { remote.beginHolding(direction); try { tryAwaitRelease() } finally { remote.stopHolding() } })
    }.semantics { contentDescription = label; role = Role.Button; onClick { if (enabled) send(); enabled } }, contentAlignment = Alignment.Center) {
        Icon(Icons.Filled.KeyboardArrowUp, contentDescription = null, tint = MaterialTheme.colorScheme.onSurface.copy(alpha = if (enabled) 1f else 0.38f),
            modifier = Modifier.size(size * 0.65f).rotate(turn))
    }
}

/** Not in control: who is, and the one button that asks for it. */
@Composable
private fun RemoteControlOffer(remote: RemoteCompanionModel) {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Text(
            if (remote.controlledByOther) (remote.control?.name ?: "Another phone") + " is controlling this screen." else "Tap Use as remote to request or resume control.",
            style = MaterialTheme.typography.bodyMedium, maxLines = 4, overflow = TextOverflow.Ellipsis,
        )
        Button(onClick = { remote.acquire(remote.controlledByOther) }, modifier = Modifier.fillMaxWidth()) {
            Text(if (remote.controlledByOther) "Take over" else "Use as remote", maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** The TV's track list is open: its choices, grouped by kind. Back on the grid closes it. */
@Composable
private fun RemoteTrackChoices(remote: RemoteCompanionModel, tracks: List<JsonObject>) {
    Column(Modifier.fillMaxSize().testTag(RemoteScrollTag).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        tracks.groupBy { it.string("kind") }.forEach { (kind, options) ->
            Text(kindLabel(kind), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.semantics { heading() })
            options.forEach { option ->
                OutlinedButton(
                    onClick = { remote.send(RemoteAction("choose_track", buildJsonObject { put("kind", kind); put("option_id", option.string("option_id")) })) },
                    enabled = remote.controlling, modifier = Modifier.fillMaxWidth(),
                ) { Text(option.string("label"), maxLines = 1, overflow = TextOverflow.Ellipsis) }
            }
        }
    }
}

/** The TV asks for text: the field, Send, and the way back to the pad. */
@Composable
private fun RemoteTextEntry(remote: RemoteCompanionModel, input: RemoteCompanionInput, nonce: String) {
    val sendText = { if (remote.state?.get("text_nonce")?.jsonPrimitive?.contentOrNull == nonce) remote.send(RemoteAction("text_replace", buildJsonObject { put("text_nonce", nonce); put("text", input.search) })) }
    Column(Modifier.fillMaxSize().testTag(RemoteScrollTag).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically)) {
        OutlinedTextField(
            input.search, onValueChange = { if (it.toByteArray().size <= 512) input.search = it }, label = { Text("Text for TV search", maxLines = 1, overflow = TextOverflow.Ellipsis) },
            singleLine = true, keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
            keyboardActions = androidx.compose.foundation.text.KeyboardActions(onSend = { sendText() }), modifier = Modifier.fillMaxWidth(),
        )
        Button(onClick = sendText, enabled = remote.controlling, modifier = Modifier.fillMaxWidth()) { Text("Send", maxLines = 1, overflow = TextOverflow.Ellipsis) }
        TextButton(onClick = { input.padOverText = nonce }, modifier = Modifier.fillMaxWidth()) { Text("Show the pad", maxLines = 1, overflow = TextOverflow.Ellipsis) }
    }
}
