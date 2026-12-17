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
        // tvOS 26 can fit two lines in the 50-point bar even at this
        // category. Force overflow without assuming a particular scale.
        place("Large\nCaptions\nHere", .accessibilityExtraExtraLarge)
        let preferred = UIFontMetrics(forTextStyle: .body).scaledFont(
            for: .boldSystemFont(ofSize: 18),
            compatibleWith: UITraitCollection(preferredContentSizeCategory: .accessibilityExtraExtraLarge))
        let label = node.string as? NSAttributedString
        let font = label?.attribute(.font, at: 0, effectiveRange: nil) as? UIFont
        XCTAssertEqual(font?.pointSize, preferred.pointSize)
        XCTAssertGreaterThan(node.frame.height, safeArea.maxY - video.maxY)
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
            surface.setCaptionInset(bars.inset)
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
    func testAccessibilityCaptionFitsWholeLabelOnShortScreenAndNeverShrinksForBar() throws {
        let safe = CGRect(x: 20, y: 10, width: 640, height: 230)
        let traits = UITraitCollection(preferredContentSizeCategory: .accessibilityExtraExtraExtraLarge)
        #if os(tvOS)
        // Force overflow even at the smaller tvOS 26 preferred size.
        let text = String(repeating: "The first line must remain visible. ", count: 12) + "\n" +
                   String(repeating: "Keep the entire second line in view. ", count: 12)
        #else
        let text = "A long sentence needs to wrap without losing the end of the first line.\n" +
                   "Every word of the second line must stay visible on a short screen."
        #endif
        let node = CATextLayer()
        node.isWrapped = true
        func layout(_ value: String, _ rect: CGRect) throws -> UIFont {
            CaptionPlacement.layout(node, text: value, video: rect, safeArea: safe, traits: traits, displayScale: 2)
            let label = try XCTUnwrap(node.string as? NSAttributedString)
            XCTAssertEqual(label.string, value)
            let bounds = label.boundingRect(with: CGSize(width: node.bounds.width, height: .greatestFiniteMagnitude),
                                            options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
            XCTAssertTrue(safe.contains(node.frame))
            XCTAssertLessThanOrEqual(ceil(bounds.height), node.bounds.height)
            return try XCTUnwrap(label.attribute(.font, at: 0, effectiveRange: nil) as? UIFont)
        }
        let fitted = try layout(text, safe)
        XCTAssertEqual(node.bounds.width, safe.width)
        let video = safe.insetBy(dx: 0, dy: 20)
        let withBar = try layout(text, video)
        XCTAssertEqual(fitted.pointSize, withBar.pointSize)
        let short = try layout("Hello", video)
        let preferred = UIFontMetrics(forTextStyle: .body).scaledFont(
            for: .boldSystemFont(ofSize: 20), compatibleWith: traits)
        XCTAssertLessThan(fitted.pointSize, preferred.pointSize)
        XCTAssertEqual(short.pointSize, preferred.pointSize)
        XCTAssertLessThan(node.frame.minY, video.maxY)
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
