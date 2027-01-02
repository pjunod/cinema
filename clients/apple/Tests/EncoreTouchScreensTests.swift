#if os(iOS)
import XCTest
import SwiftUI
import UIKit
import AVFoundation
@testable import plurx

/// Answers by path: `/items/70` serves the item. Everything else is 404.
private final class EncoreTouchHTTP: URLProtocol {
    static var routes: [String: Data] = [:]
    /// The paths the server takes its time over: nothing answers them until released.
    static var silent: Set<String> = []
    private static var held: [(path: String, thread: Thread, request: EncoreTouchHTTP)] = []
    static func isHeld(_ path: String) -> Bool { held.contains { $0.path.hasSuffix(path) } }
    static func release(_ path: String) {
        silent.remove(path)
        let answered = held.filter { $0.path.hasSuffix(path) }
        held.removeAll { $0.path.hasSuffix(path) }
        for one in answered { one.request.perform(#selector(answer), on: one.thread, with: nil, waitUntilDone: false) }
    }
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let path = request.url?.path ?? ""
        if Self.silent.contains(where: path.hasSuffix) {
            let thread = Thread.current
            DispatchQueue.main.async { Self.held.append((path, thread, self)) }
            return
        }
        answer()
    }
    @objc private func answer() {
        let path = request.url?.path ?? ""
        let body = Self.routes.first { path.hasSuffix($0.key) }?.value
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: body == nil ? 404 : 200, httpVersion: nil,
                                                              headerFields: ["Content-Type": "application/json"])!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: body ?? Data("{}".utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

private struct EncoreSettingsPreview: View {
    @EnvironmentObject private var model: AppModel
    @StateObject private var subtitles = EncoreSubtitleSettings()
    let category: TVSettingsCategory
    var body: some View {
        EncoreSettingsPage(title: category.touchTitle) { EncoreSettingsPane(category: category, subtitles: subtitles) }
            .background(Palette.bg.ignoresSafeArea())
            .task { await subtitles.load(model) }
    }
}

/// Encore's browse screens on iPhone and iPad, drawn by the shipping HomeView
/// with fixture titles and no server. Set ENCORE_SNAPSHOT_DIR
/// (TEST_RUNNER_ENCORE_SNAPSHOT_DIR for xcodebuild) to keep the pictures.
@MainActor
final class EncoreTouchScreensTests: XCTestCase {
    private var windows: [UIWindow] = []
    private var suites: [String] = []
    private var usedChannels = false
    private let savedTheme = UserDefaults.standard.string(forKey: "plurx.theme")
    private let savedView = UserDefaults.standard.string(forKey: "plurx.libraryPresentation")
    private let savedExpanded = UserDefaults.standard.object(forKey: EncoreLiveGuideSize.expandedKey)
    private static let origin = "https://encore-touch.test"

    override func setUp() {
        super.setUp()
        Session.shared.setCredentials(origin: Self.origin, token: "fixture-bearer")
        UserDefaults.standard.set("marquee", forKey: "plurx.theme")
        UserDefaults.standard.removeObject(forKey: "plurx.libraryPresentation")
        UserDefaults.standard.removeObject(forKey: EncoreLiveGuideSize.expandedKey)
    }

    override func tearDown() {
        if usedChannels { usedChannels = false; MainActor.assumeIsolated { leaveChannels() } }
        windows.forEach { $0.isHidden = true }
        windows = []
        EncoreTouchHTTP.routes = [:]
        EncoreTouchHTTP.silent = []
        Session.shared.setCredentials(origin: "", token: nil)
        suites.forEach { UserDefaults.standard.removePersistentDomain(forName: $0) }
        UserDefaults.standard.set(savedTheme, forKey: "plurx.theme")
        UserDefaults.standard.set(savedView, forKey: "plurx.libraryPresentation")
        UserDefaults.standard.removeObject(forKey: EncoreShellMetrics.sidebarKey)
        UserDefaults.standard.removeObject(forKey: EncoreTouchSettingsView.categoryKey)
        UserDefaults.standard.removeObject(forKey: "plurx.channelsView")
        UserDefaults.standard.set(savedExpanded, forKey: EncoreLiveGuideSize.expandedKey)
        UserDefaults.standard.removeObject(forKey: ViewerDestinationHost.olderContainerKey)
        LiveTvBrowseView.testingStart = nil
    }

    // MARK: Fixture

    static let feature = Item(
        id: 70, kind: "episode", title: "The Crossing", year: 2024,
        overview: "The ferry strike strands Mara on the wrong side of the bay the night the harbor ledger goes missing.",
        poster: "meridian-fixture:night:poster", backdrop: "meridian-fixture:night:backdrop",
        seasonNumber: 2, episodeNumber: 4, showTitle: "Harbor Lights", runtimeMs: 3_120_000,
        watch: Watch(positionMs: 1_680_000, durationMs: 3_120_000, watched: false))

    static func film(_ id: Int, _ title: String, _ year: Int, _ resolution: Int?, art: String = "horizon", watch: Watch? = nil) -> Item {
        Item(id: id, kind: "movie", title: title, year: year, poster: "meridian-fixture:\(art):poster",
             backdrop: "meridian-fixture:\(art):backdrop", runtimeMs: 7_200_000, resolution: resolution, watch: watch)
    }

    static let films = [("Salt Road", 2026, 2160), ("The Quiet Orbit", 2026, 2160), ("Glasshouse", 2026, 1080),
                        ("Low Winter Sun", 2025, 2160), ("Cartographers", 2025, 1080), ("Ninth Bell", 2025, 2160),
                        ("Harvest Radio", 2024, 720), ("The Long Tide", 2024, 2160)].enumerated().map { index, film in
        EncoreTouchScreensTests.film(90 + index, film.0, film.1, film.2, art: ["horizon", "signal", "night"][index % 3])
    }

    private func serve<Body: Encodable>(_ body: Body, at path: String) {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        EncoreTouchHTTP.routes[path] = try? encoder.encode(body)
    }

    static func file(_ id: Int, height: Int = 2160, hdr: String? = "dolby_vision") -> MediaFile {
        MediaFile(id: id, filename: "fixture.mkv", size: 18_200_000_000, durationMs: 3_120_000, container: "mkv", videoCodec: "hevc",
                  width: height * 16 / 9, height: height, hdr: hdr, hdrFormat: hdr == nil ? nil : "Dolby Vision", bitrate: 46_000_000,
                  audioStreams: [AudioTrack(index: 1, codec: "eac3", channels: 6, language: "eng", title: "Atmos", default: true)],
                  subtitleStreams: [SubtitleStream(index: 3, codec: "subrip", language: "eng", title: nil, default: false, forced: false)])
    }

    private func fixtureModel(size: PosterSize = .medium) -> AppModel {
        if EncoreTouchHTTP.routes["/items/70"] == nil { serve(ItemDetail(item: Self.feature, files: [Self.file(700)]), at: "/items/70") }
        let suite = "EncoreTouchScreensTests.\(UUID())"
        suites.append(suite)
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [EncoreTouchHTTP.self]
        let transport = URLSession(configuration: configuration)
        let model = AppModel(startServices: false, settings: SettingsStore(defaults: UserDefaults(suiteName: suite)!),
                             makeAPI: { _ in PlurxAPI(origin: Self.origin, testTransport: transport) })
        model.theme = .marquee
        model.phase = .ready
        model.homeLoading = false
        model.layout = .encore
        model.features = .all
        model.hasSharedLibraries = false
        model.appearance = .dark
        model.posterSize = size
        model.libraries = [Library(id: 1, name: "Movies", kind: "movie"), Library(id: 2, name: "Shows", kind: "show")]
        model.libraryPreviews = [1: Self.films]
        model.hubs = Hubs(
            continueWatching: [
                Self.feature,
                Item(id: 71, kind: "episode", title: "Ice Road", poster: "meridian-fixture:signal:poster", backdrop: "meridian-fixture:signal:backdrop",
                     seasonNumber: 1, episodeNumber: 7, showTitle: "Northfield", runtimeMs: 2_880_000,
                     watch: Watch(positionMs: 1_020_000, durationMs: 2_880_000, watched: false)),
                Self.film(72, "The Long Tide", 2024, 2160, watch: Watch(positionMs: 2_880_000, durationMs: 7_200_000, watched: false)),
                Self.film(73, "Night Ferry", 2023, 1080, art: "night", watch: Watch(positionMs: 4_080_000, durationMs: 7_200_000, watched: false)),
                Self.film(74, "Paper Lanterns", 2022, 2160, art: "signal", watch: Watch(positionMs: 6_120_000, durationMs: 7_200_000, watched: false))],
            recentlyAdded: Self.films)
        return model
    }

    // MARK: Channels

    private static func channel(_ id: String, _ name: String, favourite: Bool = false, canEdit: Bool = false,
                                enabled: Bool = true, generation: String? = "g") -> LibraryChannel {
        var channel = LibraryChannel(id: id, ownerUserId: 1, name: name, description: "", visibility: .shared, enabled: enabled, revision: 1,
                                     recipe: LibraryChannelRecipe(), seed: [], activeGenerationId: generation, activeEpochMs: nil,
                                     pendingGenerationId: nil, pendingEpochMs: nil, favourite: favourite, createdAtMs: 0, updatedAtMs: 0)
        channel.canEdit = canEdit
        return channel
    }

    private var harborEndsMs: Int64 = 0

    /// The drawing's seven channels. `broken` gives it its two that cannot be
    /// joined and a first film whose file has gone.
    private func serveChannels(broken: Bool = false) -> [LibraryChannel] {
        let channels = [
            Self.channel("harbor", "Harbor Nights", favourite: true, canEdit: true),
            Self.channel("matinee", "Saturday Matinee", generation: broken ? nil : "g"),
            Self.channel("northfield", "Northfield Day", favourite: true),
            Self.channel("docs", "Short Docs", enabled: !broken),
            Self.channel("kids", "Kids' Corner"),
            Self.channel("noir", "Late Noir"),
            Self.channel("space", "Space Docs"),
        ]
        serve(channels, at: "/library-channels")
        let now = Int64(Date().timeIntervalSince1970 * 1_000)
        // Item, title, minutes left, minutes long.
        let onNow: [String: (Int, String, Int64, Int64)] = [
            "harbor": (501, "The Long Tide", 72, 125), "matinee": (502, "Glasshouse", 34, 110), "northfield": (503, "Ice Road", 18, 48),
            "docs": (504, "Salt Road", 9, 40), "kids": (505, "Paper Lanterns", 12, 30), "noir": (506, "Night Ferry", 52, 66),
            "space": (507, "The Quiet Orbit", 100, 115),
        ]
        var programmes: [LibraryChannelProgramme] = []
        func add(_ channel: String, _ item: Int, _ title: String, _ from: Int64, _ to: Int64, _ ordinal: UInt32) {
            programmes.append(LibraryChannelProgramme(source: "local", channelId: channel, generationId: "g", cycle: 0, ordinal: ordinal,
                                                      startsAtMs: from, endsAtMs: to, itemId: item, fileId: item, title: title))
        }
        harborEndsMs = now + 72 * 60_000
        for (id, on) in onNow where !(broken && ["matinee", "docs"].contains(id)) {
            let ends = now + on.2 * 60_000
            add(id, on.0, on.1, ends - on.3 * 60_000, ends, 1)
            add(id, 508, "Night Ferry", ends, ends + 112 * 60_000, 2)
            add(id, 509, "Ninth Bell", ends + 112 * 60_000, ends + 220 * 60_000, 3)
        }
        serve(programmes, at: "/library-channels/guide")
        for (id, title, art) in [(501, "The Long Tide", "horizon"), (502, "Glasshouse", "signal"), (503, "Ice Road", "night"),
                                 (504, "Salt Road", "night"), (505, "Paper Lanterns", "signal"), (506, "Night Ferry", "horizon"),
                                 (507, "The Quiet Orbit", "signal"), (508, "Night Ferry", "horizon"), (509, "Ninth Bell", "night")] {
            var file = Self.file(id)
            file.available = !(broken && id == 501)
            serve(ItemDetail(item: Self.film(id, title, 2024, 2160, art: art), files: [file]), at: "/items/\(id)")
        }
        return channels
    }

    private func choices(_ screen: Screen) -> Set<String> { Self.titles(controls(screen)) }

    private var channelsSize: CGSize? { isPad ? CGSize(width: 1280, height: 800) : nil }

    /// Live TV's Channels.
    private func showChannels(_ model: AppModel, size: CGSize? = nil) throws -> Screen {
        usedChannels = true
        LiveTvBrowseView.testingStart = .channels
        return try show(.liveTv, model: model, size: size ?? channelsSize)
    }

    /// A page let go late would stop the shared channel under the next test.
    private func leaveChannels() {
        for window in windows { window.rootViewController = UIViewController() }
        settle(1)
        stopChannel()
    }

    private func stopChannel() {
        var stopped = false
        Task { await LibraryChannelPlayerController.shared.stop(); stopped = true }
        wait("The channel is stopped") { stopped }
    }

    func testChannels() throws {
        stopChannel()
        _ = serveChannels()
        let screen = try showChannels(fixtureModel())
        wait("The channels are listed") { self.controls(screen)["channels:row:harbor"] != nil }
        settle(2)
        try snapshot(screen, "channels")
        let page = controls(screen)
        XCTAssertNotNil(page["channels:new"], "New channel is there for everyone")
        // Live TV's own views already say On now and Guide.
        XCTAssertNil(page["channels:channels-view-on-now"])
        XCTAssertNil(page["channels:channels-view-guide"])
        XCTAssertEqual(page["channels:channel-watch"]?.label, "Watch Harbor Nights")
        XCTAssertNil(page["channels:channel-stop"], "Nothing plays")
        XCTAssertNil(page["channels:guide-size"], "With no picture there is no size to choose")
        press("channels:channel-more", on: screen)
        wait("More opens") { screen.navigation.activeScope == EncoreChannelsState.panelScope && self.choices(screen).contains("Refresh channels") }
        XCTAssertTrue(choices(screen).isSuperset(of: ["Edit channel", "Watch from start", "Open The Long Tide", "Remove from favorites", "Report a problem"]))
        XCTAssertTrue(choices(screen).contains("Channel guide"))
        screen.window.rootViewController?.dismiss(animated: false)
        wait("More closes") { screen.navigation.activeScope != EncoreChannelsState.panelScope }
        chooseFromMore("Channel guide", on: screen)
        settle(3)
        try snapshot(screen, "channels-guide")
        XCTAssertEqual(UserDefaults.standard.string(forKey: "plurx.channelsView"), "guide")
        chooseFromMore("On now", on: screen)
        wait("The list is back") { self.controls(screen)["channels:row:harbor"] != nil }
        XCTAssertEqual(UserDefaults.standard.string(forKey: "plurx.channelsView"), "on_now")
        // The page the other way up.
        screen.window.frame = isPad ? CGRect(origin: .zero, size: Self.portrait) : CGRect(x: 0, y: 0, width: 874, height: 402)
        settle(2)
        try snapshot(screen, isPad ? "channels-portrait" : "channels-sideways")
    }

    /// A server with channels and no Live TV has no page to keep them in.
    func testChannelsKeepsItsOwnTabWithoutLiveTV() throws {
        stopChannel()
        _ = serveChannels()
        usedChannels = true
        let model = fixtureModel()
        model.features = ServerFeatures(liveTv: false, recordings: false, sharedLibraries: true, libraryChannels: true)
        let tab = try show(.libraryChannels, model: model, size: channelsSize)
        XCTAssertEqual(tab.navigation.selectedTab, .libraryChannels)
        wait("The tab lists the channels") { self.controls(tab)["channels:row:harbor"] != nil }
        XCTAssertNotNil(controls(tab)["channels:new"])
        XCTAssertNotNil(controls(tab)["channels:channels-view-guide"], "The tab's switch is its only one")
        settle(1.5)
        try snapshot(tab, "channels-tab")
        watchHarbor(LibraryChannelPlayerController.shared.channels[0])
        wait("It plays here as in Live TV") { self.controls(tab)["channels:channel-stop"] != nil }
        XCTAssertEqual(controls(tab)["channels:guide-size"]?.label, "Expand list")
        settle(1)
        standInForVideo(tab.window)
        try snapshot(tab, "channels-tab-playing")
        stopChannel()
    }

    /// Asked for from anywhere, Channels opens inside Live TV, in the
    /// container iOS 17 uses as well.
    func testChannelsAskedForAsATabOpensInsideLiveTV() throws {
        for (older, start) in [(false, HomeTab.home), (false, .libraries), (true, .home), (true, .libraries)] {
            UserDefaults.standard.set(older, forKey: ViewerDestinationHost.olderContainerKey)
            stopChannel()
            _ = serveChannels()
            usedChannels = true
            let screen = try show(start, model: fixtureModel(), size: channelsSize)
            screen.navigation.selectedTab = .libraryChannels
            wait("Live TV opens from \(start)") { screen.navigation.selectedTab == .liveTv }
            wait("It shows Channels") { self.controls(screen)["channels:row:harbor"] != nil }
            XCTAssertNil(screen.navigation.requestedLiveView)
            // Switched off on the server, the page goes and its channel with it.
            watchHarbor(LibraryChannelPlayerController.shared.channels[0])
            screen.model.features.libraryChannels = false
            wait("The channel stops") { LibraryChannelPlayerController.shared.watching == nil }
            XCTAssertEqual(screen.navigation.selectedTab, .liveTv)
            leaveChannels()
        }
    }

    /// A title's Make channel opens the editor for that title whether or not
    /// the Channels page has been opened before, and from a title over it.
    func testMakeChannelOpensTheEditorForTheTitle() throws {
        serveTitles()
        for older in [false, true] {
            for layout in [ViewerLayout.encore, .standard] {
                for visited in [false, true] {
                    let own: HomeTab = layout == .encore ? .liveTv : .libraryChannels
                    for start in [HomeTab.home, own] {
                        let what = "\(layout) from \(start), \(visited ? "visited" : "new"), \(older ? "older" : "current") container"
                        UserDefaults.standard.set(older, forKey: ViewerDestinationHost.olderContainerKey)
                        stopChannel()
                        _ = serveChannels()
                        usedChannels = true
                        let model = fixtureModel()
                        model.layout = layout
                        let screen = try show(visited ? .home : start, model: model, path: visited ? [] : [.item(91)], size: channelsSize)
                        if visited {
                            screen.navigation.selectedTab = .libraryChannels
                            wait("Channels opens: " + what) { screen.navigation.selectedTab == own }
                            settle(1.5)
                            screen.navigation.paths[start] = [.item(91)]
                            screen.navigation.selectedTab = start
                            settle(1.5)
                        }
                        XCTAssertNil(presented(over: screen), what)
                        NotificationCenter.default.post(name: .makeLibraryChannelFromItem, object: nil,
                                                        userInfo: ["itemId": 91, "kind": "movie", "title": "The Quiet Orbit"])
                        wait("The editor opens: " + what) { self.presented(over: screen) != nil }
                        XCTAssertEqual(screen.navigation.selectedTab, own, what)
                        if layout == .encore { XCTAssertEqual(screen.navigation.paths[.liveTv] ?? [], [], what) }
                        XCTAssertNil(screen.navigation.requestedChannelSeed, "Taken once: " + what)
                        screen.window.rootViewController?.dismiss(animated: false)
                        settle(1.5)
                        XCTAssertNil(presented(over: screen), "It does not open again: " + what)
                        leaveChannels()
                        screen.window.isHidden = true
                    }
                }
            }
        }
    }

    private func presented(over screen: Screen) -> UIViewController? {
        func find(_ controller: UIViewController) -> UIViewController? {
            controller.presentedViewController ?? controller.children.lazy.compactMap(find).first
        }
        return screen.window.rootViewController.flatMap(find)
    }

    // MARK: Pausing while a channel is joined

    /// The lock screen, Control Center and a pulled headphone plug do not wait
    /// for the app's controls, so a pause of theirs may come during a join.
    func testAPauseDuringAJoinHoldsWhenThePictureArrives() async throws {
        let channel = serveChannels()[0]
        let now = Int64(Date().timeIntervalSince1970 * 1_000)
        let occurrence = LibraryChannelOccurrence(cycle: 0, ordinal: 1)
        let resolved = LibraryChannelResolved(
            source: "local", channelId: "harbor", definitionRevision: 1, generationId: "g", occurrence: occurrence, serverNowMs: now,
            startsAtMs: now - 60_000, endsAtMs: now + 3_600_000, itemId: 501, fileId: 501, positionMs: 60_000,
            capabilities: LibraryChannelCapabilities(joinSchedule: true, watchFromStart: true, seekWhileFollowing: false, record: false))
        serve(resolved, at: "/library-channels/harbor/resolve")
        serve(Decision(fileId: 501, method: "direct_play", playUrl: "/file"), at: "/files/501/decision")
        let controller = LibraryChannelPlayerController()
        let model = fixtureModel()
        await controller.load(model: model)
        var tune: UInt64 = 1 // load() stopped once
        func join(_ during: (LibraryChannelPlayerController) async -> Void) async {
            tune += 1
            serve(LibraryChannelSession(
                playback: HlsStart(sessionId: "s\(tune)", playlistUrl: "/hls/s\(tune)/index.m3u8"),
                libraryChannel: LibraryChannelPlaybackPurpose(channelId: "harbor", generationId: "g", cycle: 0, ordinal: 1, tuneSequence: tune,
                                                              startsAtMs: resolved.startsAtMs, endsAtMs: resolved.endsAtMs)),
                  at: "/library-channels/harbor/sessions")
            let before = controller.player.currentItem
            let joining = Task { await controller.tune(channel) }
            for _ in 0..<10_000 where !controller.busy { await Task.yield() }
            XCTAssertTrue(controller.busy, "The join is under way")
            await during(controller)
            await joining.value
            XCTAssertNil(controller.problem)
            XCTAssertFalse(controller.player.currentItem === before, "The new picture is up")
        }
        await join { _ in }
        XCTAssertFalse(controller.paused, "A join plays")

        await join { await $0.setPaused(true) }
        XCTAssertTrue(controller.paused, "The pause waits for the picture")
        XCTAssertEqual(controller.player.rate, 0)

        await join { _ in }
        XCTAssertFalse(controller.paused, "A pause from before ends with the picture it was on")

        await join { $0.handleAudioSessionEvent(.routeChange(revokesIntent: true)) }
        XCTAssertTrue(controller.paused, "Headphones pulled out")

        await join { await $0.setPaused(true) }
        XCTAssertTrue(controller.paused, "Pressed again while the old picture was still paused")

        await join { await $0.setPaused(true); await $0.setPaused(false) }
        XCTAssertFalse(controller.paused, "The last press counts")

        await join { $0.handleAudioSessionEvent(.interruption(.suspend)) }
        XCTAssertTrue(controller.systemPaused, "A call that came during the join")
        XCTAssertEqual(controller.player.rate, 0, "has the sound until it ends")
        XCTAssertFalse(controller.paused, "and the viewer paused nothing")
        await controller.stop()
    }

    private func chooseFromMore(_ label: String, on screen: Screen) {
        press("channels:channel-more", on: screen)
        var entry: RemoteNavigationCoordinator.Entry?
        wait("More offers \(label)") {
            guard screen.navigation.activeScope == EncoreChannelsState.panelScope else { return false }
            entry = self.controls(screen).values.first { $0.label == label }
            return entry != nil
        }
        entry?.activate()
        wait("More closes") { screen.navigation.activeScope != EncoreChannelsState.panelScope }
    }

    func testAChannelNobodyMayEditIsNotOfferedEditing() throws {
        stopChannel()
        _ = serveChannels()
        serve([Self.channel("harbor", "Harbor Nights")], at: "/library-channels")
        let screen = try showChannels(fixtureModel())
        press("channels:channel-more", on: screen)
        wait("More opens") { self.choices(screen).contains("Refresh channels") }
        XCTAssertFalse(choices(screen).contains("Edit channel"))
        XCTAssertNotNil(choices(screen).firstIndex(of: "Add to favorites"))
    }

    func testAPlayingChannel() throws {
        stopChannel()
        let channels = serveChannels()
        let screen = try showChannels(fixtureModel())
        wait("The channels are listed") { self.controls(screen)["channels:row:harbor"] != nil }
        settle(1)
        watchHarbor(channels[0])
        wait("The page follows the channel") { self.controls(screen)["channels:channel-full"] != nil }
        XCTAssertEqual(controls(screen)["channels:channel-play"]?.label, "Pause")
        for control in ["stop", "mute", "full", "more"] { XCTAssertNotNil(controls(screen)["channels:channel-" + control], control) }
        XCTAssertNil(controls(screen)["channels:channel-captions"], "No tracks, no Captions")
        settle(1.5)
        standInForVideo(screen.window)
        XCTAssertTrue(!isPad || hasAmberButton(screen), "Full screen is the main action")
        try snapshot(screen, "channels-playing")
        turn(screen)
        standInForVideo(screen.window)
        for control in ["play", "stop", "mute", "full"] { XCTAssertNotNil(controls(screen)["channels:channel-" + control], "Turned: " + control) }
        try snapshot(screen, isPad ? "channels-playing-portrait" : "channels-playing-sideways")
        // Full screen is drawn with the window on its side.
        if isPad { turn(screen, back: true) }
        press("channels:channel-full", on: screen)
        wait("Full screen opens") { screen.window.rootViewController?.presentedViewController != nil && self.controls(screen)["channels:player-play"] != nil }
        XCTAssertEqual(controls(screen)["channels:player-play"]?.label, "Pause")
        XCTAssertNil(controls(screen)["channels:player-record"])
        XCTAssertEqual(controls(screen)["channels:player-close"]?.label, "Exit full screen", "The way out is in words")
        for control in ["stop", "mute", "from-start", "guide", "more"] { XCTAssertNotNil(controls(screen)["channels:player-" + control], control) }
        XCTAssertNil(controls(screen)["channels:player-captions"], "No tracks, no Captions")
        standInForVideo(screen.window)
        try snapshot(screen, "channel-playing")
        // The controls hide themselves; open it afresh for More.
        screen.window.rootViewController?.dismiss(animated: false)
        wait("Full screen closes") { self.controls(screen)["channels:channel-full"] != nil }
        press("channels:channel-full", on: screen)
        press("channels:player-more", on: screen)
        wait("Full screen's More opens") { self.choices(screen).contains("Stop watching") }
        XCTAssertTrue(choices(screen).isSuperset(of: ["Edit channel", "Watch from start", "Open The Long Tide", "Remove from favorites", "Report a problem"]))
        XCTAssertFalse(choices(screen).contains { $0 == "Automatic" || $0 == "Off" }, "No subtitle tracks, so no subtitle choices")
        stopChannel()
    }

    private func turn(_ screen: Screen, back: Bool = false) {
        screen.window.frame = isPad ? CGRect(origin: .zero, size: back ? channelsSize! : Self.portrait) : CGRect(x: 0, y: 0, width: 874, height: 402)
        settle(2)
    }

    /// One picture is on the screen, it has room, and it is the player's.
    private func assertPicture(_ screen: Screen, _ what: String) {
        let pictures = videos(screen).compactMap { $0 as? PlayerSurfaceView }
        XCTAssertEqual(pictures.count, 1, what)
        XCTAssertTrue(pictures.first?.playerLayer.player === LibraryChannelPlayerController.shared.player, what)
        XCTAssertGreaterThan(pictures.first?.bounds.width ?? 0, 100, what)
    }

    private func videos(_ screen: Screen) -> [UIView] {
        func visit(_ view: UIView) -> [UIView] { (view.layer.sublayers?.contains { $0 is AVPlayerLayer } == true || view.layer is AVPlayerLayer ? [view] : []) + view.subviews.flatMap(visit) }
        return visit(screen.window)
    }

    /// Harbor Nights on the page, playing.
    private func showPlaying(_ model: AppModel? = nil) throws -> Screen {
        stopChannel()
        let channels = serveChannels()
        let screen = try showChannels(model ?? fixtureModel())
        wait("The channels are listed") { self.controls(screen)["channels:row:harbor"] != nil }
        watchHarbor(channels[0])
        wait("The page follows the channel") { self.controls(screen)["channels:channel-full"] != nil }
        settle(1)
        return screen
    }

    /// Expand and Show picture are one button. The picture shrinks to the
    /// strip and stays the same view; the strip keeps every control.
    func testTheGuideTakesThePicturesRoomAndGivesItBack() throws {
        let screen = try showPlaying()
        let before = try XCTUnwrap(videos(screen).first, "The picture is on the page"), tall = before.bounds.height
        XCTAssertEqual(controls(screen)["channels:guide-size"]?.label, "Expand list")
        chooseFromMore("Channel guide", on: screen)
        wait("The bar is the guide's") { self.controls(screen)["channels:guide-size"]?.label == "Expand guide" }
        settle(1.5)
        try snapshot(screen, "channels-playing-guide")
        press("channels:guide-size", on: screen)
        wait("The way back is named") { self.controls(screen)["channels:guide-size"]?.label == "Show picture" }
        settle(1)
        for control in ["play", "stop", "mute", "full"] { XCTAssertNotNil(controls(screen)["channels:channel-" + control], "The strip keeps " + control) }
        let after = try XCTUnwrap(videos(screen).first)
        XCTAssertTrue(before === after, "The picture is moved, not made again")
        XCTAssertLessThan(after.bounds.height, tall * 0.6)
        XCTAssertTrue(UserDefaults.standard.bool(forKey: "plurx.liveTvGuideExpanded"), "Live TV opens the same way")
        standInForVideo(screen.window)
        try snapshot(screen, "channels-expanded")
        if isPad {
            turn(screen)
            standInForVideo(screen.window)
            try snapshot(screen, "channels-expanded-portrait")
            turn(screen, back: true)
        }
        press("channels:guide-size", on: screen)
        wait("The picture is back") { self.controls(screen)["channels:guide-size"]?.label == "Expand guide" }
        XCTAssertFalse(UserDefaults.standard.bool(forKey: "plurx.liveTvGuideExpanded"))
        XCTAssertNotNil(LibraryChannelPlayerController.shared.watching)
        stopChannel()
    }

    /// A stopped channel leaves a strip that offers it again.
    func testAStoppedChannelIsOfferedAgain() throws {
        let screen = try showPlaying()
        press("channels:row:harbor", on: screen)
        settle(1)
        XCTAssertNil(presented(over: screen), "Only Full screen or the picture opens full screen")
        press("channels:channel-stop", on: screen)
        wait("The channel stops") { LibraryChannelPlayerController.shared.watching == nil }
        wait("It is offered again") { self.controls(screen)["channels:channel-watch"]?.label == "Watch Harbor Nights again" }
        XCTAssertNil(controls(screen)["channels:channel-play"], "No control of a picture that is gone")
        XCTAssertTrue(videos(screen).isEmpty)
        XCTAssertNotNil(controls(screen)["channels:channel-more"])
        settle(1)
        try snapshot(screen, "channels-stopped")
        turn(screen)
        try snapshot(screen, isPad ? "channels-stopped-portrait" : "channels-stopped-sideways")
    }

    /// While a channel is joined its place is kept, what needs its picture
    /// waits, and Stop does not.
    func testTheControlsWaitWhileAChannelIsJoined() throws {
        stopChannel()
        _ = serveChannels()
        EncoreTouchHTTP.silent = ["/resolve"]
        let screen = try showChannels(fixtureModel())
        press("channels:row:northfield", on: screen)
        wait("The join is under way") { LibraryChannelPlayerController.shared.busy }
        wait("Stop is there from the press") { self.controls(screen)["channels:channel-stop"] != nil }
        settle(1)
        XCTAssertNil(controls(screen)["channels:channel-play"], "Pause waits")
        XCTAssertNil(controls(screen)["channels:channel-full"], "So does Full screen")
        try snapshot(screen, "channels-joining")
        press("channels:channel-stop", on: screen)
        wait("Stop ends the join") { !LibraryChannelPlayerController.shared.busy }
        wait("And says which") { self.controls(screen)["channels:channel-watch"]?.label == "Watch Northfield Day again" }
    }

    /// The guide lies over the picture; the way out, Stop and Hide guide are
    /// there with it, and Stop ends full screen too.
    func testTheGuideOverAPictureThatFillsTheScreen() throws {
        let screen = try showPlaying()
        if !isPad { turn(screen) }
        press("channels:channel-full", on: screen)
        press("channels:player-guide", on: screen)
        wait("The guide is up") { self.controls(screen)["channels:player-hide-guide"]?.label == "Hide guide" }
        settle(2)
        XCTAssertNotNil(controls(screen)["channels:player-close"])
        XCTAssertNotNil(controls(screen)["channels:player-stop"])
        XCTAssertNil(controls(screen)["channels:player-play"], "The guide has the controls' place")
        standInForVideo(screen.window)
        try snapshot(screen, "channel-playing-guide")
        press("channels:player-hide-guide", on: screen)
        wait("The controls are back") { self.controls(screen)["channels:player-play"] != nil }
        XCTAssertNotNil(screen.window.rootViewController?.presentedViewController, "Hiding the guide stays in full screen")
        if !isPad {
            screen.window.frame = CGRect(origin: .zero, size: CGSize(width: 440, height: 956))
            screen.window.rootViewController?.presentedViewController?.traitOverrides.verticalSizeClass = .regular
            settle(1)
            standInForVideo(screen.window)
            try snapshot(screen, "channel-playing-upright")
        }
        press("channels:player-guide", on: screen)
        press("channels:player-stop", on: screen)
        wait("The channel stops") { LibraryChannelPlayerController.shared.watching == nil }
        wait("Full screen goes with it") { self.controls(screen)["channels:channel-watch"]?.label == "Watch Harbor Nights again" }
    }

    /// The editor cannot open over a player, so full screen closes first and
    /// the channel plays on.
    func testEditingFromFullScreenLeavesItFirst() throws {
        let screen = try showPlaying()
        press("channels:channel-full", on: screen)
        wait("Full screen opens") { self.controls(screen)["channels:player-more"] != nil }
        settle(1.5)
        press("channels:player-more", on: screen)
        var edit: RemoteNavigationCoordinator.Entry?
        wait("More offers it") { edit = self.controls(screen).values.first { $0.label == "Edit channel" }; return edit != nil }
        settle(1.5)
        let player = screen.window.rootViewController?.presentedViewController
        edit?.activate()
        wait("The editor replaces full screen") { self.presented(over: screen).map { $0 !== player } ?? false }
        XCTAssertNotNil(LibraryChannelPlayerController.shared.watching)
        screen.window.rootViewController?.dismiss(animated: false)
        stopChannel()
    }

    /// A later programme is read in the place of what is on, and there is a
    /// named way back. A phone has no such place and opens a panel.
    func testALaterProgrammeIsReadBesideThePicture() throws {
        stopChannel()
        let channels = serveChannels(), controller = LibraryChannelPlayerController.shared, model = fixtureModel()
        let state = EncoreChannelsState(), navigation = RemoteNavigationCoordinator(), captions = LiveTvCaptions(), pip = PictureInPictureController()
        var loaded = false
        Task { await controller.load(model: model); state.finishedLoading(); loaded = true }
        wait("The channels are read") { loaded }
        usedChannels = true
        watchHarbor(channels[0])
        let later = try XCTUnwrap(EncoreChannelsState.next(channels[0], in: controller.programmes, afterMs: harborEndsMs))
        let page = EncoreChannelsTouchPage(
            state: state, controller: controller, captions: captions, pictureInPicture: pip, fullscreen: .constant(false),
            player: EncoreChannelTouchPlayer(pictureInPicture: pip, captions: captions, muted: false, toggleMute: {}, watchFromStart: { _, _ in },
                                             openTitle: { _ in }, edit: { _ in }),
            embedded: false, switcher: nil, newChannel: {})
        let screen = try show(AnyView(page.remoteScope(navigation.activeScope).encoreEnvironment(true).environmentObject(model).environmentObject(navigation)),
                              model: model, navigation: navigation, size: channelsSize)
        wait("The channel is on the page") { self.controls(screen)["channels:channel-stop"] != nil }
        // Where the guide leaves it; the page decides how it is read.
        state.reading = later
        guard isPad else {
            wait("The panel opens") { self.choices(screen).contains("Play now") }
            XCTAssertNil(state.reading)
            return stopChannel()
        }
        wait("It is read on the page") { self.controls(screen)["channels:later-play"]?.label == "Play now" }
        XCTAssertNotNil(controls(screen)["channels:channel-stop"], "The picture and its controls stay")
        settle(1)
        standInForVideo(screen.window)
        try snapshot(screen, "channels-later")
        press("channels:show-playing", on: screen)
        wait("What is playing is back") { self.controls(screen)["channels:later-play"] == nil }
        XCTAssertNotNil(controller.watching)

        // A channel deleted on the server takes the programme being read with it.
        state.reading = EncoreChannelsState.next(channels[2], in: controller.programmes, afterMs: EncoreChannelsState.nowMs())
        wait("Another channel's programme is read") { self.controls(screen)["channels:later-play"] != nil }
        serve(channels.filter { $0.id != "northfield" }, at: "/library-channels")
        Task { await controller.refresh() }
        wait("What is playing is back by itself") { state.reading == nil && self.controls(screen)["channels:later-play"] == nil }

        // An upright page has no column for it.
        state.reading = later
        wait("Read again") { self.controls(screen)["channels:later-play"] != nil }
        turn(screen)
        XCTAssertNil(state.reading)
        state.reading = later
        wait("A panel opens instead") { navigation.activeScope == EncoreChannelsState.panelScope }
        stopChannel()
    }

    // MARK: What a review found

    /// Full screen > From start > back > Stop, before the channel is joined
    /// again: nothing was watched and nothing is, and full screen still goes.
    func testStoppingAJoinInFullScreenClosesIt() throws {
        let screen = try showPlaying()
        press("channels:channel-full", on: screen)
        wait("Full screen opens") { self.controls(screen)["channels:player-from-start"] != nil }
        settle(1.5)
        let cover = screen.window.rootViewController?.presentedViewController
        EncoreTouchHTTP.silent = ["/resolve"]
        press("channels:player-from-start", on: screen)
        wait("The title's player replaces it", timeout: 60) { self.presented(over: screen).map { $0 !== cover } ?? false }
        wait("The channel is let go") { LibraryChannelPlayerController.shared.watching == nil }
        settle(2)
        screen.window.rootViewController?.dismiss(animated: false)
        wait("Full screen is back, joining", timeout: 60) { self.controls(screen)["channels:player-stop"] != nil }
        XCTAssertTrue(LibraryChannelPlayerController.shared.busy)
        XCTAssertNil(LibraryChannelPlayerController.shared.watching)
        XCTAssertEqual(controls(screen)["channels:player-close"]?.label, "Exit full screen")
        settle(1)
        press("channels:player-stop", on: screen)
        wait("Full screen closes") { self.presented(over: screen) == nil }
        wait("The page says what was stopped") { self.controls(screen)["channels:channel-watch"]?.label == "Watch Harbor Nights again" }
    }

    /// The page can be taken away under full screen: signed out, or the
    /// server's channels switched off. Neither leaves a player behind.
    func testFullScreenGoesWithItsPage() throws {
        for liveTv in [true, false] {
            for signsOut in [false, true] {
                let what = (liveTv ? "in Live TV, " : "own tab, ") + (signsOut ? "signed out" : "switched off")
                stopChannel()
                let channels = serveChannels(), model = fixtureModel(), navigation = RemoteNavigationCoordinator()
                usedChannels = true
                if !liveTv { model.features = ServerFeatures(liveTv: false, recordings: false, sharedLibraries: true, libraryChannels: true) }
                LiveTvBrowseView.testingStart = .channels
                let home = SignedIn(model: model) {
                    HomeView(initialTab: liveTv ? .liveTv : .libraryChannels).environmentObject(model).environmentObject(navigation)
                        .environmentObject(RemotePlaybackAdapter()).environmentObject(RemoteClientModel()).environmentObject(InvitationClientModel())
                }
                let screen = try show(AnyView(home), model: model, navigation: navigation, size: channelsSize)
                wait("Listed: " + what) { self.controls(screen)["channels:row:harbor"] != nil }
                watchHarbor(channels[0])
                press("channels:channel-full", on: screen)
                wait("Full screen opens: " + what) { self.controls(screen)["channels:player-stop"] != nil }
                settle(1.5)
                if signsOut { model.phase = .needLogin } else { model.features.libraryChannels = false }
                wait("Full screen goes: " + what) { self.presented(over: screen) == nil }
                wait("The channel stops: " + what) { LibraryChannelPlayerController.shared.watching == nil }
                leaveChannels()
                screen.window.isHidden = true
            }
        }
    }

    private struct SignedIn<Home: View>: View {
        @ObservedObject var model: AppModel
        @ViewBuilder let home: Home
        var body: some View { if model.phase == .ready { home } else { Color.black } }
    }

    /// Under a phone's picture a button's word is whole or not there.
    func testTheRowsWordsAreWholeOrAllSymbols() throws {
        let widest = ["Resume", "Stop", "Unmute", "Full screen", "More"]
        func fits(_ width: CGFloat, bold: Bool = false) -> Bool {
            EncoreLiveTouchMetrics.stackedWordsFit(widest, in: width - 2 * EncoreMetrics.pageMargin, bold: bold)
        }
        for width in [375, 390, 402, 440] as [CGFloat] { XCTAssertTrue(fits(width), "Upright, \(width)") }
        XCTAssertFalse(fits(293), "Sideways")

        func row(_ words: [String], width: CGFloat) throws -> Data {
            let row = EncoreTouchStackedRow(controls: zip(words, ["play.fill", "stop.fill", "speaker.slash", "arrow.up", "ellipsis"]).map {
                EncoreTouchControl(label: $0, symbol: $1) {}
            }).frame(width: width - 2 * EncoreMetrics.pageMargin)
            let renderer = ImageRenderer(content: row)
            renderer.scale = 2
            let image = try XCTUnwrap(renderer.uiImage)
            XCTAssertEqual(image.size.height, EncoreLiveTouchMetrics.stackedHeight, "The same height with or without words")
            return try XCTUnwrap(image.pngData())
        }
        let others = ["Resume", "Halt", "Unmute", "Full screen", "More"]
        XCTAssertNotEqual(try row(widest, width: 375), try row(others, width: 375), "Upright the words are drawn")
        XCTAssertEqual(try row(widest, width: 293), try row(others, width: 293), "Sideways there is not a word")
    }

    /// The button is short; what is read out and what the remote shows are not.
    func testAPausedChannelsButtonSaysResume() throws {
        let state = EncoreChannelsState(), captions = LiveTvCaptions(), channel = serveChannels()[0]
        let controller = LibraryChannelPlayerController.testingAttached(to: channel)
        controller.handleAudioSessionEvent(.routeChange(revokesIntent: true))
        let player = EncoreChannelTouchPlayer(pictureInPicture: PictureInPictureController(), captions: captions, muted: false, toggleMute: {},
                                              watchFromStart: { _, _ in }, openTitle: { _ in }, edit: { _ in })
        let more = EncoreTouchControl(label: "More", symbol: "ellipsis") {}
        let pause = encoreChannelControls(id: "", remote: "", state: state, controller: controller, captions: captions, player: player, nowMs: 0,
                                          openCaptions: {}, fullScreen: {}, more: more).pause
        XCTAssertEqual(pause.stackedLabel, "Resume")
        XCTAssertEqual(pause.label, "Resume live")
    }

    /// A Max phone on its side is as wide as an iPad but draws no heading, so
    /// no star: More has what the star does.
    func testMoreOffersFavoritesOnlyWhereThereIsNoStar() throws {
        let screen = try showPlaying()
        func offered() -> Bool {
            press("channels:channel-more", on: screen)
            wait("More opens") { self.choices(screen).contains("Refresh channels") }
            let offered = choices(screen).contains("Favorites only")
            screen.window.rootViewController?.dismiss(animated: false)
            wait("More closes") { screen.navigation.activeScope != EncoreChannelsState.panelScope }
            settle(0.5)
            return offered
        }
        XCTAssertEqual(offered(), !isPad, "An iPad's heading has the star")
        screen.window.rootViewController?.traitOverrides.horizontalSizeClass = .regular
        screen.window.frame = CGRect(x: 0, y: 0, width: 956, height: 440)
        settle(2)
        XCTAssertTrue(offered(), "Wide and low")
        try snapshot(screen, "channels-playing-low")
        stopChannel()
    }

    /// Stop has let go before the server answers, so nothing it does later can
    /// touch the channel asked for in the meantime.
    func testAJoinDuringAStopIsNotTheStopsToEnd() async throws {
        let channels = serveChannels(), now = Int64(Date().timeIntervalSince1970 * 1_000)
        serve(LibraryChannelResolved(
            source: "local", channelId: "harbor", definitionRevision: 1, generationId: "g",
            occurrence: LibraryChannelOccurrence(cycle: 0, ordinal: 1), serverNowMs: now, startsAtMs: now - 60_000, endsAtMs: now + 3_600_000,
            itemId: 501, fileId: 501, positionMs: 60_000,
            capabilities: LibraryChannelCapabilities(joinSchedule: true, watchFromStart: true, seekWhileFollowing: false, record: false)),
              at: "/library-channels/harbor/resolve")
        serve(Decision(fileId: 501, method: "direct_play", playUrl: "/file"), at: "/files/501/decision")
        serve(LibraryChannelSession(
            playback: HlsStart(sessionId: "s2", playlistUrl: "/hls/s2/index.m3u8"),
            libraryChannel: LibraryChannelPlaybackPurpose(channelId: "harbor", generationId: "g", cycle: 0, ordinal: 1, tuneSequence: 2,
                                                          startsAtMs: now - 60_000, endsAtMs: now + 3_600_000)), at: "/library-channels/harbor/sessions")
        func until(_ what: String, _ ready: () -> Bool) async {
            for _ in 0..<3_000 where !ready() { try? await Task.sleep(nanoseconds: 10_000_000) }
            XCTAssertTrue(ready(), what)
        }
        let controller = LibraryChannelPlayerController(), state = EncoreChannelsState(), model = fixtureModel()
        await controller.load(model: model) // stops once
        await state.watch(channels[0], controller: controller)
        XCTAssertEqual(controller.watching?.id, "harbor")

        // A second Stop while another channel was on its way over this one.
        EncoreTouchHTTP.silent = ["/hls/s2", "/northfield/resolve"]
        let replaced = Task { await state.watch(channels[2], controller: controller) }
        await until("Another is being joined") { EncoreTouchHTTP.isHeld("/northfield/resolve") }
        let first = Task { await state.stopWatching(controller: controller) }
        await until("The server is told") { EncoreTouchHTTP.isHeld("/hls/s2") }
        XCTAssertNil(controller.watching, "Let go at once")
        XCTAssertEqual(state.stopped?.channelId, "northfield")
        let second = Task { await state.stopWatching(controller: controller) }
        await second.value
        XCTAssertEqual(state.stopped?.channelId, "northfield", "Still what the viewer stopped")

        let again = Task { await state.watch(channels[2], controller: controller) }
        await until("It is being joined again") { controller.busy }
        EncoreTouchHTTP.release("/hls/s2")
        await first.value
        XCTAssertTrue(controller.busy, "The join is still under way")
        XCTAssertEqual(state.joining?.id, "northfield")
        EncoreTouchHTTP.release("/northfield/resolve")
        await again.value
        await replaced.value
        await controller.stop()
    }

    /// A stop that comes while a join gives back the session before it: the
    /// channel being joined does not start after all.
    func testAStopWhileTheLastSessionIsGivenBackStartsNothing() async throws {
        let channels = serveChannels(), now = Int64(Date().timeIntervalSince1970 * 1_000)
        serve(LibraryChannelResolved(
            source: "local", channelId: "harbor", definitionRevision: 1, generationId: "g",
            occurrence: LibraryChannelOccurrence(cycle: 0, ordinal: 1), serverNowMs: now, startsAtMs: now - 60_000, endsAtMs: now + 3_600_000,
            itemId: 501, fileId: 501, positionMs: 60_000,
            capabilities: LibraryChannelCapabilities(joinSchedule: true, watchFromStart: true, seekWhileFollowing: false, record: false)),
              at: "/library-channels/harbor/resolve")
        serve(Decision(fileId: 501, method: "direct_play", playUrl: "/file"), at: "/files/501/decision")
        func answer(_ session: String, join: Int) {
            serve(LibraryChannelSession(
                playback: HlsStart(sessionId: session, playlistUrl: "/hls/\(session)/index.m3u8"),
                libraryChannel: LibraryChannelPlaybackPurpose(channelId: "harbor", generationId: "g", cycle: 0, ordinal: 1, tuneSequence: UInt64(join),
                                                              startsAtMs: now - 60_000, endsAtMs: now + 3_600_000)), at: "/library-channels/harbor/sessions")
        }
        let controller = LibraryChannelPlayerController(), model = fixtureModel()
        defer { withExtendedLifetime(model) {} }
        await controller.load(model: model) // stops once
        answer("first", join: 2)
        await controller.tune(channels[0])
        XCTAssertEqual(controller.watching?.id, "harbor")

        EncoreTouchHTTP.silent = ["/hls/first"]
        answer("second", join: 3)
        let join = Task { await controller.tune(channels[0]) }
        for _ in 0..<3_000 where !EncoreTouchHTTP.isHeld("/hls/first") { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertTrue(EncoreTouchHTTP.isHeld("/hls/first"), "The session before is given back")
        await controller.stop()
        EncoreTouchHTTP.release("/hls/first")
        await join.value
        XCTAssertNil(controller.watching)
        XCTAssertNil(controller.player.currentItem)
        XCTAssertFalse(controller.busy)
    }

    /// A stopped channel that is deleted is not offered again.
    func testADeletedChannelIsNotOfferedAgain() throws {
        let screen = try showPlaying()
        press("channels:channel-stop", on: screen)
        wait("It is offered again") { self.controls(screen)["channels:channel-watch"]?.label == "Watch Harbor Nights again" }
        serve(serveChannels().filter { $0.id != "harbor" }, at: "/library-channels")
        Task { await LibraryChannelPlayerController.shared.refresh() }
        wait("Another is offered") { self.controls(screen)["channels:channel-watch"]?.label == "Watch Northfield Day" }
        XCTAssertNotNil(controls(screen)["channels:channel-more"])
    }

    /// A Max phone turned on its side reads as a wide window, and an iPad's
    /// window can be made narrow. Neither may end the channel.
    func testAPlayingChannelOutlastsItsWidthChanging() throws {
        stopChannel()
        let channels = serveChannels()
        let screen = try showChannels(fixtureModel())
        wait("The channels are listed") { self.controls(screen)["channels:row:harbor"] != nil }
        watchHarbor(channels[0])
        wait("The page follows the channel") { self.controls(screen)["channels:channel-full"] != nil }
        let other: UIUserInterfaceSizeClass = isPad ? .compact : .regular
        for width in [other, isPad ? .regular : .compact] {
            screen.window.rootViewController?.traitOverrides.horizontalSizeClass = width
            settle(1.5)
            XCTAssertNotNil(LibraryChannelPlayerController.shared.watching, "width class \(width.rawValue)")
            assertPicture(screen, "width class \(width.rawValue)")
        }
        press("channels:channel-full", on: screen)
        wait("Full screen opens") { self.controls(screen)["channels:player-play"] != nil }
        screen.window.rootViewController?.traitOverrides.horizontalSizeClass = other
        settle(1.5)
        XCTAssertNotNil(LibraryChannelPlayerController.shared.watching)
        XCTAssertNotNil(screen.window.rootViewController?.presentedViewController, "Full screen stays")
        assertPicture(screen, "full screen")
        stopChannel()
    }

    /// The player rejoining by itself and failing ends where a viewer's own
    /// failed Watch does, in words of Encore's own.
    func testAJoinThePlayerMadeByItselfFailsInThePicturesPlace() throws {
        stopChannel()
        let channels = serveChannels()
        let screen = try showChannels(fixtureModel())
        wait("The channels are listed") { self.controls(screen)["channels:row:harbor"] != nil }
        watchHarbor(channels[0])
        wait("The page follows the channel") { self.controls(screen)["channels:channel-full"] != nil }
        LibraryChannelPlayerController.shared.testingProblem(.joinFailed(channels[0], reason: "Your server is busy with other playback."))
        wait("The failure is on the page") { self.controls(screen)["channels:channel-retry"] != nil }
        // The page shows the failure first; the channel is let go once its stop has run.
        wait("The channel is stopped") { LibraryChannelPlayerController.shared.watching == nil }
    }

    private func watchHarbor(_ channel: LibraryChannel) {
        let now = Int64(Date().timeIntervalSince1970 * 1_000)
        LibraryChannelPlayerController.shared.testingWatch(channel, resolved: LibraryChannelResolved(
            source: "local", channelId: "harbor", definitionRevision: 1, generationId: "g",
            occurrence: LibraryChannelOccurrence(cycle: 0, ordinal: 1), serverNowMs: now,
            startsAtMs: harborEndsMs - 125 * 60_000, endsAtMs: harborEndsMs, itemId: 501, fileId: 501, positionMs: 53 * 60_000,
            capabilities: LibraryChannelCapabilities(joinSchedule: true, watchFromStart: true, seekWhileFollowing: false, record: false)),
            title: "The Long Tide")
    }

    /// A simulator's snapshot has no video in it: the fixture art stands where
    /// the player's layer is.
    private func standInForVideo(_ window: UIWindow) {
        func visit(_ view: UIView) {
            if view.layer is AVPlayerLayer || view.layer.sublayers?.contains(where: { $0 is AVPlayerLayer }) == true {
                view.subviews.forEach { $0.removeFromSuperview() }
                let still = UIImageView(image: MeridianFixtureArtwork.image(path: "meridian-fixture:horizon:backdrop"))
                still.frame = view.bounds
                still.autoresizingMask = [.flexibleWidth, .flexibleHeight]
                still.contentMode = .scaleAspectFill
                still.clipsToBounds = true
                view.addSubview(still)
            }
            view.subviews.forEach(visit)
        }
        visit(window)
        settle(0.5)
    }

    func testAProgrammeThatCannotPlay() throws {
        stopChannel()
        _ = serveChannels(broken: true)
        let screen = try showChannels(fixtureModel())
        press("channels:channel-watch", on: screen)
        wait("The failure is on the page") { self.controls(screen)["channels:channel-retry"] != nil }
        XCTAssertEqual(controls(screen)["channels:channel-open-title"]?.label, "Open The Long Tide")
        XCTAssertNotNil(controls(screen)["channels:channel-more"], "The guide is still within reach")
        settle(1.5)
        XCTAssertTrue(hasAmberButton(screen), "Try again is the main action")
        try snapshot(screen, "states-channels-cannot-play")
    }

    /// A long name ends inside its button; the whole of it is still read out.
    func testALongNameStaysInsideItsButton() throws {
        stopChannel()
        _ = serveChannels(broken: true)
        let long = "The Extraordinarily Long Journey of the Very Last Lighthouse Keeper on the Northern Harbor Wall"
        var file = Self.file(501)
        file.available = false
        serve(ItemDetail(item: Self.film(501, long, 2024, 2160), files: [file]), at: "/items/501")
        let screen = try showChannels(fixtureModel())
        wait("The title is read") { self.controls(screen)["channels:channel-watch"] != nil }
        settle(2)
        press("channels:channel-watch", on: screen)
        for (size, name) in [("Expand list", "long-name"), ("Show picture", "long-name-expanded")] {
            wait("The failure is on the page, " + name) {
                self.controls(screen)["channels:channel-open-title"]?.label == "Open " + long && self.controls(screen)["channels:guide-size"]?.label == size
            }
            settle(1.5)
            for key in ["channels:channel-retry", "channels:channel-open-title"] {
                let frame = try XCTUnwrap(controls(screen)[key]).frame
                XCTAssertGreaterThan(frame.width, 44, key + name)
                XCTAssertGreaterThanOrEqual(frame.minX, 16, key + name)
                XCTAssertLessThanOrEqual(frame.maxX, screen.window.bounds.width - 16, key + name)
                XCTAssertTrue(isClear(leftOf: frame, on: screen), key + name)
            }
            try snapshot(screen, "states-channels-" + name)
            if size == "Expand list" { press("channels:guide-size", on: screen) }
        }
    }

    /// The server stops answering with nothing read. The players are shared, so
    /// an empty list first clears what an earlier page read.
    func testAListThatCannotBeReadOffersToTryAgain() throws {
        stopChannel()
        serve([LibraryChannel](), at: "/library-channels")
        let screen = try showChannels(fixtureModel())
        wait("The page says there are none") { self.controls(screen)["channels:new"]?.label == "Make a channel" }
        EncoreTouchHTTP.routes["/library-channels"] = nil
        var refreshed = false
        Task { await LibraryChannelPlayerController.shared.refresh(); refreshed = true }
        wait("The list is read again") { refreshed }
        wait("The page offers another try") { self.controls(screen)["channels:retry"]?.label == "Try again" }
        settle(1)
        XCTAssertTrue(hasAmberButton(screen), "Try again is the main action")
        try snapshot(screen, "states-channels-cannot-load")
    }

    func testNoChannelsYet() throws {
        stopChannel()
        serve([LibraryChannel](), at: "/library-channels")
        let screen = try showChannels(fixtureModel())
        wait("The page says there are none") { self.controls(screen)["channels:new"]?.label == "Make a channel" }
        settle(1)
        try snapshot(screen, "states-channels-none")
    }

    // MARK: Drawing

    private struct Screen { let model: AppModel; let navigation: RemoteNavigationCoordinator; let window: UIWindow }

    private var isPad: Bool { UIDevice.current.userInterfaceIdiom == .pad }

    /// `size` is a window of its own size, for the other orientation of an iPad.
    private func show(_ tab: HomeTab = .home, model: AppModel, path: [Route] = [], size: CGSize? = nil,
                      text: DynamicTypeSize? = nil) throws -> Screen {
        let navigation = RemoteNavigationCoordinator()
        navigation.paths[tab] = path
        let home = HomeView(initialTab: tab).environmentObject(model)
            .environmentObject(navigation)
            .environmentObject(RemotePlaybackAdapter())
            .environmentObject(RemoteClientModel())
            .environmentObject(InvitationClientModel())
        return try show(text.map { AnyView(home.dynamicTypeSize($0)) } ?? AnyView(home), model: model, navigation: navigation, size: size)
    }

    private func show(_ view: AnyView, model: AppModel, navigation: RemoteNavigationCoordinator? = nil,
                      size: CGSize? = nil) throws -> Screen {
        let controller = UIHostingController(rootView: view)
        controller.overrideUserInterfaceStyle = .dark
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(origin: .zero, size: size ?? scene.coordinateSpace.bounds.size)
        window.windowLevel = .alert + 1
        window.rootViewController = controller
        window.makeKeyAndVisible()
        windows.append(window)
        settle(2)
        return Screen(model: model, navigation: navigation ?? RemoteNavigationCoordinator(), window: window)
    }

    private func settle(_ seconds: TimeInterval) { RunLoop.main.run(until: Date().addingTimeInterval(seconds)) }

    /// Runs until `ready`; a loaded Mac can take many times the usual while.
    private func wait(_ what: String, timeout: TimeInterval = 30, until ready: () -> Bool) {
        let deadline = Date().addingTimeInterval(timeout)
        while !ready(), Date() < deadline { settle(0.1) }
        XCTAssertTrue(ready(), what)
    }

    /// A filled amber button: 24 rows on end with 40 points of amber in each.
    /// Progress lines and tinted words are far thinner.
    private func hasAmberButton(_ screen: Screen) -> Bool {
        guard let (pixels, width, height) = pixels(screen) else { return false }
        var rows = 0
        for y in 0..<height {
            var amber = 0
            for x in 0..<width {
                let at = (y * width + x) * 4
                if pixels[at] > 190, (140...200).contains(pixels[at + 1]), pixels[at + 2] < 125 { amber += 1 }
            }
            rows = amber >= 40 ? rows + 1 : 0
            if rows >= 24 { return true }
        }
        return false
    }

    /// Nothing is drawn just outside a button: a word too long for one runs
    /// over both its ends, and its frame does not say so.
    private func isClear(leftOf frame: CGRect, on screen: Screen) -> Bool {
        guard let (pixels, width, _) = pixels(screen) else { return false }
        var seen: [Int] = []
        for y in Int(frame.midY) - 8...Int(frame.midY) + 8 {
            for x in Int(frame.minX) - 6..<Int(frame.minX) - 2 { seen.append(Int(pixels[(y * width + x) * 4])) }
        }
        return (seen.max() ?? 255) - (seen.min() ?? 0) < 16
    }

    /// The window at one pixel a point.
    private func pixels(_ screen: Screen) -> (pixels: [UInt8], width: Int, height: Int)? {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.preferredRange = .standard
        let window = screen.window
        let image = UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        guard let source = image.cgImage else { return nil }
        let width = source.width, height = source.height
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        CGContext(data: &pixels, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
                  space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)?
            .draw(source, in: CGRect(x: 0, y: 0, width: width, height: height))
        return (pixels, width, height)
    }

    private func snapshot(_ screen: Screen, _ name: String) throws {
        guard let directory = ProcessInfo.processInfo.environment["ENCORE_SNAPSHOT_DIR"], !directory.isEmpty else { return }
        let window = screen.window
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        let url = URL(fileURLWithPath: directory).appendingPathComponent("\(isPad ? "ipad" : "ios")-\(name).png")
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try image.pngData()?.write(to: url)
    }

    private static let landscape = CGSize(width: 1210, height: 834)
    private static let portrait = CGSize(width: 834, height: 1210)

    // MARK: Home

    func testHome() throws {
        let screen = try show(model: fixtureModel(), size: isPad ? Self.landscape : nil)
        try snapshot(screen, "home")
        wait("The featured title can be played") { self.controls(screen)["home-feature:play"] != nil }
        press("home-feature:details", on: screen)
        XCTAssertEqual(screen.navigation.paths[.home], [.item(Self.feature.id)], "Details opens the featured title")
        if isPad {
            try snapshot(try show(model: fixtureModel(), size: Self.portrait), "home-portrait")
            try snapshot(try show(model: fixtureModel(), size: CGSize(width: 390, height: 834)), "home-narrow")
        } else {
            try snapshot(try show(model: fixtureModel(), text: .xxLarge), "home-large-text")
            try snapshot(try show(model: fixtureModel(), size: CGSize(width: 852, height: 393)), "home-landscape")
        }
    }

    // MARK: Library

    private static let library = LibraryCollection(id: "movie", title: "Movies", kind: "movie", libraries: [Library(id: 1, name: "Movies", kind: "movie")])

    private func serveLibrary() {
        let names = ["Afterglow", "Amber Station", "Backwater", "Cartographers", "Cold Harvest", "Driftwood", "Ember Season", "Fold Lines", "Glasshouse",
                     "Harvest Radio", "Ice Road", "Juniper", "Kestrel", "Low Winter Sun", "Marrow", "Ninth Bell", "Open Water", "Paper Lanterns",
                     "Quiet Orbit", "Rookery", "Salt Road", "Tin Stars", "Undertow", "Vespers", "Winterlong", "Yarrow", "Zephyr"]
        let titles = names.enumerated().map { index, name in
            Self.film(200 + index, name, 2026 - index % 8, [2160, 1080, 2160, 720][index % 4], art: ["night", "signal", "horizon"][index % 3])
        }
        serve(Page(items: titles, total: titles.count, offset: 0, limit: 200), at: "/libraries/1/items")
    }

    func testLibrary() throws {
        serveLibrary()
        let model = fixtureModel()
        let screen = try show(.libraries, model: model, path: [.collection(Self.library)], size: isPad ? Self.landscape : nil)
        wait("The first titles are on the page") { Self.titles(self.controls(screen)).contains("Afterglow") }
        settle(1.5)
        try snapshot(screen, "library")
        if isPad {
            try snapshot(try show(.libraries, model: model, path: [.collection(Self.library)], size: Self.portrait), "library-portrait")
        } else {
            try snapshot(try show(.libraries, model: model, path: [.collection(Self.library)], text: .xxLarge), "library-large-text")
        }
    }

    // MARK: Title and show

    private static let show = Item(id: 300, kind: "show", title: "Harbor Lights", year: 2022,
        overview: "A harbor clerk inherits her father's debts, his boat, and the one ledger the whole town wants gone.",
        poster: "meridian-fixture:night:poster", backdrop: "meridian-fixture:night:backdrop", resolution: 2160,
        childCount: 3, rollup: WatchRollup(leaves: 24, watched: 11))

    private static func season(_ number: Int, episodes: Int, watched: Int) -> Item {
        Item(id: 300 + number, kind: "season", title: "Season \(number)", seasonNumber: number, childCount: episodes,
             rollup: WatchRollup(leaves: episodes, watched: watched))
    }

    private static let episodes: [Item] = [
        ("Low Water", 51, "Mara returns to the bay to close her father's office."), ("The Ledger", 49, "A page is missing, and so is the clerk."),
        ("Slack Tide", 53, "The union votes. Nobody likes the count."), ("The Crossing", 52, "Mara is stranded across the bay the night the ledger vanishes."),
        ("Leading Lights", 49, "Two range lamps go dark and a pilot boat steers by memory."), ("Dead Reckoning", 51, "The inquiry opens and nobody agrees on where the ship was."),
        ("Slack Water", 48, "Someone relights the point after dark."), ("Undertow", 55, "Two boats leave. Only one files a plan.")
    ].enumerated().map { index, episode in
        Item(parentId: 302, id: 67 + index, kind: "episode", title: episode.0, year: 2024, overview: episode.2,
             backdrop: "meridian-fixture:\(["signal", "horizon", "night"][index % 3]):backdrop", seasonNumber: 2, episodeNumber: index + 1,
             showTitle: "Harbor Lights", runtimeMs: episode.1 * 60_000,
             watch: index < 3 ? Watch(positionMs: 0, durationMs: episode.1 * 60_000, watched: true)
                 : index == 3 ? Watch(positionMs: 1_680_000, durationMs: 3_120_000, watched: false) : nil)
    }

    private static let pilot = Item(parentId: 301, id: 61, kind: "episode", title: "Harbor", backdrop: "meridian-fixture:night:backdrop",
                                    seasonNumber: 1, episodeNumber: 1, showTitle: "Harbor Lights", runtimeMs: 3_000_000)

    private func serveTitles(seasons: Int = 3) {
        let list = (1...seasons).map { Self.season($0, episodes: [8, 8, 6][($0 - 1) % 3], watched: [8, 3, 0][min($0 - 1, 2)]) }
        serve(ItemDetail(item: Self.show, children: list), at: "/items/300")
        for season in list {
            serve(ItemDetail(item: season, children: season.id == 302 ? Self.episodes : season.id == 301 ? [Self.pilot] : [], ancestors: [Self.show]), at: "/items/\(season.id)")
        }
        var second = Self.file(701, height: 1080, hdr: nil)
        second.available = true
        serve(ItemDetail(item: Self.feature, files: [Self.file(700), second], ancestors: [Self.show, list[min(1, list.count - 1)]]), at: "/items/70")
        serve(ItemAnnotations(watchlist: false, favorite: false), at: "/items/300/annotations")
        serve(ItemAnnotations(watchlist: false, favorite: false), at: "/items/91/annotations")
        var long = Self.file(710)
        long.durationMs = Self.orbit.runtimeMs
        serve(ItemDetail(item: Self.orbit, files: [long]), at: "/items/91")
    }

    private static let orbit = Item(id: 91, kind: "movie", title: "The Quiet Orbit", year: 2026,
        overview: "The last two people on a survey station lose contact with home, then pick up a signal from a moon nobody has landed on. With one shuttle and nine days of air, they have to agree on which way to fly it.",
        poster: "meridian-fixture:signal:poster", backdrop: "meridian-fixture:signal:backdrop", runtimeMs: 7_440_000,
        watch: Watch(positionMs: 3_120_000, durationMs: 7_440_000, watched: false))

    func testTitle() throws {
        serveTitles()
        let film = try show(isPad ? .libraries : .home, model: fixtureModel(), path: [.item(91)])
        wait("A film resumes where it was left") { self.controls(film)["detail:play"]?.label.hasPrefix("Resume") == true }
        XCTAssertNotNil(controls(film)["detail:selection"])
        XCTAssertNotNil(controls(film)["detail:more"])
        film.window.isHidden = true
        if isPad {
            try snapshot(try show(.libraries, model: fixtureModel(), path: [.item(91)], size: Self.landscape), "detail")
            try snapshot(try show(.libraries, model: fixtureModel(), path: [.item(70)], size: Self.portrait), "detail-portrait")
        } else {
            try snapshot(try show(model: fixtureModel(), path: [.item(70)]), "detail")
            try snapshot(try show(model: fixtureModel(), path: [.item(70)], text: .xxLarge), "detail-large-text")
            try snapshot(try show(model: fixtureModel(), path: [.item(91)]), "detail-film")
        }
    }

    func testShow() throws {
        serveTitles()
        let page = try show(isPad ? .libraries : .home, model: fixtureModel(), path: [.item(300)])
        wait("The show opens on the season being watched") { self.controls(page)["detail:children:item:70"] != nil }
        XCTAssertNil(controls(page)["detail:children:item:61"], "One season at a time")
        page.window.isHidden = true
        if isPad {
            try snapshot(try show(.libraries, model: fixtureModel(), path: [.item(300)], size: Self.landscape), "show")
            try snapshot(try show(.libraries, model: fixtureModel(), path: [.item(300)], size: Self.portrait), "show-portrait")
        } else {
            try snapshot(try show(model: fixtureModel(), path: [.item(300)]), "show")
            try snapshot(try show(model: fixtureModel(), path: [.item(302)]), "season")
            try snapshot(try show(model: fixtureModel(), path: [.item(300)], text: .xxLarge), "show-large-text")
        }
    }

    private static func titles(_ controls: [String: RemoteNavigationCoordinator.Entry]) -> Set<String> { Set(controls.values.map(\.label)) }

    private func controls(_ screen: Screen) -> [String: RemoteNavigationCoordinator.Entry] {
        typealias Entries = [String: [String: RemoteNavigationCoordinator.Entry]]
        let entries = Mirror(reflecting: screen.navigation).children.first { $0.label == "entries" }?.value as? Entries
        return entries?[screen.navigation.activeScope] ?? [:]
    }

    /// Runs what the page registered for a control. A test host is never given
    /// native focus, so the companion remote's own path cannot be used here.
    private func press(_ key: String, on screen: Screen) {
        var entry: RemoteNavigationCoordinator.Entry?
        wait("\(key) is on the page") {
            entry = self.controls(screen)[key]
            return entry != nil
        }
        entry?.activate()
    }

    /// The selection line and More open Encore's sheet or popover, and what is
    /// chosen there shows on the page.
    func testAudioAndSubtitlesAreChosenInTheSharedPanel() throws {
        serveTitles()
        let screen = try show(isPad ? .libraries : .home, model: fixtureModel(), path: [.item(isPad ? 91 : 70)], size: isPad ? Self.landscape : nil)
        press("detail:selection", on: screen)
        wait("The panel opens") { screen.window.rootViewController?.presentedViewController != nil }
        settle(1.5)
        try snapshot(screen, "tracks")
        screen.navigation.closeModal()
        wait("The panel closes") { screen.window.rootViewController?.presentedViewController == nil }
        settle(1)
        press("detail:more", on: screen)
        wait("More opens") { screen.window.rootViewController?.presentedViewController != nil }
        settle(1.5)
        try snapshot(screen, "more")
        press("choice:facts", on: screen)
        wait("File details open once More has gone") {
            screen.window.rootViewController?.presentedViewController.map { $0.popoverPresentationController == nil || !$0.isBeingDismissed } == true
                && screen.navigation.activeScope.hasPrefix("item:") && !screen.navigation.hasOwnedModal
        }
        settle(2)
        try snapshot(screen, "facts")
    }

    /// A season's page moves to another season of its show in place.
    func testASeasonPageOpensItsOtherSeasons() throws {
        serveTitles()
        let screen = try show(model: fixtureModel(), path: [.item(302)])
        press("detail:season:301", on: screen)
        wait("Season 1's episode is listed") { self.controls(screen)["detail:children:item:61"] != nil }
        XCTAssertNil(controls(screen)["detail:children:item:70"])
        XCTAssertEqual(screen.navigation.paths[.home], [.item(302)])
    }

    /// Another season that cannot be read says so, and can be asked for again.
    func testASeasonThatCannotBeReadCanBeAskedForAgain() throws {
        serveTitles()
        let screen = try show(model: fixtureModel(), path: [.item(302)])
        wait("Season 2 is listed") { self.controls(screen)["detail:children:item:70"] != nil }
        let answer = EncoreTouchHTTP.routes.removeValue(forKey: "/items/301")
        press("detail:season:301", on: screen)
        wait("The page offers another try") { self.controls(screen)["message:action"] != nil }
        EncoreTouchHTTP.routes["/items/301"] = answer
        press("message:action", on: screen)
        wait("Season 1's episode is listed") { self.controls(screen)["detail:children:item:61"] != nil }
        XCTAssertNil(controls(screen)["message:action"])
    }

    /// Marking the next episode watched moves the show's button to the one
    /// after it, and leaves the season that is open where it is.
    func testMarkingAnEpisodeWatchedMovesTheShowsPlayButton() throws {
        serveTitles()
        for episode in Self.episodes {
            serve(ItemDetail(item: episode, files: [Self.file(episode.id + 1000)], ancestors: [Self.show, Self.season(2, episodes: 8, watched: 3)]),
                  at: "/items/\(episode.id)")
        }
        serve(ItemDetail(item: Self.pilot, files: [Self.file(1061)]), at: "/items/61")
        let screen = try show(isPad ? .libraries : .home, model: fixtureModel(), path: [.item(300)])
        wait("The button names the episode being watched") { self.controls(screen)["detail:play"]?.label.contains("E4") == true }
        var episodes = Self.episodes
        episodes[3].watch = Watch(positionMs: 0, durationMs: 3_120_000, watched: true)
        serve(ItemDetail(item: Self.season(2, episodes: 8, watched: 4), children: episodes, ancestors: [Self.show]), at: "/items/302")
        screen.model.publishTitleChange(episodes[3])
        wait("The button names the next episode") { self.controls(screen)["detail:play"]?.label.contains("E5") == true }
        wait("The season stays open") { self.controls(screen)["detail:children:item:71"] != nil }
    }

    func testAShowOpensOnTheSeasonWithTheNextEpisode() {
        let seasons = [Self.season(0, episodes: 2, watched: 0), Self.season(1, episodes: 8, watched: 8), Self.season(2, episodes: 8, watched: 3), Self.season(3, episodes: 6, watched: 0)]
        let next = PlayContext(itemId: 1, fileId: 1, startMs: 0, durationMs: 1, title: "x", subtitle: "Harbor Lights  ·  S3 E1")
        XCTAssertEqual(EncoreEpisodes.season(in: seasons, next: next), 303)
        XCTAssertEqual(EncoreEpisodes.season(in: seasons, next: nil), 302, "the first that is not finished, never the specials")
        XCTAssertEqual(DetailView.encoreSeriesPlayLabel(next), "Play S3 · E1")
        XCTAssertNil(EncoreEpisodes.season(in: [], next: nil))
    }

    func testWatchedEpisodesFoldOnlyAtTheTopOfAnUnfinishedSeason() {
        XCTAssertEqual(EncoreEpisodes.folded(Self.episodes), 3)
        XCTAssertEqual(EncoreEpisodes.foldedLine(Self.episodes.prefix(3)), "Episodes 1 to 3 watched")
        XCTAssertEqual(EncoreEpisodes.folded(Array(Self.episodes.prefix(3))), 0, "A finished season shows its episodes")
        XCTAssertEqual(EncoreEpisodes.folded(Array(Self.episodes.dropFirst(2))), 0, "One is not worth folding")
        XCTAssertEqual(EncoreEpisodes.watched(Self.episodes), "3 of 8 watched")
    }

    func testThePlayButtonAndTheSelectionLineSayWhatHappens() {
        XCTAssertEqual(DetailView.encorePlayLabel(Self.feature, true, resumeMs: 1_680_000, durationMs: 3_120_000), "Resume · S2 · E4 · 24 min left")
        XCTAssertEqual(DetailView.encorePlayLabel(Self.film(1, "Salt Road", 2026, nil), false, resumeMs: 0, durationMs: 7_200_000), "Play")
        XCTAssertEqual(EncoreSelectionText.line(audio: "English 5.1", subtitles: "Off", version: "4K"), "English 5.1 · Subtitles off · 4K")
        XCTAssertEqual(EncoreSelectionText.line(audio: nil, subtitles: "English", version: nil), "Subtitles English")
    }

    // MARK: Settings

    func testSettings() throws {
        serveSettings()
        if isPad {
            let screen = try show(.settings, model: fixtureModel(), size: Self.landscape)
            try snapshot(screen, "settings-first")
            screen.window.isHidden = true
            UserDefaults.standard.set(TVSettingsCategory.appearance.rawValue, forKey: EncoreTouchSettingsView.categoryKey)
            try snapshot(try show(.settings, model: fixtureModel(), size: Self.landscape), "settings")
            try snapshot(try show(.settings, model: fixtureModel(), size: Self.portrait), "settings-portrait")
        } else {
            try snapshot(try show(model: fixtureModel(), path: [.page(.settings)]), "settings")
            try snapshot(try show(model: fixtureModel(), path: [.page(.settings)], text: .xxLarge), "settings-large-text")
        }
    }

    /// Each category on its own, at the width its page or pane has.
    func testSettingsPanes() throws {
        serveSettings()
        for category in TVSettingsCategory.touchSettings + TVSettingsCategory.touchFacts {
            for text in isPad ? [DynamicTypeSize.large] : [.large, .xxLarge] {
                let model = fixtureModel()
                let page = NavigationStack {
                    EncoreSettingsPreview(category: category).toolbar(.hidden, for: .navigationBar)
                }
                .encoreEnvironment(true)
                .environmentObject(model).environmentObject(RemoteNavigationCoordinator())
                .environmentObject(RemoteClientModel())
                .dynamicTypeSize(text)
                let screen = try show(AnyView(page), model: model, size: isPad ? Self.landscape : nil)
                try snapshot(screen, "settings-\(category.rawValue.lowercased().replacingOccurrences(of: " & ", with: "-").replacingOccurrences(of: " ", with: "-"))\(text == .large ? "" : "-large-text")")
                screen.window.isHidden = true
            }
        }
    }

    /// A category is a page of its own with a way back.
    func testACategoryOpensAsAPage() throws {
        serveSettings()
        guard !isPad else { throw XCTSkip("An iPad shows the category beside the list") }
        let model = fixtureModel()
        let screen = try show(settings(NavigationStack { EncoreTouchSettingsView(opened: .appearance) }, model), model: model)
        try snapshot(screen, "settings-appearance-pushed")
        let stack = try XCTUnwrap(navigationControllers(screen.window.rootViewController).first)
        XCTAssertEqual(stack.viewControllers.count, 2)
        XCTAssertTrue(stack.isNavigationBarHidden)
    }

    /// What was chosen is applied when the panel has closed, not before.
    func testAChoiceAppliesWhenThePanelCloses() throws {
        let model = fixtureModel()
        let row = EncoreSettingChoice(title: "Poster size", help: "How large posters are in libraries and rows", id: "size",
                                      current: model.posterSize, options: PosterSize.allCases.map { ($0, $0.label) },
                                      apply: { model.setPosterSize($0) }, open: true, chosen: PosterSize.large)
        let page = VStack { EncoreSettingsCard { row }.frame(maxWidth: 640).pageMargin().padding(.top, 200); Spacer() }
            .frame(maxWidth: .infinity).background(Palette.bg.ignoresSafeArea())
        let screen = try show(settings(page, model), model: model, size: isPad ? Self.landscape : nil)
        wait("The sizes open") { screen.window.rootViewController?.presentedViewController != nil }
        settle(1.5)
        try snapshot(screen, "settings-choice")
        XCTAssertEqual(model.posterSize, .medium)
        screen.window.rootViewController?.dismiss(animated: false)
        wait("The size applies") { model.posterSize == .large }
    }

    /// A paired remote may move around the app but not change its settings.
    func testSettingsStayOutOfReachOfAPairedRemote() throws {
        serveSettings()
        let screen = isPad ? try show(.settings, model: fixtureModel(), size: Self.landscape)
            : try show(model: fixtureModel(), path: [.page(.settings)])
        XCTAssertEqual(screen.navigation.activeScope, "restricted")
        XCTAssertFalse(allControls(screen).contains { $0.hasPrefix("settings") })
    }

    private func settings(_ page: some View, _ model: AppModel) -> AnyView {
        AnyView(page.encoreEnvironment(true).environmentObject(model).environmentObject(RemoteNavigationCoordinator())
            .environmentObject(RemoteClientModel()))
    }

    private func navigationControllers(_ controller: UIViewController?) -> [UINavigationController] {
        guard let controller else { return [] }
        return ((controller as? UINavigationController).map { [$0] } ?? []) + controller.children.flatMap { navigationControllers($0) }
    }

    private func allControls(_ screen: Screen) -> [String] {
        let entries = Mirror(reflecting: screen.navigation).children.first { $0.label == "entries" }?.value
        return (entries as? [String: [String: RemoteNavigationCoordinator.Entry]])?.values.flatMap(\.keys) ?? []
    }

    func testProfileMenu() throws {
        guard #available(iOS 17.4, *) else { throw XCTSkip("Opening a menu from code needs iOS 17.4") }
        let screen = try show(model: fixtureModel(), size: isPad ? Self.landscape : nil)
        var buttons: [UIButton] = []
        func collect(_ view: UIView) {
            if let button = view as? UIButton, button.showsMenuAsPrimaryAction { buttons.append(button) }
            view.subviews.forEach(collect)
        }
        collect(screen.window)
        let profile = try XCTUnwrap(buttons.max { $0.convert($0.bounds, to: nil).midX < $1.convert($1.bounds, to: nil).midX })
        profile.performPrimaryAction()
        settle(2)
        try snapshot(screen, "profile")
    }

    private func serveSettings() {
        EncoreTouchHTTP.routes["/ai-subtitles/preferences"] = Data(#"{"language":"eng","mode":"off"}"#.utf8)
        EncoreTouchHTTP.routes["/me"] = Data(#"{"id":1,"username":"mara","is_admin":true}"#.utf8)
        EncoreTouchHTTP.routes["/ai-subtitles/settings"] = Data(#"{"version":1,"revision":"1","download_match":true,"translate_text":true,"from_audio":false,"ahead_of_time":false,"who":"everyone","quality":"balanced","readiness":{"summary":{"ready":1,"nodes":2},"nodes":[]}}"#.utf8)
    }

    func testACategorySaysWhatItIsSetTo() {
        XCTAssertEqual(EncoreSettingsSummary.playback(quality: .original, autoplay: true), "Original quality · Next episode on")
        XCTAssertEqual(EncoreSettingsSummary.subtitles(mode: "off", language: "English"), "Off")
        XCTAssertEqual(EncoreSettingsSummary.subtitles(mode: "always", language: "English"), "Always · English")
        XCTAssertEqual(EncoreSettingsSummary.remotes(on: true, paired: 2), "Can be controlled · 2 paired")
        let listed = TVSettingsCategory.touchSettings + TVSettingsCategory.touchFacts
        XCTAssertEqual(Set(listed).union([.sharing]), Set(TVSettingsCategory.allCases), "Shared libraries are under Account")
    }

    /// A page without a navigation bar still goes back from the left edge.
    func testAPageThatHidesItsBarStillSwipesBack() throws {
        serveLibrary()
        let screen = try show(.libraries, model: fixtureModel(), path: [.collection(Self.library)])
        var gesture: UIGestureRecognizer?
        wait("The page takes the swipe") {
            gesture = Self.navigation(under: screen.window.rootViewController, depth: 2)?.interactivePopGestureRecognizer
            return gesture?.delegate is SwipeBack.Controller
        }
        XCTAssertEqual(gesture?.isEnabled, true)
        XCTAssertEqual(gesture.flatMap { $0.delegate?.gestureRecognizerShouldBegin?($0) }, true)
    }

    /// The other layouts keep the system's own gesture on a library.
    func testOnlyEncoreTakesTheSwipeOnALibrary() throws {
        serveLibrary()
        for layout in ViewerLayout.allCases where layout != .encore {
            let model = fixtureModel()
            model.layout = layout
            let screen = try show(.libraries, model: model, path: [.collection(Self.library)])
            var stack: UINavigationController?
            wait("The library is open under \(layout)") {
                stack = Self.navigation(under: screen.window.rootViewController, depth: 2)
                return stack != nil
            }
            settle(1)
            XCTAssertFalse(stack?.interactivePopGestureRecognizer?.delegate is SwipeBack.Controller, "\(layout)")
            screen.window.isHidden = true
        }
    }

    private static func navigation(under controller: UIViewController?, depth: Int) -> UINavigationController? {
        guard let controller else { return nil }
        if let navigation = controller as? UINavigationController, navigation.viewControllers.count >= depth { return navigation }
        return controller.children.lazy.compactMap { navigation(under: $0, depth: depth) }.first
    }

    func testAnItemPageStillSwipesBack() throws {
        serveTitles()
        for layout in ViewerLayout.allCases {
            let model = fixtureModel()
            model.layout = layout
            let screen = try show(model: model, path: [.item(70)])
            var gesture: UIGestureRecognizer?
            wait("pushed under \(layout)") {
                gesture = Self.navigation(under: screen.window.rootViewController, depth: 2)?.interactivePopGestureRecognizer
                return gesture != nil
            }
            wait("\(layout) can go back from the edge") {
                gesture?.isEnabled == true && gesture.flatMap { $0.delegate?.gestureRecognizerShouldBegin?($0) } == true
            }
            screen.window.isHidden = true
        }
    }

    func testALetterGoesToItsTitlesOrTheNextAlong() {
        let groups = LibraryGroups.make([Self.film(1, "9 Days", 2020, nil), Self.film(2, "Backwater", 2020, nil), Self.film(3, "Marrow", 2020, nil)], sort: .title)
        XCTAssertEqual(EncoreLetterScrubber.group(for: "#", in: groups)?.items.first?.id, 1)
        XCTAssertEqual(EncoreLetterScrubber.group(for: "C", in: groups)?.items.first?.id, 3)
        XCTAssertEqual(EncoreLetterScrubber.group(for: "Z", in: groups)?.items.first?.id, 3)
        XCTAssertEqual(EncoreLetterScrubber.letter(at: 0, height: 270), "#")
        XCTAssertEqual(EncoreLetterScrubber.letter(at: 400, height: 270), "Z")
    }

    func testTheLetterTouchedLastCanBeTouchedAgain() {
        var touch = EncoreLetterScrubber.Touch()
        XCTAssertTrue(touch.moves(to: "M"))
        XCTAssertFalse(touch.moves(to: "M"), "Resting on a letter goes there once")
        XCTAssertTrue(touch.moves(to: "N"))
        touch.end()
        XCTAssertTrue(touch.moves(to: "N"))
    }

    func testARowKeepsQualityOnTheArtworkAndProgressInTheLine() {
        XCTAssertEqual(EncoreTouchLandscape.line(Self.feature), "S2 · E4 · 24 min left")
        XCTAssertEqual(EncoreTouchLandscape.line(Item(id: 1, kind: "episode", title: "Ice Road", seasonNumber: 1, episodeNumber: 7, showTitle: "Northfield")),
                       "S1 · E7 · Ice Road")
        let film = Self.films[0]
        XCTAssertEqual(EncoreTitleFacts.caption(film), "2026")
        XCTAssertEqual(EncoreTitleFacts.posterBadge(film), "4K")
    }

    func testAPhoneHasThreeEvenColumnsAtMediumAndFillsItsWidth() {
        let expected: [(PosterSize, Int)] = [(.small, 4), (.medium, 3), (.large, 2), (.extraLarge, 2)]
        for (size, columns) in expected {
            let grid = EncoreGridMetrics(width: 353, wide: false, size: size)
            XCTAssertEqual(grid.columns, columns, size.label)
            XCTAssertEqual(grid.cardWidth * CGFloat(columns) + grid.spacing * CGFloat(columns - 1), 353, accuracy: CGFloat(columns))
        }
        for width: CGFloat in [770, 858, 1130, 1302] {
            for size in PosterSize.allCases {
                let grid = EncoreGridMetrics(width: width, wide: true, size: size)
                XCTAssertEqual(grid.cardWidth * CGFloat(grid.columns) + 20 * CGFloat(grid.columns - 1), width, accuracy: CGFloat(grid.columns))
                XCTAssertEqual(grid.cardWidth, size.posterWidth, accuracy: size.posterWidth * 0.35, "\(size.label) at \(width)")
            }
        }
        XCTAssertEqual(EncoreGridMetrics(width: 1130, wide: true, size: .medium).columns, 7, "As drawn")
    }
}
#endif
