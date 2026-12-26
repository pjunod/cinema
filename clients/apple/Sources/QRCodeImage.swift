import CoreImage.CIFilterBuiltins
import UIKit

/// A QR code with one pixel per module. Scale it without interpolation.
enum QRCodeImage {
    static func make(_ payload: String) -> UIImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(payload.utf8)
        guard let output = filter.outputImage,
              let image = CIContext().createCGImage(output, from: output.extent) else { return nil }
        return UIImage(cgImage: image)
    }
}
