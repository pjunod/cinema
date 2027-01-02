package tv.plurx.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.BuildConfig
import tv.plurx.app.data.Appearance
import tv.plurx.app.livetv.LiveTvAdminState
import tv.plurx.app.data.OfflineQuality
import tv.plurx.app.data.OfflineNetwork
import tv.plurx.app.data.CloseBehaviour
import tv.plurx.app.data.HdrDisplayPeak
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.SubtitleReadiness
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.TabletNavigation
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.data.ViewerPreferences
import tv.plurx.app.diagnostics.openDiagnosticReport
import tv.plurx.app.data.serverSettingsLabel
import tv.plurx.app.livetv.LiveTvAdminSurface
import tv.plurx.app.livetv.LiveTvSettingsCard
import tv.plurx.app.livetv.LiveTvSettingsChange
import tv.plurx.app.livetv.TvLiveLayout
import tv.plurx.app.livetv.rememberLiveTvAdminState
import tv.plurx.app.player.isTelevision
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.components.ChoicePicker
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import tv.plurx.app.ui.theme.SurfaceHi

/*
 * Encore's Settings on a television (ENCORE-DESIGN-CONTRACT.md §5.1): the
 * categories on the left, the one in focus on the right, a line of help under
 * each setting and its value at the end of the row. Every choice applies when
 * it is made. What only reports or measures is a page of its own.
 *
 * Focus map: docs/clients/ENCORE-TV-FOCUS-MAPS.md §1, "Settings".
 */

internal enum class SettingsCategory(val label: String) {
    Playback("Playback"), Subtitles("Subtitles"), Appearance("Appearance"), LiveTv("Live TV and recordings"),
    Sharing("Sharing"), Account("Account"), Help("Help"), About("About"),
}

/** The rows of the pane on screen, by name, and the one the remote was last on. */
internal class PaneFocus(private val last: () -> String?, private val onRow: (String) -> Unit) {
    private val rows = linkedMapOf<String, FocusRequester>()

    /** Goes on a row, first in its modifier. */
    @Composable
    fun row(name: String): Modifier {
        val requester = remember { FocusRequester() }
        DisposableEffect(name) { rows[name] = requester; onDispose { rows.remove(name, requester) } }
        // On touch a row paints its own ground: the hairlines are the card showing between two rows.
        return (if (LocalEncoreTouch.current) Modifier.background(SurfaceColor) else Modifier).focusRequester(requester).onFocusChanged { if (it.isFocused) onRow(name) }
    }

    /** Onto the row last used, or the pane's first. False when it has none. */
    fun enter(): Boolean = (rows[last()] ?: rows.values.firstOrNull())?.let { runCatching { it.requestFocus() }.isSuccess } ?: false
}

/** What Settings shows and where its rows lead. */
internal class SettingsState(
    val vm: AppViewModel,
    val preferences: ViewerPreferences,
    val audio: Pair<String, String>,
    val onAudio: (Pair<String, String>) -> Unit,
    val liveTvLayout: TvLiveLayout,
    val onLiveTvLayout: (TvLiveLayout) -> Unit,
    val profileStatus: String,
    val onOpenLiveTvSettings: () -> Unit,
    val onOpenSharing: () -> Unit,
    val onOpenRemotes: () -> Unit,
    val onOpenDiagnostics: () -> Unit,
    val onOpenSetupCheck: () -> Unit,
    val onApproveDevice: () -> Unit,
    val onSignOut: () -> Unit,
)

@Composable
internal fun EncoreSettings(state: SettingsState) {
    val vm = state.vm
    var category by rememberSaveable { mutableStateOf(SettingsCategory.Playback) }
    // Saved with the page: a row that opened another page takes focus back.
    var row by rememberSaveable { mutableStateOf<String?>(null) }
    val pane = remember { PaneFocus({ row }, { row = it }) }
    val names = remember { SettingsCategory.entries.associateWith { FocusRequester() } }
    LaunchedEffect(Unit) {
        withFrameNanos { }
        if (row == null || !pane.enter()) runCatching { names.getValue(category).requestFocus() }
    }
    // Read here, not in the pane, so passing over a category asks the server once.
    val subtitles = rememberSubtitleDefaults(vm)
    val cadence = rememberLiveTvAdminState(vm.origin, LiveTvAdminSurface.Playback)
    LaunchedEffect(cadence) { cadence.load() }

    Row(Modifier.fillMaxSize().padding(start = EncoreTvEdge, end = EncoreTvEdge, top = 4.dp, bottom = 27.dp)) {
        Column(
            Modifier.width(230.dp).fillMaxHeight().verticalScroll(rememberScrollState())
                // From the pane or the tabs, back to the category on screen.
                .focusProperties { onEnter = { if (requestedFocusDirection != FocusDirection.Enter) names.getValue(category).requestFocus() } }
                .focusGroup(),
            verticalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            SettingsCategory.entries.forEach { entry ->
                CategoryName(entry.label, entry == category, Modifier.focusRequester(names.getValue(entry)), { if (entry != category) { category = entry; row = null } }) { pane.enter() }
            }
        }
        Box(Modifier.padding(horizontal = 24.dp).width(1.dp).fillMaxHeight().background(Outline))
        Column(
            Modifier.weight(1f)
                .focusProperties { onEnter = { if (requestedFocusDirection != FocusDirection.Enter && !pane.enter()) cancelFocusChange() } }
                .focusGroup(),
        ) {
            Text(category.label, color = OnBg, fontSize = 22.sp, lineHeight = 27.sp, fontWeight = FontWeight.Bold, modifier = Modifier.padding(start = 16.dp, bottom = 12.dp))
            key(category) {
                Column(
                    Modifier.fillMaxWidth().background(SurfaceColor, MaterialTheme.shapes.large).border(1.dp, Outline, MaterialTheme.shapes.large)
                        .verticalScroll(rememberScrollState()).padding(6.dp),
                ) {
                    SettingsPane(state, category, pane, subtitles, cadence)
                }
            }
        }
    }
}

/** The settings of one [category]; Encore's touch pages draw the same rows in cards. */
@Composable
internal fun SettingsPane(state: SettingsState, category: SettingsCategory, pane: PaneFocus, subtitles: SubtitleDefaults, cadence: LiveTvAdminState) {
    val vm = state.vm
    val preferences = state.preferences
    val touch = LocalEncoreTouch.current
    val device = if (touch) "this device" else "this TV"
    when (category) {
        SettingsCategory.Playback -> {
            SettingsGroup("Picture and sound") {
                Choice(pane, "Quality", "The most a title may use on $device", preferences.playbackQuality, PlaybackQuality.entries, { it.label }, vm::setPlaybackQuality)
                Choice(pane, "HDR display peak", "Auto uses what the display reports", preferences.hdrDisplayPeak, HdrDisplayPeak.entries, { it.label }, vm::setHdrDisplayPeak, short = { it.label.substringBefore(" (") })
                Choice(pane, "Audio language", "When a title has more than one", state.audio, LANGS, { it.second }, state.onAudio)
            }
            SettingsGroup("While you watch") {
                Toggle(pane, "Autoplay next episode", "Starts the next one when an episode ends", preferences.autoplayNext, vm::setAutoplayNext)
                Toggle(pane, "Skip intros and credits", "Moves past them without asking", preferences.autoSkip, vm::setAutoSkip)
                // A foldable only: Stop keeps what closing always did.
                if (touch && hasHinge(LocalContext.current)) Choice(pane, "When you close the phone", "What a playing title does", preferences.closeBehaviour, CloseBehaviour.entries, { it.label }, vm::setCloseBehaviour)
                Toggle(pane, "Prepared replacement", "Changes quality without stopping the picture", preferences.preparedReplacement, vm::setPreparedReplacement)
                cadence.saved?.let { saved ->
                    Toggle(pane, LiveTvSettingsCard.DisplayCadence.title, "Asks the TV for the title's own frame rate", saved.playback_display_mode_match) { if (!cadence.busy) cadence.write(LiveTvSettingsChange.DisplayModeMatch(it)) }
                }
            }
            if (touch) SettingsGroup("Downloads") {
                Choice(pane, "Download quality", "For new downloads on this device", preferences.offlineQuality, OfflineQuality.entries, { it.label }, vm::setOfflineQuality, short = { it.label.substringBefore(" \u00B7") })
                Choice(pane, "Download over", "The networks a download may use", preferences.offlineNetwork, OfflineNetwork.entries, { it.label }, vm::setOfflineNetwork)
            }
        }
        SettingsCategory.Subtitles -> SubtitlesPane(
            pane, subtitles, preferences.subtitleReadiness, vm::setSubtitleReadiness, preferences.pgsHdrColors, vm::setPgsHdrColors,
        )
        SettingsCategory.Appearance -> {
            SettingsGroup("Look") {
                Choice(pane, "Layout", "How Cinema is arranged on $device", preferences.layout, ViewerLayout.entries, { it.label }, vm::setLayout)
                if (tabletNavigationOffered(preferences.layout)) Choice(pane, "Navigation", "Where the menu sits", preferences.tabletNavigation, TabletNavigation.entries, { it.label }, vm::setTabletNavigation)
                Choice(pane, "Theme", "Colours", preferences.theme, ThemeId.entries, { it.label }, vm::setTheme)
                if (touch) TouchSegments(pane, "Appearance", "Light or dark", preferences.appearance, listOf(Appearance.Dark, Appearance.Light, Appearance.System), { if (it == Appearance.System) "System" else it.label }, vm::setAppearance)
                else Choice(pane, "Appearance", "Light or dark", preferences.appearance, Appearance.entries, { it.label }, vm::setAppearance)
            }
            SettingsGroup("Posters") {
                if (touch) {
                    TouchSegments(pane, "Poster size", "Applies to rows and libraries", preferences.posterSize, PosterSize.entries, { it.label }, vm::setPosterSize)
                    PosterPreview(vm, pane)
                } else {
                    Choice(pane, "Poster size", "Applies to rows and libraries", preferences.posterSize, PosterSize.entries, { it.label }, vm::setPosterSize)
                }
            }
        }
        SettingsCategory.LiveTv -> SettingsGroup(null) {
            if (!touch) Choice(pane, "Live TV layout", "Where the guide sits while a channel plays", state.liveTvLayout, TvLiveLayout.offered, { it.label }, state.onLiveTvLayout)
            Opens(pane, "Tuner, guide and recording", "On/off, tuner, guide, recording and Library channels. For administrators", state.onOpenLiveTvSettings)
        }
        SettingsCategory.Sharing -> SettingsGroup(null) { Opens(pane, "Shared libraries", "Libraries shared with this server, and their status", state.onOpenSharing) }
        SettingsCategory.Account -> {
            SettingsGroup("Profile") {
                SettingFact("Signed in as", vm.username ?: "\u2014")
                SettingFact("Server", serverSettingsLabel(vm.serverName, vm.serverHostname) ?: vm.origin)
            }
            SettingsGroup("Devices") {
                if (touch) {
                    Opens(pane, "Sign in another device", "With the code or the picture it shows", state.onApproveDevice)
                    Toggle(pane, "Offer to sign in nearby devices", "Tells you when one near you is waiting", preferences.nearbySignIn, vm::setNearbySignIn)
                }
                Opens(pane, "Remotes and devices", "Cinema remotes, paired screens and background invitations", state.onOpenRemotes)
            }
            SettingsGroup("Session") {
                Opens(pane, "Change server", "Connects $device to another Cinema server", vm::changeServer)
                Opens(pane, "Sign out", "Ends this profile's session on $device", state.onSignOut)
            }
        }
        SettingsCategory.Help -> SettingsGroup(null) {
            Opens(pane, "Report a problem", if (touch) "Saves a private report to send to support" else "Saves a private report to send to support or finish on a phone") { openDiagnosticReport("other", null, null) }
            Opens(pane, "Diagnostics", "What playback, the display and captions can do on $device", state.onOpenDiagnostics)
            Opens(pane, "Setup check", "Short clips to check the picture and the speakers", state.onOpenSetupCheck)
        }
        SettingsCategory.About -> SettingsGroup(null) {
            SettingFact("App version", appVersionLabel(BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE))
            SettingFact("Release startup profile", null, state.profileStatus)
        }
    }
}

/** Rows that belong together. A television's pane is one card; on touch each group is, under its [title]. */
@Composable
private fun SettingsGroup(title: String?, rows: @Composable ColumnScope.() -> Unit) {
    if (LocalEncoreTouch.current) TouchSettingsCard(title, rows) else Column(content = rows)
}

@Composable
private fun SubtitlesPane(
    pane: PaneFocus, state: SubtitleDefaults, readiness: SubtitleReadiness, onReadiness: (SubtitleReadiness) -> Unit,
    hdrColors: Boolean, onHdrColors: (Boolean) -> Unit,
) {
    SettingsGroup("Your account and this device") {
        state.prefs?.let { value ->
            Choice(pane, "Show subtitles", "On your account, on every device", SubtitleModes.firstOrNull { it.first == value.mode } ?: SubtitleModes.first(), SubtitleModes, { it.second }, { state.choose(value.copy(mode = it.first)) }, short = { it.second.substringBefore(" \u00B7") })
            val languages = subtitleLanguages(value.language)
            Choice(pane, "Subtitle language", "On your account, on every device", languages.first { it.first == value.language }, languages, { it.second }, { state.choose(value.copy(language = it.first)) })
        }
        Choice(pane, "Subtitle switching", "Instant prepares subtitles from the first frame", readiness, SubtitleReadiness.entries, { it.label }, onReadiness)
        Toggle(pane, "Image subtitles are made for HDR", "Only if they look dim or grey on HDR titles", hdrColors, onHdrColors)
    }
    state.settings?.let { value ->
        val missing = "When a title has no English subtitles"
        if (!LocalEncoreTouch.current) Text(missing, color = Muted, style = MaterialTheme.typography.labelLarge, modifier = Modifier.padding(start = 16.dp, top = 14.dp, bottom = 4.dp))
        SettingsGroup(missing) {
            Toggle(pane, "Download a match", "Looks for subtitles made for this file", value.download_match) { state.choose(value.copy(download_match = it)) }
            Toggle(pane, "Translate its other subtitles", "From another language to English", value.translate_text) { state.choose(value.copy(translate_text = it)) }
            Toggle(pane, "Create them from the audio", "Your servers listen and write them", value.from_audio) { state.choose(value.copy(from_audio = it)) }
            Toggle(pane, "Also ahead of time for new titles", "Before anyone presses Play", value.ahead_of_time) { state.choose(value.copy(ahead_of_time = it)) }
            Choice(pane, "Who can start AI subtitles", null, SubtitleAudiences.firstOrNull { it.first == value.who } ?: SubtitleAudiences.first(), SubtitleAudiences, { it.second }, { state.choose(value.copy(who = it.first)) })
            Choice(
                pane, "AI quality", state.readiness?.summary?.let { "Ready on ${it.ready} of ${it.nodes} servers" },
                SubtitleQualities.firstOrNull { it.first == value.quality } ?: SubtitleQualities[1], SubtitleQualities, { it.second }, { state.choose(value.copy(quality = it.first)) },
            )
        }
    }
    // A choice that applied needs no words; one that did not says why.
    if (state.status.isNotEmpty() && !state.applied) Text(state.status, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(16.dp))
}

/** A category: the pane follows focus, and Select goes into it. */
@Composable
private fun CategoryName(label: String, selected: Boolean, modifier: Modifier, onShow: () -> Unit, onOpen: () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    Box(
        modifier
            .fillMaxWidth()
            .onFocusChanged { focused = it.isFocused; if (it.isFocused) onShow() }
            .encoreFocusFill(focused, MaterialTheme.shapes.medium, rest = if (selected) SurfaceHi else Color.Transparent, scale = 1f)
            .clickable(role = Role.Tab, onClick = onOpen)
            .semantics { this.selected = selected }
            .height(42.dp).padding(horizontal = 14.dp),
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(label, color = encoreInk(focused, if (selected) Accent else Muted), fontSize = 14.sp, fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** A setting's row, and how far it grows in focus: up to its card's edge. */
internal val EncoreSettingHeight = 60.dp
internal const val EncoreSettingScale = 1.015f

@Composable
private fun <T> Choice(
    pane: PaneFocus, label: String, help: String?, value: T, options: List<T>, optionLabel: (T) -> String, onSelect: (T) -> Unit,
    /** The value as the row names it, where the list's words are longer. */
    short: (T) -> String = optionLabel,
) = ChoicePicker(label, value, options, optionLabel, onSelect, pane.row(label), help = help, chipLabel = short)

@Composable
private fun Toggle(pane: PaneFocus, label: String, help: String, checked: Boolean, onChange: (Boolean) -> Unit) =
    if (LocalEncoreTouch.current) TouchToggle(label, help, checked, onChange, pane.row(label))
    else EncoreRow(label, help, { onChange(!checked) }, pane.row(label), value = if (checked) "On" else "Off", minHeight = EncoreSettingHeight, scale = EncoreSettingScale)

@Composable
private fun Opens(pane: PaneFocus, label: String, help: String, onOpen: () -> Unit) =
    EncoreRow(label, help, onOpen, pane.row(label), chevron = true, minHeight = EncoreSettingHeight, scale = EncoreSettingScale)

/** Something Settings states and nobody sets. */
@Composable
private fun SettingFact(label: String, value: String?, detail: String? = null) {
    Row(Modifier.fillMaxWidth().background(SurfaceColor).padding(horizontal = 14.dp, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Column(Modifier.weight(1f)) {
            Text(label, color = OnBg, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
            detail?.let { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 17.sp) }
        }
        value?.let { Text(it, color = Muted, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis) }
    }
}

/** A question with its answers, first one focused; Back is the same as not answering. */
@Composable
internal fun EncoreQuestion(title: String, explanation: String, answers: List<Pair<String, () -> Unit>>, onClose: () -> Unit) {
    EncorePanel(title, listOf(EncorePanelTab(title, answers.mapIndexed { index, (label, act) -> RemoteChoice("answer:$index", label) { act(); RemoteOutcome.Applied } }) {
        Text(explanation, color = Muted, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp))
    }), onClose)
}

/** What playback, the display and captions can do on this device. Nothing here is a setting. */
@Composable
internal fun EncoreDiagnostics(origin: String, onBack: () -> Unit = {}) {
    val cadence = rememberLiveTvAdminState(origin, LiveTvAdminSurface.Playback)
    LaunchedEffect(cadence) { cadence.load() }
    val arrival = remember { FocusRequester() }
    val touch = LocalEncoreTouch.current
    if (!touch) RequestInitialFocus(arrival)
    if (touch) TouchSettingsPage("Diagnostics", onBack) { DiagnosticFacts(cadence, Modifier) }
    else Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(start = EncoreTvEdge, end = EncoreTvEdge, top = 4.dp, bottom = 27.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text("Diagnostics", color = OnBg, fontSize = 22.sp, lineHeight = 27.sp, fontWeight = FontWeight.Bold)
        DiagnosticFacts(cadence, Modifier.focusRequester(arrival))
    }
}

@Composable
private fun ColumnScope.DiagnosticFacts(cadence: LiveTvAdminState, first: Modifier) {
    @Composable fun section(title: String, first: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) = EncoreReadable(first) {
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) { Text(title, color = Muted, style = MaterialTheme.typography.labelLarge); content() }
    }
    if (LocalEncoreTouch.current) {
        Text("Refresh rate matching", color = OnBg, style = MaterialTheme.typography.titleMedium)
        EncoreReadable { DisplayCadenceDetails(cadence) }
    } else section("Refresh rate matching", first) { DisplayCadenceDetails(cadence) }
    Text("Prepared replacement", color = OnBg, style = MaterialTheme.typography.titleMedium)
    PreparedReplacementFacts(isTelevision(LocalContext.current)) { block -> EncoreReadable { block() } }
    Text("On-device captions", color = OnBg, style = MaterialTheme.typography.titleMedium)
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) { DeviceCaptionDeveloperRows() }
}
