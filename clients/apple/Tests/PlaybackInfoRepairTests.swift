import XCTest
@testable import plurx

/// Playback info draws what was measured or reported, never a stand-in.
@MainActor
final class PlaybackInfoRepairTests: XCTestCase {
    func testSentFrameAndFormatCarryNoConstant() {
        // With no player attached the panel has no reading for either row,
        // and no row stands in for the missing description.
        let source = PlayerPlaybackInfoSource(controller: PlayerController(), title: "Title", openedAt: Date())
        for id in ["stream_frame", "stream_format"] {
            XCTAssertNil(source.reading(id), id)
        }
        let document = PlaybackInfoModel.build(source.snapshot())
        let drawn = document.pages.flatMap { document.groups($0) }.flatMap(\.rows)
        XCTAssertFalse(drawn.contains { $0.value == "Not reported" || $0.value == "Unavailable" })
    }

    func testInterruptionsReportTheTotalOnly() {
        XCTAssertEqual(PlaybackStatsReadings.interruptionsText(accessLog: 2, player: 5)?.text, "2")
        XCTAssertEqual(PlaybackStatsReadings.interruptionsText(accessLog: nil, player: 3)?.text, "3")
        XCTAssertEqual(PlaybackStatsReadings.interruptionsText(accessLog: 0, player: nil)?.text, "0")
        XCTAssertNil(PlaybackStatsReadings.interruptionsText(accessLog: nil, player: nil))
    }

    func testDolbyVisionAndHdr10PlusReadingsAreDrawnOnPicture() {
        // Details once listed a row by "not in Overview" and hid these. Each
        // reading reaches the Picture page for every kind the contract names.
        for id in ["dv_metadata", "display_target", "hdr10plus_metadata"] {
            let kinds = PlaybackSessionKind.allCases.filter { ApplePlaybackInfoField.named(id)?.applies(to: $0) == true }
            XCTAssertFalse(kinds.isEmpty, id)
            for kind in kinds {
                let document = PlaybackInfoModel.build(PlaybackInfoSnapshot(
                    kind: kind, title: "Title", state: .playing,
                    method: MarqueePlaybackMethod.classify("Transcode"),
                    readings: [id: PlaybackInfoReading(value: "reading")]))
                XCTAssertTrue(document.pages.contains(.picture), "\(id) for \(kind)")
                let rows = document.groups(.picture).flatMap(\.rows)
                XCTAssertEqual(rows.first { $0.id == id }?.value, "reading", "\(id) for \(kind)")
            }
        }
    }

    func testEncodeSpeedDrawsTheActiveEncodeReading() throws {
        func reading(_ fields: String) throws -> String? {
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            let status = try decoder.decode(PlaybackSessionStatus.self,
                                            from: Data("{\"id\":\"s\"\(fields)}".utf8))
            return PlaybackStatsReadings.encodeSpeedText(status)?.text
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
        func readings(_ delivery: LiveTvDelivery?, events: [LiveTvAccessEventFacts]) -> [String: String] {
            let player = LiveTvPlayerFacts.from(events: events, behindEdgeSeconds: nil,
                                                bufferedSeconds: nil, attachedAt: nil, asOf: Date())
            let source = LiveTvPlaybackInfoSource(channel: channel, programmeTitle: nil, sessionId: nil,
                                                  status: nil, delivery: delivery, player: player,
                                                  state: .playing, audioRoute: nil)
            return source.snapshot().readings.mapValues(\.value)
        }
        let aspectRows = ["source_pixel_aspect", "source_display_aspect", "stream_pixel_aspect",
                          "frame_comparison", "aspect_comparison"]

        let bare = readings(nil, events: [])
        for id in aspectRows + ["stalls", "reason", "source_resolution", "decode_resolution", "subtitles"] {
            XCTAssertNil(bare[id], id)
        }
        XCTAssertFalse(bare.values.contains("Not reported"))
        XCTAssertFalse(bare.values.contains("Unavailable"))

        let wire = #"{"source":{"video_codec":"mpeg2video","width":704,"height":480,"sample_aspect_ratio":"40:33"},"output":{"container":"mpegts","video_codec":"h264","audio_codec":"ac3","width":704,"height":480,"audio_channels":2},"video_action":"encode","audio_action":"copy","packaging":"mpegts"}"#
        let delivery = try decoder.decode(LiveTvDelivery.self, from: Data(wire.utf8))
        let measured = readings(delivery, events: [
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
