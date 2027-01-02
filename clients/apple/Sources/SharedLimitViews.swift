import SwiftUI

struct SharedLimitFields: View {
    @Binding var limits: SharedPlaybackLimits
    let source: Bool
    var defaults: SharedPlaybackLimits? = nil
    private var inherited: String { defaults == nil ? "No limit" : "Use my default" }

    private func flag(_ key: WritableKeyPath<SharedPlaybackLimits, Bool?>) -> Binding<Bool> {
        Binding(get: { limits[keyPath: key] ?? defaults?[keyPath: key] ?? true },
                set: { limits[keyPath: key] = $0 })
    }

    private var rates: [UInt32] {
        Array(Set([2, 4, 8, 12, 20, 25, 40, 60, 80].map { UInt32($0 * 1000) } +
                  [limits.maxBitrateKbps].compactMap { $0 })).sorted()
    }

    var body: some View {
        selectors
        flags
        overflow
    }

    @ViewBuilder private func field<Choice: Hashable, Options: View>(
        _ label: String, selection: Binding<Choice>, @ViewBuilder options: () -> Options
    ) -> some View {
        LabeledContent(label) {
            Picker(label, selection: selection, content: options).labelsHidden().pickerStyle(.menu)
        }
    }

    @ViewBuilder private var selectors: some View {
        field("Maximum resolution", selection: $limits.maxHeight) {
            Text(inherited + (defaults?.maxHeight.map { " (\(SharedPlaybackLimits.height($0)))" } ?? "")).tag(Int?.none)
            ForEach([2160, 1440, 1080, 720, 480], id: \.self) { height in
                Text(SharedPlaybackLimits.height(height)).tag(Optional(height))
            }
        }
        field("Maximum bitrate", selection: $limits.maxBitrateKbps) {
            Text(inherited + (defaults?.maxBitrateKbps.map { " (\(SharedPlaybackLimits.rate($0)))" } ?? "")).tag(UInt32?.none)
            ForEach(rates, id: \.self) { rate in Text(SharedPlaybackLimits.rate(rate)).tag(Optional(rate)) }
        }
        if source {
            field(defaults == nil ? "Streams at once, per share" : "Streams at once", selection: $limits.maxStreams) {
                Text(inherited + (defaults?.maxStreams.map { " (\($0))" } ?? "")).tag(Int?.none)
                ForEach(1...4, id: \.self) { Text(String($0)).tag(Optional($0)) }
            }
        }
    }

    @ViewBuilder private var overflow: some View {
        if source {
            field(defaults == nil ? "When a title is over these limits" : "Over-limit titles", selection: $limits.whenOverLimit) {
                if let defaults {
                    Text(defaults.whenOverLimit == "dont_offer" ? "Use my default (don’t offer)" : "Use my default (convert)").tag(String?.none)
                }
                Text("Convert it on this server").tag(Optional("convert"))
                Text("Don’t offer it").tag(Optional("dont_offer"))
            }
        }
    }

    @ViewBuilder private var flags: some View {
        Toggle(isOn: flag(\.allowHdr)) {
            Text("Allow HDR")
            if source { Text("Off sends SDR, tone-mapped on this server.").font(.caption) }
        }
        Toggle(isOn: flag(\.allowDolbyVision)) {
            Text("Allow Dolby Vision")
            if source { Text("Off sends the HDR10 layer when a file has one.").font(.caption) }
        }
        Toggle(isOn: flag(\.allowDvProcessing)) {
            Text("Allow Dolby Vision processing")
            Text(source ? "FEL and display-targeted upgrades. Uses this server’s GPU for each viewer." : "Only when the sharer also allows it.").font(.caption)
        }
        if defaults != nil {
            Button("Reset switches to my default") {
                limits.allowHdr = nil
                limits.allowDolbyVision = nil
                limits.allowDvProcessing = nil
            }
        }
    }
}

struct SharedLimitSettings: View {
    @State private var draft: SharedLimitDefaults?
    @State private var client: SharedSharingManagementClient?
    @State private var busy = false
    @State private var errorText: String?

    init(client: SharedSharingManagementClient? = nil) {
        _client = State(initialValue: client)
    }

    var body: some View {
        SharedDefaultsForm(draft: $draft, busy: busy, errorText: errorText,
                           save: { Task { await update(save: true) } },
                           reload: { Task { await update(save: false) } })
        .disabled(busy)
        .navigationTitle("Playback limits")
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        #endif
        .task { if draft == nil { await update(save: false) } }
    }

    private func update(save: Bool) async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let api = try client ?? SharedSharingManagementClient()
            client = api
            if save, let draft {
                self.draft = try await api.savePlaybackDefaults(draft)
                errorText = "Limits saved. Applies from the next title or Quality change."
            } else {
                draft = try await api.playbackDefaults()
                errorText = nil
            }
        } catch {
            errorText = save ? "Couldn’t save playback limits. Review your choices and try again." : "Couldn’t load playback limits."
        }
    }
}

struct SharedShareLimits: View {
    let api: SharedSharingManagementClient
    let libraries: [String]
    let action: () -> Void
    let rename: (String) async throws -> Void
    let delete: () -> Void
    let locked: Bool
    var openInitially = false
    var item: SharedSharingImportSummary? = nil
    @State private var remoteNames = [String]()
    @State private var viewerCount: Int?
    @State private var renaming = false
    @State private var newName = ""
    let scope: SharedLimitScope
    let name: String
    @State private var snapshot: SharedLimitSnapshot?
    @State private var defaults = SharedPlaybackLimits()
    @State private var draft = SharedPlaybackLimits()
    @State private var useDefault = true
    @State private var editing = false
    @State private var busy = false
    @State private var stale = false
    @State private var problem: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 12) {
                Text(String(name.prefix(2)).uppercased()).font(.caption.bold()).foregroundStyle(.blue)
                    .frame(width: 44, height: 44).background(Palette.accent.opacity(0.12), in: Circle())
                VStack(alignment: .leading, spacing: 5) {
                    HStack {
                        Text(name).font(.headline)
                        Text(scope.source ? "Sharing" : (remoteNames.isEmpty ? "Shared" : "Reachable")).font(.caption.bold())
                            .foregroundStyle(StatusPalette.color(.ok))
                            .padding(.vertical, 3).padding(.horizontal, 8)
                            .background(StatusPalette.color(.ok).opacity(0.12), in: Capsule())
                    }
                    Text(detail).font(.caption).foregroundStyle(Palette.muted)
                }
            }
            if let snapshot {
                SharedLimitSummary(snapshot: snapshot, source: scope.source, name: name)
            }
            if let problem { Text(problem).foregroundStyle(Palette.muted) }
            if busy { ProgressView() }
            PlayerChromeFlow(spacing: 8, lineSpacing: 6) { actions }
                #if os(iOS)
                .controlSize(.small)
                #endif
                .buttonStyle(.bordered)
                .disabled(locked || busy)
                .tint(.blue)
            if problem != nil {
                Button("Reload limits") { Task { await load() } }.disabled(busy)
            }
            if renaming {
                TextField("Cinema name", text: $newName)
                Button("Save name") { Task { await applyName() } }.disabled(busy)
                Button("Cancel") { renaming = false }.disabled(busy)
            }
        }
        .font(.callout)
        .task(id: scope) {
            await load()
            if openInitially && !Task.isCancelled { await edit() }
        }
        if editing {
            editor
                .tint(.blue)
                .disabled(locked || busy)
        }
    }

    private var detail: String {
        let libraries = scope.source ? self.libraries : remoteNames
        if libraries.isEmpty { return scope.source ? "No libraries" : "Choose who on this server can watch" }
        var fields = [libraries.count == 1 ? "1 library" : "\(libraries.count) libraries"]
        if !libraries.isEmpty { fields.append(libraries.joined(separator: ", ")) }
        if let viewerCount { fields.append(viewerCount == 1 ? "1 viewer" : "\(viewerCount) viewers") }
        return fields.joined(separator: " · ")
    }

    @ViewBuilder private var actions: some View {
        editActions
        nameActions
    }

    @ViewBuilder private var editActions: some View {
        Button(scope.source ? "Libraries" : "Viewers", action: action)
        Button("Limits") { Task { await edit() } }
            .disabled(snapshot == nil || stale || editing)
            .accessibilityIdentifier("share-limits-" + scope.id)
    }

    @ViewBuilder private var nameActions: some View {
        Button("Rename") { newName = name; renaming = true }
        Button("Delete", role: .destructive, action: delete).tint(.red)
    }

    private func applyName() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            try await rename(newName)
            renaming = false
            problem = nil
        } catch {
            problem = (error as? APIError)?.httpStatus == 409
                ? "Someone renamed this share. Refresh the page before renaming it."
                : "Couldn’t rename this share. Check the new name and try again."
        }
    }

    @ViewBuilder private var editor: some View {
        Group {
            Text("Limits for \(name)").font(.headline)
            Picker("Limits", selection: $useDefault) {
                Text("Use my default").tag(true)
                Text("Set for this share").tag(false)
            }
            #if os(iOS)
            .pickerStyle(.segmented)
            #endif
            if !useDefault {
                SharedLimitFields(limits: $draft, source: scope.source, defaults: defaults)
            }
            Text("Applies from the next title or Quality change.").font(.caption)
            Button("Save limits") { Task { await save() } }.disabled(stale || busy)
                .accessibilityIdentifier("sharing:save-limits")
            Button("Cancel") { editing = false }.disabled(busy)
        }
    }

    private func load() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            snapshot = try await api.playbackLimits(scope)
            if let item {
                let groups = try? await api.assignments(item)
                let available = try? await api.sourceLibraries(item)
                try api.requireCurrent()
                remoteNames = available?.libraries.map(\.name) ?? []
                viewerCount = groups.map { Set($0.assignments.flatMap(\.userIds)).count }
            }
            stale = false
            editing = false
            problem = nil
        } catch {
            stale = true
            problem = "Couldn’t load limits."
        }
    }

    private func edit() async {
        guard !busy, !stale, let snapshot else { return }
        busy = true
        defer { busy = false }
        do {
            let values = try await api.playbackDefaults()
            defaults = scope.source ? values.sourceDefault : values.receiverDefault
            draft = snapshot.limits ?? .init()
            useDefault = snapshot.limits == nil
            problem = nil
            editing = true
        } catch { problem = "Couldn’t load defaults. Try again." }
    }

    private func save() async {
        guard !busy, !stale, let snapshot else { return }
        busy = true
        defer { busy = false }
        do {
            self.snapshot = try await api.savePlaybackLimits(
                useDefault ? nil : draft, for: scope, generation: snapshot.generation)
            editing = false
            problem = nil
        } catch {
            stale = (error as? APIError)?.httpStatus == 409
            problem = stale ? "Someone changed this share. Reload its limits before editing again." : "Couldn’t save limits. Try again."
        }
    }
}

struct SharedLimitSummary: View {
    let snapshot: SharedLimitSnapshot
    let source: Bool
    let name: String

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !source {
                if let policy = snapshot.sourceLimits {
                    row("They allow", policy, suffix: nil)
                } else {
                    Text("They allow").font(.caption.bold())
                    Text("Not shown. \(name) is on an older version, so its limits still apply but cannot be listed here.")
                        .foregroundStyle(Palette.muted)
                }
                LabeledContent("Link", value: snapshot.link?.description ?? "Not measured yet. It is measured the first time something plays.")
            }
            if !source, snapshot.limits == nil {
                LabeledContent("Your limits", value: "Your default (\(snapshot.effective.summary))")
            } else {
                row(source ? nil : "Your limits", snapshot.effective,
                    suffix: snapshot.limits == nil ? "Your default" : "Set for this share")
            }
        }
        .font(.caption)
    }

    @ViewBuilder private func row(_ title: String?, _ policy: SharedPlaybackLimits, suffix: String?) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            if let title { Text(title).fontWeight(.semibold) }
            let items = policy.facts()
            let values = items.isEmpty ? ["No limits"] : items
            PlayerChromeFlow(spacing: 5, lineSpacing: 5) {
                ForEach(values, id: \.self) { item in
                    let color: Color = item.hasPrefix("Up to ") ? .blue : item == "HDR" ? .teal : item.hasPrefix("DV") ? .orange : Palette.onBg
                    Text(item).font(.caption.bold()).foregroundStyle(color).padding(.horizontal, 7).padding(.vertical, 4)
                        .background(color.opacity(0.1), in: RoundedRectangle(cornerRadius: 6))
                }
            }
            if let suffix { Text(suffix).foregroundStyle(Palette.muted) }
        }
    }

}

struct SharedDefaultsForm: View {
    @Binding var draft: SharedLimitDefaults?
    let busy: Bool
    let errorText: String?
    let save: () -> Void
    let reload: () -> Void

    @Environment(\.horizontalSizeClass) private var width
    @Environment(\.dynamicTypeSize) private var type

    private var columns: [GridItem] {
        Array(repeating: GridItem(.flexible(), spacing: 18, alignment: .top), count: width == .regular && !type.isAccessibilitySize ? 2 : 1)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text("Optional. Shared titles travel over the internet, so a limit can keep playback smooth. Each share can have its own.")
                    .foregroundStyle(Palette.muted)
                if let values = Binding($draft) {
                    LazyVGrid(columns: columns, alignment: .leading, spacing: 16) {
                        settings("When others watch your libraries", limits: values.sourceDefault, source: true)
                        settings("When this server watches shared libraries", limits: values.receiverDefault, source: false)
                    }
                    Button("Save limits", action: save).buttonStyle(.borderedProminent)
                }
                if busy { ProgressView() }
                if let errorText {
                    Text(errorText)
                    Button("Reload limits", action: reload)
                }
            }
            .padding(20)
            .frame(maxWidth: 1520, alignment: .leading)
        }
        .foregroundStyle(Palette.onBg)
        .background(Palette.bg)
        .tint(.blue)
    }

    private func settings(_ title: String, limits: Binding<SharedPlaybackLimits>, source: Bool) -> some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(title).font(.headline)
            Divider()
            SharedLimitFields(limits: limits, source: source)
            if !source {
                Text("Applies to everyone on this server. Each person can still pick a lower Quality on their own device. The other Cinema’s limits apply as well; the stricter one wins.")
                    .font(.caption).foregroundStyle(Palette.muted)
            }
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Palette.surface, in: RoundedRectangle(cornerRadius: 14))
    }
}
