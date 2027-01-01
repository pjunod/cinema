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
        Picker("Maximum resolution", selection: $limits.maxHeight) {
            Text(inherited + (defaults?.maxHeight.map { " (\(SharedPlaybackLimits.height($0)))" } ?? "")).tag(Int?.none)
            ForEach([2160, 1440, 1080, 720, 480], id: \.self) { height in
                Text(SharedPlaybackLimits.height(height)).tag(Optional(height))
            }
        }
        Picker("Maximum bitrate", selection: $limits.maxBitrateKbps) {
            Text(inherited + (defaults?.maxBitrateKbps.map { " (\(SharedPlaybackLimits.rate($0)))" } ?? "")).tag(UInt32?.none)
            ForEach(rates, id: \.self) { rate in Text(SharedPlaybackLimits.rate(rate)).tag(Optional(rate)) }
        }
        if source {
            Picker(defaults == nil ? "Streams at once, per share" : "Streams at once", selection: $limits.maxStreams) {
                Text(inherited + (defaults?.maxStreams.map { " (\($0))" } ?? "")).tag(Int?.none)
                ForEach(1...4, id: \.self) { Text(String($0)).tag(Optional($0)) }
            }
        }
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
        if source {
            Picker(defaults == nil ? "When a title is over these limits" : "Over-limit titles", selection: $limits.whenOverLimit) {
                if let defaults {
                    Text(defaults.whenOverLimit == "dont_offer" ? "Use my default (don’t offer)" : "Use my default (convert)").tag(String?.none)
                }
                Text("Convert it on this server").tag(Optional("convert"))
                Text("Don’t offer it").tag(Optional("dont_offer"))
            }
        }
    }
}

struct SharedLimitSettings: View {
    @State private var draft: SharedLimitDefaults?
    @State private var client: SharedSharingManagementClient?
    @State private var busy = false
    @State private var errorText: String?

    var body: some View {
        SharedDefaultsForm(draft: $draft, busy: busy, errorText: errorText,
                           save: { Task { await update(save: true) } },
                           reload: { Task { await update(save: false) } })
        .disabled(busy)
        .cinemaForm()
        .navigationTitle("Playback limits")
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
    let scope: SharedLimitScope
    let name: String
    @State private var snapshot: SharedLimitSnapshot?
    @State private var defaults = SharedPlaybackLimits()
    @State private var client: SharedSharingManagementClient?
    @State private var draft = SharedPlaybackLimits()
    @State private var useDefault = true
    @State private var editing = false
    @State private var busy = false
    @State private var stale = false
    @State private var problem: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let snapshot {
                SharedLimitSummary(snapshot: snapshot, source: scope.source, name: name)
            }
            if let problem { Text(problem).foregroundStyle(Palette.muted) }
            if busy { ProgressView() }
        }
        .font(.callout)
        .task(id: scope) { await load() }
        if editing {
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
            Button("Cancel") { editing = false }.disabled(busy)
        } else if snapshot != nil && !stale {
            Button("Limits") { Task { await edit() } }.disabled(busy)
        }
        if problem != nil {
            Button("Reload limits") { Task { await load() } }.disabled(busy)
        }
    }

    private func load() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let api = try client ?? SharedSharingManagementClient()
            client = api
            snapshot = try await api.playbackLimits(scope)
            stale = false
            editing = false
            problem = nil
        } catch {
            stale = true
            problem = "Couldn’t load limits."
        }
    }

    private func edit() async {
        guard !busy, !stale, let snapshot, let client else { return }
        busy = true
        defer { busy = false }
        do {
            let values = try await client.playbackDefaults()
            defaults = scope.source ? values.sourceDefault : values.receiverDefault
            draft = snapshot.limits ?? .init()
            useDefault = snapshot.limits == nil
            problem = nil
            editing = true
        } catch { problem = "Couldn’t load defaults. Try again." }
    }

    private func save() async {
        guard !busy, !stale, let snapshot, let client else { return }
        busy = true
        defer { busy = false }
        do {
            self.snapshot = try await client.savePlaybackLimits(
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
        if !source {
            LabeledContent("They allow", value: snapshot.sourceLimits?.summary ??
                "Not shown. \(name) is on an older version, so its limits still apply but cannot be listed here.")
            LabeledContent("Link", value: snapshot.link?.description ?? "Not measured yet. It is measured the first time something plays.")
        }
        LabeledContent(source ? "Limits" : "Your limits", value: snapshot.effective.summary)
        Text(snapshot.limits == nil ? (source ? "Your default" : "Your default (\(snapshot.effective.summary))") : "Set for this share")
            .foregroundStyle(Palette.muted)
    }
}

struct SharedDefaultsForm: View {
    @Binding var draft: SharedLimitDefaults?
    let busy: Bool
    let errorText: String?
    let save: () -> Void
    let reload: () -> Void

    var body: some View {
        Form {
            Section {
                Text("Optional. Shared titles travel over the internet, so a limit can keep playback smooth. Each share can have its own.")
            }
            if let values = Binding($draft) {
                Section("When others watch your libraries") {
                    SharedLimitFields(limits: values.sourceDefault, source: true)
                }
                Section("When this server watches shared libraries") {
                    SharedLimitFields(limits: values.receiverDefault, source: false)
                    Text("Applies to everyone on this server. Each person can still pick a lower Quality on their own device. The other Cinema’s limits apply as well; the stricter one wins.").font(.caption)
                }
                Button("Save limits", action: save)
            }
            if busy { ProgressView() }
            if let errorText {
                Text(errorText)
                Button("Reload limits", action: reload)
            }
        }
    }
}
