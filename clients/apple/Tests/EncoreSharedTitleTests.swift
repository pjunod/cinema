import SwiftUI
import UIKit
import XCTest
@testable import plurx

/// Another server's catalogue as this one passes it on: a film with others
/// beside it, and a show of three seasons. Remembers what was asked.
private final class SharedTitleHTTP: URLProtocol {
    static let lock = NSLock()
    static var asked: [String] = []
    static var respond: ((URLRequest) throws -> (Int, String, Data))?
    static var session: URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SharedTitleHTTP.self]
        return URLSession(configuration: configuration)
    }
    static var requests: [String] { lock.withLock { asked } }
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        Self.lock.withLock {
            let force = request.url.flatMap { URLComponents(url: $0, resolvingAgainstBaseURL: false) }?.queryItems?.first { $0.name == "force" }?.value
            Self.asked.append("\(request.httpMethod ?? "GET") \(request.url?.path ?? "")" + (force == "original" ? "?force=original" : ""))
        }
        do {
            let (status, type, body) = try Self.respond?(request) ?? (404, "application/json", Data("{}".utf8))
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil,
                                                                  headerFields: ["Content-Type": type])!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body)
            client?.urlProtocolDidFinishLoading(self)
        } catch { client?.urlProtocol(self, didFailWithError: error) }
    }
    override func stopLoading() {}
}

/// A title from another server on Encore's page, drawn by the shipping
/// HomeView. Set ENCORE_SNAPSHOT_DIR (TEST_RUNNER_ENCORE_SNAPSHOT_DIR for
/// xcodebuild) to keep the pictures.
@MainActor
final class EncoreSharedTitleTests: XCTestCase {
    private static let origin = "https://b.test"
    private var playbackPreview: [String: Any]?
    private let films = SharedLibraryRow(
        identity: SharedLibraryIdentity(importId: "11111111-1111-4111-8111-111111111111", serverId: "22222222-2222-4222-8222-222222222222",
                                        catalogueEpoch: "33333333-3333-4333-8333-333333333333", libraryId: "4"),
        name: "Films", sourceName: "Juniper", kind: "movie")
    private let shows = SharedLibraryRow(
        identity: SharedLibraryIdentity(importId: "11111111-1111-4111-8111-111111111111", serverId: "22222222-2222-4222-8222-222222222222",
                                        catalogueEpoch: "33333333-3333-4333-8333-333333333333", libraryId: "5"),
        name: "Shows", sourceName: "Juniper", kind: "show")
    private var windows: [UIWindow] = []
    private var suites: [String] = []
    private let savedTheme = UserDefaults.standard.string(forKey: "plurx.theme")
    private var limitScene: String?
    private var delivery = "available"
    private var watches: [Int: [String: Any]] = [:]
    private var status = 200
    /// While set, an answer waits for it: the page stays busy as long as the test likes.
    private var hold: DispatchSemaphore?
    /// What the server names an episode's series on its own answer; older ones send nothing.
    private var seriesName: String?
    private var pictures: [String: Data] = [:]

    override func setUp() async throws {
        Session.shared.setCredentials(origin: Self.origin, token: "viewer-one")
        UserDefaults.standard.set("marquee", forKey: "plurx.theme")
        delivery = "available"
        status = 200
        seriesName = nil
        watches = [7: ["position_ms": 3_120_000, "duration_ms": 7_440_000, "watched": false, "sequence": 3, "updated_at_ms": 9_000],
                   204: ["position_ms": 1_680_000, "duration_ms": 3_120_000, "watched": false, "sequence": 3, "updated_at_ms": 9_000]]
        for id in 201...203 { watches[id] = ["position_ms": 0, "watched": true, "sequence": 1, "updated_at_ms": 1_000] }
        for id in 101...103 { watches[id] = ["position_ms": 0, "watched": true, "sequence": 1, "updated_at_ms": 1_000] }
        let names = ["night", "tide"] + (0..<8).map { "tone-\($0)" }
        for (index, name) in names.enumerated() { pictures[Self.letters[index]] = Self.picture(name) }
        SharedTitleHTTP.lock.withLock { SharedTitleHTTP.asked = [] }
        hold = nil
        SharedTitleHTTP.respond = { [weak self] request in self?.hold?.wait(); return try self?.answer(request) ?? (404, "application/json", Data("{}".utf8)) }
    }

    override func tearDown() async throws {
        windows.forEach { $0.isHidden = true }
        windows = []
        SharedTitleHTTP.respond = nil
        Session.shared.setCredentials(origin: "", token: nil)
        suites.forEach { UserDefaults.standard.removePersistentDomain(forName: $0) }
        UserDefaults.standard.set(savedTheme, forKey: "plurx.theme")
        UserDefaults.standard.removeObject(forKey: "plurx.encoreSidebar")
    }

    // MARK: The other server

    private static let letters = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"]
    private static let filmTitles = ["The Long Tide", "Night Ferry", "Northfield", "Blue Hour", "Sable", "Wintering", "Far Shore", "Copper Line", "Ember"]
    private static let episodes: [(String, Int, String)] = [
        ("Neap Tide", 50, "Mara takes the night desk and finds a page torn from the log."),
        ("The Pilot's Wife", 48, "A rescue goes well, which is what worries everyone."),
        ("Dead Reckoning", 53, "The union meets twice in one evening, in two different rooms."),
        ("The Crossing", 52, "The ferry strike strands Mara on the wrong side of the bay the night the harbor ledger goes missing. With the last boat tied up, she has until dawn to find out who signed it out, and why the harbor master will not say."),
        ("Slack Water", 49, "Someone has been paying the lighthouse bill for eleven years."),
        ("Ledger Lines", 51, "The book turns up where nobody hid it.")]

    private static func picture(_ name: String) -> Data {
        let size = CGSize(width: 960, height: 540)
        let format = UIGraphicsImageRendererFormat(); format.scale = 1; format.opaque = true
        return UIGraphicsImageRenderer(size: size, format: format).image { renderer in
            func fill(_ red: CGFloat, _ green: CGFloat, _ blue: CGFloat) { UIColor(red: red, green: green, blue: blue, alpha: 1).setFill() }
            let context = renderer.cgContext
            if name == "night" {
                fill(0.13, 0.2, 0.35); context.fill(CGRect(origin: .zero, size: size))
                fill(0.27, 0.32, 0.43); context.fillEllipse(in: CGRect(x: 350, y: 30, width: 260, height: 260))
                fill(0.95, 0.85, 0.62); context.fillEllipse(in: CGRect(x: 410, y: 90, width: 140, height: 140))
                fill(0.06, 0.1, 0.18); context.fill(CGRect(x: 0, y: 330, width: 960, height: 210))
            } else if name == "tide" {
                fill(0.12, 0.31, 0.31); context.fill(CGRect(origin: .zero, size: size))
                fill(0.95, 0.71, 0.48); context.fillEllipse(in: CGRect(x: 575, y: 100, width: 170, height: 170))
                fill(0.07, 0.15, 0.18); context.fill(CGRect(x: 0, y: 185, width: 960, height: 355))
            } else {
                let tones: [(CGFloat, CGFloat, CGFloat)] = [(0.3, 0.18, 0.17), (0.16, 0.26, 0.31), (0.23, 0.24, 0.16), (0.28, 0.16, 0.23),
                                                            (0.18, 0.2, 0.31), (0.22, 0.18, 0.17), (0.14, 0.25, 0.23), (0.23, 0.17, 0.28)]
                let tone = tones[(Int(name.suffix(1)) ?? 0) % tones.count]
                fill(tone.0, tone.1, tone.2); context.fill(CGRect(origin: .zero, size: size))
                fill(tone.0 + 0.06, tone.1 + 0.06, tone.2 + 0.06); context.fillEllipse(in: CGRect(x: 420, y: -120, width: 460, height: 460))
            }
        }.pngData()!
    }

    private func art(_ index: Int) -> String {
        "/api/v1/shared/imports/\(films.identity.importId)/art/" + String(repeating: Self.letters[index % Self.letters.count], count: 272)
    }

    private func reference(_ id: Int, in library: SharedLibraryRow) throws -> Any {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        return try JSONSerialization.jsonObject(with: encoder.encode(library.identity.reference(String(id))))
    }

    /// 7 and on are films; 1 is the show, 2 to 4 its seasons, and x0y the
    /// episodes of season x.
    private func title(_ id: Int, listed: Bool = false) throws -> [String: Any] {
        let film = (7...15).contains(id), library = film ? films : shows
        var row: [String: Any] = ["source": "shared", "reference": try reference(id, in: library), "genres": [film ? "Thriller" : "Drama"]]
        func pictures(_ index: Int, runtime: Int?) {
            row["art"] = [["kind": "poster", "variant": "w300", "url": art(index)], ["kind": "backdrop", "variant": "w780", "url": art(index)]]
            row["poster_url"] = art(index)
            row["backdrop_url"] = art(index)
            row["presentation"] = ["runtime_ms": runtime as Any? ?? NSNull(), "ratings": []]
        }
        if film {
            row["kind"] = "movie"; row["title"] = Self.filmTitles[id - 7]; row["year"] = 2023
            row["overview"] = "A salvage crew finds a trawler adrift with its nets full and nobody aboard. The log stops in the middle of a sentence, and the radio is still warm."
            if listed { row["resolution"] = [10, 13].contains(id) ? 1080 : 2160 }
            if limitScene == "grid", listed {
                row["resolution"] = [2160, 1080, 720][(id - 7) % 3]
                row["dynamic_range"] = "sdr"
            }
            if limitScene == "grid" {
                row["title"] = ["Harbour Lights", "Paper Kites", "Low Tide", "The Long Field", "Ember Street",
                                "Night Ferry", "Still Water", "A Summer Away", "Still Life"][id - 7]
            } else if id == 7, let limitScene {
                row["title"] = ["link_bound": "Northern Line", "original": "The Salt Road",
                                "not_offered": "Glass Orchard"][limitScene] ?? "Harbour Lights"
                row["year"] = ["link_bound": 2025, "original": 2024, "not_offered": 2022][limitScene] ?? 2023
            }
            pictures(id == 7 ? 1 : id - 6, runtime: 7_440_000)
            if limitScene != nil {
                row["presentation"] = ["runtime_ms": 7_080_000, "ratings": []]
            }
        } else if id == 1 {
            row["kind"] = "series"; row["title"] = "Harbor Lights"; row["year"] = 2023
            row["overview"] = "A harbor town, its night desk and the ledger nobody will talk about."
            pictures(0, runtime: nil)
        } else if (2...4).contains(id) {
            row["kind"] = "season"; row["title"] = "Season \(id - 1)"; row["season_number"] = id - 1
            row["parent"] = try reference(1, in: shows)
            pictures(id, runtime: nil)
        } else {
            let season = id / 100, episode = Self.episodes[id % 100 - 1]
            row["kind"] = "episode"; row["title"] = episode.0; row["overview"] = episode.2; row["year"] = 2024
            row["season_number"] = season; row["episode_number"] = id % 100
            row["parent"] = try reference(season + 1, in: shows)
            pictures(id == 204 ? 0 : 1 + id % 100, runtime: episode.1 * 60_000)
        }
        if let watch = watches[id] { row["watch"] = watch }
        return row
    }

    private func file(_ id: String, title: Int, height: Int, hdr: String?, label: String?, audio: Int) throws -> [String: Any] {
        let revision = String(repeating: "a", count: 64), library = title >= 7 && title < 16 ? films : shows
        var file: [String: Any] = [
            "file_id": id, "revision": revision, "size": "18200000000", "container": "mkv", "video_codec": "hevc",
            "reference": ["item": try reference(title, in: library), "file_id": id, "revision": revision, "lifecycle_generation": 3],
            "width": height * 16 / 9, "height": height, "duration_ms": title == 7 ? 7_440_000 : 3_120_000,
            "audio_streams": (0..<audio).map { ["index": $0 + 1, "codec": "eac3", "channels": 6, "language": ["eng", "fre", "ger"][$0], "default": $0 == 0] },
            "subtitle_streams": [["index": 5, "codec": "subrip", "language": "eng", "default": true, "forced": false]]]
        if let hdr { file["hdr"] = hdr }
        if let label { file["hdr_format"] = label }
        if delivery == "available" {
            file["file_base"] = "/api/v1/shared/imports/\(films.identity.importId)/files/" + String(repeating: id == "50" ? "L" : "M", count: 236)
        }
        return file
    }

    private func page(_ ids: [Int]) throws -> Any {
        ["items": try ids.map { try title($0, listed: true) }, "next_cursor": NSNull(), "catalogue_revision": 1, "scope_generation": 1, "catalogue_generation": 1]
    }

    private nonisolated func answer(_ request: URLRequest) throws -> (Int, String, Data) {
        try DispatchQueue.main.sync { try MainActor.assumeIsolated { try self.reply(request) } }
    }

    private func reply(_ request: URLRequest) throws -> (Int, String, Data) {
        let url = request.url!, path = url.path, name = url.lastPathComponent
        func json(_ value: Any, _ status: Int = 200) throws -> (Int, String, Data) { (status, "application/json", try JSONSerialization.data(withJSONObject: value)) }
        if name == "decision", let playbackPreview {
            if limitScene == "not_offered" {
                return try json(["code": "sharing_limits_not_offered", "message": "Over this share’s limits"], 409)
            }
            if limitScene == "full" {
                return try json(["code": "sharing_share_streams_full", "message": "All streams are in use"], 409)
            }
            if limitScene == "unknown" { return try json(["message": "Unknown"], 502) }
            let file = try file("50", title: 7, height: 2160, hdr: "hdr10", label: "HDR10+", audio: 1)
            let base = try XCTUnwrap(file["file_base"] as? String)
            var result = playbackPreview
            result["reference"] = file["reference"]
            result["file_id"] = file["file_id"]
            result["method"] = "transcode"
            result["play_url"] = base + "/stream.mp4"
            result["delivery"] = ["mode": "transcode", "url": base + "/stream.mp4", "sessions_url": base + "/hls/sessions"]
            result["source"] = ["height": 2160, "hdr": "hdr10", "hdr_format": "HDR10"]
            result["delivered_dynamic_range"] = "hdr10"
            // The fixture contains fit facts. These are the catalogue’s
            // additional encode rows, expressed in the normal Decision DTO.
            if limitScene == "limited" || limitScene == "link_bound" {
                result["ladder"] = [["height": 2160, "total_kbps": 25000, "peak_kbps": 31000],
                                    ["height": 1080, "total_kbps": 12000, "peak_kbps": 15000],
                                    ["height": 720, "total_kbps": 4000, "peak_kbps": 4800]]
            }
            if limitScene == "limited" {
                result["source"] = ["height": 2160, "hdr": "dolby_vision", "hdr_format": "Dolby Vision"]
            }
            if limitScene == "original" {
                result["method"] = "remux"
                result["delivery"] = ["mode": "remux", "url": base + "/stream.mp4", "sessions_url": base + "/hls/sessions"]
                result["source"] = ["height": 2160, "hdr": "dolby_vision", "hdr_format": "Dolby Vision"]
                result["delivered_dynamic_range"] = "dolby_vision"
            }
            return try json(result)
        }
        if path.contains("/art/") { return (200, "image/png", pictures[String(name.prefix(1))] ?? Data()) }
        // This server cannot list its shared libraries now: what a test put on the shelves stays.
        if path.hasSuffix("/shared/libraries") { return try json(["message": "No"], 503) }
        guard path.contains("/shared/imports/") else { return (404, "application/json", Data("{}".utf8)) }
        guard status == 200 else { return try json(["message": "No"], status) }
        if path.hasSuffix("/watched"), let id = Int(path.split(separator: "/").dropLast().last ?? "") {
            var watch = watches[id] ?? [:]
            watch.merge(["position_ms": 0, "watched": true, "sequence": 9, "updated_at_ms": 10_000]) { $1 }
            watches[id] = watch
            return try json(["updated": 1, "watch": watch])
        }
        if path.contains("/libraries/") { return try json(page(path.contains("/libraries/4/") ? Array(7...15) : [1])) }
        if name == "children", let parent = Int(path.split(separator: "/").dropLast().last ?? "") {
            return try json(page(parent == 1 ? [2, 3, 4] : (1...(parent == 2 ? 3 : 6)).map { (parent - 1) * 100 + $0 }))
        }
        guard let id = Int(name) else { return (404, "application/json", Data("{}".utf8)) }
        var detail: [String: Any] = ["item": try title(id), "delivery_status": delivery, "lifecycle_generation": 3, "files": []]
        if id == 7 {
            let dv = limitScene.map { ["limited", "original", "not_offered"].contains($0) } ?? false
            detail["files"] = [try file("50", title: 7, height: 2160, hdr: dv ? "dolby_vision" : "hdr10",
                                        label: dv ? "Dolby Vision" : "HDR10+", audio: 1),
                               try file("51", title: 7, height: 1080, hdr: nil, label: nil, audio: 3)]
        } else if id > 100 {
            detail["files"] = [try file("50", title: id, height: 2160, hdr: "dolby_vision", label: "Dolby Vision", audio: 1)]
        }
        if let watch = watches[id] { detail["watch"] = watch }
        if id > 100, let seriesName, var item = detail["item"] as? [String: Any] {
            item["show_title"] = seriesName
            detail["item"] = item
        }
        return try json(detail)
    }

    // MARK: Showing it

    private struct Screen { let model: AppModel; let navigation: RemoteNavigationCoordinator; let window: UIWindow }

    private var isPad: Bool { UIDevice.current.userInterfaceIdiom == .pad }

    /// `sidebar` is the iPad's other way to show its tabs.
    private func show(_ id: Int, in library: SharedLibraryRow, sidebar: Bool = false, layout: ViewerLayout = .encore, quality: PlaybackQuality = .auto) throws -> Screen {
        let suite = "EncoreSharedTitleTests.\(UUID())"
        suites.append(suite)
        let model = AppModel(startServices: false, settings: SettingsStore(defaults: UserDefaults(suiteName: suite)!),
                             makeAPI: { PlurxAPI(origin: $0, testTransport: SharedTitleHTTP.session) })
        model.sharedLibraryClient = { try SharedLibraryClient(testTransport: SharedTitleHTTP.session) }
        model.sharedFileContext = {
            try await PlaybackFileContext.authenticatedDetail(reference: $0, fileId: $1, testTransport: SharedTitleHTTP.session)
        }
        model.sharedDecisionClient = {
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [SharedTitleHTTP.self]
            return try SharedDecisionClient(testConfiguration: config)
        }
        model.theme = .marquee
        model.phase = .ready
        model.homeLoading = false
        model.layout = layout
        model.playbackQuality = quality
        model.features = .all
        model.hasSharedLibraries = true
        model.appearance = .dark
        model.libraries = [Library(id: 1, name: "Movies", kind: "movie")]
        #if os(iOS)
        UserDefaults.standard.set(sidebar, forKey: EncoreShellMetrics.sidebarKey)
        #endif
        let navigation = RemoteNavigationCoordinator()
        navigation.paths[.libraries] = limitScene == "grid"
            ? [.sharedLibrary(library, parent: nil, title: nil)]
            : [.sharedItem(library.identity.reference(String(id)), library)]
        let home = HomeView(initialTab: .libraries).environmentObject(model)
            .environmentObject(navigation)
            .environmentObject(RemotePlaybackAdapter())
            .environmentObject(RemoteClientModel())
            .environmentObject(InvitationClientModel())
        let controller = UIHostingController(rootView: home)
        controller.overrideUserInterfaceStyle = .dark
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        #if os(iOS)
        if isPad { window.frame = CGRect(x: 0, y: 0, width: 1280, height: 800) }
        #endif
        window.windowLevel = .alert + 1
        window.rootViewController = controller
        window.makeKeyAndVisible()
        windows.append(window)
        return Screen(model: model, navigation: navigation, window: window)
    }

    private func settle(_ seconds: Double) async throws { try await Task.sleep(for: .seconds(seconds)) }

    private func wait(_ what: String, until ready: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(30)
        while !ready(), Date() < deadline { try await settle(0.1) }
        XCTAssertTrue(ready(), what)
    }

    private func controls(_ screen: Screen) -> [String: RemoteNavigationCoordinator.Entry] {
        typealias Entries = [String: [String: RemoteNavigationCoordinator.Entry]]
        let entries = Mirror(reflecting: screen.navigation).children.first { $0.label == "entries" }?.value as? Entries
        return entries?[screen.navigation.activeScope] ?? [:]
    }

    /// Runs what the page registered. A test host is never given native focus.
    private func press(_ key: String, on screen: Screen) async throws {
        try await wait("\(key) is on the page") { self.controls(screen)[key] != nil }
        controls(screen)[key]?.activate()
    }

    /// Presses Try again and sees the page ask again, so a press that went
    /// nowhere is not mistaken for a server that is slow to answer.
    private func tryAgain(on screen: Screen) async throws {
        let before = SharedTitleHTTP.requests.count
        try await press("detail:retry", on: screen)
        try await wait("Try again asks the server again") { SharedTitleHTTP.requests.count > before }
    }

    private func snapshot(_ screen: Screen, _ name: String) throws {
        guard let directory = ProcessInfo.processInfo.environment["ENCORE_SNAPSHOT_DIR"], !directory.isEmpty else { return }
        let image = UIGraphicsImageRenderer(bounds: screen.window.bounds).image { _ in
            screen.window.drawHierarchy(in: screen.window.bounds, afterScreenUpdates: true)
        }
        #if os(tvOS)
        let device = "atv"
        #else
        let device = isPad ? "ipad" : "ios"
        #endif
        try image.pngData()?.write(to: URL(fileURLWithPath: directory).appendingPathComponent("\(device)-\(name).png"))
    }

    private func asked(_ part: String) -> Int { SharedTitleHTTP.requests.filter { $0.contains(part) }.count }

    // MARK: The page

    func testAFilmOffersWhatASharedTitleCanDoAndPlaysNothingOnItsOwn() async throws {
        let screen = try show(7, in: films)
        try await wait("The page is read") { self.controls(screen)["shared:related:item:\(self.id(8, in: self.films))"] != nil }
        try await settle(1.5)
        try snapshot(screen, "shared-title-film")
        let keys = Set(controls(screen).keys)
        XCTAssertTrue(keys.isSuperset(of: ["detail:play", "detail:start-over", "detail:watched", "detail:more", "detail:selection"]), "\(keys.sorted())")
        XCTAssertFalse(keys.contains("detail:retry"))
        XCTAssertTrue(keys.isDisjoint(with: ["shared:about", "shared:detail-refresh"]), "the other layouts' page")
        XCTAssertEqual(asked("/decision"), 1, "One preview for the chosen file")
        XCTAssertEqual(asked("/hls/"), 0)
        XCTAssertEqual(asked("/sessions"), 0)
        XCTAssertNil(screen.navigation.consumePlaybackRequest(films.identity.reference("7")))
    }

    #if os(tvOS)
    func testTVVerdictKeepsTheArtworkOutOfItsTextSurface() throws {
        let refusal = SharedPlayVerdict.failure("sharing_limits_not_offered", server: "Dana’s Cinema")
        for mode in [ColorScheme.light, .dark] {
            let card = SharedVerdictCard(verdict: refusal, original: {}, admission: { nil }, prepare: {})
                .frame(width: 1600)
                .environment(\.colorScheme, mode)
            let image = try XCTUnwrap(ImageRenderer(content: card).cgImage)
            // Read the bottom inset away from text, focus rings and corners.
            // Any transparency lets the hero artwork tint the card's text area.
            let sample = try XCTUnwrap(CGContext(data: nil, width: 1, height: 1, bitsPerComponent: 8,
                bytesPerRow: 4, space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
            sample.draw(image, in: CGRect(x: -image.width / 2, y: -6, width: image.width, height: image.height))
            let bytes = try XCTUnwrap(sample.data).assumingMemoryBound(to: UInt8.self)
            XCTAssertEqual(bytes[3], 255, "\(mode) card exposes artwork")
        }
    }
    #endif

    #if DEBUG
    func testSharingLimitProductionPages() async throws {
        guard let path = ProcessInfo.processInfo.environment["SHARED_LIMIT_PROOFS"] else { throw XCTSkip("Simulator screenshots") }
        let raw = try Data(contentsOf: URL(fileURLWithPath: path + "/limits-fixtures.json"))
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: raw) as? [String: Any])
        let answers = try XCTUnwrap(root["decisions"] as? [String: [String: Any]])
        watches[7] = nil
        for (name, sharer) in [("grid", "Maya"), ("original", "Rob"), ("limited", "Maya"), ("manual", "Maya"), ("link_bound", "Tom"),
                               ("not_offered", "Dana"), ("unknown", "Alex"), ("full", "Dana"), ("loading", "Maya")] {
            // Compare the very same decision under Auto and a 1080p request.
            let scene = name == "manual" ? "limited" : name
            limitScene = scene
            playbackPreview = answers[scene] ?? [:]
            if ["limited", "original", "link_bound"].contains(scene) {
                XCTAssertNotNil(answers[scene])
            }
            // The combined 720p browse ceiling must not be attributed to Dana.
            let policy = name == "not_offered"
                ? SharedPlaybackLimits(maxHeight: 720).combined(with: SharedPlaybackLimits(maxHeight: 1080, whenOverLimit: "dont_offer"))
                : SharedPlaybackLimits(maxHeight: 1080, maxBitrateKbps: 20000)
            let row = SharedLibraryRow(identity: films.identity, name: "Movies", sourceName: sharer + "’s Cinema",
                                       kind: films.kind, playbackLimits: policy)
            let before = asked("/decision")
            let pending = DispatchSemaphore(value: 0)
            if name == "loading" {
                SharedTitleHTTP.respond = { [weak self] request in
                    if request.url?.lastPathComponent == "decision" { _ = pending.wait(timeout: .now() + 6) }
                    return try self?.answer(request) ?? (404, "application/json", Data())
                }
            }
            defer { pending.signal() }
            let screen = try show(7, in: row, quality: name == "manual" ? .p1080 : .auto)
            if name != "grid" {
                try await wait("Preview for \(name)") { self.asked("/decision") > before }
            }
            try await settle(0.95)
            let number = name == "grid" ? "5" : name == "link_bound" ? "7" : "4-" + name
            try snapshot(screen, number + "-dark")
            screen.model.appearance = .light
            screen.window.rootViewController?.overrideUserInterfaceStyle = .light
            try await settle(0.45)
            try snapshot(screen, number + "-light")
            screen.window.isHidden = true
            screen.window.rootViewController = nil
            if name == "grid" { XCTAssertEqual(asked("/decision"), before) }
        }
        XCTAssertEqual(asked("/sessions") + asked("/hls/"), 0)
    }
    #endif

    func testSharingLimitPreviewLeavesPlayFirstAndOffersOriginal() async throws {
        playbackPreview = ["fit": ["measured": true, "link_kbps": 38000, "delivered_kbps": 25000,
                                   "original_kbps": 66000, "link_bound": true, "original_fits": false]]
        let screen = try show(7, in: films)
        try await wait("A link-bound version offers Original") {
            self.controls(screen)["shared:original"] != nil
        }
        let entries = controls(screen)
        XCTAssertNotNil(entries["detail:play"])
        let nav = screen.navigation
        XCTAssertTrue(nav.focusControl(scope: nav.activeScope, key: "detail:play"))
        XCTAssertTrue(nav.focusControl(scope: nav.activeScope, key: "shared:original"))
        XCTAssertTrue(nav.focusControl(scope: nav.activeScope, key: "detail:play"))
        XCTAssertEqual(asked("/decision"), 1)
        XCTAssertEqual(asked("/sessions") + asked("/hls/"), 0)
        try await settle(0.4)
        try snapshot(screen, "sharing-limit-title-dark")
        screen.model.appearance = .light
        screen.window.rootViewController?.overrideUserInterfaceStyle = .light
        try await settle(0.45)
        try snapshot(screen, "sharing-limit-title-light")
    }

    func testRemoteOriginalOnlyPreparesUntilExplicitPlay() async throws {
        try await checkOriginalSelect(layout: .encore)
    }

    func testStandardRemoteOriginalOnlyPreparesUntilExplicitPlay() async throws {
        try await checkOriginalSelect(layout: .standard)
    }

    private func checkOriginalSelect(layout: ViewerLayout) async throws {
        playbackPreview = ["fit": ["measured": true, "link_kbps": 38000, "delivered_kbps": 25000,
                                   "original_kbps": 66000, "link_bound": true, "original_fits": false]]
        let screen = try show(7, in: films, layout: layout)
        try await wait("The remote has an Original action") { self.controls(screen)["shared:original"] != nil }
        // Let the page finish its initial Play focus request before simulating
        // the move to Original. A focus change revokes an in-flight preparation.
        try await settle(0.95)
        let nav = screen.navigation
        let scope = nav.activeScope
        // This isolated home host has no sign-in or PIN presentation.
        nav.presentationBlocked = { false }
        XCTAssertTrue(nav.focusControl(scope: scope, key: "shared:original"))
        // SwiftUI applies the request on the next update. A host without
        // native focus needs the same confirmation as a focused button.
        try await settle(0.4)
        if nav.focusedKey != "shared:original" {
            nav.nativeControlFocus(scope: scope, key: "shared:original", focused: true)
        }
        XCTAssertEqual(nav.focusedKey, "shared:original")
        let entry = try XCTUnwrap(controls(screen)["shared:original"])
        XCTAssertNil(entry.admission())
        let before = nav.context
        XCTAssertEqual(nav.dispatch(.select, context: before), .applied)
        // The preplay path immediately locks admission, unlike the physical button.
        XCTAssertEqual(entry.admission(), .staleContext)
        XCTAssertNotEqual(nav.dispatch(.select, context: before), .applied)
        try await wait("Remote preplay opens the shared player") { nav.activeScope.hasPrefix("playback:shared:") }
        try await settle(0.4)
        XCTAssertNotEqual(nav.dispatch(.select, context: before), .applied)
        XCTAssertEqual(asked("force=original"), 1)
        XCTAssertEqual(asked("/decision"), 2)
        XCTAssertEqual(asked("/sessions") + asked("/hls/"), 0)
    }

    func testAnotherLayoutKeepsItsOwnPage() async throws {
        let screen = try show(7, in: films, layout: .standard)
        try await wait("The page is read") { self.controls(screen).keys.contains { $0.hasPrefix("shared:preplay:") } }
        XCTAssertNil(controls(screen)["detail:play"])
    }

    func testMarkWatchedIsWrittenHereAndTheOpenPageFollows() async throws {
        let screen = try show(7, in: films)
        var published: [Item] = []
        let changes = screen.model.titleChanges.sink { published.append($0) }
        defer { changes.cancel() }
        try await press("detail:watched", on: screen)
        try await wait("The page has nothing left to resume") { self.controls(screen)["detail:start-over"] == nil && self.controls(screen)["detail:play"] != nil }
        XCTAssertEqual(asked("POST /api/v1/shared/imports/\(films.identity.importId)/items/7/watched"), 1)
        XCTAssertEqual(published.first?.watch?.watched, true)
        XCTAssertEqual(SharedItems.shared.card(for: films.identity.reference("7"))?.watch?.watched, true)
    }

    /// What the player asks for once its last place is saved.
    func testStoppingShowsTheNewPlaceOnThePageAndItsCards() async throws {
        let screen = try show(7, in: films)
        try await wait("The page is read") { self.controls(screen)["detail:start-over"] != nil }
        let reference = films.identity.reference("7")
        let card = try XCTUnwrap(SharedItems.shared.card(for: reference))
        XCTAssertEqual(card.watch?.positionMs, 3_120_000)
        screen.model.sharedServers = [SharedServer(id: "s", name: "Juniper", shelves: [SharedShelf(row: films, items: [card], total: 1)])]

        #if os(iOS)
        func reads() -> Int { SharedTitleHTTP.requests.filter { $0.hasPrefix("GET ") && $0.hasSuffix("/7") }.count }
        let before = reads()
        #endif
        watches[7] = ["position_ms": 6_000_000, "duration_ms": 7_440_000, "watched": false, "sequence": 4, "updated_at_ms": 20_000]
        await screen.model.sharedPlaybackStopped(reference)
        func shelved() -> Watch? { screen.model.sharedServers.first?.shelves.first?.items.first?.watch }
        XCTAssertEqual(shelved()?.positionMs, 6_000_000)
        XCTAssertEqual(SharedItems.shared.card(for: reference)?.watch?.positionMs, 6_000_000)
        #if os(iOS)
        // The app reads it once for the shelves, then the open page for itself.
        try await wait("The page reads the title again") { reads() >= before + 2 }
        // A wide iPad page has the time left beside its progress bar, not on the button.
        let resume = isPad ? "Resume" : "Resume · 24 min left"
        try await wait("The page says what is left now") { self.controls(screen)["detail:play"]?.label == resume }
        #endif

        watches[7] = ["position_ms": 0, "watched": true, "sequence": 5, "updated_at_ms": 30_000]
        await screen.model.sharedPlaybackStopped(reference)
        XCTAssertEqual(shelved()?.watched, true)
        try await wait("A finished film has nothing to resume") { self.controls(screen)["detail:start-over"] == nil && self.controls(screen)["detail:play"] != nil }
        XCTAssertEqual(controls(screen)["detail:watched"]?.label, "Mark unwatched")
    }

    func testATitleItsServerCannotStartSaysSoAndIsStillMarked() async throws {
        delivery = "unavailable"
        let screen = try show(7, in: films)
        try await wait("The page offers another try") { self.controls(screen)["detail:retry"] != nil && self.controls(screen)["shared:related:item:\(self.id(8, in: self.films))"] != nil }
        try await settle(1.5)
        try snapshot(screen, "shared-title-unavailable")
        let keys = Set(controls(screen).keys)
        XCTAssertTrue(keys.isSuperset(of: ["detail:watched", "detail:more"]))
        XCTAssertTrue(keys.isDisjoint(with: ["detail:play", "detail:start-over", "detail:selection"]), "\(keys.sorted())")
        delivery = "available"
        try await tryAgain(on: screen)
        try await wait("It plays once its server can") { self.controls(screen)["detail:play"] != nil }
    }

    func testAnUnreachableTitleOpenedFromItsCardKeepsTheCardsFacts() async throws {
        let title = try await SharedLibraryClient(testTransport: SharedTitleHTTP.session).page(films.identity).items[0]
        XCTAssertNotNil(SharedItems.shared.item(title, in: films))
        status = 503
        let screen = try show(7, in: films)
        try await wait("The page offers another try") { self.controls(screen)["detail:retry"] != nil }
        try await settle(1)
        try snapshot(screen, "shared-title-offline-card")
        XCTAssertEqual(Set(controls(screen).keys).intersection(["detail:more", "detail:watched", "detail:play"]), ["detail:more"])
        status = 200
        try await tryAgain(on: screen)
        try await wait("It returns by itself") { self.controls(screen)["detail:play"] != nil }
    }

    /// The companion remote keeps the action it was given when the button was
    /// last registered, which may have been while the page was reloading.
    func testTryAgainHeldFromABusyPageStillAsksOnceThePageIsReady() async throws {
        let title = try await SharedLibraryClient(testTransport: SharedTitleHTTP.session).page(films.identity).items[0]
        XCTAssertNotNil(SharedItems.shared.item(title, in: films))
        status = 503
        let screen = try show(7, in: films)
        try await wait("The page offers another try") { self.controls(screen)["detail:retry"] != nil }
        try await settle(1)
        let answer = DispatchSemaphore(value: 0)
        hold = answer
        try await tryAgain(on: screen)
        try await settle(0.5)
        let held = try XCTUnwrap(controls(screen)["detail:retry"], "The button stays while it is busy")
        let asked = SharedTitleHTTP.requests.count
        held.activate()
        try await settle(0.3)
        XCTAssertEqual(SharedTitleHTTP.requests.count, asked, "A busy page asks once")
        hold = nil
        answer.signal()
        try await settle(1)
        held.activate()
        try await wait("The held action asks again") { SharedTitleHTTP.requests.count > asked }
    }

    func testAnUnreachableTitleOpenedColdIsAMessage() async throws {
        Session.shared.setCredentials(origin: Self.origin, token: "viewer-two")
        status = 503
        let screen = try show(7, in: films)
        #if os(tvOS)
        let key = "detail:retry"
        #else
        let key = "message:action"
        #endif
        try await wait("The message has its button") { self.controls(screen)[key] != nil }
        try await settle(0.5)
        try snapshot(screen, "shared-title-offline-cold")
        XCTAssertNil(controls(screen)["detail:more"])
        status = 200
        controls(screen)[key]?.activate()
        try await wait("The page follows") { self.controls(screen)["detail:play"] != nil }
    }

    func testAnEpisodeShowsItsSeason() async throws {
        let screen = try show(204, in: shows, sidebar: true)
        let fifth = { "detail:children:item:\(self.id(205, in: self.shows))" }
        try await wait("The next episode is listed") { self.controls(screen)[fifth()] != nil }
        try await settle(2)
        try snapshot(screen, "shared-title-episode")
        #if os(iOS)
        XCTAssertNil(controls(screen)["detail:children:item:\(id(204, in: shows))"], "it is the page")
        if isPad {
            try await press("detail:season:\(id(2, in: shows))", on: screen)
            try await wait("The first season is shown") { self.controls(screen)["detail:children:item:\(self.id(101, in: self.shows))"] != nil }
        }
        #endif
        XCTAssertEqual(asked("/decision"), 1)
        XCTAssertEqual(asked("/sessions"), 0)
    }

    func testAnEpisodesPageIsHeadedByItsSeriesFromWhicheverAnswerNamesIt() async throws {
        let older = try await detail(204).item
        XCTAssertNil(older.showTitle)
        XCTAssertEqual(EncoreTitleFacts.heading(EncoreSharedTitle.named(older, by: nil)), "The Crossing")

        seriesName = "Harbor Lights"
        let named = try await detail(204).item
        XCTAssertEqual(EncoreTitleFacts.heading(EncoreSharedTitle.named(named, by: nil)), "Harbor Lights")
        let show = try await detail(1).item
        XCTAssertEqual(EncoreSharedTitle.named(older, by: show).showTitle, "Harbor Lights")

        // Marked watched, the card keeps the name.
        let watch = try await SharedLibraryClient(testTransport: SharedTitleHTTP.session)
            .setWatched(shows.identity.reference("204"), watched: true)
        XCTAssertEqual(SharedItems.shared.setting(watch, on: named).showTitle, "Harbor Lights")
        XCTAssertEqual(SharedItems.shared.card(for: shows.identity.reference("204"))?.showTitle, "Harbor Lights")
    }

    func testAShowContinuesWithTheEpisodeInProgress() async throws {
        let screen = try show(1, in: shows)
        try await wait("Play knows its episode") { self.controls(screen)["detail:start-over"] != nil }
        XCTAssertNil(controls(screen)["detail:watched"], "the server marks films and episodes only")
        try await settle(1)
        try snapshot(screen, "shared-title-show")
        XCTAssertEqual(asked("/items/204"), 0, "its file is read when it starts")
    }

    /// The id a title has here, once something has listed it.
    private func id(_ title: Int, in library: SharedLibraryRow) -> Int { SharedItems.shared.card(for: library.identity.reference(String(title)))?.id ?? 0 }

    // MARK: What is said

    private func detail(_ id: Int) async throws -> (item: Item, detail: SharedLibraryDetail) {
        let library = id == 7 ? films : shows
        let detail = try await SharedLibraryClient(testTransport: SharedTitleHTTP.session).detail(library.identity.reference(String(id)))
        return (try XCTUnwrap(SharedItems.shared.item(detail.item, in: library, watch: detail.watch)), detail)
    }

    func testTheSelectionLineNamesOneTrackCountsSeveralAndFollowsAChoice() async throws {
        let (item, detail) = try await detail(7)
        let files = detail.mediaFiles
        func values(_ file: MediaFile, _ chosen: PrePlaySelection = .none) -> [String] { SharedTitleFacts.parts(item, file: file, chosen: chosen).map(\.value) }
        XCTAssertEqual(values(files[0]), ["English 5.1", "Off", "4K HDR10+"])
        XCTAssertEqual(values(files[1]), ["3 audio tracks", "Off", "1080p"])
        XCTAssertEqual(values(files[1], PrePlaySelection(audioIndex: 2, subtitleIndex: 5)), ["French 5.1", "English", "1080p"])
        XCTAssertEqual(SharedTitleFacts.tabs(files[0], files: files).map(\.id), ["subtitles", "version"])
        XCTAssertEqual(SharedTitleFacts.tabs(files[1], files: [files[1]]).map(\.id), ["audio", "subtitles"])
        #if os(iOS)
        XCTAssertEqual(SharedTitleFacts.line(item, file: files[0], files: files, chosen: .none), "English 5.1 · Subtitles off · 4K")
        #endif
    }

    func testNothingChosenAsksForNothingAndAChoiceIsSentWhole() {
        func request(_ audio: Int?, _ subtitle: Int?) -> PrePlaySelection {
            SharedTitleStart(reference: films.identity.reference("7"), selection: PrePlaySelection(audioIndex: audio, subtitleIndex: subtitle)).request
        }
        XCTAssertEqual(request(nil, nil), .none)
        XCTAssertEqual(request(nil, PrePlaySelection.subtitleOff), .none)
        XCTAssertEqual(request(2, nil), PrePlaySelection(audioIndex: 2, subtitleIndex: PrePlaySelection.subtitleOff))
        XCTAssertEqual(request(nil, 5), PrePlaySelection(audioIndex: nil, subtitleIndex: 5))
        XCTAssertEqual(request(2, 5), PrePlaySelection(audioIndex: 2, subtitleIndex: 5))
    }

    func testEveryFailureSaysWhatHappened() {
        func problem(_ status: Int) -> EncoreTitleProblem { EncoreTitleProblem(APIError.http(status), server: "Juniper") }
        XCTAssertEqual(problem(404).title, "This title is no longer shared by Juniper")
        XCTAssertTrue(problem(404).gone)
        XCTAssertEqual(problem(429).title, "Juniper is busy right now")
        XCTAssertEqual(problem(503).title, "Can't reach Juniper")
        XCTAssertEqual(problem(400).title, "Couldn't load this title from Juniper")
        XCTAssertEqual(EncoreTitleProblem(URLError(.notConnectedToInternet), server: "Juniper").title, "Can't reach your server")
        func start(_ position: Int64, watched: Bool = false) -> String? {
            EncoreTitleProblem.cannotStart(server: "Juniper", watch: SharedLibraryWatch(positionMs: position, durationMs: nil, watched: watched, sequence: 1, updatedAtMs: 1)).detail
        }
        XCTAssertEqual(start(3_120_000), "It may be offline or busy. Your place, 52 minutes in, is kept here.")
        XCTAssertEqual(start(3_660_000), "It may be offline or busy. Your place, 1 hour 1 minute in, is kept here.")
        XCTAssertEqual(start(0), "It may be offline or busy.")
        XCTAssertEqual(start(3_120_000, watched: true), "It may be offline or busy.")
    }

    // MARK: Facts kept between reads

    func testATitlesOwnAnswerDoesNotLoseTheListsResolution() async throws {
        let listed = try await SharedLibraryClient(testTransport: SharedTitleHTTP.session).page(films.identity).items[0]
        XCTAssertEqual(SharedItems.shared.item(listed, in: films)?.resolution, 2160)
        let read = try await detail(7).item
        XCTAssertEqual(read.resolution, 2160)
    }
}
