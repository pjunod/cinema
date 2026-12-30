import SwiftUI

#if os(iOS)
// Encore's Live TV on iPhone and iPad: the pieces the pages are drawn with.
// `LiveTvView` keeps the state and every playback path.

/// How an iPad divides the page. Pure geometry.
enum EncoreLiveTouchMetrics {
    static let gap: CGFloat = 24
    static let listWidth: CGFloat = 360
    static let radius: CGFloat = 14
    /// Narrower than this, a list beside the picture leaves neither room.
    static let splitMinimumWidth: CGFloat = 850

    static func split(width: CGFloat) -> Bool { width >= splitMinimumWidth }

    /// The picture's column beside the channel list. Large is the drawing: the
    /// list keeps its 360 and the picture takes the rest.
    static func pictureWidth(_ size: LiveTvPictureSize, contentWidth: CGFloat, guide: Bool) -> CGFloat {
        if guide {
            // A grid of times needs more room than a list of names.
            let share: CGFloat = switch size { case .small: 0.26; case .medium: 0.34; case .large: 0.44 }
            return (contentWidth * share).rounded()
        }
        switch size {
        case .large: return max(contentWidth * 0.5, contentWidth - listWidth - gap).rounded()
        case .medium: return (contentWidth * 0.52).rounded()
        case .small: return (contentWidth * 0.38).rounded()
        }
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

struct EncoreLiveProgrammeArt: View {
    let address: String?
    let channel: LiveTvChannel
    let logo: String?
    @State private var loaded: (String, UIImage)?
    var body: some View {
        Color.clear.aspectRatio(16 / 9, contentMode: .fit)
            .overlay {
                if let address, let loaded, loaded.0 == address {
                    Image(uiImage: loaded.1).resizable().scaledToFill()
                } else {
                    ZStack {
                        LinearGradient(colors: [Palette.surfaceHi, Palette.bg], startPoint: .topLeading, endPoint: .bottomTrailing)
                        LiveTvStationChip(name: channel.guideName, logo: logo, width: 104, height: 76)
                    }
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius))
            .accessibilityHidden(true)
            .task(id: address) {
                guard let address, let image = await LiveTvStationLogoLoader.programmeArt.image(for: address),
                      !Task.isCancelled else { return }
                loaded = (address, image)
            }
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
    @Environment(\.isEnabled) private var isEnabled
    func makeBody(configuration: Configuration) -> some View {
        Group {
            if stacked {
                configuration.label.labelStyle(EncoreStackedLabelStyle())
                    .frame(maxWidth: .infinity, minHeight: 56)
            } else {
                configuration.label
                    .font(.system(size: 16, weight: .semibold)).lineLimit(1).minimumScaleFactor(fill ? 0.75 : 1)
                    .fixedSize(horizontal: !fill, vertical: true)
                    .padding(.horizontal, fill ? 6 : 17).frame(minWidth: 48, maxWidth: fill ? .infinity : nil, minHeight: stacked ? 56 : 48)
            }
        }
        .foregroundStyle(primary ? Palette.onAccent : Palette.onBg)
        .background(primary ? Palette.accentFill : Palette.surface, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay { if !primary { RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(Palette.outline, lineWidth: 1) } }
        .contentShape(RoundedRectangle(cornerRadius: 12))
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
