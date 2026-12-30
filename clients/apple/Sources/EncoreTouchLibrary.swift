#if os(iOS)
import SwiftUI

// The parts of Encore's library page on iPhone and iPad. LibraryView owns the
// titles, the choices and the search.

/// Back and, on a phone, Profile. On iPad the title and count share the line.
struct EncoreLibraryBar: View {
    @Environment(\.isPresented) private var pushed
    let title: String
    let showsTitle: Bool
    let wide: Bool
    let count: String?
    var from: String? = nil
    let back: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            if pushed {
                Button(action: back) { EncoreRoundLabel(symbol: "chevron.left", selected: false) }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Back")
                    .accessibilityIdentifier("encore-back")
            }
            if wide { EncoreLibraryTitle(title: title, count: count, from: from, beside: true) }
            else if showsTitle { Text(title).font(.headline).foregroundStyle(Palette.onBg).lineLimit(1).frame(maxWidth: .infinity) }
            if !showsTitle || wide { Spacer(minLength: 0) }
            PhoneGearMenu()
        }
        .frame(minHeight: 44)
        .pageMargin()
        .padding(.vertical, 6)
    }
}

/// `Movies` and `840 movies`, on one baseline while they fit.
struct EncoreLibraryTitle: View {
    let title: String
    let count: String?
    /// The server a shared library comes from, on the count's line.
    var from: String? = nil
    var beside = false
    var body: some View {
        if let from, !beside {
            // Under the name, so it reads the same with and without a count.
            VStack(alignment: .leading, spacing: 2) {
                name
                HStack(spacing: 10) { number; EncoreFrom(serverName: from, quiet: true) }.lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        } else { fitted }
    }
    private var fitted: some View {
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                name.lineLimit(1)
                if !beside { Spacer(minLength: 0) }
                number.lineLimit(1)
                // Whole, or the stacked form below is used instead.
                if let from { EncoreFrom(serverName: from, quiet: true).fixedSize() }
            }
            VStack(alignment: .leading, spacing: 2) { name; number; if let from { EncoreFrom(serverName: from, quiet: true) } }
        }
        .frame(maxWidth: beside ? nil : .infinity, alignment: .leading)
    }
    private var name: some View {
        Text(title).font(.largeTitle.bold()).foregroundStyle(Palette.onBg).accessibilityAddTraits(.isHeader)
    }
    @ViewBuilder private var number: some View {
        if let count {
            Text(count).font(.subheadline).monospacedDigit().foregroundStyle(Palette.muted)
                .accessibilityIdentifier("library-loaded-summary")
        }
    }
}

struct EncoreSearchField: View {
    let prompt: String
    @Binding var text: String
    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").foregroundStyle(Palette.muted).accessibilityHidden(true)
            TextField(prompt, text: $text, prompt: Text(prompt).foregroundStyle(Palette.muted))
                .foregroundStyle(Palette.onBg)
                .autocorrectionDisabled()
                .submitLabel(.search)
                .accessibilityLabel("Find a title in this library")
            if !text.isEmpty {
                Button { text = "" } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(Palette.muted).frame(width: 44, height: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear search")
                .padding(.trailing, -12)
            }
        }
        .padding(.horizontal, 14)
        .frame(minHeight: 44)
        .background(Palette.surfaceHi, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

/// A chip that says what it holds: `Sort: Title`. One that narrows the page is
/// ticked.
struct EncoreValueChip: View {
    let name: String
    let value: String
    var active = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if active { Image(systemName: "checkmark").font(.footnote.weight(.bold)) }
                else if !name.isEmpty { Text(name + ":").foregroundStyle(Palette.muted) }
                Text(value).fontWeight(.semibold)
                Image(systemName: "chevron.down").font(.caption2.weight(.bold)).foregroundStyle(Palette.muted)
            }
            .font(.subheadline)
            .lineLimit(1).fixedSize()
            .foregroundStyle(active ? Palette.tint : Palette.onBg)
            .padding(.horizontal, 14)
            .frame(minHeight: 36)
            .background(active ? Palette.surfaceHi : Palette.surface, in: Capsule())
            .overlay { Capsule().stroke(active ? Palette.muted : Palette.outline, lineWidth: 1) }
            // Drawn 36 pt high, touched at 44.
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(name)
        .accessibilityValue(value)
        .accessibilityAddTraits(.isButton)
    }
}

/// Rows already loads every page. Use exactly its filtered groups, including
/// the server's own sort titles, for both the strip and Jump.
struct EncoreRowIndex: View {
    struct Entry: Identifiable, Equatable {
        let id: String
        let label: String
        let available: Bool
    }

    static func entries(_ groups: [LibraryGroup], sort: LibrarySort) -> [Entry] {
        guard sort == .title else {
            return groups.map { Entry(id: $0.id, label: $0.label, available: true) }
        }
        let present = Set(groups.map(\.id))
        return EncoreLetterScrubber.all.map { Entry(id: $0, label: $0, available: present.contains($0)) }
    }

    let groups: [LibraryGroup]
    let sort: LibrarySort
    let selected: String?
    let jump: (String) -> Void
    @ScaledMetric(relativeTo: .subheadline) private var cell: CGFloat = 32

    var body: some View {
        let entries = Self.entries(groups, sort: sort)
        let active = selected.flatMap { id in groups.contains { $0.id == id } ? id : nil } ?? groups.first?.id
        ViewThatFits(in: .horizontal) {
            if sort == .title {
                HStack(spacing: 0) {
                    ForEach(entries) { entry in
                        key(entry, active: active).frame(minWidth: cell, maxWidth: .infinity)
                    }
                }
            }
            HStack(spacing: 8) {
                ScrollViewReader { letters in
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 4) {
                            ForEach(entries) { entry in
                                key(entry, active: active).frame(minWidth: 44).id(entry.id)
                            }
                        }
                    }
                    .onChange(of: active, initial: true) { _, id in
                        if let id { letters.scrollTo(id, anchor: .center) }
                    }
                }
                Menu {
                    ForEach(entries) { entry in
                        Button { jump(entry.id) } label: {
                            if active == entry.id { Label(entry.label, systemImage: "checkmark") }
                            else { Text(entry.label) }
                        }
                        .disabled(!entry.available)
                    }
                } label: {
                    Label("Jump", systemImage: "chevron.down").font(.subheadline.bold())
                        .foregroundStyle(Palette.onBg).fixedSize().frame(minHeight: 44)
                }
                .accessibilityIdentifier("library:jump")
            }
        }
        .pageMargin()
        .padding(.vertical, 4)
        .overlay(alignment: .bottom) { Palette.outline.frame(height: 1) }
        .accessibilityIdentifier("library-row-index")
    }

    private func key(_ entry: Entry, active: String?) -> some View {
        let on = active == entry.id
        return Button { jump(entry.id) } label: {
            Text(entry.label)
                .font(.subheadline.bold()).fixedSize()
                .foregroundStyle(on ? Palette.onAccent : entry.available ? Palette.onBg : Palette.muted.opacity(0.55))
                .padding(.horizontal, sort == .title ? 0 : 14)
                .frame(minWidth: cell, minHeight: cell)
                .background(on ? Palette.accentFill : Color.clear, in: Capsule())
                .frame(maxWidth: .infinity, minHeight: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!entry.available)
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityLabel("Jump to \(entry.label)")
        .accessibilityIdentifier("library-jump-\(entry.id)")
    }
}

/// The letters down the side of a library sorted by title. Touch or drag one.
struct EncoreLetterScrubber: View {
    static let width: CGFloat = 31
    static let all = ["#"] + "ABCDEFGHIJKLMNOPQRSTUVWXYZ".map(String.init)
    /// The groups the library has, once they are known; then a letter without
    /// a title is quieter.
    let letters: [String]
    let jump: (String) -> Void
    @State private var current: String?
    @State private var touch = Touch()

    /// Which letters one touch goes to: each it moves onto, and the first even
    /// when that is where the last touch ended.
    struct Touch {
        private var letter: String?
        mutating func moves(to next: String) -> Bool {
            defer { letter = next }
            return letter != next
        }
        mutating func end() { letter = nil }
    }

    static func rank(_ label: String) -> Int { all.firstIndex(of: label.uppercased()) ?? 0 }

    /// The letter's own group, else the next one along, else the last.
    static func group(for letter: String, in groups: [LibraryGroup]) -> LibraryGroup? {
        let sorted = groups.sorted { rank($0.label) < rank($1.label) }
        return sorted.first { rank($0.label) >= rank(letter) } ?? sorted.last
    }

    static func letter(at y: CGFloat, height: CGFloat) -> String {
        guard height > 0 else { return all[0] }
        return all[min(all.count - 1, max(0, Int(y / height * CGFloat(all.count))))]
    }

    var body: some View {
        GeometryReader { geometry in
            let height = min(geometry.size.height, CGFloat(Self.all.count) * 18)
            let line = height / CGFloat(Self.all.count)
            VStack(spacing: 0) {
                ForEach(Self.all, id: \.self) { letter in
                    Text(letter)
                        .font(.system(size: min(11, max(6, line * 0.72)), weight: letter == current ? .heavy : .semibold))
                        .foregroundStyle(letter == current ? Palette.onBg : Palette.muted)
                        .opacity(letters.isEmpty || letters.contains(letter) ? 1 : 0.45)
                        .frame(width: Self.width, height: line)
                }
            }
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0).onChanged { drag in
                let letter = Self.letter(at: drag.location.y, height: height)
                guard touch.moves(to: letter) else { return }
                current = letter
                jump(letter)
            }.onEnded { _ in touch.end() })
            .sensoryFeedback(.selection, trigger: current)
        }
        .frame(width: Self.width)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Letters")
        .accessibilityValue(current ?? "")
        .accessibilityAdjustableAction { direction in
            let at = current.map(Self.rank) ?? -1
            let next = direction == .increment ? at + 1 : at - 1
            guard Self.all.indices.contains(next) else { return }
            current = Self.all[next]
            jump(Self.all[next])
        }
        .accessibilityIdentifier("library:letters")
    }
}

/// A page that has nothing to show, why, and the one thing to do about it.
struct EncoreTouchMessage: View {
    let symbol: String
    let title: String
    var detail: String?
    let button: String
    let action: () -> Void
    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: symbol).font(.system(size: 40)).foregroundStyle(Palette.muted).accessibilityHidden(true)
            Text(title).font(.title3.bold()).foregroundStyle(Palette.onBg)
            if let detail { Text(detail).font(.subheadline).foregroundStyle(Palette.muted) }
            Button(button, action: action).buttonStyle(EncoreButtonStyle(fills: false)).padding(.top, 8)
                .remoteControl("message:action", label: button, activate: action)
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: 420)
        .padding(.top, 72).padding(.horizontal, 20)
    }
}

/// A link beside a heading. The accent is kept for what matters more.
struct EncoreQuietLink: ViewModifier {
    @Environment(\.encoreLayout) private var encore
    func body(content: Content) -> some View {
        if encore {
            content.font(.subheadline.weight(.semibold)).foregroundStyle(Palette.muted).tint(Palette.muted)
                .frame(minWidth: 44, minHeight: 44, alignment: .trailing).contentShape(Rectangle())
        } else { content }
    }
}
#else
import SwiftUI

struct EncoreQuietLink: ViewModifier {
    func body(content: Content) -> some View { content }
}
#endif
