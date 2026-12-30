#if os(iOS)
import SwiftUI

// Encore's rows and cards on iPhone and iPad. The shared rows ask `ShelfStyle`
// for their sizes, so there is one row style: the same heading, gap and card
// under every title, and the other layouts keep the numbers they had.

struct EncoreShelfSnap: ViewModifier {
    let enabled: Bool
    func body(content: Content) -> some View {
        if enabled { content.scrollTargetBehavior(.viewAligned) }
        else { content }
    }
}

/// Sizes of a row of cards. `wide` is an iPad window with a regular width; a
/// narrow one is drawn as a phone.
struct ShelfStyle: Equatable {
    var encore = false
    var wide = false

    var heading: Font {
        guard encore else { return .headline.weight(.semibold) }
        return wide ? .title2.bold() : .title3.bold()
    }
    var spacing: CGFloat { encore ? (wide ? 20 : 12) : 16 }
    /// Between a heading and its cards. Encore's heading is a 44 pt line.
    var headingGap: CGFloat { encore ? 0 : 12 }
    var headingHeight: CGFloat? { encore ? 44 : nil }
    var rowPadding: CGFloat { encore ? 4 : 10 }

    func posterWidth(_ size: PosterSize) -> CGFloat {
        guard encore, !wide else { return size.posterWidth }
        switch size {
        case .small: return 96
        case .medium: return 120
        case .large: return 150
        case .extraLarge: return 180
        }
    }

    func landscapeWidth(_ size: PosterSize) -> CGFloat {
        guard encore else { return size.landscapeWidth }
        return (posterWidth(size) * (wide ? 2 : 5 / 3)).rounded()
    }
}

private struct ShelfStyleKey: EnvironmentKey { static let defaultValue = ShelfStyle() }

extension EnvironmentValues {
    var shelfStyle: ShelfStyle {
        get { self[ShelfStyleKey.self] }
        set { self[ShelfStyleKey.self] = newValue }
    }
}

/// Artwork, one title line and one quiet line: every card Encore draws on a
/// touch screen.
struct EncoreTouchCard: View {
    @Environment(\.shelfStyle) private var style
    let path: String?
    let title: String
    let line: String
    let size: CGSize
    var radius: CGFloat = 8
    /// Whose progress and marks the artwork carries.
    var item: Item?
    var badged = false

    var body: some View {
        VStack(alignment: .leading, spacing: 7) {
            AuthImage(path: path, placeholderTitle: title, targetSize: size)
                .frame(width: size.width, height: size.height)
                .clipped()
                .opacity(item?.isOffloaded == true ? 0.5 : 1)
                .background(Palette.surfaceHi)
                .modifier(EncoreCardMarks(item: item, badged: badged))
                .encoreSharedMark(item)
                .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font((style.wide ? Font.callout : .subheadline).weight(.semibold))
                    .lineLimit(style.wide && badged ? 2 : 1, reservesSpace: true)
                    .foregroundStyle(Palette.onBg)
                // Always there, so a row keeps one height.
                Text(line.isEmpty ? " " : line)
                    .font(.footnote)
                    .foregroundStyle(Palette.muted)
                    .accessibilityHidden(line.isEmpty)
            }
            .lineLimit(1)
        }
        .frame(width: size.width, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        // A filled picture is wider or taller than its cell. Clipping hides the
        // rest but leaves it tappable, over the cards on either side.
        .contentShape(Rectangle())
    }
}

private struct EncoreCardMarks: ViewModifier {
    let item: Item?
    let badged: Bool
    func body(content: Content) -> some View {
        if let item {
            if badged { content.encoreProgressLine(item).encorePosterMarks(item) }
            else { content.encoreProgressLine(item) }
        } else { content }
    }
}

struct EncoreTouchPoster: View {
    let item: Item
    let width: CGFloat
    var body: some View {
        EncoreTouchCard(path: item.poster ?? item.backdrop, title: item.title, line: EncoreTitleFacts.caption(item),
                        size: CGSize(width: width, height: width * 1.5), item: item, badged: true)
    }
}

struct EncoreTouchLandscape: View {
    let item: Item
    let width: CGFloat
    var body: some View {
        EncoreTouchCard(path: item.backdrop ?? item.poster, title: EncoreTitleFacts.heading(item),
                        line: Self.line(item), size: CGSize(width: width, height: (width * 9 / 16).rounded()),
                        radius: 12, item: item)
    }

    /// `S1 · E7 · 31 min left` part-way through; else which episode it is.
    static func line(_ item: Item) -> String {
        if let left = EncoreTitleFacts.timeLeft(item) {
            return [EncoreTitleFacts.episodeCode(item), left].compactMap { $0 }.joined(separator: " · ")
        }
        return EncoreTitleFacts.episodeLine(item)
            ?? (EncoreTitleFacts.heading(item) == item.title ? EncoreTitleFacts.caption(item) : item.title)
    }
}

/// A line showing how far into a title the viewer is.
struct EncoreProgressBar: View {
    let fraction: Double
    var body: some View {
        GeometryReader { geometry in
            ZStack(alignment: .leading) {
                Capsule().fill(Palette.onBg.opacity(0.24))
                Capsule().fill(Palette.accentFill).frame(width: geometry.size.width * fraction)
            }
        }
        .frame(height: 4)
        .accessibilityHidden(true)
    }
}

// MARK: - Buttons

/// Encore's buttons on a touch screen: the one amber fill, or a raised one.
struct EncoreButtonStyle: ButtonStyle {
    var primary = false
    var height: CGFloat = 48
    var fills = true
    /// At the sides, where the usual room is not wanted.
    var inset: CGFloat?
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(primary ? .headline : .subheadline.weight(.semibold))
            .lineLimit(1).minimumScaleFactor(0.75)
            .padding(.horizontal, inset ?? (fills ? 12 : 22)).padding(.vertical, 6)
            .frame(maxWidth: fills ? .infinity : nil, minHeight: height)
            .foregroundStyle(primary ? Palette.onAccent : Palette.onBg)
            .background(primary ? Palette.accentFill : Palette.surfaceHi,
                        in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay {
                if !primary { RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Palette.outline, lineWidth: 1) }
            }
            .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .opacity(configuration.isPressed ? 0.7 : (enabled ? 1 : 0.5))
    }
}

/// `Resume` with its triangle, or a spinner in its place while the title loads.
struct EncorePlayLabel: View {
    let text: String
    var loading = false
    var body: some View {
        HStack(spacing: 10) {
            if loading { ProgressView().tint(Palette.onAccent) }
            else { Image(systemName: "play.fill").font(.subheadline) }
            Text(text)
        }
    }
}

// MARK: - Everything in a row

/// The rest of a row, from its heading.
struct EncoreSeeAll<Page: View>: View {
    let title: String
    @ViewBuilder let page: () -> Page
    var body: some View {
        NavigationLink(destination: page) {
            Text("See all").font(.subheadline.weight(.semibold)).foregroundStyle(Palette.muted)
                .frame(minWidth: 44, minHeight: 44, alignment: .trailing)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("See all, " + title)
    }
}

/// Home's rows of titles the server fills.
enum EncoreShelf: String {
    case continueWatching = "shelf:0", nextUp = "shelf:1", recentlyAdded = "shelf:2", watchlist = "shelf:4", favorites = "shelf:5"

    @MainActor func items(_ model: AppModel) -> [Item] {
        switch self {
        // Other servers' are held under Encore only, the one layout with this page.
        case .continueWatching: return SharedHomeMerge.merge(model.hubs.continueWatching ?? [], model.sharedContinue)
        case .nextUp: return model.hubs.nextUp ?? []
        case .recentlyAdded: return model.hubs.recentlyAdded ?? []
        case .watchlist: return model.watchlist
        case .favorites: return model.favorites
        }
    }
    var landscape: Bool { self == .continueWatching || self == .nextUp }
}

/// Every title of one Home row, as a grid that follows the row.
struct EncoreShelfPage: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.shelfStyle) private var style
    let title: String
    let shelf: EncoreShelf

    var body: some View {
        EncoreColumns(wide: style.wide, size: model.posterSize, landscape: shelf.landscape) { width in
            ForEach(shelf.items(model)) { item in
                NavigationLink(value: item.route) {
                    if shelf.landscape { EncoreTouchLandscape(item: item, width: width) }
                    else { EncoreTouchPoster(item: item, width: width) }
                }
                .posterButtonStyle()
                .titleQuickActions(item)
            }
        } footer: { EmptyView() }
        .environment(\.encoreSharedMarks, true)
        .background(Palette.bg.ignoresSafeArea())
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// How many columns fit, and how wide each is. Columns always fill the width.
struct EncoreGridMetrics: Equatable {
    let columns: Int
    let cardWidth: CGFloat
    let spacing: CGFloat

    /// `width` is the room between the page margins.
    init(width: CGFloat, wide: Bool, size: PosterSize, landscape: Bool = false) {
        spacing = wide ? 20 : 12
        if wide || width > 480 {
            // A tablet, or a phone on its side: as many as fit at about the
            // chosen size.
            let style = ShelfStyle(encore: true, wide: wide)
            let ideal = landscape ? style.landscapeWidth(size) : style.posterWidth(size)
            columns = max(1, Int(((width + spacing) / (ideal * 0.94 + spacing)).rounded(.down)))
        } else if landscape {
            columns = size == .small || size == .medium ? 2 : 1
        } else {
            switch size {
            case .small: columns = 4
            case .medium: columns = 3
            case .large, .extraLarge: columns = 2
            }
        }
        cardWidth = max(1, ((width - CGFloat(columns - 1) * spacing) / CGFloat(columns)).rounded(.down))
    }

    var items: [GridItem] {
        Array(repeating: GridItem(.flexible(), spacing: spacing, alignment: .top), count: columns)
    }
}

/// A scrolling page of even columns.
struct EncoreColumns<Cards: View, Footer: View>: View {
    @Environment(\.pageMargin) private var margin
    let wide: Bool
    let size: PosterSize
    var landscape = false
    @ViewBuilder let cards: (CGFloat) -> Cards
    @ViewBuilder let footer: () -> Footer

    var body: some View {
        GeometryReader { geometry in
            let grid = EncoreGridMetrics(width: geometry.size.width - margin * 2, wide: wide, size: size, landscape: landscape)
            ScrollView {
                LazyVGrid(columns: grid.items, alignment: .leading, spacing: wide ? 24 : 18) { cards(grid.cardWidth) }
                    .padding(.horizontal, margin).padding(.vertical, 12)
                footer()
            }
        }
    }
}
#endif
