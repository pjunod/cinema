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

    /// `origin` with a web address's implied port spelled out. A typed server
    /// address with no port means Cinema's own port; a link means the web's.
    var webOrigin: String {
        guard var url = URLComponents(string: origin), url.port == nil,
              url.scheme?.lowercased() == "http" else { return origin }
        url.port = 80
        return url.string ?? origin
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
        /// No code just now; another is asked for shortly.
        case retrying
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
    /// The number to pick on a nearby signed-in device; nil when the server
    /// will not prompt one for this request.
    @Published private(set) var match: Int?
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
        match = nil
        state = .retrying
        attempt += 1
    }

    func run(model: AppModel) async {
        var backoff = 30
        while !Task.isCancelled, model.phase == .needLogin, state != .denied {
            if let request, request.deadline <= Date() || request.link.origin != model.origin {
                self.request = nil
            }
            if request == nil {
                switch await start(model: model) {
                case .started: backoff = 30
                case .stop: return
                case .retry:
                    do { try await sleep(backoff) } catch { return }
                    backoff = min(60, backoff * 2)
                    continue
                }
            }
            guard let current = request else { return }
            do {
                try await sleep(current.interval)
                try Task.checkCancellation()
                let answer = try await model.requireAPI().pollDeviceSignIn(id: current.id, secret: current.secret)
                // A run that `retry` replaced must not touch the new one's
                // state. An approval is the exception: see below.
                if answer.status != "approved" { try Task.checkCancellation() }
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
                if Task.isCancelled { return }
                request = nil
            } catch {
                // A dropped poll is retried until the request's own deadline.
            }
        }
    }

    private enum Started { case started, retry, stop }

    /// `.stop` hides the panel for good (an older server, or one with no
    /// identity to put in the code) or ends a cancelled run. Anything else
    /// that fails is passing: a busy server, a dropped network, a 5xx.
    private func start(model: AppModel) async -> Started {
        let origin = model.origin
        guard let server = model.serverInstanceID, !server.isEmpty else {
            state = .hidden
            return .stop
        }
        do {
            let answer = try await model.requireAPI().startDeviceSignIn(device: Self.deviceLabel)
            guard !Task.isCancelled else { return .stop }
            guard let code = DeviceSignInLink.normalizedCode(answer.code) else {
                state = .retrying
                return .retry
            }
            let link = DeviceSignInLink(origin: origin, code: code, server: server)
            request = Request(id: answer.id, secret: answer.secret, link: link,
                              interval: max(1, answer.interval),
                              deadline: Date().addingTimeInterval(TimeInterval(max(1, answer.expiresIn))))
            match = answer.match
            state = .waiting(link)
            return .started
        } catch {
            if Task.isCancelled || error is CancellationError { return .stop }
            if (error as? APIError)?.httpStatus == 404 {
                state = .hidden
                return .stop
            }
            state = .retrying
            return .retry
        }
    }
}

/// The approver's duty to a request it claimed and then walked away from:
/// decline it, so the other device is not left saying "Confirm on your other
/// device" until the request expires.
@MainActor
final class DeviceSignInAbandonment {
    typealias Decline = @Sendable () async throws -> Void

    private var undecided: Decline?
    private var closed = false

    /// A claim answered, or an answer to it failed and it is open again. It
    /// may arrive after the sheet has gone.
    func claimed(decline: @escaping Decline) {
        undecided = decline
        if closed { close() }
    }

    /// An answer is on its way (or the request is gone): nothing left to do.
    func answering() { undecided = nil }

    func opened() { closed = false }

    /// Best effort and never awaited, so dismissal is not held up.
    func close() {
        closed = true
        guard let decline = undecided else { return }
        undecided = nil
        Task { try? await decline() }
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

#if !os(tvOS)
/// The signed-in side of the nearby prompt: asks which devices on this home
/// network are waiting, offers one at a time, and claims it when the person
/// picks its number. The root view runs it only while the scene is active.
@MainActor
final class DeviceSignInNearbyController: ObservableObject {
    /// The settings toggle; on unless it was turned off.
    static let enabledKey = "plurx.nearbySignInOffers"
    /// When "Not me" stops hiding the card, in seconds since 1970.
    static let mutedUntilKey = "plurx.nearbySignInMutedUntil"
    static let muteSeconds: TimeInterval = 600
    static let wrongNumber = "That number didn't match. Scan the code on that device instead."

    /// The one request the card asks about.
    @Published private(set) var offer: DeviceSignInNearbyRequest?
    /// What the card says instead, for a few seconds, after a refused pick.
    @Published private(set) var notice: String?
    /// A right pick. The approval sheet is up while this is set.
    @Published var claim: DeviceSignInClaim?
    @Published private(set) var busy = false

    private let defaults: UserDefaults
    private let now: () -> Date
    private let sleep: (Int) async throws -> Void
    private var owner: UInt64?
    /// The last listing, so the next one can follow without waiting for a poll.
    private var listed: [DeviceSignInNearbyRequest] = []
    /// Requests picked, refused or turned away; never offered again while the
    /// app runs, whoever signs in.
    private var spent: Set<String> = []

    init(defaults: UserDefaults = .standard,
         now: @escaping () -> Date = Date.init,
         sleep: @escaping (Int) async throws -> Void = { try await Task.sleep(for: .seconds($0)) }) {
        self.defaults = defaults
        self.now = now
        self.sleep = sleep
    }

    private var enabled: Bool { defaults.object(forKey: Self.enabledKey) as? Bool ?? true }

    /// Seconds of "Not me" left. A stamp further out than the window itself is
    /// a changed clock, not a longer wish.
    var muteRemaining: TimeInterval {
        let left = defaults.double(forKey: Self.mutedUntilKey) - now().timeIntervalSince1970
        return left > 0 && left <= Self.muteSeconds ? left : 0
    }

    /// Retires this request alone and moves to the next. Only turning away the
    /// last one hides the card for a while.
    func notMe() {
        guard let turnedAway = offer else { return }
        spent.insert(turnedAway.id)
        offer = nil
        advance()
        if offer == nil {
            defaults.set(now().timeIntervalSince1970 + Self.muteSeconds, forKey: Self.mutedUntilKey)
        }
    }

    func dismissNotice() {
        notice = nil
        advance()
    }

    private func forget() {
        offer = nil
        listed = []
    }

    private func advance() {
        guard !busy, claim == nil, notice == nil, muteRemaining == 0 else { return }
        let open = listed.filter { !spent.contains($0.id) }
        offer = open.first(where: { $0.id == offer?.id }) ?? open.first
    }

    /// Everything here belongs to one sign-in.
    private func adopt(_ epoch: UInt64) {
        guard owner != epoch else { return }
        owner = epoch
        forget()
        notice = nil
        claim = nil
        busy = false
    }

    /// Polls until the server says to stop, this sign-in ends or the task is
    /// cancelled. The next activation of the scene runs it again.
    func run(model: AppModel, active: Bool) async {
        adopt(model.authenticationEpoch)
        forget()
        if model.phase != .ready {
            claim = nil
            notice = nil
            return
        }
        let epoch = model.authenticationEpoch
        var interval = 30
        while active, enabled, !Task.isCancelled, model.phase == .ready, model.authenticationEpoch == epoch {
            let muted = muteRemaining
            if muted > 0 {
                do { try await sleep(max(1, min(60, Int(muted.rounded(.up))))) } catch { return }
                continue
            }
            do {
                let list = try await model.requireAPI().nearbyDeviceSignIns()
                guard !Task.isCancelled, model.authenticationEpoch == epoch else { return }
                show(list.requests)
                guard let after = list.pollAfter else {
                    forget()
                    return
                }
                interval = max(1, after)
            } catch {
                guard !Task.isCancelled, model.authenticationEpoch == epoch else { return }
                if let status = (error as? APIError)?.httpStatus, status == 401 || status == 404 {
                    forget()
                    return
                }
            }
            do { try await sleep(interval) } catch { return }
        }
    }

    /// One card at a time: the one already up stays while the server still
    /// lists it, and nothing replaces it mid-answer.
    private func show(_ requests: [DeviceSignInNearbyRequest]) {
        listed = requests
        advance()
    }

    func pick(_ number: Int, model: AppModel) async {
        guard let request = offer, !busy, model.phase == .ready else { return }
        adopt(model.authenticationEpoch)
        guard offer != nil else { return }
        let epoch = model.authenticationEpoch
        let api = model.requireAPI()
        busy = true
        do {
            let found = try await api.claimNearbyDeviceSignIn(id: request.id, number: number)
            guard model.authenticationEpoch == epoch, model.phase == .ready else {
                // Claimed for a session that has since ended: give it back.
                try? await api.denyDeviceSignIn(id: found.id)
                return
            }
            busy = false
            spent.insert(request.id)
            offer = nil
            claim = found
        } catch {
            guard model.authenticationEpoch == epoch else { return }
            busy = false
            offer = nil
            let failure = error as? APIError
            if failure?.refusalCode == "sign_in_match_wrong" {
                spent.insert(request.id)
                notice = Self.wrongNumber
            } else if failure?.httpStatus == 401, model.noteAuthFailure(error) {
                return
            } else {
                if failure?.httpStatus == 404 { spent.insert(request.id) }
                notice = DeviceSignInRefusal.message(for: error, step: failure?.httpStatus == 404 ? .decide : .claim)
            }
        }
    }
}
#endif
