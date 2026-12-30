import SwiftUI

// The item window's labelled media facts and Picture row, and the player's
// pending-enhancement stage timeline (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md).
//
// Everything here is a readout. Opening the item or the timeline never starts
// work; only the Prepare button posts, and Play never waits on it. Sections are
// flat with hairline dividers, not boxed cards.

enum EnhancementPalette {
    static let teal = Color(red: 0x22 / 255, green: 0xB8 / 255, blue: 0xC4 / 255)
    static let amber = Color(red: 0xE0 / 255, green: 0xA2 / 255, blue: 0x2E / 255)
    static let green = Color(red: 0x3F / 255, green: 0xB9 / 255, blue: 0x6B / 255)
    static let gold = Color(red: 0xC9 / 255, green: 0x9A / 255, blue: 0x2B / 255)
    /// Gold as text. Marquee's warning colour is the same hue and reads on its light page.
    static var goldText: Color { Palette.isMarquee ? StatusPalette.color(.warn) : gold }
}

enum FactMetrics {
    #if os(tvOS)
    static let valueSize: CGFloat = 26
    static let labelSize: CGFloat = 19
    static let cellSpacing: CGFloat = 36
    static let lineSpacing: CGFloat = 12
    static let headingWidth: CGFloat = 190
    /// The heading column when the label is raised to 23 pt on Marquee.
    static let marqueeHeadingWidth: CGFloat = 250
    static let rowPadding: CGFloat = 10
    #else
    static let valueSize: CGFloat = 15
    static let labelSize: CGFloat = 11
    static let cellSpacing: CGFloat = 20
    static let lineSpacing: CGFloat = 8
    static let headingWidth: CGFloat = 0
    static let rowPadding: CGFloat = 9
    #endif
}

/// A row of cells that wraps onto further lines instead of truncating, so a
/// phone shows the same facts a television does.
struct WrappingCells: Layout {
    var horizontalSpacing: CGFloat = FactMetrics.cellSpacing
    var verticalSpacing: CGFloat = FactMetrics.lineSpacing

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        arrange(maxWidth: proposal.width ?? .infinity, subviews: subviews).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let laidOut = arrange(maxWidth: bounds.width, subviews: subviews)
        for (index, frame) in laidOut.frames.enumerated() {
            subviews[index].place(
                at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY),
                proposal: ProposedViewSize(width: frame.width, height: frame.height)
            )
        }
    }

    private func arrange(maxWidth: CGFloat, subviews: Subviews) -> (frames: [CGRect], size: CGSize) {
        var frames: [CGRect] = []
        var x: CGFloat = 0
        var y: CGFloat = 0
        var rowHeight: CGFloat = 0
        var widest: CGFloat = 0
        for subview in subviews {
            var size = subview.sizeThatFits(ProposedViewSize(width: maxWidth, height: nil))
            if maxWidth.isFinite { size.width = min(size.width, maxWidth) }
            if x > 0, x + size.width > maxWidth {
                x = 0
                y += rowHeight + verticalSpacing
                rowHeight = 0
            }
            frames.append(CGRect(origin: CGPoint(x: x, y: y), size: size))
            x += size.width + horizontalSpacing
            rowHeight = max(rowHeight, size.height)
            widest = max(widest, frames.last?.maxX ?? 0)
        }
        return (frames, CGSize(width: widest, height: y + rowHeight))
    }
}

/// One fact: the value over a small secondary label.
struct FactCell: View {
    @Environment(\.marqueeTV) private var marqueeTV
    let fact: TrackFacts.Fact

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(fact.value)
                .font(.system(size: FactMetrics.valueSize, weight: .semibold, design: .rounded))
                .foregroundStyle(fact.emphasis == .dolbyVision ? EnhancementPalette.goldText : Palette.onBg)
                .lineLimit(fact.emphasis == .wide ? 3 : 2)
                .fixedSize(horizontal: false, vertical: true)
            Text(fact.label)
                .font(.system(size: MarqueeTVType.size(FactMetrics.labelSize, marquee: marqueeTV), weight: .medium, design: .rounded))
                .foregroundStyle(Palette.muted)
                .lineLimit(1)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(fact.label), \(fact.value)")
    }
}

/// A hairline between rows; the owner's rule is flat sections, not cards.
struct HairlineDivider: View {
    var body: some View {
        Rectangle().fill(Palette.outline.opacity(0.6)).frame(height: 0.5)
            .accessibilityHidden(true)
    }
}

/// A labelled row of cells: Video, Dolby Vision or File. The heading sits above
/// the cells on a phone and to their left on a television.
struct FactRowView: View {
    @Environment(\.marqueeTV) private var marqueeTV
    let row: TrackFacts.FactRow

    var body: some View {
        #if os(tvOS)
        HStack(alignment: .firstTextBaseline, spacing: 20) {
            RowHeading(text: row.label).frame(width: marqueeTV ? FactMetrics.marqueeHeadingWidth : FactMetrics.headingWidth, alignment: .leading)
            WrappingCells { ForEach(row.facts) { FactCell(fact: $0) } }
        }
        #else
        VStack(alignment: .leading, spacing: 6) {
            RowHeading(text: row.label)
            WrappingCells { ForEach(row.facts) { FactCell(fact: $0) } }
        }
        #endif
    }
}

struct RowHeading: View {
    @Environment(\.marqueeTV) private var marqueeTV
    @Environment(\.encoreLayout) private var encoreLayout
    let text: String

    var body: some View {
        Text(text.uppercased())
            .font(.system(size: MarqueeTVType.size(FactMetrics.labelSize, marquee: marqueeTV), weight: .bold, design: .rounded))
            .tracking(1.2)
            // Encore keeps amber for progress and the selected tab.
            .foregroundStyle(marqueeTV && encoreLayout ? Palette.muted : Palette.accent.opacity(0.9))
            .accessibilityAddTraits(.isHeader)
    }
}

/// The given rows separated by hairlines. Nothing is drawn for no rows.
struct FactRowsView: View {
    let rows: [TrackFacts.FactRow]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                if index > 0 { HairlineDivider() }
                FactRowView(row: row).padding(.vertical, FactMetrics.rowPadding)
            }
        }
    }
}

// MARK: - Picture row

/// The small status dot before the `next` line.
struct PictureDotView: View {
    let dot: PictureOutlook.Dot

    var body: some View {
        let size: CGFloat = {
            #if os(tvOS)
            return 14
            #else
            return 8
            #endif
        }()
        Group {
            switch dot {
            case .enhanced: Circle().fill(EnhancementPalette.teal)
            case .canPrepare: Circle().strokeBorder(EnhancementPalette.amber, lineWidth: 1.6)
            case .preparing: Circle().fill(EnhancementPalette.amber)
            case .off: Circle().strokeBorder(Palette.muted, lineWidth: 1.6)
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// What a step of a stage list shows: done green, current teal, todo grey.
struct StageMarker: View {
    enum Phase { case done, current, todo }
    let state: Phase

    var body: some View {
        let size: CGFloat = {
            #if os(tvOS)
            return 16
            #else
            return 10
            #endif
        }()
        Group {
            switch state {
            case .done: Circle().fill(EnhancementPalette.green)
            case .current: Circle().fill(EnhancementPalette.teal)
            case .todo: Circle().strokeBorder(Palette.muted, lineWidth: 1.4)
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// One timeline step, for both the Picture row's stages and the player's.
struct StageLine: View {
    @Environment(\.marqueeTV) private var marqueeTV
    let marker: StageMarker.Phase
    let label: String
    let detail: String?
    var onDarkChrome = false
    /// Set when the step waits on a job; shows "View job".
    var viewJob: (() -> Void)? = nil

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            StageMarker(state: marker)
                .padding(.top, 5)
            VStack(alignment: .leading, spacing: 1) {
                Text(label)
                    .font(.system(size: FactMetrics.valueSize, weight: marker == .current ? .bold : .semibold,
                                  design: .rounded))
                    .foregroundStyle(onDarkChrome ? Color.white : Palette.onBg)
                if let detail, !detail.isEmpty {
                    Text(detail)
                        .font(.system(size: MarqueeTVType.size(FactMetrics.labelSize + 1, marquee: marqueeTV), weight: .medium, design: .rounded))
                        .foregroundStyle(onDarkChrome ? Color.white.opacity(0.7) : Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
            if let viewJob {
                Button(action: viewJob) {
                    Text("View job")
                        .font(.system(size: MarqueeTVType.size(FactMetrics.labelSize + 2, marquee: marqueeTV), weight: .semibold, design: .rounded))
                        .foregroundStyle(Palette.accent)
                }
                .buttonStyle(.plain)
            }
        }
    }
}

/// The Picture row for the current device. Tapping (or selecting, with the
/// Siri Remote) the status expands the stage list; Prepare, when offered,
/// sits under the status line and is the only thing here that starts work.
struct PictureRowView: View {
    @Environment(\.marqueeTV) private var marqueeTV
    let outlook: PictureOutlook
    /// True while a Prepare request is in flight.
    let busy: Bool
    let prepare: () -> Void
    var openJob: (String) -> Void = { _ in }
    @State private var expanded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            RowHeading(text: "Picture")
            if outlook.stages.isEmpty {
                statusLine
            } else {
                Button {
                    withAnimation(.easeInOut(duration: 0.18)) { expanded.toggle() }
                } label: {
                    HStack(alignment: .top, spacing: 10) {
                        statusLine
                        Spacer(minLength: 0)
                        Image(systemName: expanded ? "chevron.up" : "chevron.down")
                            .font(.system(size: MarqueeTVType.size(FactMetrics.labelSize + 1, marquee: marqueeTV), weight: .semibold))
                            .foregroundStyle(Palette.muted)
                            .padding(.top, 4)
                            .accessibilityHidden(true)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint(expanded ? "Hides the steps" : "Shows the steps")
            }
            if outlook.canPrepare {
                Button(action: prepare) {
                    Text(busy ? "Preparing…" : "Prepare ›")
                        .font(.system(size: FactMetrics.valueSize, weight: .semibold, design: .rounded))
                        .foregroundStyle(busy ? Palette.muted : Palette.accent)
                }
                .buttonStyle(.plain)
                .disabled(busy)
                .accessibilityLabel("Prepare enhancements")
                .accessibilityHint("Runs the title scan this enhancement needs")
            }
            if expanded {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(outlook.stages) { stage in
                        StageLine(marker: Self.marker(stage.state), label: stage.label, detail: stage.detail,
                                  viewJob: stage.jobId.map { id in { openJob(id) } })
                    }
                }
                .padding(.top, 2)
                .transition(.opacity)
            }
        }
    }

    private var statusLine: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(outlook.now)
                .font(.system(size: FactMetrics.valueSize, weight: .semibold, design: .rounded))
                .foregroundStyle(Palette.onBg)
                .fixedSize(horizontal: false, vertical: true)
            if let next = outlook.next, !next.isEmpty {
                HStack(alignment: .firstTextBaseline, spacing: 7) {
                    if let dot = outlook.dot { PictureDotView(dot: dot) }
                    Text(next)
                        .font(.system(size: FactMetrics.valueSize - 1, weight: .medium, design: .rounded))
                        .foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .accessibilityElement(children: .combine)
    }

    static func marker(_ state: String) -> StageMarker.Phase {
        switch state {
        case "done": return .done
        case "current": return .current
        default: return .todo
        }
    }
}

// MARK: - Player stage timeline

/// The four-step timeline behind the player's pending-enhancement chip.
struct EnhancementTimelineView: View {
    @Environment(\.marqueeTV) private var marqueeTV
    let status: EnhancementStatus
    var onDarkChrome = false
    var openJob: ((String) -> Void)? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(status.timeline()) { step in
                StageLine(marker: Self.marker(step.state), label: step.label, detail: step.detail,
                          onDarkChrome: onDarkChrome,
                          viewJob: step.jobId.flatMap { id in openJob.map { open in { open(id) } } })
            }
            if let reason = status.reason {
                Text(reason)
                    .font(.system(size: MarqueeTVType.size(FactMetrics.labelSize + 1, marquee: marqueeTV), weight: .regular, design: .rounded))
                    .foregroundStyle(onDarkChrome ? Color.white.opacity(0.7) : Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 2)
            }
        }
    }

    static func marker(_ state: EnhancementStatus.Step.State) -> StageMarker.Phase {
        switch state {
        case .done: return .done
        case .current: return .current
        case .todo: return .todo
        }
    }
}
