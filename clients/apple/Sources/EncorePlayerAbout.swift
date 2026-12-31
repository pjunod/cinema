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
    /// The words' room: a phone on its side has little, everything else more.
    static func height(compact: Bool) -> CGFloat { compact ? 132 : 188 }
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
    @State private var drag: CGFloat?

    private var height: CGFloat { EncoreAboutSheetMetrics.height(compact: verticalSizeClass == .compact) }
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
                .onChanged { value in
                    drag = value.translation.height
                    touched()
                }
                .onEnded { value in
                    let settled = EncorePlayerAbout.settles(open: open, translation: value.translation.height,
                                                            predicted: value.predictedEndTranslation.height)
                    withAnimation(reduceMotion ? nil : .spring(response: 0.3, dampingFraction: 0.86)) {
                        drag = nil
                        open = settled
                    }
                    touched()
                }
        )
        .onTapGesture {
            withAnimation(reduceMotion ? nil : .spring(response: 0.3, dampingFraction: 0.86)) { open.toggle() }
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

    private var words: some View {
        HStack(alignment: .top, spacing: 16) {
            ScrollView(.vertical, showsIndicators: false) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(text.title).font(.system(size: 15, weight: .bold)).lineLimit(2)
                    if let facts = text.facts {
                        Text(facts).font(.system(size: 12, weight: .medium)).foregroundStyle(.white.opacity(0.75)).lineLimit(2)
                    }
                    Text(text.synopsis)
                        .font(.system(size: 14))
                        .lineSpacing(3)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 4)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("player-about-text")
            }
            if let startOver {
                Button("Start over", action: startOver)
                    .buttonStyle(EncoreAboutSheetButtonStyle())
                    .accessibilityIdentifier("player-about-start-over")
            }
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 12)
        .padding(.top, 6).padding(.bottom, 8)
    }
}

/// An action beside the words, 44 pt tall.
struct EncoreAboutSheetButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 14, weight: .semibold))
            .lineLimit(1).fixedSize()
            .foregroundStyle(.white)
            .padding(.horizontal, 16)
            .frame(minHeight: 44)
            .background(Palette.playerChrome.opacity(0.68), in: Capsule())
            .overlay { Capsule().stroke(.white.opacity(0.3), lineWidth: 1) }
            .contentShape(Capsule())
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}
#endif
