#if os(iOS)
import SwiftUI

// Encore's title page on iPhone and iPad. DetailView owns the title, what
// plays and every action; these are the arrangements it is drawn in.

/// Something a title page can do. The first few are buttons, the rest are in
/// More.
struct EncoreDetailAction: Identifiable {
    let id: String
    /// What the button says, short enough for a third of a phone.
    let label: String
    /// The same for large text.
    var tight: String?
    /// What More and VoiceOver say.
    var full: String?
    let symbol: String
    var enabled = true
    /// What a companion remote's Select does, where that is not the same.
    var remote: (() -> Void)?
    let run: () -> Void
}

/// The room around the page that its artwork may fill.
private struct DetailSafeAreaKey: EnvironmentKey { static let defaultValue = EdgeInsets() }

extension EnvironmentValues {
    var detailSafeArea: EdgeInsets {
        get { self[DetailSafeAreaKey.self] }
        set { self[DetailSafeAreaKey.self] = newValue }
    }
}

struct EncoreTouchDetailPage<Primary: View, Notice: View, Rows: View>: View {
    @Environment(\.shelfStyle) private var style
    @Environment(\.detailSafeArea) private var safeArea
    @Environment(\.detailViewportWidth) private var viewport
    @Environment(\.verticalSizeClass) private var height
    let title: String
    let logo: String?
    let metadata: String
    let pills: [String]
    /// The other server a shared title comes from, after the pills.
    var from: String?
    let synopsis: String?
    let artwork: String?
    let poster: String?
    /// A show or a season: its episodes are the page, so the head is short.
    let series: Bool
    /// The left half of a tablet, with the episodes beside it: a phone's
    /// arrangement at a tablet's size.
    var column = false
    let actions: [EncoreDetailAction]
    let selection: EncoreSelectionText?
    /// Why the title cannot play, above its actions.
    var problem: EncoreTitleProblem?
    let more: () -> Void
    @ViewBuilder let primary: Primary
    /// Read before pressing Play: errors, a missing file, the cost of the
    /// chosen tracks.
    @ViewBuilder let notice: Notice
    @ViewBuilder let rows: Rows

    var body: some View {
        if style.wide { pad } else { phone }
    }

    // MARK: iPhone

    /// Where the title starts, from the top of the screen. A phone on its side
    /// has no room for artwork above it.
    private var titleTop: CGFloat {
        if height == .compact { return safeArea.top + 60 }
        if column { return 312 }
        return max(series ? 176 : 214, safeArea.top + 64)
    }

    private var phone: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                DetailTitle(title: title, logo: logo, size: TitleLogoSize.compact) {
                    Text(title).font(column ? .largeTitle.bold() : .title.bold()).foregroundStyle(Palette.onBg)
                        .lineLimit(3).fixedSize(horizontal: false, vertical: true)
                }
                if !metadata.isEmpty {
                    Text(metadata).font(.subheadline).foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 4)
                }
                if !pills.isEmpty || from != nil {
                    ScrollView(.horizontal, showsIndicators: false) { HStack(spacing: 12) { marks } }
                        .scrollClipDisabled()
                        .padding(.top, 10)
                }
                if let problem { EncoreProblemLine(problem: problem).padding(.top, 16) }
                primary.padding(.top, 14)
                if !actions.isEmpty { EncoreDetailButtons(actions: actions).padding(.top, 10) }
                if let selection { EncoreSelectionLine(selection: selection, boxed: true).padding(.top, 10) }
                VStack(alignment: .leading, spacing: 8) { notice }.padding(.top, 10)
                if !series, let synopsis, !synopsis.isEmpty {
                    EncoreSynopsis(text: synopsis, lines: 3, font: .subheadline)
                }
            }
            .padding(.top, titleTop - safeArea.top)
            .pageMargin()
            rows.padding(.top, 12)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(alignment: .top) { phoneArtwork }
        .padding(.bottom, 24)
    }

    private var phoneArtwork: some View {
        Color.clear
            .overlay {
                AuthImage(path: artwork ?? poster, placeholderTitle: "", targetSize: CGSize(width: 430, height: 310))
            }
            .clipped()
            .overlay {
                LinearGradient(stops: [.init(color: Palette.bg.opacity(0.3), location: 0), .init(color: Palette.bg.opacity(0), location: 0.25),
                                       .init(color: Palette.bg.opacity(0.62), location: 0.66), .init(color: Palette.bg, location: 1)],
                               startPoint: .top, endPoint: .bottom)
            }
            .frame(height: column ? 400 : series ? 270 : 310)
            .padding(.leading, -safeArea.leading).padding(.trailing, -safeArea.trailing)
            .padding(.top, -safeArea.top)
            .accessibilityHidden(true)
            .allowsHitTesting(false)
    }

    // MARK: iPad

    private var showsPoster: Bool { !series && poster != nil && (viewport ?? 0) >= 900 }

    private var pad: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 48) {
                VStack(alignment: .leading, spacing: 0) {
                    DetailTitle(title: title, logo: logo, size: CGSize(width: 420, height: 96)) {
                        Text(title).font(.system(size: 54, weight: .bold)).foregroundStyle(Palette.onBg)
                            .lineLimit(2).minimumScaleFactor(0.6)
                    }
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 12) { facts }
                        VStack(alignment: .leading, spacing: 8) { facts }
                    }
                    .padding(.top, 10)
                    if series, let synopsis, !synopsis.isEmpty {
                        EncoreSynopsis(text: synopsis, lines: 2, font: .callout).frame(maxWidth: 620, alignment: .leading).padding(.top, 10)
                    }
                    if let problem { EncoreProblemLine(problem: problem).padding(.top, 20) }
                    buttons.padding(.top, 20)
                    if let selection { EncoreSelectionLine(selection: selection, boxed: false).padding(.top, 12) }
                    VStack(alignment: .leading, spacing: 8) { notice }.padding(.top, 8)
                    if !series, let synopsis, !synopsis.isEmpty {
                        EncoreSynopsis(text: synopsis, lines: 4, font: .callout).frame(maxWidth: 620, alignment: .leading).padding(.top, 10)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if showsPoster {
                    AuthImage(path: poster, placeholderTitle: title, targetSize: CGSize(width: 200, height: 300))
                        .frame(width: 200, height: 300).clipped()
                        .background(Palette.surfaceHi)
                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                        .shadow(color: .black.opacity(0.4), radius: 18, y: 8)
                        .accessibilityHidden(true)
                }
            }
            // Below Back, which stays at the page's top corner.
            .padding(.top, series ? 60 : 64)
            .padding(.bottom, series ? 28 : 36)
            .pageMargin()
            .background(alignment: .top) {
                EncoreTouchBackdrop(path: artwork ?? poster)
                    .padding(.top, -safeArea.top)
                    .padding(.leading, -safeArea.leading).padding(.trailing, -safeArea.trailing)
            }
            if series { Palette.outline.frame(height: 1).pageMargin().padding(.bottom, 16) }
            rows
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.bottom, 32)
    }

    @ViewBuilder private var facts: some View {
        if !metadata.isEmpty { Text(metadata).font(.callout).foregroundStyle(Palette.muted).lineLimit(1) }
        marks
    }

    @ViewBuilder private var marks: some View {
        if !pills.isEmpty { MarqueePillRow(pills: pills, touch: true) }
        if let from { EncoreFrom(serverName: from) }
    }

    /// One line while it fits; a narrow window puts Resume on its own.
    private var buttons: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) {
                primary.frame(minWidth: 280).fixedSize()
                secondary
            }
            VStack(alignment: .leading, spacing: 12) {
                primary.frame(maxWidth: 420)
                HStack(spacing: 12) { secondary }
            }
        }
    }

    @ViewBuilder private var secondary: some View {
        ForEach(actions) { EncoreDetailButton(action: $0, fills: false) }
        EncoreMoreButton(action: more, round: false)
    }
}

// MARK: - Buttons

private struct EncoreDetailButton: View {
    @Environment(\.dynamicTypeSize) private var text
    let action: EncoreDetailAction
    let fills: Bool
    private var label: String { fills && text > .xLarge && !text.isAccessibilitySize ? action.tight ?? action.label : action.label }
    var body: some View {
        Button(action: action.run) {
            HStack(spacing: 7) {
                Image(systemName: action.symbol).font(.footnote.weight(.bold))
                Text(label).lineLimit(1).minimumScaleFactor(0.6)
            }
        }
        .buttonStyle(EncoreButtonStyle(height: fills ? 44 : 48, fills: fills, inset: fills ? 6 : 16))
        .disabled(!action.enabled)
        .accessibilityLabel(action.full ?? action.label)
        .accessibilityIdentifier("detail:" + action.id)
        .remoteControl("detail:" + action.id, label: action.full ?? action.label, activate: action.remote ?? action.run)
    }
}

/// Equal buttons in one row; one above another once the text is too large for
/// a third of the width.
private struct EncoreDetailButtons: View {
    @Environment(\.dynamicTypeSize) private var text
    let actions: [EncoreDetailAction]
    var body: some View {
        let layout = text.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 8)) : AnyLayout(HStackLayout(spacing: 8))
        layout { ForEach(actions) { EncoreDetailButton(action: $0, fills: true) } }
    }
}

struct EncoreMoreButton: View {
    let action: () -> Void
    let round: Bool
    var body: some View {
        Group {
            if round { Button(action: action) { EncoreRoundLabel(symbol: "ellipsis", selected: false) }.buttonStyle(.plain) }
            else { Button(action: action) { Image(systemName: "ellipsis") }.buttonStyle(EncoreButtonStyle(fills: false, inset: 15)) }
        }
        .accessibilityLabel("More")
        .accessibilityIdentifier("detail:more")
        .remoteControl("detail:more", label: "More", activate: action)
    }
}

// MARK: - Audio, subtitles and version

struct EncoreSelectionText {
    let text: String
    /// Nil when there is nothing to choose between.
    let open: (() -> Void)?

    /// `English 5.1 · Subtitles off · 4K`
    static func line(audio: String?, subtitles: String?, version: String?) -> String {
        let subtitles = subtitles.map { ["Off", "None"].contains($0) ? "Subtitles off" : "Subtitles " + $0 }
        return [audio, subtitles, version].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

private struct EncoreSelectionLine: View {
    let selection: EncoreSelectionText
    let boxed: Bool
    var body: some View {
        if let open = selection.open {
            Button(action: open) { label(chevron: true) }
                .buttonStyle(.plain)
                .accessibilityHint("Opens the audio, subtitle and version choices")
                .accessibilityIdentifier("detail:selection")
                .remoteControl("detail:selection", label: "Choose audio, subtitles and version", activate: open)
        } else if !selection.text.isEmpty { label(chevron: false) }
    }

    @ViewBuilder private func label(chevron: Bool) -> some View {
        let line = HStack(spacing: 12) {
            if !boxed { Image(systemName: "speaker.wave.2").foregroundStyle(Palette.muted).accessibilityHidden(true) }
            Text(selection.text).font(.subheadline.weight(.semibold)).foregroundStyle(Palette.onBg)
                .lineLimit(2).multilineTextAlignment(.leading)
            if boxed { Spacer(minLength: 0) }
            if chevron {
                Image(systemName: "chevron.right").font(.subheadline.weight(.semibold)).foregroundStyle(Palette.muted).accessibilityHidden(true)
            }
        }
        if boxed {
            let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
            line.padding(.horizontal, 15).padding(.vertical, 6)
                .frame(maxWidth: .infinity, minHeight: 48)
                .background(Palette.surface, in: shape).overlay { shape.stroke(Palette.outline, lineWidth: 1) }
                .contentShape(shape)
        } else {
            line.frame(minHeight: 44).contentShape(Rectangle())
        }
    }
}

// MARK: - Synopsis

/// A few lines, and the rest when asked for.
struct EncoreSynopsis: View {
    let text: String
    let lines: Int
    let font: Font
    @State private var expanded = false
    @State private var shown: CGFloat = 0
    @State private var whole: CGFloat = 0
    private var cut: Bool { !expanded && whole > shown + 1 }

    var body: some View {
        Text(text).font(font).lineSpacing(2).foregroundStyle(Palette.onBg.opacity(0.78))
            .lineLimit(expanded ? nil : lines)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { shown = $0 }
            .background(alignment: .top) {
                Text(text).font(font).lineSpacing(2).fixedSize(horizontal: false, vertical: true).hidden()
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { whole = $0 }
                    .accessibilityHidden(true)
            }
            .overlay(alignment: .bottomTrailing) {
                if cut {
                    Text("More").font(font.weight(.semibold)).foregroundStyle(Palette.onBg)
                        .padding(.leading, 44)
                        .background(LinearGradient(stops: [.init(color: Palette.bg.opacity(0), location: 0), .init(color: Palette.bg, location: 0.4)],
                                                   startPoint: .leading, endPoint: .trailing))
                        .accessibilityHidden(true)
                }
            }
            .contentShape(Rectangle())
            .onTapGesture { if cut || expanded { expanded.toggle() } }
            .accessibilityAction(named: expanded ? "Less" : "More") { expanded.toggle() }
            .accessibilityIdentifier("detail:synopsis")
    }
}

// MARK: - Seasons and episodes

enum EncoreEpisodes {
    /// `4 · The Crossing`
    static func title(_ episode: Item) -> String {
        [episode.episodeNumber.map(String.init), episode.title].compactMap { $0 }.joined(separator: " · ")
    }

    /// `52 min · 24 min left`; what is left alone where there is no room.
    static func line(_ episode: Item, short: Bool = false) -> String {
        let left = EncoreTitleFacts.timeLeft(episode)
        if short, let left { return left }
        let runtime = episode.runtimeMs.flatMap { $0 > 0 ? DetailView.tvRuntimeLabel($0) : nil }
        return [runtime, left].compactMap { $0 }.joined(separator: " · ")
    }

    /// How many watched episodes a list may fold away at its top: at least
    /// two, and never the whole season.
    static func folded(_ episodes: [Item]) -> Int {
        let run = episodes.prefix { $0.watch?.watched == true }.count
        return run >= 2 && run < episodes.count ? run : 0
    }

    static func foldedLine(_ episodes: ArraySlice<Item>) -> String {
        guard let first = episodes.first?.episodeNumber, let last = episodes.last?.episodeNumber else { return "\(episodes.count) episodes watched" }
        return "Episodes \(first) to \(last) watched"
    }

    /// The season a show opens on: the one with the next episode, else the
    /// first that is not finished.
    static func season(in seasons: [Item], next: PlayContext?) -> Int? {
        if let number = next?.subtitle.flatMap(seasonNumber), let match = seasons.first(where: { $0.seasonNumber == number }) { return match.id }
        let regular = seasons.filter { ($0.seasonNumber ?? 1) > 0 }
        return (regular.first { !$0.isFullyWatched } ?? regular.first ?? seasons.first)?.id
    }

    /// The `S2 E4` a play context's subtitle ends in.
    static func code(_ subtitle: String?) -> (season: Int, episode: Int)? {
        guard let subtitle, let match = subtitle.firstMatch(of: /S(\d+)\D+(\d+)\s*$/),
              let season = Int(match.1), let episode = Int(match.2) else { return nil }
        return (season, episode)
    }
    private static func seasonNumber(_ subtitle: String) -> Int? { code(subtitle)?.season }

    static func count(_ season: Item) -> String? {
        guard let count = season.rollup?.leaves ?? season.childCount, count > 0 else { return nil }
        return "\(count) \(count == 1 ? "episode" : "episodes")"
    }

    static func watched(_ episodes: [Item]) -> String? {
        let watched = episodes.filter { $0.watch?.watched == true }.count
        guard watched > 0 else { return nil }
        return watched == episodes.count ? "All watched" : "\(watched) of \(episodes.count) watched"
    }
}

struct EncoreSeasonBrowser: View {
    @Environment(\.shelfStyle) private var style
    @Environment(\.detailViewportWidth) private var viewport
    let seasons: [Item]
    let selected: Int?
    /// Nil while it loads.
    let episodes: [Item]?
    let failed: Bool
    let badge: (Item) -> BingeBadge?
    let pick: (Int) -> Void
    let openPicker: () -> Void
    let retry: () -> Void
    /// Names the season where there is no choice of one.
    var heading: String?
    /// The episode the page is about: listed, with nowhere further to go.
    var current: Int?
    var thumbnail: CGFloat = 128

    /// More than this and the chips become one that opens the list.
    static let chipLimit = 6

    private var season: Item? { seasons.first { $0.id == selected } }

    var body: some View {
        if style.wide { pad } else { phone }
    }

    // MARK: iPhone

    private var phone: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let heading {
                Text(heading).font(style.heading).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                    .frame(minHeight: 44).pageMargin()
            } else if seasons.count > Self.chipLimit {
                EncoreValueChip(name: "Season", value: season?.title ?? "Choose", action: openPicker)
                    .remoteControl("detail:season", label: "Choose a season", activate: openPicker)
                    .pageMargin()
            } else if seasons.count > 1 {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) { ForEach(seasons) { chip($0) } }.pageMargin()
                }
            }
            EncoreEpisodeList(episodes: episodes, failed: failed, badge: badge, columns: 1, thumbnail: thumbnail, current: current, retry: retry)
                .id(selected)
                .pageMargin()
                .padding(.top, 8)
        }
    }

    private func chip(_ season: Item) -> some View {
        let on = season.id == selected
        return Button { pick(season.id) } label: {
            Text(season.title).font(.subheadline.weight(.semibold)).lineLimit(1).fixedSize()
                .foregroundStyle(on ? Palette.tint : Palette.onBg)
                .padding(.horizontal, 16).frame(minHeight: 36)
                .background(on ? Palette.surfaceHi : Palette.surface, in: Capsule())
                .overlay { Capsule().stroke(on ? Palette.muted : Palette.outline, lineWidth: 1) }
                .frame(minHeight: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityIdentifier("season:\(season.id)")
        .remoteControl("detail:season:\(season.id)", label: season.title) { pick(season.id) }
    }

    // MARK: iPad

    private var pad: some View {
        let width = viewport ?? 1194
        let side: CGFloat = width >= 1000 ? 240 : 200
        let room = width - EncoreMetrics.widePageMargin * 2 - (seasons.count > 1 ? side + 32 : 0)
        return HStack(alignment: .top, spacing: 32) {
            if seasons.count > 1 {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Seasons").font(.title2.bold()).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                        .frame(minHeight: 36).padding(.bottom, 4)
                    ForEach(seasons) { row($0) }
                }
                .frame(width: side)
            }
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(season?.title ?? "Episodes").font(.title2.bold()).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                    if let watched = episodes.flatMap(EncoreEpisodes.watched) {
                        Text(watched).font(.callout).foregroundStyle(Palette.muted)
                    }
                }
                .frame(minHeight: 36).padding(.bottom, 8)
                EncoreEpisodeList(episodes: episodes, failed: failed, badge: badge, columns: room >= 760 ? 2 : 1, thumbnail: 176, retry: retry)
                    .id(selected)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .pageMargin()
    }

    private func row(_ season: Item) -> some View {
        let on = season.id == selected
        return Button { pick(season.id) } label: {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(season.title).font(.callout.weight(.semibold)).foregroundStyle(on ? Palette.tint : Palette.onBg).lineLimit(2)
                    if let count = EncoreEpisodes.count(season) { Text(count).font(.footnote).foregroundStyle(Palette.muted) }
                }
                Spacer(minLength: 8)
                if on { Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(Palette.onBg).accessibilityHidden(true) }
            }
            .padding(.horizontal, 16).padding(.vertical, 8)
            .frame(maxWidth: .infinity, minHeight: 56, alignment: .leading)
            .background { if on { RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Palette.surfaceHi) } }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(on ? [.isButton, .isSelected] : .isButton)
        .accessibilityIdentifier("season:\(season.id)")
        .remoteControl("detail:season:\(season.id)", label: season.title) { pick(season.id) }
    }
}

private struct EncoreEpisodeList: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let episodes: [Item]?
    let failed: Bool
    let badge: (Item) -> BingeBadge?
    let columns: Int
    let thumbnail: CGFloat
    var current: Int?
    let retry: () -> Void
    @State private var unfolded = false

    var body: some View {
        if let episodes, !episodes.isEmpty {
            // A tablet shows the whole season; a phone starts at the next one.
            let folded = thumbnail < 150 ? EncoreEpisodes.folded(episodes) : 0
            VStack(alignment: .leading, spacing: 12) {
                if folded > 0 { foldLine(episodes.prefix(folded)) }
                LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 20, alignment: .top), count: columns), alignment: .leading,
                          spacing: columns > 1 || thumbnail > 150 ? 20 : 12) {
                    ForEach(unfolded ? episodes : Array(episodes.dropFirst(folded))) { row($0) }
                }
            }
        } else if failed {
            EncoreTouchMessage(symbol: "exclamationmark.triangle", title: "Couldn't load the episodes", detail: "Check the connection and try again.",
                               button: "Try again", action: retry)
        } else if episodes != nil {
            Text("No episodes in this season.").font(.subheadline).foregroundStyle(Palette.muted).padding(.vertical, 24)
        } else {
            ProgressView().tint(Palette.muted).frame(maxWidth: .infinity).padding(.vertical, 40)
        }
    }

    private func foldLine(_ watched: ArraySlice<Item>) -> some View {
        Button { withAnimation(.easeOut(duration: 0.2)) { unfolded.toggle() } } label: {
            HStack(spacing: 10) {
                Image(systemName: "checkmark").font(.footnote.weight(.bold)).foregroundStyle(Palette.muted)
                Text(EncoreEpisodes.foldedLine(watched)).font(.subheadline.weight(.medium)).foregroundStyle(Palette.muted)
                Spacer(minLength: 0)
                Image(systemName: unfolded ? "chevron.up" : "chevron.down").font(.footnote.weight(.semibold)).foregroundStyle(Palette.muted)
            }
            .frame(minHeight: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityHint(unfolded ? "Hides them" : "Shows them")
        .accessibilityIdentifier("season:watched")
    }

    @ViewBuilder private func row(_ episode: Item) -> some View {
        if episode.id == current {
            EncoreEpisodeRow(episode: episode, thumbnail: thumbnail, badge: badge(episode))
                .accessibilityIdentifier("episode-card:\(episode.id)")
        } else { link(episode) }
    }

    private func link(_ episode: Item) -> some View {
        let open = { navigation.navigate(to: episode.route) }
        return NavigationLink(value: episode.route) {
            EncoreEpisodeRow(episode: episode, thumbnail: thumbnail, badge: badge(episode))
        }
        .buttonStyle(.plain)
        .titleQuickActions(episode)
        .accessibilityIdentifier("episode-card:\(episode.id)")
        .remoteControl("detail:children:item:\(episode.id)", label: episode.title, activate: open)
    }
}

private struct EncoreEpisodeRow: View {
    @Environment(\.dynamicTypeSize) private var text
    let episode: Item
    let thumbnail: CGFloat
    let badge: BingeBadge?

    var body: some View {
        let height = (thumbnail * 9 / 16).rounded()
        let wide = thumbnail > 150
        let watched = episode.watch?.watched == true
        let line = EncoreEpisodes.line(episode)
        // Large text takes the width under the picture instead of beside it.
        let layout = text.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
            : AnyLayout(HStackLayout(alignment: .top, spacing: wide ? 16 : 12))
        layout {
            AuthImage(path: episode.backdrop ?? episode.poster, placeholderTitle: "", targetSize: CGSize(width: thumbnail, height: height))
                .frame(width: thumbnail, height: height).clipped()
                .opacity(episode.isOffloaded ? 0.5 : 1)
                .background(Palette.surfaceHi)
                .encoreProgressLine(episode)
                .clipShape(RoundedRectangle(cornerRadius: wide ? 12 : 8, style: .continuous))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: wide ? 4 : 2) {
                Text(EncoreEpisodes.title(episode)).font((wide ? Font.callout : .subheadline).weight(.semibold))
                    .foregroundStyle(Palette.onBg).lineLimit(text > .xLarge ? 2 : 1)
                if watched || !line.isEmpty {
                    HStack(spacing: 6) {
                        if watched { Image(systemName: "checkmark").font(.caption2.weight(.bold)).accessibilityLabel("Watched") }
                        Text(watched ? ["Watched", line].filter { !$0.isEmpty }.joined(separator: " · ") : line).lineLimit(1)
                    }
                    .font(.footnote)
                    .foregroundStyle(EncoreTitleFacts.timeLeft(episode) == nil ? Palette.muted : Palette.onBg)
                }
                if let overview = episode.overview, !overview.isEmpty {
                    Text(overview).font(.footnote).foregroundStyle(Palette.muted).lineLimit(2)
                }
                if let badge { BingeEpisodeBadgeView(badge: badge).accessibilityIdentifier("binge-badge:\(episode.id)") }
            }
            .multilineTextAlignment(.leading)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(minHeight: height, alignment: .top)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

/// The season an episode belongs to, under its own page: opens on the episode.
struct EncoreEpisodeShelf: View {
    @Environment(\.shelfStyle) private var style
    @Environment(\.pageMargin) private var margin
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let season: Item
    let episodes: [Item]
    let current: Int
    let badge: (Item) -> BingeBadge?

    var body: some View {
        let width: CGFloat = style.wide ? 232 : 160
        VStack(alignment: .leading, spacing: style.headingGap) {
            HStack {
                Text(season.title).font(style.heading).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 12)
                NavigationLink(value: season.route) {
                    Text("All episodes").font(.subheadline.weight(.semibold)).foregroundStyle(Palette.muted)
                        .frame(minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("detail:all-episodes")
            }
            .frame(minHeight: 44)
            .pageMargin()
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    LazyHStack(alignment: .top, spacing: style.spacing) {
                        ForEach(episodes) { episode in
                            let open = { if episode.id != current { navigation.navigate(to: episode.route) } }
                            Button(action: open) {
                                VStack(alignment: .leading, spacing: 4) {
                                    EncoreTouchCard(path: episode.backdrop ?? episode.poster, title: EncoreEpisodes.title(episode),
                                                    line: episode.watch?.watched == true ? "Watched" : EncoreEpisodes.line(episode, short: true),
                                                    size: CGSize(width: width, height: (width * 9 / 16).rounded()), radius: 12, item: episode)
                                    if let badge = badge(episode) { BingeEpisodeBadgeView(badge: badge) }
                                }
                            }
                            .buttonStyle(.plain)
                            .titleQuickActions(episode)
                            .accessibilityAddTraits(episode.id == current ? .isSelected : [])
                            .accessibilityIdentifier("episode-card:\(episode.id)")
                            .remoteControl("detail:children:item:\(episode.id)", label: episode.title, activate: open)
                            .id(episode.id)
                        }
                    }
                    .scrollTargetLayout()
                }
                .contentMargins(.horizontal, margin, for: .scrollContent)
                .onAppear { proxy.scrollTo(current, anchor: .leading) }
            }
        }
        .padding(.vertical, style.rowPadding)
    }
}
#endif
