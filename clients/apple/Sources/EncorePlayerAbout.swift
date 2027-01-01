import SwiftUI

// What is playing, asked for from inside Encore's player: a shelf under the
// television's controls, a bar the hand pulls up on touch. It is never drawn
// until the viewer asks, and it leaves playback alone.

/// The words of the About shelf and sheet.
enum EncorePlayerAbout {
    struct Words: Equatable {
        /// The episode's own name, or the film's.
        let title: String
        /// `Harbor Lights · S2 · E4 · Mar 4, 2024 · 52 min`
        let facts: String?
        let synopsis: String
    }

    static let missing = "No description for this title."

    static func text(title: String, subtitle: String?, airDate: String?, year: Int?, durationMs: Int,
                     overview: String?) -> Words {
        let heading = EncorePlayerText.heading(title: title, subtitle: subtitle)
        var facts: [String] = []
        // An episode's heading leads with its show, so the shelf names the show
        // in its facts and keeps the episode's own name as the title.
        if heading.title != title, let line = heading.line {
            facts.append(heading.title)
            facts.append(episodeNumber(line, name: title))
        } else if let line = heading.line {
            facts.append(line)
        }
        if let date = PlayerView.playbackDateLabel(airDate: airDate, year: year) { facts.append(date) }
        if let runtime = runtime(durationMs) { facts.append(runtime) }
        let synopsis = overview?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return Words(title: title, facts: facts.isEmpty ? nil : facts.joined(separator: " · "),
                    synopsis: synopsis.isEmpty ? missing : synopsis)
    }

    /// `S2 · E4 · The Crossing` without the name the title already carries.
    static func episodeNumber(_ line: String, name: String) -> String {
        let suffix = " · " + name
        return line.hasSuffix(suffix) ? String(line.dropLast(suffix.count)) : line
    }

    /// `52 min`, `2 hr 14 min`; nothing for a length nobody knows.
    static func runtime(_ durationMs: Int) -> String? {
        let minutes = (durationMs + 30_000) / 60_000
        guard minutes > 0 else { return nil }
        if minutes < 60 { return "\(minutes) min" }
        return minutes % 60 == 0 ? "\(minutes / 60) hr" : "\(minutes / 60) hr \(minutes % 60) min"
    }

    /// How much of the sheet shows for a drag that began open or closed and
    /// has moved `translation` points down the screen.
    static func revealed(open: Bool, translation: CGFloat, height: CGFloat) -> CGFloat {
        min(max((open ? height : 0) - translation, 0), height)
    }

    /// Where a drag leaves the sheet: with the hand's direction once it has
    /// travelled far enough to mean it, otherwise where it was.
    static func settles(open: Bool, translation: CGFloat, predicted: CGFloat) -> Bool {
        let travel = abs(predicted) > abs(translation) ? predicted : translation
        if travel <= -24 { return true }
        if travel >= 24 { return false }
        return open
    }

    /// Up from the About handle is the focus engine's own move, and it lands
    /// on whichever control is nearest. The shelf is left for the control the
    /// viewer came from, as Back leaves it: this is where focus goes instead,
    /// or nil when the engine's choice stands.
    static func returning(from old: PlayerControl?, to new: PlayerControl?, opener: PlayerControl) -> PlayerControl? {
        guard old?.isAboutControl == true, let new, new.isTransportControl, opener.isTransportControl, new != opener else { return nil }
        return opener
    }
}

#if os(tvOS)
enum EncoreAboutShelfMetrics {
    static let handleHeight: CGFloat = 52
    static let textWidth: CGFloat = 1180
}

/// The handle under the transport: quiet at rest, Encore's white on focus.
/// Focus on it is what opens the shelf, so it is the only way in.
struct EncoreAboutHandleStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> Body { Body(configuration: configuration) }
    struct Body: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var isFocused
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        var body: some View {
            configuration.label
                .font(.system(size: 25, weight: .semibold))
                .lineLimit(1)
                .fixedSize()
                .foregroundStyle(isFocused ? MarqueeTVFocus.ink : Palette.onBg.opacity(0.78))
                .padding(.horizontal, 24)
                .frame(height: EncoreAboutShelfMetrics.handleHeight)
                .background(isFocused ? MarqueeTVFocus.fill : .clear, in: Capsule())
                .contentShape(Capsule())
                .scaleEffect(reduceMotion ? 1 : (configuration.isPressed ? 0.97 : 1))
                .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: isFocused)
                .remoteNativeFocus(isFocused)
        }
    }
}

/// Encore's About shelf (rendering `atv-player-about`). Its handle is the one
/// thing under the transport, so Down from any control reaches it, and focus
/// on it is what opens the shelf. Up, Select or Back returns to the control
/// the viewer came from, which closes it.
struct EncoreAboutShelf: View {
    let text: EncorePlayerAbout.Words
    var focus: FocusState<PlayerControl?>.Binding
    /// Select on the handle: back to the control the viewer came from.
    let back: () -> Void
    /// Absent where the title's length is not known.
    let startOver: (() -> Void)?

    private var open: Bool { focus.wrappedValue?.isAboutControl == true }

    /// The words take no focus, so the handle speaks them.
    private var spoken: String {
        [text.title, text.facts, text.synopsis].compactMap { $0 }.joined(separator: ". ")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack(spacing: 8) {
                Button(action: back) {
                    Label("About", systemImage: open ? "chevron.compact.up" : "chevron.compact.down")
                }
                .focused(focus, equals: .about)
                .accessibilityValue(open ? spoken : "")
                .accessibilityIdentifier("player-about")
                .accessibilityHint(open ? "Hides what this title is about" : "Shows what this title is about")
                if open, let startOver {
                    Button("Start over", action: startOver)
                        .focused(focus, equals: .aboutStartOver)
                        .accessibilityIdentifier("player-about-start-over")
                }
            }
            .buttonStyle(PlayerHeldSelectButtonStyle())
            .buttonStyle(EncoreAboutHandleStyle())
            .padding(.leading, -24)
            if open {
                EncoreAboutShelfText(text: text)
                    .transition(.opacity.combined(with: .move(edge: .bottom)))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .focusSection()
        .padding(.top, 6)
    }
}

/// The controls rise to make room for the shelf, over a deeper shade.
struct EncoreAboutShade: ViewModifier {
    let open: Bool
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .background(alignment: .bottom) {
                if open {
                    LinearGradient(colors: [.clear, .black.opacity(0.6), .black.opacity(0.78)], startPoint: .top, endPoint: .bottom)
                        .padding(.horizontal, -200).padding(.top, -120).padding(.bottom, -200)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                        .transition(.opacity)
                }
            }
            .animation(reduceMotion ? nil : .easeOut(duration: 0.22), value: open)
    }
}

/// The shelf's words. They take no focus: the handle above them holds it.
struct EncoreAboutShelfText: View {
    let text: EncorePlayerAbout.Words

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(text.title)
                .font(.system(size: 31, weight: .semibold))
                .lineLimit(1)
                .accessibilityAddTraits(.isHeader)
            if let facts = text.facts {
                Text(facts).font(.system(size: 23)).foregroundStyle(Palette.onBg.opacity(0.72)).lineLimit(1)
            }
            Text(text.synopsis)
                .font(.system(size: 25))
                .lineSpacing(6)
                .lineLimit(5)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 6)
        }
        .foregroundStyle(Palette.onBg)
        .frame(maxWidth: EncoreAboutShelfMetrics.textWidth, alignment: .leading)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("player-about-text")
    }
}
#endif

#if os(iOS)
enum EncoreAboutSheetMetrics {
    static let barHeight: CGFloat = 34
    /// The most room the words take: a phone on its side has little,
    /// everything else more. Shorter words take only what they need.
    static func limit(compact: Bool) -> CGFloat { compact ? 132 : 240 }
    /// The words' room for their own height, within the limit.
    static func height(natural: CGFloat, compact: Bool) -> CGFloat {
        let limit = limit(compact: compact)
        return natural > 0 ? min(natural, limit) : limit
    }
    /// How far the picture rises with the words: as far as they show, while
    /// there is empty screen above it under the heading. A picture that fills
    /// the screen, as on a phone on its side, has none and stays put.
    static func lift(revealed: CGFloat, bounds: CGSize, videoAspect: CGFloat?, top: CGFloat) -> CGFloat {
        guard revealed > 0, bounds.width > 0, bounds.height > 0, let videoAspect, videoAspect > 0 else { return 0 }
        let picture = PlaybackInfoRefit.aspectFit(aspect: videoAspect, in: CGRect(origin: .zero, size: bounds))
        return max(0, min(revealed, picture.minY - top))
    }
    /// The heading's height under the top safe area.
    static let heading: CGFloat = 64
    /// How the words, and the picture with them, come to rest.
    static let settle = Animation.spring(response: 0.3, dampingFraction: 0.86)
    /// Lines of words stay a readable length on a wide screen.
    static let readableWidth: CGFloat = 640
}

/// How much of the words is showing, for the player to lift the picture by,
/// and whether a hand is on the bar: the picture follows a hand at once, and
/// the controls do not hide from under it.
struct EncoreAboutRevealed: PreferenceKey {
    struct Value: Equatable {
        var height: CGFloat = 0
        var dragging = false
    }
    static let defaultValue = Value()
    static func reduce(value: inout Value, nextValue: () -> Value) {
        let next = nextValue()
        value = Value(height: max(value.height, next.height), dragging: value.dragging || next.dragging)
    }
}

private struct EncoreAboutSheetHeight: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// The bar at the foot of the controls and the words it pulls up. The bar
/// sits inside the safe area, above the home indicator, so the drag starts on
/// it and not at the screen's edge.
struct EncoreAboutSheet: View {
    let text: EncorePlayerAbout.Words
    @Binding var open: Bool
    /// Start over, where the title has a known length.
    let startOver: (() -> Void)?
    /// The viewer touched it: keep the controls up.
    let touched: () -> Void
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// The hand's travel on the bar. Gesture state, so a drag the system
    /// takes away (a call, a rotation) lets go as a finished one does.
    @GestureState private var drag: CGFloat?
    @State private var natural: CGFloat = 0

    private var compact: Bool { verticalSizeClass == .compact }
    private var height: CGFloat { EncoreAboutSheetMetrics.height(natural: natural, compact: compact) }
    private var scrolls: Bool { natural > EncoreAboutSheetMetrics.limit(compact: compact) }
    private var shown: CGFloat {
        EncorePlayerAbout.revealed(open: open, translation: drag ?? 0, height: height)
    }

    var body: some View {
        VStack(spacing: 0) {
            bar
            words
                .frame(height: height, alignment: .top)
                .frame(height: shown, alignment: .top)
                .clipped()
                .opacity(shown > 0 ? 1 : 0)
                .accessibilityHidden(!open)
        }
        .preference(key: EncoreAboutRevealed.self, value: .init(height: shown, dragging: drag != nil))
    }

    private var bar: some View {
        VStack(spacing: 3) {
            Capsule().fill(.white.opacity(0.6)).frame(width: 36, height: 5)
            Text("About").font(.system(size: 12, weight: .semibold)).foregroundStyle(.white.opacity(0.85))
        }
        .frame(maxWidth: .infinity)
        .frame(height: EncoreAboutSheetMetrics.barHeight)
        .contentShape(Rectangle())
        .gesture(
            DragGesture(minimumDistance: 4)
                .updating($drag) { value, drag, _ in drag = value.translation.height }
                .onChanged { _ in touched() }
                .onEnded { value in
                    let settled = EncorePlayerAbout.settles(open: open, translation: value.translation.height,
                                                            predicted: value.predictedEndTranslation.height)
                    withAnimation(reduceMotion ? nil : EncoreAboutSheetMetrics.settle) { open = settled }
                    touched()
                }
        )
        .onTapGesture {
            withAnimation(reduceMotion ? nil : EncoreAboutSheetMetrics.settle) { open.toggle() }
            touched()
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("About")
        .accessibilityValue(open ? "Shown" : "Hidden")
        .accessibilityHint(open ? "Hides what this title is about" : "Shows what this title is about")
        .accessibilityAddTraits(.isButton)
        .accessibilityAction { open.toggle(); touched() }
        .accessibilityIdentifier("player-about")
    }

    /// The title and its facts with Start over beside them, then the synopsis
    /// across the whole width. Words longer than their room scroll, and fade
    /// at the foot so a cut line reads as more to come.
    private var words: some View {
        ScrollView(.vertical, showsIndicators: false) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(alignment: .center, spacing: 12) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(text.title).font(.system(size: 16, weight: .bold)).lineLimit(2)
                        if let facts = text.facts {
                            Text(facts).font(.system(size: 12, weight: .medium))
                                .foregroundStyle(.white.opacity(0.72)).lineLimit(2)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    // Not there at all while the words are away, so nothing reaches it.
                    if let startOver, shown > 0 {
                        Button(action: startOver) { Label("Start over", systemImage: "arrow.counterclockwise") }
                            .buttonStyle(EncoreAboutSheetButtonStyle())
                            .accessibilityIdentifier("player-about-start-over")
                    }
                }
                .frame(minHeight: 44)
                Text(text.synopsis)
                    .font(.system(size: 14))
                    .lineSpacing(3)
                    .foregroundStyle(.white.opacity(0.92))
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: EncoreAboutSheetMetrics.readableWidth, alignment: .leading)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, 8).padding(.bottom, scrolls ? 18 : 10)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("player-about-text")
            .background(GeometryReader { Color.clear.preference(key: EncoreAboutSheetHeight.self, value: $0.size.height) })
        }
        .scrollDisabled(!scrolls)
        .onPreferenceChange(EncoreAboutSheetHeight.self) { natural = $0 }
        .mask {
            LinearGradient(stops: [.init(color: .black, location: 0), .init(color: .black, location: scrolls ? 0.82 : 1),
                                   .init(color: scrolls ? .clear : .black, location: 1)],
                           startPoint: .top, endPoint: .bottom)
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 2)
    }
}

/// An action beside the title: a small pill in a 44 pt touch target.
struct EncoreAboutSheetButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 13, weight: .semibold))
            .lineLimit(1).fixedSize()
            .foregroundStyle(.white)
            .padding(.horizontal, 12)
            .frame(height: 34)
            .background(Palette.playerChrome.opacity(0.68), in: Capsule())
            .overlay { Capsule().stroke(.white.opacity(0.3), lineWidth: 1) }
            .frame(minHeight: 44)
            .contentShape(Rectangle())
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}
#endif
