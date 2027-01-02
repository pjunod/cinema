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

/// The player's own control style: Encore's capsule, or the shared one. Either
/// way a held Select is not also a tap.
struct PlayerControlStyle: ViewModifier {
    var active = false
    @Environment(\.encoreLayout) private var encore
    @ViewBuilder func body(content: Content) -> some View {
        let content = content.buttonStyle(PlayerHeldSelectButtonStyle())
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
    static func pills(_ badges: [PlayerMetadataBadge], source: SourceSummary? = nil) -> [String] {
        badges.filter { $0.accessibilityLabel != "SDR" }.compactMap { badge in
            if badge.kind == .resolution && badge.mark == "2160P" { return "4K" }
            guard badge.kind == .dynamicRange, let mark = badge.mark, mark.hasPrefix("DV") else { return badge.displayMark }
            let format = source?.hdrFormat.flatMap { $0.hasPrefix("Dolby Vision") ? $0 : nil } ?? mark
            let original = EncoreTitleFacts.compact(format, profileHint: source?.dvProfile)
            return original + (badge.renderedMark.map { " → " + EncoreTitleFacts.compact($0) } ?? "")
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
/// The header and bottom strip share the same full-size video surface.
struct EncoreTouchChrome<Close: View, Transport: View, Marker: View, Timeline: View, Options: View>: View {
    let title: String
    let line: String?
    let pills: [String]
    var sourceFormat: String? = nil
    /// nil for a live channel, which has no Direct Play to report.
    let method: MarqueePlaybackMethod?
    /// Opens Playback info; nil where the title has none.
    let onMethod: (() -> Void)?
    /// The other server a shared title comes from.
    var from: String? = nil
    let time: (position: String, rest: String)?
    /// A line at the far end of the header: what comes next on a channel.
    var aside: Text? = nil
    var subtitles: AnyView? = nil
    /// The About bar and the words it pulls up, under everything else.
    var about: AnyView? = nil
    @ViewBuilder let close: Close
    @ViewBuilder let transport: Transport
    @ViewBuilder let marker: Marker
    @ViewBuilder let timeline: Timeline
    @ViewBuilder let options: Options
    @Environment(\.verticalSizeClass) private var verticalSizeClass

    var body: some View {
        VStack(spacing: 0) {
            header
            Spacer(minLength: 0)
            marker.frame(maxWidth: .infinity, alignment: .trailing)
            VStack(spacing: 2) {
                HStack(spacing: 10) {
                    if let time { Text(time.position).fixedSize() }
                    timeline
                    if let time { Text(time.rest).fixedSize().foregroundStyle(.white.opacity(0.75)) }
                }
                .font(.caption.weight(.semibold).monospacedDigit())
                footer
                if let about { about }
            }
            .padding(.vertical, 6)
            .background {
                LinearGradient(colors: [.clear, .black.opacity(0.74), .black.opacity(0.86)],
                               startPoint: .top, endPoint: .bottom)
                    .padding(.top, -12).ignoresSafeArea()
                    .allowsHitTesting(false)
            }
            .background {
                GeometryReader { geometry in
                    Color.clear.preference(key: EncoreBottomStripHeight.self, value: geometry.size.height)
                }
            }
        }
        .padding(.horizontal, verticalSizeClass == .compact ? 4 : 16)
        .foregroundStyle(.white)
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 12) {
            close
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 16) { names.fixedSize(); Spacer(minLength: 0); facts }
                VStack(alignment: .leading, spacing: 4) {
                    names
                    ScrollView(.horizontal, showsIndicators: false) { facts }
                }
            }
            .frame(minHeight: 44)
            if let aside { aside.font(.system(size: 13, weight: .medium)).lineLimit(1).frame(minHeight: 44) }
        }
        .padding(.top, 6)
        .background {
            LinearGradient(colors: [.black.opacity(0.68), .clear], startPoint: .top, endPoint: .bottom)
                .padding(.bottom, -16).ignoresSafeArea().allowsHitTesting(false)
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
            ForEach(pills, id: \.self) { EncoreTouchPill(text: $0, sourceFormat: sourceFormat) }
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
            EncoreTransportRow {
                HStack(spacing: 0) { subtitles }
                HStack(spacing: 6) { transport }
                HStack(spacing: 10) { options }
            }
            VStack(spacing: 0) {
                HStack(spacing: 6) { transport }
                HStack(spacing: 8) {
                    subtitles
                    Spacer(minLength: 0)
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 10) { options }
                        ScrollView(.horizontal, showsIndicators: false) { HStack(spacing: 10) { options } }
                    }
                }
            }
        }
    }
}

/// Center the transport on the picture even when the two groups of options differ in width.
private struct EncoreTransportRow: Layout {
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
        let ideal = sizes[1].width + 2 * (max(sizes[0].width, sizes[2].width) + 8)
        return CGSize(width: max(proposal.width ?? 0, ideal), height: sizes.map(\.height).max() ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews[0].place(at: CGPoint(x: bounds.minX, y: bounds.midY), anchor: .leading, proposal: .unspecified)
        subviews[1].place(at: CGPoint(x: bounds.midX, y: bounds.midY), anchor: .center, proposal: .unspecified)
        subviews[2].place(at: CGPoint(x: bounds.maxX, y: bounds.midY), anchor: .trailing, proposal: .unspecified)
    }
}

struct EncoreBottomStripHeight: PreferenceKey {
    static var defaultValue: CGFloat { 0 }
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

private struct EncoreSubtitleAnchor: PreferenceKey {
    static var defaultValue: Anchor<CGRect>? { nil }
    static func reduce(value: inout Anchor<CGRect>?, nextValue: () -> Anchor<CGRect>?) { value = nextValue() ?? value }
}

struct EncoreSubtitleButton: View {
    let value: String
    let open: () -> Void
    var body: some View {
        Button(action: open) {
            HStack(spacing: 6) {
                Image(systemName: "captions.bubble")
                Text("Subtitles")
                Text(value).font(.caption.weight(.medium))
            }
        }
        .buttonStyle(EncoreTouchLabelStyle())
        .anchorPreference(key: EncoreSubtitleAnchor.self, value: .bounds) { $0 }
        .accessibilityLabel("Subtitles").accessibilityValue(value)
        .accessibilityIdentifier("player-subtitles")
        .remoteControl("player:subtitles", label: "Subtitles", activate: open)
    }
}

enum EncoreSubtitlePlacement {
    static let gap: CGFloat = 12
    static func frame(anchor: CGRect, bounds: CGSize, rows: Int, rowHeight: CGFloat) -> CGRect {
        let width = min(312, max(0, bounds.width - 16))
        let bottom = max(0, anchor.minY - gap)
        let height = min(bottom, CGFloat(min(5, rows) + 2) * rowHeight + 16)
        return CGRect(x: min(max(8, anchor.minX), max(8, bounds.width - width - 8)),
                      y: bottom - height, width: width, height: height)
    }
}

/// The player owns dismissal and remote actions; only the subtitle list gets this geometry.
struct EncoreSubtitlePresentation: ViewModifier {
    let presented: Bool
    let scope: String
    let trackCount: Int
    let choices: () -> [RemoteChoice]
    let onDismiss: () -> Void
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @ScaledMetric(relativeTo: .body) private var rowHeight: CGFloat = 44

    func body(content: Content) -> some View {
        content
            .accessibilityHidden(presented)
            .overlayPreferenceValue(EncoreSubtitleAnchor.self) { anchor in
                if presented {
                    GeometryReader { geometry in
                        let rows = choices()
                        let opener = anchor.map { geometry[$0] }
                            ?? CGRect(x: 16, y: geometry.size.height - 44, width: 80, height: 44)
                        let frame = EncoreSubtitlePlacement.frame(anchor: opener, bounds: geometry.size,
                                                                 rows: rows.filter { $0.id != "off" }.count, rowHeight: rowHeight)
                        ZStack(alignment: .topLeading) {
                            Color.black.opacity(0.12).ignoresSafeArea().onTapGesture { navigation.closeModal() }
                                .accessibilityHidden(true)
                            EncoreSubtitleList(scope: scope, choices: rows, trackCount: trackCount, rowHeight: rowHeight)
                                .frame(width: frame.width, height: frame.height)
                                .background(Palette.surface, in: RoundedRectangle(cornerRadius: 12))
                                .overlay { RoundedRectangle(cornerRadius: 12).stroke(Palette.outline).allowsHitTesting(false) }
                                .position(x: frame.midX, y: frame.midY)
                        }
                        .environment(\.colorScheme, .dark)
                        .accessibilityAddTraits(.isModal)
                        .onDisappear {
                            navigation.modalPresentationDismissed(scope: scope)
                            onDismiss()
                        }
                    }
                }
            }
    }
}

private struct EncoreSubtitleList: View {
    let scope: String
    let choices: [RemoteChoice]
    let trackCount: Int
    let rowHeight: CGFloat
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @FocusState private var focused: String?
    private var keys: [String] { choices.map { "choice:" + $0.id } + ["choice:close"] }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text("Subtitles").font(.headline).accessibilityAddTraits(.isHeader)
                Text("\(trackCount) \(trackCount == 1 ? "track" : "tracks")").font(.caption).foregroundStyle(Palette.muted)
                Spacer()
                Button { navigation.closeModal() } label: { Image(systemName: "xmark").frame(width: 44, height: rowHeight) }
                    .accessibilityLabel("Close subtitles")
                    .keyboardShortcut(.cancelAction)
                    .focused($focused, equals: "choice:close")
                    .remoteControl("choice:close", label: "Close") { navigation.closeModal() }
            }
            .padding(.leading, 8)
            .frame(height: rowHeight)
            if let off = choices.first(where: { $0.id == "off" }) { row(off) }
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(spacing: 0) {
                        ForEach(choices.filter { $0.id != "off" }) { choice in row(choice) }
                    }
                }
                .scrollBounceBehavior(.basedOnSize)
                .task {
                    let selected = choices.first(where: \.selected) ?? choices.first
                    navigation.enterChoicePanel(scope: scope, keys: keys, selected: selected.map { "choice:" + $0.id })
                    if let selected, selected.id != "off" { proxy.scrollTo("choice:" + selected.id, anchor: .center) }
                }
                .onChange(of: navigation.focusRequestRevision) { _, _ in
                    guard navigation.activeScope == scope, let key = navigation.requestedFocus else { return }
                    focused = key
                    proxy.scrollTo(key)
                }
            }
        }
        .padding(8)
        .buttonStyle(.plain)
        .foregroundStyle(Palette.onBg)
        .remoteScope(scope)
        .onChange(of: keys) { _, keys in navigation.setOrder(scope: scope, keys: keys, columns: 1) }
        .accessibilityAction(.escape) { navigation.closeModal() }
    }

    private func row(_ choice: RemoteChoice) -> some View {
        let key = "choice:" + choice.id
        return Button { navigation.performPhysicalAction { commit(choice) } } label: {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 1) {
                    Text(choice.label).font(.subheadline).lineLimit(2)
                    if let detail = choice.detail { Text(detail).font(.caption2).foregroundStyle(Palette.muted).lineLimit(1) }
                }
                Spacer(minLength: 0)
                if let value = choice.value { Text(value).font(.caption).lineLimit(1) }
                if choice.selected { Image(systemName: "checkmark").accessibilityHidden(true) }
            }
            .padding(.horizontal, 8)
            .frame(height: rowHeight)
            .foregroundStyle(choice.selected ? Palette.accent : Palette.onBg)
            .background(choice.selected ? Palette.accent.opacity(0.12) : .clear, in: RoundedRectangle(cornerRadius: 6))
            .contentShape(Rectangle())
        }
        .accessibilityAddTraits(choice.selected ? .isSelected : [])
        .accessibilityIdentifier(key)
        .focused($focused, equals: key)
        .id(key)
        .remoteControl(key, label: choice.label, managesFocus: false, observesPhysicalActivation: false) { commit(choice) }
    }

    private func commit(_ choice: RemoteChoice) {
        choice.choose()
        if !choice.staysOpen { navigation.closeModal(returnFocus: choice.returnFocus) }
    }
}

struct EncoreTouchPill: View {
    let text: String
    var sourceFormat: String? = nil
    var symbol: String? = nil
    var tint: Color? = nil
    var body: some View {
        HStack(spacing: 4) {
            if let symbol { Image(systemName: symbol).font(.system(size: 10, weight: .semibold)) }
            Text(text)
        }
        .font(.system(size: 12, weight: .semibold))
        .lineLimit(1).fixedSize()
        .accessibilityLabel(EncoreTitleFacts.spoken(text, sourceFormat: sourceFormat))
        .foregroundStyle(tint ?? .white)
        .padding(.horizontal, 8).padding(.vertical, 4)
        .overlay { RoundedRectangle(cornerRadius: 5, style: .continuous).stroke(tint ?? .white.opacity(0.5), lineWidth: 1) }
    }
}

/// A round transport control. The amber one starts and stops playback.
struct EncoreTouchRoundStyle: ButtonStyle {
    var size: CGFloat = 44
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
