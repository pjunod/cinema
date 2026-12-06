import SwiftUI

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
    static let ringWidth: CGFloat = 4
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
    var onScrim = false
    var fontSize: CGFloat = MarqueeTVMetrics.secondary

    var body: some View {
        HStack(spacing: 12) {
            ForEach(pills, id: \.self) { pill in
                Text(pill)
                    .font(.system(size: fontSize, weight: .semibold))
                    .lineLimit(1)
                    .fixedSize()
                    .padding(.horizontal, 14).padding(.vertical, 6)
                    .foregroundStyle(onScrim ? Color.white : Palette.onBg)
                    .overlay {
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .stroke((onScrim ? Color.white : Palette.onBg).opacity(0.5), lineWidth: 2)
                    }
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(pills.joined(separator: ", "))
    }
}

/// Direct Play (`ok`) · Direct Stream (`info`) · Transcode (`warn`, with its
/// reason), read from the label the player already computes.
struct MarqueePlaybackMethod: Equatable {
    enum Kind: Equatable { case directPlay, directStream, transcode, offline }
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
        }
    }

    var symbol: String {
        switch kind {
        case .directPlay: return "checkmark.circle.fill"
        case .directStream: return "arrow.triangle.2.circlepath"
        case .offline: return "arrow.down.circle.fill"
        case .transcode: return "exclamationmark.triangle.fill"
        }
    }

    var role: StatusPalette.Role {
        switch kind {
        case .directPlay, .offline: return .ok
        case .directStream: return .info
        case .transcode: return .warn
        }
    }
}

struct MarqueePlaybackMethodBadge: View {
    let method: MarqueePlaybackMethod
    var fontSize: CGFloat = MarqueeTVMetrics.secondary

    var body: some View {
        let tint = StatusPalette.onScrim(method.role)
        Label(method.label, systemImage: method.symbol)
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

#if os(tvOS)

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
                    .stroke(Palette.onBg, lineWidth: MarqueeTVMetrics.ringWidth)
                    .opacity(focused ? 1 : 0)
            }
            .scaleEffect(reduceMotion ? 1 : (focused ? MarqueeTVMetrics.focusScale : 1))
            .shadow(color: .black.opacity(focused ? 0.6 : 0), radius: 24, y: 12)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: focused)
    }
}

/// Buttons and tabs: white (onBg) fill with bg ink, scale and shadow. Amber is
/// never a focus cue. `selected` is the resting current-tab treatment.
struct MarqueeTVPillButtonStyle: ButtonStyle {
    var selected = false
    var height: CGFloat = 66
    var horizontalPadding: CGFloat = 34
    var cornerRadius: CGFloat? = nil
    var restingFill = false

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
                .foregroundStyle(isFocused ? Palette.bg : (style.selected ? Palette.onBg : (style.restingFill ? Palette.onBg : Palette.muted)))
                .padding(.horizontal, style.horizontalPadding)
                .frame(minHeight: style.height)
                .background {
                    if isFocused { shape.fill(Palette.onBg) }
                    else if style.selected { shape.fill(Palette.surfaceHi) }
                    else if style.restingFill { shape.fill(Palette.onBg.opacity(0.12)) }
                }
                .contentShape(shape)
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

    var body: some View {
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
                .buttonStyle(MarqueeTVPillButtonStyle(selected: selected == .settings, height: 66, horizontalPadding: 0, restingFill: true))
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
                            if tab == .recordings && attention > 0 {
                                Text(String(attention))
                                    .font(.system(size: MarqueeTVMetrics.secondary, weight: .bold))
                                    .padding(.horizontal, 8)
                                    .foregroundStyle(Palette.onAccent)
                                    .background(Palette.accentFill, in: Capsule())
                            }
                        }
                    }
                    .buttonStyle(MarqueeTVPillButtonStyle(selected: selected == tab, height: 66, horizontalPadding: 30))
                    .accessibilityLabel(tab == .recordings && attention > 0 ? "Recordings, \(attention) need attention" : tab.title)
                    .accessibilityIdentifier("viewer-tab-" + tab.title)
                    .accessibilityAddTraits(selected == tab ? .isSelected : [])
                }
            }
            .padding(8)
            .background(Palette.surface, in: Capsule())
            .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // Rows scroll to the screen edge beneath the bar; it keeps its own
        // background so they never run under the wordmark or the pill.
        .background(Palette.bg.ignoresSafeArea(edges: [.top, .horizontal]))
        .focusSection()
        .accessibilityIdentifier("marquee-top-bar")
    }
}

// MARK: - Home rows (Main.html)

struct MarqueeTVLandscapeCard: View {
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
            }
            MarqueeTVCardCopy(title: landscapeTitle, detail: landscapeDetail, width: width)
        }
        .frame(width: width, alignment: .leading)
    }

    private var landscapeTitle: String { item.showTitle.flatMap { $0.isEmpty ? nil : $0 } ?? item.title }
    private var landscapeDetail: String {
        [continueWatchingDetail(item), continueWatchingTimeRemaining(item) ?? ""]
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
            .joined(separator: " · ")
    }
}

struct MarqueeTVPosterCard: View {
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
            }
            MarqueeTVCardCopy(title: item.title, detail: cardShelfMetadata(item), width: width, titleSize: MarqueeTVMetrics.secondary)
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

    var body: some View {
        if !items.isEmpty {
            VStack(alignment: .leading, spacing: 24) {
                Text(title)
                    .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                    .foregroundStyle(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                ScrollViewReader { proxy in
                    ScrollView(.horizontal, showsIndicators: false) {
                        LazyHStack(alignment: .top, spacing: MarqueeTVMetrics.cardSpacing) {
                            ForEach(items) { item in
                                NavigationLink(value: Route.item(item.id)) {
                                    if landscape { MarqueeTVLandscapeCard(item: item) }
                                    else { MarqueeTVPosterCard(item: item) }
                                }
                                .buttonStyle(MarqueeTVCardButtonStyle())
                                .focusEffectDisabled()
                                .focused(focus, equals: MarqueeCardFocus(shelf: shelf, item: item.id))
                                .id(item.id)
                                .remoteControl(shelf + ":item:\(item.id)", label: item.title) {
                                    remoteNavigation.navigate(to: .item(item.id))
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
            .defaultFocus(focus, MarqueeCardFocus(shelf: shelf, item: remembered ?? items[0].id), priority: .userInitiated)
            .focusSection()
        }
    }
}

// MARK: - Item detail (tv-detail.html)

/*
 Focus map — Marquee tvOS item detail
   [ Play/Resume ]* [ Start over ] [ Audio/Subtitles… ] [ Watchlist ] [ More ]   ← actions row (focus section)
   [ Audio · Subtitles · Version  ›  ]                                              ← selection line (one control)
   Episodes / Other editions row                                                     ← Down from the selection line
   Info section (read-only facts; Picture prepare / view-job controls when present)  ← Down from episodes
 • * Default focus: Play / Resume (the movie or the next episode). Claimed once on
   first arrival; returning from the player keeps the viewer's place.
 • Down from any action lands on the selection line; Down again on the first
   episode (the row scrolls fully into view); Up reverses each step.
 • Left / Right walk the actions; each row is its own focus section so a move
   never jumps diagonally across rows.
 • Select on the selection line opens the existing pre-play picker; Back closes
   the picker first, then pops the page.
 • Title, metadata, pills, actions, selection line and synopsis fit in the
   first viewport: the header is sized to the screen and the synopsis is
   limited to three lines; technical detail lives in Info, below the fold.
 */
struct MarqueeTVDetailLayout<Background: View, Actions: View, Selection: View, Rows: View, Info: View>: View {
    let eyebrow: String?
    let title: String
    let metadata: String
    let pills: [String]
    let synopsis: String?
    let progress: MarqueeProgress?
    let notice: String?
    @ViewBuilder let background: Background
    @ViewBuilder let actions: Actions
    @ViewBuilder let selection: Selection
    @ViewBuilder let rows: Rows
    @ViewBuilder let info: Info

    var body: some View {
        VStack(alignment: .leading, spacing: MarqueeTVMetrics.rowSpacing) {
            ZStack(alignment: .topLeading) {
                background
                VStack(alignment: .leading, spacing: 0) {
                    if let eyebrow, !eyebrow.isEmpty {
                        Text(eyebrow)
                            .font(.system(size: MarqueeTVMetrics.secondary, weight: .semibold))
                            .foregroundStyle(Palette.muted)
                            .lineLimit(1)
                            .padding(.bottom, 8)
                    }
                    Text(title)
                        .font(.system(size: MarqueeTVMetrics.title, weight: .bold))
                        .foregroundStyle(Palette.onBg)
                        .lineLimit(2)
                        .minimumScaleFactor(0.75)
                        .fixedSize(horizontal: false, vertical: true)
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
                    HStack(spacing: 20) { actions }
                        .padding(.top, 28)
                        .focusSection()
                    HStack { selection; Spacer(minLength: 0) }
                        .padding(.top, 20)
                        .focusSection()
                    if let notice, !notice.isEmpty {
                        Text(notice)
                            .font(.system(size: MarqueeTVMetrics.secondary))
                            .foregroundStyle(Palette.muted)
                            .padding(.top, 12)
                    }
                    if let synopsis, !synopsis.isEmpty {
                        Text(synopsis)
                            .font(.system(size: MarqueeTVMetrics.body))
                            .foregroundStyle(Palette.onBg.opacity(0.9))
                            .lineSpacing(6)
                            .lineLimit(3)
                            .frame(maxWidth: 940, alignment: .leading)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.top, 24)
                    }
                }
                .frame(maxWidth: 1320, alignment: .leading)
            }
            rows
            info
        }
        .frame(maxWidth: .infinity, alignment: .leading)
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

/// The one selection line: current audio, subtitles and version on one control.
struct MarqueeSelectionPart: Hashable {
    let label: String
    let value: String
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
                .foregroundStyle(isFocused ? Palette.bg : Palette.onBg)
                .padding(.horizontal, 20)
                .frame(minHeight: 56)
                .background(isFocused ? Palette.onBg : Palette.surface, in: shape)
                .overlay { shape.stroke(Palette.outline, lineWidth: isFocused ? 0 : 1) }
                .scaleEffect(reduceMotion ? 1 : (isFocused ? 1.04 : 1))
                .shadow(color: .black.opacity(isFocused ? 0.5 : 0), radius: 18, y: 8)
                .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

/// Info: technical media facts below the first screen, as labelled rows.
struct MarqueeTVInfoSection<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            Text("Info")
                .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                .foregroundStyle(Palette.onBg)
                .accessibilityAddTraits(.isHeader)
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .focusSection()
    }
}

#endif
