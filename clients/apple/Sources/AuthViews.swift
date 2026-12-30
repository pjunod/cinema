import SwiftUI
#if os(iOS)
import Vision
import VisionKit
#endif

enum ConnectionCode {
    static func origin(from payload: String) -> String? {
        var candidate = payload.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !candidate.isEmpty else { return nil }

        // Another screen's sign-in code scanned before this device has a
        // server: the server it names is the useful part.
        if let link = DeviceSignInLink.parse(candidate) { candidate = link.webOrigin }

        if let code = URLComponents(string: candidate), code.scheme?.lowercased() == "plurx" {
            guard code.host?.lowercased() == "connect",
                  let encodedOrigin = code.queryItems?.first(where: {
                    ["origin", "server", "address"].contains($0.name.lowercased())
                  })?.value else { return nil }
            candidate = encodedOrigin
        }

        let normalized = AppModel.normalizeOrigin(candidate)
        guard let url = URLComponents(string: normalized),
              ["http", "https"].contains(url.scheme?.lowercased() ?? ""),
              url.host?.isEmpty == false,
              url.user == nil,
              url.password == nil,
              url.path.isEmpty else { return nil }
        return normalized
    }
}

/// Filled primary action with an inline spinner while `busy`.
struct PrimaryButton: View {
    let title: String
    var busy: Bool = false
    var disabled: Bool = false
    let action: () -> Void

    private var busyInk: Color {
        #if os(tvOS)
        return .white
        #else
        return Palette.accentInk
        #endif
    }

    var body: some View {
        Button(action: action) {
            ZStack {
                if busy { ProgressView().tint(busyInk) }
                Text(title).fontWeight(.semibold).opacity(busy ? 0 : 1)
            }
        }
        #if os(tvOS)
        .buttonStyle(TVReadableButtonStyle(prominent: true))
        #else
        .buttonStyle(IOSFullWidthActionButtonStyle(prominent: true))
        #endif
        .disabled(disabled || busy)
    }
}

private struct AuthScaffold<Content: View>: View {
    @EnvironmentObject private var model: AppModel
    @State private var confirmReplacement = false
    let subtitle: String
    let error: String?
    var showReport = true
    var identityOrigin: String? = nil
    var maxWidth: CGFloat = 460
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 16) {
            Text("cinema")
                .font(.system(size: 44, weight: .bold, design: .monospaced))
                .foregroundColor(Palette.accent)
            Text(subtitle)
                .font(.system(.callout, design: .monospaced))
                .foregroundColor(Palette.muted)
            content
            if let error {
                Text(error)
                    .font(.system(.caption, design: .monospaced))
                    .foregroundColor(Palette.accent)
                    .multilineTextAlignment(.center)
            }
            if error != nil, let identityOrigin,
               ServerTrust.shared.changedOrigin(for: AppModel.normalizeOrigin(identityOrigin)) != nil {
                Button("Trust replacement server identity") { confirmReplacement = true }
                    .confirmationDialog("Trust this server's replacement certificate?", isPresented: $confirmReplacement) {
                        Button("Trust replacement and sign in again", role: .destructive) {
                            Task { await model.trustReplacementServer(identityOrigin) }
                        }
                    } message: {
                        Text("Continue only if you replaced this server's certificate. Cinema will discard the previous sign-in before trusting the new identity.")
                    }
            }
            if showReport {
                #if os(tvOS)
                DiagnosticReportButton(category: "connection", label: "Help")
                    .buttonStyle(TVReadableButtonStyle(prominent: false))
                #else
                DiagnosticReportButton(category: "connection")
                    .shelfActionButtonStyle()
                #endif
            }
        }
        .frame(maxWidth: maxWidth)
        .padding(30)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

struct ConnectView: View {
    @EnvironmentObject var model: AppModel
    @ObservedObject var discovery: ServerDiscovery
    @State private var url = ""
    @State private var showManual = false
    @State private var resolving: String?
    @State private var expanded: Set<String> = []
    #if os(iOS)
    @State private var showQRScanner = false
    @State private var qrError: String?
    #endif

    var body: some View {
        AuthScaffold(subtitle: "Servers on your network", error: model.authError, identityOrigin: url) {
            if discovery.servers.isEmpty {
                HStack(spacing: 10) {
                    if discovery.isSearching { ProgressView().tint(Palette.accent) }
                    Text(discovery.isSearching ? "Looking for Cinema…" : "No servers found")
                        .font(.system(.callout, design: .monospaced))
                        .foregroundColor(Palette.muted)
                }
                .padding(.vertical, 8)
            } else {
                VStack(spacing: 10) {
                    ForEach(discovery.clusters) { cluster in
                        serverRow(discovery.title(of: cluster), detail: "Cinema server",
                                  icon: "externaldrive.connected.to.line.below", id: cluster.id) {
                            choose(cluster)
                        }
                        if discovery.presentsNodes(cluster) { nodeRows(cluster) }
                    }
                }
            }

            Button {
                withAnimation { showManual.toggle() }
            } label: {
                Label(showManual ? "Hide manual setup" : "Add server manually",
                      systemImage: showManual ? "chevron.up" : "plus")
            }
            .font(.system(.callout, design: .monospaced))
            .buttonStyle(.plain)
            .foregroundColor(Palette.muted)

            #if os(iOS)
            if DataScannerViewController.isSupported {
                Button {
                    if DataScannerViewController.isAvailable {
                        qrError = nil
                        showQRScanner = true
                    } else {
                        qrError = "Camera scanning is unavailable. Check Camera access in Settings."
                    }
                } label: {
                    Label("Scan server QR code", systemImage: "qrcode.viewfinder")
                }
                .font(.system(.callout, design: .monospaced))
                .buttonStyle(.bordered)
                .tint(Palette.accent)
                .disabled(model.busy || resolving != nil)
            }

            if let qrError {
                Text(qrError)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundColor(Palette.accent)
                    .multilineTextAlignment(.center)
            }
            #endif

            if showManual {
                TextField("192.168.1.10:32400", text: $url)
                    .plurxFieldStyle()
                    .font(.system(.body, design: .monospaced))
                    #if os(iOS)
                    .keyboardType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    #endif
                    .onSubmit { connect() }

                PrimaryButton(title: "Connect", busy: model.busy, disabled: url.isEmpty) { connect() }

                Text("Enter a hostname or address. A bare host uses port 32400.")
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundColor(Palette.muted)
                    .multilineTextAlignment(.center)
            }

            if let message = discovery.errorMessage {
                Text(message)
                    .font(.system(.caption2, design: .monospaced))
                    .foregroundColor(Palette.muted)
                    .multilineTextAlignment(.center)
            }

            Button("Scan again") { discovery.restart() }
                .font(.system(.caption, design: .monospaced))
                .buttonStyle(.plain)
                .foregroundColor(Palette.muted)
        }
        .task(id: discovery.clusters.map { "\($0.id)#\($0.nodes.count)" }) {
            for cluster in discovery.clusters {
                guard !Task.isCancelled else { return }
                await model.describe(cluster)
            }
        }
        .onAppear {
            discovery.start()
            if url.isEmpty { url = model.origin }
        }
        #if os(iOS)
        .sheet(isPresented: $showQRScanner) {
            QRCodeScannerView { payload in
                showQRScanner = false
                guard let scannedOrigin = ConnectionCode.origin(from: payload) else {
                    qrError = "That QR code doesn't contain a valid Cinema server address."
                    return
                }
                qrError = nil
                url = scannedOrigin
                showManual = true
                Task { await model.connect(scannedOrigin) }
            }
            .ignoresSafeArea()
        }
        #endif
    }

    private func connect() { Task { await model.connect(url) } }

    /// One column of full-width buttons, so remote focus only moves up and down
    /// whether or not a server's nodes are showing.
    @ViewBuilder
    private func nodeRows(_ cluster: DiscoveredCluster) -> some View {
        let open = expanded.contains(cluster.id)
        Button {
            withAnimation {
                if open { expanded.remove(cluster.id) } else { expanded.insert(cluster.id) }
            }
            if !open { Task { await model.labelNodes(of: cluster) } }
        } label: {
            Label(open ? "Hide nodes" : "Choose a node", systemImage: open ? "chevron.up" : "chevron.down")
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 14)
        }
        .font(.system(.callout, design: .monospaced))
        .buttonStyle(.plain)
        .foregroundColor(Palette.muted)
        .disabled(model.busy || resolving != nil)
        if open {
            ForEach(cluster.nodes) { node in
                serverRow(discovery.label(of: node), detail: "Use only this node", icon: "pin", id: node.id) {
                    choose(cluster, node: node)
                }
                .padding(.leading, 24)
            }
        }
    }

    private func serverRow(_ title: String, detail: String, icon: String, id: String,
                           action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: icon)
                    .foregroundColor(Palette.accent)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).fontWeight(.semibold)
                    Text(detail)
                        .font(.caption)
                        .foregroundColor(Palette.muted)
                }
                Spacer()
                if resolving == id {
                    ProgressView().tint(Palette.accent)
                } else {
                    Image(systemName: "chevron.right")
                        .foregroundColor(Palette.muted)
                }
            }
            .font(.system(.body, design: .monospaced))
            .padding(14)
            .background(Palette.surface, in: RoundedRectangle(cornerRadius: 10))
        }
        .buttonStyle(.plain)
        .disabled(model.busy || resolving != nil)
    }

    private func choose(_ cluster: DiscoveredCluster, node: DiscoveredServer? = nil) {
        resolving = node?.id ?? cluster.id
        Task {
            if let address = await model.connect(to: cluster, node: node) { url = address }
            resolving = nil
        }
    }
}

#if os(iOS)
struct QRCodeScannerView: UIViewControllerRepresentable {
    let onScanned: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(onScanned: onScanned) }

    func makeUIViewController(context: Context) -> QRCodeScannerController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            recognizesMultipleItems: false,
            isHighFrameRateTrackingEnabled: true,
            isPinchToZoomEnabled: true,
            isGuidanceEnabled: true,
            isHighlightingEnabled: true
        )
        scanner.delegate = context.coordinator
        let controller = QRCodeScannerController(scanner: scanner)
        context.coordinator.unavailable = { [weak controller] in controller?.restart() }
        context.coordinator.stop = { [weak controller] in controller?.stop() }
        return controller
    }

    func updateUIViewController(_ controller: QRCodeScannerController, context: Context) {}

    static func dismantleUIViewController(_ controller: QRCodeScannerController, coordinator: Coordinator) {
        controller.stop()
    }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let onScanned: (String) -> Void
        var unavailable: () -> Void = {}
        var stop: () -> Void = {}
        private var finished = false

        init(onScanned: @escaping (String) -> Void) {
            self.onScanned = onScanned
        }

        func dataScanner(
            _ dataScanner: DataScannerViewController,
            didAdd addedItems: [RecognizedItem],
            allItems: [RecognizedItem]
        ) {
            guard let item = addedItems.first else { return }
            finish(item)
        }

        func dataScanner(
            _ dataScanner: DataScannerViewController,
            didTapOn item: RecognizedItem
        ) {
            finish(item)
        }

        func dataScanner(
            _ dataScanner: DataScannerViewController,
            becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable
        ) {
            if !finished { unavailable() }
        }

        private func finish(
            _ item: RecognizedItem
        ) {
            guard !finished,
                  case .barcode(let barcode) = item,
                  let payload = barcode.payloadStringValue else { return }
            finished = true
            stop()
            onScanned(payload)
        }
    }
}

/// Starts the camera once its view is on screen. A start can be refused for a moment, for example right after
/// camera access is first granted, so it is tried again before the sheet says the camera did not start.
final class QRCodeScannerController: UIViewController {
    private let scanner: DataScannerViewController
    private let notice = UILabel()
    private var starting: Task<Void, Never>?
    private var restarts = QRCodeScannerStart.Restarts()

    init(scanner: DataScannerViewController) {
        self.scanner = scanner
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        addChild(scanner)
        scanner.view.frame = view.bounds
        scanner.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(scanner.view)
        scanner.didMove(toParent: self)
        notice.text = "The camera did not start. Close this and try again."
        notice.font = .preferredFont(forTextStyle: .body)
        notice.adjustsFontForContentSizeCategory = true
        notice.textColor = .white
        notice.textAlignment = .center
        notice.numberOfLines = 0
        notice.isHidden = true
        notice.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(notice)
        NSLayoutConstraint.activate([
            notice.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            notice.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            notice.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor)
        ])
        NotificationCenter.default.addObserver(self, selector: #selector(resume),
                                               name: UIApplication.didBecomeActiveNotification, object: nil)
    }

    /// Back from another app or a call: the camera may have stopped, and the view does not appear again.
    @objc private func resume() {
        guard !restarts.stopped, viewIfLoaded?.window != nil else { return }
        restarts = QRCodeScannerStart.Restarts()
        start()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        start()
    }

    /// The camera stopped by itself. A start already under way covers it.
    func restart() {
        guard starting == nil else { return }
        // It may still report that it is scanning, and a start would then do nothing.
        scanner.stopScanning()
        if restarts.allow() { start() } else { notice.isHidden = false }
    }

    private func start() {
        guard starting == nil, !restarts.stopped else { return }
        starting = Task { [weak self] in
            let started = await QRCodeScannerStart.run {
                guard let scanner = self?.scanner else { return true }
                if !scanner.isScanning { try scanner.startScanning() }
                return scanner.isScanning
            }
            guard !Task.isCancelled else { return }
            self?.starting = nil
            self?.notice.isHidden = started
        }
    }

    /// For good: a retry still waiting must not turn the camera on again after a scan or a dismissal.
    func stop() {
        restarts.stopped = true
        starting?.cancel()
        scanner.stopScanning()
    }
}

@MainActor
enum QRCodeScannerStart {
    /// How often a camera that keeps stopping is started again before the scanner says so.
    struct Restarts {
        var stopped = false
        private var left = 3
        mutating func allow() -> Bool {
            guard !stopped, left > 0 else { return false }
            left -= 1
            return true
        }
    }

    /// Whether the camera started within `attempts` tries, about four seconds with the defaults.
    static func run(attempts: Int = 16, pause: Duration = .milliseconds(250),
                    start: () throws -> Bool) async -> Bool {
        for attempt in 1...attempts {
            if Task.isCancelled { return false }
            if (try? start()) == true { return true }
            if attempt < attempts { try? await Task.sleep(for: pause) }
        }
        return false
    }
}
#endif

struct LoginView: View {
    @EnvironmentObject var model: AppModel
    @Environment(\.scenePhase) private var scenePhase
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    #endif
    @StateObject private var deviceSignIn = DeviceSignInController()
    @State private var username = ""
    @State private var password = ""

    private var sideBySide: Bool {
        #if os(tvOS)
        return true
        #else
        return horizontalSizeClass == .regular
        #endif
    }

    private struct DeviceSignInRun: Equatable {
        let foreground: Bool
        let attempt: Int
    }

    var body: some View {
        let run = DeviceSignInRun(foreground: scenePhase != .background, attempt: deviceSignIn.attempt)
        screen
            .onAppear { if username.isEmpty { username = model.username ?? "" } }
            // Cancelled when this screen goes away (a password sign-in
            // included) and while the app is in the background.
            .task(id: run) {
                guard run.foreground else { return }
                await deviceSignIn.run(model: model)
            }
    }

    @ViewBuilder
    private var screen: some View {
        #if os(tvOS)
        scaffold
        #else
        // The code sits under the form on a phone, which then needs to scroll.
        GeometryReader { proxy in
            ScrollView {
                scaffold.frame(minHeight: proxy.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
        #endif
    }

    private var scaffold: some View {
        AuthScaffold(subtitle: model.serverName ?? model.origin, error: model.authError, showReport: false,
                     identityOrigin: model.origin, maxWidth: sideBySide ? 960 : 460) {
            // One layout that changes axis, so neither a rotation nor the
            // panel arriving rebuilds the fields or moves focus off them.
            let layout = sideBySide
                ? AnyLayout(HStackLayout(alignment: .center, spacing: panelSpacing))
                : AnyLayout(VStackLayout(spacing: 24))
            layout {
                form
                    .frame(maxWidth: 400)
                    .deviceSignInFocusSection()
                if deviceSignIn.state != .hidden {
                    DeviceSignInPanel(controller: deviceSignIn)
                        .deviceSignInFocusSection()
                }
            }
        }
    }

    private var panelSpacing: CGFloat {
        #if os(tvOS)
        return 80
        #else
        return 32
        #endif
    }

    private var form: some View {
        VStack(spacing: 16) {
            TextField("Username", text: $username)
                .plurxFieldStyle()
                .font(.system(.body, design: .monospaced))
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                #endif

            SecureField("Password", text: $password)
                .plurxFieldStyle()
                .font(.system(.body, design: .monospaced))
                .onSubmit { signIn() }

            PrimaryButton(title: "Sign in", busy: model.busy, disabled: username.isEmpty || password.isEmpty) { signIn() }

            Button("Use a different server") { model.changeServer() }
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                #else
                .font(.system(.caption, design: .monospaced))
                .foregroundColor(Palette.muted)
                .buttonStyle(.plain)
                #endif
        }
    }

    private func signIn() { Task { await model.login(username, password) } }
}

private extension View {
    /// Lets the remote move across to a button beside the form.
    @ViewBuilder
    func deviceSignInFocusSection() -> some View {
        #if os(tvOS)
        focusSection()
        #else
        self
        #endif
    }
}

/// A saved token is still valid until the server explicitly rejects it. A
/// timeout, unavailable route, or local-network permission problem belongs on
/// a reconnect screen—not on a username/password form.
struct ReconnectView: View {
    @EnvironmentObject var model: AppModel

    var body: some View {
        AuthScaffold(subtitle: model.serverName ?? model.origin, error: model.authError, identityOrigin: model.origin) {
            Text("Your sign-in is still saved.")
                .font(.system(.body, design: .rounded))
                .foregroundColor(Palette.onBg.opacity(0.82))

            PrimaryButton(title: "Try again", busy: model.busy) {
                Task { await model.retrySavedSession() }
            }

            Button("Use a different server") { model.changeServer() }
                #if os(tvOS)
                .buttonStyle(TVReadableButtonStyle(prominent: false))
                #else
                .font(.system(.caption, design: .monospaced))
                .foregroundColor(Palette.muted)
                .buttonStyle(.plain)
                #endif
        }
    }
}
