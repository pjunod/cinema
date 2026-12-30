import XCTest
@testable import plurx

@MainActor
final class EncoreMediaFactsTests: XCTestCase {
    func testCompactProfilesKeepTheDeliveredGradeSeparate() {
        for profile in ["5", "7", "8", "8.1"] {
            let full = "Dolby Vision · Profile " + profile + " (HDR10-compatible)"
            XCTAssertEqual(EncoreTitleFacts.compact(full), "DVP" + profile)
            let suffix = ["7", "8.1"].contains(profile) ? " (HDR10-compatible)" : ""
            XCTAssertEqual(EncoreTitleFacts.spoken("DVP" + profile), "Dolby Vision Profile " + profile + suffix)
        }
        let hlg = "Dolby Vision · Profile 8 (HLG-compatible)"
        XCTAssertEqual(EncoreTitleFacts.spoken("DVP8 → HDR10", sourceFormat: hlg), hlg + ", playing as HDR10")
        XCTAssertEqual(EncoreTitleFacts.compact("Dolby Vision"), "DV")
        XCTAssertEqual(EncoreTitleFacts.compact("HDR10+"), "HDR10+")
        let badge = PlayerMetadataBadge(kind: .dynamicRange, tone: .dolbyVision, mark: "DV P7",
            accessibilityLabel: "Dolby Vision, playing as Dolby Vision Profile 8", renderedMark: "DV P8")
        XCTAssertEqual(EncorePlayerText.pills([badge]), ["DVP7 → DVP8"])
    }

    func testVersionFactsKeepNameAndUseDecimalUnits() {
        var file = MediaFile(id: 1, filename: "Feature.mkv", size: 83_600_000_000, videoCodec: "hevc",
                             dvProfile: 8, dvBlCompatId: 1, bitrate: 56_600_000)
        XCTAssertEqual(EncoreTitleFacts.compact("Dolby Vision", file: file), "DVP8.1")
        XCTAssertEqual(EncoreTitleFacts.versionDetail(file), "83.6 GB · 56.6 Mb/s · HEVC · Feature.mkv")
        file.dvProfile = nil
        file.dvBlCompatId = nil
        file.hdr = "sdr"
        let item = Item(id: 1, kind: "movie", title: "Feature")
        XCTAssertTrue(EncoreTitleFacts.versionPills(item, file: file).contains("SDR"))
        file.hdr = nil
        XCTAssertFalse(EncoreTitleFacts.versionPills(item, file: file).contains("SDR"))
        file.size = 0
        file.bitrate = nil
        XCTAssertEqual(EncoreTitleFacts.fileStats(file), "— · —")
    }
}
