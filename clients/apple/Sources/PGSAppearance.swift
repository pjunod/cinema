import CoreImage
import Foundation

/// Device-local adjustments for the sRGB overlay, independent of video tone
/// mapping. Snapshot once per player so a cached object has one appearance.
struct PGSAppearance: Sendable {
    static let brightnessKey = "plurx.pgsBrightnessPercent"
    static let saturationKey = "plurx.pgsSaturationPercent"
    static let brightnessOptions = [50, 75, 100, 125, 150]
    static let saturationOptions = [0, 50, 75, 100, 125, 150]

    let brightness: Int
    let saturation: Int

    init(defaults: UserDefaults = .standard) {
        let gain = defaults.object(forKey: Self.brightnessKey) as? Int
        let color = defaults.object(forKey: Self.saturationKey) as? Int
        brightness = gain.flatMap { Self.brightnessOptions.contains($0) ? $0 : nil } ?? 100
        saturation = color.flatMap { Self.saturationOptions.contains($0) ? $0 : nil } ?? 100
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
