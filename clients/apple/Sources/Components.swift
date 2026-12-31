import SwiftUI

#if os(tvOS)
let screenHPad: CGFloat = 64
private let shelfPosterWidth: CGFloat = 190
private let shelfLandscapeWidth: CGFloat = 360
#else
let screenHPad: CGFloat = 20
private let shelfPosterWidth: CGFloat = 132
private let shelfLandscapeWidth: CGFloat = 250
#endif

enum MediaRowStyle: Equatable {
    case poster
    case landscape
    case episode
}

/// Keeps the system focus modifier in one inspectable view type. Shelves and
/// detail headers use this wrapper directly, so XCTest can distinguish their
/// production wiring from an unsectioned view hierarchy.
struct TVNavigationFocusSection<Content: View>: View {
    let content: Content

    @ViewBuilder var body: some View {
        #if os(tvOS)
        content.focusSection()
        #else
        content
        #endif
    }
}

extension View {
    /// On tvOS, the full visual band guides directional focus to its nearest
    /// control. Other platforms keep their ordinary touch layout.
    func tvNavigationFocusSection() -> TVNavigationFocusSection<Self> {
        TVNavigationFocusSection(content: self)
    }
}

enum LandscapeCardCopyStyle: Equatable {
    case plain
    case accentPanel
}

enum EpisodeCardRegion: Equatable {
    case artwork
    case copy
}

enum EpisodeCardAction: Equatable {
    case play
    case navigate(Route)

    var destination: Route? {
        guard case let .navigate(route) = self else { return nil }
        return route
    }
}

/// Keep the region-to-action mapping as a pure contract that XCTest can pin;
/// `EpisodeCard` remains responsible for wiring each mapped action to its own
/// SwiftUI control.
func episodeCardAction(for region: EpisodeCardRegion, itemID: Int) -> EpisodeCardAction {
    switch region {
    case .artwork:
        return .play
    case .copy:
        return .navigate(.item(itemID))
    }
}

/// A Siri Remote cannot focus half a card. tvOS therefore keeps one lifted
/// target and makes Select perform the artwork's primary action: playback.
func tvEpisodeCardSelectionAction() -> EpisodeCardAction {
    .play
}

enum LandscapeAccentPanelMetrics {
    static let fillOpacity = 0.055
    static let strokeOpacity = 0.16
    static let strokeWidth: CGFloat = 0.5
}

struct PosterCard: View {
    /// Set on Marquee tvOS screens: no copy there is under 23 pt.
    @Environment(\.marqueeTV) private var marqueeTV
    @Environment(\.encoreLayout) private var encoreLayout
    let item: Item
    var width: CGFloat = shelfPosterWidth

    @ViewBuilder var body: some View {
        #if os(tvOS)
        if encoreLayout { MarqueeTVPosterCard(item: item, width: width) } else { card }
        #else
        if encoreLayout { EncoreTouchPoster(item: item, width: width) } else { card }
        #endif
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: 5) {
            ZStack(alignment: .bottomLeading) {
                AuthImage(
                    path: item.poster ?? item.backdrop,
                    placeholderTitle: item.title,
                    targetSize: CGSize(width: width, height: width * 1.5)
                )
                    .frame(width: width, height: width * 1.5)
                    .clipped()
                    .background(Palette.surfaceHi)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    // Marquee dims the picture alone, so the badge over it reads.
                    .opacity(item.isOffloaded && Palette.isMarquee ? 0.5 : 1)

                cardBadges

                if item.hasOffloadedLeaves {
                    Text(item.isOffloaded ? "Offloaded" : "\(item.rollup?.offloaded ?? 0) offloaded")
                        .font(.system(.caption2, design: .rounded).weight(.bold))
                        .padding(.horizontal, 8).padding(.vertical, 3)
                        .background(Capsule().fill(Palette.surfaceHi))
                        .foregroundColor(Palette.muted)
                        .padding(6)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                        .accessibilityLabel("Offloaded")
                }

                let fraction = progressFraction(item.watch, runtimeMs: item.runtimeMs)
                if fraction > 0, fraction < 0.98 {
                    GeometryReader { geometry in
                        VStack {
                            Spacer()
                            HStack(spacing: 0) {
                                Rectangle()
                                    .fill(Palette.accent)
                                    .frame(width: geometry.size.width * fraction, height: 4)
                                Rectangle().fill(.white.opacity(0.22)).frame(height: 4)
                            }
                        }
                    }
                }
            }
            .aspectRatio(2 / 3, contentMode: .fit)
            // Offloaded: the files are gone, the title stays — dimmed, not hidden.
            .opacity(item.isOffloaded && !Palette.isMarquee ? 0.5 : 1)

            #if os(tvOS)
            // One title line and one quiet line: a medium row is short
            // enough that two rows fit on the screen.
            Text(item.title)
                .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .semibold))
                .foregroundColor(Palette.onBg)
                .lineLimit(1)
            let quiet = [cardShelfMetadata(item), resolutionLabel(item.resolution) ?? ""]
                .filter { !$0.isEmpty }.joined(separator: " · ")
            if !quiet.isEmpty {
                Text(quiet)
                    .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .medium))
                    .foregroundColor(Palette.muted)
                    .lineLimit(1)
            }
            #else
            Text(item.title)
                .font(.callout.weight(.semibold))
                .foregroundColor(Palette.onBg)
                .lineLimit(1)
            let metadata = cardShelfMetadata(item)
            if let episodeBadges = posterCardEpisodeSummaryBadges(item) {
                if !metadata.isEmpty {
                    Text(metadata)
                        .font(.system(.caption2, design: .rounded).weight(.medium))
                        .foregroundColor(Palette.muted)
                        .lineLimit(1)
                }
                EpisodeMediaSummary(badges: episodeBadges)
            } else if !metadata.isEmpty || resolutionBadge(resolutionLabel(item.resolution)) != nil {
                #if os(tvOS)
                let metadataLayout = AnyLayout(VStackLayout(alignment: .leading, spacing: 5))
                #else
                let metadataLayout = AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
                #endif
                metadataLayout {
                    if !metadata.isEmpty {
                        Text(metadata)
                            .font(.system(.caption2, design: .rounded).weight(.medium))
                    }
                    #if os(iOS)
                    Spacer(minLength: 4)
                    #endif
                    if let trailingResolution = resolutionBadge(resolutionLabel(item.resolution)) {
                        #if os(iOS)
                        IOSWebMediaBadge(badge: trailingResolution)
                        #else
                        Text(trailingResolution.accessibilityLabel)
                            .font(.system(.caption2, design: .monospaced).weight(.bold))
                        #endif
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .foregroundColor(Palette.muted)
                .lineLimit(1)
            }
            #endif
        }
        .frame(width: width, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        // A filled picture is wider or taller than its cell. Clipping hides the
        // rest but leaves it tappable, over the cards on either side.
        .contentShape(Rectangle())
    }

    @ViewBuilder
    private var cardBadges: some View {
        VStack(alignment: .leading, spacing: 5) {
            if item.watch?.watched == true {
                Image(systemName: "checkmark.circle.fill")
                    .foregroundStyle(Palette.accentInk, Palette.accent)
                    .padding(7)
            }
            Spacer()
        }
    }
}

struct LandscapeCard: View {
    /// Set on Marquee tvOS screens: no copy there is under 23 pt.
    @Environment(\.marqueeTV) private var marqueeTV
    let item: Item
    var width: CGFloat = shelfLandscapeWidth
    var reservesEpisodeSubtitleLine = false
    var copyStyle: LandscapeCardCopyStyle = .plain
    @Environment(\.encoreLayout) private var encoreLayout

    @ViewBuilder var body: some View {
        #if os(tvOS)
        if encoreLayout { MarqueeTVLandscapeCard(item: item, width: width) } else { card }
        #else
        if encoreLayout { EncoreTouchLandscape(item: item, width: width) } else { card }
        #endif
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: 5) {
            ZStack(alignment: .bottom) {
                AuthImage(
                    path: item.backdrop ?? item.poster,
                    targetSize: CGSize(width: width, height: width * 9 / 16)
                )
                    .frame(width: width, height: width * 9 / 16)
                    .clipped()
                    .background(Palette.surfaceHi)
                    .clipShape(RoundedRectangle(cornerRadius: 11, style: .continuous))

                let fraction = progressFraction(item.watch, runtimeMs: item.runtimeMs)
                if fraction > 0, fraction < 0.98 {
                    GeometryReader { geometry in
                        VStack {
                            Spacer()
                            Rectangle()
                                .fill(Palette.accent)
                                .frame(width: geometry.size.width * fraction, height: 4)
                        }
                    }
                }
            }
            VStack(alignment: .leading, spacing: 5) {
                if copyStyle == .accentPanel {
                    continueWatchingCopy
                } else {
                    standardLandscapeCopy
                }
            }
            .padding(.horizontal, copyStyle == .accentPanel ? 10 : 0)
            .padding(.vertical, copyStyle == .accentPanel ? 7 : 0)
            .frame(
                width: copyStyle == .accentPanel ? width : nil,
                alignment: .leading
            )
            .background {
                if copyStyle == .accentPanel {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(Palette.accent.opacity(LandscapeAccentPanelMetrics.fillOpacity))
                }
            }
            .overlay {
                if copyStyle == .accentPanel {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .stroke(
                            Palette.accent.opacity(LandscapeAccentPanelMetrics.strokeOpacity),
                            lineWidth: LandscapeAccentPanelMetrics.strokeWidth
                        )
                }
            }
        }
        .frame(width: width, alignment: .leading)
        // A filled picture is wider or taller than its cell. Clipping hides the
        // rest but leaves it tappable, over the cards on either side.
        .contentShape(Rectangle())
    }

    @ViewBuilder
    private var continueWatchingCopy: some View {
        Text(landscapeCardShowTitle(item) ?? item.title)
            #if os(tvOS)
            .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .semibold))
            #else
            .font(.headline.weight(.semibold))
            #endif
            .foregroundColor(Palette.onBg)
            #if os(tvOS)
            .lineLimit(1)
            #else
            .lineLimit(2)
            #endif

        VStack(alignment: .leading, spacing: 5) {
            let detail = continueWatchingDetail(item)
            if !detail.isEmpty {
                Text(detail)
                    .lineLimit(2)
            }
            if let remaining = continueWatchingTimeRemaining(item) {
                Text(remaining)
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
                    .multilineTextAlignment(.trailing)
            }
        }
        #if os(tvOS)
        .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .medium))
        #else
        .font(.system(.caption, design: .rounded).weight(.medium))
        #endif
        .foregroundColor(Palette.muted)
    }

    @ViewBuilder
    private var standardLandscapeCopy: some View {
        #if os(tvOS)
        Text(landscapeCardShowTitle(item) ?? item.title)
            .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .semibold))
            .foregroundColor(Palette.onBg)
            .lineLimit(1)
        let quiet = [landscapeCardShowTitle(item) != nil ? item.title : "", cardShelfMetadata(item)]
            .filter { !$0.isEmpty }.joined(separator: " · ")
        // Always one quiet line, so landscape rows keep a single height.
        Text(quiet.isEmpty ? " " : quiet)
            .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .medium))
            .foregroundColor(Palette.muted)
            .lineLimit(1)
            .accessibilityHidden(quiet.isEmpty)
        #else
        Text(landscapeCardShowTitle(item) ?? item.title)
            #if os(tvOS)
            .font(.callout.weight(.semibold))
            #else
            .font(.headline.weight(.semibold))
            #endif
            .foregroundColor(Palette.onBg)
            .lineLimit(1)

        if landscapeCardShowTitle(item) != nil {
            Text(item.title)
                .font(.caption)
                .foregroundColor(Palette.muted)
                .lineLimit(1)
        }

        let metadata = cardShelfMetadata(item)
        if !metadata.isEmpty {
            Text(metadata)
                .font(.system(.caption2, design: .rounded).weight(.medium))
                .foregroundColor(Palette.muted)
                .lineLimit(1)
        } else {
            Text("Metadata")
                .font(.system(.caption2, design: .rounded).weight(.medium))
                .hidden()
                .accessibilityHidden(true)
        }

        if landscapeCardShowTitle(item) == nil, reservesEpisodeSubtitleLine {
            Text("Episode title")
                .font(.caption)
                .hidden()
                .accessibilityHidden(true)
        }
        #endif
    }
}

struct EpisodeCard: View {
    /// Set on Marquee tvOS screens: no copy there is under 23 pt.
    @Environment(\.marqueeTV) private var marqueeTV
    #if os(tvOS)
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    #endif
    let item: Item
    var width: CGFloat = shelfLandscapeWidth
    var isStarting = false
    var remoteShelf: String? = nil
    /// The episode's binge state, when its show has a plan.
    var badge: BingeBadge? = nil
    let onPlay: () -> Void

    var body: some View {
        #if os(tvOS)
        VStack(alignment: .leading, spacing: 14) {
            Button {
                perform(tvEpisodeCardSelectionAction())
            } label: {
                cardContent
            }
            .posterButtonStyle()
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(episodeCardPlayAccessibilityLabel(item))
            .accessibilityValue(withBingeBadge(tvEpisodeCardAccessibilityValue(item, isStarting: isStarting)))
            .accessibilityIdentifier("episode-card:\(item.id)")
            .modifier(RemoteEpisodePlayModifier(shelf: remoteShelf, item: item, onPlay: onPlay))
            // Select plays; a long press offers the details page and the rest.
            // One focus stop per episode, not a second button under each card.
            .titleQuickActions(item, pressPlays: true)
        }
        .frame(width: width, alignment: .leading)
        // The phone remote's details key stays registered and still
        // navigates. It hangs off the card's (unfocusable) stack rather than
        // the button: a registration inside the button would observe the
        // button's focus and report its details key as focused, racing the
        // play key. Zero size, so it is never a spatial or native stop.
        .background(alignment: .topLeading) {
            Color.clear
                .frame(width: 0, height: 0)
                .accessibilityHidden(true)
                .modifier(RemoteEpisodeDetailsModifier(shelf: remoteShelf, item: item, managesFocus: false))
        }
        #else
        VStack(alignment: .leading, spacing: 8) {
            Button {
                perform(episodeCardAction(for: .artwork, itemID: item.id))
            } label: {
                artwork.contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(episodeCardPlayAccessibilityLabel(item))
            .accessibilityValue(episodeCardPlayAccessibilityValue(item, isStarting: isStarting))

            if let destination = episodeCardAction(
                for: .copy,
                itemID: item.id
            ).destination {
                NavigationLink(value: destination) {
                    copy.contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(episodeCardDetailsAccessibilityLabel(item))
                .accessibilityValue(withBingeBadge(episodeCardDetailsAccessibilityValue(item)))
            }
        }
        .frame(width: width, alignment: .leading)
        .titleQuickActions(item, pressPlays: true)
        #endif
    }

    private var cardContent: some View {
        VStack(alignment: .leading, spacing: 8) {
            artwork
            copy
        }
        .frame(width: width, alignment: .leading)
    }

    private var artwork: some View {
        ZStack(alignment: .bottomLeading) {
            AuthImage(
                path: item.backdrop ?? item.poster,
                targetSize: CGSize(width: width, height: width * 9 / 16)
            )
                .frame(width: width, height: width * 9 / 16)
                .clipped()
                .background(Palette.surfaceHi)
                .clipShape(RoundedRectangle(cornerRadius: 11, style: .continuous))

            LinearGradient(
                colors: [.clear, .black.opacity(0.78)],
                startPoint: .center,
                endPoint: .bottom
            )
            .clipShape(RoundedRectangle(cornerRadius: 11, style: .continuous))

            if item.watch?.watched == true {
                Label("Watched", systemImage: "checkmark.circle.fill")
                    .font(.system(.caption2, design: .monospaced).weight(.semibold))
                    .foregroundColor(.white)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 6)
                    .background(.black.opacity(0.72), in: Capsule())
                    .padding(10)
            }

            let fraction = progressFraction(item.watch, runtimeMs: item.runtimeMs)
            if fraction > 0, fraction < 0.98 {
                GeometryReader { geometry in
                    VStack {
                        Spacer()
                        HStack(spacing: 0) {
                            Rectangle()
                                .fill(Palette.accent)
                                .frame(width: geometry.size.width * fraction, height: 5)
                            Rectangle().fill(.white.opacity(0.2)).frame(height: 5)
                        }
                    }
                }
            }

            if isStarting {
                RoundedRectangle(cornerRadius: 11, style: .continuous)
                    .fill(.black.opacity(0.48))
                ProgressView()
                    .tint(.white)
                    .accessibilityHidden(true)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }

    private var copy: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(episodeCardTitle(item))
                #if os(tvOS)
                .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .semibold))
                #else
                .font(.callout.weight(.semibold))
                #endif
                .foregroundColor(Palette.onBg)
                .lineLimit(1)
            #if os(tvOS)
            if let overview = item.overview, !overview.isEmpty {
                Text(overview)
                    .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .medium))
                    .foregroundColor(Palette.muted)
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            #endif

            Text(episodeCardMeta(item))
                #if os(tvOS)
                .font(.system(size: MarqueeTVType.size(22, marquee: marqueeTV), weight: .medium))
                #else
                .font(.system(.caption, design: .monospaced))
                #endif
                .foregroundColor(Palette.muted)
                .lineLimit(1)

            EpisodeMediaSummary(badges: episodeMediaSummaryBadges(item))

            if let badge {
                BingeEpisodeBadgeView(badge: badge)
                    .accessibilityIdentifier("binge-badge:\(item.id)")
            }
        }
        .frame(width: width, alignment: .leading)
    }

    /// The card is one accessibility element, so its binge state is part of
    /// the value it reads.
    private func withBingeBadge(_ value: String) -> String {
        guard let badge else { return value }
        return value.isEmpty ? badge.text : value + ", " + badge.text
    }

    private func perform(_ action: EpisodeCardAction) {
        switch action {
        case .play:
            onPlay()
        case .navigate:
            assertionFailure("EpisodeCard dispatches navigation through its NavigationLink")
        }
    }
}

private struct RemoteEpisodeDetailsModifier: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let shelf: String?
    let item: Item
    var managesFocus = true
    func body(content: Content) -> some View {
        if let shelf {
            content.remoteControl(shelf + ":details:\(item.id)", label: "Details for " + item.title, managesFocus: managesFocus) {
                navigation.navigate(to: item.route)
            }
        } else { content }
    }
}

/// A readable TV information destination with its own native presentation.
struct TVReadableInformation: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let scope: String
    let title: String
    let text: String

    /// Bound each focus region so even a single long paragraph can be read
    /// to its end without requiring a focus rectangle taller than the sheet.
    static func readingRegions(_ text: String, limit: Int = 360) -> [String] {
        let limit = max(1, limit)
        var regions: [String] = []
        var region = ""
        let paragraphs = text.replacingOccurrences(of: "\r\n", with: "\n").components(separatedBy: "\n\n")
        for paragraph in paragraphs {
            for token in paragraph.split(whereSeparator: \.isWhitespace).map(String.init) {
                var word = token
                if word.count > limit, !region.isEmpty { regions.append(region); region = "" }
                while word.count > limit {
                    regions.append(String(word.prefix(limit)))
                    word = String(word.dropFirst(limit))
                }
                if !region.isEmpty, region.count + word.count + 1 > limit {
                    regions.append(region)
                    region = ""
                }
                if !region.isEmpty { region += " " }
                region += word
            }
            if !region.isEmpty { regions.append(region); region = "" }
        }
        return regions
    }
    private var regions: [String] { Self.readingRegions(text) }
    private var keys: [String] { regions.indices.map { "info:paragraph:\($0)" } + (sidePanel ? [] : ["info:close"]) }
    @Environment(\.encoreLayout) private var encoreLayout
    /// Encore's television panels have no Close row: Back closes them.
    private var sidePanel: Bool {
        #if os(tvOS)
        encoreLayout
        #else
        false
        #endif
    }

    @ViewBuilder var body: some View {
        #if os(tvOS)
        if sidePanel {
            EncoreSidePanel(title: title) { paragraphs }
                .remoteScope(scope)
                .onAppear(perform: enter)
        } else { card }
        #else
        card
        #endif
    }

    private func enter() {
        navigation.setOrder(scope: scope, keys: keys, columns: 1)
        if let first = keys.first { navigation.focusControl(scope: scope, key: first) }
    }

    private var paragraphs: some View {
        ForEach(Array(regions.enumerated()), id: \.offset) { index, region in
            // A native button supplies the focus environment to
            // its style. This reading target has no activation;
            // VoiceOver still describes it as static text.
            Button {} label: { Text(region).font(.body).fixedSize(horizontal: false, vertical: true) }
                .buttonStyle(TVReadableParagraphStyle())
                .accessibilityRemoveTraits(.isButton)
                .accessibilityAddTraits(.isStaticText)
                .id("info:paragraph:\(index)")
                .accessibilityIdentifier("info:paragraph:\(index)")
                .remoteControl("info:paragraph:\(index)", label: "Synopsis part \(index + 1)") {}
        }
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: 24) {
            Text(title).font(.title.bold())
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 24) { paragraphs }
                    // Keep the focus stroke inside the scroll viewport even
                    // when the first or last reading region is at its edge.
                    .padding(8)
                }
                .accessibilityIdentifier("info-reading-scroll")
                .onChange(of: navigation.focusRequestRevision) { _, _ in
                    guard navigation.activeScope == scope, let key = navigation.requestedFocus else { return }
                    proxy.scrollTo(key, anchor: .center)
                }
            }
            Button("Close") { navigation.closeModal() }
                .shelfActionButtonStyle()
                .remoteControl("info:close", label: "Close") { navigation.closeModal() }
        }
        .padding(44)
        .frame(maxWidth: 1100, maxHeight: 800)
        .background(Palette.surface)
        .remoteScope(scope)
        .onAppear(perform: enter)
    }
}

private struct TVReadableParagraphStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { Region(configuration: configuration) }
    private struct Region: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var focused
        var body: some View {
            configuration.label
                .foregroundStyle(Palette.onBg)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(12)
                .background(focused ? Palette.surfaceHi : .clear, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(focused ? Palette.onBg : .clear, lineWidth: 3))
                .remoteNativeFocus(focused)
        }
    }
}

struct EpisodeMediaSummary: View {
    let badges: [ItemMetadataBadge]

    @ViewBuilder
    var body: some View {
        if badges.isEmpty {
            Color.clear
                .frame(height: 20)
                .accessibilityHidden(true)
        } else {
            #if os(iOS)
            HStack(spacing: 5) {
                ForEach(badges) { badge in
                    IOSWebMediaBadge(badge: badge)
                }
            }
            .frame(maxWidth: .infinity, minHeight: 20, alignment: .leading)
            .clipped()
            #else
            Text(badges.map { $0.mark ?? $0.accessibilityLabel }.joined(separator: " · "))
                .font(.system(.caption2, design: .monospaced).weight(.bold))
                .foregroundStyle(Palette.muted)
                .lineLimit(1)
                .frame(maxWidth: .infinity, minHeight: 20, alignment: .leading)
                .accessibilityLabel(badges.map(\.accessibilityLabel).joined(separator: ", "))
            #endif
        }
    }
}

/// Season rows intentionally stop at the two facts that distinguish picture
/// quality at a glance. Codec, audio and file details belong on the episode
/// page; repeating them here would turn a compact shelf into a spec table.
func episodeMediaSummaryBadges(_ item: Item) -> [ItemMetadataBadge] {
    var badges: [ItemMetadataBadge] = []
    if let badge = resolutionBadge(resolutionLabel(item.media?.height ?? item.resolution)) {
        badges.append(badge)
    }
    if let range = PlayerView.dynamicRangeBadge(
        hdr: item.media?.hdr,
        hdrFormat: item.media?.hdrFormat,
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
    return badges
}

/// Poster season shelves stay visually compact on iPhone and iPad, but their
/// episode cards still receive the same resolution/HDR pair as tvOS's
/// landscape cards. Returning `nil` for every other kind keeps ordinary
/// poster shelves on their existing one-line metadata layout.
func posterCardEpisodeSummaryBadges(_ item: Item) -> [ItemMetadataBadge]? {
    guard item.kind == "episode" else { return nil }
    return episodeMediaSummaryBadges(item)
}

/// TV shelves measure every card's copy before reserving the row height.
/// Small shelves can measure their mixed card heights eagerly. Large season
/// shelves stay lazy so opening a daily show does not decode hundreds of images.
private struct MediaShelf<Content: View>: View {
    let spacing: CGFloat
    let itemCount: Int
    @ViewBuilder var content: () -> Content

    var body: some View {
        #if os(tvOS)
        Group {
            if itemCount <= 40 {
                HStack(alignment: .top, spacing: spacing, content: content)
            } else {
                LazyHStack(alignment: .top, spacing: spacing, content: content)
            }
        }.padding(.vertical, 28)
        #else
        LazyHStack(alignment: .top, spacing: spacing, content: content)
        #endif
    }
}

/// The width of a heading leads to the one button in it.
private struct TVHeadingFocusSection: ViewModifier {
    let active: Bool
    @ViewBuilder func body(content: Content) -> some View {
        #if os(tvOS)
        if active { content.focusSection() } else { content }
        #else
        content
        #endif
    }
}

struct MediaRow: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    let title: String
    var remoteShelf: String? = nil
    let items: [Item]
    var style: MediaRowStyle = .poster
    var collection: LibraryCollection?
    var destination: LibraryCollection?
    /// "840 movies", after the title.
    var count: String? = nil
    /// Another server's library: its heading says whose, and See All opens it.
    var sharedLibrary: SharedLibraryRow? = nil
    var landscapeCopyStyle: LandscapeCardCopyStyle = .plain
    var startingEpisodeID: Int?
    var onPlayEpisode: ((Item) -> Void)?
    /// An episode's binge badge, matched by number from the show's plan.
    var episodeBadge: ((Item) -> BingeBadge?)? = nil
    #if os(tvOS)
    @Environment(\.marqueeTV) private var marqueeTV
    private let headingGap: CGFloat = 12
    private let rowPadding: CGFloat = 10
    #else
    @Environment(\.shelfStyle) private var shelfStyle
    @Environment(\.pageMargin) private var railMargin
    private var headingGap: CGFloat { shelfStyle.headingGap }
    private var rowPadding: CGFloat { shelfStyle.rowPadding }
    #endif

    var body: some View {
        if !items.isEmpty || seeAll != nil {
            VStack(alignment: .leading, spacing: headingGap) {
                HStack(alignment: .firstTextBaseline) {
                    headingText
                    #if os(iOS)
                    Spacer()
                    if shelfStyle.encore, let shelf = remoteShelf.flatMap(EncoreShelf.init), items.count > 2 {
                        EncoreSeeAll(title: title) { EncoreShelfPage(title: title, shelf: shelf) }
                    }
                    #endif
                    if let seeAll {
                        NavigationLink(value: seeAll.route) {
                            HStack(spacing: 8) {
                                Text("See All")
                                Image(systemName: "chevron.right")
                                    .font(.caption.weight(.bold))
                            }
                            .font(.system(.caption, design: .rounded).weight(.bold))
                        }
                        .shelfActionButtonStyle()
                        .modifier(EncoreQuietLink())
                        .accessibilityIdentifier("library-open-\(seeAll.id)")
                        .remoteControl("collection:" + seeAll.id, label: seeAll.label) { remoteNavigation.navigate(to: seeAll.route) }
                    }
                    #if os(tvOS)
                    Spacer()
                    #endif
                }
                #if os(iOS)
                .frame(minHeight: shelfStyle.headingHeight)
                #endif
                .pageMargin()
                // See All is a stop of its own between two rows. It sits beside
                // the title, so without this Up and Down found it only from the
                // cards right under or over it, and passed it from the others.
                .modifier(TVHeadingFocusSection(active: seeAll != nil))

                ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    MediaShelf(spacing: shelfSpacing, itemCount: items.count) {
                        ForEach(items) { item in
                            switch style {
                            case .poster:
                                NavigationLink(value: item.route) {
                                    PosterCard(
                                        item: item,
                                        width: posterWidth
                                    )
                                }
                                .id(item.id)
                                .posterButtonStyle()
                                .titleQuickActions(item)
                                .modifier(RemoteShelfItemModifier(shelf: remoteShelf, item: item))
                            case .landscape:
                                NavigationLink(value: item.route) {
                                    LandscapeCard(
                                        item: item,
                                        width: landscapeWidth,
                                        reservesEpisodeSubtitleLine: reservesEpisodeSubtitleLine,
                                        copyStyle: landscapeCopyStyle
                                    )
                                }
                                .id(item.id)
                                .posterButtonStyle()
                                .titleQuickActions(item)
                                .modifier(RemoteShelfItemModifier(shelf: remoteShelf, item: item))
                            case .episode:
                                EpisodeCard(
                                    item: item,
                                    width: landscapeWidth,
                                    isStarting: episodeCardIsStarting(
                                        startingEpisodeID: startingEpisodeID,
                                        itemID: item.id
                                    ),
                                    remoteShelf: remoteShelf,
                                    badge: episodeBadge?(item),
                                    onPlay: { onPlayEpisode?(item) }
                                ).id(item.id)
                            }
                        }
                    }
                    #if os(iOS)
                    .scrollTargetLayout(isEnabled: shelfStyle.wide)
                    .padding(.horizontal, shelfStyle.wide ? 0 : railMargin)
                    #else
                    .pageMargin()
                    #endif
                }
                #if os(iOS)
                .contentMargins(.horizontal, shelfStyle.wide ? railMargin : 0, for: .scrollContent)
                .modifier(EncoreShelfSnap(enabled: shelfStyle.wide))
                #endif
                .encoreRail()
                .onChange(of: remoteNavigation.focusRequestRevision) { _, _ in
                    guard let shelf = remoteShelf, let key = remoteNavigation.requestedFocus,
                          let id = Self.realizedItemID(key: key, shelf: shelf) else { return }
                    proxy.scrollTo(id, anchor: .center)
                }
                }
            }
            .padding(.vertical, rowPadding)
            .tvNavigationFocusSection()
        }
    }

    /// The title, and for Libraries how many titles and whose.
    @ViewBuilder private var headingText: some View {
        #if os(iOS)
        if count != nil || sharedLibrary != nil {
            // On a narrow screen the facts go under the title, so neither is cut.
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline) { titleText; headingFacts }
                VStack(alignment: .leading, spacing: 2) {
                    titleText
                    HStack(alignment: .firstTextBaseline) { headingFacts }
                }
            }
        } else {
            titleText
        }
        #else
        titleText
        headingFacts
        #endif
    }

    private var titleText: some View {
        Text(title)
            #if os(tvOS)
            .font(.system(size: marqueeTV ? MarqueeTVMetrics.section : 30, weight: .semibold))
            #else
            .font(shelfStyle.heading)
            #endif
            .foregroundColor(Palette.onBg)
    }

    @ViewBuilder private var headingFacts: some View {
        if let count {
            Text(count)
                #if os(tvOS)
                .font(.system(size: MarqueeTVMetrics.secondary))
                #else
                .font(.footnote)
                #endif
                .foregroundColor(Palette.muted)
                .lineLimit(1)
        }
        if let sharedLibrary {
            EncoreFrom(serverName: SharedLibraryCopy.sourceName(sharedLibrary.sourceName), quiet: true)
        }
    }

    private var seeAll: (route: Route, id: String, label: String)? {
        if let destination { return (.collection(destination), destination.id, destination.title) }
        return sharedLibrary.map { (.sharedLibrary($0, parent: nil, title: nil), "shared:" + $0.id, $0.name) }
    }

    static func realizedItemID(key: String, shelf: String) -> Int? {
        for action in ["item", "details"] {
            let prefix = shelf + ":" + action + ":"
            if key.hasPrefix(prefix) { return Int(key.dropFirst(prefix.count)) }
        }
        return nil
    }

    private var shelfSpacing: CGFloat {
        #if os(tvOS)
        return 24
        #else
        return shelfStyle.spacing
        #endif
    }
    private var posterWidth: CGFloat {
        #if os(tvOS)
        return model.posterSize.posterWidth
        #else
        return shelfStyle.posterWidth(model.posterSize)
        #endif
    }
    private var landscapeWidth: CGFloat {
        #if os(tvOS)
        return model.posterSize.landscapeWidth
        #else
        return shelfStyle.landscapeWidth(model.posterSize)
        #endif
    }

    private var reservesEpisodeSubtitleLine: Bool {
        style == .landscape && landscapeShelfNeedsEpisodeSubtitleLine(items)
    }
}

func landscapeShelfNeedsEpisodeSubtitleLine(_ items: [Item]) -> Bool {
    items.contains { landscapeCardShowTitle($0) != nil }
}

private func landscapeCardShowTitle(_ item: Item) -> String? {
    guard let showTitle = item.showTitle?.trimmingCharacters(in: .whitespacesAndNewlines),
          !showTitle.isEmpty else { return nil }
    return showTitle
}

func episodeCardTitle(_ item: Item) -> String {
    guard let number = item.episodeNumber else { return item.title }
    return "\(number). \(item.title)"
}

func episodeCardPlayAccessibilityLabel(_ item: Item) -> String {
    "Play \(episodeCardTitle(item))"
}

func episodeCardDetailsAccessibilityLabel(_ item: Item) -> String {
    "View details for \(episodeCardTitle(item))"
}

func episodeCardIsStarting(startingEpisodeID: Int?, itemID: Int) -> Bool {
    startingEpisodeID == itemID
}

func episodeCardPlayAccessibilityValue(_ item: Item, isStarting: Bool) -> String {
    if isStarting { return "Starting playback" }
    if item.watch?.watched == true { return "Watched" }
    if let position = item.watch?.positionMs, position > 0 {
        if let remaining = timeRemaining(item) {
            return "In progress, \(remaining)"
        }
        return "In progress"
    }
    return "Unwatched"
}

func episodeCardDetailsAccessibilityValue(_ item: Item) -> String {
    ([episodeCardMeta(item)] + episodeMediaSummaryBadges(item).map(\.accessibilityLabel))
        .joined(separator: ", ")
}

func tvEpisodeCardAccessibilityValue(_ item: Item, isStarting: Bool) -> String {
    [
        episodeCardPlayAccessibilityValue(item, isStarting: isStarting),
        episodeCardDetailsAccessibilityValue(item),
    ].joined(separator: ", ")
}

func episodeCardMeta(_ item: Item) -> String {
    var parts: [String] = []
    if let airDate = item.airDate, !airDate.isEmpty {
        parts.append(String(airDate.prefix(10)))
    }
    if let runtime = item.runtimeMs, runtime > 0 {
        parts.append(formatTime(runtime))
    }
    if let remaining = timeRemaining(item) {
        parts.append(remaining)
    }
    return parts.isEmpty ? "Episode" : parts.joined(separator: "   ")
}

struct ComingSoonRow: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let entries: [ComingSoonEntry]
    #if os(tvOS)
    private let headingGap: CGFloat = 12
    private let rowPadding: CGFloat = 10
    private var posterWidth: CGFloat { model.posterSize.posterWidth }
    #else
    @Environment(\.shelfStyle) private var shelfStyle
    private var headingGap: CGFloat { shelfStyle.headingGap }
    private var rowPadding: CGFloat { shelfStyle.rowPadding }
    private var posterWidth: CGFloat { shelfStyle.posterWidth(model.posterSize) }
    #endif

    var body: some View {
        if !entries.isEmpty {
            VStack(alignment: .leading, spacing: headingGap) {
                Text("Coming Soon")
                    #if os(tvOS)
                    .font(.title3.weight(.semibold))
                    #else
                    .font(shelfStyle.heading)
                    .frame(minHeight: shelfStyle.headingHeight)
                    #endif
                    .foregroundColor(Palette.onBg)
                    .pageMargin()
                ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    MediaShelf(spacing: comingSoonSpacing, itemCount: entries.count) {
                        ForEach(entries) { entry in
                            if let itemId = entry.itemId {
                                NavigationLink(value: Route.item(itemId)) {
                                    ComingSoonCard(entry: entry, width: posterWidth)
                                }
                                .posterButtonStyle()
                                .id(entry.id)
                                .remoteControl("shelf:3:comingsoon:" + entry.id, label: entry.title) { navigation.navigate(to: .item(itemId)) }
                            } else {
                                ComingSoonCard(entry: entry, width: posterWidth)
                            }
                        }
                    }
                    .pageMargin()

                }
                .encoreRail()
                .onChange(of: navigation.focusRequestRevision) { _, _ in
                    let key = navigation.requestedFocus
                    let prefix = "shelf:3:comingsoon:"
                    guard navigation.activeScope == "home", let key, key.hasPrefix(prefix) else { return }
                    let id = String(key.dropFirst(prefix.count))
                    guard entries.contains(where: { $0.id == id && $0.itemId != nil }) else { return }
                    proxy.scrollTo(id, anchor: .center)
                }
                }
            }
            .padding(.vertical, rowPadding)
            .tvNavigationFocusSection()
        }
    }

    private var comingSoonSpacing: CGFloat {
        #if os(tvOS)
        return 24
        #else
        return shelfStyle.spacing
        #endif
    }
}

private struct ComingSoonCard: View {
    let entry: ComingSoonEntry
    let width: CGFloat
    #if os(iOS)
    @Environment(\.encoreLayout) private var encoreLayout
    #endif

    @ViewBuilder var body: some View {
        #if os(iOS)
        if encoreLayout {
            EncoreTouchCard(path: entry.poster, title: entry.title,
                            line: [shortDate(entry.date), entry.detail].filter { !$0.isEmpty }.joined(separator: " · "),
                            size: CGSize(width: width, height: width * 1.5))
        } else { card }
        #else
        card
        #endif
    }

    private var card: some View {
        VStack(alignment: .leading, spacing: 7) {
            ZStack(alignment: .bottomLeading) {
                AuthImage(
                    path: entry.poster,
                    placeholderTitle: entry.title,
                    targetSize: CGSize(width: width, height: width * 1.5)
                )
                    .frame(width: width, height: width * 1.5)
                    .clipped()
                    .background(Palette.surfaceHi)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                LinearGradient(colors: [.clear, .black.opacity(0.82)], startPoint: .center, endPoint: .bottom)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                Text(shortDate(entry.date))
                    .font(.system(.caption, design: .monospaced).weight(.bold))
                    .foregroundColor(.white)
                    .padding(8)
            }
            Text(entry.title)
                #if os(tvOS)
                .font(.headline.weight(.semibold))
                #else
                .font(.callout.weight(.semibold))
                #endif
                .foregroundColor(Palette.onBg)
                #if os(tvOS)
                .lineLimit(2, reservesSpace: true)
                #else
                .lineLimit(1)
                #endif
            Text(entry.detail.isEmpty ? entry.kind.capitalized : entry.detail)
                .font(.system(.caption, design: .monospaced))
                .foregroundColor(Palette.muted)
                .lineLimit(1)
        }
        .frame(width: width, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        // A filled picture is wider or taller than its cell. Clipping hides the
        // rest but leaves it tappable, over the cards on either side.
        .contentShape(Rectangle())
    }
}

func resolutionLabel(_ height: Int?) -> String? {
    guard let height else { return nil }
    if height >= 2160 { return "4K" }
    if height >= 1080 { return "1080p" }
    if height >= 720 { return "720p" }
    if height > 0 { return "\(height)p" }
    return nil
}

/// Video quality tiers describe the encoded raster rather than blindly using
/// `height`: both 1920×1080 and orientation-ordered 1080×1920 are 1080p, while
/// a cropped 3840×1608 scope encode is still 4K.
func resolutionLabel(width: Int?, height: Int?) -> String? {
    guard let height, height > 0 else { return nil }
    guard let width, width > 0 else { return resolutionLabel(height) }
    let longEdge = max(width, height)
    let shortEdge = min(width, height)
    if longEdge >= 3_200 || shortEdge >= 1_700 { return "4K" }
    if longEdge >= 2_300 || shortEdge >= 1_300 { return "1440p" }
    if longEdge >= 1_600 || shortEdge >= 900 { return "1080p" }
    if longEdge >= 1_100 || shortEdge >= 650 { return "720p" }
    if longEdge >= 700 || shortEdge >= 400 { return "480p" }
    return "\(shortEdge)p"
}

/// One resolution label produces one badge everywhere: detail metadata,
/// tvOS episode cards, and compact iOS/iPadOS poster cards cannot drift in
/// symbol, casing, or accessibility text.
func resolutionBadge(_ resolution: String?) -> ItemMetadataBadge? {
    guard let resolution else { return nil }
    return ItemMetadataBadge(
        kind: .resolution,
        symbol: resolution == "4K" ? "4k.tv.fill" : "tv.fill",
        mark: resolution == "4K" ? nil : resolution.uppercased(),
        accessibilityLabel: resolution
    )
}

private func timeRemaining(_ item: Item) -> String? {
    guard let position = item.watch?.positionMs,
          let duration = item.watch?.durationMs ?? item.runtimeMs,
          duration > position else { return nil }
    let minutes = max(1, (duration - position) / 60_000)
    return "\(minutes)m left"
}

/// Continue Watching uses exactly two visible copy rows. Episodes combine
/// their season/episode number and title on the lower row; movies use the year.
func continueWatchingDetail(_ item: Item) -> String {
    if landscapeCardShowTitle(item) != nil {
        var parts: [String] = []
        if let season = item.seasonNumber, let episode = item.episodeNumber {
            parts.append("S\(season) E\(episode)")
        }
        parts.append(item.title)
        return parts.joined(separator: "  ")
    }
    return item.year.map(String.init) ?? ""
}

func continueWatchingTimeRemaining(_ item: Item) -> String? {
    timeRemaining(item)
}

/// The shelf's lower line should identify the item, not repeat its library
/// category. Episodes carry season/episode, movies carry year, and an active
/// watch carries the genuinely useful remaining time.
func cardShelfMetadata(_ item: Item) -> String {
    var parts: [String] = []
    if let author = item.author, !author.isEmpty,
       item.isBook || item.isAudiobook {
        parts.append(author)
    } else if (item.kind == "video" || item.kind == "photo"), let recorded = item.recordedAt {
        parts.append(shortDate(recorded))
    } else if let season = item.seasonNumber, let episode = item.episodeNumber {
        parts.append("S\(season) E\(episode)")
    } else if let year = item.year {
        parts.append(String(year))
    }
    if let remaining = timeRemaining(item) {
        parts.append(remaining)
    }
    return parts.joined(separator: "  ")
}

func shortDate(_ raw: String) -> String {
    let datePart = String(raw.prefix(10))
    let parser = DateFormatter()
    parser.locale = Locale(identifier: "en_US_POSIX")
    parser.dateFormat = "yyyy-MM-dd"
    guard let date = parser.date(from: datePart) else { return datePart }
    let formatter = DateFormatter()
    formatter.setLocalizedDateFormatFromTemplate("MMM d")
    return formatter.string(from: date)
}

private struct RemoteShelfItemModifier: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    let shelf: String?
    let item: Item
    @ViewBuilder
    func body(content: Content) -> some View {
        if let shelf {
            content.remoteControl(shelf + ":item:\(item.id)", label: item.title) { navigation.navigate(to: item.route) }
        } else { content }
    }
}

private struct RemoteEpisodePlayModifier: ViewModifier {
    let shelf: String?
    let item: Item
    let onPlay: () -> Void
    @ViewBuilder func body(content: Content) -> some View {
        if let shelf { content.remoteControl(shelf + ":item:\(item.id)", label: episodeCardPlayAccessibilityLabel(item), activate: onPlay) }
        else { content }
    }
}
