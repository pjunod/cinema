import UIKit
import XCTest
@testable import plurx

@MainActor
final class ScrubPreviewTests: XCTestCase {
    private func manifest(ready: Int = 720, generation: String = "00112233aabbccdd") -> ScrubManifest {
        ScrubManifest(generation: generation, intervalMs: 10_000, tileWidth: 320, tileHeight: 180,
                      columns: 5, rows: 5, tileCount: 720, readyTiles: ready)
    }

    private static let jpeg = UIGraphicsImageRenderer(size: CGSize(width: 10, height: 10))
        .jpegData(withCompressionQuality: 0.5) { $0.fill(CGRect(x: 0, y: 0, width: 10, height: 10)) }

    private func settle(_ until: @MainActor () -> Bool) async throws {
        for _ in 0..<200 where !until() { try await Task.sleep(nanoseconds: 5_000_000) }
        XCTAssertTrue(until())
    }

    func testTheServersManifestDecodesAndMapsAPositionToOneCell() throws {
        let body = Data("""
        {"generation":"00112233aabbccdd","interval_ms":10000,"tile_width":320,"tile_height":180,
         "columns":5,"rows":5,"tile_count":720,"ready_tiles":720}
        """.utf8)
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let manifest = try decoder.decode(ScrubManifest.self, from: body)
        XCTAssertEqual(manifest, self.manifest())
        XCTAssertEqual(manifest.cell(atMs: 0), .init(sheet: 0, column: 0, row: 0))
        XCTAssertEqual(manifest.cell(atMs: 69_999), .init(sheet: 0, column: 1, row: 1))
        XCTAssertEqual(manifest.cell(atMs: 7_200_000), .init(sheet: 28, column: 4, row: 3))
    }

    func testAnUnmadeTileAndAnEmptyOrBrokenManifestDrawNothing() {
        XCTAssertNil(manifest(ready: 25).cell(atMs: 250_000))
        XCTAssertNotNil(manifest(ready: 25).cell(atMs: 249_999))
        XCTAssertNil(manifest(ready: 0).cell(atMs: 0))
        XCTAssertNil(manifest(generation: "../x").cell(atMs: 0))
    }

    func testAFastScrubLoadsOneSheetAtATimeAndThenOnlyTheLastPlace() async throws {
        var asked: [Int] = []
        var release: CheckedContinuation<Void, Never>?
        let previews = ScrubPreviews()
        let manifest = manifest()
        previews.open(.init(key: "7", manifest: { manifest }, sheet: { _, index in
            await MainActor.run { asked.append(index) }
            if index == 0 { await withCheckedContinuation { release = $0 } }
            return Self.jpeg
        }))
        try await settle { previews.manifest != nil }
        for position in stride(from: 0, through: 7_000_000, by: 50_000) { previews.consider(position) }
        try await settle { release != nil }
        XCTAssertEqual(asked, [0])
        release?.resume()
        try await settle { previews.sheets[28] != nil }
        XCTAssertEqual(asked, [0, 28])
    }

    func testAFailedSheetIsLeftAloneForAWhile() async throws {
        var asked = 0
        var clock = Date()
        let previews = ScrubPreviews(now: { clock })
        let manifest = manifest()
        previews.open(.init(key: "7", manifest: { manifest }, sheet: { _, _ in
            await MainActor.run { asked += 1 }
            throw APIError.badURL
        }))
        try await settle { previews.manifest != nil }
        previews.consider(0)
        try await settle { asked == 1 }
        try await Task.sleep(nanoseconds: 50_000_000)
        previews.consider(1)
        try await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertEqual(asked, 1)
        clock += ScrubPreviews.retryAfter
        previews.consider(2)
        try await settle { asked == 2 }
    }

    func testTheNextFileStartsWithNothingOfTheLast() async throws {
        let previews = ScrubPreviews()
        let manifest = manifest()
        previews.open(.init(key: "7", manifest: { manifest }, sheet: { _, _ in Self.jpeg }))
        try await settle { previews.manifest != nil }
        previews.consider(0)
        try await settle { !previews.sheets.isEmpty }
        previews.open(.init(key: "8", manifest: { throw APIError.badURL }, sheet: { _, _ in Self.jpeg }))
        XCTAssertNil(previews.manifest)
        XCTAssertTrue(previews.sheets.isEmpty)
    }

    func testTheTipFollowsTheKnobAndStaysOverTheBar() {
        func centre(_ fraction: Double, bar: CGFloat = 1000) -> CGFloat {
            ScrubPreviewTip.centre(fraction: fraction, bar: bar, inset: 14, width: 200)
        }
        XCTAssertEqual(centre(0.5), 500)
        XCTAssertEqual(centre(0), 100)
        XCTAssertEqual(centre(1), 900)
        XCTAssertEqual(centre(0, bar: 150), 75, "a bar narrower than the tile keeps it centred")
    }

    func testAPreviewPathIsPartOfTheClosedFileGrammar() throws {
        let context = try PlaybackFileContext.local("7")
        XCTAssertEqual(try context.path("scrub-previews"), "/api/v1/files/7/scrub-previews")
        XCTAssertEqual(try context.path("scrub-previews/00112233aabbccdd/28"),
                       "/api/v1/files/7/scrub-previews/00112233aabbccdd/28")
        for bad in ["scrub-previews/", "scrub-previews/28", "scrub-previews/../28", "scrub-previews/00112233AABBCCDD/1"] {
            XCTAssertThrowsError(try context.path(bad), bad)
        }
        XCTAssertTrue(PlaybackFileContext.sharedAssetIndexIsCanonical("scrub-previews/00112233aabbccdd/28"))
        XCTAssertFalse(PlaybackFileContext.sharedAssetIndexIsCanonical("scrub-previews/00112233aabbccdd/028"))
        XCTAssertFalse(PlaybackFileContext.sharedAssetIndexIsCanonical("scrub-previews/00112233aabbccdd/4096"))
    }
}
