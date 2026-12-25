import SwiftUI

// What the Shared libraries screens say and how they are sized. The views in
// SharedLibrariesView.swift own loading and navigation; everything a person
// reads comes from here so it can be tested without a view.

/// Words for the Shared libraries screens. Nothing here shows a raw second
/// count, a server id or a kind string from the wire.
enum SharedLibraryCopy {
    /// "1 hr 52 min", "48 min", "under 1 min".
    static func duration(_ milliseconds: Int64) -> String {
        let minutes = Int(max(0, milliseconds) / 60_000)
        if minutes < 1 { return "under 1 min" }
        if minutes < 60 { return "\(minutes) min" }
        let rest = minutes % 60
        return rest == 0 ? "\(minutes / 60) hr" : "\(minutes / 60) hr \(rest) min"
    }

    /// The length to measure progress against: the watch record's own, else
    /// the file's.
    static func total(_ watch: SharedLibraryWatch?, fileDurationMs: Int?) -> Int64? {
        if let recorded = watch?.durationMs, recorded > 0 { return recorded }
        if let file = fileDurationMs, file > 0 { return Int64(file) }
        return nil
    }

    /// True when there is a position worth resuming: started, not watched and
    /// not within the last five percent.
    static func canResume(_ watch: SharedLibraryWatch?, fileDurationMs: Int?) -> Bool {
        guard let watch, !watch.watched, watch.positionMs > 3000 else { return false }
        guard let total = total(watch, fileDurationMs: fileDurationMs) else { return true }
        return Double(watch.positionMs) < Double(total) * 0.95
    }

    static func fraction(_ watch: SharedLibraryWatch?, fileDurationMs: Int?) -> Double {
        guard let watch, !watch.watched, let total = total(watch, fileDurationMs: fileDurationMs) else { return 0 }
        return min(1, max(0, Double(watch.positionMs) / Double(total)))
    }

    /// "48 min left", or nil when the length is unknown.
    static func remaining(_ watch: SharedLibraryWatch?, fileDurationMs: Int?) -> String? {
        guard let watch, !watch.watched, let total = total(watch, fileDurationMs: fileDurationMs),
              total > watch.positionMs else { return nil }
        return duration(total - watch.positionMs) + " left"
    }

    static func playTitle(_ watch: SharedLibraryWatch?, fileDurationMs: Int?) -> String {
        guard canResume(watch, fileDurationMs: fileDurationMs) else { return "Play" }
        return remaining(watch, fileDurationMs: fileDurationMs).map { "Resume · \($0)" } ?? "Resume"
    }

    /// One title's kind, as a word.
    static func kind(_ kind: String) -> String {
        switch kind.lowercased() {
        case "movie": return "Movie"
        case "series", "show": return "Series"
        case "season": return "Season"
        case "episode": return "Episode"
        case "album": return "Album"
        case "artist": return "Artist"
        case "track": return "Track"
        case "collection": return "Collection"
        case "": return ""
        default: return kind.prefix(1).uppercased() + kind.dropFirst()
        }
    }

    /// A library's kind, as its shelf name.
    static func libraryKind(_ kind: String) -> String {
        switch kind.lowercased() {
        case "movie", "movies": return "Movies"
        case "series", "show", "shows", "tv": return "TV shows"
        case "music", "album", "artist": return "Music"
        case "book", "books": return "Books"
        case "": return "Library"
        default: return kind.prefix(1).uppercased() + kind.dropFirst()
        }
    }

    static func librarySymbol(_ kind: String) -> String {
        switch kind.lowercased() {
        case "movie", "movies": return "film"
        case "series", "show", "shows", "tv": return "tv"
        case "music", "album", "artist": return "music.note"
        case "book", "books": return "book"
        default: return "rectangle.stack"
        }
    }

    /// The quiet line under a title: "Episode 4 · 2019", "Movie · 2019".
    static func itemLine(_ item: SharedLibraryItem) -> String {
        var parts: [String] = []
        switch item.kind.lowercased() {
        case "episode":
            if let season = item.seasonNumber, let episode = item.episodeNumber { parts.append("S\(season) · E\(episode)") }
            else if let episode = item.episodeNumber { parts.append("Episode \(episode)") }
            else { parts.append("Episode") }
        case "season":
            parts.append(item.seasonNumber.map { "Season \($0)" } ?? "Season")
        default:
            let word = kind(item.kind)
            if !word.isEmpty { parts.append(word) }
        }
        if let year = item.year { parts.append(String(year)) }
        return parts.joined(separator: " · ")
    }

    /// What opening a title with children leads to.
    static func childrenTitle(_ kind: String) -> String {
        switch kind.lowercased() {
        case "series", "show": return "Seasons"
        case "season": return "Episodes"
        case "artist": return "Albums"
        case "album": return "Tracks"
        default: return "Browse"
        }
    }

    /// "18.2 GB" from the wire's decimal byte count.
    static func size(_ bytes: String) -> String? {
        guard let value = Int64(bytes), value > 0 else { return nil }
        let formatter = ByteCountFormatter()
        formatter.countStyle = .file
        formatter.allowedUnits = [.useGB, .useMB]
        return formatter.string(fromByteCount: value)
    }

    static func codec(_ codec: String?) -> String? {
        guard let codec, !codec.isEmpty else { return nil }
        switch codec.lowercased() {
        case "hevc", "h265", "h.265": return "HEVC"
        case "h264", "avc", "h.264": return "H.264"
        case "av1": return "AV1"
        case "vp9": return "VP9"
        case "mpeg2video", "mpeg2": return "MPEG-2"
        default: return codec.uppercased()
        }
    }

    /// The facts worth a pill: resolution and codec.
    static func pills(_ file: SharedLibraryFile?) -> [String] {
        guard let file else { return [] }
        return [resolutionLabel(width: file.width, height: file.height), codec(file.videoCodec)].compactMap { $0 }
    }

    /// One version on one line: "4K · HEVC · MKV · 1 hr 52 min · 18.2 GB".
    static func version(_ file: SharedLibraryFile) -> String {
        let parts: [String?] = [
            resolutionLabel(width: file.width, height: file.height),
            codec(file.videoCodec),
            file.container.flatMap { $0.isEmpty ? nil : $0.uppercased() },
            file.durationMs.flatMap { $0 > 0 ? duration(Int64($0)) : nil },
            size(file.size)
        ]
        let line = parts.compactMap { $0 }.joined(separator: " · ")
        return line.isEmpty ? "Original file" : line
    }

    struct Status: Equatable {
        let role: StatusPalette.Role
        let label: String
        let symbol: String
    }

    /// A server's reachability as colour, icon and word together.
    static func status(availability: String, failed: Bool) -> Status {
        if failed { return Status(role: .warn, label: "Unreachable", symbol: "exclamationmark.triangle.fill") }
        switch availability.lowercased() {
        case "online": return Status(role: .ok, label: "Online", symbol: "checkmark.circle.fill")
        case "busy": return Status(role: .info, label: "Busy", symbol: "clock.fill")
        default: return Status(role: .warn, label: "Unreachable", symbol: "exclamationmark.triangle.fill")
        }
    }

    static func sourceName(_ name: String) -> String { name.isEmpty ? "Another server" : name }

    static func initial(_ name: String) -> String {
        sourceName(name).first.map { String($0).uppercased() } ?? "S"
    }

    /// "From 2 other servers".
    static func hubSubtitle(sources: Int) -> String {
        switch sources {
        case 0: return "Libraries other servers share with your account"
        case 1: return "From 1 other server"
        default: return "From \(sources) other servers"
        }
    }
}

/// Sizes for the Shared libraries screens: the Marquee ten-foot grid on the
/// TV, the standard shelf sizes on a phone or tablet.
enum SharedLibraryMetrics {
    #if os(tvOS)
    static let landscapeWidth: CGFloat = MarqueeTVMetrics.landscapeWidth
    static let posterWidth: CGFloat = MarqueeTVMetrics.posterWidth
    static let cardSpacing: CGFloat = MarqueeTVMetrics.cardSpacing
    static let sectionSpacing: CGFloat = MarqueeTVMetrics.rowSpacing
    static let cardRadius: CGFloat = 14
    static let avatar: CGFloat = 64
    static let pagePadding: CGFloat = 0
    /// Room under a card's picture for its focus ring and lift.
    static let copyGap: CGFloat = 22
    #else
    static let landscapeWidth: CGFloat = 240
    static let posterWidth: CGFloat = 112
    static let cardSpacing: CGFloat = 14
    static let sectionSpacing: CGFloat = 28
    static let cardRadius: CGFloat = 10
    static let avatar: CGFloat = 40
    static let pagePadding: CGFloat = 20
    static let copyGap: CGFloat = 8
    #endif
}

/// Type for the Shared libraries screens. The TV uses the Marquee sizes, none
/// under 23 pt; a phone or tablet uses text styles so Dynamic Type applies.
enum SharedLibraryType {
    #if os(tvOS)
    static let title = Font.system(size: MarqueeTVMetrics.title, weight: .bold)
    static let section = Font.system(size: MarqueeTVMetrics.section, weight: .semibold)
    static let body = Font.system(size: MarqueeTVMetrics.body, weight: .regular)
    static let cardTitle = Font.system(size: MarqueeTVMetrics.body, weight: .semibold)
    static let secondary = Font.system(size: MarqueeTVMetrics.secondary, weight: .medium)
    /// A poster is narrow: its title is set at the secondary size so a
    /// two-word name fits on one line.
    static let posterTitle = Font.system(size: MarqueeTVMetrics.secondary, weight: .semibold)
    static let pillSize: CGFloat = MarqueeTVMetrics.secondary
    #else
    static let title = Font.largeTitle.weight(.bold)
    static let section = Font.title3.weight(.semibold)
    static let body = Font.body
    static let cardTitle = Font.callout.weight(.semibold)
    static let secondary = Font.footnote.weight(.medium)
    static let posterTitle = Font.callout.weight(.semibold)
    static let pillSize: CGFloat = 13
    #endif
}

extension SharedArtworkSubject {
    /// True when this title has a wide picture, so a 16:9 frame need not crop
    /// a poster.
    var hasBackdrop: Bool { (try? descriptor(backdrop: true)) != nil }
}

// MARK: - Shared building blocks

/// The focus treatment for a Shared libraries card on the TV: the artwork is
/// ringed and lifted, the copy below stays put.
struct SharedCardButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        #if os(tvOS)
        MarqueeTVCardButtonStyle.Body(configuration: configuration)
        #else
        configuration.label.opacity(configuration.isPressed ? 0.7 : 1)
        #endif
    }
}

/// The artwork frame every Shared libraries card uses.
struct SharedCardArtwork<Content: View>: View {
    let width: CGFloat?
    let aspect: CGFloat
    @ViewBuilder let content: Content
    #if os(tvOS)
    @Environment(\.marqueeCardFocused) private var focused
    @Environment(\.marqueeTV) private var marqueeTV
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    #endif

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: SharedLibraryMetrics.cardRadius, style: .continuous)
        Color.clear
            .aspectRatio(aspect, contentMode: .fit)
            .frame(width: width)
            .overlay { content }
            .background(Palette.surfaceHi)
            .clipShape(shape)
            #if os(tvOS)
            .overlay {
                shape.inset(by: -(MarqueeTVMetrics.ringWidth / 2 + 4))
                    .stroke(marqueeTV ? MarqueeTVFocus.fill : Palette.onBg, lineWidth: MarqueeTVMetrics.ringWidth)
                    .shadow(color: .black.opacity(0.45), radius: 3)
                    .opacity(focused ? 1 : 0)
            }
            .scaleEffect(reduceMotion ? 1 : (focused ? MarqueeTVMetrics.focusScale : 1))
            .shadow(color: .black.opacity(focused ? 0.6 : 0), radius: 24, y: 12)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: focused)
            #endif
    }
}

/// A progress bar along the bottom of a picture: amber for watched time.
struct SharedProgressBar: View {
    let fraction: Double
    #if os(tvOS)
    private let height: CGFloat = 6
    #else
    private let height: CGFloat = 4
    #endif
    var body: some View {
        GeometryReader { geometry in
            ZStack(alignment: .leading) {
                Rectangle().fill(Color.white.opacity(0.28))
                Rectangle().fill(Palette.accent).frame(width: geometry.size.width * min(1, max(0, fraction)))
            }
        }
        .frame(height: height)
        .accessibilityHidden(true)
    }
}

/// The server a title comes from: its initial, its name and, on the hub, its
/// reachability.
struct SharedSourceBadge: View {
    let name: String
    var status: SharedLibraryCopy.Status? = nil
    var prefix: String? = nil
    var compact = false

    var body: some View {
        let size = compact ? SharedLibraryMetrics.avatar * 0.7 : SharedLibraryMetrics.avatar
        HStack(spacing: compact ? 10 : 14) {
            Text(SharedLibraryCopy.initial(name))
                .font(.system(size: size * 0.46, weight: .bold))
                .foregroundStyle(Palette.onBg)
                .frame(width: size, height: size)
                .background(Circle().fill(Palette.surfaceHi))
                .overlay(Circle().stroke(Palette.outline, lineWidth: 1))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text((prefix.map { $0 + " " } ?? "") + SharedLibraryCopy.sourceName(name))
                    .font(compact ? SharedLibraryType.secondary : SharedLibraryType.section)
                    .foregroundStyle(compact ? Palette.muted : Palette.onBg)
                    .lineLimit(1)
                if let status {
                    Label(status.label, systemImage: status.symbol)
                        .font(SharedLibraryType.secondary)
                        .foregroundStyle(StatusPalette.color(status.role))
                        .labelStyle(.titleAndIcon)
                }
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// A message with one way forward, for a failed or empty state.
struct SharedNotice: View {
    let symbol: String
    let title: String
    let message: String

    var body: some View {
        HStack(alignment: .top, spacing: 16) {
            Image(systemName: symbol)
                .font(SharedLibraryType.section)
                .foregroundStyle(Palette.muted)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(SharedLibraryType.cardTitle).foregroundStyle(Palette.onBg)
                Text(message).font(SharedLibraryType.secondary).foregroundStyle(Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: SharedLibraryMetrics.cardRadius, style: .continuous).fill(Palette.surface))
        .accessibilityElement(children: .combine)
    }
}

/// Outlined fact chips: resolution, codec.
struct SharedPillRow: View {
    let pills: [String]
    var body: some View {
        if !pills.isEmpty {
            #if os(tvOS)
            MarqueePillRow(pills: pills)
            #else
            MarqueePillRow(pills: pills, fontSize: SharedLibraryType.pillSize)
            #endif
        }
    }
}

extension View {
    /// The quiet secondary button of the Shared libraries screens.
    @ViewBuilder
    func sharedQuietButton() -> some View {
        #if os(tvOS)
        self.buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
        #else
        self.buttonStyle(SharedPhoneButtonStyle(prominent: false))
        #endif
    }

    /// The one primary action of a Shared libraries screen.
    @ViewBuilder
    func sharedPrimaryButton() -> some View {
        #if os(tvOS)
        self.buttonStyle(TVReadableButtonStyle(prominent: true))
        #else
        self.buttonStyle(SharedPhoneButtonStyle(prominent: true))
        #endif
    }
}

#if os(iOS)
/// Filled amber for the primary action, a raised surface for the rest; both
/// are at least 44 pt tall.
struct SharedPhoneButtonStyle: ButtonStyle {
    let prominent: Bool
    @Environment(\.isEnabled) private var isEnabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(prominent ? .headline : .subheadline.weight(.semibold))
            .foregroundStyle(prominent ? Palette.onAccent : Palette.onBg)
            .lineLimit(1)
            .padding(.horizontal, 16)
            .frame(maxWidth: prominent ? .infinity : nil, minHeight: prominent ? 50 : 44)
            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(prominent ? Palette.accentFill : Palette.surfaceHi))
            .opacity(isEnabled ? (configuration.isPressed ? 0.75 : 1) : 0.45)
            .contentShape(Rectangle())
    }
}
#endif

extension View {
    /// A secondary action at full size, beside the primary one.
    @ViewBuilder
    func sharedActionButton() -> some View {
        #if os(tvOS)
        self.buttonStyle(TVReadableButtonStyle(prominent: false))
        #else
        self.buttonStyle(SharedPhoneButtonStyle(prominent: false))
        #endif
    }

    /// Lets a row of cards keep its focus ring and shadow outside its bounds,
    /// and gives the TV one focus section per row.
    @ViewBuilder
    func sharedCardRow() -> some View {
        #if os(tvOS)
        self.scrollClipDisabled().focusSection()
        #else
        self.scrollClipDisabled()
        #endif
    }
}

extension SharedArtworkSubject {
    var hasPoster: Bool { (try? descriptor(backdrop: false)) != nil }
}
