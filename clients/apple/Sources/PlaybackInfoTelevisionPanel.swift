import SwiftUI

/// Splits a page's groups into screens for a television (design §3: pages
/// never scroll; a page shows whole groups; a group that outgrows a screen is
/// split at a row boundary and each part keeps the group's name).
enum PlaybackInfoPager {
    /// Estimated heights at the tvOS sizes (29 pt body, 23 pt secondary).
    static let groupTitle: CGFloat = 44
    static let row: CGFloat = 58
    static let rowLine: CGFloat = 30
    static let comparisonHeader: CGFloat = 44
    static let groupGap: CGFloat = 24
    /// Characters of 23 pt secondary text that fit across the panel's note
    /// column, rounded down so a wrapped note is never undercounted.
    static let lineCharacters = 44
    /// The same for the 29 pt body text of a page's opening sentence.
    static let bodyLine: CGFloat = 36
    static let bodyCharacters = 32

    /// Screen lines a block of secondary text takes: each of its own lines
    /// ("\n"-joined notes such as Dolby Vision metadata), wrapped.
    static func lineCount(_ text: String) -> Int { lineCount(text, across: lineCharacters) }

    static func lineCount(_ text: String, across characters: Int) -> Int {
        text.split(separator: "\n", omittingEmptySubsequences: false)
            .reduce(0) { $0 + max(1, ($1.count + characters - 1) / characters) }
    }

    static func rowHeight(_ item: PlaybackInfoRow) -> CGFloat {
        let extra = item.lines.reduce(0) { $0 + lineCount($1) } + (item.note.map(lineCount) ?? 0)
        return row + CGFloat(extra) * rowLine
    }

    /// Where focus goes when a page's groups change under it (§4): the same
    /// group if it is still there, else the group now at its position, else
    /// the last one.
    static func refocus(_ focused: String?, previous: [String], current: [String]) -> String? {
        guard !current.isEmpty else { return nil }
        if let focused, current.contains(focused) { return focused }
        let position = focused.flatMap { previous.firstIndex(of: $0) } ?? 0
        return current[min(position, current.count - 1)]
    }

    /// The new focus target when the visible groups change, or nil to leave
    /// it: a target already on the new screen was chosen on purpose (paging
    /// with Up and Down, or a new page's first group) and is never replaced.
    static func retarget(_ target: String?, previous: [String], current: [String]) -> String? {
        if let target, current.contains(target) { return nil }
        return refocus(target, previous: previous, current: current)
    }

    /// The Overview row focus moves to when the topic rows change under it
    /// (§4), or nil to leave it: the same rule as a topic page's groups. The
    /// Stats strip row is not a topic and never moves, and with no row
    /// focused there is nothing to move.
    static func rowFocus(_ focused: String?, previous: [String], current: [String]) -> String? {
        guard let focused, focused != "strip" else { return nil }
        return retarget(focused, previous: previous, current: current)
    }

    /// The Overview row Left returns to from the first topic page (§3:
    /// returning from a topic puts focus back on that topic's row): the row
    /// of the page being left, which is the row the viewer opened when it is
    /// on that page (Subtitles rather than Audio), else the page's first row.
    static func returnRow(leaving page: PlaybackInfoPage, opened: String?, topics: [PlaybackInfoTopic]) -> String? {
        let rows = topics.filter { $0.page == page }.map(\.id)
        if let opened, rows.contains(opened) { return opened }
        return rows.first ?? opened
    }

    /// A new page's focus: the group the topic named, else its first group.
    static func firstFocus(_ groups: [PlaybackInfoGroup], preferring title: String?) -> String? {
        groups.first { $0.title == title }?.id ?? groups.first?.id
    }

    /// Up or Down on a topic page: the next group on this screen, else the
    /// first group of the next screen (Down) or the last of the previous one
    /// (Up). Nil at either end.
    static func vertical(down: Bool, screen: Int, screens: [[String]], focused: String?) -> (screen: Int, target: String?)? {
        guard !screens.isEmpty else { return nil }
        let index = max(0, min(screen, screens.count - 1))
        let visible = screens[index]
        let position = visible.firstIndex { $0 == focused } ?? 0
        if down {
            if position + 1 < visible.count { return (index, visible[position + 1]) }
            if index + 1 < screens.count { return (index + 1, screens[index + 1].first) }
        } else {
            if position > 0 { return (index, visible[position - 1]) }
            if index > 0 { return (index - 1, screens[index - 1].last) }
        }
        return nil
    }

    static func leadHeight(_ group: PlaybackInfoGroup) -> CGFloat {
        guard let lead = group.leadSpace ?? group.lead else { return 0 }
        return CGFloat(lineCount(lead.text, across: bodyCharacters)
            + (lead.suggestion.map { lineCount($0, across: bodyCharacters) } ?? 0)) * bodyLine + 24
    }

    static func height(_ group: PlaybackInfoGroup) -> CGFloat {
        var total: CGFloat = (group.title == nil ? 0 : groupTitle) + leadHeight(group)
        if let comparison = group.comparison {
            total += comparisonHeader + CGFloat(comparison.rows.count) * row
            if comparison.provenance.line != nil { total += rowLine + 8 }
        }
        for item in group.rows { total += rowHeight(item) }
        if let warning = group.warning { total += CGFloat(lineCount(warning)) * rowLine + 8 }
        return total + 16
    }

    static func screens(_ groups: [PlaybackInfoGroup], height available: CGFloat) -> [[PlaybackInfoGroup]] {
        guard available > 0 else { return [groups] }
        var pieces = [PlaybackInfoGroup]()
        for group in groups {
            guard height(group) > available, group.rows.count > 1, group.comparison == nil else {
                pieces.append(group); continue
            }
            // Split at a row boundary.
            var parts = [[PlaybackInfoRow]](), current = [PlaybackInfoRow](), used = groupTitle + leadHeight(group)
            for item in group.rows {
                let h = rowHeight(item)
                if used + h > available, !current.isEmpty { parts.append(current); current = []; used = groupTitle }
                current.append(item); used += h
            }
            if !current.isEmpty { parts.append(current) }
            let base = group.title ?? ""
            for (index, part) in parts.enumerated() {
                pieces.append(PlaybackInfoGroup(id: "\(group.id).part\(index)",
                                                title: "\(base), part \(index + 1) of \(parts.count)",
                                                lead: index == 0 ? group.lead : nil,
                                                leadSpace: index == 0 ? group.leadSpace : nil,
                                                rows: part, warning: index == parts.count - 1 ? group.warning : nil))
            }
        }
        var screens = [[PlaybackInfoGroup]](), current = [PlaybackInfoGroup](), used: CGFloat = 0
        for piece in pieces {
            let h = height(piece) + (current.isEmpty ? 0 : groupGap)
            if used + h > available, !current.isEmpty { screens.append(current); current = []; used = 0 }
            current.append(piece); used += height(piece) + (current.count > 1 ? groupGap : 0)
        }
        if !current.isEmpty { screens.append(current) }
        return screens.isEmpty ? [[]] : screens
    }

    /// "2 of 5 · page 1 of 2".
    static func position(page: PlaybackInfoPage, pages: [PlaybackInfoPage], screen: Int, screens: Int) -> String {
        let index = (pages.firstIndex(of: page) ?? 0) + 1
        let base = "\(index) of \(pages.count)"
        return screens > 1 ? "\(base) · page \(screen + 1) of \(screens)" : base
    }

    /// Left and Right step through the pages (Overview included).
    static func step(_ page: PlaybackInfoPage, by delta: Int, pages: [PlaybackInfoPage]) -> PlaybackInfoPage {
        guard let index = pages.firstIndex(of: page) else { return .overview }
        return pages[max(0, min(pages.count - 1, index + delta))]
    }
}

#if os(tvOS)
/// Apple TV (design §3): Select opens a topic; inside a topic Left and Right
/// step through the pages, Up and Down move between groups and page long
/// content. Each group is one focus stop. Back closes from any depth through
/// the player's input contract (`info × back → close_info`).
struct PlaybackInfoTelevisionPanel: View {
    let document: PlaybackInfoDocument
    @Binding var navigation: PlaybackInfoNavigation
    let stripPinned: Bool
    let onTogglePin: (() -> Void)?

    @FocusState private var focusedTopic: String?
    @FocusState private var focusedGroup: String?
    @State private var screen = 0
    /// The one group allowed to take focus, so the focus engine never moves
    /// on its own and every move goes through `move(_:)`.
    @State private var focusTarget: String?

    var body: some View {
        GeometryReader { geometry in
            VStack(alignment: .leading, spacing: 0) {
                if navigation.page == .overview {
                    overview
                } else {
                    topic(available: geometry.size.height - 64 - 64)
                }
                Spacer(minLength: 0)
                footer
            }
            // Content stops 28 pt short of the trailing safe edge: the room a
            // focused row grows into (design §3.1).
            .padding(.trailing, 28)
        }
    }

    // MARK: Overview

    private var overview: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Playback info").font(PlaybackInfoStyle.secondaryStrong).foregroundStyle(PlaybackInfoStyle.text2)
                .padding(.bottom, PlaybackInfoStyle.space24)
            PlaybackInfoStateLine(state: document.state, title: document.title)
                .padding(.bottom, PlaybackInfoStyle.space8)
            PlaybackInfoMethodBlock(document: document)
                .padding(.bottom, PlaybackInfoStyle.space24)
            ForEach(document.topics) { topic in
                Button { open(topic) } label: {
                    HStack(spacing: PlaybackInfoStyle.space8) {
                        PlaybackInfoTopicText(topic: topic)
                        Image(systemName: "chevron.right").font(PlaybackInfoStyle.secondary)
                    }
                }
                .buttonStyle(PlaybackInfoTVRowStyle())
                .focused($focusedTopic, equals: topic.id)
                .accessibilityLabel(topic.spokenPhrase)
                .accessibilityIdentifier("playback-info-topic:\(topic.id)")
            }
            if let onTogglePin {
                Button(action: onTogglePin) {
                    HStack {
                        Text("Stats strip").font(PlaybackInfoStyle.body)
                        Spacer()
                        Text(stripPinned ? "On" : "Off").font(PlaybackInfoStyle.body)
                    }
                }
                .buttonStyle(PlaybackInfoTVRowStyle())
                .focused($focusedTopic, equals: "strip")
                .accessibilityLabel("Stats strip, \(stripPinned ? "on" : "off")")
                .accessibilityAddTraits(stripPinned ? .isSelected : [])
            }
        }
        .onAppear {
            // Focus opens on the first Overview row, or on the row of the
            // topic the viewer is returning from.
            let target = navigation.returnTopic.flatMap { id in document.topics.contains { $0.id == id } ? id : nil }
                ?? document.topics.first?.id
            Task { @MainActor in await Task.yield(); focusedTopic = target }
        }
        .onChange(of: document.topics.map(\.id)) { previous, ids in
            // A focused row that disappears hands focus to the nearest one.
            guard let target = PlaybackInfoPager.rowFocus(focusedTopic, previous: previous, current: ids) else { return }
            focusedTopic = target
        }
    }

    private func open(_ topic: PlaybackInfoTopic) {
        navigation = PlaybackInfoNavigation(page: topic.page, returnTopic: topic.id, group: topic.group)
        screen = 0
    }

    // MARK: Topic pages

    private func topic(available: CGFloat) -> some View {
        let screens = PlaybackInfoPager.screens(document.groups(navigation.page), height: max(200, available - 40))
        let index = min(screen, screens.count - 1)
        let visible = screens[max(0, index)]
        return VStack(alignment: .leading, spacing: PlaybackInfoStyle.space24) {
            HStack(alignment: .firstTextBaseline) {
                Text(navigation.page.label).font(PlaybackInfoStyle.title)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                Text(PlaybackInfoPager.position(page: navigation.page, pages: document.pages,
                                                screen: index, screens: screens.count))
                    .font(PlaybackInfoStyle.secondary).foregroundStyle(PlaybackInfoStyle.text2)
                    .accessibilityIdentifier("playback-info-position")
            }
            ForEach(visible) { group in
                PlaybackInfoGroupView(group: group, compactLabels: true)
                    .padding(PlaybackInfoStyle.space12)
                    .modifier(PlaybackInfoTVGroupFocus(focused: focusedGroup == group.id))
                    .focusable(focusTarget == group.id || focusTarget == nil)
                    .focused($focusedGroup, equals: group.id)
                    .accessibilityLabel([group.lead?.spokenPhrase, group.title ?? navigation.page.label].compactMap { $0 }.joined(separator: " "))
                    .accessibilityIdentifier("playback-info-group:\(group.id)")
            }
        }
        #if DEBUG
        // A plain focusable view reports no focus to XCUITest; the native
        // navigation journey reads the group the focus engine gave focus to.
        .background(alignment: .topLeading) {
            Text(focusedGroup ?? "none").font(.caption2).opacity(0.01).frame(width: 2, height: 2)
                .accessibilityIdentifier("playback-info-focus-debug")
        }
        #endif
        .playbackInfoDirections { direction in move(direction, screens: screens) }
        .onAppear { focusFirst(of: visible, preferring: navigation.group) }
        // A group that disappears or is split again must not take focus with it.
        .onChange(of: visible.map(\.id)) { previous, current in
            guard let target = PlaybackInfoPager.retarget(focusTarget, previous: previous, current: current) else { return }
            setFocus(target)
        }
        .onChange(of: navigation.page) { _, _ in
            screen = 0
            let first = PlaybackInfoPager.screens(document.groups(navigation.page), height: max(200, available - 40)).first ?? []
            focusFirst(of: first, preferring: navigation.group)
        }
    }

    private func focusFirst(of groups: [PlaybackInfoGroup], preferring title: String?) {
        let target = PlaybackInfoPager.firstFocus(groups, preferring: title)
        focusTarget = target
        Task { @MainActor in await Task.yield(); focusedGroup = target }
    }

    private func move(_ direction: PlayerContractInput, screens: [[PlaybackInfoGroup]]) {
        switch direction {
        case .left, .right:
            let next = PlaybackInfoPager.step(navigation.page, by: direction == .left ? -1 : 1, pages: document.pages)
            guard next != navigation.page else { return }
            let returnTopic = next == .overview
                ? PlaybackInfoPager.returnRow(leaving: navigation.page, opened: navigation.returnTopic, topics: document.topics)
                : navigation.returnTopic
            navigation = PlaybackInfoNavigation(page: next, returnTopic: returnTopic)
            screen = 0
        case .down, .up:
            guard let next = PlaybackInfoPager.vertical(down: direction == .down, screen: screen,
                                                        screens: screens.map { $0.map(\.id) },
                                                        focused: focusedGroup ?? focusTarget) else { return }
            // Target first, so the id-list change the new screen causes finds
            // it already on screen and leaves it.
            setFocus(next.target)
            screen = next.screen
        default:
            break
        }
    }

    private func setFocus(_ id: String?) {
        focusTarget = id
        Task { @MainActor in await Task.yield(); focusedGroup = id }
    }

    private var footer: some View {
        HStack(spacing: PlaybackInfoStyle.space32) {
            if navigation.page == .overview {
                hint("▲▼", "Move"); hint("Select", "Open")
            } else {
                hint("◀▶", "Topic"); hint("▲▼", "Section")
            }
            hint("Back", "Close")
        }
        .font(PlaybackInfoStyle.secondary)
        .accessibilityHidden(true)
    }

    private func hint(_ key: String, _ action: String) -> some View {
        HStack(spacing: PlaybackInfoStyle.space8) {
            Text(key).fontWeight(.semibold)
            Text(action).foregroundStyle(PlaybackInfoStyle.text2)
        }
    }
}

/// A focused topic row: white fill (87%), 1.05 scale and a drop shadow
/// (Marquee §5, design §3.1). The row's own colours invert with it.
struct PlaybackInfoTVRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { Row(configuration: configuration) }

    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isFocused) private var focused

        var body: some View {
            VStack(spacing: 0) {
                configuration.label
                    .padding(.horizontal, PlaybackInfoStyle.space12)
                    .padding(.vertical, PlaybackInfoStyle.space16)
                    .frame(maxWidth: .infinity, minHeight: PlaybackInfoStyle.target, alignment: .leading)
                    .foregroundStyle(focused ? Color.black : PlaybackInfoStyle.text)
                    .environment(\.colorScheme, focused ? .light : .dark)
                    .background(focused ? Color.white.opacity(0.87) : .clear,
                                in: RoundedRectangle(cornerRadius: PlaybackInfoStyle.radius))
                    .shadow(color: .black.opacity(focused ? 0.5 : 0), radius: 18, y: 8)
                    .scaleEffect(focused ? 1.05 : (configuration.isPressed ? 0.98 : 1))
                    .animation(.easeOut(duration: 0.15), value: focused)
                Rectangle().fill(PlaybackInfoStyle.border).frame(height: 1).opacity(focused ? 0 : 1)
            }
        }
    }
}

/// A focused group: a 4 pt ring, a drop shadow and a 1.02 scale; the stated
/// exception to 1.05, which would push a full-width group out of the safe area.
struct PlaybackInfoTVGroupFocus: ViewModifier {
    let focused: Bool

    func body(content: Content) -> some View {
        content
            .overlay(RoundedRectangle(cornerRadius: PlaybackInfoStyle.radius)
                .stroke(Color.white.opacity(focused ? 0.87 : 0), lineWidth: 4))
            .shadow(color: .black.opacity(focused ? 0.5 : 0), radius: 18, y: 8)
            .scaleEffect(focused ? 1.02 : 1)
            .animation(.easeOut(duration: 0.15), value: focused)
            .focusEffectDisabled()
    }
}
#endif
