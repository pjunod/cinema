import SwiftUI

struct SharedSharingSettingsView: View {
    @EnvironmentObject private var model: AppModel
    @State private var summaries: [(String, String)] = []
    @State private var errors: [String] = []
    @State private var busy = false
    var body: some View {
        Form {
            SharedSharingEnableSection()
            Section {
                NavigationLink("Playback limits") { SharedLimitSettings() }
                NavigationLink("Libraries you are sharing") { SharedSharingManagementView(page: .exports) }
                NavigationLink("Libraries shared with you") { SharedSharingManagementView(page: .imports) }
            }
            Section {
                // Under Encore they are on the Libraries page.
                if model.layout != .encore { SharedLibrariesEntry(card: false) }
                NavigationLink { SharedSharingManagementView() } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Servers and invitations")
                        Text("Invite a server, use an invitation, choose who can watch").font(.caption).opacity(0.75)
                    }
                }
            }
            Section {
                SettingsDisclosure("Details") {
                    ForEach(Array(summaries.enumerated()), id: \.offset) { _, row in LabeledContent(row.0, value: row.1) }
                    ForEach(errors, id: \.self) { Text($0).foregroundStyle(Palette.muted) }
                    Button { Task { await load() } } label: { Label("Refresh", systemImage: "arrow.clockwise") }.disabled(busy)
                }
            }
        }
        .cinemaForm()
        .navigationTitle("Sharing")
        .task { await load() }
    }
    private func load() async {
        busy = true; defer { busy = false }; summaries = []; errors = []
        do {
            let client = try SharedLibraryClient()
            for kind in ["status", "imports", "exports"] {
                do {
                    let object = try await client.management(kind); try client.requireCurrent()
                    if kind == "status" {
                        for key in ["listener", "serve", "outbound", "topology_qualification"] {
                            summaries.append((key.replacingOccurrences(of: "_", with: " ").capitalized, object[key]?.string ?? "Unknown"))
                        }
                        
                    } else if case .array(let rows) = object[kind] {
                        for value in rows {
                            guard let entry = value.object else { continue }
                            let summary = entry[kind == "imports" ? "import" : "grant"]?.object ?? entry
                            summaries.append((kind == "imports" ? (summary["source_name"]?.string ?? "Another server") : "Shared out",
                                              SharedSharingCopy.state(summary["state"]?.string ?? "").label))
                        }
                        if rows.isEmpty { summaries.append((kind == "imports" ? "Shared with this server" : "Shared out", "None")) }
                    }
                } catch { errors.append("\(kind.capitalized): \(error.localizedDescription)") }
            }
        } catch { errors.append(error.localizedDescription) }
    }
}

struct SharedSharingEnableSection: View {
    @State private var draft = SharedSharingDraft()
    @State private var busy = false
    @State private var saved: Bool?
    @State private var message = "Loading the saved setting…"
    var body: some View {
        Section("Shared libraries") {
            Toggle("Shared libraries", isOn: Binding(get: { draft.enabled }, set: { draft.choose($0) }))
                .accessibilityIdentifier("sharing-enabled-choice")
            Text("Watch libraries other servers share with this one, and share this server's libraries with them.").font(.caption).foregroundStyle(Palette.muted)
            if let saved, saved != draft.enabled { Text(saved ? "Currently on. Save to turn it off." : "Currently off. Save to turn it on.").font(.caption) }
            SettingsDisclosure("Details") {
                                Text(message).font(.caption).accessibilityIdentifier("sharing-settings-status")
                Button("Reload the saved setting") { Task { await load() } }.disabled(busy)
            }
            Button("Save") { Task { await save() } }.disabled(busy)
                .accessibilityIdentifier("sharing-enabled-save")
        }
        .task { await load() }
    }
    private func load() async {
        busy = true; defer { busy = false }
        let revision = draft.revision
        do {
            let client = try SharedLibraryClient(); let value = try await client.settings(); try client.requireCurrent()
            saved = value; draft.received(value, requestedAt: revision); message = "The saved setting is loaded."
        } catch { message = "The saved setting couldn't be read: \(error.localizedDescription). Choose on or off and Save to set it." }
    }
    private func save() async {
        busy = true; defer { busy = false }
        let value = draft.enabled; let revision = draft.revision
        do {
            let client = try SharedLibraryClient(); let result = try await client.save(enabled: value); try client.requireCurrent()
            saved = result; draft.received(result, requestedAt: revision); message = "Saved."
        } catch { message = error.localizedDescription }
    }
}
