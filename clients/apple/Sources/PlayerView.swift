import SwiftUI
import AVKit

#if os(iOS)
import UIKit
#endif

enum PlayerControl: Hashable {
    case reveal
    case close
    case retry
    /// A blocking surface whose fault offers `sign_in` — a 401 or 403, where
    /// retrying the same bearer is the one thing that cannot work.
    case signIn
    case progress
    case marker
    /// "What was that?": the subtitle replay, first in the ten-foot transport.
    case replay
    case skipBack30
    case skipBack
    case playPause
    case skipForward
    case skipForward30
    case pictureInPicture
    case audio
    case subtitles
    case quality
    case settings
    case stats
    /// Encore's About handle under the transport. Focus on it opens the shelf.
    case about
    case aboutStartOver
}

extension PlayerControl {
    var isTransportControl: Bool {
        switch self {
        case .replay, .skipBack30, .skipBack, .playPause, .skipForward, .skipForward30, .pictureInPicture,
             .audio, .subtitles, .quality, .settings, .stats:
            true
        default:
            false
        }
    }

    var isChromeControl: Bool {
        isTransportControl || self == .progress || self == .marker
    }

    /// The About shelf holds focus. It is a panel, not a place to return to.
    var isAboutControl: Bool { self == .about || self == .aboutStartOver }
}

#if os(iOS)
private enum PlayerOptionMenu: Hashable {
    case audio
    case subtitles
    case quality
    case settings
}

enum PlayerOptionMenuPalette {
    /// UIKit semantic colors are intentional here. `foregroundStyle(.primary)`
    /// would select the primary level of the player's inherited white style,
    /// leaving white labels on a light popover.
    static let foreground = UIColor.label
    static let secondaryForeground = UIColor.secondaryLabel
}

private struct PlayerOptionMenuButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 10)
            .padding(.vertical, 9)
            .background(
                configuration.isPressed ? Color.primary.opacity(0.12) : Color.clear,
                in: RoundedRectangle(cornerRadius: 7)
            )
            .contentShape(Rectangle())
    }
}
#endif

struct PlayerMetadataBadge: Equatable, Identifiable {
    enum Kind: String, Equatable {
        case resolution
        case dynamicRange
        /// One server-computed Dolby Vision enhancement (FEL, RPU, DYN):
        /// a text-only pill, so several can sit side by side.
        case enhancement
        case toneMapping
        case audio
    }

    /// Mirrors the web player's `.res`, `.hdr`, `.dv`, and `.audio` badge
    /// classes. Keeping this semantic (instead of storing a `Color`) makes the
    /// badge contract testable and lets resolution continue following the
    /// viewer's selected accent palette.
    enum Tone: String, Equatable {
        case resolution
        case hdr
        case dolbyVision
        /// Active Dolby Vision enhancement pills — one tone for all of them.
        case enhancement
        case audio
    }

    let kind: Kind
    let tone: Tone
    /// The source grade (or the whole terse label for non-HDR badges).
    let mark: String?
    let accessibilityLabel: String
    /// The grade actually rendering when it differs from `mark`. Keeping this
    /// separate lets the badge dim the unavailable source capability while
    /// leaving the functioning result (`→ HDR10`) fully lit, like the web UI.
    var renderedMark: String? = nil
    /// Only the icon/source half is subdued when `renderedMark` is present.
    var dimmed: Bool = false

    var displayMark: String? {
        guard let renderedMark else { return mark }
        return [mark, "→ \(renderedMark)"].compactMap { $0 }.joined(separator: " ")
    }

    /// Detail-page metadata still uses the native SF Symbol row. Playback uses
    /// `PlayerMetadataBadgeIcon` instead, so this compatibility mapping does
    /// not leak the old glyphs back into the player.
    var symbol: String {
        switch kind {
        case .resolution: return "tv.fill"
        case .dynamicRange: return "sparkles"
        case .enhancement, .toneMapping: return "plus.circle"
        case .audio: return "waveform"
        }
    }

    /// Enhancement pills repeat the kind, so their mark keeps them distinct.
    var id: String {
        kind == .enhancement ? "\(kind.rawValue).\(mark ?? "")" : kind.rawValue
    }
}

enum PlayerMetadataBadgeMetrics {
    static let strokeWidth: CGFloat = 1
    /// Readable, but plainly the "off" treatment next to a lit chip.
    static let dimmedOpacity: Double = 0.45

    #if os(tvOS)
    // Read from the couch: the pills keep their information, order and tone
    // colours, at a ten-foot size in the default type design.
    static let rowSpacing: CGFloat = 10
    static let lineSpacing: CGFloat = 10
    static let contentSpacing: CGFloat = 8
    static let horizontalPadding: CGFloat = 16
    static let verticalPadding: CGFloat = 9
    static let fontSize: CGFloat = 22
    static let iconSize: CGFloat = 24
    static let tracking: CGFloat = 0.3
    static let fontDesign: Font.Design = .default
    #else
    static let rowSpacing: CGFloat = 5
    static let lineSpacing: CGFloat = 5
    static let contentSpacing: CGFloat = 4
    static let horizontalPadding: CGFloat = 6
    static let verticalPadding: CGFloat = 2
    static let fontDesign: Font.Design = .rounded
    static let fontSize: CGFloat = 10
    static let iconSize: CGFloat = 13
    static let tracking: CGFloat = 0.35
    #endif
}

private extension PlayerMetadataBadge.Tone {
    var color: Color {
        switch self {
        case .resolution: return Palette.accent
        case .hdr: return Color(red: 0x12 / 255, green: 0xB3 / 255, blue: 0xA6 / 255)
        case .dolbyVision: return Color(red: 0xC9 / 255, green: 0x9A / 255, blue: 0x2B / 255)
        case .enhancement: return Color(red: 0x22 / 255, green: 0xB8 / 255, blue: 0xC4 / 255)
        case .audio: return Color(red: 0x7F / 255, green: 0x8F / 255, blue: 0xE0 / 255)
        }
    }

    var fillOpacity: Double {
        switch self {
        case .resolution: return 0.13
        case .hdr: return 0.14
        case .dolbyVision: return 0.15
        case .enhancement: return 0.14
        case .audio: return 0.14
        }
    }

    var borderOpacity: Double {
        switch self {
        case .resolution: return 0.42
        case .hdr: return 0.48
        case .dolbyVision: return 0.52
        case .enhancement: return 0.48
        case .audio: return 0.46
        }
    }
}

/// The exact self-hosted Material glyphs used by the web player. SwiftUI's SF
/// Symbols are excellent platform icons, but they made the same media facts
/// look unrelated across plurx clients.
private struct PlayerMetadataBadgeIcon: Shape {
    let kind: PlayerMetadataBadge.Kind

    func path(in rect: CGRect) -> Path {
        var path = Path()
        switch kind {
        case .resolution:
            path.move(to: CGPoint(x: 21, y: 3))
            path.addLine(to: CGPoint(x: 3, y: 3))
            path.addCurve(
                to: CGPoint(x: 1, y: 5),
                control1: CGPoint(x: 1.9, y: 3),
                control2: CGPoint(x: 1, y: 3.9)
            )
            path.addLine(to: CGPoint(x: 1, y: 17))
            path.addCurve(
                to: CGPoint(x: 3, y: 19),
                control1: CGPoint(x: 1, y: 18.1),
                control2: CGPoint(x: 1.9, y: 19)
            )
            path.addLine(to: CGPoint(x: 8, y: 19))
            path.addLine(to: CGPoint(x: 8, y: 21))
            path.addLine(to: CGPoint(x: 16, y: 21))
            path.addLine(to: CGPoint(x: 16, y: 19))
            path.addLine(to: CGPoint(x: 21, y: 19))
            path.addCurve(
                to: CGPoint(x: 23, y: 17),
                control1: CGPoint(x: 22.1, y: 19),
                control2: CGPoint(x: 23, y: 18.1)
            )
            path.addLine(to: CGPoint(x: 23, y: 5))
            path.addCurve(
                to: CGPoint(x: 21, y: 3),
                control1: CGPoint(x: 23, y: 3.9),
                control2: CGPoint(x: 22.1, y: 3)
            )
            path.closeSubpath()
            path.move(to: CGPoint(x: 21, y: 17))
            path.addLine(to: CGPoint(x: 3, y: 17))
            path.addLine(to: CGPoint(x: 3, y: 5))
            path.addLine(to: CGPoint(x: 21, y: 5))
            path.closeSubpath()
        case .dynamicRange:
            addPolygon([
                (19, 9), (20.25, 6.25), (23, 5), (20.25, 3.75),
                (19, 1), (17.75, 3.75), (15, 5), (17.75, 6.25)
            ], to: &path)
            addPolygon([
                (11.5, 9.5), (9, 4), (6.5, 9.5), (1, 12),
                (6.5, 14.5), (9, 20), (11.5, 14.5), (17, 12)
            ], to: &path)
            addPolygon([
                (19, 15), (17.75, 17.75), (15, 19), (17.75, 20.25),
                (19, 23), (20.25, 20.25), (23, 19), (20.25, 17.75)
            ], to: &path)
        case .audio:
            path.addRect(CGRect(x: 3, y: 10, width: 2, height: 4))
            path.addRect(CGRect(x: 7, y: 6, width: 2, height: 12))
            path.addRect(CGRect(x: 11, y: 2, width: 2, height: 20))
            path.addRect(CGRect(x: 15, y: 6, width: 2, height: 12))
            path.addRect(CGRect(x: 19, y: 10, width: 2, height: 4))
        case .enhancement, .toneMapping:
            // Text-only pill: `PlayerMetadataBadgeView` draws no icon for it.
            break
        }

        return path.applying(CGAffineTransform(
            a: rect.width / 24,
            b: 0,
            c: 0,
            d: rect.height / 24,
            tx: rect.minX,
            ty: rect.minY
        ))
    }

    private func addPolygon(
        _ points: [(CGFloat, CGFloat)],
        to path: inout Path
    ) {
        guard let first = points.first else { return }
        path.move(to: CGPoint(x: first.0, y: first.1))
        for point in points.dropFirst() {
            path.addLine(to: CGPoint(x: point.0, y: point.1))
        }
        path.closeSubpath()
    }
}

struct PlayerMetadataBadgeView: View {
    let badge: PlayerMetadataBadge

    var body: some View {
        HStack(spacing: PlayerMetadataBadgeMetrics.contentSpacing) {
            HStack(spacing: PlayerMetadataBadgeMetrics.contentSpacing) {
                if badge.kind != .enhancement && badge.kind != .toneMapping {
                    PlayerMetadataBadgeIcon(kind: badge.kind)
                        .fill(badge.tone.color, style: FillStyle(eoFill: true))
                        .frame(
                            width: PlayerMetadataBadgeMetrics.iconSize,
                            height: PlayerMetadataBadgeMetrics.iconSize
                        )
                }
                if let mark = badge.mark {
                    Text(mark)
                }
            }
            .opacity(badge.dimmed ? Palette.textOpacity(PlayerMetadataBadgeMetrics.dimmedOpacity) : 1)
            if let renderedMark = badge.renderedMark {
                Text("→ \(renderedMark)")
            }
        }
        .font(.system(
            size: PlayerMetadataBadgeMetrics.fontSize,
            weight: .bold,
            design: PlayerMetadataBadgeMetrics.fontDesign
        ))
        .tracking(PlayerMetadataBadgeMetrics.tracking)
        .foregroundStyle(badge.tone.color)
        .padding(.horizontal, PlayerMetadataBadgeMetrics.horizontalPadding)
        .padding(.vertical, PlayerMetadataBadgeMetrics.verticalPadding)
        .background {
            if !badge.dimmed {
                Capsule().fill(badge.tone.color.opacity(badge.tone.fillOpacity))
            }
        }
        .overlay {
            Capsule().stroke(
                badge.tone.color.opacity(badge.tone.borderOpacity),
                lineWidth: PlayerMetadataBadgeMetrics.strokeWidth
            )
        }
        .fixedSize(horizontal: true, vertical: false)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(badge.accessibilityLabel)
    }
}

/// The player's quality pills, plus whatever trails them (the pending
/// enhancement chip). The one place the pills are put in a row, so the row's
/// wrapping is what both the player and its layout test exercise.
struct PlayerMetadataBadgeRow<Trailing: View>: View {
    let badges: [PlayerMetadataBadge]
    @ViewBuilder var trailing: Trailing

    var body: some View {
        PlayerChromeFlow {
            ForEach(badges) { badge in
                PlayerMetadataBadgeView(badge: badge)
            }
            trailing
        }
    }
}

/// Lays fixed-size player chrome (the quality pills, the portrait option
/// buttons) out in a row and wraps it onto further lines when the row runs
/// out of width.
///
/// Every pill and control button has a fixed width, so a plain `HStack` of
/// them has a rigid width: their sum. On a portrait phone a transcoded Dolby
/// Vision title with a pending enhancement chip sums to more than the screen,
/// and that rigid width travelled up through the chrome's stacks to the
/// player's root `ZStack`, which grew wider than the display and pushed the
/// close button, the title and the trailing pills off both edges for as long
/// as the controls were up. This layout never reports more width than it is
/// offered, so a row of chrome cannot be what sizes the player.
struct PlayerChromeFlow: Layout {
    var spacing: CGFloat = PlayerMetadataBadgeMetrics.rowSpacing
    var lineSpacing: CGFloat = PlayerMetadataBadgeMetrics.lineSpacing

    struct Line: Equatable {
        var indices: [Int] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    /// Greedy line breaking over the pills' own sizes. `width == nil` is the
    /// ideal-size question and keeps everything on one line.
    static func lines(sizes: [CGSize], width: CGFloat?, spacing: CGFloat) -> [Line] {
        var lines: [Line] = []
        var current = Line()
        for (index, size) in sizes.enumerated() {
            let extended = current.indices.isEmpty ? size.width : current.width + spacing + size.width
            if let width, !current.indices.isEmpty, extended > width {
                lines.append(current)
                current = Line(indices: [index], width: size.width, height: size.height)
            } else {
                current.indices.append(index)
                current.width = extended
                current.height = max(current.height, size.height)
            }
        }
        if !current.indices.isEmpty { lines.append(current) }
        return lines
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let lines = Self.lines(
            sizes: subviews.map { $0.sizeThatFits(.unspecified) },
            width: proposal.width,
            spacing: spacing
        )
        let widest = lines.map(\.width).max() ?? 0
        let height = lines.map(\.height).reduce(0, +)
            + lineSpacing * CGFloat(max(lines.count - 1, 0))
        // A single pill wider than the offer still may not widen the chrome.
        return CGSize(width: min(widest, proposal.width ?? widest), height: height)
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache: inout ()
    ) {
        let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
        var y = bounds.minY
        for line in Self.lines(sizes: sizes, width: bounds.width, spacing: spacing) {
            var x = bounds.minX
            for index in line.indices {
                subviews[index].place(
                    at: CGPoint(x: x, y: y + line.height / 2),
                    anchor: .leading,
                    proposal: ProposedViewSize(
                        width: min(sizes[index].width, bounds.width),
                        height: sizes[index].height
                    )
                )
                x += sizes[index].width + spacing
            }
            y += line.height + lineSpacing
        }
    }
}

struct PlayerOverlayVisibility: Equatable {
    let controls: Bool
    let playbackInfo: Bool
}

/// The player's full-screen size and top safe-area inset: what the Playback
/// info layout is resolved against.
struct PlayerFrame: Equatable {
    var size: CGSize = .zero
    var safeTop: CGFloat = 0
    /// The chrome is laid out inside the safe area while the panel is placed
    /// in full-screen coordinates; these turn a panel edge into a chrome inset.
    var safeBottom: CGFloat = 0
    var safeTrailing: CGFloat = 0
}

extension View {
    /// Reports the space this player is offered, never the size of what it
    /// draws. Playback info is laid out from this frame, and the chrome it
    /// insets can be taller than the room left beside the panel; measuring
    /// the content would feed that overflow back as a larger frame, a larger
    /// panel and more overflow, so the update never converged (the iPhone
    /// froze on Info and the watchdog killed it on close). A clear layer
    /// takes exactly the proposal, whatever the content does.
    func reportsPlayerFrame(_ action: @escaping (PlayerFrame) -> Void) -> some View {
        // The clear layer is the base and the player its overlay: a ZStack
        // would size to its largest child and hand that back to the layer.
        Color.clear
            .onGeometryChange(for: PlayerFrame.self) { proxy in
                PlayerFrame(size: CGSize(width: proxy.size.width + proxy.safeAreaInsets.leading + proxy.safeAreaInsets.trailing,
                                         height: proxy.size.height + proxy.safeAreaInsets.top + proxy.safeAreaInsets.bottom),
                            safeTop: proxy.safeAreaInsets.top,
                            safeBottom: proxy.safeAreaInsets.bottom,
                            safeTrailing: proxy.safeAreaInsets.trailing)
            } action: { action($0) }
            .accessibilityHidden(true)
            .allowsHitTesting(false)
            .overlay(alignment: .topLeading) { self }
    }
}

enum PlayerNaturalEndAction: Equatable {
    case dismiss
    case findNext

    @MainActor
    func perform(
        dismiss: () -> Void,
        findNext: () -> Void
    ) {
        switch self {
        case .dismiss: dismiss()
        case .findNext: findNext()
        }
    }
}

/// Makes every exit from the full-screen player follow the same order:
/// publish the restoring UI state, release playback resources exactly once,
/// then leave the cover on the next main-loop turn. That turn is important on
/// iPadOS — it gives the hosting controller a chance to restore status-bar,
/// Home-indicator, and persistent-overlay preferences before it disappears.
@MainActor
final class PlayerLifecycleCoordinator: ObservableObject {
    @Published private(set) var isTearingDown = false
    private var isBackgrounded = false

    private var didTeardown = false
    private var didFinish = false
    private var pendingCompletions: [@MainActor () -> Void] = []
    private var completionDrainScheduled = false

    func teardown(_ cleanup: () -> Void) {
        guard !didTeardown else { return }
        didTeardown = true
        cleanup()
    }

    func finish(
        teardown cleanup: () -> Void,
        backgroundCompletion: (@MainActor () -> Void)? = nil,
        completion: @escaping @MainActor () -> Void
    ) {
        enqueueCompletion {
            if self.isBackgrounded, let backgroundCompletion {
                backgroundCompletion()
            } else {
                completion()
            }
        }
        guard !didFinish else { return }
        didFinish = true
        isTearingDown = true
        teardown(cleanup)
    }

    /// tvOS suspension can outlive the attached stream's lease. Close while
    /// the app still owns its player so wake returns to the title with a saved
    /// position, rather than exposing a failed item. Inactive is also used for
    /// temporary system UI and must keep the player; iOS keeps its PiP owner.
    func sceneChanged(
        to phase: ScenePhase,
        teardown cleanup: () -> Void,
        completion: @escaping @MainActor () -> Void
    ) {
        #if os(tvOS)
        isBackgrounded = phase == .background
        guard isBackgrounded, !didFinish else { return }
        finish(teardown: cleanup, completion: completion)
        #endif
    }

    /// Cleanup and the tearing-down state are write-once; completion ownership
    /// is not. Queue every caller, including one that arrives after `didFinish`,
    /// and deliver in order on the next main-loop turn.
    private func enqueueCompletion(_ completion: @escaping @MainActor () -> Void) {
        pendingCompletions.append(completion)
        guard !completionDrainScheduled else { return }
        completionDrainScheduled = true
        Task { @MainActor in
            await withCheckedContinuation {
                (continuation: CheckedContinuation<Void, Never>) in
                DispatchQueue.main.async { continuation.resume() }
            }
            let completions = pendingCompletions
            pendingCompletions.removeAll()
            completionDrainScheduled = false
            for completion in completions { completion() }
        }
    }
}

#if os(iOS)
struct PlayerSystemOverlayPreferences {
    let statusBarHidden: Bool
    let persistentOverlays: Visibility

    static let restoredAfterPlayback = Self(
        statusBarHidden: false,
        persistentOverlays: .automatic
    )

    static func resolve(
        controlsVisible: Bool,
        persistentContentVisible: Bool
    ) -> Self {
        let systemChromeVisible = controlsVisible || persistentContentVisible
        return Self(
            statusBarHidden: !systemChromeVisible,
            persistentOverlays: systemChromeVisible ? .automatic : .hidden
        )
    }
}

struct PlayerSystemOverlayModifier: ViewModifier {
    let preferences: PlayerSystemOverlayPreferences

    func body(content: Content) -> some View {
        content
            // The custom AVPlayerLayer surface has no AVPlayerViewController to
            // retire iPadOS chrome for it. Keep system chrome in the same state
            // as the controls the viewer actually asked to show.
            .statusBarHidden(preferences.statusBarHidden)
            .persistentSystemOverlays(preferences.persistentOverlays)
    }
}

/// The landscape/iPad transport keeps its fixed control groups at the edges
/// and gives every remaining point to the timeline. Keeping this as a real
/// layout boundary prevents a `fixedSize` measurement from becoming the
/// selected row's final width inside `ViewThatFits`.
struct PlayerTouchWideRow<Transport: View, Timeline: View, Options: View>: View {
    let transport: Transport
    let timeline: Timeline
    let options: Options

    init(
        @ViewBuilder transport: () -> Transport,
        @ViewBuilder timeline: () -> Timeline,
        @ViewBuilder options: () -> Options
    ) {
        self.transport = transport()
        self.timeline = timeline()
        self.options = options()
    }

    var body: some View {
        HStack(spacing: 8) {
            transport
            timeline
                .layoutPriority(1)
            options
        }
        .frame(maxWidth: .infinity)
    }
}
#endif

/// The portrait phone's option buttons. Up to eight fixed-width buttons are
/// more than a narrow phone holds on one line, so they wrap.
struct PlayerCompactOptionRow<Options: View>: View {
    @ViewBuilder var options: Options

    var body: some View {
        PlayerChromeFlow(spacing: 8, lineSpacing: 8) { options }
    }
}

/// The production marker content shared by the player and its layout tests.
///
/// A chapterless file still offers Skip Credits from a duration-based estimate,
/// and the server marks that marker `chapter: false` so the UI can hedge
/// (ARCHITECTURE.md §6). The hedge is the whole point: an estimate that looks
/// exactly like a chapter-derived button reads as a bug rather than as the
/// guess it is. A marker that is chapter-derived — or that omits the field, as
/// an older server does — keeps the exact presentation.
///
/// The hedge leads rather than trails. This label is one line at every text
/// size, so an accessibility size truncates its tail; a trailing "(est.)" would
/// be the first thing to disappear at exactly the size that needs it most.
struct PlayerMarkerButtonLabel: View {
    let title: String
    var estimated: Bool = false

    /// The hollow glyph is the second signal, for a viewer who reads the icon
    /// before the text: an outline against the exact marker's solid fill.
    static let exactSymbol = "forward.end.fill"
    static let estimatedSymbol = "forward.end"
    static let estimatedMark = "≈"

    /// Provenance is authoritative when present. `chapter` remains the
    /// compatibility fallback for an older server.
    static func isEstimated(_ marker: Marker) -> Bool {
        marker.isEstimated
    }

    static func symbol(estimated: Bool) -> String {
        estimated ? estimatedSymbol : exactSymbol
    }

    static func displayTitle(_ title: String, estimated: Bool) -> String {
        estimated ? "\(estimatedMark) \(title)" : title
    }

    /// VoiceOver reads neither the glyph nor the mark, so it gets the hedge in
    /// words instead.
    static func accessibilityLabel(_ title: String, estimated: Bool) -> String {
        estimated ? "\(title), estimated" : title
    }

    var body: some View {
        Label(
            Self.displayTitle(title, estimated: estimated),
            systemImage: Self.symbol(estimated: estimated)
        )
        .font(.system(.caption, design: .monospaced))
        .lineLimit(1)
        .accessibilityLabel(Self.accessibilityLabel(title, estimated: estimated))
    }
}

/// Keeps transient playback actions compact and pinned to the trailing edge of
/// the transport chrome at every viewport width.
struct PlayerTrailingControlRow<Control: View>: View {
    let control: Control

    init(@ViewBuilder control: () -> Control) {
        self.control = control()
    }

    var body: some View {
        HStack {
            Spacer(minLength: 0)
            control
                #if os(tvOS)
                .fixedSize(horizontal: true, vertical: false)
                #endif
        }
        .frame(maxWidth: .infinity)
    }
}

/// Source vs delivered vs rendered, for the one badge that has to answer both
/// "what is this file?" and "what am I getting?" — MEDIA-BADGES-PLAN.md §2.
///
/// A reporter and nothing else. No value computed here reaches a decision, a
/// capability query, or a session request; the badge changed, the pipeline did
/// not (that plan's §9).
enum DynamicRange {
    static let dolbyVision = "dolby_vision"
    static let hdr10 = "hdr10"
    static let hlg = "hlg"
    static let sdr = "sdr"

    /// The coarse grade of a source in the server's own vocabulary, so a source
    /// and `delivered_dynamic_range` compare by string equality. Both fields
    /// are read because a file can carry only the rich `hdr_format` label.
    static func source(hdr: String?, hdrFormat: String?) -> String? {
        let label = hdrFormat?.trimmingCharacters(in: .whitespaces) ?? ""
        let coarse = hdr?.trimmingCharacters(in: .whitespaces).lowercased() ?? ""
        if coarse == dolbyVision || label.localizedCaseInsensitiveContains("dolby") {
            return dolbyVision
        }
        if coarse == sdr { return nil }
        if !coarse.isEmpty { return coarse }
        if label.isEmpty { return nil }
        // "HDR10+", "HDR10", "SMPTE ST 2084" — anything left that names a grade
        // without saying HLG is a PQ grade.
        return label.localizedCaseInsensitiveContains("hlg") ? hlg : hdr10
    }

    /// The terse chip text used by the web player. Dolby Vision retains its
    /// probed profile (`DV P8`); other HDR formats use the already-short rich
    /// source string when one is available.
    static func sourceMark(_ grade: String, hdrFormat: String?) -> String {
        let rich = hdrFormat?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if grade == dolbyVision {
            if let profile = dolbyVisionProfile(in: rich) {
                return "DV P\(profile)"
            }
            return "DV"
        }
        return rich.isEmpty ? shortLabel(grade) : rich.uppercased()
    }

    static func sourceLabel(_ grade: String, hdrFormat: String?) -> String {
        let rich = hdrFormat?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return rich.isEmpty ? longLabel(grade) : rich
    }

    /// The source's profile as a number, for comparing against the delivered
    /// one rather than for display.
    ///
    /// Reads the same label `sourceMark` already reads, so the two can never
    /// disagree about which profile the file carries. A row scanned before the
    /// profile columns existed carries the bare string "Dolby Vision" with no
    /// number in it, and then there is no answer and no arrow — reading a
    /// number out of prose that does not have one is how a badge invents a
    /// conversion that never happened.
    static func dolbyVisionProfileNumber(in hdrFormat: String?) -> Int? {
        let rich = hdrFormat?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard let digits = dolbyVisionProfile(in: rich) else { return nil }
        return Int(digits)
    }

    private static func dolbyVisionProfile(in label: String) -> String? {
        guard let range = label.range(
            of: #"profile\s*[0-9]+"#,
            options: [.regularExpression, .caseInsensitive]
        ) else { return nil }
        let digits = label[range].filter { $0.isNumber }
        return digits.isEmpty ? nil : String(digits)
    }

    /// Whether a delivered `"hdr10"` carries HDR10+ metadata, from the server's
    /// `delivered_hdr10plus` / `sent_stream.video.hdr10plus`.
    ///
    /// A sibling of `deliveredDolbyVisionProfile`: the grade stays `"hdr10"`
    /// for every control decision and this only decides the label.
    enum HDR10PlusDelivery: String {
        case copied
        case carried
        case generated
        case notCarried = "not_carried"

        /// The delivered picture has HDR10+ metadata.
        var isCarried: Bool { self != .notCarried }
    }

    /// The typed answer, or nil for absent and for any string this client does
    /// not know — an unknown word is "no answer", never a guess.
    static func hdr10PlusDelivery(_ raw: String?) -> HDR10PlusDelivery? {
        raw.flatMap { HDR10PlusDelivery(rawValue: $0.trimmingCharacters(in: .whitespaces).lowercased()) }
    }

    /// Short label for a delivered grade, composing the HDR10+ attribute:
    /// `"hdr10"` with copied/carried/generated reads `HDR10+`; anything else is
    /// `shortLabel`, so an absent attribute reproduces today's text.
    static func deliveredShortLabel(_ grade: String, hdr10Plus: String?) -> String {
        grade == hdr10 && hdr10PlusDelivery(hdr10Plus)?.isCarried == true ? "HDR10+" : shortLabel(grade)
    }

    /// `deliveredShortLabel` for sentences.
    static func deliveredLongLabel(_ grade: String, hdr10Plus: String?) -> String {
        grade == hdr10 && hdr10PlusDelivery(hdr10Plus)?.isCarried == true ? "HDR10+" : longLabel(grade)
    }

    /// Whether the source file itself is HDR10+, from its rich label (or a
    /// coarse `hdr10plus`). The coarse grade alone cannot say.
    static func sourceIsHDR10Plus(hdr: String?, hdrFormat: String?) -> Bool {
        if hdr?.trimmingCharacters(in: .whitespaces).lowercased() == "hdr10plus" { return true }
        return hdrFormat?.localizedCaseInsensitiveContains("hdr10+") == true
    }

    static func shortLabel(_ grade: String) -> String {
        switch grade {
        case Self.dolbyVision: return "DV"
        case Self.hdr10: return "HDR10"
        case Self.hlg: return "HLG"
        case Self.sdr: return "SDR"
        default: return grade.uppercased()
        }
    }

    static func longLabel(_ grade: String) -> String {
        switch grade {
        case Self.dolbyVision: return "Dolby Vision"
        case Self.hdr10: return "HDR10"
        case Self.hlg: return "HLG"
        case Self.sdr: return "SDR"
        default: return grade.uppercased()
        }
    }

    /// What is on the panel. Delivered bits are necessary but not sufficient:
    /// an HDR10 direct play on an SDR display is delivered HDR and rendered
    /// SDR. `AVPlayer.eligibleForHDRPlayback` (via `Caps.displayIsHDR`) is the
    /// documented signal and the whole of it — there is no public per-variant
    /// introspection for HLS, and headroom polling is a stated non-goal.
    static func rendered(delivered: String, displayHDR: Bool) -> String {
        (delivered != sdr && !displayHDR) ? sdr : delivered
    }

    /// The server already says *why* ("Dolby Vision metadata removed for this
    /// device; compatible HDR base kept") — better than anything invented here.
    /// Only borrow a reason that is actually about the picture.
    static func reason(from reasons: [String]?) -> String? {
        reasons?.first {
            $0.localizedCaseInsensitiveContains("dolby vision")
                || $0.localizedCaseInsensitiveContains("hdr")
                || $0.localizedCaseInsensitiveContains("tone")
        }
    }
}

/// Full-screen Apple player with an explicit on-demand transport. AVPlayer
/// sees a growing plurx HLS playlist as an EVENT stream while the server is
/// producing it, so relying on the system overlay alone labels a movie LIVE
/// and can replace Pause with Stop. The controls here use the known film
/// runtime and work for direct, remux, and transcode delivery alike.
struct PlayerView: View {
    static let controlAutoHideDelayNanoseconds: UInt64 = 4_000_000_000

    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    @EnvironmentObject private var remotePlayback: RemotePlaybackAdapter
    @State private var remoteOwner = UUID()
    @State private var encoreBottomStrip: CGFloat = 0
    #if os(iOS)
    /// How much of About's words is showing under the controls.
    @State private var aboutRevealed = EncoreAboutRevealed.Value()
    #endif
    @State private var remoteTrackMenu: CinemaRemoteTrackKind?
    @State private var networkPreview = RemotePreviewOwnership()
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase

    let itemId: Int
    let fileId: Int
    let startMs: Int
    let durationMs: Int
    let title: String
    var progressOffsetMs: Int = 0
    var itemDurationMs: Int? = nil
    var subtitle: String? = nil
    var year: Int? = nil
    var airDate: String? = nil
    var overview: String? = nil
    var offlineItem: OfflineItem? = nil
    /// The detail screen's pre-play track choice, spent on this playback only.
    var selection: PrePlaySelection = .none
    /// Debug acceptance can choose a deterministic first rung without racing a
    /// remote-control quality change against the initial session open.
    var initialHeight: Int? = nil
    var diagnosticProbesEnabled = false
    var initialCapabilities: CapabilitySnapshot? = nil
    var returnToChannel: (() -> Void)? = nil
    var onPlayNext: ((PlayContext) -> Void)?
    var onReturnToSeries: ((Int) -> Void)?
    /// Hands the owning detail screen the last on-screen position immediately.
    /// The server progress write is intentionally best-effort and asynchronous;
    /// without this handoff the still-present detail view keeps rendering the
    /// resume point it loaded before playback began.
    var onPlaybackStopped: ((Int) -> Void)?

    @StateObject private var controller = PlayerController()
    @StateObject private var pictureInPicture = PictureInPictureController()
    @StateObject private var lifecycle = PlayerLifecycleCoordinator()
    @State private var showStats = false
    #if os(tvOS)
    /// Bottom of the Marquee player header, for its scrim. Unused otherwise.
    @State private var marqueeHeaderBottom: CGFloat = 0
    #endif
    #if os(iOS)
    /// The pending-enhancement chip's stage popover. Closed with the session
    /// it described.
    @State private var enhancementStagesOpen = false
    @State private var enhancementJob: EnhancementJobRef?
    #endif
    /// The stored Playback info preference (design §3, "Stored setting").
    @State private var statsMode = PlaybackStatsMode.persisted()
    /// Where the viewer is inside the panel.
    @State private var infoNavigation = PlaybackInfoNavigation()
    /// The pinned stats strip. A stored Compact pins it on touch; on a
    /// television it is pinned only from Overview's row and never stored.
    @State private var stripPinned = false
    /// When this playback opened, for "Starting · 4 s".
    @State private var openedAt = Date()
    /// The player's full-screen size and top inset, for the panel layout.
    @State private var playerFrame = PlayerFrame()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    #endif
    @State private var findingNext = false
    @State private var nextEpisodeTask: Task<Void, Never>?
    /// The Up next card's episode, while the card is up.
    @State private var upNext: UpNextTarget?
    @State private var isScrubbing = false
    @State private var scrubMs = 0.0
    @State private var pendingMs: Int?
    @State private var controlsVisible = true
    @State private var showingCaptionTools = false
    @State private var choosingAISpokenLanguage = false
    @State private var pendingCaptionTools = false
    @State private var confirmingCaptionPiP = false
    @State private var confirmingLocalCaptionOutput = false
    @State private var pendingCaptionTask: CaptionTask?
    @State private var pendingCaptionAsset: CaptionAsset?
    @State private var autoHideGeneration = 0
    #if os(iOS)
    @State private var activeOptionMenu: PlayerOptionMenu?
    /// Encore's About sheet is pulled up.
    @State private var aboutOpen = false
    #endif
    #if os(tvOS)
    @FocusState private var focusedControl: PlayerControl?
    @State private var lastFocusedControl: PlayerControl = .playPause
    @StateObject private var timelineHold = PlayerTimelineHoldRepeater()
    @StateObject private var selectHold = PlayerSelectHold()
    /// When the viewer last skipped back, while the replay hint is still due.
    @State private var skippedBackAt: Date?
    @State private var repeatedInput: PlayerContractInput?
    @State private var repeatCount = 0
    @State private var lastMoveAt: TimeInterval = 0
    @State private var tvMenuOpen = false
    @State private var menuOpener: PlayerControl = .playPause
    #endif
    /// More is open: the television's sheet, or Encore's panel everywhere.
    @State private var tvMoreOpen = false
    /// What a choice in Encore's More opens once the panel has gone.
    @State private var afterMore: (() -> Void)?

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.black.ignoresSafeArea()

            PlayerSurface(
                player: controller.player,
                stagedPlayer: controller.stagedSurfacePlayer,
                surfaceChanged: { surface, attached in controller.attachPlaybackSurface(surface, attached: attached) },
                pictureInPicture: pictureInPicture,
                pgsOverlay: controller.pgsOverlayWindow,
                captionWindow: controller.deviceCaptions.window ?? controller.progressiveCaptions.window,
                captionHint: controller.captionHintSource,
                captionPlacementChanged: { controller.noteCaptionPlacement($0) },
                allowsAutomaticPictureInPicture: !controller.progressiveCaptionOutputSelected,
                allowsPictureInPicture: PlayerSurface.shouldAllowPictureInPicture(
                    isTearingDown: lifecycle.isTearingDown,
                    pgsOverlayIsActive: controller.pgsOverlayIsActive
                ),
                presentationTargetChanged: { width, height in
                    controller.updatePresentationTarget(widthPx: width, heightPx: height)
                },
                captionClearance: playbackInfoCaptionClearance,
                bottomChromeHeight: showStats || pictureInPicture.isActive ? 0 : max(0, encoreBottomStrip - aboutLift)
            )
                .ignoresSafeArea()
                // The panel refits the picture by transform alone, so the
                // surface's bounds — and the size it reports to playback
                // decisions — never change (design §3).
                .playbackInfoRefit(playbackInfoRefit)
                #if os(iOS)
                // About's words push the controls up; the picture goes with
                // them where there is room, so nothing more of it is covered.
                // Under the hand it follows the hand; let go, it settles as
                // the words do.
                .offset(y: -aboutLift)
                .animation(aboutRevealed.dragging || reduceMotion ? nil : EncoreAboutSheetMetrics.settle, value: aboutLift)
                #endif

            #if os(tvOS)
            if lifecycle.isTearingDown {
                // Keep the presented cover in the focus system until the next
                // main-loop turn dismisses it. Removing every focusable child
                // first produces a transient "no focusable views" state.
                Color.clear
                    .contentShape(Rectangle())
                    .ignoresSafeArea()
                    .focusable()
                    .focusEffectDisabled()
                    .accessibilityHidden(true)
            }
            #endif

            if !lifecycle.isTearingDown {
                #if os(tvOS)
                // Not while the stream has failed: the surface is full-screen,
                // focusable and carries the remote adapter, so once the chrome
                // had auto-hidden it sat in front of the retry buttons
                // consuming every direction — `failed × up/down` is `ignore`,
                // and only Menu got out.
                // Nor under the Up next card, whose buttons it would cover
                // and whose focus it would take.
                if !controlsVisible && !controller.isPlaybackBlocked && upNext == nil {
                    PlayerRevealSurface(state: inputState, apply: applyPlayerInputOutcome)
                }
                #endif

                #if os(iOS)
                Color.clear
                    .contentShape(Rectangle())
                    .ignoresSafeArea()
                    .onTapGesture {
                        let input = PlayerContractInput.tapSurface
                        _ = applyPlayerInputOutcome(
                            PlayerInputRouting.route(
                                surface: .touch,
                                state: inputState(),
                                input: input
                            ),
                            input: input
                        )
                    }
                    .accessibilityLabel("Show or hide playback controls")
                #endif

                if controller.isPlaybackBlocked {
                    failureView
                } else {
                    if overlayVisibility.controls {
                        // Drawn as its own view: see `PlayerChrome`.
                        makePlayerChrome()
                        #if os(iOS)
                        // The transport stays live beside the panel, clear of it.
                        .padding(playbackInfoChromeInsets)
                        #endif
                        #if os(tvOS)
                        // Marquee puts the title, pills and playback method
                        // top-leading, on their own dark scrim.
                        .background(alignment: .top) {
                            if marqueeChrome {
                                MarqueePlayerHeaderScrim(headerBottom: marqueeHeaderBottom)
                            }
                        }
                        // A bottom scrim so white chrome reads over a bright
                        // picture without boxing each label.
                        .background(alignment: .bottom) {
                            PlayerControlsScrim()
                        }
                        #endif
                        .transition(.opacity)
                    }

                    if overlayVisibility.playbackInfo {
                        playbackInfoPanel
                    } else if stripPinned {
                        playbackInfoStrip
                    }
                }

                // ONE progress surface, drawn by the presenter's verdict.
                // `isChangingStream` used to draw a spinner here and
                // `isPlaybackWaiting` a second box below it, so two things
                // decided what covered the picture — the exact defect the
                // contract exists to kill. Both are faults now
                // (`client_preparing`, `media_waiting`).
                //
                // One owner, two renders, and §3.1 is emphatic about the
                // difference: the box covers the picture, the indicator sits
                // beside one that is playing. They must never be the same view.
                if let progress = controller.progressSurfaceRender, !findingNext {
                    switch progress {
                    case .blocking: playbackProgressSurface
                    case .indicator: playbackProgressIndicator
                    }
                }

                #if os(tvOS)
                SubtitleReplayOverlay(
                    label: controller.subtitleReplay.pillLabel,
                    concealed: controller.isPlaybackBlocked || findingNext || upNext != nil,
                    topInset: controlsVisible && marqueeChrome ? marqueeHeaderBottom - playerFrame.safeTop : 0
                )
                #endif

                if findingNext {
                    VStack(spacing: 10) {
                        ProgressView().tint(.white)
                        Text("Up next…")
                            .font(.system(.callout, design: .monospaced))
                            .foregroundColor(.white)
                    }
                    .padding(18)
                    .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12))
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }

                if let upNext {
                    UpNextCard(
                        target: upNext, autoplay: model.autoplay, viewer: BingeViewer(id: model.userId),
                        onPlay: { context in
                            self.upNext = nil
                            guard let onPlayNext else { finishPlayback(); return }
                            finishPlayback(continuingPlayback: true) { onPlayNext(context) }
                        },
                        onClose: { finishPlayback() },
                        onCancel: cancelUpNext
                    )
                    .id(upNext.item.id)
                }

                if let banner = playbackBannerSurface,
                   let message = Self.bannerMessage(for: banner) {
                    playbackBanner(banner, message: message)
                }
            }
        }
        .marqueeDarkGround()
        #if os(iOS)
        .onPreferenceChange(EncoreBottomStripHeight.self) { encoreBottomStrip = $0 }
        #if os(iOS)
        .onPreferenceChange(EncoreAboutRevealed.self) { aboutRevealed = $0 }
        #endif
        .modifier(EncoreSubtitlePresentation(presented: compactSubtitles, scope: remoteScope + ":tracks",
                                             trackCount: controller.subtitles.count, choices: { panelChoices(.subtitles) },
                                             onDismiss: finishTrackPanel))
        #endif
        .diagnosticReportHost(owner: "player")
        .remoteScope(remoteScope)
        .background(RemoteOwnedPresentationProbe(navigation: remoteNavigation, token: remoteOwner, scope: remoteScope))
        .remoteRestricted(showStats)
        .remoteChoicePresentation(isPresented: remotePanelOpen, scope: remoteScope + (remoteTrackMenu == nil ? ":more" : ":tracks"), backdrop: .video, onDismiss: finishTrackPanel) {
            if let kind = remoteTrackMenu {
                RemoteChoicePanel(scope: remoteScope + ":tracks", title: kind.rawValue.capitalized, choices: panelChoices(kind))
            }
            if encoreMoreOpen {
                RemoteChoicePanel(scope: remoteScope + ":more", title: "More", choices: encoreMoreChoices)
            }
        }
        .modifier(EncoreCaptionPictureInPicture(encore: model.layout == .encore, confirming: $confirmingCaptionPiP) {
            controller.selectSubtitle(nil)
            pictureInPicture.toggle()
        })
        #if os(tvOS)
        .playerRemoteAdapter(
            .root,
            state: inputState,
            apply: applyPlayerInputOutcome,
            timelineHold: timelineHold,
            selectHold: selectHold,
            // The Up next card's own buttons have the remote.
            selectHoldAllowed: { upNext == nil && !findingNext && !lifecycle.isTearingDown },
            // Chrome that hid in mid-press would take the pressed button, and
            // the hold with it.
            selectHoldBegan: { if controlsVisible { restartAutoHideTimer() } }
        )
        #endif
        .task {
            #if os(iOS)
            if let offlineItem {
                controller.startOffline(model: model, item: offlineItem)
            } else {
                controller.start(
                    model: model,
                    itemId: itemId,
                    fileId: fileId,
                    startMs: startMs,
                    durationMs: durationMs,
                    progressOffsetMs: progressOffsetMs,
                    itemDurationMs: itemDurationMs,
                    title: title,
                    selection: selection,
                    initialHeight: initialHeight,
                    diagnosticProbesEnabled: diagnosticProbesEnabled
                )
            }
            #else
            controller.start(
                model: model,
                itemId: itemId,
                fileId: fileId,
                startMs: startMs,
                durationMs: durationMs,
                progressOffsetMs: progressOffsetMs,
                itemDurationMs: itemDurationMs,
                title: title,
                selection: selection,
                initialHeight: initialHeight,
                diagnosticProbesEnabled: diagnosticProbesEnabled,
                initialCapabilities: initialCapabilities
            )
            #endif
            #if os(tvOS)
            try? await Task.sleep(nanoseconds: 100_000_000)
            focusedControl = .playPause
            #endif
        }
        .onChange(of: scenePhase) { _, phase in
            lifecycle.sceneChanged(
                to: phase,
                teardown: { teardownPlayback() },
                completion: { dismiss() }
            )
        }
        .onDisappear {
            remotePlayback.detach(remoteOwner)
            remoteNavigation.detachPresentation(remoteOwner)
            #if os(iOS)
            controller.remoteInput = nil
            #endif
            lifecycle.teardown { teardownPlayback() }
        }
        .onAppear {
            attachRemotePlayback()
            remoteNavigation.setOrder(scope: remoteScope, keys: ["player:timeline", "player:play", "player:audio", "player:subtitles", "player:quality"]
                                            + (model.layout == .encore ? ["player:more"] : []), columns: 1)
            // The lock screen and the control centre reach the same player, so
            // they route through the same table: a skip while a scrub is
            // pending is `ignore`, and play/pause commits it first.
            #if os(iOS)
            controller.remoteInput = { input in
                applyPlayerInputOutcome(
                    PlayerInputRouting.route(
                        surface: .touch,
                        state: inputState(aboutIsMenu: false),
                        input: input
                    ),
                    input: input
                )
            }
            #endif
        }
        .task(id: autoHideGeneration) {
            guard Self.shouldAutoHideControls(
                visible: controlsVisible,
                playing: controller.isPlaying,
                scrubbing: isScrubbing,
                changingStream: controller.isChangingStream,
                optionMenuOpen: optionMenuOpen,
                failed: controller.isPlaybackBlocked,
                infoOpen: showStats,
                previewPending: pendingMs != nil,
                tearingDown: lifecycle.isTearingDown
            ) else { return }
            try? await Task.sleep(nanoseconds: Self.controlAutoHideDelayNanoseconds)
            guard !Task.isCancelled,
                  Self.shouldAutoHideControls(
                      visible: controlsVisible,
                      playing: controller.isPlaying,
                      scrubbing: isScrubbing,
                      changingStream: controller.isChangingStream,
                      optionMenuOpen: optionMenuOpen,
                      failed: controller.isPlaybackBlocked,
                      infoOpen: showStats,
                      previewPending: pendingMs != nil,
                      tearingDown: lifecycle.isTearingDown
                  ) else { return }
            hideControls()
        }
        .sheet(isPresented: $showingCaptionTools) {
            NavigationStack {
                ProgressiveCaptionControls(session: controller.progressiveCaptions,
                    request: { requestLocalCaptions(task: $0) }, select: { requestLocalCaptions(asset: $0) },
                    textTranslation: controller.subtitleTextTranslation, useTextCaption: { controller.useTranslatedTextCaption($0) })
                    .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Done") { showingCaptionTools = false } } }
                    .confirmationDialog("Return playback to this device for progressive captions?", isPresented: $confirmingLocalCaptionOutput, titleVisibility: .visible) {
                        Button("Use captions on this device") {
                            confirmingLocalCaptionOutput = false
                            controller.useLocalCaptionOutput()
                            if pictureInPicture.isActive { pictureInPicture.toggle() }
                            applyPendingCaptionOutput()
                        }
                        Button("Keep current output", role: .cancel) { pendingCaptionTask = nil; pendingCaptionAsset = nil }
                    } message: { Text("Progressive text is drawn locally. Original captions remain available for system playback outputs.") }
            }
        }
        .onChange(of: pictureInPicture.isActive) { _, active in if !active { applyPendingCaptionOutput() } }
        .onReceive(controller.player.publisher(for: \.isExternalPlaybackActive)) { active in
            if !active { applyPendingCaptionOutput() }
        }
        .onChange(of: remoteTrackMenu) { _, _ in remoteNavigation.contextChanged() }
        .onChange(of: fileId) { _, _ in
            remoteNavigation.contextChanged()
            attachRemotePlayback()
            openedAt = Date()
            // The pin belongs to one playback (design §3): the next file starts unpinned.
            stripPinned = false
        }
        .reportsPlayerFrame { playerFrame = $0 }
        .onChange(of: controller.isPlaying) { _, _ in revealControlsForStreamChange() }
        #if os(iOS)
        .onChange(of: controller.currentSessionId) { _, _ in enhancementStagesOpen = false }
        .sheet(item: $enhancementJob) { job in
            EnhancementWorkView(jobId: job.id) { enhancementJob = nil }.environmentObject(model)
        }
        #endif
        .onChange(of: controller.isChangingStream) { _, _ in revealControlsForStreamChange() }
        // PiP declares its own presentation and its own failures. Neither is
        // this controller's to guess at, so the view hands both over and the
        // banner reads only the presenter (contract §3.4, §4).
        .onChange(of: pictureInPicture.isActive) { _, active in
            controller.notePictureInPictureActive(active)
        }
        .onChange(of: pictureInPicture.errorMessage) { _, message in
            controller.notePictureInPictureFailure(message)
        }
        .onChange(of: showStats) { _, _ in restartAutoHideTimer() }
        .onChange(of: isScrubbing) { _, _ in restartAutoHideTimer() }
        .onChange(of: pendingMs) { _, _ in restartAutoHideTimer() }
        .onChange(of: optionMenuOpen) { _, _ in restartAutoHideTimer() }
        #if os(iOS)
        // Chrome that goes takes the sheet with it: the next reveal starts closed.
        .onChange(of: controlsVisible) { _, visible in if !visible { aboutOpen = false } }
        // Playback info takes the picture's place; About gives way to it.
        .onChange(of: showStats) { _, shown in if shown { aboutOpen = false } }
        #endif
        .onChange(of: controller.finished) { _, finished in
            let action = itemDurationMs != nil && offlineItem == nil
                ? Self.audiobookNaturalEndAction(
                    finished: finished,
                    alreadyFinding: findingNext
                )
                : Self.naturalEndAction(
                    finished: finished,
                    offline: offlineItem != nil
                )
            guard let action else { return }
            // Leave the SwiftUI update transaction before publishing teardown
            // state and replacing the AVPlayer item.
            Task { @MainActor in
                await Task.yield()
                guard !lifecycle.isTearingDown else { return }
                handleNaturalEnd(action)
            }
        }
        #if os(tvOS)
        .defaultFocus($focusedControl, .playPause, priority: .userInitiated)
        .onChange(of: controller.isPlaybackBlocked) { _, blocked in
            guard blocked else { return }
            focusedControl = Self.failureFocusTarget(for: controller.surface.surface)
        }
        .onChange(of: focusedControl) { oldControl, newControl in
            // Up from the About handle is the focus engine's own move, and it
            // lands on whichever control is nearest. The shelf is left for
            // the control the viewer came from, as Back leaves it.
            let opener = lastFocusedControl
            if oldControl?.isAboutControl == true, let newControl, newControl.isTransportControl,
               opener.isTransportControl, newControl != opener {
                focusedControl = opener
                return
            }
            if let newControl, newControl.isChromeControl {
                lastFocusedControl = newControl
            }
            if let oldControl,
               oldControl.isTransportControl,
               newControl == nil,
               controlsVisible,
               !showStats {
                menuOpener = oldControl
                tvMenuOpen = true
            } else if newControl != nil {
                tvMenuOpen = false
            }
            if controlsVisible { restartAutoHideTimer() }
        }
        #endif
        #if os(iOS)
        .modifier(PlayerSystemOverlayModifier(
            preferences: playerSystemOverlayPreferences
        ))
        #endif
    }

    private func handleNaturalEnd(_ action: PlayerNaturalEndAction) {
        action.perform(
            dismiss: { finishPlayback() },
            findNext: {
                nextEpisodeTask?.cancel()
                if itemDurationMs != nil {
                    findingNext = true
                    nextEpisodeTask = Task {
                        let next = await model.nextAudiobookPart(itemId: itemId, after: fileId)
                        guard !Task.isCancelled, !lifecycle.isTearingDown else { return }
                        findingNext = false
                        guard let next, let onPlayNext else {
                            finishPlayback()
                            return
                        }
                        finishPlayback(continuingPlayback: true) { onPlayNext(next) }
                    }
                    return
                }
                // An episode raises the Up next card whatever the autoplay
                // setting, which decides only whether its countdown runs. The
                // lookup shows its spinner only to someone who asked for
                // autoplay; anything with no next episode closes as before.
                // In Picture in Picture the card cannot be seen, so with
                // autoplay on and a playable next episode the player goes
                // straight on, as it always did; otherwise the card waits
                // over the ended player for the person's return.
                findingNext = model.autoplay
                nextEpisodeTask = Task {
                    let next = onPlayNext == nil ? nil : await model.upNextTarget(after: itemId)
                    guard !Task.isCancelled, !lifecycle.isTearingDown else { return }
                    findingNext = false
                    guard let next else {
                        finishPlayback()
                        return
                    }
                    // Seeking back during the lookup made it play again.
                    guard controller.finished else { return }
                    if Self.upNextArrival(pictureInPicture: pictureInPicture.isActive, autoplay: model.autoplay,
                                          playable: next.facts.playable) == .playNow,
                       let context = next.context, let onPlayNext {
                        finishPlayback(continuingPlayback: true) { onPlayNext(context) }
                        return
                    }
                    hideControls()
                    withAnimation(model.layout == .encore && !UIAccessibility.isReduceMotionEnabled ? .easeInOut(duration: 0.35) : nil) {
                        upNext = next
                    }
                }
            }
        )
    }

    /// The red strip beside the picture, read from the presenter and from
    /// nothing else. A PiP failure is a `degraded` fault in the same model
    /// (contract §4), so there is no second source to fall back to.
    ///
    /// It carries whatever the presenter is showing that is not a prompt or a
    /// terminal — a notice, a hold, a recovery step, a refused change — which
    /// is the same set of sentences `playbackNotice ?? playbackError` used to
    /// carry whenever `failed` was false. The prompt and the terminal are
    /// `failureView`, and the call site already excludes them.
    private var playbackBannerSurface: PlaybackSurface? {
        let surface = controller.surface.surface
        // The KIND, not "not blocked". `banner` is the contract's notice strip
        // and the other kinds each have their own render — `blocking` is
        // `failureView` or the full-screen progress box, `indicator` is the
        // in-chrome capsule. Asking only whether the viewer was blocked drew
        // this strip UNDERNEATH the capsule for every indicator: one fault,
        // two overlays, which is the thing §3.1 separates the kinds to stop.
        guard surface.kind == .banner else { return nil }
        return surface
    }

    private var playbackBannerMessage: String? {
        playbackBannerSurface.flatMap(Self.bannerMessage(for:))
    }

    /// The sentence a banner carries.
    ///
    /// `detail` is the sentence in the ordinary case — a server's refusal, a
    /// recovery step's reason, a PiP failure's own words — and `title` is the
    /// heading the full-screen view puts above it. A DEMOTED fault is the
    /// exception, and §3.2 is the reason: the demotion rewrites the title to
    /// "Playback recovered" and deliberately KEEPS the old failure sentence in
    /// `detail`, because the fault's Try again still has to know what it is
    /// about. Reading `detail` there made the banner announce the thing that
    /// failed at the exact moment the picture came back.
    static func bannerMessage(for surface: PlaybackSurface) -> String? {
        guard let fault = surface.fault else { return nil }
        if surface.isDemoted { return fault.title ?? fault.detail }
        return fault.detail ?? fault.title
    }

    /// The chrome, given everything it reads or changes (`PlayerChrome`).
    /// It returns the concrete struct, so the body holds one value of a known
    /// size.
    private func makePlayerChrome() -> PlayerChrome {
        #if os(iOS)
        PlayerChrome(
            controller: controller,
            model: model,
            pictureInPicture: pictureInPicture,
            title: title,
            subtitle: subtitle,
            year: year,
            airDate: airDate,
            overview: overview,
            durationMs: durationMs,
            returnToChannel: returnToChannel,
            showStats: showStats,
            marqueeChrome: marqueeChrome,
            confirmingCaptionPiP: $confirmingCaptionPiP,
            revealControls: revealControls,
            toggleStats: toggleStats,
            infoSheetOpen: showStats && playbackInfoLayout.surface == .sheet,
            isScrubbing: $isScrubbing,
            scrubMs: $scrubMs,
            activeOptionMenu: $activeOptionMenu,
            aboutOpen: $aboutOpen,
            choosingAISpokenLanguage: $choosingAISpokenLanguage,
            pendingCaptionTools: $pendingCaptionTools,
            showingCaptionTools: $showingCaptionTools,
            enhancementStagesOpen: $enhancementStagesOpen,
            enhancementJob: $enhancementJob,
            openRemoteTracks: openRemoteTracks,
            openEncoreMore: openEncoreMore,
            closePlayer: closePlayer
        )
        #else
        PlayerChrome(
            controller: controller,
            model: model,
            pictureInPicture: pictureInPicture,
            title: title,
            subtitle: subtitle,
            year: year,
            airDate: airDate,
            overview: overview,
            durationMs: durationMs,
            returnToChannel: returnToChannel,
            showStats: showStats,
            marqueeChrome: marqueeChrome,
            confirmingCaptionPiP: $confirmingCaptionPiP,
            revealControls: revealControls,
            toggleStats: toggleStats,
            pendingMs: pendingMs,
            skip: skipManually,
            startReplay: { _ = startSubtitleReplay() },
            skippedBackAt: $skippedBackAt,
            controlsVisible: $controlsVisible,
            tvMoreOpen: $tvMoreOpen,
            menuOpener: $menuOpener,
            marqueeHeaderBottom: $marqueeHeaderBottom,
            focusedControl: $focusedControl,
            timelineHold: timelineHold,
            inputState: inputState,
            applyPlayerInputOutcome: { applyPlayerInputOutcome($0, input: $1) },
            openRemoteTracks: openRemoteTracks,
            openEncoreMore: openEncoreMore,
            menuBeside: returnToChannel == nil && (remoteTrackMenu != nil || tvMoreOpen)
        )
        #endif
    }

    private var encoreMoreOpen: Bool { model.layout == .encore && tvMoreOpen }

    /// Opens what was chosen in More. On a television focus goes back to the
    /// More button first: a panel that opens while the engine is still
    /// returning focus never receives it, nor the Back that closes it.
    private func runAfterMore() {
        guard let next = afterMore else { return }
        afterMore = nil
        #if os(tvOS)
        Task { @MainActor in
            for _ in 0..<20 where focusedControl != .settings {
                do { try await Task.sleep(for: .milliseconds(50)) } catch { return }
            }
            next()
        }
        #else
        next()
        #endif
    }

    private func openEncoreMore() {
        remoteNavigation.openModal(scope: remoteScope + ":more", opener: "player:more") { tvMoreOpen = false }
        #if os(tvOS)
        menuOpener = .settings
        #endif
        tvMoreOpen = true
        revealControls()
    }

    /// The panel for a kind of track. A quality that did not arrive can be
    /// asked for again from the touch panel, as from the other layouts' menu.
    private func panelChoices(_ kind: CinemaRemoteTrackKind) -> [RemoteChoice] {
        #if os(iOS)
        guard kind == .quality, controller.qualityChangeRetained else { return remoteChoices(kind) }
        return [RemoteChoice(id: "retry", label: "Retry requested quality", selected: false,
                             detail: "The requested quality did not arrive. Current playback continues.") { controller.retryRetainedQuality() },
                RemoteChoice(id: "restart", label: "Apply requested quality with restart", selected: false) { controller.applyRetainedQualityWithRestart() }]
            + remoteChoices(kind)
        #else
        return remoteChoices(kind)
        #endif
    }

    private var encoreMoreChoices: [RemoteChoice] {
        let pip = pictureInPicture.isSupported && pictureInPicture.controlState.isButtonEnabled ? pictureInPicture.isActive : nil
        var state = EncorePlayerMore.State(hasNext: onPlayNext != nil && subtitle != nil, autoplay: model.autoplay,
                                           keepsCopy: controller.retainOutput, copyFailed: controller.retainOutputFailed,
                                           pictureInPicture: pip)
        #if os(iOS)
        // The touch controls name Audio, Subtitles and Info; the rest is here.
        if !controller.qualityRungs.isEmpty {
            state.quality = controller.selectedQualityIsOriginal ? "Original" : controller.selectedHeight.map { "\($0)p" } ?? "Auto"
        }
        state.infoOutside = true
        state.returnsToChannel = returnToChannel != nil
        #endif
        return EncorePlayerMore.choices(state) { action in
            switch action {
            case .autoplay(let on): if model.autoplay != on { model.setAutoplay(on) }
            case .keepCopy(let on): controller.setRetainOutput(on)
            // These present something of their own, so they wait for the
            // panel to have gone.
            case .pictureInPicture: afterMore = startPictureInPicture
            case .quality: afterMore = { openRemoteTracks(.quality) }
            case .returnToChannel: afterMore = returnToChannel
            case .info: afterMore = { openPlaybackInfo() }
            case .report: afterMore = reportPlaybackProblem
            }
        }
    }

    private func startPictureInPicture() {
        if controller.progressiveCaptionOutputSelected && !pictureInPicture.isActive {
            confirmingCaptionPiP = true
            return
        }
        guard controller.allowsPictureInPictureCommand() else { return }
        pictureInPicture.toggle()
        revealControls()
    }

    private func reportPlaybackProblem() {
        DiagnosticReportModel.shared.open(category: "playback", title: controller.diagnosticTitle, owner: "player")
        #if os(tvOS)
        let revision = remoteNavigation.physicalInputRevision
        DiagnosticReportModel.shared.prepareFocusReturn = {
            return {
                guard remoteNavigation.physicalInputRevision == revision, controlsVisible else { return }
                focusedControl = .settings
            }
        }
        #endif
    }

    /// Marquee places the header top-leading (tv-player.html). Placement only:
    /// the same title, pills and the method label the controller already holds.
    private var marqueeChrome: Bool {
        #if os(tvOS)
        model.layout.isMarqueeFamily
        #else
        false
        #endif
    }

    #if os(iOS)
    private var playerSystemOverlayPreferences: PlayerSystemOverlayPreferences {
        if lifecycle.isTearingDown {
            return .restoredAfterPlayback
        }
        return PlayerSystemOverlayPreferences.resolve(
            controlsVisible: controlsVisible,
            // These surfaces outlive the transport's four-second timeout. Keep
            // system chrome stable while the viewer reads them, then retire it
            // only after the last visible player surface has gone away.
            persistentContentVisible: showStats
                || controller.isPlaybackBlocked
                || controller.isChangingStream
                || findingNext
                || upNext != nil
                // Every surface the presenter is drawing, not only the strip.
                // `playbackBannerMessage` used to answer for the indicator too,
                // by accident; now that it answers only for the banner, the
                // progress renders say so themselves.
                || controller.progressSurfaceRender != nil
                || playbackBannerMessage != nil
        )
    }
    #endif

    private var overlayVisibility: PlayerOverlayVisibility {
        Self.overlayVisibility(
            controlsVisible: controlsVisible,
            playbackInfoVisible: showStats
        )
    }

    static func overlayVisibility(
        controlsVisible: Bool,
        playbackInfoVisible: Bool
    ) -> PlayerOverlayVisibility {
        PlayerOverlayVisibility(
            controls: controlsVisible,
            playbackInfo: playbackInfoVisible
        )
    }

    /// Where `reveal` puts focus. The marker button is drawn only while a
    /// marker is offered, so remembering it across the marker's life means
    /// restoring focus to a view nobody is rendering.
    static func revealFocusTarget(
        remembered: PlayerControl,
        markerOffered: Bool
    ) -> PlayerControl {
        if remembered == .marker && !markerOffered { return .playPause }
        return remembered
    }

    static func shouldAutoHideControls(
        visible: Bool,
        playing: Bool,
        scrubbing: Bool,
        changingStream: Bool,
        optionMenuOpen: Bool,
        failed: Bool,
        infoOpen: Bool,
        previewPending: Bool,
        tearingDown: Bool = false
    ) -> Bool {
        visible && playing && !scrubbing && !changingStream && !optionMenuOpen
            && !failed && !infoOpen && !previewPending && !tearingDown
    }

    /// An online episode looks for what comes next and raises the Up next
    /// card (whose countdown runs only with autoplay on); offline playback
    /// has no next to fetch.
    static func naturalEndAction(
        finished: Bool,
        offline: Bool
    ) -> PlayerNaturalEndAction? {
        guard finished else { return nil }
        return offline ? .dismiss : .findNext
    }

    enum UpNextArrival: Equatable { case playNow, showCard }

    /// What an episode's end does once its next episode is found. In
    /// Picture in Picture nobody can see the card, so autoplay with a
    /// playable file plays it at once, as before the card existed. Every
    /// other case raises the card: on screen, or waiting for the person's
    /// return from PiP (autoplay off, or nothing playable yet).
    static func upNextArrival(pictureInPicture: Bool, autoplay: Bool, playable: Bool) -> UpNextArrival {
        pictureInPicture && autoplay && playable ? .playNow : .showCard
    }

    static func audiobookNaturalEndAction(
        finished: Bool,
        alreadyFinding: Bool
    ) -> PlayerNaturalEndAction? {
        guard finished, !alreadyFinding else { return nil }
        // Physical parts are one logical work, so crossing the seam does not
        // depend on the separate "autoplay next episode" preference.
        return .findNext
    }

    /// The one teardown path for natural completion, manual Close/Menu, and
    /// fatal-screen exits. UI state goes first so iPadOS restores system chrome
    /// while the cover still exists; AVKit and transport resources go next.
    private func finishPlayback(
        continuingPlayback: Bool = false,
        then completion: (@MainActor () -> Void)? = nil
    ) {
        lifecycle.finish(teardown: {
            teardownPlayback(deactivateAudioSession: !continuingPlayback)
        }, backgroundCompletion: {
            dismiss()
        }) {
            if let completion {
                completion()
            } else {
                dismiss()
            }
        }
    }

    private func cancelUpNext() {
        if model.layout == .encore, let show = upNext?.showId, !lifecycle.isTearingDown { onReturnToSeries?(show) }
        finishPlayback()
    }

    private func teardownPlayback(deactivateAudioSession: Bool = true) {
        let stoppedAt = controller.positionForPlaybackStop()
        nextEpisodeTask?.cancel()
        nextEpisodeTask = nil
        autoHideGeneration &+= 1
        showStats = false
        stripPinned = false
        findingNext = false
        upNext = nil
        isScrubbing = false
        pendingMs = nil
        #if os(iOS)
        activeOptionMenu = nil
        #else
        tvMenuOpen = false
        #endif
        pictureInPicture.detach()
        controller.stop(deactivateAudioSession: deactivateAudioSession)
        onPlaybackStopped?(stoppedAt)
    }

    /// A presented touch menu is hosted outside the control hierarchy. Removing
    /// the controls therefore removes its presentation anchor and dismisses the
    /// menu too. On tvOS, focus on a menu button is the equivalent interaction:
    /// keep the chrome up while the viewer is opening or navigating that menu.
        /// A system menu holds it open for the same reason.
    private var optionMenuOpen: Bool {
        if remoteTrackMenu != nil { return true }
        #if os(iOS)
        return activeOptionMenu != nil || tvMoreOpen || aboutOpen || aboutRevealed.dragging
        #else
        return tvMenuOpen || tvMoreOpen || aboutFocused
        #endif
    }

    #if os(tvOS)
    /// Encore's About shelf is open: focus is on its handle or its action.
    private var aboutFocused: Bool { focusedControl?.isAboutControl == true }
    #endif

    private func toggleControls() {
        #if os(iOS)
        withAnimation(.easeInOut(duration: 0.2)) {
            controlsVisible.toggle()
        }
        restartAutoHideTimer()
        #endif
    }

    private func revealControls() {
        withAnimation(.easeInOut(duration: 0.2)) { controlsVisible = true }
        restartAutoHideTimer()
    }

    /// Playback starting, stopping or changing stream shows the chrome, except
    /// for a subtitle replay's own: it hid the chrome to show the picture.
    private func revealControlsForStreamChange() {
        if controller.subtitleReplay.isActive && !controlsVisible { return }
        revealControls()
    }

    #if os(tvOS)
    /// Every skip the viewer makes by hand, from the row or the remote's own
    /// keys. One back may be a missed line, so it offers the replay hint.
    private func skipManually(seconds: Double) {
        controller.skip(seconds: seconds)
        skippedBackAt = seconds < 0 ? Date() : nil
        revealControls()
    }

    /// "What was that?": the transport button and a held Select. False when
    /// there was nothing to replay.
    private func startSubtitleReplay() -> Bool {
        guard controller.startSubtitleReplay() else { return false }
        hideControls()
        return true
    }
    #endif

    private func restartAutoHideTimer() {
        guard !lifecycle.isTearingDown else { return }
        autoHideGeneration &+= 1
    }

    private func hideControls() {
        guard controlsVisible, !controller.isPlaybackBlocked else { return }
        #if os(iOS)
        activeOptionMenu = nil
        #else
        if let focusedControl, focusedControl.isChromeControl {
            lastFocusedControl = focusedControl
        }
        tvMenuOpen = false
        skippedBackAt = nil
        #endif
        withAnimation(.easeOut(duration: 0.2)) {
            controlsVisible = false
        }
        #if os(tvOS)
        focusedControl = nil
        Task { @MainActor in
            await Task.yield()
            if !controlsVisible && upNext == nil { focusedControl = .reveal }
        }
        #endif
    }

    // MARK: Playback info

    private var playbackInfoLayout: PlaybackInfoLayout {
        #if os(tvOS)
        PlaybackInfoLayout.resolve(size: playerFrame.size, safeTop: 0, regularWidth: true, compactHeight: false,
                                   television: true, videoAspect: playbackVideoAspect)
        #else
        PlaybackInfoLayout.resolve(size: playerFrame.size, safeTop: playerFrame.safeTop,
                                   regularWidth: horizontalSizeClass == .regular,
                                   compactHeight: verticalSizeClass == .compact,
                                   television: false, videoAspect: playbackVideoAspect)
        #endif
    }

    private var playbackVideoAspect: CGFloat? {
        let size = controller.presentationSize
        return size.width > 0 && size.height > 0 ? size.width / size.height : nil
    }

    private var aboutLift: CGFloat {
        #if os(iOS)
        EncoreAboutSheetMetrics.lift(revealed: controlsVisible ? aboutRevealed.height : 0, bounds: playerFrame.size,
                                     videoAspect: playbackVideoAspect,
                                     top: playerFrame.safeTop + EncoreAboutSheetMetrics.heading)
        #else
        0
        #endif
    }

    /// The picture's refit while the panel is open; identity otherwise and on
    /// a television, where the picture stays full-bleed.
    private var playbackInfoRefit: PlaybackInfoRefit {
        guard showStats, !lifecycle.isTearingDown else { return .identity }
        return PlaybackInfoRefit.fit(bounds: playerFrame.size, videoAspect: playbackVideoAspect,
                                     into: playbackInfoLayout.pictureRegion)
    }

    /// The share of the picture's width, from the trailing edge, that captions
    /// keep clear of. Only a television leaves the picture under the panel.
    private var playbackInfoCaptionClearance: CGFloat {
        #if os(tvOS)
        showStats ? PlaybackInfoLayout.televisionShare : 0
        #else
        0
        #endif
    }

    #if os(iOS)
    /// Keeps the transport chrome out of the panel's region.
    private var playbackInfoChromeInsets: EdgeInsets {
        guard showStats else { return EdgeInsets() }
        let layout = playbackInfoLayout
        switch layout.surface {
        case .sheet:
            return EdgeInsets(top: 0, leading: 0, bottom: max(0, layout.panel.height - playerFrame.safeBottom), trailing: 0)
        default:
            return EdgeInsets(top: 0, leading: 0, bottom: 0, trailing: max(0, layout.panel.width - playerFrame.safeTrailing))
        }
    }
    #endif

    private func playbackInfoDocument(at now: Date) -> PlaybackInfoDocument {
        PlaybackInfoModel.build(
            PlayerPlaybackInfoSource(controller: controller, title: title, openedAt: openedAt, now: now).snapshot()
        )
    }

    /// The panel's navigation, recording each page the viewer moves to so the
    /// next open lands there. Only the viewer's own moves are recorded: an
    /// open that falls back to Overview leaves the stored value alone.
    private var recordedInfoNavigation: Binding<PlaybackInfoNavigation> {
        Binding(get: { infoNavigation }, set: { next in
            if next.page != infoNavigation.page {
                statsMode = PlaybackStatsMode.remember(page: next.page)
            }
            infoNavigation = next
        })
    }

    private var playbackInfoPanel: some View {
        let layout = playbackInfoLayout
        return TimelineView(.periodic(from: .now, by: 1)) { context in
            PlaybackInfoHost(layout: layout, document: playbackInfoDocument(at: context.date),
                             navigation: recordedInfoNavigation, stripPinned: stripPinned,
                             onTogglePin: togglePlaybackInfoStrip, onClose: dismissPlaybackInfo)
        }
        #if os(tvOS)
        // The panel's subtree owns Back (`info × back → close_info`), from
        // any depth, so it never reaches the cover's own dismissal.
        .playerRemoteAdapter(.root, state: inputState, apply: applyPlayerInputOutcome)
        #endif
        .transition(reduceMotion ? .opacity : .move(edge: layout.surface == .sheet ? .bottom : .trailing))
    }

    private var playbackInfoStrip: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            PlaybackInfoStrip(items: playbackInfoDocument(at: context.date).strip,
                              onExpand: { openPlaybackInfo(page: .overview) },
                              onClose: closePlaybackInfoStrip)
        }
        #if os(tvOS)
        // Inside the tvOS safe area, top trailing: clear of captions, which
        // sit at the bottom of the picture.
        .padding(.top, 60)
        .padding(.trailing, 80)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
        .ignoresSafeArea()
        #else
        .padding(.horizontal, 64)
        .padding(.top, 8)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        #endif
        .transition(.opacity)
    }

    /// The Info control: what the stored preference opens (design §3).
    private func openPlaybackInfo(page: PlaybackInfoPage? = nil) {
        #if os(tvOS)
        let television = true
        #else
        let television = false
        // With the strip already pinned, Info expands it to the panel.
        if stripPinned, page == nil { return openPlaybackInfo(page: .overview) }
        #endif
        let opening = page.map { PlaybackStatsMode.Opening(panelOpen: true, page: $0, pinsStrip: false) }
            ?? statsMode.opening(television: television, live: false,
                                 lastTopic: PlaybackStatsMode.persistedTopic(),
                                 available: playbackInfoDocument(at: Date()).pages)
        if opening.pinsStrip {
            withAnimation { stripPinned = true }
            revealControls()
            return
        }
        infoNavigation = PlaybackInfoNavigation(page: opening.page)
        withAnimation { showStats = true }
        revealControls()
    }

    /// The panel's pin. On touch it collapses the panel to the strip and
    /// stores Compact; on a television it is Overview's "Stats strip" row,
    /// shown once the panel closes and never stored.
    private func togglePlaybackInfoStrip() {
        #if os(tvOS)
        stripPinned.toggle()
        #else
        statsMode = PlaybackStatsMode.rememberCompact()
        withAnimation {
            stripPinned = true
            showStats = false
        }
        revealControls()
        #endif
    }

    private func closePlaybackInfoStrip() {
        #if os(iOS)
        statsMode = PlaybackStatsMode.remember(page: .overview)
        #endif
        withAnimation { stripPinned = false }
    }

    private func dismissPlaybackInfo() {
        withAnimation { showStats = false }
        #if os(tvOS)
        revealControls()
        Task { @MainActor in
            await Task.yield()
            // Encore opens Playback info from More, so it returns there.
            if controlsVisible { focusedControl = model.layout == .encore ? .settings : .stats }
        }
        #else
        revealControls()
        #endif
    }

    /// The `close` control: not `back`. The touch table answers `hide` to
    /// `back` while chrome is visible — right for a key, wrong for the one
    /// button whose purpose is to leave. `close_control` closes whatever is
    /// open and always ends in `exit`; `finishPlayback()` tears everything
    /// down once, so the earlier steps only keep the reducer's bookkeeping
    /// honest for the frame the cover is still on screen.
    private func closePlayer() {
        for outcome in PlayerInputRouting.closeSteps(state: inputState()) {
            applyPlayerInputOutcome(outcome, input: .select)
        }
    }

    private func inputState() -> PlayerInputState { inputState(aboutIsMenu: true) }

    /// `aboutIsMenu` is false for input from outside the screen (the lock
    /// screen, a headset, the paired remote): About stays up as long as the
    /// viewer likes, unlike a menu, and must not swallow a skip meanwhile.
    private func inputState(aboutIsMenu: Bool) -> PlayerInputState {
        // The input contract's `failed` state is a BLOCKING surface whose
        // class is a prompt or a terminal — never a full-screen `preparing`,
        // which covers the picture but asks the viewer nothing
        // (PLAYBACK-SURFACE-CONTRACT.md §4).
        if controller.isPlaybackBlocked { return .failed }
        // The Up next card owns the screen: the chrome stays hidden under it,
        // so Back leaves the player (the card's Close) and nothing reveals
        // the transport behind it.
        if upNext != nil { return .hidden }
        if remoteTrackMenu != nil { return .menu }
        // Contract §2.2 orders the precedence scrub → menu → info. A pending
        // position is the most local thing on screen: on the phone the slider
        // stays live under the panel, so asking `info` first meant a drag with
        // Debug open answered `close_info` where the contract says `cancel`.
        #if os(iOS)
        if isScrubbing { return .scrub }
        if activeOptionMenu != nil || tvMoreOpen || (aboutIsMenu && aboutOpen) { return .menu }
        #else
        if focusedControl == .progress && pendingMs != nil { return .scrub }
        if tvMenuOpen || tvMoreOpen || (aboutIsMenu && aboutFocused) { return .menu }
        #endif
        // The pinned strip is not a panel: the transport stays live beside it
        // and it never takes the `info` state.
        if showStats { return .info }
        // Chrome-hidden outranks the focus flag, as it does on Android: the
        // reveal surface takes focus when the chrome goes, but not before the
        // next press can arrive.
        if !controlsVisible { return .hidden }
        #if os(tvOS)
        if focusedControl == .progress { return .timeline }
        #endif
        return .transport
    }

    @discardableResult
    private func applyPlayerInputOutcome(
        _ outcome: PlayerInputOutcome,
        input: PlayerContractInput
    ) -> Bool {
        #if os(tvOS)
        if input != .left && input != .right {
            timelineHold.cancel()
            repeatedInput = nil
            repeatCount = 0
        }
        #endif
        // The Up next card owns the ended player: Back leaves it (as Close),
        // and play/pause or a skip key never restarts the stream behind it.
        if upNext != nil {
            if outcome == .exit || outcome == .returnBrowser { cancelUpNext() }
            return true
        }
        switch outcome {
        case .reveal:
            #if os(tvOS)
            revealControlsFromRemote()
            #else
            revealControls()
            #endif
            return true
        case .focusRow:
            return false
        case .focusMarkerOrIgnore:
            #if os(tvOS)
            // `offeredMarker`, not `activeMarker`: the button is drawn only
            // for a marker the viewer is offered. An auto-skip-eligible
            // marker seeked back into is active with no button on screen, and
            // focusing it dropped focus entirely.
            if controller.offeredMarker != nil { focusedControl = .marker }
            #endif
            return true
        case .focusTransport:
            #if os(tvOS)
            focusedControl = lastFocusedControl.isTransportControl
                ? lastFocusedControl
                : .playPause
            #endif
            revealControls()
            return true
        case .activate, .menuFocus, .ignore:
            return false
        case .togglePlay:
            controller.togglePlayPause()
            revealControls()
            return true
        case .replay:
            #if os(tvOS)
            return startSubtitleReplay()
            #else
            return false
            #endif
        case .skip:
            #if os(tvOS)
            if input == .skipBack { skipManually(seconds: -10) }
            if input == .skipForward { skipManually(seconds: 10) }
            #else
            if input == .skipBack { controller.skip(seconds: -10) }
            if input == .skipForward { controller.skip(seconds: 10) }
            revealControls()
            #endif
            return true
        case .preview:
            #if os(tvOS)
            let direction = input == .left ? -1 : input == .right ? 1 : 0
            guard direction != 0 else { return false }
            let repeats = registerPreviewInput(input)
            let step = Int(PlayerInputRouting.previewStepSeconds(repeatCount: repeats) * 1_000)
            let duration = max(controller.knownDurationMs, 0)
            let base = pendingMs ?? controller.currentMs
            pendingMs = min(max(base + direction * step, 0), duration)
            revealControls()
            return true
            #else
            return false
            #endif
        case .commit:
            commitPendingPosition()
            return true
        case .cancel:
            cancelPendingPosition()
            return true
        case .cancelThenFocusTransport:
            cancelPendingPosition()
            #if os(tvOS)
            focusedControl = lastFocusedControl.isTransportControl
                ? lastFocusedControl
                : .playPause
            #endif
            revealControls()
            return true
        case .cancelThenFocusMarkerOrIgnore:
            cancelPendingPosition()
            #if os(tvOS)
            if controller.offeredMarker != nil { focusedControl = .marker }
            #endif
            revealControls()
            return true
        case .commitThenTogglePlay:
            commitPendingPosition()
            controller.togglePlayPause()
            revealControls()
            return true
        case .closeMenu:
            if remoteTrackMenu != nil { remoteNavigation.closeModal(); remoteTrackMenu = nil }
            if encoreMoreOpen { remoteNavigation.closeModal() }
            tvMoreOpen = false
            #if os(iOS)
            dismissOptionMenu()
            aboutOpen = false
            #else
            // The About shelf is left for the control the viewer came from.
            let opener = aboutFocused ? (lastFocusedControl.isTransportControl ? lastFocusedControl : .playPause) : menuOpener
            tvMenuOpen = false
            focusedControl = opener
            #endif
            revealControls()
            return true
        case .closeInfo:
            dismissPlaybackInfo()
            return true
        case .hide:
            hideControls()
            return true
        case .exit, .returnBrowser:
            finishPlayback()
            return true
        case .toggleChrome:
            #if os(iOS)
            toggleControls()
            #else
            if controlsVisible { hideControls() } else { revealControlsFromRemote() }
            #endif
            return true
        }
    }

    private func commitPendingPosition() {
        if let pendingMs {
            controller.seek(toMs: pendingMs)
            self.pendingMs = nil
        } else if isScrubbing {
            controller.seek(toMs: Int(scrubMs))
            isScrubbing = false
        }
        revealControls()
    }

    private func cancelPendingPosition() {
        pendingMs = nil
        isScrubbing = false
        revealControls()
    }

    #if os(tvOS)
    private func registerPreviewInput(_ input: PlayerContractInput) -> Int {
        let now = Date.timeIntervalSinceReferenceDate
        if repeatedInput == input, now - lastMoveAt <= 0.25 {
            repeatCount += 1
        } else {
            repeatedInput = input
            repeatCount = 0
        }
        lastMoveAt = now
        return repeatCount
    }

    private func revealControlsFromRemote() {
        // Capture before insertion lets native default focus touch another
        // control; that transient focus must not replace the saved bookmark.
        let target = Self.revealFocusTarget(
            remembered: lastFocusedControl,
            markerOffered: controller.offeredMarker != nil
        )
        revealControls()
        Task { @MainActor in
            await Task.yield()
            guard controlsVisible else { return }
            focusedControl = target
        }
    }
    #endif

    @ViewBuilder
    private var streamChangeProgress: some View {
        #if os(iOS)
        ProgressView().controlSize(.large)
        #else
        ProgressView()
        #endif
    }

    /// A progress fault over a picture that IS presenting (§3.1's `indicator`):
    /// a small capsule in the corner of the chrome, covering nothing.
    ///
    /// Deliberately not the full-screen box. `recovering` is retired by
    /// presentation that postdates its raise, so a compatibility rung, a node
    /// failover or a readiness deadline is an indicator over a picture that is
    /// playing perfectly well — and giving it the centered full-screen box
    /// would put a modal spinner over a moving picture, which is the defect
    /// this contract exists to remove. It takes no hits: a viewer's tap and a
    /// remote's focus belong to the chrome behind it.
    @ViewBuilder
    private var playbackProgressIndicator: some View {
        let surface = controller.surface.surface
        HStack(spacing: 8) {
            ProgressView().tint(.white)
            if let title = surface.title, !title.isEmpty {
                Text(title)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundColor(.white.opacity(0.85))
                    .lineLimit(1)
            }
            // The indicator used to drop the detail entirely, so a wait over a
            // picture that was still presenting never showed its reading.
            if PlaybackWaitPresentation.isWait(surface),
               let detail = PlaybackWaitPresentation.detail(for: surface, live: controller.waitDetail),
               !detail.isEmpty {
                Text(detail)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundColor(.white.opacity(0.65))
                    .lineLimit(1)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(.ultraThinMaterial, in: Capsule())
        .padding(20)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
        .allowsHitTesting(false)
    }

    /// A progress fault over a picture that is NOT presenting (§3.1's
    /// full-screen half), in the two shapes this player has always drawn: a
    /// bare spinner for a fault with nothing to say (the staged open), and the
    /// spinner with the fault's own sentence under it for one that does (a
    /// wait). No new copy — the words are the ones the raising owner put on
    /// the fault.
    @ViewBuilder
    private var playbackProgressSurface: some View {
        let surface = controller.surface.surface
        if let title = surface.title, !title.isEmpty {
            VStack(spacing: 10) {
                ProgressView().tint(.white)
                Text(title)
                    .font(.system(.callout, design: .monospaced).weight(.semibold))
                if let detail = PlaybackWaitPresentation.detail(for: surface, live: controller.waitDetail),
                   !detail.isEmpty {
                    Text(detail)
                        .font(.system(.caption, design: .monospaced))
                        .foregroundColor(.white.opacity(0.72))
                }
            }
            .foregroundColor(.white)
            .padding(18)
            .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            streamChangeProgress
                .tint(.white)
                .padding(18)
                .background(.ultraThinMaterial, in: Circle())
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    /// The notice strip: §3.1's `banner` kind, which is "a notice strip with
    /// **the fault's actions**; the picture is untouched".
    ///
    /// It used to be a bare `Text`. `failureView` was the only thing that drew
    /// `surface.actions` and it is gated on a blocking surface, so a `refused`
    /// change — the whole class whose point is that the predecessor keeps
    /// playing — offered the viewer a sentence and no way to re-issue the
    /// change. Physical recipe (b) forbids exactly that, and §3.2's demotion
    /// exists so a fault the picture overruled KEEPS its actions for when the
    /// buffer drains; both were dead ends here.
    ///
    /// Same button renderer and the same labels as the full-screen view, so
    /// "Try Again" cannot come to mean two things.
    private func playbackBanner(_ surface: PlaybackSurface, message: String) -> some View {
        let actions = Self.renderedActions(for: surface)
        return VStack(spacing: 10) {
            Text(message)
                .font(.system(.caption, design: .monospaced))
                .foregroundColor(Palette.accentInk)
            if !actions.isEmpty {
                HStack(spacing: 12) {
                    ForEach(actions, id: \.self) { action in
                        failureActionButton(action)
                    }
                }
            }
        }
        .padding(10)
        .background(Palette.accent.opacity(0.9), in: RoundedRectangle(cornerRadius: 8))
        .frame(maxWidth: .infinity, alignment: .top)
        .padding(.top, 20)
        .padding(.horizontal, 80)
    }

    private var failureView: some View {
        let surface = controller.surface.surface
        return VStack(spacing: 14) {
            Text(surface.title ?? PlayerController.playbackStartFailureTitle)
                .font(.system(.body, design: .monospaced))
                .foregroundColor(.white)
            if let error = surface.detail {
                Text(error)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundColor(Palette.muted)
                    .multilineTextAlignment(.center)
            }
            HStack(spacing: 12) {
                DiagnosticReportButton(category: "playback", title: controller.diagnosticTitle, owner: "player")
                ForEach(Self.failureActions(for: surface), id: \.self) { action in
                    failureActionButton(action)
                }
            }
        }
        .padding(30)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.black)
    }

    /// The buttons a blocking surface offers, in the fault's own order.
    ///
    /// Actions are a property of the FAULT (contract §3.1), so this is a
    /// projection and not a hard-coded pair. Two rules on top of the fault's
    /// list, each with a reason:
    ///
    /// * `keep_waiting` and `retry` are the same primitive on this client —
    ///   §3.1 says Apple's Keep waiting IS `retryAfterPlaybackFailure`, which
    ///   resets `recoveryReopenBudget` and only that — so offering both would
    ///   be two buttons that do the same thing;
    /// * Close is guaranteed. A full screen with no way out is worse than an
    ///   extra button, and every blocking class's defaults include it anyway.
    static func failureActions(for surface: PlaybackSurface) -> [PlaybackFault.Action] {
        var actions = renderedActions(for: surface)
        if !actions.contains(.close) { actions.append(.close) }
        return actions
    }

    /// The fault's own actions, in its own order, minus the ones this client
    /// has no control for and minus the second of two buttons that are one
    /// primitive here. Shared by both things that draw actions.
    ///
    /// Close is NOT added. A guaranteed way out belongs to a full screen; on a
    /// banner the picture behind it is the viewer's film, and a Close on a
    /// notice is a button that ends playback which is fine. `refused`'s whole
    /// offer is `retry`, and that is what it gets.
    static func renderedActions(for surface: PlaybackSurface) -> [PlaybackFault.Action] {
        var actions = surface.actions.filter(rendersFailureAction)
        if actions.contains(.retry) { actions.removeAll { $0 == .keepWaiting } }
        return actions
    }

    /// Which button the remote lands on when a blocking surface appears: the
    /// first one the fault actually offers, so a 401 opens on Sign In rather
    /// than on a Try Again that is not drawn.
    static func failureFocusTarget(for surface: PlaybackSurface) -> PlayerControl {
        guard let first = failureActions(for: surface).first else { return .close }
        switch first {
        case .retry, .keepWaiting: return .retry
        case .signIn: return .signIn
        case .close, .forceTranscode: return .close
        }
    }

    /// `force_transcode` is the web's, offered on its diagnosed-stall path.
    /// This client has no such control, and a button that does nothing is
    /// worse than no button.
    static func rendersFailureAction(_ action: PlaybackFault.Action) -> Bool {
        switch action {
        case .retry, .keepWaiting, .close, .signIn: true
        case .forceTranscode: false
        }
    }

    @ViewBuilder
    private func failureActionButton(_ action: PlaybackFault.Action) -> some View {
        switch action {
        // One button for both, never two: `failureActions` above strips
        // `keep_waiting` whenever `retry` is present, and every blocking
        // class's defaults offer `retry`, so a separate "Keep Waiting" was a
        // label no viewer could ever reach. Apple does not offer it separately
        // because on this client it is not a separate thing — §3.1 says Keep
        // waiting IS `retryAfterPlaybackFailure`. (The web is adding a real
        // one; the web's Keep waiting re-arms `armStall` and its Try again
        // re-opens, which genuinely differ.)
        case .retry, .keepWaiting:
            Button("Try Again") {
                controller.retryAfterPlaybackFailure()
            }
            .buttonStyle(.accentProminent)
            .tint(Palette.accent)
            #if os(tvOS)
            .focused($focusedControl, equals: .retry)
            #endif
        case .signIn:
            Button("Sign In") { signInAfterPlaybackFailure() }
                .buttonStyle(.accentProminent)
                .tint(Palette.accent)
                #if os(tvOS)
                .focused($focusedControl, equals: .signIn)
                #endif
        case .close:
            Button("Close") { closePlayer() }
                .buttonStyle(.bordered)
                #if os(tvOS)
                .focused($focusedControl, equals: .close)
                #endif
        case .forceTranscode:
            EmptyView()
        }
    }

    /// Sign in belongs to the app, not to the player: the bearer is no longer
    /// honoured, so the player tears down and `AppModel` puts the login screen
    /// up through the same path every other screen uses. This adds no in-player
    /// credential prompt.
    private func signInAfterPlaybackFailure() {
        finishPlayback {
            model.noteAuthFailure(APIError.http(401))
            dismiss()
        }
    }

    static func nowPlayingSummary(_ overview: String?) -> String {
        let summary = overview?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return summary.isEmpty ? "No description available." : summary
    }

    static func playbackDateLabel(airDate: String?, year: Int?) -> String? {
        let raw = airDate?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !raw.isEmpty {
            let parser = DateFormatter()
            parser.calendar = Calendar(identifier: .gregorian)
            parser.locale = Locale(identifier: "en_US_POSIX")
            parser.timeZone = TimeZone(secondsFromGMT: 0)
            parser.dateFormat = "yyyy-MM-dd"
            if let date = parser.date(from: String(raw.prefix(10))) {
                let display = DateFormatter()
                display.calendar = parser.calendar
                display.locale = Locale(identifier: "en_US_POSIX")
                display.timeZone = parser.timeZone
                display.setLocalizedDateFormatFromTemplate("MMM d, yyyy")
                return display.string(from: date)
            }
            return raw
        }
        return year.map(String.init)
    }

    /// The one chip shown while an optional upgrade is pending: "Enhancement ·
    /// starting | qualifying | preparing". It is gone once the upgrade is
    /// active (a current `effective_processing`), declined, or from another
    /// generation; nothing about playback depends on it.
    static func pendingEnhancement(
        _ status: EnhancementStatus?,
        effectiveProcessing: EffectiveProcessingReport?,
        activeGeneration: String?
    ) -> EnhancementStatus? {
        guard effectiveProcessing == nil, let status, status.matches(generation: activeGeneration)
        else { return nil }
        return status
    }

    static func pendingEnhancementBadge(_ status: EnhancementStatus) -> PlayerMetadataBadge {
        let word = status.chipWord ?? "pending"
        return PlayerMetadataBadge(
            kind: .enhancement,
            tone: .enhancement,
            mark: "Enhancement · \(word)",
            accessibilityLabel: "Enhancement \(word)"
        )
    }

    /// `delivered`/`displayHDR` default to "no session yet, assume nothing is
    /// being lost", which is exactly the source-only state the detail screens
    /// and an older server both want.
    static func playbackBadges(
        source: SourceSummary?,
        audio: AudioTrack?,
        delivered: String? = nil,
        displayHDR: Bool = true,
        deliveredDolbyVisionProfile: Int? = nil,
        deliveredHDR10Plus: String? = nil,
        effectiveProcessing: EffectiveProcessingReport? = nil,
        activeGeneration: String? = nil,
        enhancement: PlaybackEnhancement? = nil,
        toneMapped: Bool? = nil,
        toneMapPeakNits: Int? = nil,
        toneMapPeakSource: String? = nil
    ) -> [PlayerMetadataBadge] {
        var badges: [PlayerMetadataBadge] = []
        if let label = playbackResolutionLabel(width: source?.width, height: source?.height) {
            badges.append(PlayerMetadataBadge(
                kind: .resolution,
                tone: .resolution,
                mark: label.uppercased(),
                accessibilityLabel: label
            ))
        }
        if let range = dynamicRangeBadge(
            hdr: source?.hdr,
            hdrFormat: source?.hdrFormat,
            delivered: delivered,
            displayHDR: displayHDR,
            deliveredDolbyVisionProfile: deliveredDolbyVisionProfile,
            deliveredHDR10Plus: deliveredHDR10Plus,
            effectiveProcessing: effectiveProcessing,
            activeGeneration: activeGeneration
        ) {
            badges.append(range)
        }
        badges += enhancementBadges(
            enhancement,
            effectiveProcessing: effectiveProcessing,
            activeGeneration: activeGeneration,
            delivered: delivered
        )
        if toneMappingActive(toneMapped: toneMapped, peakNits: toneMapPeakNits, peakSource: toneMapPeakSource,
                             effectiveProcessing: effectiveProcessing,
                             activeGeneration: activeGeneration, delivered: delivered) {
            badges.append(PlayerMetadataBadge(kind: .toneMapping, tone: .enhancement,
                mark: "Tone mapping", accessibilityLabel: "Cinema tone mapping active"))
        }
        if let audio, let sound = soundLabel(audio) {
            badges.append(PlayerMetadataBadge(
                kind: .audio,
                tone: .audio,
                mark: sound.mark,
                accessibilityLabel: sound.accessibilityLabel
            ))
        }
        return badges
    }

    /// Older sessions report only peak metadata. Generation-validated reports
    /// also identify mapping on the enhanced Dolby Vision processing routes.
    static func toneMappingActive(
        toneMapped: Bool? = nil,
        peakNits: Int?, peakSource: String?,
        effectiveProcessing: EffectiveProcessingReport?, activeGeneration: String?, delivered: String?
    ) -> Bool {
        let legacyMapping = (peakNits ?? 0) > 0
            && ["cll", "mdcv", "default"].contains(peakSource?.lowercased() ?? "")
        if toneMapped ?? legacyMapping { return true }
        guard let report = effectiveProcessing,
              report.matches(generation: activeGeneration, delivered: delivered) else { return false }
        return report.appliedOperations.contains {
            $0 == "TargetMapping" || $0.hasPrefix("DisplayTargetMapping:")
        }
    }

    /// One teal pill per *active* enhancement, labelled exactly `FEL`, `RPU`,
    /// `DYN`, right after the dynamic-range badge. Inactive enhancements get
    /// nothing here — their reason is an info-panel line, not row text — and
    /// a report-gated answer shows nothing without a current report.
    static func enhancementBadges(
        _ enhancement: PlaybackEnhancement?,
        effectiveProcessing: EffectiveProcessingReport?,
        activeGeneration: String?,
        delivered: String?
    ) -> [PlayerMetadataBadge] {
        guard let shown = enhancement?.presented(
            effectiveProcessing: effectiveProcessing,
            activeGeneration: activeGeneration,
            delivered: delivered
        ) else { return [] }
        return shown.active.map { badge in
            PlayerMetadataBadge(
                kind: .enhancement,
                tone: .enhancement,
                mark: badge.rawValue,
                accessibilityLabel: shown.accessibilityLabel(for: badge)
            )
        }
    }

    /// The info panel's `enhancement` row: the active badges as the value and
    /// one neutral secondary line per enhancement. Nil means no row.
    static func enhancementSummary(
        _ enhancement: PlaybackEnhancement?,
        effectiveProcessing: EffectiveProcessingReport?,
        activeGeneration: String?,
        delivered: String?
    ) -> (value: String, lines: [String])? {
        guard let shown = enhancement?.presented(
            effectiveProcessing: effectiveProcessing,
            activeGeneration: activeGeneration,
            delivered: delivered
        ) else { return nil }
        let value = shown.active.isEmpty
            ? "None active"
            : shown.active.map(\.rawValue).joined(separator: " · ")
        return (value, shown.detailLines)
    }

    /// The "Delivered audio" row: the server's `delivered_audio` for the
    /// installed session, with its reason as the note; "Unavailable" when the
    /// server sent none (or none this client can spell).
    static func deliveredAudioRow(_ audio: DeliveredAudio?) -> (value: String, note: String?, available: Bool) {
        guard let audio, let value = audio.displayValue else { return ("Unavailable", nil, false) }
        return (value, dvRowText(audio.reason), true)
    }

    /// A server-written row text is shown only when it is a non-blank string of
    /// at most 512 characters with no control characters.
    static func dvRowText(_ text: String?) -> String? {
        guard let text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              text.utf16.count <= 512,
              !text.unicodeScalars.contains(where: { $0.value <= 0x1F || (0x7F...0x9F).contains($0.value) })
        else { return nil }
        return text
    }

    /// One Dolby Vision provenance row: the value text and the labelled
    /// sub-rows joined by newlines. Any text that fails drops the whole row.
    static func dvRow(
        _ id: String, value: String?, texts: [String?]
    ) -> (value: String, note: String)? {
        guard let labels = applePlaybackInfoFields.first(where: { $0.id == id })?.subRows,
              labels.count == texts.count,
              let shown = dvRowText(value) else { return nil }
        let parts = texts.compactMap(dvRowText)
        guard parts.count == texts.count else { return nil }
        return (shown, zip(labels, parts).map { "\($0): \($1)" }.joined(separator: "\n"))
    }

    /// The `dv_metadata` and `display_target` rows. A delivery that
    /// `requiresEffectiveProcessing` takes both only from the current,
    /// generation-matching report (so they clear with it); any other delivery
    /// takes `dv_metadata` from the enhancement and has no display target.
    static func dvProvenanceRows(
        _ enhancement: PlaybackEnhancement?,
        effectiveProcessing: EffectiveProcessingReport?,
        activeGeneration: String?,
        delivered: String?
    ) -> (metadata: (value: String, note: String)?, target: (value: String, note: String)?) {
        guard let enhancement else { return (nil, nil) }
        var metadata: DolbyVisionMetadataRows?
        var target: DisplayTargetRows?
        if enhancement.requiresEffectiveProcessing {
            guard let report = effectiveProcessing,
                  report.matches(generation: activeGeneration, delivered: delivered)
            else { return (nil, nil) }
            metadata = report.dvMetadata
            target = report.displayTarget
        } else {
            metadata = enhancement.dvMetadata
        }
        return (
            metadata.flatMap { dvRow("dv_metadata", value: $0.applied?.text, texts: $0.texts) },
            target.flatMap { dvRow("display_target", value: $0.mappedForText, texts: $0.texts) }
        )
    }

    /// The three states of MEDIA-BADGES-PLAN §2.3, as a pure function of
    /// (source grade, delivered grade, display capability):
    ///
    /// - **lit** — rendered grade equals the source grade: today's chip.
    /// - **different grade** — they differ: the source half dims and the arrow
    ///   suffix names what is actually on screen (`DV → HDR10`) at full
    ///   brightness, matching the web player's capability/function split.
    /// - **source-only** — `delivered` is nil (no session, or a server that
    ///   does not report it): today's chip, unchanged.
    ///
    /// The badge text always starts from what the file carries, because that
    /// claim stays true either way; what changes is whether it is being kept.
    static func dynamicRangeBadge(
        hdr: String?,
        hdrFormat: String?,
        delivered: String?,
        displayHDR: Bool,
        deliveredDolbyVisionProfile: Int? = nil,
        deliveredHDR10Plus: String? = nil,
        effectiveProcessing: EffectiveProcessingReport? = nil,
        activeGeneration: String? = nil
    ) -> PlayerMetadataBadge? {
        guard let source = DynamicRange.source(hdr: hdr, hdrFormat: hdrFormat) else {
            return nil
        }
        let sourceMark = DynamicRange.sourceMark(source, hdrFormat: hdrFormat)
        let sourceLabel = DynamicRange.sourceLabel(source, hdrFormat: hdrFormat)
        let tone: PlayerMetadataBadge.Tone = source == DynamicRange.dolbyVision
            ? .dolbyVision
            : .hdr
        let lit = PlayerMetadataBadge(
            kind: .dynamicRange,
            tone: tone,
            mark: sourceMark,
            accessibilityLabel: sourceLabel
        )
        guard let delivered, !delivered.isEmpty else { return lit }
        let rendered = DynamicRange.rendered(delivered: delivered, displayHDR: displayHDR)
        if let report = effectiveProcessing,
           report.matches(generation: activeGeneration, delivered: delivered), rendered == delivered {
            return PlayerMetadataBadge(kind: .dynamicRange, tone: .hdr,
                mark: source == delivered ? report.mark : sourceMark,
                accessibilityLabel: report.detail,
                renderedMark: source == delivered ? nil : report.mark,
                dimmed: source != DynamicRange.hdr10)
        }
        // HDR10+ is HDR10 plus per-picture metadata, so the coarse grade cannot
        // tell "kept" from "dropped". `delivered_hdr10plus` can, the way
        // `deliveredDolbyVisionProfile` tells P7 from P8 under one DV grade.
        // Absent (or unknown) skips all of this and the badge is unchanged.
        let plus = DynamicRange.hdr10PlusDelivery(deliveredHDR10Plus)
        let sourcePlus = (source == DynamicRange.hdr10 || source == "hdr10plus")
            && DynamicRange.sourceIsHDR10Plus(hdr: hdr, hdrFormat: hdrFormat)
        if rendered == DynamicRange.hdr10, delivered == DynamicRange.hdr10, let plus, sourcePlus {
            if plus == .notCarried {
                // An HDR10+ title delivered as plain HDR10: the same
                // dimmed-source-then-delivered shape a grade change draws.
                return PlayerMetadataBadge(
                    kind: .dynamicRange, tone: tone, mark: sourceMark,
                    accessibilityLabel: "HDR10+, playing as HDR10",
                    renderedMark: "HDR10", dimmed: true)
            }
            return lit
        }
        guard rendered != source else {
            // Same grade — but not necessarily the same profile. A Profile 7
            // disc remux reaching a device that takes 8 is converted on the
            // fly: every picture byte is copied and only the per-frame
            // metadata is rewritten, so the grade really is unchanged and what
            // is on screen really is Dolby Vision.
            //
            // NOT DIMMED, and that is the whole reason this is its own state
            // rather than a spelling of the downgrade below. The dimmed source
            // half means "this capability is unavailable"; here it is
            // *active*. Dimming it would say the opposite of what happened.
            guard
                source == DynamicRange.dolbyVision,
                let deliveredProfile = deliveredDolbyVisionProfile,
                let onDisk = DynamicRange.dolbyVisionProfileNumber(in: hdrFormat),
                onDisk != deliveredProfile
            else { return lit }
            return PlayerMetadataBadge(
                kind: .dynamicRange,
                tone: tone,
                mark: sourceMark,
                accessibilityLabel:
                    "\(DynamicRange.longLabel(source)), playing as Dolby Vision Profile \(deliveredProfile)",
                renderedMark: "DV P\(deliveredProfile)",
                dimmed: false
            )
        }
        return PlayerMetadataBadge(
            kind: .dynamicRange,
            tone: tone,
            mark: sourceMark,
            accessibilityLabel:
                "\(DynamicRange.longLabel(source)), playing as "
                    + DynamicRange.deliveredLongLabel(rendered, hdr10Plus: deliveredHDR10Plus),
            renderedMark: DynamicRange.deliveredShortLabel(rendered, hdr10Plus: deliveredHDR10Plus),
            dimmed: true
        )
    }

    /// Exact port of the web player's `resLabel`: it uses both raster edges so
    /// portrait metadata and scope-cropped masters stay in the intended tier.
    static func playbackResolutionLabel(width: Int?, height: Int?) -> String? {
        let validWidth = (width ?? 0) > 0 ? width ?? 0 : 0
        let validHeight = (height ?? 0) > 0 ? height ?? 0 : 0
        let shortEdge: Int
        let longEdge: Int
        if validWidth > 0, validHeight > 0 {
            shortEdge = min(validWidth, validHeight)
            longEdge = max(validWidth, validHeight)
        } else {
            shortEdge = validHeight > 0 ? validHeight : validWidth
            longEdge = shortEdge
        }
        guard shortEdge > 0 else { return nil }
        if longEdge >= 3_200 || shortEdge >= 1_700 { return "2160p" }
        if longEdge >= 2_300 || shortEdge >= 1_300 { return "1440p" }
        if longEdge >= 1_600 || shortEdge >= 900 { return "1080p" }
        if longEdge >= 1_100 || shortEdge >= 650 { return "720p" }
        if longEdge >= 700 || shortEdge >= 400 { return "480p" }
        return "\(shortEdge)p"
    }

    /// The same three-layer truth in one sentence, for the playback-info
    /// panel's "Rendered as" row (the dynamic_range field) — the web player's equivalent row worded the
    /// same way. Nil when there is nothing to report: an SDR source with no
    /// session on it.
    static func dynamicRangeSummary(
        source: SourceSummary?,
        delivered: String?,
        displayHDR: Bool,
        reasons: [String]?,
        deliveredHDR10Plus: String? = nil,
        effectiveProcessing: EffectiveProcessingReport? = nil,
        activeGeneration: String? = nil
    ) -> String? {
        let grade = DynamicRange.source(hdr: source?.hdr, hdrFormat: source?.hdrFormat)
            ?? DynamicRange.sdr
        guard let delivered, !delivered.isEmpty else {
            guard grade != DynamicRange.sdr else { return nil }
            // No session and no report: the rich source label is all there is.
            return source?.hdrFormat ?? DynamicRange.longLabel(grade)
        }
        let rendered = DynamicRange.rendered(delivered: delivered, displayHDR: displayHDR)
        if let report = effectiveProcessing,
           report.matches(generation: activeGeneration, delivered: delivered), rendered == delivered {
            return "\(report.mark) — \(report.detail)"
        }
        let long = DynamicRange.deliveredLongLabel(rendered, hdr10Plus: deliveredHDR10Plus)
        if rendered == DynamicRange.hdr10, grade == DynamicRange.hdr10,
           DynamicRange.hdr10PlusDelivery(deliveredHDR10Plus) == .notCarried,
           DynamicRange.sourceIsHDR10Plus(hdr: source?.hdr, hdrFormat: source?.hdrFormat) {
            return "HDR10 — HDR10+ metadata not carried"
        }
        guard rendered != grade else { return "\(long) (rendering)" }
        let displayLoss = delivered != DynamicRange.sdr && !displayHDR
        let note: String
        if displayLoss {
            note = "this display is not HDR"
        } else if let served = DynamicRange.reason(from: reasons) {
            note = served
        } else if rendered == DynamicRange.sdr {
            note = "tone-mapped from \(DynamicRange.longLabel(grade))"
        } else {
            note = "delivered as \(long)"
        }
        return "\(long) — \(note)"
    }

    static func toneMapPeakSummary(_ status: PlaybackSessionStatus?) -> String? {
        guard let nits = status?.toneMapPeakNits, nits > 0,
              let rawSource = status?.toneMapPeakSource?.lowercased() else { return nil }
        let provenance: String
        switch rawSource {
        case "cll": provenance = "source MaxCLL"
        case "mdcv": provenance = "source mastering metadata"
        case "default": provenance = "policy default"
        default: return nil
        }
        let value = NumberFormatter.localizedString(from: NSNumber(value: nits), number: .decimal)
        return "Tone-map peak \(value) nits · \(provenance)"
    }

    static func playbackFacts(
        source: SourceSummary?,
        audio: AudioTrack?,
        delivered: String? = nil,
        displayHDR: Bool = true
    ) -> [String] {
        playbackBadges(
            source: source,
            audio: audio,
            delivered: delivered,
            displayHDR: displayHDR
        ).map(\.accessibilityLabel)
    }

    static func soundLabel(_ track: AudioTrack) -> (mark: String, accessibilityLabel: String)? {
        let format: (mark: String, label: String)
        if let objects = track.objectAudioName {
            format = (objects == "Dolby Atmos" ? "ATMOS" : objects, objects)
        } else {
            switch track.codec.lowercased() {
            case "eac3", "e-ac-3": format = ("DD+", "Dolby Digital Plus")
            case "ac3", "ac-3": format = ("DD", "Dolby Digital")
            case "truehd": format = ("TRUEHD", "Dolby TrueHD")
            case "dts", "dca": format = ("DTS", "DTS")
            case "aac": format = ("AAC", "AAC")
            case "flac": format = ("FLAC", "FLAC")
            case "opus": format = ("OPUS", "Opus")
            default:
                let codec = track.codec.uppercased()
                format = (codec, codec)
            }
        }
        let channels: (mark: String, label: String)?
        switch track.channels {
        case 1: channels = ("MONO", "Mono")
        case 2: channels = ("2.0", "2.0")
        case 6: channels = ("5.1", "5.1")
        case 7: channels = ("6.1", "6.1")
        case 8: channels = ("7.1", "7.1")
        case let count?: channels = ("\(count)CH", "\(count)ch")
        case nil: channels = nil
        }
        guard !format.mark.isEmpty else { return nil }
        return (
            [format.mark, channels?.mark].compactMap { $0 }.joined(separator: " "),
            [format.label, channels?.label].compactMap { $0 }.joined(separator: " ")
        )
    }

    private func requestLocalCaptions(task: CaptionTask? = nil, asset: CaptionAsset? = nil) {
        pendingCaptionTask = task; pendingCaptionAsset = asset
        if pictureInPicture.isActive || controller.player.isExternalPlaybackActive {
            confirmingLocalCaptionOutput = true
        } else { applyPendingCaptionOutput() }
    }
    private func applyPendingCaptionOutput() {
        guard !pictureInPicture.isActive, !controller.player.isExternalPlaybackActive,
              !confirmingLocalCaptionOutput else { return }
        if let task = pendingCaptionTask { pendingCaptionTask = nil; controller.selectProgressiveCaptions(task) }
        if let asset = pendingCaptionAsset { pendingCaptionAsset = nil; controller.selectProgressiveAsset(asset) }
    }

    private func toggleStats() {
        if showStats { dismissPlaybackInfo() } else { openPlaybackInfo() }
    }

    #if os(tvOS)
    /// Keeps a value short enough that the whole control row fits one line.
    static func tvShortValue(_ value: String, limit: Int = 12) -> String {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count > limit else { return trimmed }
        return String(trimmed.prefix(limit - 1)).trimmingCharacters(in: .whitespaces) + "…"
    }
    #endif

    private var remoteScope: String { "playback:\(itemId):\(fileId)" }
    /// The progressive-caption timing and route choices, shared by the touch
    /// subtitle menu (`PlayerChrome`) and the remote's track choices.
    fileprivate static func aiSubtitleRemoteOptions(_ controller: PlayerController) -> [RemoteChoice] {
        guard controller.progressiveCaptions.selected else { return [] }
        var choices = [
            RemoteChoice(id: "ai-earlier", label: "Earlier by 250 ms", selected: false) {
                controller.progressiveCaptions.subtitleOffsetMs = max(-15_000, controller.progressiveCaptions.subtitleOffsetMs - 250)
            },
            RemoteChoice(id: "ai-later", label: "Later by 250 ms", selected: false) {
                controller.progressiveCaptions.subtitleOffsetMs = min(15_000, controller.progressiveCaptions.subtitleOffsetMs + 250)
            }
        ]
        if controller.progressiveCaptions.aiRoute == "text" {
            choices.insert(RemoteChoice(id: "ai-audio", label: "Use the audio instead", selected: false) {
                controller.selectAISubtitles(route: "audio")
            }, at: 0)
        }
        return choices
    }

    /// "Caption on this device", for both subtitle menus.
    fileprivate static func deviceCaptionChoices(_ controller: PlayerController) -> [RemoteChoice] {
        guard controller.offersDeviceCaptions else { return [] }
        let session = controller.deviceCaptions
        var choices = [RemoteChoice(
            id: "device-captions",
            label: session.selected ? "Stop device captions" : "Caption on this device",
            selected: session.selected,
            detail: deviceCaptionDetail(session.support, language: session.language),
            staysOpen: !session.selected && session.language == nil
        ) {
            controller.selectDeviceCaptions()
        }]
        if session.choosingLanguage {
            choices += session.languages.map { language in
                RemoteChoice(id: "device-captions-\(language)",
                             label: "Spoken language: \(languageName(language) ?? language)", selected: false) {
                    controller.selectDeviceCaptions(language: language)
                }
            }
        }
        return choices
    }

    private static func deviceCaptionDetail(_ support: DeviceSpeechSupport?, language: String?) -> String {
        switch support {
        case .unavailable(let reason): return reason
        case .downloadable: return "Downloads a language model from Apple first"
        case .installed: return "Spoken language \u{00B7} this device"
        case nil: return language == nil ? "Choose the spoken language" : "Spoken language \u{00B7} this device"
        }
    }

    private var aiSubtitleRemoteLanguageChoices: [RemoteChoice] {
        guard controller.progressiveCaptions.selected, controller.progressiveCaptions.aiRoute != "text" else { return [] }
        let change = RemoteChoice(id: "ai-language", label: "Wrong language?", selected: false, staysOpen: true) {
            choosingAISpokenLanguage.toggle()
        }
        guard choosingAISpokenLanguage else { return [change] }
        return [change] + ["en", "de", "es", "fr", "it", "pt", "ja", "ko", "zh", "ar", "tr"].map { language in
            RemoteChoice(id: "ai-language-\(language)", label: Self.languageName(language) ?? language, selected: false) {
                choosingAISpokenLanguage = false
                controller.selectAISubtitles(route: "audio", language: language)
            }
        }
    }

    private func remoteChoices(_ kind: CinemaRemoteTrackKind) -> [RemoteChoice] {
        switch kind {
        case .audio:
            return controller.audioTracks.map { track in
                RemoteChoice(id: String(track.index), label: Self.audioLabel(track), selected: controller.selectedAudio == track.index) { controller.selectAudio(track.index) }
            }
        case .subtitles:
            return [RemoteChoice(id: "off", label: "Off", selected: controller.captionIntent == .off) { controller.selectSubtitle(nil) }] + controller.subtitles.map { track in
                RemoteChoice(id: String(track.index), label: Self.subtitleLabel(track), selected: controller.selectedSubtitle == track.index) { controller.selectSubtitle(track.index) }
            } + ((controller.progressiveCaptions.selected || controller.progressiveCaptions.aiOptions?.canStart == true) ? [
                RemoteChoice(id: "progressive", label: controller.progressiveCaptions.selected ? "Stop AI subtitles" : "AI subtitles",
                             selected: controller.progressiveCaptions.selected, detail: controller.progressiveCaptions.aiOptions?.label) {
                    controller.selectAISubtitles()
                }
            ] : []) + Self.aiSubtitleRemoteOptions(controller) + aiSubtitleRemoteLanguageChoices
                + Self.deviceCaptionChoices(controller)
        case .quality:
            return [RemoteChoice(id: "auto", label: "Auto", selected: controller.selectedHeight == nil && !controller.selectedQualityIsOriginal) { controller.selectQuality(nil) },
                    RemoteChoice(id: "original", label: "Original", selected: controller.selectedQualityIsOriginal) { controller.selectOriginalQuality() }] + controller.qualityRungs.map { rung in
                RemoteChoice(id: String(rung.height), label: "\(rung.height)p", selected: controller.selectedHeight == rung.height) { controller.selectQuality(rung.height) }
            }
        }
    }
    private func finishTrackPanel() {
        if pendingCaptionTools { pendingCaptionTools = false; showingCaptionTools = true }
        runAfterMore()
    }

    private var compactSubtitles: Bool {
        #if os(iOS)
        model.layout == .encore && remoteTrackMenu == .subtitles && !showStats
        #else
        false
        #endif
    }

    /// The system-presented panel is open.
    private var remotePanelOpen: Binding<Bool> {
        Binding(get: { (remoteTrackMenu != nil && !compactSubtitles) || encoreMoreOpen },
                set: { if !$0 { remoteTrackMenu = nil; if encoreMoreOpen { tvMoreOpen = false } } })
    }
    private func openRemoteTracks(_ kind: CinemaRemoteTrackKind) {
        let opener = "player:" + kind.rawValue
        remoteNavigation.openModal(scope: remoteScope + ":tracks", opener: opener) { remoteTrackMenu = nil }
        remoteTrackMenu = kind
        revealControls()
    }
    private func attachRemotePlayback() {
        remotePlayback.attach(.init(token: remoteOwner, scope: remoteScope,
                                   actions: [.navigate, .select, .back, .setPlaying, .seekRelative, .seekAbsolute, .stop, .openTracks, .chooseTrack],
                                   snapshot: {
            guard itemId > 0 else { return nil }
            let tracks = CinemaRemoteTrackKind.allRemoteCases.flatMap { kind in
                remoteChoices(kind).map { CinemaRemoteTrackOption(kind: kind, optionID: $0.id, label: RemoteTextBounds.label($0.label)) }
            }
            return CinemaRemotePlaybackSummary(media: .item(UInt64(itemId)), title: RemoteTextBounds.label(title), playing: controller.wantsPlayback,
                                               positionMs: UInt64(max(0, controller.currentMs)), durationMs: UInt64(max(0, controller.knownDurationMs)), tracks: Array(tracks.prefix(64)))
        }, dispatch: dispatchRemotePlayback, cancelNetworkGesture: {
            let before = pendingMs
            pendingMs = networkPreview.cancel(current: pendingMs)
            if before != pendingMs { repeatedRemoteGestureCancelled() }
        }))
    }
    private func repeatedRemoteGestureCancelled() {
        #if os(tvOS)
        repeatedInput = nil
        repeatCount = 0
        #endif
    }
    private func dispatchRemotePlayback(_ action: CinemaRemoteAction) -> CinemaRemoteOutcome {
        guard !lifecycle.isTearingDown else { return .unavailable }
        switch action.type {
        case .setPlaying:
            guard let playing = action.playing else { return .invalid }
            let ruling = PlayerInputRouting.route(surface: .tenFoot, state: inputState(aboutIsMenu: false), input: .playPause)
            guard ruling == .togglePlay || ruling == .commitThenTogglePlay else { return .unsupported }
            if ruling == .commitThenTogglePlay { commitPendingPosition(); networkPreview.clear() }
            controller.setPlaybackRequested(playing)
            revealControls()
        case .seekRelative:
            guard let seconds = action.seconds else { return .invalid }
            let ruling = PlayerInputRouting.route(surface: .tenFoot, state: inputState(aboutIsMenu: false), input: seconds < 0 ? .skipBack : .skipForward)
            guard ruling == .skip else { return .unsupported }
            controller.skip(seconds: Double(seconds))
            revealControls()
        case .seekAbsolute:
            guard let position = action.positionMs, controller.knownDurationMs > 0, position <= UInt64(controller.knownDurationMs) else { return .invalid }
            guard !controller.isPlaybackBlocked, inputState(aboutIsMenu: false) != .menu, inputState(aboutIsMenu: false) != .info else { return .unsupported }
            // One committed network scrub; never override a physical preview.
            guard !isScrubbing, pendingMs == nil || networkPreview.owns(pendingMs) else { return .busy }
            pendingMs = nil
            networkPreview.clear()
            controller.seek(toMs: Int(position))
            revealControls()
        case .stop: finishPlayback()
        case .openTracks:
            guard let kind = action.kind else { return .invalid }
            openRemoteTracks(kind)
        case .chooseTrack:
            guard let kind = action.kind, let option = action.optionID, remoteTrackMenu == kind,
                  let choice = remoteChoices(kind).first(where: { $0.id == option }) else { return .staleContext }
            choice.choose()
            remoteNavigation.closeModal()
        case .navigate, .select, .back:
            if remoteTrackMenu != nil { return .unsupported }
            let input: PlayerContractInput
            switch action.type {
            case .back: input = .back
            case .select: input = .select
            default:
                switch action.direction {
                case .up: input = .up
                case .down: input = .down
                case .left: input = .left
                case .right: input = .right
                case nil: return .invalid
                }
            }
            let outcome = PlayerInputRouting.route(surface: .tenFoot, state: inputState(), input: input)
            let before = pendingMs
            let applied = applyPlayerInputOutcome(outcome, input: input)
            if outcome == .preview { networkPreview.claim(before: before, after: pendingMs) }
            if pendingMs == nil { networkPreview.clear() }
            return applied ? .applied : .unsupported
        default: return .unsupported
        }
        return .applied
    }

    #if os(iOS)
    private func dismissOptionMenu() {
        activeOptionMenu = nil
    }
    #endif

    static func audioLabel(_ track: AudioTrack) -> String {
        [track.title, Self.languageName(track.language), track.codec.uppercased(),
         track.channels.map { "\($0) ch" }]
            .compactMap { $0 }
            .joined(separator: "  ")
    }

    static func subtitleLabel(_ track: SubtitleTrack) -> String {
        if track.ai == true { return (languageName(track.language) ?? "English") + " · AI" }
        var parts = [track.title, languageName(track.language), track.codec.uppercased()]
            .compactMap { $0 }
        if track.forced { parts.append("Forced") }
        if track.isPGSOverlay {
            parts.append("Overlay")
        } else if !track.isNativeHLS {
            parts.append("Burn-in")
        }
        return parts.joined(separator: "  ")
    }

    static func languageName(_ code: String?) -> String? {
        guard let code else { return nil }
        let names = [
            "eng": "English", "en": "English", "jpn": "Japanese", "ja": "Japanese",
            "spa": "Spanish", "es": "Spanish", "fre": "French", "fr": "French",
            "ger": "German", "de": "German", "ita": "Italian", "por": "Portuguese",
            "kor": "Korean", "chi": "Chinese", "rus": "Russian",
        ]
        return names[code.lowercased()] ?? code.uppercased()
    }
}

// MARK: - Player chrome
//
// The chrome is its own `View` struct, and so is each transport and option
// control inside it, and every property that builds one holds one small value
// of it. Built inline, every control was a long chain of modifier values, and
// the touch rows build the transport and the options three times over (wide
// row, expanded row, compact row). An unoptimised build keeps every
// intermediate view value of a body getter in that getter's stack frame, so
// opening the player in a Debug iPhone build took about 1.2 MiB of main-thread
// stack (more than the thread has; it crashed in `swift_getTypeByMangledName`
// under `playbackControls`). `PlayerChromeStackTests` holds the first frame to
// a budget.

/// The player's chrome: the header, the marker offer, the timeline, the
/// transport and the option controls.
///
/// `PlayerView.body` carries some twenty-five modifiers, and an unoptimised
/// build copies the body's whole view value at each of them; with the chrome
/// inline that value was most of the body and the body getter's frame alone
/// took ~280 KiB. Here the body holds one `PlayerChrome` value and SwiftUI
/// evaluates the chrome's body on its own.
///
/// Every input is explicit, and no stored field is a `PlayerView`: a nested
/// copy's `@State` and `@FocusState` would not be installed, so the chrome
/// could read stale values. It observes the controller, the model and picture
/// in picture itself; the player-owned state it changes arrives as bindings;
/// the player's own operations arrive as closures over the installed player,
/// whose state they read live.
///
/// It is also kept address-only (`PassedByAddress`). With all those inputs it
/// is a 440-byte loadable struct on iOS, and an unoptimised build copies a
/// loadable `self` into the frame of every builder closure that captures it,
/// so each chrome getter's frame grew from 80–400 bytes to 1.3–1.5 KB and the
/// first frame from 287,991 to 299,255 bytes (iPhone 17 Pro Simulator, Debug).
/// Address-only, `self` is passed by pointer and the first frame measured
/// 283,831 bytes, lower than with the closure-holding layer this struct
/// replaced. The tvOS first frame did not grow (240,823 bytes before, 240,751
/// after) and the marker made it 242,111, so it is iOS-only. Re-measure with
/// `PlayerChromeStackTests` before removing or extending the marker.
private struct PlayerChrome: View {
    @ObservedObject var controller: PlayerController
    @ObservedObject var model: AppModel
    @ObservedObject var pictureInPicture: PictureInPictureController
    let title: String
    let subtitle: String?
    let year: Int?
    let airDate: String?
    let overview: String?
    let durationMs: Int
    let returnToChannel: (() -> Void)?
    /// The Playback info panel is open.
    let showStats: Bool
    /// Marquee places the header top-leading (`PlayerView.marqueeChrome`).
    let marqueeChrome: Bool
    @Binding var confirmingCaptionPiP: Bool
    let revealControls: () -> Void
    let toggleStats: () -> Void
    #if os(iOS)
    /// The panel is open as the phone's bottom sheet, which leaves the chrome
    /// only the picture strip above it.
    let infoSheetOpen: Bool
    @Binding var isScrubbing: Bool
    @Binding var scrubMs: Double
    @Binding var activeOptionMenu: PlayerOptionMenu?
    @Binding var aboutOpen: Bool
    @Binding var choosingAISpokenLanguage: Bool
    @Binding var pendingCaptionTools: Bool
    @Binding var showingCaptionTools: Bool
    @Binding var enhancementStagesOpen: Bool
    @Binding var enhancementJob: EnhancementJobRef?
    let openRemoteTracks: (CinemaRemoteTrackKind) -> Void
    let openEncoreMore: () -> Void
    let closePlayer: () -> Void
    #endif
    #if os(tvOS)
    /// The timeline's previewed position, while one is pending.
    let pendingMs: Int?
    let skip: (Double) -> Void
    let startReplay: () -> Void
    @Binding var skippedBackAt: Date?
    /// Read only: the More sheet's dismissal asks for it a main-loop turn
    /// after the sheet has gone, so it needs the live value, not a copy.
    @Binding var controlsVisible: Bool
    @Binding var tvMoreOpen: Bool
    @Binding var menuOpener: PlayerControl
    @Binding var marqueeHeaderBottom: CGFloat
    @FocusState.Binding var focusedControl: PlayerControl?
    let timelineHold: PlayerTimelineHoldRepeater
    let inputState: () -> PlayerInputState
    let applyPlayerInputOutcome: (PlayerInputOutcome, PlayerContractInput) -> Bool
    let openRemoteTracks: (CinemaRemoteTrackKind) -> Void
    /// Encore's More is the shared side panel, not a sheet of its own.
    let openEncoreMore: () -> Void
    /// A side panel is open, so the controls make room for it.
    let menuBeside: Bool
    #endif
    #if os(iOS)
    private let passedByAddress = PassedByAddress()
    #endif
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        playerChrome
    }

    /// The player's chrome. With the phone's bottom sheet open it has only
    /// the picture strip above the sheet; when the full chrome does not fit
    /// there, the compact form keeps the transport live (design §3, portrait
    /// sheet). The choice is SwiftUI's own fit test against the offered strip,
    /// never a measurement fed back into the layout. The chrome is an overlay
    /// on a clear layer that takes exactly the strip: if even the compact form
    /// is taller (very large text, a very wide film) it runs under the sheet
    /// rather than growing the player, whose bounds must not change.
    @ViewBuilder private var playerChrome: some View {
        #if os(iOS)
        if infoSheetOpen {
            Color.clear
                .allowsHitTesting(false)
                .accessibilityHidden(true)
                .overlay(alignment: .top) {
                    ViewThatFits(in: .vertical) {
                        touchPlayerChrome
                        compactPlayerChrome
                    }
                }
        } else {
            touchPlayerChrome
        }
        #else
        fullPlayerChrome
        #endif
    }

    private var fullPlayerChrome: some View {
        VStack(spacing: 0) {
            HStack(alignment: .top) {
                #if os(iOS)
                closeButton
                #else
                if marqueeChrome { marqueePlaybackHeader }
                #endif
                Spacer()
            }
            Spacer()
            playbackControls
                #if os(tvOS)
                // Encore's controls end before an open panel, not under it.
                .padding(.trailing, encore && menuBeside ? EncorePlayerMetrics.panelInset : 0)
                // Playback info is a modal surface on the TV.
                // Keep the remote inside its visible Done action
                // instead of letting focus escape to dimmed
                // transport controls behind the panel.
                .disabled(showStats)
                #endif
        }
        // Encore keeps to the page edge, which the safe area already is.
        .padding(encoreEdge ? 0 : 20)
    }

    private var encoreEdge: Bool {
        #if os(tvOS)
        encore
        #else
        false
        #endif
    }

    #if os(iOS)
    private var encore: Bool { model.layout == .encore }

    @ViewBuilder private var touchPlayerChrome: some View {
        if encore { encoreTouchChrome } else { fullPlayerChrome }
    }

    private var encoreTouchChrome: some View {
        let heading = EncorePlayerText.heading(title: title, subtitle: subtitle)
        let position = Int(isScrubbing ? scrubMs : Double(controller.currentMs))
        let duration = controller.knownDurationMs
        return EncoreTouchChrome(
            title: heading.title, line: heading.line, pills: EncorePlayerText.pills(playbackBadges, source: controller.decision?.source),
            sourceFormat: controller.decision?.source?.hdrFormat,
            method: .classify(controller.methodLabel), onMethod: toggleStats,
            time: duration > 0 ? (formatTime(position), EncorePlayerText.remaining(positionMs: position, durationMs: duration)) : nil,
            subtitles: AnyView(EncoreSubtitleButton(value: encoreSubtitleValue) { openRemoteTracks(.subtitles) }),
            about: AnyView(EncoreAboutSheet(
                text: EncorePlayerAbout.text(title: title, subtitle: subtitle, airDate: airDate, year: year,
                                             durationMs: duration, overview: overview),
                open: $aboutOpen,
                startOver: duration > 0 ? { controller.seek(toMs: 0); revealControls() } : nil,
                touched: revealControls))
        ) {
            Button(action: closePlayer) { Image(systemName: "xmark") }
                .buttonStyle(EncoreTouchRoundStyle(size: 44))
                .accessibilityLabel("Close")
        } transport: {
            if duration > 0 {
                skipBack30Button.buttonStyle(EncoreTouchRoundStyle())
                skipBackButton.buttonStyle(EncoreTouchRoundStyle())
            }
            playPauseButton.buttonStyle(EncoreTouchRoundStyle(size: 52, primary: true))
            if duration > 0 {
                skipForwardButton.buttonStyle(EncoreTouchRoundStyle())
                skipForward30Button.buttonStyle(EncoreTouchRoundStyle())
            }
        } marker: {
            if let marker = controller.offeredMarker { markerButton(marker) }
        } timeline: {
            if duration > 0 { touchProgressSlider }
        } options: {
            encoreTouchOptions.buttonStyle(EncoreTouchLabelStyle())
        }
    }

    private var encoreSubtitleValue: String {
        if controller.progressiveCaptions.selected { return "AI" }
        if controller.deviceCaptions.selected { return "Device" }
        guard let selected = controller.selectedSubtitle else { return "Off" }
        return controller.subtitles.first { $0.index == selected }?.language?.uppercased() ?? "On"
    }

    @ViewBuilder private var encoreTouchOptions: some View {
        if controller.audioTracks.count > 1 {
            Button { openRemoteTracks(.audio) } label: { Label("Audio", systemImage: "speaker.wave.2") }
                .remoteControl("player:audio", label: "Audio") { openRemoteTracks(.audio) }
        }
        Button(action: toggleStats) { Label("Info", systemImage: "info.circle") }
            .accessibilityLabel("Playback info")
            .accessibilityIdentifier("player-playback-info")
        Button(action: openEncoreMore) { Label("More", systemImage: "ellipsis") }
            .accessibilityIdentifier("player-more")
            .modifier(EncoreMoreControl(encore: true, open: openEncoreMore))
    }

    /// Close and Info, the core transport and the timeline: what fits the
    /// picture strip of a wide film. Like all chrome beside an open panel it
    /// stays while the sheet is open (input contract §7). The title and
    /// synopsis are the sheet's Overview; the option menus return when the
    /// sheet closes.
    private var compactPlayerChrome: some View {
        VStack(spacing: 4) {
            HStack(alignment: .center) {
                closeButton
                Spacer()
                statsButton
            }
            Spacer(minLength: 0)
            HStack(spacing: 8) {
                skipBackButton
                playPauseButton
                skipForwardButton
            }
            .frame(maxWidth: .infinity)
            Spacer(minLength: 0)
            if controller.knownDurationMs > 0 {
                HStack(spacing: 10) {
                    playbackTimeLabel(Int(isScrubbing ? scrubMs : Double(controller.currentMs)))
                    touchProgressSlider
                    playbackTimeLabel(controller.knownDurationMs)
                }
                .font(.system(.caption, design: .monospaced))
            }
        }
        .font(.body)
        .buttonStyle(IOSPlayerControlButtonStyle())
        .foregroundStyle(.white)
        .padding(.horizontal, 20)
        .padding(.vertical, 8)
    }
    #endif

    #if os(iOS)
    private var closeButton: some View {
        Button {
            closePlayer()
        } label: {
            Image(systemName: "xmark.circle.fill")
                .font(.largeTitle)
                .foregroundStyle(.white.opacity(0.9))
        }
        .buttonStyle(.plain)
    }
    #endif

    private var playbackControls: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !marqueeChrome { playbackInfoHeader }

            // `offeredMarker`, not `activeMarker`: a marker the Skip preference
            // is about to take gets no button, so nothing flashes before the
            // automatic seek and no offer is reported for a skip nobody chose.
            if let marker = controller.offeredMarker {
                PlayerTrailingControlRow {
                    markerButton(marker)
                }
            }

            #if os(tvOS)
            if let since = skippedBackAt, controller.offeredMarker == nil, !controller.subtitleReplay.isActive {
                SubtitleReplayHint(since: since) { skippedBackAt = nil }
            }
            if controller.knownDurationMs > 0 {
                HStack(spacing: 28) {
                    playbackTimeLabel(pendingMs ?? controller.currentMs)
                        .accessibilityIdentifier("player-position")
                    tvTimeline
                        .layoutPriority(1)
                    playbackTimeLabel(
                        max(controller.knownDurationMs - (pendingMs ?? controller.currentMs), 0),
                        remaining: true
                    )
                }
                .padding(.top, 18)
            }
            HStack(spacing: 12) {
                transportControlGroup
                Spacer(minLength: 8)
                playbackOptionGroup
            }
            .padding(.top, 10)
            if encore { aboutShelf }
            #else
            touchPlaybackRows
            #endif
        }
        #if os(tvOS)
        .font(.body)
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .foregroundStyle(.white)
        .frame(maxWidth: .infinity)
        // The controls rise to make room for the shelf, over a deeper shade.
        .background(alignment: .bottom) {
            if aboutOpen {
                LinearGradient(colors: [.clear, .black.opacity(0.6), .black.opacity(0.78)], startPoint: .top, endPoint: .bottom)
                    .padding(.horizontal, -200).padding(.top, -120).padding(.bottom, -200)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                    .transition(.opacity)
            }
        }
        .animation(reduceMotion ? nil : .easeOut(duration: 0.22), value: aboutOpen)
        #else
        .font(.body)
        .buttonStyle(IOSPlayerControlButtonStyle())
        .foregroundStyle(.white)
        .frame(maxWidth: .infinity)
        #endif
    }

    private func playbackTimeLabel(_ milliseconds: Int, remaining: Bool = false) -> some View {
        #if os(tvOS)
        PlayerTVTime(milliseconds: milliseconds, remaining: remaining)
        #else
        Text(remaining ? "-" + formatTime(milliseconds) : formatTime(milliseconds)).fixedSize()
        #endif
    }

    #if os(tvOS)
    private var headingText: (title: String, line: String?) {
        if encore { return EncorePlayerText.heading(title: title, subtitle: subtitle) }
        let line = subtitle?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return (title, line.isEmpty ? nil : line)
    }

    private var marqueePlaybackHeader: some View {
        MarqueePlayerHeader(title: headingText.title, line: headingText.line, bottom: $marqueeHeaderBottom) {
            playbackFacts
            MarqueePlaybackMethodBadge(method: .classify(controller.methodLabel))
        }
    }

    /// Ten-foot header: the title, the show / episode line, and the quality
    /// pills. The synopsis and date line live in the Info panel, not over the
    /// picture.
    private var playbackInfoHeader: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title)
                .font(.system(size: TVPlayerChromeMetrics.titleFontSize, weight: .bold))
                .foregroundColor(.white)
                .lineLimit(1)
            if let line = subtitle?.trimmingCharacters(in: .whitespacesAndNewlines), !line.isEmpty {
                Text(line)
                    .font(.system(size: TVPlayerChromeMetrics.subtitleFontSize, weight: .medium))
                    .foregroundStyle(.white.opacity(TVPlayerChromeMetrics.subtitleOpacity))
                    .lineLimit(1)
            }
            playbackFacts
                .padding(.top, 8)
        }
        .frame(maxWidth: 1_400, alignment: .leading)
        .shadow(color: .black.opacity(0.5), radius: 8)
        .accessibilityElement(children: .combine)
    }
    #else
    private var playbackInfoHeader: some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(playbackHeading)
                #if os(tvOS)
                .font(.system(size: 30, weight: .bold))
                #else
                .font(.system(size: 26, weight: .bold))
                #endif
                .foregroundColor(.white)
                .lineLimit(1)

            playbackFacts

            if !playbackContext.isEmpty {
                Text(playbackContext.joined(separator: "   ·   "))
                #if os(tvOS)
                .font(.system(size: 21, weight: .medium, design: .rounded))
                #else
                .font(.system(size: 15, weight: .medium, design: .rounded))
                #endif
                .foregroundColor(.white.opacity(0.7))
                .lineLimit(1)
            }

            Text(PlayerView.nowPlayingSummary(overview))
                .font(.system(size: 15, weight: .regular))
                .lineLimit(3)
                .foregroundStyle(.white.opacity(0.88))
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: 1_180, alignment: .leading)
        .accessibilityElement(children: .combine)
    }
    #endif

    private var playbackHeading: String {
        [subtitle, title]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
            .joined(separator: "   ·   ")
    }

    private var playbackContext: [String] {
        [PlayerView.playbackDateLabel(airDate: airDate, year: year), runtimeLabel]
            .compactMap { $0 }
            .filter { !$0.isEmpty }
    }

    private var playbackBadges: [PlayerMetadataBadge] {
        let audio = controller.audioTracks.first { $0.index == controller.selectedAudio }
            ?? controller.audioTracks.first { $0.default }
            ?? controller.audioTracks.first
        // Eligibility is asked here, at render time, rather than cached at
        // launch: an Apple TV whose Dolby Vision output is turned off in
        // Settings changes this answer while the app is running.
        let status = controller.sessionStatus.flatMap { $0.id == controller.currentSessionId ? $0 : nil }
        return PlayerView.playbackBadges(
            source: controller.decision?.source,
            audio: audio,
            delivered: controller.deliveredRange,
            displayHDR: Caps.displayIsHDR,
            deliveredDolbyVisionProfile: controller.deliveredDolbyVisionProfile,
            deliveredHDR10Plus: controller.deliveredHDR10Plus,
            effectiveProcessing: controller.effectiveProcessing,
            activeGeneration: controller.effectiveProcessingGeneration,
            enhancement: controller.playbackEnhancement,
            toneMapped: status?.toneMapped,
            toneMapPeakNits: status?.toneMapPeakNits,
            toneMapPeakSource: status?.toneMapPeakSource
        )
    }

    private var playbackFacts: some View {
        let badges = playbackBadges
        let pending = PlayerView.pendingEnhancement(
            controller.enhancementStatus,
            effectiveProcessing: controller.effectiveProcessing,
            activeGeneration: controller.effectiveProcessingGeneration
        )
        return VStack(alignment: .leading, spacing: 8) {
            #if os(tvOS)
            if encore {
                HStack(spacing: 12) {
                    MarqueePillRow(pills: EncorePlayerText.pills(badges, source: controller.decision?.source), sourceFormat: controller.decision?.source?.hdrFormat, onScrim: true)
                    if let pending { pendingEnhancementChip(pending) }
                }
            } else {
                PlayerMetadataBadgeRow(badges: badges) {
                    if let pending { pendingEnhancementChip(pending) }
                }
            }
            #else
            PlayerMetadataBadgeRow(badges: badges) {
                if let pending { pendingEnhancementChip(pending) }
            }
            #endif
            #if os(tvOS)
            // The tvOS remote's focus and input tables are closed, so the chip
            // is not a control there: the stages open with the Info panel
            // the viewer already reaches with the remote.
            if showStats, let pending {
                EnhancementTimelineView(status: pending, onDarkChrome: true)
                    .frame(maxWidth: 700, alignment: .leading)
            }
            #endif
        }
    }

    @ViewBuilder
    private func pendingEnhancementChip(_ status: EnhancementStatus) -> some View {
        let badge = PlayerView.pendingEnhancementBadge(status)
        #if os(iOS)
        Button {
            enhancementStagesOpen.toggle()
            revealControls()
        } label: {
            PlayerMetadataBadgeView(badge: badge)
        }
        .buttonStyle(.plain)
        .accessibilityHint("Shows the enhancement steps")
        .popover(isPresented: $enhancementStagesOpen, arrowEdge: .bottom) {
            EnhancementTimelineView(status: status, openJob: { id in
                enhancementStagesOpen = false
                enhancementJob = EnhancementJobRef(id: id)
            })
                .padding(16)
                .frame(minWidth: 260, maxWidth: 340, alignment: .leading)
                .ownGround()
                .presentationCompactAdaptation(.popover)
        }
        #else
        PlayerMetadataBadgeView(badge: badge)
        #endif
    }

    private var runtimeLabel: String? {
        let milliseconds = controller.knownDurationMs > 0
            ? controller.knownDurationMs
            : durationMs
        guard milliseconds > 0 else { return nil }
        let totalMinutes = milliseconds / 60_000
        let hours = totalMinutes / 60
        let minutes = totalMinutes % 60
        return hours > 0 ? "\(hours)h \(minutes)m" : "\(minutes)m"
    }

    private func markerButton(_ marker: Marker) -> some View {
        Button {
            controller.skipActiveMarker()
            revealControls()
        } label: {
            PlayerMarkerButtonLabel(
                title: marker.label,
                estimated: PlayerMarkerButtonLabel.isEstimated(marker)
            )
        }
        #if os(tvOS)
        .buttonStyle(PlayerHeldSelectButtonStyle())
        .buttonStyle(TVReadableButtonStyle(prominent: true))
        .focused($focusedControl, equals: .marker)
        #else
        .buttonStyle(.accentProminent)
        .tint(Palette.accent)
        #endif
        .onAppear { controller.reportMarkerOffer(marker) }
    }

    private var expandedControlRow: some View {
        HStack(spacing: 12) {
            transportControlGroup
            Spacer(minLength: 8)
            playbackOptionGroup
        }
    }

    #if os(iOS)
    /// Uses the Apple TV's single-row hierarchy whenever the touch viewport is
    /// wide enough (iPhone landscape and iPad), with the same hierarchy split
    /// over two rows only when a portrait phone cannot fit it safely.
    private var touchPlaybackRows: some View {
        ViewThatFits(in: .horizontal) {
            PlayerTouchWideRow {
                transportControlGroup
            } timeline: {
                if controller.knownDurationMs > 0 {
                    playbackTimeLabel(Int(isScrubbing ? scrubMs : Double(controller.currentMs)))
                    touchProgressSlider
                        .frame(minWidth: 100)
                    playbackTimeLabel(controller.knownDurationMs)
                }
            } options: {
                playbackOptionGroup
            }

            VStack(alignment: .leading, spacing: 8) {
                if controller.knownDurationMs > 0 {
                    HStack(spacing: 10) {
                        playbackTimeLabel(Int(isScrubbing ? scrubMs : Double(controller.currentMs)))
                        touchProgressSlider
                        playbackTimeLabel(controller.knownDurationMs)
                    }
                }
                ViewThatFits(in: .horizontal) {
                    expandedControlRow
                        .fixedSize(horizontal: true, vertical: false)
                    compactControlRow
                }
                .frame(maxWidth: .infinity)
            }
        }
        .font(.system(.caption, design: .monospaced))
        .foregroundColor(.white)
    }

    private var touchProgressSlider: some View {
        PlayerTouchTimeline(positionMs: controller.currentMs, durationMs: controller.knownDurationMs,
                            previews: controller.scrubPreviews, isScrubbing: $isScrubbing, scrubMs: $scrubMs,
                            seek: controller.seek(toMs:))
    }
    #endif

    private var transportControlGroup: some View {
        HStack(spacing: 8) {
            #if os(tvOS)
            SubtitleReplayButton(replay: startReplay, focus: $focusedControl)
            #endif
            skipBack30Button
            skipBackButton
            playPauseButton
            skipForwardButton
            skipForward30Button
        }
    }

    private var playbackOptionGroup: some View {
        HStack(spacing: 8) { playbackOptionItems }
    }

    @ViewBuilder
    private var playbackOptionItems: some View {
        if controller.audioTracks.count > 1 { audioMenu }
        subtitleMenu
        if !controller.qualityRungs.isEmpty { qualityMenu }
        settingsMenu
        if let returnToChannel { Button("Return to channel", action: returnToChannel) }
        #if os(iOS)
        statsButton
        DiagnosticReportButton(category: "playback", title: controller.diagnosticTitle, owner: "player")
        if pictureInPicture.isSupported { pictureInPictureButton }
        #else
        // Encore keeps these in More.
        if !encore {
            statsButton
            if pictureInPicture.isSupported { pictureInPictureButton }
        }
        #endif
    }

    #if os(iOS)
    private var compactControlRow: some View {
        VStack(alignment: .leading, spacing: 8) {
            transportControlGroup
            PlayerCompactOptionRow { playbackOptionItems }
        }
        .frame(maxWidth: .infinity)
    }
    #endif

    private var skipBackButton: some View { transportButton(.back10) }

    private var skipBack30Button: some View { transportButton(.back30) }

    private var playPauseButton: some View { transportButton(.playPause) }

    private var skipForwardButton: some View { transportButton(.forward10) }

    private var skipForward30Button: some View { transportButton(.forward30) }

    private func transportButton(_ action: PlayerTransportButton.Action) -> PlayerTransportButton {
        let toggle = { controller.togglePlayPause(); revealControls() }
        #if os(tvOS)
        return PlayerTransportButton(action: action, isPlaying: controller.isPlaying, togglePlay: toggle, skip: skip,
                                     focus: $focusedControl)
        #else
        let skip = { (seconds: Double) in controller.skip(seconds: seconds); revealControls() }
        return PlayerTransportButton(action: action, isPlaying: controller.isPlaying, togglePlay: toggle, skip: skip)
        #endif
    }

    private var pictureInPictureButton: some View {
        #if os(tvOS)
        PlayerPictureInPictureButton(
            controller: controller,
            pictureInPicture: pictureInPicture,
            confirmingCaptionPiP: $confirmingCaptionPiP,
            revealControls: revealControls,
            focus: $focusedControl
        )
        #else
        PlayerPictureInPictureButton(
            controller: controller,
            pictureInPicture: pictureInPicture,
            confirmingCaptionPiP: $confirmingCaptionPiP,
            revealControls: revealControls
        )
        #endif
    }

    #if os(tvOS)
    private var encore: Bool { model.layout == .encore }

    private var aboutOpen: Bool { focusedControl?.isAboutControl == true }

    /// Encore's About shelf (rendering `atv-player-about`). Its handle is the
    /// one thing under the transport, so Down from any control reaches it,
    /// and focus on it is what opens the shelf. Up, Select or Back returns to
    /// the control the viewer came from, which closes it.
    private var aboutText: EncorePlayerAbout.Words {
        EncorePlayerAbout.text(title: title, subtitle: subtitle, airDate: airDate, year: year,
                               durationMs: controller.knownDurationMs, overview: overview)
    }

    /// The words take no focus, so the handle speaks them.
    private var aboutSpoken: String {
        [aboutText.title, aboutText.facts, aboutText.synopsis].compactMap { $0 }.joined(separator: ". ")
    }

    private var aboutShelf: some View {
        let back = { _ = applyPlayerInputOutcome(.focusTransport, .up) }
        return VStack(alignment: .leading, spacing: 18) {
            HStack(spacing: 8) {
                Button(action: back) {
                    Label("About", systemImage: aboutOpen ? "chevron.compact.up" : "chevron.compact.down")
                }
                .focused($focusedControl, equals: .about)
                .accessibilityValue(aboutOpen ? aboutSpoken : "")
                .accessibilityIdentifier("player-about")
                .accessibilityHint(aboutOpen ? "Hides what this title is about" : "Shows what this title is about")
                if aboutOpen && controller.knownDurationMs > 0 {
                    Button("Start over") { controller.seek(toMs: 0); revealControls() }
                        .focused($focusedControl, equals: .aboutStartOver)
                        .accessibilityIdentifier("player-about-start-over")
                }
            }
            .buttonStyle(PlayerHeldSelectButtonStyle())
            .buttonStyle(EncoreAboutHandleStyle())
            .padding(.leading, -24)
            if aboutOpen {
                EncoreAboutShelfText(text: aboutText)
                    .transition(.opacity.combined(with: .move(edge: .bottom)))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .focusSection()
        .padding(.top, 6)
    }
    #endif

    private var statsButton: some View {
        #if os(tvOS)
        PlayerStatsButton(showStats: showStats, toggle: toggleStats, focus: $focusedControl)
        #else
        PlayerStatsButton(showStats: showStats, toggle: toggleStats)
        #endif
    }

    private var settingsMenu: some View {
        #if os(iOS)
        optionMenu(.settings)
        #else
        Button {
            if encore { openEncoreMore(); return }
            menuOpener = .settings
            tvMoreOpen = true
        } label: {
            if encore { Text("More") } else { tvControlLabel("ellipsis", "More") }
        }
        .accessibilityLabel("More")
        .accessibilityIdentifier("player-more")
        .modifier(PlayerControlStyle(active: tvMoreOpen))
        .focusEffectDisabled()
        .focused($focusedControl, equals: .settings)
        .modifier(EncoreMoreControl(encore: encore, open: openEncoreMore))
        .sheet(isPresented: Binding(get: { tvMoreOpen && !encore }, set: { tvMoreOpen = $0 }), onDismiss: {
            revealControls()
            focusedControl = nil
            Task { @MainActor in
                await Task.yield()
                if controlsVisible && !tvMoreOpen { focusedControl = .settings }
            }
        }) {
            VStack(alignment: .leading, spacing: 24) {
                Text("Playback options").font(.title)
                autoplaySettingsButton
                retainOutputButton
                DiagnosticReportButton(category: "playback", title: controller.diagnosticTitle, owner: "player-more")
                Button("Close") { tvMoreOpen = false }
            }
            .padding(48)
            .buttonStyle(TVReadableButtonStyle(prominent: false))
            .ownGround()
            .diagnosticReportHost(owner: "player-more")
        }
        #endif
    }

    #if os(tvOS)
    // The More sheet's settings. The touch menu builds its own, which also
    // close the menu (PlayerOptionMenuControl, `.settings`).
    private var retainOutputButton: some View {
        PlayerRetainOutputSetting(controller: controller, revealControls: revealControls)
    }

    private var autoplaySettingsButton: some View {
        PlayerAutoplaySettingButton(model: model, afterChange: revealControls)
    }
    #endif

    #if os(tvOS)
    /// An icon and a word, for the labelled player pills.
    private func tvControlLabel(_ systemImage: String, _ text: String) -> some View {
        TVPlayerControlLabel(systemImage: systemImage, text: text)
    }

    /// "Buttons say their value": the control name, then its current value.
    private func tvValueLabel(_ name: String, value: String) -> some View {
        HStack(spacing: 12) {
            // The name outranks the value: if the row is short of width, the
            // value truncates and the control keeps saying what it is.
            Text(name).layoutPriority(1)
            // Encore names the control; its panel opens on the current choice.
            if !encore { Text(value).opacity(Palette.textOpacity(0.62)) }
        }
    }
    #endif

    #if os(tvOS)
    private var tvAudioValue: String {
        guard let track = controller.audioTracks.first(where: { $0.index == controller.selectedAudio })
            ?? controller.audioTracks.first(where: { $0.default })
            ?? controller.audioTracks.first else { return "" }
        let parts = [PlayerView.languageName(track.language) ?? track.title, PlayerView.soundLabel(track)?.mark]
            .compactMap { $0 }
            .filter { !$0.isEmpty }
        return PlayerView.tvShortValue(parts.joined(separator: " "))
    }

    private var tvSubtitleValue: String {
        guard let selected = controller.selectedSubtitle,
              let track = controller.subtitles.first(where: { $0.index == selected }) else { return "Off" }
        return PlayerView.tvShortValue(PlayerView.languageName(track.language) ?? track.title ?? "On")
    }

    private var tvQualityValue: String {
        if controller.selectedQualityIsOriginal { return "Original" }
        return controller.selectedHeight.map { "\($0)p" } ?? "Auto"
    }

    private var tvTimeline: some View {
        PlayerTVTimeline(positionMs: controller.currentMs, pendingMs: pendingMs, durationMs: controller.knownDurationMs,
                         previews: controller.scrubPreviews, focusedControl: $focusedControl, timelineHold: timelineHold,
                         inputState: inputState, applyPlayerInputOutcome: applyPlayerInputOutcome,
                         replayRange: controller.subtitleReplay.state.map { $0.startMs...max($0.startMs, $0.originMs) })
    }
    #endif

    private var audioMenu: some View {
        #if os(iOS)
        optionMenu(.audio)
        #else
        Button { openRemoteTracks(.audio) } label: {
            tvValueLabel("Audio", value: tvAudioValue)
        }
        .accessibilityLabel("Audio track")
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .focused($focusedControl, equals: .audio)
        .remoteControl("player:audio", label: "Audio") { openRemoteTracks(.audio) }
        #endif
        }

    private var subtitleMenu: some View {
        #if os(iOS)
        optionMenu(.subtitles)
        #else
        Button { openRemoteTracks(.subtitles) } label: {
            tvValueLabel("Subtitles", value: tvSubtitleValue)
        }
        .accessibilityLabel("Subtitles")
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .focused($focusedControl, equals: .subtitles)
        .remoteControl("player:subtitles", label: "Subtitles") { openRemoteTracks(.subtitles) }
        .accessibilityIdentifier("player-subtitles")
        .accessibilityValue(
            controller.selectedSubtitle.flatMap { selected in
                controller.subtitles.first(where: { $0.index == selected }).map(PlayerView.subtitleLabel)
            } ?? "Off"
        )
        #endif
        }

    private var qualityMenu: some View {
        #if os(iOS)
        optionMenu(.quality)
        #else
        Button { openRemoteTracks(.quality) } label: {
            tvValueLabel("Quality", value: tvQualityValue)
        }
        .accessibilityLabel("Playback quality")
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .focused($focusedControl, equals: .quality)
        .remoteControl("player:quality", label: "Quality") { openRemoteTracks(.quality) }
        #endif
        }

    #if os(iOS)
    private func optionMenu(_ menu: PlayerOptionMenu) -> some View {
        PlayerOptionMenuControl(
            menu: menu,
            controller: controller,
            model: model,
            activeMenu: $activeOptionMenu,
            choosingAISpokenLanguage: $choosingAISpokenLanguage,
            pendingCaptionTools: $pendingCaptionTools,
            showingCaptionTools: $showingCaptionTools,
            aiSubtitleOptions: PlayerView.aiSubtitleRemoteOptions(controller),
            revealControls: revealControls
        )
    }
    #endif
}

/// Makes the struct that stores it address-only: an opaque existential is
/// passed by pointer by language rule, whatever the SDK freezes. An
/// unoptimised build copies a loadable `self` into the frame of every
/// `@ViewBuilder` closure that captures it; an address-only `self` is passed by
/// pointer instead. It installs no dynamic property and implies no dependency.
/// See `PlayerChrome` (iOS only); `PlayerChromeStackTests` measures the effect.
#if os(iOS)
private struct PassedByAddress {
    private let opaque: Any = ()
}
#endif

#if os(tvOS)
/// SwiftUI's Slider is unavailable on tvOS. This focusable bar previews
/// Left/Right without seeking, commits with Select, and cancels with Menu.
/// Up reaches the marker row and Down restores the transport row. This uses
/// a native Button supplied by the remote adapter with a label-only style,
/// so Select activates reliably without a large pressed/focus surround.
struct PlayerTVTimeline: View {
    let positionMs: Int
    /// The previewed position, while one is pending.
    let pendingMs: Int?
    let durationMs: Int
    let previews: ScrubPreviews
    @FocusState.Binding var focusedControl: PlayerControl?
    let timelineHold: PlayerTimelineHoldRepeater
    let inputState: () -> PlayerInputState
    let applyPlayerInputOutcome: (PlayerInputOutcome, PlayerContractInput) -> Bool
    /// The span a subtitle replay covers, marked on the bar.
    var replayRange: ClosedRange<Int>? = nil
    @Environment(\.encoreLayout) private var encore

    var body: some View {
        GeometryReader { geometry in
            let playedFraction = durationMs > 0
                ? min(max(Double(positionMs) / Double(durationMs), 0), 1)
                : 0
            let previewFraction = durationMs > 0
                ? min(max(Double(pendingMs ?? positionMs) / Double(durationMs), 0), 1)
                : 0
            let focused = focusedControl == .progress
            let barHeight = focused
                ? TVPlayerChromeMetrics.focusedTimelineHeight
                : TVPlayerChromeMetrics.timelineHeight
            let knobX = geometry.size.width * (pendingMs == nil ? playedFraction : previewFraction)
            ZStack(alignment: .leading) {
                Group {
                    Capsule().fill(.white.opacity(0.3))
                    if pendingMs != nil {
                        Capsule()
                            .fill(.white.opacity(0.55))
                            .frame(width: geometry.size.width * previewFraction)
                    }
                    Capsule()
                        .fill(encore ? Palette.accent : .white)
                        .frame(width: geometry.size.width * playedFraction)
                    if let replayRange {
                        SubtitleReplaySpan(range: replayRange, durationMs: durationMs, width: geometry.size.width)
                    }
                }
                .frame(height: barHeight)
                .shadow(color: .white.opacity(focused ? 0.35 : 0), radius: 10)
                if focused {
                    ZStack {
                        Circle()
                            .fill(.white.opacity(0.28))
                            .frame(
                                width: TVPlayerChromeMetrics.knobHaloSize,
                                height: TVPlayerChromeMetrics.knobHaloSize
                            )
                        Circle()
                            .fill(.white)
                            .frame(
                                width: TVPlayerChromeMetrics.knobSize,
                                height: TVPlayerChromeMetrics.knobSize
                            )
                            .shadow(color: .white.opacity(0.6), radius: 12)
                    }
                    .position(x: knobX, y: geometry.size.height / 2)
                    .allowsHitTesting(false)
                }
            }
            .frame(width: geometry.size.width, height: geometry.size.height, alignment: .leading)
            .animation(.easeOut(duration: 0.14), value: focused)
        }
        .overlay {
            if let pendingMs {
                ScrubPreviewTip(previews: previews, positionMs: pendingMs,
                                durationMs: durationMs)
            }
        }
        // Tall enough for the focused knob so focusing never moves the row.
        .frame(height: TVPlayerChromeMetrics.knobHaloSize)
        .contentShape(Rectangle())
        .playerRemoteAdapter(
            .timeline,
            state: inputState,
            apply: applyPlayerInputOutcome,
            timelineHold: timelineHold
        )
        .focused($focusedControl, equals: .progress)
        .remoteControl("player:timeline", label: "Playback position") {
            _ = applyPlayerInputOutcome(PlayerInputRouting.route(surface: .tenFoot, state: inputState(), input: .select), .select)
        }
        .accessibilityLabel("Playback position")
        .accessibilityValue(pendingMs == nil ? "Timeline" : "Previewing \(formatTime(pendingMs!))")
        .accessibilityHint("Left or right previews. Select commits. Menu cancels.")
    }
}

/// The title, its line and its pills, top-leading over the picture.
struct MarqueePlayerHeader<Facts: View>: View {
    let title: String
    let line: String?
    /// Where the scrim's solid band ends: just below this header.
    @Binding var bottom: CGFloat
    @ViewBuilder let facts: Facts

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title)
                .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                .foregroundColor(.white)
                .lineLimit(1)
            if let line {
                Text(line)
                    .font(.system(size: MarqueeTVMetrics.body, weight: .medium))
                    .foregroundStyle(.white.opacity(TVPlayerChromeMetrics.subtitleOpacity))
                    .lineLimit(1)
            }
            HStack(alignment: .top, spacing: 12) { facts }
                .padding(.top, 10)
        }
        .frame(maxWidth: 1_400, alignment: .leading)
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).maxY } action: { bottom = $0 }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("marquee-player-header")
    }
}

/// Lets white chrome read over a bright picture without boxing each label.
struct PlayerControlsScrim: View {
    @Environment(\.encoreLayout) private var encoreLayout

    var body: some View {
        Group {
            if encoreLayout {
                // A fixed height stops at the safe area, which leaves a bright
                // band under the controls. The shade is hung from the edge.
                Color.clear.overlay(alignment: .bottom) { shade }
            } else {
                shade
            }
        }
        .ignoresSafeArea()
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    private var shade: some View {
        LinearGradient(colors: [.clear, .black.opacity(0.55), .black.opacity(0.85)], startPoint: .top, endPoint: .bottom)
            .frame(height: 560)
    }
}

/// The time at either end of the bar.
struct PlayerTVTime: View {
    let milliseconds: Int
    var remaining = false
    var body: some View {
        Text((remaining ? "-" : "") + formatTime(milliseconds))
            .fixedSize()
            .font(.system(size: TVPlayerChromeMetrics.timeFontSize, weight: .semibold).monospacedDigit())
            .foregroundStyle(.white)
            .shadow(color: .black.opacity(0.6), radius: 6)
    }
}
#else
/// The system slider over a film's length. It seeks when the finger lifts.
struct PlayerTouchTimeline: View {
    let positionMs: Int
    let durationMs: Int
    let previews: ScrubPreviews
    @Binding var isScrubbing: Bool
    @Binding var scrubMs: Double
    let seek: (Int) -> Void

    var body: some View {
        Slider(
            value: Binding(get: { isScrubbing ? scrubMs : Double(positionMs) }, set: { scrubMs = $0 }),
            in: 0...Double(durationMs),
            onEditingChanged: { editing in
                if editing {
                    scrubMs = Double(positionMs)
                    isScrubbing = true
                } else {
                    // Seek first: it publishes the target synchronously, so the
                    // binding's fallback never flashes the pre-scrub position.
                    seek(Int(scrubMs))
                    isScrubbing = false
                }
            }
        )
        .tint(Palette.accent)
        .overlay {
            if isScrubbing {
                // The system slider's thumb stops half its width from each end.
                ScrubPreviewTip(previews: previews, positionMs: Int(scrubMs), durationMs: durationMs, knobInset: 14)
            }
        }
    }
}
#endif

/// The ±10 s, ±30 s and play/pause buttons of the player's transport.
struct PlayerTransportButton: View {
    enum Action {
        case back30, back10, playPause, forward10, forward30
    }

    let action: Action
    let isPlaying: Bool
    let togglePlay: () -> Void
    let skip: (Double) -> Void
    #if os(tvOS)
    let focus: FocusState<PlayerControl?>.Binding
    #endif
    @Environment(\.encoreLayout) private var encore

    var body: some View {
        if action == .playPause {
            playPauseButton
        } else {
            seekButton
        }
    }

    private var playPauseButton: some View {
        Button {
            togglePlay()
        } label: {
            #if os(tvOS)
            if encore {
                Image(systemName: isPlaying ? "pause.fill" : "play.fill").frame(minWidth: 28)
            } else {
                TVPlayerControlLabel(
                    systemImage: isPlaying ? "pause.fill" : "play.fill",
                    text: isPlaying ? "Pause" : "Play"
                )
            }
            #else
            Image(systemName: isPlaying ? "pause.fill" : "play.fill")
                .frame(minWidth: 20)
            #endif
        }
        .accessibilityLabel(isPlaying ? "Pause" : "Play")
        .accessibilityIdentifier("player-play-pause")
        #if os(tvOS)
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .focused(focus, equals: .playPause)
        .remoteControl("player:play", label: isPlaying ? "Pause" : "Play") {
            togglePlay()
        }
        #endif
    }

    private var seekButton: some View {
        let seek = Self.seek(action)
        return Button {
            skip(seek.seconds)
        } label: {
            #if os(tvOS)
            HStack(spacing: 8) {
                if encore {
                    Image(systemName: seek.seconds < 0 ? "backward.fill" : "forward.fill").font(.system(size: 20))
                    Text(seek.text)
                } else if seek.seconds < 0 {
                    Self.seekArrows(count: seek.arrows, backward: true)
                    Text(seek.text)
                } else {
                    Text(seek.text)
                    Self.seekArrows(count: seek.arrows, backward: false)
                }
            }
            #else
            if encore {
                Image(systemName: (seek.seconds < 0 ? "gobackward." : "goforward.") + seek.text)
            } else {
                Self.seekArrows(count: seek.arrows, backward: seek.seconds < 0)
            }
            #endif
        }
        .accessibilityLabel(seek.label)
        .accessibilityIdentifier(seek.identifier)
        #if os(tvOS)
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .focused(focus, equals: seek.control)
        #endif
    }

    private struct Seek {
        let seconds: Double
        let arrows: Int
        let text: String
        let label: String
        let identifier: String
        let control: PlayerControl
    }

    private static func seek(_ action: Action) -> Seek {
        switch action {
        case .back30:
            Seek(seconds: -30, arrows: 3, text: "30", label: "Back 30 seconds",
                 identifier: "player-skip-back-30", control: .skipBack30)
        case .playPause:
            preconditionFailure("play/pause is not a seek")
        case .back10:
            Seek(seconds: -10, arrows: 2, text: "10", label: "Back 10 seconds",
                 identifier: "player-skip-back", control: .skipBack)
        case .forward10:
            Seek(seconds: 10, arrows: 2, text: "10", label: "Forward 10 seconds",
                 identifier: "player-skip-forward", control: .skipForward)
        case .forward30:
            Seek(seconds: 30, arrows: 3, text: "30", label: "Forward 30 seconds",
                 identifier: "player-skip-forward-30", control: .skipForward30)
        }
    }

    private static func seekArrows(count: Int, backward: Bool) -> some View {
        Path { path in
            let start = count == 2 ? 7.0 : 2.0
            for index in 0..<count {
                let x = start + Double(index) * 10
                path.move(to: CGPoint(x: x, y: 5))
                path.addLine(to: CGPoint(x: x + 8, y: 12))
                path.addLine(to: CGPoint(x: x, y: 19))
                path.closeSubpath()
            }
        }
        .fill(.primary)
        .frame(width: 32, height: 24)
        .scaleEffect(x: backward ? -1 : 1, y: 1)
        .accessibilityHidden(true)
    }
}

#if os(tvOS)
/// An icon and a word, for the labelled player pills.
private struct TVPlayerControlLabel: View {
    let systemImage: String
    let text: String

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: systemImage)
                .font(.system(size: TVPlayerControlButtonStyle.iconSize, weight: .semibold))
            Text(text)
        }
    }
}
#endif

/// The companion remote opens Encore's More, and Back in the panel returns
/// focus to it through the same key.
struct EncoreMoreControl: ViewModifier {
    let encore: Bool
    let open: () -> Void
    @ViewBuilder func body(content: Content) -> some View {
        if encore { content.remoteControl("player:more", label: "More", activate: open) } else { content }
    }
}

/// Picture in Picture is a choice in Encore's More, so its question about
/// captions belongs to the player instead of to a button.
private struct EncoreCaptionPictureInPicture: ViewModifier {
    let encore: Bool
    @Binding var confirming: Bool
    let start: () -> Void
    @ViewBuilder func body(content: Content) -> some View {
        if encore {
            content.confirmationDialog("Progressive captions are displayed on this device.", isPresented: $confirming, titleVisibility: .visible) {
                Button("Turn captions Off and start Picture in Picture", action: start)
                Button("Keep captions on this device", role: .cancel) { }
            } message: {
                Text("Published captions stay available. You can also choose an original caption track before starting Picture in Picture.")
            }
        } else {
            content
        }
    }
}

/// Opens and closes Playback info.
private struct PlayerStatsButton: View {
    let showStats: Bool
    let toggle: () -> Void
    #if os(tvOS)
    let focus: FocusState<PlayerControl?>.Binding
    #endif

    var body: some View {
        Button(action: toggle) {
            #if os(tvOS)
            Image(systemName: "info.circle")
                .font(.system(size: TVPlayerControlButtonStyle.iconSize, weight: .semibold))
            #else
            Image(systemName: "info.circle.fill")
                .foregroundStyle(showStats ? Palette.accent : .white)
            #endif
        }
        .accessibilityLabel("Playback info")
        .accessibilityIdentifier("player-playback-info")
        #if os(tvOS)
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .focused(focus, equals: .stats)
        #endif
    }
}

private struct PlayerPictureInPictureButton: View {
    @ObservedObject var controller: PlayerController
    @ObservedObject var pictureInPicture: PictureInPictureController
    @Binding var confirmingCaptionPiP: Bool
    let revealControls: () -> Void
    #if os(tvOS)
    let focus: FocusState<PlayerControl?>.Binding
    #endif

    var body: some View {
        let controlState = pictureInPicture.controlState
        return Button {
            if controller.progressiveCaptionOutputSelected && !pictureInPicture.isActive {
                confirmingCaptionPiP = true
                return
            }
            guard controller.allowsPictureInPictureCommand() else { return }
            pictureInPicture.toggle()
            revealControls()
        } label: {
            #if os(tvOS)
            Image(systemName: pictureInPicture.isActive ? "pip.exit" : "pip.enter")
                .font(.system(size: TVPlayerControlButtonStyle.iconSize, weight: .semibold))
            #else
            Image(systemName: pictureInPicture.isActive ? "pip.exit" : "pip.enter")
                .foregroundStyle(pictureInPicture.isActive ? Palette.accent : .white)
            #endif
        }
        .disabled(!controlState.isButtonEnabled)
        .confirmationDialog("Progressive captions are displayed on this device.", isPresented: $confirmingCaptionPiP, titleVisibility: .visible) {
            Button("Turn captions Off and start Picture in Picture") {
                controller.selectSubtitle(nil)
                pictureInPicture.toggle()
            }
            Button("Keep captions on this device", role: .cancel) { }
        } message: {
            Text("Published captions stay available. You can also choose an original caption track before starting Picture in Picture.")
        }
        .accessibilityLabel(pictureInPicture.isActive
                            ? "Stop Picture in Picture"
                            : "Start Picture in Picture")
        #if os(tvOS)
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .focused(focus, equals: .pictureInPicture)
        #endif
    }
}

/// Playback settings: autoplay. On the touch menu `afterChange` also closes it.
private struct PlayerAutoplaySettingButton: View {
    @ObservedObject var model: AppModel
    let afterChange: () -> Void

    var body: some View {
        Button {
            model.setAutoplay(!model.autoplay)
            afterChange()
        } label: {
            Label(model.autoplay ? "Turn off autoplay" : "Turn on autoplay",
                  systemImage: "play.square.stack.fill")
        }
    }
}

/// Playback settings: keep a reusable copy of this playback.
private struct PlayerRetainOutputSetting: View {
    @ObservedObject var controller: PlayerController
    let revealControls: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Button {
                controller.setRetainOutput(!controller.retainOutput)
                revealControls()
            } label: {
                Label("Keep a reusable copy of this playback",
                      systemImage: controller.retainOutput ? "checkmark.circle.fill" : "circle")
            }
            .accessibilityIdentifier("player-retain-output")
            if controller.retainOutputFailed {
                Text("Could not update this playback. Playback continues.")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
        }
    }
}

#if os(iOS)
/// A touch option button and the popover menu it opens: audio, subtitles,
/// quality or playback settings. At most one menu is open (`activeMenu`).
private struct PlayerOptionMenuControl: View {
    let menu: PlayerOptionMenu
    @ObservedObject var controller: PlayerController
    let model: AppModel
    @Binding var activeMenu: PlayerOptionMenu?
    @Binding var choosingAISpokenLanguage: Bool
    @Binding var pendingCaptionTools: Bool
    @Binding var showingCaptionTools: Bool
    let aiSubtitleOptions: [RemoteChoice]
    let revealControls: () -> Void

    var body: some View {
        Button {
            activeMenu = menu
            revealControls()
        } label: {
            icon
        }
        .accessibilityLabel(accessibilityLabel)
        .popover(isPresented: isPresented, arrowEdge: .bottom) {
            panel.ownGround()
        }
    }

    @ViewBuilder
    private var icon: some View {
        switch menu {
        case .audio:
            Image(systemName: "speaker.wave.2.fill")
        case .subtitles:
            Image(systemName: "captions.bubble.fill")
                .foregroundStyle(controller.selectedSubtitle == nil ? .white : Palette.accent)
        case .quality:
            Image(systemName: "slider.horizontal.3")
        case .settings:
            Image(systemName: "gearshape.fill")
        }
    }

    private var accessibilityLabel: String {
        switch menu {
        case .audio: "Audio track"
        case .subtitles: "Subtitles"
        case .quality: "Playback quality"
        case .settings: "Playback settings"
        }
    }

    private var isPresented: Binding<Bool> {
        let menu = menu
        return Binding(
            get: { activeMenu == menu },
            set: { presented in
                activeMenu = presented ? menu : nil
            }
        )
    }

    @ViewBuilder
    private var panel: some View {
        switch menu {
        case .audio:
            optionMenuPanel("Audio") { audioChoices }
        case .subtitles:
            optionMenuPanel("Subtitles") { subtitleChoices }
                .onDisappear { if pendingCaptionTools { pendingCaptionTools = false; showingCaptionTools = true } }
        case .quality:
            optionMenuPanel("Playback quality") { qualityChoices }
        case .settings:
            optionMenuPanel("Playback settings") {
                PlayerAutoplaySettingButton(model: model) {
                    activeMenu = nil
                    revealControls()
                }
                PlayerRetainOutputSetting(controller: controller, revealControls: revealControls)
            }
        }
    }

    private func optionMenuPanel<Content: View>(
        _ title: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 4) {
                Text(title)
                    .font(.headline)
                    .padding(.horizontal, 10)
                    .padding(.bottom, 4)
                content()
            }
            .buttonStyle(PlayerOptionMenuButtonStyle())
            .padding(8)
        }
        .frame(minWidth: 260, idealWidth: 320, maxWidth: 380, maxHeight: 430)
        // The player chrome is always white, but a popover can use light material.
        // Use an explicit color style so the popover cannot inherit that white.
        .foregroundStyle(Color(uiColor: PlayerOptionMenuPalette.foreground))
        .presentationCompactAdaptation(.popover)
    }

    private func choose(_ select: () -> Void) {
        select()
        activeMenu = nil
        revealControls()
    }

    @ViewBuilder
    private var audioChoices: some View {
        ForEach(controller.audioTracks) { track in
            Button {
                choose { controller.selectAudio(track.index) }
            } label: {
                Label(
                    PlayerView.audioLabel(track),
                    systemImage: controller.selectedAudio == track.index
                        ? "checkmark"
                        : "speaker.wave.2"
                )
            }
        }
    }

    @ViewBuilder
    private var subtitleChoices: some View {
        Button {
            choose { controller.selectSubtitle(nil) }
        } label: {
            Label(
                "Off",
                systemImage: controller.captionIntent == .off
                    ? "checkmark"
                    : "captions.bubble"
            )
        }
        ForEach(controller.subtitles) { track in
            Button {
                choose { controller.selectSubtitle(track.index) }
            } label: {
                Label(
                    PlayerView.subtitleLabel(track),
                    systemImage: controller.selectedSubtitle == track.index
                        ? "checkmark"
                        : "captions.bubble"
                )
            }
        }
        if controller.progressiveCaptions.selected {
            ForEach(aiSubtitleOptions) { choice in
                Button(choice.label, action: choice.choose)
            }
            Button("Wrong language?") { choosingAISpokenLanguage.toggle() }
            if choosingAISpokenLanguage {
                ForEach(["en", "de", "es", "fr", "it", "pt", "ja", "ko", "zh", "ar", "tr"], id: \.self) { language in
                    Button(PlayerView.languageName(language) ?? language) {
                        choosingAISpokenLanguage = false
                        controller.selectAISubtitles(route: "audio", language: language)
                        revealControls()
                    }
                }
            }
        }
        if controller.progressiveCaptions.selected || controller.progressiveCaptions.aiOptions?.canStart == true {
            Button {
                choose { controller.selectAISubtitles() }
            } label: {
                VStack(alignment: .leading) {
                    Text(controller.progressiveCaptions.selected ? "Stop AI subtitles" : "AI subtitles")
                    if let detail = controller.progressiveCaptions.aiOptions?.label {
                        Text(detail).font(.caption)
                    }
                }
            }
        }
        ForEach(PlayerView.deviceCaptionChoices(controller)) { choice in
            Button(action: choice.choose) {
                VStack(alignment: .leading) {
                    Text(choice.label)
                    if let detail = choice.detail {
                        Text(detail).font(.caption)
                    }
                }
            }
        }
    }

    @ViewBuilder
    private var qualityChoices: some View {
        if controller.qualityChangeRetained {
            Text("The requested quality did not arrive. Current playback continues.")
            Button("Retry requested quality") { controller.retryRetainedQuality(); revealControls() }
            Button("Apply requested quality with restart") { controller.applyRetainedQualityWithRestart(); revealControls() }
        }
        Button {
            choose { controller.selectQuality(nil) }
        } label: {
            Label(
                "Auto",
                systemImage: controller.selectedHeight == nil && !controller.selectedQualityIsOriginal
                    ? "checkmark"
                    : "wand.and.stars"
            )
        }
        Button {
            choose { controller.selectOriginalQuality() }
        } label: {
            Label(
                "Original",
                systemImage: controller.selectedQualityIsOriginal
                    ? "checkmark"
                    : "film"
            )
        }
        ForEach(controller.qualityRungs) { rung in
            Button {
                choose { controller.selectQuality(rung.height) }
            } label: {
                Label(
                    "\(rung.height)p  \(rung.totalKbps / 1000) Mb/s",
                    systemImage: controller.selectedHeight == rung.height
                        ? "checkmark"
                        : "rectangle.inset.filled"
                )
            }
        }
    }
}
#endif

struct PlaybackWaitPresentation: Equatable {
    let title: String
    let detail: String

    /// Before the first frame the wait IS the open; after it, the stream the
    /// viewer is watching has run dry. Two different screens, two words.
    static let loadingTitle = "Loading…"
    static let bufferingTitle = "Buffering…"

    /// The title for the surface source `noteMediaWaiting` raised.
    static func title(forSource source: String) -> String {
        source == "client_preparing" ? loadingTitle : bufferingTitle
    }

    /// Whether a surface is one of the two waits this type describes, and so
    /// carries a live reading rather than the sentence frozen at its raise.
    /// A bare `client_preparing` (the staged open, no title) is not one.
    static func isWait(_ surface: PlaybackSurface) -> Bool {
        switch surface.source {
        case "media_waiting": return true
        case "client_preparing": return surface.title == loadingTitle
        default: return false
        }
    }

    /// The detail to draw: the live reading for a wait, the owner's own
    /// sentence for everything else, and the raised sentence when no live
    /// sample exists yet.
    static func detail(for surface: PlaybackSurface, live: String?) -> String? {
        guard isWait(surface), let live, !live.isEmpty else { return surface.detail }
        return live
    }

    static func make(
        runwaySeconds: Double?,
        httpWaitCount: Int?,
        source: String = "media_waiting"
    ) -> Self {
        let runway = max(0, runwaySeconds ?? 0)
        let waitText: String
        if let httpWaitCount {
            let waits = max(0, httpWaitCount)
            switch waits {
            case 0: waitText = "no server HTTP waits"
            case 1: waitText = "1 server HTTP wait"
            default: waitText = "\(waits) server HTTP waits"
            }
        } else {
            waitText = "server wait state unavailable"
        }
        return Self(
            title: title(forSource: source),
            detail: String(format: "%.1f s client loaded · %@", runway, waitText)
        )
    }
}

/// Typed Shared dispatch never supplies sentinel numeric IDs to PlayerView.
///
/// A next Shared episode is a new title: its own fresh, reauthorized plan and
/// its own controller (the session view is keyed by the plan's request id),
/// never a continuation of the one that ended.
struct SharedPlayerView: View {
    let plan: SharedPlaybackPlan
    var requiresExplicitPlay = false
    /// The other server's name, where the page that opens the player has it.
    var serverName: String? = nil
    @State private var next: SharedPlaybackPlan?
    var body: some View {
        let current = next ?? plan
        SharedPlayerSessionView(plan: current, requiresExplicitPlay: next == nil && requiresExplicitPlay, serverName: serverName) { following in next = following }
            .id(current.request.requestId ?? current.request.playbackId)
    }
}

struct SharedPlayerSessionView: View {
    let plan: SharedPlaybackPlan
    let requiresExplicitPlay: Bool
    let serverName: String?
    let playNext: (SharedPlaybackPlan) -> Void
    @StateObject private var controller: SharedPlayerController
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @EnvironmentObject private var remotePlayback: RemotePlaybackAdapter
    @State private var remoteOwner = UUID()
    @Environment(\.dismiss) private var dismiss
    @State private var sharedChromeVisible = true
    @State private var sharedMenuPresented = false
    @State private var sharedMorePresented = false
    @State private var sharedCaptionsPresented = false
    @State private var lastSharedAction = "play"
    @State private var sharedChromeGeneration = 0
    @StateObject private var sharedPictureInPicture = PictureInPictureController()
    #if os(tvOS)
    @FocusState private var sharedControl: String?
    #endif
    @State private var ended = false
    @State private var findingNext = false
    /// Encore's Try again: a fresh start of the same title at the kept place.
    @State private var retry: Task<Void, Never>?
    @State private var retryFailed = false
    /// Closed, and on its way out.
    @State private var leaving = false
    /// A test hands in a controller it has already attached to a playback.
    @MainActor init(plan: SharedPlaybackPlan, requiresExplicitPlay: Bool = false, serverName: String? = nil,
         controller: SharedPlayerController? = nil,
         playNext: @escaping (SharedPlaybackPlan) -> Void) {
        self.plan = plan
        self.requiresExplicitPlay = requiresExplicitPlay
        self.serverName = serverName
        self.playNext = playNext
        _controller = StateObject(wrappedValue: controller ?? SharedPlayerController())
    }
    private var remoteScope: String {
        guard let reference = plan.subject.context.reference else { return "restricted" }
        return "playback:shared:" + [reference.importId, reference.serverId, reference.catalogueEpoch, reference.libraryId, reference.itemId, remoteOwner.uuidString].joined(separator: "|")
    }
    private func startOwnedShared(permit: @escaping () -> Bool) async -> CinemaRemoteOutcome {
        guard permit(), controller.remoteStartAvailable else { return .unavailable }
        let selected: SharedPlaybackPlan
        if controller.remoteRetryRequiresPreparation {
            guard let reference = plan.subject.context.reference else { return .unavailable }
            do {
                selected = try await model.prepareSharedPlayback(reference: reference, fileId: plan.subject.context.sourceFileId, continuing: SharedPlaybackContinuation(retrying: plan), current: permit)
            } catch { return .unavailable }
            guard permit(), controller.remoteStartAvailable else { return .unavailable }
        } else { selected = plan }
        return await controller.startRemote(selected, permit: permit)
    }
    private func attachRemoteOwner() {
        guard plan.subject.context.reference != nil else { return }
        remotePlayback.attach(.init(token: remoteOwner, scope: remoteScope, actions: [.setPlaying, .stop, .back, .home], snapshot: { nil }, dispatch: { _ in .unsupported }, cancelNetworkGesture: { controller.cancelNetworkControl() }, available: { true }, actionAvailable: { action in
            [.stop, .back, .home].contains(action) ? controller.remoteStopAvailable : (controller.remoteTransportAvailable || controller.remoteStartAvailable)
        }, deferredDidComplete: { action, result in
            if [.stop, .back, .home].contains(action.type), result == .applied, remotePlayback.owner?.token == remoteOwner {
                navigation.detachPresentation(remoteOwner)
                dismiss()
                if action.type == .home { _ = navigation.dispatch(.home, context: navigation.context) }
            }
        }, deferredDispatch: { action, permit in
            guard remotePlayback.owner?.token == remoteOwner, permit() else { return .unavailable }
            if action.type == .setPlaying, let playing = action.playing {
                if controller.remoteStartAvailable {
                    guard playing else { return .unavailable }
                    return await startOwnedShared(permit: permit)
                }
                return await controller.controlRemote(playing ? .play : .pause, permit: permit)
            }
            if [.stop, .back, .home].contains(action.type) {
                guard permit() else { return .unavailable }
                controller.beginStop() // local effect now; cleanup retains its old owner
                return .applied
            }
            return .unsupported
        }))
        navigation.contextChanged()
    }
    private func sharedInputState() -> PlayerInputState {
        if sharedMenuPresented { return .menu }
        if controller.failure != nil { return .failed }
        return sharedChromeVisible ? .transport : .hidden
    }

    private func applySharedInput(_ outcome: PlayerInputOutcome, _ input: PlayerContractInput) -> Bool {
        sharedChromeGeneration += 1
        switch outcome {
        case .reveal: sharedChromeVisible = true
        case .hide: sharedChromeVisible = false
        case .togglePlay:
            if controller.remoteStartAvailable {
                navigation.physicalInput()
                let identity = navigation.epoch
                Task { _ = await startOwnedShared(permit: { remotePlayback.owner?.token == remoteOwner && navigation.epoch == identity && navigation.activeScope == remoteScope }) }
            } else {
                navigation.performPhysicalAction { Task { await controller.control(controller.playing ? .pause : .play) } }
            }
        case .closeMenu:
            sharedMorePresented = false
            if navigation.hasOwnedModal { navigation.closeModal() }
        case .exit:
            navigation.performPhysicalAction { controller.beginStop(); dismiss() }
        default: return false
        }
        return true
    }

    private func startOnRequest() {
        navigation.physicalInput()
        let identity = navigation.epoch
        Task { _ = await startOwnedShared(permit: { remotePlayback.owner?.token == remoteOwner && navigation.epoch == identity && navigation.activeScope == remoteScope }) }
    }

    /// The old session is ended and its place written before the new one is
    /// asked for. When the other server still does not answer, the same choice
    /// is offered again.
    private func tryAgain(at positionMs: Int) {
        guard retry == nil else { return }
        if controller.remoteStartAvailable { startOnRequest(); return }
        guard let reference = plan.subject.context.reference else { return }
        let from = controller.keepingViewerSubtitles(SharedPlaybackContinuation(after: controller.plan ?? plan, positionMs: positionMs))
        retry = Task {
            await controller.stop()
            let fresh = try? await model.prepareSharedPlayback(reference: reference, fileId: from.fileId, continuing: from)
            guard !Task.isCancelled else { return }
            retry = nil
            if let fresh { playNext(fresh) } else { retryFailed = true }
        }
    }

    private func closeEncore() {
        leaving = true
        controller.beginStop()
        dismiss()
    }

    private var encoreBody: some View {
        EncoreSharedPlayerScreen(
            controller: controller, captions: controller.captions, pictureInPicture: sharedPictureInPicture, opened: plan,
            serverName: serverName, scope: remoteScope, waitsForPlay: requiresExplicitPlay, ended: ended || leaving, findingNext: findingNext,
            retrying: retry != nil, retryFailed: retryFailed, start: startOnRequest, tryAgain: tryAgain(at:), close: closeEncore)
    }

    var body: some View {
        Group {
            if model.layout == .encore { encoreBody } else { sharedBody }
        }
        .remoteScope(remoteScope)
        .background(RemoteOwnedPresentationProbe(navigation: navigation, token: remoteOwner, scope: remoteScope))
        .sheet(isPresented:$sharedCaptionsPresented) { SharedCaptionReadControls(controller:controller,session:controller.captions) }
        .onAppear { attachRemoteOwner() }
        .task {
            controller.onNaturalEnd = { ended = true }
            if !requiresExplicitPlay { await controller.start(plan) }
        }
        // Owned by this view: closing it cancels the lookup.
        .task(id: ended) {
            guard ended, let reference = plan.subject.context.reference else { return }
            findingNext = true
            let following = try? await model.prepareSharedNextEpisode(after: reference)
            findingNext = false
            guard !Task.isCancelled else { return }
            if let following { playNext(following) }
            // As an own title does: nothing follows, so the player goes away.
            else if model.layout == .encore { dismiss() }
        }
        .onDisappear {
            retry?.cancel()
            controller.cancelNetworkControl()
            remotePlayback.detach(remoteOwner); navigation.detachPresentation(remoteOwner)
            // Its last place is saved by the time stop returns.
            Task { await controller.stop(); await model.sharedPlaybackStopped(plan.subject.context.reference) }
        }
    }

    /// The other layouts' shared player.
    private var sharedBody: some View {
        ZStack(alignment: .bottom) {
            Color.black.ignoresSafeArea()
            PlayerSurface(player: controller.player, pictureInPicture: sharedPictureInPicture,
                          pgsOverlay: nil, captionWindow: controller.captions.window,
                          captionHint: controller.captionHintSource, allowsPictureInPicture: false).ignoresSafeArea()
            #if os(tvOS)
            if !sharedChromeVisible && controller.failure == nil {
                PlayerRevealSurface(state: sharedInputState, apply: applySharedInput, identifier: "shared-player-reveal")
            }
            #endif
            if sharedChromeVisible || controller.failure != nil || (requiresExplicitPlay && controller.plan == nil) {
                VStack(spacing: 12) {
                    Text(plan.subject.title).font(.headline)
                    if requiresExplicitPlay, controller.plan == nil {
                        Text("Shared file is ready. Press Play to start.").foregroundStyle(.secondary)
                        Button("Play Shared title") {
                            navigation.physicalInput()
                            let identity = navigation.epoch
                            Task { _ = await startOwnedShared(permit: { remotePlayback.owner?.token == remoteOwner && navigation.epoch == identity && navigation.activeScope == remoteScope }) }
                        }
                    }
                    if controller.starting { ProgressView("Starting Shared playback") }
                    if controller.isDirect {
                        Text("Shared direct play").font(.caption).foregroundStyle(.secondary)
                    } else if let summary = controller.statusSummary {
                        Text(summary).font(.caption).foregroundStyle(.secondary)
                    }
                    if let notice = controller.notice { Text(notice).font(.caption).foregroundStyle(.secondary) }
                    if let failure = controller.failure { Text(failure).foregroundStyle(.secondary) }
                    if findingNext { ProgressView("Finding the next episode") }
                    if controller.playback != nil, let current = controller.plan {
                        SharedPlayerControls(controller: controller, plan: current, showingSharedMore: $sharedMorePresented, onMenuChange: { sharedMenuPresented = $0; sharedChromeGeneration += 1 }, onInteraction: { sharedChromeGeneration += 1 }, restoreFocus: lastSharedAction, onFocus: { lastSharedAction = $0 })
                    }
                    if controller.playback != nil {
                        Button("Published captions") { navigation.performPhysicalAction { sharedCaptionsPresented=true } }
                            .accessibilityIdentifier("shared-published-captions")
                            .remoteControl("shared:published-captions",label:"Published captions") { sharedCaptionsPresented=true }
                    }
                    Button("Close") { navigation.performPhysicalAction { controller.beginStop(); dismiss() } }
                        #if os(tvOS)
                        .focused($sharedControl, equals: "close")
                        #endif
                }.padding(32).frame(maxWidth: .infinity).background(.ultraThinMaterial)
            }
        }
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false))
        .playerRemoteAdapter(.root, state: sharedInputState, apply: applySharedInput)
        .onChange(of: sharedChromeVisible) { _, visible in
            sharedControl = nil
            Task { @MainActor in
                await Task.yield()
                guard sharedChromeVisible == visible, !sharedMenuPresented else { return }
                if !visible { sharedControl = "reveal" }
            }
        }
        .onChange(of: sharedControl) { _, _ in sharedChromeGeneration += 1 }
        .onChange(of: controller.playing) { _, _ in sharedChromeGeneration += 1 }
        .onChange(of: controller.failure) { _, failure in
            if failure != nil { sharedChromeVisible = true; sharedControl = "close" }
        }
        .task(id: sharedChromeGeneration) {
            guard sharedChromeVisible, !sharedMenuPresented, controller.playing, controller.failure == nil else { return }
            do { try await Task.sleep(nanoseconds: PlayerView.controlAutoHideDelayNanoseconds) } catch { return }
            guard !Task.isCancelled, !sharedMenuPresented else { return }
            sharedChromeVisible = false
        }
        #endif
    }
}

/// Seek, pause and play act only once B accepts them; quality, audio and
/// subtitle changes reopen the shared session. Nothing here touches Local
/// playback state.
struct SharedPlayerControls: View {
    @ObservedObject var controller: SharedPlayerController
    let plan: SharedPlaybackPlan
    @Binding var showingSharedMore: Bool
    var onMenuChange: (Bool) -> Void = { _ in }
    var onInteraction: () -> Void = {}
    @State var restoreFocus = "play"
    var onFocus: (String) -> Void = { _ in }
    @FocusState private var focusedAction: String?
    @FocusState private var playFocused: Bool
    @State private var entryFocusSettled = false
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.remoteNavigationScope) private var remoteScope
    @State private var choiceTitle: String?
    @State private var ownedChoices: [RemoteChoice] = []
    var body: some View {
        HStack(spacing: 16) {
            Button { seek(by: -10_000) } label: { Image(systemName: "gobackward.10") }
                .accessibilityLabel("Back 10 seconds").accessibilityIdentifier("shared-seek-back").focused($focusedAction, equals: "back")
                .remoteNativeFocusObservation { actual in
                    guard actual, !entryFocusSettled, restoreFocus == "play" else { return }
                    // UIKit has now admitted the newly inserted transport row.
                    // Reissue an entry request dropped during presentation.
                    playFocused = false
                    Task { @MainActor in await Task.yield(); playFocused = true }
                }
            Button {
                navigation.performPhysicalAction { Task { await controller.control(controller.playing ? .pause : .play) } }
            } label: { Image(systemName: controller.playing ? "pause.fill" : "play.fill") }
                .accessibilityLabel(controller.playing ? "Pause" : "Play").accessibilityIdentifier("shared-play-pause").focused($playFocused)
                .remoteNativeFocusObservation { actual in
                    if actual { entryFocusSettled = true; onFocus("play") }
                }
            Button { seek(by: 10_000) } label: { Image(systemName: "goforward.10") }
                .accessibilityLabel("Forward 10 seconds").accessibilityIdentifier("shared-seek-forward").focused($focusedAction, equals: "forward")
            #if os(tvOS)
            Button("Quality") {
                openChoices("Quality", choices: PlaybackQuality.allCases.map { quality in
                    RemoteChoice(id: quality.rawValue, label: quality.label, selected: plan.rawQuality == quality) { Task { await controller.change(SharedDirectedChange(quality: quality)) } }
                })
            }.accessibilityIdentifier("shared-quality")
                .focused($focusedAction, equals: "quality")
                .remoteControl("shared:quality", label: "Quality") { openQualityChoices() }
            if let tracks = plan.decision.presentation.audio, tracks.count > 1 {
                Button("Audio") { openAudioChoices() }
                    .accessibilityIdentifier("shared-audio")
                    .focused($focusedAction, equals: "audio")
                    .remoteControl("shared:audio", label: "Audio") { openAudioChoices() }
            }
            let natives = (plan.decision.presentation.subtitles ?? []).filter(\.isNativeHLS)
            if !natives.isEmpty {
                Button("Subtitles") { openSubtitleChoices() }
                    .accessibilityIdentifier("shared-subtitles")
                    .focused($focusedAction, equals: "subtitles")
                    .remoteControl("shared:subtitles", label: "Subtitles") { openSubtitleChoices() }
            }
            #else
            Menu("Quality") {
                ForEach(PlaybackQuality.allCases) { quality in
                    Button { navigation.performPhysicalAction { Task { await controller.change(SharedDirectedChange(quality: quality)) } } } label: {
                        mark(quality.label, plan.rawQuality == quality)
                    }
                }
            }.accessibilityIdentifier("shared-quality")
            if let tracks = plan.decision.presentation.audio, tracks.count > 1 {
                Menu("Audio") {
                    ForEach(tracks) { track in
                        Button { navigation.performPhysicalAction { Task { await controller.change(SharedDirectedChange(audioIndex: .some(track.index))) } } } label: {
                            mark(Self.label(track.title, track.language, fallback: "Track \(track.index)"),
                                 (plan.rawAudioIndex ?? plan.decision.presentation.delivery?.audio) == track.index)
                        }
                    }
                }.accessibilityIdentifier("shared-audio")
            }
            let natives = (plan.decision.presentation.subtitles ?? []).filter(\.isNativeHLS)
            if !natives.isEmpty {
                Menu("Subtitles") {
                    Button { navigation.performPhysicalAction { Task { await controller.change(SharedDirectedChange(subtitleIndex: .some(nil))) } } } label: {
                        mark("Off", plan.rawSubtitleIndex == nil && controller.captions.selected == nil)
                    }
                    ForEach(natives) { track in
                        Button { navigation.performPhysicalAction { Task { await controller.change(SharedDirectedChange(subtitleIndex: .some(track.index))) } } } label: {
                            mark(Self.label(track.title, track.language, fallback: "Subtitle \(track.index)"), plan.rawSubtitleIndex == track.index && controller.captions.selected == nil)
                        }
                    }
                }.accessibilityIdentifier("shared-subtitles")
            }
            #endif
            Button("More") { showingSharedMore = true }
                .focused($focusedAction, equals: "more")
                .accessibilityIdentifier("shared-more")
        }
        .sheet(isPresented: $showingSharedMore, onDismiss: {
            focusedAction = nil
            Task { @MainActor in await Task.yield(); focusedAction = "more" }
        }) {
            VStack(spacing: 24) {
                Text("Shared playback").font(.title)
                if let reference = plan.subject.context.reference {
                    Text("Source · " + String(reference.serverId.prefix(8))).foregroundStyle(.secondary)
                }
                DiagnosticReportButton(category: "playback", title: plan.subject.title, owner: "shared-player-more")
                Button("Close") { showingSharedMore = false }
            }.padding(48)
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                #endif
                .diagnosticReportHost(owner: "shared-player-more")
        }
        // A preparation waiting for B or priming its successor yields to a
        // viewer action; the switch itself and its settlement do not.
        // Keep native focus during a serialized TV operation. The controller
        // rejects competing transport changes; More and Back remain usable.
        #if os(iOS)
        .disabled(controller.busy && !controller.preparing)
        #endif
        #if os(tvOS)
        .remoteChoicePresentation(isPresented: Binding(get: { choiceTitle != nil }, set: { if !$0 { choiceTitle = nil; ownedChoices = [] } }), scope: remoteScope + ":physical-choices", backdrop: .video) {
            if let choiceTitle {
                RemoteChoicePanel(scope: remoteScope + ":physical-choices", title: choiceTitle, choices: ownedChoices)
            }
        }
        // v1 intentionally exposes shared transport only. The physical owned
        // choice surface fences network credits rather than inventing track IDs.
        .remoteRestricted(choiceTitle != nil)
        .onAppear { updateChoiceOrder() }
        .onChange(of: choiceOrder) { _, _ in
            updateChoiceOrder()
            if let action = focusedAction, !availableFocusActions.contains(action) { focusedAction = nil; playFocused = true }
        }
        .onChange(of: choiceTitle) { _, value in onMenuChange(value != nil || showingSharedMore) }
        .onChange(of: showingSharedMore) { _, value in onMenuChange(value || choiceTitle != nil) }
        .onChange(of: focusedAction) { _, key in
            if let key { onFocus(key) }
            onInteraction()
        }
        .defaultFocus($playFocused, restoreFocus == "play", priority: .userInitiated)
        .onChange(of: playFocused) { _, value in if value { onFocus("play"); onInteraction() } }
        .background(RemoteChoiceFocusReadiness {
            focusedAction = nil
            playFocused = false
            Task { @MainActor in
                await Task.yield()
                if restoreFocus == "play" || !availableFocusActions.contains(restoreFocus) { playFocused = true }
                else { focusedAction = restoreFocus }
            }
        }.allowsHitTesting(false))
        #endif
    }
    private var choiceOrder: [String] {
        var keys = ["shared:quality"]
        if (plan.decision.presentation.audio?.count ?? 0) > 1 { keys.append("shared:audio") }
        if (plan.decision.presentation.subtitles ?? []).contains(where: \.isNativeHLS) { keys.append("shared:subtitles") }
        return keys
    }
    private var availableFocusActions: [String] {
        ["back", "play", "forward", "more"] + choiceOrder.map { String($0.dropFirst("shared:".count)) }
    }
    private func updateChoiceOrder() { navigation.setOrder(scope: remoteScope, keys: choiceOrder, columns: 1) }

    private func openAudioChoices() {
        let tracks = plan.decision.presentation.audio ?? []
        openChoices("Audio", choices: tracks.map { track in
            RemoteChoice(id: String(track.index),
                         label: Self.label(track.title, track.language, fallback: "Track \(track.index)"),
                         selected: (plan.rawAudioIndex ?? plan.decision.presentation.delivery?.audio) == track.index) {
                Task { await controller.change(SharedDirectedChange(audioIndex: .some(track.index))) }
            }
        })
    }
    private func openSubtitleChoices() {
        let natives = (plan.decision.presentation.subtitles ?? []).filter(\.isNativeHLS)
        let off = RemoteChoice(id: "off", label: "Off", selected: plan.rawSubtitleIndex == nil && controller.captions.selected == nil) {
            Task { await controller.change(SharedDirectedChange(subtitleIndex: .some(nil))) }
        }
        openChoices("Subtitles", choices: [off] + natives.map { track in
            RemoteChoice(id: String(track.index),
                         label: Self.label(track.title, track.language, fallback: "Subtitle \(track.index)"),
                         selected: plan.rawSubtitleIndex == track.index && controller.captions.selected == nil) {
                Task { await controller.change(SharedDirectedChange(subtitleIndex: .some(track.index))) }
            }
        })
    }
    private func openQualityChoices() {
        openChoices("Quality", choices: PlaybackQuality.allCases.map { quality in
            RemoteChoice(id: quality.rawValue, label: quality.label, selected: plan.rawQuality == quality) { Task { await controller.change(SharedDirectedChange(quality: quality)) } }
        })
    }
    private func openChoices(_ title: String, choices: [RemoteChoice]) {
        guard choiceTitle == nil, !navigation.hasOwnedModal else { return }
        navigation.physicalInput()
        ownedChoices = choices; choiceTitle = title
        navigation.openModal(scope: remoteScope + ":physical-choices", opener: "shared:" + title.lowercased()) {
            choiceTitle = nil; ownedChoices = []
        }
    }
    private func seek(by deltaMs: Int) {
        navigation.performPhysicalAction {
            let target = max(0, controller.currentPositionMs() + deltaMs)
            Task { await controller.control(.seek(targetMs: target)) }
        }
    }
    @ViewBuilder private func mark(_ text: String, _ selected: Bool) -> some View {
        if selected { Label(text, systemImage: "checkmark") } else { Text(text) }
    }
    static func label(_ title: String?, _ language: String?, fallback: String) -> String {
        let parts = [title, language].compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        return parts.isEmpty ? fallback : String(parts.joined(separator: " · ").prefix(80))
    }
}
