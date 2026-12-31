import SwiftUI

#if os(tvOS)
/// The transport row's first control.
struct SubtitleReplayButton: View {
    let replay: () -> Void
    let focus: FocusState<PlayerControl?>.Binding

    var body: some View {
        Button(action: replay) {
            Image(systemName: "questionmark.bubble")
                .font(.system(size: TVPlayerControlButtonStyle.iconSize, weight: .semibold))
        }
        .accessibilityLabel(SubtitleReplayRules.buttonLabel)
        .accessibilityIdentifier("player-replay")
        .modifier(PlayerControlStyle())
        .focusEffectDisabled()
        .focused(focus, equals: .replay)
    }
}

/// Says that a held Select does more than the skip back just made. A hint, not
/// a control: it takes no focus, so no direction can land on it.
struct SubtitleReplayHint: View {
    let since: Date
    let expired: () -> Void

    var body: some View {
        SubtitleReplayCapsule(text: "Missed it? Hold Select to replay with subtitles")
            .accessibilityIdentifier("player-replay-hint")
            .task(id: since) {
                let left = Double(SubtitleReplayRules.chipMs) / 1_000 - Date().timeIntervalSince(since)
                try? await Task.sleep(for: .seconds(max(0, left)))
                if !Task.isCancelled { expired() }
            }
    }
}

/// The replay's pill, and the one place the player tells it that the position
/// moved: the same value, at the same moment, as the timeline draws.
struct SubtitleReplayOverlay: View {
    @ObservedObject var controller: PlayerController
    /// Something else has the screen.
    let concealed: Bool
    /// Room for a title drawn top-leading.
    let topInset: CGFloat

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.clear
            if let label = controller.subtitleReplay.pillLabel, !concealed {
                SubtitleReplayCapsule(text: label)
                    .accessibilityIdentifier("player-replay-pill")
                    .padding(.top, max(0, topInset) + 16)
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.2), value: controller.subtitleReplay.pillLabel)
        .allowsHitTesting(false)
        .onChange(of: controller.currentMs) { _, _ in controller.observeSubtitleReplayPosition() }
    }
}

/// The stretch being replayed, on the player's bar.
struct SubtitleReplaySpan: View {
    let range: ClosedRange<Int>
    let durationMs: Int
    let width: CGFloat

    var body: some View {
        let start = fraction(range.lowerBound), end = fraction(range.upperBound)
        Rectangle()
            .fill(Color.yellow.opacity(0.85))
            .frame(width: max(4, width * (end - start)))
            .offset(x: width * start)
            .accessibilityHidden(true)
    }

    private func fraction(_ ms: Int) -> Double {
        durationMs > 0 ? min(max(Double(ms) / Double(durationMs), 0), 1) : 0
    }
}

private struct SubtitleReplayCapsule: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.system(size: MarqueeTVMetrics.secondary, weight: .semibold))
            .foregroundStyle(.white)
            .lineLimit(1)
            .padding(.horizontal, 18).padding(.vertical, 10)
            .background(Palette.playerChrome.opacity(0.84), in: Capsule())
            .allowsHitTesting(false)
    }
}
#endif
