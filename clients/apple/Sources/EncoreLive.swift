import SwiftUI

// Encore's Live TV pieces: the sizes, styles and small views its four pages
// share. `LiveTvView`, `DvrRecordingsPanel` and `LibraryChannelsView` keep the
// state, the focus rules and every playback path; they draw with these when
// the layout is Encore.

/// The picture's facts as pills: `1080i` and `5.1`, not a codec list.
enum EncoreLiveFormat {
    static func pills(_ channel: LiveTvChannel) -> [String] {
        var pills: [String] = []
        if let height = channel.sourceFormat?.videoHeight {
            let scan = switch channel.sourceFormat?.scan {
            case "progressive": "p"
            case "interlaced": "i"
            default: ""
            }
            pills.append(scan.isEmpty ? channel.pictureClass ?? "\(height)" : "\(height)\(scan)")
        } else if let picture = channel.pictureClass {
            pills.append(picture)
        }
        if let layout = channel.sourceFormat?.audioLayout {
            pills.append(["mono": "Mono", "stereo": "Stereo"][layout] ?? layout)
        }
        return pills
    }
}

enum EncoreLiveText {
    static func minutesLeft(_ programme: LiveTvProgramme, now: Int) -> String? {
        programme.end > now ? "\(max(1, (programme.end - now + 59) / 60)) min left" : nil
    }
    /// `7:00 PM – 8:00 PM`
    static func times(_ start: Int, _ end: Int) -> String { "\(liveTvTime(start)) – \(liveTvTime(end))" }
    /// `4 Harbor One`
    static func station(_ channel: LiveTvChannel) -> String { channel.guideNumber + " " + channel.guideName }
    /// `Harbor One · 7:00 PM – 8:00 PM`
    static func line(_ channel: LiveTvChannel, _ programme: LiveTvProgramme?) -> String {
        [channel.guideName, programme.map { times($0.start, $0.end) }].compactMap { $0 }.joined(separator: " · ")
    }
}

/// One channel in a list, whatever kind of channel it is: a station from the
/// tuner or a channel made from the library. Each says what it knows; the rows
/// on television, phone and tablet draw it.
struct EncoreChannelRowModel: Equatable {
    /// What stands in front of the title: a station's number, or the artwork of
    /// what a library channel is showing.
    enum Leading: Equatable {
        case number(String)
        case artwork(String?)
    }

    let leading: Leading
    let channel: String
    /// A station's own logo, where the lineup has one.
    var logo: String? = nil
    /// What is on, or nil with `note` saying why there is nothing to name.
    let programme: String?
    var times: String? = nil
    var note: String? = nil
    var timeLeft: String? = nil
    var progress: Double? = nil
    let watching: Bool
    let favourite: Bool
    /// Whether selecting it can lead to a picture.
    let enabled: Bool
    /// A broadcast that is protected, which is not the same as not ready.
    var locked = false

    var title: String { programme ?? channel }
    /// `Harbor One · 7:00 PM – 8:00 PM`, or the reason there are no times.
    var line: String { note ?? [channel, times].compactMap { $0 }.joined(separator: " · ") }
}

extension EncoreChannelRowModel {
    init(live channel: LiveTvChannel, airing: LiveTvAiring, now: Int, watching: Bool, logo: String? = nil,
         noProgramme: String = "No programme information") {
        let programme = airing.now
        self.init(leading: .number(channel.guideNumber), channel: channel.guideName, logo: logo,
                  programme: channel.watchable ? programme?.title : nil,
                  times: programme.map { EncoreLiveText.times($0.start, $0.end) },
                  note: channel.watchable ? (programme == nil ? noProgramme : nil) : "Protected · not playable",
                  timeLeft: programme.flatMap { EncoreLiveText.minutesLeft($0, now: now) },
                  progress: airing.progress, watching: watching, favourite: channel.favorite,
                  enabled: channel.watchable, locked: !channel.watchable)
    }
}

/// The views that lie over Live TV rather than beside it. Back leaves them for
/// the view they were opened from (contract §4.2).
enum EncoreLiveViews {
    static func back(from view: LiveTvBrowseView, openedFrom: LiveTvBrowseView?) -> LiveTvBrowseView? {
        switch view {
        case .list, .guide: return nil
        case .recordings, .channels:
            if let openedFrom, openedFrom == .guide { return .guide }
            return .list
        }
    }
}

#if os(tvOS)
enum EncoreLiveMetrics {
    static let headerHeight: CGFloat = 64
    static let segmentHeight: CGFloat = 52
    static let headerGap: CGFloat = 28
    static let headerFont = Font.system(size: 25, weight: .semibold)
    static let secondary = Font.system(size: MarqueeTVMetrics.secondary, weight: .medium)
    static let rowHeight: CGFloat = 104
    static let rowGap: CGFloat = 12
    static let rowArtwork = CGSize(width: 56, height: 84)
    static let radius: CGFloat = 12
    static let columnGap: CGFloat = 60
    /// Room for a focused row to grow and cast its shadow inside a scroll view.
    static let focusRoom: CGFloat = 40
    static let actionHeight: CGFloat = 64
    /// Full screen is watched, not browsed, so its controls are larger.
    static let surfaceActionHeight: CGFloat = 72
    static let surfaceShade: CGFloat = 620

    /// The guide: a cell row with its gap, and the channel column.
    static let guideRowHeight: Double = 112
    static let guideChannelColumn: Double = 264
    static let guidePagingHeight: CGFloat = 60
    static let guideTimeHeight: CGFloat = 48
    static let guideHeaderHeight: CGFloat = guidePagingHeight + 16 + guideTimeHeight
    /// The guide over the picture: its title row above `rows` channels.
    static func guideOverPictureHeight(rows: Int) -> CGFloat { guideGridHeight(rows: rows) + 100 }
    static func guideGridHeight(rows: Int) -> CGFloat { CGFloat(rows) * CGFloat(guideRowHeight) + guideHeaderHeight }

    /// How much of the page On now's picture takes. Large is the drawing; the
    /// smaller sizes give their width to the list.
    static func pictureWidth(_ size: LiveTvPictureSize, contentWidth: Double) -> Double {
        let share = switch size {
        case .small: 0.34
        case .medium: 0.44
        case .large: 0.534
        }
        return (contentWidth * share).rounded()
    }

    static func guideDimensions(contentWidth: Double) -> LiveTvGridDimensions {
        LiveTvGridDimensions(slotWidth: max(120, (contentWidth - guideChannelColumn) / Double(LiveTvGridMetrics.visibleSlots)),
                             rowHeight: guideRowHeight, channelColumnWidth: guideChannelColumn)
    }
}

/// The capsule that holds the four view names.
struct EncoreLiveSwitcher<Segments: View>: View {
    @ViewBuilder let segments: Segments
    var body: some View {
        HStack(spacing: 4) { segments }
            .padding(6)
            .background(Palette.surface, in: Capsule())
            .overlay { Capsule().stroke(Palette.outline, lineWidth: 1) }
            .accessibilityElement(children: .contain)
    }
}

extension View {
    /// One name in the switcher: filled and amber when its view is open, solid
    /// white when focused.
    func encoreLiveSegment(active: Bool) -> some View {
        buttonStyle(MarqueeTVPillButtonStyle(selected: active, height: EncoreLiveMetrics.segmentHeight,
                                             horizontalPadding: 26, selectedInk: Palette.tint))
            .focusEffectDisabled()
            .accessibilityAddTraits(active ? .isSelected : [])
    }

    /// An outlined capsule at the end of the header, or above the guide.
    func encoreLiveTool(active: Bool = false, height: CGFloat = EncoreLiveMetrics.headerHeight) -> some View {
        buttonStyle(EncoreLiveToolStyle(active: active, height: height)).focusEffectDisabled()
    }

    func encoreLiveAction(primary: Bool = false) -> some View {
        buttonStyle(EncoreLiveActionStyle(primary: primary)).focusEffectDisabled()
    }
}

/// The white plate every focused control on these pages turns into.
struct EncoreLivePlate<S: InsettableShape>: ViewModifier {
    let shape: S
    let resting: Color
    let ink: Color
    var outline: Color = .clear
    var lift: CGFloat = 1.05
    var anchor: UnitPoint = .center
    let pressed: Bool
    @Environment(\.isFocused) private var isFocused
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .foregroundStyle(isFocused ? MarqueeTVFocus.ink : ink)
            .background(isFocused ? MarqueeTVFocus.fill : resting, in: shape)
            .overlay { shape.strokeBorder(isFocused ? .clear : outline, lineWidth: 2) }
            .contentShape(shape)
            // One layer, so the shadow is the plate's and not each letter's.
            .compositingGroup()
            .scaleEffect(reduceMotion ? 1 : (isFocused ? lift : (pressed ? 0.98 : 1)), anchor: anchor)
            .shadow(color: .black.opacity(isFocused ? 0.45 : 0), radius: 18, y: 8)
            .opacity(isEnabled ? 1 : 0.45)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: isFocused)
            .remoteNativeFocus(isFocused)
    }
}

private struct EncoreLiveToolStyle: ButtonStyle {
    let active: Bool
    let height: CGFloat
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(EncoreLiveMetrics.headerFont)
            .lineLimit(1).fixedSize()
            .padding(.horizontal, 28)
            .frame(height: height)
            .modifier(EncoreLivePlate(shape: Capsule(), resting: active ? Palette.surfaceHi : .clear,
                                      ink: active ? Palette.tint : Palette.onBg, outline: Palette.outline,
                                      pressed: configuration.isPressed))
    }
}

struct EncoreLiveActionStyle: ButtonStyle {
    var primary = false
    var height = EncoreLiveMetrics.actionHeight
    var font = EncoreLiveMetrics.headerFont
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(font)
            .lineLimit(1).fixedSize()
            .padding(.horizontal, 28)
            .frame(minWidth: height, minHeight: height)
            .modifier(EncoreLivePlate(shape: RoundedRectangle(cornerRadius: EncoreLiveMetrics.radius, style: .continuous),
                                      resting: primary ? Palette.accentFill : Palette.surface,
                                      ink: primary ? Palette.onAccent : Palette.onBg,
                                      outline: primary ? .clear : Palette.outline, pressed: configuration.isPressed))
    }
}

/// A row's own title: no plate until it is focused, so a card is one card.
struct EncoreLiveTitleStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .padding(.horizontal, 16).padding(.vertical, 10)
            .modifier(EncoreLivePlate(shape: RoundedRectangle(cornerRadius: EncoreLiveMetrics.radius, style: .continuous),
                                      resting: .clear, ink: Palette.onBg, lift: 1.01, pressed: configuration.isPressed))
    }
}

/// One channel of On now: its number or what it is showing, what is on, and how
/// far through it is.
struct EncoreLiveChannelRow: View {
    let model: EncoreChannelRowModel
    @Environment(\.liveTvRowFocused) private var focused

    private var artwork: Bool { if case .artwork = model.leading { true } else { false } }

    var body: some View {
        let ink = focused ? MarqueeTVFocus.ink : Palette.onBg
        let quiet = focused ? MarqueeTVFocus.ink.opacity(0.72) : Palette.muted
        HStack(spacing: 20) {
            switch model.leading {
            case .number(let number):
                Text(number)
                    .font(.system(size: MarqueeTVMetrics.body, weight: .semibold))
                    .foregroundStyle(model.watching && !focused ? Palette.tint : ink)
                    .lineLimit(1).minimumScaleFactor(0.8)
                    .frame(width: 72, alignment: .leading)
            case .artwork(let path):
                EncoreChannelArtwork(path: path, size: EncoreLiveMetrics.rowArtwork, radius: 8)
            }
            VStack(alignment: .leading, spacing: 4) {
                Text(model.title)
                    .font(.system(size: MarqueeTVMetrics.body, weight: .semibold))
                    .foregroundStyle(ink).lineLimit(1)
                Text(model.line)
                    .font(EncoreLiveMetrics.secondary).foregroundStyle(quiet).lineLimit(1)
                if !artwork, model.enabled, let progress = model.progress {
                    LiveTvProgressLine(value: progress, height: 4,
                                       track: focused ? MarqueeTVFocus.ink.opacity(0.16) : Palette.outline)
                        .padding(.top, 4)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if model.watching {
                Label("Watching", systemImage: "tv").font(EncoreLiveMetrics.secondary.weight(.semibold))
                    .foregroundStyle(focused ? MarqueeTVFocus.ink : Palette.tint).fixedSize()
            } else if artwork, let left = model.timeLeft {
                Text(left).font(EncoreLiveMetrics.secondary).foregroundStyle(quiet).fixedSize()
            }
            if model.favourite {
                Image(systemName: "star.fill").font(EncoreLiveMetrics.secondary).foregroundStyle(quiet)
                    .accessibilityLabel("Favorite")
            }
            if model.locked {
                Image(systemName: "lock").font(EncoreLiveMetrics.secondary).foregroundStyle(quiet)
                    .accessibilityHidden(true)
            }
        }
        .padding(.leading, artwork ? 12 : 24).padding(.trailing, 24)
        .frame(height: EncoreLiveMetrics.rowHeight)
        .opacity(Palette.rowOpacity(available: model.enabled, faded: 0.55))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(model.watching ? [.isSelected] : [])
    }
}

struct EncoreLiveRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { Row(configuration: configuration) }
    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        var body: some View {
            configuration.label
                .environment(\.liveTvRowFocused, isFocused)
                .modifier(EncoreLivePlate(shape: RoundedRectangle(cornerRadius: EncoreLiveMetrics.radius, style: .continuous),
                                          resting: Palette.surface, ink: Palette.onBg, lift: 1.05, anchor: .leading,
                                          pressed: configuration.isPressed))
        }
    }
}

/// The picture on the page: a white ring, never an amber one.
struct EncoreLivePictureStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { Picture(configuration: configuration) }
    private struct Picture: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        var body: some View {
            let shape = RoundedRectangle(cornerRadius: 16, style: .continuous)
            configuration.label
                .clipShape(shape)
                .overlay { shape.stroke(isFocused ? MarqueeTVFocus.fill : .clear, lineWidth: MarqueeTVMetrics.ringWidth).padding(-4) }
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

/// What is on, under the picture: title and facts, time left, one line about
/// it, then the actions.
struct EncoreLiveProgramme<Actions: View>: View {
    let title: String
    let pills: [String]
    let timeLeft: String?
    /// A recording that runs on this channel, in words.
    var recording: String? = nil
    let line: Text?
    @ViewBuilder let actions: Actions

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 20) {
                Text(title)
                    .font(.system(size: MarqueeTVMetrics.section, weight: .bold))
                    .foregroundStyle(Palette.onBg).lineLimit(1)
                if !pills.isEmpty { MarqueePillRow(pills: pills).layoutPriority(1) }
                Spacer(minLength: 0)
                if let timeLeft {
                    Text(timeLeft).font(EncoreLiveMetrics.secondary).foregroundStyle(Palette.muted).fixedSize()
                }
            }
            if let recording {
                Label(recording, systemImage: "record.circle.fill")
                    .font(EncoreLiveMetrics.secondary).foregroundStyle(Palette.onBg).lineLimit(1)
            }
            if let line {
                line.font(EncoreLiveMetrics.secondary).lineLimit(1)
            }
            HStack(spacing: 16) { actions }.padding(.top, 4)
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }
}

/// One programme in Encore's guide. The channel being watched keeps its amber
/// bar in the channel column; the focused cell is the only white one.
struct EncoreGuideCell: View {
    let title: String
    let detail: String?
    let width: CGFloat
    let airing: Bool
    /// How far through it is, while it is on.
    let progress: Double?

    @Environment(\.liveTvRowFocused) private var focused

    var body: some View {
        HStack(spacing: 12) {
            if focused && airing && width > 220 { Image(systemName: "play.fill").font(.system(size: 23)) }
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.system(size: 25, weight: .semibold)).lineLimit(1)
                if let detail, width > 200 {
                    Text(detail).font(EncoreLiveMetrics.secondary).lineLimit(1)
                        .foregroundStyle(focused ? MarqueeTVFocus.ink.opacity(0.72) : Palette.muted)
                }
            }
        }
        .padding(.horizontal, 18)
        .frame(width: width, height: CGFloat(EncoreLiveMetrics.guideRowHeight) - 8, alignment: .leading)
        .overlay(alignment: .bottomLeading) {
            if let progress {
                Rectangle().fill(Palette.accent).frame(width: width * min(max(progress, 0), 1), height: 5)
            }
        }
    }
}

struct EncoreGuideCellStyle: ButtonStyle {
    var airing = false
    /// The channel column has no plate of its own until it is focused.
    var plain = false
    func makeBody(configuration: Configuration) -> some View { Cell(configuration: configuration, style: self) }
    private struct Cell: View {
        let configuration: ButtonStyle.Configuration
        let style: EncoreGuideCellStyle
        @Environment(\.isFocused) private var isFocused
        var body: some View {
            let shape = RoundedRectangle(cornerRadius: EncoreLiveMetrics.radius, style: .continuous)
            configuration.label
                .environment(\.liveTvRowFocused, isFocused)
                .clipShape(shape)
                .modifier(EncoreLivePlate(shape: shape, resting: style.plain ? .clear : (style.airing ? Palette.surfaceHi : Palette.surface),
                                          ink: Palette.onBg, lift: 1, pressed: configuration.isPressed))
        }
    }
}

/// The channel at the head of a guide row.
struct EncoreGuideChannel: View {
    let channel: LiveTvChannel
    let watching: Bool
    @Environment(\.liveTvRowFocused) private var focused

    var body: some View {
        HStack(spacing: 14) {
            Capsule().fill(watching ? Palette.accent : .clear).frame(width: 6, height: 56)
            VStack(alignment: .leading, spacing: 2) {
                // A channel made from the library has a name and no number.
                if !channel.guideNumber.isEmpty {
                    Text(channel.guideNumber).font(EncoreLiveMetrics.secondary.weight(.semibold))
                        .foregroundStyle(focused ? MarqueeTVFocus.ink.opacity(0.72) : (watching ? Palette.tint : Palette.muted))
                }
                Text(channel.guideName).font(.system(size: 25, weight: .semibold)).lineLimit(1)
            }
            Spacer(minLength: 0)
            if channel.guideNumber.isEmpty, channel.favorite {
                Image(systemName: "star.fill").font(.system(size: 20))
                    .foregroundStyle(focused ? MarqueeTVFocus.ink.opacity(0.72) : Palette.muted)
                    .padding(.trailing, 12).accessibilityLabel("Favorite")
            }
        }
        .frame(width: CGFloat(EncoreLiveMetrics.guideChannelColumn) - 12,
               height: CGFloat(EncoreLiveMetrics.guideRowHeight) - 8, alignment: .leading)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(watching ? .isSelected : [])
    }
}

/// A channel in full screen: what is on, over the lower part of the picture.
/// The picture and its shade reach the edges; every word keeps to the safe area.
struct EncoreChannelOverlay<Status: View, Bar: View, Actions: View>: View {
    let title: String
    let pills: [String]
    let message: String?
    let next: (at: Int, title: String)?
    @ViewBuilder let status: Status
    @ViewBuilder let bar: Bar
    @ViewBuilder let actions: Actions

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            status.font(.system(size: MarqueeTVMetrics.body, weight: .medium))
            HStack(spacing: 28) {
                Text(title).font(.system(size: 64, weight: .bold)).lineLimit(1).minimumScaleFactor(0.7)
                if !pills.isEmpty { MarqueePillRow(pills: pills, onScrim: true).layoutPriority(1) }
            }
            .padding(.top, 8)
            bar.padding(.top, 24)
            if let message {
                Text(message).font(EncoreLiveMetrics.secondary).foregroundStyle(.white.opacity(0.7)).lineLimit(2).padding(.top, 14)
            }
            HStack(spacing: 20) {
                actions
                Spacer(minLength: 20)
                if let next {
                    (Text("Next at \(liveTvTime(next.at))  ").foregroundStyle(.white.opacity(0.7)) + Text(next.title).fontWeight(.semibold))
                        .font(.system(size: 25, weight: .medium)).lineLimit(1)
                }
            }
            .padding(.top, 32)
        }
        .foregroundStyle(.white)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Full-screen Live TV.
struct EncoreLiveOverlay<Actions: View>: View {
    let channel: LiveTvChannel?
    let airing: LiveTvAiring
    let title: String
    let paused: Bool
    /// How far behind the broadcast, once it is worth saying.
    let behind: String?
    let recording: String?
    let message: String?
    @ViewBuilder let actions: Actions

    var body: some View {
        EncoreChannelOverlay(title: title, pills: channel.map(EncoreLiveFormat.pills) ?? [], message: message,
                             next: airing.next.map { ($0.start, $0.title) }) {
            HStack(spacing: 14) {
                Circle().fill(paused ? Color.white.opacity(0.4) : StatusPalette.color(.danger)).frame(width: 14, height: 14)
                Text(paused ? "Paused" : (behind ?? "Live")).fontWeight(.semibold)
                if let channel {
                    Text("\(channel.guideNumber) · \(channel.guideName)").foregroundStyle(.white.opacity(0.7)).lineLimit(1)
                }
                if let recording {
                    Label(recording, systemImage: "record.circle.fill").lineLimit(1)
                }
            }
        } bar: {
            if let programme = airing.now {
                HStack(spacing: 24) {
                    Text(liveTvTime(programme.start)).fixedSize()
                    LiveTvProgressLine(value: airing.progress ?? 0, height: 8, track: .white.opacity(0.28))
                    Text(liveTvTime(programme.end)).fixedSize()
                }
                .font(.system(size: 25, weight: .semibold))
            }
        } actions: { actions }
    }
}
#endif

#if os(tvOS)
/// The height a page is offered runs on past the bottom of the screen; a list
/// that believed it would leave its last row down there.
struct EncoreTVOnScreen<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View {
        GeometryReader { geometry in
            content.frame(width: geometry.size.width,
                          height: max(0, min(geometry.size.height, UIScreen.main.bounds.height - geometry.frame(in: .global).minY)),
                          alignment: .topLeading)
        }
    }
}
#endif
