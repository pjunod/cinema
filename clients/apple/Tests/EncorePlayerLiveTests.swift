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
    func testTheTabletListKeepsItsDrawnWidthBesideALargePicture() {
        XCTAssertEqual(EncoreLiveTouchMetrics.pictureWidth(.large, contentWidth: 1130, guide: false), 746)
        for guide in [false, true] {
            let widths = [LiveTvPictureSize.small, .medium, .large].map { EncoreLiveTouchMetrics.pictureWidth($0, contentWidth: 1130, guide: guide) }
            XCTAssertEqual(widths, widths.sorted())
        }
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
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: [:])!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Self.answer); client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

/// Encore's player on a title from another server: what it says and offers,
/// and that a press is never lost while the other server is busy.
@MainActor
final class EncoreSharedPlayerTests: XCTestCase {
    private let reference = SharedPlaybackReference(importId: "11111111-1111-4111-8111-111111111111", serverId: "22222222-2222-4222-8222-222222222222",
                                                    catalogueEpoch: "33333333-3333-4333-8333-333333333333", libraryId: "7", itemId: "12")
    private var fileBase: String { "/api/v1/shared/imports/\(reference.importId)/files/" + String(repeating: "L", count: 236) }
    override func setUp() async throws { Session.shared.setCredentials(origin: "https://b.test", token: "shared-player-bearer") }
    override func tearDown() async throws { Session.shared.setCredentials(origin: "", token: nil) }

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
        let direct = method == "direct_play"
        let decision = try SharedDecision.decode(JSONSerialization.data(withJSONObject: [
            "file_id": "5", "reference": binding, "method": method, "play_url": fileBase + (direct ? "/direct" : "/hls/sessions"),
            "delivery": direct ? ["mode": "direct", "url": fileBase + "/direct"] : ["mode": method, "sessions_url": fileBase + "/hls/sessions"],
            "source": ["container": "mkv", "hdr": "hdr10", "video_codec": "hevc", "width": 3840, "height": 2160],
            "audio": direct ? [["index": 1, "codec": "eac3", "channels": 6, "language": "eng", "default": true]]
                : [["index": 1, "codec": "eac3", "channels": 6, "language": "eng", "default": true],
                   ["index": 2, "codec": "aac", "channels": 2, "language": "fre", "title": "Commentary", "default": false]],
            "subtitles": [["index": 3, "codec": "subrip", "language": "eng", "default": false, "forced": false, "text": true, "native": true],
                          ["index": 4, "codec": "subrip", "language": "eng", "title": "English SDH", "default": false, "forced": false, "text": true, "native": true],
                          ["index": 5, "codec": "hdmv_pgs_subtitle", "language": "fre", "default": false, "forced": false, "text": false, "native": false]],
            "delivered_dynamic_range": "hdr10"] as [String: Any]))
        let subject = SharedPlaybackSubject(context: context, title: "The Long Tide", resumeMs: resumeMs, watchSequence: 0, asked: asked)
        return try SharedPlaybackPlan.make(subject: subject, decision: decision, caps: Caps.snapshot(displayPeak: .auto).document,
                                           quality: quality, audioIndex: audio, subtitleIndex: subtitle)
    }

    private func made(_ id: String) -> SharedCaptionAsset {
        SharedCaptionAsset(assetId: id, profileId: "p", modelId: "m", modelSha256: "s", contentRevision: "r", audioIndex: 1,
                           spokenLanguage: "en", outputLanguage: "en", task: .transcribe, durationMs: 1)
    }

    private func phase(ended: Bool = false, retrying: Bool = false, failed: Bool = false, waits: Bool = false, planned: Bool = true,
                       started: Bool = true, attached: Bool = true, lost: Bool = false, dry: Bool = false) -> EncoreSharedPhase {
        .resolve(ended: ended, retrying: retrying, failed: failed, waitsForPlay: waits, planned: planned, started: started, attached: attached, lost: lost, dry: dry)
    }

    func testAServerThatGoesQuietIsToldFromOneThatIsSending() {
        XCTAssertFalse(EncoreSharedStall.starved(at: 100, loaded: [90...400]))
        XCTAssertFalse(EncoreSharedStall.starved(at: 400.5, loaded: [90...400]), "the edge is still on screen")
        XCTAssertTrue(EncoreSharedStall.starved(at: 4_041, loaded: [3_704...3_704]), "the clock runs on over a still picture")
        XCTAssertFalse(EncoreSharedStall.starved(at: 0, loaded: []), "nothing is known yet")
        XCTAssertEqual(phase(dry: true), .failed)
        XCTAssertEqual(phase(started: false, attached: false, dry: true), .starting)
        XCTAssertEqual(phase(ended: true, dry: true), .over)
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
        XCTAssertEqual(lost.title, "Juniper stopped answering")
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
