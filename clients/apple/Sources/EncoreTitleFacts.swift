import SwiftUI

/// What Encore says about a title, in one wording for every screen that says
/// it. Quality comes from the page's own badges, so a card, the band above the
/// rows and the title page can never describe one file differently.
enum EncoreTitleFacts {
    /// The largest line: a show's name for an episode, else the title's own.
    static func heading(_ item: Item) -> String {
        item.showTitle.flatMap { $0.isEmpty ? nil : $0 } ?? item.title
    }

    /// `S2 · E4 · The Crossing`. Nil for anything that is not an episode.
    static func episodeLine(_ item: Item) -> String? {
        guard item.kind == "episode" else { return nil }
        let title = heading(item) == item.title ? nil : item.title
        let parts = [episodeCode(item), title].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    static func episodeCode(_ item: Item) -> String? {
        guard let season = item.seasonNumber, let episode = item.episodeNumber else { return nil }
        return "S\(season) · E\(episode)"
    }

    /// `2024 · 52 min`: the one quiet line beside the pills. A genre goes
    /// between them where the page has one to give.
    static func metadata(_ item: Item, genre: String? = nil, durationMs: Int?) -> String {
        var parts: [String] = []
        if item.isBook || item.isAudiobook, let author = item.author, !author.isEmpty { parts.append(author) }
        if let year = item.year ?? item.airDate.flatMap({ Int($0.prefix(4)) }) { parts.append(String(year)) }
        if let genre, !genre.isEmpty { parts.append(genre) }
        if let durationMs, durationMs > 0 { parts.append(DetailView.tvRuntimeLabel(durationMs)) }
        return parts.joined(separator: " · ")
    }

    /// `24 min left`, or nil when the title is not part-way through.
    static func timeLeft(_ item: Item) -> String? {
        #if os(iOS)
        if item.watch?.watched == true { return EncoreViewing(item).remaining }
        #endif
        let fraction = progressFraction(item.watch, runtimeMs: item.runtimeMs)
        guard fraction > 0, fraction < 0.98, let position = item.watch?.positionMs,
              let duration = item.watch?.durationMs ?? item.runtimeMs else { return nil }
        return DetailView.tvTimeLeftLabel(positionMs: position, durationMs: duration)
    }

    /// The one line under a poster. Time left is a line on the artwork.
    static func caption(_ item: Item) -> String {
        if let code = episodeCode(item) { return code }
        if item.kind == "video" || item.kind == "photo", let recorded = item.recordedAt { return shortDate(recorded) }
        if item.isBook || item.isAudiobook, let author = item.author, !author.isEmpty { return author }
        return item.year.map(String.init) ?? ""
    }

    /// Resolution · HDR · sound, once the title's file is known; until then the
    /// resolution its list entry already carries.
    static func pills(_ item: Item, file: MediaFile?) -> [String] {
        MarqueeQualityPills.pills(from: DetailView.itemMetadataBadges(
            item, file: file, durationMs: nil, includeSeries: false)).map { compact($0, file: file) }
    }

    /// Only abbreviate display marks. Keep the source metadata and any delivery change intact.
    static func compact(_ label: String, file: MediaFile? = nil, profileHint: Int? = nil) -> String {
        guard label.hasPrefix("Dolby Vision") || label == "DV" || label.hasPrefix("DV P") else { return label }
        let source = file?.hdrFormat ?? label
        let match = source.range(of: #"(?i)(?<=profile )\d+(?:\.\d+)?|(?<=\bP)\d+(?:\.\d+)?"#, options: .regularExpression)
        let number = match.map { String(source[$0]) }
        guard let profile = file?.dvProfile ?? profileHint ?? number.flatMap({ Int($0.prefix { $0 != "." }) }), profile > 0 else { return "DV" }
        if profile == 8, file?.dvBlCompatId == 1 { return "DVP8.1" }
        if let number, number.hasPrefix("\(profile).") { return "DVP" + number }
        return "DVP\(profile)"
    }

    static func spoken(_ pill: String, sourceFormat: String? = nil) -> String {
        pill.components(separatedBy: " → ").enumerated().map { index, mark in
            if index == 0, mark.hasPrefix("DV"), let sourceFormat,
               sourceFormat.hasPrefix("Dolby Vision"), sourceFormat.localizedCaseInsensitiveContains("compatible") {
                return sourceFormat
            }
            if mark == "DV" { return "Dolby Vision" }
            guard mark.hasPrefix("DVP") else { return mark }
            let compatible = mark == "DVP7" || mark == "DVP8.1"
            return "Dolby Vision Profile " + mark.dropFirst(3) + (compatible ? " (HDR10-compatible)" : "")
        }.joined(separator: ", playing as ")
    }

    static func fileStats(_ file: MediaFile) -> String {
        func value(_ raw: Int?, unit: Double, large: String, small: String) -> String {
            guard let raw, raw > 0 else { return "—" }
            let n = Double(raw) / unit
            return String(format: "%.1f %@", n >= 1 ? n : n * 1000, n >= 1 ? large : small)
        }
        return value(file.size, unit: 1e9, large: "GB", small: "MB") + " · "
            + value(file.bitrate, unit: 1e6, large: "Mb/s", small: "kb/s")
    }

    static func versionPills(_ item: Item, file: MediaFile, shared: Bool = false) -> [String] {
        let badges = DetailView.itemMetadataBadges(item, file: file, durationMs: nil, includeSeries: false)
        var result = badges.filter { $0.kind == .resolution }.map(\.accessibilityLabel)
        let grade = badges.first { $0.kind == .dynamicRange && $0.accessibilityLabel != "SDR" }
        if let grade { result.append(compact(grade.accessibilityLabel, file: file)) }
        else if (file.hdr ?? file.hdrFormat)?.uppercased() == "SDR" { result.append("SDR") }
        if !shared { result += badges.filter { $0.kind == .audio }.map(\.accessibilityLabel) }
        return result
    }

    static func versionDetail(_ file: MediaFile) -> String {
        [fileStats(file), file.videoCodec?.uppercased(), file.container?.uppercased(), file.filename, file.dvFacts]
            .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
    }

    /// The one quality fact a poster carries.
    static func posterBadge(_ item: Item) -> String? {
        resolutionLabel(item.resolution ?? item.media?.height)
    }
}

/// What a poster says at its other top corner: that it has been watched, or
/// that its files are not on this server.
struct EncorePosterState: View {
    let item: Item
    #if os(tvOS)
    private let size: CGFloat = 23
    private let inset: CGFloat = 10
    #else
    private let size: CGFloat = 12
    private let inset: CGFloat = 6
    #endif

    var body: some View {
        Group {
            if item.hasOffloadedLeaves {
                Text(item.isOffloaded ? "Offloaded" : "\(item.rollup?.offloaded ?? 0) offloaded")
            } else if item.watch?.watched == true {
                Image(systemName: "checkmark").accessibilityLabel("Watched")
            }
        }
        .font(.system(size: size, weight: .bold))
        .lineLimit(1)
        .foregroundStyle(.white)
        .padding(.horizontal, inset).padding(.vertical, inset * 0.4)
        .background(.black.opacity(0.76), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
        .padding(inset)
    }
}

/// The badge on a poster's top trailing corner (contract §3). Drawn on artwork,
/// so it is light on a dark chip in every appearance.
struct EncorePosterBadge: View {
    let text: String
    #if os(tvOS)
    private let size: CGFloat = 23
    private let inset: CGFloat = 10
    #else
    private let size: CGFloat = 12
    private let inset: CGFloat = 6
    #endif

    var body: some View {
        Text(text)
            .font(.system(size: size, weight: .bold))
            .lineLimit(1).fixedSize()
            .foregroundStyle(.white)
            .padding(.horizontal, inset).padding(.vertical, inset * 0.4)
            .background(.black.opacity(0.76), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            .padding(inset)
            .accessibilityLabel(text)
    }
}

private struct EncorePosterBadgeModifier: ViewModifier {
    @Environment(\.encoreLayout) private var encore
    let item: Item
    func body(content: Content) -> some View {
        content.overlay(alignment: .top) {
            if encore {
                HStack(alignment: .top, spacing: 0) {
                    #if os(iOS)
                    let finished = item.watch?.watched == true && EncoreViewing(item).position == 0
                    #else
                    let finished = item.watch?.watched == true
                    #endif
                    if item.hasOffloadedLeaves || finished { EncorePosterState(item: item) }
                    Spacer(minLength: 0)
                    if let text = EncoreTitleFacts.posterBadge(item) { EncorePosterBadge(text: text) }
                }
            }
        }
    }
}

/// How far into a title the viewer is, along the foot of its poster.
private struct EncoreProgressLineModifier: ViewModifier {
    @Environment(\.encoreLayout) private var encore
    let fraction: Double
    #if os(tvOS)
    private let height: CGFloat = 6
    #else
    private let height: CGFloat = 4
    #endif
    func body(content: Content) -> some View {
        content.overlay(alignment: .bottom) {
            if encore, fraction > 0, fraction < 0.98 {
                GeometryReader { geometry in
                    ZStack(alignment: .leading) {
                        Rectangle().fill(.white.opacity(0.25))
                        Rectangle().fill(Palette.accentFill).frame(width: geometry.size.width * fraction)
                    }
                }
                .frame(height: height)
                .accessibilityHidden(true)
            }
        }
    }
}

extension View {
    func encoreProgressLine(_ item: Item) -> some View {
        #if os(iOS)
        let fraction = EncoreViewing(item).fraction
        #else
        let fraction = progressFraction(item.watch, runtimeMs: item.runtimeMs)
        #endif
        return modifier(EncoreProgressLineModifier(fraction: fraction))
    }
    /// Encore's marks on a poster, resolution at the top trailing corner;
    /// nothing under another layout.
    func encorePosterMarks(_ item: Item) -> some View {
        modifier(EncorePosterBadgeModifier(item: item))
    }
}

/// The heading over a group of file facts: the accent, or quiet on Encore's
/// touch pages, where the accent is kept for what can be pressed.
struct FactHeadingColor: ViewModifier {
    #if os(iOS)
    @Environment(\.encoreLayout) private var encore
    func body(content: Content) -> some View { content.foregroundStyle(encore ? Palette.muted : Palette.accent.opacity(0.9)) }
    #else
    func body(content: Content) -> some View { content.foregroundStyle(Palette.accent.opacity(0.9)) }
    #endif
}
