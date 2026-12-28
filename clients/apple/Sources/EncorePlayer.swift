import SwiftUI

// Encore's player chrome. `PlayerView` keeps playback, input routing and
// focus; it draws its controls with these when the layout is Encore.

#if os(tvOS)
enum EncorePlayerMetrics {
    static let controlHeight: CGFloat = 68
    /// While a panel is open the controls end a gap before it. Both keep the
    /// same page edge.
    static let panelInset = EncoreSidePanelMetrics.width + panelGap
    static let panelGap: CGFloat = 32
}

/// A capsule over the picture: solid white when focused, raised while the
/// panel it opened is up.
struct EncorePlayerControlStyle: ButtonStyle {
    var active = false
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(EncoreLiveMetrics.headerFont)
            .lineLimit(1)
            .fixedSize()
            .padding(.horizontal, 21)
            .frame(minWidth: EncorePlayerMetrics.controlHeight, minHeight: EncorePlayerMetrics.controlHeight,
                   maxHeight: EncorePlayerMetrics.controlHeight)
            .modifier(EncoreLivePlate(shape: Capsule(), resting: active ? Palette.surfaceHi : Palette.surface,
                                      ink: Palette.onBg, outline: active ? Palette.muted : Palette.outline,
                                      pressed: configuration.isPressed))
    }
}

/// The player's own control style: Encore's capsule, or the shared one.
struct PlayerControlStyle: ViewModifier {
    var active = false
    @Environment(\.encoreLayout) private var encore
    @ViewBuilder func body(content: Content) -> some View {
        if encore { content.buttonStyle(EncorePlayerControlStyle(active: active)) }
        else { content.buttonStyle(TVPlayerControlButtonStyle()) }
    }
}
#endif

/// The two lines at the head of the player.
enum EncorePlayerText {
    /// An episode leads with its show: `Harbor Lights`, then
    /// `S2 · E4 · The Crossing`. Anything else keeps the title it was given.
    static func heading(title: String, subtitle: String?) -> (title: String, line: String?) {
        let line = subtitle?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard !line.isEmpty else { return (title, nil) }
        let parts = line.components(separatedBy: "  ·  ")
        guard parts.count == 2, parts[1].range(of: #"^S\d+ E\d+$"#, options: .regularExpression) != nil else { return (title, line) }
        return (parts[0], parts[1].replacingOccurrences(of: " ", with: " · ") + " · " + title)
    }

    /// The badges' facts as plain pills; SDR is not a fact worth one.
    static func pills(_ badges: [PlayerMetadataBadge]) -> [String] {
        badges.filter { $0.accessibilityLabel != "SDR" }.compactMap { badge in
            badge.kind == .resolution && badge.mark == "2160P" ? "4K" : badge.displayMark
        }
    }

    /// `of 52:10 · 24 min left`
    static func remaining(positionMs: Int, durationMs: Int) -> String {
        let left = max(0, durationMs - positionMs)
        return "of \(formatTime(durationMs)) · " + (left >= 60_000 ? "\((left + 59_999) / 60_000) min left" : "under 1 min left")
    }
}

/// Something passing, in the corner over a picture that plays on. It takes no
/// focus and no touches.
struct EncorePlayerCapsule: View {
    let text: String
    var busy = false

    var body: some View {
        HStack(spacing: 10) {
            if busy { ProgressView().tint(.white) }
            Text(text).font(Self.font).foregroundStyle(.white).lineLimit(2)
        }
        .padding(.horizontal, 18).padding(.vertical, 10)
        .background(Palette.playerChrome.opacity(0.84), in: Capsule())
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
        .padding(.top, Self.top).padding(.horizontal, Self.side)
        .allowsHitTesting(false)
        .accessibilityElement(children: .combine)
    }

    #if os(tvOS)
    private static let font = Font.system(size: MarqueeTVMetrics.secondary, weight: .semibold)
    private static let top: CGFloat = 0
    private static let side: CGFloat = 0
    #else
    private static let font = Font.footnote.weight(.semibold)
    /// Under the title and its pills.
    private static let top: CGFloat = 84
    private static let side: CGFloat = 20
    #endif
}

/// The player with no picture to show: what it waits for or what went wrong,
/// and what can be done about it. No symbol means it is working on it.
struct EncorePlayerState<Actions: View>: View {
    let symbol: String?
    let title: String
    let detail: String
    @ViewBuilder let actions: Actions

    var body: some View {
        VStack(spacing: Self.gap) {
            if let symbol {
                Image(systemName: symbol)
                    .font(.system(size: Self.mark * 0.4, weight: .semibold))
                    .foregroundStyle(.white)
                    .frame(width: Self.mark, height: Self.mark)
                    .background(.white.opacity(0.12), in: Circle())
                    .accessibilityHidden(true)
            } else {
                ProgressView().controlSize(.large).tint(Palette.accent)
            }
            VStack(spacing: Self.gap / 2) {
                Text(title).font(Self.titleFont).foregroundStyle(.white)
                Text(detail).font(Self.detailFont).foregroundStyle(.white.opacity(0.72))
            }
            .multilineTextAlignment(.center)
            HStack(spacing: 16) { actions }
                .modifier(EncorePlayerStateButtons())
        }
        .frame(maxWidth: Self.width)
        .padding(.horizontal, 20)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    #if os(tvOS)
    private static var gap: CGFloat { 24 }
    private static var mark: CGFloat { 96 }
    private static var width: CGFloat { 1000 }
    private static var titleFont: Font { .system(size: 40, weight: .semibold) }
    private static var detailFont: Font { .system(size: MarqueeTVMetrics.body) }
    #else
    private static var gap: CGFloat { 16 }
    private static var mark: CGFloat { 64 }
    private static var width: CGFloat { 420 }
    private static var titleFont: Font { .title3.bold() }
    private static var detailFont: Font { .subheadline }
    #endif
}

private struct EncorePlayerStateButtons: ViewModifier {
    func body(content: Content) -> some View {
        #if os(tvOS)
        content.buttonStyle(MarqueeTVPillButtonStyle(height: 84, cornerRadius: 12, restingFill: true)).padding(.top, 16)
        #else
        content.buttonStyle(EncoreButtonStyle(fills: false)).padding(.top, 4)
        #endif
    }
}

#if os(tvOS)
/// "From Juniper" among the player's pills.
struct EncoreFromPill: View {
    let serverName: String
    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "person.2").accessibilityHidden(true)
            Text("From \(serverName)")
        }
        .font(.system(size: MarqueeTVMetrics.secondary, weight: .semibold))
        .lineLimit(1).fixedSize()
        .foregroundStyle(.white)
        .padding(.horizontal, 14).padding(.vertical, 6)
        .overlay { RoundedRectangle(cornerRadius: 6, style: .continuous).stroke(.white.opacity(0.5), lineWidth: 2) }
        .accessibilityElement(children: .combine)
    }
}
#endif

/// What Encore's More holds in the player, in the order it is drawn.
enum EncorePlayerMore {
    struct State: Equatable {
        /// Only an episode has something to play next.
        var hasNext: Bool
        var autoplay: Bool
        /// nil where the server keeps no copy: a title from another server.
        var keepsCopy: Bool?
        var copyFailed: Bool
        /// nil where the device cannot do it.
        var pictureInPicture: Bool?
        /// The quality in use, where the controls have no button for it.
        var quality: String? = nil
        /// Playback info has a button of its own beside More.
        var infoOutside = false
        var returnsToChannel = false
    }
    enum Action: Equatable { case autoplay(Bool), keepCopy(Bool), pictureInPicture, quality, returnToChannel, info, report }

    static func choices(_ state: State, perform: @escaping (Action) -> Void) -> [RemoteChoice] {
        var choices: [RemoteChoice] = []
        if state.hasNext {
            let section = "When this episode ends"
            choices.append(RemoteChoice(id: "next-play", label: "Play the next episode", selected: state.autoplay, section: section) { perform(.autoplay(true)) })
            choices.append(RemoteChoice(id: "next-stop", label: "Stop", selected: !state.autoplay, section: section) { perform(.autoplay(false)) })
        }
        if let quality = state.quality {
            choices.append(RemoteChoice(id: "quality", label: "Quality", selected: false, section: "This playback", value: quality) { perform(.quality) })
        }
        if let keeps = state.keepsCopy {
            choices.append(RemoteChoice(id: "keep-copy", label: "Keep a reusable copy", selected: false,
                                        detail: state.copyFailed ? "Could not update this playback. Playback continues." : nil,
                                        section: "This playback", value: keeps ? "On" : "Off") { perform(.keepCopy(!keeps)) })
        }
        if let active = state.pictureInPicture {
            choices.append(RemoteChoice(id: "pip", label: "Picture in Picture", selected: false, section: "This playback",
                                        value: active ? "On" : "Off") { perform(.pictureInPicture) })
        }
        if state.returnsToChannel {
            choices.append(RemoteChoice(id: "channel", label: "Return to channel", selected: false, section: "This playback") { perform(.returnToChannel) })
        }
        if !state.infoOutside {
            choices.append(RemoteChoice(id: "info", label: "Playback info", selected: false, section: "Help") { perform(.info) })
        }
        choices.append(RemoteChoice(id: "report", label: "Report a problem", selected: false, section: "Help") { perform(.report) })
        return choices
    }
}

#if os(iOS)
/// Where the touch controls go: the title at the top, the three transport
/// buttons in the middle of the picture, the timeline and the named controls
/// at the bottom. `PlayerChrome` fills the slots.
struct EncoreTouchChrome<Close: View, Transport: View, Marker: View, Timeline: View, Options: View>: View {
    let title: String
    let line: String?
    let pills: [String]
    /// nil for a live channel, which has no Direct Play to report.
    let method: MarqueePlaybackMethod?
    /// Opens Playback info; nil where the title has none.
    let onMethod: (() -> Void)?
    /// The other server a shared title comes from.
    var from: String? = nil
    let time: (position: String, rest: String)?
    /// A line at the far end of the header: what comes next on a channel.
    var aside: Text? = nil
    @ViewBuilder let close: Close
    @ViewBuilder let transport: Transport
    @ViewBuilder let marker: Marker
    @ViewBuilder let timeline: Timeline
    @ViewBuilder let options: Options
    @Environment(\.verticalSizeClass) private var verticalSizeClass

    var body: some View {
        ZStack {
            VStack(spacing: 0) {
                header
                Spacer(minLength: 84)
                marker.frame(maxWidth: .infinity, alignment: .trailing).padding(.bottom, 8)
                timeline
                footer.frame(maxWidth: .infinity, alignment: .leading)
            }
            HStack(spacing: 36) { transport }
        }
        // A phone held sideways already keeps clear of its corners.
        .padding(.horizontal, verticalSizeClass == .compact ? 0 : 20)
        .padding(.vertical, verticalSizeClass == .compact ? 12 : 8)
        .foregroundStyle(.white)
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 12) {
            close
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 24) { names.fixedSize(); facts }
                VStack(alignment: .leading, spacing: 8) { names; facts }
                VStack(alignment: .leading, spacing: 8) {
                    names
                    ScrollView(.horizontal, showsIndicators: false) { ownFacts }
                    // On a narrow phone the server keeps its own row, in sight.
                    fromPill
                }
            }
            .frame(minHeight: 44)
            Spacer(minLength: 0)
            if let aside { aside.font(.system(size: 13, weight: .medium)).lineLimit(1).frame(minHeight: 44) }
        }
    }

    private var names: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.system(size: 17, weight: .bold)).lineLimit(1)
            if let line { Text(line).font(.system(size: 13, weight: .medium)).foregroundStyle(.white.opacity(0.75)).lineLimit(1) }
        }
        .accessibilityElement(children: .combine)
    }

    private var facts: some View {
        HStack(spacing: 6) { ownFacts; fromPill }
    }

    @ViewBuilder private var fromPill: some View {
        if let from { EncoreTouchPill(text: "From \(from)", symbol: "person.2") }
    }

    private var ownFacts: some View {
        HStack(spacing: 6) {
            ForEach(pills, id: \.self) { EncoreTouchPill(text: $0) }
            if let method {
                let pill = EncoreTouchPill(text: method.label, symbol: method.symbol, tint: StatusPalette.onScrim(method.role))
                if let onMethod {
                    Button(action: onMethod) { pill }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Playback: \(method.label)")
                        .accessibilityHint("Opens Playback info")
                } else {
                    pill.accessibilityElement(children: .ignore).accessibilityLabel("Playback: \(method.label)")
                }
            }
        }
    }

    private var footer: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 28) { clock; Spacer(minLength: 12); HStack(spacing: 28) { options } }
            VStack(alignment: .leading, spacing: 0) { clock; HStack(spacing: 24) { options } }
            VStack(alignment: .leading, spacing: 0) {
                clock
                ScrollView(.horizontal, showsIndicators: false) { HStack(spacing: 20) { options } }
            }
        }
    }

    @ViewBuilder private var clock: some View {
        if let time {
            (Text(time.position).fontWeight(.bold) + Text("  " + time.rest).foregroundStyle(.white.opacity(0.75)))
                .font(.system(size: 15, weight: .medium).monospacedDigit())
                .lineLimit(1).fixedSize()
                .frame(minHeight: 44)
        }
    }
}

struct EncoreTouchPill: View {
    let text: String
    var symbol: String? = nil
    var tint: Color? = nil
    var body: some View {
        HStack(spacing: 4) {
            if let symbol { Image(systemName: symbol).font(.system(size: 10, weight: .semibold)) }
            Text(text)
        }
        .font(.system(size: 12, weight: .semibold))
        .lineLimit(1).fixedSize()
        .foregroundStyle(tint ?? .white)
        .padding(.horizontal, 8).padding(.vertical, 4)
        .overlay { RoundedRectangle(cornerRadius: 5, style: .continuous).stroke(tint ?? .white.opacity(0.5), lineWidth: 1) }
    }
}

/// A round control over the picture; the amber one starts and stops it.
struct EncoreTouchRoundStyle: ButtonStyle {
    var size: CGFloat = 56
    var primary = false
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: size * 0.4, weight: .semibold))
            .foregroundStyle(primary ? Palette.onAccent : .white)
            .frame(width: size, height: size)
            .background(primary ? Palette.accentFill : Palette.playerChrome.opacity(0.68), in: Circle())
            .contentShape(Circle())
            .opacity(configuration.isPressed ? 0.76 : 1)
    }
}

/// A named control at the foot of the picture, 44 pt tall.
struct EncoreTouchLabelStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .labelStyle(.titleAndIcon)
            .font(.system(size: 15, weight: .semibold))
            .lineLimit(1).fixedSize()
            .foregroundStyle(.white)
            .frame(minHeight: 44)
            .contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.6 : 1)
    }
}
#endif
