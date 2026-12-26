import SwiftUI
#if os(iOS)
import VisionKit
#endif

/// The new device's offer beside the password form. The only thing here that
/// takes focus is the button for a new code, and it arrives after the form has
/// focus.
struct DeviceSignInPanel: View {
    @ObservedObject var controller: DeviceSignInController

    private var codeSize: CGFloat {
        #if os(tvOS)
        return 44
        #else
        return 28
        #endif
    }

    private var qrSide: CGFloat {
        #if os(tvOS)
        return 280
        #else
        return 180
        #endif
    }

    private var width: CGFloat {
        #if os(tvOS)
        return 440
        #else
        return 260
        #endif
    }

    var body: some View {
        VStack(spacing: 12) {
            Text("Sign in with another device")
                .font(.headline)
                .foregroundColor(Palette.onBg)
                .multilineTextAlignment(.center)
            switch controller.state {
            case .hidden:
                EmptyView()
            case .retrying:
                Text("Getting a sign-in code…")
                    .font(.callout)
                    .foregroundColor(Palette.muted)
                    .multilineTextAlignment(.center)
            case .waiting(let link):
                code(link)
                if let match = controller.match {
                    matchLine(match)
                }
                Text("Open Cinema on a device that's signed in, go to Settings > Account > Sign in another device, and scan this code")
                    .font(.caption)
                    .foregroundColor(Palette.muted)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
            case .scanned(let link):
                code(link)
                Label("Confirm on your other device", systemImage: "checkmark.circle")
                    .font(.callout.weight(.semibold))
                    .foregroundColor(Palette.accent)
                    .multilineTextAlignment(.center)
                newCodeButton
            case .denied:
                Text("The sign-in was declined on your other device.")
                    .font(.callout)
                    .foregroundColor(Palette.muted)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
                newCodeButton
            }
        }
        .frame(maxWidth: width)
    }

    private var matchSize: CGFloat {
        #if os(tvOS)
        return 64
        #else
        return 34
        #endif
    }

    private func matchLine(_ match: Int) -> some View {
        let number = Text(verbatim: String(match))
            .font(.system(size: matchSize, weight: .heavy, design: .rounded))
            .foregroundColor(Palette.accent)
        return Text("If another device asks, choose \(number)")
            .font(.callout.weight(.semibold))
            .foregroundColor(Palette.onBg)
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityIdentifier("device-sign-in-match")
    }

    private var newCodeButton: some View {
        Button("Get a new code") { controller.retry() }
            #if os(tvOS)
            .buttonStyle(TVReadableButtonStyle(prominent: false))
            #else
            .buttonStyle(.bordered)
            .tint(Palette.accent)
            #endif
    }

    @ViewBuilder
    private func code(_ link: DeviceSignInLink) -> some View {
        if let image = QRCodeImage.make(link.payload) {
            Image(uiImage: image)
                .interpolation(.none)
                .resizable()
                .scaledToFit()
                .frame(width: qrSide, height: qrSide)
                // A scanner needs a light quiet zone on a dark theme.
                .padding(16)
                .background(Color.white, in: RoundedRectangle(cornerRadius: 10))
                .accessibilityLabel("Sign-in QR code")
        }
        Text(verbatim: DeviceSignInLink.displayCode(link.code))
            .font(.system(size: codeSize, weight: .bold, design: .monospaced))
            .foregroundColor(Palette.onBg)
            .accessibilityIdentifier("device-sign-in-code")
    }
}

#if os(iOS)
/// Settings > Account > Sign in another device.
struct DeviceSignInApprovalRow: View {
    @State private var presented = false
    @AppStorage(DeviceSignInNearbyController.enabledKey) private var offersNearby = true

    var body: some View {
        Button("Sign in another device") { presented = true }
            .accessibilityIdentifier("settings-sign-in-device")
            .sheet(isPresented: $presented) { DeviceSignInApprovalView() }
        Toggle("Offer to sign in nearby devices", isOn: $offersNearby)
            .accessibilityIdentifier("settings-nearby-sign-in")
    }
}

/// The root view's question about a device waiting on this home network. It
/// looks like the remote suggestion beside it.
struct DeviceSignInNearbyCard: View {
    @ObservedObject var controller: DeviceSignInNearbyController
    @EnvironmentObject private var model: AppModel

    var body: some View {
        if let notice = controller.notice {
            card {
                Text(verbatim: notice)
                    .multilineTextAlignment(.center)
            }
            .task(id: notice) {
                try? await Task.sleep(for: .seconds(6))
                if !Task.isCancelled { controller.dismissNotice() }
            }
        } else if let offer = controller.offer {
            card {
                let device = offer.device.flatMap { $0.isEmpty ? nil : $0 } ?? "another device"
                Text(verbatim: "Signing in on \(device)?").font(.headline)
                Text("Pick the number shown on that device.").font(.subheadline)
                HStack(spacing: 12) {
                    ForEach(offer.choices, id: \.self) { number in
                        Button {
                            Task { await controller.pick(number, model: model) }
                        } label: {
                            Text(verbatim: String(number))
                                .font(.title2.weight(.bold).monospacedDigit())
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.bordered)
                    }
                }
                Button("Not me") { controller.notMe() }
            }
            .disabled(controller.busy)
        }
    }

    private func card<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        VStack(spacing: 10, content: content)
            .padding()
            .frame(maxWidth: 360)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 14))
    }
}

/// The approver: find the request by camera or typed code, see which device is
/// asking, and answer it.
struct DeviceSignInApprovalView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var typed = ""
    @State private var claim: DeviceSignInClaim?
    @State private var outcome: String?
    @State private var message: String?
    @State private var busy = false
    @State private var scanning = false
    @State private var abandonment = DeviceSignInAbandonment()
    /// A claim the nearby prompt already made; it opens at the approval step.
    var prompted: DeviceSignInClaim?
    @State private var adopted = false

    var body: some View {
        NavigationStack {
            Form {
                if let outcome {
                    Section {
                        Label { Text(verbatim: outcome) } icon: { Image(systemName: "checkmark.circle") }
                        Button("Done") { dismiss() }
                    }
                } else if let claim {
                    confirmation(claim)
                } else {
                    entry
                }
                if let message {
                    Section { Text(verbatim: message).foregroundColor(Palette.accent) }
                }
            }
            .navigationTitle("Sign in another device")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    if outcome == nil { Button("Cancel") { dismiss() } }
                }
            }
        }
        // Cancel and swipe-down both end here.
        .onAppear {
            abandonment.opened()
            guard let prompted, !adopted else { return }
            adopted = true
            claim = prompted
            let api = model.requireAPI()
            abandonment.claimed(decline: { try await api.denyDeviceSignIn(id: prompted.id) })
        }
        .onDisappear { abandonment.close() }
        .sheet(isPresented: $scanning) {
            QRCodeScannerView { payload in
                scanning = false
                scanned(payload)
            }
            .ignoresSafeArea()
        }
    }

    @ViewBuilder
    private var entry: some View {
        if DataScannerViewController.isSupported {
            Section {
                Button {
                    if DataScannerViewController.isAvailable {
                        message = nil
                        scanning = true
                    } else {
                        message = "Camera scanning is unavailable. Check Camera access in Settings, or type the code."
                    }
                } label: {
                    Label("Scan QR code", systemImage: "qrcode.viewfinder")
                }
                .disabled(busy)
            }
        }
        Section {
            TextField("XXXX-XXXX", text: $typed)
                .font(.system(.title3, design: .monospaced))
                .textInputAutocapitalization(.characters)
                .autocorrectionDisabled()
                .onSubmit { submit() }
            Button("Continue") { submit() }
                .disabled(busy || DeviceSignInLink.normalizedCode(typed) == nil)
        } header: {
            Text(DataScannerViewController.isSupported ? "Or type the code" : "Type the code")
        } footer: {
            Text("The other device shows the code on its sign-in screen.")
        }
    }

    @ViewBuilder
    private func confirmation(_ claim: DeviceSignInClaim) -> some View {
        let device = claim.device.flatMap { $0.isEmpty ? nil : $0 } ?? "this device"
        Section {
            Text(verbatim: "Sign in \(device)?").font(.title3.bold())
            LabeledContent("Device", value: device)
            LabeledContent("Address", value: claim.address ?? "Unknown")
            if !claim.sameNetwork {
                Label("This device is on a different network. Approve only a device that is in front of you.",
                      systemImage: "exclamationmark.triangle.fill")
                    .font(.body.weight(.semibold))
                    .foregroundColor(.orange)
            }
        } footer: {
            Text("It will be signed in to your account.")
        }
        Section {
            Button("Approve") { decide(claim, approve: true) }
                .disabled(busy)
            Button("Don't Approve", role: .destructive) { decide(claim, approve: false) }
                .disabled(busy)
        }
    }

    private func scanned(_ payload: String) {
        guard let link = DeviceSignInLink.parse(payload) else {
            message = "That QR code isn't a Cinema sign-in code."
            return
        }
        if let server = model.serverInstanceID,
           server.caseInsensitiveCompare(link.server) != .orderedSame {
            message = "This code is for a different server"
            return
        }
        look(up: link.code)
    }

    private func submit() {
        guard let code = DeviceSignInLink.normalizedCode(typed) else { return }
        look(up: code)
    }

    private func look(up code: String) {
        guard !busy else { return }
        busy = true
        message = nil
        let api = model.requireAPI()
        Task {
            defer { busy = false }
            do {
                let found = try await api.claimDeviceSignIn(code: code)
                claim = found
                abandonment.claimed(decline: { try await api.denyDeviceSignIn(id: found.id) })
            } catch {
                refused(error, step: .claim)
            }
        }
    }

    private func decide(_ claim: DeviceSignInClaim, approve: Bool) {
        guard !busy else { return }
        busy = true
        message = nil
        let api = model.requireAPI()
        abandonment.answering()
        Task {
            defer { busy = false }
            do {
                if approve {
                    try await api.approveDeviceSignIn(id: claim.id)
                    outcome = "Approved. The other device is signing in."
                } else {
                    try await api.denyDeviceSignIn(id: claim.id)
                    outcome = "Not approved. The other device was not signed in."
                }
            } catch {
                // A request that is gone cannot be answered again.
                if let status = (error as? APIError)?.httpStatus, status == 404 || status == 410 {
                    self.claim = nil
                    typed = ""
                } else {
                    abandonment.claimed(decline: { try await api.denyDeviceSignIn(id: claim.id) })
                }
                refused(error, step: .decide)
            }
        }
    }

    private func refused(_ error: Error, step: DeviceSignInRefusal.Step) {
        // Only 401 ends this sign-in: a 403 here refuses the approval alone.
        if (error as? APIError)?.httpStatus == 401, model.noteAuthFailure(error) { return }
        message = DeviceSignInRefusal.message(for: error, step: step)
    }
}
#endif
