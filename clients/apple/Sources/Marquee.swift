import SwiftUI
import UIKit

// Marquee — the third selectable layout (docs/clients/MARQUEE-DESIGN-CONTRACT.md).
// Layout owns geometry; every colour here comes from `Palette` or
// `StatusPalette`, which the selected theme owns.

/// Type sizes and the ten-foot grid from the contract §3 and the design
/// reference §3. Nothing on the TV is set under `secondary` (23 pt).
enum MarqueeTVMetrics {
    static let title: CGFloat = 76
    static let section: CGFloat = 38
    static let body: CGFloat = 29
    static let secondary: CGFloat = 23
    /// Height of the top tab pill band, inside the system safe area.
    static let barHeight: CGFloat = 96
    /// Gap between the bar and the first row.
    static let barGap: CGFloat = 24
    static let landscapeWidth: CGFloat = 400
    static let posterWidth: CGFloat = 217
    static let episodeWidth: CGFloat = 320
    static let cardSpacing: CGFloat = 40
    static let rowSpacing: CGFloat = 48
    static let focusScale: CGFloat = 1.06
    /// The tvOS safe area (design reference §3, [Official]). SwiftUI applies
    /// it; only full-bleed artwork uses this to reach back out of it.
    static let safeArea = EdgeInsets(top: 60, leading: 80, bottom: 60, trailing: 80)
    static let ringWidth: CGFloat = 4
}

/// True on every tvOS screen while the Marquee layout is selected (set once by
/// the shell). Shared components read it to apply Marquee's TV rules without
/// changing what they draw for Standard or Meridian, where it stays false.
private struct MarqueeTVKey: EnvironmentKey { static let defaultValue = false }
extension EnvironmentValues {
    var marqueeTV: Bool {
        get { self[MarqueeTVKey.self] }
        set { self[MarqueeTVKey.self] = newValue }
    }
}

/// The one text-size rule shared components follow on Marquee TV screens:
/// their own size, never under `MarqueeTVMetrics.secondary` (23 pt).
enum MarqueeTVType {
    static func size(_ base: CGFloat, marquee: Bool) -> CGFloat {
        marquee ? max(base, MarqueeTVMetrics.secondary) : base
    }
}

/// TV focus (contract §5): white in both appearances, with dark ink on it.
/// Amber is for progress, never focus. The shadow is what lets white focus
/// read on the light surface.
enum MarqueeTVFocus {
    static let fill = Color.white
    static let ink = Color(red: 0x16 / 255, green: 0x18 / 255, blue: 0x1D / 255)
}

// MARK: - Quality pills and the playback-method badge (contract §5)

enum MarqueeQualityPills {
    /// One pill per fact: resolution · HDR format · audio format and layout.
    /// SDR is not a fact worth a pill.
    static func pills(from badges: [ItemMetadataBadge]) -> [String] {
        badges.filter { badge in
            switch badge.kind {
            case .resolution, .audio: return true
            case .dynamicRange: return badge.accessibilityLabel != "SDR"
            default: return false
            }
        }.map(\.accessibilityLabel)
    }

    /// The one quiet metadata line: everything that is not a pill.
    static func metadataLine(from badges: [ItemMetadataBadge]) -> String {
        badges.filter { [.episode, .author, .year, .runtime].contains($0.kind) }
            .map(\.accessibilityLabel)
            .joined(separator: " · ")
    }
}

/// Outlined chips at secondary size. `onScrim` draws them for the player,
/// which is dark in every appearance.
struct MarqueePillRow: View {
    let pills: [String]
    var sourceFormat: String? = nil
    var onScrim = false
    var fontSize: CGFloat = MarqueeTVMetrics.secondary
    /// Encore's size on a touch screen; its text follows the viewer's size.
    var touch = false

    var body: some View {
        HStack(spacing: touch ? 6 : 12) {
            ForEach(pills, id: \.self) { pill in
                Text(pill)
                    .font(touch ? .caption.weight(.semibold) : .system(size: fontSize, weight: .semibold))
                    .lineLimit(1)
                    .fixedSize()
                    .padding(.horizontal, touch ? 8 : 14).padding(.vertical, touch ? 3 : 6)
                    .foregroundStyle(onScrim ? Color.white : Palette.onBg)
                    .overlay {
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .stroke((onScrim ? Color.white : Palette.onBg).opacity(0.5), lineWidth: touch ? 1.5 : 2)
                    }
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(pills.map { EncoreTitleFacts.spoken($0, sourceFormat: sourceFormat) }.joined(separator: ", "))
    }
}

/// Direct Play (`ok`) · Direct Stream (`info`) · Transcode (`info`, with its
/// reason), read from the label the player already computes.
struct MarqueePlaybackMethod: Equatable {
    /// `pending`: the server has not said yet how it will deliver (a Live TV
    /// session before its plan); no method is claimed.
    enum Kind: Equatable { case directPlay, directStream, transcode, offline, pending }
    let kind: Kind
    let reason: String?

    static func classify(_ methodLabel: String) -> MarqueePlaybackMethod {
        let parts = methodLabel.components(separatedBy: " · ")
        let head = parts.first?.lowercased() ?? ""
        let rest = parts.dropFirst().joined(separator: " · ")
        switch head {
        case "direct play": return .init(kind: .directPlay, reason: nil)
        case "remux": return .init(kind: .directStream, reason: nil)
        case "offline": return .init(kind: .offline, reason: nil)
        default: return .init(kind: .transcode, reason: rest.isEmpty ? nil : rest)
        }
    }

    var label: String {
        switch kind {
        case .directPlay: return "Direct Play"
        case .directStream: return "Direct Stream"
        case .offline: return "Offline"
        case .transcode: return reason.map { "Transcode · \($0)" } ?? "Transcode"
        case .pending: return "Waiting for the server"
        }
    }

    var symbol: String {
        switch kind {
        case .directPlay: return "checkmark.circle.fill"
        case .directStream: return "arrow.triangle.2.circlepath"
        case .offline: return "arrow.down.circle.fill"
        case .transcode: return "info.circle.fill"
        case .pending: return "clock"
        }
    }

    var role: StatusPalette.Role {
        switch kind {
        case .directPlay, .offline: return .ok
        case .directStream, .transcode, .pending: return .info
        }
    }
}

struct MarqueePlaybackMethodBadge: View {
    let method: MarqueePlaybackMethod
    var fontSize: CGFloat = MarqueeTVMetrics.secondary
    /// Opens Playback info (design §3.1: where a layout shows the badge,
    /// activating it opens the panel). Nil draws the badge as a label: the
    /// tvOS player header is not in the remote's focus map.
    var onActivate: (() -> Void)? = nil

    var body: some View {
        if let onActivate {
            Button(action: onActivate) { badge }
                .buttonStyle(.plain)
                .accessibilityHint("Opens Playback info")
        } else {
            badge
        }
    }

    private var badge: some View {
        let tint = StatusPalette.onScrim(method.role)
        return Label(method.label, systemImage: method.symbol)
            .font(.system(size: fontSize, weight: .semibold))
            .lineLimit(1)
            .fixedSize()
            .foregroundStyle(tint)
            .padding(.horizontal, 14).padding(.vertical, 6)
            .background(tint.opacity(0.16), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: 6, style: .continuous).stroke(tint, lineWidth: 2)
            }
            .accessibilityLabel("Playback: \(method.label)")
    }
}

// MARK: - Geometry probe (tests)

/// Lets a test read whether, and where, Marquee's own views land in the window
/// when they are rendered inside the real shell (the native TabView hosts each
/// tab in its own controller, so SwiftUI's `.global` space is not the window's).
/// Nil in the app: `marqueeProbe` then adds nothing to the view tree.
final class MarqueeFrameProbe {
    private final class Box { weak var view: UIView? }
    private var views: [String: Box] = [:]

    func register(_ name: String, _ view: UIView) {
        let box = Box()
        box.view = view
        views[name] = box
    }

    /// Frames in window coordinates of every registered view still on screen.
    func frames() -> [String: CGRect] {
        views.compactMapValues { box in
            guard let view = box.view, view.window != nil else { return nil }
            return view.convert(view.bounds, to: nil)
        }
    }
}

private struct MarqueeFrameProbeKey: EnvironmentKey { static let defaultValue: MarqueeFrameProbe? = nil }
private struct MarqueeProbeNameKey: EnvironmentKey { static let defaultValue: String? = nil }
extension EnvironmentValues {
    var marqueeFrameProbe: MarqueeFrameProbe? {
        get { self[MarqueeFrameProbeKey.self] }
        set { self[MarqueeFrameProbeKey.self] = newValue }
    }
    /// The name a card's copy reports under; a shelf sets it on its first card.
    var marqueeProbeName: String? {
        get { self[MarqueeProbeNameKey.self] }
        set { self[MarqueeProbeNameKey.self] = newValue }
    }
}

private struct MarqueeProbeView: UIViewRepresentable {
    let name: String
    let probe: MarqueeFrameProbe
    func makeUIView(context: Context) -> UIView {
        let view = UIView()
        view.isUserInteractionEnabled = false
        view.isAccessibilityElement = false
        probe.register(name, view)
        return view
    }
    func updateUIView(_ view: UIView, context: Context) { probe.register(name, view) }
}

private struct MarqueeProbeModifier: ViewModifier {
    let name: String?
    @Environment(\.marqueeFrameProbe) private var probe
    @ViewBuilder func body(content: Content) -> some View {
        if let probe, let name {
            content.background(MarqueeProbeView(name: name, probe: probe))
        } else {
            content
        }
    }
}

extension View {
    func marqueeProbe(_ name: String?) -> some View { modifier(MarqueeProbeModifier(name: name)) }
}

#if os(tvOS)

// MARK: - Player header scrim (tv-player.html)

/// The band behind the player's title, pills and playback-method badge. It is
/// near-solid through the bottom of the header, so every text and pill pair
/// keeps at least 4.5:1 even over pure white video, and only fades below it.
enum MarqueePlayerScrim {
    static let bandOpacity: Double = 0.9
    /// Solid band past the header's bottom edge before the fade starts.
    static let bandMargin: CGFloat = 24
    static let fadeHeight: CGFloat = 200
    /// Used until the header has been measured, so it is never unscrimmed.
    static let fallbackBand: CGFloat = 340
}

struct MarqueePlayerHeaderScrim: View {
    /// The header's bottom edge in global coordinates.
    let headerBottom: CGFloat

    var body: some View {
        GeometryReader { geometry in
            let top = geometry.frame(in: .global).minY
            let band = headerBottom > 0
                ? max(0, headerBottom - top + MarqueePlayerScrim.bandMargin)
                : MarqueePlayerScrim.fallbackBand
            VStack(spacing: 0) {
                Rectangle()
                    .fill(Color.black.opacity(MarqueePlayerScrim.bandOpacity))
                    .frame(height: band)
                LinearGradient(colors: [.black.opacity(MarqueePlayerScrim.bandOpacity), .black.opacity(0)],
                               startPoint: .top, endPoint: .bottom)
                    .frame(height: MarqueePlayerScrim.fadeHeight)
                Spacer(minLength: 0)
            }
        }
        .ignoresSafeArea()
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

// MARK: - Focus treatment (contract §5 "TV focus")

private struct MarqueeFocusedKey: EnvironmentKey { static let defaultValue = false }
extension EnvironmentValues {
    /// Set by `MarqueeTVCardButtonStyle` so a card can ring its artwork only.
    var marqueeCardFocused: Bool {
        get { self[MarqueeFocusedKey.self] }
        set { self[MarqueeFocusedKey.self] = newValue }
    }
}

/// Cards: the artwork carries a 4 pt ring, 1.06 scale and a drop shadow; the
/// copy below stays put so it never runs under the next row.
struct MarqueeTVCardButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration) }

    struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        var body: some View {
            configuration.label
                .environment(\.marqueeCardFocused, isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

/// Artwork frame shared by every Marquee card.
struct MarqueeTVArtwork<Content: View>: View {
    let width: CGFloat
    let height: CGFloat
    let radius: CGFloat
    @ViewBuilder let content: Content
    @Environment(\.marqueeCardFocused) private var focused
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        content
            .frame(width: width, height: height)
            .background(Palette.surfaceHi)
            .clipShape(shape)
            .overlay {
                shape.inset(by: -(MarqueeTVMetrics.ringWidth / 2 + 4))
                    .stroke(MarqueeTVFocus.fill, lineWidth: MarqueeTVMetrics.ringWidth)
                    .shadow(color: .black.opacity(0.45), radius: 3)
                    .opacity(focused ? 1 : 0)
            }
            .scaleEffect(reduceMotion ? 1 : (focused ? MarqueeTVMetrics.focusScale : 1))
            .shadow(color: .black.opacity(focused ? 0.6 : 0), radius: 24, y: 12)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: focused)
    }
}

/// Buttons and tabs: white fill with dark ink, scale and shadow, in both
/// appearances. Amber is never a focus cue. `selected` is the resting
/// current-tab treatment.
struct MarqueeTVPillButtonStyle: ButtonStyle {
    var selected = false
    var height: CGFloat = 66
    var horizontalPadding: CGFloat = 34
    var cornerRadius: CGFloat? = nil
    var restingFill = false
    /// The current tab's label at rest. Encore writes it in the accent.
    var selectedInk: Color = Palette.onBg

    func makeBody(configuration: Configuration) -> Body {
        Body(configuration: configuration, style: self)
    }

    struct Body: View {
        let configuration: ButtonStyle.Configuration
        let style: MarqueeTVPillButtonStyle
        @Environment(\.isFocused) private var isFocused
        @Environment(\.isEnabled) private var isEnabled
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            let shape = RoundedRectangle(cornerRadius: style.cornerRadius ?? style.height / 2, style: .continuous)
            configuration.label
                .font(.system(size: MarqueeTVMetrics.body, weight: style.selected || isFocused ? .semibold : .medium))
                .foregroundStyle(isFocused ? MarqueeTVFocus.ink : (style.selected ? style.selectedInk : (style.restingFill ? Palette.onBg : Palette.muted)))
                .padding(.horizontal, style.horizontalPadding)
                .frame(minHeight: style.height)
                .background {
                    if isFocused { shape.fill(MarqueeTVFocus.fill) }
                    else if style.selected { shape.fill(Palette.surfaceHi) }
                    else if style.restingFill { shape.fill(Palette.onBg.opacity(0.12)) }
                }
                .contentShape(shape)
                // One picture, or the label casts its own shadow on the fill.
                .compositingGroup()
                .scaleEffect(reduceMotion ? 1 : (isFocused ? 1.05 : (configuration.isPressed ? 0.98 : 1)))
                .shadow(color: .black.opacity(isFocused ? 0.5 : 0), radius: 20, y: 10)
                .opacity(isEnabled ? 1 : 0.45)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

// MARK: - Shell: the top tab pill (contract §4)

/*
 Focus map — Marquee tvOS shell (top bar)
 ┌ wordmark ─────── [ Home | Libraries | Live TV | Recordings | Channels | Search ] ───── (⚙) ┐
 • The bar is one focus section above the content; Up from the first row lands on
   the tab nearest above it, Down from any tab lands on the content below.
 • Left / Right walk the tabs; Right from the last tab reaches Settings, Left from
   Settings returns to the pill. Selecting a tab switches destination; nothing is
   selected by moving focus alone.
 • The bar is only shown on a destination's root screen. A pushed screen (item
   detail, a library) gets the full height; Back pops it and the bar returns.
 • Default focus belongs to the content (Home: first Continue Watching card).
 */
struct MarqueeTVTopBar: View {
    let tabs: [HomeTab]
    let selected: HomeTab
    let attention: Int
    let select: (HomeTab) -> Void
    /// Back: a page's root hands focus here (`tvRootPageExit`), and from here
    /// Back opens Home. Only Home lets it leave the app.
    var focusRequest = 0
    var goHome: () -> Void = {}
    @Environment(\.encoreLayout) private var encore
    @FocusState private var focused: HomeTab?

    private var selectedInk: Color { encore ? Palette.tint : Palette.onBg }
    /// Encore keeps Recordings inside Live TV, so its count rides there.
    private var attentionTab: HomeTab { tabs.contains(.recordings) ? .recordings : .liveTv }

    @ViewBuilder var body: some View {
        // Up from the content lands on the tab the viewer is on (ATV-09).
        // Marquee still takes the tab nearest above.
        if encore { exits.defaultFocus($focused, selected, priority: .userInitiated) } else { exits }
    }

    private var exits: some View {
        bar.onChange(of: focusRequest) { _, _ in focused = selected }
            .tvPageExit(selected == .home ? nil : { goHome(); focused = .home })
    }

    private var bar: some View {
        ZStack {
            HStack(spacing: 12) {
                Circle().fill(Palette.accentFill).frame(width: 14, height: 14)
                Text("cinema")
                    .font(.system(size: MarqueeTVMetrics.body, weight: .bold))
                    .foregroundStyle(Palette.onBg)
                Spacer()
                Button { select(.settings) } label: {
                    Image(systemName: "gearshape")
                        .font(.system(size: 30, weight: .medium))
                        .frame(width: 66, height: 66)
                }
                .buttonStyle(MarqueeTVPillButtonStyle(selected: selected == .settings, height: 66, horizontalPadding: 0, restingFill: true, selectedInk: selectedInk))
                .focused($focused, equals: .settings)
                .accessibilityLabel(HomeTab.settings.title)
                .accessibilityIdentifier("viewer-tab-" + HomeTab.settings.title)
                .accessibilityAddTraits(selected == .settings ? .isSelected : [])
            }
            HStack(spacing: 4) {
                ForEach(tabs.filter { $0 != .settings }, id: \.self) { tab in
                    Button { select(tab) } label: {
                        HStack(spacing: 12) {
                            if tab == .search { Image(systemName: "magnifyingglass") }
                            Text(tab.title).lineLimit(1).fixedSize()
                            if tab == attentionTab && attention > 0 {
                                Text(String(attention))
                                    .font(.system(size: MarqueeTVMetrics.secondary, weight: .bold))
                                    .padding(.horizontal, 8)
                                    .foregroundStyle(Palette.onAccent)
                                    .background(Palette.accentFill, in: Capsule())
                            }
                        }
                    }
                    .buttonStyle(MarqueeTVPillButtonStyle(selected: selected == tab, height: 66, horizontalPadding: 30, selectedInk: selectedInk))
                    .focused($focused, equals: tab)
                    .accessibilityLabel(tab == attentionTab && attention > 0 ? "\(tab.title), \(attention) \(tab == .recordings ? "" : "recordings ")need attention" : tab.title)
                    .accessibilityIdentifier("viewer-tab-" + tab.title)
                    .accessibilityAddTraits(selected == tab ? .isSelected : [])
                }
            }
            .padding(8)
            .background(Palette.surface.opacity(encore ? 0.92 : 1), in: Capsule())
            .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
            .marqueeProbe("pill")
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // Rows scroll to the screen edge beneath the bar; it keeps its own
        // background so they never run under the wordmark or the pill.
        // Encore's Home puts its artwork there instead, and keeps its rows below.
        .background((encore && selected == .home ? Color.clear : Palette.bg).ignoresSafeArea(edges: [.top, .horizontal]))
        .focusSection()
        // Contain, or this name replaces every tab's own.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("marquee-top-bar")
    }
}

// MARK: - Home rows (Main.html)

struct MarqueeTVLandscapeCard: View {
    @Environment(\.encoreLayout) private var encore
    let item: Item
    var width: CGFloat = MarqueeTVMetrics.landscapeWidth

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            MarqueeTVArtwork(width: width, height: width * 9 / 16, radius: 12) {
                ZStack(alignment: .bottom) {
                    AuthImage(path: item.backdrop ?? item.poster, targetSize: CGSize(width: width, height: width * 9 / 16))
                        .frame(width: width, height: width * 9 / 16)
                        .clipped()
                    let fraction = progressFraction(item.watch, runtimeMs: item.runtimeMs)
                    if fraction > 0, fraction < 0.98 {
                        ZStack(alignment: .leading) {
                            Rectangle().fill(Color.white.opacity(0.25))
                            Rectangle().fill(Palette.accentFill).frame(width: width * fraction)
                        }
                        .frame(height: 6)
                        .accessibilityHidden(true)
                    }
                }
                .encoreSharedMark(item)
            }
            MarqueeTVCardCopy(title: landscapeTitle, detail: landscapeDetail, width: width)
        }
        .frame(width: width, alignment: .leading)
    }

    private var landscapeTitle: String { item.showTitle.flatMap { $0.isEmpty ? nil : $0 } ?? item.title }
    private var landscapeDetail: String {
        if encore {
            return [EncoreTitleFacts.caption(item), EncoreTitleFacts.timeLeft(item) ?? ""]
                .filter { !$0.isEmpty }.joined(separator: " · ")
        }
        return [continueWatchingDetail(item), continueWatchingTimeRemaining(item) ?? ""]
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
            .joined(separator: " · ")
    }
}

struct MarqueeTVPosterCard: View {
    @Environment(\.encoreLayout) private var encore
    let item: Item
    var width: CGFloat = MarqueeTVMetrics.posterWidth

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            MarqueeTVArtwork(width: width, height: width * 1.5, radius: 8) {
                AuthImage(path: item.poster ?? item.backdrop, placeholderTitle: item.title,
                          targetSize: CGSize(width: width, height: width * 1.5))
                    .frame(width: width, height: width * 1.5)
                    .clipped()
                    .opacity(item.isOffloaded ? 0.5 : 1)
                    .encorePosterMarks(item)
                    .encoreProgressLine(item)
                    .encoreSharedMark(item)
            }
            MarqueeTVCardCopy(title: item.title, detail: encore ? EncoreTitleFacts.caption(item) : cardShelfMetadata(item), width: width, titleSize: MarqueeTVMetrics.secondary)
        }
        .frame(width: width, alignment: .leading)
    }
}

struct MarqueeTVCardCopy: View {
    let title: String
    let detail: String
    let width: CGFloat
    var titleSize: CGFloat = MarqueeTVMetrics.body
    @Environment(\.marqueeCardFocused) private var focused
    @Environment(\.marqueeProbeName) private var probeName

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(.system(size: titleSize, weight: focused ? .semibold : .medium))
                .foregroundStyle(Palette.onBg)
                .lineLimit(1)
            // Always one quiet line so a row keeps one height.
            Text(detail.isEmpty ? " " : detail)
                .font(.system(size: MarqueeTVMetrics.secondary))
                .foregroundStyle(Palette.muted)
                .lineLimit(1)
                .accessibilityHidden(detail.isEmpty)
        }
        .frame(width: width, alignment: .leading)
        .marqueeProbe(probeName)
    }
}

/// Identity of a focusable card on Marquee Home: shelf key plus item id.
struct MarqueeCardFocus: Hashable {
    let shelf: String
    let item: Int
}

/// One Marquee shelf. SwiftUI already applies the tvOS safe area, so the
/// title and first card sit on it with no extra inset; the row draws past it
/// to the screen edge (design reference §3).
struct MarqueeTVShelf: View {
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    let title: String
    let shelf: String
    let items: [Item]
    var landscape = false
    let focus: FocusState<MarqueeCardFocus?>.Binding
    /// The card focus re-enters this row on, so a row restores its last card.
    let remembered: Int?
    /// A library's row ends in a card that opens the library.
    var seeAll: HomeShelf? = nil

    var body: some View {
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: 24) {
                Text(title)
                    .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                    .foregroundStyle(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                    .marqueeProbe("title:" + shelf)
                ScrollViewReader { proxy in
                    ScrollView(.horizontal, showsIndicators: false) {
                        LazyHStack(alignment: .top, spacing: MarqueeTVMetrics.cardSpacing) {
                            ForEach(items) { item in
                                NavigationLink(value: item.route) {
                                    if landscape { MarqueeTVLandscapeCard(item: item) }
                                    else { MarqueeTVPosterCard(item: item) }
                                }
                                .buttonStyle(MarqueeTVCardButtonStyle())
                                .focusEffectDisabled()
                                .titleQuickActions(item)
                                .focused(focus, equals: MarqueeCardFocus(shelf: shelf, item: item.id))
                                .environment(\.marqueeProbeName, item.id == items.first?.id ? "copy:" + shelf : nil)
                                .id(item.id)
                                .remoteControl(shelf + ":item:\(item.id)", label: item.title) {
                                    remoteNavigation.navigate(to: item.route)
                                }
                            }
                            if let seeAll {
                                NavigationLink(value: seeAll.route) { MarqueeTVSeeAllCard(total: seeAll.total) }
                                    .buttonStyle(MarqueeTVCardButtonStyle())
                                    .focusEffectDisabled()
                                    .focused(focus, equals: MarqueeCardFocus(shelf: shelf, item: MarqueeTVSeeAllCard.focusID))
                                    .id(MarqueeTVSeeAllCard.focusID)
                                    .accessibilityIdentifier("library-open-" + seeAll.seeAllKey)
                                    .remoteControl(seeAll.seeAllKey, label: seeAll.title) {
                                        remoteNavigation.navigate(to: seeAll.route)
                                    }
                            }
                        }
                        // Room for the focus ring, scale and shadow.
                        .padding(.vertical, 24)
                    }
                    .scrollClipDisabled()
                    .onChange(of: remoteNavigation.focusRequestRevision) { _, _ in
                        guard let key = remoteNavigation.requestedFocus,
                              let id = MediaRow.realizedItemID(key: key, shelf: shelf) else { return }
                        proxy.scrollTo(id, anchor: .leading)
                    }
                }
                .padding(.top, -24)
                .padding(.bottom, -24)
            }
            .focusSection()
            // Outside the section: a default inside it is not asked for when
            // focus enters from another row.
            .defaultFocus(focus, MarqueeCardFocus(shelf: shelf, item: remembered ?? items[0].id), priority: .userInitiated)
        }
    }
}

/// The last card of a row that has more behind it.
struct MarqueeTVSeeAllCard: View {
    /// Its place in a row's focus, which no title's id takes.
    static let focusID = -1
    let total: Int?

    var body: some View {
        let width = MarqueeTVMetrics.posterWidth
        VStack(alignment: .leading, spacing: 16) {
            MarqueeTVArtwork(width: width, height: width * 1.5, radius: 8) {
                Image(systemName: "chevron.right").font(.system(size: 48, weight: .semibold)).foregroundStyle(Palette.muted)
                    .frame(width: width, height: width * 1.5)
            }
            MarqueeTVCardCopy(title: "See all", detail: total.map { "\($0) titles" } ?? "", width: width,
                              titleSize: MarqueeTVMetrics.secondary)
        }
        .frame(width: width, alignment: .leading)
    }
}

/// The Shortcuts row on Marquee and Encore television.
struct MarqueeTVShortcutsShelf: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    static let shelf = "shelf:shortcuts"
    let tiles: [HomeTile]
    let focus: FocusState<MarqueeCardFocus?>.Binding
    let remembered: Int?

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            Text("Shortcuts")
                .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                .foregroundStyle(Palette.onBg)
                .accessibilityAddTraits(.isHeader)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: MarqueeTVMetrics.cardSpacing) {
                    ForEach(Array(tiles.enumerated()), id: \.element.id) { index, tile in
                        let open = { openHomeTile(tile, navigation: navigation, encore: false, compact: false) }
                        let width = MarqueeTVMetrics.landscapeWidth
                        Button(action: open) {
                            MarqueeTVArtwork(width: width, height: HomeTileCard.height(width: width), radius: 12) {
                                HomeTileCard(tile: tile, width: width)
                            }
                        }
                            .buttonStyle(MarqueeTVCardButtonStyle())
                            .focusEffectDisabled()
                            .focused(focus, equals: MarqueeCardFocus(shelf: Self.shelf, item: index))
                            .id(index)
                            .accessibilityIdentifier("home-shortcut-" + tile.key)
                            .remoteControl("shortcut:" + tile.key, label: tile.title, activate: open)
                    }
                }
                .padding(.vertical, 24)
            }
            .scrollClipDisabled()
            .padding(.vertical, -24)
        }
        .focusSection()
        .defaultFocus(focus, MarqueeCardFocus(shelf: Self.shelf, item: min(remembered ?? 0, max(0, tiles.count - 1))),
                      priority: .userInitiated)
    }
}

// MARK: - Item detail (tv-detail.html)

/*
 Focus map — Marquee tvOS item detail
   Show / Season                                               ← breadcrumb links, on a season or episode (focus section)
   [ Play/Resume ]* [ Start over ] [ Watchlist ] [ More ]     ← actions row (focus section)
   [ Audio · Subtitles · Version  › ]                          ← selection line (one control, when there is a choice)
   cost notice for the chosen tracks, then the synopsis        ← read-only, first viewport
   Episodes / Other editions row                               ← Down from the selection line (or the actions)
   [ Info: media facts, file, ratings ]                        ← one focusable reading block (focus section)
   [ Picture prepare / view job ] [ Tags… ]                    ← present only when the item has them
   A title with no playable file (a show, a season) has no media facts: Info
   then holds only its ratings, and Tags… follows as usual.
 • * Default focus: Play / Resume (the movie or the next episode). Claimed once on
   first arrival; returning from the player keeps the viewer's place.
 • Down from any action lands on the selection line; Down again on the first
   episode (the row scrolls fully into view); Down again on the Info block, which
   scrolls fully into view; Up reverses each step. Nothing below the fold is
   unreachable: every region under it has a focusable element.
 • Up from the actions lands on the breadcrumb when there is one, then the top
   bar. Select on a link opens that show or season. The links join the
   focus order only once focus has landed, so arrival is always on Play.
 • Left / Right walk the actions; each row is its own focus section so a move
   never jumps diagonally across rows.
 • Select on the selection line opens the existing pre-play picker; Back closes
   the picker first, then pops the page. The Info block has no action, so Back
   from it (or from anywhere on the page) pops the page.
 • Title, metadata, quality pills, actions, selection line, the cost notice for
   the chosen tracks and the synopsis fit in the first viewport; the header is
   sized to the screen and the synopsis is limited to three lines. Only the
   detailed facts (codecs, file, ratings) live in Info below the fold.
 • The backdrop is full-bleed: it ignores the safe area and sits behind the
   content; only the content keeps to the safe area.
 */
struct MarqueeTVDetailLayout<Background: View, Actions: View, Selection: View, Notice: View, Rows: View, Info: View>: View {
    /// The show and season above this item, as links. Drawn in place of `eyebrow`.
    var ancestors: [Item] = []
    /// False until the page has placed its first focus. The links are the first
    /// focusable thing on the page, so they would take focus while Play loads.
    var ancestorsTakeFocus = true
    let eyebrow: String?
    let title: String
    /// The title's artwork logo, shown in place of `title` once it is ready.
    var logo: String? = nil
    let metadata: String
    let pills: [String]
    let synopsis: String?
    let progress: MarqueeProgress?
    /// Space above the title inside the safe area. The backdrop also covers it.
    var topPadding: CGFloat = 30
    @ViewBuilder let background: Background
    @ViewBuilder let actions: Actions
    @ViewBuilder let selection: Selection
    /// Read before pressing Play: errors and the cost of the chosen tracks.
    @ViewBuilder let notice: Notice
    @ViewBuilder let rows: Rows
    @ViewBuilder let info: Info
    @Environment(\.pageMargin) private var pageMargin

    var body: some View {
        VStack(alignment: .leading, spacing: MarqueeTVMetrics.rowSpacing) {
            header
                .padding(.top, topPadding)
                .frame(maxWidth: .infinity, alignment: .leading)
                // Full-bleed: grow the backdrop past the padded content to the
                // screen edges (SwiftUI has already inset this page by the
                // tvOS safe area, so the backdrop must reach back out of it).
                .background(alignment: .topLeading) {
                    background
                        .marqueeProbe("detail:backdrop")
                        .padding(.top, -MarqueeTVMetrics.safeArea.top)
                        .padding(.leading, -MarqueeTVMetrics.safeArea.leading)
                        .padding(.trailing, -MarqueeTVMetrics.safeArea.trailing)
                }
            // The shared rows inset themselves by the page margin; this page
            // already sits inside the safe area, so take that back to keep one
            // left edge.
            Group { rows }
                .padding(.horizontal, -pageMargin)
            info
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 0) {
            if !ancestors.isEmpty {
                DetailBreadcrumb(ancestors: ancestors)
                    .disabled(!ancestorsTakeFocus)
                    // The first link's text, not its focus pill, meets the title's edge.
                    .padding(.leading, -DetailBreadcrumbMetrics.horizontalPadding)
                    .padding(.bottom, 8)
                    .focusSection()
                    .marqueeProbe("detail:breadcrumb")
            } else if let eyebrow, !eyebrow.isEmpty {
                Text(eyebrow)
                    .font(.system(size: MarqueeTVMetrics.secondary, weight: .semibold))
                    .foregroundStyle(Palette.muted)
                    .lineLimit(1)
                    .padding(.bottom, 8)
            }
            DetailTitle(title: title, logo: logo, size: TitleLogoSize.television) {
                Text(title)
                    .font(.system(size: MarqueeTVMetrics.title, weight: .bold))
                    .foregroundStyle(Palette.onBg)
                    .lineLimit(2)
                    .minimumScaleFactor(0.75)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !metadata.isEmpty {
                Text(metadata)
                    .font(.system(size: MarqueeTVMetrics.body))
                    .foregroundStyle(Palette.muted)
                    .lineLimit(1)
                    .padding(.top, 16)
            }
            if !pills.isEmpty {
                MarqueePillRow(pills: pills).padding(.top, 20)
            }
            if let progress {
                HStack(spacing: 16) {
                    ZStack(alignment: .leading) {
                        Capsule().fill(Palette.onBg.opacity(0.22))
                        Capsule().fill(Palette.accentFill).frame(width: 360 * progress.fraction)
                    }
                    .frame(width: 360, height: 6)
                    Text(progress.label)
                        .font(.system(size: MarqueeTVMetrics.secondary))
                        .foregroundStyle(Palette.muted)
                }
                .padding(.top, 24)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(progress.label)
            }
            // Top, not centre: a series' Play carries a caption under it, and the
            // buttons themselves must still line up.
            HStack(alignment: .top, spacing: 20) { actions }
                .padding(.top, 28)
                .focusSection()
            HStack { selection; Spacer(minLength: 0) }
                .padding(.top, 20)
                .focusSection()
                .marqueeProbe("detail:selection")
            VStack(alignment: .leading, spacing: 8) { notice }
                .padding(.top, 12)
                .marqueeProbe("detail:notice")
            if let synopsis, !synopsis.isEmpty {
                Text(synopsis)
                    .font(.system(size: MarqueeTVMetrics.body))
                    .foregroundStyle(Palette.onBg.opacity(0.9))
                    .lineSpacing(6)
                    .lineLimit(3)
                    .frame(maxWidth: 940, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 12)
            }
        }
        .frame(maxWidth: 1320, alignment: .leading)
    }
}

struct MarqueeProgress: Equatable {
    let fraction: Double
    let label: String
}

/// The right-hand artwork with the two scrims from the rendering, so text on
/// the left always sits on `bg`.
struct MarqueeTVDetailBackdrop: View {
    let path: String?
    var body: some View {
        GeometryReader { geometry in
            ZStack {
                AuthImage(path: path, contentMode: .fill)
                    .frame(width: geometry.size.width * 0.7, height: geometry.size.height)
                    .clipped()
                    .frame(maxWidth: .infinity, alignment: .trailing)
                LinearGradient(stops: [
                    .init(color: Palette.bg, location: 0),
                    .init(color: Palette.bg, location: 0.3),
                    .init(color: Palette.bg.opacity(0.88), location: 0.45),
                    .init(color: Palette.bg.opacity(0), location: 0.9)
                ], startPoint: .leading, endPoint: .trailing)
                LinearGradient(colors: [Palette.bg.opacity(0), Palette.bg], startPoint: .center, endPoint: .bottom)
            }
        }
        .accessibilityHidden(true)
        .allowsHitTesting(false)
    }
}

struct MarqueeTVSelectionLine: View {
    let parts: [MarqueeSelectionPart]
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 28) {
                ForEach(parts, id: \.self) { part in
                    (Text(part.label + " ").foregroundStyle(Palette.muted) + Text(part.value))
                        .lineLimit(1)
                }
                Image(systemName: "chevron.right").font(.system(size: MarqueeTVMetrics.secondary, weight: .semibold))
            }
            .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium))
        }
        .buttonStyle(MarqueeTVSelectionLineStyle())
        .accessibilityLabel(parts.map { "\($0.label) \($0.value)" }.joined(separator: ", "))
        .accessibilityHint("Opens the audio, subtitle and version choices")
        .accessibilityIdentifier("detail:selection")
    }
}

private struct MarqueeTVSelectionLineStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration) }
    struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        var body: some View {
            let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
            configuration.label
                .foregroundStyle(isFocused ? MarqueeTVFocus.ink : Palette.onBg)
                .padding(.horizontal, 20)
                .frame(minHeight: 56)
                .background(isFocused ? MarqueeTVFocus.fill : Palette.surface, in: shape)
                .overlay { shape.stroke(Palette.outline, lineWidth: isFocused ? 0 : 1) }
                .scaleEffect(reduceMotion ? 1 : (isFocused ? 1.04 : 1))
                .shadow(color: .black.opacity(isFocused ? 0.5 : 0), radius: 18, y: 8)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

/// Info: the detailed media facts below the first screen. A tvOS scroll view
/// only moves with focus, so the read-only facts are one focusable reading
/// block (no action; Select does nothing and Back pops the page) that scrolls
/// fully into view, followed by the section's own controls when it has any.
struct MarqueeTVInfoSection<Facts: View, Controls: View>: View {
    @ViewBuilder let facts: Facts
    @ViewBuilder let controls: Controls

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            Button {} label: {
                VStack(alignment: .leading, spacing: 20) {
                    Text("Info")
                        .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                        .foregroundStyle(Palette.onBg)
                        .accessibilityAddTraits(.isHeader)
                    facts
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(MarqueeTVReadingBlockStyle())
            .accessibilityRemoveTraits(.isButton)
            .accessibilityIdentifier("detail:info")
            .marqueeProbe("detail:info")
            controls
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .focusSection()
    }
}

/// A focusable read-only region: white ring, raised fill and shadow on focus.
struct MarqueeTVReadingBlockStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration) }
    struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        var body: some View {
            let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
            configuration.label
                .padding(24)
                .background(isFocused ? Palette.surfaceHi : Color.clear, in: shape)
                .overlay {
                    shape.stroke(MarqueeTVFocus.fill, lineWidth: MarqueeTVMetrics.ringWidth)
                        .shadow(color: .black.opacity(0.45), radius: 3)
                        .opacity(isFocused ? 1 : 0)
                }
                .compositingGroup()
                .shadow(color: .black.opacity(isFocused ? 0.4 : 0), radius: 18, y: 8)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

#endif
