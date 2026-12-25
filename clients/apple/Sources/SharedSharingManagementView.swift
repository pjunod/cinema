import SwiftUI
#if os(iOS)
import PhotosUI
import VisionKit
#endif

struct SharedSharingManagementView: View {
    @StateObject private var secrets = SharedSharingSecretDraft()
    @StateObject private var networkSecrets = SharedSharingSecretDraft()
    @State private var networkLinks: [SharedSharingManagementClient.NetworkShare] = []
    @State private var networkReasons: [String] = []
    @State private var networkWaiting = false
    @State private var libraries: [SharedSharingLocalLibrary] = []
    @State private var imports: [SharedSharingImport] = []
    @State private var unmanagedImports: [SharedSharingUnmanagedImport] = []
    @State private var exports: [SharedSharingExport] = []
    @State private var manifest: SharedSharingEndpointManifest?
    @State private var nextExport: String?
    @State private var exportCursors: Set<String> = []
    @State private var selected: Set<String> = []
    @State private var invitationId: String?
    @State private var busy = false
    @State private var message = ""
    @State private var confirmation: Confirmation?
    @State private var editingExport: SharedSharingExport?
    @State private var editingImport: SharedSharingImport?
    @State private var editingEndpoints: SharedSharingEndpointTarget?
    #if os(iOS)
    private struct QRRead { let id = UUID(); let revision: UInt64 }
    @State private var qrRead: QRRead?
    @State private var showingQRFiles = false
    @State private var showingQRPhotos = false
    @State private var showingQRScanner = false
    @State private var qrPhoto: PhotosPickerItem?
    @State private var qrDocument: SharedSharingQRDocument?
    @State private var showingQRSave = false
    #endif
    @State private var showingInvitationText = false
    private enum Confirmation: Identifiable {
        case cancel(String), revoke(String), disconnect(String)
        var id: String { switch self { case .cancel(let id), .revoke(let id), .disconnect(let id): return id } }
        var label: String { switch self { case .cancel: return "Cancel invitation"; case .revoke: return "Revoke export"; case .disconnect: return "Disconnect Source" } }
    }
    var body: some View {
        Form {
            if secrets.snapshot() == nil { Text("Sharing authorization changed or was refused. Leave and reopen management.") }
            else {
                Section("Private network") {
                    Text("Connect the server's Tailscale account once to create external Cinema invitations. The API key is encrypted on this server and never shared with recipients.").font(.caption)
                    Link("Create a Tailscale user API key", destination: URL(string: "https://login.tailscale.com/admin/settings/keys")!)
                    SecureField("Tailscale API key", text: Binding(get: { networkSecrets.snapshot()?.invitation ?? "" }, set: { networkSecrets.edit(invitation: $0) }))
                    Button("Connect Tailscale account") { Task { await authorizeNetwork() } }.disabled(busy || (networkSecrets.snapshot()?.invitation.isEmpty ?? true))
                }
                Section("Source invitations") {
                    Text("Select this server's movie/show libraries. An invitation grants no access until you explicitly approve the recipient's pairing code.").font(.caption)
                    ForEach(libraries) { library in
                        Toggle(library.name, isOn: Binding(get: { selected.contains(library.sourceId) }, set: { value in
                            if value { selected.insert(library.sourceId) } else { selected.remove(library.sourceId) }; secrets.edit()
                        }))
                    }
                    Button("Create one-day invitation") { Task { await invite() } }.disabled(busy || selected.isEmpty)
                    invitationExchange
                    Text("Invitation material is transient and cleared on leaving or account changes.").font(.caption)
                    if let invitationId { Button("Cancel this invitation", role: .destructive) { confirmation = .cancel(invitationId) }.disabled(busy) }
                    if networkWaiting {
                        ForEach(networkReasons, id: \.self) { Text($0).font(.caption) }
                        Text(networkLinks.isEmpty ? "Cinema authorized the Tailscale connection with the saved API key. Import continues automatically when it can connect." : "Authorize with the Tailscale account used by the importing Cinema server. Import continues automatically when it can connect.").font(.caption)
                        ForEach(networkLinks, id: \.tsFqdn) { share in
                            if let url = URL(string: share.inviteUrl) { Link("Authorize connection to \(share.tsFqdn)", destination: url) }
                        }
                        Button("Cancel connection") { networkWaiting = false; networkLinks = [] }
                    }
                    Button("Import this invitation") { Task { await importSource() } }.disabled(busy || (secrets.snapshot()?.invitation.isEmpty ?? true))
                }
                Section("Imported Sources") {
                    ForEach(imports) { row in
                        VStack(alignment: .leading) {
                            Text(row.import.sourceName).font(.headline)
                            Text("\(row.import.sourceServerId) · \(row.import.catalogueEpoch)").font(.caption)
                            Text("\(row.import.state) · Pairing code: \(row.pairingCode)").font(.caption)
                            Text("Compare this code with the exporting server before approval.").font(.caption)
                            SharedSharingEndpointSummary(endpoints: row.import.endpoints)
                            Button("Edit Source endpoints") { editingEndpoints = .source(row.import) }.disabled(busy || !["claiming", "pending", "active"].contains(row.import.state))
                            Text("Lifecycle \(row.import.lifecycleGeneration) · Assignments \(row.import.assignmentGeneration) · Endpoints \(row.import.endpointGeneration)").font(.caption)
                            Button("Rotate credential") { Task { await rotate(row) } }.disabled(busy || row.import.state != "active")
                            Button("Re-pair using entered invitation") { Task { await rePair(row) } }.disabled(busy || (secrets.snapshot()?.invitation.isEmpty ?? true))
                            Button("Manage B viewer assignments") { editingImport = row }.disabled(busy || row.import.state != "active")
                            Button("Disconnect Source", role: .destructive) { confirmation = .disconnect(row.id) }.disabled(busy)
                        }
                    }
                    // Read-only: the app shows that the import exists, so it is
                    // neither mistaken for lost nor imported twice, but offers
                    // no action it could not check first.
                    ForEach(unmanagedImports) { row in
                        VStack(alignment: .leading) {
                            Text(row.sourceName ?? "Imported Source").font(.headline)
                            if let state = row.state { Text(state).font(.caption) }
                            Text("This app can’t manage this imported Source. Manage it from the web app. Your other Sources are unaffected.").font(.caption)
                        }
                    }
                    if imports.isEmpty && unmanagedImports.isEmpty { Text("No imported Sources.") }
                }
                Section("Exports") {
                    ForEach(exports) { row in
                        Button("\(row.recipientName) · \(row.grant.state)") { editingExport = row }
                        Button("Revoke \(row.recipientName)", role: .destructive) { confirmation = .revoke(row.id) }.disabled(busy)
                    }
                    if let nextExport { Button("Load more recipients") { Task { await loadMore(nextExport) } }.disabled(busy) }
                }
                Section("This server's endpoints") {
                    if let manifest { Text("Revision \(manifest.revision)"); SharedSharingEndpointSummary(endpoints: manifest.endpoints) }
                    else { Text("No configured endpoint manifest.") }
                    Button("Edit this server’s endpoints") { editingEndpoints = .server }.disabled(busy)
                }
                Section { Button("Refresh management") { Task { await load() } }.disabled(busy); Text(message).font(.caption) }
            }
        }
        .navigationTitle("Sharing management")
        .sheet(item: $editingEndpoints) { target in NavigationStack { SharedSharingEndpointEditor(target: target) } }
        .sheet(item: $editingImport) { row in NavigationStack { SharedSharingAssignmentEditor(source: row.import) } }
        .sheet(item: $editingExport) { row in NavigationStack { SharedSharingExportEditor(row: row, libraries: libraries) } }
        #if os(iOS)
        .fileImporter(isPresented: $showingQRFiles, allowedContentTypes: [.image]) { result in
            guard let request = qrRead else { return }
            switch result {
            case .success(let url): readQR(request) { try SharedSharingInvitationQR.read(url) }
            case .failure(let error): finishQRRead(request, error: error)
            }
        }
        .photosPicker(isPresented: $showingQRPhotos, selection: $qrPhoto, matching: .images)
        .onChange(of: qrPhoto) { _, item in
            guard let item, let request = qrRead else { return }
            Task {
                do {
                    guard let data = try await item.loadTransferable(type: Data.self) else {
                        throw SharedSharingManagementError.invalid("The selected photo could not be read.")
                    }
                    readQR(request) { try SharedSharingInvitationQR.decode(data) }
                } catch { finishQRRead(request, error: error) }
                qrPhoto = nil
            }
        }
        .sheet(isPresented: $showingQRScanner) {
            if let request = qrRead {
                QRCodeScannerView { payload in
                    showingQRScanner = false
                    acceptQR(payload, request: request)
                }
                .overlay(alignment: .topTrailing) { Button("Cancel") { showingQRScanner = false; qrRead = nil }.padding() }
            }
        }
        .fileExporter(isPresented: $showingQRSave, document: qrDocument, contentType: .png, defaultFilename: "Cinema-sharing-invitation") { result in
            qrDocument = nil
            guard secrets.snapshot() != nil else { return }
            if case .failure(let error) = result { message = error.localizedDescription }
        }
        #endif
        .task { await load() }
        .onReceive(secrets.objectWillChange) { _ in
            if secrets.snapshot() == nil { networkWaiting = false; networkLinks = []; imports = []; unmanagedImports = []; exports = []; invitationId = nil; editingExport = nil; editingImport = nil; editingEndpoints = nil; confirmation = nil; clearQRPresentation() }
        }
        .onDisappear { networkWaiting = false; networkLinks = []; networkSecrets.leave(); secrets.leave(); imports = []; unmanagedImports = []; exports = []; invitationId = nil; clearQRPresentation() }
        .alert(confirmation?.label ?? "Confirm", isPresented: Binding(get: { confirmation != nil }, set: { if !$0 { confirmation = nil } })) {
            Button("Cancel", role: .cancel) { confirmation = nil }
            Button("Confirm", role: .destructive) { if let action = confirmation { confirmation = nil; Task { await confirmed(action) } } }
        } message: { Text("This changes access for the selected recipient or Source. It does not change sharing enablement.") }
    }
    @ViewBuilder private var invitationExchange: some View {
        if let invitation = secrets.snapshot()?.invitation, !invitation.isEmpty {
            if let image = SharedSharingInvitationQR.image(for: invitation) {
                Image(uiImage: image).interpolation(.none).resizable().scaledToFit().frame(maxWidth: 320, maxHeight: 320)
                    .accessibilityLabel("Sharing invitation QR code")
                Text("Send this QR code to the recipient. Importing still requires you to approve their pairing code.").font(.caption)
                #if os(iOS)
                if let png = image.pngData() {
                    HStack {
                        Button("Save QR code", systemImage: "square.and.arrow.down") {
                            qrDocument = SharedSharingQRDocument(png: png); showingQRSave = true
                        }
                        ShareLink(item: SharedSharingQRShare(png: png), preview: SharePreview("Cinema sharing invitation", image: Image(uiImage: image))) {
                            Label("Share QR code", systemImage: "square.and.arrow.up")
                        }
                    }
                }
                #endif
            } else {
                Text("This invitation is too large for a QR code. Expand Invitation text to copy it.").font(.caption)
            }
        }
        #if os(iOS)
        HStack {
            Button("Choose QR photo") { beginQRRead(); showingQRPhotos = qrRead != nil }.disabled(busy)
            Button("Upload QR image") { beginQRRead(); showingQRFiles = qrRead != nil }.disabled(busy)
        }
        if DataScannerViewController.isSupported {
            Button("Scan invitation QR code", systemImage: "qrcode.viewfinder") {
                beginQRRead()
                guard let request = qrRead else { return }
                Task {
                    let outcome = await SharedSharingQRCameraPermission.prepare(
                        isCurrent: { qrRead?.id == request.id && secrets.accepts(request.revision) },
                        available: { DataScannerViewController.isAvailable })
                    guard let outcome, qrRead?.id == request.id, secrets.accepts(request.revision) else { return }
                    switch outcome {
                    case .ready: showingQRScanner = true
                    case .denied:
                        qrRead = nil; message = "Camera access is disabled. Allow Camera in Settings or upload a QR image."
                    case .unavailable:
                        qrRead = nil; message = "Camera scanning is unavailable on this device. Upload a QR image or use invitation text."
                    }
                }
            }.disabled(busy)
        }
        #endif
        #if os(iOS)
        DisclosureGroup("Invitation text", isExpanded: $showingInvitationText) { invitationText }
        #else
        Button(showingInvitationText ? "Hide invitation text" : "Show invitation text") { showingInvitationText.toggle() }
        if showingInvitationText { invitationText }
        #endif
    }
    @ViewBuilder private var invitationText: some View {
        TextField("Invitation to import or copy", text: Binding(get: { secrets.snapshot()?.invitation ?? "" }, set: { secrets.edit(invitation: $0) })).autocorrectionDisabled()
        #if os(iOS)
            .textInputAutocapitalization(.never)
        #endif
        #if os(iOS)
        if let invitation = secrets.snapshot()?.invitation, !invitation.isEmpty {
            Button("Copy invitation text") { UIPasteboard.general.string = invitation }
        }
        #endif
    }
    private func clearQRPresentation() {
        showingInvitationText = false
        #if os(iOS)
        qrRead = nil; qrPhoto = nil; qrDocument = nil
        showingQRFiles = false; showingQRPhotos = false; showingQRScanner = false; showingQRSave = false
        #endif
    }
    #if os(iOS)
    private func beginQRRead() {
        guard let request = secrets.snapshot() else { return }
        qrRead = QRRead(revision: request.revision)
    }
    private func readQR(_ request: QRRead, operation: @escaping @Sendable () throws -> String) {
        Task {
            do {
                let invitation = try await Task.detached(priority: .userInitiated) { try operation() }.value
                acceptQR(invitation, request: request)
            } catch { finishQRRead(request, error: error) }
        }
    }
    private func acceptQR(_ payload: String, request: QRRead) {
        guard qrRead?.id == request.id, secrets.accepts(request.revision) else { return }
        do {
            let invitation = try SharedSharingInvitationQR.invitation(payload)
            guard secrets.acceptInvitation(invitation, ifRevision: request.revision) else { return }
            qrRead = nil
            message = "Invitation ready. Choose Import this invitation, then compare the pairing code with the exporting server."
        } catch { finishQRRead(request, error: error) }
    }
    private func finishQRRead(_ request: QRRead, error: Error) {
        guard qrRead?.id == request.id, secrets.accepts(request.revision) else { return }
        qrRead = nil; message = error.localizedDescription
    }
    #endif
    private func load() async {
        guard secrets.snapshot() != nil else { return }; busy = true; defer { busy = false }
        do {
            let client = try SharedSharingManagementClient()
            let libs = try await client.libraries(); let imported = try await client.imports(); let page = try await client.exports(); let endpoints = try await client.endpoints()
            try client.requireCurrent(); guard secrets.snapshot() != nil else { return }
            libraries = libs; imports = imported.managed; unmanagedImports = imported.unmanaged; exports = page.rows; nextExport = page.next; exportCursors = []; manifest = endpoints; message = "Current management snapshot loaded."
        } catch { message = error.localizedDescription }
    }
    private func loadMore(_ cursor: String) async {
        guard !exportCursors.contains(cursor), secrets.snapshot() != nil else { return }; busy = true; defer { busy = false }
        do {
            let client = try SharedSharingManagementClient(); let page = try await client.exports(after: cursor); try client.requireCurrent()
            guard secrets.snapshot() != nil, nextExport == cursor else { return }
            exportCursors.insert(cursor); let known = Set(exports.map(\.id)); exports += page.rows.filter { !known.contains($0.id) }
            nextExport = page.next.flatMap { exportCursors.contains($0) ? nil : $0 }
        } catch { message = error.localizedDescription }
    }
    private func invite() async {
        guard let request = secrets.snapshot() else { return }; busy = true; defer { busy = false }
        let selection = Array(selected).sorted()
        do {
            let client = try SharedSharingManagementClient(); let result = try await client.invite(libraries: selection); try client.requireCurrent()
            invitationId = result.id
            guard secrets.accepts(request.revision) else { message = "Invitation created; a newer edit prevented replacing the draft. Refresh before another action."; return }
            secrets.edit(invitation: result.invitation); invitationId = result.id; showingInvitationText = false
            message = "Invitation created. Send the QR code and compare the recipient pairing code before approving."
        } catch { message = error.localizedDescription }
    }
    private func authorizeNetwork() async {
        guard let request = networkSecrets.snapshot() else { return }
        networkSecrets.clear(ifRevision: request.revision); busy = true; defer { busy = false }
        do { let client = try SharedSharingManagementClient(); try await client.authorizeNetwork(request.invitation); try client.requireCurrent(); message = "Tailscale account connected on this Cinema server." }
        catch { message = error.localizedDescription }
    }
    private func importSource() async { await consumeInvitation(accept: true) { try await $0.importSource(invitation: $1) } }
    private func rePair(_ row: SharedSharingImport) async { await consumeInvitation { try await $0.rePair(row.import, invitation: $1) } }
    /// `accept` only for the administrator's own Import: it lets Cinema accept
    /// the invitation's Tailscale shares with the saved key.
    private func consumeInvitation(accept: Bool = false, _ operation: (SharedSharingManagementClient, String) async throws -> SharedSharingImport) async {
        guard let request = secrets.snapshot() else { return }; busy = true; defer { networkWaiting = false; networkLinks = []; busy = false }
        do {
            let client = try SharedSharingManagementClient()
            if request.invitation.hasPrefix("cinema-connect-v1:") {
                let first = accept ? try await client.acceptConnection(request.invitation) : try await client.connection(request.invitation)
                var connection = first
                guard secrets.accepts(request.revision) else { return }
                if !connection.connected && !connection.network.isEmpty {
                    networkLinks = first.unaccepted; networkReasons = first.reasons(for: networkLinks); networkWaiting = true
                    message = networkLinks.isEmpty ? "Connecting to the other Cinema." : "Waiting for private connection authorization."
                    for attempt in 0..<100 {
                        // An accepted share connects within seconds. After
                        // that the links are the fallback.
                        if attempt == 10, networkLinks.count < first.network.count {
                            networkLinks = first.network; networkReasons = first.reasons(for: networkLinks)
                            message = "Waiting for private connection authorization."
                        }
                        try await Task.sleep(for: .seconds(3))
                        guard networkWaiting, secrets.accepts(request.revision) else { return }
                        connection = try await client.connection(request.invitation, probe: true)
                        if connection.connected { break }
                    }
                    guard connection.connected else { throw SharedSharingManagementError.invalid("Private connection is not ready. Finish Tailscale authorization and retry this invitation.") }
                }
            }
            guard secrets.accepts(request.revision) else { return }
            networkWaiting = false; networkLinks = []
            let result = try await operation(client, request.invitation); try client.requireCurrent()
            guard secrets.snapshot() != nil else { return }
            imports.removeAll { $0.id == result.id }; imports.append(result); secrets.clear(ifRevision: request.revision)
            message = "Source updated. Compare the pairing code with the exporting server."
        } catch { networkWaiting = false; networkLinks = []; message = "\(error.localizedDescription). Refresh current generations before retrying explicitly." }
    }
    private func rotate(_ row: SharedSharingImport) async {
        guard secrets.snapshot() != nil else { return }; busy = true; defer { busy = false }
        do { let client = try SharedSharingManagementClient(); let result = try await client.rotate(row.import); try client.requireCurrent(); guard secrets.snapshot() != nil else { return }; imports.removeAll { $0.id == result.id }; imports.append(result); message = "Credential rotation completed." }
        catch { message = error.localizedDescription }
    }
    private func confirmed(_ action: Confirmation) async {
        guard secrets.snapshot() != nil else { return }; busy = true; defer { busy = false }
        do {
            let client = try SharedSharingManagementClient()
            switch action { case .cancel(let id): try await client.cancelInvitation(id); case .revoke(let id): try await client.revoke(id); case .disconnect(let id): try await client.disconnect(id) }
            try client.requireCurrent(); guard secrets.snapshot() != nil else { return }
            message = "Access change saved. Refresh management to see the current state."
            if case .cancel = action, let revision = secrets.snapshot()?.revision { secrets.clear(ifRevision: revision); invitationId = nil }
        } catch { message = error.localizedDescription }
    }
}

private struct SharedSharingEndpointSummary: View {
    let endpoints: [SharedSharingEndpoint]
    var body: some View { ForEach(Array(endpoints.enumerated()), id: \.offset) { _, endpoint in
        Text("\(endpoint.tsFqdn):\(endpoint.port) · \(endpoint.ipv4)").font(.caption)
        Text("TLS pin: \(endpoint.spkiSha256)").font(.caption)
    } }
}

private struct SharedSharingExportEditor: View {
    @Environment(\.dismiss) private var dismiss
    let row: SharedSharingExport
    let libraries: [SharedSharingLocalLibrary]
    @StateObject private var secrets = SharedSharingSecretDraft()
    @StateObject private var networkSecrets = SharedSharingSecretDraft()
    @State private var networkLinks: [SharedSharingManagementClient.NetworkShare] = []
    @State private var networkWaiting = false
    @State private var selected: Set<String>
    @State private var busy = false
    @State private var message = ""
    init(row: SharedSharingExport, libraries: [SharedSharingLocalLibrary]) { self.row = row; self.libraries = libraries; _selected = State(initialValue: Set(row.libraryIds)) }
    var body: some View {
        Form {
            if secrets.snapshot() == nil { Text("Sharing authorization changed or was refused. Reopen this recipient.") }
            else {
                Text(row.recipientName); Text(row.grant.recipientServerId).font(.caption)
                Text("Mutation generation \(row.grant.mutationGeneration)").font(.caption)
                Section("Explicit pairing approval") {
                    Text("Read the code shown on the importing server and enter it here. Do not approve a recipient you did not intend to pair.").font(.caption)
                    TextField("Recipient's 16-character code", text: Binding(get: { secrets.snapshot()?.pairingCode ?? "" }, set: { secrets.edit(pairingCode: $0) })).autocorrectionDisabled()
                    Button("Approve entered code") { Task { await approve() } }.disabled(busy || row.grant.state != "pending")
                }
                Section("Export scope") {
                    ForEach(libraries) { library in Toggle(library.name, isOn: Binding(get: { selected.contains(library.sourceId) }, set: { value in if value { selected.insert(library.sourceId) } else { selected.remove(library.sourceId) }; secrets.edit() })) }
                    Button("Save selected scope") { Task { await scope() } }.disabled(busy)
                }
                Text(message).font(.caption)
            }
        }.navigationTitle("Sharing recipient").toolbar { Button("Done") { dismiss() } }.onDisappear { secrets.leave() }
    }
    private func approve() async {
        guard let draft = secrets.snapshot() else { return }; busy = true; defer { busy = false }
        do { let client = try SharedSharingManagementClient(); try await client.approve(row, enteredCode: draft.pairingCode); try client.requireCurrent(); guard secrets.snapshot() != nil else { return }; secrets.clear(ifRevision: draft.revision); message = "Approved. Return and refresh the recipient generation before further changes." }
        catch { message = error.localizedDescription }
    }
    private func scope() async {
        guard let draft = secrets.snapshot() else { return }; busy = true; defer { busy = false }; let selection = Array(selected).sorted()
        do { let client = try SharedSharingManagementClient(); try await client.scope(row, libraries: selection); try client.requireCurrent(); guard secrets.accepts(draft.revision) else { return }; message = "Scope saved. Return and refresh current generations before another change." }
        catch { message = error.localizedDescription }
    }
}

/// Whole-replacement editing requires complete authenticated admin Source and assignment reads.
private struct SharedSharingAssignmentEditor: View {
    @Environment(\.dismiss) private var dismiss
    let source: SharedSharingImportSummary
    @StateObject private var authority = SharedSharingSecretDraft()
    @State private var current: SharedSharingImportSummary?
    @State private var matrix: SharedSharingAssignmentMatrix?
    @State private var selectedLibrary = ""
    @State private var search = ""
    @State private var busy = false
    @State private var saved = false
    @State private var readCurrent = false
    @State private var message = ""
    private var visibleViewers: [SharedSharingViewer] {
        (matrix?.viewers ?? []).filter { search.isEmpty || $0.username.localizedCaseInsensitiveContains(search) || String($0.id).contains(search) }
    }
    var body: some View {
        Form {
            Text(source.sourceName).font(.headline)
            Text("\(source.sourceServerId) · \(source.catalogueEpoch)").font(.caption)
            if authority.snapshot() == nil { Text("Sharing authorization changed or was refused. Close and reopen this Source.") }
            else if let matrix {
                Text("Assignment generation \(matrix.snapshot.expectedAssignmentGeneration)").font(.caption)
                Text("The complete matrix is retained. Libraries outside the current Source scope and unavailable viewers stay assigned until explicitly removed.").font(.caption)
                Picker("Source library", selection: $selectedLibrary) {
                    ForEach(matrix.libraries) { library in Text(library.name).tag(library.id) }
                }
                if let library = matrix.libraries.first(where: { $0.id == selectedLibrary }) {
                    Text("Source library ID: \(library.id)").font(.caption)
                    if library.outsideScope {
                        Button("Remove this outside-scope assignment group", role: .destructive) { edit { try $0.removeOutsideScope(library.id) } }.disabled(busy || saved)
                    }
                    TextField("Find B viewer by name or ID", text: $search).autocorrectionDisabled()
                    ForEach(Array(visibleViewers.prefix(100))) { viewer in
                        Toggle("\(viewer.username) · \(viewer.id)", isOn: Binding(get: { self.matrix?.contains(library: library.id, viewer: viewer.id) ?? false }, set: { enabled in edit { try $0.set(library: library.id, viewer: viewer.id, enabled: enabled) } })).disabled(busy || saved)
                    }
                    if visibleViewers.count > 100 { Text("Showing 100 of \(visibleViewers.count) matching viewers. Refine the search; hidden assignments remain in the complete matrix.").font(.caption) }
                }
                if matrix.libraries.isEmpty { Text("The Source has an explicitly empty current scope and no saved assignment groups.") }
                Button("Save complete viewer assignments") { Task { await save() } }.disabled(busy || saved || !readCurrent)
            } else { Text("No replacement matrix is available until all current reads succeed.") }
            Text(message).font(.caption)
            Button("Reload current matrix") { Task { await load() } }.disabled(busy)
        }
        .navigationTitle("Source viewers").toolbar { Button("Done") { authority.leave(); matrix = nil; dismiss() } }
        .task { await load() }.onDisappear { authority.leave(); matrix = nil }
        .onReceive(authority.objectWillChange) { _ in if authority.snapshot() == nil { matrix = nil; current = nil } }
    }
    private func edit(_ change: (inout SharedSharingAssignmentMatrix) throws -> Void) {
        guard authority.snapshot() != nil, !busy, !saved, var draft = matrix else { return }
        do { try change(&draft); matrix = draft; authority.edit() } catch { message = error.localizedDescription }
    }
    private func load() async {
        guard let requested = authority.snapshot(), !busy else { return }; busy = true; readCurrent = false; defer { busy = false }
        do {
            let client = try SharedSharingManagementClient()
            guard let row = try await client.imports().managed.first(where: { $0.id == source.id })?.import,
                  row.sourceServerId == source.sourceServerId, row.catalogueEpoch == source.catalogueEpoch, row.state == "active" else { throw APIError.badURL }
            let assignments = try await client.assignments(row)
            let scope = try await client.sourceLibraries(row)
            let viewers = try await client.viewers()
            let result = try SharedSharingAssignmentMatrix(row: row, assignments: assignments, scope: scope, viewers: viewers)
            try client.requireCurrent(); guard authority.accepts(requested.revision) else { return }
            current = row; matrix = result; selectedLibrary = result.libraries.first?.id ?? ""; saved = false; readCurrent = true; message = "Complete current matrix loaded."
        } catch { message = "\(error.localizedDescription). Existing edits are retained; no empty matrix was inferred." }
    }
    private func save() async {
        guard let requested = authority.snapshot(), let current, let matrix, !busy, !saved, readCurrent else { return }
        busy = true; defer { busy = false }
        do {
            let client = try SharedSharingManagementClient()
            try await client.saveAssignments(matrix.snapshot, for: current, groups: matrix.groups)
            try client.requireCurrent(); guard authority.accepts(requested.revision), self.matrix?.accepts(matrix.revision) == true else { return }
            saved = true; message = "Assignments saved. Reload current generations before another change."
        } catch { message = "\(error.localizedDescription). No automatic retry; refresh and review before saving again." }
    }
}

private enum SharedSharingEndpointTarget: Identifiable {
    case server, source(SharedSharingImportSummary)
    var id: String { switch self { case .server: return "server"; case .source(let row): return row.id } }
}
private struct SharedSharingEndpointEditor: View {
    @Environment(\.dismiss) private var dismiss
    let target: SharedSharingEndpointTarget
    @StateObject private var authority = SharedSharingSecretDraft()
    @State private var fields: [SharedSharingEndpointFields] = []
    @State private var source: SharedSharingImportSummary?
    @State private var revision: Int64 = 0
    @State private var confirmPins = false
    @State private var readCurrent = false
    @State private var busy = false
    @State private var saved = false
    @State private var message = ""
    private var needsPinConfirmation: Bool {
        guard case .source = target, let source, let endpoints = try? fields.map({ try $0.validated() }) else { return true }
        let oldPins = Set(source.endpoints.map(\.spkiSha256))
        return endpoints.contains { !oldPins.contains($0.spkiSha256) }
    }
    var body: some View {
        Form {
            if authority.snapshot() == nil { Text("Sharing authorization changed or was refused. Close and reopen endpoint management.") }
            else {
                switch target {
                case .server:
                    Text("This B server’s advertised private Tailnet endpoints")
                    Text("Current manifest revision \(revision)").font(.caption)
                    Text("Use the pin of this server’s configured TLS certificate. Saving this metadata does not change that certificate or network routing.").font(.caption)
                case .source(let row):
                    Text(row.sourceName); Text("\(row.sourceServerId) · \(row.catalogueEpoch)").font(.caption)
                    Text("Current endpoint generation \(source?.endpointGeneration ?? row.endpointGeneration)").font(.caption)
                }
                Text("Enter one to four private Tailnet endpoints. Each pin is the exact 64-character lowercase SHA-256 SPKI fingerprint.").font(.caption)
                ForEach($fields) { $field in
                    Section("Endpoint") {
                        endpointField("Tailnet IPv4 (100.64.0.0/10)", text: $field.ipv4)
                        endpointField("Tailnet IPv6 (optional)", text: $field.ipv6)
                        endpointField("Machine.tailnet.ts.net", text: $field.tsFqdn)
                        endpointField("Port", text: $field.port)
                        endpointField("TLS SPKI SHA-256", text: $field.pin)
                        Text("Exact pin: \(field.pin)").font(.caption)
                        Button("Remove endpoint", role: .destructive) { fields.removeAll { $0.id == field.id }; edited() }.disabled(busy || saved || !readCurrent || fields.count <= 1)
                    }
                }
                Button("Add endpoint") { fields.append(SharedSharingEndpointFields()); edited() }.disabled(busy || saved || !readCurrent || fields.count >= 4)
                Toggle("I explicitly checked and confirm the exact TLS pins shown above.", isOn: Binding(get: { confirmPins }, set: { confirmPins = $0; authority.edit() })).disabled(busy || saved || !readCurrent)
                if !needsPinConfirmation { Text("These pins match the current Source pins; a new-pin confirmation is not required.").font(.caption) }
                Button("Save endpoints") { Task { await save() } }.disabled(busy || saved || !readCurrent || (needsPinConfirmation && !confirmPins))
                Button("Reload current endpoints") { Task { await load() } }.disabled(busy)
                Text(message).font(.caption)
            }
        }.navigationTitle("Sharing endpoints").toolbar { Button("Done") { authority.leave(); fields = []; dismiss() } }
        .task { await load() }.onDisappear { authority.leave(); fields = []; source = nil }
        .onReceive(authority.objectWillChange) { _ in if authority.snapshot() == nil { fields = []; source = nil; confirmPins = false; readCurrent = false } }
    }
    @ViewBuilder private func endpointField(_ label: String, text: Binding<String>) -> some View {
        let binding = Binding(get: { text.wrappedValue }, set: { text.wrappedValue = $0; edited() })
        #if os(iOS)
        TextField(label, text: binding).textInputAutocapitalization(.never).autocorrectionDisabled().disabled(busy || saved || !readCurrent)
        #else
        TextField(label, text: binding).autocorrectionDisabled().disabled(busy || saved || !readCurrent)
        #endif
    }
    private func edited() { confirmPins = false; authority.edit() }
    private func load() async {
        guard let request = authority.snapshot(), !busy else { return }; busy = true; readCurrent = false; defer { busy = false }
        do {
            let client = try SharedSharingManagementClient()
            switch target {
            case .server:
                let manifest = try await client.endpoints(); try client.requireCurrent(); guard authority.accepts(request.revision) else { return }
                revision = manifest?.revision ?? 0; fields = manifest?.endpoints.map(SharedSharingEndpointFields.init) ?? [SharedSharingEndpointFields()]
            case .source(let captured):
                guard let row = try await client.imports().managed.first(where: { $0.id == captured.id })?.import,
                      row.sourceServerId == captured.sourceServerId, row.catalogueEpoch == captured.catalogueEpoch,
                      ["claiming", "pending", "active"].contains(row.state) else { throw APIError.badURL }
                try client.requireCurrent(); guard authority.accepts(request.revision) else { return }
                source = row; fields = row.endpoints.map(SharedSharingEndpointFields.init)
            }
            confirmPins = false; saved = false; readCurrent = true; message = "Current endpoint snapshot loaded. Review exact pins before saving."
        } catch { message = "\(error.localizedDescription). Draft retained; Save waits for a successful current read." }
    }
    private func save() async {
        guard let request = authority.snapshot(), !busy, !saved, readCurrent else { return }
        busy = true; defer { busy = false }
        do {
            let endpoints = try fields.map { try $0.validated() }
            guard !needsPinConfirmation || confirmPins else { throw APIError.badURL }
            let client = try SharedSharingManagementClient()
            switch target {
            case .server: try await client.saveManifest(expectedRevision: revision, endpoints: endpoints)
            case .source: guard let source else { throw APIError.badURL }; try await client.saveSourceEndpoints(source, endpoints: endpoints, confirmNewPins: confirmPins)
            }
            try client.requireCurrent(); guard authority.accepts(request.revision) else { return }
            saved = true; message = "Endpoints saved. Reload the current revision or generation before another change."
        } catch { message = "\(error.localizedDescription). No automatic retry; reload and review before explicitly saving again." }
    }
}
