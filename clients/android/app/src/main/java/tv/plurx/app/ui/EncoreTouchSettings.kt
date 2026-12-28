package tv.plurx.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.HelpOutline
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.AccountCircle
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.LiveTv
import androidx.compose.material.icons.filled.Palette
import androidx.compose.material.icons.filled.PlayCircle
import androidx.compose.material.icons.filled.Share
import androidx.compose.material.icons.filled.Subtitles
import androidx.compose.material3.Icon
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.changedToDown
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tv.plurx.app.data.serverSettingsLabel
import tv.plurx.app.livetv.LiveTvAdminSurface
import tv.plurx.app.livetv.rememberLiveTvAdminState
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.remote.remoteAction
import tv.plurx.app.ui.components.ChoicePicker
import tv.plurx.app.ui.components.PosterCard
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi

/*
 * Encore's Settings on a phone and a tablet (ENCORE-DESIGN-CONTRACT.md §5.2
 * and §5.3). A phone lists the categories with what they hold now and opens
 * one; a tablet keeps the list beside the open one. The rows themselves are
 * the television's (SettingsPane).
 */

private fun SettingsCategory.icon(): ImageVector = when (this) {
    SettingsCategory.Playback -> Icons.Filled.PlayCircle
    SettingsCategory.Subtitles -> Icons.Filled.Subtitles
    SettingsCategory.Appearance -> Icons.Filled.Palette
    SettingsCategory.LiveTv -> Icons.Filled.LiveTv
    SettingsCategory.Sharing -> Icons.Filled.Share
    SettingsCategory.Account -> Icons.Filled.AccountCircle
    SettingsCategory.Help -> Icons.AutoMirrored.Filled.HelpOutline
    SettingsCategory.About -> Icons.Filled.Info
}

/** What a category holds now, in one line. */
private fun SettingsState.summary(category: SettingsCategory, subtitles: SubtitleDefaults): String? = when (category) {
    SettingsCategory.Playback -> "${preferences.playbackQuality.label} quality · Next episode ${if (preferences.autoplayNext) "on" else "off"}"
    SettingsCategory.Subtitles -> subtitles.prefs?.let { value ->
        listOfNotNull(SubtitleModes.firstOrNull { it.first == value.mode }?.second?.substringBefore(" ·"), subtitleLanguages(value.language).first { it.first == value.language }.second).joinToString(" · ")
    } ?: "Language, and when they show"
    SettingsCategory.Appearance -> "${preferences.layout.label} · ${preferences.appearance.label.substringBefore(" (")} · ${preferences.posterSize.label} posters"
    SettingsCategory.LiveTv -> "Tuner, guide and recording"
    SettingsCategory.Sharing -> "Shared libraries"
    SettingsCategory.Account -> listOfNotNull(vm.username?.let { "Signed in as $it" }, serverSettingsLabel(vm.serverName, vm.serverHostname)).joinToString(" · ").ifEmpty { null }
    SettingsCategory.Help, SettingsCategory.About -> null
}

/** [onBack] is null on a tab's first page, which draws no Back. */
@Composable
internal fun EncoreTouchSettings(state: SettingsState, onBack: (() -> Unit)?) {
    // Null on a phone means the list. Turning a foldable keeps the category that is open.
    var category by rememberSaveable { mutableStateOf<SettingsCategory?>(null) }
    val pane = remember { PaneFocus({ null }, {}) }
    // Read here, not in the pane, so changing category asks the server once.
    val subtitles = rememberSubtitleDefaults(state.vm)
    val cadence = rememberLiveTvAdminState(state.vm.origin, LiveTvAdminSurface.Playback)
    LaunchedEffect(cadence) { cadence.load() }
    val list = rememberScrollState()

    if (currentFormFactor() == FormFactor.Compact) {
        val open = category
        BackHandler(enabled = open != null) { category = null }
        if (open != null) key(open) {
            TouchSettingsPage(open.label, { category = null }) { SettingsPane(state, open, pane, subtitles, cadence) }
        } else TouchSettingsPage("Settings", onBack, list) {
            @Composable fun rows(entries: List<SettingsCategory>) = TouchSettingsCard(null) {
                entries.forEach { entry -> CategoryRow(entry, state.summary(entry, subtitles)) { category = entry } }
            }
            rows(SettingsCategory.entries.filter { it < SettingsCategory.Help })
            rows(listOf(SettingsCategory.Help, SettingsCategory.About))
        }
        return
    }

    val shown = category ?: SettingsCategory.Playback
    Row(Modifier.fillMaxSize().encorePageSides()) {
        Column(Modifier.width(296.dp).fillMaxHeight().verticalScroll(list).statusBarsPadding().padding(horizontal = 16.dp).padding(top = 8.dp, bottom = 16.dp + encoreCovered())) {
            Row(Modifier.heightIn(min = 52.dp).padding(bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                if (onBack != null) SettingsBack(onBack)
                EncorePageTitle("Settings", Modifier.padding(start = if (onBack != null) 4.dp else 16.dp))
            }
            SettingsCategory.entries.forEach { entry ->
                val on = entry == shown
                Row(
                    Modifier.fillMaxWidth().padding(vertical = 2.dp).clip(encoreCorner()).background(if (on) SurfaceHi else Bg)
                        .remoteAction("settings:${entry.name}", entry.label) { category = entry; RemoteOutcome.Applied }
                        .clickable(role = Role.Tab) { category = entry }.semantics { selected = on }
                        .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp),
                ) {
                    Icon(entry.icon(), contentDescription = null, tint = if (on) Accent else Muted, modifier = Modifier.size(24.dp))
                    Text(entry.label, color = if (on) Accent else OnBg, fontSize = 16.sp, lineHeight = 20.sp, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium)
                }
            }
        }
        Box(Modifier.width(1.dp).fillMaxHeight().background(Outline))
        key(shown) {
            Column(
                Modifier.weight(1f).fillMaxHeight().testTag("settings-pane").verticalScroll(rememberScrollState()).statusBarsPadding()
                    .padding(horizontal = pageSide()).padding(top = 8.dp, bottom = 16.dp + encoreCovered()),
                verticalArrangement = Arrangement.spacedBy(20.dp),
            ) {
                Box(Modifier.heightIn(min = 52.dp), contentAlignment = Alignment.CenterStart) {
                    Text(shown.label, color = OnBg, fontSize = 22.sp, lineHeight = 28.sp, fontWeight = FontWeight.Bold, modifier = Modifier.semantics { heading() })
                }
                SettingsPane(state, shown, pane, subtitles, cadence)
            }
        }
    }
}

@Composable
private fun SettingsBack(onBack: () -> Unit) =
    EncorePlainIcon(Icons.AutoMirrored.Filled.ArrowBack, "Back", onBack, Modifier.remoteAction("settings:back", "Back") { onBack(); RemoteOutcome.Applied })

/** A page of cards under its title, which stays; the cards run on behind the bar. */
@Composable
internal fun TouchSettingsPage(title: String, onBack: (() -> Unit)?, scroll: androidx.compose.foundation.ScrollState = rememberScrollState(), content: @Composable ColumnScope.() -> Unit) {
    val side = pageSide()
    Column(Modifier.fillMaxSize().encorePageSides().statusBarsPadding()) {
        Row(Modifier.fillMaxWidth().heightIn(min = 52.dp).padding(start = if (onBack == null) side else side - 12.dp, end = side), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            onBack?.let { SettingsBack(it) }
            EncorePageTitle(title)
        }
        Column(
            Modifier.fillMaxSize().verticalScroll(scroll).padding(horizontal = side).padding(top = 8.dp, bottom = 16.dp + encoreCovered()),
            verticalArrangement = Arrangement.spacedBy(20.dp), content = content,
        )
    }
}

/** Rows in one card with a hairline between them: each paints its own ground over the card's, which is the line's colour. */
@Composable
internal fun TouchSettingsCard(title: String?, rows: @Composable ColumnScope.() -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        title?.let { Text(it, color = Muted, fontSize = 14.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(start = 4.dp).semantics { heading() }) }
        Column(
            Modifier.fillMaxWidth().clip(encoreCorner()).background(Outline).border(1.dp, Outline, encoreCorner()),
            verticalArrangement = Arrangement.spacedBy(1.dp), content = rows,
        )
    }
}

@Composable
private fun CategoryRow(category: SettingsCategory, summary: String?, onOpen: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().background(SurfaceColor)
            .remoteAction("settings:${category.name}", category.label) { onOpen(); RemoteOutcome.Applied }
            .clickable(role = Role.Button, onClick = onOpen)
            .heightIn(min = if (summary == null) 52.dp else 68.dp).padding(horizontal = 14.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Icon(category.icon(), contentDescription = null, tint = Muted, modifier = Modifier.size(24.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(category.label, color = OnBg, fontSize = 16.sp, lineHeight = 21.sp, fontWeight = FontWeight.SemiBold)
            summary?.let { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 17.sp, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        }
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, contentDescription = null, tint = Muted, modifier = Modifier.size(20.dp))
    }
}

/** A setting that is on or off. */
@Composable
internal fun TouchToggle(label: String, help: String, checked: Boolean, onChange: (Boolean) -> Unit, modifier: Modifier) {
    Row(
        modifier.fillMaxWidth().remoteAction("settings:toggle:$label", label) { onChange(!checked); RemoteOutcome.Applied }
            .toggleable(checked, role = Role.Switch, onValueChange = onChange)
            .heightIn(min = EncoreSettingHeight).padding(horizontal = 14.dp, vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
            Text(label, color = OnBg, fontSize = 15.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold)
            Text(help, color = Muted, fontSize = 13.sp, lineHeight = 17.sp)
        }
        // Amber is for progress, the main action and where you are, so this is not.
        Switch(checked, onCheckedChange = null, colors = SwitchDefaults.colors(
            checkedThumbColor = Bg, checkedTrackColor = OnBg, checkedBorderColor = OnBg,
            uncheckedThumbColor = Muted, uncheckedTrackColor = SurfaceHi, uncheckedBorderColor = Muted,
        ))
    }
}

/** A choice of a few, side by side where the row is wide enough for them; otherwise it opens the sheet like any other. */
@Composable
internal fun <T> TouchSegments(pane: PaneFocus, label: String, help: String, value: T, options: List<T>, name: (T) -> String, onSelect: (T) -> Unit) {
    val width = options.size * 112
    BoxWithConstraints {
        if (maxWidth < (width + 180).dp) ChoicePicker(label, value, options, name, onSelect, pane.row(label), help = help)
        else Row(
            pane.row(label).fillMaxWidth().heightIn(min = 80.dp).padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(24.dp),
        ) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                Text(label, color = OnBg, fontSize = 15.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold)
                Text(help, color = Muted, fontSize = 13.sp, lineHeight = 17.sp)
            }
            EncoreSegments(options.map(name), options.indexOf(value), { onSelect(options[it]) }, Modifier.width(width.dp), item = { index ->
                Modifier.remoteAction("choice:$label:$index", "$label, ${name(options[index])}") { onSelect(options[index]); RemoteOutcome.Applied }
            })
        }
    }
}

/** Posters from Home at the size that is chosen. They show the size and open nothing. */
@Composable
internal fun PosterPreview(vm: AppViewModel, pane: PaneFocus) {
    val home by vm.home.collectAsStateWithLifecycle()
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val posters = (home.hubs.recently_added + home.libraryItems.values.flatten()).distinctBy { it.id }.filter { it.poster != null }.take(8)
    if (posters.isEmpty()) return
    val width = posterWidth(preferences.posterSize)
    Row(
        Modifier.fillMaxWidth().background(SurfaceColor).clipToBounds().clearAndSetSemantics { }.testTag("poster-preview")
            // A touch is not for the posters; a drag still moves the page.
            .pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { if (it.changedToDown()) it.consume() } } }
            .padding(start = 14.dp, top = 16.dp, bottom = 16.dp),
    ) {
        BoxWithConstraints {
            // Whole posters only, and at least one.
            val count = ((maxWidth + 2.dp) / (width + encoreGap())).toInt().coerceAtLeast(1)
            Row(horizontalArrangement = Arrangement.spacedBy(encoreGap())) {
                posters.take(count).forEach { PosterCard(it, width = width, remoteEnabled = false) { } }
            }
        }
    }
}
