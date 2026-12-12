import UIKit

/// Only for literal generated/shared cues. The video rectangle describes the
/// entire raster, including any encoded bars. Darkness inside it proves nothing.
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
        let font = UIFontMetrics(forTextStyle: .body).scaledFont(
            for: .boldSystemFont(ofSize: baseSize), compatibleWith: traits
        )
        let style = NSMutableParagraphStyle()
        style.alignment = .center
        style.lineBreakMode = .byWordWrapping
        let label = NSAttributedString(string: text, attributes: [
            .font: font, .foregroundColor: UIColor.white, .paragraphStyle: style
        ])
        let width = max(1, floor(visible.width * 0.88))
        let measured = label.boundingRect(
            with: CGSize(width: width, height: .greatestFiniteMagnitude),
            options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil
        )
        // Round up for partial glyph rows. Never shrink the font to fit a bar.
        let height = ceil(max(font.lineHeight, measured.height)) + 2
        let margin = ceil(font.pointSize / 2)
        let spaceBelow = safeArea.maxY - visible.maxY
        let top: CGFloat
        if spaceBelow >= height {
            top = visible.maxY + (spaceBelow - height) / 2
        } else {
            // Keep the whole cue together inside the picture when possible.
            top = max(safeArea.minY, visible.maxY - height - margin)
        }
        node.string = label
        node.contentsScale = displayScale
        node.frame = CGRect(x: visible.midX - width / 2, y: top, width: width,
                            height: min(height, safeArea.height))
    }
}
