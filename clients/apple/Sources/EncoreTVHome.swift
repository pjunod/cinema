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
 • Each row holds its own focus, and what the band shows is `EncoreTVFollower`'s:
   a move along a row redraws that row and the band, never the page. Held by
   the page, every press drew all of Home again, and the remote ran ahead of it.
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
struct EncoreTVHomeRow: Identifiable, Equatable {
    enum Content: Equatable {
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

    /// The card a companion remote asks for by its control's key, as the rail
    /// lists it: a card that is not built yet is known by nothing else.
    func listID(key: String) -> String? {
        switch content {
        case .landscape, .posters, .custom, .library, .shortcuts: return nil
        case .binging(let cards, _): return cards.first { BingeRail.key($0) == key }?.id
        case .comingSoon(let entries): return entries.first { Self.key($0) == key }?.id
        }
    }
    static func key(_ entry: ComingSoonEntry) -> String { "shelf:3:comingsoon:" + entry.id }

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

/// What the band shows: the card focus rested on, and the details of the titles
/// it has asked for. Only the band and the artwork observe it.
@MainActor
final class EncoreTVFollower: ObservableObject {
    struct Followed: Equatable {
        let subject: EncoreTVSubject
        let row: String
    }
    /// The card the band has followed focus to. Nil shows the feature.
    @Published private(set) var followed: Followed?
    @Published private var loaded: [Int: ItemDetail] = [:]
    /// The card with focus, whether or not the band has reached it yet.
    private(set) var card: MarqueeCardFocus?
    /// The card each row was left on, kept while a row is away from Home.
    var remembered: [String: Int] = [:]
    /// Home takes its first focus once.
    var claimedFocus = false
    private var following: Task<Void, Never>?

    subscript(id: Int?) -> ItemDetail? { id.flatMap { loaded[$0] } }

    func rest(on card: MarqueeCardFocus, in row: EncoreTVHomeRow, model: AppModel) {
        self.card = card
        following?.cancel()
        guard let subject = row.subject(card.item) else { return }
        following = Task { [weak self] in
            try? await Task.sleep(for: EncoreTVHomeMetrics.followDelay)
            guard let self, !Task.isCancelled else { return }
            let next = Followed(subject: subject, row: row.title)
            if self.followed != next { self.followed = next }
            if let id = subject.item?.id { await self.load(id, model: model) }
        }
    }

    /// Focus left a row. The next row may have reported first.
    func leave(_ card: MarqueeCardFocus) {
        guard self.card == card else { return }
        self.card = nil
        following?.cancel()
    }

    func showFeature() {
        following?.cancel()
        if followed != nil { followed = nil }
    }

    func load(_ id: Int, model: AppModel) async {
        // A shared title's page belongs to its own server, not to this number.
        guard id > 0, loaded[id] == nil, let detail = try? await model.itemDetail(id), !Task.isCancelled else { return }
        loaded[id] = detail
    }
}

#if DEBUG
/// How often the page was drawn, for the journey that proves a press along a
/// row does not draw it. The band says it, and only when a test asks.
@MainActor enum EncoreTVHomeDraws {
    static var page = 0
    private static let asked = UserDefaults.standard.bool(forKey: "plurx.uiReportHomeDraws")
    static var reported: String { asked ? String(page) : "" }
}
#endif

/// The controls of the band, and the unseen line that leads back to them.
private enum EncoreTVBandAction: Hashable { case play, details, startOver, above }

struct EncoreTVHome<Recovery: View>: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let feature: TvTheaterFeature?
    let rows: [EncoreTVHomeRow]
    @ObservedObject var presentation: HomeFeaturePresentation
    let openBinge: (BingeRailCard) -> Void
    let customize: () -> Void
    @ViewBuilder let recovery: Recovery

    /// Held, not observed: the page does not redraw for what the band shows.
    @State private var follower = EncoreTVFollower()
    @FocusState private var action: EncoreTVBandAction?
    @State private var browsing = false

    private var small: Bool { browsing || feature == nil }
    /// What the band shows until focus has rested on a card. A row of
    /// shortcuts has no title to show, so it is the first row that has one.
    private var opening: EncoreTVSubject? {
        feature.map { EncoreTVSubject($0.item) }
            ?? rows.lazy.compactMap { row in row.focusIDs.first.flatMap(row.subject) }.first
    }
    private var motion: Animation? { reduceMotion ? nil : .easeOut(duration: 0.28) }

    var body: some View {
        #if DEBUG
        let _ = (EncoreTVHomeDraws.page += 1)
        #endif
        ZStack(alignment: .topLeading) {
            EncoreTVBand(follower: follower, feature: feature, opening: opening, small: small,
                         presentation: presentation, action: $action)
            shelves
                .padding(.top, small ? EncoreTVHomeMetrics.smallRows : EncoreTVHomeMetrics.fullRows)
        }
        .padding(.top, EncoreTVHomeMetrics.barHeight)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(alignment: .top) { EncoreTVBandArtwork(follower: follower, opening: opening, small: small) }
        .animation(motion, value: small)
        .onChange(of: action) { _, value in
            guard let value else { return }
            browsing = false
            follower.showFeature()
            guard value == .above else { return }
            Task { @MainActor in
                await Task.yield()
                if action == .above { action = .play }
            }
        }
        .task(id: feature?.item.id) {
            if let id = feature?.item.id { await follower.load(id, model: model) }
        }
        .task(id: feature == nil) {
            guard feature != nil, !follower.claimedFocus else { return }
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled else { return }
            if action == nil, follower.card == nil { action = .play }
            follower.claimedFocus = true
        }
    }

    // MARK: Rows

    /// Up from the first row. It holds focus until Resume is drawn. It scrolls
    /// with the rows, so from a lower row the row above is always nearer: it
    /// needs no rule about when it may take focus, which two quick Ups outran.
    /// It sits above all of them, a row that offers Retry included.
    @ViewBuilder private var bandReturn: some View {
        if feature != nil, small || action == .above {
            Button {} label: { Palette.bg.opacity(0.02).frame(maxWidth: .infinity).frame(height: 24) }
                .buttonStyle(EncoreTVUnseenButtonStyle())
                .focused($action, equals: .above)
                .focusSection()
                .accessibilityLabel(feature?.eyebrow ?? "")
                .accessibilityIdentifier("home-band-return")
        }
    }

    private var shelves: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: MarqueeTVMetrics.rowSpacing) {
                    recovery
                    ForEach(rows) { row in
                        EncoreTVHomeRowView(row: row, arrives: feature == nil && row.id == rows.first?.id,
                                            follower: follower, focused: { if !browsing { browsing = true } }, openBinge: openBinge)
                            .equatable()
                            .id(row.id)
                    }
                    // Out of the way, after the last row.
                    CustomizeHomeButton(action: customize).focusSection()
                }
                .scrollTargetLayout()
                .overlay(alignment: .top) { bandReturn.offset(y: -30) }
                .padding(.bottom, 60)
            }
            .scrollTargetBehavior(.viewAligned)
            .encorePageScroll()
            // Below the fold until the viewer goes there; never the way back up.
            .onChange(of: small) { _, small in if !small, let first = rows.first { proxy.scrollTo(first.id, anchor: .top) } }
        }
    }
}

/// The title, facts and actions above the rows.
private struct EncoreTVBand: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ObservedObject var follower: EncoreTVFollower
    let feature: TvTheaterFeature?
    let opening: EncoreTVSubject?
    let small: Bool
    @ObservedObject var presentation: HomeFeaturePresentation
    let action: FocusState<EncoreTVBandAction?>.Binding

    private var subject: EncoreTVSubject? { small ? follower.followed?.subject ?? opening : opening }
    private var detail: ItemDetail? { follower[subject?.item?.id] }
    private var file: MediaFile? { detail?.files?.first { $0.available != false } }

    var body: some View {
        band.animation(reduceMotion ? nil : .easeOut(duration: 0.28), value: subject)
    }

    @ViewBuilder private var band: some View {
        if let subject {
            VStack(alignment: .leading, spacing: 0) {
                if let eyebrow = small ? follower.followed?.row : feature?.eyebrow {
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
            #if DEBUG
            .accessibilityValue(EncoreTVHomeDraws.reported)
            #endif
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
            .focused(action, equals: .play)
            .accessibilityIdentifier("theater-play")
            .remoteControl("home-feature:play", label: resumes ? "Resume" : "Play") { play(item) }

            NavigationLink(value: item.route) { Text("Details") }
                .buttonStyle(buttonStyle)
                .focused(action, equals: .details)
                .accessibilityIdentifier("theater-details")
                .remoteControl("home-feature:details", label: "Details") { navigation.navigate(to: item.route) }

            if resumes {
                Button("Start over") { play(item, fromStart: true) }
                    .buttonStyle(buttonStyle)
                    .focused(action, equals: .startOver)
                    .accessibilityIdentifier("theater-start-over")
                    .remoteControl("home-feature:restart", label: "Start over") { play(item, fromStart: true) }
            }
        }
        .padding(.top, 26)
        .focusSection()
        .defaultFocus(action, .play, priority: .userInitiated)
    }

    private var buttonStyle: MarqueeTVPillButtonStyle {
        MarqueeTVPillButtonStyle(height: EncoreTVHomeMetrics.buttonHeight, cornerRadius: 12, restingFill: true)
    }

    private func play(_ item: Item, fromStart: Bool = false) {
        if item.isShared { return navigation.requestPlayback(item, fromStart: fromStart) }
        // Sample the visible output before the player cover changes the route.
        presentation.requestPlay(item.id, capabilities: Caps.snapshot(displayPeak: model.hdrDisplayPeak), fromStart: fromStart)
    }
}

/// The band's artwork, behind the whole page.
private struct EncoreTVBandArtwork: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ObservedObject var follower: EncoreTVFollower
    let opening: EncoreTVSubject?
    let small: Bool

    var body: some View {
        let subject = small ? follower.followed?.subject ?? opening : opening
        EncoreTVBackdrop(path: subject?.item?.backdrop ?? follower[subject?.item?.id]?.item.backdrop,
                         height: small ? EncoreTVHomeMetrics.smallArtwork : EncoreTVHomeMetrics.fullArtwork)
            .marqueeProbe("home:artwork")
            .padding(.horizontal, -MarqueeTVMetrics.safeArea.leading)
            .padding(.top, -MarqueeTVMetrics.safeArea.top)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.28), value: subject)
    }
}

/// One row, with the focus and the memory of its own cards. Equal while it
/// shows the same titles, so the page can redraw around it.
private struct EncoreTVHomeRowView: View, Equatable {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let row: EncoreTVHomeRow
    /// Home has no feature, so its first focus is this row's first card.
    let arrives: Bool
    let follower: EncoreTVFollower
    let focused: () -> Void
    let openBinge: (BingeRailCard) -> Void

    @FocusState private var card: MarqueeCardFocus?
    @State private var remembered: Int?

    nonisolated static func == (a: Self, b: Self) -> Bool { a.row == b.row && a.arrives == b.arrives }

    var body: some View {
        shelf
            .onChange(of: card) { old, value in
                if let value {
                    focused()
                    remembered = value.item
                    follower.remembered[row.id] = value.item
                    follower.rest(on: value, in: row, model: model)
                } else if let old { follower.leave(old) }
            }
            .onAppear { remembered = remembered ?? follower.remembered[row.id] }
            .task(id: arrives) {
                guard arrives, !follower.claimedFocus else { return }
                try? await Task.sleep(for: .milliseconds(120))
                guard !Task.isCancelled else { return }
                if follower.card == nil, let id = row.focusIDs.first { card = .init(shelf: row.id, item: id) }
                follower.claimedFocus = true
            }
    }

    @ViewBuilder private var shelf: some View {
        let last = remembered.flatMap { row.focusIDs.contains($0) ? $0 : nil }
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
                .remoteControl(EncoreTVHomeRow.key(entry), label: entry.title, activate: open)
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
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    LazyHStack(alignment: .top, spacing: MarqueeTVMetrics.cardSpacing) { cards }
                        .padding(.vertical, 24)
                }
                .scrollClipDisabled()
                // A card far along is not built until it is scrolled to, and
                // only a built card can take the focus a companion asks for.
                .onChange(of: navigation.focusRequestRevision) { _, _ in
                    guard let key = navigation.requestedFocus, let id = row.listID(key: key) else { return }
                    proxy.scrollTo(id, anchor: .leading)
                }
            }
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
