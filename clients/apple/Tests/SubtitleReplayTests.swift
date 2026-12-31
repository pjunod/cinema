import XCTest
@testable import plurx

final class SubtitleReplayTests: XCTestCase {
    private typealias Object = [String: Any]

    private func fixture() throws -> Object {
        let url = try XCTUnwrap(
            Bundle(for: SubtitleReplayTests.self).url(
                forResource: "subtitle-replay-cases",
                withExtension: "json"
            )
        )
        return try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? Object)
    }

    private func cases(_ key: String) throws -> [Object] {
        try XCTUnwrap(fixture()[key] as? [Object], key)
    }

    /// nil for JSON null; a missing key or a wrong type fails.
    private func optional<T>(_ object: Object, _ key: String, _ context: String) throws -> T? {
        let value = try XCTUnwrap(object[key], "\(context): missing \(key)")
        if value is NSNull { return nil }
        return try XCTUnwrap(value as? T, "\(context): bad \(key)")
    }

    private func cues(_ pairs: [[Int]]) -> [SubtitleReplayCue] {
        pairs.map { SubtitleReplayCue(startMs: $0[0], endMs: $0[1]) }
    }

    func testFixtureHasCases() throws {
        for key in ["snap", "vtt", "pick", "sessions"] {
            XCTAssertFalse(try cases(key).isEmpty, "no \(key) cases")
        }
    }

    func testConstantsAndLabelsMatchFixture() throws {
        let fixture = try fixture()
        XCTAssertEqual(fixture["constants"] as? [String: Int], [
            "replay_ms": SubtitleReplayRules.replayMs,
            "max_snap_back_ms": SubtitleReplayRules.maxSnapBackMs,
            "min_position_ms": SubtitleReplayRules.minPositionMs,
            "hold_ms": SubtitleReplayRules.holdMs,
            "chip_ms": SubtitleReplayRules.chipMs,
        ])
        let labels = try XCTUnwrap(fixture["labels"] as? Object)
        XCTAssertEqual(labels["button"] as? String, SubtitleReplayRules.buttonLabel)
        XCTAssertEqual(labels["pill"] as? [String: String], [
            "temporary": SubtitleReplayRules.temporaryPillLabel,
            "already_on": SubtitleReplayRules.alreadyOnPillLabel,
            "unavailable": SubtitleReplayRules.unavailablePillLabel,
        ])
    }

    func testSnapCases() throws {
        for item in try cases("snap") {
            let name = try XCTUnwrap(item["name"] as? String)
            let pairs: [[Int]]? = try optional(item, "cues", name)
            XCTAssertEqual(
                SubtitleReplayRules.snap(
                    targetMs: try XCTUnwrap(item["target_ms"] as? Int, name),
                    cues: pairs.map(cues)
                ),
                try XCTUnwrap(item["expect_ms"] as? Int, name),
                name
            )
        }
    }

    func testVTTCases() throws {
        for item in try cases("vtt") {
            let name = try XCTUnwrap(item["name"] as? String)
            XCTAssertEqual(
                SubtitleReplayRules.cueTimes(fromWebVTT: try XCTUnwrap(item["text"] as? String, name)),
                cues(try XCTUnwrap(item["expect"] as? [[Int]], name)),
                name
            )
        }
    }

    func testPickCases() throws {
        let kinds: [String: SubtitleReplayTrack.Kind] = ["text": .text, "overlay": .overlay, "burn": .burn]
        for item in try cases("pick") {
            let name = try XCTUnwrap(item["name"] as? String)
            let tracks = try XCTUnwrap(item["tracks"] as? [Object], name).map { track in
                SubtitleReplayTrack(
                    index: try XCTUnwrap(track["index"] as? Int, name),
                    language: try optional(track, "language", name),
                    forced: try XCTUnwrap(track["forced"] as? Bool, name),
                    kind: try XCTUnwrap((track["kind"] as? String).flatMap { kinds[$0] }, name)
                )
            }
            XCTAssertEqual(
                SubtitleReplayRules.pick(
                    tracks: tracks,
                    preferred: try optional(item, "preferred", name),
                    audio: try optional(item, "audio", name)
                ),
                try optional(item, "expect", name),
                name
            )
        }
    }

    func testSessionCases() throws {
        let subtitles: [String: SubtitleReplaySession.Subtitles] = [
            "temporary": .temporary, "already_on": .alreadyOn, "unavailable": .unavailable,
        ]
        let pills: [String: String] = [
            "temporary": SubtitleReplayRules.temporaryPillLabel,
            "already_on": SubtitleReplayRules.alreadyOnPillLabel,
            "unavailable": SubtitleReplayRules.unavailablePillLabel,
        ]
        for item in try cases("sessions") {
            let name = try XCTUnwrap(item["name"] as? String)
            var session = SubtitleReplaySession()
            for (number, step) in try XCTUnwrap(item["steps"] as? [Object], name).enumerated() {
                let context = "\(name), step \(number)"
                var begin: SubtitleReplaySession.Begin?
                var result: SubtitleReplaySession.PositionResult?
                switch try XCTUnwrap(step["op"] as? String, context) {
                case "begin":
                    let pairs: [[Int]]? = try optional(step, "cues", context)
                    begin = session.begin(
                        positionMs: try XCTUnwrap(step["position_ms"] as? Int, context),
                        captionsOn: try XCTUnwrap(step["captions_on"] as? Bool, context),
                        candidate: try optional(step, "candidate", context),
                        cues: pairs.map(cues)
                    )
                case "position":
                    result = session.position(try XCTUnwrap(step["ms"] as? Int, context))
                case "user_subtitle_change":
                    session.userChangedSubtitles()
                case "enable_failed":
                    session.enableFailed()
                case "reset":
                    session.reset()
                case let op:
                    XCTFail("\(context): unknown op \(op)")
                }

                let expect = try XCTUnwrap(step["expect"] as? Object, context)
                for key in expect.keys {
                    switch key {
                    case "seek_ms":
                        let got = try XCTUnwrap(begin, context)
                        XCTAssertEqual(got.seekToMs, try optional(expect, key, context), "\(context): \(key)")
                    case "enable":
                        let got = try XCTUnwrap(begin, context)
                        XCTAssertEqual(got.enableTrack, try optional(expect, key, context), "\(context): \(key)")
                    case "ended":
                        let got = try XCTUnwrap(result, context)
                        XCTAssertEqual(got.ended, try optional(expect, key, context), "\(context): \(key)")
                    case "disable":
                        let got = try XCTUnwrap(result, context)
                        XCTAssertEqual(got.disableSubtitles, try optional(expect, key, context), "\(context): \(key)")
                    case "active":
                        XCTAssertEqual(session.isActive, try optional(expect, key, context), "\(context): \(key)")
                    case "origin_ms":
                        XCTAssertEqual(session.state?.originMs, try optional(expect, key, context), "\(context): \(key)")
                    case "start_ms":
                        XCTAssertEqual(session.state?.startMs, try optional(expect, key, context), "\(context): \(key)")
                    case "subtitles":
                        let word: String = try XCTUnwrap(expect[key] as? String, context)
                        XCTAssertEqual(session.state?.subtitles, try XCTUnwrap(subtitles[word], context), "\(context): \(key)")
                        XCTAssertEqual(session.pillLabel, pills[word], "\(context): pill")
                    default:
                        XCTFail("\(context): unknown expectation \(key)")
                    }
                }
                if !session.isActive {
                    XCTAssertNil(session.pillLabel, "\(context): pill while idle")
                }
            }
        }
    }
}
