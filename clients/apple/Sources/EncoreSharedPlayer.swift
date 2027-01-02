import AVKit
import SwiftUI

// A title from another server inside Encore's player. `SharedPlayerController`
// owns the session, the start, progress, captions and handoff; this draws the
// same controls an own title has and says what the other server is doing.

/// What a playback that dropped out goes on from: the place, and what the
/// viewer had chosen.
struct SharedPlaybackContinuation {
    let fileId: String
    let revision: String?
    let positionMs: Int
    var ask: SharedPlaybackAsk

    /// A start that failed, asked for again exactly as it was.
    init(retrying plan: SharedPlaybackPlan) {
        self.init(after: plan, positionMs: Int(plan.subject.resumeMs))
    }

    init(after plan: SharedPlaybackPlan, positionMs: Int) {
        fileId = plan.subject.context.sourceFileId
        revision = plan.subject.context.revision
        self.positionMs = max(0, positionMs)
        ask = plan.subject.asked ?? SharedPlaybackAsk(
            selection: PrePlaySelection(audioIndex: plan.rawAudioIndex, subtitleIndex: plan.rawSubtitleIndex ?? PrePlaySelection.subtitleOff),
            quality: plan.rawQuality)
    }

    /// Track numbers mean nothing in a file that has been replaced.
    func applies(to context: PlaybackFileContext) -> Bool {
        context.sourceFileId == fileId && context.revision == revision
    }
}

/// The words at the head of the player.
struct EncoreSharedHeading: Equatable {
    var title: String
    var showTitle: String?
    var season: Int?
    var episode: Int?
    var year: Int?
    var isEpisode = false
    var server: String
    /// What About reads out. The list this device has seen may not carry it.
    var overview: String?
    var airDate: String?

    /// An episode leads with its show: `Harbor Lights`, then `S2 · E4 · The Crossing`.
    var heading: String { showTitle ?? title }

    func line(durationMs: Int) -> String? {
        var parts: [String] = []
        if isEpisode {
            if let season, let episode { parts.append("S\(season) · E\(episode)") }
            if showTitle != nil { parts.append(title) }
        } else {
            if let year { parts.append(String(year)) }
            if durationMs > 0 { parts.append(DetailView.tvRuntimeLabel(durationMs)) }
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// About's words: the episode's own name with its show in the facts, or
    /// the film's, as an own title has them.
    func about(durationMs: Int) -> EncorePlayerAbout.Words {
        var parts: [String] = []
        if isEpisode {
            if let showTitle { parts.append(showTitle) }
            if let season, let episode { parts.append("S\(season) · E\(episode)") }
        }
        if let date = PlayerView.playbackDateLabel(airDate: airDate, year: year) { parts.append(date) }
        if let runtime = EncorePlayerAbout.runtime(durationMs) { parts.append(runtime) }
        let synopsis = overview?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return .init(title: title, facts: parts.isEmpty ? nil : parts.joined(separator: " · "),
                     synopsis: synopsis.isEmpty ? EncorePlayerAbout.missing : synopsis)
    }

    /// What this device already knows, without asking anyone.
    static func known(_ plan: SharedPlaybackPlan) -> EncoreSharedHeading {
        let reference = plan.subject.context.reference
        let card = reference.flatMap { SharedItems.shared.card(for: $0) }
        let library = reference.flatMap { SharedItems.shared.library(containing: $0) }
        return EncoreSharedHeading(title: plan.subject.title, season: card?.seasonNumber, episode: card?.episodeNumber, year: card?.year,
                                   isEpisode: card?.kind == "episode", server: SharedLibraryCopy.sourceName(library?.sourceName ?? ""),
                                   overview: card?.overview, airDate: card?.airDate)
    }

    /// Adds what only the other server's own pages say: the show an episode
    /// belongs to, and the facts of a title this device has no card for.
    @MainActor func completed(for reference: SharedPlaybackReference) async -> EncoreSharedHeading {
        var facts = self
        guard isEpisode || year == nil || overview == nil, let client = try? SharedLibraryClient(),
              let item = try? await client.detail(reference).item else { return facts }
        facts.isEpisode = item.kind == "episode"
        facts.year = item.year ?? year
        // An empty answer is no synopsis: what the card had stays.
        facts.overview = item.overview.flatMap { $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : $0 } ?? overview
        facts.airDate = item.presentation?.airDate ?? airDate
        facts.season = item.seasonNumber ?? season
        facts.episode = item.episodeNumber ?? episode
        guard facts.isEpisode, let parent = item.parent, let above = try? await client.detail(parent).item else { return facts }
        if above.kind != "season" { facts.showTitle = above.title }
        else if let show = above.parent, let series = try? await client.detail(show).item { facts.showTitle = series.title }
        return facts
    }
}

/// What the screen shows. Every one but `over` has a control that works.
enum EncoreSharedPhase: Equatable {
    /// Opened by the companion remote: it starts on Play.
    case ready
    case starting
    case playing
    case failed
    /// The title ended or was stopped, and the player is leaving.
    case over

    static func resolve(ended: Bool, retrying: Bool, failed: Bool, waitsForPlay: Bool, planned: Bool,
                        started: Bool, attached: Bool, lost: Bool) -> EncoreSharedPhase {
        if ended { return .over }
        if retrying { return .starting }
        if failed { return .failed }
        if waitsForPlay && !planned { return .ready }
        if !started { return .starting }
        // A sign-out or another owner released the session: nothing plays, and
        // the viewer is told so instead of being left on a black picture.
        // A natural end releases it too, a moment before it says so.
        // Only the controller can exhaust the local recovery budget.
        return attached ? .playing : lost ? .failed : .over
    }
}

/// Whether the player has run past everything the other server sent. It can
/// say that it is playing while it does.
enum EncoreSharedStall {
    @MainActor static func starved(_ player: AVPlayer) -> Bool {
        guard player.timeControlStatus == .playing, !player.isExternalPlaybackActive, let item = player.currentItem else { return false }
        return starved(at: item.currentTime().seconds, loaded: item.loadedTimeRanges.map {
            let range = $0.timeRangeValue
            return range.start.seconds...max(range.start.seconds, range.end.seconds)
        })
    }

    /// With no film in the player its clock says where the last start began,
    /// not where the viewer is; Try again must keep the place it has.
    static func clockIsThePlace(starved: Bool, retrying: Bool, attached: Bool) -> Bool { !starved && !retrying && attached }

    /// A second either way: the last picture is still up at the very edge.
    static func starved(at seconds: Double, loaded: [ClosedRange<Double>]) -> Bool {
        guard seconds.isFinite, !loaded.isEmpty else { return false }
        return !loaded.contains { $0.lowerBound - 1 <= seconds && seconds <= $0.upperBound + 1 }
    }
}

/// The half seconds between the player's looks and the state it comes to show:
/// what a test drives instead of waiting.
struct EncoreSharedProbe {
    var wait: @MainActor (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    /// Each new state, with what that state's Try again does.
    var shown: @MainActor (EncoreSharedPhase, _ tryAgain: @escaping () -> Void) -> Void = { _, _ in }
}

private struct EncoreSharedProbeKey: EnvironmentKey {
    static var defaultValue: EncoreSharedProbe { EncoreSharedProbe() }
}

extension EnvironmentValues {
    var encoreSharedProbe: EncoreSharedProbe {
        get { self[EncoreSharedProbeKey.self] }
        set { self[EncoreSharedProbeKey.self] = newValue }
    }
}

/// The player's sentences, in the viewer's words.
enum EncoreSharedWords {
    static func method(_ plan: SharedPlaybackPlan) -> MarqueePlaybackMethod {
        .classify(plan.request.presentation == "direct" ? "direct play" : plan.request.copy == true ? "remux" : "transcode")
    }

    static func pills(_ plan: SharedPlaybackPlan, displayHDR: Bool) -> [String] {
        let facts = plan.decision.presentation
        let tracks = facts.audio ?? []
        let chosen = plan.rawAudioIndex ?? facts.delivery?.audio
        let audio = tracks.first { $0.index == chosen } ?? tracks.first(where: \.default) ?? tracks.first
        return EncorePlayerText.pills(PlayerView.playbackBadges(
            source: facts.source, audio: audio, delivered: facts.deliveredDynamicRange, displayHDR: displayHDR,
            deliveredDolbyVisionProfile: facts.deliveredDolbyVisionProfile, deliveredHDR10Plus: facts.deliveredHdr10Plus), source: facts.source)
    }

    static func starting(_ plan: SharedPlaybackPlan, server: String) -> String {
        if plan.request.presentation == "direct" { return "Waiting for \(server) to send the picture" }
        let source = plan.decision.presentation.source
        let version = plan.request.height.map { "\($0)p" }
            ?? PlayerView.playbackResolutionLabel(width: source?.width, height: source?.height).map { $0.uppercased() == "2160P" ? "4K" : $0 }
        return "\(server) is getting " + (version.map { "the \($0) version" } ?? "it") + " ready"
    }

    static func failure(server: String, started: Bool, stillFailing: Bool, positionMs: Int) -> (title: String, detail: String) {
        let title = stillFailing ? "\(server) is still not answering" : started ? "\(server) stopped responding." : "\(server) did not start this title"
        guard positionMs >= 1000 else { return (title, "You can try again, or close and pick something else.") }
        return (title, "Your place is saved at \(formatTime(positionMs)). You can carry on when it is back.")
    }

    /// The one line under More. The server's own status is machine words with
    /// the height and the seconds it has ready; only those are said.
    static func status(_ summary: String?, plan: SharedPlaybackPlan, server: String) -> String {
        if plan.request.presentation == "direct" { return "Playing the original file from \(server)" }
        let parts = summary?.components(separatedBy: " · ") ?? []
        let height = parts.first { $0.range(of: #"^[1-9]\d*p$"#, options: .regularExpression) != nil }
        let ahead = parts.last.flatMap { $0.hasSuffix(" s ahead") ? Int($0.dropLast(8)) : nil }
        let line = "Playing" + (height.map { " \($0)" } ?? "") + " from \(server)"
        guard let ahead, ahead > 0 else { return line }
        return line + " · " + (ahead < 90 ? "about \(ahead) seconds" : "about \((ahead + 30) / 60) minutes") + " ready"
    }

    /// What the controller noted, or nil when there is nothing to say.
    static func notice(_ notice: String?, server: String) -> String? {
        guard let notice, !notice.isEmpty else { return nil }
        if notice.hasPrefix("Return playback to this device") { return "Bring playback back to this device to show these subtitles." }
        if notice.hasPrefix("Captions were not selected") { return "The subtitles did not change. Try again in a moment." }
        if notice.hasPrefix("This change is not available") { return "That is not available for this title." }
        if notice.contains("did not accept") { return "\(server) did not accept that. Try again." }
        return "That change did not start. The title plays on as it was."
    }

    /// Why a chosen caption is not on the picture; nil while it is.
    static func captions(_ status: String, server: String) -> String? {
        if status.hasPrefix("Not captioned here yet") { return "\(server) has not reached this part yet" }
        if status.hasPrefix("Checking") { return "\(server) is checking the title" }
        if status.contains("unavailable") { return "\(server) is not sending these now" }
        if status.contains("expired") || status.hasPrefix("Reading") { return "Getting them from \(server)" }
        return nil
    }
}

/// The rows of the shared player's panels.
enum EncoreSharedChoices {
    static let subtitlesHeading = "In this title"
    static let madeHeading = "Made from the soundtrack"
    static let timingHeading = "Timing"

    static func quality(_ plan: SharedPlaybackPlan, choose: @escaping (PlaybackQuality) -> Void) -> [RemoteChoice] {
        PlaybackQuality.allCases.map { quality in
            RemoteChoice(id: quality.rawValue, label: quality.label, selected: plan.rawQuality == quality) { choose(quality) }
        }
    }

    static func audio(_ plan: SharedPlaybackPlan, choose: @escaping (Int) -> Void) -> [RemoteChoice] {
        let facts = plan.decision.presentation
        let tracks = facts.audio ?? []
        let current = plan.rawAudioIndex ?? facts.delivery?.audio ?? tracks.first(where: \.default)?.index
        return tracks.enumerated().map { place, track in
            let name = PlayerView.languageName(track.language) ?? named(track.title) ?? "Track \(place + 1)"
            return RemoteChoice(id: String(track.index), label: name, selected: track.index == current,
                                detail: named(track.title).flatMap { $0 == name ? nil : $0 },
                                value: PlayerView.soundLabel(track)?.mark) { choose(track.index) }
        }
    }

    struct Made {
        var assets: [SharedCaptionAsset] = []
        var selected: SharedCaptionAsset?
        /// Why the chosen one is not showing.
        var trouble: String?
        var hasMore = false
        var offsetMs = 0
    }
    enum Subtitle { case off, track(Int), made(SharedCaptionAsset), more, shift(Int) }

    /// The title's own subtitles, then the ones the other server has already
    /// made from the soundtrack. With none made, that group is not drawn: this
    /// device cannot ask for any.
    static func subtitles(_ plan: SharedPlaybackPlan, made: Made, server: String,
                          choose: @escaping (Subtitle) -> Void) -> [RemoteChoice] {
        let tracks = (plan.decision.presentation.subtitles ?? []).filter(\.isNativeHLS)
        var rows = [RemoteChoice(id: "off", label: "Off", selected: plan.rawSubtitleIndex == nil && made.selected == nil,
                                 section: subtitlesHeading) { choose(.off) }]
        rows += tracks.enumerated().map { place, track in
            let title = named(track.title)
            let name = PlayerView.languageName(track.language) ?? title ?? "Subtitles \(place + 1)"
            let words = title?.lowercased() ?? ""
            let cues = ["sdh", "hearing", "cc)", "[cc]"].contains { words.contains($0) } || words == "cc"
            let said = title.map { $0 == name || cues } ?? true
            return RemoteChoice(id: String(track.index), label: name,
                                selected: plan.rawSubtitleIndex == track.index && made.selected == nil,
                                detail: said ? nil : title, section: subtitlesHeading,
                                value: cues ? "With sound cues" : track.forced ? "Forced" : nil) { choose(.track(track.index)) }
        }
        rows += made.assets.map { asset in
            let selected = made.selected?.assetId == asset.assetId
            return RemoteChoice(id: "made-" + asset.assetId, label: PlayerView.languageName(asset.outputLanguage) ?? asset.outputLanguage,
                                selected: selected,
                                detail: selected ? made.trouble : asset.task == .translate ? "Translated" : nil,
                                section: madeHeading, value: "On \(server)") { choose(.made(asset)) }
        }
        if made.hasMore {
            rows.append(RemoteChoice(id: "made-more", label: "Show more", selected: false, section: madeHeading, staysOpen: true) { choose(.more) })
        }
        if made.selected != nil {
            let now = made.offsetMs == 0 ? "In time" : String(format: "%.2f s %@", abs(Double(made.offsetMs)) / 1000, made.offsetMs < 0 ? "earlier" : "later")
            rows.append(RemoteChoice(id: "made-earlier", label: "Show earlier", selected: false, section: timingHeading, value: now, staysOpen: true) { choose(.shift(-250)) })
            rows.append(RemoteChoice(id: "made-later", label: "Show later", selected: false, section: timingHeading, value: now, staysOpen: true) { choose(.shift(250)) })
        }
        return rows
    }

    private static func named(_ title: String?) -> String? {
        title.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.flatMap { $0.isEmpty ? nil : String($0.prefix(80)) }
    }
}

/// What the viewer asked for and the player has not done yet.
///
/// The controller does one thing at a time and turns away what arrives in
/// between. Presses wait here instead: the newest seek and the newest play or
/// pause win, and the controls show them at once.
@MainActor
final class EncoreSharedIntents: ObservableObject {
    @Published private(set) var seekTarget: Int?
    @Published private(set) var playTarget: Bool?
    /// `Changing the quality`, until the change has been made or refused.
    @Published private(set) var changing: String?

    var ready: () async -> Void = {}
    var control: (SharedControlIntent) async -> Void = { _ in }

    private var transport: Task<Void, Never>?
    private var change: Task<Void, Never>?

    /// Forgets the presses not yet made: something newer is moving the player.
    func dropTransport() { seekTarget = nil; playTarget = nil }

    func seek(to positionMs: Int) { seekTarget = max(0, positionMs); run() }
    func play(_ playing: Bool) { playTarget = playing; run() }

    /// The newest change replaces one that has not started.
    func change(_ label: String, perform: @escaping () async -> Void) {
        change?.cancel()
        changing = label
        change = Task {
            await ready()
            guard !Task.isCancelled else { return }
            await perform()
            if !Task.isCancelled { changing = nil }
        }
    }

    private func run() {
        guard transport == nil else { return }
        transport = Task {
            while !Task.isCancelled, seekTarget != nil || playTarget != nil {
                await ready()
                guard !Task.isCancelled else { break }
                if let target = seekTarget {
                    await control(.seek(targetMs: target))
                    if seekTarget == target { seekTarget = nil }
                } else if let playing = playTarget {
                    await control(playing ? .play : .pause)
                    if playTarget == playing { playTarget = nil }
                }
            }
            transport = nil
        }
    }

    func cancel() {
        transport?.cancel(); change?.cancel()
        seekTarget = nil; playTarget = nil; changing = nil
    }

    /// Until the controller would take an operation. A change still being
    /// prepared yields to a press.
    static func ready(_ controller: SharedPlayerController) async {
        while controller.busy, !controller.preparing, !Task.isCancelled {
            for await (busy, preparing) in controller.$busy.combineLatest(controller.$preparing).values where !busy || preparing { break }
        }
    }
}

/// Also used above the classic shared controls.
struct EncoreSharedReconnectBanner: View {
    let server: String

    var body: some View {
        HStack(spacing: 10) {
            ProgressView().controlSize(.small).tint(.white)
            Text("Reconnecting to \(server). Playing from your buffer.")
                .font(.subheadline).foregroundStyle(.white)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 14).padding(.vertical, 11)
        .background(Palette.playerChrome.opacity(0.84), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(.white.opacity(0.16)))
        .padding(.horizontal, 16).padding(.top, 22)
        .allowsHitTesting(false)
        .accessibilityElement(children: .combine)
    }
}

/// The shared player on Encore: Apple TV, iPhone and iPad.
struct EncoreSharedPlayerScreen: View {
    enum Panel: String { case audio, subtitles, quality, more }

    @ObservedObject var controller: SharedPlayerController
    @ObservedObject var captions: SharedCaptionReadSession
    let pictureInPicture: PictureInPictureController
    let opened: SharedPlaybackPlan
    /// The name the page that opened the player knows the other server by.
    let serverName: String?
    let scope: String
    let waitsForPlay: Bool
    let ended: Bool
    let findingNext: Bool
    let retrying: Bool
    let retryFailed: Bool
    let start: () -> Void
    let tryAgain: (Int) -> Void
    let close: () -> Void

    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.encoreSharedProbe) private var probe
    @StateObject private var intents = EncoreSharedIntents()
    @State private var heading: EncoreSharedHeading?
    @State private var started = false
    /// The session has been gone for a second and nobody has ended the title.
    @State private var lost = false
    @State private var positionMs = 0
    @State private var durationMs = 0
    /// Half seconds in which no picture has come.
    @State private var stalledTicks = 0
    @State private var chromeVisible = true
    @State private var hideGeneration = 0
    @State private var encoreBottomStrip: CGFloat = 0
    #if os(iOS)
    /// Encore's About sheet is pulled up, and how much of it shows.
    @State private var aboutOpen = false
    @State private var aboutRevealed = EncoreAboutRevealed.Value()
    @State private var playerFrame = PlayerFrame()
    @State private var videoAspect: CGFloat?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    #endif
    @State private var panel: Panel?
    @State private var afterPanel: (() -> Void)?
    @State private var notice: String?
    @State private var asked: SharedCaptionAsset?
    @State private var confirmingLocal = false
    @State private var scrubbing = false
    @State private var scrubMs = 0.0
    @StateObject private var previews = NoScrubPreviews()
    #if os(tvOS)
    @State private var pendingMs: Int?
    @State private var headerBottom: CGFloat = 0
    @State private var lastControl: PlayerControl = .playPause
    @State private var repeatedInput: PlayerContractInput?
    @State private var repeatCount = 0
    @State private var lastMoveAt = 0.0
    @StateObject private var timelineHold = PlayerTimelineHoldRepeater()
    @StateObject private var selectHold = PlayerSelectHold()
    /// A skip back made by hand offers the replay hint.
    @State private var skippedBackAt: Date?
    @FocusState private var focused: PlayerControl?
    #endif

    private var plan: SharedPlaybackPlan { controller.plan ?? opened }
    private var facts: EncoreSharedHeading {
        var facts = heading ?? .known(opened)
        if let serverName { facts.server = SharedLibraryCopy.sourceName(serverName) }
        return facts
    }
    private var phase: EncoreSharedPhase {
        .resolve(ended: ended, retrying: retrying, failed: controller.failure != nil && !controller.starting, waitsForPlay: waitsForPlay,
                 planned: controller.plan != nil, started: started, attached: controller.playback != nil, lost: lost)
    }
    private var playing: Bool { intents.playTarget ?? controller.playing }
    private var shownMs: Int { intents.seekTarget ?? controller.subtitleReplaySeekMs ?? positionMs }
    private var placeMs: Int { started ? positionMs : Int(opened.subject.resumeMs) }

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            PlayerSurface(player: controller.player, pictureInPicture: pictureInPicture,
                          pgsOverlay: nil, captionWindow: captions.window,
                          captionHint: controller.captionHintSource, allowsPictureInPicture: false,
                          bottomChromeHeight: pictureInPicture.isActive ? 0 : max(0, encoreBottomStrip - aboutLift)).ignoresSafeArea()
                #if os(iOS)
                // About's words push the controls up; the picture goes with
                // them where there is room, as in an own title.
                .offset(y: -aboutLift)
                .animation(aboutRevealed.dragging || reduceMotion ? nil : EncoreAboutSheetMetrics.settle, value: aboutLift)
                #endif
            switch phase {
            case .playing: playingLayer
            case .over: overLayer
            case .ready, .starting, .failed: stateLayer
            }
        }
        .marqueeDarkGround()
        .diagnosticReportHost(owner: "shared-player")
        #if os(iOS)
        .onPreferenceChange(EncoreBottomStripHeight.self) { encoreBottomStrip = $0 }
        .onPreferenceChange(EncoreAboutRevealed.self) { aboutRevealed = $0 }
        .reportsPlayerFrame { playerFrame = $0 }
        .onChange(of: chromeVisible) { _, visible in if !visible { aboutOpen = false } }
        .onChange(of: aboutBusy) { _, _ in hideGeneration &+= 1 }
        .modifier(EncoreSubtitlePresentation(presented: compactSubtitles, scope: scope + ":panel",
                                             trackCount: (plan.decision.presentation.subtitles ?? []).filter(\.isNativeHLS).count + captions.eligibleAssets.count,
                                             choices: { choices(.subtitles) }, onDismiss: panelClosed))
        #endif
        .remoteRestricted(panel != nil)
        .remoteChoicePresentation(isPresented: Binding(get: { panel != nil && !compactSubtitles }, set: { if !$0 { panel = nil } }),
                                  scope: scope + ":panel", backdrop: .video, onDismiss: panelClosed) {
            if let panel {
                RemoteChoicePanel(scope: scope + ":panel", title: panel.rawValue.capitalized, choices: choices(panel),
                                  note: panel == .more ? EncoreSharedWords.status(controller.statusSummary, plan: plan, server: facts.server) : nil)
            }
        }
        .confirmationDialog("Bring playback back to this device for these subtitles?", isPresented: $confirmingLocal, titleVisibility: .visible) {
            Button("Use this device") { controller.useLocalCaptionOutput() }
            Button("Keep it where it is", role: .cancel) { asked = nil }
        }
        .onReceive(controller.player.publisher(for: \.isExternalPlaybackActive)) { external in
            guard !external, let asset = asked else { return }
            asked = nil
            choose(.made(asset))
        }
        .onReceive(controller.player.publisher(for: \.timeControlStatus)) { status in
            if status == .playing, !started { started = true }
        }
        .onAppear(perform: appear)
        .onDisappear { intents.cancel() }
        .task { await completeHeading() }
        .task { await keepTime() }
        .task(id: controller.playback == nil) {
            guard started, controller.playback == nil else { return }
            do { try await Task.sleep(for: .seconds(1)) } catch { return }
            lost = true
        }
        .task(id: controller.notice) { await showNotice() }
        .task(id: hideGeneration) { await hideWhenIdle() }
        .onChange(of: controller.playing) { _, _ in
            // A replay hid the chrome to show the picture, then resumed.
            if controller.subtitleReplay.isActive && !chromeVisible { return }
            reveal()
        }
        .onChange(of: controller.subtitleReplaySeekMs) { _, target in
            if target == nil, controller.playback != nil { positionMs = controller.currentPositionMs() }
        }
        .onChange(of: panel) { _, _ in hideGeneration &+= 1 }
        .onChange(of: scrubbing) { _, _ in hideGeneration &+= 1 }
        .onChange(of: phase) { _, phase in phaseChanged(phase) }
        #if os(tvOS)
        .playerRemoteAdapter(.root, state: inputState, apply: apply, timelineHold: timelineHold, selectHold: selectHold,
                             // Chrome that hid in mid-press would take the pressed button, and the hold with it.
                             selectHoldBegan: { if chromeVisible { hideGeneration &+= 1 } })
        .defaultFocus($focused, phase == .playing ? .playPause : .retry, priority: .userInitiated)
        .onChange(of: focused) { old, control in
            if let opener = EncorePlayerAbout.returning(from: old, to: control, opener: lastControl) {
                focused = opener
                return
            }
            if let control, control.isChromeControl { lastControl = control }
            hideGeneration &+= 1
        }
        .onChange(of: pendingMs) { _, _ in hideGeneration &+= 1 }
        #else
        .modifier(PlayerSystemOverlayModifier(preferences: .resolve(controlsVisible: chromeVisible,
                                                                    persistentContentVisible: phase != .playing || panel != nil)))
        #endif
    }

    /// About is up, or under the hand: the controls stay, and Back closes it.
    private var aboutBusy: Bool {
        #if os(iOS)
        aboutOpen || aboutRevealed.dragging
        #else
        focused?.isAboutControl == true
        #endif
    }

    private var aboutLift: CGFloat {
        #if os(iOS)
        EncoreAboutSheetMetrics.lift(revealed: chromeVisible && phase == .playing ? aboutRevealed.height : 0, bounds: playerFrame.size,
                                     videoAspect: videoAspect, top: playerFrame.safeTop + EncoreAboutSheetMetrics.heading)
        #else
        0
        #endif
    }

    private var compactSubtitles: Bool {
        #if os(iOS)
        panel == .subtitles
        #else
        false
        #endif
    }

    // MARK: Layers

    @ViewBuilder private var playingLayer: some View {
        #if os(tvOS)
        if !chromeVisible { PlayerRevealSurface(state: inputState, apply: apply) }
        #else
        Color.clear
            .contentShape(Rectangle())
            .ignoresSafeArea()
            .onTapGesture { _ = apply(PlayerInputRouting.route(surface: .touch, state: inputState(), input: .tapSurface), .tapSurface) }
            .accessibilityLabel("Show or hide playback controls")
        #endif
        // Give the reconnecting notice its own row. The Close button and
        // title must remain visible when the viewer brings the controls up.
        VStack(spacing: 0) {
            if controller.reconnecting { EncoreSharedReconnectBanner(server: facts.server) }
            #if os(tvOS)
            ZStack {
                if chromeVisible { chrome.transition(.opacity) }
                GeometryReader { frame in
                    SubtitleReplayOverlay(label: controller.subtitleReplay.pillLabel, concealed: false,
                                          topInset: chromeVisible ? headerBottom - frame.frame(in: .global).minY : 0)
                }
            }
            #else
            if chromeVisible { chrome.transition(.opacity) }
            #endif
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        if !controller.reconnecting, let message = passingMessage {
            EncorePlayerCapsule(text: message.text, busy: message.busy)
        }
    }

    /// One thing at a time, beside the picture: what was refused, what is
    /// changing, or that the other server is slow.
    private var passingMessage: (text: String, busy: Bool)? {
        if let notice { return (notice, false) }
        if let changing = intents.changing { return (changing, true) }
        return stalledTicks >= 2 ? ("Waiting for \(facts.server)", true) : nil
    }

    @ViewBuilder private var overLayer: some View {
        #if os(tvOS)
        // Something must hold focus until the player has gone, or Back leaves the app.
        Color.clear.contentShape(Rectangle()).ignoresSafeArea().focusable().focusEffectDisabled().accessibilityHidden(true)
        #endif
        if findingNext { EncorePlayerCapsule(text: "Up next…", busy: true) }
    }

    @ViewBuilder private var stateLayer: some View {
        if !started, let backdrop = opened.subject.context.reference.flatMap({ SharedItems.shared.card(for: $0) })?.backdrop {
            Color.clear.overlay { AuthImage(path: backdrop) }.clipped().ignoresSafeArea().accessibilityHidden(true)
        }
        Color.black.opacity(0.66).ignoresSafeArea()
        VStack {
            HStack { stateHeader; Spacer(minLength: 0) }
            Spacer()
        }
        #if os(iOS)
        .padding(.horizontal, 20).padding(.vertical, 12)
        #endif
        stateCard
    }

    private var stateHeader: some View {
        let pills = EncoreSharedWords.pills(plan, displayHDR: Caps.displayIsHDR)
        #if os(tvOS)
        return MarqueePlayerHeader(title: facts.heading, line: facts.line(durationMs: durationMs), bottom: $headerBottom) {
            if !pills.isEmpty { MarqueePillRow(pills: pills, sourceFormat: plan.decision.presentation.source?.hdrFormat, onScrim: true) }
            EncoreFromPill(serverName: facts.server)
        }
        #else
        return VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(facts.heading).font(.system(size: 17, weight: .bold)).lineLimit(1)
                if let line = facts.line(durationMs: durationMs) {
                    Text(line).font(.system(size: 13, weight: .medium)).foregroundStyle(.white.opacity(0.75)).lineLimit(1)
                }
            }
            HStack(spacing: 6) {
                ForEach(pills, id: \.self) { EncoreTouchPill(text: $0, sourceFormat: plan.decision.presentation.source?.hdrFormat) }
                EncoreTouchPill(text: "From \(facts.server)", symbol: "person.2")
            }
        }
        .foregroundStyle(.white)
        .accessibilityElement(children: .combine)
        #endif
    }

    @ViewBuilder private var stateCard: some View {
        switch phase {
        case .ready:
            card(symbol: "play.fill", title: "Ready to play", detail: "It plays from \(facts.server).",
                 first: ("Play", "play.fill", start), second: ("Close", close))
        case .failed:
            let words = EncoreSharedWords.failure(server: facts.server, started: started, stillFailing: retryFailed, positionMs: placeMs)
            card(symbol: "wifi.slash", title: words.title, detail: words.detail,
                 first: ("Try again", "arrow.clockwise", tryFromHere), second: ("Close", close))
        default:
            card(symbol: nil, title: "Starting on \(facts.server)", detail: EncoreSharedWords.starting(plan, server: facts.server),
                 first: ("Stop", "xmark", close), second: nil)
        }
    }

    private func tryFromHere() { tryAgain(placeMs) }

    private func card(symbol: String?, title: String, detail: String, first: (label: String, symbol: String, act: () -> Void),
                      second: (label: String, act: () -> Void)?) -> some View {
        #if os(tvOS)
        EncorePlayerState(symbol: symbol, title: title, detail: detail) {
            Button { navigation.performPhysicalAction(first.act) } label: { Label(first.label, systemImage: first.symbol) }
                .focused($focused, equals: .retry)
                .accessibilityIdentifier("shared-state-first")
            if let second {
                Button(second.label) { navigation.performPhysicalAction(second.act) }
                    .focused($focused, equals: .close)
                    .accessibilityIdentifier("shared-state-close")
            }
        }
        // `Stop` and `Try again` are different buttons in one place.
        .id(phase)
        #else
        EncorePlayerState(symbol: symbol, title: title, detail: detail) {
            Button { navigation.performPhysicalAction(first.act) } label: { Label(first.label, systemImage: first.symbol) }
                .buttonStyle(EncoreButtonStyle(primary: true, fills: false))
                .accessibilityIdentifier("shared-state-first")
            if let second {
                Button(second.label) { navigation.performPhysicalAction(second.act) }
                    .accessibilityIdentifier("shared-state-close")
            }
        }
        #endif
    }

    // MARK: Controls

    private var hasAudioChoice: Bool { (plan.decision.presentation.audio?.count ?? 0) > 1 }

    #if os(tvOS)
    private var chrome: some View {
        VStack(spacing: 0) {
            HStack(alignment: .top) {
                MarqueePlayerHeader(title: facts.heading, line: facts.line(durationMs: durationMs), bottom: $headerBottom) {
                    let pills = EncoreSharedWords.pills(plan, displayHDR: Caps.displayIsHDR)
                    if !pills.isEmpty { MarqueePillRow(pills: pills, sourceFormat: plan.decision.presentation.source?.hdrFormat, onScrim: true) }
                    MarqueePlaybackMethodBadge(method: EncoreSharedWords.method(plan))
                    EncoreFromPill(serverName: facts.server)
                }
                Spacer()
            }
            Spacer()
            VStack(alignment: .leading, spacing: 8) {
                if let since = skippedBackAt, !controller.subtitleReplay.isActive {
                    SubtitleReplayHint(since: since) { skippedBackAt = nil }
                }
                if durationMs > 0 {
                    HStack(spacing: 28) {
                        PlayerTVTime(milliseconds: pendingMs ?? shownMs).accessibilityIdentifier("player-position")
                        PlayerTVTimeline(positionMs: shownMs, pendingMs: pendingMs, durationMs: durationMs, previews: previews.none,
                                         focusedControl: $focused, timelineHold: timelineHold,
                                         inputState: inputState, applyPlayerInputOutcome: apply,
                                         replayRange: controller.subtitleReplay.state.map { $0.startMs...max($0.startMs, $0.originMs) })
                            .layoutPriority(1)
                        PlayerTVTime(milliseconds: max(durationMs - (pendingMs ?? shownMs), 0), remaining: true)
                    }
                    .padding(.top, 18)
                }
                HStack(spacing: 12) {
                    HStack(spacing: 8) {
                        SubtitleReplayButton(replay: { _ = startSubtitleReplay() }, focus: $focused)
                        transport(.back30); transport(.back10); transport(.playPause); transport(.forward10); transport(.forward30)
                    }
                    Spacer(minLength: 8)
                    HStack(spacing: 8) {
                        if hasAudioChoice { option("Audio", .audio, .audio) }
                        option("Subtitles", .subtitles, .subtitles)
                        option("Quality", .quality, .quality)
                        option("More", .more, .settings)
                    }
                }
                .padding(.top, 10)
                EncoreAboutShelf(text: facts.about(durationMs: durationMs), focus: $focused, back: focusTransport,
                                 startOver: durationMs > 0 ? { seek(to: 0) } : nil)
            }
            .font(.body)
            .foregroundStyle(.white)
            .frame(maxWidth: .infinity)
            .modifier(EncoreAboutShade(open: aboutBusy))
            .padding(.trailing, panel != nil ? EncorePlayerMetrics.panelInset : 0)
        }
        .background(alignment: .top) { MarqueePlayerHeaderScrim(headerBottom: headerBottom) }
        .background(alignment: .bottom) { PlayerControlsScrim() }
    }

    private func transport(_ action: PlayerTransportButton.Action) -> some View {
        PlayerTransportButton(action: action, isPlaying: playing, togglePlay: togglePlay, skip: skip, focus: $focused)
    }

    private func option(_ name: String, _ kind: Panel, _ control: PlayerControl) -> some View {
        Button { open(kind) } label: { Text(name) }
            .accessibilityIdentifier("player-" + kind.rawValue)
            .modifier(PlayerControlStyle(active: panel == kind))
            .focusEffectDisabled()
            .focused($focused, equals: control)
            .remoteControl("player:" + kind.rawValue, label: name) { open(kind) }
    }
    #else
    private var chrome: some View {
        let position = scrubbing ? Int(scrubMs) : shownMs
        return EncoreTouchChrome(
            title: facts.heading, line: facts.line(durationMs: durationMs),
            pills: EncoreSharedWords.pills(plan, displayHDR: Caps.displayIsHDR),
            sourceFormat: plan.decision.presentation.source?.hdrFormat,
            method: EncoreSharedWords.method(plan), onMethod: nil, from: facts.server,
            time: durationMs > 0 ? (formatTime(position), EncorePlayerText.remaining(positionMs: position, durationMs: durationMs)) : nil,
            subtitles: AnyView(EncoreSubtitleButton(value: encoreSubtitleValue) { open(.subtitles) }),
            about: AnyView(EncoreAboutSheet(text: facts.about(durationMs: durationMs), open: $aboutOpen,
                                            startOver: durationMs > 0 ? { seek(to: 0) } : nil, touched: reveal))
        ) {
            Button { navigation.performPhysicalAction(close) } label: { Image(systemName: "xmark") }
                .buttonStyle(EncoreTouchRoundStyle(size: 44))
                .accessibilityLabel("Close")
        } transport: {
            if durationMs > 0 {
                transport(.back30).buttonStyle(EncoreTouchRoundStyle())
                transport(.back10).buttonStyle(EncoreTouchRoundStyle())
            }
            transport(.playPause).buttonStyle(EncoreTouchRoundStyle(size: 52, primary: true))
            if durationMs > 0 {
                transport(.forward10).buttonStyle(EncoreTouchRoundStyle())
                transport(.forward30).buttonStyle(EncoreTouchRoundStyle())
            }
        } marker: {
            EmptyView()
        } timeline: {
            if durationMs > 0 {
                PlayerTouchTimeline(positionMs: shownMs, durationMs: durationMs, previews: previews.none,
                                    isScrubbing: $scrubbing, scrubMs: $scrubMs) { seek(to: $0) }
                    // The scrubber always sits over a dark video scrim.
                    .environment(\.colorScheme, .dark)
            }
        } options: {
            Group {
                if hasAudioChoice { option("Audio", "speaker.wave.2", .audio) }
                option("Quality", "slider.horizontal.3", .quality)
                option("More", "ellipsis", .more)
            }
            .buttonStyle(EncoreTouchLabelStyle())
        }
    }

    private func transport(_ action: PlayerTransportButton.Action) -> some View {
        PlayerTransportButton(action: action, isPlaying: playing, togglePlay: togglePlay, skip: skip)
    }

    private var encoreSubtitleValue: String {
        if let asset = captions.selected { return asset.outputLanguage.uppercased() }
        guard let selected = plan.rawSubtitleIndex else { return "Off" }
        return plan.decision.presentation.subtitles?.first { $0.index == selected }?.language?.uppercased() ?? "On"
    }

    private func option(_ name: String, _ symbol: String, _ kind: Panel) -> some View {
        Button { open(kind) } label: { Label(name, systemImage: symbol) }
            .accessibilityIdentifier("player-" + kind.rawValue)
            .remoteControl("player:" + kind.rawValue, label: name) { open(kind) }
    }
    #endif

    // MARK: What the controls do

    private func togglePlay() {
        intents.play(!playing)
        reveal()
    }

    private func skip(_ seconds: Double) {
        seek(to: shownMs + Int(seconds * 1000))
        #if os(tvOS)
        skippedBackAt = seconds < 0 ? Date() : nil
        #endif
    }

    #if os(tvOS)
    /// "What was that?": the transport button and a held Select. False when
    /// there was nothing to replay.
    private func startSubtitleReplay() -> Bool {
        guard phase == .playing,
              controller.startSubtitleReplay(positionMs: shownMs, preferredLanguage: model.subLang,
                                             choosingSubtitles: intents.changing == Self.changingSubtitles)
        else { return false }
        intents.dropTransport()
        timelineHold.cancel()
        pendingMs = nil
        scrubbing = false
        hide()
        return true
    }
    #endif

    private static let changingSubtitles = "Changing the subtitles"

    private func seek(to target: Int) {
        let limit = durationMs > 0 ? durationMs : Int.max
        intents.seek(to: min(max(0, target), limit))
        reveal()
    }

    private func change(_ label: String, _ change: SharedDirectedChange) {
        intents.change(label) { [controller] in await controller.change(change) }
        reveal()
    }

    private func choose(_ choice: EncoreSharedChoices.Subtitle) {
        switch choice {
        case .off:
            controller.viewerChoseSubtitles()
            change(Self.changingSubtitles, SharedDirectedChange(subtitleIndex: .some(nil)))
        case .track(let index):
            controller.viewerChoseSubtitles()
            change(Self.changingSubtitles, SharedDirectedChange(subtitleIndex: .some(index)))
        case .made(let asset):
            guard !controller.player.isExternalPlaybackActive else {
                asked = asset
                afterPanel = { confirmingLocal = true }
                return
            }
            intents.change(Self.changingSubtitles) { [controller] in
                await controller.viewerChoseMadeCaptions()
                await controller.selectCaption(asset)
            }
        case .more: captions.more()
        case .shift(let step): captions.offsetMs = min(10_000, max(-10_000, captions.offsetMs + step))
        }
    }

    private func choices(_ panel: Panel) -> [RemoteChoice] {
        switch panel {
        case .audio:
            return EncoreSharedChoices.audio(plan) { change("Changing the audio", SharedDirectedChange(audioIndex: .some($0))) }
        case .quality:
            return EncoreSharedChoices.quality(plan) { change("Changing the quality", SharedDirectedChange(quality: $0)) }
        case .subtitles:
            let made = EncoreSharedChoices.Made(
                assets: captions.eligibleAssets, selected: captions.selected,
                trouble: EncoreSharedWords.captions(captions.status, server: facts.server),
                hasMore: captions.nextAsset != nil, offsetMs: captions.offsetMs)
            return EncoreSharedChoices.subtitles(plan, made: made, server: facts.server, choose: choose)
        case .more:
            let state = EncorePlayerMore.State(hasNext: facts.isEpisode, autoplay: model.autoplay, keepsCopy: nil, copyFailed: false,
                                               pictureInPicture: nil, infoOutside: true)
            return EncorePlayerMore.choices(state) { action in
                switch action {
                case .autoplay(let on): if model.autoplay != on { model.setAutoplay(on) }
                case .report: afterPanel = report
                default: break
                }
            }
        }
    }

    private func report() {
        DiagnosticReportModel.shared.open(category: "playback", title: opened.subject.title, owner: "shared-player")
        #if os(tvOS)
        DiagnosticReportModel.shared.prepareFocusReturn = { return { if phase == .playing, chromeVisible { focused = .settings } } }
        #endif
    }

    private func open(_ kind: Panel) {
        guard panel == nil, !navigation.hasOwnedModal else { return }
        navigation.physicalInput()
        if kind == .subtitles { captions.refresh() }
        navigation.openModal(scope: scope + ":panel", opener: "player:" + kind.rawValue) { panel = nil }
        #if os(iOS)
        // A panel takes About's place, so the picture is back where it was.
        aboutOpen = false
        #endif
        panel = kind
        reveal()
    }

    private func panelClosed() {
        guard phase == .playing else { focusState(); return }
        guard let next = afterPanel else { return }
        afterPanel = nil
        #if os(tvOS)
        // Focus goes back to the control first, as in an own title: what opens
        // while the engine is returning focus never receives it.
        Task { @MainActor in
            for _ in 0..<20 where focused == nil {
                do { try await Task.sleep(for: .milliseconds(50)) } catch { return }
            }
            next()
        }
        #else
        next()
        #endif
    }

    // MARK: Time and state

    private func appear() {
        if heading == nil { heading = .known(opened) }
        positionMs = Int(opened.subject.resumeMs)
        intents.ready = { [controller] in await EncoreSharedIntents.ready(controller) }
        intents.control = { [controller] intent in
            await controller.control(intent)
            if case .seek = intent { positionMs = controller.currentPositionMs() }
        }
        navigation.setOrder(scope: scope, keys: ["player:timeline", "player:play", "player:audio", "player:subtitles", "player:quality", "player:more"], columns: 1)
        focusState()
    }

    private func completeHeading() async {
        guard let reference = opened.subject.context.reference else { return }
        let complete = await EncoreSharedHeading.known(opened).completed(for: reference)
        if !Task.isCancelled { heading = complete }
    }

    /// The controller publishes no clock, so the player is read twice a second.
    private func keepTime() async {
        while !Task.isCancelled {
            if phase == .playing || stalledTicks > 0 {
                let starved = EncoreSharedStall.starved(controller.player)
                // With nothing to show the player's clock can run on alone.
                if EncoreSharedStall.clockIsThePlace(starved: starved, retrying: retrying, attached: controller.playback != nil) {
                    positionMs = controller.currentPositionMs()
                }
                let item = controller.player.currentItem?.duration.seconds ?? .nan
                #if os(iOS)
                if let size = controller.player.currentItem?.presentationSize, size.width > 0, size.height > 0 {
                    videoAspect = size.width / size.height
                }
                #endif
                if let length = controller.playback?.durationMs { durationMs = Int(clamping: length) }
                else if item.isFinite, item > 0 { durationMs = Int(item * 1000) }
                let stalled = starved || controller.player.timeControlStatus == .waitingToPlayAtSpecifiedRate || intents.seekTarget != nil
                    // A seek the server never answers is still being waited for.
                    || (stalledTicks > 0 && controller.busy)
                stalledTicks = stalled ? stalledTicks + 1 : 0
            }
            do { try await probe.wait(.milliseconds(500)) } catch { return }
        }
    }

    private func showNotice() async {
        notice = EncoreSharedWords.notice(controller.notice, server: facts.server)
        guard notice != nil else { return }
        do { try await Task.sleep(for: .seconds(6)) } catch { return }
        notice = nil
    }

    private func reveal() {
        withAnimation(.easeInOut(duration: 0.2)) { chromeVisible = true }
        hideGeneration &+= 1
    }

    private func hide() {
        withAnimation(.easeOut(duration: 0.2)) { chromeVisible = false }
        #if os(tvOS)
        focused = nil
        skippedBackAt = nil
        Task { @MainActor in
            await Task.yield()
            if !chromeVisible, phase == .playing { focused = .reveal }
        }
        #endif
    }

    private func hideWhenIdle() async {
        func idle() -> Bool {
            #if os(tvOS)
            let previewing = pendingMs != nil
            #else
            let previewing = false
            #endif
            return PlayerView.shouldAutoHideControls(visible: chromeVisible, playing: playing, scrubbing: scrubbing,
                                                     changingStream: intents.changing != nil, optionMenuOpen: panel != nil || aboutBusy,
                                                     failed: phase != .playing, infoOpen: false, previewPending: previewing)
        }
        guard idle() else { return }
        do { try await Task.sleep(nanoseconds: PlayerView.controlAutoHideDelayNanoseconds) } catch { return }
        if idle() { hide() }
    }

    private func phaseChanged(_ phase: EncoreSharedPhase) {
        if phase != .playing {
            // Nothing asked of the old playback may reach the next one.
            intents.cancel()
            scrubbing = false
            afterPanel = nil
            if panel != nil { navigation.closeModal(); panel = nil }
            #if os(iOS)
            aboutOpen = false
            #endif
            #if os(tvOS)
            pendingMs = nil
            timelineHold.cancel()
            skippedBackAt = nil
            #endif
        }
        reveal()
        focusState()
        probe.shown(phase, tryFromHere)
    }

    /// Puts the remote on the one control this state is about.
    private func focusState() {
        #if os(tvOS)
        let wanted = phase
        Task { @MainActor in
            do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
            guard phase == wanted, panel == nil else { return }
            switch wanted {
            case .playing: focused = chromeVisible ? .playPause : .reveal
            case .over: break
            case .ready, .starting, .failed: focused = .retry
            }
        }
        #endif
    }

    // MARK: Input

    private func inputState() -> PlayerInputState {
        guard phase == .playing else { return .failed }
        if scrubbing { return .scrub }
        #if os(tvOS)
        if focused == .progress && pendingMs != nil { return .scrub }
        #endif
        if panel != nil || aboutBusy { return .menu }
        if !chromeVisible { return .hidden }
        #if os(tvOS)
        if focused == .progress { return .timeline }
        #endif
        return .transport
    }

    private func apply(_ outcome: PlayerInputOutcome, _ input: PlayerContractInput) -> Bool {
        #if os(tvOS)
        if input != .left && input != .right {
            timelineHold.cancel()
            repeatedInput = nil
            repeatCount = 0
        }
        #endif
        if phase == .ready, input == .playPause { start(); return true }
        switch outcome {
        case .reveal: revealFromRemote()
        case .focusRow, .activate, .menuFocus, .ignore: return false
        case .focusMarkerOrIgnore: break
        case .replay:
            #if os(tvOS)
            return startSubtitleReplay()
            #else
            return false
            #endif
        case .focusTransport: focusTransport()
        case .togglePlay: togglePlay()
        case .skip:
            if input == .skipBack { skip(-10) }
            if input == .skipForward { skip(10) }
        case .preview: return preview(input)
        case .commit: commitScrub()
        case .cancel, .cancelThenFocusMarkerOrIgnore: cancelScrub()
        case .cancelThenFocusTransport: cancelScrub(); focusTransport()
        case .commitThenTogglePlay: commitScrub(); togglePlay()
        case .closeMenu, .closeInfo:
            if navigation.hasOwnedModal { navigation.closeModal() }
            panel = nil
            #if os(iOS)
            aboutOpen = false
            #else
            // The About shelf is left for the control the viewer came from.
            if aboutBusy { focusTransport(); return true }
            #endif
            reveal()
        case .hide: hide()
        case .exit, .returnBrowser: navigation.performPhysicalAction(close)
        case .toggleChrome: if chromeVisible { hide() } else { revealFromRemote() }
        }
        return true
    }

    private func revealFromRemote() {
        #if os(tvOS)
        // Before the controls are inserted: default focus may touch another first.
        let target = lastControl
        reveal()
        Task { @MainActor in
            await Task.yield()
            if chromeVisible, phase == .playing { focused = target }
        }
        #else
        reveal()
        #endif
    }

    private func focusTransport() {
        #if os(tvOS)
        focused = lastControl.isTransportControl ? lastControl : .playPause
        #endif
        reveal()
    }

    private func preview(_ input: PlayerContractInput) -> Bool {
        #if os(tvOS)
        let direction = input == .left ? -1 : input == .right ? 1 : 0
        guard direction != 0 else { return false }
        let now = Date.timeIntervalSinceReferenceDate
        repeatCount = repeatedInput == input && now - lastMoveAt <= 0.25 ? repeatCount + 1 : 0
        repeatedInput = input
        lastMoveAt = now
        let step = Int(PlayerInputRouting.previewStepSeconds(repeatCount: repeatCount) * 1000)
        pendingMs = min(max((pendingMs ?? shownMs) + direction * step, 0), max(durationMs, 0))
        reveal()
        return true
        #else
        return false
        #endif
    }

    private func commitScrub() {
        #if os(tvOS)
        if let pendingMs { seek(to: pendingMs); self.pendingMs = nil }
        #endif
        if scrubbing { seek(to: Int(scrubMs)); scrubbing = false }
        reveal()
    }

    private func cancelScrub() {
        #if os(tvOS)
        pendingMs = nil
        #endif
        scrubbing = false
        reveal()
    }
}

/// The other server sends no pictures for the bar, so it shows the time alone.
@MainActor private final class NoScrubPreviews: ObservableObject { let none = ScrubPreviews() }
