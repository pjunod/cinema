import CoreImage.CIFilterBuiltins
import UIKit

/// Every QR code the app draws: whole pixels a module, a white quiet zone of four modules, and the Cinema icon on its
/// center. The icon needs medium correction; a code with `low` correction carries one half as wide.
enum QRCodeImage {
    // SwiftUI refreshes sign-in and pairing while polling. Keep only the current screen codes.
    @MainActor private static let images: NSCache<NSString, UIImage> = {
        let cache = NSCache<NSString, UIImage>()
        cache.countLimit = 2
        return cache
    }()

    @MainActor
    static func displayImage(_ payload: String) -> UIImage? {
        if let image = images.object(forKey: payload as NSString) { return image }
        guard let image = make(payload) else { return nil }
        images.setObject(image, forKey: payload as NSString)
        return image
    }

    static func make(_ payload: String, low: Bool = false, scale: Int = 12) -> UIImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(payload.utf8)
        filter.correctionLevel = low ? "L" : "M"
        guard let output = filter.outputImage,
              let code = CIContext().createCGImage(output, from: output.extent) else { return nil }
        // Core Image adds a one-module border of its own.
        let size = code.width - 2
        let side = CGFloat((size + 8) * scale)
        let format = UIGraphicsImageRendererFormat(); format.scale = 1; format.opaque = true
        return UIGraphicsImageRenderer(size: CGSize(width: side, height: side), format: format).image { context in
            UIColor.white.setFill(); context.fill(CGRect(x: 0, y: 0, width: side, height: side))
            context.cgContext.interpolationQuality = .none
            UIImage(cgImage: code).draw(in: CGRect(x: 3 * scale, y: 3 * scale, width: code.width * scale, height: code.height * scale))
            let icon = CGFloat(iconModules(low ? size / 2 : size) * scale)
            drawIcon(context.cgContext, in: CGRect(x: (side - icon) / 2, y: (side - icon) / 2, width: icon, height: icon))
        }
    }

    /// The width of the square the icon covers, in modules: a fifth of the code, and odd to sit on its center.
    static func iconModules(_ size: Int) -> Int { size / 10 * 2 + 1 }

    /// `docs/brand/icon-master.svg`, drawn on its own rounded field with a white edge.
    private static func drawIcon(_ context: CGContext, in square: CGRect) {
        context.setFillColor(gray: 1, alpha: 1); context.fill(square)
        let unit = square.width * 0.88 / 1_024
        context.translateBy(x: square.minX + square.width * 0.06, y: square.minY + square.width * 0.06)
        context.scaleBy(x: unit, y: unit)
        context.setFillColor(red: 10 / 255, green: 10 / 255, blue: 12 / 255, alpha: 1)
        context.addPath(CGPath(roundedRect: CGRect(x: 0, y: 0, width: 1_024, height: 1_024), cornerWidth: 205, cornerHeight: 205, transform: nil))
        context.fillPath()
        context.setLineCap(.round)
        context.setStrokeColor(red: 237 / 255, green: 237 / 255, blue: 239 / 255, alpha: 1); context.setLineWidth(110)
        context.addArc(center: CGPoint(x: 512, y: 512), radius: 250, startAngle: .pi / 4, endAngle: -.pi / 4, clockwise: false)
        context.strokePath()
        context.setStrokeColor(red: 229 / 255, green: 72 / 255, blue: 77 / 255, alpha: 1); context.setLineWidth(48)
        context.move(to: CGPoint(x: 445, y: 650)); context.addLine(to: CGPoint(x: 545, y: 650)); context.strokePath()
    }
}
