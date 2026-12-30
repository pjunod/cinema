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

    func testOversizedCaptionRespectsPlaybackInfoUntilClosed() throws {
        let surface = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 960, height: 240))
        let item = AVPlayerItem(asset: AVMutableComposition())
        let lines = Array(repeating: "Caption", count: 24).joined(separator: "\n")
        let cue = CaptionCue(cueId: "tall", startMs: 0, endMs: 5000, text: lines)
        surface.applyCaptionWindow(.init(revision: 1, baseMs: 0, offsetMs: 0, cues: [cue]), to: item)
        let parent = try XCTUnwrap(surface.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.first)
        let text = try XCTUnwrap(parent.sublayers?.first as? CATextLayer)

        surface.applyCaptionClearance(0.25, items: [])
        let visible = CaptionClearance.region(videoRect: surface.bounds, bounds: surface.bounds, clearance: 0.25)
        surface.layoutCaptions(videoRect: visible)
        XCTAssertFalse(text.frame.isEmpty)
        XCTAssertTrue(visible.contains(text.frame))

        surface.applyCaptionClearance(0, items: [])
        surface.layoutCaptions(videoRect: surface.bounds)
        XCTAssertGreaterThan(text.frame.maxX, visible.maxX)
        XCTAssertTrue(surface.bounds.contains(text.frame))
    }

    func testWrappedTextAndAccessibilityFontsMustFitAboveSafeEdge() {
        let node = CATextLayer()
        let safeArea = CGRect(x: 30, y: 0, width: 350, height: 360)
        let video = CGRect(x: 0, y: 40, width: 400, height: 270)
        func place(_ text: String, _ category: UIContentSizeCategory) {
            CaptionPlacement.layout(node, text: text, video: video, raster: video, safeArea: safeArea,
                                    traits: UITraitCollection(preferredContentSizeCategory: category), displayScale: 2)
        }
        place("Small", .large)
        XCTAssertGreaterThanOrEqual(node.frame.minY, video.maxY)
        XCTAssertTrue(safeArea.contains(node.frame))
        let single = node.frame.height
        place(String(repeating: "Wrapped words ", count: 6), .large)
        XCTAssertGreaterThan(node.frame.height, single * 2)
        XCTAssertTrue(video.contains(node.frame))
        // Larger Text grows a caption only to its share of the picture, and
        // this one still overflows the 50-point bar.
        place("Standard\nCaptions\nHere", .large)
        let standard = node.frame.height
        place("Large\nCaptions\nHere", .accessibilityExtraExtraLarge)
        XCTAssertLessThanOrEqual(node.frame.height, max(standard, video.height / 4))
        XCTAssertGreaterThan(node.frame.height, safeArea.maxY - video.maxY)
        XCTAssertTrue(video.contains(node.frame))
        XCTAssertTrue(safeArea.contains(node.frame))
    }

    func testUnknownVideoClearsLayoutAndDarkFullRasterCannotSupplyABar() {
        let node = CATextLayer()
        let screen = CGRect(x: 0, y: 0, width: 1280, height: 720)
        for rect in [screen, CGRect.zero, .null] {
            CaptionPlacement.layout(node, text: "Even in darkness", video: rect, raster: rect, safeArea: screen,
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

extension CaptionPlacementTests {
    func testManualBitmapLayoutPreservesAuthoredGroupsAndAnchorsToCanvas() throws {
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let original = PGSAppearance(defaults: defaults)
        defaults.set(150, forKey: PGSAppearance.sizeKey)
        defaults.set(10, forKey: PGSAppearance.liftKey)
        let preferences = PGSAppearance(defaults: defaults)
        let destination = CGRect(x: 10, y: 20, width: 1000, height: 800)
        func frame(_ style: PGSAppearance, _ object: PGSOverlayObject, group: Bool = false) -> CGRect {
            let cue = PGSOverlayCue(id: "a", startMs: 0, endMs: 1000, canvasWidth: 1000, canvasHeight: 500,
                                    objects: group ? [object, object] : [object])
            return style.frame(for: object, in: cue, destination: destination)
        }
        let dialogue = PGSOverlayObject(image: "text", x: 300, y: 400, width: 400, height: 50)
        XCTAssertEqual(frame(original, dialogue), CGRect(x: 310, y: 570, width: 400, height: 50))
        func examples(y: Int) -> [PGSOverlayCue] {
            (0..<3).map { index in
                let object = PGSOverlayObject(image: "line-\(y)-\(index)", x: 300, y: y, width: 400, height: 50)
                return PGSOverlayCue(id: object.image, startMs: index * 1000, endMs: index * 1000 + 900,
                                     canvasWidth: 1000, canvasHeight: 500, objects: [object])
            }
        }
        var track = SubtitleTrack(index: 4, codec: "hdmv_pgs_subtitle", default: false, forced: true,
                                  text: false, overlay: PGSOverlayPolicy.protocolName)
        let cues = examples(y: 400)
        let authored = frame(original, dialogue)
        XCTAssertEqual(frame(preferences.layout(for: track, cues: cues), dialogue), authored)
        XCTAssertEqual(frame(preferences.layout(for: nil, cues: cues), dialogue), authored)
        track.forced = false
        for ambiguous in [[cues[0]], Array(repeating: cues[0], count: 4), cues + examples(y: 430)] {
            XCTAssertEqual(frame(preferences.layout(for: track, cues: ambiguous), dialogue), authored)
        }
        let adjusted = preferences.layout(for: track, cues: cues)
        XCTAssertEqual(frame(adjusted, dialogue), CGRect(x: 210, y: 495, width: 600, height: 75))
        XCTAssertEqual(frame(adjusted, dialogue, group: true), frame(original, dialogue))
        for sign in [
            PGSOverlayObject(image: "center sign", x: 300, y: 430, width: 400, height: 50),
            PGSOverlayObject(image: "left", x: 30, y: 400, width: 400, height: 50),
            PGSOverlayObject(image: "top", x: 300, y: 40, width: 400, height: 50),
            PGSOverlayObject(image: "art", x: 300, y: 380, width: 400, height: 120)
        ] {
            XCTAssertEqual(frame(adjusted, sign), frame(original, sign))
        }
        defaults.set(-5, forKey: PGSAppearance.liftKey)
        let wide = PGSOverlayObject(image: "wide", x: 100, y: 450, width: 800, height: 50)
        let clamped = frame(PGSAppearance(defaults: defaults).layout(for: track, cues: examples(y: 450)), wide)
        XCTAssertEqual(clamped.width, 1000)
        XCTAssertEqual(clamped.maxY, 670)
        XCTAssertEqual(clamped.width / clamped.height, 16)
    }

    private func raster(top: Int, bottom: Int, picture: UInt8 = 150, tenBit: Bool = false,
                        fullRange: Bool = false) throws -> CVPixelBuffer {
        let format: OSType = tenBit
            ? (fullRange ? kCVPixelFormatType_420YpCbCr10BiPlanarFullRange : kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange)
            : (fullRange ? kCVPixelFormatType_420YpCbCr8BiPlanarFullRange : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
        var raw: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 640, 360, format, nil, &raw), kCVReturnSuccess)
        let pixels = try XCTUnwrap(raw)
        XCTAssertEqual(CVPixelBufferLockBaseAddress(pixels, []), kCVReturnSuccess)
        defer { CVPixelBufferUnlockBaseAddress(pixels, []) }
        let base = try XCTUnwrap(CVPixelBufferGetBaseAddressOfPlane(pixels, 0))
        let pitch = CVPixelBufferGetBytesPerRowOfPlane(pixels, 0)
        for y in 0..<360 {
            let value: UInt8 = y < top || y >= 360 - bottom ? (fullRange ? 0 : 16) : picture
            let row = base.advanced(by: y * pitch)
            if tenBit {
                row.initializeMemory(as: UInt16.self, repeating: UInt16(value) << 8, count: 640)
            } else {
                row.initializeMemory(as: UInt8.self, repeating: value, count: 640)
            }
        }
        return pixels
    }

    func testCaptionAnalysisRequestsReadableHDRPixelBuffers() throws {
        let settings = CaptionBarMonitor.analysisOutputSettings
        let formats = try XCTUnwrap(settings[kCVPixelBufferPixelFormatTypeKey as String] as? [OSType])
        XCTAssertEqual(formats.first, kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange)
        XCTAssertTrue(formats.contains(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange))
        XCTAssertFalse(formats.contains(kCVPixelFormatType_Lossless_420YpCbCr10PackedBiPlanarVideoRange))
        XCTAssertEqual(settings[AVVideoAllowWideColorKey] as? Bool, true)
    }

    func testBarEvidenceRejectsDarkFramesAsymmetryAndWrongAspect() throws {
        for depth in [false, true] {
            for full in [false, true] {
                let pixels = try raster(top: 48, bottom: 48, tenBit: depth, fullRange: full)
                XCTAssertEqual(CaptionBars.measure(pixels, aspect: 16.0 / 9), 47.0 / 360, accuracy: 0.0001)
                XCTAssertEqual(CaptionBars.measure(pixels, aspect: 9.0 / 16), 0)
            }
        }
        for pixels in [try raster(top: 48, bottom: 48, picture: 20), try raster(top: 0, bottom: 48),
                       try raster(top: 60, bottom: 48), try raster(top: 0, bottom: 0, picture: 16)] {
            XCTAssertEqual(CaptionBars.measure(pixels, aspect: 16.0 / 9), 0)
        }
    }

    func testPackedPQBarsRequireOpaqueNeutralEdgesAndWithdrawOnExpansion() throws {
        var raw: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 640, 360, kCVPixelFormatType_32BGRA, nil, &raw), kCVReturnSuccess)
        let pixels = try XCTUnwrap(raw)
        CVBufferSetAttachment(pixels, kCVImageBufferTransferFunctionKey,
                              kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ, .shouldPropagate)
        func draw(edge: UInt32) throws {
            XCTAssertEqual(CVPixelBufferLockBaseAddress(pixels, []), kCVReturnSuccess)
            defer { CVPixelBufferUnlockBaseAddress(pixels, []) }
            let base = try XCTUnwrap(CVPixelBufferGetBaseAddress(pixels))
            let pitch = CVPixelBufferGetBytesPerRow(pixels)
            for y in 0..<360 {
                let color = y < 64 || y >= 296 ? edge : 0xff808080
                base.advanced(by: y * pitch).initializeMemory(as: UInt32.self, repeating: color.littleEndian, count: 640)
            }
        }
        try draw(edge: 0xff000000)
        XCTAssertEqual(CaptionBars.measure(pixels, aspect: 16.0 / 9), 63.0 / 360, accuracy: 0.0001)
        for color: UInt32 in [0xff808080, 0x00000000, 0xff0000ff, 0xff00ff00, 0xffff0000] {
            try draw(edge: color)
            XCTAssertEqual(CaptionBars.measure(pixels, aspect: 16.0 / 9), 0)
        }
    }

    func testEncodedBarsRequireStableFramesAndWithdrawOnFirstExpansion() throws {
        let surface = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 1280, height: 720))
        let item = AVPlayerItem(asset: AVMutableComposition())
        let cue = CaptionCue(cueId: "1", startMs: 0, endMs: 2000, text: "Inside the margin")
        surface.applyCaptionWindow(.init(revision: 1, baseMs: 0, offsetMs: 0, cues: [cue]), to: item)
        let layer = try XCTUnwrap(surface.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.first)
        let label = try XCTUnwrap(layer.sublayers?.first as? CATextLayer)
        var bars = CaptionBars()
        let scope = try raster(top: 48, bottom: 48)
        func present(_ buffer: CVPixelBuffer, _ time: Double) {
            bars.observe(CaptionBars.measure(buffer, aspect: 16.0 / 9), at: time)
            surface.setCaptionInsets(CaptionInsets(uniform: bars.inset))
            surface.layoutCaptions(videoRect: surface.bounds)
        }
        present(scope, 0)
        let original = label.frame
        for time in [0.1, 0.1, 0.2] {
            present(scope, time)
            XCTAssertEqual(label.frame, original)
        }
        present(scope, 0.3)
        XCTAssertGreaterThanOrEqual(label.frame.minY, 624)
        present(try raster(top: 0, bottom: 0), 0.34)
        XCTAssertEqual(label.frame, original)
        for time in [0.4, 0.5, 0.6, 0.7] { present(scope, time) }
        XCTAssertGreaterThan(bars.inset, 0)
        present(scope, 30)
        XCTAssertEqual(bars.inset, 0)
        present(scope, 0)
        XCTAssertEqual(bars.inset, 0)
    }

    func testMonitorKeepsSeekOutputAndRetiresItsOwnOutput() throws {
        let surface = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 960, height: 540))
        let first = AVPlayerItem(asset: AVMutableComposition())
        let second = AVPlayerItem(asset: AVMutableComposition())
        let seek = AVPlayerItemVideoOutput(pixelBufferAttributes: nil)
        first.add(seek)
        let monitor = CaptionBarMonitor()
        monitor.bind(first, surface: surface)
        let reader = try XCTUnwrap(first.outputs.first { $0 !== seek })
        XCTAssertFalse(reader.suppressesPlayerRendering)
        monitor.bind(first, surface: surface)
        XCTAssertEqual(first.outputs.count, 2)
        monitor.bind(second, surface: surface)
        XCTAssertEqual(first.outputs.count, 1)
        XCTAssertTrue(first.outputs.first === seek)
        XCTAssertTrue(second.outputs.first === reader)
        monitor.bind(nil, surface: surface)
        XCTAssertTrue(second.outputs.isEmpty)
        first.remove(seek)
    }
}

extension CaptionPlacementTests {
    private func placed(_ text: String, video: CGRect, raster: CGRect? = nil, safe: CGRect,
                        _ category: UIContentSizeCategory) throws -> (font: CGFloat, frame: CGRect) {
        let node = CATextLayer()
        node.isWrapped = true
        CaptionPlacement.layout(node, text: text, video: video, raster: raster ?? video, safeArea: safe,
                                traits: UITraitCollection(preferredContentSizeCategory: category), displayScale: 2)
        let label = try XCTUnwrap(node.string as? NSAttributedString)
        XCTAssertEqual(label.string, text)
        let bounds = label.boundingRect(with: CGSize(width: node.bounds.width, height: .greatestFiniteMagnitude),
                                        options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
        XCTAssertTrue(safe.contains(node.frame))
        XCTAssertLessThanOrEqual(ceil(bounds.height), node.bounds.height)
        let font = try XCTUnwrap(label.attribute(.font, at: 0, effectiveRange: nil) as? UIFont)
        return (font.pointSize, node.frame)
    }

    /// An iPhone Air on its side with a 16:9 picture. At this text size the
    /// sentence used to cover half of the picture.
    func testLargerTextNeverCoversMoreThanAQuarterOfThePicture() throws {
        let safe = CGRect(x: 68, y: 0, width: 776, height: 399)
        let video = CGRect(x: 83, y: 0, width: 746, height: 420)
        let text = "It is very dark now, yet the words must remain comfortable and easy to read."
        let standard = try placed(text, video: video, safe: safe, .large)
        for category in [UIContentSizeCategory.accessibilityLarge, .accessibilityExtraExtraExtraLarge] {
            for cue in [text, "Hello"] {
                let large = try placed(cue, video: video, safe: safe, category)
                XCTAssertLessThanOrEqual(large.frame.height, video.height / 4)
                XCTAssertGreaterThanOrEqual(large.font, standard.font)
                #if os(iOS)
                XCTAssertGreaterThan(large.font, standard.font)
                #endif
            }
        }
        // A size that already fits its share is used as chosen.
        let preferred = UIFontMetrics(forTextStyle: .body).scaledFont(
            for: .boldSystemFont(ofSize: video.width / 32),
            compatibleWith: UITraitCollection(preferredContentSizeCategory: .accessibilityLarge))
        XCTAssertEqual(try placed("Hello", video: video, safe: safe, .accessibilityLarge).font, preferred.pointSize)
    }

    func testLargerTextUsesTheRealPictureHeightAndTheRoomBelowIt() throws {
        let text = "It is very dark now, yet the words must remain comfortable and easy to read."
        // A 2.39:1 film: a quarter of the film, not of a 16:9 frame.
        let landscape = CGRect(x: 68, y: 0, width: 776, height: 399)
        let scope = CGRect(x: 83, y: 54, width: 746, height: 312)
        XCTAssertLessThanOrEqual(try placed(text, video: scope, safe: landscape, .accessibilityLarge).frame.height,
                                 scope.height / 4)
        // Upright, the black space below the picture has room for the chosen size.
        let portrait = CGRect(x: 0, y: 60, width: 390, height: 750)
        let video = CGRect(x: 0, y: 312, width: 390, height: 219)
        let below = try placed(text, video: video, safe: portrait, .accessibilityLarge)
        let preferred = UIFontMetrics(forTextStyle: .body).scaledFont(
            for: .boldSystemFont(ofSize: 18),
            compatibleWith: UITraitCollection(preferredContentSizeCategory: .accessibilityLarge))
        XCTAssertEqual(below.font, preferred.pointSize)
        XCTAssertGreaterThanOrEqual(below.frame.minY, video.maxY)
    }

    /// Scheduled Level 5 runs only move a caption, so bars must not resize it.
    func testLargerTextKeepsItsSizeWhenBarsChange() throws {
        let screen = CGRect(x: 0, y: 0, width: 746, height: 420)
        let text = "A long sentence needs to wrap, and it must not change size with the bars."
        let full = try placed(text, video: screen, safe: screen, .accessibilityLarge)
        for bar in [20.0, 54, 80] {
            let barred = try placed(text, video: screen.insetBy(dx: 0, dy: bar), raster: screen, safe: screen, .accessibilityLarge)
            XCTAssertEqual(barred.font, full.font)
            XCTAssertEqual(barred.frame.size, full.frame.size)
        }
    }

    /// Two long lines pass their share even at the standard size, which is
    /// then the least they get, and a bar never shrinks them.
    func testAccessibilityCaptionFitsWholeLabelOnShortScreenAndNeverShrinksForBar() throws {
        let safe = CGRect(x: 20, y: 10, width: 640, height: 230)
        let text = "A long sentence needs to wrap without losing the end of the first line.\n" +
                   "Every word of the second line must stay visible on a short screen."
        let standard = try placed(text, video: safe, safe: safe, .large)
        XCTAssertGreaterThan(standard.frame.height, safe.height / 4)
        let large = try placed(text, video: safe, safe: safe, .accessibilityExtraExtraExtraLarge)
        XCTAssertGreaterThanOrEqual(large.font, standard.font)
        XCTAssertLessThanOrEqual(large.frame.height, standard.frame.height)
        let withBar = try placed(text, video: safe.insetBy(dx: 0, dy: 20), raster: safe, safe: safe, .accessibilityExtraExtraExtraLarge)
        XCTAssertEqual(withBar.font, large.font)
    }

    /// Text too long for the screen even at the standard size.
    func testOverlongCaptionUsesTheFullSafeWidthAndShrinksToFit() throws {
        let safe = CGRect(x: 20, y: 10, width: 640, height: 230)
        let text = String(repeating: "The whole label must stay visible. ", count: 24)
        for category in [UIContentSizeCategory.large, .accessibilityExtraExtraExtraLarge] {
            let long = try placed(text, video: safe, safe: safe, category)
            XCTAssertEqual(long.frame.width, safe.width)
            XCTAssertLessThan(long.font, 20)
        }
    }
}

extension CaptionPlacementTests {
    func testReusedImagesAtTwoBaselinesKeepBothPositionsInEitherOrder() throws {
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(125, forKey: PGSAppearance.sizeKey)
        defaults.set(10, forKey: PGSAppearance.liftKey)
        let preferences = PGSAppearance(defaults: defaults)
        let track = SubtitleTrack(index: 4, codec: "hdmv_pgs_subtitle", default: false, forced: false,
                                  text: false, overlay: PGSOverlayPolicy.protocolName)
        let canvas = CGRect(x: 0, y: 0, width: 1000, height: 500)
        for positions in [[400, 430], [430, 400]] {
            var cues: [PGSOverlayCue] = []
            for y in positions {
                for path in ["first", "second", "third"] {
                    let object = PGSOverlayObject(image: path, x: 300, y: y, width: 400, height: 50)
                    let start = cues.count * 1000
                    cues.append(PGSOverlayCue(id: "\(path)-\(y)", startMs: start, endMs: start + 900,
                                              canvasWidth: 1000, canvasHeight: 500, objects: [object]))
                }
            }
            let layout = preferences.layout(for: track, cues: cues)
            for cue in cues {
                let object = try XCTUnwrap(cue.objects.first)
                XCTAssertEqual(layout.frame(for: object, in: cue, destination: canvas),
                               CGRect(x: 300, y: object.y, width: 400, height: 50))
            }
        }
    }
}

// MARK: - Dolby Vision Level 5 caption hint (docs/clients/DV-LEVEL5-CAPTION-HINT.md §6)

extension CaptionPlacementTests {
    private static let generation = String(repeating: "ab", count: 32)

    /// Runs in seconds on the source timeline, `bottom` nil for unknown;
    /// 24000 ticks a second, frames of 1001 ticks, a 16:9 3840×2160 frame.
    private func hintTimeline(_ runs: [(start: Double, end: Double, bottom: Double?)],
                              top: Double? = nil, malformed: UInt64 = 0) -> DVActiveAreaTimeline {
        DVActiveAreaTimeline(
            format: DVActiveAreaTimeline.format, generation: Self.generation,
            frame: .init(width: 3840, height: 2160), timeBase: .init(num: 1, den: 24000),
            runs: runs.map { run in
                DVActiveAreaTimeline.Run(
                    start: Int64((run.start * 24000).rounded()), end: Int64((run.end * 24000).rounded()), step: 1001,
                    area: run.bottom.map { .init(top: top ?? $0, bottom: $0, left: 0, right: 0) })
            },
            malformed: malformed)
    }

    private static let halfFrame = 1001.0 / 24000 / 2

    private func hintAnimations(_ layer: CALayer) -> [(begin: Double, end: Double, position: CGPoint)] {
        (layer.animationKeys() ?? []).filter { $0.hasPrefix("caption-hint-") }.compactMap { key in
            guard let animation = layer.animation(forKey: key) as? CABasicAnimation,
                  let position = (animation.toValue as? NSValue)?.cgPointValue else { return nil }
            XCTAssertEqual(animation.keyPath, "position")
            XCTAssertEqual(animation.fillMode, .removed)
            XCTAssertEqual((animation.fromValue as? NSValue)?.cgPointValue, position)
            return (animation.beginTime - AVCoreAnimationBeginTimeAtZero,
                    animation.beginTime - AVCoreAnimationBeginTimeAtZero + animation.duration, position)
        }.sorted { $0.begin < $1.begin }
    }

    /// Where `CaptionPlacement.layout` puts the text for a bottom inset.
    private func expectedPosition(_ text: String, bottom: CGFloat, in surface: PlayerSurfaceView) -> CGPoint {
        let node = CATextLayer()
        CaptionPlacement.layout(node, text: text, video: CaptionInsets(top: 0, bottom: bottom).picture(in: surface.bounds),
                                raster: surface.bounds, safeArea: surface.bounds, traits: surface.traitCollection, displayScale: 2)
        return node.position
    }

    private func hintedSurface(text: String = "Ahead of the detector", startMs: Int = 2000, endMs: Int = 12000,
                               baseMs: Int = 2000) throws -> (PlayerSurfaceView, CATextLayer, AVPlayerItem) {
        let surface = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 1280, height: 720))
        let item = AVPlayerItem(asset: AVMutableComposition())
        let cue = CaptionCue(cueId: "hint", startMs: startMs, endMs: endMs, text: text)
        // A subtitle offset delays the cue; it never moves the picture's runs.
        surface.applyCaptionWindow(.init(revision: 1, baseMs: baseMs, offsetMs: 0, cues: [cue]), to: item)
        let layer = try XCTUnwrap(surface.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.first)
        let label = try XCTUnwrap(layer.sublayers?.first as? CATextLayer)
        surface.layoutCaptions(videoRect: surface.bounds)
        return (surface, label, item)
    }

    func testHintKeytimesAreRunBoundariesWithAHalfFrameLeadOnExpansion() throws {
        let text = "Ahead of the detector"
        let (surface, label, _) = try hintedSurface(text: text)
        // Source 2 s is item zero. A 2.39 bar, an expansion to a thin bar,
        // then a contraction with two seconds left.
        let timeline = hintTimeline([(2, 6, 0.12), (6, 10, 0.05), (10, 12, 0.12)])
        surface.setCaptionHint(timeline)
        let model = label.position
        let spans = hintAnimations(label)
        XCTAssertEqual(spans.count, 3)
        XCTAssertEqual(spans[0].begin, 0, accuracy: 1e-9)
        XCTAssertEqual(spans[1].begin, 4 - Self.halfFrame, accuracy: 1e-9)
        // The outgoing span hands over at the same moment: no overlap.
        XCTAssertEqual(spans[0].end, spans[1].begin, accuracy: 1e-9)
        // A contraction starts half a frame late; the thinner bar's position,
        // still clear of the new picture, covers the half frame.
        XCTAssertEqual(spans[1].end, 8 + Self.halfFrame, accuracy: 1e-9)
        XCTAssertEqual(spans[2].begin, 8 + Self.halfFrame, accuracy: 1e-9)
        XCTAssertEqual(spans[2].end, 10, accuracy: 1e-9)
        XCTAssertEqual(spans[0].position, expectedPosition(text, bottom: 0.12, in: surface))
        XCTAssertEqual(spans[1].position, expectedPosition(text, bottom: 0.05, in: surface))
        XCTAssertEqual(spans[2].position, spans[0].position)
        XCTAssertGreaterThan(spans[0].position.y, spans[1].position.y)
        // The model position stays the detector's (no bar here).
        XCTAssertEqual(model, expectedPosition(text, bottom: 0, in: surface))

        // Rebuilt on relayout, in the new absolute coordinates.
        let narrower = CGRect(x: 0, y: 0, width: 1280, height: 600)
        surface.layoutCaptions(videoRect: narrower)
        XCTAssertEqual(hintAnimations(label).count, 3)
        XCTAssertLessThan(hintAnimations(label)[0].position.y, spans[0].position.y)
        surface.setCaptionHint(nil)
        XCTAssertTrue(hintAnimations(label).isEmpty)
        XCTAssertNotNil(label.animation(forKey: "caption-visibility"))
    }

    func testContractionNeedsOneSecondLeftAndAShortInsertKeepsThePreviousPosition() {
        // A half-second letterbox insert inside a thin bar: no jump down and back.
        let insert = hintTimeline([(0, 4, 0.05), (4, 4.5, 0.12), (4.5, 8, 0.05)])
        XCTAssertEqual(CaptionHintSchedule.spans(insert, baseMs: 0, cue: 1..<7), [
            CaptionHintSpan(start: 1, end: 4.5, bottom: 0.05), CaptionHintSpan(start: 4.5, end: 7, bottom: 0.05)
        ])
        // A contraction counts the time left when the cue starts showing.
        let grow = hintTimeline([(0, 4, 0.05), (4, 6, 0.12), (6, 8, 0.05)])
        XCTAssertEqual(CaptionHintSchedule.spans(grow, baseMs: 0, cue: 3.5..<7).map(\.start),
                       [3.5, 4 + Self.halfFrame, 6 - Self.halfFrame])
        let late = CaptionHintSchedule.spans(grow, baseMs: 0, cue: 5.2..<7.5)
        XCTAssertEqual(late, [CaptionHintSpan(start: 6, end: 7.5, bottom: 0.05)])
        // Exactly one second is enough.
        XCTAssertEqual(CaptionHintSchedule.spans(grow, baseMs: 0, cue: 5..<5.5).map(\.bottom), [0.12])
    }

    func testUnknownRunsLeaveTheDetectorInCharge() throws {
        let text = "Unknown span"
        let (surface, label, _) = try hintedSurface(text: text, startMs: 0, endMs: 6000, baseMs: 0)
        surface.setCaptionInsets(CaptionInsets(uniform: 0.1))
        surface.layoutCaptions(videoRect: surface.bounds)
        surface.setCaptionHint(hintTimeline([(0, 2, 0.12), (2, 4, nil), (4, 6, 0.12)]))
        let spans = hintAnimations(label)
        // Known after unknown starts half a frame late.
        XCTAssertEqual(spans.map(\.begin), [0, 4 + Self.halfFrame])
        XCTAssertEqual(spans.map(\.end), [2, 6])
        // Between 2 and 4 s the model (detector) position shows through.
        XCTAssertEqual(label.position, expectedPosition(text, bottom: 0.1, in: surface))
        // A gap between runs is unknown too.
        let gap = hintTimeline([(0, 2, 0.12), (3, 6, 0.12)])
        XCTAssertEqual(CaptionHintSchedule.spans(gap, baseMs: 0, cue: 0..<6).map(\.start), [0, 3 + Self.halfFrame])
        // A zero run after an unknown one still leads: withdrawing is always safe.
        let withdraw = hintTimeline([(0, 2, nil), (2, 6, 0)])
        XCTAssertEqual(CaptionHintSchedule.spans(withdraw, baseMs: 0, cue: 0..<6).map(\.start), [2 - Self.halfFrame])
    }

    private func boundMonitor(_ surface: PlayerSurfaceView, _ item: AVPlayerItem,
                              timeline: DVActiveAreaTimeline?) -> CaptionBarMonitor {
        let monitor = CaptionBarMonitor()
        monitor.bind(item, surface: surface, baseMs: 2000)
        monitor.adoptForTesting(timeline)
        // Retire the display link and the item output with the test.
        addTeardownBlock { MainActor.assumeIsolated { monitor.bind(nil, surface: surface) } }
        return monitor
    }

    /// The raster helper's 48-row bars in 360 lines.
    private static let rasterBar = 48.0 / 360

    /// Frames every 1/16 s, exact in binary, from `start` through `end`.
    private func feed(_ monitor: CaptionBarMonitor, _ pixels: CVPixelBuffer, from start: Double, to end: Double) {
        var index = 0.0
        while start + index / 16 <= end {
            monitor.observeForTesting(pixels, aspect: 16.0 / 9, at: start + index / 16)
            index += 1
        }
    }

    func testPictureConfirmsAClaimedBarAndABlackOpeningDoesNot() throws {
        let (surface, label, item) = try hintedSurface()
        let monitor = boundMonitor(surface, item, timeline: hintTimeline([(2, 12, Self.rasterBar)]))
        // Studio logos: nothing inside the claimed area, so nothing confirms.
        feed(monitor, try raster(top: 0, bottom: 0, picture: 16), from: 0, to: 1)
        XCTAssertEqual(monitor.trustStateForTesting, .unconfirmed)
        XCTAssertTrue(hintAnimations(label).isEmpty)
        // After a seek: picture inside the claimed area and nothing in the
        // band, within the same 0.5 s of frames.
        monitor.resetForTesting()
        let scope = try raster(top: 48, bottom: 48)
        feed(monitor, scope, from: 0, to: 0.4375)
        XCTAssertEqual(monitor.trustStateForTesting, .unconfirmed)
        XCTAssertTrue(hintAnimations(label).isEmpty)
        monitor.observeForTesting(scope, aspect: 16.0 / 9, at: 0.5)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        XCTAssertEqual(hintAnimations(label).count, 1)
        XCTAssertEqual(hintAnimations(label).first?.begin ?? -1, 0, accuracy: 1e-9)
        XCTAssertEqual(hintAnimations(label).first?.position, expectedPosition("Ahead of the detector", bottom: Self.rasterBar, in: surface))
    }

    func testBrightRowsInTheClaimedBandForHalfASecondDistrustTheTimeline() throws {
        let (surface, label, item) = try hintedSurface()
        // The second run claims a 20% bar over a picture that has 13%.
        let monitor = boundMonitor(surface, item, timeline: hintTimeline([(2, 5, Self.rasterBar), (5, 12, 0.2)]))
        let scope = try raster(top: 48, bottom: 48)
        feed(monitor, scope, from: 0, to: 0.6)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        XCTAssertFalse(hintAnimations(label).isEmpty)
        feed(monitor, scope, from: 3.0, to: 3.4375)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        monitor.observeForTesting(scope, aspect: 16.0 / 9, at: 3.5)
        guard case .distrusted = monitor.trustStateForTesting else { return XCTFail("not distrusted") }
        XCTAssertTrue(hintAnimations(label).isEmpty)
        // Distrust holds for the rest of the item.
        feed(monitor, scope, from: 3.5625, to: 4.5)
        monitor.resetForTesting()
        feed(monitor, scope, from: 0, to: 1)
        guard case .distrusted = monitor.trustStateForTesting else { return XCTFail("trusted again") }
        XCTAssertTrue(hintAnimations(label).isEmpty)
    }

    func testZeroRunWithdrawsAndThenDistrustsAgainstALargerDetectorBar() throws {
        let text = "Zero"
        let (surface, label, item) = try hintedSurface(text: text)
        let timeline = hintTimeline([(2, 4, Self.rasterBar), (4, 12, 0)])
        let monitor = boundMonitor(surface, item, timeline: timeline)
        let scope = try raster(top: 48, bottom: 48)
        feed(monitor, scope, from: 0, to: 0.6)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        // The zero run withdraws: inset 0, inside the picture, half a frame early.
        let spans = hintAnimations(label)
        XCTAssertEqual(spans.map(\.begin).last ?? -1, 2 - Self.halfFrame, accuracy: 1e-9)
        XCTAssertEqual(spans.last?.position, expectedPosition(text, bottom: 0, in: surface))
        // The picture keeps its bars: the detector's stable bar (250 ms) is
        // larger than the zero run's, and 0.5 s of it distrusts the timeline.
        let start = 2.0625
        feed(monitor, scope, from: start, to: start + 0.6875)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        feed(monitor, scope, from: start + 0.75, to: start + 0.8125)
        guard case .distrusted(let reason) = monitor.trustStateForTesting else { return XCTFail("not distrusted") }
        XCTAssertTrue(reason.contains("larger bar"))
        XCTAssertTrue(hintAnimations(label).isEmpty)
        // Captions now follow the detector into its bar.
        XCTAssertGreaterThan(surface.captionInsetsForTesting.bottom, 0)
    }

    func testUnreadableFrameSuspendsAConfirmedHintUntilFramesReadAgain() throws {
        let (surface, label, item) = try hintedSurface()
        let monitor = boundMonitor(surface, item, timeline: hintTimeline([(2, 12, Self.rasterBar)]))
        let scope = try raster(top: 48, bottom: 48)
        feed(monitor, scope, from: 0, to: 0.6)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        // An unsupported pixel format: neither the detector nor the probe reads it.
        var raw: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 640, 360, kCVPixelFormatType_32ARGB, nil, &raw), kCVReturnSuccess)
        monitor.observeForTesting(try XCTUnwrap(raw), aspect: 16.0 / 9, at: 0.6875)
        XCTAssertEqual(monitor.trustStateForTesting, .suspended)
        XCTAssertTrue(hintAnimations(label).isEmpty)
        monitor.observeForTesting(scope, aspect: 16.0 / 9, at: 0.75)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        XCTAssertEqual(hintAnimations(label).count, 1)
        // A frame whose aspect is not the timeline's (§5) is unreadable for the hint.
        let square = hintTimeline([(2, 12, Self.rasterBar)])
        let other = DVActiveAreaTimeline(format: square.format, generation: square.generation,
                                         frame: .init(width: 1440, height: 1080), timeBase: square.timeBase,
                                         runs: square.runs, malformed: 0)
        monitor.adoptForTesting(other)
        monitor.observeForTesting(scope, aspect: 16.0 / 9, at: 0.8125)
        XCTAssertEqual(monitor.trustStateForTesting, .suspended)
        XCTAssertTrue(hintAnimations(label).isEmpty)
    }

    func testResetWritesZeroAndTheHintStillCoversItsSpans() throws {
        let text = "After a seek"
        let (surface, label, item) = try hintedSurface(text: text)
        let monitor = boundMonitor(surface, item, timeline: hintTimeline([(2, 6, Self.rasterBar), (6, 12, nil)]))
        let scope = try raster(top: 48, bottom: 48)
        feed(monitor, scope, from: 0, to: 0.6)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        XCTAssertGreaterThan(surface.captionInsetsForTesting.bottom, 0)
        let before = hintAnimations(label)
        monitor.resetForTesting()
        surface.layoutCaptions(videoRect: surface.bounds)
        // The model returns to 0 so a stale detector inset cannot show in the
        // unknown span; the hint recomputes the same spans from the timeline.
        XCTAssertEqual(surface.captionInsetsForTesting, .zero)
        XCTAssertEqual(label.position, expectedPosition(text, bottom: 0, in: surface))
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        let after = hintAnimations(label)
        XCTAssertEqual(after.count, 1)
        XCTAssertEqual(after.map(\.begin), before.map(\.begin))
        XCTAssertEqual(after.map(\.position), before.map(\.position))
        XCTAssertEqual(after.first?.position, expectedPosition(text, bottom: Self.rasterBar, in: surface))
    }

    func testWithoutATimelineTheDetectorPathIsUnchanged() throws {
        let (surface, label, item) = try hintedSurface(startMs: 0, endMs: 10000, baseMs: 0)
        let monitor = boundMonitor(surface, item, timeline: nil)
        var bars = CaptionBars()
        let scope = try raster(top: 48, bottom: 48)
        for (index, pixels) in [scope, scope, scope, scope, scope, scope, try raster(top: 0, bottom: 0), scope].enumerated() {
            let time = Double(index) * 0.1
            monitor.observeForTesting(pixels, aspect: 16.0 / 9, at: time)
            bars.observe(CaptionBars.measure(pixels, aspect: 16.0 / 9), at: time)
            XCTAssertEqual(surface.captionInsetsForTesting, CaptionInsets(uniform: bars.inset))
        }
        XCTAssertEqual(monitor.trustStateForTesting, .unconfirmed)
        XCTAssertTrue(hintAnimations(label).isEmpty)
    }

    func testProbeReadsTheClaimedBandAndTheEdgeInsideIt() throws {
        let scope = try raster(top: 48, bottom: 48)
        let area = { (bottom: Double) in DVActiveAreaTimeline.Area(top: bottom, bottom: bottom, left: 0, right: 0) }
        XCTAssertEqual(CaptionBars.probe(scope, aspect: 16.0 / 9, area: area(Self.rasterBar)),
                       CaptionHintProbe(pictureAtEdge: true, pictureInBand: false))
        // A Level 5 a few rows inside the matte stays clear of the 1% margin.
        XCTAssertEqual(CaptionBars.probe(scope, aspect: 16.0 / 9, area: area(50.0 / 360))?.pictureInBand, false)
        XCTAssertEqual(CaptionBars.probe(scope, aspect: 16.0 / 9, area: area(0.2))?.pictureInBand, true)
        XCTAssertEqual(CaptionBars.probe(scope, aspect: 16.0 / 9, area: nil), .empty)
        XCTAssertEqual(CaptionBars.probe(scope, aspect: 16.0 / 9, area: area(0)), .empty)
        XCTAssertNil(CaptionBars.probe(scope, aspect: 4.0 / 3, area: area(Self.rasterBar)))
    }
}

// MARK: - Fetching the timeline (§4, §6.4)

extension CaptionPlacementTests {
    private static let servedBody = """
    {"format":"dv-active-area-v1","generation":"\(String(repeating: "ab", count: 32))",
     "frame":{"width":3840,"height":2160},"time_base":{"num":1,"den":24000},
     "runs":[{"start":0,"end":1950000,"step":1001,"area":{"top":0.1204,"bottom":0.1204,"left":0,"right":0}},
             {"start":1950000,"end":2316000,"step":1001,"area":null}],
     "malformed":3}
    """

    func testServedTimelineReadsAndEveryStatusHasItsMeaning() throws {
        guard case .timeline(let timeline) = try DVActiveAreaFetch.read(status: 200, data: Data(Self.servedBody.utf8)) else {
            return XCTFail("not a timeline")
        }
        XCTAssertEqual(timeline.runs.count, 2)
        XCTAssertEqual(timeline.runs[0].area?.bottom, 0.1204)
        XCTAssertNil(timeline.runs[1].area)
        XCTAssertEqual(timeline.malformed, 3)
        XCTAssertEqual(timeline.itemSeconds(1950000, baseMs: 1000), 1950000.0 / 24000 - 1, accuracy: 1e-9)
        XCTAssertEqual(timeline.run(atItemSeconds: 80, baseMs: 1000)?.start, 0)
        XCTAssertEqual(timeline.run(atItemSeconds: 81.25, baseMs: 0)?.start, 1950000)
        XCTAssertNil(timeline.run(atItemSeconds: 97, baseMs: 0))
        XCTAssertEqual(try DVActiveAreaFetch.read(status: 304, data: Data()), .notModified)
        XCTAssertEqual(try DVActiveAreaFetch.read(status: 202, data: Data(#"{"state":"preparing"}"#.utf8)), .preparing)
        XCTAssertEqual(try DVActiveAreaFetch.read(status: 404, data: Data(), refusalCode: "no_active_area"),
                       .absent(code: "no_active_area"))
        XCTAssertThrowsError(try DVActiveAreaFetch.read(status: 404, data: Data()))
        XCTAssertThrowsError(try DVActiveAreaFetch.read(status: 500, data: Data()))
        for broken in [Self.servedBody.replacingOccurrences(of: "dv-active-area-v1", with: "dv-active-area-v2"),
                       Self.servedBody.replacingOccurrences(of: #""end":1950000"#, with: #""end":0"#),
                       Self.servedBody.replacingOccurrences(of: #""bottom":0.1204"#, with: #""bottom":0.7"#)] {
            XCTAssertThrowsError(try DVActiveAreaFetch.read(status: 200, data: Data(broken.utf8)))
        }
    }

    func testTimelineRejectsAnUnrepresentableRunDuration() {
        let timeline = DVActiveAreaTimeline(
            format: DVActiveAreaTimeline.format, generation: Self.generation,
            frame: .init(width: 3840, height: 2160), timeBase: .init(num: 1, den: 24000),
            runs: [.init(start: .min, end: .max, step: 1001, area: nil)],
            malformed: 0
        )
        XCTAssertThrowsError(try timeline.validated()) { error in
            XCTAssertTrue(error is DVActiveAreaError)
        }
    }

    func testBindReadKeepsTheGenerationAndAnythingButACurrentOneMeansNoHint() async throws {
        guard case .timeline(let timeline) = try DVActiveAreaFetch.read(status: 200, data: Data(Self.servedBody.utf8)) else {
            return XCTFail("not a timeline")
        }
        let cache = DVActiveAreaCache()
        var answers: [Result<DVActiveAreaFetch, Error>] = [
            .success(.timeline(timeline)), .success(.notModified), .failure(APIError.http(503)),
            .success(.preparing), .failure(APIError.http(503)), .success(.absent(code: "refused")),
        ]
        var sent: [String?] = []
        let source = CaptionHintSource(key: "local:7", cache: cache, fetch: { tag in
            sent.append(tag)
            return try answers.removeFirst().get()
        })
        let tag = DVActiveAreaFetch.entityTag(timeline.generation)
        var outcomes: [CaptionHintSource.Revalidation] = []
        for _ in 0..<6 {
            outcomes.append(await source.revalidate())
            if outcomes.count == 3 { XCTAssertEqual(source.cached, timeline) }
            if outcomes.count == 4 { XCTAssertNil(source.cached) }
        }
        // An error keeps the cached copy; a 202 drops it and is asked again
        // later; a typed 404 is kept so the player does not ask again.
        XCTAssertEqual(outcomes, [.replace(timeline), .keep, .keep, .drop, .drop, .drop])
        XCTAssertTrue(source.knownAbsent)
        XCTAssertEqual(sent, [nil, tag, tag, tag, nil, nil])
    }

    func testPlacementReportWordsMatchPlaybackInfo() {
        XCTAssertEqual(CaptionPlacementReport(mode: .detector).value, "Detector")
        XCTAssertNil(CaptionPlacementReport(mode: .detector).note)
        XCTAssertEqual(CaptionPlacementReport(mode: .confirmed, malformed: 1).value, "Level 5 confirmed")
        XCTAssertEqual(CaptionPlacementReport(mode: .confirmed, malformed: 1).note, "1 malformed Level 5 picture")
        let distrusted = CaptionPlacementReport(mode: .distrusted, malformed: 2, distrust: "Reason")
        XCTAssertEqual(distrusted.value, "Level 5 distrusted")
        XCTAssertEqual(distrusted.note, "Reason · 2 malformed Level 5 pictures")
    }
}

// MARK: - The real bind and fetch path, flicker, offset (review round 1)

/// A scripted active-area route: answers in order, records the entity tag
/// each request carried, and can hold a request open.
@MainActor
private final class ScriptedActiveArea {
    var answers: [Result<DVActiveAreaFetch, Error>] = []
    var sent: [String?] = []
    var held: CheckedContinuation<DVActiveAreaFetch, Error>?
    var hold = false
    var distrusts: [CaptionHintDistrust] = []

    /// The held request, once the bind's read has actually sent it.
    func heldRequest() async -> CheckedContinuation<DVActiveAreaFetch, Error> {
        while held == nil { await Task.yield() }
        defer { held = nil }
        return held!
    }

    func source(_ key: String, cache: DVActiveAreaCache) -> CaptionHintSource {
        CaptionHintSource(key: key, cache: cache, fetch: { [self] tag in
            sent.append(tag)
            if hold {
                hold = false
                return try await withCheckedThrowingContinuation { held = $0 }
            }
            return try answers.removeFirst().get()
        }, distrusted: { [self] in distrusts.append($0) })
    }
}

extension CaptionPlacementTests {
    private func other(_ timeline: DVActiveAreaTimeline, generation: String) -> DVActiveAreaTimeline {
        DVActiveAreaTimeline(format: timeline.format, generation: generation, frame: timeline.frame,
                             timeBase: timeline.timeBase, runs: timeline.runs, malformed: timeline.malformed)
    }

    private func bind(_ monitor: CaptionBarMonitor, _ item: AVPlayerItem?, _ surface: PlayerSurfaceView,
                      _ hint: CaptionHintSource?) {
        monitor.bind(item, surface: surface, hint: hint, baseMs: 2000)
    }

    private func liveMonitor(_ surface: PlayerSurfaceView) -> CaptionBarMonitor {
        let monitor = CaptionBarMonitor()
        addTeardownBlock { MainActor.assumeIsolated { monitor.bind(nil, surface: surface) } }
        return monitor
    }

    func testFlickeringPictureInTheBandDistrustsAtThreeQuarters() throws {
        let (surface, label, item) = try hintedSurface()
        let monitor = boundMonitor(surface, item, timeline: hintTimeline([(2, 5, Self.rasterBar), (5, 12, 0.2)]))
        let scope = try raster(top: 48, bottom: 48)
        feed(monitor, scope, from: 0, to: 0.5)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        // Three frames in four show picture inside the claimed 20% band. A
        // contiguous "sustained" rule never fires on this; the leaky window does.
        let matte = try raster(top: 80, bottom: 80)
        for index in 0...7 {
            monitor.observeForTesting(index % 4 == 3 ? matte : scope, aspect: 16.0 / 9, at: 3 + Double(index) / 16)
        }
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        monitor.observeForTesting(scope, aspect: 16.0 / 9, at: 3.5)
        guard case .distrusted = monitor.trustStateForTesting else { return XCTFail("flicker not distrusted") }
        XCTAssertTrue(hintAnimations(label).isEmpty)

        // Below three quarters it is not a contradiction.
        let (calmSurface, _, calmItem) = try hintedSurface()
        let calm = boundMonitor(calmSurface, calmItem, timeline: hintTimeline([(2, 5, Self.rasterBar), (5, 12, 0.2)]))
        feed(calm, scope, from: 0, to: 0.5)
        for index in 0...24 {
            calm.observeForTesting(index % 2 == 0 ? matte : scope, aspect: 16.0 / 9, at: 3 + Double(index) / 16)
        }
        XCTAssertEqual(calm.trustStateForTesting, .confirmed)
        // A gap only ages the evidence; unknown or unreadable frames add none.
        var raw: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 640, 360, kCVPixelFormatType_32ARGB, nil, &raw), kCVReturnSuccess)
        calm.observeForTesting(try XCTUnwrap(raw), aspect: 16.0 / 9, at: 4.625)
        XCTAssertEqual(calm.trustStateForTesting, .suspended)
    }

    func testBindAdoptsTheCachedCopyAtOnceKeepsTrustAndRevalidates() async throws {
        let (surface, label, item) = try hintedSurface()
        let timeline = hintTimeline([(2, 12, Self.rasterBar)])
        let cache = DVActiveAreaCache()
        let script = ScriptedActiveArea()
        let source = script.source("local:7", cache: cache)
        let monitor = liveMonitor(surface)
        script.answers = [.success(.timeline(timeline))]
        bind(monitor, item, surface, source)
        XCTAssertNil(monitor.timelineForTesting)
        await monitor.settleForTesting()
        XCTAssertEqual(monitor.timelineForTesting, timeline)
        feed(monitor, try raster(top: 48, bottom: 48), from: 0, to: 0.5)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)

        // A seek empties the window and the monitor unbinds; the rebind
        // adopts the cached copy before any answer, so the hint never drops.
        bind(monitor, nil, surface, nil)
        XCTAssertTrue(hintAnimations(label).isEmpty)
        script.hold = true
        bind(monitor, item, surface, source)
        XCTAssertEqual(monitor.timelineForTesting, timeline)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        XCTAssertEqual(hintAnimations(label).count, 1)
        // A transport error keeps the cached copy.
        (await script.heldRequest()).resume(throwing: URLError(.timedOut))
        await monitor.settleForTesting()
        XCTAssertEqual(monitor.timelineForTesting, timeline)
        XCTAssertEqual(hintAnimations(label).count, 1)

        // 304 keeps it; a new generation replaces it and must be confirmed again.
        bind(monitor, nil, surface, nil)
        script.answers = [.success(.notModified)]
        bind(monitor, item, surface, source)
        await monitor.settleForTesting()
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        bind(monitor, nil, surface, nil)
        let newer = other(timeline, generation: String(repeating: "cd", count: 32))
        script.answers = [.success(.timeline(newer))]
        bind(monitor, item, surface, source)
        await monitor.settleForTesting()
        XCTAssertEqual(monitor.timelineForTesting, newer)
        XCTAssertEqual(monitor.trustStateForTesting, .unconfirmed)
        XCTAssertTrue(hintAnimations(label).isEmpty)
        let tag = DVActiveAreaFetch.entityTag(timeline.generation)
        XCTAssertEqual(script.sent, [nil, tag, tag, tag])
    }

    func testAStaleOrCancelledReadNeverLandsAndAKeyChangeStartsTrustOver() async throws {
        let (surface, label, item) = try hintedSurface()
        let timeline = hintTimeline([(2, 12, Self.rasterBar)])
        let cache = DVActiveAreaCache()
        let script = ScriptedActiveArea()
        let monitor = liveMonitor(surface)
        // The first file's read is held open, then the item's file changes.
        script.hold = true
        bind(monitor, item, surface, script.source("local:7", cache: cache))
        script.answers = [.success(.timeline(timeline))]
        bind(monitor, item, surface, script.source("local:8", cache: cache))
        await monitor.settleForTesting()
        XCTAssertEqual(monitor.timelineForTesting, timeline)
        feed(monitor, try raster(top: 48, bottom: 48), from: 0, to: 0.5)
        XCTAssertEqual(monitor.trustStateForTesting, .confirmed)
        let stale = other(timeline, generation: String(repeating: "ef", count: 32))
        (await script.heldRequest()).resume(returning: .timeline(stale))
        for _ in 0..<5 { await Task.yield() }
        XCTAssertEqual(monitor.timelineForTesting, timeline)
        XCTAssertEqual(hintAnimations(label).count, 1)

        // Same item, same generation, another file key: trust starts over.
        cache.store(timeline, for: "shared:x")
        script.answers = [.success(.notModified)]
        bind(monitor, item, surface, script.source("shared:x", cache: cache))
        XCTAssertEqual(monitor.trustStateForTesting, .unconfirmed)
        XCTAssertTrue(hintAnimations(label).isEmpty)
        await monitor.settleForTesting()

        // Unbinding cancels an open read; its late answer is dropped.
        script.hold = true
        bind(monitor, nil, surface, nil)
        bind(monitor, item, surface, script.source("local:9", cache: cache))
        bind(monitor, nil, surface, nil)
        (await script.heldRequest()).resume(returning: .timeline(timeline))
        for _ in 0..<5 { await Task.yield() }
        XCTAssertNil(monitor.timelineForTesting)
    }

    func testDistrustOutlivesTheItemAndAbsenceIsNotAskedAgain() async throws {
        let (surface, label, item) = try hintedSurface()
        let timeline = hintTimeline([(2, 5, Self.rasterBar), (5, 12, 0.2)])
        let cache = DVActiveAreaCache()
        let script = ScriptedActiveArea()
        let source = script.source("local:7", cache: cache)
        let monitor = liveMonitor(surface)
        script.answers = [.success(.timeline(timeline))]
        bind(monitor, item, surface, source)
        await monitor.settleForTesting()
        let scope = try raster(top: 48, bottom: 48)
        feed(monitor, scope, from: 0, to: 0.5)
        feed(monitor, scope, from: 3, to: 3.5)
        guard case .distrusted(let reason) = monitor.trustStateForTesting else { return XCTFail("not distrusted") }
        XCTAssertEqual(script.distrusts, [CaptionHintDistrust(key: "local:7", generation: timeline.generation,
                                                              reason: reason, itemSeconds: 3.5)])
        // A reopen, quality switch or repair is a new item: still distrusted.
        let reopened = AVPlayerItem(asset: AVMutableComposition())
        surface.applyCaptionWindow(.init(revision: 2, baseMs: 2000, offsetMs: 0,
                                         cues: [CaptionCue(cueId: "hint", startMs: 2000, endMs: 12000, text: "Ahead of the detector")]),
                                   to: reopened)
        let relabel = try XCTUnwrap(surface.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.last?.sublayers?.first as? CATextLayer)
        surface.layoutCaptions(videoRect: surface.bounds)
        script.answers = [.success(.notModified)]
        bind(monitor, reopened, surface, source)
        await monitor.settleForTesting()
        guard case .distrusted = monitor.trustStateForTesting else { return XCTFail("re-trusted on a new item") }
        feed(monitor, scope, from: 0, to: 1)
        XCTAssertTrue(hintAnimations(relabel).isEmpty)
        XCTAssertTrue(hintAnimations(label).isEmpty)
        XCTAssertEqual(script.distrusts.count, 1)

        // A typed 404 is kept for the player; a 202 is asked again.
        script.answers = [.success(.absent(code: "no_active_area"))]
        bind(monitor, nil, surface, nil)
        bind(monitor, item, surface, script.source("local:20", cache: cache))
        await monitor.settleForTesting()
        bind(monitor, nil, surface, nil)
        bind(monitor, item, surface, script.source("local:20", cache: cache))
        await monitor.settleForTesting()
        script.answers = [.success(.preparing), .success(.preparing)]
        bind(monitor, nil, surface, nil)
        bind(monitor, item, surface, script.source("local:21", cache: cache))
        await monitor.settleForTesting()
        bind(monitor, nil, surface, nil)
        bind(monitor, item, surface, script.source("local:21", cache: cache))
        await monitor.settleForTesting()
        XCTAssertNil(monitor.timelineForTesting)
        XCTAssertEqual(script.sent.count, 5)
        XCTAssertTrue(script.answers.isEmpty)
    }

    func testASubtitleOffsetDelaysTheCueButNotThePicturesRuns() throws {
        let surface = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 1280, height: 720))
        let item = AVPlayerItem(asset: AVMutableComposition())
        let cue = CaptionCue(cueId: "late", startMs: 2000, endMs: 12000, text: "Offset")
        surface.applyCaptionWindow(.init(revision: 1, baseMs: 2000, offsetMs: 500, cues: [cue]), to: item)
        let label = try XCTUnwrap(surface.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.first?.sublayers?.first as? CATextLayer)
        surface.layoutCaptions(videoRect: surface.bounds)
        surface.setCaptionHint(hintTimeline([(2, 6, 0.12), (6, 12, 0.05)]))
        let spans = hintAnimations(label)
        // The cue shows over item 0.5–10.5; the runs stay at 0–4 and 4–10.
        XCTAssertEqual(spans.map(\.begin), [0.5, 4 - Self.halfFrame])
        XCTAssertEqual(spans.map(\.end), [4 - Self.halfFrame, 10])
    }
}
