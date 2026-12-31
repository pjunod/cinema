import SwiftUI

// Customize Home (docs/features/HOME-LIBRARY-PLACEMENT.md): a sheet on iPhone
// and iPad, a full screen on television. Both edit the layout the server holds.

extension PlurxAPI {
    func homeLayout() async throws -> HomeLayoutDocument { try await getTagsJSON("home/layout") }
    func saveHomeLayout(_ body: HomeLayoutBody) async throws { try await putBridgeNoContent("home/layout", body: body) }
    func resetHomeLayout() async throws { try await deleteBridgeNoContent("home/layout") }
}

@MainActor
final class CustomizeHomeModel: ObservableObject {
    @Published private(set) var document: HomeLayoutDocument?
    @Published var draft = HomeLayoutDraft()
    /// Shared libraries' names, by key, as their Sources answer.
    @Published private(set) var sharedNames: [String: String] = [:]
    @Published private(set) var message: String?
    @Published private(set) var busy = false

    var libraryKeys: Set<String> { document?.libraryKeys ?? [] }
    var rowKeys: [String] { draft.rowKeys(libraryKeys: libraryKeys) }
    func title(_ key: String) -> String { document?.title(key, sharedNames: sharedNames) ?? key }
    func detail(_ key: String) -> String? { document?.detail(key) }

    func additions(_ features: ServerFeatures) -> [String] {
        guard let document else { return [] }
        return draft.additions(destinations: document.destinations, rows: document.rows, features: features)
    }

    func load(_ model: AppModel) async {
        guard document == nil else { return }
        message = nil
        do {
            let loaded = try await model.requireAPI().homeLayout()
            draft = HomeLayoutDraft(entries: loaded.entries, shortcuts: loaded.shortcuts)
            document = loaded
            await readSharedNames(model, loaded.libraries.filter(\.isShared))
        } catch { message = error.localizedDescription }
    }

    private func readSharedNames(_ model: AppModel, _ shares: [HomeLayoutLibrary]) async {
        guard !shares.isEmpty, let client = try? model.sharedLibraryClient(),
              let assigned = try? await client.assignments() else { return }
        await withTaskGroup(of: Void.self) { group in
            for (importId, source) in Dictionary(grouping: assigned, by: \.importId) {
                group.addTask { @MainActor in
                    // A Source that is away keeps its name in the list, and so
                    // does one that waits for a Plex account link: it is not read.
                    let readable = SharedPlexAccountLink.split(source).readable
                    guard !readable.isEmpty, let rows = try? await client.libraries(readable) else { return }
                    for row in rows { self.sharedNames["shared:\(importId):\(row.identity.libraryId)"] = row.name }
                }
            }
        }
    }

    /// True once saved; Home has then been asked to read again.
    func save(_ model: AppModel) async -> Bool {
        await write(model) { try await $0.saveHomeLayout(self.draft.body) }
    }

    func reset(_ model: AppModel) async -> Bool {
        await write(model) { try await $0.resetHomeLayout() }
    }

    private func write(_ model: AppModel, _ change: (PlurxAPI) async throws -> Void) async -> Bool {
        guard !busy else { return false }
        busy = true
        message = nil
        defer { busy = false }
        do { try await change(model.requireAPI()) } catch {
            message = error.localizedDescription
            return false
        }
        Task { await model.reloadHome() }
        return true
    }
}

/// The button on Home that opens the editor.
struct CustomizeHomeButton: View {
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            #if os(tvOS)
            Label("Customize Home", systemImage: "slider.horizontal.3")
            #else
            Image(systemName: "slider.horizontal.3")
                .font(.system(size: 17, weight: .semibold))
                .foregroundStyle(Palette.onBg)
                .frame(width: 44, height: 44)
                .background(Palette.surface, in: Circle())
            #endif
        }
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
        #else
        .buttonStyle(.plain)
        #endif
        .accessibilityLabel("Customize Home")
        .accessibilityIdentifier("customize-home")
    }
}

private enum CustomizeHomeSection: String, CaseIterable {
    case rows = "Rows"
    case libraries = "Libraries"
}

#if os(iOS)
private let customizeHomePlaceHelp = "Row gives a library its own poster row on Home. Shortcut puts a tile for it in the Shortcuts row. Off leaves it in the Libraries tab."
#endif
private let customizeHomeShortcutHelp = "A shortcut can be a library, Live TV, Recordings, Library channels or one of your rows."

extension View {
    func customizeHomePresentation(isPresented: Binding<Bool>, model: AppModel) -> some View {
        #if os(tvOS)
        fullScreenCover(isPresented: isPresented) { CustomizeHomeView().environmentObject(model) }
        #else
        sheet(isPresented: isPresented) {
            CustomizeHomeView()
                .environmentObject(model)
                .preferredColorScheme(model.appearance.preferredColorScheme)
                .fontDesign(model.theme.fontDesign)
                .tint(Palette.tint)
        }
        #endif
    }
}

#if os(iOS)
struct CustomizeHomeView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @StateObject private var editor = CustomizeHomeModel()
    @State private var section = CustomizeHomeSection.rows

    var body: some View {
        NavigationStack {
            List {
                Picker("Section", selection: $section) {
                    ForEach(CustomizeHomeSection.allCases, id: \.self) { Text($0.rawValue).tag($0) }
                }
                .pickerStyle(.segmented)
                .listRowBackground(Color.clear)
                .listRowInsets(EdgeInsets())
                if let message = editor.message {
                    Text(message).foregroundStyle(Palette.accent).listRowBackground(Palette.surface)
                }
                if let document = editor.document {
                    if section == .rows { rows(document) } else { libraries(document) }
                    if document.source == "user" {
                        Button("Reset", role: .destructive) {
                            Task { if await editor.reset(model) { dismiss() } }
                        }
                        .disabled(editor.busy)
                        .listRowBackground(Palette.surface)
                    }
                } else if editor.message == nil {
                    ProgressView().frame(maxWidth: .infinity).listRowBackground(Color.clear)
                }
            }
            .scrollContentBackground(.hidden)
            .background(Palette.bg)
            .navigationTitle("Customize Home")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { Task { if await editor.save(model) { dismiss() } } }
                        .disabled(editor.document == nil || editor.busy)
                }
            }
        }
        .task { await editor.load(model) }
    }

    private func rows(_ document: HomeLayoutDocument) -> some View {
        Section {
            let keys = editor.rowKeys
            ForEach(keys, id: \.self) { key in
                HStack(spacing: 4) {
                    name(key)
                    Spacer()
                    arrows(key, keys: keys) { editor.draft.moveRow(key, by: $0, libraryKeys: editor.libraryKeys) }
                    Toggle("Show \(editor.title(key))", isOn: Binding(
                        get: { editor.draft.isShown(key) },
                        set: { editor.draft.setShown($0, for: key) }))
                        .labelsHidden()
                }
            }
            .listRowBackground(Palette.surface)
        } header: {
            Text("\(document.status) Hidden rows stay here so you can bring them back.").textCase(nil)
        }
    }

    @ViewBuilder private func libraries(_ document: HomeLayoutDocument) -> some View {
        if !document.libraries.isEmpty {
            Section {
                HStack(spacing: 8) {
                    ForEach(HomePlace.allCases) { place in
                        Button(place.label) { editor.draft.setPlace(place, forAll: document.libraries.map(\.key)) }
                            .frame(maxWidth: .infinity)
                    }
                }
                .buttonStyle(.bordered)
                .listRowBackground(Palette.surface)
            } header: {
                VStack(alignment: .leading, spacing: 12) {
                    Text(customizeHomePlaceHelp)
                    Text("Set all libraries to")
                }
                .textCase(nil)
            }
        }
        ForEach(document.libraryGroups, id: \.libraries.first?.key) { group in
            Section(group.title) {
                ForEach(group.libraries) { library in
                    VStack(alignment: .leading, spacing: 8) {
                        Text(editor.title(library.key)).foregroundStyle(Palette.onBg)
                        Picker(editor.title(library.key), selection: Binding(
                            get: { editor.draft.place(library.key) },
                            set: { editor.draft.setPlace($0, for: library.key) })) {
                            ForEach(HomePlace.allCases) { Text($0.label).tag($0) }
                        }
                        .pickerStyle(.segmented)
                    }
                    .accessibilityIdentifier("customize-library-" + library.key)
                    .listRowBackground(Palette.surface)
                }
            }
        }
        Section {
            let keys = editor.draft.shortcuts
            ForEach(keys, id: \.self) { key in
                HStack(spacing: 4) {
                    name(key)
                    Spacer()
                    arrows(key, keys: keys) { editor.draft.moveShortcut(key, by: $0) }
                    Button(role: .destructive) { editor.draft.removeShortcut(key) } label: {
                        Image(systemName: "minus.circle").frame(width: 36, height: 44)
                    }
                    .buttonStyle(.borderless)
                    .accessibilityLabel("Remove \(editor.title(key)) from Shortcuts")
                }
            }
            .listRowBackground(Palette.surface)
            let additions = editor.additions(model.features)
            if !additions.isEmpty {
                Menu {
                    ForEach(additions, id: \.self) { key in
                        Button(editor.title(key)) { editor.draft.addShortcut(key) }
                    }
                } label: {
                    Label("Add a shortcut", systemImage: "plus")
                }
                .listRowBackground(Palette.surface)
            }
        } header: {
            Text("In the Shortcuts row")
        } footer: {
            Text(customizeHomeShortcutHelp)
        }
    }

    private func name(_ key: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(editor.title(key)).foregroundStyle(Palette.onBg)
            if let detail = editor.detail(key) {
                Text(detail).font(.caption).foregroundStyle(Palette.muted)
            }
        }
    }

    private func arrows(_ key: String, keys: [String], move: @escaping (Int) -> Void) -> some View {
        HStack(spacing: 0) {
            ForEach([-1, 1], id: \.self) { step in
                Button { move(step) } label: {
                    Image(systemName: step < 0 ? "chevron.up" : "chevron.down").frame(width: 36, height: 44)
                }
                .disabled(step < 0 ? key == keys.first : key == keys.last)
                .accessibilityLabel("Move \(editor.title(key)) \(step < 0 ? "up" : "down")")
            }
        }
        .buttonStyle(.borderless)
    }
}
#else
/*
 Focus map — tvOS Customize Home
   [ Rows ] [ Libraries ]                         [ Reset ] [ Save ]
   Libraries   library list (left)                what the choice means, and
               Up / Down move between libraries   the Shortcuts row (right):
               Left / Right change the place      each tile, Add a shortcut
               Down from the last reaches Set all libraries to.
               Right from a library at Row moves into the Shortcuts
               row; Left there returns to that library.
   Rows        [ name ] [ Shown ]                 Select on a name picks the row
               Up / Down move between rows        up; Up / Down then move it, and
                                                  Select or Menu puts it down.
 A focused control with `onMoveCommand` keeps the presses it is given, so the
 lists name the next control themselves.
 • Menu leaves without saving.
 */
struct CustomizeHomeView: View {
    private enum Focus: Hashable {
        case tab(CustomizeHomeSection)
        case reset, save, add
        case setAll(HomePlace)
        case library(String)
        case row(String)
        case shown(String)
        case shortcut(String)
    }

    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @StateObject private var editor = CustomizeHomeModel()
    @State private var section = CustomizeHomeSection.libraries
    @State private var held: String?
    @State private var adding = false
    @State private var editingShortcut: String?
    /// The library the remote last left, for Left from the Shortcuts panel.
    @State private var lastLibrary: String?
    @FocusState private var focus: Focus?

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            header
            if let message = editor.message {
                Text(message).font(.system(size: 24)).foregroundStyle(Palette.accent)
            }
            if let document = editor.document {
                if section == .libraries { libraries(document) } else { rows(document) }
            } else if editor.message == nil {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            Spacer(minLength: 0)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Palette.bg.ignoresSafeArea())
        .task { await editor.load(model) }
        .onExitCommand { if held == nil { dismiss() } else { held = nil } }
        .confirmationDialog("Add a shortcut", isPresented: $adding) {
            ForEach(editor.additions(model.features), id: \.self) { key in
                Button(editor.title(key)) { editor.draft.addShortcut(key) }
            }
        }
        .confirmationDialog(editingShortcut.map { editor.title($0) } ?? "", isPresented: Binding(
            get: { editingShortcut != nil }, set: { if !$0 { editingShortcut = nil } }
        ), presenting: editingShortcut) { key in
            if key != editor.draft.shortcuts.first {
                Button("Move earlier") { editor.draft.moveShortcut(key, by: -1) }
            }
            if key != editor.draft.shortcuts.last {
                Button("Move later") { editor.draft.moveShortcut(key, by: 1) }
            }
            Button("Remove", role: .destructive) { editor.draft.removeShortcut(key) }
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Customize Home").font(.system(size: 48, weight: .bold)).foregroundStyle(Palette.onBg)
            HStack(spacing: 20) {
                ForEach(CustomizeHomeSection.allCases, id: \.self) { item in
                    Button { section = item; held = nil } label: {
                        Label(item.rawValue, systemImage: section == item ? "checkmark" : "circle")
                    }
                    .focused($focus, equals: .tab(item))
                    .accessibilityAddTraits(section == item ? .isSelected : [])
                }
                Spacer()
                if editor.document?.source == "user" {
                    Button("Reset") { Task { if await editor.reset(model) { dismiss() } } }
                        .focused($focus, equals: .reset)
                        .disabled(editor.busy)
                }
                Button("Save") { Task { if await editor.save(model) { dismiss() } } }
                    .focused($focus, equals: .save)
                    .disabled(editor.document == nil || editor.busy)
            }
            .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
            .focusSection()
        }
    }

    // MARK: Libraries

    private func libraries(_ document: HomeLayoutDocument) -> some View {
        HStack(alignment: .top, spacing: 60) {
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    let keys = document.libraries.map(\.key)
                    ForEach(document.libraryGroups, id: \.libraries.first?.key) { group in
                        Text(group.title).font(.system(size: 24, weight: .semibold)).foregroundStyle(Palette.muted)
                            .padding(.top, 12)
                        ForEach(group.libraries) { library in
                            libraryRow(library.key, keys: keys)
                        }
                    }
                    if !keys.isEmpty {
                        HStack(spacing: 20) {
                            Text("Set all libraries to").font(.system(size: 24)).foregroundStyle(Palette.muted)
                            ForEach(HomePlace.allCases) { place in
                                Button(place.label) { editor.draft.setPlace(place, forAll: keys) }
                                    .focused($focus, equals: .setAll(place))
                            }
                        }
                        .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true))
                        .padding(.top, 20)
                    }
                }
                .padding(20)
            }
            .focusSection()
            shortcutPanel(document)
                .frame(width: 640)
                .focusSection()
        }
    }

    private func libraryRow(_ key: String, keys: [String]) -> some View {
        let place = editor.draft.place(key)
        return Button { editor.draft.setPlace(place == .row ? .off : place.stepped(by: 1), for: key) } label: {
            HStack(spacing: 24) {
                Text(editor.title(key)).lineLimit(1)
                Spacer()
                ForEach(HomePlace.allCases) { item in
                    Text(item.label)
                        .fontWeight(item == place ? .bold : .regular)
                        .opacity(item == place ? 1 : 0.4)
                        .underline(item == place)
                }
            }
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true, focusScale: 1.02))
        .focused($focus, equals: .library(key))
        .onMoveCommand { direction in
            let at = keys.firstIndex(of: key) ?? 0
            lastLibrary = key
            switch direction {
            case .up: focus = at > 0 ? .library(keys[at - 1]) : .tab(.libraries)
            case .down: focus = at + 1 < keys.count ? .library(keys[at + 1]) : .setAll(.off)
            case .right where place == .row:
                focus = panelKeys.first ?? .library(key)
            case .left, .right:
                editor.draft.setPlace(place.stepped(by: direction == .left ? -1 : 1), for: key)
                focus = .library(key)
            @unknown default: break
            }
        }
        .accessibilityLabel("\(editor.title(key)), \(place.label)")
        .accessibilityIdentifier("customize-library-" + key)
    }

    /// The Shortcuts panel's focusable items, top to bottom.
    private var panelKeys: [Focus] {
        editor.draft.shortcuts.map(Focus.shortcut) + (editor.additions(model.features).isEmpty ? [] : [.add])
    }

    private func movePanelFocus(from item: Focus, _ direction: MoveCommandDirection) {
        let items = panelKeys
        let at = items.firstIndex(of: item) ?? 0
        switch direction {
        case .up: focus = at > 0 ? items[at - 1] : .tab(.libraries)
        case .down: focus = at + 1 < items.count ? items[at + 1] : item
        case .left:
            let keys = editor.document?.libraries.map(\.key) ?? []
            focus = (lastLibrary ?? keys.first).map(Focus.library) ?? .tab(.libraries)
        default: focus = item
        }
    }

    private func shortcutPanel(_ document: HomeLayoutDocument) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if case .library(let key) = focus {
                    Text(editor.title(key)).font(.system(size: 32, weight: .semibold)).foregroundStyle(Palette.onBg)
                }
                Text("Left and Right choose where it goes. Row is its own poster row on Home. Shortcut is a tile in the Shortcuts row. Off leaves it in Libraries.")
                    .font(.system(size: 24)).foregroundStyle(Palette.muted)
                Text("In the Shortcuts row").font(.system(size: 28, weight: .semibold)).foregroundStyle(Palette.onBg)
                    .padding(.top, 16)
                ForEach(editor.draft.shortcuts, id: \.self) { key in
                    Button { editingShortcut = key } label: {
                        Text(editor.title(key)).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .focused($focus, equals: .shortcut(key))
                    .onMoveCommand { movePanelFocus(from: .shortcut(key), $0) }
                }
                if !editor.additions(model.features).isEmpty {
                    Button { adding = true } label: {
                        Label("Add a shortcut", systemImage: "plus").frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .focused($focus, equals: .add)
                    .onMoveCommand { movePanelFocus(from: .add, $0) }
                }
                Text(customizeHomeShortcutHelp).font(.system(size: 22)).foregroundStyle(Palette.muted)
            }
            .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true, focusScale: 1.02))
            .padding(20)
        }
    }

    // MARK: Rows

    private func rows(_ document: HomeLayoutDocument) -> some View {
        let keys = editor.rowKeys
        return VStack(alignment: .leading, spacing: 16) {
            Text(held == nil
                 ? "\(document.status) Hidden rows stay here so you can bring them back."
                 : "Up and Down move the row. Select puts it down.")
                .font(.system(size: 24)).foregroundStyle(Palette.muted)
            ScrollView {
                VStack(spacing: 12) {
                    ForEach(keys, id: \.self) { key in row(key, keys: keys) }
                }
                .padding(20)
            }
            .focusSection()
        }
    }

    private func row(_ key: String, keys: [String]) -> some View {
        let shown = editor.draft.isShown(key)
        let at = keys.firstIndex(of: key) ?? 0
        return HStack(spacing: 20) {
            Button { held = held == key ? nil : key } label: {
                HStack(spacing: 16) {
                    Image(systemName: held == key ? "arrow.up.arrow.down" : "line.3.horizontal")
                    Text(editor.title(key)).lineLimit(1)
                    if let detail = editor.detail(key) { Text(detail).opacity(0.6).lineLimit(1) }
                    Spacer()
                }
                .frame(maxWidth: .infinity)
            }
            .focused($focus, equals: .row(key))
            .onMoveCommand { direction in
                if held == key {
                    if direction == .up || direction == .down {
                        editor.draft.moveRow(key, by: direction == .up ? -1 : 1, libraryKeys: editor.libraryKeys)
                    }
                    focus = .row(key)
                    return
                }
                switch direction {
                case .up: focus = at > 0 ? .row(keys[at - 1]) : .tab(.rows)
                case .down: if at + 1 < keys.count { focus = .row(keys[at + 1]) }
                case .right: focus = .shown(key)
                default: break
                }
            }
            .accessibilityHint(held == key ? "Moving" : "Select to move")
            Button {
                // Turning a library's row off takes it out of this list.
                if shown && editor.libraryKeys.contains(key) {
                    focus = at + 1 < keys.count ? .shown(keys[at + 1]) : .tab(.rows)
                }
                editor.draft.setShown(!shown, for: key)
            } label: {
                Text(shown ? "Shown" : "Hidden").frame(width: 160)
            }
            .focused($focus, equals: .shown(key))
            .accessibilityLabel("Show \(editor.title(key))")
            .accessibilityValue(shown ? "On" : "Off")
            .disabled(held != nil)
        }
        .buttonStyle(TVReadableButtonStyle(prominent: false, compact: true, focusScale: 1.02))
    }
}
#endif
