import XCTest
@testable import plurx

@MainActor
final class EncoreSubtitleSettingsTests: XCTestCase {
    /// A choice made while another is being saved goes out against the new
    /// revision, not the one the server has already replaced.
    func testALaterChoiceKeepsItsValuesOnTheNewRevision() {
        func settings(revision: String, download: Bool, quality: String) -> AISubtitleSettings {
            AISubtitleSettings(version: 1, revision: revision, downloadMatch: download, translateText: false, fromAudio: true,
                               aheadOfTime: false, who: "everyone", quality: quality, readiness: nil)
        }
        let merged = settings(revision: "2", download: true, quality: "fast")
            .keepingChoices(of: settings(revision: "1", download: false, quality: "best"))
        XCTAssertEqual(merged.revision, "2")
        XCTAssertFalse(merged.downloadMatch)
        XCTAssertEqual(merged.quality, "best")
        XCTAssertTrue(merged.fromAudio)
    }

    func testTheSavedLanguageIsAlwaysOffered() {
        let offered = EncoreSubtitleSettings.languages(including: "swe")
        XCTAssertTrue(offered.contains { $0.id == "swe" })
        XCTAssertEqual(offered.count, Set(offered.map(\.id)).count)
        XCTAssertEqual(EncoreSubtitleSettings.languages(including: "eng").count, offered.count - 1)
    }
}
