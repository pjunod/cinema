#if os(tvOS)
import SwiftUI

/*
 Focus map — Encore tvOS Home. The full map is ENCORE-TV-FOCUS-MAPS.md §2.3.
   Top bar (shell)                                   ↑ from the actions
   [ Resume ]* [ Details ] [ Start over ]            ← default focus (*)
   Continue Watching  [card] [card] …                ← Down shrinks the band above
   the other rows, one focus section each
 • Up from the first row lands on Resume and the band grows back. The band has
   no buttons while it is small, so one thin focusable line stands in for them.
 • The band follows focus only once it has rested on a card.
 */

/// Screen positions of Home's two states, from the approved renderings. The
/// page runs behind the top bar; its controls start `barHeight` down.
enum EncoreTVHomeMetrics {
    static let barHeight = MarqueeTVMetrics.barHeight + MarqueeTVMetrics.barGap
    static let fullArtwork: CGFloat = 850
    static let smallArtwork: CGFloat = 640
    /// Where the rows start, below the bar.
    static let fullRows: CGFloat = 596
    static let smallRows: CGFloat = 300
    static let copyWidth: CGFloat = 900
    static let buttonHeight: CGFloat = 72
    /// How long focus rests on a card before the band follows it.
    static let followDelay: Duration = .milliseconds(220)
}

/// What the band above the rows is showing.
struct EncoreTVSubject: Equatable {
    /// Nil for a release that is not in the library yet.
    let item: Item?
    let heading: String
    var line: String?
    var metadata = ""
    var overview: String?

    init(_ item: Item) {
        self.item = item
        heading = EncoreTitleFacts.heading(item)
        line = EncoreTitleFacts.episodeLine(item)
        metadata = EncoreTitleFacts.metadata(item, durationMs: item.runtimeMs)
        overview = item.overview
    }

    init(_ entry: ComingSoonEntry) {
        item = entry.itemId.map { Item(id: $0, kind: entry.kind, title: entry.title, poster: entry.poster) }
        heading = entry.title
        metadata = [shortDate(entry.date), entry.detail].filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

/// One row of Encore's Home, already resolved to what it shows.
struct EncoreTVHomeRow: Identifiable {
    enum Content {
        case landscape([Item])
        case posters([Item])
        /// A custom row, whose last card opens the rest of it.
        case custom(rowId: Int, HomeRowBody)
        case binging([BingeRailCard], notice: BingeNotice?)
        case comingSoon([ComingSoonEntry])
        /// A library's row, whose last card opens the library.
        case library(HomeShelf)
        case shortcuts([HomeTile])
    }
    let id: String
    let title: String
    let content: Content

    static let seeAll = MarqueeTVSeeAllCard.focusID

    var focusIDs: [Int] {
        switch content {
        case .landscape(let items), .posters(let items): return items.map(\.id)
        case .custom(_, let body): return body.items.map(\.id) + (body.total > body.items.count ? [Self.seeAll] : [])
        case .binging(let cards, _): return Array(cards.indices)
        case .comingSoon(let entries): return Array(entries.indices)
        case .library(let library): return library.items.map(\.id) + [Self.seeAll]
        case .shortcuts(let tiles): return Array(tiles.indices)
        }
    }

    func subject(_ id: Int) -> EncoreTVSubject? {
        switch content {
        case .landscape(let items), .posters(let items): return items.first { $0.id == id }.map { EncoreTVSubject($0) }
        case .custom(_, let body): return body.items.first { $0.id == id }.map { EncoreTVSubject($0) }
        case .binging(let cards, _): return cards.indices.contains(id) ? EncoreTVSubject(cards[id].item) : nil
        case .comingSoon(let entries): return entries.indices.contains(id) ? EncoreTVSubject(entries[id]) : nil
        case .library(let library): return library.items.first { $0.id == id }.map { EncoreTVSubject($0) }
        case .shortcuts: return nil
        }
    }
}

/// Title details the band has asked for, kept while Home is.
@MainActor
final class EncoreTVDetails: ObservableObject {
    @Published private var loaded: [Int: ItemDetail] = [:]
    subscript(id: Int?) -> ItemDetail? { id.flatMap { loaded[$0] } }

    func load(_ id: Int, model: AppModel) async {
        // A shared title's page belongs to its own server, not to this number.
        guard id > 0, loaded[id] == nil, let detail = try? await model.itemDetail(id), !Task.isCancelled else { return }
        loaded[id] = detail
    }
}

struct EncoreTVHome<Recovery: View>: View {
    private enum Action: Hashable { case play, details, startOver, above }

    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let feature: TvTheaterFeature?
    let rows: [EncoreTVHomeRow]
    @ObservedObject var presentation: HomeFeaturePresentation
    let openBinge: (BingeRailCard) -> Void
    let customize: () -> Void
    @ViewBuilder let recovery: Recovery

    @StateObject private var details = EncoreTVDetails()
    @FocusState private var action: Action?
    @FocusState private var card: MarqueeCardFocus?
    @State private var remembered: [String: Int] = [:]
    @State private var browsing = false
    /// The card the band has followed focus to. Nil shows the feature.
    @State private var followed: EncoreTVSubject?
    @State private var followedRow: String?
    @State private var claimedFocus = false

    private var small: Bool { browsing || feature == nil }
    private var subject: EncoreTVSubject? {
        if small, let followed { return followed }
        return feature.map { EncoreTVSubject($0.item) }
            ?? rows.lazy.compactMap { row in row.focusIDs.first.flatMap(row.subject) }.first
    }
    private var motion: Animation? { reduceMotion ? nil : .easeOut(duration: 0.28) }

    var body: some View {
        ZStack(alignment: .topLeading) {
            band
            if feature != nil, small || action == .above {
                // Up from the first row. It holds focus until Resume is drawn.
                Button {} label: { Palette.bg.opacity(0.02).frame(maxWidth: .infinity).frame(height: 24) }
                    .buttonStyle(EncoreTVUnseenButtonStyle())
                    .focused($action, equals: .above)
                    .disabled(card != nil && card?.shelf != rows.first?.id)
                    .focusSection()
                    .padding(.top, EncoreTVHomeMetrics.smallRows - 30)
                    .accessibilityLabel(feature?.eyebrow ?? "")
                    .accessibilityIdentifier("home-band-return")
                    .zIndex(1)
            }
            shelves
                .padding(.top, small ? EncoreTVHomeMetrics.smallRows : EncoreTVHomeMetrics.fullRows)
        }
        .padding(.top, EncoreTVHomeMetrics.barHeight)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(alignment: .top) {
            EncoreTVBackdrop(path: artwork, height: small ? EncoreTVHomeMetrics.smallArtwork : EncoreTVHomeMetrics.fullArtwork)
                .marqueeProbe("home:artwork")
                .padding(.horizontal, -MarqueeTVMetrics.safeArea.leading)
                .padding(.top, -MarqueeTVMetrics.safeArea.top)
        }
        .animation(motion, value: small)
        .animation(motion, value: subject)
        .onChange(of: action) { _, value in
            guard let value else { return }
            browsing = false
            followed = nil
            guard value == .above else { return }
            Task { @MainActor in
                await Task.yield()
                if action == .above { action = .play }
            }
        }
        .onChange(of: card) { _, value in
            guard let value else { return }
            browsing = true
            remembered[value.shelf] = value.item
        }
        .task(id: card) {
            guard let card, let next = rows.first(where: { $0.id == card.shelf })?.subject(card.item) else { return }
            try? await Task.sleep(for: EncoreTVHomeMetrics.followDelay)
            guard !Task.isCancelled else { return }
            followed = next
            followedRow = rows.first { $0.id == card.shelf }?.title
            if let id = next.item?.id { await details.load(id, model: model) }
        }
        .task(id: feature?.item.id) {
            if let id = feature?.item.id { await details.load(id, model: model) }
        }
        .task(id: feature == nil ? rows.first?.id : "feature") {
            guard !claimedFocus else { return }
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled else { return }
            if action == nil, card == nil {
                if feature != nil { action = .play }
                else if let row = rows.first, let id = row.focusIDs.first { card = .init(shelf: row.id, item: id) }
            }
            claimedFocus = true
        }
    }

    // MARK: Band

    private var detail: ItemDetail? { details[subject?.item?.id] }
    private var artwork: String? { subject?.item?.backdrop ?? detail?.item.backdrop }
    private var file: MediaFile? { detail?.files?.first { $0.available != false } }

    @ViewBuilder private var band: some View {
        if let subject {
            VStack(alignment: .leading, spacing: 0) {
                if let eyebrow = small ? followedRow : feature?.eyebrow {
                    Text(eyebrow.uppercased())
                        .font(.system(size: MarqueeTVMetrics.secondary, weight: .semibold))
                        .tracking(2.8)
                        .foregroundStyle(Palette.muted)
                        .marqueeProbe("home:eyebrow")
                        .padding(.bottom, small ? 6 : 14)
                }
                title(subject)
                if !small, let line = subject.line {
                    Text(line)
                        .font(.system(size: MarqueeTVMetrics.body, weight: .semibold))
                        .foregroundStyle(Palette.onBg)
                        .lineLimit(1)
                        .padding(.top, 14)
                }
                HStack(spacing: 20) {
                    let line = [small ? subject.line : nil, metadata(subject)].compactMap { $0 }
                        .filter { !$0.isEmpty }.joined(separator: " · ")
                    if !line.isEmpty {
                        Text(line)
                            .font(.system(size: MarqueeTVMetrics.body))
                            .foregroundStyle(Palette.muted)
                            .lineLimit(1)
                    }
                    if let item = subject.item {
                        MarqueePillRow(pills: EncoreTitleFacts.pills(detail?.item ?? item, file: file), sourceFormat: file?.hdrFormat)
                        if let shared = item.shared { EncoreFrom(serverName: shared.serverName) }
                    }
                }
                .frame(height: 42)
                .padding(.top, 12)
                if let overview = subject.overview ?? detail?.item.overview, !overview.isEmpty {
                    Text(overview)
                        .font(.system(size: MarqueeTVMetrics.body))
                        .foregroundStyle(Palette.onBg.opacity(0.86))
                        .lineLimit(2)
                        .frame(maxWidth: 800, alignment: .leading)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 14)
                }
                if let feature, !small {
                    progress(feature.item)
                    actions(feature)
                }
            }
            .frame(maxWidth: 1240, alignment: .leading)
            // The buttons keep their place while the facts arrive.
            .frame(height: small ? EncoreTVHomeMetrics.smallRows - 20 : EncoreTVHomeMetrics.fullRows - 84,
                   alignment: small ? .topLeading : .bottomLeading)
            .padding(.top, small ? 8 : 0)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier(small ? "home-band-browse" : "home-band-full")
        }
    }

    private func title(_ subject: EncoreTVSubject) -> some View {
        let logo = detail?.item.logo ?? detail?.ancestors?.last { $0.kind == "show" }?.logo
        return DetailTitle(title: subject.heading, logo: small ? nil : logo, size: TitleLogoSize.television) {
            Text(subject.heading)
                .font(.system(size: small ? 64 : MarqueeTVMetrics.title, weight: .bold))
                .foregroundStyle(Palette.onBg)
                .lineLimit(1)
                .minimumScaleFactor(0.55)
        }
    }

    private func metadata(_ subject: EncoreTVSubject) -> String {
        guard let item = detail?.item, subject.item?.poster != nil || subject.item?.year != nil else { return subject.metadata }
        let full = EncoreTitleFacts.metadata(item, durationMs: file?.durationMs ?? item.runtimeMs)
        return full.isEmpty ? subject.metadata : full
    }

    @ViewBuilder private func progress(_ item: Item) -> some View {
        if let left = EncoreTitleFacts.timeLeft(item) {
            HStack(spacing: 20) {
                ZStack(alignment: .leading) {
                    Capsule().fill(Palette.onBg.opacity(0.24))
                    Capsule().fill(Palette.accentFill)
                        .frame(width: 520 * progressFraction(item.watch, runtimeMs: item.runtimeMs))
                }
                .frame(width: 520, height: 8)
                Text(left)
                    .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium))
                    .foregroundStyle(Palette.muted)
            }
            .padding(.top, 24)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(left)
        }
    }

    private func actions(_ feature: TvTheaterFeature) -> some View {
        let item = feature.item
        let resumes = item.resumeMs > 0
        return HStack(spacing: 20) {
            Button { play(item) } label: {
                HStack(spacing: 14) {
                    // The button keeps its size and its focus while it loads.
                    if presentation.requestedItemID != nil { ProgressView().frame(width: 26) }
                    else { Image(systemName: "play.fill").font(.system(size: 24)).frame(width: 26) }
                    Text(resumes ? "Resume" : "Play")
                }
            }
            .buttonStyle(buttonStyle)
            .focused($action, equals: .play)
            .accessibilityIdentifier("theater-play")
            .remoteControl("home-feature:play", label: resumes ? "Resume" : "Play") { play(item) }

            NavigationLink(value: item.route) { Text("Details") }
                .buttonStyle(buttonStyle)
                .focused($action, equals: .details)
                .accessibilityIdentifier("theater-details")
                .remoteControl("home-feature:details", label: "Details") { navigation.navigate(to: item.route) }

            if resumes {
                Button("Start over") { play(item, fromStart: true) }
                    .buttonStyle(buttonStyle)
                    .focused($action, equals: .startOver)
                    .accessibilityIdentifier("theater-start-over")
                    .remoteControl("home-feature:restart", label: "Start over") { play(item, fromStart: true) }
            }
        }
        .padding(.top, 26)
        .focusSection()
        .defaultFocus($action, .play, priority: .userInitiated)
    }

    private var buttonStyle: MarqueeTVPillButtonStyle {
        MarqueeTVPillButtonStyle(height: EncoreTVHomeMetrics.buttonHeight, cornerRadius: 12, restingFill: true)
    }

    private func play(_ item: Item, fromStart: Bool = false) {
        if item.isShared { return navigation.requestPlayback(item, fromStart: fromStart) }
        // Sample the visible output before the player cover changes the route.
        presentation.requestPlay(item.id, capabilities: Caps.snapshot(displayPeak: model.hdrDisplayPeak), fromStart: fromStart)
    }

    // MARK: Rows

    private var shelves: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: MarqueeTVMetrics.rowSpacing) {
                    recovery
                    ForEach(rows) { row in shelf(row).id(row.id) }
                    // Out of the way, after the last row.
                    CustomizeHomeButton(action: customize).focusSection()
                }
                .scrollTargetLayout()
                .padding(.bottom, 60)
            }
            .scrollTargetBehavior(.viewAligned)
            .encorePageScroll()
            // Below the fold until the viewer goes there; never the way back up.
            .onChange(of: small) { _, small in if !small, let first = rows.first { proxy.scrollTo(first.id, anchor: .top) } }
        }
    }

    @ViewBuilder private func shelf(_ row: EncoreTVHomeRow) -> some View {
        let last = remembered[row.id].flatMap { row.focusIDs.contains($0) ? $0 : nil }
        switch row.content {
        case .landscape(let items):
            MarqueeTVShelf(title: row.title, shelf: row.id, items: items, landscape: true, focus: $card, remembered: last)
        case .posters(let items):
            MarqueeTVShelf(title: row.title, shelf: row.id, items: items, focus: $card, remembered: last)
        case .custom(let rowId, let body):
            EncoreTVRail(row: row, focus: $card, remembered: last) {
                ForEach(body.items) { item in
                    NavigationLink(value: item.route) { MarqueeTVPosterCard(item: item) }
                        .encoreTVCard($card, .init(shelf: row.id, item: item.id))
                        .titleQuickActions(item)
                }
                if body.total > body.items.count {
                    NavigationLink { CustomRowGrid(rowId: rowId, title: body.title) } label: {
                        MarqueeTVSeeAllCard(total: body.total)
                    }
                    .encoreTVCard($card, .init(shelf: row.id, item: EncoreTVHomeRow.seeAll))
                    .accessibilityIdentifier("custom-row-see-all-\(rowId)")
                }
            }
        case .binging(let cards, let notice):
            EncoreTVRail(row: row, focus: $card, remembered: last, notice: notice?.text) {
                ForEach(Array(cards.enumerated()), id: \.element.id) { index, plan in bingeCard(plan, .init(shelf: row.id, item: index)) }
            }
        case .library(let library):
            EncoreTVRail(row: row, focus: $card, remembered: last,
                         from: library.shared.map { SharedLibraryCopy.sourceName($0.sourceName) }) {
                ForEach(library.items) { item in
                    NavigationLink(value: item.route) { MarqueeTVPosterCard(item: item) }
                        .encoreTVCard($card, .init(shelf: row.id, item: item.id))
                        .titleQuickActions(item)
                }
                NavigationLink(value: library.route) { MarqueeTVSeeAllCard(total: library.total) }
                    .encoreTVCard($card, .init(shelf: row.id, item: EncoreTVHomeRow.seeAll))
                    .accessibilityIdentifier("library-open-" + library.seeAllKey)
            }
        case .shortcuts(let tiles):
            MarqueeTVShortcutsShelf(tiles: tiles, focus: $card, remembered: last)
        case .comingSoon(let entries):
            EncoreTVRail(row: row, focus: $card, remembered: last) {
                ForEach(Array(entries.enumerated()), id: \.element.id) { index, entry in soonCard(entry, .init(shelf: row.id, item: index)) }
            }
        }
    }

    @ViewBuilder private func bingeCard(_ plan: BingeRailCard, _ focus: MarqueeCardFocus) -> some View {
        let key = BingeRail.key(plan)
        let opens: Bool = { if case .plan = plan.kind { return true } else { return false } }()
        let activate = { if opens { navigation.navigate(to: .item(plan.item.id)) } else { openBinge(plan) } }
        Button(action: activate) {
            EncoreTVPosterShape(title: plan.item.title, detail: plan.next ?? plan.line ?? "") {
                AuthImage(path: plan.item.poster, placeholderTitle: plan.item.title,
                          targetSize: CGSize(width: MarqueeTVMetrics.posterWidth, height: MarqueeTVMetrics.posterWidth * 1.5))
            }
        }
        .encoreTVCard($card, focus)
        .accessibilityLabel([plan.item.title, plan.line, plan.next].compactMap { $0 }.joined(separator: ", "))
        .accessibilityHint(opens ? "" : BingeCopy.text("act.join"))
        .accessibilityIdentifier(key)
        .remoteControl(key, label: plan.item.title, activate: activate)
    }

    /// A release that is not in the library has nowhere to go, but the band
    /// still says what it is, so it takes focus like its neighbours.
    @ViewBuilder private func soonCard(_ entry: ComingSoonEntry, _ focus: MarqueeCardFocus) -> some View {
        let open = { if let id = entry.itemId { navigation.navigate(to: .item(id)) } }
        let picture = EncoreTVPosterShape(title: entry.title, detail: shortDate(entry.date)) {
            AuthImage(path: entry.poster, placeholderTitle: entry.title,
                      targetSize: CGSize(width: MarqueeTVMetrics.posterWidth, height: MarqueeTVMetrics.posterWidth * 1.5))
        }
        if entry.itemId != nil {
            Button(action: open) { picture }
                .encoreTVCard($card, focus)
                .remoteControl("shelf:3:comingsoon:" + entry.id, label: entry.title, activate: open)
        } else {
            Button(action: open) { picture }
                .encoreTVCard($card, focus)
                .accessibilityRemoveTraits(.isButton)
        }
    }
}

private struct EncoreTVUnseenButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { configuration.label }
}

/// A poster-shaped card with Encore's caption, for what is not a library item.
private struct EncoreTVPosterShape<Picture: View>: View {
    let title: String
    let detail: String
    @ViewBuilder let picture: Picture
    var body: some View {
        let width = MarqueeTVMetrics.posterWidth
        VStack(alignment: .leading, spacing: 16) {
            MarqueeTVArtwork(width: width, height: width * 1.5, radius: 8) {
                picture.frame(width: width, height: width * 1.5).clipped()
            }
            MarqueeTVCardCopy(title: title, detail: detail, width: width, titleSize: MarqueeTVMetrics.secondary)
        }
        .frame(width: width, alignment: .leading)
    }
}

/// A heading and a rail of cards, drawn as `MarqueeTVShelf` draws its own, for
/// rows whose cards are not all library items.
private struct EncoreTVRail<Cards: View>: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let row: EncoreTVHomeRow
    let focus: FocusState<MarqueeCardFocus?>.Binding
    let remembered: Int?
    var notice: String? = nil
    /// Another server's library says whose it is.
    var from: String? = nil
    @ViewBuilder let cards: Cards

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            HStack(alignment: .firstTextBaseline, spacing: 24) {
                Text(row.title)
                    .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                    .foregroundStyle(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                if let from { EncoreFrom(serverName: from, quiet: true) }
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(alignment: .top, spacing: MarqueeTVMetrics.cardSpacing) { cards }
                    .padding(.vertical, 24)
            }
            .scrollClipDisabled()
            .padding(.vertical, -24)
            if let notice {
                Text(notice)
                    .font(.system(size: MarqueeTVMetrics.secondary))
                    .foregroundStyle(Palette.muted)
                    .accessibilityIdentifier("binge-rail:message")
            }
        }
        .focusSection()
        .defaultFocus(focus, MarqueeCardFocus(shelf: row.id, item: remembered ?? row.focusIDs.first ?? 0), priority: .userInitiated)
    }
}

private extension View {
    func encoreTVCard(_ focus: FocusState<MarqueeCardFocus?>.Binding, _ value: MarqueeCardFocus) -> some View {
        buttonStyle(MarqueeTVCardButtonStyle())
            .focusEffectDisabled()
            .focused(focus, equals: value)
            .id(value.item)
    }
}

/// Artwork across the top of the screen with the two scrims from the
/// renderings: the copy sits on the page colour, and the artwork's foot fades
/// into the page.
struct EncoreTVBackdrop: View {
    let path: String?
    let height: CGFloat

    var body: some View {
        ZStack {
            Palette.bg
            if let path {
                AuthImage(path: path)
                    .frame(maxWidth: .infinity).frame(height: height)
                    .clipped()
                    .id(path)
                    .transition(.opacity)
            }
            LinearGradient(stops: [
                .init(color: Palette.bg.opacity(0.94), location: 0),
                .init(color: Palette.bg.opacity(0.88), location: 0.3),
                .init(color: Palette.bg.opacity(0.4), location: 0.58),
                .init(color: Palette.bg.opacity(0), location: 0.78),
            ], startPoint: .leading, endPoint: .trailing)
            LinearGradient(stops: [
                .init(color: Palette.bg.opacity(0.55), location: 0),
                .init(color: Palette.bg.opacity(0), location: 0.22),
                .init(color: Palette.bg.opacity(0), location: 0.55),
                .init(color: Palette.bg, location: 0.97),
            ], startPoint: .top, endPoint: .bottom)
        }
        .frame(height: height)
        .frame(maxWidth: .infinity)
        .clipped()
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

/// A page with nothing to show yet: what happened, and the one thing to do
/// about it, focused.
struct EncoreTVMessage: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let symbol: String
    let title: String
    var detail: String?
    /// Nil for a page that offers nothing to do.
    var button: String? = nil
    var key = ""
    /// False where the viewer may be typing: the button is one Down away.
    var takesFocus = true
    /// Home offers its editor here: every row may have been turned off. A
    /// view, not a closure, so a trailing closure stays `action`.
    var customize: CustomizeHomeButton? = nil
    var action: () -> Void = {}
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 20) {
            Image(systemName: symbol).font(.system(size: 64)).foregroundStyle(Palette.muted)
            Text(title)
                .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                .foregroundStyle(Palette.onBg)
            if let detail {
                Text(detail)
                    .font(.system(size: MarqueeTVMetrics.body))
                    .foregroundStyle(Palette.muted)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 1000)
            }
            if let button {
                Button(button) { navigation.performPhysicalAction(action) }
                    .buttonStyle(MarqueeTVPillButtonStyle(height: 72, cornerRadius: 12, restingFill: true))
                    .focused($focused)
                    .accessibilityIdentifier(key)
                    .remoteControl(key, label: button, observesPhysicalActivation: false, activate: action)
                    .padding(.top, 12)
            }
            customize
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            guard takesFocus else { return }
            try? await Task.sleep(for: .milliseconds(120))
            if !Task.isCancelled { focused = true }
        }
    }
}
#endif
