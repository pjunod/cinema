#if os(tvOS)
import SwiftUI

/*
 Encore's Settings on Apple TV (rendering `gtv-settings`): the categories on the
 left, one pane on the right, one help line a row with its value at the trailing
 edge. A value opens the shared side panel on itself and applies when chosen.
 Focus map: docs/clients/ENCORE-TV-FOCUS-MAPS.md §2.8.
 */
enum EncoreTVSettingsMetrics {
    static let categories: CGFloat = 460
    static let categoryHeight: CGFloat = 84
    static let rowHeight: CGFloat = 116
    static let rowInset: CGFloat = 40
}

/// One setting's choices, open in the side panel.
struct EncoreTVSettingPanel: Identifiable {
    struct Row { let label: String; var detail: String?; let selected: Bool; let choose: () -> Void }
    let id: String
    let title: String
    let rows: [Row]
}

struct EncoreTVSettingsView: View {
    private enum Spot: Hashable { case category(TVSettingsCategory), row(String) }

    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var remoteClient: RemoteClientModel
    @StateObject private var subtitles = EncoreSubtitleSettings()
    @FocusState private var focus: Spot?
    @State private var category = TVSettingsCategory.playback
    /// The row each category was left on.
    @State private var left: [TVSettingsCategory: String] = [:]
    @State private var lastSpot: Spot?
    @State private var panel: EncoreTVSettingPanel?
    /// Applied once the panel is gone: a new layout replaces this whole page.
    @State private var chosen: (() -> Void)?
    @State private var confirmingSignOut = false
    @AppStorage("plurx.cinemaRemote") private var cinemaRemoteEnabled = false
    @AppStorage("plurx.boundedResume") private var boundedResumeEnabled = true
    @AppStorage("plurx.preparedHandoff") private var preparedHandoffEnabled = true
    @AppStorage("plurx.liveTvLayout") private var liveTvLayoutRaw = TvLiveLayout.guidePreview.rawValue

    var body: some View {
        HStack(alignment: .top, spacing: 48) {
            categories
            Rectangle().fill(Palette.outline).frame(width: 2).accessibilityHidden(true)
            pane
        }
        .modifier(EncoreTVPageEntry(focus: $focus, target: .category(category)))
        .background(Palette.bg.ignoresSafeArea())
        .navigationTitle("")
        .task { await subtitles.load(model) }
        .onAppear {
            // Opening Settings starts on its category; coming back from a page
            // of its own starts on the row that opened it.
            let spot = lastSpot ?? .category(category)
            // Not before the page is on screen, where focus is granted to nothing.
            Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(120))
                if panel == nil, focus == nil { focus = spot }
            }
        }
        .onChange(of: focus) { _, spot in
            guard let spot else { return }
            lastSpot = spot
            switch spot {
            case .category(let entry): category = entry
            case .row(let id): left[category] = id
            }
        }
        .fullScreenCover(item: $panel, onDismiss: {
            let apply = chosen
            chosen = nil
            if let lastSpot { focus = lastSpot }
            apply?()
        }) { open in
            EncoreTVSettingChoices(panel: open) { chosen = $0; panel = nil }
        }
        .alert("Clear pending local reports and sign out?", isPresented: $confirmingSignOut) {
            Button("Clear local reports and sign out", role: .destructive) { model.logout() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Unsubmitted local captures and support credentials are cleared on sign-out. Already submitted reports remain at support.")
        }
    }

    // MARK: Categories

    private var categories: some View {
        VStack(spacing: 6) {
            ForEach(TVSettingsCategory.allCases) { entry in
                Button { category = entry; enterPane() } label: { Text(entry.title).lineLimit(1) }
                    .buttonStyle(EncoreTVSettingsCategoryStyle(selected: entry == category))
                    .focused($focus, equals: .category(entry))
                    .accessibilityIdentifier("settings-category-" + entry.id)
                    .accessibilityAddTraits(entry == category ? .isSelected : [])
            }
        }
        .frame(width: EncoreTVSettingsMetrics.categories)
        .marqueeProbe("settings:categories")
        .focusSection()
        .defaultFocus($focus, .category(category), priority: .userInitiated)
    }

    private var firstRow: String? {
        switch category {
        case .playback: return "settings-quality"
        case .subtitles: return subtitles.preferences == nil ? "settings-subtitle-switching" : "settings-subtitle-mode"
        case .appearance: return "settings-viewer-layout"
        case .liveTv: return "settings-live-tv-layout"
        case .sharing: return "settings-shared-libraries"
        case .remotes: return "settings-remote-pairings"
        case .account: return "settings-change-server"
        case .help: return "diagnostics-open"
        // Facts only: there is nothing to set.
        case .about: return nil
        }
    }
    private var paneTarget: Spot? { (left[category] ?? firstRow).map { .row($0) } }
    private func enterPane() { if let paneTarget { focus = paneTarget } }

    // MARK: Pane

    private var pane: some View {
        VStack(alignment: .leading, spacing: 20) {
            Text(category.title)
                .font(.system(size: 44, weight: .bold))
                .foregroundStyle(Palette.onBg)
                .accessibilityAddTraits(.isHeader)
                .padding(.leading, 32)
            ScrollView {
                VStack(alignment: .leading, spacing: 28) { rows }
                    .padding(.horizontal, 16).padding(.vertical, 8).padding(.bottom, 60)
            }
            .padding(.horizontal, -16)
            .id(category)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .focusSection()
        .defaultFocus($focus, paneTarget, priority: .userInitiated)
        .onExitCommand { focus = .category(category) }
    }

    @ViewBuilder private var rows: some View {
        switch category {
        case .playback: playbackRows
        case .subtitles: subtitleRows
        case .appearance: appearanceRows
        case .liveTv:
            EncoreTVSettingsCard {
                let layout = (TvLiveLayout(rawValue: liveTvLayoutRaw) ?? .guidePreview).presented
                choice("Live TV layout", "Changes the page only. What is playing keeps playing", id: "settings-live-tv-layout",
                       current: layout, TvLiveLayout.offered.map { ($0, $0.label) }) { liveTvLayoutRaw = $0.rawValue }
                page("Tuner, guide and recording", "On or off, tuner, guide, recording and library channels. For administrators",
                     id: "settings-live-tv-setup") { LiveTvSettingsView() }
            }
        case .sharing:
            EncoreTVSettingsCard {
                page("Shared libraries and sources", "Libraries shared with this server, and their status", id: "settings-shared-libraries") { SharedSharingSettingsView() }
            }
        case .remotes:
            EncoreTVSettingsCard {
                page("Manage remote pairings", "Phones and tablets that can control this Apple TV", id: "settings-remote-pairings") { RemoteDeviceSettingsView() }
                toggle("Cinema remotes", "Lets a paired device control this Apple TV. The server must allow it too", id: "settings-cinema-remotes", $cinemaRemoteEnabled)
                EncoreTVSettingFact(title: "Status", value: remoteClient.status)
            }
        case .account:
            EncoreTVSettingsCard {
                EncoreTVSettingFact(title: "Signed in as", value: model.username ?? "\u{2014}")
                EncoreTVSettingFact(title: "Server", value: serverSettingsLabel(name: model.serverName, hostname: model.serverHostname) ?? model.origin)
                action("Change server", "Connects this Apple TV to another Cinema server", id: "settings-change-server") { model.changeServer() }
                action("Sign out", "Ends this profile's session on this Apple TV", id: "settings-sign-out") {
                    if DiagnosticReportModel.shared.hasPendingUnsubmitted { confirmingSignOut = true } else { model.logout() }
                }
            }
        case .help:
            EncoreTVSettingsCard {
                DiagnosticReportButton(help: "Saves a private report to finish on a phone and attach to a bug report")
                    .buttonStyle(EncoreTVSettingRowStyle())
                    .focused($focus, equals: .row("diagnostics-open"))
                page("Diagnostics", "What the last quality change did, and on-device captions", id: "settings-diagnostics") { EncoreTVDiagnosticsPage() }
            }
        case .about:
            EncoreTVSettingsCard {
                EncoreTVSettingFact(title: "App version", value: AppBuildInfo.current)
                EncoreTVSettingFact(title: "Server", value: serverSettingsLabel(name: model.serverName, hostname: model.serverHostname) ?? model.origin)
            }
        }
    }

    private var playbackRows: some View {
        EncoreTVSettingsCard {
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
                Form { DolbyVisionRefitSettingsSection() }.buttonStyle(TVReadableButtonStyle(prominent: false)).navigationTitle("Dolby Vision")
            }
        }
    }

    @ViewBuilder private var subtitleRows: some View {
        EncoreTVSettingsCard {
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
            Text(problem).font(.system(size: MarqueeTVMetrics.secondary, weight: .medium)).foregroundStyle(Palette.muted).padding(.leading, 32)
        }
        if let server = subtitles.server {
            EncoreTVSettingsCard(title: "When a title has no English subtitles") {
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

    private var appearanceRows: some View {
        EncoreTVSettingsCard {
            choice("Layout", "How Cinema is arranged on this TV", id: "settings-viewer-layout",
                   current: model.layout, ViewerLayout.allCases.map { ($0, $0.label) }) { model.setLayout($0) }
            choice("Theme", "The colours used across the app", id: "settings-theme",
                   current: model.theme, ViewerTheme.allCases.map { ($0, $0.label) }) { model.setTheme($0) }
            choice("Appearance", "Light or dark, whatever the theme", id: "settings-appearance",
                   current: model.appearance, ViewerAppearance.allCases.map { ($0, $0.label) }) { model.setAppearance($0) }
            choice("Poster size", "Applies to libraries and search", id: "settings-poster-size",
                   current: model.posterSize, PosterSize.allCases.map { ($0, $0.label) }) { model.setPosterSize($0) }
            choice("Library grouping", "Group shelves by kind of media or by library", id: "settings-library-grouping",
                   current: model.libraryGrouping, LibraryGrouping.allCases.map { ($0, $0.label) }) { model.setLibraryGrouping($0) }
        }
    }

    // MARK: Rows

    private func choice<Value: Hashable>(_ title: String, _ help: String, id: String, current: Value, _ options: [(Value, String)],
                                         apply: @escaping (Value) -> Void) -> some View {
        Button {
            panel = EncoreTVSettingPanel(id: id, title: title, rows: options.map { value, label in
                .init(label: label, selected: value == current, choose: { apply(value) })
            })
        } label: {
            EncoreTVSettingLabel(title: title, help: help, value: options.first { $0.0 == current }?.1 ?? "\(current)", opens: true)
        }
        .modifier(EncoreTVSettingRow(id: id))
        .focused($focus, equals: .row(id))
    }
    private func toggle(_ title: String, _ help: String, id: String, _ value: Binding<Bool>) -> some View {
        Button { value.wrappedValue.toggle() } label: {
            EncoreTVSettingLabel(title: title, help: help, value: value.wrappedValue ? "On" : "Off")
        }
        .modifier(EncoreTVSettingRow(id: id))
        .focused($focus, equals: .row(id))
    }
    private func serverToggle(_ title: String, _ help: String, id: String, _ path: WritableKeyPath<AISubtitleSettings, Bool>,
                              _ server: AISubtitleSettings) -> some View {
        toggle(title, help, id: id, Binding(get: { server[keyPath: path] }, set: { on in
            Task { await subtitles.change(model) { $0[keyPath: path] = on } }
        }))
    }
    private func page<Page: View>(_ title: String, _ help: String, id: String, @ViewBuilder _ destination: @escaping () -> Page) -> some View {
        NavigationLink(destination: destination) { EncoreTVSettingLabel(title: title, help: help, opens: true) }
            .modifier(EncoreTVSettingRow(id: id))
            .focused($focus, equals: .row(id))
    }
    private func action(_ title: String, _ help: String, id: String, perform: @escaping () -> Void) -> some View {
        Button(action: perform) { EncoreTVSettingLabel(title: title, help: help) }
            .modifier(EncoreTVSettingRow(id: id))
            .focused($focus, equals: .row(id))
    }
}

// MARK: - Pieces

private struct EncoreTVSettingsCategoryStyle: ButtonStyle {
    let selected: Bool
    func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration, selected: selected) }
    struct Body: View {
        let configuration: ButtonStyle.Configuration
        let selected: Bool
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        var body: some View {
            let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
            configuration.label
                .font(.system(size: 28, weight: .semibold))
                .foregroundStyle(isFocused ? MarqueeTVFocus.ink : (selected ? Palette.tint : Palette.muted))
                .padding(.horizontal, 28)
                .frame(maxWidth: .infinity, minHeight: EncoreTVSettingsMetrics.categoryHeight, alignment: .leading)
                .background(isFocused ? MarqueeTVFocus.fill : (selected ? Palette.surfaceHi : .clear), in: shape)
                .contentShape(shape)
                .compositingGroup()
                .shadow(color: .black.opacity(isFocused ? 0.4 : 0), radius: 14, y: 6)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
        }
    }
}

struct EncoreTVSettingsCard<Rows: View>: View {
    var title: String?
    @ViewBuilder let rows: Rows
    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 20, style: .continuous)
        VStack(alignment: .leading, spacing: 16) {
            if let title {
                Text(title)
                    .font(.system(size: MarqueeTVMetrics.body, weight: .semibold))
                    .foregroundStyle(Palette.muted)
                    .accessibilityAddTraits(.isHeader)
                    .padding(.leading, 32)
            }
            VStack(spacing: 0) { rows }
                .frame(maxWidth: .infinity)
                // The outline is behind the rows, so a focused one covers it.
                .background { shape.fill(Palette.surface).overlay { shape.strokeBorder(Palette.outline, lineWidth: 1) } }
        }
    }
}

/// What a setting is, one line on what it does, and its value.
struct EncoreTVSettingLabel: View {
    let title: String
    var help: String?
    var value: String?
    var opens = false
    var body: some View {
        HStack(spacing: 24) {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.system(size: MarqueeTVMetrics.body, weight: .semibold))
                if let help { Text(help).font(.system(size: 25)).opacity(0.68) }
            }
            .lineLimit(1)
            Spacer(minLength: 24)
            if let value { Text(value).font(.system(size: MarqueeTVMetrics.body, weight: .semibold)).lineLimit(1).layoutPriority(1) }
            if opens { Image(systemName: "chevron.right").font(.system(size: 24, weight: .semibold)).accessibilityHidden(true) }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(title)
        .accessibilityValue(value ?? "")
        .accessibilityHint(help ?? "")
    }
}

/// A line that says something and cannot be changed here.
struct EncoreTVSettingFact: View {
    let title: String
    let value: String
    var body: some View {
        HStack(spacing: 24) {
            Text(title).font(.system(size: MarqueeTVMetrics.body, weight: .semibold)).foregroundStyle(Palette.onBg)
            Spacer(minLength: 24)
            Text(value).font(.system(size: MarqueeTVMetrics.body, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(2).multilineTextAlignment(.trailing)
        }
        .padding(.horizontal, EncoreTVSettingsMetrics.rowInset)
        .frame(maxWidth: .infinity, minHeight: 88)
        .accessibilityElement(children: .combine)
    }
}

private struct EncoreTVSettingRow: ViewModifier {
    let id: String
    func body(content: Content) -> some View { content.buttonStyle(EncoreTVSettingRowStyle()).accessibilityIdentifier(id) }
}

struct EncoreTVSettingRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration) }
    struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        var body: some View {
            let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
            configuration.label
                .foregroundStyle(isFocused ? MarqueeTVFocus.ink : Palette.onBg)
                .padding(.horizontal, EncoreTVSettingsMetrics.rowInset)
                .frame(maxWidth: .infinity, minHeight: EncoreTVSettingsMetrics.rowHeight, alignment: .leading)
                .background(isFocused ? MarqueeTVFocus.fill : .clear, in: shape)
                .contentShape(shape)
                .compositingGroup()
                .scaleEffect(reduceMotion ? 1 : (isFocused ? 1.005 : (configuration.isPressed ? 0.99 : 1)))
                .shadow(color: .black.opacity(isFocused ? 0.45 : 0), radius: 16, y: 8)
                .zIndex(isFocused ? 1 : 0)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
        }
    }
}

/// The shared side panel for one setting. Settings is outside the phone
/// remote's reach, so its panel uses the television's own focus alone.
private struct EncoreTVSettingChoices: View {
    let panel: EncoreTVSettingPanel
    let choose: (@escaping () -> Void) -> Void
    @Environment(\.dismiss) private var dismiss
    @FocusState private var focused: Int?
    private var current: Int { panel.rows.firstIndex(where: \.selected) ?? 0 }

    var body: some View {
        ZStack(alignment: .trailing) {
            Color.black.opacity(EncoreSidePanelMetrics.dim).ignoresSafeArea()
            ScrollViewReader { proxy in
                EncoreSidePanel(title: panel.title) {
                    ForEach(Array(panel.rows.enumerated()), id: \.offset) { index, row in
                        Button { choose(row.choose) } label: { EncoreSidePanelRow(label: row.label, detail: row.detail, selected: row.selected) }
                            .buttonStyle(EncoreSidePanelRowStyle())
                            .focused($focused, equals: index)
                            .id(index)
                            .accessibilityIdentifier("choice:\(index)")
                            .accessibilityAddTraits(row.selected ? .isSelected : [])
                    }
                }
                .defaultFocus($focused, current, priority: .userInitiated)
                .onAppear { proxy.scrollTo(current, anchor: .center) }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
        }
        .presentationBackground(.clear)
        .onExitCommand { dismiss() }
    }
}

/// What the app measured, away from the settings it explains.
private struct EncoreTVDiagnosticsPage: View {
    @ObservedObject private var handoff = Caps.PreparedHandoffTelemetry.shared
    @FocusState private var focused: Int?

    private var blocks: [(title: String, lines: [String])] {
        var change = ["Last change: \(handoff.lastOutcome ?? "none yet")", "Server preparation: \(handoff.lastPreparation ?? "not sent")"]
        if let measured = handoff.lastSwitch {
            change += ["Frames at the switch: \(measured.frames)", "Audio at the switch: \(measured.audio)", "Time to the new quality: \(measured.visibleIn)"]
        }
        return [("Quality changes", change),
                ("What measuring a change needs", PreparedSwitchMeasurement.audioRequirements(accessLogAvailable: true).map {
                    "\($0.title): \($0.met ? "met" : "not met")"
                })]
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                Text("Diagnostics").font(.system(size: 44, weight: .bold)).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                ForEach(Array(blocks.enumerated()), id: \.offset) { index, block in
                    // Nothing to press: a stop, so the page can be read and scrolled.
                    Button {} label: {
                        VStack(alignment: .leading, spacing: 12) {
                            Text(block.title).font(.system(size: MarqueeTVMetrics.body, weight: .semibold))
                            ForEach(block.lines, id: \.self) { Text($0).font(.system(size: 25)).opacity(0.8).fixedSize(horizontal: false, vertical: true) }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(MarqueeTVReadingBlockStyle())
                    .focused($focused, equals: index)
                    .accessibilityRemoveTraits(.isButton)
                    .accessibilityIdentifier("diagnostics:\(index)")
                }
                EncoreTVSettingsCard {
                    NavigationLink { DeviceCaptionSettingsView() } label: {
                        EncoreTVSettingLabel(title: "On-device captions", help: "What this Apple TV can caption by itself, and how fast", opens: true)
                    }
                    .buttonStyle(EncoreTVSettingRowStyle())
                    .accessibilityIdentifier("settings-device-captions")
                }
            }
            .padding(.horizontal, 16).padding(.bottom, 60)
        }
        .padding(.horizontal, -16)
        .defaultFocus($focused, 0)
        .background(Palette.bg.ignoresSafeArea())
    }
}
#endif
