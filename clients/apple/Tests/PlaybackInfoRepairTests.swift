import XCTest
@testable import plurx

/// Playback info draws what was measured or reported, never a stand-in.
@MainActor
final class PlaybackInfoRepairTests: XCTestCase {
    func testSentFrameAndFormatCarryNoConstant() throws {
        let view = PlaybackStatsView(controller: PlayerController(), title: "Title",
                                     mode: .constant(.details), onDismiss: {})
        for id in ["stream_frame", "stream_format"] {
            let fact = try XCTUnwrap(view.presentationFacts.first { $0.id == id }, id)
            // Both rows are `always` in the contract, so with no value of
            // their own they follow the no-value rule.
            XCTAssertEqual(fact.value, "Not reported", id)
            XCTAssertFalse(fact.note?.contains("No verified") == true, id)
        }
    }

    func testInterruptionsReportTheTotalOnly() {
        XCTAssertEqual(PlaybackStatsView.interruptionsText(accessLog: 2, player: 5)?.text, "2")
        XCTAssertEqual(PlaybackStatsView.interruptionsText(accessLog: nil, player: 3)?.text, "3")
        XCTAssertEqual(PlaybackStatsView.interruptionsText(accessLog: 0, player: nil)?.text, "0")
        XCTAssertNil(PlaybackStatsView.interruptionsText(accessLog: nil, player: nil))
    }

    func testDetailsListsEveryFieldThatBelongsToIt() {
        let facts = applePlaybackInfoFields.map { PlaybackStatsView.fact($0, value: "reading") }
        let groups = Set(facts.map(\.group))
        for mode in [PlaybackStatsMode.details, .debug] {
            let listed = groups.flatMap { PlaybackInfoPanel.ledgerRows(facts, group: $0, mode: mode) }
            XCTAssertEqual(Set(listed.map(\.id)),
                           Set(applePlaybackInfoFields.filter { $0.modes.contains(mode) }.map(\.id)),
                           mode.rawValue)
        }
        let details = groups.flatMap { PlaybackInfoPanel.ledgerRows(facts, group: $0, mode: .details) }
            .map(\.id)
        // In Details and not in Overview: the rows "not in Overview" used to hide.
        for id in ["dv_metadata", "display_target", "hdr10plus_metadata"] {
            XCTAssertTrue(details.contains(id), id)
        }
        XCTAssertFalse(details.contains("surface_history"))
    }

    func testEncodeSpeedDrawsTheActiveEncodeReading() throws {
        func reading(_ fields: String) throws -> String? {
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            let status = try decoder.decode(PlaybackSessionStatus.self,
                                            from: Data("{\"id\":\"s\"\(fields)}".utf8))
            return PlaybackStatsView.encodeSpeedText(status)?.text
        }
        XCTAssertEqual(try reading(#","active_encode_milli_realtime":1600"#), "1.60×")
        XCTAssertEqual(try reading(#","active_encode_milli_realtime":850,"recent_speed":3.0"#), "0.85×")
        XCTAssertEqual(try reading(#","recent_speed":2.5,"speed":1.0"#), "2.50×")
        XCTAssertEqual(try reading(#","speed":1.25"#), "1.25× (avg)")
        XCTAssertNil(try reading(""))
    }

    func testLiveTvDrawsAMeasurementOrNoRow() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let channel = LiveTvChannel(id: "7.1", guideNumber: "7.1", guideName: "Local", favorite: false,
                                    drm: false, support: "ready", hd: true, videoCodec: nil,
                                    audioCodec: nil, sourceFormat: nil)
        func facts(_ delivery: LiveTvDelivery?, events: [LiveTvAccessEventFacts]) -> [String: String] {
            let player = LiveTvPlayerFacts.from(events: events, behindEdgeSeconds: nil,
                                                bufferedSeconds: nil, attachedAt: nil, asOf: Date())
            let built = LiveTvStreamInfoPanel.facts(programme: .none, channel: channel, status: nil,
                                                    delivery: delivery, player: player)
            return Dictionary(built.map { ($0.id, $0.value) }, uniquingKeysWith: { first, _ in first })
        }
        let aspectRows = ["source_pixel_aspect", "source_display_aspect", "stream_pixel_aspect",
                          "frame_comparison", "aspect_comparison"]

        let bare = facts(nil, events: [])
        for id in aspectRows + ["stalls"] {
            XCTAssertNil(bare[id], id)
        }

        let wire = #"{"source":{"video_codec":"mpeg2video","width":704,"height":480,"sample_aspect_ratio":"40:33"},"output":{"container":"mpegts","video_codec":"h264","audio_codec":"ac3","width":704,"height":480,"audio_channels":2},"video_action":"encode","audio_action":"copy","packaging":"mpegts"}"#
        let delivery = try decoder.decode(LiveTvDelivery.self, from: Data(wire.utf8))
        let measured = facts(delivery, events: [
            LiveTvAccessEventFacts(observedBitrate: 8_000_000, droppedFrames: 0, stalls: 0),
        ])
        XCTAssertEqual(measured["source_pixel_aspect"], "40:33")
        XCTAssertEqual(measured["source_display_aspect"], "16:9")
        XCTAssertEqual(measured["frame_comparison"], "No resize planned")
        XCTAssertEqual(measured["stalls"], "0")
        // Nothing measures the output's pixel aspect, so neither row exists.
        XCTAssertNil(measured["stream_pixel_aspect"])
        XCTAssertNil(measured["aspect_comparison"])
    }
}
