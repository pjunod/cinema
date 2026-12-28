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
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: compact ? 14 : 15, weight: .semibold))
            .lineLimit(1).fixedSize()
            .foregroundStyle(active ? Palette.tint : Palette.muted)
            .padding(.horizontal, compact ? 12 : 18)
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
    @Environment(\.isEnabled) private var isEnabled
    func makeBody(configuration: Configuration) -> some View {
        Group {
            if stacked {
                configuration.label.labelStyle(EncoreStackedLabelStyle())
                    .frame(maxWidth: .infinity, minHeight: 56)
            } else {
                configuration.label
                    .font(.system(size: 16, weight: .semibold)).lineLimit(1).fixedSize()
                    .padding(.horizontal, 17).frame(minWidth: 48, minHeight: 48)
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

/// On a page that is playing, or paused.
struct EncoreLiveTouchBadge: View {
    let paused: Bool
    var body: some View {
        HStack(spacing: 6) {
            Circle().fill(paused ? .white.opacity(0.5) : StatusPalette.color(.danger)).frame(width: 7, height: 7)
            Text(paused ? "PAUSED" : "LIVE").font(.system(size: 12, weight: .bold))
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
    let channel: LiveTvChannel
    let logo: String?
    let airing: LiveTvAiring
    let now: Int
    let selected: Bool
    let tile: Bool

    var body: some View {
        HStack(spacing: 12) {
            Text(channel.guideNumber)
                .font(.system(size: 15, weight: .bold).monospacedDigit())
                .foregroundStyle(selected ? Palette.tint : Palette.muted)
                .lineLimit(1).minimumScaleFactor(0.7)
                .frame(width: 40, alignment: tile ? .trailing : .leading)
            if tile { tileRow } else { phoneRow }
        }
        .padding(.horizontal, 12)
        .frame(minHeight: tile ? 66 : 68)
        .background(selected ? Palette.surfaceHi : .clear, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .contentShape(Rectangle())
        .opacity(channel.watchable ? 1 : 0.55)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var tileRow: some View {
        Group {
            LiveTvStationChip(name: EncoreLiveInitials.text(channel.guideName), logo: logo, width: 44, height: 44,
                              font: .system(size: 15, weight: .bold), cornerRadius: 10, foreground: Palette.onBg)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(programme).font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.onBg).lineLimit(1)
                    marks
                }
                Text(station).font(.system(size: 13, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            }
            Spacer(minLength: 0)
            if airing.now != nil { LiveTvProgressLine(value: airing.progress ?? 0, height: 3).frame(width: 48) }
        }
    }

    private var phoneRow: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(channel.guideName).font(.system(size: 16, weight: .semibold)).foregroundStyle(Palette.onBg).lineLimit(1)
                marks
                Spacer(minLength: 8)
                if let left = airing.now.flatMap({ EncoreLiveText.minutesLeft($0, now: now) }) {
                    Text(left).font(.system(size: 12, weight: .medium)).foregroundStyle(Palette.muted).fixedSize()
                }
            }
            Text(channel.watchable ? airing.now?.title ?? "No guide data" : "Protected · not playable")
                .font(.system(size: 14, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            if airing.now != nil { LiveTvProgressLine(value: airing.progress ?? 0, height: 3) }
        }
    }

    private var programme: String { channel.watchable ? airing.now?.title ?? channel.guideName : channel.guideName }
    private var station: String { channel.watchable ? channel.guideName : "Protected · not playable" }

    @ViewBuilder private var marks: some View {
        if channel.favorite { Image(systemName: "star.fill").font(.system(size: 11)).foregroundStyle(Palette.muted).accessibilityLabel("Favorite") }
        if !channel.watchable { Image(systemName: "lock").font(.system(size: 11)).foregroundStyle(Palette.muted).accessibilityHidden(true) }
    }
}

/// The programmes after this one, as equal cards.
struct EncoreLiveUpNext: View {
    let programmes: [LiveTvProgramme]
    let open: (LiveTvProgramme) -> Void
    var body: some View {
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
