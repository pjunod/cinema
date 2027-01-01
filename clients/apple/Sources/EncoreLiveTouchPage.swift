import SwiftUI

#if os(iOS)
// The page and the full screen a playing channel has on iPhone and iPad under
// Encore, the same for a station from the tuner and a channel made from the
// library. Each owner says what is on and what its controls do; the places of
// the picture, the words and the buttons are decided here.

/// One control of a playing channel, drawn in whatever style its place asks for.
struct EncoreTouchControl {
    struct Remote {
        let key: String
        var managesFocus = true
    }

    let label: String
    /// Drawn under a stacked button's symbol where the label is too long for it.
    var short: String? = nil
    let symbol: String
    var id: String? = nil
    var hint: String? = nil
    var remote: Remote? = nil
    var enabled = true
    /// Kept in its place, dimmed, until the channel being joined is up. The
    /// companion remote cannot press it either.
    var waiting = false
    let action: () -> Void

    var stackedLabel: String { short ?? label }

    func button<Style: ButtonStyle>(_ style: Style, stacked: Bool = false) -> some View {
        Button(action: action) { Label(stacked ? stackedLabel : label, systemImage: symbol) }
            .buttonStyle(style)
            .disabled(!enabled || waiting)
            // The page's buttons dim themselves; those over a picture do not.
            .opacity(waiting && !(style is EncoreLiveTouchActionStyle) ? 0.45 : 1)
            .accessibilityLabel(label)
            .accessibilityNamed(id, hint: hint)
            .remoteControl(remote, label: label, enabled: !waiting, activate: action)
    }
}

extension View {
    /// Sets only what there is: an empty identifier or hint is still one.
    @ViewBuilder func accessibilityNamed(_ id: String?, hint: String? = nil) -> some View {
        switch (id, hint) {
        case (let id?, let hint?): accessibilityIdentifier(id).accessibilityHint(hint)
        case (let id?, nil): accessibilityIdentifier(id)
        case (nil, let hint?): accessibilityHint(hint)
        case (nil, nil): self
        }
    }

    /// Registers with the companion remote only what has a key there.
    @ViewBuilder func remoteControl(_ remote: EncoreTouchControl.Remote?, label: String, enabled: Bool = true,
                                    activate: @escaping () -> Void) -> some View {
        if let remote {
            remoteControl(remote.key, label: label, enabled: enabled, managesFocus: remote.managesFocus, activate: activate)
        } else { self }
    }
}

struct EncoreTouchControls {
    let pause: EncoreTouchControl
    let stop: EncoreTouchControl
    let mute: EncoreTouchControl
    let captions: EncoreTouchControl?
    let fullScreen: EncoreTouchControl
    let more: EncoreTouchControl
    /// What this kind of channel adds where there is room: Record, From start.
    var extra: EncoreTouchControl? = nil
}

/// Where the controls stand on the page.
enum EncoreTouchPlace { case beside, under, strip, phone }

struct EncoreTouchActions: View {
    let controls: EncoreTouchControls
    let place: EncoreTouchPlace

    var body: some View {
        switch place {
        case .beside:
            ViewThatFits(in: .horizontal) {
                VStack(spacing: 10) {
                    HStack(spacing: 10) { transport; Spacer(minLength: 0); controls.extra?.button(EncoreLiveTouchActionStyle()) }
                    controls.fullScreen.button(EncoreLiveTouchActionStyle(primary: true, fill: true))
                }
                // Too narrow for five across: the extra one shares the second row.
                twoRows(spacing: 10)
            }
        case .under:
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) {
                    transport
                    controls.extra?.button(EncoreLiveTouchActionStyle())
                    Spacer(minLength: 0)
                    controls.fullScreen.button(EncoreLiveTouchActionStyle(primary: true))
                }
                twoRows(spacing: 8)
            }
        case .strip:
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) {
                    controls.pause.button(EncoreLiveTouchActionStyle())
                    controls.stop.button(EncoreLiveTouchActionStyle())
                    controls.mute.button(EncoreLiveTouchActionStyle(round: true))
                    controls.fullScreen.button(EncoreLiveTouchActionStyle(primary: true))
                }
                HStack(spacing: 8) {
                    controls.pause.button(EncoreLiveTouchActionStyle(round: true))
                    controls.stop.button(EncoreLiveTouchActionStyle())
                    controls.mute.button(EncoreLiveTouchActionStyle(round: true))
                    controls.fullScreen.button(EncoreLiveTouchActionStyle(primary: true, round: true))
                }
            }
        case .phone:
            EncoreTouchStackedRow(controls: [controls.pause, controls.stop, controls.mute, controls.fullScreen, controls.more])
        }
    }

    private func twoRows(spacing: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: spacing) {
            HStack(spacing: 8) { transport }
            HStack(spacing: 8) {
                controls.extra?.button(EncoreLiveTouchActionStyle(fill: true))
                controls.fullScreen.button(EncoreLiveTouchActionStyle(primary: true, fill: true))
            }
        }
    }

    @ViewBuilder private var transport: some View {
        controls.pause.button(EncoreLiveTouchActionStyle())
        controls.stop.button(EncoreLiveTouchActionStyle())
        controls.mute.button(EncoreLiveTouchActionStyle(round: true))
        controls.captions?.button(EncoreLiveTouchActionStyle(round: true))
    }
}

/// Equal buttons, each symbol over its word. A word is whole or not there: where
/// one of them does not fit, they are all symbols.
struct EncoreTouchStackedRow: View {
    let controls: [EncoreTouchControl]
    @Environment(\.legibilityWeight) private var legibilityWeight

    var body: some View {
        GeometryReader { row in
            let words = EncoreLiveTouchMetrics.stackedWordsFit(controls.map(\.stackedLabel), in: row.size.width, bold: legibilityWeight == .bold)
            HStack(spacing: EncoreLiveTouchMetrics.stackedGap) {
                ForEach(controls.indices, id: \.self) { index in
                    controls[index].button(EncoreLiveTouchActionStyle(stacked: true, words: words), stacked: true)
                }
            }
        }
        .frame(height: EncoreLiveTouchMetrics.stackedHeight)
    }
}

/// What is on, in the words each layout has room for.
struct EncoreTouchPlaying {
    /// `On now`, `Starting`.
    let state: String
    let station: String?
    let title: String
    /// Beside the picture, where the station is already named over the title.
    var facts: String? = nil
    /// Under a tall page's picture.
    var line: String? = nil
    /// Beside the strip's small picture.
    var stripLine: String = ""
    /// Nil where no programme is known.
    var progress: Double? = nil
    var left: String? = nil
    var synopsis: String? = nil
    var next: (start: Int, title: String)? = nil
}

struct EncoreTouchEyebrow: View {
    let state: String
    let station: String?
    var body: some View {
        Text([state, station].compactMap { $0 }.joined(separator: " · ").uppercased())
            .font(.system(size: 13, weight: .bold)).kerning(1).foregroundStyle(Palette.tint).lineLimit(1)
    }
}

private struct EncoreTouchProgress: View {
    let value: Double
    let left: String?
    var body: some View {
        HStack(spacing: 12) {
            LiveTvProgressLine(value: value, height: 4).frame(maxWidth: 260)
            if let left { Text(left).font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.onBg).fixedSize() }
        }
    }
}

/// The programme beside its picture.
struct EncoreTouchPlayingDetails<Extra: View>: View {
    let playing: EncoreTouchPlaying
    @ViewBuilder let extra: Extra

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            EncoreTouchEyebrow(state: playing.state, station: playing.station)
            Text(playing.title)
                .font(.system(size: 26, weight: .bold)).foregroundStyle(Palette.onBg).lineLimit(2)
                .accessibilityAddTraits(.isHeader)
            if let facts = playing.facts {
                Text(facts).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            }
            if let progress = playing.progress { EncoreTouchProgress(value: progress, left: playing.left) }
            if let synopsis = playing.synopsis {
                Text(synopsis).font(.system(size: 15)).foregroundStyle(Palette.onBg).padding(.top, 2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let next = playing.next {
                (Text("Next at \(liveTvTime(next.start)) · ").foregroundStyle(Palette.muted) + Text(next.title).fontWeight(.semibold).foregroundStyle(Palette.onBg))
                    .font(.system(size: 15)).lineLimit(1)
            }
            extra
        }
    }
}

/// Another listing, read while the picture plays on.
struct EncoreTouchReading<Actions: View, Extra: View>: View {
    let state: String
    let station: String
    let title: String
    let facts: String
    let back: EncoreTouchControl
    @ViewBuilder let actions: Actions
    @ViewBuilder let extra: Extra

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                EncoreTouchEyebrow(state: state, station: station)
                Spacer(minLength: 8)
                Button(back.label, action: back.action)
                    .font(.system(size: 15, weight: .semibold)).foregroundStyle(Palette.tint).buttonStyle(.plain)
                    .frame(minHeight: 44).contentShape(Rectangle())
                    .accessibilityNamed(back.id)
                    .remoteControl(back.remote, label: back.label, activate: back.action)
            }
            Text(title).font(.system(size: 26, weight: .bold)).foregroundStyle(Palette.onBg).lineLimit(2)
                .accessibilityAddTraits(.isHeader)
            Text(facts).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted).lineLimit(1)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 8) { actions }
                VStack(alignment: .leading, spacing: 8) { actions }
            }
            extra
        }
    }
}

/// An iPad's picture with its programme beside or beneath it, or the strip that
/// is left of both. One picture throughout: changing the layout moves it.
struct EncoreTouchStage<Surface: View, Details: View, Actions: View>: View {
    let page: CGSize
    let strip: Bool
    let playing: EncoreTouchPlaying
    let badge: EncoreLiveTouchBadge?
    /// `live`, `channel`: the start of its accessibility identifiers.
    let name: String
    let openFullScreen: () -> Void
    @ViewBuilder let surface: Surface
    @ViewBuilder let details: Details
    @ViewBuilder let actions: (EncoreTouchPlace) -> Actions

    var body: some View {
        let picture = strip ? EncoreLiveTouchMetrics.strip : EncoreLiveTouchMetrics.picture(in: page)
        let beside = EncoreLiveTouchMetrics.beside(page)
        let layout = strip ? AnyLayout(HStackLayout(spacing: 16))
            : beside ? AnyLayout(HStackLayout(alignment: .top, spacing: EncoreLiveTouchMetrics.gap))
            : AnyLayout(VStackLayout(spacing: 14))
        let outline = RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius, style: .continuous)
        layout {
            surface
                .frame(width: picture.width, height: picture.height)
                .overlay(alignment: .topLeading) { badge.padding(strip ? 6 : 12) }
                .clipShape(RoundedRectangle(cornerRadius: strip ? 0 : EncoreLiveTouchMetrics.radius, style: .continuous))
                .contentShape(Rectangle())
                .onTapGesture(perform: openFullScreen)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier(name + "-page-picture")
            if strip { stripControls.padding(.trailing, 14) }
            else if beside { column.frame(height: picture.height) }
            else { underPicture }
        }
        .background { if strip { outline.fill(Palette.surface) } }
        .overlay { if strip { outline.stroke(Palette.outline, lineWidth: 1).allowsHitTesting(false) } }
        .clipShape(outline)
    }

    private var column: some View {
        VStack(alignment: .leading, spacing: 10) {
            ScrollView { details.frame(maxWidth: .infinity, alignment: .leading) }
                .scrollBounceBehavior(.basedOnSize)
                .accessibilityIdentifier(name + "-programme-preview")
            actions(.beside)
        }
    }

    /// A tall page: what is on and every control in one row under the picture.
    private var underPicture: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .center, spacing: 16) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(playing.title).font(.system(size: 22, weight: .bold)).foregroundStyle(Palette.onBg)
                    if let line = playing.line {
                        Text(line).font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted)
                    }
                }
                .lineLimit(1)
                .accessibilityElement(children: .combine)
                Spacer(minLength: 0)
                if let progress = playing.progress { EncoreTouchProgress(value: progress, left: playing.left).frame(maxWidth: 260) }
            }
            actions(.under)
        }
    }

    /// Beside the strip's small picture: what is on, and the same controls.
    private var stripControls: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 5) {
                Text(playing.title).font(.system(size: 17, weight: .bold)).foregroundStyle(Palette.onBg)
                Text(playing.stripLine).font(.system(size: 14, weight: .medium)).foregroundStyle(Palette.muted)
                if let progress = playing.progress { LiveTvProgressLine(value: progress, height: 4).frame(maxWidth: 260) }
            }
            .lineLimit(1)
            .frame(maxWidth: .infinity, alignment: .leading)
            .layoutPriority(-1)
            actions(.strip)
        }
    }
}

/// A phone's picture over its row of controls, whole or as the strip.
struct EncoreTouchPhonePicture<Surface: View, Actions: View>: View {
    let strip: Bool
    /// Nil where the picture's place says it all itself.
    let caption: (title: String, line: String)?
    let badge: EncoreLiveTouchBadge?
    var captionId: String? = nil
    /// The strip's line may take the rows it needs.
    var wraps = false
    let openFullScreen: () -> Void
    @ViewBuilder let surface: Surface
    @ViewBuilder let actions: Actions

    var body: some View {
        VStack(spacing: 12) {
            // One picture for both sizes, so the player's view is never made again.
            let layout = strip ? AnyLayout(HStackLayout(spacing: 12)) : AnyLayout(ZStackLayout(alignment: .bottomLeading))
            layout {
                surface
                    .aspectRatio(16 / 9, contentMode: .fit)
                    .frame(width: strip ? 160 : nil)
                    .fixedSize(horizontal: false, vertical: true)
                    .clipShape(RoundedRectangle(cornerRadius: strip ? 10 : 0, style: .continuous))
                    .overlay(alignment: .topLeading) { if !strip { badge.padding(16) } }
                    .contentShape(Rectangle())
                    .onTapGesture(perform: openFullScreen)
                if let caption {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(caption.title).font(.system(size: 22, weight: .bold)).lineLimit(1).minimumScaleFactor(0.7)
                        Text(caption.line).font(.system(size: 14, weight: .medium)).lineLimit(strip && wraps ? nil : 1)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityNamed(captionId)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, strip ? 0 : EncoreMetrics.pageMargin).padding(.top, strip ? 0 : 40).padding(.bottom, strip ? 0 : 12)
                    .background { if !strip { LinearGradient(colors: [.clear, .black.opacity(0.8)], startPoint: .top, endPoint: .bottom) } }
                    .foregroundStyle(strip ? Palette.onBg : .white)
                    .allowsHitTesting(false)
                }
            }
            .padding(.horizontal, strip ? EncoreMetrics.pageMargin : 0).padding(.top, strip ? 8 : 0)
            actions.pageMargin()
        }
    }
}

/// In the picture's place once nothing plays. It says so, and offers the
/// channel that was on.
struct EncoreTouchNothingPlaying<Actions: View>: View {
    let line: String
    /// `live`, `channel`: the start of its accessibility identifier.
    let name: String
    @ViewBuilder let actions: Actions
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass

    var body: some View {
        HStack(spacing: 14) {
            if horizontalSizeClass == .regular {
                Image(systemName: "tv").font(.system(size: 20, weight: .semibold)).foregroundStyle(Palette.onBg)
                    .frame(width: 48, height: 48).background(Palette.surfaceHi, in: Circle()).accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text("Nothing is playing").font(.system(size: 17, weight: .bold)).foregroundStyle(Palette.onBg)
                Text(line).font(.system(size: 14, weight: .medium)).foregroundStyle(Palette.muted).fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier(name + "-nothing-playing")
            Spacer(minLength: 0)
            actions
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
        .frame(minHeight: EncoreLiveTouchMetrics.strip.height)
        .background(Palette.surface, in: RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius, style: .continuous))
        .overlay { RoundedRectangle(cornerRadius: EncoreLiveTouchMetrics.radius, style: .continuous).stroke(Palette.outline, lineWidth: 1).allowsHitTesting(false) }
    }
}

/// An iPad's heading: the page's name, its views and its tools.
struct EncoreTouchTabletHeader<Count: View, Switcher: View, Tools: View>: View {
    let title: String
    let width: CGFloat
    @ViewBuilder let count: Count
    @ViewBuilder let switcher: Switcher
    @ViewBuilder let tools: Tools

    var body: some View {
        let wide = width >= 1000
        VStack(spacing: 12) {
            ZStack {
                HStack(spacing: 12) {
                    HStack(alignment: .firstTextBaseline, spacing: 12) {
                        Text(title).font(.system(size: 28, weight: .bold)).foregroundStyle(Palette.onBg)
                            .accessibilityAddTraits(.isHeader)
                        count.font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted)
                    }
                    .lineLimit(1).fixedSize()
                    Spacer(minLength: 0)
                    tools
                }
                if wide { switcher.fixedSize() }
            }
            if !wide { switcher }
        }
    }
}

/// Favorites only, in the heading.
struct EncoreTouchFavouritesButton: View {
    @Binding var on: Bool
    var id: String? = nil
    var body: some View {
        Button { on.toggle() } label: {
            Image(systemName: on ? "star.fill" : "star").font(.system(size: 16, weight: .semibold))
                .foregroundStyle(on ? Palette.tint : Palette.onBg)
                .frame(width: 44, height: 44)
                .background(Palette.surface, in: Circle())
                .overlay { Circle().stroke(Palette.outline, lineWidth: 1) }
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Favorites only")
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityNamed(id)
    }
}

/// The guide or the list across an iPad's page, under its own bar.
struct EncoreTouchPanel<Tools: View, Content: View>: View {
    let title: String
    let size: EncoreLiveGuideSize?
    @ViewBuilder let tools: Tools
    @ViewBuilder let content: Content

    var body: some View {
        let outline = UnevenRoundedRectangle(topLeadingRadius: EncoreLiveTouchMetrics.radius, topTrailingRadius: EncoreLiveTouchMetrics.radius, style: .continuous)
        VStack(spacing: 0) {
            EncoreLiveGuideBar(title: title, size: size) { tools }
                .padding(.leading, 16).padding(.trailing, 6)
                .background(Palette.surface)
            Divider().overlay(Palette.outline)
            content.padding(.leading, 12)
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .clipShape(outline)
        .overlay { outline.stroke(Palette.outline, lineWidth: 1).allowsHitTesting(false) }
    }
}

/// The time steps, and the hours they have reached where there is room.
struct EncoreTouchGuideTools: View {
    let time: EncoreTouchGuideTime
    let start: Int
    let span: Int

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) { time; Text(range).fixedSize() }
            time
        }
        .font(.system(size: 15, weight: .medium)).foregroundStyle(Palette.muted)
    }

    private var range: String {
        let date = Date(timeIntervalSince1970: TimeInterval(start))
        let day = Calendar.current.isDateInToday(date) ? "Today" : Calendar.current.isDateInTomorrow(date) ? "Tomorrow"
            : date.formatted(.dateTime.weekday(.wide))
        return day + " · " + EncoreLiveText.times(start, start + span)
    }
}

// MARK: Full screen

extension EncoreTouchControl {
    /// The way out of full screen, in words.
    static func exitFullScreen(id: String, remote: Remote? = nil, action: @escaping () -> Void) -> Self {
        Self(label: "Exit full screen", symbol: "arrow.down.right.and.arrow.up.left", id: id, remote: remote, action: action)
    }
}

/// The controls over a picture that fills the screen.
struct EncoreTouchFullScreenChrome<Options: View>: View {
    let title: String
    let line: String?
    let pills: [String]
    let time: (position: String, rest: String)?
    let progress: Double?
    let next: (start: Int, title: String)?
    let exit: EncoreTouchControl
    let controls: EncoreTouchControls
    @ViewBuilder let options: Options
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.verticalSizeClass) private var verticalSizeClass

    var body: some View {
        // A phone held upright has no room for every control in one row.
        let upright = horizontalSizeClass == .compact && verticalSizeClass == .regular
        EncoreTouchChrome(
            title: title, line: line, pills: pills, method: nil, onMethod: {}, time: time,
            aside: horizontalSizeClass != .regular ? nil : next.map {
                Text("Next at \(liveTvTime($0.start))  ").foregroundStyle(.white.opacity(0.75)) + Text($0.title).fontWeight(.semibold)
            },
            subtitles: upright ? nil : AnyView(HStack(spacing: 14) { transport })
        ) {
            exit.button(EncoreTouchPillStyle())
        } transport: {
            if upright { HStack(spacing: 14) { transport } }
        } marker: {
            EmptyView()
        } timeline: {
            if let progress { LiveTvProgressLine(value: progress, height: 4, track: .white.opacity(0.3)) }
        } options: {
            HStack(spacing: 18) { options }.buttonStyle(EncoreTouchLabelStyle())
        }
        .background { LinearGradient(colors: [.black.opacity(0.6), .clear, .clear, .black.opacity(0.75)], startPoint: .top, endPoint: .bottom).ignoresSafeArea().allowsHitTesting(false) }
    }

    @ViewBuilder private var transport: some View {
        controls.pause.button(EncoreTouchRoundStyle(size: 64, primary: true)).labelStyle(.iconOnly)
        controls.stop.button(EncoreTouchLabelStyle())
        controls.mute.button(EncoreTouchRoundStyle(size: 44)).labelStyle(.iconOnly)
        controls.captions?.button(EncoreTouchRoundStyle(size: 44)).labelStyle(.iconOnly)
    }
}

/// Over the guide in full screen: the way out and Stop stay where they can be seen.
struct EncoreTouchGuideTopBar: View {
    let exit: EncoreTouchControl
    let stop: EncoreTouchControl

    var body: some View {
        HStack {
            exit.button(EncoreTouchPillStyle())
            Spacer(minLength: 12)
            stop.button(EncoreTouchPillStyle())
        }
        .padding(.horizontal, 16).padding(.vertical, 6)
        .frame(maxHeight: .infinity, alignment: .top)
    }
}

/// The page's guide over the lower half of the picture, which plays on.
struct EncoreTouchGuideOverPicture<Tools: View, Guide: View>: View {
    var remote: EncoreTouchControl.Remote? = nil
    let hide: () -> Void
    @ViewBuilder let tools: Tools
    @ViewBuilder let guide: Guide

    var body: some View {
        GeometryReader { geometry in
            VStack(spacing: 0) {
                EncoreLiveGuideBar(title: "Guide", size: EncoreLiveGuideSize(label: "Hide guide", symbol: "chevron.down", direction: 1, remote: remote, act: hide)) { tools }
                    .padding(.leading, 16).padding(.trailing, 6)
                    .background(Palette.surface)
                guide.padding(.leading, 12)
            }
            .background(Palette.bg.opacity(0.92))
            .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
            .frame(height: max(220, geometry.size.height * 0.5))
            .frame(maxHeight: .infinity, alignment: .bottom)
            .padding(12)
        }
    }
}

/// Pinching in, or a swipe down that is plainly vertical, leaves full screen.
private struct EncoreLeavesFullScreen: ViewModifier {
    let allowed: Bool
    let leave: () -> Void
    /// The swipe under way, and whether it began where it may leave full screen.
    @State private var swipe: (start: CGPoint, allowed: Bool)?

    func body(content: Content) -> some View {
        content.simultaneousGesture(SimultaneousGesture(
            DragGesture(minimumDistance: 40).onChanged { drag in
                // Asked as the swipe begins: one that closes the guide ends with it closed.
                if swipe?.start != drag.startLocation { swipe = (drag.startLocation, allowed) }
            }.onEnded { drag in
                defer { swipe = nil }
                guard swipe?.allowed == true, drag.translation.height > 120, drag.translation.height > 2 * abs(drag.translation.width) else { return }
                leave()
            },
            MagnifyGesture().onEnded { if $0.magnification < 0.8, allowed { leave() } }))
    }
}

extension View {
    func leavesFullScreenByGesture(allowed: Bool, leave: @escaping () -> Void) -> some View {
        modifier(EncoreLeavesFullScreen(allowed: allowed, leave: leave))
    }
}
#endif
