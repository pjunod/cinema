import SwiftUI

/// A selectable language (id == the server's ISO 639-2/B code).
private struct Lang: Identifiable {
    let id: String
    let name: String
}

private let languages: [Lang] = [
    Lang(id: "eng", name: "English"), Lang(id: "jpn", name: "Japanese"),
    Lang(id: "spa", name: "Spanish"), Lang(id: "fre", name: "French"),
    Lang(id: "ger", name: "German"), Lang(id: "ita", name: "Italian"),
    Lang(id: "por", name: "Portuguese"), Lang(id: "kor", name: "Korean"),
    Lang(id: "chi", name: "Chinese"), Lang(id: "rus", name: "Russian"),
    Lang(id: "hin", name: "Hindi"), Lang(id: "ara", name: "Arabic"),
]
private let subtitleLanguages: [Lang] = [Lang(id: "off", name: "Off")] + languages

/// The audio languages Settings offers, for a layout that draws its own rows.
enum SettingsLanguage {
    static var audio: [(id: String, name: String)] { languages.map { ($0.id, $0.name) } }
}

enum AppBuildInfo {
    static func label(version: String?, build: String?) -> String {
        let version = version?.trimmingCharacters(in: .whitespacesAndNewlines)
        let build = build?.trimmingCharacters(in: .whitespacesAndNewlines)
        let readableVersion = version.flatMap { $0.isEmpty ? nil : $0 } ?? "Unknown"
        guard let build, !build.isEmpty else { return readableVersion }
        return "\(readableVersion) (\(build))"
    }

    static var current: String {
        label(
            version: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String,
            build: Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String
        )
    }
}

/// Apple TV settings categories in reading order. `id` (the raw value) names
/// accessibility identifiers and never changes; `title` is what a viewer reads.
enum TVSettingsCategory: String, CaseIterable, Identifiable {
    case playback = "Playback"
    case subtitles = "Subtitles"
    case appearance = "Appearance"
    case liveTv = "Live TV"
    case sharing = "Sharing"
    case remotes = "Remotes & devices"
    case account = "Account"
    case help = "Help"
    case about = "About"
    var id: String { rawValue }
    var title: String {
        switch self {
        case .liveTv: return "Live TV & recordings"
        case .sharing: return "Shared libraries"
        default: return rawValue
        }
    }
}

/// A menu picker on tvOS draws only its selected value. Keep its setting
/// name outside the native control so both are visible before opening it.
/// iPhone and iPad retain their ordinary Form picker presentation.
/// A setting's name with one line under it saying what it does, so the
/// explanation sits on the row it explains instead of in a paragraph under
/// the whole section.
struct SettingsRowLabel: View {
    let title: String
    var help: String? = nil
    var identifier: String? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            if let identifier {
                Text(title).accessibilityIdentifier(identifier)
            } else {
                Text(title)
            }
            if let help {
                Text(help)
                    #if os(tvOS)
                    .font(.system(size: MarqueeTVMetrics.secondary))
                    #else
                    .font(.footnote)
                    #endif
                    .settingsSecondary(Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

private extension View {
    /// A row's quieter text: its help line and its value.
    @ViewBuilder func settingsSecondary(_ color: Color) -> some View {
        #if os(tvOS)
        modifier(TVSettingsSecondaryText(color: color))
        #else
        foregroundStyle(color)
        #endif
    }
}

#if os(tvOS)
/// tvOS fills a focused row with white, where the quiet grey cannot be read.
/// Every layout's row gets the same white, so every layout gets dark ink.
struct TVSettingsSecondaryText: ViewModifier {
    let color: Color
    @Environment(\.isFocused) private var isFocused

    static func color(_ base: Color, focused: Bool) -> Color {
        focused ? MarqueeTVFocus.ink : base
    }

    func body(content: Content) -> some View {
        content.foregroundStyle(Self.color(color, focused: isFocused))
    }
}
#endif

#if os(iOS)
private extension View {
    /// A menu picker already on screen keeps the tint it was first drawn with.
    /// The accent is one object per theme, so this redraws the picker for a
    /// new theme and for nothing else. `row` keeps the rows' ids apart.
    func redrawnForTheme(_ row: String) -> some View { id([AnyHashable(row), AnyHashable(Palette.tint)]) }
}
#endif

struct SettingsPicker<Selection: Hashable & Sendable, Content: View>: View {
    private let title: String
    private let help: String?
    private let selection: Binding<Selection>
    private let value: String
    private let identifier: String
    private let controlIdentifier: String
    private let content: Content

    init(_ title: String, help: String? = nil, value: String, selection: Binding<Selection>, identifier: String? = nil,
         @ViewBuilder content: () -> Content) {
        self.title = title
        self.help = help
        self.selection = selection
        self.value = value
        self.identifier = identifier ?? title
        self.controlIdentifier = identifier ?? "settings-control-" + title
        self.content = content()
    }

    @ViewBuilder var body: some View {
        #if os(tvOS)
        SettingsMenu(title: title, help: help, value: value, identifier: identifier,
                     controlIdentifier: controlIdentifier, selection: selection, content: content)
            .equatable()
        #else
        Picker(selection: selection) { content } label: { SettingsRowLabel(title: title, help: help) }
            .accessibilityIdentifier(identifier)
            .redrawnForTheme(title)
        #endif
    }
}

/// The Apple TV menu behind `SettingsPicker`, redrawn only when what it shows
/// changes. SwiftUI rebuilds an open menu whenever this view is evaluated
/// again, and a Down pressed during the rebuild restores focus instead of
/// moving it. Settings observes the whole app model, so without this
/// comparison any unrelated update could swallow a press. A caller whose choices vary by
/// more than the current selection must reflect that in `value`.
struct SettingsMenu<Selection: Hashable & Sendable, Content: View>: View, Equatable {
    let title: String
    let help: String?
    let value: String
    let identifier: String
    let controlIdentifier: String
    private let selected: Selection
    /// Part of what is drawn: the theme can change while the value does not.
    private let valueColor: Color
    private let selection: Binding<Selection>
    private let content: Content

    init(title: String, help: String? = nil, value: String, identifier: String, controlIdentifier: String,
         selection: Binding<Selection>, content: Content) {
        self.title = title
        self.help = help
        self.value = value
        self.identifier = identifier
        self.controlIdentifier = controlIdentifier
        self.selected = selection.wrappedValue
        self.valueColor = Palette.muted
        self.selection = selection
        self.content = content
    }

    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.title == rhs.title && lhs.help == rhs.help && lhs.value == rhs.value && lhs.identifier == rhs.identifier
            && lhs.controlIdentifier == rhs.controlIdentifier && lhs.selected == rhs.selected
            && lhs.valueColor == rhs.valueColor
    }

    var body: some View {
        Menu {
            Picker(title, selection: selection) { content }
                .pickerStyle(.inline)
        } label: {
            HStack {
                SettingsRowLabel(title: title, help: help, identifier: identifier + "-title")
                Spacer(minLength: 24)
                Text(value).settingsSecondary(valueColor)
            }
            .frame(maxWidth: .infinity)
        }
        .accessibilityIdentifier(controlIdentifier)
        .accessibilityLabel(title)
        .accessibilityValue(value)
    }
}

/// Collapsed details use a focusable button on Apple TV and a native
/// disclosure row on iPhone and iPad.
struct SettingsDisclosure<Content: View>: View {
    private let title: String
    private let content: Content
    @State private var isExpanded = false

    init(_ title: String, @ViewBuilder content: () -> Content) {
        self.title = title
        self.content = content()
    }

    @ViewBuilder var body: some View {
        #if os(tvOS)
        Button {
            isExpanded.toggle()
        } label: {
            HStack {
                Text(title)
                Spacer()
                Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                    .accessibilityHidden(true)
            }
        }
        .accessibilityValue(isExpanded ? "Expanded" : "Collapsed")
        if isExpanded { content }
        #else
        DisclosureGroup(title, isExpanded: $isExpanded) { content }
        #endif
    }
}

struct SettingsView: View {
    var category: TVSettingsCategory? = nil
    var entryRequest = 0
    @Environment(\.encoreLayout) private var encoreLayout
    @FocusState private var focusedEntry: TVSettingsCategory?
    @FocusState private var focusedCategory: TVSettingsCategory?
    @State private var lastCategory = TVSettingsCategory.playback
    @State private var selectedCategory = TVSettingsCategory.playback
    @State private var contentEntryRequest = 0
    @Namespace private var categoryFocus
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteClient: RemoteClientModel
    @State private var diagnosticSignOutConfirmation = false
    // Same keys and defaults as before they left Developer, so a saved choice
    // carries over unchanged.
    @AppStorage("plurx.cinemaRemote") private var cinemaRemoteEnabled = false
    @AppStorage("plurx.boundedResume") private var boundedResumeEnabled = true
    @AppStorage("plurx.preparedHandoff") private var preparedHandoffEnabled = true
    #if os(tvOS)
    @AppStorage("plurx.liveTvLayout") private var liveTvLayoutRaw = TvLiveLayout.guidePreview.rawValue
    @AppStorage("plurx.tvHomeLayout") private var tvHomeLayoutRaw = TvHomeLayout.classic.rawValue
    #endif
    #if os(iOS)
    @State private var confirmingSignOut = false
    @State private var profileHasDownloads = false
    #endif

    private var audioBinding: Binding<String> {
        Binding(get: { model.audioLang },
                set: { model.setLanguages(audio: $0, sub: model.subLang) })
    }
    /// Apple TV reads plain section names; iPhone and iPad keep their own.
    private func heading(_ category: TVSettingsCategory, _ other: String) -> String {
        #if os(tvOS)
        return category.title
        #else
        return other
        #endif
    }

    private var autoplayLabel: String {
        #if os(tvOS)
        return "Play the next episode automatically"
        #else
        return "Autoplay next episode"
        #endif
    }

    private var liveTvSetupLabel: String {
        #if os(tvOS)
        return "Live TV, guide and recording setup"
        #else
        return "On/off, tuner, guide, recording and Library channels"
        #endif
    }

    private var sharedLibrariesLabel: String {
        #if os(tvOS)
        return "Shared libraries and sources"
        #else
        return "Shared libraries and Source status"
        #endif
    }

    /// Each setting explains itself on its own row; the footer keeps only
    /// what belongs to the pair of switches above it.
    private var playbackFooter: String {
        "Pause/resume and quality handoff are on by default. Their readiness page is advisory and never changes either switch."
    }

    /// Pause/resume and quality handoff switches with their readiness page.
    /// Every platform keeps them under Playback (Developer retired 2026-11-18).
    @ViewBuilder private var playbackEngineeringRows: some View {
        Toggle("Bounded pause/resume", isOn: $boundedResumeEnabled)
        Toggle("Prepared quality handoff", isOn: $preparedHandoffEnabled)
        NavigationLink("Pause/resume and quality handoff readiness") { PlaybackHandoffDetailsView() }
    }

    private var libraryGroupingLabel: String {
        #if os(tvOS)
        return "Library grouping"
        #else
        return "Home layout"
        #endif
    }

    @ViewBuilder var body: some View {
        #if os(tvOS)
        if category == nil, encoreLayout {
            EncoreTVSettingsView()
        } else if category == nil {
            HStack(alignment: .top, spacing: 28) {
                List(TVSettingsCategory.allCases) { entry in
                    Button { selectedCategory = entry } label: {
                        HStack {
                            Text(entry.title)
                            Spacer()
                            if selectedCategory == entry { Image(systemName: "checkmark") }
                        }
                    }
                    .focused($focusedCategory, equals: entry)
                    .prefersDefaultFocus(entry == lastCategory, in: categoryFocus)
                    .accessibilityIdentifier("settings-category-" + entry.id)
                    .buttonStyle(TVReadableButtonStyle(prominent: false))
                }
                .frame(width: 360)
                .focusScope(categoryFocus)
                .focusSection()
                .tvSettingsCategoryEntry { contentEntryRequest += 1 }
                .onChange(of: focusedCategory) { _, value in
                    if let value { lastCategory = value; selectedCategory = value }
                }
                Divider()
                VStack(alignment: .leading, spacing: 12) {
                    Text(selectedCategory.title).font(.title2.bold()).padding(.horizontal, 24)
                    SettingsView(category: selectedCategory, entryRequest: contentEntryRequest)
                        .id(selectedCategory)
                }
                .focusSection()
                .tvSettingsContentExit { focusedCategory = selectedCategory }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .navigationTitle("Settings")
        } else {
            settingsForm.onChange(of: entryRequest) { _, _ in
                // Enter a category at its first control, independently of the
                // sidebar row's vertical alignment with the form's controls.
                focusedEntry = category
            }
        }
        #else
        if encoreLayout { EncoreTouchSettingsView() } else { settingsForm }
        #endif
    }

    private var settingsForm: some View {
        Form {
            Section {
                SettingsPicker("Quality", help: "Auto follows what your connection can hold",
                               value: model.playbackQuality.label, selection: Binding(
                    get: { model.playbackQuality },
                    set: { model.setPlaybackQuality($0) }
                ), identifier: "settings-quality") {
                    ForEach(PlaybackQuality.allCases) { quality in
                        Text(quality.label).tag(quality)
                    }
                }
                .focused($focusedEntry, equals: .playback)
                SettingsPicker("HDR display peak", help: "For Dolby Vision titles played as HDR10. Applies from the next playback",
                               value: model.hdrDisplayPeak.label, selection: Binding(
                    get: { model.hdrDisplayPeak },
                    set: { model.setHdrDisplayPeak($0) }
                ), identifier: "settings-hdr-display-peak") {
                    ForEach(HDRDisplayPeak.allCases) { peak in
                        Text(peak.label).tag(peak)
                    }
                }
                SettingsPicker("Audio language", help: "Used when a title has more than one",
                               value: languages.first { $0.id == model.audioLang }?.name ?? model.audioLang, selection: audioBinding) {
                    ForEach(languages) { Text($0.name).tag($0.id) }
                }
                SettingsPicker("Subtitle switching", help: "Instant prepares subtitles from the first frame. After a short pause builds them the first time you turn them on",
                               value: model.subtitleReadiness.label, selection: Binding(
                    get: { model.subtitleReadiness },
                    set: { model.setSubtitleReadiness($0) }
                )) {
                    ForEach(SubtitleReadiness.allCases) { readiness in
                        Text(readiness.label).tag(readiness)
                    }
                }
                Toggle(autoplayLabel, isOn: Binding(
                    get: { model.autoplay },
                    set: { model.setAutoplay($0) }
                ))
                Toggle("Skip intros and credits", isOn: Binding(
                    get: { model.autoSkip },
                    set: { model.setAutoSkip($0) }
                ))
                playbackEngineeringRows

            } header: {
                Text("Playback")
            } footer: {
                Text(playbackFooter)
            }
            .settingsCategory(.playback, selection: category)

            Section {
                NavigationLink("Subtitle preferences and AI subtitles") { AISubtitleSettingsView() }
                    .accessibilityIdentifier("settings-ai-subtitles")
                    .focused($focusedEntry, equals: .subtitles)
                NavigationLink("Picture subtitles (PGS)") { PGSAppearanceSettings() }
            } header: {
                Text("Subtitles")
            }
            .settingsCategory(.subtitles, selection: category)

            DolbyVisionRefitSettingsSection()
                .settingsCategory(.playback, selection: category)

            #if os(iOS)
            Section {
                Picker("Download quality", selection: Binding(
                    get: { model.offlineQuality },
                    set: { model.setOfflineQuality($0) }
                )) {
                    ForEach(OfflineQuality.allCases) { quality in
                        Text(quality.label).tag(quality)
                    }
                }
                .redrawnForTheme("Download quality")
                Picker("Download over", selection: Binding(
                    get: { model.offlineNetwork },
                    set: { model.setOfflineNetwork($0) }
                )) {
                    ForEach(OfflineNetworkPolicy.allCases) { policy in
                        Text(policy.label).tag(policy)
                    }
                }
                .redrawnForTheme("Download over")
            } header: {
                Text("Downloads")
            } footer: {
                Text("Standard uses up to 720p and less storage. High uses up to 1080p. A network change applies to the next download.")
            }
            #endif

            Section {
                SettingsPicker("Layout", help: "How Home, libraries and title pages are arranged",
                               value: model.layout.label, selection: Binding(
                    get: { model.layout }, set: { model.setLayout($0) }
                ), identifier: "settings-viewer-layout") {
                    ForEach(ViewerLayout.allCases) { layout in Text(layout.label).tag(layout) }
                }
                .focused($focusedEntry, equals: .appearance)
                SettingsPicker("Theme", help: "The colours used across the app",
                               value: model.theme.label, selection: Binding(
                    get: { model.theme },
                    set: { model.setTheme($0) }
                )) {
                    ForEach(ViewerTheme.allCases) { theme in
                        Text(theme.label).tag(theme)
                    }
                }
                SettingsPicker("Appearance", help: "Light or dark, whatever the theme",
                               value: model.appearance.label, selection: Binding(
                    get: { model.appearance },
                    set: { model.setAppearance($0) }
                )) {
                    ForEach(ViewerAppearance.allCases) { appearance in
                        Text(appearance.label).tag(appearance)
                    }
                }
                SettingsPicker("Poster size", help: "How many posters fit across a row",
                               value: model.posterSize.label, selection: Binding(
                    get: { model.posterSize },
                    set: { model.setPosterSize($0) }
                )) {
                    ForEach(PosterSize.allCases) { size in
                        Text(size.label).tag(size)
                    }
                }
                #if os(tvOS)
                if model.layout == .standard {
                SettingsPicker("Home layout", help: "Theater adds a featured title with Play or Resume",
                               value: (TvHomeLayout(rawValue: tvHomeLayoutRaw) ?? .classic).label, selection: Binding(
                    get: { TvHomeLayout(rawValue: tvHomeLayoutRaw) ?? .classic },
                    set: { tvHomeLayoutRaw = $0.rawValue }
                ), identifier: "settings-tv-home-layout") {
                    ForEach(TvHomeLayout.allCases) { layout in
                        Text(layout.label).tag(layout)
                    }
                }
                } else {
                    Text(model.layout.isMarqueeFamily
                         ? "\(model.layout.label) provides its own Home. Your Standard Home choice is remembered."
                         : "Meridian provides its own featured Home. Your Standard Home choice is remembered.")
                        .foregroundStyle(Palette.muted)
                }
                #endif
                SettingsPicker(libraryGroupingLabel, help: "Group shelves by kind of media or by library",
                               value: model.libraryGrouping.label, selection: Binding(
                    get: { model.libraryGrouping },
                    set: { model.setLibraryGrouping($0) }
                )) {
                    ForEach(LibraryGrouping.allCases) { grouping in
                        Text(grouping.label).tag(grouping)
                    }
                }
            } header: {
                Text("Appearance")
            }
            .settingsCategory(.appearance, selection: category)

            // Server Live TV settings, as on the web's Settings → Live TV. The
            // tuner, guide, recording and Library channel cards used to sit in
            // Developer; they are finished settings, so they live here, reached
            // the way Developer is: one focusable row that pushes the screen.
            Section {
                #if os(tvOS)
                SettingsPicker("Live TV layout", help: "Changes the page only. What is playing keeps playing",
                               value: (TvLiveLayout(rawValue: liveTvLayoutRaw) ?? .guidePreview).presented.label, selection: Binding(
                    get: { (TvLiveLayout(rawValue: liveTvLayoutRaw) ?? .guidePreview).presented },
                    set: { liveTvLayoutRaw = $0.rawValue }
                )) {
                    // The layouts on offer: one retired layout shares a name
                    // with the default and listed "Preview" twice.
                    ForEach(TvLiveLayout.offered) { layout in
                        Text(layout.label).tag(layout)
                    }
                }
                .focused($focusedEntry, equals: .liveTv)
                #endif
                NavigationLink(liveTvSetupLabel) { LiveTvSettingsView() }
                    .accessibilityIdentifier("settings-live-tv-setup")
            } header: {
                Text(heading(.liveTv, "Live TV"))
            } footer: {
                Text("Server settings require administrator access.")
            }
            .settingsCategory(.liveTv, selection: category)

            Section(heading(.sharing, "Sharing")) {
                NavigationLink(sharedLibrariesLabel) { SharedSharingSettingsView() }
                    .accessibilityIdentifier("settings-shared-libraries")
                    .focused($focusedEntry, equals: .sharing)
            }
            .settingsCategory(.sharing, selection: category)

            Section("Account") {
                LabeledContent("Signed in as", value: model.username ?? "—")
                LabeledContent("Server", value: serverSettingsLabel(name: model.serverName, hostname: model.serverHostname) ?? model.origin)
                Button("Change server") { model.changeServer() }
                    .focused($focusedEntry, equals: .account)
                #if os(iOS)
                DeviceSignInApprovalRow()
                #endif
                Button("Sign out", role: .destructive) {
                    if DiagnosticReportModel.shared.hasPendingUnsubmitted { diagnosticSignOutConfirmation = true; return }
                    #if os(iOS)
                    Task {
                        async let video = OfflineDownloadManager.shared.hasCurrentProfileDownloads()
                        async let books = OfflineBookManager.shared.hasCurrentProfileDownloads()
                        let hasVideo = await video
                        let hasBooks = await books
                        profileHasDownloads = hasVideo || hasBooks
                        if profileHasDownloads {
                            confirmingSignOut = true
                        } else {
                            model.logout()
                        }
                    }
                    #else
                    model.logout()
                    #endif
                }
            }
            .settingsCategory(.account, selection: category)

            Section("Remotes & devices") {
                NavigationLink("Manage remote pairings") { RemoteDeviceSettingsView() }
                    .focused($focusedEntry, equals: .remotes)
                Toggle("Enable Cinema remotes on this installation", isOn: $cinemaRemoteEnabled)
                Text(remoteClient.status).font(.caption)
                #if os(iOS)
                NavigationLink("Screen invitations") { RemoteDeviceSettingsView() }
                #endif
                SettingsDisclosure("Details") {
                    Text("The server must also enable Cinema remote control. Missing server support or network access does not prevent saving this choice.").font(.caption)
                    #if os(iOS)
                    Text("Each paired screen has its own saved invitation choice, independent of this switch.").font(.caption)
                    #endif
                }
            }
            .settingsCategory(.remotes, selection: category)

            Section("Help") {
                DiagnosticReportButton()
                    .focused($focusedEntry, equals: .help)
                Text("Save a private diagnostic ZIP on your phone, then attach it to your bug report.").font(.caption)
            }
            .settingsCategory(.help, selection: category)

            Section("About") {
                LabeledContent("App version", value: AppBuildInfo.current)
            }
            .settingsCategory(.about, selection: category)

            // Still being built, so it sits under a Developer heading. It
            // reports and measures; nothing here turns captions on or off.
            Section("Developer") {
                NavigationLink("On-device captions") { DeviceCaptionSettingsView() }
                    .accessibilityIdentifier("settings-device-captions")
            }
            .settingsCategory(.about, selection: category)
        }
        #if os(tvOS)
        // The default Form picker pushes a choice list through the stack that
        // wraps the whole tab bar. On Apple TV that destination can be empty;
        // keep every settings choice in a focusable menu on this screen.
        .pickerStyle(.menu)
        .buttonStyle(TVReadableButtonStyle(prominent: false))
        #endif
        #if os(iOS)
        .navigationTitle("Settings")
        #endif
        .tint(Palette.tint)
        .background(Palette.bg)
        .alert("Clear pending local reports and sign out?", isPresented: $diagnosticSignOutConfirmation) {
            Button("Clear local reports and sign out", role: .destructive) { model.logout() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Unsubmitted local captures and support credentials are cleared on sign-out. Export or finish a report first if you want to keep it. Already submitted reports remain at support.")
        }
        #if os(iOS)
        .scrollContentBackground(.hidden)
        .navigationBarTitleDisplayMode(.inline)
        .confirmationDialog(
            "Keep this profile's downloads?",
            isPresented: $confirmingSignOut,
            titleVisibility: .visible
        ) {
            Button("Keep downloads and sign out") { model.logout() }
            Button("Remove downloads and sign out", role: .destructive) {
                Task {
                    await OfflineDownloadManager.shared.removeCurrentProfile()
                    await OfflineBookManager.shared.removeCurrentProfile()
                    model.logout()
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Kept downloads stay on this device and reappear when this Cinema profile signs in again.")
        }
        #endif
    }
}

/// Settings → Playback → "Pause/resume and quality handoff readiness". Both
/// switches graduated from Developer with their saved values (the same
/// `@AppStorage` keys and defaults) and their advisory rows. Each section is a
/// complete enable section: the switch, what it needs, and whether each part is
/// met — and no row here disables or overrides either switch.
struct PlaybackHandoffDetailsView: View {
    @AppStorage("plurx.boundedResume") private var boundedResumeEnabled = true
    @AppStorage("plurx.preparedHandoff") private var preparedHandoffEnabled = true
    @ObservedObject private var handoff = Caps.PreparedHandoffTelemetry.shared

    var body: some View {
        Form {
            Section("Bounded pause/resume") {
                Toggle("Enable bounded pause/resume", isOn: $boundedResumeEnabled)
                Text("On by default. Resume consumes a healthy retained buffer immediately and gives an established on-demand item one recipe-preserving repair inside one 15-second budget.")
                Label("Client ownership and deadline implementation: Met", systemImage: "checkmark.circle")
                Label("Server or protocol change required: Met · None", systemImage: "checkmark.circle")
                Label("Matched physical Apple TV latency: Not met", systemImage: "exclamationmark.triangle")
                Text("Qualification still needs matched fresh-open and pause/resume trials on the same Apple TV, delivery presentation, recipe, cache state, and network. This unmet row never disables or overrides the switch.")
                    .font(.caption)
                Text("Live TV, cold startup, AirPlay, and Picture in Picture keep their existing owners and budgets. A missing local video sample is not treated as a failed picture on an external display.")
                    .font(.caption)
            }
            Section("Prepared quality handoff") {
                Toggle("Enable two-player prepared handoff", isOn: $preparedHandoffEnabled)
                Text("On by default. This controls whether Apple advertises dual-player preparation. The checks below explain risk; they never disable or override the switch, and you can turn it off here.")
                Label("Client implementation and first-frame proof: Met", systemImage: "checkmark.circle")
                Label("Measured Apple cohort: Met", systemImage: "checkmark.circle")
                Text("iPhone 17 Pro Max and Apple TV 4K (3rd generation) each completed 20 of 20 same-codec and codec/HDR handoffs.")
                    .font(.caption)
                Label("Server successor media priming: Met", systemImage: "checkmark.circle")
                Text("The server reserves the successor before warming local or remote media and cleans up a refused, cancelled, or expired attempt.")
                    .font(.caption)
                Label("Fleet and link evidence: Not met · Checked during playback", systemImage: "exclamationmark.triangle")
                Text("Throughput, decoder capacity, and physical-device observations improve rollout confidence. Missing or low evidence never disables this switch.")
                    .font(.caption)
                Label("Last directed quality change: \(handoff.lastOutcome ?? "none yet")", systemImage: "info.circle")
                Text("What the most recent viewer-initiated quality change did. Informational only — it never blocks a change and never overrides the switch above.")
                    .font(.caption)
                Label("Last server preparation value: \(handoff.lastPreparation ?? "not sent")", systemImage: "info.circle")
                Text("The newest delivery.preparation this device saw. Older servers and relays do not send it, and its absence is never read as a refusal.")
                    .font(.caption)
                // M3's measurements of that same change, and the one audio
                // measurement this platform does not take. Advisory in the
                // strict sense: no switch is attached to any of it, nothing
                // reads it back, and an unmet condition never blocks a change.
                if let measured = handoff.lastSwitch {
                    Label("Frames at the switch: \(measured.frames)", systemImage: "info.circle")
                    Label("Audio at the switch: \(measured.audio)", systemImage: "info.circle")
                    Label("Tap to new quality: \(measured.visibleIn)", systemImage: "info.circle")
                }
                Text("Measuring the switch \u{2014} what it needs, and what it cannot have:")
                    .font(.caption)
                ForEach(PreparedSwitchMeasurement.audioRequirements(accessLogAvailable: true)) { requirement in
                    Label(
                        "\(requirement.title): \(requirement.met ? "Met" : "Not met")",
                        systemImage: requirement.met ? "checkmark.circle" : "exclamationmark.triangle"
                    )
                    Text(requirement.detail).font(.caption)
                }
            }
        }
        .navigationTitle("Pause and quality handoff")
    }
}

private extension View {
    @ViewBuilder
    func settingsCategory(_ value: TVSettingsCategory, selection: TVSettingsCategory?) -> some View {
        #if os(tvOS)
        if value == selection { self }
        #else
        self
        #endif
    }
}

struct PGSAppearanceSettings: View {
    @AppStorage(PGSAppearance.sizeKey) private var size = 100
    @AppStorage(PGSAppearance.liftKey) private var lift = 0
    @AppStorage(PGSAppearance.brightnessKey) private var brightness = 100
    @AppStorage(PGSAppearance.saturationKey) private var saturation = 100
    @AppStorage(PGSAppearance.hdrColorsKey) private var hdrColors = false

    private func positionLabel(_ value: Int) -> String {
        if value == 0 { return "Original" }
        return value > 0 ? "Up \(value)%" : "Down \(-value)%"
    }

    var body: some View {
        Form {
            Section {
                Toggle("Made for HDR", isOn: $hdrColors)
            } footer: {
                Text("Turn on if picture subtitles look dim or gray on HDR titles. Leave it off otherwise: normal subtitles would look wrong.")
            }
            Section {
                SettingsPicker("Brightness", value: "\(brightness)%", selection: $brightness) {
                    ForEach(PGSAppearance.brightnessOptions, id: \.self) { Text("\($0)%").tag($0) }
                }
                SettingsPicker("Saturation", value: "\(saturation)%", selection: $saturation) {
                    ForEach(PGSAppearance.saturationOptions, id: \.self) { Text("\($0)%").tag($0) }
                }
                Button("Restore original colors") {
                    brightness = 100
                    saturation = 100
                }
            } footer: {
                Text("Applies to PGS overlays on this device the next time you open a video. Brightness adjusts SDR colors up to white, even on HDR video. Video colors stay the same.")
            }
            Section {
                SettingsPicker("Size", value: "\(size)%", selection: $size) {
                    ForEach(PGSAppearance.sizeOptions, id: \.self) { Text("\($0)%").tag($0) }
                }
                SettingsPicker("Position", value: positionLabel(lift), selection: $lift) {
                    ForEach(PGSAppearance.liftOptions, id: \.self) { Text(positionLabel($0)).tag($0) }
                }
                Button("Restore original layout") {
                    size = 100
                    lift = 0
                }
            } header: {
                Text("Bottom-center images")
            } footer: {
                Text("Adjusts short, single images that share a common position at the bottom center. Signs in that same position may move too. Forced tracks keep their layout. Position uses a percentage of the subtitle canvas height.")
            }
        }
        .navigationTitle("Picture subtitles")
    }
}
