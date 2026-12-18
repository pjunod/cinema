import XCTest
@testable import plurx

/// `delivered_hdr10plus` is the sibling of `delivered_dolby_vision_profile`:
/// the grade stays `"hdr10"` and the attribute decides whether the label is
/// HDR10 or HDR10+.
final class HDR10PlusDeliveryTests: XCTestCase {
    private func badge(hdr: String = "hdr10", format: String? = "HDR10+", plus: String?) -> PlayerMetadataBadge? {
        PlayerView.dynamicRangeBadge(hdr: hdr, hdrFormat: format, delivered: "hdr10",
                                     displayHDR: true, deliveredHDR10Plus: plus)
    }

    func testCopiedKeepsHDR10PlusWithNoChange() {
        for word in ["copied", "carried"] {
            let b = badge(plus: word)
            XCTAssertEqual(b?.mark, "HDR10+")
            XCTAssertNil(b?.renderedMark)
            XCTAssertEqual(b?.dimmed, false)
        }
    }

    func testNotCarriedShowsHDR10PlusToHDR10() {
        let b = badge(plus: "not_carried")
        XCTAssertEqual(b?.displayMark, "HDR10+ → HDR10")
        XCTAssertEqual(b?.dimmed, true)
        XCTAssertEqual(b?.accessibilityLabel, "HDR10+, playing as HDR10")
    }

    func testGeneratedOnDolbyVisionSourceDeliversHDR10Plus() {
        let b = PlayerView.dynamicRangeBadge(
            hdr: "dolby_vision", hdrFormat: "Dolby Vision · Profile 8", delivered: "hdr10",
            displayHDR: true, deliveredHDR10Plus: "generated")
        XCTAssertEqual(b?.renderedMark, "HDR10+")
        XCTAssertEqual(b?.mark, "DV P8")
        XCTAssertEqual(b?.accessibilityLabel, "Dolby Vision, playing as HDR10+")
    }

    func testAbsentIsTodaysBadge() {
        let b = badge(plus: nil)
        XCTAssertEqual(b?.mark, "HDR10+")
        XCTAssertNil(b?.renderedMark)
        XCTAssertEqual(b?.dimmed, false)
        let dv = PlayerView.dynamicRangeBadge(
            hdr: "dolby_vision", hdrFormat: "Dolby Vision · Profile 8", delivered: "hdr10", displayHDR: true)
        XCTAssertEqual(dv?.renderedMark, "HDR10")
    }

    func testUnknownStringIsAbsent() {
        XCTAssertNil(DynamicRange.hdr10PlusDelivery("surprise"))
        XCTAssertNil(DynamicRange.hdr10PlusDelivery(nil))
        let b = badge(plus: "surprise")
        XCTAssertNil(b?.renderedMark)
        XCTAssertEqual(b?.dimmed, false)
        XCTAssertEqual(DynamicRange.deliveredShortLabel("hdr10", hdr10Plus: "surprise"), "HDR10")
    }

    func testControlGradeIsUntouchedAndWireDecodes() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let decision = try decoder.decode(Decision.self, from: Data(#"""
        {"file_id":1,"method":"remux","play_url":"/d","delivered_dynamic_range":"hdr10","delivered_hdr10plus":"copied"}
        """#.utf8))
        XCTAssertEqual(decision.deliveredDynamicRange, "hdr10")
        XCTAssertEqual(decision.deliveredHdr10Plus, "copied")
        let session = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"s","playlist_url":"/m","delivered_dynamic_range":"hdr10"}
        """#.utf8))
        XCTAssertNil(session.deliveredHdr10Plus)
        let sent = try decoder.decode(SentStream.self, from: Data(#"""
        {"session":{"kind":"hls","id":"s"},"video":{"dynamic_range":{"value":"hdr10","basis":"planned"},"hdr10plus":{"value":"not_carried","basis":"sampled"}}}
        """#.utf8))
        XCTAssertEqual(sent.video?.hdr10plus?.value, "not_carried")
    }

    func testSentColumnComposesTheMark() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        func range(_ plus: String?) throws -> (source: String?, sent: String?) {
            let extra = plus.map { #","hdr10plus":{"value":"\#($0)","basis":"planned"}"# } ?? ""
            let sent = try decoder.decode(SentStream.self, from: Data(#"""
            {"session":{"kind":"hls","id":"s"},"packaging":{"value":"hls","basis":"planned"},"video":{"dynamic_range":{"value":"hdr10","basis":"planned"}\#(extra)}}
            """#.utf8))
            let source = PlaybackSourceFacts(dynamicRange: "hdr10", hdr10Plus: true)
            let cmp = PlaybackComparison.picture(kind: .transcode, source: source, sent: sent)
            return (cmp?.row("Range")?.source, cmp?.row("Range")?.sent)
        }
        let copied = try range("copied")
        XCTAssertEqual(copied.source, "HDR10+")
        XCTAssertEqual(copied.sent, "HDR10+")
        let dropped = try range("not_carried")
        XCTAssertEqual(dropped.source, "HDR10+")
        XCTAssertEqual(dropped.sent, "HDR10")
        // No answer: HDR10 against HDR10, exactly as before the field.
        let absent = try range(nil)
        XCTAssertEqual(absent.source, "HDR10")
        XCTAssertEqual(absent.sent, "HDR10")
    }
}
