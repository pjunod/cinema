import Foundation
import XCTest
@testable import plurx

private final class SharedWireHTTP: URLProtocol {
    static var body = Data()
    static var beforeResponse: (() -> Void)?
    static var lastRequest: URLRequest?
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        Self.lastRequest = request; Self.beforeResponse?()
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: 200,
                                httpVersion: nil, headerFields: nil)!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Self.body); client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

final class SharedPlaybackModelsTests: XCTestCase {
    private let ref = SharedPlaybackReference(importId: "11111111-1111-4111-8111-111111111111",
        serverId: "22222222-2222-4222-8222-222222222222", catalogueEpoch: "33333333-3333-4333-8333-333333333333",
        libraryId: "9007199254740993", itemId: "9223372036854775807")
    private let revision = String(repeating: "a", count: 64)
    private let file = "9007199254740993"
    private var base: String { "/api/v1/shared/imports/\(ref.importId)/files/\(String(repeating: "L", count: 236))" }
    override func tearDown() { SharedWireHTTP.beforeResponse = nil; Session.shared.setCredentials(origin: "", token: nil) }
    private func fetch(_ base: String?, mutate: (inout [String: Any]) -> Void = { _ in }) async throws -> PlaybackFileContext {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let reference = try JSONSerialization.jsonObject(with: encoder.encode(ref))
        var row: [String: Any] = ["file_id": file, "revision": revision,
                                  "reference": ["item": reference, "file_id": file, "revision": revision, "lifecycle_generation": 1]]
        row["file_base"] = base
        mutate(&row)
        SharedWireHTTP.body = try JSONSerialization.data(withJSONObject: ["files": [row], "lifecycle_generation": 1])
        let config = URLSessionConfiguration.ephemeral; config.protocolClasses = [SharedWireHTTP.self]
        return try await PlaybackFileContext.authenticatedDetail(reference: ref, fileId: file,
                                                                 testTransport: URLSession(configuration: config))
    }
    private func binding() throws -> [String: Any] {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        return ["item": try JSONSerialization.jsonObject(with: encoder.encode(ref)), "file_id": file, "revision": revision, "lifecycle_generation": 1]
    }
    private func decision(_ change: (inout [String: Any]) -> Void = { _ in }) throws -> SharedDecision {
        var object: [String: Any] = ["file_id": file, "reference": try binding(), "method": "remux",
            "play_url": base + "/stream.mp4?audio=4095",
            "delivery": ["mode": "remux", "url": base + "/stream.mp4?audio=4095", "sessions_url": base + "/hls/sessions"],
            "vod_indexed": true, "delivered_audio": ["codec": "aac", "channels": 6],
            "convert_dolby_vision": true, "container": "mp4", "prior_kbps": 4294967295 as Int64,
            "prefer_segmented": "high-bitrate", "source": ["dv_profile": 7, "dv_el_present": true, "frame_rate": "24000/1001"],
            "future": ["exact_integer": 9223372036854775807 as Int64]]
        change(&object)
        return try SharedDecision.decode(JSONSerialization.data(withJSONObject: object))
    }
    func testDistinctDecisionPreservesWireAndCannotAcquireMediaAuthority() async throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        let result = try decision().validated(context)
        XCTAssertEqual(result.fileId, file)
        XCTAssertEqual(result.wire["prior_kbps"], .integer(4294967295))
        XCTAssertEqual(result.wire["future"]?.object?["exact_integer"], .integer(Int64.max))
        XCTAssertEqual(result.wire["source"]?.object?["frame_rate"], .string("24000/1001"))
        XCTAssertEqual(result.wire["convert_dolby_vision"], .bool(true))
        XCTAssertThrowsError(try context.translatedDeliveryPath(result.playUrl))
        XCTAssertNoThrow(try PlaybackSubject.shared(context: context).validated())
        XCTAssertThrowsError(try PlaybackSubject.local(itemId: ref.itemId, context: context).validated())
        for bad in ["https://a.test" + base + "/direct", "/api/v1/files/7/direct", base + "/stream.mp4?audio=4096", base + "/stream.mp4?audio=01", base + "/stream.mp4?audio=1&audio=2", base + "/direct?session=44444444-4444-4444-8444-444444444444", base + "/direct?token=x", base + "/direct?"] {
            XCTAssertThrowsError(try decision { $0["play_url"] = bad }.validated(context))
        }
    }
    func testExactReferenceRejectsCollisionAndRetiredAccount() async throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        for key in ["import_id", "server_id", "catalogue_epoch", "library_id", "item_id"] {
            XCTAssertThrowsError(try decision { object in
                var binding = object["reference"] as! [String: Any]
                var item = binding["item"] as! [String: Any]
                item[key] = key.hasSuffix("id") && ["library_id", "item_id"].contains(key) ? "7" : "55555555-5555-4555-8555-555555555555"
                binding["item"] = item; object["reference"] = binding
            }.validated(context))
        }
        XCTAssertThrowsError(try decision { $0["file_id"] = 9007199254740993 as Int64 })
        XCTAssertThrowsError(try decision { var b = $0["reference"] as! [String: Any]; b["revision"] = String(repeating: "b", count: 64); $0["reference"] = b }.validated(context))
        XCTAssertThrowsError(try decision { var b = $0["reference"] as! [String: Any]; b["file_id"] = "7"; $0["reference"] = b }.validated(context))
        let result = try decision()
        Session.shared.setCredentials(origin: "https://b.test", token: nil)
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        XCTAssertThrowsError(try result.validated(context))
    }
    private func manifest(_ change: (inout [String: Any]) -> Void = { _ in }) throws -> SharedPGSManifest {
        var object: [String: Any] = ["schema": 1, "generation": revision, "file_id": file, "reference": try binding(),
            "track_index": 2, "kind": "pgs", "timebase": "source_ms", "duration_ms": 1000,
            "cues": [["id": "cue", "start_ms": 0, "end_ms": 500, "canvas_width": 1920, "canvas_height": 1080,
                "objects": [["image": "overlay/" + revision + "/objects/" + String(repeating: "b", count: 64) + ".png", "x": 0, "y": 0, "width": 100, "height": 50]]]]]
        change(&object)
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(SharedPGSManifest.self, from: JSONSerialization.data(withJSONObject: object))
    }
    func testSharedPGSIdentityTimingAndObjectContainment() async throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        XCTAssertEqual(try manifest().validated(context: context, trackIndex: 2).fileId, file)
        XCTAssertThrowsError(try manifest { $0["file_id"] = 9007199254740993 as Int64 })
        XCTAssertThrowsError(try manifest().validated(context: context, trackIndex: 3))
        for image in ["https://a.test/object.png", "overlay/../objects/" + revision + ".png", "overlay/" + String(repeating: "c", count: 64) + "/objects/" + revision + ".png"] {
            XCTAssertThrowsError(try manifest { object in
                var cues = object["cues"] as! [[String: Any]]; var objects = cues[0]["objects"] as! [[String: Any]]
                objects[0]["image"] = image; cues[0]["objects"] = objects; object["cues"] = cues
            }.validated(context: context, trackIndex: 2))
        }
        XCTAssertThrowsError(try manifest { object in var cues = object["cues"] as! [[String: Any]]; cues[0]["end_ms"] = 1001; object["cues"] = cues }.validated(context: context, trackIndex: 2))
        XCTAssertThrowsError(try manifest { object in var cues = object["cues"] as! [[String: Any]]; var objects = cues[0]["objects"] as! [[String: Any]]; objects[0]["width"] = Int.max; cues[0]["objects"] = objects; object["cues"] = cues }.validated(context: context, trackIndex: 2))
    }
    func testStartRequiresAlreadyAdmittedExactBSessionAndClosedControlPaths() async throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        let session = "44444444-4444-4444-8444-444444444444"
        let bound = try context.withSession(session)
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let data = try JSONSerialization.data(withJSONObject: ["prior_kbps": 4294967295 as Int64, "quality_catalog_status": ["state": "complete"], "plan_notes": ["retained"], "session_id": session, "playlist_url": "/api/v1/hls/" + session + "/master.m3u8?native=1&subtitle=2&diagnostic=video-only", "control": ["protocol": "plurx-playback-control-v1", "url": "/api/v1/hls/" + session + "/control", "generation": "55555555-5555-4555-8555-555555555555", "control_epoch": 1, "next_exchange_ms": 1000, "lease_timeout_ms": 5000]])
        let sharedStart = try SharedStart.decode(data).validated(bound)
        XCTAssertEqual(sharedStart.wire["prior_kbps"], .integer(4294967295))
        XCTAssertEqual(sharedStart.wire["plan_notes"], .array([.string("retained")]))
        let start = sharedStart.response
        XCTAssertNoThrow(try SharedStartValidation.validated(start, context: bound))
        XCTAssertThrowsError(try SharedStartValidation.validated(start, context: context))
        for query in ["?token=x", "?native=1&native=0", "?subtitle=4096", "?subtitle=00", "?diagnostic=upstream", "?native=%31", "?"] {
            var object = try JSONSerialization.jsonObject(with: data) as! [String: Any]
            object["playlist_url"] = "/api/v1/hls/" + session + "/index.m3u8" + query
            let invalid = try decoder.decode(HlsStart.self, from: JSONSerialization.data(withJSONObject: object))
            XCTAssertThrowsError(try SharedStartValidation.validated(invalid, context: bound))
        }
        var wrong = start
        wrong.control?.url = "/api/v1/hls/55555555-5555-4555-8555-555555555555/control"
        XCTAssertThrowsError(try SharedStartValidation.validated(wrong, context: bound))
    }
    func testProgressOrderRetainsUncertainBeatAndRequiresFreshResync() throws {
        let session = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        var order = try SharedProgressOrder(sequence: 10)
        let old = try order.beat(sessionId: session, positionMs: 0, durationMs: nil, watched: false)
        XCTAssertEqual(old.sequence, 11)
        XCTAssertEqual(try order.beat(sessionId: session, positionMs: 9000, durationMs: 10000, watched: true), old)
        XCTAssertThrowsError(try order.beat(sessionId: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", positionMs: 1, durationMs: nil, watched: false))
        try order.complete(old, result: .resyncRequired(currentSequence: 20))
        XCTAssertNil(order.pending)
        XCTAssertThrowsError(try order.beat(sessionId: session, positionMs: 1, durationMs: nil, watched: false))
        try order.resync(freshAuthorizedSequence: 22)
        let fresh = try order.beat(sessionId: session, positionMs: 3000, durationMs: 10000, watched: false)
        XCTAssertEqual(fresh.sequence, 23); XCTAssertEqual(fresh.positionMs, 3000)
        try order.complete(fresh, result: .acknowledged)
        XCTAssertNil(order.pending)
        var exhausted = try SharedProgressOrder(sequence: 9_007_199_254_740_991)
        XCTAssertThrowsError(try exhausted.beat(sessionId: session, positionMs: 0, durationMs: nil, watched: false))
    }

}

extension SharedPlaybackModelsTests {
    func testSharingLimitDecisionAndOriginalOverride() throws {
        let limited = try decision {
            $0["source"] = ["height": 2160, "hdr": "dolby_vision", "hdr_format": "Dolby Vision"]
            $0["ladder"] = [["height": 1080, "total_kbps": 12000, "peak_kbps": 15000], ["height": 720, "total_kbps": 4000, "peak_kbps": 4800],
                            ["height": 480, "total_kbps": 2000, "peak_kbps": 2400]]
            $0["limits"] = [
                "effective": ["max_height": 1080, "allow_dolby_vision": false, "max_bitrate_kbps": 20000],
                "bound_by": ["max_height": "source", "allow_dolby_vision": "receiver", "allow_hdr": NSNull()],
                "reduced": ["resolution", "dolby_vision"]
            ]
            $0["delivered_dynamic_range"] = "hdr10"
            $0["fit"] = ["measured": true, "link_kbps": 38000, "delivered_kbps": 12000,
                         "original_kbps": 78000, "link_bound": false, "original_fits": false]
        }
        let answer = SharedPlayVerdict.make(limited, server: "Maya’s Cinema")
        XCTAssertEqual(answer.title, "Plays in 1080p HDR10")
        XCTAssertEqual(answer.role(at: 0), .replaced)
        XCTAssertEqual(answer.role(at: 2), .replaced)
        XCTAssertEqual(answer.comparison?.need, 12000)
        XCTAssertEqual(answer.comparison?.link, 38000)
        XCTAssertTrue(answer.reason?.contains("Maya’s Cinema allows up to 1080p") == true)
        XCTAssertTrue(answer.reason?.contains("This server allows playback without Dolby Vision") == true)
        XCTAssertFalse(answer.canTryOriginal)
        let link = try decision {
            $0["fit"] = ["measured": true, "link_kbps": 38000, "delivered_kbps": 25000,
                         "original_kbps": 66000, "link_bound": true, "original_fits": false]
        }
        XCTAssertTrue(SharedPlayVerdict.make(link, server: "Tom").canTryOriginal)
        let unknown = try decision {
            $0["fit"] = ["measured": false, "delivered_kbps": 9000, "link_bound": false]
        }
        XCTAssertTrue(SharedPlayVerdict.make(unknown, server: "Tom").rate?.contains("Not measured yet") == true)
        XCTAssertFalse(SharedPlayVerdict.failure("sharing_share_streams_full", server: "Tom").refused)
        XCTAssertTrue(SharedPlayVerdict.failure("sharing_limits_not_offered", server: "Tom").refused)
        let original = try decision {
            $0["source"] = ["height": 2160, "hdr": "dolby_vision"]
            $0["fit"] = ["measured": true, "link_kbps": 84000, "delivered_kbps": 52000,
                         "original_kbps": 52000, "link_bound": false, "original_fits": true]
        }
        let fits = SharedPlayVerdict.make(original, server: "Rob’s Cinema")
        XCTAssertEqual(fits.title, "Plays as the original")
        XCTAssertEqual(fits.role(at: 0), .resolution)
        XCTAssertEqual(fits.role(at: 1), .dynamicRange)
        XCTAssertEqual(fits.role(at: 2), .bitrate)
        XCTAssertEqual(fits.role(at: 3), .method)
        XCTAssertEqual(fits.formatChips, ["4K", "Dolby Vision", "52 Mb/s", "Direct Stream"])
        XCTAssertEqual(fits.rate, "Needs 52 Mb/s · Link to Rob’s Cinema: 84 Mb/s")
        let refused = SharedPlayVerdict.failure("sharing_limits_not_offered", server: "Dana’s Cinema")
        XCTAssertEqual(refused.pill, "Over Dana’s limits")
        XCTAssertFalse(refused.reason?.contains("1080p") == true)
        XCTAssertNil(try decision().presentation.limits)
    }

    func testRefusalUsesOnlyTheSharersOwnCeiling() throws {
        let receiver = SharedPlaybackLimits(maxHeight: 720)
        func message(_ source: SharedPlaybackLimits?, height: Int = 2160) throws -> String {
            let policy = receiver.combined(with: source)
            XCTAssertEqual(policy.maxHeight, 720)
            return try XCTUnwrap(SharedPlayVerdict.failure("sharing_limits_not_offered", server: "Dana’s Cinema",
                                                          policy: policy, originalHeight: height).reason)
        }
        let source = SharedPlaybackLimits(maxHeight: 1080, whenOverLimit: "dont_offer")
        // Attribution is local display state, never a field on the API.
        let encoded = try JSONEncoder().encode(receiver.combined(with: source))
        let fields = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
        XCTAssertEqual(Set(fields.keys), ["maxHeight"])
        let mixed = try message(source)
        XCTAssertTrue(mixed.contains("Dana’s Cinema allows up to 1080p"))
        XCTAssertFalse(mixed.contains("720p"))
        XCTAssertFalse(try message(source, height: 1080).contains("allows up to"))
        XCTAssertFalse(try message(SharedPlaybackLimits(whenOverLimit: "dont_offer")).contains("720p"))
        XCTAssertFalse(try message(nil).contains("720p"))
    }

    func testManualRequestPreservesServerLimitsAndLinkFacts() throws {
        let limited = try decision {
            $0["limits"] = [
                "effective": ["max_height": 1080, "max_bitrate_kbps": 20000, "allow_dolby_vision": false],
                "bound_by": ["max_height": "source", "max_bitrate_kbps": "source", "allow_dolby_vision": "source"],
                "reduced": ["resolution", "bitrate", "dolby_vision"]
            ]
            $0["fit"] = ["measured": true, "link_kbps": 38000, "delivered_kbps": 12000,
                         "link_bound": false, "original_fits": false]
        }
        for quality in [PlaybackQuality.p1080, .p720] {
            let card = SharedPlayVerdict.make(limited, server: "Maya’s Cinema", quality: quality)
            XCTAssertTrue(card.title.contains(quality.label))
            let reason = try XCTUnwrap(card.reason)
            XCTAssertTrue(reason.contains("Maya’s Cinema allows up to 1080p and 20 Mb/s, without Dolby Vision"))
            XCTAssertTrue(try XCTUnwrap(card.rate).contains("38 Mb/s"))
            XCTAssertFalse([card.title, reason, card.rate, card.route].compactMap { $0 }.joined().contains("12 Mb/s"))
            XCTAssertNil(card.comparison)
            XCTAssertFalse(card.canTryOriginal)
        }
        let restricted = try decision {
            $0["limits"] = ["effective": ["allow_hdr": false], "bound_by": ["allow_hdr": "receiver"], "reduced": ["hdr"]]
            $0["fit"] = ["measured": false, "delivered_kbps": 12000, "link_bound": false]
        }
        let card = SharedPlayVerdict.make(restricted, server: "Maya", quality: .p720)
        XCTAssertTrue(try XCTUnwrap(card.reason).contains("This server allows playback without HDR"))
        XCTAssertTrue(try XCTUnwrap(card.rate).contains("Not measured yet"))
    }

    func testViewerUnknownPolicyAndSingleRestrictionsAreNotUnlimited() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let unknown = try decoder.decode(SharedSourcePolicy.self, from: Data(#""unknown""#.utf8))
        let clear = try decoder.decode(SharedSourcePolicy.self, from: Data("{}".utf8))
        let empty = SharedPlaybackLimits()
        XCTAssertNotNil(clear.value)
        XCTAssertNil(unknown.value)
        XCTAssertEqual(empty.combined(with: clear.value).summary, "No limits")
        XCTAssertTrue(empty.combined(with: unknown.value).summary.contains("unknown"))
        let capped = SharedPlaybackLimits(maxHeight: 720).combined(with: unknown.value)
        XCTAssertTrue(capped.summary.contains("720p"))
        XCTAssertTrue(capped.summary.contains("unknown"))
        let denial = SharedPlaybackLimits(allowDvProcessing: false)
        XCTAssertEqual(denial.facts(), ["No DV processing"])
        XCTAssertEqual(denial.combined(with: empty).summary, "No DV processing")
        let streams = SharedPlaybackLimits(maxStreams: 2)
        XCTAssertEqual(streams.summary, "2 streams at once")
        XCTAssertNil(streams.combined(with: empty).maxStreams)
        XCTAssertEqual(SharedPlaybackLimits(whenOverLimit: "dont_offer").facts(), ["Don’t offer over-limit titles"])
    }

    @MainActor func testDismissingCompanionOriginalDoesNotGatePhysicalOriginal() async throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        let subject = SharedPlaybackSubject(context: context, title: "Harbour Lights", resumeMs: 0, watchSequence: 0)
        let plan = try SharedPlaybackPlan.make(subject: subject, decision: decision(),
                                               caps: Caps.snapshot(displayPeak: .auto).document, quality: .original)
        var cover: SharedTitlePlayback? = .prepared(plan)
        XCTAssertTrue(try XCTUnwrap(cover).player.requiresExplicitPlay)
        cover = nil
        XCTAssertNil(cover)
        cover = .play(plan)
        XCTAssertFalse(try XCTUnwrap(cover).player.requiresExplicitPlay)
        cover = .prepared(plan)
        XCTAssertTrue(try XCTUnwrap(cover).player.requiresExplicitPlay)
    }

    @MainActor func testDirectedVersionsUseMeasuredRungsAndLeavePlainOriginalAvailable() async throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        let subject = SharedPlaybackSubject(context: context, title: "Harbour Lights", resumeMs: 0, watchSequence: 0)
        let caps = Caps.snapshot(displayPeak: .auto).document
        func plan(_ rates: [Int], _ changes: [String] = ["dv_processing"]) throws -> SharedPlaybackPlan {
            let reply = try decision {
                $0["method"] = "transcode"
                $0["play_url"] = base + "/stream.mp4"
                $0["delivery"] = ["mode": "transcode", "url": base + "/stream.mp4", "sessions_url": base + "/hls/sessions"]
                $0["source"] = ["height": 2160, "hdr": "dolby_vision"]
                $0["delivered_dynamic_range"] = "hdr10"
                let heights = rates.map { ["height": 1080, "total_kbps": $0, "peak_kbps": $0 + 1000] }
                $0["ladder"] = heights + [["height": 720, "total_kbps": 4000, "peak_kbps": 4800]]
                var policy: [String: Any] = ["max_bitrate_kbps": 9000, "allow_dv_processing": false]
                if changes.contains("resolution") { policy["max_height"] = 1080 }
                $0["limits"] = ["effective": policy,
                                "bound_by": ["max_height": "source", "max_bitrate_kbps": "source", "allow_dv_processing": "source",
                                             "allow_dolby_vision": "source"], "reduced": changes]
                $0["fit"] = ["measured": true, "link_kbps": 10000, "delivered_kbps": 4000,
                             "link_bound": changes.isEmpty, "original_fits": false]
            }
            return try SharedPlaybackPlan.make(subject: subject, decision: reply, caps: caps, quality: .auto)
        }
        for order in [[12000, 8000], [8000, 12000]] {
            let menu = try plan(order)
            XCTAssertNil(menu.restriction(.original))
            XCTAssertNil(menu.restriction(.p1080))
            XCTAssertEqual(menu.qualityLabel(.p1080), "1080p · 8 Mb/s")
            XCTAssertEqual(menu.qualityLabel(.auto), "Auto · 720p · 4 Mb/s")
        }
        let blocked = try plan([12000], ["dolby_vision"])
        XCTAssertNotNil(blocked.restriction(.original))
        XCTAssertNotNil(blocked.restriction(.p1080))
        let reversed = try plan([12000, 8000], ["resolution"])
        let bySharer = SharedPlayVerdict.make(reversed.decision, server: "Tom")
        XCTAssertTrue(bySharer.title.contains("720p"))
        XCTAssertFalse(bySharer.title.contains("1080p"))
        XCTAssertEqual(bySharer.comparison?.need, 4000)
        let constrained = try plan([12000, 8000], ["dv_processing"])
        let qualityRows = constrained.sharedQualityChoices { _ in }
        XCTAssertFalse(try XCTUnwrap(qualityRows.first { $0.id == PlaybackQuality.original.rawValue }).unavailable)
        XCTAssertFalse(try XCTUnwrap(qualityRows.first { $0.id == PlaybackQuality.p1080.rawValue }).unavailable)
        let unknown = try decision {
            $0["method"] = "transcode"
            $0["play_url"] = base + "/stream.mp4"
            $0["delivery"] = ["mode": "transcode", "url": base + "/stream.mp4", "sessions_url": base + "/hls/sessions"]
            $0["source"] = ["height": 2160, "hdr": "hdr10"]
            $0["limits"] = ["effective": ["max_height": 1080], "bound_by": ["max_height": "source"], "reduced": ["resolution"]]
            $0["fit"] = ["measured": false, "delivered_kbps": 13000, "link_bound": false]
        }
        let ambiguous = try decision {
            $0["ladder"] = [["height": 720, "total_kbps": 13000, "peak_kbps": 18000],
                            ["height": 1080, "total_kbps": 13000, "peak_kbps": 18000]]
            $0["method"] = "transcode"
            $0["play_url"] = base + "/stream.mp4"
            $0["delivery"] = ["mode": "transcode", "url": base + "/stream.mp4", "sessions_url": base + "/hls/sessions"]
            $0["source"] = ["height": 2160, "hdr": "hdr10"]
            $0["limits"] = ["effective": ["max_height": 1080], "bound_by": ["max_height": "source"], "reduced": ["resolution"]]
            $0["fit"] = ["measured": false, "delivered_kbps": 13000, "link_bound": false]
        }
        XCTAssertNil(ambiguous.outputHeight)
        XCTAssertNil(unknown.outputHeight)
        let unknownCard = SharedPlayVerdict.make(unknown, server: "Tom")
        XCTAssertFalse(unknownCard.title.contains("1080p"))
        XCTAssertNil(unknownCard.comparison)
        XCTAssertTrue(unknownCard.rate?.contains("Not measured yet") == true)
        let link = try plan([8000], [])
        let verdict = SharedPlayVerdict.make(link.decision, server: "Tom")
        XCTAssertEqual(verdict.comparison?.need, 4000)
        XCTAssertEqual(verdict.comparison?.link, 10000)
        XCTAssertTrue(verdict.title.contains("720p"))
        XCTAssertEqual(verdict.role(at: 0), .replaced)
        XCTAssertEqual(verdict.role(at: 1), .arrow)
        XCTAssertEqual(verdict.role(at: 2), .resolution)
        XCTAssertTrue(verdict.formatChips.contains("4 Mb/s"))
        XCTAssertTrue(verdict.formatChips.contains("Transcode"))
        let low = SharedPlayVerdict.make(link.decision, server: "Tom", quality: .p480)
        let high = SharedPlayVerdict.make(link.decision, server: "Tom", quality: .p1080)
        // The preview request has no manual height field. The real plan must
        // retain the requested height through the session-creation boundary.
        for quality in [PlaybackQuality.p480, .p1080] {
            let start = try SharedPlaybackPlan.make(subject: subject, decision: link.decision, caps: caps, quality: quality)
            XCTAssertEqual(start.request.height, quality.rungHeight)
            XCTAssertEqual(start.request.qualityAuto, false)
            XCTAssertEqual(quality.decisionForce, "transcode")
        }
        XCTAssertNotEqual(low.title, high.title)
        XCTAssertTrue(low.title.contains("480p"))
        XCTAssertTrue(high.title.contains("1080p"))
        XCTAssertEqual(low.rate, "Link to Tom: 10 Mb/s")
        XCTAssertNil(high.comparison)
        XCTAssertFalse(low.canTryOriginal)
        XCTAssertFalse(verdict.title.contains("4K"))
    }

    @MainActor func testDeviceQualityCanBeRaisedWithoutResettingToAuto() async throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        let subject = SharedPlaybackSubject(context: context, title: "Harbour Lights", resumeMs: 0, watchSequence: 0)
        let reply = try decision {
            $0["source"] = ["height": 2160]
            $0["ladder"] = [["height": 2160, "total_kbps": 42000, "peak_kbps": 48000]]
            $0["limits"] = [
                "effective": ["max_height": 1080, "max_bitrate_kbps": 20000],
                "bound_by": ["max_height": "device", "max_bitrate_kbps": "device"],
                "reduced": ["resolution", "bitrate"]
            ]
        }
        let plan = try SharedPlaybackPlan.make(subject: subject, decision: reply,
                                               caps: Caps.snapshot(displayPeak: .auto).document, quality: .p1080)
        XCTAssertNil(plan.restriction(.original))
        XCTAssertNil(plan.restriction(.p2160))
        var sent: [PlaybackQuality] = []
        let menu = plan.sharedQualityChoices { sent.append($0) }
        for quality in [PlaybackQuality.original, .p2160] {
            let row = try XCTUnwrap(menu.first { $0.id == quality.rawValue })
            XCTAssertFalse(row.unavailable)
            row.choose()
        }
        XCTAssertEqual(sent, [.original, .p2160])
    }

    func testShareSummaryPreservesMissingFlagsAndHidesSourceAdministration() {
        let receiver = SharedPlaybackLimits(maxHeight: 1080, maxBitrateKbps: 12000)
        let source = SharedPlaybackLimits(whenOverLimit: "dont_offer", maxStreams: 3)
        let result = receiver.combined(with: source)
        XCTAssertNil(result.allowHdr)
        XCTAssertNil(result.allowDolbyVision)
        XCTAssertNil(result.allowDvProcessing)
        XCTAssertNil(result.maxStreams)
        XCTAssertNil(result.whenOverLimit)
        XCTAssertEqual(result.summary, "Up to 1080p · 12 Mb/s")
        XCTAssertEqual(result.badge(height: 2160, range: nil), "Not offered")
    }

    func testSharingLimitOverrideAndUnknownSource() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let snapshot = try decoder.decode(SharedLimitSnapshot.self, from: Data(#"""
        {"generation":18446744073709551615,"limits":null,"effective":{"max_height":1080},"source_limits":"unknown",
         "link":{"down_kbps":null,"age_ms":null,"samples":0}}
        """#.utf8))
        XCTAssertEqual(snapshot.generation, UInt64.max)
        XCTAssertNil(snapshot.sourceLimits)
        XCTAssertNil(snapshot.limits)
        XCTAssertEqual(snapshot.link?.samples, 0)
        XCTAssertEqual(snapshot.effective.badge(height: 2160, range: nil), "4K → 1080p")
        let source = SharedPlaybackLimits(maxHeight: 720, allowHdr: false, whenOverLimit: "dont_offer")
        let combined = snapshot.effective.combined(with: source)
        XCTAssertEqual(combined.badge(height: 1080, range: "hdr10"), "Not offered")
        XCTAssertEqual(combined.badge(height: 720, range: "sdr"), "720p")
        XCTAssertNil(combined.badge(height: nil, range: nil))
        let assigned = try decoder.decode(SharedLibraryAssignment.self, from: Data(#"""
        {"import_id":"11111111-1111-4111-8111-111111111111","server_id":"22222222-2222-4222-8222-222222222222",
         "catalogue_epoch":"33333333-3333-4333-8333-333333333333","library_id":"7","source_name":"Phil’s Cinema",
         "availability":"online","effective":{"max_height":1080},"source_limits":{"allow_hdr":false}}
        """#.utf8))
        let limits = try XCTUnwrap(assigned.effective).combined(with: assigned.sourceLimits?.value)
        XCTAssertEqual(limits.badge(height: 2160, range: "hdr10"), "4K → 1080p · HDR → SDR")
        XCTAssertEqual(limits.badge(height: 720, range: "sdr"), "720p")
    }
}

#if DEBUG
import SwiftUI
import UIKit

extension SharedPlaybackModelsTests {
    @MainActor func testSharingLimitPlayerMenus() async throws {
        guard let path = ProcessInfo.processInfo.environment["SHARED_LIMIT_PROOFS"] else { throw XCTSkip("Simulator screenshots") }
        let folder = URL(fileURLWithPath: path)
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: folder.appendingPathComponent("limits-fixtures.json"))) as? [String: Any])
        let answers = try XCTUnwrap(root["decisions"] as? [String: [String: Any]])
        let sample = try XCTUnwrap(answers["limited"])
        let answer = try decision {
            $0.merge(sample) { _, fact in fact }
            $0["method"] = "transcode"
            $0["play_url"] = base + "/stream.mp4"
            $0["delivery"] = ["mode": "transcode", "url": base + "/stream.mp4", "sessions_url": base + "/hls/sessions"]
            $0["source"] = ["height": 2160, "hdr": "dolby_vision", "hdr_format": "Dolby Vision"]
            $0["ladder"] = [["height": 1080, "total_kbps": 12000, "peak_kbps": 15000], ["height": 720, "total_kbps": 4000, "peak_kbps": 4800],
                            ["height": 480, "total_kbps": 2000, "peak_kbps": 2400]]
            $0["delivered_dynamic_range"] = "hdr10"
        }
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        let row: [String: Any] = ["source": "shared", "reference": try binding()["item"] as Any, "kind": "movie",
                                  "title": "Harbour Lights", "genres": ["Drama"], "resolution": 2160]
        SharedWireHTTP.body = try JSONSerialization.data(withJSONObject: [
            "items": [row], "catalogue_revision": 1, "scope_generation": 1, "catalogue_generation": 1
        ])
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [SharedWireHTTP.self]
        let browser = try SharedLibraryClient(testTransport: URLSession(configuration: config))
        let library = SharedLibraryRow(identity: .init(importId: ref.importId, serverId: ref.serverId,
                                                       catalogueEpoch: ref.catalogueEpoch, libraryId: ref.libraryId),
                                       name: "Movies", sourceName: "Maya’s Cinema", kind: "movie")
        let page = try await browser.page(library.identity)
        _ = try XCTUnwrap(SharedItems.shared.item(XCTUnwrap(page.items.first), in: library))
        let subject = SharedPlaybackSubject(context: context, title: "Harbour Lights", resumeMs: 0, watchSequence: 0)
        let plan = try SharedPlaybackPlan.make(subject: subject, decision: answer,
                                               caps: Caps.snapshot(displayPeak: .auto).document, quality: .auto)
        let choices = plan.sharedQualityChoices { _ in }
        XCTAssertEqual(plan.sharingServer, "Maya’s Cinema")
        XCTAssertEqual(plan.restriction(.original), "Maya’s Cinema allows up to 1080p, 20 Mb/s.")
        XCTAssertEqual(plan.sharingInfo(server: plan.sharingServer).map(\.0), ["Method", "Reason", "Limited by", "Served by", "Link from sharer"])
        XCTAssertTrue(try XCTUnwrap(choices.first { $0.id == PlaybackQuality.original.rawValue }).unavailable)
        XCTAssertTrue(try XCTUnwrap(choices.first { $0.id == PlaybackQuality.p2160.rawValue }).unavailable)
        XCTAssertFalse(try XCTUnwrap(choices.first { $0.id == PlaybackQuality.p720.rawValue }).unavailable)
        XCTAssertFalse(try XCTUnwrap(choices.first).unavailable)
        XCTAssertEqual(plan.qualityLabel(.auto), "Auto · 1080p · 12 Mb/s")
        XCTAssertEqual(plan.qualityLabel(.p720), "720p · 4 Mb/s")
        XCTAssertTrue(plan.sharedPlaybackInfo(server: plan.sharingServer).contains("Sharer’s limit: 1080p, no Dolby Vision"))
        let state = EncorePlayerMore.State(hasNext: false, autoplay: false, keepsCopy: nil, copyFailed: false,
                                          pictureInPicture: nil, infoOutside: true)
        let menu = EncorePlayerMore.choices(state) { _ in }
        for style in [UIUserInterfaceStyle.dark, .light] {
            try await captureLimits(RemoteChoicePanel(scope: "player:panel", title: "Quality", choices: choices).environment(\.encoreLayout, true),
                                    name: "6-quality", style: style, folder: folder)
            try await captureLimits(RemoteChoicePanel(scope: "player:panel", title: "More", choices: menu,
                                                     note: plan.sharedPlaybackInfo(server: "Maya’s Cinema")).environment(\.encoreLayout, true),
                                    name: "6-info", style: style, folder: folder)
        }
    }
}
#endif
