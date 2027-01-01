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
            $0["source"] = ["height": 2160, "hdr": "dolby_vision"]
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
        XCTAssertTrue(answer.reason?.contains("Maya’s Cinema (resolution)") == true)
        XCTAssertTrue(answer.reason?.contains("this server (Dolby Vision)") == true)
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
        XCTAssertNil(try decision().presentation.limits)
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

@MainActor
private struct SharedLimitReviewSurface: View {
    let screen: Int
    let imported: SharedLimitSnapshot
    let cases: [SharedPlayVerdict?]
    @State var values: SharedLimitDefaults?
    @State var draft: SharedPlaybackLimits
    let choices: [RemoteChoice]
    let info: [(String, String)]

    var body: some View {
        NavigationStack {
            if screen == 1 {
                SharedDefaultsForm(draft: $values, busy: false, errorText: nil, save: {}, reload: {})
                    .cinemaForm().navigationTitle("Playback limits")
            } else if screen == 2 || screen == 3 {
                Form {
                    Section("Maya’s Cinema") {
                        SharedLimitSummary(snapshot: imported, source: screen == 2, name: "Maya’s Cinema")
                        Button("Limits") {}
                    }
                    Section("Limits for Maya’s Cinema") {
                        SharedLimitFields(limits: $draft, source: screen == 2, defaults: values?.sourceDefault)
                        Button("Save limits") {}
                        Button("Cancel") {}
                    }
                }
                .cinemaForm()
                .navigationTitle(screen == 2 ? "Libraries you are sharing" : "Libraries shared with you")
            } else if screen == 6 {
                Form {
                    Section("Quality") {
                        ForEach(choices.prefix(6)) { choice in
                            Button(action: choice.choose) {
                                VStack(alignment: .leading) {
                                    Text(choice.label)
                                    if let detail = choice.detail { Text(detail).font(.caption) }
                                }
                            }.disabled(choice.unavailable)
                        }
                    }
                    Section("Playback info") {
                        ForEach(info, id: \.0) { field in LabeledContent(field.0, value: field.1) }
                    }
                }.cinemaForm()
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) {
                        if screen == 5 {
                            Text("Movies").font(.title)
                            Text("Maya’s Cinema").foregroundStyle(Palette.accent)
                            let policy = imported.effective.combined(with: imported.sourceLimits)
                            Text(policy.summary + " on this share").font(.caption)
                            LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible())]) {
                                ForEach([2160, 1080, 1440, 720], id: \.self) { height in
                                    RoundedRectangle(cornerRadius: 10).fill(Palette.accent.opacity(0.12))
                                        .aspectRatio(2 / 3, contentMode: .fit)
                                        .overlay(alignment: .topLeading) {
                                            SharedGridBadge(label: policy.badge(height: height, range: "sdr") ?? "")
                                        }
                                }
                            }
                        } else {
                            Text(screen == 7 ? "Northern Line" : "Harbour Lights").font(.title.bold())
                            Text("4K · Dolby Vision · Shared by Maya").font(.callout)
                            Button("Play") {}.accessibilityIdentifier("test-play")
                            ForEach(cases.indices, id: \.self) { index in
                                SharedVerdictCard(verdict: cases[index]) {}
                            }
                        }
                    }.padding()
                }.background(Palette.bg)
            }
        }
    }
}

extension SharedPlaybackModelsTests {
    /// Opt in with TEST_RUNNER_SHARED_LIMIT_PROOFS on a simulator.
    @MainActor private func findList(_ view: UIView) -> UIScrollView? {
        if let list = view as? UIScrollView, list.contentSize.height > list.bounds.height { return list }
        return view.subviews.lazy.compactMap { self.findList($0) }.first
    }

    @MainActor func testSharingLimitSurfaces() async throws {
        guard let path = ProcessInfo.processInfo.environment["SHARED_LIMIT_PROOFS"] else {
            throw XCTSkip("Visual proof requires an output directory.")
        }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let fixture = try Data(contentsOf: URL(fileURLWithPath: path + "/limits-fixtures.json"))
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: fixture) as? [String: Any])
        let samples = try XCTUnwrap(root["decisions"] as? [String: [String: Any]])
        let imports = try XCTUnwrap(root["imports"] as? [String: Any])
        let exports = try XCTUnwrap(root["exports"] as? [String: Any])
        let defaults = try decoder.decode(SharedLimitDefaults.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(root["defaults"])))
        let received = try decoder.decode(SharedLimitSnapshot.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(imports["maya"])))
        let offered = try decoder.decode(SharedLimitSnapshot.self, from: JSONSerialization.data(withJSONObject: XCTUnwrap(exports["rob"])))
        func reply(_ state: String) throws -> SharedDecision {
            let block = try XCTUnwrap(samples[state])
            return try decision {
                $0.merge(block) { _, value in value }
                $0["source"] = ["height": 2160, "hdr": "dolby_vision"]
                $0["delivered_dynamic_range"] = "hdr10"
            }
        }
        let original = SharedPlayVerdict.make(try reply("original"), server: "Rob’s Cinema")
        let limited = SharedPlayVerdict.make(try reply("limited"), server: "Maya’s Cinema")
        let link = SharedPlayVerdict.make(try reply("link_bound"), server: "Tom’s Cinema")
        let refused = SharedPlayVerdict.failure("sharing_limits_not_offered", server: "Dana’s Cinema")
        let playback = try reply("limited")
        Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer")
        let context = try await fetch(base)
        let subject = SharedPlaybackSubject(context: context, title: "Harbour Lights", resumeMs: 0, watchSequence: 0)
        let plan = try SharedPlaybackPlan.make(subject: subject, decision: playback,
                                               caps: Caps.snapshot(displayPeak: .auto).document, quality: .auto)
        let choices = EncoreSharedChoices.quality(plan) { _ in }
        XCTAssertTrue(choices.first(where: { $0.id == PlaybackQuality.original.rawValue })?.unavailable == true)
        XCTAssertTrue(choices.first(where: { $0.id == PlaybackQuality.p2160.rawValue })?.unavailable == true)
        XCTAssertFalse(try XCTUnwrap(choices.first(where: { $0.id == PlaybackQuality.p720.rawValue })).unavailable)
        XCTAssertFalse(try XCTUnwrap(choices.first).unavailable)
        let info = plan.sharingInfo(server: "Maya’s Cinema")
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.windowLevel = .alert + 1
        defer { window.isHidden = true; window.rootViewController = nil }
        #if os(tvOS)
        let device = "tv"
        #else
        let device = UIDevice.current.userInterfaceIdiom == .pad ? "tablet" : "phone"
        #endif
        for style in [UIUserInterfaceStyle.dark, .light] {
            let palette = style == .dark ? "dark" : "light"
            let routes: [[SharedPlayVerdict?]] = [[], [], [], [original, limited], [], [], [link], [refused, nil, .failure(nil, server: "Rob")]]
            for (i, answers) in routes.enumerated() {
                let screen = i + 1
                let sample = screen == 2 ? offered : received
                let root = SharedLimitReviewSurface(screen: screen, imported: sample,
                                                    cases: answers, values: defaults, draft: sample.limits ?? .init(),
                                                    choices: choices, info: info)
                    .environmentObject(RemoteNavigationCoordinator())
                    .tint(Palette.accent)
                    .environment(\.colorScheme, style == .dark ? .dark : .light)
                let controller = UIHostingController(rootView: root)
                controller.overrideUserInterfaceStyle = style
                window.rootViewController = controller
                window.makeKeyAndVisible()
                try await Task.sleep(for: .milliseconds(450))
                let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                    window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
                }
                let file = "\(path)/\(device)-\(screen)-\(palette).png"
                try XCTUnwrap(image.pngData()).write(to: URL(fileURLWithPath: file))
                if [1, 2, 3, 6].contains(screen), let list = findList(window), list.contentSize.height > list.bounds.height {
                    list.setContentOffset(CGPoint(x: 0, y: list.contentSize.height - list.bounds.height + list.adjustedContentInset.bottom), animated: false)
                    try await Task.sleep(for: .milliseconds(350))
                    let lower = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                        window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
                    }
                    let more = "\(path)/\(device)-\(screen)b-\(palette).png"
                    try XCTUnwrap(lower.pngData()).write(to: URL(fileURLWithPath: more))
                }
            }
        }
    }
}
#endif
