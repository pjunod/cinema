import SwiftUI

#if os(iOS)
// Encore's Live TV on iPhone and iPad: the pieces the pages are drawn with.
// `LiveTvView` keeps the state and every playback path.

/// How the page divides between the picture and the guide. Pure geometry.
enum EncoreLiveTouchMetrics {
    static let gap: CGFloat = 24
    static let radius: CGFloat = 14
    /// What an expanded guide leaves of the picture: a strip that keeps playing.
    static let strip = CGSize(width: 142, height: 80)
    /// Narrower than this, a list beside the picture leaves neither room.
    static let splitMinimumWidth: CGFloat = 850

    static func split(width: CGFloat) -> Bool { width >= splitMinimumWidth }

    /// A wide page has the programme beside its picture, a tall one beneath it.
    static func beside(_ page: CGSize) -> Bool { page.width > page.height }

    /// No height for a heading, a picture and rows one over the other: a large
    /// phone on its side is as wide as an iPad.
    static func low(_ page: CGSize) -> Bool { page.height < 480 }

    /// Beside the list on a phone's side, with room left for the controls under it.
    static func sidewaysPicture(in page: CGSize) -> CGFloat {
        max(strip.width, min(page.width * 0.44, (page.height - 12 - 56) * 16 / 9)).rounded(.down)
    }

    /// The picture over the guide: half a wide page, all of a tall one, and
    /// never so high that the guide loses its rows.
    static func picture(in page: CGSize) -> CGSize {
        let wide = beside(page)
        let widest = page.width * (wide ? 0.5 : 1)
        let tallest = page.height * (wide ? 0.46 : 0.44)
        let width = max(strip.width, min(widest, tallest * 16 / 9)).rounded(.down)
        return CGSize(width: width, height: (width * 9 / 16).rounded(.down))
    }
}

/// The channel the page last had, for the strip that takes the picture's place.
struct EncoreLiveLast {
    let channel: LiveTvChannel
    /// When the viewer stopped it; nil when it ended some other way.
    var stoppedAt: Int?

    static func stopped(_ station: String, at: Int) -> String { "You stopped \(station) at \(liveTvTime(at))." }

    /// What the strip says. It claims a free tuner only once the server agreed.
    static func line(_ last: Self?, release: LiveTvRelease, hint: String) -> String {
        guard let last, let at = last.stoppedAt else {
            return release == .unconfirmed ? "The last channel's tuner may still be in use." : hint
        }
        let stopped = stopped(EncoreLiveText.station(last.channel), at: at)
        let words = switch release {
        case .none, .pending: [stopped, hint]
        case .confirmed: [stopped, "The tuner is free.", hint]
        case .unconfirmed: [stopped, "The tuner may still be in use."]
        }
        return words.filter { !$0.isEmpty }.joined(separator: " ")
    }
}

struct EncoreLiveGuideSize {
    let label: String
    let symbol: String
    /// Which way a drag on the bar means the same: up is negative.
    let direction: CGFloat
    var remote: EncoreTouchControl.Remote? = nil
    let act: () -> Void

    /// Whether the guide has the room the picture had. One choice for the
    /// device, whichever kind of channel is on the page.
    static let expandedKey = "plurx.liveTvGuideExpanded"

    /// The page's own: gives the guide, or the list, the picture's room and back.
    static func page(expanded: Binding<Bool>, guide: Bool, remote: EncoreTouchControl.Remote? = nil) -> Self {
        expanded.wrappedValue
            ? Self(label: "Show picture", symbol: "chevron.down", direction: 1, remote: remote) { expanded.wrappedValue = false }
            : Self(label: guide ? "Expand guide" : "Expand list", symbol: "chevron.up", direction: -1, remote: remote) { expanded.wrappedValue = true }
    }

    /// Far enough to be meant, and mostly vertical.
    static func acts(_ translation: CGSize, direction: CGFloat) -> Bool {
        translation.height * direction > 36 && abs(translation.height) > abs(translation.width)
    }
}

/// The guide's own bar. Its size button is always at the right end, so no
/// picture can push it off the page, and dragging the bar does the same thing.
struct EncoreLiveGuideBar<Tools: View>: View {
    let title: String?
    let size: EncoreLiveGuideSize?
    @ViewBuilder let tools: Tools

    var body: some View {
        HStack(spacing: 8) {
            if let title {
                Text(title).font(.system(size: 17, weight: .bold)).foregroundStyle(Palette.onBg)
                    .lineLimit(1).fixedSize().accessibilityAddTraits(.isHeader).padding(.trailing, 6)
            }
            tools
            Spacer(minLength: 0)
            if let size {
                Button(action: size.act) { Label(size.label, systemImage: size.symbol) }
                    .buttonStyle(EncoreLiveTouchActionStyle(height: 44))
                    .fixedSize()
                    .accessibilityIdentifier("live-guide-size")
                    .remoteControl(size.remote, label: size.label, activate: size.act)
            }
        }
        .frame(minHeight: 56)
        .overlay(alignment: .top) {
            if size != nil {
                Capsule().fill(Palette.muted.opacity(0.6)).frame(width: 44, height: 5).padding(.top, 4)
                    .accessibilityHidden(true)
            }
        }
        .contentShape(Rectangle())
        .simultaneousGesture(DragGesture(minimumDistance: 16).onEnded { drag in
            if let size, EncoreLiveGuideSize.acts(drag.translation, direction: size.direction) { size.act() }
        })
    }
}

/// Leaves the full-screen picture. In words: a bare X read as closing the channel.
struct EncoreTouchPillStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .labelStyle(.titleAndIcon)
            .font(.system(size: 15, weight: .semibold))
            .lineLimit(1).fixedSize()
            .foregroundStyle(.white)
            .padding(.horizontal, 16).frame(minHeight: 44)
            .background(Palette.playerChrome.opacity(0.78), in: Capsule())
            .overlay { Capsule().stroke(.white.opacity(0.45), lineWidth: 1) }
            .contentShape(Capsule())
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}

/// The airing is identified by channel and start time, including when the guide refreshes.
struct EncoreLiveSelection: Equatable {
    let channelId: String
    let start: Int?
    static func resolve(_ selection: Self?, channels: [LiveTvChannel], guide: LiveTvGuide?,
                        watching: LiveTvChannel?, now: Int) -> (LiveTvChannel, LiveTvProgramme?)? {
        guard let channel = channels.first(where: { $0.id == selection?.channelId })
                ?? channels.first(where: { $0.id == watching?.id }) ?? channels.first else { return nil }
        let programmes = LiveTvGuideReducer.channel(guide, channel.id)?.programmes ?? []
        let selected = selection?.channelId == channel.id
            ? programmes.first(where: { $0.start == selection?.start }) : nil
        return (channel, selected ?? programmes.first(where: { $0.start <= now && now < $0.end }))
    }
}

enum EncoreLiveInitials {
    /// `Harbor One` is HO and `KQED` is KQ, where a station has no logo.
    static func text(_ name: String) -> String {
        let words = name.split(whereSeparator: { !$0.isLetter && !$0.isNumber })
        let letters = words.count > 1 ? words.prefix(2).compactMap(\.first) : Array((words.first ?? "").prefix(2))
        return String(letters).uppercased()
    }
}

/// The view names in one capsule, 44 pt tall; it scrolls when they do not fit.
struct EncoreLiveTouchSwitcher<Segments: View>: View {
    let selected: LiveTvBrowseView
    @ViewBuilder let segments: Segments
    var body: some View {
        ViewThatFits(in: .horizontal) {
            capsule
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) { capsule }
                    .onChange(of: selected, initial: true) { _, view in proxy.scrollTo(view, anchor: .center) }
            }
        }
    }

    private var capsule: some View {
        HStack(spacing: 2) { segments }
            .padding(3)
            .background(Palette.surface, in: Capsule())
            .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
            .accessibilityElement(children: .contain)
    }
}

struct EncoreLiveTouchSegmentStyle: ButtonStyle {
    let active: Bool
    /// Four names across a phone.
    var compact = false
    /// Sharing a phone's row with a count and a button.
    var tight = false
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: compact ? 14 : 15, weight: .semibold))
            .lineLimit(1).fixedSize()
            .foregroundStyle(active ? Palette.tint : Palette.muted)
            .padding(.horizontal, tight ? 9 : compact ? 12 : 18)
            .frame(minHeight: 44)
            .background { if active { Capsule().fill(Palette.surfaceHi) } }
            .contentShape(Capsule())
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}

/// A labelled action: amber for the one that matters most, outlined otherwise.
/// Stacked puts the icon over the name, for a row of equal buttons.
struct EncoreLiveTouchActionStyle: ButtonStyle {
    var primary = false
    var stacked = false
    /// One of a row of buttons that share its width, however many there are.
    var fill = false
    /// The glyph alone, for the controls everyone knows.
    var round = false
    var height: CGFloat = 48
    @Environment(\.isEnabled) private var isEnabled
    private var radius: CGFloat { round ? height / 2 : 12 }
    func makeBody(configuration: Configuration) -> some View {
        Group {
            if stacked {
                configuration.label.labelStyle(EncoreStackedLabelStyle())
                    .frame(maxWidth: .infinity, minHeight: 56)
            } else if round {
                configuration.label.labelStyle(.iconOnly)
                    .font(.system(size: 17, weight: .semibold))
                    .frame(width: height, height: height)
            } else {
                configuration.label
                    .font(.system(size: 16, weight: .semibold)).lineLimit(1).minimumScaleFactor(fill ? 0.75 : 1)
                    .fixedSize(horizontal: !fill, vertical: true)
                    .padding(.horizontal, fill ? 6 : 17).frame(minWidth: 48, maxWidth: fill ? .infinity : nil, minHeight: height)
            }
        }
        .foregroundStyle(primary ? Palette.onAccent : Palette.onBg)
        .background(primary ? Palette.accentFill : Palette.surface, in: RoundedRectangle(cornerRadius: radius, style: .continuous))
        .overlay { if !primary { RoundedRectangle(cornerRadius: radius, style: .continuous).stroke(Palette.outline, lineWidth: 1) } }
        .contentShape(RoundedRectangle(cornerRadius: radius))
        .opacity(!isEnabled ? 0.45 : configuration.isPressed ? 0.76 : 1)
    }
}

private struct EncoreStackedLabelStyle: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        VStack(spacing: 5) {
            configuration.icon.font(.system(size: 17, weight: .semibold)).frame(height: 20)
            configuration.title.font(.system(size: 13, weight: .semibold)).lineLimit(1).minimumScaleFactor(0.8)
        }
        .padding(.horizontal, 4)
    }
}

/// Earlier, Now and Later for a guide drawn in the page.
struct EncoreTouchGuideTime: View {
    let canEarlier: Bool
    let canLater: Bool
    let earlier: () -> Void
    let now: () -> Void
    let later: () -> Void

    var body: some View {
        HStack(spacing: 0) {
            Button(action: earlier) { Image(systemName: "chevron.left").frame(width: 44, height: 44) }
                .disabled(!canEarlier)
                .accessibilityLabel("Earlier")
            Button(action: now) { Text("Now").font(.subheadline.weight(.semibold)).frame(minWidth: 48, minHeight: 44) }
                .accessibilityLabel("Guide time, now")
            Button(action: later) { Image(systemName: "chevron.right").frame(width: 44, height: 44) }
                .disabled(!canLater)
                .accessibilityLabel("Later")
        }
        .buttonStyle(.plain)
        .foregroundStyle(Palette.onBg)
    }
}

/// On a page that is playing, or paused.
struct EncoreLiveTouchBadge: View {
    let paused: Bool
    /// What a channel made from the library says instead, without the red dot:
    /// it is a schedule, not a broadcast.
    var words: String? = nil
    var body: some View {
        HStack(spacing: 6) {
            if words == nil {
                Circle().fill(paused ? .white.opacity(0.5) : StatusPalette.color(.danger)).frame(width: 7, height: 7)
            }
            Text(paused ? "PAUSED" : (words ?? "LIVE")).font(.system(size: 12, weight: .bold))
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 9).frame(height: 24)
        .background(.black.opacity(0.62), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
        .accessibilityElement(children: .combine)
    }
}

/// One channel. A phone's row is the width of the screen and carries the time
/// left; beside an iPad's picture it is narrow and shows the station's tile.
struct EncoreLiveTouchRow: View {
    let model: EncoreChannelRowModel
    let tile: Bool

    var body: some View {
        HStack(spacing: 12) {
            switch model.leading {
            case .number(let number):
                Text(number)
                    .font(.system(size: 15, weight: .bold).monospacedDigit())
                    .foregroundStyle(model.watching ? Palette.tint : Palette.muted)
                    .lineLimit(1).minimumScaleFactor(0.7)
                    .frame(width: 40, alignment: tile ? .trailing : .leading)
            case .artwork(let path):
                EncoreChannelArtwork(path: path, size: CGSize(width: 36, height: 54), radius: 6)
            }
            if tile { tileRow } else { phoneRow }
        }
        .padding(.horizontal, 12)
        .frame(minHeight: tile ? 66 : 68)
        .background(model.watching ? Palette.surfaceHi : .clear, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .contentShape(Rectangle())
        .opacity(model.enabled ? 1 : 0.55)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(model.watching ? .isSelected : [])
    }

    private var tileRow: some View {
        Group {
            if case .number = model.leading {
                LiveTvStationChip(name: EncoreLiveInitials.text(model.channel), logo: model.logo, width: 44, height: 44,
                                  font: .system(size: 15, weight: .bold), cornerRadius: 10, foreground: Palette.onBg)
            }
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(model.title).font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.onBg).lineLimit(1)
                    marks
                }
                Text(model.enabled ? model.channel : model.line).font(.system(size: 13, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            }
            Spacer(minLength: 0)
            if model.times != nil { LiveTvProgressLine(value: model.progress ?? 0, height: 3).frame(width: 48) }
        }
    }

    private var phoneRow: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(model.channel).font(.system(size: 16, weight: .semibold)).foregroundStyle(Palette.onBg).lineLimit(1)
                marks
                Spacer(minLength: 8)
                if let left = model.timeLeft {
                    Text(left).font(.system(size: 12, weight: .medium)).foregroundStyle(Palette.muted).fixedSize()
                }
            }
            Text(model.programme ?? model.line)
                .font(.system(size: 14, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            if model.times != nil { LiveTvProgressLine(value: model.progress ?? 0, height: 3) }
        }
    }

    @ViewBuilder private var marks: some View {
        if model.favourite { Image(systemName: "star.fill").font(.system(size: 11)).foregroundStyle(Palette.muted).accessibilityLabel("Favorite") }
        if model.locked { Image(systemName: "lock").font(.system(size: 11)).foregroundStyle(Palette.muted).accessibilityHidden(true) }
    }
}

/// The programmes after this one, as equal cards.
struct EncoreLiveUpNext: View {
    let programmes: [LiveTvProgramme]
    /// Lines under a rule, one below the other, instead of cards side by side.
    var stacked = false
    let open: (LiveTvProgramme) -> Void
    var body: some View {
        if stacked { lines } else { cards }
    }

    private var lines: some View {
        VStack(spacing: 0) {
            ForEach(programmes) { programme in
                Divider().overlay(Palette.outline)
                Button { open(programme) } label: {
                    HStack(spacing: 16) {
                        Text(liveTvTime(programme.start)).font(.system(size: 14, weight: .medium)).foregroundStyle(Palette.muted)
                            .frame(width: 72, alignment: .leading)
                        Text(programme.title).font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.onBg)
                        Spacer(minLength: 0)
                    }
                    .lineLimit(1)
                    .frame(minHeight: 48)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }

    private var cards: some View {
        HStack(spacing: 12) {
            ForEach(programmes) { programme in
                Button { open(programme) } label: {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(liveTvTime(programme.start)).font(.system(size: 13, weight: .medium)).foregroundStyle(Palette.muted)
                        Text(programme.title).font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.onBg)
                    }
                    .lineLimit(1)
                    .padding(.horizontal, 16)
                    .frame(maxWidth: .infinity, minHeight: 66, alignment: .leading)
                    .background(Palette.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .overlay { RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Palette.outline, lineWidth: 1) }
                }
                .buttonStyle(.plain)
            }
        }
    }
}
#endif
