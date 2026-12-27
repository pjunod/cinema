import SwiftUI

/// Where the panel sits and where the picture refits (design §3). Pure, so
/// the rules can be tested without a window.
struct PlaybackInfoLayout: Equatable {
    static let dockWidth: CGFloat = 440
    static let sideSheetWidth: CGFloat = 364
    /// The picture keeps at least this much width beside a docked panel.
    static let minimumDockedPicture: CGFloat = 480
    static let televisionShare: CGFloat = 0.4

    let surface: PlaybackInfoSurface
    /// The panel's frame in the player's full-screen coordinates.
    let panel: CGRect
    /// Where the picture refits. Nil on a television, where the picture stays
    /// full-bleed and captions move clear of the panel instead.
    let pictureRegion: CGRect?

    /// - Parameters:
    ///   - size: the player's full-screen size (safe area ignored).
    ///   - safeTop: the top safe-area inset, for the phone sheet.
    ///   - regularWidth / compactHeight: the size classes.
    ///   - videoAspect: width / height of the presented picture, if known.
    static func resolve(size: CGSize, safeTop: CGFloat, regularWidth: Bool, compactHeight: Bool,
                        television: Bool, videoAspect: CGFloat?) -> PlaybackInfoLayout {
        if television {
            let width = (size.width * televisionShare).rounded()
            return PlaybackInfoLayout(surface: .television,
                                      panel: CGRect(x: size.width - width, y: 0, width: width, height: size.height),
                                      pictureRegion: nil)
        }
        if compactHeight {
            let width = min(sideSheetWidth, size.width * 0.6)
            return PlaybackInfoLayout(surface: .sideSheet,
                                      panel: CGRect(x: size.width - width, y: 0, width: width, height: size.height),
                                      pictureRegion: CGRect(x: 0, y: 0, width: size.width - width, height: size.height))
        }
        if regularWidth, size.width - dockWidth >= minimumDockedPicture {
            return PlaybackInfoLayout(surface: .docked,
                                      panel: CGRect(x: size.width - dockWidth, y: 0, width: dockWidth, height: size.height),
                                      pictureRegion: CGRect(x: 0, y: 0, width: size.width - dockWidth, height: size.height))
        }
        // Bottom sheet below the picture: the picture takes the full width at
        // its own aspect (at most 40% of the height), the sheet the rest.
        let aspect = (videoAspect ?? 0) > 0 ? videoAspect! : 16.0 / 9.0
        let pictureHeight = min(size.width / aspect, size.height * 0.4).rounded()
        let top = safeTop + pictureHeight
        return PlaybackInfoLayout(surface: .sheet,
                                  panel: CGRect(x: 0, y: top, width: size.width, height: max(0, size.height - top)),
                                  pictureRegion: CGRect(x: 0, y: safeTop, width: size.width, height: pictureHeight))
    }
}

/// Refits the picture into a region by transform alone (design §3, "Docking
/// refits the viewport and nothing else"). The surface keeps its full-screen
/// bounds, so the size it reports to playback decisions and the layer size
/// AVPlayer selects variants against never change; the quality level,
/// position and telemetry are untouched.
struct PlaybackInfoRefit: Equatable {
    let scale: CGFloat
    let offset: CGSize

    static let identity = PlaybackInfoRefit(scale: 1, offset: .zero)

    static func fit(bounds: CGSize, videoAspect: CGFloat?, into region: CGRect?) -> PlaybackInfoRefit {
        guard let region, bounds.width > 0, bounds.height > 0, region.width > 0, region.height > 0 else { return .identity }
        let aspect = (videoAspect ?? 0) > 0 ? videoAspect! : bounds.width / bounds.height
        // The picture as drawn now: aspect-fit inside the full bounds.
        let video = aspectFit(aspect: aspect, in: CGRect(origin: .zero, size: bounds))
        let target = aspectFit(aspect: aspect, in: region)
        let scale = min(1, target.width / video.width)
        let drawn = CGSize(width: video.width * scale, height: video.height * scale)
        let destination = CGPoint(x: region.midX - drawn.width / 2, y: region.midY - drawn.height / 2)
        // With a top-leading anchor, a point p lands at p * scale + offset.
        return PlaybackInfoRefit(scale: scale, offset: CGSize(width: destination.x - video.minX * scale,
                                                               height: destination.y - video.minY * scale))
    }

    static func aspectFit(aspect: CGFloat, in rect: CGRect) -> CGRect {
        let width = min(rect.width, rect.height * aspect)
        let height = width / aspect
        return CGRect(x: rect.midX - width / 2, y: rect.midY - height / 2, width: width, height: height)
    }
}

extension View {
    /// Applies a refit to the picture surface, fading under Reduce Motion.
    func playbackInfoRefit(_ refit: PlaybackInfoRefit) -> some View {
        modifier(PlaybackInfoRefitModifier(refit: refit))
    }
}

private struct PlaybackInfoRefitModifier: ViewModifier {
    let refit: PlaybackInfoRefit
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .scaleEffect(refit.scale, anchor: .topLeading)
            .offset(refit.offset)
            .animation(reduceMotion ? nil : .easeInOut(duration: 0.25), value: refit)
    }
}

/// Places the panel in its container for the resolved layout.
struct PlaybackInfoHost: View {
    let layout: PlaybackInfoLayout
    let document: PlaybackInfoDocument
    @Binding var navigation: PlaybackInfoNavigation
    var stripPinned = false
    var onTogglePin: (() -> Void)? = nil
    let onClose: () -> Void

    var body: some View {
        // An overlay, so a panel as tall as the screen cannot make the page
        // behind it taller than its safe area and push its controls off.
        Color.clear
            .overlay(alignment: .topLeading) {
                panel
                    .frame(width: layout.panel.width, height: layout.panel.height)
                    .offset(x: layout.panel.minX, y: layout.panel.minY)
            }
            .ignoresSafeArea()
    }

    @ViewBuilder private var panel: some View {
        let content = PlaybackInfoPanel(document: document, navigation: $navigation, surface: layout.surface,
                                        stripPinned: stripPinned, onTogglePin: onTogglePin, onClose: onClose)
        switch layout.surface {
        case .television:
            // Inside the tvOS safe area: 60 pt top and bottom, 80 pt trailing,
            // applied once here because the host ignores the system inset.
            content
                .padding(.top, 60).padding(.bottom, 60)
                .padding(.leading, 40).padding(.trailing, 80 - 28)
                .background(PlaybackInfoStyle.bg)
                .environment(\.colorScheme, .dark)
                .overlay(alignment: .leading) { Rectangle().fill(Palette.outline).frame(width: 1).environment(\.colorScheme, .dark) }
        #if os(iOS)
        // The panel's rows keep clear of the home indicator and the sensor
        // housing through the device's own safe area; its background reaches
        // the screen edge.
        case .sheet:
            PlaybackInfoSheetChrome(showsGrabber: true, onClose: onClose) { content }
        case .sideSheet:
            PlaybackInfoSheetChrome(showsGrabber: false, onClose: onClose) { content }
                .overlay(alignment: .leading) { Rectangle().fill(Palette.outline).frame(width: 1).environment(\.colorScheme, .dark) }
        case .docked:
            content
                .overlay(alignment: .leading) { Rectangle().fill(Palette.outline).frame(width: 1).environment(\.colorScheme, .dark) }
        #else
        default:
            content
        #endif
        }
    }
}

// MARK: - Stats strip

/// The pinned one-line strip (design §3): method, player picture, device
/// buffer, audio, download rate. Narrow widths drop audio and rate first. Its
/// background is opaque. Touch surfaces carry Expand and Close; on a
/// television it takes no focus, is drawn dim, sits inside the safe area and
/// moves a few points once a minute (a cut under Reduce Motion).
struct PlaybackInfoStrip: View {
    let items: [PlaybackInfoStripItem]
    var onExpand: () -> Void = {}
    var onClose: () -> Void = {}
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var shift = 0

    var body: some View {
        #if os(tvOS)
        line(items)
            .padding(.horizontal, PlaybackInfoStyle.space16)
            .padding(.vertical, PlaybackInfoStyle.space8)
            // Only behind the line: a Color background otherwise fills the
            // safe area above the strip.
            .background(PlaybackInfoStyle.bg, ignoresSafeAreaEdges: [])
            .overlay(Rectangle().stroke(PlaybackInfoStyle.border))
            .environment(\.colorScheme, .dark)
            // Dim: no brighter than 90% white beside video.
            .opacity(0.9)
            .offset(Self.burnInShift(shift))
            .animation(reduceMotion ? nil : .easeInOut(duration: 1), value: shift)
            .focusable(false)
            .allowsHitTesting(false)
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Stats strip")
            .task {
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(60))
                    shift = (shift + 1) % 4
                }
            }
        #else
        HStack(spacing: 0) {
            ViewThatFits(in: .horizontal) {
                line(items)
                line(items.filter { $0.id != "rate" })
                line(items.filter { $0.id != "rate" && $0.id != "audio" })
                line(items.filter { $0.id == "method" || $0.id == "buffer" })
            }
            .padding(.leading, PlaybackInfoStyle.space12)
            Spacer(minLength: PlaybackInfoStyle.space4)
            Button(action: onExpand) {
                Image(systemName: "arrow.up.left.and.arrow.down.right")
                    .frame(width: PlaybackInfoStyle.target, height: PlaybackInfoStyle.target)
            }
            .accessibilityLabel("Expand playback info")
            Button(action: onClose) {
                Image(systemName: "xmark").frame(width: PlaybackInfoStyle.target, height: PlaybackInfoStyle.target)
            }
            .accessibilityLabel("Close stats strip")
        }
        .foregroundStyle(PlaybackInfoStyle.text)
        .background(PlaybackInfoStyle.bg, ignoresSafeAreaEdges: [])
        .overlay(RoundedRectangle(cornerRadius: PlaybackInfoStyle.radius).stroke(PlaybackInfoStyle.border))
        .clipShape(RoundedRectangle(cornerRadius: PlaybackInfoStyle.radius))
        .environment(\.colorScheme, .dark)
        #endif
    }

    /// Four positions a few points apart.
    static func burnInShift(_ step: Int) -> CGSize {
        [CGSize(width: 0, height: 0), CGSize(width: 6, height: 4), CGSize(width: 0, height: 8), CGSize(width: -6, height: 4)][step % 4]
    }

    private func line(_ items: [PlaybackInfoStripItem]) -> some View {
        HStack(spacing: PlaybackInfoStyle.space16) {
            ForEach(items) { item in
                HStack(spacing: PlaybackInfoStyle.space4) {
                    if let symbol = item.symbol {
                        Image(systemName: symbol).foregroundStyle(PlaybackInfoStyle.color(item.tone))
                    }
                    if let label = item.label {
                        Text(label).foregroundStyle(PlaybackInfoStyle.text2)
                    }
                    Text(item.value)
                        .fontWeight(item.id == "method" || item.id == "buffer" ? .semibold : .regular)
                        .foregroundStyle(item.id == "method" || item.id == "buffer" ? PlaybackInfoStyle.text : PlaybackInfoStyle.text2)
                }
                .lineLimit(1)
                .fixedSize()
            }
        }
        .font(PlaybackInfoStyle.secondary)
        .monospacedDigit()
        .accessibilityElement(children: .combine)
    }
}
