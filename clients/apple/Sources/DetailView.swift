import SwiftUI
#if os(tvOS)
import UIKit
#endif

struct ItemMetadataBadge: Equatable, Identifiable {
    enum Kind: String, Equatable {
        case series
        case episode
        case author
        case year
        case runtime
        case resolution
        case video
        case dynamicRange
        case audio
        case container
    }

    let kind: Kind
    let symbol: String
    let mark: String?
    let accessibilityLabel: String

    var id: String { kind.rawValue }
}

struct ItemMetadataBadgeRow: View {
    let badges: [ItemMetadataBadge]

    var body: some View {
        #if os(tvOS)
        badgeContent
        #else
        let media = badges.filter { [.resolution, .video, .dynamicRange, .container].contains($0.kind) }
        let plain = badges.filter { ![.resolution, .video, .dynamicRange, .container].contains($0.kind) }
        VStack(alignment: .leading, spacing: 8) {
            ViewThatFits(in: .horizontal) {
                badgeLine(media)
                VStack(alignment: .leading, spacing: 6) {
                    badgeLine(Array(media.prefix(2)))
                    badgeLine(Array(media.dropFirst(2)))
                }
            }
            Text(plain.map(Self.compactLabel).joined(separator: " · "))
                .font(.caption).foregroundStyle(Palette.muted)
        }
        #endif
    }

    #if os(tvOS)
    private var badgeContent: some View {
        HStack(spacing: 9) {
            ForEach(badges) { badge in
                HStack(spacing: 6) {
                    Image(systemName: badge.symbol)
                    if let mark = badge.mark {
                        Text(mark)
                            .fontWeight(.semibold)
                    }
                }
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(Palette.surfaceHi.opacity(0.84), in: Capsule())
                .overlay {
                    Capsule().stroke(Palette.outline.opacity(0.72), lineWidth: 0.5)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(badge.accessibilityLabel)
            }
        }
        .font(.system(size: 19, weight: .medium, design: .rounded))
        .foregroundColor(Palette.onBg.opacity(0.86))
    }
    #endif

    private func badgeLine(_ values: [ItemMetadataBadge]) -> some View {
        HStack(spacing: 6) {
            ForEach(values) { badge in
                Text(Self.compactLabel(for: badge))
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(tint(badge))
                    .padding(.horizontal, 8).padding(.vertical, 4)
                    .background(Palette.isMarquee ? Palette.surfaceHi : tint(badge).opacity(0.14), in: Capsule())
                    .overlay(Capsule().stroke(tint(badge).opacity(0.45), lineWidth: 0.75))
                    .accessibilityLabel(badge.accessibilityLabel)
            }
        }
    }

    private func tint(_ badge: ItemMetadataBadge) -> Color {
        // Contract §5: a quality pill is outlined in the text colour. The
        // fixed pale tints below cannot be read on Marquee's light page.
        if Palette.isMarquee { return Palette.onBg }
        switch badge.kind {
        case .resolution, .video: return Color(red: 0.40, green: 0.66, blue: 1)
        case .dynamicRange: return Color(red: 0.93, green: 0.77, blue: 0.47)
        default: return Palette.muted
        }
    }

    static func compactLabel(for badge: ItemMetadataBadge) -> String {
        let value = badge.mark ?? badge.accessibilityLabel
        return badge.kind == .runtime ? value.replacingOccurrences(of: " hr ", with: "h ").replacingOccurrences(of: " hr", with: "h").replacingOccurrences(of: " min", with: "m") : value
    }
    static func usesStyledMediaBadge(_ badge: ItemMetadataBadge) -> Bool {
        [.resolution, .video, .dynamicRange, .container].contains(badge.kind)
    }
}

#if os(iOS)
struct IOSWebMediaBadge: View {
    let badge: ItemMetadataBadge

    var body: some View {
        HStack(spacing: 4) {
            IOSWebMediaGlyph(kind: badge.kind)
                .frame(width: 12, height: 12)
            Text(ItemMetadataBadgeRow.compactLabel(for: badge).uppercased())
                .font(.system(size: 10, weight: .bold, design: .rounded))
                .tracking(0.3)
        }
        .foregroundStyle(tint)
        .padding(.horizontal, 6)
        .padding(.vertical, 3)
        .background(Palette.isMarquee ? Palette.surfaceHi : tint.opacity(0.14), in: Capsule())
        .overlay {
            Capsule().stroke(tint.opacity(0.46), lineWidth: 0.75)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(badge.accessibilityLabel)
    }

    private var tint: Color {
        if Palette.isMarquee { return Palette.onBg }
        switch badge.kind {
        case .resolution:
            return Color(red: 0.40, green: 0.66, blue: 1.0)
        case .video:
            return Palette.muted
        case .dynamicRange:
            return badge.accessibilityLabel.localizedCaseInsensitiveContains("Dolby")
                ? Color(red: 0.79, green: 0.60, blue: 0.17)
                : Color(red: 0.07, green: 0.70, blue: 0.65)
        case .audio:
            return Color(red: 0.50, green: 0.56, blue: 0.88)
        default:
            return Palette.onBg
        }
    }
}

/// A compact native rendering of the self-hosted Material glyphs used by the
/// web client. Drawing them locally keeps both clients visually related without
/// adding an icon font or network dependency to the Apple app.
private struct IOSWebMediaGlyph: View {
    let kind: ItemMetadataBadge.Kind

    var body: some View {
        Canvas { context, size in
            let scale = min(size.width, size.height) / 24
            context.scaleBy(x: scale, y: scale)

            switch kind {
            case .resolution:
                var screen = Path()
                screen.addRoundedRect(
                    in: CGRect(x: 1.5, y: 3.5, width: 21, height: 15),
                    cornerSize: CGSize(width: 1.8, height: 1.8)
                )
                context.stroke(screen, with: .foreground, lineWidth: 1.8)

                var stand = Path()
                stand.move(to: CGPoint(x: 8, y: 22))
                stand.addLine(to: CGPoint(x: 16, y: 22))
                stand.move(to: CGPoint(x: 12, y: 18.5))
                stand.addLine(to: CGPoint(x: 12, y: 22))
                context.stroke(stand, with: .foreground, lineWidth: 1.8)

            case .video:
                var clapper = Path()
                clapper.addRoundedRect(
                    in: CGRect(x: 2, y: 7.5, width: 20, height: 13),
                    cornerSize: CGSize(width: 2, height: 2)
                )
                clapper.move(to: CGPoint(x: 2, y: 4))
                clapper.addLine(to: CGPoint(x: 21, y: 4))
                clapper.addLine(to: CGPoint(x: 22, y: 8))
                clapper.addLine(to: CGPoint(x: 3, y: 8))
                clapper.closeSubpath()
                context.fill(clapper, with: .foreground)

                for x in stride(from: CGFloat(6), through: 18, by: 6) {
                    var cut = Path()
                    cut.move(to: CGPoint(x: x - 2, y: 4))
                    cut.addLine(to: CGPoint(x: x, y: 8))
                    context.stroke(cut, with: .color(Palette.bg), lineWidth: 1.4)
                }

            case .dynamicRange:
                context.fill(Self.sparkle(center: CGPoint(x: 9, y: 12), outer: 8, inner: 2.5), with: .foreground)
                context.fill(Self.sparkle(center: CGPoint(x: 19, y: 5), outer: 4, inner: 1.3), with: .foreground)
                context.fill(Self.sparkle(center: CGPoint(x: 19, y: 19), outer: 4, inner: 1.3), with: .foreground)

            case .audio:
                let bars: [(x: CGFloat, y: CGFloat, height: CGFloat)] = [
                    (3.0, 10.0, 4.0),
                    (7.0, 6.0, 12.0),
                    (11.0, 2.0, 20.0),
                    (15.0, 6.0, 12.0),
                    (19.0, 10.0, 4.0),
                ]
                for (x, y, height) in bars {
                    var bar = Path()
                    bar.addRect(CGRect(x: x, y: y, width: 2, height: height))
                    context.fill(bar, with: .foreground)
                }

            default:
                break
            }
        }
    }

    private static func sparkle(center: CGPoint, outer: CGFloat, inner: CGFloat) -> Path {
        var path = Path()
        let points = [
            CGPoint(x: center.x, y: center.y - outer),
            CGPoint(x: center.x + inner, y: center.y - inner),
            CGPoint(x: center.x + outer, y: center.y),
            CGPoint(x: center.x + inner, y: center.y + inner),
            CGPoint(x: center.x, y: center.y + outer),
            CGPoint(x: center.x - inner, y: center.y + inner),
            CGPoint(x: center.x - outer, y: center.y),
            CGPoint(x: center.x - inner, y: center.y - inner),
        ]
        guard let first = points.first else { return path }
        path.move(to: first)
        points.dropFirst().forEach { path.addLine(to: $0) }
        path.closeSubpath()
        return path
    }
}
#endif

/// The versions of a title as rows on the page rather than a menu: an iOS
/// menu shows only the first line of a row, truncated after three lines, so
/// each version's Dolby Vision line from the server was never seen there.
struct VersionChoiceList: View {
    struct Row: Identifiable, Equatable {
        let id: Int
        let title: String
        let detail: String?
        let selected: Bool
    }

    let files: [MediaFile]
    let selectedID: Int
    let choose: (Int) -> Void

    static func rows(_ files: [MediaFile], selectedID: Int) -> [Row] {
        files.map { Row(id: $0.id, title: $0.filename ?? "Version \($0.id)", detail: $0.dvFacts, selected: $0.id == selectedID) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Version").font(.caption).foregroundStyle(Palette.muted).accessibilityAddTraits(.isHeader)
            ForEach(Self.rows(files, selectedID: selectedID)) { row in
                Button { choose(row.id) } label: {
                    HStack(alignment: .top, spacing: 10) {
                        Image(systemName: row.selected ? "checkmark.circle.fill" : "circle")
                            .foregroundStyle(row.selected ? Palette.accent : Palette.muted)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(row.title).font(.callout).fixedSize(horizontal: false, vertical: true)
                            if let detail = row.detail {
                                Text(detail).font(.caption).foregroundStyle(Palette.muted)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        Spacer(minLength: 0)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                    .accessibilityElement(children: .combine)
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(row.selected ? .isSelected : [])
            }
        }
    }
}

#if os(tvOS)
/// The selected version's facts for the tvOS hero, which has no media section:
/// Video, Dolby Vision and File as labelled values in horizontal rows that fit a
/// television, and the Picture row for this Apple TV. Flat, separated by
/// hairlines; the Picture row is focusable so the Siri Remote can open its
/// stages and press Prepare.
struct TVVersionFacts: View {
    let file: MediaFile
    let picture: PictureOutlook?
    let preparing: Bool
    let prepare: () -> Void
    let openJob: (String) -> Void

    var body: some View {
        let rows = TrackFacts.mediaFactRows(file)
        let facts = rows.filter { $0.label != "File" }
        let stored = rows.filter { $0.label == "File" }
        VStack(alignment: .leading, spacing: 0) {
            FactRowsView(rows: facts)
            if let picture {
                HairlineDivider()
                PictureRowView(outlook: picture, busy: preparing, prepare: prepare, openJob: openJob)
                    .padding(.vertical, FactMetrics.rowPadding)
            }
            if !stored.isEmpty {
                HairlineDivider()
                FactRowsView(rows: stored)
            }
        }
        .frame(maxWidth: 1500, alignment: .leading)
    }
}
#endif

/// One labelled row of the item window's media facts.
typealias EpisodeMediaInfoRow = TrackFacts.FactRow

enum EpisodeMediaInfoMetrics {
    /// A technical value line should wrap before it turns into an iPad-wide
    /// ruler. Phones naturally use less than this through DetailBodyFrame.
    static let maximumWidth: CGFloat = 620
}

/// The facts of one version as flat, hairline-separated rows of labelled
/// values, with the Picture row for this device after the Dolby Vision row.
struct EpisodeMediaInfoSection: View {
    let rows: [EpisodeMediaInfoRow]
    var picture: PictureOutlook? = nil
    var preparing = false
    var prepare: () -> Void = {}
    var openJob: (String) -> Void = { _ in }

    var body: some View {
        let leading = rows.filter { $0.label == "Video" || $0.label == "Dolby Vision" }
        let trailing = rows.filter { $0.label != "Video" && $0.label != "Dolby Vision" }
        VStack(alignment: .leading, spacing: 7) {
            Text("MEDIA INFO")
                .font(.system(size: 10, weight: .bold, design: .rounded))
                .tracking(1.5)
                .modifier(FactHeadingColor())

            VStack(alignment: .leading, spacing: 0) {
                HairlineDivider()
                FactRowsView(rows: leading)
                if let picture {
                    if !leading.isEmpty { HairlineDivider() }
                    PictureRowView(outlook: picture, busy: preparing, prepare: prepare, openJob: openJob)
                        .padding(.vertical, FactMetrics.rowPadding)
                }
                if !trailing.isEmpty {
                    if !leading.isEmpty || picture != nil { HairlineDivider() }
                    FactRowsView(rows: trailing)
                }
                HairlineDivider()
            }
        }
        .frame(maxWidth: EpisodeMediaInfoMetrics.maximumWidth, alignment: .leading)
    }
}

/// Clickable ancestors for a detail page. The server returns these outermost
/// first, so an episode naturally reads "Show / Season" and a season reads
/// "Show". The current title sits immediately below the trail.
struct DetailBreadcrumb: View {
    let ancestors: [Item]

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: DetailBreadcrumbMetrics.itemSpacing) {
                ForEach(ancestors.indices, id: \.self) { index in
                    if index > ancestors.startIndex {
                        Text("/")
                            .foregroundColor(Palette.muted)
                            .accessibilityHidden(true)
                    }

                    let ancestor = ancestors[index]
                    NavigationLink(value: Self.destination(for: ancestor)) {
                        Text(ancestor.title)
                            .lineLimit(1)
                    }
                    .breadcrumbButtonStyle()
                    .accessibilityHint("Open \(ancestor.kind)")
                }
            }
            .breadcrumbFont()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .clipped()
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Show path")
    }

    static func destination(for ancestor: Item) -> Route {
        ancestor.route
    }
}

enum DetailBreadcrumbMetrics {
    static let itemSpacing: CGFloat = 6
    static let horizontalPadding: CGFloat = 8
    static let verticalPadding: CGFloat = 4
    static let focusStrokeWidth: CGFloat = 1
}

private struct DetailBreadcrumbLinkStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        #if os(tvOS)
        TVBody(configuration: configuration)
        #else
        configuration.label
            .foregroundStyle(Palette.accent)
            .padding(.horizontal, 2)
            .padding(.vertical, 2)
            .opacity(configuration.isPressed ? 0.66 : 1)
        #endif
    }

    #if os(tvOS)
    private struct TVBody: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion

        var body: some View {
            // White means focus: quiet text at rest, a solid white pill
            // with dark ink when focused, never an accent stroke.
            configuration.label
                .foregroundStyle(isFocused ? Palette.bg : Palette.muted)
                .padding(.horizontal, DetailBreadcrumbMetrics.horizontalPadding)
                .padding(.vertical, DetailBreadcrumbMetrics.verticalPadding)
                .background(
                    Palette.onBg.opacity(isFocused ? 1 : 0),
                    in: Capsule()
                )
                .contentShape(Capsule())
                .scaleEffect(reduceMotion ? 1 : (configuration.isPressed ? 0.98 : 1))
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
    #endif
}

#if os(tvOS)
extension View {
    /// A title page's action: Encore's rounded button, or the other layouts'.
    @ViewBuilder func tvDetailAction(encore: Bool) -> some View {
        if encore {
            buttonStyle(MarqueeTVPillButtonStyle(height: EncoreTVDetailMetrics.buttonHeight, cornerRadius: 12, restingFill: true))
        } else { buttonStyle(TVReadableButtonStyle(prominent: false)) }
    }
}
#endif

private extension View {
    @ViewBuilder
    func breadcrumbButtonStyle() -> some View {
        #if os(tvOS)
        self
            .buttonStyle(DetailBreadcrumbLinkStyle())
            .focusEffectDisabled()
        #else
        self.buttonStyle(DetailBreadcrumbLinkStyle())
        #endif
    }

    @ViewBuilder
    func breadcrumbFont() -> some View {
        #if os(tvOS)
        modifier(TVBreadcrumbFont())
        #else
        self.font(.system(.caption, design: .rounded).weight(.semibold))
        #endif
    }
}

#if os(tvOS)
private struct TVBreadcrumbFont: ViewModifier {
    @Environment(\.encoreLayout) private var encoreLayout
    func body(content: Content) -> some View {
        content.font(.system(size: MarqueeTVType.size(22, marquee: encoreLayout), weight: .medium))
    }
}
#endif

/// Identifies a play request for the full-screen player cover.
struct PlayContext: Identifiable {
    let id = UUID()
    let itemId: Int
    let fileId: Int
    let startMs: Int
    let durationMs: Int
    var progressOffsetMs: Int = 0
    var itemDurationMs: Int? = nil
    let title: String
    var subtitle: String? = nil
    var year: Int? = nil
    var airDate: String? = nil
    var overview: String? = nil
    /// The pre-play audio/subtitle choice made on the detail screen. Empty by
    /// default — including for the next episode autoplay hands over, which is
    /// how a choice stays confined to the playback it was made for.
    var selection: PrePlaySelection = .none
    var initialCapabilities: CapabilitySnapshot? = nil
}

enum AudiobookTimeline {
    static func localPosition(globalPositionMs: Int, partOffsetMs: Int) -> Int {
        max(0, globalPositionMs - max(0, partOffsetMs))
    }

    static func globalPosition(localPositionMs: Int, partOffsetMs: Int) -> Int {
        max(0, partOffsetMs) + max(0, localPositionMs)
    }

    static func file(at globalPositionMs: Int, in files: [MediaFile]) -> MediaFile? {
        let available = files.filter { $0.available != false }
        return available.last(where: {
            globalPositionMs >= max(0, $0.partOffsetMs ?? 0)
        }) ?? available.first
    }

    static func nextFile(after fileId: Int, in files: [MediaFile]) -> MediaFile? {
        guard let index = files.firstIndex(where: { $0.id == fileId }) else { return nil }
        return files.dropFirst(index + 1).first(where: { $0.available != false })
    }
}

enum DetailLayoutMetrics {
    static let maximumBodyWidth: CGFloat = 980 - (2 * screenHPad)

    static func bodyWidth(in viewportWidth: CGFloat) -> CGFloat {
        min(maximumBodyWidth, max(0, viewportWidth - (2 * screenHPad)))
    }
}

#if os(iOS)
/// The phone detail page keeps its artwork cinematic without letting it push
/// the useful controls below the fold. Control heights remain comfortably
/// tappable while their typography and visual chrome stay restrained.
enum IOSDetailMetrics {
    static let compactHeroHeight: CGFloat = 285
    static let regularHeroHeight: CGFloat = 360
    static let contentOverlap: CGFloat = 28
    static let primaryControlHeight: CGFloat = 46
    static let secondaryControlHeight: CGFloat = 44
    static let iconControlSize: CGFloat = 46
    static let controlCornerRadius: CGFloat = 13
}

enum IOSDetailActionLayout {
    static func stacksPrimaryAction(horizontalSizeClass: UserInterfaceSizeClass?) -> Bool {
        horizontalSizeClass != .regular
    }
}

struct IOSDetailPrimaryActionButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(Palette.accentInk)
            .frame(maxWidth: .infinity, minHeight: IOSDetailMetrics.primaryControlHeight)
            .background(
                Palette.accent,
                in: RoundedRectangle(
                    cornerRadius: IOSDetailMetrics.controlCornerRadius,
                    style: .continuous
                )
            )
            .shadow(color: Palette.accent.opacity(0.18), radius: 10, y: 4)
            .contentShape(Rectangle())
            .scaleEffect(configuration.isPressed ? 0.985 : 1)
            .opacity(configuration.isPressed ? 0.84 : 1)
            .animation(.easeOut(duration: 0.1), value: configuration.isPressed)
    }
}

private struct IOSDetailSecondaryActionButtonStyle: ButtonStyle {
    let selected: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(selected ? Palette.accent : Palette.onBg.opacity(0.78))
            .frame(maxWidth: .infinity, minHeight: IOSDetailMetrics.secondaryControlHeight)
            .background(
                selected ? Palette.accent.opacity(0.12) : Palette.surfaceHi.opacity(0.82),
                in: RoundedRectangle(
                    cornerRadius: IOSDetailMetrics.controlCornerRadius - 2,
                    style: .continuous
                )
            )
            .overlay {
                RoundedRectangle(
                    cornerRadius: IOSDetailMetrics.controlCornerRadius - 2,
                    style: .continuous
                )
                .stroke(
                    selected ? Palette.accent.opacity(0.32) : Palette.outline.opacity(0.9),
                    lineWidth: 0.75
                )
            }
            .contentShape(Rectangle())
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
            .opacity(configuration.isPressed ? 0.72 : 1)
            .animation(.easeOut(duration: 0.1), value: configuration.isPressed)
    }
}

private struct IOSDetailLabeledActionButtonStyle: ButtonStyle {
    let selected: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 12, weight: .semibold, design: .rounded))
            .foregroundStyle(selected ? Palette.accent : Palette.onBg.opacity(0.82))
            .frame(minWidth: 82, minHeight: IOSDetailMetrics.iconControlSize)
            .padding(.horizontal, 7)
            .background(
                selected ? Palette.accent.opacity(0.13) : Palette.surfaceHi.opacity(0.88),
                in: Capsule()
            )
            .overlay {
                Capsule().stroke(
                    selected ? Palette.accent.opacity(0.36) : Palette.outline.opacity(0.9),
                    lineWidth: 0.75
                )
            }
            .contentShape(Capsule())
            .scaleEffect(configuration.isPressed ? 0.96 : 1)
            .opacity(configuration.isPressed ? 0.72 : 1)
            .animation(.easeOut(duration: 0.1), value: configuration.isPressed)
    }
}
#endif

private struct DetailViewportWidthKey: EnvironmentKey {
    static let defaultValue: CGFloat? = nil
}

extension EnvironmentValues {
    var detailViewportWidth: CGFloat? {
        get { self[DetailViewportWidthKey.self] }
        set { self[DetailViewportWidthKey.self] = newValue }
    }
}

/// Keeps the readable detail column centered on large screens without ever
/// growing wider than the compact device that contains it.
struct DetailBodyFrame<Content: View>: View {
    @Environment(\.detailViewportWidth) private var viewportWidth
    @Environment(\.encoreLayout) private var encoreLayout
    @ViewBuilder let content: Content

    private var keepsPageEdge: Bool {
        #if os(tvOS)
        encoreLayout
        #else
        false
        #endif
    }

    @ViewBuilder
    var body: some View {
        if keepsPageEdge {
            // Encore on television has one edge; a centred column has its own.
            content
                .frame(maxWidth: DetailLayoutMetrics.maximumBodyWidth, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .leading)
        } else if let viewportWidth {
            content
                .frame(
                    width: DetailLayoutMetrics.bodyWidth(in: viewportWidth),
                    alignment: .leading
                )
                .frame(width: viewportWidth, alignment: .center)
        } else {
            content
                .frame(maxWidth: DetailLayoutMetrics.maximumBodyWidth, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .center)
                .pageMargin()
        }
    }
}

/// Reads the actual navigation viewport and pins the full page to that exact
/// width. `containerRelativeFrame` can instead read the underlying tab
/// container on iPhone, which is wider than a pushed navigation destination.
struct DetailViewportFrame<Content: View>: View {
    @ViewBuilder let content: Content
    /// Marquee's backdrop is full-bleed, so its page must not clip at the
    /// safe area. False (the default clipping) for every other layout.
    @Environment(\.marqueeTV) private var marqueeTV
    #if os(iOS)
    /// So is Encore's, on a touch screen.
    @Environment(\.encoreLayout) private var encoreLayout
    private var fullBleed: Bool { encoreLayout }
    #else
    private var fullBleed: Bool { marqueeTV }
    #endif

    var body: some View {
        GeometryReader { viewport in
            ScrollView {
                content
                    .environment(\.detailViewportWidth, viewport.size.width)
                    #if os(iOS)
                    .environment(\.detailSafeArea, viewport.safeAreaInsets)
                    .environment(\.detailHeight, viewport.size.height)
                    #endif
                    .frame(width: viewport.size.width, alignment: .leading)
            }
            .scrollClipDisabled(fullBleed)
            .frame(width: viewport.size.width, height: viewport.size.height)
        }
    }
}

#if os(tvOS)
enum TVSeriesDetailMetrics {
    static let headerHeight: CGFloat = 460
    static let posterWidth: CGFloat = 250
    static let posterHeight: CGFloat = 375
}

/// The playable detail page is a single cinematic composition, not a hero
/// image followed by a narrow article column. Keep its essential actions in
/// the first television viewport while leaving enough room for readable copy.
enum TVPlayableDetailMetrics {
    static let heroHeight: CGFloat = 690
    static let copyWidth: CGFloat = 980
    static let bottomInset: CGFloat = 26
}
#endif

#if os(iOS)
struct ReaderContext: Identifiable, Equatable {
    let itemId: Int
    let fileId: Int
    let title: String
    let format: String
    let revision: ReadingRevision?
    let expectedSize: Int?

    var id: String { "\(itemId):\(fileId):\(format)" }
}
#endif

struct DetailView: View {
    enum Presentation: Equatable {
        case tvSeries
        case tvPlayable
        case calm
        case mobile
        case standard
    }

    static func presentation(kind: String, compact: Bool) -> Presentation {
        #if os(tvOS)
        return kind == "show" || kind == "season" ? .tvSeries : .tvPlayable
        #else
        if kind == "movie" || kind == "episode" || kind == "video" {
            return .calm
        }
        return compact ? .mobile : .standard
        #endif
    }

    #if os(tvOS)
    private enum TVDetailFocus: Hashable { case primaryAction }

    #endif

    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    #if os(iOS)
    @Environment(\.dismiss) private var dismiss
    @ObservedObject private var downloads = OfflineDownloadManager.shared
    @ObservedObject private var bookDownloads = OfflineBookManager.shared
    #endif
    let itemId: Int
    @State private var detail: ItemDetail?
    /// Scores and list flags, loaded beside the item and never holding it.
    @State private var annotations: ItemAnnotations?
    /// Lists with a write in flight; a second tap waits for the first.
    @State private var listBusy: Set<String> = []
    @State private var play: PlayContext?
    @State private var seriesAfterPlayback: Int?
    @State private var episodePlayAttempt = EpisodePlayAttempt()
    private var startingEpisodeID: Int? { episodePlayAttempt.itemID }
    @State private var seriesPlayback: PlayContext?
    @State private var resolvingSeries = false
    @State private var loadError: String?
    @State private var watchBusy = false
    @State private var actionError: String?
    /// The viewer's pre-play track choice and the file it was made against.
    /// Keeping the file id beside it is what makes the choice per playback: a
    /// choice made for one file is never spent on another's stream indices.
    @State private var pendingTrackSelection = PrePlaySelection.none
    @State private var pendingTrackSelectionFileId: Int?
    @State private var trackChoiceRevision = 0
    @State private var selectedMediaFileID: Int?
    /// This device's Picture row for one version, asked of `/picture` when the
    /// item opens (and again after Prepare). Keyed by file so a stale answer for
    /// another version is never shown.
    @State private var picture: (fileId: Int, outlook: PictureOutlook)?
    @State private var pictureBusy = false
    /// Bumped after Prepare so the Picture task asks again and follows the
    /// scan.
    @State private var pictureTick = 0
    /// The job whose "View job" sheet is open.
    @State private var workJob: EnhancementJobRef?
    @State private var remoteChoiceTitle: String?
    @State private var remoteChoices: [RemoteChoice] = []
    @State private var remoteChoiceSource: RemoteOwnedChoiceSource?
    /// The control the open pre-play panel returns to.
    @State private var remoteChoiceOpener: String?
    @State private var aboutPresented = false
    /// A panel the More panel asked for, opened once More has gone.
    @State private var pendingDetailPanel: PendingDetailPanel?
    private enum PendingDetailPanel { case about, version, audio(fileId: Int), subtitles(fileId: Int), facts, job(String), then(() -> Void) }
    /// The segments of the open panel, when it has more than one.
    @State private var remoteChoiceTabs: EncorePanelTabs?
    @Environment(\.encoreLayout) private var encoreLayout
    /// Encore: the season an episode's page shows below it, and on a touch
    /// screen the one a show's page has open.
    @State private var season: ItemDetail?
    @State private var factsPresented = false
    @State private var loadAttempt = 0
    #if os(iOS)
    @Environment(\.shelfStyle) private var shelfStyle
    /// Encore: the season chosen on a show's or season's page.
    @State private var pickedSeason: Int?
    /// The seasons beside the one this page is about.
    @State private var siblingSeasons: [Item] = []
    @State private var tagEditorShown = false
    @State private var currentTags: [PlurxTag] = []
    @State private var seasonFailed = false
    @State private var seasonAttempt = 0
    @State private var downloadBusy = false
    @State private var reader: ReaderContext?
    @State private var offlineReader: OfflineBook?
    #endif
    #if os(tvOS)
    /// Set on Marquee tvOS screens: no copy there is under 23 pt.
    @Environment(\.marqueeTV) private var marqueeTV
    @FocusState private var tvFocusedAction: TVDetailFocus?
    @State private var tvDetailAuthorizationGeneration: UInt64?
    @State private var tvFullscreenTarget: PresentationTarget?
    @Environment(\.scenePhase) private var tvScenePhase
    /// Set once, the first time this item's detail lands. See the `.task`.
    @State private var hasClaimedTVFocus = false
    /// Marquee: the show and season links join the focus order once focus has landed.
    @State private var marqueeLinksTakeFocus = false
    #endif
    /// The show's binge plan, read for its show, season and episode pages.
    @StateObject private var binge = BingeShowModel()
    @StateObject private var bingeDialogs = BingeDialogController()
    @Environment(\.scenePhase) private var bingeScenePhase

    var body: some View {
        ZStack(alignment: .topLeading) {
            DetailViewportFrame {
                Group {
                    if let detail {
                        content(detail)
                    } else if let loadError {
                        #if os(tvOS)
                        if encoreLayout {
                            EncoreTVMessage(symbol: "exclamationmark.triangle", title: "Couldn't load this title", detail: loadError,
                                            button: "Try again", key: "detail:retry") { self.loadError = nil; loadAttempt += 1 }
                                .padding(.top, 240)
                        } else { unavailable(loadError) }
                        #else
                        if encoreLayout {
                            EncoreTouchMessage(symbol: "exclamationmark.triangle", title: "Couldn't load this title", detail: loadError,
                                               button: "Try again") { self.loadError = nil; loadAttempt += 1 }
                                .frame(maxWidth: .infinity)
                        } else { unavailable(loadError) }
                        #endif
                    } else {
                        ProgressView().tint(Palette.accent)
                            .frame(maxWidth: .infinity).padding(.top, 80)
                    }
                }
            }

            #if os(iOS)
            if encoreLayout { encorePinnedButtons } else {
            Button {
                dismiss()
            } label: {
                Image(systemName: "chevron.left")
                    .font(.system(size: 17, weight: .semibold))
                    .foregroundStyle(Palette.onBg)
                    .frame(width: 40, height: 40)
                    .background(.ultraThinMaterial, in: Circle())
                    .overlay {
                        Circle().stroke(.white.opacity(0.12), lineWidth: 0.5)
                    }
                    .shadow(color: .black.opacity(0.3), radius: 9, y: 3)
            }
            .buttonStyle(.plain)
            .frame(width: 44, height: 44)
            .contentShape(Rectangle())
            .padding(.leading, 14)
            .padding(.top, 8)
            .accessibilityLabel("Back")
            }
            #endif
        }
        .background(Palette.bg.ignoresSafeArea())
        // Read while the page is on screen and the app is in front; the task
        // ends (and the poll with it) when either stops being true.
        .task(id: BingePollKey(showId: detail.flatMap(Self.bingeShowId), active: bingeScenePhase == .active)) {
            await pollBinge()
        }
        .bingeDialogHost(bingeDialogs) { [binge] _, outcome in await Self.bingeDialogSettled(outcome, binge: binge) }

        .onAppear { updateRemoteDetailOrder() }
        .onChange(of: remoteDetailKeys) { _, _ in updateRemoteDetailOrder() }
        .onChange(of: remoteDetailSourceSignature) { _, _ in
            guard remoteChoiceTitle != nil else { return }
            if remoteNavigation.activeScope == "item:\(itemId):preplay" { remoteNavigation.closeModal() }
            else { remoteChoiceTitle = nil; remoteChoices = []; remoteChoiceSource = nil }
        }
        .onChange(of: selectedMediaFileID) { _, _ in remoteNavigation.contextChanged() }
        .onChange(of: pendingTrackSelection) { _, _ in remoteNavigation.contextChanged() }
        .remoteChoicePresentation(isPresented: Binding(get: { remoteChoiceTitle != nil }, set: { if !$0 { remoteChoiceTitle = nil } }), scope: "item:\(itemId):preplay", onDismiss: openPendingDetailPanel) {
            if let remoteChoiceTitle {
                RemoteChoicePanel(scope: "item:\(itemId):preplay", title: remoteChoiceTitle, choices: remoteChoices, tabs: remoteChoiceTabs, admission: { [source = remoteChoiceSource] in
                    guard let source, remoteNavigation.activeScope == "item:\(itemId):preplay",
                          source.accepts(token: remoteChoiceSource?.token, epoch: remoteNavigation.epoch, signature: remoteDetailSourceSignature) else { return .staleContext }
                    return nil
                })
            }
        }
        .remoteChoicePresentation(isPresented: $aboutPresented, scope: "item:\(itemId):about") {
            TVReadableInformation(scope: "item:\(itemId):about", title: detail?.item.title ?? "About", text: detail?.item.overview ?? "")
        }
        #if os(tvOS)
        .remoteChoicePresentation(isPresented: $factsPresented, scope: "item:\(itemId):facts", onDismiss: openPendingDetailPanel) { factsPanel }
        .task(id: seasonToShow) {
            // Runs again on every return to the page: refresh the progress, but
            // keep the row (and the focus on it) while that is on its way.
            guard let seasonToShow else { season = nil; return }
            if let loaded = try? await model.itemDetail(seasonToShow) { season = loaded }
        }
        #else
        .sheet(isPresented: $factsPresented, onDismiss: openPendingDetailPanel) { encoreFactsSheet }
        .sheet(isPresented: $tagEditorShown) { TagChecklist(itemId: itemId, current: currentTags) { currentTags = $0 } }
        .task(id: SeasonKey(id: seasonToShow, attempt: seasonAttempt, watched: detail?.item.rollup?.watched)) { await loadSeason() }
        .task(id: seasonPageShow) {
            guard let seasonPageShow, let show = try? await model.itemDetail(seasonPageShow) else { return }
            siblingSeasons = (show.children ?? []).filter { $0.kind == "season" }
        }
        .swipeBack(encoreLayout)
        #endif
        #if os(iOS)
        .toolbar(.hidden, for: .navigationBar)
        .toolbar(.hidden, for: .tabBar)
        #endif
        .task(id: loadKey) {
            // Taken before anything can fail or be cancelled: a request that
            // could not play now must not play when the title is next opened.
            let playsOnArrival = remoteNavigation.consumePlaybackRequest(itemId)
            #if os(iOS)
            if detail?.item.kind == "season" { seasonFailed = false }
            #endif
            do {
                #if os(tvOS)
                let authorizationGeneration = Session.shared.playbackAuthorization.generation
                #endif
                let loaded = try await model.itemDetail(shownItemId)
                #if os(tvOS)
                tvDetailAuthorizationGeneration = authorizationGeneration
                #endif
                detail = loaded
                #if os(tvOS)
                let inputOnArrival = remoteNavigation.physicalInputRevision
                #endif
                loadError = nil
                if loaded.item.kind == "movie" || loaded.item.kind == "show" {
                    let id = loaded.item.id
                    Task { annotations = try? await model.requireAPI().annotations(itemId: id) }
                } else {
                    annotations = nil
                }
                if loaded.item.kind == "show" || loaded.item.kind == "season" {
                    resolvingSeries = true
                    seriesPlayback = await model.seriesPlayback(loaded)
                    resolvingSeries = false
                } else {
                    seriesPlayback = nil
                }
                if playsOnArrival, !Task.isCancelled {
                    if let seriesPlayback { play = seriesPlayback }
                    else if loaded.item.isPlayable, !loaded.item.isBook,
                            let file = Self.playbackFile(in: loaded, positionMs: loaded.item.resumeMs), file.available != false {
                        let position = loaded.item.resumeMs
                        play = primaryPlayContext(item: loaded.item, file: file, durationMs: file.durationMs ?? loaded.item.runtimeMs ?? 0,
                                                  resumeMs: position, canResume: position > 0)
                    }
                }
                #if os(tvOS)
                // First arrival only. `.task(id:)` re-runs whenever this view
                // reappears — coming back from the player, from a season, from
                // Search — and each of those re-grabbed focus onto Play,
                // throwing away wherever the viewer had walked the remote to.
                if !hasClaimedTVFocus, Self.hasTVPrimaryAction(loaded, seriesPlayback: seriesPlayback) {
                    tvFocusedAction = nil
                    try? await Task.sleep(for: .milliseconds(120))
                    tvFocusedAction = .primaryAction
                    // Latched after the claim, not before: a first arrival cut
                    // short by a dismissal would otherwise spend the one
                    // chance this view has to place focus.
                    hasClaimedTVFocus = true
                } else if !hasClaimedTVFocus {
                    // Without a Play button nothing else claims focus, and a
                    // page opened from the home screen inherits none: Back
                    // would do nothing until the viewer pressed a direction.
                    // One who already has is left where they are, for good.
                    hasClaimedTVFocus = true
                    try? await Task.sleep(for: .milliseconds(120))
                    if !Task.isCancelled, remoteNavigation.physicalInputRevision == inputOnArrival {
                        remoteNavigation.focusControl(scope: "item:\(itemId)", key: "detail:more")
                    }
                }
                #endif
            } catch {
                loadError = (error as? LocalizedError)?.errorDescription ?? error.localizedDescription
                #if os(iOS)
                // Another season was picked on a season's page: the page stays,
                // and its list says why there is nothing in it.
                if !Task.isCancelled, detail?.item.kind == "season" { seasonFailed = true }
                #endif
            }
        }
        .task(id: PictureTaskKey(fileId: pictureTarget, tick: pictureTick)) {
            guard let fileId = pictureTarget else { picture = nil; return }
            await refreshPicture(fileId)
            // Follow a running scan, as the web item page does, so the row
            // moves from preparing to ready without a reopen.
            while !Task.isCancelled, picture?.fileId == fileId, picture?.outlook.state == "preparing" {
                try? await Task.sleep(for: .seconds(10))
                guard !Task.isCancelled else { return }
                await refreshPicture(fileId)
            }
        }
        #if os(iOS)
        .sheet(item: $workJob) { job in
            EnhancementWorkView(jobId: job.id) { workJob = nil }.environmentObject(model)
        }
        #else
        .fullScreenCover(item: $workJob) { job in
            EnhancementWorkView(jobId: job.id) { workJob = nil }.environmentObject(model).ownsCoverFocus()
        }
        #endif
        .onTitleChange { changed in
            Task { await refreshAfterChange(to: changed) }
        }
        .fullScreenCover(item: $play, onDismiss: {
            if let show = seriesAfterPlayback {
                seriesAfterPlayback = nil
                remoteNavigation.returnToSeries(show, replacing: itemId)
                if shownItemId == show {
                    loadAttempt += 1
                    #if os(iOS)
                    seasonAttempt += 1
                    #endif
                }
            }
            // Finishing an episode changes Continue Watching and Next Up, and
            // nothing else ever asked the server about it: leaving the player
            // used to return to a dashboard still showing the title just
            // watched, until the app was relaunched.
            Task { await model.loadHome() }
        }) { ctx in
            PlayerView(itemId: ctx.itemId, fileId: ctx.fileId, startMs: ctx.startMs,
                       durationMs: ctx.durationMs, title: ctx.title,
                       progressOffsetMs: ctx.progressOffsetMs,
                       itemDurationMs: ctx.itemDurationMs,
                       subtitle: ctx.subtitle, year: ctx.year, airDate: ctx.airDate,
                       overview: ctx.overview,
                       selection: ctx.selection,
                       onPlayNext: { play = $0 }, onReturnToSeries: { seriesAfterPlayback = $0 },
                       onPlaybackStopped: { positionMs in
                           updateVisibleProgress(
                               itemId: ctx.itemId,
                               positionMs: AudiobookTimeline.globalPosition(
                                   localPositionMs: positionMs,
                                   partOffsetMs: ctx.progressOffsetMs
                               ),
                               durationMs: ctx.itemDurationMs ?? ctx.durationMs
                           )
                       })
                .id(ctx.id)
                .environmentObject(model)
        }
        #if os(iOS)
        .remoteRestricted(reader != nil || offlineReader != nil)
        .fullScreenCover(item: $reader, onDismiss: {
            Task { detail = try? await model.itemDetail(itemId) }
        }) { context in
            if context.format == "pdf" {
                PDFReaderView(context: context)
                    .remoteRestricted()
                    .environmentObject(model)
            } else {
                ReaderView(context: context)
                    .remoteRestricted()
                    .environmentObject(model)
            }
        }
        .fullScreenCover(item: $offlineReader, onDismiss: {
            Task {
                await bookDownloads.refresh()
                detail = try? await model.itemDetail(itemId)
            }
        }) { book in
            OfflineBookReaderView(book: book)
                .remoteRestricted()
        }
        #endif
    }

    private func unavailable(_ message: String) -> some View {
        ContentUnavailableView(
            "Couldn't load this title",
            systemImage: "exclamationmark.triangle",
            description: Text(message)
        )
        .frame(maxWidth: .infinity).padding(.top, 80)
    }

    /// The pre-play choice as it applies to `file`. A choice recorded against
    /// a different file reads as no choice at all, so a stale index can never
    /// travel to a stream it does not describe.
    private func trackSelection(for file: MediaFile) -> PrePlaySelection {
        TrackFacts.selection(
            pendingTrackSelection,
            carriedFrom: pendingTrackSelectionFileId,
            to: file.id
        )
    }

    /// The "Start over" play context, built once for every layout.
    ///
    /// The wide and compact buttons each assembled this by hand, and the
    /// compact copy omitted `selection:` — so an iPhone-portrait viewer's
    /// pre-play choice was dropped while the identical tap honored it
    /// everywhere else. Criterion 3 says the chosen selection is what plays,
    /// and it cannot mean two different things per layout; one constructor is
    /// what stops the two from drifting apart again.
    ///
    /// The selection is resolved against the file that is actually about to
    /// play, which for an audiobook is the first part rather than the resume
    /// part — so a choice made against a different file is discarded here by
    /// the same file-id guard that governs every other path.
    static func startOverContext(
        item: Item,
        file: MediaFile,
        durationMs: Int,
        files: [MediaFile],
        subtitle: String?,
        pendingSelection: PrePlaySelection,
        pendingSelectionFileId: Int?
    ) -> PlayContext {
        let startFile = item.isAudiobook
            ? (files.first(where: { $0.available != false }) ?? file)
            : file
        let partOffset = item.isAudiobook ? (startFile.partOffsetMs ?? 0) : 0
        return PlayContext(
            itemId: item.id,
            fileId: startFile.id,
            startMs: 0,
            durationMs: startFile.durationMs ?? durationMs,
            progressOffsetMs: partOffset,
            itemDurationMs: item.isAudiobook ? durationMs : nil,
            title: item.title,
            subtitle: subtitle,
            year: item.year,
            airDate: item.airDate,
            overview: item.overview,
            selection: TrackFacts.selection(
                pendingSelection,
                carriedFrom: pendingSelectionFileId,
                to: startFile.id
            )
        )
    }

    private func trackSelectionBinding(for file: MediaFile) -> Binding<PrePlaySelection> {
        Binding(
            get: { trackSelection(for: file) },
            set: { chosen in
                trackChoiceRevision &+= 1
                pendingTrackSelection = chosen
                pendingTrackSelectionFileId = file.id
            }
        )
    }

    private var loadKey: [Int] {
        [shownItemId, loadAttempt]
    }
    /// The title this page is about. On Encore's season page the viewer can
    /// move to another season of the show without leaving it.
    private var shownItemId: Int {
        #if os(iOS)
        if encoreLayout, detail?.item.kind == "season", let pickedSeason { return pickedSeason }
        #endif
        return itemId
    }
    private var remoteDetailSourceSignature: Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        return (try? encoder.encode(detail?.files ?? [])) ?? Data()
    }
    private var remoteDetailKeys: [String] {
        guard let detail else { return loadError == nil ? [] : ["detail:retry"] }
        #if os(iOS)
        if encoreLayout { return encoreTouchKeys(detail) }
        #endif
        var keys: [String] = []
        let series = detail.item.kind == "show" || detail.item.kind == "season"
        if series ? seriesPlayback != nil : (detail.item.isPlayable && !detail.item.isBook && detail.files?.first != nil) { keys.append("detail:play") }
        let position = detail.item.watch?.positionMs ?? 0
        let file = (detail.files ?? []).first(where: { $0.id == selectedMediaFileID }) ?? Self.playbackFile(in: detail, positionMs: position)
        if let file, detail.item.isPlayable, !detail.item.isBook {
            if position > 3000 { keys.append("detail:start-over") }
            #if os(tvOS)
            if model.layout.isMarqueeFamily {
                // Marquee folds audio, subtitles and version into one line.
                if Self.marqueeHasSelection(file, files: detail.files ?? []) { keys.append("detail:selection") }
            } else {
                if TrackFacts.audioRows(file).count > 1 { keys.append("detail:audio") }
                if !TrackFacts.subtitleRows(file).isEmpty { keys.append("detail:subtitles") }
            }
            #endif
        }
        #if os(tvOS)
        // Favorite, About and Version live in More on television.
        if annotations != nil, detail.item.kind == "movie" || detail.item.kind == "show" {
            keys.append("detail:watchlist")
        }
        keys.append("detail:more")
        #else
        if annotations != nil, detail.item.kind == "movie" || detail.item.kind == "show" {
            keys += ["detail:watchlist", "detail:favorite"]
        }
        #endif
        keys += bingeRemoteKeys(detail)
        #if os(tvOS)
        if encoreLayout, let siblings = season?.children { keys += siblings.map { "detail:children:item:\($0.id)" } }
        keys += (detail.children ?? []).flatMap { item in
            item.kind == "episode" && !encoreLayout ? ["detail:children:item:\(item.id)", "detail:children:details:\(item.id)"] : ["detail:children:item:\(item.id)"]
        }
        #else
        keys += (detail.children ?? []).map { "detail:children:item:\($0.id)" }
        #endif
        return keys
    }
    private func updateRemoteDetailOrder() {
        remoteNavigation.setOrder(scope: "item:\(itemId)", keys: remoteDetailKeys, columns: 1)
    }
    private func showPreplayChoices(title: String, opener: String, choices: [RemoteChoice]) {
        guard remoteNavigation.activeScope == "item:\(itemId)", !remoteNavigation.hasOwnedModal else { return }
        let source = RemoteOwnedChoiceSource(token: UUID(), epoch: remoteNavigation.epoch, signature: remoteDetailSourceSignature)
        remoteChoiceSource = source
        remoteChoiceTabs = nil
        remoteChoices = guarded(choices, source: source)
        remoteChoiceTitle = title
        remoteChoiceOpener = opener
        remoteNavigation.openModal(scope: "item:\(itemId):preplay", opener: opener) {
            remoteChoiceTitle = nil; remoteChoices = []; remoteChoiceSource = nil; remoteChoiceTabs = nil
        }
    }
    private func guarded(_ choices: [RemoteChoice], source: RemoteOwnedChoiceSource) -> [RemoteChoice] {
        choices.map { choice in
            RemoteChoice(id: choice.id, label: choice.label, selected: choice.selected, detail: choice.detail) {
                guard remoteNavigation.activeScope == "item:\(itemId):preplay",
                      source.accepts(token: remoteChoiceSource?.token, epoch: remoteNavigation.epoch, signature: remoteDetailSourceSignature) else { return }
                choice.choose()
            }
        }
    }
    /// Runs from the preplay cover's onDismiss: by then the coordinator has
    /// closed the More modal and the native cover is gone, so the next panel
    /// can present and its Back returns to More.
    private func openPendingDetailPanel() {
        guard let pending = pendingDetailPanel else { return }
        pendingDetailPanel = nil
        switch pending {
        case .about: openAbout(opener: "detail:more")
        case .version:
            if let detail {
                openPreplayVersions(detail, opener: model.layout.isMarqueeFamily && remoteChoiceOpener == "detail:selection" ? "detail:selection" : "detail:more")
            }
        case .audio(let fileId), .subtitles(let fileId):
            if let file = detail?.files?.first(where: { $0.id == fileId }) {
                if case .audio = pending { openPreplayTracks(file, subtitles: false, opener: "detail:selection") }
                else { openPreplayTracks(file, subtitles: true, opener: "detail:selection") }
            }
        case .facts:
            #if os(tvOS)
            guard remoteNavigation.activeScope == "item:\(itemId)", !remoteNavigation.hasOwnedModal else { return }
            remoteNavigation.openModal(scope: "item:\(itemId):facts", opener: "detail:more") { factsPresented = false }
            #endif
            factsPresented = true
        case .job(let id): workJob = EnhancementJobRef(id: id)
        case .then(let action): action()
        }
    }
    private func openAbout(opener: String) {
        guard remoteNavigation.activeScope == "item:\(itemId)", !remoteNavigation.hasOwnedModal else { return }
        remoteNavigation.openModal(scope: "item:\(itemId):about", opener: opener) { aboutPresented = false }
        aboutPresented = true
    }

    private func openPreplayTracks(_ file: MediaFile, subtitles: Bool, opener: String? = nil) {
        showPreplayChoices(title: subtitles ? "Subtitles" : "Audio", opener: opener ?? (subtitles ? "detail:subtitles" : "detail:audio"),
                           choices: trackChoices(file, subtitles: subtitles))
    }
    private func trackChoices(_ file: MediaFile, subtitles: Bool) -> [RemoteChoice] {
        let binding = trackSelectionBinding(for: file)
        let selected = subtitles ? trackSelection(for: file).subtitleIndex : trackSelection(for: file).audioIndex
        let rows = subtitles ? TrackFacts.subtitleRows(file) : TrackFacts.audioRows(file)
        var choices = [RemoteChoice(id: "default", label: "Use server default", selected: selected == nil) {
            if subtitles { binding.wrappedValue.subtitleIndex = nil } else { binding.wrappedValue.audioIndex = nil }
        }]
        if subtitles {
            choices.append(RemoteChoice(id: "off", label: "Off", selected: selected == PrePlaySelection.subtitleOff) { binding.wrappedValue.subtitleIndex = PrePlaySelection.subtitleOff })
        }
        choices += rows.map { row in RemoteChoice(id: String(row.index), label: row.summary, selected: selected == row.index) {
            if subtitles { binding.wrappedValue.subtitleIndex = row.index } else { binding.wrappedValue.audioIndex = row.index }
        } }
        return choices
    }
    private func openPreplayVersions(_ detail: ItemDetail, opener: String = "detail:version") {
        showPreplayChoices(title: "Version", opener: opener, choices: (detail.files ?? []).map { file in
            RemoteChoice(id: String(file.id), label: file.filename ?? "Version \(file.id)", selected: selectedMediaFileID == file.id, detail: file.dvFacts) { selectedMediaFileID = file.id }
        })
    }

    /// Both halves of the pre-play control: the two menus and the burn-in
    /// disclosure that a bitmap choice owes the viewer before playback starts.
    @ViewBuilder
    private func trackChoiceControls(_ file: MediaFile) -> some View {
        #if os(tvOS)
        // The current choice is on the button, not hidden in VoiceOver.
        if TrackFacts.audioRows(file).count > 1 {
            Button { openPreplayTracks(file, subtitles: false) } label: {
                HStack(spacing: 12) {
                    Text("Audio").fixedSize()
                    Text(TrackFacts.audioButtonValue(file, chosen: trackSelection(for: file).audioIndex))
                        .opacity(Palette.textOpacity(0.62))
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                .font(.system(size: 26, weight: .medium))
                .lineLimit(1)
                .truncationMode(.tail)
            }
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                // Not fixed-size: on a crowded row this value truncates
                // before More or Play are pushed off the screen.
                .layoutPriority(0)
                .accessibilityValue(TrackFacts.audioSummary(file, chosen: trackSelection(for: file).audioIndex))
                .remoteControl("detail:audio", label: "Choose audio") { openPreplayTracks(file, subtitles: false) }
        }
        if !TrackFacts.subtitleRows(file).isEmpty {
            Button { openPreplayTracks(file, subtitles: true) } label: {
                HStack(spacing: 12) {
                    Text("Subtitles").fixedSize()
                    Text(TrackFacts.subtitleButtonValue(file, chosen: trackSelection(for: file).subtitleIndex))
                        .opacity(Palette.textOpacity(0.62))
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                .font(.system(size: 26, weight: .medium))
                .lineLimit(1)
                .truncationMode(.tail)
            }
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                // Not fixed-size: on a crowded row this value truncates
                // before More or Play are pushed off the screen.
                .layoutPriority(0)
                .accessibilityValue(TrackFacts.subtitleSummary(file, chosen: trackSelection(for: file).subtitleIndex))
                .remoteControl("detail:subtitles", label: "Choose subtitles") { openPreplayTracks(file, subtitles: true) }
        }
        #else
        TrackChoiceControls(file: file, selection: trackSelectionBinding(for: file))
        #endif
    }

    @ViewBuilder
    private func trackChoiceRow(item: Item, file: MediaFile?) -> some View {
        if let file, item.isPlayable, !item.isBook {
            HStack(spacing: 10) {
                trackChoiceControls(file)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private struct PictureTaskKey: Hashable {
        let fileId: Int?
        let tick: Int
    }

    /// The version whose Picture row the window shows: a playable video file
    /// that is available, the same one the media facts describe.
    private var pictureTarget: Int? {
        guard let detail, detail.item.isPlayable, !detail.item.isBook else { return nil }
        let files = detail.files ?? []
        let file = files.first(where: { $0.id == selectedMediaFileID })
            ?? Self.playbackFile(in: detail, positionMs: detail.item.watch?.positionMs ?? 0)
            ?? files.first
        guard let file, file.videoCodec != nil, file.available != false else { return nil }
        return file.id
    }

    private func pictureOutlook(for file: MediaFile) -> PictureOutlook? {
        guard let picture, picture.fileId == file.id else { return nil }
        return picture.outlook
    }

    /// Ask `/files/{id}/picture` for this device's Picture row. A failed or absent answer
    /// hides the row; it is never a reason to block the window.
    private func refreshPicture(_ fileId: Int) async {
        let outlook = (try? await model.pictureOutlook(fileId: fileId)) ?? nil
        guard !Task.isCancelled else { return }
        picture = outlook.flatMap { $0.isShown ? (fileId, $0) : nil }
    }

    /// The one thing here that starts work: a one-time title-scan request.
    /// Play never waits on it.
    private func preparePicture(_ file: MediaFile) {
        guard !pictureBusy else { return }
        pictureBusy = true
        actionError = nil
        Task {
            do {
                try await model.requireAPI().prepareEnhancements(fileId: file.id)
                pictureTick += 1
            } catch {
                actionError = (error as? LocalizedError)?.errorDescription ?? error.localizedDescription
            }
            pictureBusy = false
        }
    }

    @ViewBuilder
    private func trackFacts(item: Item, file: MediaFile?) -> some View {
        if let file, item.isMovieOrEpisode || item.kind == "video" {
            VStack(alignment: .leading, spacing: 10) {
                TrackFactsSection(file: file)
                TrackChoiceCostNotice(file: file, selection: trackSelection(for: file))
                if file.videoCodec != nil {
                    let code = file.playbackDefaults?.subtitle?.preferredLanguage ?? "en"
                    let language = Locale.current.localizedString(forLanguageCode: code) ?? code
                    NavigationLink((file.subtitleStreams ?? []).contains(where: { $0.ai == true })
                                   ? "Manage AI subtitles" : "Add \(language) subtitles") {
                        AISubtitleItemView(file: file, audioIndex: trackSelection(for: file).audioIndex,
                                          selectionRevision: { trackChoiceRevision }) { change in
                            let prior = detail?.files?.first { $0.id == file.id } ?? file
                            let before = prior.subtitleStreams ?? []
                            let binding = trackSelectionBinding(for: prior)
                            let chosen = binding.wrappedValue.subtitleIndex
                            let provisional = change.selectedIndex(chosen, before: before, after: nil)
                            if provisional != chosen { binding.wrappedValue.subtitleIndex = provisional }
                            let revision = trackChoiceRevision
                            guard let refreshed = try? await model.itemDetail(itemId),
                                  let current = refreshed.files?.first(where: { $0.id == file.id }) else { return }
                            // A manual choice during the read belongs to the catalog
                            // still on screen. Preserve its identity if the new track
                            // changed the order before the response arrived.
                            let updated: Int?
                            if revision == trackChoiceRevision {
                                updated = change.selectedIndex(chosen, before: before, after: current.subtitleStreams ?? [])
                            } else {
                                let visible = detail?.files?.first { $0.id == file.id } ?? prior
                                updated = ItemSubtitleChange.refresh.selectedIndex(binding.wrappedValue.subtitleIndex,
                                    before: visible.subtitleStreams ?? [], after: current.subtitleStreams ?? [])
                            }
                            detail = refreshed
                            if updated != binding.wrappedValue.subtitleIndex { binding.wrappedValue.subtitleIndex = updated }
                        }
                    }
                }
            }
        }
    }

    private func updateVisibleProgress(itemId: Int, positionMs: Int, durationMs: Int) {
        guard let detail else { return }
        self.detail = Self.detail(
            detail,
            applyingPositionMs: positionMs,
            durationMs: durationMs,
            forItemId: itemId
        )
    }

    /// Apply the final player position to the detail snapshot that remains on
    /// screen underneath the full-screen cover. The server receives the same
    /// position from `PlayerController.stop()`; this local copy removes the UI
    /// race without making dismissal wait on the network.
    static func detail(
        _ detail: ItemDetail,
        applyingPositionMs positionMs: Int,
        durationMs: Int,
        forItemId itemId: Int
    ) -> ItemDetail {
        guard detail.item.id == itemId, positionMs > 0 else { return detail }
        var item = detail.item
        var watch = item.watch ?? Watch()
        watch.positionMs = positionMs
        if durationMs > 0 {
            watch.durationMs = durationMs
            if Double(positionMs) >= Double(durationMs) * 0.95 {
                watch.watched = true
            }
        }
        item.watch = watch
        return ItemDetail(
            item: item,
            files: detail.files,
            children: detail.children,
            ancestors: detail.ancestors
        )
    }

    @ViewBuilder
    private func content(_ detail: ItemDetail) -> some View {
        if detail.item.hasOffloadedLeaves, !encoreTouch {
            VStack(alignment: .leading, spacing: 16) {
                OffloadBanner(item: detail.item) { Task { self.detail = try? await model.itemDetail(itemId) } }
                detailBody(detail)
            }
        } else {
            detailBody(detail)
        }
    }

    /// Encore's page on iPhone and iPad.
    private var encoreTouch: Bool {
        #if os(iOS)
        encoreLayout
        #else
        false
        #endif
    }

    @ViewBuilder
    private func detailBody(_ detail: ItemDetail) -> some View {
        #if os(tvOS)
        if model.layout.isMarqueeFamily {
            marqueeTVContent(detail)
        } else if Self.presentation(kind: detail.item.kind, compact: false) == .tvSeries {
            tvSeriesContent(detail)
        } else {
            tvPlayableContent(detail)
        }
        #else
        if encoreLayout { encoreTouchContent(detail) } else { layoutBody(detail) }
        #endif
    }

    #if os(iOS)
    @ViewBuilder
    private func layoutBody(_ detail: ItemDetail) -> some View {
        switch Self.presentation(
            kind: detail.item.kind,
            compact: horizontalSizeClass == .compact
        ) {
        case .calm where model.layout.isMarqueeFamily && horizontalSizeClass == .compact && !detail.item.isBook:
            marqueePhoneContent(detail)
        case .calm:
            calmContent(detail)
        case .mobile:
            mobileContent(detail)
        default:
            standardContent(detail)
        }
    }
    #endif

    private func calmContent(_ detail: ItemDetail) -> some View {
        let item = detail.item
        let files = detail.files ?? []
        let file = files.first(where: { $0.id == selectedMediaFileID }) ?? Self.playbackFile(in: detail, positionMs: item.watch?.positionMs ?? 0) ?? files.first
        let resume = item.watch?.watched == true ? 0 : (item.watch?.positionMs ?? 0)
        let duration = file?.durationMs ?? item.runtimeMs ?? 0
        return DetailBodyFrame {
            VStack(alignment: .leading, spacing: 20) {
                if let ancestors = detail.ancestors, !ancestors.isEmpty { DetailBreadcrumb(ancestors: ancestors) }
                HStack(alignment: .top, spacing: 18) {
                    AuthImage(path: item.poster ?? item.backdrop)
                        .frame(width: 90, height: 128).clipped().cornerRadius(8)
                    VStack(alignment: .leading, spacing: 10) {
                        DetailTitle(title: item.title, logo: item.logo, size: TitleLogoSize.compact) {
                            Text(item.title).font(.title.bold()).fixedSize(horizontal: false, vertical: true)
                        }
                        ratingsRow
                        ItemMetadataBadgeRow(badges: Self.itemMetadataBadges(item, file: file, durationMs: duration, includeSeries: true))
                        tagsSection(item)
                        if let file { Text(CalmTrackList.englishAvailability(file)).font(.caption).foregroundStyle(Palette.muted) }
                    }
                }
                if let overview = item.overview { Text(overview).foregroundStyle(Palette.muted).fixedSize(horizontal: false, vertical: true) }
                if let file, file.available != false {
                    #if os(iOS)
                    mobileActions(detail, file: file, durationMs: duration, resumeMs: resume, canResume: resume > 3000)
                    #else
                    playbackActions(item: item, file: file, durationMs: duration, resumeMs: resume, canResume: resume > 3000)
                    watchButton(detail)
                    listButtons(detail.item)
                    #endif
                }
                if let actionError { Text(actionError).foregroundStyle(Palette.accent) }
                if item.kind == "episode" { BingeSkipControl(binge: binge, itemId: item.id) }
                if let file {
                    VStack(alignment: .leading, spacing: 16) {
                        HairlineDivider()
                        Text("Media").font(.headline)
                        if files.count > 1 {
                            VersionChoiceList(files: files, selectedID: file.id) { selectedMediaFileID = $0 }
                        }
                        let facts = Self.episodeMediaInfoRows(file)
                        VStack(alignment: .leading, spacing: 0) {
                            FactRowsView(rows: facts.filter { $0.label == "Video" || $0.label == "Dolby Vision" })
                            if let outlook = pictureOutlook(for: file) {
                                HairlineDivider()
                                PictureRowView(outlook: outlook, busy: pictureBusy, prepare: { preparePicture(file) },
                                               openJob: { workJob = EnhancementJobRef(id: $0) })
                                    .padding(.vertical, FactMetrics.rowPadding)
                            }
                        }
                        CalmTrackList(file: file, selection: trackSelectionBinding(for: file), isSubtitle: false).id("audio-\(file.id)")
                        CalmTrackList(file: file, selection: trackSelectionBinding(for: file), isSubtitle: true).id("subtitles-\(file.id)")
                        TrackChoiceCostNotice(file: file, selection: trackSelection(for: file))
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Preparation").font(.caption).foregroundStyle(Palette.muted)
                            Text(file.preparationSummary).font(.callout)
                            if let reason = file.vodIndexRefusal { Text(reason).font(.caption).foregroundStyle(Palette.muted) }
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Diagnostics").font(.caption).foregroundStyle(Palette.muted)
                            Text(file.videoCodec == nil ? "Media metadata has not been read yet." : "Media metadata available.").font(.callout)
                        }
                        FactRowsView(rows: facts.filter { $0.label == "File" })
                        if file.available == false { Text(Self.unavailableFileNotice).foregroundStyle(Palette.accent) }
                    }
                    .padding(.vertical, 8)
                }
            }
            .padding(.top, 24).padding(.bottom, 32)
        }
    }

    #if os(iOS)
    /// Phone detail is a single poster-like composition: identity lives in the
    /// artwork, then playback, progress, and summary follow in a compact rhythm.
    /// This intentionally avoids the old "image, heading, pills, button stack"
    /// structure.
    private func mobileContent(_ detail: ItemDetail) -> some View {
        let item = detail.item
        let ancestors = detail.ancestors ?? []
        let resumeMs = item.watch?.positionMs ?? 0
        let resumeFile = Self.playbackFile(in: detail, positionMs: resumeMs)
        let durationMs = item.isAudiobook ? (item.runtimeMs ?? resumeFile?.durationMs) : (resumeFile?.durationMs ?? item.runtimeMs)
        let nearlyDone = (durationMs ?? 0) > 0
            && Double(resumeMs) > Double(durationMs!) * 0.95
        let canResume = resumeMs > 3000 && !nearlyDone
        let file = (detail.files ?? []).first(where: { $0.id == selectedMediaFileID }) ?? Self.playbackFile(in: detail, positionMs: canResume ? resumeMs : 0)

        return VStack(alignment: .leading, spacing: 0) {
            ZStack(alignment: .bottomLeading) {
                AuthImage(path: item.backdrop ?? item.poster)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .clipped()

                LinearGradient(
                    stops: [
                        .init(color: .black.opacity(0.08), location: 0),
                        .init(color: Palette.bg.opacity(0.08), location: 0.42),
                        .init(color: Palette.bg.opacity(0.76), location: 0.72),
                        .init(color: Palette.bg, location: 1)
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )

                DetailBodyFrame {
                    VStack(alignment: .leading, spacing: 7) {
                        if !ancestors.isEmpty {
                            DetailBreadcrumb(ancestors: ancestors)
                        }

                        DetailTitle(title: item.title, logo: item.logo, size: TitleLogoSize.compact) {
                            Text(item.title)
                                .font(.system(size: 29, weight: .heavy, design: .rounded))
                                .foregroundStyle(Palette.onBg)
                                .lineLimit(2)
                                .fixedSize(horizontal: false, vertical: true)
                                .shadow(color: .black.opacity(0.7), radius: 10, y: 3)
                        }

                        ratingsRow
                        ItemMetadataBadgeRow(badges: Self.itemMetadataBadges(
                            item,
                            file: file,
                            durationMs: durationMs,
                            includeSeries: ancestors.isEmpty
                        ))
                        tagsSection(item)
                    }
                }
                .padding(.bottom, 16)
            }
            .frame(maxWidth: .infinity)
            .frame(height: IOSDetailMetrics.compactHeroHeight)
            .clipped()
            .accessibilityElement(children: .contain)

            DetailBodyFrame {
                VStack(alignment: .leading, spacing: 14) {
                    mobileProgress(
                        durationMs: durationMs ?? 0,
                        resumeMs: resumeMs,
                        canResume: canResume
                    )

                    mobileActions(
                        detail,
                        file: file,
                        durationMs: durationMs ?? 0,
                        resumeMs: resumeMs,
                        canResume: canResume
                    )

                    trackChoiceRow(item: item, file: file)

                    if let actionError {
                        Text(actionError)
                            .font(.caption)
                            .foregroundStyle(Palette.accent)
                    }

                    if let overview = item.overview, !overview.isEmpty {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("ABOUT")
                                .font(.system(size: 10, weight: .bold, design: .rounded))
                                .tracking(1.5)
                                .foregroundStyle(Palette.accent.opacity(0.9))
                            Text(overview)
                                .font(.subheadline)
                                .foregroundStyle(Palette.onBg.opacity(0.76))
                                .lineSpacing(3)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .padding(.top, 3)
                    }

                    episodeMediaInfo(item: item, file: file)

                    trackFacts(item: item, file: file)
                }
            }
            .padding(.top, 10)

            audiobookContents(detail)

            if let editions = detail.editions, !editions.isEmpty {
                MediaRow(title: "Other editions", items: editions)
                .padding(.top, 18)
            }

            bingeStrip(detail)
                .padding(.top, 18)

            if let children = detail.children, !children.isEmpty {
                MediaRow(
                    title: childrenHeading(item.kind),
                    remoteShelf: "detail:children",
                    items: children,
                    style: Self.seriesChildStyle(for: item.kind),
                    startingEpisodeID: startingEpisodeID,
                    onPlayEpisode: playEpisodeFromSeason,
                    episodeBadge: bingeEpisodeBadge
                )
                    .padding(.top, 18)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, 30)
    }

    @ViewBuilder
    private func mobileProgress(durationMs: Int, resumeMs: Int, canResume: Bool) -> some View {
        if canResume, durationMs > 0 {
            VStack(spacing: 6) {
                GeometryReader { geometry in
                    ZStack(alignment: .leading) {
                        Capsule().fill(Palette.surfaceHi)
                        Capsule()
                            .fill(Palette.accent)
                            .frame(
                                width: max(
                                    5,
                                    geometry.size.width * Self.resumeFraction(
                                        positionMs: resumeMs,
                                        durationMs: durationMs
                                    )
                                )
                            )
                    }
                }
                .frame(height: 3)

                HStack {
                    Text(formatTime(resumeMs))
                    Spacer()
                    Text(Self.compactRuntimeLabel(durationMs))
                }
                .font(.system(size: 10, weight: .medium, design: .monospaced))
                .foregroundStyle(Palette.muted)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(
                "\(formatTime(resumeMs)) of \(Self.compactRuntimeLabel(durationMs)) watched"
            )
        }
    }

    static func resumeFraction(positionMs: Int, durationMs: Int) -> CGFloat {
        guard durationMs > 0 else { return 0 }
        return min(1, max(0, CGFloat(positionMs) / CGFloat(durationMs)))
    }

    static func compactRuntimeLabel(_ durationMs: Int) -> String {
        let totalMinutes = max(1, durationMs / 60_000)
        let hours = totalMinutes / 60
        let minutes = totalMinutes % 60
        if hours == 0 { return "\(minutes)m" }
        return minutes == 0 ? "\(hours)h" : "\(hours)h \(minutes)m"
    }
    #endif

    private func standardContent(_ detail: ItemDetail) -> some View {
        let item = detail.item
        let ancestors = detail.ancestors ?? []
        let resumeMs = item.watch?.positionMs ?? 0
        let resumeFile = Self.playbackFile(in: detail, positionMs: resumeMs)
        let durationMs = item.isAudiobook ? (item.runtimeMs ?? resumeFile?.durationMs) : (resumeFile?.durationMs ?? item.runtimeMs)
        let nearlyDone = (durationMs ?? 0) > 0 && Double(resumeMs) > Double(durationMs!) * 0.95
        let canResume = resumeMs > 3000 && !nearlyDone
        let file = (detail.files ?? []).first(where: { $0.id == selectedMediaFileID }) ?? Self.playbackFile(in: detail, positionMs: canResume ? resumeMs : 0)

        return VStack(alignment: .leading, spacing: 0) {
            ZStack(alignment: .bottom) {
                AuthImage(path: item.backdrop ?? item.poster)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .clipped()
                LinearGradient(
                    stops: [
                        .init(color: .clear, location: 0.34),
                        .init(color: Palette.bg.opacity(0.38), location: 0.7),
                        .init(color: Palette.bg, location: 1)
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )
            }
            .frame(maxWidth: .infinity)
            .frame(height: heroHeight)
            .clipped()
            .accessibilityHidden(true)

            DetailBodyFrame {
                VStack(alignment: .leading, spacing: 10) {
                    if !ancestors.isEmpty {
                        DetailBreadcrumb(ancestors: ancestors)
                    }

                    DetailTitle(title: item.title, logo: item.logo, size: TitleLogoSize.regular) {
                        Text(item.title)
                            #if os(tvOS)
                            .font(.system(size: 54, weight: .bold))
                            #else
                            .font(.system(.title, design: .rounded).weight(.bold))
                            #endif
                            .foregroundColor(Palette.onBg)
                            .lineLimit(nil)
                            .multilineTextAlignment(.leading)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    ratingsRow
                    ItemMetadataBadgeRow(badges: Self.itemMetadataBadges(
                        item,
                        file: file,
                        durationMs: durationMs,
                        includeSeries: ancestors.isEmpty
                    ))
                    tagsSection(item)

                    #if os(iOS)
                    mobileActions(
                        detail,
                        file: file,
                        durationMs: durationMs ?? 0,
                        resumeMs: resumeMs,
                        canResume: canResume
                    )
                    .padding(.top, 6)
                    #else
                    if item.kind == "show" || item.kind == "season" {
                        seriesContinuation
                    }
                    if let file, item.isPlayable {
                        playbackActions(
                            item: item,
                            file: file,
                            durationMs: durationMs ?? 0,
                            resumeMs: resumeMs,
                            canResume: canResume
                        )
                        .padding(.top, 4)
                    }

                    watchButton(detail)
                    listButtons(detail.item)
                    #endif

                    trackChoiceRow(item: item, file: file)

                    if let actionError {
                        Text(actionError)
                            .font(.caption)
                            .foregroundColor(Palette.accent)
                    }

                    if let overview = item.overview, !overview.isEmpty {
                        Text(overview)
                            .font(.callout)
                            .foregroundColor(Palette.onBg.opacity(0.78))
                            .lineSpacing(3)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.top, 6)
                    }

                    episodeMediaInfo(item: item, file: file)

                    trackFacts(item: item, file: file)
                }
            }
            #if os(iOS)
            .padding(.top, -IOSDetailMetrics.contentOverlap)
            #else
            .padding(.top, 8)
            #endif

            audiobookContents(detail)

            if let editions = detail.editions, !editions.isEmpty {
                MediaRow(title: "Other editions", items: editions)
                .padding(.top, 18)
            }

            bingeStrip(detail)
                .padding(.top, 18)

            if let children = detail.children, !children.isEmpty {
                MediaRow(
                    title: childrenHeading(item.kind),
                    remoteShelf: "detail:children",
                    items: children,
                    style: Self.seriesChildStyle(for: item.kind),
                    startingEpisodeID: startingEpisodeID,
                    onPlayEpisode: playEpisodeFromSeason,
                    episodeBadge: bingeEpisodeBadge
                )
                    .padding(.top, 18)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, 30)
    }

    #if os(tvOS)
    private func tvPlayableContent(_ detail: ItemDetail) -> some View {
        let item = detail.item
        let ancestors = detail.ancestors ?? []
        let resumeMs = item.watch?.positionMs ?? 0
        let resumeFile = Self.playbackFile(in: detail, positionMs: resumeMs)
        let durationMs = item.isAudiobook ? (item.runtimeMs ?? resumeFile?.durationMs) : (resumeFile?.durationMs ?? item.runtimeMs)
        let nearlyDone = (durationMs ?? 0) > 0 && Double(resumeMs) > Double(durationMs!) * 0.95
        let canResume = resumeMs > 3000 && !nearlyDone
        let file = (detail.files ?? []).first(where: { $0.id == selectedMediaFileID }) ?? Self.playbackFile(in: detail, positionMs: canResume ? resumeMs : 0)

        let preparation = tvStartupPreparation(
            item: item, file: file, durationMs: durationMs ?? 0,
            resumeMs: resumeMs, canResume: canResume
        )

        return VStack(alignment: .leading, spacing: 0) {
            ZStack(alignment: .bottomLeading) {
                tvPlayableBackground(item)

                // Everything a viewer must read or choose before pressing
                // play sits in this one viewport: a tvOS scroll view only
                // moves with focus, so nothing below the fold may be needed.
                VStack(alignment: .leading, spacing: 0) {
                    VStack(alignment: .leading, spacing: 14) {
                        if !ancestors.isEmpty {
                            DetailBreadcrumb(ancestors: ancestors)
                        }

                        if item.kind != "episode" || ancestors.isEmpty {
                            Text(tvPlayableEyebrow(detail).uppercased())
                                .font(.system(size: 22, weight: .semibold))
                                .tracking(2)
                                .foregroundColor(Palette.muted)
                        }

                        DetailTitle(title: item.title, logo: item.logo, size: TitleLogoSize.television) {
                            Text(item.title)
                                .font(.system(size: 78, weight: .bold))
                                .foregroundColor(Palette.onBg)
                                .lineLimit(2)
                                .minimumScaleFactor(0.8)
                                .fixedSize(horizontal: false, vertical: true)
                                .shadow(color: .black.opacity(0.72), radius: 14, y: 5)
                        }

                        tvMetadataLine(item, file: file, durationMs: durationMs)
                        ratingsRow
                        tagsSection(item)

                        if let overview = item.overview, !overview.isEmpty {
                            Text(overview)
                                .font(.system(size: 27, weight: .regular))
                                .foregroundColor(Palette.onBg.opacity(0.88))
                                .lineSpacing(4)
                                .lineLimit(3)
                                .fixedSize(horizontal: false, vertical: true)
                                .padding(.top, 4)
                        }

                        if canResume, let durationMs, durationMs > 0 {
                            tvResumeProgress(positionMs: resumeMs, durationMs: durationMs)
                                .padding(.top, 8)
                        }
                    }
                    .frame(maxWidth: TVPlayableDetailMetrics.copyWidth, alignment: .leading)

                    tvPlayableActionRow(detail, file: file, durationMs: durationMs ?? 0, resumeMs: resumeMs, canResume: canResume)
                        .padding(.top, 36)

                    if let file, item.isPlayable, !item.isBook {
                        tvCostNotice(file)
                            .padding(.top, 14)
                        TVVersionFacts(file: file, picture: pictureOutlook(for: file),
                                       preparing: pictureBusy, prepare: { preparePicture(file) },
                                       openJob: { workJob = EnhancementJobRef(id: $0) })
                            .padding(.top, 14)
                    }

                    if let actionError {
                        Text(actionError)
                            .font(.system(size: 22, weight: .medium))
                            .foregroundColor(Palette.muted)
                            .padding(.top, 10)
                    }
                    if item.kind == "episode" {
                        BingeEpisodeStatus(binge: binge, itemId: item.id).padding(.top, 10)
                    }
                }
                .padding(.leading, 80)
                .padding(.trailing, 80)
                .padding(.bottom, TVPlayableDetailMetrics.bottomInset)
            }
            .frame(minHeight: TVPlayableDetailMetrics.heroHeight)
            .containerRelativeFrame(.vertical, alignment: .center)
            .tvNavigationFocusSection()

            audiobookContents(detail)

            if let editions = detail.editions, !editions.isEmpty {
                MediaRow(title: "Other editions", items: editions)
                .padding(.top, 18)
            }

            bingeStrip(detail)
                .padding(.top, 18)

            if let children = detail.children, !children.isEmpty {
                MediaRow(
                    title: childrenHeading(item.kind),
                    remoteShelf: "detail:children",
                    items: children,
                    style: Self.seriesChildStyle(for: item.kind),
                    startingEpisodeID: startingEpisodeID,
                    onPlayEpisode: playEpisodeFromSeason,
                    episodeBadge: bingeEpisodeBadge
                )
                    .padding(.top, 8)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, 30)
        .background {
            if model.displayAwareAuto, tvScenePhase == .active {
                TVFullscreenTargetProbe { target in
                    if tvFullscreenTarget != target { tvFullscreenTarget = target }
                }
            }
        }
        .task(id: preparation) {
            await preparation?.run(using: model)
        }
    }

    private func tvStartupPreparation(
        item: Item, file: MediaFile?, durationMs: Int, resumeMs: Int, canResume: Bool
    ) -> TVStartupPreparation? {
        let authorization = Session.shared.playbackAuthorization
        let quality = model.playbackQuality
        let target = model.displayAwareAuto ? tvFullscreenTarget : nil
        guard play == nil, tvScenePhase == .active, model.phase == .ready, authorization.token != nil,
              !model.displayAwareAuto || target != nil,
              authorization.generation == tvDetailAuthorizationGeneration,
              item.id == itemId, item.isPlayable, !item.isAudiobook, !item.isOffloaded,
              let file, file.id > 0, file.available == true, file.videoCodec != nil,
              quality.rungHeight == nil else { return nil }
        let context = primaryPlayContext(
            item: item, file: file, durationMs: durationMs,
            resumeMs: resumeMs, canResume: canResume
        )
        return TVStartupPreparation(
            itemId: context.itemId, fileId: context.fileId, startMs: context.startMs,
            selection: context.selection, quality: quality, authorizationGeneration: authorization.generation,
            presentationTarget: target, routeV1: model.displayAwareAuto && model.displayAwareAutoProtocol == "route-v1",
            deviceSubtitlesOff: model.subLang == "off", subtitleReadiness: model.subtitleReadiness
        )
    }

    /// A thin accent bar and the time still to watch, quiet beneath the copy.
    private func tvResumeProgress(positionMs: Int, durationMs: Int) -> some View {
        let fraction = min(1, max(0, Double(positionMs) / Double(durationMs)))
        return VStack(alignment: .leading, spacing: 10) {
            ZStack(alignment: .leading) {
                Capsule().fill(Palette.onBg.opacity(0.22))
                Capsule().fill(Palette.accent)
                    .frame(width: 460 * fraction)
            }
            .frame(width: 460, height: 6)
            Text(Self.tvTimeLeftLabel(positionMs: positionMs, durationMs: durationMs))
                .font(.system(size: 22, weight: .medium))
                .foregroundColor(Palette.muted)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Self.tvTimeLeftLabel(positionMs: positionMs, durationMs: durationMs))
    }

    /// The one action row: play first, then the choices that change what
    /// plays, then the list toggle, then More for everything else.
    @ViewBuilder
    private func tvPlayableActionRow(_ detail: ItemDetail, file: MediaFile?, durationMs: Int, resumeMs: Int, canResume: Bool) -> some View {
        let item = detail.item
        HStack(spacing: 18) {
            if let file, item.isPlayable {
                resumeButton(
                    item: item,
                    file: file,
                    durationMs: durationMs,
                    resumeMs: resumeMs,
                    canResume: canResume
                )
                .fixedSize()
                .layoutPriority(3)

                if canResume {
                    startOverButton(item: item, file: file, durationMs: durationMs)
                        .fixedSize()
                        .layoutPriority(2)
                }
            }
            if let file, item.isPlayable, !item.isBook {
                trackChoiceControls(file)
            }
            watchlistButton(item)
                .layoutPriority(2)
            moreButton(detail)
                .layoutPriority(3)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func tvCostNotice(_ file: MediaFile) -> some View {
        TrackChoiceCostNotice(file: file, selection: trackSelection(for: file))
    }

    /// Watchlist alone on the page row; Favorite lives in More.
    @ViewBuilder
    private func watchlistButton(_ item: Item) -> some View {
        if let current = annotations, item.kind == "movie" || item.kind == "show" {
            listButton(item, list: "watchlist", on: current.watchlist == true,
                       label: current.watchlist == true ? "On watchlist" : "Watchlist",
                       symbol: current.watchlist == true ? "checkmark" : "plus")
        }
    }

    private func moreButton(_ detail: ItemDetail) -> some View {
        Button { openMore(detail) } label: {
            if encoreLayout { EncoreTVActionLabel(symbol: "ellipsis", title: "More") }
            else { Text("More").font(.system(size: 26, weight: .medium)) }
        }
            .tvDetailAction(encore: encoreLayout)
            .fixedSize()
            .accessibilityIdentifier("detail:more")
            .remoteControl("detail:more", label: "More") { openMore(detail) }
    }

    /// Opens a second panel only once the More panel has fully gone: the
    /// coordinator refuses a modal while one is open, and a native cover
    /// cannot present until the first one's dismissal completes.
    private func openMore(_ detail: ItemDetail) {
        let item = detail.item
        var choices: [RemoteChoice] = []
        if !item.isBook {
            let watched = isWatched(item)
            choices.append(RemoteChoice(id: "watched", label: watched ? "Mark as unwatched" : "Mark as watched", selected: false) {
                guard !watchBusy else { return }
                Task { await toggleWatched(item, watched: watched) }
            })
        }
        if item.kind == "episode" {
            if bingeSkipped(binge.status, itemId: item.id) {
                choices.append(RemoteChoice(id: "binge-unskip", label: BingeCopy.text("act.undo_skip"), selected: false) {
                    let id = item.id
                    Task { await binge.act(.unskip, success: BingeCopy.text("toast.unskipped")) { try await $0.bingeUnskip(episodeId: id) } }
                })
            } else if bingeCanSkip(binge.status, binge.viewer) {
                choices.append(RemoteChoice(id: "binge-skip", label: BingeCopy.text("act.skip"), selected: false) {
                    let id = item.id
                    Task { await binge.act(.skip) { try await $0.bingeSkip(episodeId: id) } }
                })
            }
        }
        if let current = annotations, item.kind == "movie" || item.kind == "show" {
            let on = current.favorite == true
            choices.append(RemoteChoice(id: "favorite", label: on ? "Remove favorite" : "Favorite", selected: false) {
                toggleList(item, list: "favorite", on: on)
            })
        }
        if let overview = item.overview, !overview.isEmpty {
            choices.append(RemoteChoice(id: "about", label: "About", selected: false) {
                pendingDetailPanel = .about
            })
        }
        if item.isPlayable, !item.isBook, (detail.files ?? []).count > 1 {
            choices.append(RemoteChoice(id: "version", label: "Version…", selected: false) {
                pendingDetailPanel = .version
            })
        }
        if encoreLayout, !encoreFactRows(detail).isEmpty {
            choices.append(RemoteChoice(id: "facts", label: "Technical details", selected: false) { pendingDetailPanel = .facts })
        }
        showPreplayChoices(title: "More", opener: "detail:more", choices: choices)
    }

    /// One quiet line of the same facts the badge row carried.
    private func tvMetadataLine(_ item: Item, file: MediaFile?, durationMs: Int?) -> some View {
        Text(Self.tvPlayableFactLine(item, file: file, durationMs: durationMs))
            .font(.system(size: 26, weight: .medium))
            .foregroundColor(Palette.muted)
            .lineLimit(1)
            .truncationMode(.tail)
    }

    static func tvPlayableFactLine(_ item: Item, file: MediaFile?, durationMs: Int?) -> String {
        tvPlayableBadges(item, file: file, durationMs: durationMs)
            .map(\.accessibilityLabel)
            .joined(separator: " · ")
    }

    static func tvPlayableBadges(
        _ item: Item,
        file: MediaFile?,
        durationMs: Int?
    ) -> [ItemMetadataBadge] {
        itemMetadataBadges(
            item,
            file: file,
            durationMs: durationMs,
            includeSeries: false
        ).filter { badge in
            badge.kind != .container
                && !(badge.kind == .dynamicRange && badge.accessibilityLabel == "SDR")
        }
    }

    @ViewBuilder
    private func tvPlayableBackground(_ item: Item) -> some View {
        GeometryReader { geometry in
            HStack(spacing: 0) {
                Spacer(minLength: geometry.size.width * 0.28)
                AuthImage(path: item.backdrop ?? item.poster, contentMode: .fit)
                    .frame(
                        width: geometry.size.width * 0.72,
                        height: geometry.size.height,
                        alignment: .trailing
                    )
            }
            .frame(width: geometry.size.width, height: geometry.size.height)
        }

        LinearGradient(
            stops: [
                .init(color: Palette.bg, location: 0),
                .init(color: Palette.bg.opacity(0.94), location: 0.3),
                .init(color: Palette.bg.opacity(0.38), location: 0.53),
                .init(color: .clear, location: 1)
            ],
            startPoint: .leading,
            endPoint: .trailing
        )

        LinearGradient(
            stops: [
                .init(color: Palette.bg.opacity(0.16), location: 0),
                .init(color: .clear, location: 0.46),
                .init(color: Palette.bg.opacity(0.98), location: 1)
            ],
            startPoint: .top,
            endPoint: .bottom
        )
    }

    private func tvPlayableEyebrow(_ detail: ItemDetail) -> String {
        let item = detail.item
        if item.kind == "episode" {
            return item.showTitle
                ?? detail.ancestors?.last(where: { $0.kind == "show" })?.title
                ?? "TV episode"
        }
        if item.kind == "movie" { return "Movie" }
        return item.kind
    }

    static func tvPlayableMetadata(_ item: Item, file: MediaFile?, durationMs: Int?) -> String {
        tvPlayableMetadataParts(item, file: file, durationMs: durationMs)
            .joined(separator: "   ·   ")
    }

    static func tvPlayableMetadataParts(
        _ item: Item,
        file: MediaFile?,
        durationMs: Int?
    ) -> [String] {
        var parts: [String] = []

        if item.kind == "episode", let season = item.seasonNumber, let episode = item.episodeNumber {
            parts.append("Season \(season), Episode \(episode)")
        }
        if (item.isBook || item.isAudiobook), let author = item.author, !author.isEmpty {
            parts.append("By \(author)")
        }
        if item.kind != "episode", let year = item.year { parts.append(String(year)) }
        if let durationMs, durationMs > 0 { parts.append(tvRuntimeLabel(durationMs)) }
        if let resolution = file.flatMap({
            resolutionLabel(width: $0.width, height: $0.height)
        }) ?? resolutionLabel(item.resolution) {
            parts.append(resolution)
        }
        if let codec = file?.videoCodec, !codec.isEmpty {
            parts.append(tvCodecLabel(codec))
        }
        if item.isAudiobook, let codec = file?.audioStreams?.first?.codec, !codec.isEmpty {
            parts.append(codec.uppercased())
        }
        return parts
    }

    private func tvSeriesContent(_ detail: ItemDetail) -> some View {
        let item = detail.item
        let ancestors = detail.ancestors ?? []
        let children = detail.children ?? []

        return VStack(alignment: .leading, spacing: 0) {
            ZStack {
                tvSeriesBackground(item)

                HStack(alignment: .top, spacing: 46) {
                    AuthImage(
                        path: item.poster ?? item.backdrop,
                        targetSize: CGSize(
                            width: TVSeriesDetailMetrics.posterWidth,
                            height: TVSeriesDetailMetrics.posterHeight
                        )
                    )
                        .frame(
                            width: TVSeriesDetailMetrics.posterWidth,
                            height: TVSeriesDetailMetrics.posterHeight
                        )
                        .clipped()
                        .background(Palette.surfaceHi)
                        .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                        .overlay {
                            RoundedRectangle(cornerRadius: 18, style: .continuous)
                                .stroke(.white.opacity(0.14), lineWidth: 1)
                        }
                        .shadow(color: .black.opacity(0.55), radius: 24, y: 14)

                    VStack(alignment: .leading, spacing: 15) {
                        if !ancestors.isEmpty {
                            DetailBreadcrumb(ancestors: ancestors)
                        } else if let eyebrow = tvSeriesEyebrow(detail) {
                            Text(eyebrow.uppercased())
                                .font(.system(size: 22, weight: .semibold))
                                .tracking(2)
                                .foregroundColor(Palette.muted)
                        }

                        DetailTitle(title: item.title, logo: item.logo, size: TitleLogoSize.television) {
                            Text(item.title)
                                .font(.system(size: 72, weight: .bold))
                                .foregroundColor(Palette.onBg)
                                .lineLimit(2)
                                .minimumScaleFactor(0.8)
                                .fixedSize(horizontal: false, vertical: true)
                        }

                        Text(tvSeriesMeta(item, childCount: children.count))
                            .font(.system(size: 26, weight: .medium))
                            .foregroundColor(Palette.muted)
                            .lineLimit(1)

                        tagsSection(item)

                        if let overview = item.overview, !overview.isEmpty {
                            Text(overview)
                                .font(.system(size: 27, weight: .regular))
                                .foregroundColor(Palette.onBg.opacity(0.88))
                                .lineSpacing(4)
                                .lineLimit(3)
                                .fixedSize(horizontal: false, vertical: true)
                        }

                        HStack(alignment: .top, spacing: 18) {
                            if let seriesPlayback {
                                seriesPlaybackButton(seriesPlayback)
                                    .fixedSize()
                            }
                            watchlistButton(detail.item)
                            moreButton(detail)
                        }
                        .padding(.top, 8)

                        if let actionError {
                            Text(actionError)
                                .font(.system(size: 22, weight: .medium))
                                .foregroundColor(Palette.muted)
                        }
                    }
                    .frame(maxWidth: 980, alignment: .leading)

                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 92)
                .padding(.vertical, 27)
            }
            .frame(minHeight: TVSeriesDetailMetrics.headerHeight)
            // Treat the full-width header as a focus target. Without this, the
            // focus engine cannot find the narrower action buttons when moving
            // up from episodes at the far-right end of the horizontal shelf.
            .tvNavigationFocusSection()

            bingeStrip(detail)
                .padding(.top, 8)

            if !children.isEmpty {
                MediaRow(
                    title: childrenHeading(item.kind),
                    remoteShelf: "detail:children",
                    items: children,
                    style: Self.seriesChildStyle(for: item.kind),
                    startingEpisodeID: startingEpisodeID,
                    onPlayEpisode: playEpisodeFromSeason,
                    episodeBadge: bingeEpisodeBadge
                )
                .padding(.top, 4)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, 30)
    }

    @ViewBuilder
    private func tvSeriesBackground(_ item: Item) -> some View {
        if let backdrop = item.backdrop {
            AuthImage(path: backdrop)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .clipped()
                .opacity(0.3)
        } else {
            Palette.surface
        }

        LinearGradient(
            colors: [.black.opacity(0.2), Palette.bg.opacity(0.72), Palette.bg],
            startPoint: .leading,
            endPoint: .trailing
        )
        LinearGradient(
            colors: [.clear, Palette.bg],
            startPoint: .top,
            endPoint: .bottom
        )
    }

    private func tvSeriesEyebrow(_ detail: ItemDetail) -> String? {
        if detail.item.kind == "season" {
            return detail.ancestors?.last(where: { $0.kind == "show" })?.title ?? "TV season"
        }
        return "TV series"
    }

    private func tvSeriesMeta(_ item: Item, childCount: Int) -> String {
        var parts: [String] = []
        if let year = item.year { parts.append(String(year)) }

        let childName = item.kind == "season" ? "episode" : "season"
        parts.append("\(childCount) \(childName)\(childCount == 1 ? "" : "s")")

        if let rollup = item.rollup, rollup.leaves > 0 {
            if rollup.watched == rollup.leaves {
                parts.append("All \(rollup.leaves) watched")
            } else {
                parts.append("\(rollup.watched) of \(rollup.leaves) watched")
            }
        }
        return parts.joined(separator: " · ")
    }

    static func hasTVPrimaryAction(
        _ detail: ItemDetail,
        seriesPlayback: PlayContext?
    ) -> Bool {
        if detail.item.kind == "show" || detail.item.kind == "season" {
            return seriesPlayback != nil
        }
        return detail.item.isPlayable && detail.files?.first != nil
    }

    #endif

    private func seriesPlaybackButton(_ target: PlayContext) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Group {
                #if os(tvOS)
                if encoreLayout {
                    Button { play = target } label: { EncoreTVActionLabel(symbol: "play.fill", title: target.startMs > 0 ? "Resume" : "Play episode") }
                        .tvDetailAction(encore: true)
                } else { seriesPrimaryButton(target) }
                #else
                seriesPrimaryButton(target)
                #endif
            }
            .remoteControl("detail:play", label: "Play episode") { play = target }
            #if os(tvOS)
            .focused($tvFocusedAction, equals: .primaryAction)
            #endif
            Text([target.subtitle, target.title].compactMap { $0 }.joined(separator: " · "))
                #if os(tvOS)
                .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .medium))
                .lineLimit(1)
                #else
                .font(.subheadline)
                #endif
                .foregroundStyle(Palette.muted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func seriesPrimaryButton(_ target: PlayContext) -> some View {
        PrimaryButton(
            title: target.startMs > 0
                ? "▶  Resume · \(formatTime(target.startMs))"
                : "▶  Play episode"
        ) { play = target }
    }

    @ViewBuilder
    private var seriesContinuation: some View {
        if let seriesPlayback {
            seriesPlaybackButton(seriesPlayback)
        } else if resolvingSeries {
            ProgressView("Finding your next episode…").tint(Palette.accent)
        } else {
            Text("Choose an episode below. No playable continuation is available.")
                .font(.subheadline).foregroundStyle(Palette.muted)
        }
    }

    static func seriesChildStyle(for kind: String) -> MediaRowStyle {
        kind == "season" ? .episode : .poster
    }

    @ViewBuilder
    private func audiobookContents(_ detail: ItemDetail) -> some View {
        let files = detail.files ?? []
        if detail.item.isAudiobook, !files.isEmpty {
            let resumeMs = detail.item.watch?.positionMs ?? 0
            let durationMs = detail.item.runtimeMs
                ?? files.compactMap(\.durationMs).reduce(0, +)
            let canResume = resumeMs > 3000
                && (durationMs <= 0 || Double(resumeMs) <= Double(durationMs) * 0.95)
            let resumeFile = AudiobookTimeline.file(at: resumeMs, in: files)
            DetailBodyFrame {
                VStack(alignment: .leading, spacing: 12) {
                    Text(files.count > 1 ? "PARTS & CHAPTERS" : "CHAPTERS")
                        .font(.system(size: 12, weight: .bold, design: .rounded))
                        .tracking(1.5)
                        .foregroundStyle(encoreTouch ? Palette.muted : Palette.accent)

                    ForEach(files.indices, id: \.self) { index in
                        let file = files[index]
                        VStack(alignment: .leading, spacing: 9) {
                            HStack(spacing: 12) {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(files.count > 1 ? "Part \(index + 1)" : "Audio")
                                        .font(.headline)
                                        .foregroundStyle(Palette.onBg)
                                    Text(Self.audiobookFileDetails(file))
                                        .font(.system(.caption, design: .monospaced))
                                        .foregroundStyle(Palette.quietText(0.68))
                                        .lineLimit(2)
                                    if let filename = file.filename, !filename.isEmpty {
                                        Text(filename)
                                            .font(.caption)
                                            .foregroundStyle(Palette.quietText(0.5))
                                            .lineLimit(1)
                                    }
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)

                                Button {
                                    let startMs = canResume && resumeFile?.id == file.id
                                        ? AudiobookTimeline.localPosition(
                                            globalPositionMs: resumeMs,
                                            partOffsetMs: file.partOffsetMs ?? 0
                                        )
                                        : 0
                                    playAudiobook(detail, file: file, startMs: startMs)
                                } label: {
                                    Label("Play part", systemImage: "play.fill")
                                        .lineLimit(1)
                                }
                                #if os(tvOS)
                                .buttonStyle(TVShelfActionButtonStyle())
                                #else
                                .buttonStyle(.plain)
                                .foregroundStyle(encoreTouch ? Palette.onBg : Palette.accent)
                                #endif
                                .disabled(file.available == false)
                            }

                            ForEach(file.chapters ?? [], id: \.index) { chapter in
                                Button {
                                    playAudiobook(detail, file: file, startMs: chapter.startMs, chapter: chapter.title)
                                } label: {
                                    HStack(spacing: 12) {
                                        Image(systemName: "waveform")
                                            .foregroundStyle(encoreTouch ? Palette.muted : Palette.accent)
                                        Text(chapter.title)
                                            .lineLimit(1)
                                        Spacer(minLength: 12)
                                        Text(formatTime((file.partOffsetMs ?? 0) + chapter.startMs))
                                            .font(.system(.caption, design: .monospaced))
                                            .foregroundStyle(Palette.quietText(0.62))
                                    }
                                    .foregroundStyle(Palette.onBg)
                                    .padding(.horizontal, 12)
                                    .padding(.vertical, 9)
                                    .background(Palette.surfaceHi, in: RoundedRectangle(cornerRadius: 10))
                                }
                                #if os(tvOS)
                                .buttonStyle(TVHeroButtonStyle())
                                #else
                                .buttonStyle(.plain)
                                #endif
                                .disabled(file.available == false)
                            }
                        }
                        .padding(14)
                        .background(Palette.surface, in: RoundedRectangle(cornerRadius: 14))
                        .overlay {
                            RoundedRectangle(cornerRadius: 14)
                                .stroke(Palette.outline.opacity(0.72), lineWidth: 1)
                        }
                    }
                }
            }
            .padding(.top, 18)
        }
    }

    private static func audiobookFileDetails(_ file: MediaFile) -> String {
        var parts: [String] = []
        if let duration = file.durationMs, duration > 0 { parts.append(formatTime(duration)) }
        if let container = file.container, !container.isEmpty { parts.append(container.uppercased()) }
        if let codec = file.audioStreams?.first?.codec, !codec.isEmpty { parts.append(codec.uppercased()) }
        return parts.isEmpty ? "Audio details unavailable" : parts.joined(separator: "  ·  ")
    }

    private func playAudiobook(
        _ detail: ItemDetail,
        file: MediaFile,
        startMs: Int,
        chapter: String? = nil
    ) {
        let item = detail.item
        let itemDuration = item.runtimeMs ?? (detail.files ?? []).compactMap(\.durationMs).reduce(0, +)
        play = PlayContext(
            itemId: item.id,
            fileId: file.id,
            startMs: startMs,
            durationMs: file.durationMs ?? itemDuration,
            progressOffsetMs: file.partOffsetMs ?? 0,
            itemDurationMs: itemDuration,
            title: item.title,
            subtitle: chapter ?? playbackSubtitle(item),
            year: item.year,
            airDate: item.airDate,
            overview: item.overview,
            selection: trackSelection(for: file)
        )
    }

    /// Select the audiobook part containing the item-level resume position.
    /// Movies and single-file books keep the established first-file behavior.
    static func playbackFile(in detail: ItemDetail, positionMs: Int) -> MediaFile? {
        let files = detail.files ?? []
        if detail.item.isBook {
            return files.first { BookReaderPolicy.canRead($0, onTelevision: false) }
                ?? files.first
        }
        guard detail.item.isAudiobook else { return files.first }
        return AudiobookTimeline.file(at: positionMs, in: files)
    }

    @ViewBuilder
    private func episodeMediaInfo(item: Item, file: MediaFile?) -> some View {
        if item.kind == "episode", let file {
            let rows = Self.episodeMediaInfoRows(file)
            if !rows.isEmpty {
                EpisodeMediaInfoSection(
                    rows: rows,
                    picture: pictureOutlook(for: file),
                    preparing: pictureBusy,
                    prepare: { preparePicture(file) },
                    openJob: { workJob = EnhancementJobRef(id: $0) }
                )
                .padding(.top, 3)
            }
        }
    }

    /// Video, Dolby Vision, Audio and File as labelled values (never joined
    /// strings). Video, Dolby Vision and File come from `TrackFacts`.
    static func episodeMediaInfoRows(_ file: MediaFile) -> [EpisodeMediaInfoRow] {
        var rows = TrackFacts.mediaFactRows(file)
        let audio = (file.audioStreams ?? []).compactMap { track -> TrackFacts.Fact? in
            guard let sound = PlayerView.soundLabel(track) else { return nil }
            let language = nonempty(track.language)
            let label = language == nil || language?.lowercased() == "und"
                ? "audio" : TrackFacts.languageName(language)
            return TrackFacts.Fact(value: sound.accessibilityLabel, label: label)
        }
        if !audio.isEmpty {
            let at = rows.firstIndex { $0.label == "File" } ?? rows.endIndex
            rows.insert(EpisodeMediaInfoRow(label: "Audio", facts: audio), at: at)
        }
        return rows
    }

    private static func nonempty(_ value: String?) -> String? {
        let trimmed = value?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return trimmed.isEmpty ? nil : trimmed
    }

    private static func preferredAudioTrack(_ file: MediaFile) -> AudioTrack? {
        let tracks = file.audioStreams ?? []
        return tracks.first(where: { $0.objectAudioName != nil }) ?? tracks.first(where: { $0.default }) ?? tracks.first
    }

    static func itemMetadataBadges(
        _ item: Item,
        file: MediaFile?,
        durationMs: Int?,
        includeSeries: Bool
    ) -> [ItemMetadataBadge] {
        var badges: [ItemMetadataBadge] = []

        if includeSeries,
           item.kind == "episode",
           let showTitle = item.showTitle,
           !showTitle.isEmpty {
            badges.append(ItemMetadataBadge(
                kind: .series,
                symbol: "tv.fill",
                mark: showTitle,
                accessibilityLabel: showTitle
            ))
        }
        if item.kind == "episode", let season = item.seasonNumber, let episode = item.episodeNumber {
            badges.append(ItemMetadataBadge(
                kind: .episode,
                symbol: "rectangle.stack.fill",
                mark: "S\(season) E\(episode)",
                accessibilityLabel: "Season \(season), Episode \(episode)"
            ))
        }
        if (item.isBook || item.isAudiobook), let author = item.author, !author.isEmpty {
            badges.append(ItemMetadataBadge(
                kind: .author,
                symbol: "person.fill",
                mark: author,
                accessibilityLabel: "By \(author)"
            ))
        }
        if item.kind != "episode", let year = item.year {
            badges.append(ItemMetadataBadge(
                kind: .year,
                symbol: "calendar",
                mark: String(year),
                accessibilityLabel: String(year)
            ))
        }
        if let durationMs, durationMs > 0 {
            let runtime = tvRuntimeLabel(durationMs)
            badges.append(ItemMetadataBadge(
                kind: .runtime,
                symbol: "clock.fill",
                mark: runtime,
                accessibilityLabel: runtime
            ))
        }
        if let badge = resolutionBadge(file.flatMap({
            resolutionLabel(width: $0.width, height: $0.height)
        }) ?? resolutionLabel(item.resolution)) {
            badges.append(badge)
        }
        if let codec = file?.videoCodec, !codec.isEmpty {
            let label = tvCodecLabel(codec)
            badges.append(ItemMetadataBadge(
                kind: .video,
                symbol: "film.fill",
                mark: label,
                accessibilityLabel: label
            ))
        }
        // Source-only, and deliberately so: there is no session on a detail
        // page, so there is nothing to report a downgrade against. Android and
        // the web detail pages have carried this badge all along; Apple's did
        // not have one at all. Built by the player's own badge function so the
        // two screens can never label the same file differently.
        if let range = PlayerView.dynamicRangeBadge(
            hdr: file?.hdr,
            hdrFormat: file?.hdrFormat,
            delivered: nil,
            displayHDR: true
        ) {
            badges.append(ItemMetadataBadge(
                kind: .dynamicRange,
                symbol: range.symbol,
                mark: range.mark,
                accessibilityLabel: range.accessibilityLabel
            ))
        }
        if let audio = file.flatMap({ preferredAudioTrack($0) }),
           let sound = PlayerView.soundLabel(audio) {
            badges.append(ItemMetadataBadge(
                kind: .audio,
                symbol: "waveform",
                mark: sound.mark,
                accessibilityLabel: sound.accessibilityLabel
            ))
        }
        if let file, file.videoCodec != nil, !badges.contains(where: { $0.kind == .dynamicRange }) {
            badges.append(ItemMetadataBadge(kind: .dynamicRange, symbol: "sun.max", mark: "SDR", accessibilityLabel: "SDR"))
        }
        if let container = file?.container, !container.isEmpty {
            badges.append(ItemMetadataBadge(kind: .container, symbol: "archivebox", mark: container.uppercased(), accessibilityLabel: container.uppercased()))
        }
        return badges
    }

    static func tvRuntimeLabel(_ durationMs: Int) -> String {
        let totalMinutes = max(1, durationMs / 60_000)
        let hours = totalMinutes / 60
        let minutes = totalMinutes % 60
        if hours == 0 { return "\(minutes) min" }
        return minutes == 0 ? "\(hours) hr" : "\(hours) hr \(minutes) min"
    }

    private static func tvCodecLabel(_ codec: String) -> String {
        switch codec.lowercased().replacingOccurrences(of: "-", with: "") {
        case "h264", "avc": return "H.264"
        case "h265", "hevc": return "HEVC"
        case "av1": return "AV1"
        default: return codec.uppercased()
        }
    }

    /// Tag chips and "Tags…" for movies and shows only.
    @ViewBuilder
    private func tagsSection(_ item: Item) -> some View {
        if item.kind == "movie" || item.kind == "show" {
            ItemTagsSection(itemId: item.id)
        }
    }

    /// The item's review-site scores, when it has any.
    @ViewBuilder
    private var ratingsRow: some View {
        #if os(tvOS)
        if let ratings = annotations?.ratings, !ratings.isEmpty {
            Text(ratings.map { "\(RatingFormat.name($0.source, short: true)) \(RatingFormat.text($0))" }.joined(separator: " · "))
                .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .medium))
                .foregroundColor(Palette.muted)
                .lineLimit(1)
                .accessibilityLabel(ratings.map { RatingFormat.accessibility($0) }.joined(separator: ", "))
        }
        #else
        if let ratings = annotations?.ratings, !ratings.isEmpty {
            HStack(spacing: 14) {
                ForEach(ratings, id: \.source) { rating in
                    #if os(tvOS)
                    RatingChip(rating: rating, showsName: false)
                    #else
                    RatingChip(rating: rating)
                    #endif
                }
            }
        }
        #endif
    }

    /// Watchlist and favorite toggles for a movie or show, once its flags are in.
    @ViewBuilder
    private func listButtons(_ item: Item) -> some View {
        if let current = annotations, item.kind == "movie" || item.kind == "show" {
            listButton(item, list: "watchlist", on: current.watchlist == true,
                       label: current.watchlist == true ? "On watchlist" : "Watchlist",
                       symbol: current.watchlist == true ? "bookmark.fill" : "bookmark")
            listButton(item, list: "favorite", on: current.favorite == true,
                       label: current.favorite == true ? "Favorited" : "Favorite",
                       symbol: current.favorite == true ? "heart.fill" : "heart")
        }
    }

    private func listButton(_ item: Item, list: String, on: Bool, label: String, symbol: String) -> some View {
        Button {
            toggleList(item, list: list, on: on)
        } label: {
            #if os(tvOS)
            if encoreLayout { EncoreTVActionLabel(symbol: symbol, title: label) }
            else { Label(label, systemImage: symbol).font(.system(size: 26, weight: .medium)) }
            #else
            Label(label, systemImage: symbol)
                .font(.subheadline.weight(.semibold))
                .lineLimit(1)
            #endif
        }
        .remoteControl("detail:\(list)", label: label) {
            toggleList(item, list: list, on: on)
        }
        #if os(tvOS)
        // White means focus: the label and symbol carry the state.
        .tvDetailAction(encore: encoreLayout)
        .fixedSize()
        #else
        .buttonStyle(IOSDetailSecondaryActionButtonStyle(selected: on))
        #endif
    }

    private func toggleList(_ item: Item, list: String, on: Bool) {
        // One write per list at a time; a failure undoes only its own
        // field, and only while that field still shows its change.
        guard !listBusy.contains(list) else { return }
        listBusy.insert(list)
        if list == "watchlist" { annotations?.watchlist = !on } else { annotations?.favorite = !on }
        Task {
            do {
                try await model.requireAPI().setListed(itemId: item.id, list: list, listed: !on)
                await model.refreshLists()
            } catch {
                if list == "watchlist", annotations?.watchlist == !on { annotations?.watchlist = on }
                if list == "favorite", annotations?.favorite == !on { annotations?.favorite = on }
            }
            listBusy.remove(list)
        }
    }

    private func watchButton(_ detail: ItemDetail) -> some View {
        let watched = isWatched(detail.item)
        return Button {
            Task { await toggleWatched(detail.item, watched: watched) }
        } label: {
            Label(
                watched ? "Mark unwatched" : "Mark watched",
                systemImage: watched ? "checkmark.circle.fill" : "checkmark.circle"
            )
            #if os(tvOS)
            .font(.system(size: 26, weight: .medium))
            #else
            .font(.subheadline.weight(.semibold))
            .lineLimit(1)
            #endif
        }
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false))
        .fixedSize()
        #else
        .buttonStyle(IOSDetailSecondaryActionButtonStyle(selected: watched))
        #endif
        .disabled(watchBusy)
    }

    private func isWatched(_ item: Item) -> Bool {
        item.isFullyWatched
    }

    /// A title in one of this page's rows was marked from its card. The page's
    /// own progress and next episode come from those titles, so read it again.
    private func refreshAfterChange(to changed: Item) async {
        // Encore lists a season's episodes on the pages of its show and of each
        // episode.
        let inSeason = season?.children?.contains { $0.id == changed.id } == true
        if inSeason {
            season?.children = season?.children?.applyingReaderState(of: changed)
            #if os(iOS)
            // The next episode may be in another season; this one stays open.
            if detail?.item.kind == "show", pickedSeason == nil { pickedSeason = season?.item.id }
            seasonAttempt += 1
            #endif
        }
        guard let shown = detail, shown.item.id != changed.id,
              (inSeason && shown.item.kind == "show")
                || ((shown.children ?? []) + (shown.editions ?? [])).contains(where: { $0.id == changed.id }) else { return }
        detail?.children = shown.children?.applyingReaderState(of: changed)
        detail?.editions = shown.editions?.applyingReaderState(of: changed)
        guard let loaded = try? await model.itemDetail(shown.item.id), detail?.item.id == loaded.item.id else { return }
        detail = loaded
        if loaded.item.kind == "show" || loaded.item.kind == "season" {
            let next = await model.seriesPlayback(loaded)
            guard detail?.item.id == loaded.item.id else { return }
            seriesPlayback = next
        }
    }

    private func toggleWatched(_ item: Item, watched: Bool) async {
        watchBusy = true
        actionError = nil
        let isSeries = item.kind == "show" || item.kind == "season"
        if isSeries { seriesPlayback = nil; resolvingSeries = true }
        do {
            try await model.setWatched(itemId: item.id, watched: !watched)
            let loaded = try await model.itemDetail(item.id)
            detail = loaded
            model.publishTitleChange(loaded.item)
            await model.loadHome()
            if isSeries, let detail { seriesPlayback = await model.seriesPlayback(detail) }
        } catch {
            actionError = (error as? LocalizedError)?.errorDescription ?? error.localizedDescription
        }
        watchBusy = false
        if isSeries { resolvingSeries = false }
    }

    private var heroHeight: CGFloat {
        #if os(tvOS)
        return 520
        #else
        return horizontalSizeClass == .regular
            ? IOSDetailMetrics.regularHeroHeight
            : IOSDetailMetrics.compactHeroHeight
        #endif
    }

    #if os(iOS)
    /// Playback stays dominant. On a compact phone it owns a full-width row so
    /// Resume and its timestamp cannot be compressed by the secondary actions;
    /// those familiar controls sit together beneath it. iPad keeps one row.
    @ViewBuilder
    private func mobileActions(
        _ detail: ItemDetail,
        file: MediaFile?,
        durationMs: Int,
        resumeMs: Int,
        canResume: Bool
    ) -> some View {
        let item = detail.item
        let hasPlayback = file != nil && item.isPlayable

        if item.kind == "show" || item.kind == "season" {
            seriesContinuation
        }
        if !IOSDetailActionLayout.stacksPrimaryAction(
            horizontalSizeClass: horizontalSizeClass
        ) {
            HStack(spacing: 10) {
                if let file, item.isBook {
                    bookButtons(detail, file: file)
                }
                if let file, item.isPlayable {
                    resumeButton(
                        item: item,
                        file: file,
                        durationMs: durationMs,
                        resumeMs: resumeMs,
                        canResume: canResume
                    )
                    if canResume {
                        startOverButton(item: item, file: file, durationMs: durationMs)
                    }
                }
                if let file, item.isPlayable, !item.isAudiobook {
                    mobileDownloadButton(detail: detail, file: file)
                }
                if !item.isBook { watchButton(detail) }
                listButtons(item)
                if HomeTab.libraryChannels.isVisible(model.features), ["movie", "show", "episode"].contains(item.kind) {
                    makeChannelButton(item)
                }
            }
            .fixedSize(horizontal: !hasPlayback, vertical: false)
            .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            VStack(alignment: .leading, spacing: 10) {
                if let file, item.isBook {
                    bookButtons(detail, file: file)
                }
                if let file, item.isPlayable {
                    resumeButton(
                        item: item,
                        file: file,
                        durationMs: durationMs,
                        resumeMs: resumeMs,
                        canResume: canResume
                    )
                }

                mobileSecondaryActions(detail, file: file, durationMs: durationMs,
                                       canResume: canResume)
            }
            .frame(maxWidth: hasPlayback ? .infinity : nil, alignment: .leading)
        }
    }

    private func mobileSecondaryActions(
        _ detail: ItemDetail, file: MediaFile?, durationMs: Int,
        canResume: Bool
    ) -> some View {
        let item = detail.item
        return LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: 8)],
                         alignment: .leading, spacing: 8) {
            if let file, item.isPlayable, canResume {
                mobileStartOverButton(item: item, file: file, durationMs: durationMs)
            }
            if let file, item.isPlayable, !item.isAudiobook {
                mobileDownloadButton(detail: detail, file: file, grid: true)
            }
            if !item.isBook { mobileWatchButton(detail) }
            if HomeTab.libraryChannels.isVisible(model.features), ["movie", "show", "episode"].contains(item.kind) {
                makeChannelButton(item)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func makeChannelButton(_ item: Item) -> some View {
        Button {
            NotificationCenter.default.post(
                name: .makeLibraryChannelFromItem,
                object: nil,
                userInfo: ["itemId": item.id, "kind": item.kind, "title": item.title]
            )
        } label: {
            Label("Make channel", systemImage: "play.rectangle.on.rectangle")
                .font(.subheadline.weight(.semibold))
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 10).padding(.vertical, 8)
        }
        .buttonStyle(IOSDetailSecondaryActionButtonStyle(selected: false))
    }

    private func openBook(_ detail: ItemDetail, file: MediaFile) {
        if let local = bookDownloads.books.first(where: { $0.fileId == file.id && $0.isPlayable }) {
            offlineReader = local
        } else {
            reader = ReaderContext(
                itemId: detail.item.id,
                fileId: file.id,
                title: detail.item.title,
                format: file.reader?.format
                    ?? (file.container?.lowercased() == "pdf"
                        || file.filename?.lowercased().hasSuffix(".pdf") == true ? "pdf" : "epub"),
                revision: file.readerRevision,
                expectedSize: file.size
            )
        }
    }

    @ViewBuilder
    private func bookButtons(_ detail: ItemDetail, file: MediaFile) -> some View {
        if BookReaderPolicy.canRead(file, onTelevision: false) {
            Button {
                openBook(detail, file: file)
            } label: {
                Label(Self.bookReadingLabel(detail, file: file), systemImage: "book.fill")
                    .font(.subheadline.weight(.semibold))
            }
            .buttonStyle(IOSDetailPrimaryActionButtonStyle())

            if BookReaderPolicy.canDownload(file, onTelevision: false) {
                mobileBookDownloadButton(detail: detail, file: file)
            }
        } else {
            Text("Cinema cannot read this book format on this device.")
                .font(.subheadline)
                .foregroundStyle(Palette.muted)
        }
    }

    private func toggleBookDownload(_ detail: ItemDetail, file: MediaFile) {
        let existing = bookDownloads.books.first { $0.fileId == file.id }
        if let existing, [.intent, .downloading].contains(existing.state) {
            Task { await bookDownloads.remove(existing) }
            return
        }
        guard !downloadBusy else { return }
        guard existing?.isPlayable != true else { return }
        downloadBusy = true
        actionError = nil
        Task {
            do {
                try await bookDownloads.queue(
                    itemId: detail.item.id,
                    file: file,
                    title: detail.item.title,
                    posterPath: detail.item.poster
                )
            } catch is CancellationError {
                // A second tap intentionally removed the in-flight intent.
            } catch {
                actionError = error.localizedDescription
            }
            downloadBusy = false
        }
    }

    @ViewBuilder
    private func mobileBookDownloadButton(detail: ItemDetail, file: MediaFile) -> some View {
        let existing = bookDownloads.books.first { $0.fileId == file.id }
        Button {
            toggleBookDownload(detail, file: file)
        } label: {
            Label(bookDownloadLabel(existing), systemImage: bookDownloadSymbol(existing))
                .lineLimit(1)
        }
        .buttonStyle(IOSDetailLabeledActionButtonStyle(selected: existing?.isPlayable == true))
        .disabled(existing?.isPlayable == true)
        .accessibilityLabel(bookDownloadLabel(existing))
    }

    private func bookDownloadLabel(_ book: OfflineBook?) -> String {
        guard let book else { return "Download" }
        switch book.state {
        case .intent: return "Queued — tap to cancel"
        case .downloading: return "Downloading — tap to cancel"
        case .downloaded: return "Downloaded"
        case .failed, .missing: return "Download again"
        }
    }

    private func bookDownloadSymbol(_ book: OfflineBook?) -> String {
        guard let book else { return "arrow.down.circle" }
        switch book.state {
        case .intent: return "clock"
        case .downloading: return "arrow.down.circle.fill"
        case .downloaded: return "checkmark.circle.fill"
        case .failed, .missing: return "arrow.clockwise.circle"
        }
    }

    static func bookReadingLabel(_ detail: ItemDetail, file: MediaFile) -> String {
        guard let reading = detail.reading, reading.fileId == file.id else { return "Read" }
        if reading.completed { return "Read again" }
        let percent = Int((min(1, max(0, reading.progression)) * 100).rounded())
        return percent > 0 ? "Resume reading · \(percent)%" : "Read"
    }

    private func mobileStartOverButton(
        item: Item,
        file: MediaFile,
        durationMs: Int
    ) -> some View {
        Button {
            play = Self.startOverContext(
                item: item,
                file: file,
                durationMs: durationMs,
                files: detail?.files ?? [],
                subtitle: playbackSubtitle(item),
                pendingSelection: pendingTrackSelection,
                pendingSelectionFileId: pendingTrackSelectionFileId
            )
        } label: {
            Label("Start over", systemImage: "arrow.counterclockwise")
                .font(.subheadline.weight(.semibold))
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 10).padding(.vertical, 8)
        }
        .buttonStyle(IOSDetailSecondaryActionButtonStyle(selected: false))
        .accessibilityLabel("Start over")
    }

    private func toggleDownload(_ detail: ItemDetail, file: MediaFile) {
        let existing = downloads.items.first { $0.fileId == file.id }
        guard !downloadBusy else { return }
        if let existing, existing.state == .paused {
            Task { await downloads.resume(existing) }
            return
        }
        if let existing,
           [.intent, .queued, .preparing, .readyToTransfer, .downloading]
           .contains(existing.state) {
            Task { await downloads.remove(existing) }
            return
        }
        guard existing?.isPlayable != true else { return }
        downloadBusy = true
        actionError = nil
        Task {
            do {
                // Markers are authored by the playback-decision seam, not
                // the browse DTO. Snapshot them while online so the
                // downloaded payload can still expose Skip Intro/Credits
                // after the server is unreachable.
                let markers = (try? await model.decision(fileId: file.id))?.markers ?? []
                try await downloads.queue(
                    itemId: detail.item.id,
                    fileId: file.id,
                    title: detail.item.title,
                    context: playbackSubtitle(detail.item),
                    durationMs: file.durationMs ?? detail.item.runtimeMs,
                    posterPath: detail.item.poster,
                    markers: markers
                )
            } catch {
                actionError = error.localizedDescription
            }
            downloadBusy = false
        }
    }

    @ViewBuilder
    private func mobileDownloadButton(
        detail: ItemDetail,
        file: MediaFile,
        grid: Bool = false
    ) -> some View {
        let existing = downloads.items.first { $0.fileId == file.id }
        let active = existing.map { item in
            ![OfflineState.failed, .missing].contains(item.state)
        } ?? false
        let button = Button {
            toggleDownload(detail, file: file)
        } label: {
            Label(downloadLabel(existing), systemImage: downloadSymbol(existing))
                .font(.subheadline.weight(.semibold))
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, grid ? 10 : 0)
                .padding(.vertical, grid ? 8 : 0)
        }
        if grid {
            button
                .buttonStyle(IOSDetailSecondaryActionButtonStyle(selected: active))
                .disabled(downloadBusy || existing?.isPlayable == true)
                .accessibilityLabel(downloadLabel(existing))
        } else {
            button
                .buttonStyle(IOSDetailLabeledActionButtonStyle(selected: active))
                .disabled(downloadBusy || existing?.isPlayable == true)
                .accessibilityLabel(downloadLabel(existing))
        }
    }

    private func downloadLabel(_ item: OfflineItem?) -> String {
        guard let item else { return "Download" }
        switch item.state {
        case .intent, .queued: return "Queued — tap to cancel"
        case .preparing: return "Preparing — tap to cancel"
        case .readyToTransfer, .downloading: return "Downloading — tap to cancel"
        case .downloaded: return "Downloaded"
        case .paused: return "Resume download"
        case .failed, .missing: return "Download again"
        }
    }

    private func downloadSymbol(_ item: OfflineItem?) -> String {
        guard let item else { return "arrow.down.circle" }
        switch item.state {
        case .downloaded: return "checkmark.circle.fill"
        case .intent, .queued, .preparing: return "clock"
        case .readyToTransfer, .downloading: return "arrow.down.circle.fill"
        case .paused: return "play.circle"
        case .failed, .missing: return "arrow.clockwise.circle"
        }
    }

    private func mobileWatchButton(_ detail: ItemDetail) -> some View {
        let watched = isWatched(detail.item)
        return Button {
            Task { await toggleWatched(detail.item, watched: watched) }
        } label: {
            Label(watched ? "Watched" : "Mark watched", systemImage: watched ? "checkmark.circle.fill" : "checkmark.circle")
                .font(.subheadline.weight(.semibold))
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 10).padding(.vertical, 8)
        }
        .buttonStyle(IOSDetailSecondaryActionButtonStyle(selected: watched))
        .disabled(watchBusy)
        .accessibilityLabel(watched ? "Mark unwatched" : "Mark watched")
    }
    #endif

    @ViewBuilder
    private func playbackActions(
        item: Item,
        file: MediaFile,
        durationMs: Int,
        resumeMs: Int,
        canResume: Bool
    ) -> some View {
        #if os(tvOS)
        HStack(spacing: 14) {
            resumeButton(item: item, file: file, durationMs: durationMs,
                         resumeMs: resumeMs, canResume: canResume)
                .fixedSize()
            if canResume {
                startOverButton(item: item, file: file, durationMs: durationMs)
            }
        }
        #else
        let actionLayout = horizontalSizeClass == .compact
            ? AnyLayout(VStackLayout(spacing: 10))
            : AnyLayout(HStackLayout(spacing: 14))

        actionLayout {
            resumeButton(item: item, file: file, durationMs: durationMs,
                         resumeMs: resumeMs, canResume: canResume)
            if canResume {
                startOverButton(item: item, file: file, durationMs: durationMs)
            }
        }
        .frame(maxWidth: .infinity)
        #endif
    }

    @ViewBuilder
    private func resumeButton(
        item: Item,
        file: MediaFile,
        durationMs: Int,
        resumeMs: Int,
        canResume: Bool
    ) -> some View {
        let action = {
            play = primaryPlayContext(
                item: item,
                file: file,
                durationMs: durationMs,
                resumeMs: resumeMs,
                canResume: canResume
            )
        }
        #if os(tvOS)
        // Encore's page already says how much is left, beside the progress line.
        Group {
            if encoreLayout {
                Button(action: action) { EncoreTVActionLabel(symbol: "play.fill", title: canResume ? "Resume" : "Play") }
                    .tvDetailAction(encore: true)
            } else {
                PrimaryButton(title: canResume ? "▶  Resume · \(formatTime(resumeMs))" : "▶  Play", action: action)
            }
        }
        .accessibilityIdentifier("detail:play")
        .focused($tvFocusedAction, equals: .primaryAction)
            .remoteControl("detail:play", label: canResume ? "Resume" : "Play", activate: action)
        #else
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: "play.fill")
                    .font(.system(size: 12, weight: .bold))
                Text(canResume ? "Resume" : "Play")
                if canResume {
                    Text(formatTime(resumeMs))
                        .font(.system(.caption, design: .monospaced).weight(.semibold))
                        .foregroundStyle(Palette.accentInk.opacity(Palette.textOpacity(0.72)))
                }
            }
            .font(.subheadline.weight(.semibold))
            .lineLimit(1)
        }
        .buttonStyle(IOSDetailPrimaryActionButtonStyle())
        .accessibilityLabel(canResume ? "Resume from \(formatTime(resumeMs))" : "Play")
        .remoteControl("detail:play", label: canResume ? "Resume" : "Play", activate: action)
        #endif
    }

    /// Resolve a season-card play through the same context builder and player
    /// cover as the episode detail page's primary Play / Resume action.
    private func playEpisodeFromSeason(_ summary: Item) {
        guard let attempt = episodePlayAttempt.begin(itemID: summary.id) else { return }
        actionError = nil
        let route = remoteNavigation.activeScope
        let context = remoteNavigation.context
        func current() -> Bool { remoteNavigation.activeScope == route && remoteNavigation.context.epoch == context.epoch && remoteNavigation.context.contextRevision == context.contextRevision }
        Task {
            defer { episodePlayAttempt.finish(attempt) }
            do {
                let loaded = try await model.itemDetail(summary.id)
                guard current(), !Task.isCancelled else { return }
                let item = loaded.item
                let resumeMs = item.watch?.positionMs ?? summary.watch?.positionMs ?? 0
                guard let file = Self.playbackFile(in: loaded, positionMs: resumeMs) else {
                    actionError = "This episode has no playable file."
                    return
                }
                let durationMs = file.durationMs ?? item.runtimeMs ?? summary.runtimeMs ?? 0
                let canResume = AppModel.resumableStartMs(
                    positionMs: resumeMs,
                    durationMs: durationMs
                ) > 0
                play = primaryPlayContext(
                    item: item,
                    file: file,
                    durationMs: durationMs,
                    resumeMs: resumeMs,
                    canResume: canResume
                )
            } catch {
                guard current(), !Task.isCancelled else { return }
                actionError = (error as? LocalizedError)?.errorDescription
                    ?? error.localizedDescription
            }
        }
    }

    private func primaryPlayContext(
        item: Item,
        file: MediaFile,
        durationMs: Int,
        resumeMs: Int,
        canResume: Bool
    ) -> PlayContext {
        let partOffset = item.isAudiobook ? (file.partOffsetMs ?? 0) : 0
        return PlayContext(
            itemId: item.id,
            fileId: file.id,
            startMs: canResume
                ? AudiobookTimeline.localPosition(
                    globalPositionMs: resumeMs,
                    partOffsetMs: partOffset
                )
                : 0,
            durationMs: file.durationMs ?? durationMs,
            progressOffsetMs: partOffset,
            itemDurationMs: item.isAudiobook ? durationMs : nil,
            title: item.title,
            subtitle: playbackSubtitle(item),
            year: item.year,
            airDate: item.airDate,
            overview: item.overview,
            selection: trackSelection(for: file)
        )
    }

    private func startOverButton(item: Item, file: MediaFile, durationMs: Int) -> some View {
        let action = {
            play = Self.startOverContext(
                item: item,
                file: file,
                durationMs: durationMs,
                files: detail?.files ?? [],
                subtitle: playbackSubtitle(item),
                pendingSelection: pendingTrackSelection,
                pendingSelectionFileId: pendingTrackSelectionFileId
            )

        }
        return Button(action: action) {
            #if os(tvOS)
            if encoreLayout { EncoreTVActionLabel(symbol: nil, title: "Start over") }
            else { Text("Start over").font(.system(size: 26, weight: .medium)) }
            #else
            Label("Start over", systemImage: "arrow.counterclockwise")
                .font(.subheadline.weight(.semibold))
                .lineLimit(1)
            #endif
        }
        .remoteControl("detail:start-over", label: "Start over", activate: action)
        #if os(tvOS)
        .tvDetailAction(encore: encoreLayout)
        #else
        .buttonStyle(IOSDetailSecondaryActionButtonStyle(selected: false))
        #endif
    }

    static func tvTimeLeftLabel(positionMs: Int, durationMs: Int) -> String {
        tvRuntimeLabel(max(0, durationMs - positionMs)) + " left"
    }

    private func metaLine(_ item: Item, durationMs: Int?) -> String {
        var parts: [String] = []
        if item.kind == "episode" {
            if let show = item.showTitle { parts.append(show) }
            if let s = item.seasonNumber, let e = item.episodeNumber { parts.append("S\(s) · E\(e)") }
        }
        if let y = item.year { parts.append(String(y)) }
        if let d = durationMs, d > 0 { parts.append(formatTime(d)) }
        return parts.joined(separator: "   ·   ")
    }

    private func playbackSubtitle(_ item: Item) -> String? {
        guard item.kind == "episode" else { return nil }
        var parts: [String] = []
        if let show = item.showTitle, !show.isEmpty { parts.append(show) }
        if let season = item.seasonNumber, let episode = item.episodeNumber {
            parts.append("S\(season) E\(episode)")
        }
        return parts.isEmpty ? nil : parts.joined(separator: "  ·  ")
    }

    // MARK: Binge

    /// The show whose binge this page shows: the show itself, or the parent
    /// show of a regular season or episode. Films and specials have none.
    static func bingeShowId(_ detail: ItemDetail) -> Int? {
        let item = detail.item
        if item.kind == "show" { return item.id }
        guard item.kind == "season" || item.kind == "episode", (item.seasonNumber ?? 0) > 0 else { return nil }
        return detail.ancestors?.first(where: { $0.kind == "show" })?.id
    }

    private func pollBinge() async {
        let showId = detail.flatMap(Self.bingeShowId)
        binge.bind(showId: showId, userId: model.userId, api: { model.requireAPI() },
                   authFailure: { _ = model.noteAuthFailure($0) })
        guard showId != nil, bingeScenePhase == .active else { return }
        await binge.poll()
    }

    /// The strip, on a show page and a regular season page.
    @ViewBuilder
    private func bingeStrip(_ detail: ItemDetail) -> some View {
        let item = detail.item
        if item.kind == "show" || (item.kind == "season" && (item.seasonNumber ?? 0) > 0) {
            BingeStrip(binge: binge, showTitle: bingeShowTitle(detail), dialogBusy: bingeDialogs.busy) { openBinge($0) }
        }
    }

    private func bingeShowTitle(_ detail: ItemDetail) -> String {
        detail.item.kind == "show" ? detail.item.title : (detail.ancestors?.first(where: { $0.kind == "show" })?.title ?? "")
    }

    private func bingeEpisodeBadge(_ episode: Item) -> BingeBadge? {
        guard episode.kind == "episode", let season = episode.seasonNumber, let number = episode.episodeNumber else { return nil }
        return bingeBadge(binge.status, season: season, episode: number, itemId: episode.id, people: binge.people)
    }

    /// The strip's (or an episode's Skip) remote keys, in reading order.
    private func bingeRemoteKeys(_ detail: ItemDetail) -> [String] {
        let item = detail.item
        if item.kind == "episode" {
            #if os(tvOS)
            return []
            #else
            if bingeSkipped(binge.status, itemId: item.id) { return ["binge:unskip"] }
            return bingeCanSkip(binge.status, binge.viewer) ? ["binge:skip"] : []
            #endif
        }
        guard item.kind == "show" || (item.kind == "season" && (item.seasonNumber ?? 0) > 0) else { return [] }
        return BingeStripContent.make(binge.status, viewer: binge.viewer, people: binge.people,
                                      showTitle: bingeShowTitle(detail), now: Int(Date().timeIntervalSince1970)).keys
    }

    private func openBinge(_ request: BingeDialogRequest) {
        bingeDialogs.open(request, scope: "item:\(itemId):binge", navigation: remoteNavigation)
    }

    /// A dialog's result, said in the strip, and the re-read it waits for:
    /// the page keeps its binge controls disabled until the re-read lands.
    /// The dialog may already be closed; the page still is the place.
    private static func bingeDialogSettled(_ outcome: BingeDialogOutcome, binge: BingeShowModel) async {
        switch outcome {
        case .done(let message):
            if let message { binge.say(message, isError: false) } else { binge.notice = nil }
        case .refused(let text):
            binge.say(text, isError: true)
        case .reread:
            break
        }
        await binge.refresh()
    }

    private func childrenHeading(_ kind: String) -> String {
        switch kind {
        case "show": return "Seasons"
        case "season": return "Episodes"
        default: return "Contents"
        }
    }
}

/// Loading ownership ends independently from permission to publish playback.
/// An old completion cannot clear a newer episode's loading marker.
struct EpisodePlayAttempt {
    private(set) var itemID: Int?
    private var token: UUID?
    mutating func begin(itemID: Int) -> UUID? {
        guard token == nil else { return nil }
        let id = UUID(); token = id; self.itemID = itemID
        return id
    }
    mutating func finish(_ id: UUID) {
        guard token == id else { return }
        token = nil; itemID = nil
    }
}

extension DetailView {
    /// Said wherever a chosen file cannot be played, on every layout.
    static let unavailableFileNotice = "This file is unavailable. Choose another version or check its library location."
}

// MARK: - One selection line (Marquee television, Encore everywhere)

/// The one selection line: current audio, subtitles and version on one control.
struct MarqueeSelectionPart: Hashable {
    let label: String
    let value: String
}

extension DetailView {
    static func marqueeHasSelection(_ file: MediaFile, files: [MediaFile]) -> Bool {
        TrackFacts.audioRows(file).count > 1 || !TrackFacts.subtitleRows(file).isEmpty || files.count > 1
    }

    static func marqueeVersionLabel(_ file: MediaFile, files: [MediaFile]) -> String {
        let resolution = resolutionLabel(width: file.width, height: file.height) ?? "Version"
        guard files.count > 1, let index = files.firstIndex(where: { $0.id == file.id }) else { return resolution }
        return "\(resolution) · \(index + 1) of \(files.count)"
    }

    private func marqueeSelectionParts(_ file: MediaFile, files: [MediaFile]) -> [MarqueeSelectionPart] {
        let chosen = trackSelection(for: file)
        var parts = [
            MarqueeSelectionPart(label: "Audio", value: TrackFacts.audioButtonValue(file, chosen: chosen.audioIndex)),
            MarqueeSelectionPart(label: "Subtitles", value: TrackFacts.subtitleButtonValue(file, chosen: chosen.subtitleIndex))
        ]
        if files.count > 1 {
            parts.append(MarqueeSelectionPart(label: "Version", value: Self.marqueeVersionLabel(file, files: files)))
        }
        return parts
    }

    /// An episode's season, whose episodes its page lists.
    fileprivate var seasonToShow: Int? {
        guard encoreLayout, let detail else { return nil }
        #if os(iOS)
        if detail.item.kind == "show" {
            // While the next episode is being looked up, the season on screen
            // stays there.
            return pickedSeason ?? (resolvingSeries ? season?.item.id : EncoreEpisodes.season(in: detail.seasons, next: seriesPlayback))
        }
        #endif
        guard detail.item.kind == "episode" else { return nil }
        return detail.ancestors?.last(where: { $0.kind == "season" })?.id
    }

    /// The version says what it is; a number only when that would not tell two apart.
    private func encoreSelectionParts(_ file: MediaFile, files: [MediaFile]) -> [MarqueeSelectionPart] {
        marqueeSelectionParts(file, files: files).map { part in
            guard part.label == "Version" else { return part }
            let names = files.map { resolutionLabel(width: $0.width, height: $0.height) }
            guard let own = resolutionLabel(width: file.width, height: file.height), names.filter({ $0 == own }).count == 1 else { return part }
            return MarqueeSelectionPart(label: part.label, value: own)
        }
    }

    /// The selection line's panel: one segment for each thing there is to choose.
    private func openEncoreTracks(_ detail: ItemDetail, file: MediaFile, initial: String? = nil) {
        let files = detail.files ?? []
        var tabs: [EncorePanelTabs.Tab] = []
        if TrackFacts.audioRows(file).count > 1 { tabs.append(.init(id: "audio", label: "Audio")) }
        if !TrackFacts.subtitleRows(file).isEmpty { tabs.append(.init(id: "subtitles", label: "Subtitles")) }
        if files.count > 1 { tabs.append(.init(id: "version", label: "Version")) }
        guard let first = tabs.first else { return }
        func choices(_ id: String) -> [RemoteChoice] {
            switch id {
            case "audio": return encoreTrackChoices(file, subtitles: false)
            case "subtitles": return encoreTrackChoices(file, subtitles: true)
            default: return files.map { version in
                let facts = EncoreTitleFacts.versionPills(detail.item, file: version).joined(separator: " · ")
                let name = version.filename ?? "Version \(version.id)"
                return RemoteChoice(id: String(version.id), label: facts.isEmpty ? name : facts, selected: version.id == file.id,
                                    detail: EncoreTitleFacts.versionDetail(version)) { selectedMediaFileID = version.id }
            }
            }
        }
        func show(_ id: String) {
            guard let source = remoteChoiceSource else { return }
            remoteChoices = guarded(choices(id), source: source)
            remoteChoiceTabs = tabs.count > 1 ? EncorePanelTabs(tabs: tabs, selected: id, select: show) : nil
        }
        showPreplayChoices(title: tabs.count == 1 ? first.label : "Audio and subtitles", opener: "detail:selection", choices: [])
        show(initial.flatMap { id in tabs.first { $0.id == id }?.id } ?? first.id)
    }

    /// The same choices, named on one line and described on the next.
    private func encoreTrackChoices(_ file: MediaFile, subtitles: Bool) -> [RemoteChoice] {
        let automatic = subtitles ? TrackFacts.subtitleButtonValue(file, chosen: nil) : TrackFacts.audioButtonValue(file, chosen: nil)
        return trackChoices(file, subtitles: subtitles).map { choice in
            if choice.id == "default" {
                return RemoteChoice(id: choice.id, label: choice.label, selected: choice.selected, detail: automatic == "Default" ? nil : automatic, choose: choice.choose)
            }
            let parts = choice.label.components(separatedBy: " · ")
            return RemoteChoice(id: choice.id, label: parts[0], selected: choice.selected,
                                detail: parts.count > 1 ? parts.dropFirst().joined(separator: " · ") : nil, choose: choice.choose)
        }
    }

    private func encoreFile(_ detail: ItemDetail) -> MediaFile? {
        guard detail.item.isPlayable, !detail.item.isBook else { return nil }
        return (detail.files ?? []).first { $0.id == selectedMediaFileID }
            ?? Self.playbackFile(in: detail, positionMs: detail.item.watch?.positionMs ?? 0)
    }

    fileprivate func encoreFactRows(_ detail: ItemDetail) -> [TrackFacts.FactRow] {
        encoreFile(detail).map(TrackFacts.mediaFactRows) ?? []
    }

}

#if os(tvOS)
// MARK: - Marquee (tv-detail.html; focus map on MarqueeTVDetailLayout)

extension DetailView {
    /// One control, the existing pickers: a single applicable choice opens
    /// directly; otherwise a short panel names each and opens the one chosen.
    private func openMarqueeSelection(_ detail: ItemDetail, file: MediaFile) {
        let files = detail.files ?? []
        let audio = TrackFacts.audioRows(file).count > 1
        let subtitles = !TrackFacts.subtitleRows(file).isEmpty
        let versions = files.count > 1
        switch (audio, subtitles, versions) {
        case (true, false, false): openPreplayTracks(file, subtitles: false, opener: "detail:selection")
        case (false, true, false): openPreplayTracks(file, subtitles: true, opener: "detail:selection")
        case (false, false, true): openPreplayVersions(detail, opener: "detail:selection")
        default:
            let chosen = trackSelection(for: file)
            var choices: [RemoteChoice] = []
            if audio {
                choices.append(RemoteChoice(id: "audio", label: "Audio", selected: false,
                    detail: TrackFacts.audioButtonValue(file, chosen: chosen.audioIndex)) {
                    pendingDetailPanel = .audio(fileId: file.id)
                })
            }
            if subtitles {
                choices.append(RemoteChoice(id: "subtitles", label: "Subtitles", selected: false,
                    detail: TrackFacts.subtitleButtonValue(file, chosen: chosen.subtitleIndex)) {
                    pendingDetailPanel = .subtitles(fileId: file.id)
                })
            }
            if versions {
                choices.append(RemoteChoice(id: "version", label: "Version", selected: false,
                    detail: Self.marqueeVersionLabel(file, files: files)) {
                    pendingDetailPanel = .version
                })
            }
            showPreplayChoices(title: "Playback choices", opener: "detail:selection", choices: choices)
        }
    }

    @ViewBuilder
    private func titleActions(_ detail: ItemDetail, file: MediaFile?, durationMs: Int, resumeMs: Int, canResume: Bool) -> some View {
        let item = detail.item
        let series = Self.presentation(kind: item.kind, compact: false) == .tvSeries
        if series {
            if let seriesPlayback {
                seriesPlaybackButton(seriesPlayback).fixedSize()
            } else if resolvingSeries {
                ProgressView().tint(Palette.accent)
            }
        } else if let file, item.isPlayable {
            resumeButton(item: item, file: file, durationMs: durationMs,
                         resumeMs: resumeMs, canResume: canResume)
                .fixedSize()
            if canResume {
                startOverButton(item: item, file: file, durationMs: durationMs).fixedSize()
            }
        }
        watchlistButton(item)
        moreButton(detail)
    }

    @ViewBuilder
    private func titleNotice(_ detail: ItemDetail, file: MediaFile?) -> some View {
        let item = detail.item
        // Owed before pressing Play, so on the first screen: an action
        // error, an unplayable file, and the cost of the chosen tracks.
        if let actionError, !actionError.isEmpty {
            Text(actionError)
                .font(.system(size: MarqueeTVMetrics.secondary))
                .foregroundStyle(Palette.accent)
                .lineLimit(2)
        }
        if item.kind == "episode" { BingeEpisodeStatus(binge: binge, itemId: item.id) }
        if let file, item.isPlayable, !item.isBook {
            if file.available == false {
                Text(Self.unavailableFileNotice)
                    .font(.system(size: MarqueeTVMetrics.secondary))
                    .foregroundStyle(Palette.accent)
                    .lineLimit(2)
            }
            tvCostNotice(file)
        }
    }

    // MARK: Encore

    @ViewBuilder private func encoreRows(_ detail: ItemDetail) -> some View {
        let item = detail.item
        audiobookContents(detail)
        if let editions = detail.editions, !editions.isEmpty { MediaRow(title: "Other editions", items: editions) }
        bingeStrip(detail)
        if let siblings = season?.children, !siblings.isEmpty {
            EncoreTVEpisodeRail(episodes: siblings, season: season?.item.title, current: item.id,
                                openCurrent: { remoteNavigation.focusControl(scope: "item:\(itemId)", key: "detail:play") }, badge: bingeEpisodeBadge)
        }
        if let children = detail.children, !children.isEmpty {
            if item.kind == "season" {
                EncoreTVEpisodeRail(episodes: children, current: seriesPlayback?.itemId, badge: bingeEpisodeBadge)
            } else {
                MediaRow(title: childrenHeading(item.kind), remoteShelf: "detail:children", items: children)
            }
        }
        tagsSection(item).focusSection()
    }

    @ViewBuilder fileprivate var factsPanel: some View {
        if let detail {
            EncoreTVFactsPanel(scope: "item:\(itemId):facts", rows: encoreFactRows(detail)) {
                ratingsRow.padding(.horizontal, 24)
                if let file = encoreFile(detail), let picture = pictureOutlook(for: file) {
                    // The job has its own page, shown once this panel has gone.
                    PictureRowView(outlook: picture, busy: pictureBusy, prepare: { preparePicture(file) }, openJob: { id in
                        pendingDetailPanel = .job(id)
                        remoteNavigation.closeModal()
                    })
                    .padding(.horizontal, 24)
                }
            }
        }
    }

    @ViewBuilder
    func marqueeTVContent(_ detail: ItemDetail) -> some View {
        let item = detail.item
        let series = Self.presentation(kind: item.kind, compact: false) == .tvSeries
        let files = detail.files ?? []
        let resumeMs = item.watch?.positionMs ?? 0
        let resumeFile = Self.playbackFile(in: detail, positionMs: resumeMs)
        let durationMs = item.isAudiobook ? (item.runtimeMs ?? resumeFile?.durationMs) : (resumeFile?.durationMs ?? item.runtimeMs)
        let nearlyDone = (durationMs ?? 0) > 0 && Double(resumeMs) > Double(durationMs ?? 0) * 0.95
        let canResume = !series && resumeMs > 3000 && !nearlyDone
        let file: MediaFile? = series ? nil
            : (files.first(where: { $0.id == selectedMediaFileID }) ?? Self.playbackFile(in: detail, positionMs: canResume ? resumeMs : 0))
        let badges = Self.tvPlayableBadges(item, file: file, durationMs: series ? nil : durationMs)
        let preparation = series ? nil : tvStartupPreparation(
            item: item, file: file, durationMs: durationMs ?? 0, resumeMs: resumeMs, canResume: canResume)
        let progress: MarqueeProgress? = canResume && (durationMs ?? 0) > 0
            ? MarqueeProgress(fraction: min(1, max(0, Double(resumeMs) / Double(durationMs ?? 1))),
                              label: Self.tvTimeLeftLabel(positionMs: resumeMs, durationMs: durationMs ?? 0))
            : nil

        Group {
        if encoreLayout {
            EncoreTVDetailLayout(
                ancestors: detail.ancestors ?? [],
                ancestorsTakeFocus: marqueeLinksTakeFocus,
                title: item.kind == "season" ? (tvSeriesEyebrow(detail) ?? item.title) : EncoreTitleFacts.heading(item),
                logo: item.logo ?? detail.ancestors?.first(where: { $0.kind == "show" })?.logo,
                metadata: [series && item.kind == "season" ? item.title : EncoreTitleFacts.episodeLine(item) ?? "",
                           series ? tvSeriesMeta(item, childCount: (detail.children ?? []).count)
                               : EncoreTitleFacts.metadata(item, durationMs: durationMs)]
                    .filter { !$0.isEmpty }.joined(separator: " · "),
                pills: series ? [] : EncoreTitleFacts.pills(item, file: file), sourceFormat: file?.hdrFormat,
                synopsis: item.overview,
                progress: progress,
                artwork: item.backdrop ?? detail.ancestors?.last(where: { $0.backdrop != nil })?.backdrop,
                actions: { titleActions(detail, file: file, durationMs: durationMs ?? 0, resumeMs: resumeMs, canResume: canResume) },
                selection: {
                    if let file, item.isPlayable, !item.isBook, Self.marqueeHasSelection(file, files: files) {
                        let open = { openEncoreTracks(detail, file: file) }
                        EncoreTVSelectionLine(parts: encoreSelectionParts(file, files: files), action: open)
                            .remoteControl("detail:selection", label: "Choose audio, subtitles and version", activate: open)
                    }
                },
                notice: { titleNotice(detail, file: file) },
                rows: { encoreRows(detail) }
            )
        } else {
            MarqueeTVDetailLayout(
                ancestors: detail.ancestors ?? [],
                ancestorsTakeFocus: marqueeLinksTakeFocus,
                eyebrow: series ? tvSeriesEyebrow(detail) : (item.kind == "episode" ? tvPlayableEyebrow(detail) : nil),
                title: item.title,
                logo: item.logo,
                metadata: series ? tvSeriesMeta(item, childCount: (detail.children ?? []).count)
                    : MarqueeQualityPills.metadataLine(from: badges),
                pills: MarqueeQualityPills.pills(from: badges),
                synopsis: item.overview,
                progress: progress,
                background: { MarqueeTVDetailBackdrop(path: item.backdrop ?? item.poster) },
                actions: { titleActions(detail, file: file, durationMs: durationMs ?? 0, resumeMs: resumeMs, canResume: canResume) },
                selection: {
                    if let file, item.isPlayable, !item.isBook, Self.marqueeHasSelection(file, files: files) {
                        MarqueeTVSelectionLine(parts: marqueeSelectionParts(file, files: files)) {
                            openMarqueeSelection(detail, file: file)
                        }
                        .remoteControl("detail:selection", label: "Choose audio, subtitles and version") {
                            openMarqueeSelection(detail, file: file)
                        }
                    }
                },
                notice: { titleNotice(detail, file: file) },
                rows: {
                    audiobookContents(detail)
                    if let editions = detail.editions, !editions.isEmpty {
                        MediaRow(title: "Other editions", items: editions)
                    }
                    bingeStrip(detail)
                    if let children = detail.children, !children.isEmpty {
                        MediaRow(
                            title: childrenHeading(item.kind),
                            remoteShelf: "detail:children",
                            items: children,
                            style: Self.seriesChildStyle(for: item.kind),
                            startingEpisodeID: startingEpisodeID,
                            onPlayEpisode: playEpisodeFromSeason,
                        episodeBadge: bingeEpisodeBadge
                        )
                    }
                },
                info: {
                    if let file, item.isPlayable, !item.isBook {
                        let rows = TrackFacts.mediaFactRows(file)
                        MarqueeTVInfoSection {
                            // Read-only facts in one focusable block; the File row
                            // joins them so nothing read-only sits after a control.
                            FactRowsView(rows: rows.filter { $0.label != "File" })
                            let stored = rows.filter { $0.label == "File" }
                            if !stored.isEmpty {
                                HairlineDivider()
                                FactRowsView(rows: stored)
                            }
                            ratingsRow
                        } controls: {
                            if let picture = pictureOutlook(for: file) {
                                PictureRowView(outlook: picture, busy: pictureBusy, prepare: { preparePicture(file) },
                                               openJob: { workJob = EnhancementJobRef(id: $0) })
                            }
                            tagsSection(item)
                        }
                        .frame(maxWidth: 1500, alignment: .leading)
                    } else if annotations?.ratings?.isEmpty == false {
                        // A show, or a title with no file yet, has no media facts,
                        // but its scores and tags are still its own.
                        MarqueeTVInfoSection { ratingsRow } controls: { tagsSection(item) }
                            .frame(maxWidth: 1500, alignment: .leading)
                    } else {
                        tagsSection(item).focusSection()
                    }
                }
            )
        }
        }
        .task(id: hasClaimedTVFocus) {
            // tvOS places focus when the push finishes, after the page's own
            // claim, and takes the topmost control: that must be Play, not the
            // show's link. A page without Play never reports it, hence the limit.
            guard hasClaimedTVFocus, !marqueeLinksTakeFocus else { return }
            for _ in 0..<20 where tvFocusedAction == nil {
                try? await Task.sleep(for: .milliseconds(50))
            }
            if !Task.isCancelled { marqueeLinksTakeFocus = true }
        }
        .padding(.bottom, 60)
        .background {
            if !series, model.displayAwareAuto, tvScenePhase == .active {
                TVFullscreenTargetProbe { target in
                    if tvFullscreenTarget != target { tvFullscreenTarget = target }
                }
            }
        }
        .task(id: preparation) {
            await preparation?.run(using: model)
        }
    }
}
#endif

#if os(iOS)
// MARK: - Marquee iPhone item page (phone-detail.html)

extension DetailView {
    /// The file the Marquee phone page shows and plays: the same choice as
    /// the calm page, including its last resort, the first file.
    static func marqueePhoneFile(in detail: ItemDetail, selectedID: Int?) -> MediaFile? {
        let files = detail.files ?? []
        return files.first(where: { $0.id == selectedID })
            ?? playbackFile(in: detail, positionMs: detail.item.watch?.positionMs ?? 0)
            ?? files.first
    }

    /// The TV hierarchy in one column: artwork, title, one metadata line,
    /// pills, a full-width accent Resume, the other actions, the track
    /// choices, the synopsis, then media facts. Every control is the one the
    /// calm page uses; only their order and the primary button differ.
    func marqueePhoneContent(_ detail: ItemDetail) -> some View {
        let item = detail.item
        let files = detail.files ?? []
        let file = Self.marqueePhoneFile(in: detail, selectedID: selectedMediaFileID)
        let resume = item.watch?.watched == true ? 0 : (item.watch?.positionMs ?? 0)
        let duration = file?.durationMs ?? item.runtimeMs ?? 0
        let canResume = resume > 3000
        let badges = Self.itemMetadataBadges(item, file: file, durationMs: duration, includeSeries: true)
        return VStack(alignment: .leading, spacing: 0) {
            AuthImage(path: item.backdrop ?? item.poster, contentMode: .fill)
                .frame(maxWidth: .infinity)
                .aspectRatio(16 / 9, contentMode: .fit)
                .clipped()
                .overlay {
                    LinearGradient(colors: [Palette.bg.opacity(0), Palette.bg], startPoint: .center, endPoint: .bottom)
                }
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 16) {
                if let ancestors = detail.ancestors, !ancestors.isEmpty { DetailBreadcrumb(ancestors: ancestors) }
                VStack(alignment: .leading, spacing: 8) {
                    DetailTitle(title: item.title, logo: item.logo, size: TitleLogoSize.compact) {
                        Text(item.title)
                            .font(.largeTitle.bold())
                            .foregroundStyle(Palette.onBg)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    let metadata = MarqueeQualityPills.metadataLine(from: badges)
                    if !metadata.isEmpty {
                        Text(metadata).font(.subheadline).foregroundStyle(Palette.muted)
                    }
                    let pills = MarqueeQualityPills.pills(from: badges)
                    if !pills.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            MarqueePillRow(pills: pills, fontSize: 13)
                        }
                    }
                }
                if let file, file.available != false, item.isPlayable {
                    let action = {
                        play = primaryPlayContext(item: item, file: file, durationMs: duration,
                                                  resumeMs: resume, canResume: canResume)
                    }
                    Button(action: action) {
                        HStack(spacing: 8) {
                            Image(systemName: "play.fill")
                            Text(canResume ? "Resume" : "Play")
                            if canResume {
                                Text("· " + Self.compactRuntimeLabel(max(0, duration - resume)) + " left")
                                    .fontWeight(.medium)
                            }
                        }
                        .font(.headline)
                        .foregroundStyle(Palette.onAccent)
                        .frame(maxWidth: .infinity, minHeight: 50)
                        .background(Palette.accentFill, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                        .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(canResume ? "Resume from \(formatTime(resume))" : "Play")
                    .accessibilityIdentifier("marquee-primary-play")
                    .remoteControl("detail:play", label: canResume ? "Resume" : "Play", activate: action)
                } else if let file, file.available == false {
                    // Where Play would be, so the viewer is told before anything else.
                    Text(Self.unavailableFileNotice)
                        .font(.callout)
                        .foregroundStyle(Palette.accent)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("marquee-file-unavailable")
                        .marqueeProbe("marquee-file-unavailable")
                }
                mobileSecondaryActions(detail, file: file, durationMs: duration, canResume: canResume)
                listButtons(item)
                trackChoiceRow(item: item, file: file)
                if let actionError { Text(actionError).font(.callout).foregroundStyle(Palette.accent) }
                if item.kind == "episode" { BingeSkipControl(binge: binge, itemId: item.id) }
                if let overview = item.overview, !overview.isEmpty {
                    Text(overview)
                        .font(.body)
                        .foregroundStyle(Palette.onBg.opacity(0.9))
                        .fixedSize(horizontal: false, vertical: true)
                }
                ratingsRow
                tagsSection(item)
                if let file {
                    VStack(alignment: .leading, spacing: 12) {
                        HairlineDivider()
                        Text("Info").font(.headline).foregroundStyle(Palette.onBg)
                        if files.count > 1 {
                            VersionChoiceList(files: files, selectedID: file.id) { selectedMediaFileID = $0 }
                        }
                        TrackChoiceCostNotice(file: file, selection: trackSelection(for: file))
                        FactRowsView(rows: Self.episodeMediaInfoRows(file))
                        if let outlook = pictureOutlook(for: file) {
                            PictureRowView(outlook: outlook, busy: pictureBusy, prepare: { preparePicture(file) },
                                           openJob: { workJob = EnhancementJobRef(id: $0) })
                        }
                        // The calm page's Preparation and Diagnostics rows.
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Preparation").font(.caption).foregroundStyle(Palette.muted)
                            Text(file.preparationSummary).font(.callout)
                            if let reason = file.vodIndexRefusal { Text(reason).font(.caption).foregroundStyle(Palette.muted) }
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Diagnostics").font(.caption).foregroundStyle(Palette.muted)
                            Text(file.videoCodec == nil ? "Media metadata has not been read yet." : "Media metadata available.").font(.callout)
                        }
                    }
                }
            }
            .pageMargin()
            .padding(.bottom, 32)
        }
    }
}

// MARK: - Encore on iPhone and iPad (arrangements in EncoreTouchDetail.swift)

private extension ItemDetail {
    var seasons: [Item] { (children ?? []).filter { $0.kind == "season" } }
}

private struct SeasonKey: Hashable { let id: Int?; let attempt: Int; let watched: Int? }

extension DetailView {
    /// What the page plays and how far into it the viewer is.
    private struct Playing {
        let file: MediaFile?
        let resumeMs: Int
        let durationMs: Int
        var canResume: Bool { resumeMs > 3000 }
    }

    private func playing(_ detail: ItemDetail) -> Playing {
        let item = detail.item
        guard !Self.isSeries(item) else { return Playing(file: nil, resumeMs: 0, durationMs: 0) }
        let file = Self.marqueePhoneFile(in: detail, selectedID: selectedMediaFileID)
        let duration = (item.isAudiobook ? item.runtimeMs ?? file?.durationMs : file?.durationMs ?? item.runtimeMs) ?? 0
        let start = shelfStyle.wide && !item.isBook && !item.isAudiobook ? EncoreViewing(item, durationMs: duration).position
            : item.watch?.watched == true ? 0 : (item.watch?.positionMs ?? 0)
        return Playing(file: file, resumeMs: start, durationMs: duration)
    }

    private static func isSeries(_ item: Item) -> Bool { item.kind == "show" || item.kind == "season" }

    /// The show a season's page belongs to, whose other seasons it offers.
    private var seasonPageShow: Int? {
        guard encoreLayout, let detail, detail.item.kind == "season" else { return nil }
        return detail.ancestors?.last { $0.kind == "show" }?.id
    }

    private func loadSeason() async {
        guard let id = seasonToShow else {
            if !resolvingSeries { season = nil }
            return
        }
        seasonFailed = false
        if season?.item.id != id { season = nil }
        do {
            let loaded = try await model.itemDetail(id)
            if !Task.isCancelled { season = loaded }
        } catch {
            if !Task.isCancelled, season == nil { seasonFailed = true }
        }
    }

    /// A season's page is that season; on a show's page it is one part.
    private func retrySeason(_ detail: ItemDetail) {
        if detail.item.kind == "season" { loadAttempt += 1 } else { seasonAttempt += 1 }
    }

    // MARK: Pinned controls

    /// Back, and on a phone More, stay over the page as it scrolls.
    private var encorePinnedButtons: some View {
        HStack {
            Button { dismiss() } label: { EncoreRoundLabel(symbol: "chevron.left", selected: false) }
                .buttonStyle(.plain)
                .accessibilityLabel("Back")
                .accessibilityIdentifier("encore-back")
            Spacer()
            if !shelfStyle.wide, let detail { EncoreMoreButton(action: { openEncoreMore(detail) }, round: true) }
        }
        .pageMargin()
        .padding(.top, 4)
    }

    // MARK: Actions

    private func encoreActions(_ detail: ItemDetail) -> [EncoreDetailAction] {
        let item = detail.item
        let now = playing(detail)
        var actions: [EncoreDetailAction] = []
        if let file = now.file, file.available != false, item.isPlayable, now.canResume {
            actions.append(EncoreDetailAction(id: "start-over", label: "Start over", symbol: "arrow.counterclockwise") {
                play = Self.startOverContext(item: item, file: file, durationMs: now.durationMs, files: detail.files ?? [],
                                             subtitle: playbackSubtitle(item), pendingSelection: pendingTrackSelection,
                                             pendingSelectionFileId: pendingTrackSelectionFileId)
            })
        } else if Self.isSeries(item), let next = seriesPlayback, next.startMs > 0 {
            actions.append(EncoreDetailAction(id: "start-over", label: "Start over", full: "Start the episode over", symbol: "arrow.counterclockwise") {
                play = PlayContext(itemId: next.itemId, fileId: next.fileId, startMs: 0, durationMs: next.durationMs, title: next.title,
                                   subtitle: next.subtitle, year: next.year, airDate: next.airDate, overview: next.overview)
            })
        }
        if let current = annotations, item.kind == "movie" || item.kind == "show" {
            let on = current.watchlist == true
            actions.append(EncoreDetailAction(id: "watchlist", label: "Watchlist", full: on ? "Remove from watchlist" : "Add to watchlist",
                                              symbol: on ? "checkmark" : "plus", enabled: !listBusy.contains("watchlist")) {
                toggleList(item, list: "watchlist", on: on)
            })
        }
        if let file = now.file, file.available != false, item.isPlayable, !item.isAudiobook {
            let existing = downloads.items.first { $0.fileId == file.id }
            actions.append(EncoreDetailAction(id: "download", label: Self.shortDownloadLabel(existing), full: downloadLabel(existing),
                                              symbol: existing == nil ? "arrow.down.to.line" : downloadSymbol(existing),
                                              enabled: !downloadBusy && existing?.isPlayable != true) { toggleDownload(detail, file: file) })
        } else if let file = now.file, item.isBook, BookReaderPolicy.canDownload(file, onTelevision: false) {
            let existing = bookDownloads.books.first { $0.fileId == file.id }
            actions.append(EncoreDetailAction(id: "download", label: existing?.isPlayable == true ? "Downloaded" : (existing == nil ? "Download" : "Downloading"),
                                              full: bookDownloadLabel(existing), symbol: existing == nil ? "arrow.down.to.line" : bookDownloadSymbol(existing),
                                              enabled: existing?.isPlayable != true) { toggleBookDownload(detail, file: file) })
        }
        if !item.isBook {
            let watched = isWatched(item)
            actions.append(EncoreDetailAction(id: "watched", label: watched ? "Watched" : "Mark watched", tight: watched ? "Watched" : "Unwatched", full: watched ? "Mark as unwatched" : "Mark as watched",
                                              symbol: watched ? "checkmark.circle.fill" : "checkmark.circle", enabled: !watchBusy) {
                Task { await toggleWatched(item, watched: watched) }
            })
        }
        return actions
    }

    static func shortDownloadLabel(_ item: OfflineItem?) -> String {
        guard let item else { return "Download" }
        switch item.state {
        case .intent, .queued: return "Queued"
        case .preparing: return "Preparing"
        case .readyToTransfer, .downloading: return "Downloading"
        case .downloaded: return "Downloaded"
        case .paused: return "Paused"
        case .failed, .missing: return "Try again"
        }
    }

    /// Three buttons; everything else this title can do is in More.
    private static let buttonCount = 3

    private func openEncoreMore(_ detail: ItemDetail) {
        let item = detail.item
        // An action that changes the page, or opens another, waits until the
        // panel has gone.
        func later(_ action: @escaping () -> Void) -> () -> Void { { pendingDetailPanel = .then(action) } }
        var choices = encoreActions(detail).dropFirst(Self.buttonCount).filter(\.enabled).map { action in
            RemoteChoice(id: action.id, label: action.full ?? action.label, selected: false, choose: action.run)
        }
        if shelfStyle.wide, item.kind == "movie" || item.kind == "show" {
            choices.append(RemoteChoice(id: "tags", label: "Tags", selected: false, choose: later {
                Task {
                    do {
                        let tags = try await model.requireAPI().itemTags(item.id)
                        guard shownItemId == item.id else { return }
                        currentTags = tags
                        tagEditorShown = true
                    } catch { actionError = error.localizedDescription }
                }
            }))
        }
        if let current = annotations, item.kind == "movie" || item.kind == "show" {
            let on = current.favorite == true
            choices.append(RemoteChoice(id: "favorite", label: on ? "Remove favorite" : "Add to favorites", selected: false) {
                toggleList(item, list: "favorite", on: on)
            })
        }
        if item.kind == "episode" {
            let id = item.id
            if bingeSkipped(binge.status, itemId: id) {
                choices.append(RemoteChoice(id: "binge-unskip", label: BingeCopy.text("act.undo_skip"), selected: false) {
                    Task { await binge.act(.unskip, success: BingeCopy.text("toast.unskipped")) { try await $0.bingeUnskip(episodeId: id) } }
                })
            } else if bingeCanSkip(binge.status, binge.viewer) {
                choices.append(RemoteChoice(id: "binge-skip", label: BingeCopy.text("act.skip"), selected: false) {
                    Task { await binge.act(.skip) { try await $0.bingeSkip(episodeId: id) } }
                })
            }
        }
        for ancestor in (detail.ancestors ?? []).reversed() where Self.isSeries(ancestor) {
            choices.append(RemoteChoice(id: "go-\(ancestor.id)", label: ancestor.kind == "show" ? "Go to show" : "Go to season", selected: false,
                                        detail: ancestor.title, choose: later { remoteNavigation.navigate(to: .item(ancestor.id)) }))
        }
        if HomeTab.libraryChannels.isVisible(model.features), ["movie", "show", "episode"].contains(item.kind) {
            choices.append(RemoteChoice(id: "channel", label: "Make a channel", selected: false, choose: later {
                NotificationCenter.default.post(name: .makeLibraryChannelFromItem, object: nil,
                                                userInfo: ["itemId": item.id, "kind": item.kind, "title": item.title])
            }))
        }
        if Self.isSeries(item), !shelfStyle.wide, item.overview?.isEmpty == false {
            choices.append(RemoteChoice(id: "about", label: "About", selected: false) { pendingDetailPanel = .about })
        }
        if playing(detail).file != nil, item.isPlayable {
            choices.append(RemoteChoice(id: "facts", label: item.isAudiobook ? "File details" : "File details and AI subtitles", selected: false) { pendingDetailPanel = .facts })
        }
        showPreplayChoices(title: "More", opener: "detail:more", choices: choices)
    }

    private func encoreTouchKeys(_ detail: ItemDetail) -> [String] {
        let item = detail.item
        let now = playing(detail)
        var keys: [String] = []
        if Self.isSeries(item) ? seriesPlayback != nil : (item.isPlayable && now.file != nil && now.file?.available != false) { keys.append("detail:play") }
        keys += encoreActions(detail).prefix(Self.buttonCount).map { "detail:" + $0.id }
        keys.append("detail:more")
        keys += encoreSelection(detail, file: now.file)?.remoteKeys ?? []
        if Self.isSeries(item) {
            keys += bingeRemoteKeys(detail)
            let seasons = encoreSeasons(detail)
            if shelfStyle.wide ? seasons.count > 1 : seasons.count > EncoreSeasonBrowser.chipLimit { keys.append("detail:season") }
            else if seasons.count > 1 { keys += seasons.map { "detail:season:\($0.id)" } }
            keys += (encoreEpisodes(detail) ?? []).map { "detail:children:item:\($0.id)" }
        } else {
            keys += ((season?.children ?? []) + (detail.children ?? [])).map { "detail:children:item:\($0.id)" }
        }
        return keys
    }

    // MARK: Page

    private func encoreSeasons(_ detail: ItemDetail) -> [Item] {
        if detail.item.kind == "show" { return detail.seasons }
        return siblingSeasons.isEmpty ? [detail.item] : siblingSeasons
    }

    private func encoreEpisodes(_ detail: ItemDetail) -> [Item]? {
        if detail.item.kind == "season" { return detail.item.id == shownItemId ? detail.children ?? [] : nil }
        // A show whose episodes are not in seasons.
        if detail.seasons.isEmpty { return detail.children ?? [] }
        return season?.children ?? (season == nil ? nil : [])
    }

    private func encoreTouchContent(_ detail: ItemDetail) -> some View {
        let item = detail.item
        let series = Self.isSeries(item)
        let now = playing(detail)
        let show = detail.ancestors?.last { $0.kind == "show" }
        return EncoreTouchDetailPage(
            title: item.kind == "season" ? (show?.title ?? item.title) : EncoreTitleFacts.heading(item),
            logo: item.logo ?? show?.logo,
            metadata: encoreMetadata(detail, durationMs: now.durationMs),
            pills: EncoreTitleFacts.pills(item, file: now.file), sourceFormat: now.file?.hdrFormat,
            synopsis: item.overview,
            artwork: item.backdrop ?? detail.ancestors?.last { $0.backdrop != nil }?.backdrop,
            poster: item.kind == "episode" ? (show?.poster ?? item.poster) : item.poster,
            series: series,
            progress: now.canResume ? EncoreViewing(item, durationMs: now.durationMs) : nil,
            actions: Array(encoreActions(detail).prefix(Self.buttonCount)),
            selection: encoreSelection(detail, file: now.file),
            more: { openEncoreMore(detail) },
            primary: { encorePrimary(detail, now: now) },
            notice: { encoreNotice(detail, file: now.file) },
            ratings: { if annotations?.ratings?.isEmpty == false { ratingsRow } },
            rows: { encoreTouchRows(detail) }
        )
    }

    /// `The Crossing · 2024 · 52 min`, or `2022 · 3 seasons`.
    private func encoreMetadata(_ detail: ItemDetail, durationMs: Int) -> String {
        let item = detail.item
        var parts: [String] = []
        if item.kind == "season" { parts.append(item.title) }
        if item.kind == "episode", EncoreTitleFacts.heading(item) != item.title { parts.append(item.title) }
        parts.append(EncoreTitleFacts.metadata(item, durationMs: Self.isSeries(item) ? nil : durationMs))
        if item.kind == "show" {
            let count = detail.seasons.count
            if count > 0 { parts.append("\(count) \(count == 1 ? "season" : "seasons")") }
        } else if item.kind == "season", let count = EncoreEpisodes.count(item) { parts.append(count) }
        return parts.filter { !$0.isEmpty }.joined(separator: " · ")
    }

    private func encoreSelection(_ detail: ItemDetail, file: MediaFile?) -> EncoreSelectionText? {
        guard let file, file.available != false, detail.item.isPlayable, !detail.item.isBook, !detail.item.isAudiobook else { return nil }
        let files = detail.files ?? []
        let chosen = trackSelection(for: file)
        let version = encoreSelectionParts(file, files: files).first { $0.label == "Version" }?.value
            ?? resolutionLabel(width: file.width, height: file.height)
        // A single track is what plays, whether or not the server has said so.
        let only = file.audioStreams?.count == 1 ? file.audioStreams?.first?.index : nil
        let audio = TrackFacts.audioButtonValue(file, chosen: chosen.audioIndex ?? file.playbackDefaults?.audio?.selectedIndex ?? only)
        let shownAudio = file.audioStreams?.isEmpty == false ? (audio == "Default" ? "Default audio" : audio) : nil
        let subtitles = TrackFacts.subtitleButtonValue(file, chosen: chosen.subtitleIndex)
        let text = EncoreSelectionText.line(audio: shownAudio, subtitles: subtitles, version: version)
        let open = { openEncoreTracks(detail, file: file) }
        var selection = EncoreSelectionText(text: text, open: Self.marqueeHasSelection(file, files: files) ? open : nil)
        if shelfStyle.wide {
            let multiple = files.count > 1
            let stats = [version, EncoreTitleFacts.fileStats(file)].compactMap { $0 }.joined(separator: " · ")
            let versionAction: () -> Void = {
                if multiple { openEncoreTracks(detail, file: file, initial: "version") }
                else { factsPresented = true }
            }
            selection.options = [
                .init(id: multiple ? "version" : "file-info", label: multiple ? "Versions" : "File info", value: stats, action: versionAction),
                .init(id: "audio", label: "Audio", value: shownAudio ?? "—",
                      action: TrackFacts.audioRows(file).count > 1 ? { openEncoreTracks(detail, file: file, initial: "audio") } : nil),
                .init(id: "subtitles", label: "Subtitles", value: subtitles,
                      action: TrackFacts.subtitleRows(file).isEmpty ? nil : { openEncoreTracks(detail, file: file, initial: "subtitles") })
            ]
        }
        return selection
    }

    @ViewBuilder
    private func encorePrimary(_ detail: ItemDetail, now: Playing) -> some View {
        let item = detail.item
        if Self.isSeries(item) {
            if let next = seriesPlayback {
                encorePlayButton(Self.encoreSeriesPlayLabel(next)) { play = next }
            } else if resolvingSeries {
                ProgressView().tint(Palette.muted).frame(maxWidth: .infinity, minHeight: 50)
            }
        } else if let file = now.file, item.isBook {
            if BookReaderPolicy.canRead(file, onTelevision: false) {
                Button { openBook(detail, file: file) } label: { Label(Self.bookReadingLabel(detail, file: file), systemImage: "book.fill") }
                    .buttonStyle(EncoreButtonStyle(primary: true, height: 50))
            } else {
                Text("Cinema cannot read this book format on this device.").font(.subheadline).foregroundStyle(Palette.muted)
            }
        } else if let file = now.file, item.isPlayable, file.available != false {
            let label = shelfStyle.wide ? (now.canResume ? "Resume" : "Play")
                : Self.encorePlayLabel(item, now.canResume, resumeMs: now.resumeMs, durationMs: now.durationMs)
            encorePlayButton(label) {
                play = primaryPlayContext(item: item, file: file, durationMs: now.durationMs, resumeMs: now.resumeMs, canResume: now.canResume)
            }
        }
    }

    private func encorePlayButton(_ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { EncorePlayLabel(text: label) }
            .buttonStyle(EncoreButtonStyle(primary: true, height: shelfStyle.wide ? 48 : 50))
            .accessibilityIdentifier("detail:play")
            .remoteControl("detail:play", label: label, activate: action)
    }

    /// `Resume · S2 · E4 · 24 min left`
    static func encorePlayLabel(_ item: Item, _ canResume: Bool, resumeMs: Int, durationMs: Int) -> String {
        [canResume ? "Resume" : "Play", EncoreTitleFacts.episodeCode(item),
         canResume && durationMs > resumeMs ? tvTimeLeftLabel(positionMs: resumeMs, durationMs: durationMs) : nil]
            .compactMap { $0 }.joined(separator: " · ")
    }

    /// `Resume S2 · E4`
    static func encoreSeriesPlayLabel(_ next: PlayContext) -> String {
        let verb = next.startMs > 0 ? "Resume" : "Play"
        guard let code = EncoreEpisodes.code(next.subtitle) else { return verb }
        return "\(verb) S\(code.season) · E\(code.episode)"
    }

    @ViewBuilder
    private func encoreNotice(_ detail: ItemDetail, file: MediaFile?) -> some View {
        let item = detail.item
        if item.hasOffloadedLeaves { OffloadBanner(item: item) { loadAttempt += 1 } }
        if let file, item.isPlayable || item.isBook, file.available == false, !item.hasOffloadedLeaves {
            Text(Self.unavailableFileNotice).font(.callout).foregroundStyle(Palette.onBg)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("marquee-file-unavailable")
                .marqueeProbe("marquee-file-unavailable")
        }
        if let actionError, !actionError.isEmpty {
            Text(actionError).font(.callout).foregroundStyle(StatusPalette.color(.danger)).fixedSize(horizontal: false, vertical: true)
        }
        if Self.isSeries(item), seriesPlayback == nil, !resolvingSeries {
            Text("Nothing here can be played yet.").font(.subheadline).foregroundStyle(Palette.muted)
        }
        if item.kind == "episode" { BingeEpisodeStatus(binge: binge, itemId: item.id) }
        if let file, item.isPlayable, file.available != false { TrackChoiceCostNotice(file: file, selection: trackSelection(for: file)) }
    }

    @ViewBuilder
    private func encoreTouchRows(_ detail: ItemDetail) -> some View {
        let item = detail.item
        VStack(alignment: .leading, spacing: 12) {
            if !shelfStyle.wide, annotations?.ratings?.isEmpty == false { ratingsRow.pageMargin() }
            audiobookContents(detail)
            if Self.isSeries(item) {
                bingeStrip(detail)
                EncoreSeasonBrowser(seasons: encoreSeasons(detail), selected: item.kind == "season" ? shownItemId : seasonToShow,
                                    episodes: encoreEpisodes(detail), failed: seasonFailed, badge: bingeEpisodeBadge,
                                    pick: { pickedSeason = $0 }, openPicker: { openSeasonPicker(detail) }, retry: { retrySeason(detail) },
                                    target: seriesPlayback?.itemId)
            } else if let season, let episodes = season.children, !episodes.isEmpty {
                EncoreEpisodeShelf(season: season.item, episodes: episodes, current: item.id, badge: bingeEpisodeBadge)
            }
            if let editions = detail.editions, !editions.isEmpty { MediaRow(title: "Other editions", items: editions) }
            if !Self.isSeries(item), let children = detail.children, !children.isEmpty {
                MediaRow(title: childrenHeading(item.kind), remoteShelf: "detail:children", items: children)
            }
            if !shelfStyle.wide { tagsSection(item).pageMargin().padding(.top, 8) }
        }
    }

    private func openSeasonPicker(_ detail: ItemDetail) {
        let selected = detail.item.kind == "season" ? shownItemId : seasonToShow
        showPreplayChoices(title: "Season", opener: "detail:season", choices: encoreSeasons(detail).map { season in
            RemoteChoice(id: String(season.id), label: season.title, selected: season.id == selected, detail: EncoreEpisodes.count(season)) { pickedSeason = season.id }
        })
    }

    // MARK: File details

    /// What the file is, what the server has prepared for it, and the
    /// subtitles it can make.
    private var encoreFactsSheet: some View {
        NavigationStack {
            ScrollView {
                if let detail, let file = playing(detail).file {
                    VStack(alignment: .leading, spacing: 18) {
                        FactRowsView(rows: detail.item.isAudiobook ? Self.episodeMediaInfoRows(file) : TrackFacts.mediaFactRows(file))
                        if let outlook = pictureOutlook(for: file) {
                            // The job has a page of its own, shown once this has gone.
                            PictureRowView(outlook: outlook, busy: pictureBusy, prepare: { preparePicture(file) }, openJob: {
                                pendingDetailPanel = .job($0)
                                factsPresented = false
                            })
                        }
                        HairlineDivider()
                        trackFacts(item: detail.item, file: file)
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Preparation").font(.caption).foregroundStyle(Palette.muted)
                            Text(file.preparationSummary).font(.callout)
                            if let reason = file.vodIndexRefusal { Text(reason).font(.caption).foregroundStyle(Palette.muted) }
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Diagnostics").font(.caption).foregroundStyle(Palette.muted)
                            Text(file.videoCodec == nil ? "Media metadata has not been read yet." : "Media metadata available.").font(.callout)
                        }
                    }
                    .foregroundStyle(Palette.onBg)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(20)
                }
            }
            .background(Palette.bg.ignoresSafeArea())
            .navigationTitle("File details")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { factsPresented = false }.tint(Palette.onBg) } }
        }
        .environmentObject(model)
    }
}
#endif
