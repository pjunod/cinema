import SwiftUI
import UIKit

/// The largest a title logo is drawn, in points, per title layout. The height
/// is also what the title reserves while a logo may still arrive.
enum TitleLogoSize {
    static let television = CGSize(width: 760, height: 124)
    static let regular = CGSize(width: 440, height: 104)
    static let compact = CGSize(width: 300, height: 76)
}

/// A movie or show page's title: the page's own text, replaced by the title's
/// artwork logo once that is decoded and can be read here.
///
/// The text decides the layout throughout and only its visibility changes, so
/// nothing moves when the logo lands. With no logo the view adds nothing at
/// all to the text; with one that never loads, or that could not be read on
/// this background, the text stays. So it does at the accessibility text sizes:
/// a logo has one size, and a viewer who asked for larger text gets it.
struct DetailTitle<Label: View>: View {
    let title: String
    let logo: String?
    let size: CGSize
    var load: (String, CGFloat) async -> TitleLogoArtwork? = TitleLogoArtwork.load(_:maxPixelSize:)
    /// The page's text title, in that page's own type.
    @ViewBuilder let label: Label
    @State private var loaded: TitleLogoArtwork?
    @Environment(\.self) private var environment
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var textSize

    private var logoPath: String? {
        guard !textSize.isAccessibilitySize else { return nil }
        return logo.flatMap { $0.isEmpty ? nil : $0 }
    }

    private var shown: UIImage? {
        guard let loaded, loaded.path == logoPath,
              loaded.ink.isLegible(on: TitleLogoInk.luminance(of: Palette.bg, in: environment))
        else { return nil }
        return loaded.image
    }

    var body: some View {
        let shown = shown
        label
            .opacity(shown == nil ? 1 : 0)
            .frame(maxWidth: logoPath == nil ? nil : .infinity,
                   minHeight: logoPath == nil ? nil : size.height,
                   alignment: .bottomLeading)
            .overlay(alignment: .bottomLeading) {
                if let shown {
                    Image(uiImage: shown)
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(maxWidth: size.width, maxHeight: size.height, alignment: .bottomLeading)
                        .shadow(color: .black.opacity(0.45), radius: 12, y: 4)
                        .transition(.opacity)
                }
            }
            .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: shown != nil)
            // One heading either way, spoken as the title, never as an image.
            .accessibilityRepresentation {
                Text(title)
                    .accessibilityAddTraits(.isHeader)
                    .accessibilityIdentifier(shown == nil ? "detail-title-text" : "detail-title-logo")
            }
            .task(id: logoPath) {
                guard let logoPath else { return }
                let pixels = max(size.width, size.height) * AuthImageCache.displayScale
                guard let artwork = await load(logoPath, pixels),
                      !Task.isCancelled else { return }
                loaded = artwork
            }
    }
}

/// A decoded logo with the measurement that decides whether it can be read.
struct TitleLogoArtwork {
    let path: String
    let image: UIImage
    let ink: TitleLogoInk

    static func load(_ path: String, maxPixelSize: CGFloat) async -> TitleLogoArtwork? {
        let cache = AuthImageCache.shared
        let key = AuthImageCache.key(origin: Session.shared.credentials.origin, path: path,
                                     maxPixelSize: maxPixelSize)
        // The server names a logo by its content, so a cached copy of any age
        // is the right picture and only a missing one is worth a request.
        var image = await cache.localImage(path: path, maxPixelSize: maxPixelSize, key: key)?.image
        if image == nil {
            image = await cache.refreshImage(path: path, maxPixelSize: maxPixelSize, key: key)
        }
        guard let image, let ink = TitleLogoInk(image) else { return nil }
        return TitleLogoArtwork(path: path, image: image, ink: ink)
    }
}

/// How bright a logo's visible pixels are.
///
/// TMDB publishes logos for light and dark pages alike, so a wordmark may be
/// black on this app's near-black page, or white on its light one. The rule:
/// a logo replaces the title only when at least half of its ink stands out
/// from the page background at 2:1 (WCAG relative luminance). It uses nothing
/// but the picture and the background colour, so a title gets the same answer
/// every time.
struct TitleLogoInk: Equatable {
    static let minimumContrast = 2.0
    static let minimumShare = 0.5
    /// Pixels fainter than this are edges and glow rather than lettering.
    private static let minimumAlpha: UInt8 = 64
    private static let sampleSide = 96

    /// Weight of ink by relative luminance, darkest first, adding up to 1.
    private let shares: [Double]
    private static let bins = 64

    /// `nil` when nothing in the picture is visible.
    init?(_ image: UIImage) {
        guard let source = image.cgImage else { return nil }
        let scale = min(1, Double(Self.sampleSide) / Double(max(source.width, source.height, 1)))
        let width = max(1, Int(Double(source.width) * scale))
        let height = max(1, Int(Double(source.height) * scale))
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        let drawn = pixels.withUnsafeMutableBytes { buffer -> Bool in
            guard let context = CGContext(
                data: buffer.baseAddress, width: width, height: height,
                bitsPerComponent: 8, bytesPerRow: width * 4,
                space: CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            ) else { return false }
            context.interpolationQuality = .medium
            context.draw(source, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        guard drawn else { return nil }
        var weights = [Double](repeating: 0, count: Self.bins)
        var total = 0.0
        for offset in stride(from: 0, to: pixels.count, by: 4) where pixels[offset + 3] >= Self.minimumAlpha {
            let alpha = Double(pixels[offset + 3]) / 255
            let luminance = Self.luminance(
                red: Double(pixels[offset]) / 255 / alpha,
                green: Double(pixels[offset + 1]) / 255 / alpha,
                blue: Double(pixels[offset + 2]) / 255 / alpha
            )
            // Square root spacing: most of the contrast lies in the dark end.
            weights[min(Self.bins - 1, Int(luminance.squareRoot() * Double(Self.bins)))] += alpha
            total += alpha
        }
        guard total > 0 else { return nil }
        shares = weights.map { $0 / total }
    }

    func isLegible(on background: Double) -> Bool {
        let readable = shares.enumerated().reduce(0.0) { sum, bin in
            let root = (Double(bin.offset) + 0.5) / Double(Self.bins)
            return Self.contrast(root * root, background) >= Self.minimumContrast ? sum + bin.element : sum
        }
        return readable >= Self.minimumShare
    }

    static func contrast(_ first: Double, _ second: Double) -> Double {
        (max(first, second) + 0.05) / (min(first, second) + 0.05)
    }

    static func luminance(of color: Color, in environment: EnvironmentValues) -> Double {
        let resolved = color.resolve(in: environment)
        return luminance(red: Double(resolved.red), green: Double(resolved.green), blue: Double(resolved.blue))
    }

    /// WCAG relative luminance of an sRGB colour.
    static func luminance(red: Double, green: Double, blue: Double) -> Double {
        func linear(_ value: Double) -> Double {
            let value = min(1, max(0, value))
            return value <= 0.04045 ? value / 12.92 : pow((value + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue)
    }
}
