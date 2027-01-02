import SwiftUI
#if os(iOS)
import PhotosUI
import VisionKit
#endif

struct SharedSharingManagementView: View {
    enum Page { case all, exports, imports }
    private let page: Page
    private let suppliedAPI: SharedSharingManagementClient?
    @State private var limitsClient: SharedSharingManagementClient?
    @State private var expandedScope: SharedLimitScope?

    init(page: Page = .all, client: SharedSharingManagementClient? = nil,
         expandedScope: SharedLimitScope? = nil) {
        self.page = page
        self.suppliedAPI = client
        _expandedScope = State(initialValue: expandedScope)
    }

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
    @State private var olderRecipient = false
    @State private var invitationId: String?
    @State private var busy = false
    @State private var message = ""
    @State private var confirmation: Confirmation?
    @State private var editingExport: SharedSharingExport?
    @State private var editingImport: SharedSharingImport?
    @State private var editingEndpoints: SharedSharingEndpointTarget?
    @State private var showingOlderQR = false
    #if os(iOS)
    private struct QRRead: Identifiable { let id = UUID(); let revision: UInt64 }
    @State private var qrRead: QRRead?
    @State private var showingQRFiles = false
    @State private var showingQRPhotos = false
    /// The scan the camera sheet is open for. Presenting by item gives the sheet its request on the first open.
    @State private var qrScan: QRRead?
    @State private var qrPhoto: PhotosPickerItem?
    @State private var qrDocument: SharedSharingQRDocument?
    @State private var showingQRSave = false
    #endif
    private enum Confirmation: Identifiable {
        case cancel(String), revoke(String), disconnect(String)
        var id: String { switch self { case .cancel(let id), .revoke(let id), .disconnect(let id): return id } }
        var label: String { switch self { case .cancel: return "Cancel this invitation?"; case .revoke: return "Stop sharing with this server?"; case .disconnect: return "Disconnect this server?" } }
        var consequence: String {
            switch self {
            case .cancel: return "The invitation stops working. Nothing that is already shared changes."
            case .revoke: return "That server and the people on it lose access to the libraries you share with it."
            case .disconnect: return "People on this server can no longer watch that server's libraries."
            }
        }
        var action: String { switch self { case .cancel: return "Cancel invitation"; case .revoke: return "Stop sharing"; case .disconnect: return "Disconnect" } }
    }
    /// Which of the two ways to connect a server is open.
    private enum Panel { case invite, use }
    @State private var panel: Panel?
    private var enteredInvitation: String { secrets.snapshot()?.invitation ?? "" }
    var body: some View {
        Form {
            if secrets.snapshot() == nil { Text("Sharing access changed. Go back and open this page again.") }
            else {
                if !message.isEmpty {
                    Section { Label(message, systemImage: "info.circle").font(.callout).foregroundStyle(Palette.onBg) }
                }
                // Beside the message, not inside a panel: the wait can
                // outlast the panel it started from, and it holds every
                // other action until it ends or is stopped.
                if networkWaiting {
                    Section {
                        ForEach(networkReasons, id: \.self) { Text($0).font(.caption).foregroundStyle(Palette.muted) }
                        Text(networkLinks.isEmpty ? (networkReasons.isEmpty ? "Cinema authorized the Tailscale connection with the saved API key. " : "") + "This continues by itself once the two servers can reach each other." : "Sign in with the Tailscale account the importing server uses. This continues by itself once the two servers can reach each other.").font(.caption).foregroundStyle(Palette.muted)
                        ForEach(networkLinks, id: \.tsFqdn) { share in
                            if let url = URL(string: share.inviteUrl) { Link("Allow the connection to \(share.tsFqdn)", destination: url) }
                        }
                        Button("Stop waiting") { networkWaiting = false; networkLinks = [] }
                    }
                }
                if page == .all {
                    Section {
                        Button { panel = panel == .invite ? nil : .invite } label: {
                            SharedSharingActionRow(symbol: "paperplane.fill", title: "Invite a server",
                                                   detail: "Share some of this server's libraries", open: panel == .invite)
                        }
                        if panel == .invite { inviteContent }
                        Button { panel = panel == .use ? nil : .use } label: {
                            SharedSharingActionRow(symbol: "qrcode.viewfinder", title: "Use an invitation",
                                                   detail: "Add libraries another server shares with you", open: panel == .use)
                        }
                        if panel == .use { useContent }
                    }
                }
                if page != .exports {
                    Section(page == .all ? "Libraries shared with you" : "") {
                        if imports.isEmpty && unmanagedImports.isEmpty {
                            Text("No other server shares libraries with this one yet.").foregroundStyle(Palette.muted)
                        } else {
                            Text("From other Cinemas. Choose who on this server can watch each one.").font(.caption).foregroundStyle(Palette.muted)
                        }
                        // Read-only: the app shows that the import exists, so it is
                        // neither mistaken for lost nor imported twice, but offers
                        // no action it could not check first.
                        ForEach(unmanagedImports) { row in
                            VStack(alignment: .leading, spacing: 4) {
                                HStack {
                                    Text(row.sourceName ?? "Another server").font(.headline)
                                    Spacer()
                                    if let state = row.state { SharedSharingStateLabel(state: state) }
                                }
                                Text("Manage this server from the web app. Your other servers are unaffected.").font(.caption).foregroundStyle(Palette.muted)
                            }
                        }
                    }
                    ForEach(imports) { row in importSection(row) }
                }
                if page != .imports {
                    Section(page == .all ? "Libraries you are sharing" : "") {
                        Text("With other Cinemas. Each one sees only the libraries you choose.")
                            .font(.caption).foregroundStyle(Palette.muted)
                        if exports.isEmpty { Text("This server isn't sharing with anyone yet.").foregroundStyle(Palette.muted) }
                        ForEach(exports) { row in
                            if row.grant.state == "active", let api = limitsClient {
                                let scope = SharedLimitScope(id: row.id, source: true)
                                let titles = libraries.filter { row.libraryIds.contains(String($0.id)) }.map(\.name)
                                SharedShareLimits(api: api, libraries: titles, action: { editingExport = row },
                                                  rename: { try await rename(scope, current: row.recipientName, value: $0) },
                                                  delete: { confirmation = .revoke(row.id) }, locked: busy,
                                                  openInitially: expandedScope == scope, scope: scope, name: row.recipientName)
                                    .id(scope)
                            } else {
                                Button { editingExport = row } label: {
                                    VStack(alignment: .leading) {
                                        Text(row.recipientName).font(.headline)
                                        Text(row.grant.state == "pending" ? "Open to approve their pairing code" : "Open to choose what they can watch")
                                            .font(.caption).foregroundStyle(Palette.muted)
                                    }
                                    SharedSharingStateLabel(state: row.grant.state)
                                }
                                Button("Stop sharing with \(row.recipientName)", role: .destructive) {
                                    confirmation = .revoke(row.id)
                                }.disabled(busy)
                            }
                        }
                        if let nextExport { Button("Show more") { Task { await loadMore(nextExport) } }.disabled(busy) }
                    }
                }
                if page == .all {
                    Section("Connection") {
                        SettingsDisclosure("Private network") {
                            Text("Connect this server's Tailscale account once so it can create invitations for servers outside your network. The key is encrypted on this server and never sent to anyone you invite.").font(.caption).foregroundStyle(Palette.muted)
                            Link("Create a Tailscale API key", destination: URL(string: "https://login.tailscale.com/admin/settings/keys")!)
                            SecureField("Tailscale API key", text: Binding(get: { networkSecrets.snapshot()?.invitation ?? "" }, set: { networkSecrets.edit(invitation: $0) }))
                            Button("Connect Tailscale") { Task { await authorizeNetwork() } }.disabled(busy || (networkSecrets.snapshot()?.invitation.isEmpty ?? true))
                        }
                        SettingsDisclosure("This server's addresses") {
                            if let manifest { SharedSharingEndpointSummary(endpoints: manifest.endpoints); Text("Revision \(manifest.revision)").font(.caption).foregroundStyle(Palette.muted) }
                            else { Text("No addresses are set for this server.").foregroundStyle(Palette.muted) }
                            Button("Edit addresses") { editingEndpoints = .server }.disabled(busy)
                        }
                    }
                    Section { Button { Task { await load() } } label: { Label("Refresh", systemImage: "arrow.clockwise") }.disabled(busy) }
                }
            }
        }
        .cinemaForm()
        .navigationTitle(page == .all ? "Servers and invitations" : page == .exports ? "Libraries you are sharing" : "Libraries shared with you")
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        #endif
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
        .sheet(item: $qrScan) { request in
            QRCodeScannerView { payload in
                qrScan = nil
                acceptQR(payload, request: request)
            }
            .ignoresSafeArea()
            .overlay(alignment: .topTrailing) { Button("Cancel") { qrScan = nil; qrRead = nil }.buttonStyle(.borderedProminent).padding() }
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
            Button("Keep", role: .cancel) { confirmation = nil }
            Button(confirmation?.action ?? "Confirm", role: .destructive) { if let action = confirmation { confirmation = nil; Task { await confirmed(action) } } }
        } message: { Text(confirmation?.consequence ?? "") }
    }
    private var offersOlderRecipient: Bool { (manifest?.endpoints.count ?? 0) > 4 }
    @ViewBuilder private var inviteContent: some View {
        Text("Choose the libraries to share. Nothing is shared until you approve the other server's pairing code.").font(.caption).foregroundStyle(Palette.muted)
        ForEach(libraries) { library in
            Toggle(library.name, isOn: Binding(get: { selected.contains(library.sourceId) }, set: { value in
                if value { selected.insert(library.sourceId) } else { selected.remove(library.sourceId) }; secrets.edit()
            }))
        }
        if offersOlderRecipient {
            Toggle("The other Cinema is an older version", isOn: $olderRecipient)
            Text("Older versions refuse an invitation with more than four servers. Turn this on only if they can’t open the invitation: it then names four of this Cinema’s \(manifest?.endpoints.count ?? 0).").font(.caption).foregroundStyle(Palette.muted)
        }
        Button("Create a one-day invitation") { Task { await invite() } }.disabled(busy || selected.isEmpty)
        if invitationId != nil, !enteredInvitation.isEmpty {
            let packed = secrets.snapshot()?.packedQR.flatMap { SharedSharingInvitationQR.image(for: $0) }
            if let image = showingOlderQR ? SharedSharingInvitationQR.image(for: enteredInvitation) : packed ?? SharedSharingInvitationQR.image(for: enteredInvitation) {
                Image(uiImage: image).interpolation(.high).resizable().scaledToFit().frame(maxWidth: 320, maxHeight: 320)
                    .frame(maxWidth: .infinity)
                    .accessibilityLabel("Sharing invitation QR code")
                Text("Send this code to the other server's owner. They still need your approval before anything is shared.").font(.caption).foregroundStyle(Palette.muted)
                #if os(iOS)
                if let png = image.pngData() {
                    Button("Save the QR code", systemImage: "square.and.arrow.down") {
                        qrDocument = SharedSharingQRDocument(png: png); showingQRSave = true
                    }
                    ShareLink(item: SharedSharingQRShare(png: png), preview: SharePreview("Cinema sharing invitation", image: Image(uiImage: image))) {
                        Label("Share the QR code", systemImage: "square.and.arrow.up")
                    }
                }
                #endif
            } else {
                Text("This invitation is too long for a QR code. Copy its text instead.").font(.caption).foregroundStyle(Palette.muted)
            }
            if packed != nil {
                Text(showingOlderQR ? "This larger code is for a Cinema that could not read the small one." : "If the other Cinema can't read this code, it runs an older version.").font(.caption).foregroundStyle(Palette.muted)
                Button(showingOlderQR ? "Show the small code" : "Show the larger code") { showingOlderQR.toggle() }
            }
            SettingsDisclosure("Invitation text") {
                Text(enteredInvitation).font(.caption.monospaced()).lineLimit(4)
                #if os(iOS)
                Button("Copy the invitation text", systemImage: "doc.on.doc") { UIPasteboard.general.string = enteredInvitation }
                #endif
            }
            Text("The invitation is cleared when you leave this page.").font(.caption).foregroundStyle(Palette.muted)
        }
        if let invitationId { Button("Cancel this invitation", role: .destructive) { confirmation = .cancel(invitationId) }.disabled(busy) }
    }
    @ViewBuilder private var useContent: some View {
        #if os(iOS)
        Text("Scan or choose the QR code the other server's owner sent you, or paste its text.").font(.caption).foregroundStyle(Palette.muted)
        if DataScannerViewController.isSupported {
            Button("Scan the QR code", systemImage: "qrcode.viewfinder") {
                beginQRRead()
                guard let request = qrRead else { return }
                Task {
                    let outcome = await SharedSharingQRCameraPermission.prepare(
                        isCurrent: { qrRead?.id == request.id && secrets.accepts(request.revision) },
                        available: { DataScannerViewController.isAvailable })
                    guard let outcome, qrRead?.id == request.id, secrets.accepts(request.revision) else { return }
                    switch outcome {
                    case .ready: qrScan = request
                    case .denied:
                        qrRead = nil; message = "Camera access is off. Allow Camera in Settings, or choose a QR image instead."
                    case .unavailable:
                        qrRead = nil; message = "This device can't scan with its camera. Choose a QR image or paste the invitation text."
                    }
                }
            }.disabled(busy)
        }
        Button("Choose a QR photo", systemImage: "photo") { beginQRRead(); showingQRPhotos = qrRead != nil }.disabled(busy)
        Button("Choose a QR image file", systemImage: "folder") { beginQRRead(); showingQRFiles = qrRead != nil }.disabled(busy)
        #else
        Text("Enter the invitation text the other server's owner sent you.").font(.caption).foregroundStyle(Palette.muted)
        #endif
        TextField("Invitation text", text: Binding(get: { secrets.snapshot()?.invitation ?? "" }, set: { secrets.edit(invitation: $0) })).autocorrectionDisabled()
        #if os(iOS)
            .textInputAutocapitalization(.never)
        #endif
        Button("Add this server") { Task { await importSource() } }.disabled(busy || enteredInvitation.isEmpty)
    }
    /// One server that shares with this one: what to do next first, the
    /// rarely used actions under More, and its identifiers under Advanced.
    @ViewBuilder private func importSection(_ row: SharedSharingImport) -> some View {
        let state = row.import.state
        Section {
            if state != "active" {
                HStack {
                    Text(row.import.sourceName).font(.headline)
                    Spacer()
                    SharedSharingStateLabel(state: state)
                }
            }
            if ["claiming", "pending"].contains(state) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Pairing code").font(.caption).foregroundStyle(Palette.muted)
                    Text(SharedSharingCopy.grouped(row.pairingCode))
                        .font(.system(.title2, design: .monospaced).weight(.semibold))
                        .foregroundStyle(Palette.onBg)
                        .accessibilityLabel("Pairing code " + row.pairingCode.map(String.init).joined(separator: " "))
                    Text("Read this code to the other server's owner. They approve it on their server.").font(.caption).foregroundStyle(Palette.muted)
                }
            }
            if state == "active", let api = limitsClient {
                let scope = SharedLimitScope(id: row.id, source: false)
                SharedShareLimits(api: api, libraries: [], action: { editingImport = row },
                                  rename: { try await rename(scope, current: row.import.sourceName, value: $0) },
                                  delete: { confirmation = .disconnect(row.id) }, locked: busy,
                                  openInitially: expandedScope == scope, item: row.import, scope: scope, name: row.import.sourceName)
                    .id(scope)
            } else {
                Button("Choose who can watch") { editingImport = row }.disabled(true)
            }
            SettingsDisclosure("More") {
                Button("Renew the connection key") { Task { await rotate(row) } }.disabled(busy || state != "active")
                Button("Pair again with the invitation entered above") { Task { await rePair(row) } }.disabled(busy || enteredInvitation.isEmpty)
                Button("Edit this server's addresses") { editingEndpoints = .source(row.import) }.disabled(busy || !["claiming", "pending", "active"].contains(state))
                if state != "active" {
                    Button("Disconnect \(row.import.sourceName)", role: .destructive) { confirmation = .disconnect(row.id) }.disabled(busy)
                }
            }
            SettingsDisclosure("Details") {
                LabeledContent("Server ID", value: row.import.sourceServerId).font(.caption)
                LabeledContent("Catalogue", value: row.import.catalogueEpoch).font(.caption)
                LabeledContent("Pairing code", value: SharedSharingCopy.grouped(row.pairingCode)).font(.caption)
                Text("Lifecycle \(row.import.lifecycleGeneration) · Assignments \(row.import.assignmentGeneration) · Addresses \(row.import.endpointGeneration)").font(.caption).foregroundStyle(Palette.muted)
                SharedSharingEndpointSummary(endpoints: row.import.endpoints)
            }
        }
    }
    private func clearQRPresentation() {

        #if os(iOS)
        qrRead = nil; qrPhoto = nil; qrDocument = nil
        showingQRFiles = false; showingQRPhotos = false; qrScan = nil; showingQRSave = false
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
            let invitation = try SharedSharingInvitationQR.scanned(payload)
            guard secrets.acceptInvitation(invitation, ifRevision: request.revision) else { return }
            qrRead = nil
            message = "Invitation ready. Choose Add this server, then read the pairing code to the other server's owner."; panel = .use
        } catch { finishQRRead(request, error: error) }
    }
    private func finishQRRead(_ request: QRRead, error: Error) {
        guard qrRead?.id == request.id, secrets.accepts(request.revision) else { return }
        qrRead = nil; message = error.localizedDescription
    }
    #endif
    private func rename(_ scope: SharedLimitScope, current: String, value: String) async throws {
        guard !busy, let limitsClient, secrets.snapshot() != nil else { throw APIError.badURL }
        try await limitsClient.renameShare(scope, from: current, to: value)
        expandedScope = nil
        await load()
    }

    private func load() async {
        guard secrets.snapshot() != nil else { return }; busy = true; defer { busy = false }
        do {
            let client = try suppliedAPI ?? SharedSharingManagementClient()
            let libs = try await client.libraries()
            let imported = try await client.imports()
            let page = try await client.exports()
            let endpoints = try await client.endpoints()
            try client.requireCurrent(); guard secrets.snapshot() != nil else { return }
            limitsClient = client
            libraries = libs; imports = imported.managed; unmanagedImports = imported.unmanaged; exports = page.rows; nextExport = page.next; exportCursors = []; manifest = endpoints; message = ""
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
            let client = try SharedSharingManagementClient(); let result = try await client.invite(libraries: selection, olderRecipient: offersOlderRecipient && olderRecipient); try client.requireCurrent()
            invitationId = result.id
            guard secrets.accepts(request.revision) else { message = "The invitation was created, but something else changed here first. Refresh before doing anything more."; return }
            secrets.edit(invitation: result.invitation, packedQR: result.invitationQr); showingOlderQR = false; invitationId = result.id
            message = "Invitation created. Send the QR code, then approve the pairing code the other server shows."
        } catch { message = error.localizedDescription }
    }
    private func authorizeNetwork() async {
        guard let request = networkSecrets.snapshot() else { return }
        networkSecrets.clear(ifRevision: request.revision); busy = true; defer { busy = false }
        do { let client = try SharedSharingManagementClient(); try await client.authorizeNetwork(request.invitation); try client.requireCurrent(); message = "Tailscale is connected on this server." }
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
                    networkLinks = first.links; networkReasons = first.reasons(late: false); networkWaiting = true
                    message = networkLinks.isEmpty ? "Connecting to the other server." : "Waiting for the connection to be allowed in Tailscale."
                    for attempt in 0..<100 {
                        // An accepted share connects within seconds. After
                        // that, say what to check.
                        if attempt == 10 { networkReasons = first.reasons(late: true) }
                        try await Task.sleep(for: .seconds(3))
                        guard networkWaiting, secrets.accepts(request.revision) else { return }
                        connection = try await client.connection(request.invitation, probe: true)
                        if connection.connected { break }
                    }
                    guard connection.connected else { throw SharedSharingManagementError.invalid(first.links.isEmpty ? "The other server did not answer. Check that it is running, then try this invitation again." : "The two servers can't reach each other yet. Finish allowing the connection in Tailscale, then try this invitation again.") }
                }
            }
            guard secrets.accepts(request.revision) else { return }
            networkWaiting = false; networkLinks = []
            let result = try await operation(client, request.invitation); try client.requireCurrent()
            guard secrets.snapshot() != nil else { return }
            imports.removeAll { $0.id == result.id }; imports.append(result); secrets.clear(ifRevision: request.revision)
            message = "Server added. Read its pairing code to the other server's owner so they can approve it."
        } catch { networkWaiting = false; networkLinks = []; message = "\(error.localizedDescription) Refresh, then try again." }
    }
    private func rotate(_ row: SharedSharingImport) async {
        guard secrets.snapshot() != nil else { return }; busy = true; defer { busy = false }
        do { let client = try SharedSharingManagementClient(); let result = try await client.rotate(row.import); try client.requireCurrent(); guard secrets.snapshot() != nil else { return }; imports.removeAll { $0.id == result.id }; imports.append(result); message = "The connection key was renewed." }
        catch { message = error.localizedDescription }
    }
    private func confirmed(_ action: Confirmation) async {
        guard secrets.snapshot() != nil else { return }; busy = true; defer { busy = false }
        do {
            let client = try SharedSharingManagementClient()
            switch action { case .cancel(let id): try await client.cancelInvitation(id); case .revoke(let id): try await client.revoke(id); case .disconnect(let id): try await client.disconnect(id) }
            try client.requireCurrent(); guard secrets.snapshot() != nil else { return }
            message = "Saved."; await load()
            if case .cancel = action, let revision = secrets.snapshot()?.revision { secrets.clear(ifRevision: revision); invitationId = nil }
        } catch { message = error.localizedDescription }
    }
}

private struct SharedSharingEndpointSummary: View {
    let endpoints: [SharedSharingEndpoint]
    var body: some View { ForEach(Array(endpoints.enumerated()), id: \.offset) { _, endpoint in
        Text("\(endpoint.tsFqdn):\(endpoint.port) · \(endpoint.ipv4)").font(.caption)
        Text("Certificate pin \(endpoint.spkiSha256)").font(.caption2.monospaced()).foregroundStyle(Palette.muted).lineLimit(2)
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
                Text("Enter one or more private Tailnet endpoints. Each pin is the exact 64-character lowercase SHA-256 SPKI fingerprint.").font(.caption)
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
                Button("Add endpoint") { fields.append(SharedSharingEndpointFields()); edited() }.disabled(busy || saved || !readCurrent)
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

/// Words for the sharing management screens.
enum SharedSharingCopy {
    struct State: Equatable {
        let role: StatusPalette.Role
        let label: String
        let symbol: String
    }
    /// A grant's or an import's state as colour, icon and word together.
    static func state(_ state: String) -> State {
        switch state.lowercased() {
        case "active": return State(role: .ok, label: "Connected", symbol: "checkmark.circle.fill")
        case "pending": return State(role: .info, label: "Waiting for approval", symbol: "clock.fill")
        case "claiming": return State(role: .info, label: "Connecting", symbol: "arrow.triangle.2.circlepath")
        case "disabled": return State(role: .warn, label: "Paused", symbol: "pause.circle.fill")
        case "revoked": return State(role: .danger, label: "Stopped", symbol: "xmark.circle.fill")
        case "": return State(role: .warn, label: "Unknown", symbol: "questionmark.circle.fill")
        default: return State(role: .warn, label: state.prefix(1).uppercased() + state.dropFirst(), symbol: "exclamationmark.triangle.fill")
        }
    }
    /// A pairing code in groups of four, so it can be read aloud.
    static func grouped(_ code: String) -> String {
        var groups: [String] = [], rest = Substring(code)
        while !rest.isEmpty { groups.append(String(rest.prefix(4))); rest = rest.dropFirst(4) }
        return groups.joined(separator: " ")
    }
}

struct SharedSharingStateLabel: View {
    let state: String
    var body: some View {
        let value = SharedSharingCopy.state(state)
        Label(value.label, systemImage: value.symbol)
            .font(.caption.weight(.semibold))
            .foregroundStyle(StatusPalette.color(value.role))
            .labelStyle(.titleAndIcon)
    }
}

/// One of the two ways to connect a server, as a row that opens in place.
private struct SharedSharingActionRow: View {
    let symbol: String
    let title: String
    let detail: String
    let open: Bool
    var body: some View {
        HStack(spacing: 14) {
            Image(systemName: symbol).frame(width: 28).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.headline)
                Text(detail).font(.caption).opacity(0.75)
            }
            Spacer()
            Image(systemName: open ? "chevron.up" : "chevron.down").accessibilityHidden(true)
        }
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityValue(open ? "Expanded" : "Collapsed")
    }
}

extension View {
    /// The look every settings-style list in the app shares: the page colour
    /// behind, amber controls, and the readable TV button on the Apple TV.
    func cinemaForm() -> some View {
        self.tint(Palette.accent)
            .background(Palette.bg)
            #if os(iOS)
            .scrollContentBackground(.hidden)
            #else
            .buttonStyle(TVReadableButtonStyle(prominent: false))
            #endif
    }
}
