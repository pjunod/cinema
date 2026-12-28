#if os(iOS)
import SwiftUI

// Encore's Settings on iPhone and iPad. A phone lists the categories with what
// each is set to and opens one as a page; an iPad keeps the list beside the
// open category. A value opens Encore's sheet or popover and applies when
// chosen; there is no Save.

extension TVSettingsCategory {
    /// The ones a viewer sets, then the ones that only inform.
    static let touchSettings: [TVSettingsCategory] = [.playback, .subtitles, .appearance, .liveTv, .remotes, .account]
    static let touchFacts: [TVSettingsCategory] = [.help, .about]

    var touchTitle: String {
        switch self {
        case .liveTv: return "Live TV and recordings"
        case .remotes: return "Remotes and devices"
        default: return title
        }
    }
    var symbol: String {
        switch self {
        case .playback: return "play.fill"
        case .subtitles: return "captions.bubble"
        case .appearance: return "square.grid.2x2"
        case .liveTv: return "dot.radiowaves.left.and.right"
        case .sharing: return "person.2"
        case .remotes: return "tv"
        case .account: return "person"
        case .help: return "questionmark.circle"
        case .about: return "info.circle"
        }
    }
}

/// One line saying what a category is set to.
enum EncoreSettingsSummary {
    static func playback(quality: PlaybackQuality, autoplay: Bool) -> String {
        "\(quality.label) quality · Next episode \(autoplay ? "on" : "off")"
    }
    static func subtitles(mode: String?, language: String) -> String {
        switch mode {
        case "off": return "Off"
        case "always": return "Always · \(language)"
        case "auto": return "For foreign audio · \(language)"
        default: return language
        }
    }
    static func remotes(on: Bool, paired: Int) -> String {
        [on ? "Can be controlled" : "Remote control off", paired > 0 ? "\(paired) paired" : nil].compactMap { $0 }.joined(separator: " · ")
    }
}

struct EncoreTouchSettingsView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.shelfStyle) private var style
    @EnvironmentObject private var remoteClient: RemoteClientModel
    @AppStorage("plurx.cinemaRemote") private var cinemaRemoteEnabled = false
    @StateObject private var subtitles = EncoreSubtitleSettings()
    /// The category an iPad was left on.
    @AppStorage(Self.categoryKey) private var category = TVSettingsCategory.playback
    /// The category page open on a phone.
    @State var opened: TVSettingsCategory?
    static let categoryKey = "plurx.encoreSettingsCategory"

    var body: some View {
        Group { if style.wide { pad } else { phone } }
            .background(Palette.bg.ignoresSafeArea())
            .navigationTitle("Settings")
            .toolbar(.hidden, for: .navigationBar)
            .task { await subtitles.load(model) }
    }

    // MARK: iPhone

    private var phone: some View {
        EncoreSettingsPage(title: "Settings") {
            EncoreSettingsCard { ForEach(TVSettingsCategory.touchSettings) { link($0) } }
            EncoreSettingsCard { ForEach(TVSettingsCategory.touchFacts) { link($0) } }
        }
        .navigationDestination(item: $opened) { entry in
            EncoreSettingsPage(title: entry.touchTitle) { EncoreSettingsPane(category: entry, subtitles: subtitles) }
                .background(Palette.bg.ignoresSafeArea())
                .navigationTitle(entry.touchTitle)
                .toolbar(.hidden, for: .navigationBar)
        }
    }

    private func link(_ entry: TVSettingsCategory) -> some View {
        Button { opened = entry } label: {
            HStack(spacing: 14) {
                Image(systemName: entry.symbol).font(.body).foregroundStyle(Palette.muted).frame(width: 24).accessibilityHidden(true)
                EncoreSettingLabel(title: entry.touchTitle, help: summary(entry), opens: true)
            }
        }
        .buttonStyle(EncoreSettingRowStyle(inset: 14))
        .accessibilityIdentifier("settings-category-" + entry.id)
    }

    private func summary(_ entry: TVSettingsCategory) -> String? {
        switch entry {
        case .playback: return EncoreSettingsSummary.playback(quality: model.playbackQuality, autoplay: model.autoplay)
        case .subtitles:
            let saved = subtitles.preferences
            if saved == nil, model.subLang == "off" { return "Off" }
            return EncoreSettingsSummary.subtitles(mode: saved?.mode, language: EncoreSubtitleSettings.name(saved?.language ?? model.subLang))
        case .appearance: return "\(model.layout.label) · \(model.appearance == .system ? "Follows this device" : model.appearance.label) · \(model.posterSize.label) posters"
        case .liveTv: return model.features.liveTv ? (model.features.recordings ? "Channels, guide and recording" : "Channels and guide") : "Off on this server"
        case .remotes: return EncoreSettingsSummary.remotes(on: cinemaRemoteEnabled, paired: remoteClient.pairedGrants.count)
        case .account:
            let server = model.serverName.flatMap { $0.isEmpty ? nil : $0 } ?? model.serverHostname
            let line = [model.username.map { "Signed in as \($0)" }, server].compactMap { $0 }.joined(separator: " · ")
            return line.isEmpty ? nil : line
        default: return nil
        }
    }

    // MARK: iPad

    private var pad: some View {
        HStack(alignment: .top, spacing: 24) {
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Settings").font(.largeTitle.bold()).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                        .padding(.bottom, 12)
                    ForEach(TVSettingsCategory.touchSettings + TVSettingsCategory.touchFacts) { entry in row(entry) }
                }
                .padding(.top, 8).padding(.bottom, 24)
            }
            .scrollBounceBehavior(.basedOnSize)
            .containerRelativeFrame(.horizontal) { width, _ in width >= 1000 ? 288 : 232 }
            Palette.outline.frame(width: 1).accessibilityHidden(true)
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    Text(category.touchTitle).font(.title.bold()).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                        .padding(.top, 10)
                    EncoreSettingsPane(category: category, subtitles: subtitles)
                }
                .frame(maxWidth: 640, alignment: .leading)
                .frame(maxWidth: .infinity)
                .padding(.bottom, 32)
            }
            .id(category)
        }
        .pageMargin()
    }

    private func row(_ entry: TVSettingsCategory) -> some View {
        let on = entry == category
        return Button { category = entry } label: {
            HStack(spacing: 14) {
                Image(systemName: entry.symbol).font(.callout).frame(width: 24).accessibilityHidden(true)
                Text(entry.touchTitle).font(.callout.weight(.semibold)).multilineTextAlignment(.leading)
                Spacer(minLength: 0)
            }
            .foregroundStyle(on ? Palette.tint : Palette.onBg)
            .padding(.horizontal, 12).padding(.vertical, 6)
            .frame(maxWidth: .infinity, minHeight: 48, alignment: .leading)
            .background { if on { RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Palette.surfaceHi) } }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityIdentifier("settings-category-" + entry.id)
    }
}

// MARK: - One category

struct EncoreSettingsPane: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var remoteClient: RemoteClientModel
    @Environment(\.shelfStyle) private var style
    let category: TVSettingsCategory
    @ObservedObject var subtitles: EncoreSubtitleSettings
    @AppStorage("plurx.cinemaRemote") private var cinemaRemoteEnabled = false
    @AppStorage("plurx.boundedResume") private var boundedResumeEnabled = true
    @AppStorage("plurx.preparedHandoff") private var preparedHandoffEnabled = true
    @AppStorage(DeviceSignInNearbyController.enabledKey) private var offersNearby = true
    @State private var signingInDevice = false
    @State private var confirmingReports = false
    @State private var confirmingDownloads = false

    var body: some View {
        switch category {
        case .playback: playback
        case .subtitles: subtitleRows
        case .appearance: appearance
        case .liveTv, .sharing: liveTv
        case .remotes: remotes
        case .account: account
        case .help: help
        case .about: about
        }
    }

    @ViewBuilder private var playback: some View {
        EncoreSettingsCard {
            choice("Quality", "Auto follows what your connection can hold", id: "settings-quality",
                   current: model.playbackQuality, PlaybackQuality.allCases.map { ($0, $0.label) }) { model.setPlaybackQuality($0) }
            choice("HDR display peak", "For Dolby Vision played as HDR10, from the next playback", id: "settings-hdr-display-peak",
                   current: model.hdrDisplayPeak, HDRDisplayPeak.allCases.map { ($0, $0.label) }) { model.setHdrDisplayPeak($0) }
            choice("Audio language", "Used when a title has more than one", id: "settings-audio-language",
                   current: model.audioLang, SettingsLanguage.audio.map { ($0.id, $0.name) }) { model.setLanguages(audio: $0, sub: model.subLang) }
            toggle("Play the next episode", "Starts it when an episode ends", id: "settings-autoplay",
                   Binding(get: { model.autoplay }, set: { model.setAutoplay($0) }))
            toggle("Skip intros and credits", "Moves past them without asking", id: "settings-auto-skip",
                   Binding(get: { model.autoSkip }, set: { model.setAutoSkip($0) }))
            toggle("Quick resume", "Continues a paused title from what is already loaded", id: "settings-bounded-resume", $boundedResumeEnabled)
            toggle("Seamless quality changes", "Prepares the new picture before switching to it", id: "settings-prepared-handoff", $preparedHandoffEnabled)
            page("Dolby Vision F+ curves", "Which players the server prepares them for", id: "settings-dolby-vision-curves") {
                Form { DolbyVisionRefitSettingsSection() }.navigationTitle("Dolby Vision")
            }
        }
        EncoreSettingsCard(title: "Downloads") {
            choice("Download quality", "Standard is up to 720p, High up to 1080p", id: "settings-download-quality",
                   current: model.offlineQuality, OfflineQuality.allCases.map { ($0, $0.label) }) { model.setOfflineQuality($0) }
            choice("Download over", "Applies from the next download", id: "settings-download-network",
                   current: model.offlineNetwork, OfflineNetworkPolicy.allCases.map { ($0, $0.label) }) { model.setOfflineNetwork($0) }
        }
    }

    @ViewBuilder private var subtitleRows: some View {
        EncoreSettingsCard {
            if let saved = subtitles.preferences {
                choice("Show subtitles", "On your account, on every device", id: "settings-subtitle-mode",
                       current: saved.mode, EncoreSubtitleSettings.modes.map { ($0.id, $0.label) }) { mode in
                    var value = saved; value.mode = mode
                    Task { await subtitles.choose(value, model: model) }
                }
                choice("Subtitle language", "On your account, on every device", id: "settings-subtitle-language",
                       current: saved.language, EncoreSubtitleSettings.languages(including: saved.language).map { ($0.id, $0.label) }) { language in
                    var value = saved; value.language = language
                    Task { await subtitles.choose(value, model: model) }
                }
            }
            choice("Subtitle switching", "Instant prepares them from the first frame", id: "settings-subtitle-switching",
                   current: model.subtitleReadiness, SubtitleReadiness.allCases.map { ($0, $0.label) }) { model.setSubtitleReadiness($0) }
            page("Picture subtitles", "Size, position and brightness of PGS subtitles", id: "settings-picture-subtitles") { PGSAppearanceSettings() }
        }
        if let problem = subtitles.problem {
            Text(problem).font(.footnote).foregroundStyle(Palette.muted).padding(.horizontal, 16)
                .accessibilityIdentifier("settings-subtitle-problem")
        }
        if let server = subtitles.server {
            EncoreSettingsCard(title: "When a title has no English subtitles") {
                serverToggle("Download a match", "Looks for subtitles made for this file", id: "settings-ai-download", \.downloadMatch, server)
                serverToggle("Translate its other subtitles", "From another language to English", id: "settings-ai-translate", \.translateText, server)
                serverToggle("Create them from the audio", "Your servers listen and write them", id: "settings-ai-audio", \.fromAudio, server)
                serverToggle("Also ahead of time for new titles", "Before anyone presses Play", id: "settings-ai-ahead", \.aheadOfTime, server)
                choice("Who can start AI subtitles", "Asked for from a title or the player", id: "settings-ai-who",
                       current: server.who, EncoreSubtitleSettings.audiences.map { ($0.id, $0.label) }) { who in
                    Task { await subtitles.change(model) { $0.who = who } }
                }
                choice("AI quality", server.readiness.map { "Ready on \($0.summary.ready) of \($0.summary.nodes) servers" } ?? "Better takes longer",
                       id: "settings-ai-quality", current: server.quality, EncoreSubtitleSettings.qualities.map { ($0.id, $0.label) }) { quality in
                    Task { await subtitles.change(model) { $0.quality = quality } }
                }
            }
        }
    }

    @ViewBuilder private var appearance: some View {
        EncoreSettingsCard(title: "Look") {
            choice("Layout", "How Home and title pages are arranged", id: "settings-viewer-layout",
                   current: model.layout, ViewerLayout.allCases.map { ($0, $0.label) }) { model.setLayout($0) }
            choice("Theme", "The colors used across the app", id: "settings-theme",
                   current: model.theme, ViewerTheme.allCases.map { ($0, $0.label) }) { model.setTheme($0) }
            choice("Appearance", "Light, dark, or the same as this device", id: "settings-appearance",
                   current: model.appearance, ViewerAppearance.allCases.map { ($0, $0.label) }) { model.setAppearance($0) }
        }
        EncoreSettingsCard(title: "Posters") {
            choice("Poster size", "How large posters are in libraries and rows", id: "settings-poster-size",
                   current: model.posterSize, PosterSize.allCases.map { ($0, $0.label) }) { model.setPosterSize($0) }
            let samples = samples
            if !samples.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(alignment: .top, spacing: style.spacing) {
                        ForEach(samples) { EncoreTouchPoster(item: $0, width: style.posterWidth(model.posterSize)) }
                    }
                    .padding(16)
                }
                // A picture of the setting, not a row to open.
                .accessibilityHidden(true)
                .accessibilityIdentifier("settings-poster-preview")
            }
        }
        EncoreSettingsCard(title: "Libraries") {
            choice("Library grouping", "Group shelves by kind of media or by library", id: "settings-library-grouping",
                   current: model.libraryGrouping, LibraryGrouping.allCases.map { ($0, $0.label) }) { model.setLibraryGrouping($0) }
        }
    }

    /// Titles already on Home, at the size chosen.
    private var samples: [Item] {
        let recent = model.hubs.recentlyAdded ?? []
        return Array((recent.isEmpty ? model.libraryPreviews.values.first ?? [] : recent).prefix(6))
    }

    @ViewBuilder private var liveTv: some View {
        EncoreSettingsCard {
            page("Tuner, guide and recording", "On or off, tuner, guide, recording and library channels. For administrators",
                 id: "settings-live-tv-setup") { LiveTvSettingsView() }
        }
    }

    @ViewBuilder private var remotes: some View {
        EncoreSettingsCard {
            toggle("Cinema remotes", "Lets a paired device control this one. The server must allow it too", id: "settings-cinema-remotes", $cinemaRemoteEnabled)
            page("Pairings and screen invitations", "Screens this device can control, and which may invite it", id: "settings-remote-pairings") { RemoteDeviceSettingsView() }
            EncoreSettingFact(title: "Status", value: remoteClient.status)
        }
    }

    @ViewBuilder private var account: some View {
        EncoreSettingsCard {
            EncoreSettingFact(title: "Signed in as", value: model.username ?? "\u{2014}")
            EncoreSettingFact(title: "Server", value: server)
            action("Change server", "Connects to another Cinema server", id: "settings-change-server") { model.changeServer() }
        }
        EncoreSettingsCard(title: "Other devices") {
            action("Sign in another device", "Approves a TV or phone that shows a code", id: "settings-sign-in-device") { signingInDevice = true }
                .sheet(isPresented: $signingInDevice) { DeviceSignInApprovalView() }
            toggle("Offer to sign in nearby devices", "Asks here when one is waiting on this network", id: "settings-nearby-sign-in", $offersNearby)
        }
        EncoreSettingsCard(title: "Sharing") {
            page("Shared libraries and sources", "Libraries shared with this server, and their status", id: "settings-shared-libraries") { SharedSharingSettingsView() }
        }
        EncoreSettingsCard {
            Button(action: signOut) {
                Text("Sign out").font(.body.weight(.medium)).foregroundStyle(StatusPalette.color(.danger))
            }
            .buttonStyle(EncoreSettingRowStyle())
            .accessibilityIdentifier("settings-sign-out")
        }
        .alert("Clear pending local reports and sign out?", isPresented: $confirmingReports) {
            Button("Clear local reports and sign out", role: .destructive) { model.logout() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Unsubmitted local captures and support credentials are cleared on sign-out. Export or finish a report first if you want to keep it. Already submitted reports remain at support.")
        }
        .confirmationDialog("Keep this profile's downloads?", isPresented: $confirmingDownloads, titleVisibility: .visible) {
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
    }

    private var server: String { serverSettingsLabel(name: model.serverName, hostname: model.serverHostname) ?? model.origin }

    private func signOut() {
        if DiagnosticReportModel.shared.hasPendingUnsubmitted { confirmingReports = true; return }
        Task {
            async let video = OfflineDownloadManager.shared.hasCurrentProfileDownloads()
            async let books = OfflineBookManager.shared.hasCurrentProfileDownloads()
            let hasVideo = await video, hasBooks = await books
            if hasVideo || hasBooks { confirmingDownloads = true } else { model.logout() }
        }
    }

    @ViewBuilder private var help: some View {
        EncoreSettingsCard {
            DiagnosticReportButton(help: "Saves a private report to attach to a bug report")
                .buttonStyle(EncoreSettingRowStyle())
            page("Diagnostics", "What the last quality change did, and on-device captions", id: "settings-diagnostics") { EncoreDiagnosticsPage() }
        }
    }

    @ViewBuilder private var about: some View {
        EncoreSettingsCard {
            EncoreSettingFact(title: "App version", value: AppBuildInfo.current)
            EncoreSettingFact(title: "Server", value: server)
        }
    }

    // MARK: Rows

    private func choice<Value: Hashable>(_ title: String, _ help: String, id: String, current: Value, _ options: [(Value, String)],
                                         apply: @escaping (Value) -> Void) -> some View {
        EncoreSettingChoice(title: title, help: help, id: id, current: current, options: options, apply: apply)
    }
    private func toggle(_ title: String, _ help: String, id: String, _ value: Binding<Bool>) -> some View {
        Toggle(isOn: value) { EncoreSettingLabel(title: title, help: help) }
            .tint(Palette.accentFill)
            .accessibilityIdentifier(id)
            .modifier(EncoreSettingRow())
    }
    private func serverToggle(_ title: String, _ help: String, id: String, _ path: WritableKeyPath<AISubtitleSettings, Bool>,
                              _ server: AISubtitleSettings) -> some View {
        toggle(title, help, id: id, Binding(get: { server[keyPath: path] }, set: { on in
            Task { await subtitles.change(model) { $0[keyPath: path] = on } }
        }))
    }
    private func page<Page: View>(_ title: String, _ help: String, id: String, @ViewBuilder _ destination: @escaping () -> Page) -> some View {
        NavigationLink {
            // These pages are the system's own forms; the layout's colours are
            // put behind them here.
            destination().scrollContentBackground(.hidden).background(Palette.bg.ignoresSafeArea()).tint(Palette.tint)
                .navigationBarTitleDisplayMode(.inline)
        } label: { EncoreSettingLabel(title: title, help: help, opens: true) }
            .buttonStyle(EncoreSettingRowStyle())
            .accessibilityIdentifier(id)
    }
    private func action(_ title: String, _ help: String, id: String, perform: @escaping () -> Void) -> some View {
        Button(action: perform) { EncoreSettingLabel(title: title, help: help) }
            .buttonStyle(EncoreSettingRowStyle())
            .accessibilityIdentifier(id)
    }
}

// MARK: - Pieces

/// A page of Settings on a phone: its own Back and a large title.
struct EncoreSettingsPage<Content: View>: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.isPresented) private var pushed
    let title: String
    @ViewBuilder let content: Content

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                Text(title).font(.largeTitle.bold()).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                    .fixedSize(horizontal: false, vertical: true)
                content
            }
            .frame(maxWidth: 640, alignment: .leading)
            .frame(maxWidth: .infinity)
            .pageMargin()
            .padding(.top, 4).padding(.bottom, 24)
        }
        .safeAreaInset(edge: .top, spacing: 0) {
            if pushed {
                HStack {
                    Button { dismiss() } label: { EncoreRoundLabel(symbol: "chevron.left", selected: false) }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Back")
                        .accessibilityIdentifier("encore-back")
                    Spacer()
                }
                .pageMargin()
                .padding(.vertical, 6)
                .background(Palette.bg)
            }
        }
        .swipeBack(true)
    }
}

struct EncoreSettingsCard<Rows: View>: View {
    var title: String?
    @ViewBuilder let rows: Rows
    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        VStack(alignment: .leading, spacing: 8) {
            if let title {
                Text(title).font(.subheadline.weight(.semibold)).foregroundStyle(Palette.muted).accessibilityAddTraits(.isHeader)
                    .padding(.horizontal, 16)
            }
            VStack(spacing: 0) { rows }
                .frame(maxWidth: .infinity)
                .background(Palette.surface)
                // Every row draws a line at its foot; the card's own edge covers the last.
                .padding(.bottom, -1)
                .clipShape(shape)
                .overlay { shape.strokeBorder(Palette.outline, lineWidth: 1) }
        }
    }
}

/// What a setting is, one line on what it does, and its value at the edge.
struct EncoreSettingLabel: View {
    @Environment(\.dynamicTypeSize) private var text
    let title: String
    var help: String?
    var value: String?
    var opens = false
    var body: some View {
        HStack(spacing: 12) {
            let layout = text >= .xxLarge ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4)) : AnyLayout(HStackLayout(spacing: 12))
            layout {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.body.weight(.medium)).foregroundStyle(Palette.onBg)
                    if let help { Text(help).font(.footnote).foregroundStyle(Palette.muted) }
                }
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                if let value { Text(value).font(.callout).foregroundStyle(Palette.muted).lineLimit(2).multilineTextAlignment(.trailing).layoutPriority(1) }
            }
            if opens { Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(Palette.muted).accessibilityHidden(true) }
        }
        .multilineTextAlignment(.leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityValue(value ?? "")
        .accessibilityHint(help ?? "")
    }
}

/// A line that says something and cannot be changed here.
private struct EncoreSettingFact: View {
    let title: String
    let value: String
    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 16) { name; Spacer(minLength: 16); fact.lineLimit(1) }
            VStack(alignment: .leading, spacing: 2) { name; fact }.frame(maxWidth: .infinity, alignment: .leading)
        }
        .modifier(EncoreSettingRow())
        .accessibilityElement(children: .combine)
    }
    private var name: some View { Text(title).font(.body.weight(.medium)).foregroundStyle(Palette.onBg) }
    private var fact: some View { Text(value).font(.callout).foregroundStyle(Palette.muted) }
}

private struct EncoreSettingRow: ViewModifier {
    var inset: CGFloat = 16
    func body(content: Content) -> some View {
        content
            .padding(.horizontal, inset).padding(.vertical, 10)
            .frame(maxWidth: .infinity, minHeight: 56, alignment: .leading)
            .overlay(alignment: .bottom) { Palette.outline.frame(height: 1).padding(.leading, inset) }
            .contentShape(Rectangle())
    }
}

struct EncoreSettingRowStyle: ButtonStyle {
    var inset: CGFloat = 16
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .modifier(EncoreSettingRow(inset: inset))
            .background(configuration.isPressed ? Palette.surfaceHi : .clear)
    }
}

/// A setting with several values, chosen in Encore's sheet or popover. It
/// applies once that has gone: a new layout replaces this whole page.
///
/// A paired remote may not change settings, so nothing here is registered
/// with it and the panel is not one of its own.
struct EncoreSettingChoice<Value: Hashable>: View {
    let title: String
    let help: String
    let id: String
    let current: Value
    let options: [(Value, String)]
    let apply: (Value) -> Void
    @State var open = false
    @State var chosen: Value?

    var body: some View {
        Button { open = true } label: {
            EncoreSettingLabel(title: title, help: help, value: options.first { $0.0 == current }?.1 ?? "\(current)", opens: true)
        }
        .buttonStyle(EncoreSettingRowStyle())
        .accessibilityIdentifier(id)
        // The popover points at the value, not at the far end of a wide row.
        .overlay(alignment: .trailing) {
            Color.clear.frame(width: 44, height: 44)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
                .encoreChoicePresentation(isPresented: $open, scope: "settings:" + id, onDismiss: {
                    guard let value = chosen else { return }
                    chosen = nil
                    apply(value)
                }) {
                    EncoreChoiceList(title: title) {
                        ForEach(Array(options.enumerated()), id: \.offset) { index, option in
                            EncoreChoiceRow(label: option.1, selected: option.0 == current, isLast: index == options.count - 1) {
                                if option.0 != current { chosen = option.0 }
                                open = false
                            }
                        }
                    }
                }
        }
    }
}

/// What the app measured, away from the settings it explains.
private struct EncoreDiagnosticsPage: View {
    @ObservedObject private var handoff = Caps.PreparedHandoffTelemetry.shared

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                ForEach(Array(EncoreDiagnostics.blocks(handoff).enumerated()), id: \.offset) { index, block in
                    EncoreSettingsCard(title: block.title) {
                        ForEach(block.lines, id: \.self) { line in
                            Text(line).font(.callout).foregroundStyle(Palette.onBg).fixedSize(horizontal: false, vertical: true)
                                .modifier(EncoreSettingRow())
                        }
                    }
                    .accessibilityIdentifier("diagnostics:\(index)")
                }
                EncoreSettingsCard(title: "More") {
                    NavigationLink { page(PlaybackHandoffDetailsView()) } label: {
                        EncoreSettingLabel(title: "Pause and quality readiness", help: "What quick resume and seamless changes rely on", opens: true)
                    }
                    .buttonStyle(EncoreSettingRowStyle())
                    .accessibilityIdentifier("settings-handoff-readiness")
                    NavigationLink { page(DeviceCaptionSettingsView()) } label: {
                        EncoreSettingLabel(title: "On-device captions", help: "What this device can caption by itself, and how fast", opens: true)
                    }
                    .buttonStyle(EncoreSettingRowStyle())
                    .accessibilityIdentifier("settings-device-captions")
                }
            }
            .frame(maxWidth: 640, alignment: .leading)
            .frame(maxWidth: .infinity)
            .pageMargin()
            .padding(.vertical, 16)
        }
        .navigationTitle("Diagnostics")
    }

    private func page(_ content: some View) -> some View {
        content.scrollContentBackground(.hidden).background(Palette.bg.ignoresSafeArea()).tint(Palette.tint).navigationBarTitleDisplayMode(.inline)
    }
}
#endif
