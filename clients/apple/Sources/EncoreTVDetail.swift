#if os(tvOS)
import SwiftUI

/*
 Focus map — Encore tvOS title page. The full map is ENCORE-TV-FOCUS-MAPS.md §2.5.
   Show / Season                                          ← links, once focus has landed
   [ Resume ]* [ Start over ] [ Watchlist ] [ More ]
   Audio · Subtitles · Version ›                          ← opens the side panel
   Episodes  [card] [card] …                              ← enters on this episode
 • Codecs, the file and the picture's preparation are behind More.
 */

enum EncoreTVDetailMetrics {
    static let artwork: CGFloat = 900
    static let buttonHeight: CGFloat = 72
    /// The copy above the first row, so a season's episodes start at one height
    /// whether or not the title has progress or a synopsis.
    static let header: CGFloat = 644
    static let episodeWidth: CGFloat = 396
    static let copyWidth: CGFloat = 860
}

struct EncoreTVDetailLayout<Actions: View, Selection: View, Notice: View, Rows: View>: View {
    let ancestors: [Item]
    /// Where a title with no ancestors was found: `Libraries › Films`. Text
    /// only, so Up from the actions stays on them.
    var place: [String] = []
    /// False until the page has placed its first focus on Resume.
    let ancestorsTakeFocus: Bool
    let title: String
    var logo: String?
    /// Episode, year and running time; the quality pills follow on the line.
    let metadata: String
    let pills: [String]
    var sourceFormat: String? = nil
    /// The other server a shared title comes from, after the pills.
    var from: String?
    let synopsis: String?
    let progress: MarqueeProgress?
    /// Why the title cannot play, where its progress would be.
    var problem: EncoreTitleProblem?
    let artwork: String?
    @ViewBuilder let actions: Actions
    @ViewBuilder let selection: Selection
    /// Read before pressing Play: errors and the cost of the chosen tracks.
    @ViewBuilder let notice: Notice
    @ViewBuilder let rows: Rows

    var body: some View {
        VStack(alignment: .leading, spacing: MarqueeTVMetrics.rowSpacing) {
            header
                .padding(.top, 30)
                .frame(maxWidth: .infinity, minHeight: EncoreTVDetailMetrics.header, alignment: .topLeading)
                .background(alignment: .topLeading) {
                    EncoreTVBackdrop(path: artwork, height: EncoreTVDetailMetrics.artwork)
                        .marqueeProbe("detail:backdrop")
                        .padding(.top, -MarqueeTVMetrics.safeArea.top)
                        .padding(.horizontal, -MarqueeTVMetrics.safeArea.leading)
                }
            rows
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 0) {
            if !ancestors.isEmpty {
                DetailBreadcrumb(ancestors: ancestors)
                    .disabled(!ancestorsTakeFocus)
                    .padding(.leading, -DetailBreadcrumbMetrics.horizontalPadding)
                    .padding(.bottom, 4)
                    .focusSection()
                    .marqueeProbe("detail:breadcrumb")
            } else if !place.isEmpty {
                HStack(spacing: 14) {
                    ForEach(Array(place.enumerated()), id: \.offset) { index, name in
                        if index > 0 { Image(systemName: "chevron.right").font(.system(size: 18, weight: .semibold)).accessibilityHidden(true) }
                        Text(name).lineLimit(1)
                    }
                }
                .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium))
                .foregroundStyle(Palette.muted)
                .padding(.bottom, 8)
                .accessibilityElement(children: .combine)
            }
            DetailTitle(title: title, logo: logo, size: TitleLogoSize.television) {
                Text(title)
                    .font(.system(size: MarqueeTVMetrics.title, weight: .bold))
                    .foregroundStyle(Palette.onBg)
                    .lineLimit(1)
                    .minimumScaleFactor(0.6)
            }
            .marqueeProbe("detail:title")
            HStack(spacing: 20) {
                if !metadata.isEmpty {
                    Text(metadata)
                        .font(.system(size: MarqueeTVMetrics.body))
                        .foregroundStyle(Palette.muted)
                        .lineLimit(1)
                }
                if !pills.isEmpty { MarqueePillRow(pills: pills, sourceFormat: sourceFormat) }
                if let from { EncoreFrom(serverName: from) }
            }
            .padding(.top, 14)
            if let problem {
                EncoreProblemLine(problem: problem).padding(.top, 26)
            } else if let progress {
                HStack(spacing: 20) {
                    ZStack(alignment: .leading) {
                        Capsule().fill(Palette.onBg.opacity(0.22))
                        Capsule().fill(Palette.accentFill).frame(width: 360 * progress.fraction)
                    }
                    .frame(width: 360, height: 8)
                    Text(progress.label)
                        .font(.system(size: MarqueeTVMetrics.secondary, weight: .medium))
                        .foregroundStyle(Palette.onBg)
                }
                .padding(.top, 26)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(progress.label)
            }
            HStack(alignment: .top, spacing: 20) { actions }
                .padding(.top, 28)
                .focusSection()
            HStack { selection; Spacer(minLength: 0) }
                .padding(.top, 18)
                .focusSection()
                .marqueeProbe("detail:selection")
            VStack(alignment: .leading, spacing: 8) { notice }
                .padding(.top, 8)
            if let synopsis, !synopsis.isEmpty {
                Text(synopsis)
                    .font(.system(size: MarqueeTVMetrics.body))
                    .foregroundStyle(Palette.onBg.opacity(0.78))
                    .lineSpacing(5)
                    .lineLimit(3)
                    .frame(maxWidth: EncoreTVDetailMetrics.copyWidth, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 8)
            }
        }
    }
}

/// The selection line as plain text on the page's edge; a white pill on focus.
struct EncoreTVSelectionLine: View {
    let parts: [MarqueeSelectionPart]
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 16) {
                ForEach(Array(parts.enumerated()), id: \.offset) { index, part in
                    if index > 0 { Text("·").opacity(0.6) }
                    HStack(spacing: 10) {
                        Text(part.label).opacity(0.72)
                        Text(part.value).fontWeight(.semibold)
                    }
                }
                Image(systemName: "chevron.right").font(.system(size: MarqueeTVMetrics.secondary, weight: .semibold))
            }
            .lineLimit(1)
        }
        .buttonStyle(Style())
        // The words, not the focused pill around them, meet the page's edge.
        .padding(.leading, -Style.inset)
        .accessibilityLabel(parts.map { "\($0.label) \($0.value)" }.joined(separator: ", "))
        .accessibilityHint("Opens the audio, subtitle and version choices")
        .accessibilityIdentifier("detail:selection")
    }

    private struct Style: ButtonStyle {
        static let inset: CGFloat = 20
        func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration) }
        struct Body: View {
            let configuration: ButtonStyle.Configuration
            @Environment(\.isFocused) private var isFocused
            @Environment(\.accessibilityReduceMotion) private var reduceMotion
            var body: some View {
                configuration.label
                    .font(.system(size: EncoreTVBrowseMetrics.chipText, weight: .medium))
                    .foregroundStyle(isFocused ? MarqueeTVFocus.ink : Palette.onBg)
                    .padding(.horizontal, Style.inset)
                    .frame(height: 56)
                    .background(isFocused ? MarqueeTVFocus.fill : .clear, in: Capsule())
                    .contentShape(Capsule())
                    .compositingGroup()
                    .shadow(color: .black.opacity(isFocused ? 0.5 : 0), radius: 16, y: 8)
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: isFocused)
                    .remoteNativeFocus(isFocused)
            }
        }
    }
}

/// An action's words with the symbol the renderings give it.
struct EncoreTVActionLabel: View {
    let symbol: String?
    let title: String
    /// A start is on its way.
    var busy = false
    var body: some View {
        HStack(spacing: 14) {
            if busy { ProgressView() }
            else if let symbol { Image(systemName: symbol).font(.system(size: 24, weight: .semibold)) }
            Text(title).lineLimit(1)
        }
        .fixedSize()
    }
}

/// A season's episodes. Entered on the episode the page is about; the card
/// opens its episode's own page.
struct EncoreTVEpisodeRail: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let episodes: [Item]
    var season: String?
    /// The episode this page is about, or the next to watch on a season page.
    var current: Int?
    /// The current card on its own page has nowhere further to go.
    var openCurrent: (() -> Void)?
    var badge: (Item) -> BingeBadge? = { _ in nil }
    @FocusState private var focused: Int?
    @State private var remembered: Int?

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            HStack(alignment: .firstTextBaseline, spacing: 20) {
                Text("Episodes")
                    .font(.system(size: MarqueeTVMetrics.section, weight: .semibold))
                    .foregroundStyle(Palette.onBg)
                    .accessibilityAddTraits(.isHeader)
                if let season {
                    Text(season).font(.system(size: MarqueeTVMetrics.secondary, weight: .medium)).foregroundStyle(Palette.muted)
                }
            }
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    LazyHStack(alignment: .top, spacing: MarqueeTVMetrics.cardSpacing) {
                        ForEach(episodes) { episode in
                            let open = {
                                if episode.id == current, let openCurrent { openCurrent() }
                                else { navigation.navigate(to: episode.route) }
                            }
                            Button(action: open) { EncoreTVEpisodeCard(episode: episode, badge: badge(episode)) }
                                .buttonStyle(MarqueeTVCardButtonStyle())
                                .focusEffectDisabled()
                                .titleQuickActions(episode)
                                .focused($focused, equals: episode.id)
                                .id(episode.id)
                                .accessibilityIdentifier("episode-card:\(episode.id)")
                                .remoteControl("detail:children:item:\(episode.id)", label: episode.title, activate: open)
                        }
                    }
                    .padding(.vertical, 24)
                }
                .scrollClipDisabled()
                .padding(.vertical, -24)
                .onAppear { if let start = remembered ?? current { proxy.scrollTo(start, anchor: .leading) } }
                .onChange(of: navigation.focusRequestRevision) { _, _ in
                    guard let key = navigation.requestedFocus, let id = MediaRow.realizedItemID(key: key, shelf: "detail:children") else { return }
                    proxy.scrollTo(id, anchor: .leading)
                }
            }
        }
        .focusSection()
        .defaultFocus($focused, remembered ?? current ?? episodes.first?.id, priority: .userInitiated)
        .onChange(of: focused) { _, id in if let id { remembered = id } }
    }
}

struct EncoreTVEpisodeCard: View {
    let episode: Item
    var badge: BingeBadge?

    var body: some View {
        let width = EncoreTVDetailMetrics.episodeWidth, height = width * 9 / 16
        VStack(alignment: .leading, spacing: 12) {
            MarqueeTVArtwork(width: width, height: height, radius: 12) {
                AuthImage(path: episode.backdrop ?? episode.poster, targetSize: CGSize(width: width, height: height))
                    .frame(width: width, height: height)
                    .clipped()
                    .overlay {
                        LinearGradient(colors: [.black.opacity(0.72), .black.opacity(0)], startPoint: .top, endPoint: .center)
                    }
                    .overlay(alignment: .topLeading) {
                        HStack(alignment: .firstTextBaseline, spacing: 12) {
                            Text(title).lineLimit(1)
                            Spacer(minLength: 0)
                            if episode.watch?.watched == true { Image(systemName: "checkmark").accessibilityLabel("Watched") }
                        }
                        .font(.system(size: MarqueeTVMetrics.body - 2, weight: .semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 22).padding(.top, 16)
                    }
                    .encoreProgressLine(episode)
            }
            if let badge { BingeEpisodeBadgeView(badge: badge).accessibilityIdentifier("binge-badge:\(episode.id)") }
        }
        .frame(width: width, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([title, episode.watch?.watched == true ? "watched" : nil, EncoreTitleFacts.timeLeft(episode), badge?.text]
            .compactMap { $0 }.joined(separator: ", "))
    }

    private var title: String { [episode.episodeNumber.map(String.init), episode.title].compactMap { $0 }.joined(separator: " · ") }
}

/// What the file is and what the server has prepared for it, behind More. The
/// facts are read in blocks, because a television page scrolls only with focus.
struct EncoreTVFactsPanel<Extra: View>: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let scope: String
    let rows: [TrackFacts.FactRow]
    @ViewBuilder let extra: Extra

    private var blocks: [[TrackFacts.FactRow]] {
        stride(from: 0, to: rows.count, by: 4).map { Array(rows[$0..<min($0 + 4, rows.count)]) }
    }

    var body: some View {
        EncoreSidePanel(title: "Technical details") {
            ForEach(Array(blocks.enumerated()), id: \.offset) { index, block in
                Button {} label: { FactRowsView(rows: block).frame(maxWidth: .infinity, alignment: .leading) }
                    .buttonStyle(MarqueeTVReadingBlockStyle())
                    .accessibilityRemoveTraits(.isButton)
                    .accessibilityIdentifier("info:facts:\(index)")
                    .remoteControl("info:facts:\(index)", label: "Details part \(index + 1)") {}
            }
            extra
        }
        .remoteScope(scope)
        .onAppear {
            let keys = blocks.indices.map { "info:facts:\($0)" }
            navigation.setOrder(scope: scope, keys: keys, columns: 1)
            if let first = keys.first { navigation.focusControl(scope: scope, key: first) }
        }
    }
}
#endif
