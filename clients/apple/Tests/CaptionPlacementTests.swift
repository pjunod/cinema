import AVFoundation
import UIKit
import XCTest
@testable import plurx

@MainActor
final class CaptionPlacementTests: XCTestCase {
    func testTwoLinesMoveTogetherAndReturnOnExpansionWithoutRescheduling() throws {
        let surface = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 960, height: 600))
        let item = AVPlayerItem(asset: AVMutableComposition())
        let cue = CaptionCue(cueId: "two", startMs: 0, endMs: 5000, text: "One line\nAnother line")
        surface.applyCaptionWindow(.init(revision: 1, baseMs: 0, offsetMs: 0, cues: [cue]), to: item)
        let parent = try XCTUnwrap(surface.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.first)
        let text = try XCTUnwrap(parent.sublayers?.first as? CATextLayer)
        let scope = CGRect(x: 0, y: 100, width: 960, height: 400)
        surface.layoutCaptions(videoRect: scope)
        XCTAssertEqual(parent.frame, surface.bounds)
        XCTAssertGreaterThanOrEqual(text.frame.minY, scope.maxY)
        XCTAssertTrue(surface.bounds.contains(text.frame))
        let height = text.frame.height
        XCTAssertGreaterThan(height, 50)

        let narrowBar = CGRect(x: 0, y: 40, width: 960, height: 520)
        surface.layoutCaptions(videoRect: narrowBar)
        XCTAssertTrue(narrowBar.contains(text.frame))
        XCTAssertEqual(text.frame.height, height)
        surface.layoutCaptions(videoRect: surface.bounds)
        XCTAssertTrue(surface.bounds.contains(text.frame))
        XCTAssertGreaterThan(text.frame.maxY, narrowBar.maxY)
        XCTAssertTrue(parent.sublayers?.first === text)
        XCTAssertNotNil(text.animation(forKey: "caption-visibility"))
    }

    func testWrappedTextAndAccessibilityFontsMustFitAboveSafeEdge() {
        let node = CATextLayer()
        let safeArea = CGRect(x: 30, y: 0, width: 350, height: 360)
        let video = CGRect(x: 0, y: 40, width: 400, height: 270)
        func place(_ text: String, _ category: UIContentSizeCategory) {
            CaptionPlacement.layout(node, text: text, video: video, safeArea: safeArea,
                                    traits: UITraitCollection(preferredContentSizeCategory: category), displayScale: 2)
        }
        place("Small", .large)
        XCTAssertGreaterThanOrEqual(node.frame.minY, video.maxY)
        XCTAssertTrue(safeArea.contains(node.frame))
        let single = node.frame.height
        place(String(repeating: "Wrapped words ", count: 6), .large)
        XCTAssertGreaterThan(node.frame.height, single * 2)
        XCTAssertTrue(video.contains(node.frame))
        place("Large\nCaptions", .accessibilityExtraExtraLarge)
        XCTAssertGreaterThan(node.frame.height, 50)
        XCTAssertTrue(video.contains(node.frame))
        XCTAssertTrue(safeArea.contains(node.frame))
    }

    func testUnknownVideoClearsLayoutAndDarkFullRasterCannotSupplyABar() {
        let node = CATextLayer()
        let screen = CGRect(x: 0, y: 0, width: 1280, height: 720)
        for rect in [screen, CGRect.zero, .null] {
            CaptionPlacement.layout(node, text: "Even in darkness", video: rect, safeArea: screen,
                                    traits: UITraitCollection(preferredContentSizeCategory: .large), displayScale: 2)
            if rect == screen {
                XCTAssertTrue(screen.contains(node.frame))
                XCTAssertLessThan(node.frame.maxY, screen.maxY)
            } else {
                XCTAssertEqual(node.frame, .zero)
            }
        }
    }

    func testBitmapDefaultsPreserveAuthoredPixelsAndInvalidValuesAreNeutral() async throws {
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let image = try pixel()
        for value in [nil, 100, -70] as [Int?] {
            defaults.set(value, forKey: PGSAppearance.brightnessKey)
            defaults.set(value, forKey: PGSAppearance.saturationKey)
            let result = try await PGSAppearance(defaults: defaults).adjusted(image)
            XCTAssertTrue(result === image)
        }
    }

    func testBitmapGainAndDesaturationPreserveAlphaInLinearLight() async throws {
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(50, forKey: PGSAppearance.brightnessKey)
        defaults.set(0, forKey: PGSAppearance.saturationKey)
        let result = try await PGSAppearance(defaults: defaults).adjusted(pixel())
        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB))
        let context = try XCTUnwrap(CGContext(data: nil, width: 1, height: 1, bitsPerComponent: 8,
            bytesPerRow: 4, space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.draw(result, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        let rgba = try XCTUnwrap(context.data).assumingMemoryBound(to: UInt8.self)
        // Half-opaque red at half gain has linear gray 0.1063. In premultiplied
        // sRGB that is about 46 per channel. Code-value gain would be darker.
        for index in 0..<3 { XCTAssertEqual(Int(rgba[index]), 46, accuracy: 2) }
        XCTAssertEqual(Int(rgba[3]), 128, accuracy: 1)
    }

    private func pixel() throws -> CGImage {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.preferredRange = .standard
        let rect = CGRect(x: 0, y: 0, width: 1, height: 1)
        return try XCTUnwrap(UIGraphicsImageRenderer(bounds: rect, format: format).image { context in
            UIColor.red.withAlphaComponent(0.5).setFill()
            context.fill(rect)
        }.cgImage)
    }
}
