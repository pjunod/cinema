package tv.plurx.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.focusGroup
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.LaunchedEffect
import tv.plurx.app.diagnostics.readReleaseProfileStatus
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import tv.plurx.app.BuildConfig
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.serverSettingsLabel
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.OfflineNetwork
import tv.plurx.app.data.OfflineQuality
import tv.plurx.app.data.PosterSize
import tv.plurx.app.data.SubtitleReadiness
import tv.plurx.app.data.ThemeId
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.livetv.TvLiveLayout
import tv.plurx.app.player.PreparedReplacementAdvisory
import tv.plurx.app.player.preparedSwitchAudioRequirements
import tv.plurx.app.player.isTelevision
import tv.plurx.app.player.preparedReplacementRequirements
import tv.plurx.app.ui.components.ChoicePicker
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.components.SafeTopRow
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.Muted
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import androidx.compose.runtime.saveable.rememberSaveable

internal val LANGS = listOf(
    "eng" to "English", "jpn" to "Japanese", "spa" to "Spanish", "fre" to "French",
    "ger" to "German", "ita" to "Italian", "por" to "Portuguese", "kor" to "Korean",
    "chi" to "Chinese", "rus" to "Russian", "hin" to "Hindi", "ara" to "Arabic",
)

internal fun appVersionLabel(versionName: String, versionCode: Int): String =
    "$versionName ($versionCode)"

@Composable
fun SettingsScreen(
    vm: AppViewModel,
    onBack: () -> Unit,
    onOpenLiveTvSettings: () -> Unit = {},
    onOpenSharing: () -> Unit = {},
    onOpenRemotes: () -> Unit = {},
    onOpenDiagnostics: () -> Unit = {},
    onOpenSetupCheck: () -> Unit = {},
) {
    val encoreTv = LocalEncoreTv.current
    val encore = encoreTv || LocalEncoreTouch.current
    val preferences by vm.preferences.collectAsStateWithLifecycle()
    val offlineRecords by vm.offlineRecords.collectAsStateWithLifecycle()
    val offlineBookRecords by vm.offlineBookRecords.collectAsStateWithLifecycle()
    val formFactor = currentFormFactor()
    val side = pageSide()
    var audio by rememberEntryPresentation("settings:audio") { mutableStateOf(LANGS.firstOrNull { it.first == vm.audioLang } ?: LANGS.first()) }
    var confirmingSignOut by rememberEntryPresentation("settings:confirmingSignOut") { mutableStateOf(false) }
    var diagnosticSignOutConfirmation by rememberEntryPresentation("settings:diagnosticSignOutConfirmation") { mutableStateOf(false) }
    val diagnosticState by tv.plurx.app.diagnostics.DiagnosticRuntime.state.collectAsStateWithLifecycle()
    if (diagnosticSignOutConfirmation && !encore) {
        AlertDialog(onDismissRequest={ diagnosticSignOutConfirmation=false },title={ Text("Clear pending local reports and sign out?") },
            text={ Text("Unsubmitted local captures and support credentials are cleared on sign-out. Export or finish a report first to keep it. Submitted reports remain at support.") },
            confirmButton={ TextButton(onClick={ diagnosticSignOutConfirmation=false; vm.logout() }) { Text("Clear local reports and sign out") } },
            dismissButton={ TextButton(onClick={ diagnosticSignOutConfirmation=false }) { Text("Cancel") } })
    }
    var approvingDevice by rememberEntryPresentation("settings:approvingDevice") { mutableStateOf(false) }
    if (approvingDevice && formFactor != FormFactor.Television) {
        DeviceSignInApprover(vm, onClose = { approvingDevice = false })
    }
    // A build fact, read once and shown in About: it has no switch, so it is
    // not a Developer entry (it left Developer on 2026-10-10).
    var profileStatus by remember { mutableStateOf("Checking release profile status…") }
    LaunchedEffect(Unit) { profileStatus = readReleaseProfileStatus() }
    val context = LocalContext.current
    val deviceSettings = remember(context) { SettingsStore(context) }
    val liveTvLayoutValue by deviceSettings.liveTvLayout.collectAsStateWithLifecycle(initialValue = null)
    val settingsScope = rememberCoroutineScope()
    val currentProfileHasDownloads = offlineRecords.any {
        it.serverInstanceId == vm.serverInstanceId && it.userId == vm.currentUserId
    } || offlineBookRecords.any {
        it.serverInstanceId == vm.serverInstanceId && it.userId == vm.currentUserId
    }

    if (confirmingSignOut && !encore) {
        AlertDialog(
            onDismissRequest = { confirmingSignOut = false },
            title = { Text("Keep this profile's downloads?") },
            text = {
                Text("Kept downloads stay on this device and reappear when this Cinema profile signs in again.")
            },
            confirmButton = {
                TextButton(onClick = vm::logout) { Text("Keep and sign out") }
            },
            dismissButton = {
                Row {
                    TextButton(onClick = { confirmingSignOut = false }) { Text("Cancel") }
                    TextButton(onClick = vm::logoutAndRemoveDownloads) {
                        Text("Remove and sign out")
                    }
                }
            },
        )
    }

    val signOut = {
        if ((diagnosticState.draft != null && diagnosticState.draft?.state != "submitted") || diagnosticState.pending.any { it.state != "submitted" }) diagnosticSignOutConfirmation = true
        else if (currentProfileHasDownloads) confirmingSignOut = true
        else vm.logout()
    }
    if (encore) {
        val state = SettingsState(
            vm = vm, preferences = preferences,
            audio = audio, onAudio = { audio = it; vm.setLanguages(it.first, vm.subLang) },
            liveTvLayout = TvLiveLayout.fromStorage(liveTvLayoutValue),
            onLiveTvLayout = { selected -> settingsScope.launch { deviceSettings.saveLiveTvLayout(selected.storageValue) } },
            profileStatus = profileStatus,
            onOpenLiveTvSettings = onOpenLiveTvSettings, onOpenSharing = onOpenSharing, onOpenRemotes = onOpenRemotes,
            onOpenDiagnostics = onOpenDiagnostics, onOpenSetupCheck = onOpenSetupCheck, onApproveDevice = { approvingDevice = true }, onSignOut = signOut,
        )
        if (encoreTv) EncoreSettings(state) else EncoreTouchSettings(state, onBack.takeUnless { LocalTabRoot.current })
        if (diagnosticSignOutConfirmation) EncoreQuestion(
            "Clear pending local reports?",
            "Unsubmitted local captures and support credentials are cleared on sign-out. Export or finish a report first to keep it. Submitted reports remain at support.",
            listOf("Cancel" to {}, "Clear local reports and sign out" to vm::logout),
        ) { diagnosticSignOutConfirmation = false }
        else if (confirmingSignOut) EncoreQuestion(
            "Keep this profile's downloads?",
            "Kept downloads stay on this device and reappear when this Cinema profile signs in again.",
            listOf("Keep and sign out" to vm::logout, "Remove and sign out" to vm::logoutAndRemoveDownloads, "Cancel" to {}),
        ) { confirmingSignOut = false }
        return
    }

    // This screen arrived with focus nowhere, so a television's first D-pad
    // press was spent finding a stop instead of moving between them. A tab's
    // first page draws no Back: focus goes to its first setting.
    val tabRoot = LocalTabRoot.current
    val arrivalFocus = remember { FocusRequester() }
    RequestInitialFocus(arrivalFocus)

    Column(Modifier.fillMaxSize().navigationBarsPadding()) {
        SafeTopRow(
            Modifier.fillMaxWidth().padding(start = if (tabRoot) side else side - 12.dp, end = side, top = 8.dp),
        ) {
            if (!tabRoot) TvIconButton(onClick = onBack, modifier = Modifier.focusRequester(arrivalFocus)) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
            }
            Text("Settings", style = MaterialTheme.typography.titleLarge)
        }

        val sectionModifier = Modifier.weight(1f)
        val playback: @Composable () -> Unit = {
            SettingsSection(
                "Playback",
                "Track choices apply when a title has more than one. Instant subtitle switching prepares " +
                    "subtitles from the first frame; After a short pause builds them the first time you turn them on.",
            ) {
                ChoicePicker("Quality", preferences.playbackQuality, PlaybackQuality.entries, { it.label }, vm::setPlaybackQuality)
                ChoicePicker("HDR display peak", preferences.hdrDisplayPeak,
                    tv.plurx.app.data.HdrDisplayPeak.entries, { it.label }, vm::setHdrDisplayPeak)
                Text("Auto uses the display's desired maximum luminance when known. " +
                    "Choose a value to override it on this device. Changes and HDMI display " +
                    "reports apply to the next playback; the current session keeps its target.",
                    style = MaterialTheme.typography.bodySmall)
                ChoicePicker("Audio language", audio, LANGS, { it.second }, onSelect = {
                    audio = it
                    vm.setLanguages(audio.first, vm.subLang)
                })
                ChoicePicker(
                    "Subtitle switching",
                    preferences.subtitleReadiness,
                    SubtitleReadiness.entries,
                    { it.label },
                    vm::setSubtitleReadiness,
                )
                PreferenceSwitch("Image subtitles are made for HDR", preferences.pgsHdrColors, vm::setPgsHdrColors)
                PreferenceSwitch("Autoplay next episode", preferences.autoplayNext, vm::setAutoplayNext)
                PreferenceSwitch("Skip intros and credits", preferences.autoSkip, vm::setAutoSkip)
                // A foldable only: Stop keeps what closing always did.
                if (hasHinge(LocalContext.current)) ChoicePicker("When you close the phone", preferences.closeBehaviour,
                    tv.plurx.app.data.CloseBehaviour.entries, { it.label }, vm::setCloseBehaviour)
                // Graduated from Developer: a finished, device-local switch with
                // its advisory rows. Every form factor draws it — televisions
                // included, which is where the requirements differ most.
                PreparedReplacementEnable(
                    enabled = preferences.preparedReplacement,
                    isTelevision = isTelevision(LocalContext.current),
                    onEnabled = vm::setPreparedReplacement,
                )
                DisplayCadenceSetting(vm.origin)
            }
        }
        val appearance: @Composable () -> Unit = {
            SettingsSection("Appearance", "Theme and room brightness are independent, matching the web viewer.") {
                ChoicePicker("Layout", preferences.layout, tv.plurx.app.data.ViewerLayout.entries, { it.label }, vm::setLayout)
                if (tabletNavigationOffered(preferences.layout)) ChoicePicker("Navigation", preferences.tabletNavigation, tv.plurx.app.data.TabletNavigation.entries, { it.label }, vm::setTabletNavigation)
                ChoicePicker("Theme", preferences.theme, ThemeId.entries, { it.label }, vm::setTheme)
                ChoicePicker("Appearance", preferences.appearance, Appearance.entries, { it.label }, vm::setAppearance)
                ChoicePicker("Poster size", preferences.posterSize, PosterSize.entries, { it.label }, vm::setPosterSize)
                if (formFactor == FormFactor.Television) {
                    ChoicePicker(
                        "Live TV layout",
                        TvLiveLayout.fromStorage(liveTvLayoutValue),
                        // `offered`, not `entries`: `channel_browser` renders
                        // as Preview, so listing all three showed two rows
                        // labelled Preview and picking the second one moved
                        // the selection to the first.
                        TvLiveLayout.offered,
                        { it.label },
                        { selected -> settingsScope.launch { deviceSettings.saveLiveTvLayout(selected.storageValue) } },
                    )
                }
            }
        }
        val downloads: @Composable () -> Unit = {
            if (formFactor != FormFactor.Television) {
                SettingsSection("Downloads", "Applied to new downloads on this device.") {
                    ChoicePicker(
                        "Quality",
                        preferences.offlineQuality,
                        OfflineQuality.entries,
                        { it.label },
                        vm::setOfflineQuality,
                    )
                    ChoicePicker(
                        "Download over",
                        preferences.offlineNetwork,
                        OfflineNetwork.entries,
                        { it.label },
                        vm::setOfflineNetwork,
                    )
                }
            }
        }

        Column(
            Modifier.fillMaxSize()
                .then(if (tabRoot) Modifier.focusRequester(arrivalFocus).focusGroup() else Modifier)
                .verticalScroll(rememberScrollState()).padding(horizontal = side, vertical = 16.dp).padding(bottom = LocalShellInsets.current.bottom),
            verticalArrangement = Arrangement.spacedBy(28.dp),
        ) {
            // Playback → Downloads → Appearance → Account → About on every
            // form factor. Wide layouts keep two columns: Playback (with
            // Downloads beneath it, where the form factor has downloads) on
            // the left and Appearance on the right, so reading order matches
            // the single column a phone shows.
            if (formFactor == FormFactor.Compact) {
                playback()
                AISubtitleSettingsSection(vm)
                downloads()
                appearance()
            } else {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(32.dp)) {
                    Column(sectionModifier, verticalArrangement = Arrangement.spacedBy(28.dp)) {
                        playback()
                        AISubtitleSettingsSection(vm)
                        downloads()
                    }
                    Column(sectionModifier) { appearance() }
                }
            }

            // Server Live TV settings, as on the web's Settings → Live TV. The
            // tuner, guide, recording and Library channel cards used to sit in
            // Developer; they are finished settings, so they live here.
            SettingsSection(
                "Live TV",
                "Tuner, programme guide, recording and Library channels for this server. Administrator access is required.",
            ) {
                PreferenceAction("On/off, tuner, guide, recording and Library channels", onClick = onOpenLiveTvSettings)
            }

            SettingsSection("Sharing", "Shared libraries and Source status.") {
                PreferenceAction("Shared libraries and Source status", onClick = onOpenSharing)
            }

            SettingsSection("Account", null) {
                LabeledValueRow("Signed in as", vm.username ?: "—")
                LabeledValueRow("Server", serverSettingsLabel(vm.serverName, vm.serverHostname) ?: vm.origin)
                // Approving from a television is out of scope, like scanning there.
                if (formFactor != FormFactor.Television) {
                    PreferenceAction("Sign in another device", onClick = { approvingDevice = true })
                    PreferenceSwitch("Offer to sign in nearby devices", preferences.nearbySignIn, vm::setNearbySignIn)
                }
                PreferenceAction("Change server", onClick = vm::changeServer)
                PreferenceAction(
                    "Sign out",
                    destructive = true,
                    onClick = signOut,
                )
            }

            SettingsSection("Help", "Save a bounded private incident, send it to support, or finish on a phone.") {
                tv.plurx.app.diagnostics.DiagnosticReportButton()
                PreferenceAction("Check the picture and the speakers", onClick = onOpenSetupCheck)
            }
            SettingsSection("Remotes & devices", "Cinema remotes, paired screens and background invitations.") {
                PreferenceAction("Remotes & devices", onClick = onOpenRemotes)
            }

            SettingsSection("About", null) {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    Text("App version", style = MaterialTheme.typography.bodyLarge)
                    Text(
                        appVersionLabel(BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE),
                        color = Muted,
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
                Text("Release startup profile", style = MaterialTheme.typography.bodyLarge)
                Text(profileStatus, style = MaterialTheme.typography.bodySmall, color = Muted)
            }

            // Still being built, so it sits under a Developer heading. It
            // reports and measures; nothing here turns captions on or off.
            SettingsSection("Developer", null) {
                var deviceCaptionsOpen by rememberSaveable { mutableStateOf(false) }
                PreferenceAction("On-device captions", onClick = { deviceCaptionsOpen = !deviceCaptionsOpen })
                if (deviceCaptionsOpen) DeviceCaptionDeveloperRows()
            }
        }
    }
}

/**
 * Settings → Playback → "Prepared replacement". Graduated from Developer with
 * its switch, its saved value and its advisory rows.
 *
 * The switch is on the left of nothing: it is never disabled, never gated, and
 * never conditioned on the rows beneath it. Those rows say what M5.5 measured
 * and whether this device meets it, so the person turning it on knows what
 * they are taking on — which is a different thing from a literal deciding for
 * them, and the only mechanism protocol v1 leaves available. The field it sets
 * is per platform and frozen; the measurement behind it is per device class.
 *
 * Two of the four conditions belong to a session rather than to the device, so
 * this screen states them and says so rather than scoring them.
 */
@Composable
private fun PreparedReplacementEnable(
    enabled: Boolean,
    isTelevision: Boolean,
    onEnabled: (Boolean) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        PreferenceSwitch("Prepared replacement", enabled, onEnabled)
        Text(
            "Tells the server this device can hold two live decode pipelines, " +
                "so a quality change can hand over on a second player instead " +
                "of reopening the first. Takes effect on the next playback. " +
                "When it cannot be used the player falls back to reopening in " +
                "place, which interrupts the picture briefly.",
            color = Muted,
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.padding(horizontal = 8.dp),
        )
        PreparedReplacementFacts(isTelevision)
    }
}

/**
 * What the last quality change did and what this device can hold, in blocks a
 * page may give a remote somewhere to stop on.
 */
@Composable
internal fun PreparedReplacementFacts(isTelevision: Boolean, block: @Composable (@Composable () -> Unit) -> Unit = { it() }) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        block { Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        // Two rows of advice about the last rung change, and nothing more.
        // Paul's standing rule is that features are not gated in code, so
        // these never block anything and nothing reads them back: they exist
        // so a change that reopened instead of handing over leaves a trace a
        // person can find, on a screen that is not inside a playback session.
        val advice = PreparedReplacementAdvisory.advice
        LabeledValueRow("Last change", advice.outcome ?: "—")
        LabeledValueRow("Server preparation", advice.preparation ?: "not reported")
        Text(
            "Advisory only. The switch is read once when a player opens, " +
                "so turning it on takes effect on the next playback; these rows " +
                "report what happened and never change it.",
            color = Muted,
            style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.padding(horizontal = 8.dp),
        )
        // M3's measurements of that same change, and the one audio measurement
        // this platform does not take. Advisory in the strict sense: there is
        // no switch here, nothing reads these back, and a condition that is not
        // met never blocks a quality change or the handoff above.
        advice.switch?.let { measured ->
            // A reading recorded with its window still open has nothing to say
            // about what it lacks: that is pending, not "Not measured".
            fun row(value: String?) = value ?: "Not measured".takeIf { measured.settled }
            row(measured.frames)?.let { LabeledValueRow("Frames at the switch", it) }
            row(measured.audio)?.let { LabeledValueRow("Audio at the switch", it) }
            row(measured.visibleIn)?.let { LabeledValueRow("Tap to new quality", it) }
        }
        } }
        block { Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(
            "Measuring the switch — what it needs, and what it cannot have:",
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.padding(horizontal = 8.dp),
        )
        preparedSwitchAudioRequirements(underrunCallbackAvailable = true)
            .forEach { (title, detail, met) ->
                LabeledValueRow(title, if (met) "Met" else "Not met")
                Text(
                    detail,
                    color = Muted,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.padding(horizontal = 8.dp),
                )
            }
        } }
        preparedReplacementRequirements(
            isTelevision = isTelevision,
            // A successor is never tunneled (requestsTunneling).
            tunnelingEnabled = false,
            sessionIsLive = null,
            observedDownloadBps = null,
            throughputKnown = false,
        ).forEach { requirement -> block {
            Column(
                Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 4.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(requirement.label, style = MaterialTheme.typography.bodyLarge)
                    Text(
                        requirement.status,
                        color = if (requirement.met == false) {
                            MaterialTheme.colorScheme.error
                        } else {
                            Muted
                        },
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
                Text(
                    requirement.detail,
                    color = Muted,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        } }
    }
}

@Composable
private fun SettingsSection(
    title: String,
    description: String?,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
        Text(title, style = MaterialTheme.typography.titleMedium)
        description?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium) }
        content()
    }
}

/** A label on the left and its read-only value on the right, like the About row. */
@Composable
internal fun LabeledValueRow(label: String, value: String) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, style = MaterialTheme.typography.bodyLarge)
        Text(value, color = Muted, style = MaterialTheme.typography.bodyMedium)
    }
}

/**
 * A full-width action row. The same focusable `tvFocusRing` + `clickable`
 * shape as [PreferenceSwitch] and `ChoicePicker`, so the D-pad lands on it
 * like any other setting; [destructive] paints the label in the theme's error
 * colour, the one convention this app has for an irreversible action.
 */
@Composable
internal fun PreferenceAction(label: String, destructive: Boolean = false, onClick: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.02f)
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            label,
            color = if (destructive) MaterialTheme.colorScheme.error else Color.Unspecified,
            style = MaterialTheme.typography.bodyLarge,
            modifier = Modifier.weight(1f),
        )
    }
}

/**
 * Settings → Playback → Match television refresh rate. The server key is
 * `playback_display_mode_match`, unchanged from when it sat in Developer. Name
 * and switch only; what it does and what the television must verify sit in a
 * collapsed Details row, and no observation there disables the switch. The
 * row is absent until the server settings load (administrator access).
 */
@Composable
private fun DisplayCadenceSetting(origin: String) {
    val state = tv.plurx.app.livetv.rememberLiveTvAdminState(origin, tv.plurx.app.livetv.LiveTvAdminSurface.Playback)
    LaunchedEffect(state) { state.load() }
    val settings = state.saved ?: return
    PreferenceSwitch(
        tv.plurx.app.livetv.LiveTvSettingsCard.DisplayCadence.title,
        settings.playback_display_mode_match,
    ) { if (!state.busy) state.write(tv.plurx.app.livetv.LiveTvSettingsChange.DisplayModeMatch(it)) }
    tv.plurx.app.ui.components.Disclosure("Details") { DisplayCadenceDetails(state) }
}

/** What matching the refresh rate needs from this television, as observed. */
@Composable
internal fun DisplayCadenceDetails(state: tv.plurx.app.livetv.LiveTvAdminState) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text("Requests only a same-resolution refresh rate matching the delivered cadence. A physical television and HDMI sink must verify the result; the observations below never disable or override the switch.")
        state.developerReadiness?.items?.firstOrNull { it.id == "android_display_mode_match" }
            ?.requirements?.forEach { requirement ->
                Text("${when (requirement.status) { "met" -> "Met"; "unmet" -> "Needs attention"; else -> "Not observable" }}: ${requirement.title}")
                Text(requirement.evidence, style = MaterialTheme.typography.bodySmall)
            } ?: Text("Readiness is unavailable. That does not gate the switch.")
        Text(state.message, style = MaterialTheme.typography.bodySmall)
    }
}

@Composable
private fun PreferenceSwitch(label: String, checked: Boolean, onCheckedChange: (Boolean) -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .tvFocusRing(MaterialTheme.shapes.small, focusedScale = 1.02f)
            .clickable { onCheckedChange(!checked) }
            .padding(horizontal = 8.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
        Switch(checked = checked, onCheckedChange = null)
    }
}

/**
 * The account's subtitle defaults and, for an administrator, what the server
 * does when a title has none. [prefs] and [settings] are what the screen
 * shows. Encore applies a choice when it is made ([choose]); the other
 * layouts keep theirs until Save.
 */
@androidx.compose.runtime.Stable
internal class SubtitleDefaults(private val vm: AppViewModel) {
    var prefs by mutableStateOf<tv.plurx.app.data.AISubtitlePreferences?>(null)
    var settings by mutableStateOf<tv.plurx.app.data.AISubtitleSettings?>(null)
    /** Read again after a save. Kept out of [settings], which says whether a newer choice was made meanwhile. */
    var readiness by mutableStateOf<tv.plurx.app.data.AISubtitleReadiness?>(null)
        private set
    var status by mutableStateOf("")
        private set
    /** Whether [status] says that something was stored. */
    var applied by mutableStateOf(false)
        private set
    var saving by mutableStateOf(false)
        private set
    private var storedPrefs: tv.plurx.app.data.AISubtitlePreferences? = null
    private var storedSettings: tv.plurx.app.data.AISubtitleSettings? = null
    private val writes = kotlinx.coroutines.sync.Mutex()
    private val auth = tv.plurx.app.data.Session.playbackAuthorization().generation
    private fun current() = tv.plurx.app.data.Session.playbackAuthorization().generation == auth

    suspend fun load() {
        try {
            val api = vm.api()
            val personal = api.aiSubtitlePreferences()
            if (current()) { prefs = personal; storedPrefs = personal }
            if (api.me().is_admin && current()) {
                val value = api.aiSubtitleSettings()
                if (current()) { settings = value; storedSettings = value; readiness = value.readiness }
            }
        } catch (e: kotlinx.coroutines.CancellationException) { throw e }
        catch (e: Exception) { if (current()) status = e.message ?: "Subtitle preferences are unavailable." }
    }

    /** Stores [value]; a newer edit made meanwhile stays on screen. */
    suspend fun save(value: tv.plurx.app.data.AISubtitlePreferences): Boolean = write("Subtitle defaults saved.", "Could not save subtitle defaults.") {
        val saved = vm.api().saveAISubtitlePreferences(value)
        if (current()) {
            storedPrefs = saved
            if (prefs === value) prefs = saved
            vm.setLanguages(vm.audioLang, if (saved.mode == "off") "off" else saved.language)
        }
    }

    suspend fun save(value: tv.plurx.app.data.AISubtitleSettings): Boolean = write("AI subtitle settings saved.", "Could not save AI subtitle settings.") {
        val api = vm.api()
        // A choice made while the one before it was being stored carries the older revision.
        val saved = api.saveAISubtitleSettings(value.copy(revision = storedSettings?.revision ?: value.revision).update())
        if (current()) {
            storedSettings = saved
            if (settings === value) settings = saved
        }
        // The save stands whether or not the servers' readiness can be read again.
        catchingUnlessCancelled { api.aiSubtitleSettings().readiness }.onSuccess { if (current()) readiness = it }
    }

    private suspend fun write(done: String, failed: String, action: suspend () -> Unit): Boolean {
        saving = true
        return try { action(); if (current()) { status = done; applied = true }; true }
        catch (e: kotlinx.coroutines.CancellationException) { throw e }
        catch (e: Exception) { if (current()) { status = e.message ?: failed; applied = false }; false }
        finally { saving = false }
    }

    /** Applies a choice at once. It outlives the page, and a refusal puts back what is stored. */
    fun choose(value: tv.plurx.app.data.AISubtitlePreferences) {
        prefs = value
        vm.viewModelScope.launch { writes.withLock { if (prefs === value && !save(value) && prefs === value) prefs = storedPrefs } }
    }

    fun choose(value: tv.plurx.app.data.AISubtitleSettings) {
        settings = value
        vm.viewModelScope.launch { writes.withLock { if (settings === value && !save(value) && settings === value) settings = storedSettings } }
    }
}

@Composable
internal fun rememberSubtitleDefaults(vm: AppViewModel): SubtitleDefaults {
    val state = remember(vm, tv.plurx.app.data.Session.playbackAuthorization().generation) { SubtitleDefaults(vm) }
    LaunchedEffect(state) { state.load() }
    return state
}

/** The account's language, or one this app has no name for. */
internal fun subtitleLanguages(language: String) = if (LANGS.any { it.first == language }) LANGS else LANGS + (language to language)
internal val SubtitleModes = listOf("auto" to "Auto \u00B7 only for foreign audio", "always" to "Always", "off" to "Off")
internal val SubtitleAudiences = listOf("everyone" to "Everyone", "admins" to "Admins only")
internal val SubtitleQualities = listOf("fast" to "Fast", "balanced" to "Balanced", "best" to "Best")

@Composable
private fun AISubtitleSettingsSection(vm: AppViewModel) {
    val state = rememberSubtitleDefaults(vm)
    var details by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    SettingsSection("Subtitles", "Applies to playback on your account.") {
        state.prefs?.let { value ->
            val languages = subtitleLanguages(value.language)
            ChoicePicker("Subtitle language", languages.first { it.first == value.language }, languages, { it.second },
                onSelect = { state.prefs = value.copy(language = it.first) })
            val modes = SubtitleModes
            ChoicePicker("Show subtitles", modes.firstOrNull { it.first == value.mode } ?: modes.first(),
                modes, { it.second }, onSelect = { state.prefs = value.copy(mode = it.first) })
            TextButton(enabled = !state.saving, onClick = { scope.launch { state.save(value) } }) { Text("Save defaults") }
        }
        state.settings?.let { value ->
            Text("When a title has no English subtitles", style = MaterialTheme.typography.titleMedium)
            PreferenceSwitch("Download a match", value.download_match) { state.settings = value.copy(download_match = it) }
            PreferenceSwitch("Translate its other subtitles", value.translate_text) { state.settings = value.copy(translate_text = it) }
            PreferenceSwitch("Create them from the audio", value.from_audio) { state.settings = value.copy(from_audio = it) }
            PreferenceSwitch("Also ahead of time for new titles", value.ahead_of_time) { state.settings = value.copy(ahead_of_time = it) }
            val audience = SubtitleAudiences
            ChoicePicker("Who can start AI subtitles", audience.firstOrNull { it.first == value.who } ?: audience.first(),
                audience, { it.second }, onSelect = { state.settings = value.copy(who = it.first) })
            val quality = SubtitleQualities
            ChoicePicker("AI quality", quality.firstOrNull { it.first == value.quality } ?: quality[1],
                quality, { it.second }, onSelect = { state.settings = value.copy(quality = it.first) })
            state.readiness?.let { readiness ->
                TextButton(onClick = { details = !details }) {
                    Text("Ready on ${readiness.summary.ready} of ${readiness.summary.nodes} servers")
                }
                if (details) readiness.nodes.forEach { node ->
                    LabeledValueRow(node.label, node.state.replaceFirstChar(Char::uppercase))
                }
            }
            TextButton(enabled = !state.saving, onClick = { scope.launch { state.save(value) } }) { Text("Save server settings") }
        }
        if (state.status.isNotEmpty()) Text(state.status, color = Muted)
    }
}
