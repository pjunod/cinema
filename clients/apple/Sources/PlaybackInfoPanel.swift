import SwiftUI

// The playback info panel (docs/clients/PLAYBACK-INFO-DESIGN.md §2–§4): one
// view of a `PlaybackInfoDocument`, drawn in whichever container the surface
// uses. Flat sections separated by hairline rules; no boxed cards.

/// The container a surface puts the panel in (design §3).
enum PlaybackInfoSurface: Equatable {
    /// iPad, regular width: a 440 pt inspector docked on the trailing edge,
    /// with the tab row.
    case docked
    /// iPhone portrait and compact iPad: a bottom sheet below the picture.
    case sheet
    /// iPhone short landscape: a 364 pt side sheet.
    case sideSheet
    /// Apple TV: a trailing panel at 40% of the screen.
    case television

    var showsTabs: Bool { self == .docked }
}

/// Type, spacing and colour by role (design §3.1). Three levels and two
/// weights; values use tabular figures; spacing on the 4-pt scale.
enum PlaybackInfoStyle {
    static let space4: CGFloat = 4
    static let space8: CGFloat = 8
    static let space12: CGFloat = 12
    static let space16: CGFloat = 16
    static let space24: CGFloat = 24
    static let space32: CGFloat = 32
    static let radius: CGFloat = 8

    #if os(tvOS)
    static let title = Font.system(size: 38, weight: .semibold)
    static let body = Font.system(size: 29)
    static let bodyStrong = Font.system(size: 29, weight: .semibold)
    static let secondary = Font.system(size: 23)
    static let secondaryStrong = Font.system(size: 23, weight: .semibold)
    static let target: CGFloat = 66
    #else
    static let title = Font.title2.weight(.semibold)
    static let body = Font.body
    static let bodyStrong = Font.body.weight(.semibold)
    static let secondary = Font.footnote
    static let secondaryStrong = Font.footnote.weight(.semibold)
    static let target: CGFloat = 44
    #endif

    // Colour roles, mapped onto the palette the app already has, so the
    // default and Marquee palettes both apply. The panel is drawn dark.
    static var bg: Color { Palette.bg }
    static var border: Color { Palette.outline }
    static var text: Color { Palette.onBg }
    static var text2: Color { Palette.muted }
    static var accent: Color { Palette.accent }

    static func color(_ tone: PlaybackInfoTone) -> Color {
        switch tone {
        case .neutral: return Palette.onBg
        case .ok: return StatusPalette.color(.ok)
        case .info: return StatusPalette.color(.info)
        case .warn: return StatusPalette.color(.warn)
        case .danger: return StatusPalette.color(.danger)
        }
    }
}

/// Where the viewer is inside the panel.
struct PlaybackInfoNavigation: Equatable {
    var page: PlaybackInfoPage = .overview
    /// The Overview row last opened, so returning puts focus back on it.
    var returnTopic: String?
    /// A group to open the page on (the Subtitles row opens Subtitles).
    var group: String?
}

struct PlaybackInfoPanel: View {
    let document: PlaybackInfoDocument
    @Binding var navigation: PlaybackInfoNavigation
    let surface: PlaybackInfoSurface
    var stripPinned = false
    /// Pins the stats strip; nil where the surface has no strip (Live TV).
    var onTogglePin: (() -> Void)? = nil
    let onClose: () -> Void

    var body: some View {
        content
            .foregroundStyle(PlaybackInfoStyle.text)
            .background(PlaybackInfoStyle.bg)
            .environment(\.colorScheme, .dark)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Playback info")
            .onChange(of: document.pages) { _, pages in
                // A page that loses its last reading is left for Overview.
                if !pages.contains(navigation.page) { navigation.page = .overview }
            }
    }

    @ViewBuilder private var content: some View {
        #if os(tvOS)
        PlaybackInfoTelevisionPanel(document: document, navigation: $navigation,
                                    stripPinned: stripPinned, onTogglePin: onTogglePin)
        #else
        PlaybackInfoTouchPanel(document: document, navigation: $navigation, surface: surface,
                               stripPinned: stripPinned, onTogglePin: onTogglePin, onClose: onClose)
        #endif
    }
}

// MARK: - Shared pieces

/// The state line: glyph and word, then the title (design §2.1).
struct PlaybackInfoStateLine: View {
    let state: PlaybackInfoState
    var title: String? = nil

    var body: some View {
        // The word never breaks; at large text sizes the title moves under it.
        ViewThatFits(in: .horizontal) {
            HStack(spacing: PlaybackInfoStyle.space8) {
                word
                titleText(separated: true).fixedSize()
            }
            VStack(alignment: .leading, spacing: PlaybackInfoStyle.space4) {
                word
                titleText(separated: false).fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var word: some View {
        Label(state.word, systemImage: state.symbol)
            .font(PlaybackInfoStyle.secondaryStrong)
            .foregroundStyle(state.tone == .neutral ? PlaybackInfoStyle.text2 : PlaybackInfoStyle.color(state.tone))
            .monospacedDigit()
            .fixedSize()
    }

    @ViewBuilder private func titleText(separated: Bool) -> some View {
        if let title {
            Text(separated ? "· \(title)" : title)
                .font(PlaybackInfoStyle.secondary)
                .foregroundStyle(PlaybackInfoStyle.text2)
        }
    }
}

/// The method drawn as the playback-method badge's word and glyph, at the
/// title level, with its reason sentence (design §2.1, §3.1).
struct PlaybackInfoMethodBlock: View {
    let document: PlaybackInfoDocument

    var body: some View {
        VStack(alignment: .leading, spacing: PlaybackInfoStyle.space8) {
            HStack(spacing: PlaybackInfoStyle.space8) {
                Image(systemName: document.method.symbol)
                    .foregroundStyle(PlaybackInfoStyle.color(document.method.tone))
                Text(document.method.shortLabel)
            }
            .font(PlaybackInfoStyle.title)
            if let sentence = reasonSentence {
                Text(sentence)
                    .font(PlaybackInfoStyle.body)
                    .foregroundStyle(PlaybackInfoStyle.text2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let waiting = document.waiting {
                Text(waiting)
                    .font(PlaybackInfoStyle.secondary)
                    .foregroundStyle(PlaybackInfoStyle.text2)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(PlaybackInfoSpeech.methodPhrase(document))
    }

    private var reasonSentence: String? { document.reasonSentence }
}

/// A plain label and value row. Values are body size with tabular figures.
struct PlaybackInfoValueRow: View {
    let row: PlaybackInfoRow
    var compactLabels = false

    var body: some View {
        VStack(alignment: .trailing, spacing: PlaybackInfoStyle.space4) {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .firstTextBaseline, spacing: PlaybackInfoStyle.space16) {
                    label
                    Spacer(minLength: PlaybackInfoStyle.space8)
                    value.multilineTextAlignment(.trailing)
                }
                VStack(alignment: .leading, spacing: PlaybackInfoStyle.space4) {
                    label
                    value.frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            ForEach(Array(row.lines.enumerated()), id: \.offset) { _, line in
                Text(line).font(PlaybackInfoStyle.secondary).foregroundStyle(PlaybackInfoStyle.text2)
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
            if let note = row.note, !note.isEmpty {
                Text(note).font(PlaybackInfoStyle.secondary).foregroundStyle(PlaybackInfoStyle.text2)
                    .multilineTextAlignment(.trailing)
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
        }
        .padding(.vertical, PlaybackInfoStyle.space8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(row.spokenPhrase)
    }

    private var label: some View {
        Text(row.label)
            .font(compactLabels ? PlaybackInfoStyle.secondary : PlaybackInfoStyle.body)
            .foregroundStyle(PlaybackInfoStyle.text2)
    }

    private var value: some View {
        HStack(spacing: PlaybackInfoStyle.space4) {
            if let symbol = row.symbol {
                Image(systemName: symbol).foregroundStyle(PlaybackInfoStyle.color(row.tone))
            }
            Text(row.value)
                .foregroundStyle(row.tone == .neutral ? PlaybackInfoStyle.text : PlaybackInfoStyle.color(row.tone))
        }
        .font(PlaybackInfoStyle.body)
        .monospacedDigit()
    }
}

/// The Source and Sent comparison (design §2.2): a changed value carries an
/// arrow and the `info` colour, an unchanged one is dimmed. A row stacks when
/// its cells would clip, or at accessibility text sizes.
struct PlaybackInfoComparisonView: View {
    let comparison: PlaybackComparison
    @Environment(\.dynamicTypeSize) private var typeSize

    private var single: Bool { comparison.provenance.singleColumn }
    #if os(tvOS)
    private let labelWidth: CGFloat = 140
    #else
    private let labelWidth: CGFloat = 92
    #endif

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if !typeSize.isAccessibilitySize { header }
            ForEach(comparison.rows) { row in
                hairline
                Group {
                    if typeSize.isAccessibilitySize {
                        stacked(row)
                    } else {
                        ViewThatFits(in: .horizontal) {
                            sideBySide(row)
                            stacked(row)
                        }
                    }
                }
                .padding(.vertical, PlaybackInfoStyle.space8)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(PlaybackInfoSpeech.comparisonPhrase(row, provenance: comparison.provenance))
            }
            if let line = comparison.provenance.line {
                Text(line)
                    .font(PlaybackInfoStyle.secondary)
                    .foregroundStyle(PlaybackInfoStyle.text2)
                    .padding(.top, PlaybackInfoStyle.space8)
            }
        }
    }

    private var hairline: some View { Rectangle().fill(PlaybackInfoStyle.border).frame(height: 1) }

    private var header: some View {
        HStack(spacing: PlaybackInfoStyle.space8) {
            Color.clear.frame(width: labelWidth, height: 1)
            Text(single ? comparison.provenance.columnTitle.uppercased() : "SOURCE")
                .frame(maxWidth: .infinity, alignment: .leading)
            if !single {
                Text(comparison.originalTrack ? "SENT" : comparison.provenance.columnTitle.uppercased())
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .font(PlaybackInfoStyle.secondaryStrong)
        .foregroundStyle(PlaybackInfoStyle.text2)
        .padding(.bottom, PlaybackInfoStyle.space8)
        .accessibilityHidden(true)
    }

    private func sideBySide(_ row: PlaybackComparisonRow) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: PlaybackInfoStyle.space8) {
            Text(row.label)
                .font(labelFont).foregroundStyle(PlaybackInfoStyle.text2)
                .frame(width: labelWidth, alignment: .leading)
            sourceText(row).frame(maxWidth: .infinity, alignment: .leading)
            if !single { sentText(row).frame(maxWidth: .infinity, alignment: .leading) }
        }
    }

    private func stacked(_ row: PlaybackComparisonRow) -> some View {
        VStack(alignment: .leading, spacing: PlaybackInfoStyle.space4) {
            Text(row.label).font(PlaybackInfoStyle.bodyStrong)
            HStack(alignment: .firstTextBaseline, spacing: PlaybackInfoStyle.space8) {
                Text(comparison.provenance == .fileUnchanged ? "File" : "Source").font(PlaybackInfoStyle.secondary).foregroundStyle(PlaybackInfoStyle.text2)
                sourceText(row)
            }
            if !single {
                HStack(alignment: .firstTextBaseline, spacing: PlaybackInfoStyle.space8) {
                    Text(comparison.provenance.columnTitle).font(PlaybackInfoStyle.secondary).foregroundStyle(PlaybackInfoStyle.text2)
                    sentText(row)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var labelFont: Font {
        #if os(tvOS)
        PlaybackInfoStyle.secondary
        #else
        PlaybackInfoStyle.body
        #endif
    }

    private func sourceText(_ row: PlaybackComparisonRow) -> some View {
        Text(row.source ?? "")
            .font(PlaybackInfoStyle.body).monospacedDigit()
            .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder private func sentText(_ row: PlaybackComparisonRow) -> some View {
        if comparison.originalTrack && !row.changed && row.sent != nil {
            Text(row.sent ?? "").font(PlaybackInfoStyle.body).monospacedDigit()
                .foregroundStyle(PlaybackInfoStyle.text2)
        } else if row.changed {
            Text("→ \(row.sent ?? "")")
                .font(PlaybackInfoStyle.body).monospacedDigit()
                .foregroundStyle(PlaybackInfoStyle.color(.info))
                .fixedSize(horizontal: false, vertical: true)
        } else {
            Text(row.sent ?? "")
                .font(PlaybackInfoStyle.body).monospacedDigit()
                .foregroundStyle(PlaybackInfoStyle.text2)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// One group: its heading, a comparison or rows, and any warning line.
struct PlaybackInfoGroupView: View {
    let group: PlaybackInfoGroup
    var compactLabels = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let lead = group.lead {
                VStack(alignment: .leading, spacing: PlaybackInfoStyle.space4) {
                    HStack(alignment: .firstTextBaseline, spacing: PlaybackInfoStyle.space4) {
                        Image(systemName: "exclamationmark.triangle.fill")
                        Text(lead.text)
                    }
                    .font(PlaybackInfoStyle.bodyStrong)
                    .foregroundStyle(PlaybackInfoStyle.color(.warn))
                    if let suggestion = lead.suggestion {
                        Text(suggestion).font(PlaybackInfoStyle.body).foregroundStyle(PlaybackInfoStyle.text)
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, PlaybackInfoStyle.space16)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(lead.spokenPhrase)
            }
            if let title = group.title {
                Text(title.uppercased())
                    .font(PlaybackInfoStyle.secondaryStrong)
                    .foregroundStyle(PlaybackInfoStyle.text2)
                    .padding(.bottom, PlaybackInfoStyle.space8)
                    .accessibilityAddTraits(.isHeader)
                    .accessibilityLabel(title)
            }
            if let comparison = group.comparison {
                PlaybackInfoComparisonView(comparison: comparison)
            }
            ForEach(group.rows) { row in
                Rectangle().fill(PlaybackInfoStyle.border).frame(height: 1)
                PlaybackInfoValueRow(row: row, compactLabels: compactLabels)
            }
            if let warning = group.warning {
                Label(warning, systemImage: "exclamationmark.triangle.fill")
                    .font(PlaybackInfoStyle.secondary)
                    .foregroundStyle(PlaybackInfoStyle.color(.warn))
                    .padding(.top, PlaybackInfoStyle.space8)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
    }
}

/// The topic row's text: title, its reading, and what changed.
struct PlaybackInfoTopicText: View {
    let topic: PlaybackInfoTopic

    /// Only a television keeps the empty line: its rows may not move while the
    /// remote is on them.
    private var reservedFinding: String? {
        #if os(tvOS)
        return topic.findingSpace
        #else
        return nil
        #endif
    }

    var body: some View {
        VStack(alignment: .leading, spacing: PlaybackInfoStyle.space4) {
            Text(topic.title).font(PlaybackInfoStyle.bodyStrong)
            if let line = topic.line {
                HStack(spacing: PlaybackInfoStyle.space4) {
                    if let symbol = topic.symbol {
                        Image(systemName: symbol).foregroundStyle(PlaybackInfoStyle.color(topic.tone))
                    }
                    Text(line)
                        .foregroundStyle(topic.tone == .neutral ? PlaybackInfoStyle.text : PlaybackInfoStyle.color(topic.tone))
                }
                .font(PlaybackInfoStyle.secondary).monospacedDigit()
            }
            if let changed = topic.changed {
                Text(changed)
                    .font(PlaybackInfoStyle.secondary).monospacedDigit()
                    .foregroundStyle(PlaybackInfoStyle.color(.info))
            }
            if let sentence = topic.finding ?? reservedFinding {
                HStack(alignment: .firstTextBaseline, spacing: PlaybackInfoStyle.space4) {
                    Image(systemName: "exclamationmark.triangle.fill")
                    Text(sentence)
                }
                .font(PlaybackInfoStyle.secondary)
                .foregroundStyle(PlaybackInfoStyle.color(.warn))
                .opacity(topic.finding == nil ? 0 : 1)
                .accessibilityHidden(topic.finding == nil)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .multilineTextAlignment(.leading)
    }
}
