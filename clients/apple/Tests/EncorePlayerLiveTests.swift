import AVFoundation
import SwiftUI
import XCTest
@testable import plurx

/// The rules behind Encore's Live TV and player, apart from their drawing.
@MainActor
final class EncorePlayerLiveTests: XCTestCase {
    private func more(_ change: (inout EncorePlayerMore.State) -> Void = { _ in }) -> [RemoteChoice] {
        var state = EncorePlayerMore.State(hasNext: true, autoplay: true, keepsCopy: true, copyFailed: false, pictureInPicture: nil)
        change(&state)
        return EncorePlayerMore.choices(state) { _ in }
    }

    func testMoreOpensOnWhatHappensAtTheEndOfAnEpisode() {
        XCTAssertEqual(more().filter(\.selected).map(\.id), ["next-play"])
        XCTAssertEqual(more { $0.autoplay = false }.filter(\.selected).map(\.id), ["next-stop"])
        XCTAssertFalse(more { $0.hasNext = false }.contains { $0.id.hasPrefix("next-") }, "A film has nothing after it")
    }

    func testMoreHoldsOnlyWhatTheControlsDoNotName() {
        XCTAssertTrue(more().contains { $0.id == "info" })
        let touch = more { $0.infoOutside = true; $0.quality = "1080p"; $0.returnsToChannel = true }
        XCTAssertFalse(touch.contains { $0.id == "info" })
        XCTAssertEqual(touch.first { $0.id == "quality" }?.value, "1080p")
        XCTAssertTrue(touch.contains { $0.id == "channel" })
        XCTAssertFalse(more().contains { $0.id == "quality" || $0.id == "channel" })
    }

    func testAHeadingIsDrawnOncePerSection() {
        let choices = more()
        let headings = choices.compactMap { RemoteChoice.heading(before: $0, in: choices) }
        XCTAssertEqual(headings, ["When this episode ends", "This playback", "Help"])
        XCTAssertEqual(choices.filter { RemoteChoice.endsSection($0, in: choices) }.count, headings.count)
    }

    func testAnEpisodeLeadsWithItsShow() {
        let episode = EncorePlayerText.heading(title: "The Crossing", subtitle: "Harbor Lights  ·  S2 E4")
        XCTAssertEqual(episode.title, "Harbor Lights")
        XCTAssertEqual(episode.line, "S2 · E4 · The Crossing")
        let film = EncorePlayerText.heading(title: "Night Ferry", subtitle: "2019")
        XCTAssertEqual(film.title, "Night Ferry")
        XCTAssertEqual(film.line, "2019")
        XCTAssertNil(EncorePlayerText.heading(title: "Night Ferry", subtitle: " ").line)
    }

    func testTheTimeLeftIsInWholeMinutes() {
        XCTAssertTrue(EncorePlayerText.remaining(positionMs: 28 * 60_000, durationMs: 52 * 60_000).hasSuffix("24 min left"))
        XCTAssertTrue(EncorePlayerText.remaining(positionMs: 51 * 60_000 + 30_000, durationMs: 52 * 60_000).hasSuffix("under 1 min left"))
    }

    func testRecordingsAndChannelsLeaveForTheViewTheyWereOpenedFrom() {
        XCTAssertNil(EncoreLiveViews.back(from: .list, openedFrom: nil))
        XCTAssertNil(EncoreLiveViews.back(from: .guide, openedFrom: .list))
        XCTAssertEqual(EncoreLiveViews.back(from: .recordings, openedFrom: .guide), .guide)
        XCTAssertEqual(EncoreLiveViews.back(from: .channels, openedFrom: nil), .list)
    }

    #if os(tvOS)
    func testASmallerPictureGivesItsWidthToTheList() {
        let widths = [LiveTvPictureSize.small, .medium, .large].map { EncoreLiveMetrics.pictureWidth($0, contentWidth: 1760) }
        XCTAssertEqual(widths, widths.sorted())
        XCTAssertEqual(widths.last, 940)
    }
    #else
    func testThePictureSitsOverTheGuideAndNeverTakesItsRows() {
        // iPad 11 on its side, upright, iPad mini on its side, and a short window.
        for page in [CGSize(width: 1146, height: 736), CGSize(width: 770, height: 1110),
                     CGSize(width: 1069, height: 640), CGSize(width: 760, height: 420)] {
            let picture = EncoreLiveTouchMetrics.picture(in: page)
            XCTAssertLessThanOrEqual(picture.height, page.height * 0.46)
            XCTAssertLessThanOrEqual(picture.width, EncoreLiveTouchMetrics.beside(page) ? page.width / 2 : page.width)
            XCTAssertEqual(picture.width / picture.height, 16 / 9, accuracy: 0.02)
            XCTAssertGreaterThan(picture.height, EncoreLiveTouchMetrics.strip.height)
        }
        XCTAssertEqual(EncoreLiveTouchMetrics.picture(in: CGSize(width: 1146, height: 736)).width, 573, "Half a wide page")
        XCTAssertEqual(EncoreLiveTouchMetrics.picture(in: CGSize(width: 770, height: 1110)).width, 770, "All of a tall one")
    }

    func testTheGuideBarActsOnADragThatIsPlainlyVertical() {
        XCTAssertTrue(EncoreLiveGuideSize.acts(CGSize(width: 10, height: -80), direction: -1))
        XCTAssertFalse(EncoreLiveGuideSize.acts(CGSize(width: 10, height: 80), direction: -1), "Down never expands")
        XCTAssertTrue(EncoreLiveGuideSize.acts(CGSize(width: 0, height: 80), direction: 1))
        XCTAssertFalse(EncoreLiveGuideSize.acts(CGSize(width: 120, height: 80), direction: 1), "A sideways drag is not one")
        XCTAssertFalse(EncoreLiveGuideSize.acts(CGSize(width: 0, height: 20), direction: 1), "Nor is a slip")
    }

    func testAPictureOnAPhonesSideLeavesItsControlsInSight() {
        for page in [CGSize(width: 750, height: 235), CGSize(width: 830, height: 262), CGSize(width: 667, height: 210)] {
            let width = EncoreLiveTouchMetrics.sidewaysPicture(in: page)
            XCTAssertLessThanOrEqual(width * 9 / 16 + 12 + 56, page.height + 1, "\(page)")
            XCTAssertLessThanOrEqual(width, page.width * 0.44)
        }
        XCTAssertTrue(EncoreLiveTouchMetrics.low(CGSize(width: 932, height: 350)), "A large phone on its side")
        XCTAssertFalse(EncoreLiveTouchMetrics.low(CGSize(width: 1133, height: 660)), "An iPad mini")
    }

    func testTheStoppedStripClaimsAFreeTunerOnlyOnceItIs() {
        let channel = LiveTvChannel(id: "a", guideNumber: "4", guideName: "Harbor One", favorite: false, drm: false,
                                    support: "supported", hd: true, videoCodec: nil, audioCodec: nil)
        func line(_ release: LiveTvRelease) -> String {
            EncoreLiveLast.line(.init(channel: channel, stoppedAt: 0), release: release, hint: "Pick any channel.")
        }
        XCTAssertFalse(line(.pending).contains("tuner"))
        XCTAssertTrue(line(.confirmed).contains("The tuner is free."))
        XCTAssertTrue(line(.unconfirmed).contains("may still be in use"))
        XCTAssertEqual(EncoreLiveLast.line(.init(channel: channel), release: .confirmed, hint: "Pick any channel."), "Pick any channel.", "It was not stopped")
        XCTAssertEqual(EncoreLiveLast.line(nil, release: .none, hint: "Pick any channel."), "Pick any channel.")
        XCTAssertTrue(EncoreLiveLast.line(.init(channel: channel), release: .unconfirmed, hint: "").contains("may still be in use"), "Nobody pressed Stop, and it still says so")
    }

    func testAStationWithoutALogoIsItsInitials() {
        XCTAssertEqual(EncoreLiveInitials.text("Harbor One"), "HO")
        XCTAssertEqual(EncoreLiveInitials.text("KQED"), "KQ")
        XCTAssertEqual(EncoreLiveInitials.text(""), "")
    }
    #endif
}

private final class SharedPlayerHTTP: URLProtocol {
    static var answer = Data()
    /// Set by a test that plays: each route gets its own status and body.
    static var respond: ((URLRequest) throws -> (Int, Data))?
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        do {
            let (status, body) = try Self.respond?(request) ?? (200, Self.answer)
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: [:])!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body); client?.urlProtocolDidFinishLoading(self)
        } catch { client?.urlProtocol(self, didFailWithError: error) }
    }
    override func stopLoading() {}
}

/// The player's clock in a test's hand: it looks once for each half second
/// let past.
@MainActor
private final class Looks {
    private(set) var waited: [Duration] = []
    private(set) var shown: [EncoreSharedPhase] = []
    private(set) var tryAgain: () -> Void = {}
    private var parked: CheckedContinuation<Void, Never>?
    private var over = false
    var probe: EncoreSharedProbe {
        // The player outlives its test a little: once this has gone, its looks end.
        EncoreSharedProbe(wait: { [weak self] in
                              guard let self else { throw CancellationError() }
                              try await self.wait($0)
                          },
                          shown: { [weak self] in self?.shown.append($0); self?.tryAgain = $1 })
    }
    private func wait(_ duration: Duration) async throws {
        if !over { await withCheckedContinuation { parked = $0; waited.append(duration) } }
        if over { throw CancellationError() }
        try Task.checkCancellation()
    }
    func pass(_ count: Int) async throws {
        for _ in 0..<count {
            try await parkedAgain()
            let next = parked; parked = nil
            next?.resume()
            try await parkedAgain()
        }
    }
    private func parkedAgain() async throws {
        for _ in 0..<5_000 where parked == nil { try await Task.sleep(for: .milliseconds(1)) }
        try XCTUnwrap(parked != nil ? true : nil, "the player stopped looking")
    }
    func release() { over = true; parked?.resume(); parked = nil }
}

/// A server that has taken the request and sends nothing.
private final class SilentLoader: NSObject, AVAssetResourceLoaderDelegate {
    private var held: [AVAssetResourceLoadingRequest] = []
    func resourceLoader(_ loader: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest) -> Bool {
        held.append(request); return true
    }
}

/// Encore's player on a title from another server: what it says and offers,
/// and that a press is never lost while the other server is busy.
@MainActor
final class EncoreSharedPlayerTests: XCTestCase {
    private let reference = SharedPlaybackReference(importId: "11111111-1111-4111-8111-111111111111", serverId: "22222222-2222-4222-8222-222222222222",
                                                    catalogueEpoch: "33333333-3333-4333-8333-333333333333", libraryId: "7", itemId: "12")
    private var fileBase: String { "/api/v1/shared/imports/\(reference.importId)/files/" + String(repeating: "L", count: 236) }
    private let silence = SilentLoader()
    private var looks: Looks?
    private var windows: [UIWindow] = []
    private var files: [URL] = []
    private var suites: [String] = []
    override func setUp() async throws { Session.shared.setCredentials(origin: "https://b.test", token: "shared-player-bearer") }
    override func tearDown() async throws {
        windows.forEach { $0.isHidden = true; $0.rootViewController = nil }
        windows = []
        looks?.release(); looks = nil
        files.forEach { try? FileManager.default.removeItem(at: $0) }
        suites.forEach { UserDefaults.standard.removePersistentDomain(forName: $0) }
        SharedPlayerHTTP.respond = nil
        Session.shared.setCredentials(origin: "", token: nil)
    }

    private func plan(method: String = "remux", quality: PlaybackQuality = .auto, audio: Int? = nil, subtitle: Int? = nil,
                      resumeMs: Int64 = 0, revision: String = "a", asked: SharedPlaybackAsk? = nil) async throws -> SharedPlaybackPlan {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let binding: [String: Any] = ["item": try JSONSerialization.jsonObject(with: encoder.encode(reference)), "file_id": "5",
                                      "revision": String(repeating: revision, count: 64), "lifecycle_generation": 3]
        SharedPlayerHTTP.answer = try JSONSerialization.data(withJSONObject: ["lifecycle_generation": 3, "files": [
            ["file_id": "5", "revision": String(repeating: revision, count: 64), "file_base": fileBase, "reference": binding]]])
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SharedPlayerHTTP.self]
        let context = try await PlaybackFileContext.authenticatedDetail(reference: reference, fileId: "5", testTransport: URLSession(configuration: configuration))
        let decision = try SharedDecision.decode(decisionJSON(method: method, revision: revision))
        let subject = SharedPlaybackSubject(context: context, title: "The Long Tide", resumeMs: resumeMs, watchSequence: 0, asked: asked)
        return try SharedPlaybackPlan.make(subject: subject, decision: decision, caps: Caps.snapshot(displayPeak: .auto).document,
                                           quality: quality, audioIndex: audio, subtitleIndex: subtitle)
    }

    private func decisionJSON(method: String, revision: String = "a") throws -> Data {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let binding: [String: Any] = ["item": try JSONSerialization.jsonObject(with: encoder.encode(reference)), "file_id": "5",
                                      "revision": String(repeating: revision, count: 64), "lifecycle_generation": 3]
        let direct = method == "direct_play"
        return try JSONSerialization.data(withJSONObject: [
            "file_id": "5", "reference": binding, "method": method, "play_url": fileBase + (direct ? "/direct" : "/hls/sessions"),
            "delivery": direct ? ["mode": "direct", "url": fileBase + "/direct"] : ["mode": method, "sessions_url": fileBase + "/hls/sessions"],
            "source": ["container": "mkv", "hdr": "hdr10", "video_codec": "hevc", "width": 3840, "height": 2160],
            "audio": direct ? [["index": 1, "codec": "eac3", "channels": 6, "language": "eng", "default": true]]
                : [["index": 1, "codec": "eac3", "channels": 6, "language": "eng", "default": true],
                   ["index": 2, "codec": "aac", "channels": 2, "language": "fre", "title": "Commentary", "default": false]],
            "subtitles": [["index": 3, "codec": "subrip", "language": "eng", "default": false, "forced": false, "text": true, "native": true],
                          ["index": 4, "codec": "subrip", "language": "eng", "title": "English SDH", "default": false, "forced": false, "text": true, "native": true],
                          ["index": 5, "codec": "hdmv_pgs_subtitle", "language": "fre", "default": false, "forced": false, "text": false, "native": false]],
            "delivered_dynamic_range": "hdr10"] as [String: Any])
    }

    private func made(_ id: String) -> SharedCaptionAsset {
        SharedCaptionAsset(assetId: id, profileId: "p", modelId: "m", modelSha256: "s", contentRevision: "r", audioIndex: 1,
                           spokenLanguage: "en", outputLanguage: "en", task: .transcribe, durationMs: 1)
    }

    private func phase(ended: Bool = false, retrying: Bool = false, failed: Bool = false, waits: Bool = false, planned: Bool = true,
                       started: Bool = true, attached: Bool = true, lost: Bool = false) -> EncoreSharedPhase {
        .resolve(ended: ended, retrying: retrying, failed: failed, waitsForPlay: waits, planned: planned, started: started, attached: attached, lost: lost)
    }

    func testTheKeptPlaceIsNotReadFromAPlayerThatHoldsNothing() {
        XCTAssertTrue(EncoreSharedStall.clockIsThePlace(starved: false, retrying: false, attached: true))
        XCTAssertFalse(EncoreSharedStall.clockIsThePlace(starved: true, retrying: false, attached: true))
        XCTAssertFalse(EncoreSharedStall.clockIsThePlace(starved: false, retrying: true, attached: true), "Try again is stopping the last start")
        XCTAssertFalse(EncoreSharedStall.clockIsThePlace(starved: false, retrying: false, attached: false), "and it failed")
    }

    func testAServerThatGoesQuietIsToldFromOneThatIsSending() {
        XCTAssertFalse(EncoreSharedStall.starved(at: 100, loaded: [90...400]))
        XCTAssertFalse(EncoreSharedStall.starved(at: 400.5, loaded: [90...400]), "the edge is still on screen")
        XCTAssertTrue(EncoreSharedStall.starved(at: 4_041, loaded: [3_704...3_704]), "the clock runs on over a still picture")
        XCTAssertFalse(EncoreSharedStall.starved(at: 0, loaded: []), "nothing is known yet")
        XCTAssertEqual(phase(), .playing)
        XCTAssertEqual(phase(started: false, attached: false), .starting)
        XCTAssertEqual(phase(ended: true), .over)
    }

    #if os(tvOS)
    /// The shade hangs behind controls that stay in the safe area, as both
    /// players place it. The iPhone and iPad players draw no such shade.
    func testTheShadeUnderTheControlsReachesTheScreenEdge() throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = scene.coordinateSpace.bounds
        window.windowLevel = .alert + 1
        window.rootViewController = UIHostingController(rootView: ZStack {
            Color.white.ignoresSafeArea()
            Color.clear.frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(alignment: .bottom) { PlayerControlsScrim() }
        }.environment(\.encoreLayout, true))
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        RunLoop.main.run(until: Date().addingTimeInterval(1))
        XCTAssertGreaterThan(window.safeAreaInsets.bottom, 0, "without a margin there is no band to find")

        let format = UIGraphicsImageRendererFormat(); format.scale = 1
        let picture = try XCTUnwrap(UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }.cgImage)
        let width = picture.width, height = picture.height
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        let context = try XCTUnwrap(CGContext(data: &bytes, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
                                              space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.draw(picture, in: CGRect(x: 0, y: 0, width: width, height: height))
        func brightness(_ x: Int, _ y: Int) -> Int { Int(bytes[(y * width + x) * 4]) }
        XCTAssertGreaterThan(brightness(width / 2, 100), 250, "the picture above the shade is untouched")
        for x in [0, width / 2, width - 1] {
            XCTAssertLessThan(brightness(x, height - 1), 60, "a bright band is left under the controls at column \(x)")
        }
    }
    #endif

    func testEveryWayPlaybackCanBeHasAScreen() {
        XCTAssertEqual(phase(), .playing)
        XCTAssertEqual(phase(started: false, attached: false), .starting)
        XCTAssertEqual(phase(waits: true, planned: false, started: false, attached: false), .ready)
        XCTAssertEqual(phase(failed: true), .failed)
        XCTAssertEqual(phase(failed: true, started: false, attached: false), .failed, "a start that never came")
        XCTAssertEqual(phase(retrying: true, failed: true), .starting, "Try again says it is trying")
        XCTAssertEqual(phase(attached: false), .over, "a natural end releases the session just before it says so")
        XCTAssertEqual(phase(attached: false, lost: true), .failed, "a session taken away is never a black picture")
        XCTAssertEqual(phase(ended: true, failed: true, attached: false), .over)
    }

    func testTheWaitAndTheDropOutNameTheServerAndKeepThePlace() async throws {
        let encoded = try await plan(method: "transcode", quality: .p1080)
        XCTAssertEqual(EncoreSharedWords.starting(encoded, server: "Juniper"), "Juniper is getting the 1080p version ready")
        let original = try await plan()
        XCTAssertEqual(EncoreSharedWords.starting(original, server: "Juniper"), "Juniper is getting the 4K version ready")
        let direct = try await plan(method: "direct_play")
        XCTAssertEqual(EncoreSharedWords.starting(direct, server: "Juniper"), "Waiting for Juniper to send the picture")
        let lost = EncoreSharedWords.failure(server: "Juniper", started: true, stillFailing: false, positionMs: 1_684_000)
        XCTAssertEqual(lost.title, "Juniper stopped responding.")
        XCTAssertEqual(lost.detail, "Your place is saved at 28:04. You can carry on when it is back.")
        XCTAssertFalse(EncoreSharedWords.failure(server: "Juniper", started: false, stillFailing: false, positionMs: 0).detail.contains("0:00"))
    }

    func testThePillsAndTheMethodAreThoseOfAnOwnTitle() async throws {
        let direct = try await plan(method: "direct_play")
        XCTAssertEqual(EncoreSharedWords.method(direct).label, "Direct Play")
        XCTAssertEqual(EncoreSharedWords.pills(direct, displayHDR: true).first, "4K")
        XCTAssertEqual(EncoreSharedWords.pills(direct, displayHDR: true).count, 3, "resolution, range and sound")
        let copied = try await plan()
        XCTAssertEqual(EncoreSharedWords.method(copied).label, "Direct Stream")
        let encoded = try await plan(method: "transcode")
        XCTAssertEqual(EncoreSharedWords.method(encoded).label, "Transcode")
    }

    func testSubtitlesMadeFromTheSoundtrackAreOfferedOnlyWhenTheOtherServerHasSome() async throws {
        let plan = try await plan()
        let own = EncoreSharedChoices.subtitles(plan, made: .init(), server: "Juniper") { _ in }
        XCTAssertEqual(own.map(\.id), ["off", "3", "4"], "a picture subtitle cannot be drawn here, as before")
        XCTAssertEqual(Set(own.compactMap(\.section)), ["In this title"])
        XCTAssertEqual(own.filter(\.selected).map(\.id), ["off"])
        XCTAssertEqual(own[1].label, "English")
        XCTAssertNil(own[1].value)
        XCTAssertEqual(own[2].label, "English")
        XCTAssertEqual(own[2].value, "With sound cues")

        let both = EncoreSharedChoices.subtitles(plan, made: .init(assets: [made("x")]), server: "Juniper") { _ in }
        XCTAssertEqual(both.last?.section, "Made from the soundtrack")
        XCTAssertEqual(both.last?.value, "On Juniper")
        XCTAssertFalse(both.contains { $0.staysOpen }, "no timing until one is showing")

        let showing = EncoreSharedChoices.subtitles(plan, made: .init(assets: [made("x")], selected: made("x"), hasMore: true, offsetMs: -250), server: "Juniper") { _ in }
        XCTAssertEqual(showing.filter(\.selected).map(\.id), ["made-x"])
        XCTAssertEqual(showing.filter(\.staysOpen).map(\.id), ["made-more", "made-earlier", "made-later"])
        XCTAssertEqual(showing.last?.value, "0.25 s earlier")
    }

    func testMoreLeavesOutWhatAnotherServersTitleDoesNotHave() {
        let state = EncorePlayerMore.State(hasNext: false, autoplay: true, keepsCopy: nil, copyFailed: false, pictureInPicture: nil, infoOutside: true)
        XCTAssertEqual(EncorePlayerMore.choices(state) { _ in }.map(\.id), ["report"])
    }

    func testNothingTheViewerReadsIsMachineWords() async throws {
        let encoded = try await plan(method: "transcode", quality: .p1080)
        XCTAssertEqual(EncoreSharedWords.status("Shared HLS · 1080p · hevc_nvenc · running · 42 s ahead", plan: encoded, server: "Juniper"),
                       "Playing 1080p from Juniper · about 42 seconds ready")
        XCTAssertEqual(EncoreSharedWords.status(nil, plan: encoded, server: "Juniper"), "Playing from Juniper")
        let direct = try await plan(method: "direct_play")
        XCTAssertEqual(EncoreSharedWords.status(nil, plan: direct, server: "Juniper"), "Playing the original file from Juniper")
        let notices = ["The Shared server did not accept this control. Try again.", "This change is not available for this Shared title.",
                       "This Shared change could not start: The network", "Captions were not selected because subtitle removal did not attach."]
        for notice in notices {
            let said = try XCTUnwrap(EncoreSharedWords.notice(notice, server: "Juniper"))
            XCTAssertNil(said.range(of: "Shared|Source|stream|attach", options: .regularExpression), said)
        }
        XCTAssertNil(EncoreSharedWords.notice(nil, server: "Juniper"))
    }

    func testAnEpisodeFromAnotherServerLeadsWithItsShow() {
        var heading = EncoreSharedHeading(title: "The Crossing", season: 2, episode: 4, isEpisode: true, server: "Juniper")
        XCTAssertEqual(heading.heading, "The Crossing")
        XCTAssertEqual(heading.line(durationMs: 0), "S2 · E4")
        heading.showTitle = "Harbor Lights"
        XCTAssertEqual(heading.heading, "Harbor Lights")
        XCTAssertEqual(heading.line(durationMs: 3_000_000), "S2 · E4 · The Crossing")
        let film = EncoreSharedHeading(title: "The Long Tide", year: 2023, server: "Juniper")
        XCTAssertEqual(film.line(durationMs: 7_440_000), "2023 · 2 hr 4 min")
        XCTAssertEqual(film.line(durationMs: 0), "2023")
    }

    func testAboutReadsASharedTitleAsItReadsAnOwnOne() {
        var episode = EncoreSharedHeading(title: "The Crossing", showTitle: "Harbor Lights", season: 2, episode: 4, isEpisode: true,
                                          server: "Juniper", overview: "  The ferry is late.  ", airDate: "2024-03-04")
        let words = episode.about(durationMs: 3_120_000)
        XCTAssertEqual(words.title, "The Crossing")
        XCTAssertEqual(words.facts, "Harbor Lights · S2 · E4 · Mar 4, 2024 · 52 min")
        XCTAssertEqual(words.synopsis, "The ferry is late.")
        episode.showTitle = nil
        XCTAssertEqual(episode.about(durationMs: 0).facts, "S2 · E4 · Mar 4, 2024")
        let film = EncoreSharedHeading(title: "The Long Tide", year: 2023, server: "Juniper")
        XCTAssertEqual(film.about(durationMs: 7_440_000), .init(title: "The Long Tide", facts: "2023 · 2 hr 4 min", synopsis: EncorePlayerAbout.missing))
        XCTAssertNil(EncoreSharedHeading(title: "Untitled", server: "Juniper").about(durationMs: 0).facts)
        // The same film as an own title reads the same.
        XCTAssertEqual(film.about(durationMs: 7_440_000),
                       EncorePlayerAbout.text(title: "The Long Tide", subtitle: nil, airDate: nil, year: 2023, durationMs: 7_440_000, overview: nil))
    }

    func testTryAgainKeepsThePlaceAndTheChoicesInTheSameFileOnly() async throws {
        let playing = try await plan(method: "transcode", quality: .p720, audio: 2, subtitle: 4)
        let kept = SharedPlaybackContinuation(after: playing, positionMs: 1_684_000)
        XCTAssertEqual(kept.positionMs, 1_684_000)
        XCTAssertEqual(kept.ask, SharedPlaybackAsk(selection: PrePlaySelection(audioIndex: 2, subtitleIndex: 4), quality: .p720))
        XCTAssertTrue(kept.applies(to: playing.subject.context))
        let replaced = try await plan(revision: "b")
        XCTAssertFalse(kept.applies(to: replaced.subject.context), "track numbers of another file mean nothing")
    }

    /// Start over, a version and tracks chosen on the title page, and nothing
    /// chosen at all: each is asked for again exactly as it was.
    func testARetriedStartSendsTheSameSelectionAndPositionAsTheFirst() async throws {
        let choices: [(PrePlaySelection, PlaybackQuality)] = [
            (.none, .auto), (PrePlaySelection(audioIndex: 2, subtitleIndex: 4), .p720),
            (PrePlaySelection(audioIndex: nil, subtitleIndex: PrePlaySelection.subtitleOff), .auto),
            // Drawn into the picture: the plan does not list it as a track.
            (PrePlaySelection(audioIndex: 2, subtitleIndex: 5), .auto),
        ]
        for method in ["direct_play", "transcode"] {
            for (selection, quality) in choices where method == "transcode" || selection.isEmpty {
                for place: Int64 in [0, 3_130_000] {
                    let asked = SharedPlaybackAsk(selection: selection, quality: quality)
                    let first = try await plan(method: method, quality: quality, audio: selection.audioIndex, subtitle: selection.subtitleIndex,
                                               resumeMs: place, asked: asked)
                    let retry = SharedPlaybackContinuation(retrying: first)
                    XCTAssertEqual(retry.ask, asked, "the same decision is asked for")
                    XCTAssertEqual(retry.fileId, first.subject.context.sourceFileId, "the same version")
                    XCTAssertEqual(Int64(retry.positionMs), place, "Start over stays at the start")
                    let second = try await plan(method: method, quality: retry.ask.quality, audio: retry.ask.selection.audioIndex,
                                                subtitle: retry.ask.selection.subtitleIndex, resumeMs: Int64(retry.positionMs), asked: retry.ask)
                    XCTAssertEqual(try started(second), try started(first), "the same start is sent")
                }
            }
        }
    }

    /// What a Start sends, without the two ids that are new every time.
    private func started(_ plan: SharedPlaybackPlan) throws -> NSDictionary {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let body = try JSONSerialization.jsonObject(with: encoder.encode(plan.request)) as? NSDictionary
        let same = NSMutableDictionary(dictionary: try XCTUnwrap(body))
        same.removeObjects(forKeys: ["request_id", "playback_id"])
        XCTAssertGreaterThan(same.count, 1)
        return same
    }

    // MARK: Recovery owns failure presentation

    /// Where the playing session begins in the film: the place it keeps.
    private let placeMs = 1_684_000

    private struct Playing {
        let looks: Looks
        let controller: SharedPlayerController
        let player: AVPlayer
        let plan: SharedPlaybackPlan
        let model: AppModel
        let picture: AVPlayerItem
        let again: () -> [SharedPlaybackPlan]
    }

    /// The shipping player, attached to a session of audio 2, subtitle 4 and
    /// 720p, with a real picture running.
    private func playing(reconnecting: Bool = false, observeItem: Bool = false) async throws -> Playing {
        let plan = try await plan(method: "transcode", quality: .p720, audio: 2, subtitle: 4, resumeMs: Int64(placeMs),
                                  asked: SharedPlaybackAsk(selection: PrePlaySelection(audioIndex: 2, subtitleIndex: 4), quality: .p720))
        let session = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        let start = try JSONSerialization.data(withJSONObject: [
            "session_id": session, "playlist_url": "/api/v1/hls/\(session)/master.m3u8", "vod": false,
            "start_seconds": Double(placeMs) / 1000, "media_origin_ms": placeMs, "duration_ms": 7_440_000,
            "control": ["protocol": "plurx-playback-control-v1", "url": "/api/v1/hls/\(session)/control",
                        "generation": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", "control_epoch": 4, "next_exchange_ms": 5_000, "lease_timeout_ms": 300_000]])
        SharedPlayerHTTP.respond = { _ in (200, start) }
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SharedPlayerHTTP.self]
        let client = try SharedDecisionClient(testConfiguration: configuration)
        let started = try await client.start(context: plan.subject.context, request: plan.request)
        SharedPlayerHTTP.respond = { request in
            if reconnecting, request.url?.path.hasSuffix("/control") == true {
                return (503, Data(#"{"code":"sharing_source_reconnecting","retry_after_ms":1000}"#.utf8))
            }
            return (404, Data())
        }

        let picture = AVPlayerItem(url: try await movie())
        let controller = SharedPlayerController(testConfiguration: configuration)
        try controller.seedCaptionPlaybackForTesting(plan: plan, playback: started, client: client, item: picture, observeItem: observeItem)

        let suite = "EncoreSharedPlayerTests.\(UUID())"
        suites.append(suite)
        let model = AppModel(startServices: false, settings: SettingsStore(defaults: UserDefaults(suiteName: suite)!))
        model.layout = .encore
        let looks = Looks()
        self.looks = looks
        var again: [SharedPlaybackPlan] = []
        let view = SharedPlayerSessionView(plan: plan, serverName: reconnecting ? "Maya's Cinema" : "Juniper", controller: controller) { again.append($0) }
            .environment(\.encoreSharedProbe, looks.probe)
            .environmentObject(model)
            .environmentObject(RemoteNavigationCoordinator())
            .environmentObject(RemotePlaybackAdapter())
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.windowLevel = .alert + 1
        window.rootViewController = UIHostingController(rootView: view)
        window.makeKeyAndVisible()
        windows.append(window)
        try await looks.pass(1)
        await controller.control(.play)
        try await until("the picture runs") { controller.player.timeControlStatus == .playing }
        try await until("the player shows it") { looks.shown.last == .playing }
        return Playing(looks: looks, controller: controller, player: controller.player, plan: plan, model: model, picture: picture, again: { again })
    }

    func testSharedStallAndFailedFragmentRetryAfterTransientStart() async throws {
        let current = try await playing(observeItem: true)
        let controller = current.controller
        let decision = try decisionJSON(method: "transcode")
        var starts = 0
        SharedPlayerHTTP.respond = { request in
            let path = request.url?.path ?? ""
            if path.hasSuffix("/decision") { return (200, decision) }
            if path.hasSuffix("/hls/sessions") {
                starts += 1
                return (503, Data(#"{"code":"sharing_source_reconnecting","retry_after_ms":250}"#.utf8))
            }
            return (404, Data())
        }
        // Drive the real adapter at the same two-second sampling cadence
        // as the watchdog. Only film time and the supply gap are synthetic.
        let now = ProcessInfo.processInfo.systemUptime
        for second in stride(from: 0, through: 15, by: 2) {
            controller.observeSupply(position: placeMs + 6_000,
                status: second == 0 ? .playing : .waitingToPlayAtSpecifiedRate, now: now + Double(second))
        }
        try await until("the first reopen got a transient Start") { starts == 1 && !controller.busy }
        XCTAssertNil(controller.failure)
        XCTAssertTrue(controller.reconnecting)
        XCTAssertTrue(current.player.currentItem === current.picture)
        guard controller.failure == nil else { return }
        try await Task.sleep(for: .milliseconds(350))
        NotificationCenter.default.post(name: .AVPlayerItemFailedToPlayToEndTime, object: current.picture,
            userInfo: [AVPlayerItemFailedToPlayToEndTimeErrorKey: URLError(.networkConnectionLost)])
        try await until("the incumbent can ask again after the link fault") { starts == 2 && !controller.busy }
        XCTAssertNil(controller.failure)
        XCTAssertTrue(current.player.currentItem === current.picture)
        await controller.stop()
    }

    func testSharedSeekAndPauseDoNotWaitForSourceRecovery() async throws {
        let playing = try await playing(reconnecting: true)
        try await until("the link is down") { playing.controller.reconnecting }
        await playing.controller.control(.pause)
        XCTAssertEqual(playing.player.rate, 0)
        await playing.controller.control(.seek(targetMs: placeMs + 10_000))
        try await until("native seek lands during a 503") { abs(playing.player.currentTime().seconds - 10) < 1 }
        await playing.controller.control(.play)
        try await until("play resumes before the link returns") { playing.player.rate > 0 }
        XCTAssertTrue(playing.controller.reconnecting)
        await playing.controller.stop()
    }

    func testSharedReconnectKeepsThePictureAndShowsBannerInBothAppearances() async throws {
        let playing = try await playing(reconnecting: true)
        try await until("the Receiver asked for a retry") { playing.controller.reconnecting }
        let window = try XCTUnwrap(windows.last)
        for layout in [ViewerLayout.encore, .standard] {
            playing.model.layout = layout
            for style in [UIUserInterfaceStyle.dark, .light] {
                window.overrideUserInterfaceStyle = style
                if layout == .encore {
                    try await playing.looks.pass(2)
                    try await noCard(playing, "temporary loss keeps the current picture")
                } else {
                    try await Task.sleep(for: .milliseconds(350))
                }
                XCTAssertTrue(playing.controller.reconnecting)
                XCTAssertTrue(playing.player.currentItem === playing.picture)
                XCTAssertEqual(playing.player.timeControlStatus, .playing)
                let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                    window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
                }
                let shot = XCTAttachment(image: image)
                let name = layout == .encore ? "encore" : "classic"
                shot.name = "06-\(name)-" + (style == .dark ? "dark" : "light")
                shot.lifetime = .keepAlways
                add(shot)
            }
        }
        await playing.controller.stop()
    }

    /// Two minutes of a plain small picture.
    private func movie() async throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("shared-player-\(UUID()).mp4")
        files.append(url)
        let writer = try AVAssetWriter(outputURL: url, fileType: .mp4)
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: 64, AVVideoHeightKey: 64])
        let frames = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA, kCVPixelBufferWidthKey as String: 64, kCVPixelBufferHeightKey as String: 64])
        writer.add(input)
        XCTAssertTrue(writer.startWriting())
        writer.startSession(atSourceTime: .zero)
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, 64, 64, kCVPixelFormatType_32BGRA, nil, &buffer)
        let frame = try XCTUnwrap(buffer)
        // A reproducible dark picture for both appearances. Never capture
        // uninitialised buffer contents in a screenshot.
        CVPixelBufferLockBaseAddress(frame, [])
        let base = try XCTUnwrap(CVPixelBufferGetBaseAddress(frame))
        for y in 0..<64 {
            let row = base.advanced(by: y * CVPixelBufferGetBytesPerRow(frame)).assumingMemoryBound(to: UInt8.self)
            for x in 0..<64 {
                row[4 * x] = UInt8(49 - y / 2)
                row[4 * x + 1] = UInt8(34 - y / 3)
                row[4 * x + 2] = UInt8(26 - y / 4)
                row[4 * x + 3] = 255
            }
        }
        CVPixelBufferUnlockBaseAddress(frame, [])
        for second in 0..<120 {
            try await until("the movie takes a frame") { input.isReadyForMoreMediaData }
            XCTAssertTrue(frames.append(frame, withPresentationTime: CMTime(value: CMTimeValue(second), timescale: 1)))
        }
        input.markAsFinished()
        writer.endSession(atSourceTime: CMTime(value: 120, timescale: 1))
        await writer.finishWriting()
        XCTAssertEqual(writer.status, .completed)
        return url
    }

    /// The server stops sending: the player is left waiting for it.
    private func goQuiet(_ playing: Playing, at watched: CMTime? = nil) async throws {
        let asset = AVURLAsset(url: URL(string: "silent://server/picture.mp4")!)
        asset.resourceLoader.setDelegate(silence, queue: DispatchQueue(label: "silent-server"))
        let item = AVPlayerItem(asset: asset)
        // The clock stays where the picture stopped, as it does in a stream.
        if let watched { item.seek(to: watched, completionHandler: nil) }
        playing.player.replaceCurrentItem(with: item)
        playing.player.play()
        try await until("the player waits") { playing.player.timeControlStatus == .waitingToPlayAtSpecifiedRate }
    }

    private func until(_ what: String, _ ready: () -> Bool) async throws {
        for _ in 0..<1_000 where !ready() { try await Task.sleep(for: .milliseconds(10)) }
        try XCTUnwrap(ready() ? true : nil, what)
    }

    /// Time for a state the looks have reached to be drawn.
    private func noCard(_ playing: Playing, _ why: String) async throws {
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(playing.looks.shown.last, .playing, why)
        XCTAssertFalse(playing.looks.shown.contains(.failed), why)
    }

    private func card(_ playing: Playing) async throws {
        try await until("the card appears") { playing.looks.shown.last == .failed }
    }

    func testThirtySecondsWithoutAPictureCannotEndPlaybackIndependentlyOfRecovery() async throws {
        let playing = try await playing()
        try await goQuiet(playing)
        let before = playing.looks.waited.count
        try await playing.looks.pass(59)
        try await noCard(playing, "29 and a half seconds is not half a minute")
        try await playing.looks.pass(1)
        try await noCard(playing, "the controller still owns the recovery budget")
        XCTAssertEqual(playing.looks.waited.dropFirst(before).reduce(.zero, +), .seconds(30))
    }

    func testNoCardWhileTheViewerHasPaused() async throws {
        let playing = try await playing()
        try await goQuiet(playing)
        try await playing.looks.pass(59)
        playing.player.pause()
        try await playing.looks.pass(120)
        try await noCard(playing, "a paused title is not waiting")
        playing.player.play()
        try await until("the player waits again") { playing.player.timeControlStatus == .waitingToPlayAtSpecifiedRate }
        try await playing.looks.pass(59)
        try await noCard(playing, "the half minute starts over")
        try await playing.looks.pass(1)
        try await noCard(playing, "a view clock cannot exhaust recovery")
    }

    func testNoCardWhileThePictureRunsOrAfterItReturnsInTime() async throws {
        let playing = try await playing()
        try await playing.looks.pass(120)
        try await noCard(playing, "the picture is running")
        try await goQuiet(playing)
        try await playing.looks.pass(59)
        playing.player.replaceCurrentItem(with: playing.picture)
        playing.player.play()
        try await until("the picture is back") { playing.player.timeControlStatus == .playing }
        try await playing.looks.pass(120)
        try await noCard(playing, "it came back in time")
        try await goQuiet(playing)
        try await playing.looks.pass(59)
        try await noCard(playing, "the earlier wait is not counted")
        try await playing.looks.pass(1)
        try await noCard(playing, "a view clock cannot exhaust recovery")
    }

    /// The other server, answering again: each decision it is asked for is
    /// counted, and refused while [refuses] says so.
    private final class Answers { var decisions = 0; var refuses = false }
    private func answerAgain(_ playing: Playing) throws -> Answers {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let item = try JSONSerialization.jsonObject(with: encoder.encode(reference))
        let detail = try JSONSerialization.data(withJSONObject: [
            "item": ["source": "shared", "reference": item, "kind": "movie", "title": "The Long Tide", "genres": [String]()] as [String: Any],
            "delivery_status": "available", "lifecycle_generation": 3,
            "files": [["file_id": "5", "revision": String(repeating: "a", count: 64), "size": "1", "file_base": fileBase,
                       "reference": ["item": item, "file_id": "5", "revision": String(repeating: "a", count: 64), "lifecycle_generation": 3] as [String: Any],
                       "audio_streams": [], "subtitle_streams": []] as [String: Any]]])
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SharedPlayerHTTP.self]
        let transport = URLSession(configuration: configuration)
        playing.model.sharedLibraryClient = { try SharedLibraryClient(testTransport: transport) }
        playing.model.sharedDecisionClient = { try SharedDecisionClient(testConfiguration: configuration) }
        playing.model.sharedFileContext = { _, file in
            XCTAssertEqual(file, "5", "the same version")
            return playing.plan.subject.context
        }
        let answers = Answers()
        let decision = try decisionJSON(method: "transcode")
        SharedPlayerHTTP.respond = { request in
            let path = request.url?.path ?? ""
            if path.hasSuffix("/decision") { answers.decisions += 1; return answers.refuses ? (503, Data()) : (200, decision) }
            if path.hasSuffix("/items/12") { return (200, detail) }
            return (204, Data())
        }
        return answers
    }

    func testTryAgainAfterADropInTheMiddleStartsOnceAtTheSavedPlaceWithTheSameChoices() async throws {
        let playing = try await playing()
        let answers = try answerAgain(playing)

        try await goQuiet(playing)
        try await playing.looks.pass(60)
        playing.controller.recoveryExhausted()
        try await card(playing)
        let shown = playing.looks.shown.count
        playing.looks.tryAgain()
        playing.looks.tryAgain()
        try await until("a fresh start is handed on") { !playing.again().isEmpty }
        try await Task.sleep(for: .milliseconds(300))

        XCTAssertEqual(playing.looks.shown.dropFirst(shown).first, .starting, "the card goes")
        XCTAssertEqual(playing.again().count, 1)
        XCTAssertEqual(answers.decisions, 1)
        let fresh = try XCTUnwrap(playing.again().first)
        XCTAssertEqual(fresh.subject.resumeMs, Int64(placeMs))
        XCTAssertEqual(fresh.request.start, Double(placeMs) / 1000)
        XCTAssertEqual(fresh.subject.context.sourceFileId, "5")
        XCTAssertEqual(fresh.rawAudioIndex, 2)
        XCTAssertEqual(fresh.rawSubtitleIndex, 4)
        XCTAssertEqual(fresh.rawQuality, .p720)
        XCTAssertEqual(fresh.subject.asked, playing.plan.subject.asked)
    }

    /// The first Try again stops the old session, which leaves the player's
    /// clock at nothing. The second still asks for where the viewer was.
    func testASecondTryAgainKeepsThePlaceAndTheChoicesOfTheFirst() async throws {
        let playing = try await playing()
        let watched = 60_000
        try await goQuiet(playing, at: CMTime(value: CMTimeValue(watched), timescale: 1000))
        XCTAssertEqual(playing.player.currentTime().seconds, 60, accuracy: 1)
        try await playing.looks.pass(60)
        playing.controller.recoveryExhausted()
        try await card(playing)

        let answers = try answerAgain(playing)
        answers.refuses = true
        playing.looks.tryAgain()
        try await until("the first is refused") { answers.decisions > 0 && playing.looks.shown.last == .failed }
        XCTAssertTrue(playing.again().isEmpty)
        try await playing.looks.pass(4)
        try await card(playing)

        answers.refuses = false
        playing.looks.tryAgain()
        try await until("a fresh start is handed on") { !playing.again().isEmpty }
        let fresh = try XCTUnwrap(playing.again().first)
        XCTAssertEqual(Double(fresh.subject.resumeMs), Double(placeMs + watched), accuracy: 5_000, "where the viewer was, not where the session began")
        XCTAssertEqual(fresh.rawAudioIndex, 2)
        XCTAssertEqual(fresh.rawSubtitleIndex, 4)
        XCTAssertEqual(fresh.rawQuality, .p720)
    }

    func testAPressMadeWhileThePlayerIsBusyIsDoneWhenItIsNot() async {
        let intents = EncoreSharedIntents()
        var open: CheckedContinuation<Void, Never>?
        var busy = true
        var done: [SharedControlIntent] = []
        intents.ready = { if busy { await withCheckedContinuation { open = $0 } } }
        intents.control = { done.append($0) }
        intents.seek(to: 10_000)
        intents.seek(to: 20_000)
        intents.play(false)
        intents.seek(to: 30_000)
        XCTAssertEqual(intents.seekTarget, 30_000, "shown at once")
        XCTAssertEqual(intents.playTarget, false)
        for _ in 0..<20 where open == nil { await Task.yield() }
        XCTAssertTrue(done.isEmpty)
        busy = false
        open?.resume()
        for _ in 0..<50 where intents.playTarget != nil { await Task.yield() }
        XCTAssertEqual(done, [.seek(targetMs: 30_000), .pause], "the newest seek, then the newest play or pause")
        XCTAssertNil(intents.seekTarget)
    }

    func testANewerChangeReplacesOneThatHasNotStarted() async {
        let intents = EncoreSharedIntents()
        var done: [String] = []
        intents.change("Changing the quality") { done.append("quality") }
        intents.change("Changing the audio") { done.append("audio") }
        XCTAssertEqual(intents.changing, "Changing the audio")
        for _ in 0..<50 where intents.changing != nil { await Task.yield() }
        XCTAssertEqual(done, ["audio"])
        XCTAssertNil(intents.changing)
    }
}
