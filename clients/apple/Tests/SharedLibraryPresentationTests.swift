import XCTest
@testable import plurx

/// What the Shared libraries and sharing management screens say. The screens
/// once showed raw seconds, wire kinds and server ids; these pin the words.
final class SharedLibraryPresentationTests: XCTestCase {
    private func watch(position: Int64, duration: Int64?, watched: Bool = false) -> SharedLibraryWatch {
        SharedLibraryWatch(positionMs: position, durationMs: duration, watched: watched, sequence: 1, updatedAtMs: 1)
    }

    func testDurationsReadAsHoursAndMinutesNeverSeconds() {
        XCTAssertEqual(SharedLibraryCopy.duration(20_000), "under 1 min")
        XCTAssertEqual(SharedLibraryCopy.duration(48 * 60_000), "48 min")
        XCTAssertEqual(SharedLibraryCopy.duration(120 * 60_000), "2 hr")
        XCTAssertEqual(SharedLibraryCopy.duration(112 * 60_000 + 30_000), "1 hr 52 min")
        XCTAssertEqual(SharedLibraryCopy.duration(-5), "under 1 min")
    }

    func testPlayTitleOffersResumeOnlyForAPositionWorthResuming() {
        let hour: Int64 = 60 * 60_000
        XCTAssertEqual(SharedLibraryCopy.playTitle(nil, fileDurationMs: nil), "Play")
        XCTAssertEqual(SharedLibraryCopy.playTitle(watch(position: 2_000, duration: hour), fileDurationMs: nil), "Play")
        XCTAssertEqual(SharedLibraryCopy.playTitle(watch(position: 12 * 60_000, duration: hour), fileDurationMs: nil), "Resume · 48 min left")
        // The watch record has no length: the file's is used.
        XCTAssertEqual(SharedLibraryCopy.playTitle(watch(position: 12 * 60_000, duration: nil), fileDurationMs: Int(hour)), "Resume · 48 min left")
        // No length anywhere: still a resume, without a time.
        XCTAssertEqual(SharedLibraryCopy.playTitle(watch(position: 12 * 60_000, duration: nil), fileDurationMs: nil), "Resume")
        // The last five percent is finished, and watched is watched.
        XCTAssertEqual(SharedLibraryCopy.playTitle(watch(position: 58 * 60_000, duration: hour), fileDurationMs: nil), "Play")
        XCTAssertEqual(SharedLibraryCopy.playTitle(watch(position: 12 * 60_000, duration: hour, watched: true), fileDurationMs: nil), "Play")
    }

    func testProgressFractionStaysInRangeAndIsZeroWhenWatched() {
        XCTAssertEqual(SharedLibraryCopy.fraction(watch(position: 30, duration: 120), fileDurationMs: nil), 0.25, accuracy: 0.0001)
        XCTAssertEqual(SharedLibraryCopy.fraction(watch(position: 500, duration: 120), fileDurationMs: nil), 1)
        XCTAssertEqual(SharedLibraryCopy.fraction(watch(position: 30, duration: 120, watched: true), fileDurationMs: nil), 0)
        XCTAssertEqual(SharedLibraryCopy.fraction(watch(position: 30, duration: nil), fileDurationMs: nil), 0)
        XCTAssertEqual(SharedLibraryCopy.fraction(nil, fileDurationMs: 120), 0)
    }

    func testKindsBecomeWordsAPersonWouldUse() {
        XCTAssertEqual(SharedLibraryCopy.libraryKind("movies"), "Movies")
        XCTAssertEqual(SharedLibraryCopy.libraryKind("shows"), "TV shows")
        XCTAssertEqual(SharedLibraryCopy.libraryKind(""), "Library")
        XCTAssertEqual(SharedLibraryCopy.libraryKind("homevideo"), "Homevideo")
        XCTAssertEqual(SharedLibraryCopy.kind("series"), "Series")
        XCTAssertEqual(SharedLibraryCopy.childrenTitle("series"), "Seasons")
        XCTAssertEqual(SharedLibraryCopy.childrenTitle("season"), "Episodes")
        XCTAssertEqual(SharedLibraryCopy.childrenTitle("collection"), "Browse")
    }

    func testVersionLineNamesResolutionCodecContainerLengthAndSize() throws {
        let json = """
        {"file_base":"b","file_id":"1","revision":"r","reference":{"item":{"import_id":"i","server_id":"s","catalogue_epoch":"c","library_id":"1","item_id":"2"},"file_id":"1","revision":"r"},
         "size":"19542000000","duration_ms":6720000,"container":"mkv","video_codec":"hevc","width":3840,"height":2160}
        """
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let file = try decoder.decode(SharedLibraryFile.self, from: Data(json.utf8))
        let line = SharedLibraryCopy.version(file)
        XCTAssertTrue(line.hasPrefix("4K · HEVC · MKV · 1 hr 52 min · "), line)
        XCTAssertTrue(line.hasSuffix("GB"), line)
        XCTAssertFalse(line.contains("seconds"))
        XCTAssertEqual(SharedLibraryCopy.pills(file), ["4K", "HEVC"])
        XCTAssertEqual(SharedLibraryCopy.pills(nil), [])
    }

    func testSizeIgnoresWhatIsNotAByteCount() {
        XCTAssertNil(SharedLibraryCopy.size("0"))
        XCTAssertNil(SharedLibraryCopy.size("many"))
        XCTAssertNotNil(SharedLibraryCopy.size("1500000000"))
    }

    func testServerStatusIsAWordAnIconAndARoleTogether() {
        XCTAssertEqual(SharedLibraryCopy.status(availability: "online", failed: false).label, "Online")
        XCTAssertEqual(SharedLibraryCopy.status(availability: "online", failed: false).role, .ok)
        XCTAssertEqual(SharedLibraryCopy.status(availability: "busy", failed: false).label, "Busy")
        XCTAssertEqual(SharedLibraryCopy.status(availability: "unavailable", failed: false).label, "Unreachable")
        // A server whose libraries could not be read is unreachable whatever it last reported.
        XCTAssertEqual(SharedLibraryCopy.status(availability: "online", failed: true).role, .warn)
    }

    func testHubSubtitleCountsServers() {
        XCTAssertEqual(SharedLibraryCopy.hubSubtitle(sources: 1), "From 1 other server")
        XCTAssertEqual(SharedLibraryCopy.hubSubtitle(sources: 2), "From 2 other servers")
        XCTAssertEqual(SharedLibraryCopy.sourceName(""), "Another server")
        XCTAssertEqual(SharedLibraryCopy.initial("den server"), "D")
    }

    func testSharingStatesAndPairingCodeReadPlainly() {
        XCTAssertEqual(SharedSharingCopy.state("active").label, "Connected")
        XCTAssertEqual(SharedSharingCopy.state("pending").label, "Waiting for approval")
        XCTAssertEqual(SharedSharingCopy.state("revoked").role, .danger)
        XCTAssertEqual(SharedSharingCopy.state("odd").label, "Odd")
        XCTAssertEqual(SharedSharingCopy.grouped("ABCD1234EFGH5678"), "ABCD 1234 EFGH 5678")
        XCTAssertEqual(SharedSharingCopy.grouped("ABCDE"), "ABCD E")
        XCTAssertEqual(SharedSharingCopy.grouped(""), "")
    }
}
