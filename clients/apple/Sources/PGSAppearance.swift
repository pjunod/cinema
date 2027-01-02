import CoreImage
import Foundation

/// Device-local adjustments for the sRGB overlay, independent of video tone
/// mapping. Snapshot once per player so a cached object has one appearance.
struct PGSAppearance: Sendable {
    static let brightnessKey = "plurx.pgsBrightnessPercent"
    static let saturationKey = "plurx.pgsSaturationPercent"
    static let hdrColorsKey = "plurx.pgsHdrColors"
    static let sizeKey = "plurx.pgsSizePercent"
    static let liftKey = "plurx.pgsLiftPercent"
    static let sizeOptions = [75, 90, 100, 110, 125, 150]
    static let liftOptions = [-5, 0, 5, 10, 15]
    static let brightnessOptions = [50, 75, 100, 125, 150]
    static let saturationOptions = [0, 50, 75, 100, 125, 150]

    /// PGS has no field that says its colors were authored for HDR, so the
    /// viewer does. The server converts them; it applies to HDR titles only.
    static func hdrColors(defaults: UserDefaults = .standard) -> Bool { defaults.bool(forKey: hdrColorsKey) }

    let brightness: Int
    let saturation: Int
    let size: Int
    let lift: Int
    private var baseline: Baseline?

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

    private struct Baseline: Hashable, Sendable {
        let width: Int
        let height: Int
        let bottom: Int

        init?(_ cue: PGSOverlayCue) {
            guard cue.objects.count == 1, let object = cue.objects.first,
                  object.y * 100 >= cue.canvasHeight * 75,
                  object.height * 100 <= cue.canvasHeight * 18,
                  abs(2 * object.x + object.width - cue.canvasWidth) * 100 <= cue.canvasWidth * 4
            else { return nil }
            width = cue.canvasWidth
            height = cue.canvasHeight
            bottom = object.y + object.height
        }
    }

    /// A centered image alone can be a sign. Only adjust an unambiguous
    /// recurring baseline on an ordinary track. Sample the same bounded
    /// manifest prefix on every seek. Reused artwork supplies independent
    /// evidence at each authored position, regardless of encounter order.
    func layout(for track: SubtitleTrack?, cues: [PGSOverlayCue]) -> Self {
        var result = self
        result.baseline = nil
        guard size != 100 || lift != 0, let track, track.isPGSOverlay, !track.forced else { return result }
        var images: [Baseline: Set<String>] = [:]
        for cue in cues.prefix(256) {
            guard let key = Baseline(cue) else { continue }
            images[key, default: []].insert(cue.objects[0].image)
        }
        let total = images.values.reduce(0) { $0 + $1.count }
        result.baseline = images.first { $0.value.count >= 3 && $0.value.count > total / 2 }?.key
        return result
    }

    /// PGS has coordinates but no dialogue/sign classification. Even with
    /// manual adjustments, leave multi-object and positioned artwork alone.
    /// Work in the authored canvas so letterboxing never changes the offset.
    func frame(for object: PGSOverlayObject, in cue: PGSOverlayCue, destination: CGRect) -> CGRect {
        let width = CGFloat(cue.canvasWidth), height = CGFloat(cue.canvasHeight)
        let original = PGSOverlayPolicy.objectFrame(object, canvasWidth: cue.canvasWidth,
                                                   canvasHeight: cue.canvasHeight, destination: destination)
        guard let baseline, Baseline(cue) == baseline, !original.isEmpty else { return original }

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
