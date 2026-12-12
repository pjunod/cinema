import UIKit

/// Only for literal generated/shared cues. The rectangle is the confirmed
/// picture area within the player surface.
enum CaptionPlacement {
    @MainActor
    static func layout(
        _ node: CATextLayer, text: String, video: CGRect, safeArea: CGRect,
        traits: UITraitCollection, displayScale: CGFloat
    ) {
        let visible = video.intersection(safeArea)
        guard !visible.isEmpty, !visible.isInfinite else {
            node.frame = .zero
            return
        }
        let baseSize = max(18, min(44, video.width / 32))
        let preferred = UIFontMetrics(forTextStyle: .body).scaledFont(
            for: .boldSystemFont(ofSize: baseSize), compatibleWith: traits
        )
        let style = NSMutableParagraphStyle()
        style.alignment = .center
        style.lineBreakMode = .byWordWrapping
        var width = max(1, floor(visible.width * 0.88))
        var center = visible.midX
        func measure(_ font: UIFont) -> (label: NSAttributedString, height: CGFloat, font: UIFont) {
            let label = NSAttributedString(string: text, attributes: [
                .font: font, .foregroundColor: UIColor.white, .paragraphStyle: style
            ])
            let bounds = label.boundingRect(
                with: CGSize(width: width, height: .greatestFiniteMagnitude),
                options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil
            )
            return (label, ceil(max(font.lineHeight, bounds.height)) + 2, font)
        }

        // Fit to the screen before considering the bar. Try the full safe
        // width at the requested size, then find the largest fitting font.
        var fit = measure(preferred)
        if fit.height > safeArea.height {
            width = safeArea.width
            center = safeArea.midX
            fit = measure(preferred)
            if fit.height > safeArea.height {
                var low: CGFloat = 1
                var high = preferred.pointSize
                fit = measure(preferred.withSize(low))
                while high - low > 0.25 {
                    let mid = (low + high) / 2
                    let candidate = measure(preferred.withSize(mid))
                    if candidate.height <= safeArea.height {
                        fit = candidate
                        low = mid
                    } else {
                        high = mid
                    }
                }
            }
        }
        // In a transient tiny viewport even the minimum font can overflow.
        // Preserve the whole text layout rather than clipping the final lines.
        let scale = min(1, safeArea.height / fit.height)
        let height = fit.height * scale
        let margin = ceil(fit.font.pointSize / 2)
        let spaceBelow = safeArea.maxY - visible.maxY
        let top: CGFloat
        if spaceBelow >= height {
            top = visible.maxY + (spaceBelow - height) / 2
        } else {
            top = max(safeArea.minY, visible.maxY - height - margin)
        }
        node.string = fit.label
        node.contentsScale = displayScale
        node.bounds = CGRect(x: 0, y: 0, width: width, height: fit.height)
        node.setAffineTransform(CGAffineTransform(scaleX: scale, y: scale))
        node.position = CGPoint(x: center, y: top + height / 2)
    }
}
