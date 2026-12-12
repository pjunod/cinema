import CoreImage
import Foundation

/// Device-local adjustments for the sRGB overlay, independent of video tone
/// mapping. Snapshot once per player so a cached object has one appearance.
struct PGSAppearance: Sendable {
    static let brightnessKey = "plurx.pgsBrightnessPercent"
    static let saturationKey = "plurx.pgsSaturationPercent"
    static let sizeKey = "plurx.pgsSizePercent"
    static let liftKey = "plurx.pgsLiftPercent"
    static let sizeOptions = [75, 90, 100, 110, 125, 150]
    static let liftOptions = [-5, 0, 5, 10, 15]
    static let brightnessOptions = [50, 75, 100, 125, 150]
    static let saturationOptions = [0, 50, 75, 100, 125, 150]

    let brightness: Int
    let saturation: Int
    private(set) var size: Int
    private(set) var lift: Int

    init(defaults: UserDefaults = .standard) {
        func value(_ key: String, choices: [Int], fallback: Int = 100) -> Int {
            guard let stored = defaults.object(forKey: key) as? Int,
                  choices.contains(stored) else { return fallback }
            return stored
        }
        brightness = value(Self.brightnessKey, choices: Self.brightnessOptions)
        saturation = value(Self.saturationKey, choices: Self.saturationOptions)
        size = value(Self.sizeKey, choices: Self.sizeOptions)
        lift = value(Self.liftKey, choices: Self.liftOptions, fallback: 0)
    }

    /// A forced track can consist entirely of translated signs. Without
    /// affirmative track information keep its layout even after a manual change.
    func layout(for track: SubtitleTrack?) -> Self {
        guard let track, track.isPGSOverlay, !track.forced else {
            var authored = self
            authored.size = 100
            authored.lift = 0
            return authored
        }
        return self
    }

    /// PGS has coordinates but no dialogue/sign classification. Even with
    /// manual adjustments, leave multi-object and positioned artwork alone.
    /// Work in the authored canvas so letterboxing never changes the offset.
    func frame(for object: PGSOverlayObject, in cue: PGSOverlayCue, destination: CGRect) -> CGRect {
        let width = CGFloat(cue.canvasWidth), height = CGFloat(cue.canvasHeight)
        let original = PGSOverlayPolicy.objectFrame(object, canvasWidth: cue.canvasWidth,
                                                   canvasHeight: cue.canvasHeight, destination: destination)
        guard size != 100 || lift != 0, cue.objects.count == 1, !original.isEmpty,
              CGFloat(object.y) >= height * 0.75, CGFloat(object.height) <= height * 0.18,
              abs(CGFloat(object.x) + CGFloat(object.width) / 2 - width / 2) <= width * 0.02
        else { return original }

        let canvasScale = min(destination.width / width, destination.height / height)
        let canvas = CGRect(x: destination.midX - width * canvasScale / 2,
                            y: destination.midY - height * canvasScale / 2,
                            width: width * canvasScale, height: height * canvasScale)
        let factor = min(CGFloat(size) / 100, canvas.width / original.width)
        let w = original.width * factor, h = original.height * factor
        let bottom = original.maxY - canvas.height * CGFloat(lift) / 100
        return CGRect(x: max(canvas.minX, min(original.midX - w / 2, canvas.maxX - w)),
                      y: max(canvas.minY, min(bottom - h, canvas.maxY - h)),
                      width: w, height: h)
    }

    private static let context = CIContext(options: [
        .workingColorSpace: CGColorSpace(name: CGColorSpace.linearSRGB)!,
        .cacheIntermediates: false
    ])

    /// Run only on an image cache miss, away from the main actor. A neutral
    /// setting passes even translucent authored pixels through byte for byte.
    func adjusted(_ image: CGImage) async throws -> CGImage {
        guard brightness != 100 || saturation != 100 else { return image }
        try Task.checkCancellation()
        let source = CIImage(cgImage: image)
        let gain = CGFloat(brightness) / 100
        let color = CGFloat(saturation) / 100
        // Mix each linear channel with Rec. 709 luminance, then apply gain.
        let gray = gain * (1 - color)
        let r = gray * 0.2126, g = gray * 0.7152, b = gray * 0.0722
        let retained = gain * color
        let output = source.applyingFilter("CIColorMatrix", parameters: [
            "inputRVector": CIVector(x: r + retained, y: g, z: b, w: 0),
            "inputGVector": CIVector(x: r, y: g + retained, z: b, w: 0),
            "inputBVector": CIVector(x: r, y: g, z: b + retained, w: 0),
            "inputAVector": CIVector(x: 0, y: 0, z: 0, w: 1)
        ])
        guard let result = Self.context.createCGImage(
            output, from: source.extent, format: .RGBA8, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)
        ) else { throw PGSOverlayError.invalidImage }
        return result
    }
}
