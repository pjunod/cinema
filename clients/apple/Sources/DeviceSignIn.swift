import Foundation
import SwiftUI
import UIKit

/// The QR payload and short code of "sign in with another device"
/// (docs/features/DEVICE-SIGN-IN.md §3 and §4).
struct DeviceSignInLink: Equatable {
    /// The address the new device reached the server on.
    let origin: String
    /// Eight normalized characters.
    let code: String
    /// The server's `instance_id`.
    let server: String

    private static let alphabet = Set("23456789ABCDEFGHJKLMNPQRSTUVWXYZ")
    private static let route = "/link-device?"

    /// What a person typed or a server sent, as the eight characters the
    /// server compares; nil when it cannot be a code.
    static func normalizedCode(_ raw: String) -> String? {
        let code = raw.filter { $0 != "-" && !$0.isWhitespace }.uppercased()
        guard code.count == 8, code.allSatisfy(alphabet.contains) else { return nil }
        return code
    }

    /// `XXXX-XXXX`. Anything that is not a code is shown as it came.
    static func displayCode(_ raw: String) -> String {
        guard let code = normalizedCode(raw) else { return raw }
        return "\(code.prefix(4))-\(code.suffix(4))"
    }

    var payload: String {
        var allowed = CharacterSet.alphanumerics
        allowed.insert(charactersIn: "-._~")
        let encoded = server.addingPercentEncoding(withAllowedCharacters: allowed) ?? server
        return "\(origin)/#\(Self.route)code=\(code)&server=\(encoded)"
    }

    static func parse(_ payload: String) -> DeviceSignInLink? {
        let trimmed = payload.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.utf8.count <= 2_048,
              var url = URLComponents(string: trimmed),
              ["http", "https"].contains(url.scheme?.lowercased() ?? ""),
              url.host?.isEmpty == false,
              url.user == nil, url.password == nil,
              url.path.isEmpty || url.path == "/",
              url.query == nil,
              let fragment = url.percentEncodedFragment,
              fragment.hasPrefix(route) else { return nil }
        var query = URLComponents()
        query.percentEncodedQuery = String(fragment.dropFirst(route.count))
        let items = query.queryItems ?? []
        let value = { (name: String) in items.first(where: { $0.name == name })?.value }
        guard let code = value("code").flatMap(normalizedCode),
              let server = value("server"), !server.isEmpty else { return nil }
        url.path = ""
        url.percentEncodedFragment = nil
        guard let origin = url.string else { return nil }
        return DeviceSignInLink(origin: origin, code: code, server: server)
    }
}

/// The new device's side: asks for a code, waits for someone to approve it,
/// and signs this app in when they do. The sign-in screen owns one and runs it
/// only while it is on screen.
@MainActor
final class DeviceSignInController: ObservableObject {
    enum State: Equatable {
        /// Nothing to offer; the password form is the whole screen.
        case hidden
        case waiting(DeviceSignInLink)
        case scanned(DeviceSignInLink)
        case denied
    }

    private struct Request {
        let id: String
        let secret: String
        let link: DeviceSignInLink
        let interval: Int
        let deadline: Date
    }

    @Published private(set) var state: State = .hidden
    /// Changes when the person asks for a new code, restarting the run.
    @Published private(set) var attempt = 0
    /// Kept across a trip to the background, so coming back does not leave a
    /// trail of live requests against the server's per-address limit.
    private var request: Request?
    private let sleep: (Int) async throws -> Void

    init(sleep: @escaping (Int) async throws -> Void = { try await Task.sleep(for: .seconds($0)) }) {
        self.sleep = sleep
    }

    static var deviceLabel: String {
        #if os(tvOS)
        return "Apple TV"
        #else
        return UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone"
        #endif
    }

    func retry() {
        request = nil
        state = .hidden
        attempt += 1
    }

    func run(model: AppModel) async {
        while !Task.isCancelled, model.phase == .needLogin, state != .denied {
            if let request, request.deadline <= Date() || request.link.origin != model.origin {
                self.request = nil
            }
            if request == nil {
                guard await start(model: model) else { return }
            }
            guard let current = request else { return }
            do {
                try await sleep(current.interval)
                try Task.checkCancellation()
                let answer = try await model.requireAPI().pollDeviceSignIn(id: current.id, secret: current.secret)
                switch answer.status {
                case "approved":
                    request = nil
                    // The token is handed out once, so it is adopted even if
                    // this run was just cancelled, unless the screen moved on.
                    guard let token = answer.token, let user = answer.user,
                          model.phase == .needLogin, model.origin == current.link.origin,
                          model.serverInstanceID == current.link.server else { return }
                    // Unstructured: signing in removes the screen whose task
                    // this is, and that must not cancel the sign-in.
                    await Task { await model.completeDeviceSignIn(LoginResponse(token: token, user: user)) }.value
                    return
                case "scanned": state = .scanned(current.link)
                case "pending": state = .waiting(current.link)
                case "denied":
                    request = nil
                    state = .denied
                case "expired": request = nil
                default: break
                }
            } catch is CancellationError {
                return
            } catch let error as APIError where error.httpStatus == 404 {
                request = nil
            } catch {
                // A dropped poll is retried until the request's own deadline.
            }
        }
    }

    /// False when there is no code to show: an older server, a refusal, no
    /// network, or a run that was cancelled.
    private func start(model: AppModel) async -> Bool {
        let origin = model.origin
        guard let server = model.serverInstanceID, !server.isEmpty else {
            state = .hidden
            return false
        }
        do {
            let answer = try await model.requireAPI().startDeviceSignIn(device: Self.deviceLabel)
            guard !Task.isCancelled, let code = DeviceSignInLink.normalizedCode(answer.code) else { return false }
            let link = DeviceSignInLink(origin: origin, code: code, server: server)
            request = Request(id: answer.id, secret: answer.secret, link: link,
                              interval: max(1, answer.interval),
                              deadline: Date().addingTimeInterval(TimeInterval(max(1, answer.expiresIn))))
            state = .waiting(link)
            return true
        } catch {
            if !Task.isCancelled { state = .hidden }
            return false
        }
    }
}

/// The approver's plain words for a refusal.
enum DeviceSignInRefusal {
    enum Step { case claim, decide }

    static func message(for error: Error, step: Step) -> String {
        let gone = "That sign-in request expired or was already answered. Get a new code on the other device."
        guard let api = error as? APIError else { return error.localizedDescription }
        switch (api.refusalCode, api.httpStatus) {
        case ("sign_in_code_unknown", _):
            return "No device is waiting with that code. Check it, or get a new one on the other device."
        case ("sign_in_code_backoff", _), (_, 429):
            return "Too many wrong codes. Wait a few minutes and try again."
        case ("sign_in_request_gone", _), (_, 410):
            return gone
        case (_, 404):
            return step == .decide ? gone : "This server can't sign in another device yet. Update the server."
        case (_, 403):
            return "This sign-in can't approve another device. Sign out, sign in again and retry."
        default:
            return api.localizedDescription
        }
    }
}
