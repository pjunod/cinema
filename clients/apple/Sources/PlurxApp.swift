import SwiftUI

#if DEBUG
/// Command-line-only entry point for physical-device acceptance. `devicectl`
/// can supply these defaults when it launches a signed debug build, so the
/// test rig does not need a person to navigate the app or time remote presses.
struct PlaybackAcceptanceLaunch: Equatable {
    /// Read the launch argument itself. A saved `plurx.origin` must never make
    /// an acceptance run appear to have used the shaping proxy.
    let requestedOrigin: String
    let itemId: Int
    let fileId: Int
    let startMs: Int
    let durationMs: Int
    let title: String
    let height: Int?
    let probesEnabled: Bool

    static func current(
        defaults: UserDefaults = .standard,
        arguments: [String] = ProcessInfo.processInfo.arguments
    ) -> Self? {
        let fileId = integer("plurx.acceptance.fileId", defaults: defaults, arguments: arguments)
        guard fileId > 0 else { return nil }
        let height = integer("plurx.acceptance.height", defaults: defaults, arguments: arguments)
        return Self(
            requestedOrigin: originArgument(arguments) ?? "",
            itemId: max(0, integer("plurx.acceptance.itemId", defaults: defaults, arguments: arguments)),
            fileId: fileId,
            startMs: max(0, integer("plurx.acceptance.startMs", defaults: defaults, arguments: arguments)),
            durationMs: max(0, integer("plurx.acceptance.durationMs", defaults: defaults, arguments: arguments)),
            title: defaults.string(forKey: "plurx.acceptance.title") ?? "Playback acceptance",
            height: height > 0 ? height : nil,
            probesEnabled: defaults.bool(forKey: "plurx.acceptance.probe")
        )
    }

    /// The defaults argument domain can truncate a decimal launch ID. Read
    /// explicit integer arguments directly, retaining the full platform Int.
    /// Invalid explicit values never fall back to a saved or truncated value.
    private static func integer(_ key: String, defaults: UserDefaults, arguments: [String]) -> Int {
        guard let index = arguments.firstIndex(of: "-" + key) else {
            return defaults.integer(forKey: key)
        }
        guard arguments.indices.contains(index + 1) else { return 0 }
        return Int(arguments[index + 1]) ?? 0
    }

    private static func originArgument(_ arguments: [String]) -> String? {
        guard let flag = arguments.firstIndex(of: "-plurx.origin"),
              arguments.indices.contains(flag + 1)
        else { return nil }
        return Session.canonicalOrigin(arguments[flag + 1])
    }

    func matchesActiveOrigins(model: String, session: String) -> Bool {
        !requestedOrigin.isEmpty
            && Session.canonicalOrigin(model) == requestedOrigin
            && Session.canonicalOrigin(session) == requestedOrigin
    }
}
#endif

@main
struct PlurxApp: App {
    #if os(iOS)
    @UIApplicationDelegateAdaptor(OfflineAppDelegate.self) private var appDelegate
    #endif
    @StateObject private var model = AppModel(startServices: true)
    @StateObject private var remoteNavigation = RemoteNavigationCoordinator()
    @StateObject private var remotePlayback = RemotePlaybackAdapter()
    @StateObject private var remoteClient = RemoteClientModel()
    @StateObject private var invitations = InvitationClientModel()
    #if os(tvOS)
    @StateObject private var remotePhysical = RemotePhysicalInputObserver()
    #endif

    var body: some Scene {
        WindowGroup {
            AppRootView()
                .environmentObject(model)
                .environmentObject(remoteNavigation)
                .environmentObject(remotePlayback)
                .environmentObject(remoteClient)
                .environmentObject(invitations)
                .background(RemotePresentationProbe(navigation: remoteNavigation))
                #if os(tvOS)
                .onAppear { remotePhysical.start { remotePlayback.physicalInput(); remoteNavigation.physicalInput() } }
                #endif
                .onAppear { ScreenCapture.shared.start() }
                .preferredColorScheme(model.appearance.preferredColorScheme)
                .fontDesign(model.theme.fontDesign)
                .environment(\.viewerTheme, model.theme)
                .tint(Palette.tint)
        }
    }
}

/// Navigation targets shared by each top-level tab's navigation stack.
enum Route: Hashable {
    case collection(LibraryCollection)
    case item(Int)
    case sharedLibraries
    case sharedLibrary(SharedLibraryRow, parent: SharedPlaybackReference?, title: String?)
    case sharedItem(SharedPlaybackReference, SharedLibraryRow)
    /// A top-level page opened over the current one (Recordings, Downloads or
    /// Settings from Encore's profile button), so Back returns to it.
    case page(HomeTab)
    /// A custom Home row's "see all" listing, opened from its shortcut.
    case customRow(Int, title: String)
}

struct RootView: View {
    @EnvironmentObject var model: AppModel
    @EnvironmentObject private var remoteNavigation: RemoteNavigationCoordinator
    @EnvironmentObject private var remotePlayback: RemotePlaybackAdapter
    @EnvironmentObject private var remoteClient: RemoteClientModel
    @EnvironmentObject private var invitations: InvitationClientModel
    @AppStorage("plurx.cinemaRemote") private var remoteEnabled = false
    @Environment(\.scenePhase) private var scenePhase
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    #endif
    #if os(tvOS)
    @State private var homeIdentity = UUID()
    #endif
    #if os(iOS)
    @State private var invitationRecoveryPresented = false
    @State private var pendingInvitationHandoff: InvitationTapHandoff?
    @State private var invitationForegroundPresented = false
    @StateObject private var nearbySignIn = DeviceSignInNearbyController()
    @AppStorage(DeviceSignInNearbyController.enabledKey) private var nearbySignInOffers = true
    @ObservedObject private var downloads = OfflineDownloadManager.shared
    @ObservedObject private var bookDownloads = OfflineBookManager.shared
    #endif
    #if DEBUG
    private let playbackAcceptance = PlaybackAcceptanceLaunch.current()
    #endif

    var body: some View {
        ZStack {
            Palette.bg.ignoresSafeArea()
            switch model.phase {
            case .loading:
                #if os(iOS)
                if downloads.items.isEmpty && bookDownloads.books.isEmpty {
                    ProgressView().tint(Palette.accent)
                } else {
                    // Keep Downloads inside the shared shell. A durable failed
                    // row must not hide Home's session-recovery controls.
                    HomeView(initialTab: HomeLayoutPolicy.offlineLaunchTab)
                }
                #else
                ProgressView().tint(Palette.accent)
                #endif
            case .needServer:
                ConnectView(discovery: model.discovery)
            case .needLogin:
                LoginView()
            case .reconnectFailed:
                #if os(iOS)
                if downloads.items.isEmpty && bookDownloads.books.isEmpty {
                    ReconnectView()
                } else {
                    // Start in the local library without making it a dead-end
                    // root when the saved server is still unreachable.
                    HomeView(initialTab: HomeLayoutPolicy.offlineLaunchTab)
                }
                #else
                ReconnectView()
                #endif
            case .ready:
                #if DEBUG
                if let launch = playbackAcceptance {
                    if launch.matchesActiveOrigins(
                        model: model.origin,
                        session: Session.shared.credentials.origin
                    ) {
                        PlayerView(
                            itemId: launch.itemId,
                            fileId: launch.fileId,
                            startMs: launch.startMs,
                            durationMs: launch.durationMs,
                            title: launch.title,
                            initialHeight: launch.height,
                            diagnosticProbesEnabled: launch.probesEnabled
                        )
                    } else {
                        VStack(spacing: 12) {
                            Text("Acceptance playback stopped")
                                .font(.headline)
                            Text("Active server does not match the requested shaping proxy.")
                            Text("Requested: \(launch.requestedOrigin.isEmpty ? "missing or invalid" : launch.requestedOrigin)")
                            Text("Active: \(model.origin)")
                        }
                        .padding()
                        .accessibilityIdentifier("acceptance-origin-mismatch")
                    }
                } else {
                    home
                }
                #else
                home
                #endif
            }
        }
        .onChange(of: model.phase) { _, phase in
            #if os(iOS)
            invitations.configure(active: scenePhase == .active && phase == .ready, remoteEnabled: remoteEnabled)
            if phase != .ready { pendingInvitationHandoff = nil }
            #endif
            if phase != .ready {
                remoteNavigation.resetIdentity()
                Task { await LiveTvPlayerController.shared.stop(clearProfile: true) }
                Task { await LibraryChannelPlayerController.shared.stop() }
            }
        }
        .onChange(of: scenePhase) { _, phase in
            remoteClient.sceneChanged(active: phase == .active, background: phase == .background)
            #if os(iOS)
            invitations.configure(active: phase == .active && model.phase == .ready, remoteEnabled: remoteEnabled)
            if phase != .active { pendingInvitationHandoff = nil }
            #endif
            if phase != .active {
                remoteNavigation.invalidate()
                DiagnosticRecorder.shared.background()
                DiagnosticReportModel.shared.suspend()
            } else { DiagnosticRecorder.shared.record("lifecycle", "state", ["state": .text("foreground")]) }
        }
        #if os(tvOS)
        .onOpenURL { model.openTopShelf($0) }
        .task(id: TopShelfOpening(request: model.topShelfRequest, ready: model.phase == .ready)) {
            await openTopShelfRequest()
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .background { model.refreshTopShelf() }
        }
        #endif
        .diagnosticReportHost()
        .task(id: "\(model.phase)|\(model.diagnosticNamespace)|\(Session.shared.playbackAuthorization.generation)") {
            await DiagnosticReportModel.shared.configure(model: model)
        }
        .remoteRestricted(model.phase != .ready)
        .task(id: remoteLifecycleKey) {
            remoteClient.configure(model: model, navigation: remoteNavigation, playback: remotePlayback,
                                   foreground: scenePhase == .active, background: scenePhase == .background, enabled: remoteEnabled)
            #if os(iOS)
            invitations.configure(active: scenePhase == .active && model.phase == .ready, remoteEnabled: remoteEnabled)
            #endif
        }
        .overlay { RemotePairingApprovalView() }
        .alert("That didn't work", isPresented: Binding(
            get: { model.titleActionError != nil }, set: { if !$0 { model.titleActionError = nil } }
        )) { Button("OK", role: .cancel) { model.titleActionError = nil } }
        message: { Text(model.titleActionError ?? "") }
        #if os(iOS)
        .overlay(alignment: .bottom) {
            VStack {
                if invitations.pendingTapNotice != nil {
                    Button("Review screen invitation") { invitationRecoveryPresented = true }.buttonStyle(.accentProminent)
                }
                if !invitationForegroundPresented { RemoteSuggestionCard() }
                if model.phase == .ready, nearbySignInOffers { DeviceSignInNearbyCard(controller: nearbySignIn)
                    // Clear of the phone's floating tab bar, which this overlay draws over.
                    .padding(.bottom, UIDevice.current.userInterfaceIdiom == .phone && encoreBarClearance == 0 ? 72 : 0) }
            }.padding()
            // Encore's cards sit together above its floating bar.
            .padding(.bottom, encoreBarClearance)
        }
        .task(id: "\(model.phase)|\(model.authenticationEpoch)|\(scenePhase == .active)|\(nearbySignInOffers)") {
            await nearbySignIn.run(model: model, active: scenePhase == .active)
        }
        .sheet(item: $nearbySignIn.claim) { DeviceSignInApprovalView(prompted: $0) }
        .sheet(isPresented: $invitationRecoveryPresented, onDismiss: finishInvitationHandoff) { InvitationTapRecoveryView() }
        .onReceive(NotificationCenter.default.publisher(for: .plurxInvitationForeground)) { _ in invitationForegroundPresented = true }
        .task(id: invitationForegroundPresented) {
            guard invitationForegroundPresented else { return }
            try? await Task.sleep(for: .seconds(8))
            if !Task.isCancelled { invitationForegroundPresented = false }
        }
        .sheet(isPresented: $remoteClient.remotePresented) { RemoteCompanionView() }
        .onChange(of: remoteEnabled) { _, enabled in
            invitations.configure(active: scenePhase == .active && model.phase == .ready, remoteEnabled: enabled)
            if !enabled { pendingInvitationHandoff = nil }
        }
        .onChange(of: invitations.tapReady) { _, _ in
            guard scenePhase == .active, remoteEnabled, model.phase == .ready, let handoff = invitations.prepareTapHandoff() else { return }
            pendingInvitationHandoff = handoff
            if invitationRecoveryPresented { invitationRecoveryPresented = false }
            else { finishInvitationHandoff() }
        }
        #endif
        #if os(iOS)
        .onChange(of: scenePhase) { _, phase in
            guard phase == .active else { return }
            Task { await downloads.resumePendingPreparation() }
            Task { await bookDownloads.syncPendingProgress() }
            mirrorReminders()
        }
        .onChange(of: model.phase) { _, phase in
            guard phase == .ready else { return }
            Task { await downloads.resumePendingPreparation() }
            Task { await bookDownloads.syncPendingProgress() }
            mirrorReminders()
        }
        #endif
    }

    #if os(iOS)
    private var encoreBarClearance: CGFloat {
        guard model.layout == .encore, model.phase == .ready,
              EncoreShellGeometry.usesBottomPill(phone: HomeTab.usesPhoneBar, compact: horizontalSizeClass == .compact) else { return 0 }
        return EncoreShellMetrics.bottomInset
    }
    #endif

    @ViewBuilder private var home: some View {
        #if os(tvOS)
        HomeView().id(homeIdentity)
        #else
        HomeView()
        #endif
    }

    #if os(tvOS)
    private struct TopShelfOpening: Equatable {
        let request: TopShelfLink?
        let ready: Bool
    }

    /// Open the title chosen on the home screen. A cover left open would hide
    /// the title and refuse its player, and a page already showing that title
    /// would not notice being asked to play, so either way Home starts afresh.
    private func openTopShelfRequest() async {
        guard let request = model.topShelfRequest, model.phase == .ready else { return }
        model.titleActionError = nil
        if DiagnosticReportModel.shared.presented { DiagnosticReportModel.shared.close() }
        if remoteNavigation.presentsAnything() || remoteNavigation.paths[.home] == [.item(request.itemId)] {
            // Playback halts at once; telling a slow server must not hold the title.
            Task { await LiveTvPlayerController.shared.stop() }
            Task { await LibraryChannelPlayerController.shared.stop() }
            remoteNavigation.resetIdentity()
            homeIdentity = UUID()
            for _ in 0..<30 {
                try? await Task.sleep(for: .milliseconds(100))
                guard !Task.isCancelled else { return }
                if !remoteNavigation.presentsAnything() { break }
            }
        }
        guard let link = model.takeTopShelfRequest() else { return }
        remoteNavigation.openFromHomeScreen(itemID: link.itemId, plays: link.plays)
    }
    #endif

    private var remoteLifecycleKey: String {
        "\(model.phase)|\(model.origin)|\(model.userId ?? 0)|\(scenePhase)|\(remoteEnabled)|\(invitations.authorizationGeneration)"
    }

    #if os(iOS)
    private func finishInvitationHandoff() {
        defer { pendingInvitationHandoff = nil }
        guard scenePhase == .active, remoteEnabled, model.phase == .ready,
              let handoff = pendingInvitationHandoff, let lookup = invitations.validateTapHandoff(handoff) else { return }
        let existing = remoteClient.devices.first { $0.id == lookup.receiverID }
        remoteClient.select(CinemaRemoteDevice(receiverID: lookup.receiverID, name: existing?.name ?? "Paired screen", platform: existing?.platform ?? "tv", target: lookup.target, available: true, busy: false, paired: true))
    }
    /// Launch and every foreground. The phone's notifications are a mirror of
    /// the server's reminders, and this is the only moment it can be brought
    /// back into line — see `LocalReminders` for what that cannot cover.
    private func mirrorReminders() {
        guard model.phase == .ready else { return }
        let origin = model.origin
        let token = Session.shared.credentials.token
        Task { await LocalReminders.shared.reconcile(origin: origin, token: token) }
    }
    #endif
}
