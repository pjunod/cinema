import AVFoundation
import Darwin
import Foundation
#if os(iOS)
import PDFKit
#endif
import SwiftUI
import UIKit
import XCTest
@testable import plurx

extension AppleClientTests {
    func testLibraryPrefetchUsesMeasuredAdaptiveColumns() {
        XCTAssertEqual(LibraryGridPrefetch.columns(width: 320, minimumWidth: 100, spacing: 10), 3)
        XCTAssertEqual(LibraryGridPrefetch.columns(width: 768, minimumWidth: 160, spacing: 18), 4)
        XCTAssertEqual(LibraryGridPrefetch.columns(width: 80, minimumWidth: 100, spacing: 18), 1)
        XCTAssertEqual(LibraryGridPrefetch.columns(width: .nan, minimumWidth: 100, spacing: 18), 1)
    }

    func testLibraryPrefetchIncludesVisibleCardAndTwoRowsAtExclusiveBoundary() {
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: 0, columns: 3), 7)
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: 199, columns: 4), 208)
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: 197, columns: 1), 200)
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: 19, columns: 1), 22)
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: 19, columns: 8), 36)
    }

    func testLibraryPrefetchEmptyAndOverflowBoundariesStaySafe() {
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: -1, columns: 4), 0)
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: 19, columns: 0), 0)
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: .max, columns: 4), .max)
        XCTAssertEqual(LibraryGridPrefetch.exclusiveCount(lastVisibleIndex: 0, columns: .max), .max)
    }
}

#if os(iOS)
private final class PDFReaderURLProtocol: URLProtocol {
    static var body = Data()
    static var statusCode = 200

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let response = HTTPURLResponse(
            url: request.url!,
            statusCode: Self.statusCode,
            httpVersion: "HTTP/1.1",
            headerFields: ["Content-Type": "application/pdf"]
        )!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Self.body)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}
#endif

private final class PeakTestTokenStore: TokenStoring {
    func read() -> String? { nil }
    func write(_ token: String) -> Bool { true }
    func clear() {}
}

/// Records each POSTed `/decision` body and answers with the smallest valid decision.
private final class DecisionCaptureHTTP: URLProtocol {
    static let progressReported = Notification.Name("DecisionCaptureHTTP.progressReported")
    static var bodies: [Data] = []

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard request.httpMethod == "POST", request.url?.lastPathComponent == "decision" else {
            let progress = request.httpMethod == "POST" && request.url?.path == "/api/v1/items/1/progress"
            let response = HTTPURLResponse(url: request.url!, statusCode: progress ? 204 : 404,
                                           httpVersion: "HTTP/1.1", headerFields: nil)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocolDidFinishLoading(self)
            if progress { NotificationCenter.default.post(name: Self.progressReported, object: nil) }
            return
        }
        var body = request.httpBody ?? Data()
        if let stream = request.httpBodyStream {
            stream.open()
            var buffer = [UInt8](repeating: 0, count: 4096)
            while true {
                let count = stream.read(&buffer, maxLength: buffer.count)
                if count <= 0 { break }
                body.append(contentsOf: buffer.prefix(count))
            }
            stream.close()
        }
        Self.bodies.append(body)
        let reject = request.url?.host == "retry.peak.test" && Self.bodies.count == 1
        let response = HTTPURLResponse(url: request.url!, statusCode: reject ? 422 : 200, httpVersion: "HTTP/1.1",
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        let answer = reject ? #"{"error":"decision refused for test"}"#
            : #"{"file_id":1,"method":"direct_play","play_url":"/stream"}"#
        client?.urlProtocol(self, didLoad: Data(answer.utf8))
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

private final class DecisionCaptureTransport {
    let session: URLSession

    init() {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [DecisionCaptureHTTP.self]
        session = URLSession(configuration: configuration)
    }

    // The model retains this fixture while the controller reports its final
    // progress asynchronously. Do not invalidate it in the test's defer.
    deinit { session.finishTasksAndInvalidate() }
}

private struct LayoutWidthPreferenceKey: PreferenceKey {
    static var defaultValue: CGFloat = 0

    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = max(value, nextValue())
    }
}

private struct LayoutFramePreferenceKey: PreferenceKey {
    static var defaultValue: CGRect = .null

    static func reduce(value: inout CGRect, nextValue: () -> CGRect) {
        let next = nextValue()
        value = value.isNull ? next : value.union(next)
    }
}

private struct HeroContentFramePreferenceKey: PreferenceKey {
    static var defaultValue: CGRect = .null

    static func reduce(value: inout CGRect, nextValue: () -> CGRect) {
        let next = nextValue()
        value = value.isNull ? next : value.union(next)
    }
}

private struct NativeAPIContractFixture: Decodable {
    let server: ServerInfo
    let itemDetail: ItemDetail
    let audiobookDetail: ItemDetail
    let page: Page
    let decision: Decision
    /// The control response's `enhancement_status` while an upgrade is pending.
    let controlEnhancementStatus: EnhancementStatus
}

private struct PlayerInputContractFixture: Decodable {
    struct PreviewStep: Decodable {
        let fromRepeat: Int
        let stepSeconds: Double

        enum CodingKeys: String, CodingKey {
            case fromRepeat = "from_repeat"
            case stepSeconds = "step_seconds"
        }
    }

    struct Steps: Decodable {
        let previewAcceleration: [PreviewStep]

        enum CodingKeys: String, CodingKey {
            case previewAcceleration = "preview_acceleration"
        }
    }

    struct Timings: Decodable {
        let hideAfterMs: Int

        enum CodingKeys: String, CodingKey {
            case hideAfterMs = "hide_after_ms"
        }
    }

    // Spelled out rather than decoded with `.convertFromSnakeCase`: that
    // strategy rewrites dictionary KEYS too, so the routing table's inputs
    // arrive as `playPause`/`skipBack`/`tapSurface` and no longer match the
    // contract's raw values — which is the whole point of this fixture.
    struct Watch: Decodable { let routing: [String: [String: [String: [String: [String: String]]]]] }
    let watch: Watch
    let routing: [String: [String: [String: String]]]
    let steps: Steps
    let timings: Timings
    let closeControl: CloseControl

    /// `close_control` is one `notes` string beside one outcome list per
    /// state, so it is decoded by hand: every key that is not `notes` is a
    /// state name.
    struct CloseControl: Decodable {
        let steps: [String: [String]]

        private struct Key: CodingKey {
            let stringValue: String
            var intValue: Int? { nil }
            init?(stringValue: String) { self.stringValue = stringValue }
            init?(intValue: Int) { nil }
        }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: Key.self)
            var steps: [String: [String]] = [:]
            for key in container.allKeys where key.stringValue != "notes" {
                steps[key.stringValue] = try container.decode([String].self, forKey: key)
            }
            self.steps = steps
        }
    }

    enum CodingKeys: String, CodingKey {
        case watch
        case routing
        case steps
        case timings
        case closeControl = "close_control"
    }
}

private struct PlaybackInfoFieldsFixture: Decodable {
    struct Field: Decodable {
        let id: String
        let label: String
        let home: String
        let group: String?
        let appliesTo: [String]
        let summary: [String]?
        let foldsInto: String?
        let subRows: [String]?
        let availableOn: [String]?
    }

    struct Page: Decodable {
        let id: String
        let label: String
        let groups: [String]?
    }

    let pages: [Page]
    let fields: [Field]
    let plannedFields: [Field]
}

/// `tests/playback/playback-surface-contract.json`, decoded literally.
///
/// Spelled out rather than decoded with `.convertFromSnakeCase`: that strategy
/// rewrites dictionary KEYS too, and this fixture keys `classes` and
/// `severity_rank` by name. Explicit keys also keep `class` — a Swift keyword —
/// readable at the one place it appears.
private struct PlaybackSurfaceContractFixture: Decodable {
    /// `true` or `"while_not_presenting"`, or absent for a notice.
    struct Blocking: Decodable, Equatable {
        let isAlways: Bool
        let isWhileNotPresenting: Bool

        init(from decoder: Decoder) throws {
            let container = try decoder.singleValueContainer()
            if let flag = try? container.decode(Bool.self) {
                isAlways = flag
                isWhileNotPresenting = false
                return
            }
            let text = try container.decode(String.self)
            isAlways = false
            isWhileNotPresenting = text == "while_not_presenting"
        }
    }

    struct ClassRule: Decodable {
        let severity: String
        let blocking: Blocking?
        let minMs: Int?
        let timedMs: Int?
        let timerPausedWhileActions: Bool?
        let requiresPlayerStopped: Bool?
        let retiredBy: [String]
        let title: String?
        let defaultActions: [String]?

        enum CodingKeys: String, CodingKey {
            case severity, blocking, title
            case minMs = "min_ms"
            case timedMs = "timed_ms"
            case timerPausedWhileActions = "timer_paused_while_actions"
            case requiresPlayerStopped = "requires_player_stopped"
            case retiredBy = "retired_by"
            case defaultActions = "default_actions"
        }
    }

    struct SourceRow: Decodable {
        struct Requires: Decodable {
            let playerStopped: Bool?

            enum CodingKeys: String, CodingKey {
                case playerStopped = "player_stopped"
            }
        }

        let id: String
        let context: String
        let cls: String?
        let codes: [String]?
        let actions: [String]?
        let requires: Requires?
        let thenWhenStopped: String?
        let carries: [String]?
        let retryable: Bool?
        let retiredBy: [String]?

        enum CodingKeys: String, CodingKey {
            case id, context, codes, actions, requires, carries, retryable
            case cls = "class"
            case thenWhenStopped = "then_when_stopped"
            case retiredBy = "retired_by"
        }
    }

    struct Timings: Decodable {
        let bufferingMinMs: Int
        let holdNoticeMs: Int
        let degradedNoticeMs: Int
        let refusedProgressMs: Int
        let disagreementNoticeMs: Int

        enum CodingKeys: String, CodingKey {
            case bufferingMinMs = "buffering_min_ms"
            case holdNoticeMs = "hold_notice_ms"
            case degradedNoticeMs = "degraded_notice_ms"
            case refusedProgressMs = "refused_progress_ms"
            case disagreementNoticeMs = "disagreement_notice_ms"
        }
    }

    struct InputFailedState: Decodable {
        let classes: [String]
    }

    struct Event: Decodable {
        let t: Int
        let attach: String?
        let retire: String?
        let presenting: Bool?
        let attached: String?
        let hidden: Bool?
        let inert: String?
        let raise: String?
        let context: String?
        let intent: String?
        let playerStopped: Bool?
        let actions: [String]?
        let positionMs: Int?
        let title: String?
        let detail: String?
        let intentSettled: String?
        let intentSuperseded: String?
        let ownerSuccess: String?
        let observationUnavailable: String?
        let observationOwner: String?
        let userAction: String?
        let playbackRequested: Bool?
        let systemPaused: Bool?
        let tick: Bool?

        enum CodingKeys: String, CodingKey {
            case t, attach, retire, presenting, attached, hidden, raise, context, intent
            case actions, title, detail, tick
            case inert = "event"
            case playerStopped = "player_stopped"
            case positionMs = "position_ms"
            case intentSettled = "intent_settled"
            case intentSuperseded = "intent_superseded"
            case ownerSuccess = "owner_success"
            case observationUnavailable = "observation_unavailable"
            case observationOwner = "observation_owner"
            case userAction = "user_action"
            case playbackRequested = "playback_requested"
            case systemPaused = "system_paused"
        }
    }

    struct Expect: Decodable {
        let at: Int
        let surface: String?
        let cls: String?
        let source: String?
        let actions: [String]?
        let title: String?
        let detail: String?
        /// Told apart from "absent" by hand: one case expects a `nil` position
        /// rather than not caring about it.
        let declaresPositionMs: Bool
        let positionMs: Int?
        let inputFailed: Bool?
        let error: String?
        let log: [String]?

        enum CodingKeys: String, CodingKey {
            case at, surface, source, actions, title, detail, error, log
            case cls = "class"
            case positionMs = "position_ms"
            case inputFailed = "input_failed"
        }

        init(from decoder: Decoder) throws {
            let container = try decoder.container(keyedBy: CodingKeys.self)
            at = try container.decode(Int.self, forKey: .at)
            surface = try container.decodeIfPresent(String.self, forKey: .surface)
            cls = try container.decodeIfPresent(String.self, forKey: .cls)
            source = try container.decodeIfPresent(String.self, forKey: .source)
            actions = try container.decodeIfPresent([String].self, forKey: .actions)
            title = try container.decodeIfPresent(String.self, forKey: .title)
            detail = try container.decodeIfPresent(String.self, forKey: .detail)
            declaresPositionMs = container.contains(.positionMs)
            positionMs = try container.decodeIfPresent(Int.self, forKey: .positionMs)
            inputFailed = try container.decodeIfPresent(Bool.self, forKey: .inputFailed)
            error = try container.decodeIfPresent(String.self, forKey: .error)
            log = try container.decodeIfPresent([String].self, forKey: .log)
        }
    }

    struct Case: Decodable {
        let name: String
        let events: [Event]
        let expect: [Expect]
    }

    let classes: [String: ClassRule]
    let sources: [SourceRow]
    let timings: Timings
    let severityRank: [String: Int]
    let actions: [String]
    let contexts: [String]
    let kinds: [String: String]
    let inputFailedState: InputFailedState
    let cases: [Case]

    enum CodingKeys: String, CodingKey {
        case classes, sources, timings, actions, contexts, kinds, cases
        case severityRank = "severity_rank"
        case inputFailedState = "input_failed_state"
    }
}

/// The fixture names media generations and viewer intents `g1` / `i7`; Apple's
/// are Ints (`openGeneration`, `viewerActionEpoch`). First-seen order gives
/// each name a stable Int with the same monotonic shape the controller has —
/// the event is MAPPED to Apple's equivalent, never skipped.
private struct SurfaceIdentityMap {
    /// A generation no event can ever name, for a fixture event that omits
    /// `attached`. Minting a real one there would silently make the event
    /// about `g1` the day a case leaves it out; this makes the event match
    /// nothing, and the runner asserts the omission separately so it fails
    /// loudly rather than passing for the wrong reason.
    static let absent = Int.min

    private var ids: [String: Int] = [:]
    private var next = 0

    mutating func id(_ name: String?) -> Int {
        guard let name else { return Self.absent }
        if let existing = ids[name] { return existing }
        next += 1
        ids[name] = next
        return next
    }
}

private struct PlaybackSurfaceSlot {
    var log: [PlaybackSurfaceLog] = []
    var surface = PlaybackSurface.empty
}

private actor ArtworkDownloadProbe {
    private var starts = 0
    private var cancellations = 0

    func runUntilCancelled() async -> AuthImageDownloadResult {
        starts += 1
        do {
            try await Task.sleep(nanoseconds: 5_000_000_000)
            return .success(Data())
        } catch {
            cancellations += 1
            return .transientFailure
        }
    }

    func snapshot() -> (starts: Int, cancellations: Int) {
        (starts, cancellations)
    }
}

private actor OfflineMutationGate {
    private var opened = false
    private var waiter: CheckedContinuation<Void, Never>?

    func wait() async {
        if opened { return }
        await withCheckedContinuation { waiter = $0 }
    }

    func open() {
        opened = true
        waiter?.resume()
        waiter = nil
    }
}

private extension View {
    func reportLayoutWidth() -> some View {
        background {
            GeometryReader { geometry in
                Color.clear.preference(
                    key: LayoutWidthPreferenceKey.self,
                    value: geometry.size.width
                )
            }
        }
    }

    func reportLayoutFrame() -> some View {
        background {
            GeometryReader { geometry in
                Color.clear.preference(
                    key: LayoutFramePreferenceKey.self,
                    value: geometry.frame(in: .global)
                )
            }
        }
    }
}

#if os(iOS)
private struct DetailNavigationTestHost<Content: View>: View {
    @State private var path = [1]
    @ViewBuilder let content: Content

    var body: some View {
        if #available(iOS 18.0, *) {
            tabs.tabViewStyle(.sidebarAdaptable)
        } else {
            tabs
        }
    }

    private var tabs: some View {
        TabView {
            NavigationStack(path: $path) {
                Color.clear
                    .navigationDestination(for: Int.self) { _ in
                        content
                    }
            }
            .tabItem { Label("Home", systemImage: "house") }
        }
    }
}
#endif

final class AppleClientTests: XCTestCase {
    func testClusterMediaFailoverUsesEachValidatedNodeWithoutMovingAccountOrigin() {
        let session = Session()
        session.setCredentials(origin: "http://primary.local:32400", token: "bearer")
        session.configureCluster(id: "cluster-a")
        // The account token goes only to a node that proved the cluster id.
        XCTAssertTrue(session.recordProof("https://node-c.local", instanceId: "cluster-a", clusterId: "cluster-a"))
        session.configureNodeOrigins(
            [
                "http://primary.local:32400",
                "http://node-b.local:32400/",
                "ftp://bad.local:32400",
                "http://user:pass@bad.local:32400",
                "http://node-b.local:32400",
                "https://node-c.local:443",
            ],
            primary: session.credentials.origin
        )

        XCTAssertEqual(
            session.nextMediaFailoverURL("/api/v1/hls/cap/index.m3u8", authenticated: false)?.absoluteString,
            "http://node-b.local:32400/api/v1/hls/cap/index.m3u8"
        )
        XCTAssertEqual(
            session.nextMediaFailoverURL("/api/v1/files/7/content", authenticated: true)?.query,
            "token=bearer"
        )
        XCTAssertNil(session.nextMediaFailoverURL("/api/v1/hls/cap/index.m3u8", authenticated: false))
        XCTAssertEqual(session.credentials.origin, "http://primary.local:32400")
    }

    /// A candidate becomes a request authority the moment it is used, and a
    /// direct-play failover carries the account token in its query string.
    /// These rules must match the Android client's `Session.canonicalOrigin`
    /// case for case; there is no shared implementation to lean on.
    func testOnlyAPlainHTTPOriginIsAcceptedAsAFailoverCandidate() {
        XCTAssertEqual(Session.canonicalOrigin("HTTP://H.Local:32400"), "http://h.local:32400")
        XCTAssertEqual(Session.canonicalOrigin("http://h.local:80"), "http://h.local")
        XCTAssertEqual(Session.canonicalOrigin("https://h.local:443/"), "https://h.local")
        XCTAssertEqual(Session.canonicalOrigin("http://[::1]:32400"), "http://[::1]:32400")

        for refused in [
            "ftp://h.local:32400",
            "http://user:pass@h.local:32400",
            "http://h.local:32400/api",
            "http://h.local:32400/?a=b",
            "http://h.local:32400#f",
            "//h.local:32400",
            "",
        ] {
            XCTAssertNil(Session.canonicalOrigin(refused), "must refuse \(refused)")
        }
    }

    /// The path is concatenated onto another origin verbatim. An absolute URL
    /// or the scheme-relative `//host/x` form would silently retarget the
    /// request, so neither may produce a candidate.
    func testOnlyAServerRelativePathIsRebound() {
        let session = Session()
        session.setCredentials(origin: "http://primary.local:32400", token: nil)
        session.configureNodeOrigins(["http://node-b.local:32400"], primary: session.credentials.origin)

        XCTAssertNil(session.nextMediaFailoverURL("//evil.example/x", authenticated: false))
        XCTAssertNil(session.nextMediaFailoverURL("http://evil.example/x", authenticated: false))
        XCTAssertNil(session.nextMediaFailoverURL("api/v1/hls/cap/index.m3u8", authenticated: false))
        XCTAssertEqual(
            session.nextMediaFailoverURL("/x", authenticated: false)?.absoluteString,
            "http://node-b.local:32400/x"
        )
    }

    /// An `https` household must not be moved onto an `http` sibling: a
    /// direct-play failover puts the account token in the query string, and a
    /// downgraded candidate would put it on the wire in cleartext.
    func testAnHTTPSSessionRefusesToFailOverToACleartextNode() {
        let session = Session()
        session.setCredentials(origin: "https://primary.local", token: "bearer")
        session.configureCluster(id: "cluster-a")
        for node in ["http://node-b.local:32400", "https://node-c.local"] {
            XCTAssertTrue(session.recordProof(node, instanceId: "cluster-a", clusterId: "cluster-a"))
        }
        session.configureNodeOrigins(
            ["http://node-b.local:32400", "https://node-c.local"],
            primary: session.credentials.origin
        )

        XCTAssertEqual(
            session.nextMediaFailoverURL("/x", authenticated: true)?.absoluteString,
            "https://node-c.local/x?token=bearer"
        )
        XCTAssertNil(session.nextMediaFailoverURL("/x", authenticated: true))
    }

    /// A fresh stream starts at the head of the node list. Without the reset
    /// one film's failover leaves the index advanced for every film after it
    /// in the same process, and the next one has no node left to try.
    func testAFreshStreamStartsAtTheHeadOfTheNodeList() {
        let session = Session()
        session.setCredentials(origin: "http://primary.local:32400", token: nil)
        session.configureNodeOrigins(
            ["http://node-b.local:32400", "http://node-c.local:32400"],
            primary: session.credentials.origin
        )

        XCTAssertEqual(
            session.nextMediaFailoverURL("/x", authenticated: false)?.absoluteString,
            "http://node-b.local:32400/x"
        )
        session.resetMediaFailover()
        XCTAssertEqual(
            session.nextMediaFailoverURL("/x", authenticated: false)?.absoluteString,
            "http://node-b.local:32400/x"
        )
        XCTAssertEqual(
            session.nextMediaFailoverURL("/x", authenticated: false)?.absoluteString,
            "http://node-c.local:32400/x"
        )
        XCTAssertNil(session.nextMediaFailoverURL("/x", authenticated: false))
    }

    /// Only a transport failure can be answered by another node. A terminal
    /// answer — an ended session's 404, a refused credential — is the same on
    /// every ingress.
    @MainActor
    func testOnlyATransportFailureMovesToAnotherNode() {
        XCTAssertTrue(PlayerController.isTransportPlaybackFailure(
            error: NSError(domain: NSURLErrorDomain, code: NSURLErrorCannotConnectToHost),
            eventDomain: nil,
            eventStatus: nil
        ))
        // An access-log event names `CoreMediaErrorDomain` and carries the
        // transfer's HTTP status. Asserting the domain the media stack really
        // reports is what makes this fixture constrain the field: keyed on
        // `NSURLErrorDomain`, the branch passed here and was dead everywhere
        // else.
        XCTAssertTrue(PlayerController.isTransportPlaybackFailure(
            error: nil,
            eventDomain: "CoreMediaErrorDomain",
            eventStatus: 503
        ))
        XCTAssertFalse(PlayerController.isTransportPlaybackFailure(
            error: nil,
            eventDomain: "CoreMediaErrorDomain",
            eventStatus: 404
        ))
        // A decoder verdict reaches the same parameter as a negative CoreMedia
        // code, and must not be read as a node fault worth another ingress.
        XCTAssertFalse(PlayerController.isTransportPlaybackFailure(
            error: nil,
            eventDomain: "CoreMediaErrorDomain",
            eventStatus: -12909
        ))
        XCTAssertFalse(PlayerController.isTransportPlaybackFailure(
            error: NSError(domain: NSURLErrorDomain, code: NSURLErrorUserCancelledAuthentication),
            eventDomain: nil,
            eventStatus: nil
        ))
        XCTAssertFalse(PlayerController.isTransportPlaybackFailure(
            error: nil,
            eventDomain: nil,
            eventStatus: nil
        ))
        // AVFoundation reports a lost transfer as `-11800` with the real cause
        // underneath it. The predicate walks `NSUnderlyingErrorKey`, and this
        // is the shape that reaches it in the field — a bare `NSURLErrorDomain`
        // error at the top level is the exception, not the rule.
        XCTAssertTrue(PlayerController.isTransportPlaybackFailure(
            error: NSError(
                domain: AVFoundationErrorDomain,
                code: AVError.unknown.rawValue,
                userInfo: [
                    NSUnderlyingErrorKey: NSError(
                        domain: NSURLErrorDomain,
                        code: NSURLErrorTimedOut
                    ),
                ]
            ),
            eventDomain: nil,
            eventStatus: nil
        ))
    }

    /// `handleItemFailure` chooses between two recoveries with
    /// `!isCompatibilityFailure && isTransportFailure`. That gate is only
    /// meaningful while the two predicates are disjoint: a failure classified
    /// as both would take whichever branch the expression happens to order
    /// first, and the ladder and the node list would each be spent on a
    /// failure the other one owns. Neither predicate mentions the other, so
    /// nothing but this fixture keeps them apart — and both have been widened
    /// since they were written.
    @MainActor
    func testNoFailureIsBothAMediaVerdictAndANodeFault() {
        let probes: [(String, NSError?, String?, Int?, String?)] = [
            (
                "a timeout wrapped in an opaque AVError",
                NSError(
                    domain: AVFoundationErrorDomain,
                    code: AVError.unknown.rawValue,
                    userInfo: [
                        NSUnderlyingErrorKey: NSError(
                            domain: NSURLErrorDomain,
                            code: NSURLErrorTimedOut
                        ),
                    ]
                ),
                NSURLErrorDomain, NSURLErrorTimedOut, "segment request timed out"
            ),
            ("a 5xx on a segment", nil, "CoreMediaErrorDomain", 503, nil),
            ("an ended session's 404", nil, "CoreMediaErrorDomain", 404, nil),
            (
                "a Dolby Vision Profile 5 rejection",
                NSError(domain: "CoreMediaErrorDomain", code: -12927),
                nil, nil, nil
            ),
            (
                "a decoder malfunction",
                NSError(domain: "CoreMediaErrorDomain", code: -12911),
                nil, nil, nil
            ),
            (
                "an unreachable host",
                NSError(domain: NSURLErrorDomain, code: NSURLErrorCannotConnectToHost),
                nil, nil, nil
            ),
            (
                "a refused credential",
                NSError(domain: "CoreMediaErrorDomain", code: -12660),
                "CoreMediaErrorDomain", -12660, "HTTP 403"
            ),
        ]

        for (label, error, eventDomain, eventStatus, eventComment) in probes {
            let isMediaVerdict = PlayerController.isCompatibilityPlaybackFailure(
                error: error,
                eventDomain: eventDomain,
                eventStatus: eventStatus,
                eventComment: eventComment
            )
            let isNodeFault = PlayerController.isTransportPlaybackFailure(
                error: error,
                eventDomain: eventDomain,
                eventStatus: eventStatus
            )
            XCTAssertFalse(
                isMediaVerdict && isNodeFault,
                "\(label) was classified as both a media verdict and a node fault"
            )
        }
    }

    func testSameDeliveryRecoveryKeepsOfflinePlaybackOnTheLocalAsset() {
        XCTAssertEqual(
            PlayerController.recoveryTransport(hasOfflineAsset: true),
            .offlineAsset
        )
        XCTAssertEqual(
            PlayerController.recoveryTransport(hasOfflineAsset: false),
            .serverSession
        )
    }

    #if os(iOS)
    func testOfflineDecisionKeepsDownloadedIntroAndCreditsMarkers() {
        let markers = [
            Marker(kind: "intro", label: "Skip Intro", startMs: 1_000, endMs: 9_000),
            Marker(kind: "credits", label: "Skip Credits", startMs: 80_000, endMs: 90_000),
        ]
        let item = OfflineItem(
            id: "marked-download",
            requestId: "request",
            serverInstanceId: "server",
            userId: 7,
            itemId: 11,
            fileId: 13,
            packageId: "package",
            leaseToken: nil,
            manifestURL: nil,
            title: "Flight",
            context: nil,
            durationMs: 90_000,
            posterFile: nil,
            requestedHeight: 720,
            actualHeight: 720,
            audioLabel: nil,
            subtitleLabel: nil,
            subtitleIndex: nil,
            state: .downloaded,
            phase: "downloaded",
            bytesDownloaded: 10,
            bytesTotal: 10,
            localAssetRelativePath: "Offline/Flight.movpkg",
            markers: markers,
            positionMs: 0,
            recordedAt: nil,
            pendingProgress: false,
            errorMessage: nil,
            updatedAt: Date()
        )

        XCTAssertEqual(PlayerController.offlineDecision(item).markers, markers)
    }
    #endif

    func testMarkerOffersAreReportedOncePerPlaybackGenerationAndBoundary() {
        let intro = Marker(kind: "intro", label: "Skip Intro", startMs: 1_000, endMs: 9_000)
        var ledger = MarkerOfferLedger()

        XCTAssertTrue(ledger.shouldReport(generation: "generation-a", marker: intro))
        XCTAssertFalse(ledger.shouldReport(generation: "generation-a", marker: intro))
        XCTAssertTrue(ledger.shouldReport(generation: "generation-b", marker: intro))
        XCTAssertTrue(ledger.shouldReport(
            generation: "generation-b",
            marker: Marker(
                kind: "credits",
                label: "Skip Credits",
                startMs: 80_000,
                endMs: 90_000
            )
        ))
    }

    func testLateOfflineProgressCannotRegressACompletedCatalogItem() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("offline-catalog-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let catalog = OfflineCatalog(directory: directory)
        let id = "ordered-download"
        try await catalog.upsert(OfflineItem(
            id: id,
            requestId: "request",
            serverInstanceId: "server",
            userId: 7,
            itemId: 11,
            fileId: 13,
            packageId: "package",
            leaseToken: nil,
            manifestURL: nil,
            title: "Flight",
            context: nil,
            durationMs: 90_000,
            posterFile: nil,
            requestedHeight: 720,
            actualHeight: 720,
            audioLabel: nil,
            subtitleLabel: nil,
            subtitleIndex: nil,
            state: .downloading,
            phase: "downloading",
            bytesDownloaded: 1,
            bytesTotal: 10,
            localAssetRelativePath: nil,
            markers: [],
            positionMs: 0,
            recordedAt: nil,
            pendingProgress: false,
            errorMessage: nil,
            updatedAt: Date()
        ))

        let gate = OfflineMutationGate()
        let lateProgress = Task {
            await gate.wait()
            return try await catalog.update(id: id) { item in
                guard item.state == .downloading else { return false }
                item.bytesDownloaded = 5
                return true
            }
        }
        let completion = Task {
            let completed = try await catalog.update(id: id) { item in
                item.state = .downloaded
                item.phase = "downloaded"
                item.bytesDownloaded = item.bytesTotal ?? item.bytesDownloaded
                return true
            }
            await gate.open()
            return completed
        }

        let completed = try await completion.value
        let staleProgress = try await lateProgress.value
        XCTAssertNotNil(completed)
        XCTAssertNil(staleProgress)
        let stored = await catalog.item(id: id)
        XCTAssertEqual(stored?.state, .downloaded)
        XCTAssertEqual(stored?.bytesDownloaded, 10)
    }

    func testCompletedOfflineDownloadAcceptsPrivateVarLocationAlias() async throws {
        let containerId = "01234567-89AB-CDEF-0123-456789ABCDEF"
        let home = URL(
            fileURLWithPath: "/var/mobile/Containers/Data/Application/\(containerId)",
            isDirectory: true
        )
        let location = URL(
            fileURLWithPath: "/private/var/mobile/Containers/Data/Application/\(containerId)/Library/com.apple.UserManagedAssets/movie.movpkg",
            isDirectory: true
        )
        let relative = try XCTUnwrap(
            OfflineCatalog.relativeLocalPath(for: location, homeDirectory: home)
        )

        XCTAssertEqual(relative, "Library/com.apple.UserManagedAssets/movie.movpkg")
        XCTAssertEqual(
            OfflineCatalog.localURL(for: relative, homeDirectory: home).path,
            "/var/mobile/Containers/Data/Application/\(containerId)/Library/com.apple.UserManagedAssets/movie.movpkg"
        )
        XCTAssertNil(OfflineCatalog.relativeLocalPath(
            for: URL(
                fileURLWithPath: "/private/var/mobile/Containers/Data/Application/\(containerId)-other/Library/movie.movpkg"
            ),
            homeDirectory: home
        ))

        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("offline-catalog-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let catalog = OfflineCatalog(directory: directory)
        var item = OfflineItem(
            id: "aliased-download",
            requestId: "request",
            serverInstanceId: "server",
            userId: 7,
            itemId: 11,
            fileId: 13,
            packageId: "package",
            leaseToken: nil,
            manifestURL: nil,
            title: "Flight",
            context: nil,
            durationMs: 90_000,
            posterFile: nil,
            requestedHeight: 720,
            actualHeight: 720,
            audioLabel: nil,
            subtitleLabel: nil,
            subtitleIndex: nil,
            state: .downloading,
            phase: "downloading",
            bytesDownloaded: 9,
            bytesTotal: 10,
            localAssetRelativePath: nil,
            markers: [],
            positionMs: 0,
            recordedAt: nil,
            pendingProgress: false,
            errorMessage: nil,
            updatedAt: Date()
        )
        try await catalog.upsert(item)
        item.localAssetRelativePath = relative
        item.state = .downloaded
        item.phase = "downloaded"
        item.bytesDownloaded = item.bytesTotal ?? item.bytesDownloaded
        try await catalog.replace(item)

        let snapshot = await catalog.item(id: item.id)
        let stored = try XCTUnwrap(snapshot)
        XCTAssertTrue(stored.isPlayable)
        XCTAssertEqual(stored.localAssetRelativePath, relative)
        XCTAssertEqual(stored.bytesDownloaded, 10)
    }

    override func tearDown() {
        Session.shared.setCredentials(origin: "", token: nil)
        super.tearDown()
    }

    func testSharedNativeAPIFixtureDecodesWithoutConsumerDrift() throws {
        let fixtureURL = try XCTUnwrap(
            Bundle(for: AppleClientTests.self).url(
                forResource: "native-api",
                withExtension: "json"
            )
        )
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let fixture = try decoder.decode(
            NativeAPIContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )

        XCTAssertEqual(fixture.server.name, "Contract server")
        XCTAssertEqual(fixture.itemDetail.item.title, "The Contract")
        XCTAssertTrue(fixture.audiobookDetail.item.isAudiobook)
        XCTAssertEqual(fixture.audiobookDetail.item.author, "A. Contract")
        XCTAssertEqual(fixture.audiobookDetail.item.bookWorkId, "curator:work:contract")
        XCTAssertEqual(fixture.audiobookDetail.editions?.first?.bookEditionId, "curator:edition:ebook")
        XCTAssertEqual(fixture.audiobookDetail.files?.map(\.partOffsetMs), [0, 60_000, 180_000])
        XCTAssertEqual(fixture.audiobookDetail.files?.first?.chapters?.first?.title, "Opening")
        XCTAssertNil(fixture.itemDetail.reading)
        XCTAssertEqual(fixture.page.items?.first?.rollup?.leaves, 20)
        XCTAssertEqual(fixture.decision.delivery?.mode, "remux")
        XCTAssertEqual(fixture.decision.deliveredDynamicRange, "dolby_vision")

        // A version's Dolby Vision facts as labelled values, and the version
        // picker's one line as the server worded it. "Plays on" is gone: how a
        // version plays on this device is `decision.picture`.
        let file = try XCTUnwrap(fixture.itemDetail.files?.first)
        XCTAssertEqual(file.dvFacts, "Profile 7 · FEL · full enhancement layer · level 6 · HDR10 base")
        XCTAssertEqual(
            DetailView.episodeMediaInfoRows(file).first { $0.label == "Dolby Vision" }?.facts.map(\.value),
            ["Profile 7", "Dual layer", "FEL", "HDR10", "6"]
        )
        XCTAssertNil(DetailView.episodeMediaInfoRows(MediaFile(id: 1)).first { $0.label == "Dolby Vision" })
    }

    func testIOSVersionRowsShowEachVersionsDolbyVisionLine() {
        // An iOS menu shows only a row's first line, so the versions are rows
        // on the page and each carries the server's Dolby Vision line.
        let rows = VersionChoiceList.rows([
            MediaFile(id: 1, filename: "Film.2160p.REMUX.DV.mkv", dvFacts: "Profile 7 · FEL · full enhancement layer · level 6 · HDR10 base"),
            MediaFile(id: 2, filename: "Film.1080p.mkv"),
            MediaFile(id: 3),
        ], selectedID: 2)
        XCTAssertEqual(rows, [
            .init(id: 1, title: "Film.2160p.REMUX.DV.mkv", detail: "Profile 7 · FEL · full enhancement layer · level 6 · HDR10 base", selected: false),
            .init(id: 2, title: "Film.1080p.mkv", detail: nil, selected: true),
            .init(id: 3, title: "Version 3", detail: nil, selected: false),
        ])
    }

    func testReadingStateDecodesItsRevisionAndRendererNeutralLocator() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let detail = try decoder.decode(ItemDetail.self, from: Data(#"""
        {
          "item": {"id": 9, "kind": "book", "title": "Contract Book"},
          "reading": {
            "file_id": 90,
            "revision": {"size": 4096, "mtime": 100},
            "locator": {
              "version": 1,
              "href": "Text/chapter-3.xhtml",
              "locations": {"progression": 0.6, "totalProgression": 0.55}
            },
            "progression": 0.55,
            "completed": false,
            "updated_at": 200
          }
        }
        """#.utf8))

        XCTAssertEqual(detail.reading?.fileId, 90)
        XCTAssertEqual(detail.reading?.revision.size, 4096)
        XCTAssertEqual(detail.reading?.locator.href, "Text/chapter-3.xhtml")
        XCTAssertEqual(detail.reading?.locator.locations?.totalProgression, 0.55)
    }

    func testBookReaderPolicyKeepsSupportedBooksInTheApp() {
        let epub = MediaFile(id: 90, filename: "Contract.EPUB", available: true)
        let pdf = MediaFile(id: 91, filename: "Contract.pdf", available: true)
        let missing = MediaFile(id: 92, filename: "Missing.epub", available: false)
        let serverHandoff = ReaderCapability(
            format: "pdf",
            web: .init(online: .openIn, offline: .unavailable),
            apple: .init(online: .openIn, offline: .unavailable),
            android: .init(online: .openIn, offline: .unavailable),
            television: .init(online: .unavailable, offline: .unavailable)
        )
        let disguised = MediaFile(
            id: 93,
            filename: "LooksLike.epub",
            available: true,
            reader: serverHandoff
        )
        let pdfRead = ReaderCapability(
            format: "pdf",
            web: .init(online: .openIn, offline: .unavailable),
            apple: .init(online: .read, offline: .unavailable),
            android: .init(online: .openIn, offline: .unavailable),
            television: .init(online: .unavailable, offline: .unavailable)
        )
        let nativePDF = MediaFile(
            id: 94,
            filename: "Readable.pdf",
            available: true,
            reader: pdfRead,
            readerRevision: ReadingRevision(size: 4_096, mtime: 100)
        )
        let unverifiablePDF = MediaFile(
            id: 95,
            filename: "No-revision.pdf",
            available: true,
            reader: pdfRead
        )
        let localOnlyPDF = MediaFile(
            id: 96,
            filename: "Legacy.pdf",
            size: 4_096,
            available: true,
            reader: serverHandoff
        )

        XCTAssertTrue(BookReaderPolicy.canRead(epub, onTelevision: false))
        XCTAssertTrue(BookReaderPolicy.canDownload(epub, onTelevision: false))
        XCTAssertFalse(BookReaderPolicy.canRead(epub, onTelevision: true))
        XCTAssertFalse(BookReaderPolicy.canRead(pdf, onTelevision: false))
        XCTAssertFalse(BookReaderPolicy.canRead(missing, onTelevision: false))
        XCTAssertFalse(BookReaderPolicy.canRead(disguised, onTelevision: false))
        XCTAssertFalse(BookReaderPolicy.canDownload(disguised, onTelevision: false))
        XCTAssertTrue(BookReaderPolicy.canRead(nativePDF, onTelevision: false))
        XCTAssertFalse(BookReaderPolicy.canDownload(nativePDF, onTelevision: false))
        XCTAssertFalse(BookReaderPolicy.canRead(nativePDF, onTelevision: true))
        XCTAssertFalse(BookReaderPolicy.canRead(unverifiablePDF, onTelevision: false))
        XCTAssertTrue(BookReaderPolicy.canRead(localOnlyPDF, onTelevision: false))
    }

    #if os(iOS)
    func testPDFPageLocatorIsNormalizedBoundedAndRendererNeutral() throws {
        let locator = PDFPageLocator.locator(pageIndex: 4, pageCount: 10)
        XCTAssertEqual(locator.href, "pdf/pages/5")
        XCTAssertEqual(locator.type, "application/pdf")
        XCTAssertEqual(locator.locations?.position, 5)
        XCTAssertEqual(locator.locations?.progression ?? -1, 4.0 / 9.0, accuracy: 0.000_001)
        XCTAssertEqual(PDFPageLocator.pageIndex(from: locator, pageCount: 10), 4)
        XCTAssertNil(PDFPageLocator.pageIndex(
            from: ReadingLocator(version: 1, href: "pdf/pages/0"),
            pageCount: 10
        ))
        XCTAssertNil(PDFPageLocator.pageIndex(
            from: ReadingLocator(version: 1, href: "https://attacker.invalid/book.pdf"),
            pageCount: 10
        ))
        XCTAssertEqual(PDFPageLocator.progression(pageIndex: 0, pageCount: 1), 0)
    }

    func testPDFTransportRejectsCrossOriginAndSchemeChangingRedirects() throws {
        let origin = try XCTUnwrap(URL(string: "https://cinema.example:9443"))
        XCTAssertTrue(PDFReaderTransport.permitsRedirect(
            from: origin,
            to: URL(string: "https://cinema.example:9443/api/v1/files/9/content")!
        ))
        XCTAssertFalse(PDFReaderTransport.permitsRedirect(
            from: origin,
            to: URL(string: "https://attacker.invalid/book.pdf")!
        ))
        XCTAssertFalse(PDFReaderTransport.permitsRedirect(
            from: origin,
            to: URL(string: "http://cinema.example:9443/book.pdf")!
        ))
        XCTAssertNil(PDFReaderTransport.session(origin: "file:///tmp/book.pdf"))
    }

    func testPDFLoaderUsesExactTemporaryBytesAndProducesSearchablePages() async throws {
        let bounds = CGRect(x: 0, y: 0, width: 300, height: 400)
        let data = UIGraphicsPDFRenderer(bounds: bounds).pdfData { context in
            context.beginPage()
            NSString(string: "Cinema PDF reader contract").draw(
                at: CGPoint(x: 24, y: 24),
                withAttributes: [.font: UIFont.systemFont(ofSize: 18)]
            )
        }
        PDFReaderURLProtocol.body = data
        PDFReaderURLProtocol.statusCode = 200
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [PDFReaderURLProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }

        let payload = try await PDFReaderLoader.download(
            request: URLRequest(url: URL(string: "https://cinema.example/api/v1/files/9/content")!),
            revision: ReadingRevision(size: data.count, mtime: 100),
            session: session
        )
        XCTAssertEqual(payload.document.pageCount, 1)
        XCTAssertEqual(
            payload.document.findString("reader contract", withOptions: .caseInsensitive).count,
            1
        )
        let directory = payload.directory
        XCTAssertTrue(FileManager.default.fileExists(atPath: directory.path))
        payload.remove()
        XCTAssertFalse(FileManager.default.fileExists(atPath: directory.path))
    }

    func testPDFLoaderRejectsAnEditionSizeMismatch() async throws {
        PDFReaderURLProtocol.body = Data("not the advertised edition".utf8)
        PDFReaderURLProtocol.statusCode = 200
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [PDFReaderURLProtocol.self]
        let session = URLSession(configuration: configuration)
        defer { session.invalidateAndCancel() }

        do {
            _ = try await PDFReaderLoader.download(
                request: URLRequest(url: URL(string: "https://cinema.example/api/v1/files/9/content")!),
                revision: ReadingRevision(size: PDFReaderURLProtocol.body.count + 1, mtime: 100),
                session: session
            )
            XCTFail("a truncated edition must not reach PDFKit")
        } catch PDFReaderError.incompleteDownload {
            // Expected.
        } catch {
            XCTFail("unexpected error: \(error)")
        }
    }

    func testNativeReaderHandoffKeepsTheBearerOutOfTheURLAndEscapesTheScript() throws {
        let shell = try XCTUnwrap(NativeReaderHandoff.shellURL(origin: "https://cinema.example:9443"))
        XCTAssertEqual(shell.absoluteString, "https://cinema.example:9443/?native-reader=1")
        XCTAssertFalse(shell.absoluteString.contains("bearer"))

        let script = try XCTUnwrap(NativeReaderHandoff.startScript(
            token: "bearer\"\\line",
            itemId: 9,
            fileId: 90
        ))
        XCTAssertEqual(script, #"window.startNativeReader("bearer\"\\line","9","90");"#)
        XCTAssertEqual(
            NativeReaderHandoff.startScript(token: "bearer", itemId: Int.max, fileId: Int.max),
            "window.startNativeReader(\"bearer\",\"\(Int.max)\",\"\(Int.max)\");"
        )
        XCTAssertNil(NativeReaderHandoff.startScript(token: "", itemId: 9, fileId: 90))
        XCTAssertNil(NativeReaderHandoff.shellURL(origin: "file:///tmp/cinema"))
        XCTAssertTrue(NativeReaderHandoff.permitsNavigation(
            URL(string: "https://cinema.example:9443/api/v1/publication/cap/Text/chapter.xhtml")!,
            from: shell
        ))
        XCTAssertFalse(NativeReaderHandoff.permitsNavigation(
            URL(string: "https://attacker.invalid/chapter.xhtml")!,
            from: shell
        ))
        XCTAssertFalse(NativeReaderHandoff.permitsNavigation(
            URL(string: "https://cinema.example:9443/api/v1/items/9")!,
            from: shell
        ))
    }

    func testOfflineBookPathsStayInsideThePublicationAndPrivateScheme() throws {
        XCTAssertEqual(
            OfflineBookManager.safePublicationPath("OPS/Text/chapter%201.xhtml#part"),
            "OPS/Text/chapter 1.xhtml"
        )
        XCTAssertEqual(
            OfflineBookManager.safePublicationPath("OPS/Styles/../Text/chapter.xhtml"),
            "OPS/Text/chapter.xhtml"
        )
        XCTAssertNil(OfflineBookManager.safePublicationPath("../../outside"))
        XCTAssertNil(OfflineBookManager.safePublicationPath("OPS/C:\\secret"))

        let local = URL(string: "cinema-book://offline/publication/OPS/Text/chapter.xhtml")!
        XCTAssertEqual(
            OfflineBookResourceResolver.publicationPath(for: local),
            "OPS/Text/chapter.xhtml"
        )
        XCTAssertNil(OfflineBookResourceResolver.publicationPath(
            for: URL(string: "https://attacker.invalid/publication/OPS/Text/chapter.xhtml")!
        ))
        XCTAssertNil(OfflineBookResourceResolver.publicationPath(
            for: URL(string: "cinema-book://offline/publication/../../offline-reader.js")!
        ))
        XCTAssertTrue(OfflineBookNetworkPolicy.contentRuleList.contains("^https?://"))
        XCTAssertTrue(OfflineBookNetworkPolicy.contentRuleList.contains("\"type\":\"block\""))
    }

    func testOfflineBookCatalogIsProfileScopedAndKeepsNewestPendingLocator() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("offline-books-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let catalog = OfflineBookCatalog(directory: directory)

        func book(
            id: String,
            server: String,
            user: Int,
            item: Int,
            fileId: Int = 90,
            revision: ReadingRevision = ReadingRevision(size: 4096, mtime: 100),
            recordedAt: Int
        ) -> OfflineBook {
            OfflineBook(
                id: id,
                serverInstanceId: server,
                userId: user,
                itemId: item,
                fileId: fileId,
                revision: revision,
                title: "Contract Book",
                author: "A. Reader",
                originalFilename: "contract.epub",
                coverRelativePath: nil,
                publication: PublicationManifest(
                    metadata: PublicationMetadata(title: "Contract Book", author: "A. Reader"),
                    readingOrder: [PublicationLink(
                        href: "Text/chapter.xhtml", type: "application/xhtml+xml"
                    )],
                    resources: [],
                    toc: []
                ),
                limits: PublicationLimits(
                    entries: 1,
                    totalUncompressedBytes: 8192,
                    resourceBytes: 4096,
                    markupBytes: 4096,
                    compressionRatio: 100,
                    concurrentResourceReads: 2,
                    resourceChunkBytes: 1024
                ),
                state: .downloaded,
                phase: "ready",
                bytesDownloaded: 8192,
                bytesTotal: 8192,
                localPublicationRelativePath: "Library/Application Support/OfflineBooks/\(id)",
                locator: ReadingLocator(
                    version: 1,
                    href: "Text/chapter.xhtml",
                    locations: ReadingLocations(totalProgression: Double(recordedAt) / 100)
                ),
                progression: Double(recordedAt) / 100,
                completed: false,
                recordedAt: recordedAt,
                pendingProgress: true,
                preferences: OfflineBookPreferences(),
                errorMessage: nil,
                updatedAt: Date(timeIntervalSince1970: TimeInterval(recordedAt))
            )
        }

        try await catalog.upsert(book(id: "old", server: "server-a", user: 7, item: 11, recordedAt: 40))
        try await catalog.upsert(book(id: "new", server: "server-a", user: 7, item: 11, recordedAt: 70))
        try await catalog.upsert(book(
            id: "other-edition",
            server: "server-a",
            user: 7,
            item: 11,
            fileId: 91,
            revision: ReadingRevision(size: 8192, mtime: 200),
            recordedAt: 60
        ))
        try await catalog.upsert(book(id: "other", server: "server-b", user: 7, item: 11, recordedAt: 90))

        var recovering = book(
            id: "recovered",
            server: "server-a",
            user: 7,
            item: 12,
            recordedAt: 50
        )
        recovering.state = .downloading
        recovering.localPublicationRelativePath = nil
        recovering.pendingProgress = false
        let recoveredRoot = directory.appendingPathComponent("recovered", isDirectory: true)
        let resourceRoot = recoveredRoot.appendingPathComponent("publication", isDirectory: true)
        try FileManager.default.createDirectory(
            at: resourceRoot.appendingPathComponent("Text", isDirectory: true),
            withIntermediateDirectories: true
        )
        try Data(repeating: 0x45, count: 4096).write(
            to: recoveredRoot.appendingPathComponent("book.epub")
        )
        try JSONEncoder().encode(try XCTUnwrap(recovering.publication)).write(
            to: recoveredRoot.appendingPathComponent("publication.json")
        )
        try Data("<html><body>Recovered</body></html>".utf8).write(
            to: resourceRoot.appendingPathComponent("Text/chapter.xhtml")
        )
        try await catalog.upsert(recovering)

        let current = await catalog.currentProfile(serverInstanceId: "server-a", userId: 7)
        XCTAssertEqual(
            Set(current.map(\.id)),
            Set(["old", "new", "other-edition", "recovered"])
        )
        let pending = await catalog.newestPending(serverInstanceId: "server-a", userId: 7)
        XCTAssertEqual(pending.map(\.id), ["other-edition", "new"])
        let others = await catalog.otherProfiles(serverInstanceId: "server-a", userId: 7)
        XCTAssertEqual(others.first?.items, 1)

        let restored = OfflineBookCatalog(directory: directory)
        let restoredCurrent = await restored.currentProfile(serverInstanceId: "server-a", userId: 7)
        XCTAssertEqual(
            Set(restoredCurrent.map(\.id)),
            Set(["old", "new", "other-edition", "recovered"])
        )
        try await restored.reconcileLocalPublications()
        let reconciled = await restored.book(id: "new")
        XCTAssertEqual(reconciled?.state, .missing)
        let recovered = await restored.book(id: "recovered")
        XCTAssertEqual(recovered?.state, .downloaded)
        XCTAssertNotNil(recovered?.localPublicationRelativePath)
        XCTAssertGreaterThan(recovered?.bytesDownloaded ?? 0, 0)
    }

    func testNativeBookActionLabelsResumeAndExplicitCompletion() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let detail = try decoder.decode(ItemDetail.self, from: Data(#"""
        {
          "item":{"id":9,"kind":"book","title":"Contract Book"},
          "files":[{"id":90,"filename":"contract.epub","available":true}],
          "reading":{
            "file_id":90,"revision":{"size":4096,"mtime":100},
            "locator":{"version":1,"href":"Text/chapter.xhtml"},
            "progression":0.42,"completed":false,"updated_at":200
          }
        }
        """#.utf8))
        let file = try XCTUnwrap(detail.files?.first)
        XCTAssertEqual(DetailView.bookReadingLabel(detail, file: file), "Resume reading · 42%")

        let finished = ItemDetail(
            item: detail.item,
            files: detail.files,
            reading: ReadingState(
                fileId: 90,
                revision: ReadingRevision(size: 4096, mtime: 100),
                locator: ReadingLocator(version: 1, href: "Text/chapter.xhtml"),
                progression: 1,
                completed: true,
                updatedAt: 201
            )
        )
        XCTAssertEqual(DetailView.bookReadingLabel(finished, file: file), "Read again")
    }
    #endif

    func testAppVersionLabelIncludesThePackageBuild() {
        XCTAssertEqual(
            AppBuildInfo.label(version: "0.2.0", build: "2"),
            "0.2.0 (2)"
        )
        XCTAssertEqual(AppBuildInfo.label(version: "0.2.0", build: nil), "0.2.0")
        XCTAssertEqual(AppBuildInfo.label(version: nil, build: nil), "Unknown")
    }

    func testDetailResumeUsesThePositionHandedBackByThePlayer() throws {
        var item = Item(id: 7, kind: "movie", title: "Feature")
        item.watch = Watch(positionMs: 12_000, durationMs: 7_200_000, watched: false)
        let original = ItemDetail(item: item)

        let updated = DetailView.detail(
            original,
            applyingPositionMs: 91_687,
            durationMs: 7_200_000,
            forItemId: 7
        )

        XCTAssertEqual(updated.item.watch?.positionMs, 91_687)
        XCTAssertEqual(updated.item.watch?.durationMs, 7_200_000)
        XCTAssertEqual(updated.item.watch?.watched, false)

        let unrelated = DetailView.detail(
            original,
            applyingPositionMs: 300_000,
            durationMs: 7_200_000,
            forItemId: 8
        )
        XCTAssertEqual(unrelated.item.watch?.positionMs, 12_000)
    }

    func testDetailProgressReflectsTheServerWatchedThreshold() throws {
        let original = ItemDetail(item: Item(id: 7, kind: "movie", title: "Feature"))

        let updated = DetailView.detail(
            original,
            applyingPositionMs: 95_000,
            durationMs: 100_000,
            forItemId: 7
        )

        XCTAssertEqual(updated.item.watch?.watched, true)
    }

    @MainActor
    func testTVSeriesPrimaryActionPrefersProgressAndSupportsSingleSeasonShapes() {
        var first = Item(id: 1, kind: "episode", title: "First")
        var progressing = Item(id: 2, kind: "episode", title: "In progress")
        var watched = Item(id: 3, kind: "episode", title: "Watched")
        first.watch = Watch(positionMs: 0, watched: false)
        progressing.watch = Watch(positionMs: 30_000, watched: false)
        watched.watch = Watch(positionMs: 0, watched: true)

        XCTAssertEqual(
            AppModel.orderedEpisodeCandidates([first, progressing, watched]).map(\.id),
            [2, 1, 3]
        )
        XCTAssertEqual(AppModel.resumableStartMs(positionMs: 30_000, durationMs: 100_000), 30_000)
        XCTAssertEqual(AppModel.resumableStartMs(positionMs: 96_000, durationMs: 100_000), 0)
    }

    @MainActor
    func testApplePlayerRetriesAnUnopenableOriginalOnlyOnce() {
        XCTAssertTrue(PlayerController.shouldRetryWithCompatibilityTranscode(
            canRetry: true,
            alreadyAttempted: false
        ))
        XCTAssertFalse(PlayerController.shouldRetryWithCompatibilityTranscode(
            canRetry: true,
            alreadyAttempted: true
        ))
        XCTAssertFalse(PlayerController.shouldRetryWithCompatibilityTranscode(
            canRetry: false,
            alreadyAttempted: false
        ))
    }

    @MainActor
    func testApplePlayerFailureDetailKeepsTheErrorChainAndHLSVerdict() {
        let underlying = NSError(
            domain: "CoreMediaErrorDomain",
            code: -12927,
            userInfo: [NSLocalizedDescriptionKey: "decoder rejected the stream"]
        )
        let error = NSError(
            domain: "AVFoundationErrorDomain",
            code: -11828,
            userInfo: [NSUnderlyingErrorKey: underlying]
        )
        XCTAssertEqual(
            PlayerController.playbackFailureDetail(
                error: error,
                eventDomain: "CoreMediaErrorDomain",
                eventStatus: -12927,
                eventComment: "Playlist codec is not supported"
            ),
            "error=AVFoundationErrorDomain:-11828 · underlying=CoreMediaErrorDomain:-12927 decoder rejected the stream · event=CoreMediaErrorDomain:-12927 · comment=Playlist codec is not supported"
        )
    }

    @MainActor
    func testApplePlayerNeverTreatsBufferingOrTransportFailureAsCodecFailure() {
        XCTAssertTrue(PlayerController.shouldMonitorBufferingStall(
            timeControlStatus: .waitingToPlayAtSpecifiedRate
        ))
        XCTAssertFalse(PlayerController.shouldMonitorBufferingStall(
            timeControlStatus: .playing
        ))

        let timeout = NSError(
            domain: NSURLErrorDomain,
            code: NSURLErrorTimedOut,
            userInfo: [NSLocalizedDescriptionKey: "The request timed out."]
        )
        let transportFailure = NSError(
            domain: AVFoundationErrorDomain,
            code: AVError.unknown.rawValue,
            userInfo: [NSUnderlyingErrorKey: timeout]
        )
        XCTAssertFalse(PlayerController.isCompatibilityPlaybackFailure(
            error: transportFailure,
            eventDomain: NSURLErrorDomain,
            eventStatus: NSURLErrorTimedOut,
            eventComment: "segment request timed out"
        ))
        XCTAssertFalse(PlayerController.isCompatibilityPlaybackFailure(
            error: NSError(
                domain: AVFoundationErrorDomain,
                code: AVError.decoderTemporarilyUnavailable.rawValue,
                userInfo: [:]
            ),
            eventDomain: nil,
            eventStatus: nil,
            eventComment: "decoder resources are temporarily unavailable"
        ))
    }

    @MainActor
    func testApplePlayerUsesCompatibilityFallbackOnlyForMediaRejection() {
        let decoderFailure = NSError(
            domain: "CoreMediaErrorDomain",
            code: -12910,
            userInfo: [NSLocalizedDescriptionKey: "video decoder rejected the format"]
        )
        let mediaFailure = NSError(
            domain: AVFoundationErrorDomain,
            code: AVError.fileFormatNotRecognized.rawValue,
            userInfo: [NSUnderlyingErrorKey: decoderFailure]
        )
        XCTAssertTrue(PlayerController.isCompatibilityPlaybackFailure(
            error: mediaFailure,
            eventDomain: "CoreMediaErrorDomain",
            eventStatus: -12910,
            eventComment: "Playlist codec is not supported"
        ))
    }

    @MainActor
    func testApplePlayerFallsBackFromDolbyVisionToHDRBeforeSDR() {
        XCTAssertTrue(PlayerController.hasCompatibleDolbyVisionBase(
            "Dolby Vision · Profile 8 (HDR10-compatible)"
        ))
        XCTAssertTrue(PlayerController.hasCompatibleDolbyVisionBase(
            "Dolby Vision · Profile 8 (HLG-compatible)"
        ))
        XCTAssertFalse(PlayerController.hasCompatibleDolbyVisionBase(
            "Dolby Vision · Profile 5"
        ))

        XCTAssertEqual(
            PlayerController.nextCompatibilityFallback(
                canRetryWithHDRBase: true,
                hdrBaseAlreadyAttempted: false,
                canRetryWithTranscode: true,
                transcodeAlreadyAttempted: false
            ),
            .hdrBase,
            "Profile 8.1 keeps its 10-bit HDR base before any video encode"
        )
        XCTAssertEqual(
            PlayerController.nextCompatibilityFallback(
                canRetryWithHDRBase: false,
                hdrBaseAlreadyAttempted: true,
                canRetryWithTranscode: true,
                transcodeAlreadyAttempted: false
            ),
            .transcode,
            "a failed HDR-base retry may still use the universal fallback"
        )
        XCTAssertEqual(
            PlayerController.nextCompatibilityFallback(
                canRetryWithHDRBase: false,
                hdrBaseAlreadyAttempted: true,
                canRetryWithTranscode: false,
                transcodeAlreadyAttempted: true
            ),
            .none,
            "the recovery ladder cannot loop either compatibility attempt"
        )
    }

    /// The Dolby Vision Profile 5 black screen. A device with no Profile 5
    /// decoder answers with one of two CoreMedia verdicts, and neither used to
    /// reach the ladder — so the client stopped dead instead of asking the
    /// server for a picture it could actually decode.
    @MainActor
    func testApplePlayerTreatsDolbyVisionRejectionsAsCompatibilityFailures() {
        for status in [-12927, -15517] {
            XCTAssertTrue(
                PlayerController.isCompatibilityPlaybackFailure(
                    error: NSError(
                        domain: "CoreMediaErrorDomain",
                        code: status,
                        userInfo: [NSLocalizedDescriptionKey: "The operation could not be completed"]
                    ),
                    eventDomain: nil,
                    eventStatus: nil,
                    eventComment: nil
                ),
                "CoreMediaErrorDomain:\(status) is a media verdict, not a transport fault"
            )
            XCTAssertTrue(
                PlayerController.isCompatibilityPlaybackFailure(
                    error: NSError(
                        domain: AVFoundationErrorDomain,
                        code: AVError.unknown.rawValue,
                        userInfo: [NSUnderlyingErrorKey: NSError(
                            domain: "CoreMediaErrorDomain",
                            code: status,
                            userInfo: [NSLocalizedDescriptionKey: "The operation could not be completed"]
                        )]
                    ),
                    eventDomain: nil,
                    eventStatus: nil,
                    eventComment: nil
                ),
                "the verdict counts when it arrives underneath an opaque AVError"
            )
            XCTAssertTrue(
                PlayerController.isCompatibilityPlaybackFailure(
                    error: nil,
                    eventDomain: "CoreMediaErrorDomain",
                    eventStatus: status,
                    eventComment: nil
                ),
                "the HLS error log carries the same verdict with no NSError at all"
            )
        }

        // Widening pre-start classification must not have swallowed the
        // transport and resource exclusions the ladder is protected by.
        XCTAssertFalse(PlayerController.isCompatibilityPlaybackFailure(
            error: NSError(
                domain: AVFoundationErrorDomain,
                code: AVError.unknown.rawValue,
                userInfo: [NSUnderlyingErrorKey: NSError(
                    domain: NSURLErrorDomain,
                    code: NSURLErrorTimedOut,
                    userInfo: [NSLocalizedDescriptionKey: "The request timed out."]
                )]
            ),
            eventDomain: NSURLErrorDomain,
            eventStatus: NSURLErrorTimedOut,
            eventComment: "segment request timed out"
        ))
        XCTAssertFalse(PlayerController.isCompatibilityPlaybackFailure(
            error: NSError(
                domain: AVFoundationErrorDomain,
                code: AVError.decoderTemporarilyUnavailable.rawValue,
                userInfo: [:]
            ),
            eventDomain: nil,
            eventStatus: nil,
            eventComment: "decoder resources are temporarily unavailable"
        ))
        XCTAssertFalse(PlayerController.isCompatibilityPlaybackFailure(
            error: NSError(domain: "CoreMediaErrorDomain", code: -12660, userInfo: [:]),
            eventDomain: "CoreMediaErrorDomain",
            eventStatus: -12660,
            eventComment: "HTTP 403"
        ))
    }

    /// A resume was bounded only because it had a seek to run afterwards. A
    /// fresh start had nothing to wait on and so waited forever — the exact
    /// shape of the reported black screen.
    @MainActor
    func testApplePlayerBoundsAFreshStartsWaitForReadiness() {
        XCTAssertEqual(PlayerController.itemReadinessDeadlineSeconds, 15)

        XCTAssertTrue(
            PlayerController.shouldBoundFreshStartReadiness(
                isVOD: true,
                startMs: 0,
                seeksAfterAttach: false,
                resumesPlayback: true
            ),
            "a VOD cold start has to give up eventually too"
        )
        XCTAssertFalse(
            PlayerController.shouldBoundFreshStartReadiness(
                isVOD: true,
                startMs: 30_000,
                seeksAfterAttach: true,
                resumesPlayback: true
            ),
            "a resume is already bounded by the seek's own deadline"
        )
        XCTAssertFalse(
            PlayerController.shouldBoundFreshStartReadiness(
                isVOD: false,
                startMs: 0,
                seeksAfterAttach: false,
                resumesPlayback: true
            ),
            "a growing session may still be filling its publish gate"
        )
        XCTAssertFalse(
            PlayerController.shouldBoundFreshStartReadiness(
                isVOD: true,
                startMs: 0,
                seeksAfterAttach: false,
                resumesPlayback: false
            ),
            "an item deliberately prepared at rate 0 is nobody's black screen"
        )
    }

    /// Audio advancing over a black screen is invisible to every other
    /// detector: the film clock moves, so both stall detectors reset on each
    /// sample and AVPlayer never reports a stall. Current-layer readiness
    /// distinguishes a ready frame from metadata describing its dimensions.
    @MainActor
    func testBlackFrameWatchdogFiresOnlyWhenNothingIsEverDecoded() {
        XCTAssertEqual(PlayerController.blackFrameDecodeFailureMs, 6_000)

        let item = AVPlayerItem(url: URL(fileURLWithPath: "/unused.mp4"))
        var black = BlackFrameWatchdog()
        black.opened()
        for step in 0...11 {
            XCTAssertFalse(
                black.observe(
                    item: item, positionMs: step * 500,
                    frameReady: false, localTargetExpected: true,
                    hasVideoSource: true,
                    playing: true
                ),
                "five and a half seconds of black is still inside the threshold"
            )
        }
        XCTAssertTrue(black.observe(
            item: item, positionMs: 6_000,
            frameReady: false, localTargetExpected: true,
            hasVideoSource: true,
            playing: true
        ))
        XCTAssertFalse(
            black.observe(
                item: item, positionMs: 6_500,
                frameReady: false, localTargetExpected: true,
                hasVideoSource: true,
                playing: true
            ),
            "one item enters the ladder once, not on every later sample"
        )

        // A ready frame on the current visible layer is the end of the matter.
        var decoding = BlackFrameWatchdog()
        for step in 0...20 {
            XCTAssertFalse(decoding.observe(
                item: item, positionMs: step * 500,
                frameReady: true, localTargetExpected: true,
                hasVideoSource: true,
                playing: true
            ))
        }
        XCTAssertTrue(decoding.presentedVideo)

        // Audiobooks do not need a video layer.
        var audioOnly = BlackFrameWatchdog()
        for step in 0...20 {
            XCTAssertFalse(audioOnly.observe(
                item: item, positionMs: step * 500,
                frameReady: false, localTargetExpected: true,
                hasVideoSource: false,
                playing: true
            ))
        }

        // Neither a paused transport nor a seek is six seconds of black.
        var paused = BlackFrameWatchdog()
        for step in 0...20 {
            XCTAssertFalse(paused.observe(
                item: item, positionMs: step * 500,
                frameReady: false, localTargetExpected: true,
                hasVideoSource: true,
                playing: false
            ))
        }
        var seeking = BlackFrameWatchdog()
        XCTAssertFalse(seeking.observe(
            item: item, positionMs: 0,
            frameReady: false, localTargetExpected: true,
            hasVideoSource: true,
            playing: true
        ))
        XCTAssertFalse(seeking.observe(
            item: item, positionMs: 600_000,
            frameReady: false, localTargetExpected: true,
            hasVideoSource: true,
            playing: true
        ))
        XCTAssertEqual(seeking.blackMs, 0)
    }

    /// A device log has to say which rung a failure bought, and what bought
    /// it — the two client-observed verdicts carry no AVFoundation error to
    /// print at all.
    @MainActor
    func testApplePlaybackFailureDetailNamesTheLadderRungItBought() {
        XCTAssertEqual(
            PlayerController.playbackFailureDetail(
                error: NSError(domain: "CoreMediaErrorDomain", code: -12927, userInfo: [:]),
                eventDomain: "CoreMediaErrorDomain",
                eventStatus: -12927,
                eventComment: nil,
                ladderStep: PlaybackCompatibilityLadderStep(
                    cause: .itemFailure,
                    fallback: .transcode
                )
            ),
            "error=CoreMediaErrorDomain:-12927 · event=CoreMediaErrorDomain:-12927 · cause=item-failed · ladder=transcode"
        )
        XCTAssertEqual(
            PlayerController.playbackFailureDetail(
                error: nil,
                eventDomain: nil,
                eventStatus: nil,
                eventComment: nil,
                ladderStep: PlaybackCompatibilityLadderStep(
                    cause: .readinessTimeout,
                    fallback: .hdrBase
                )
            ),
            "cause=readiness-timeout · ladder=hdr-base"
        )
        XCTAssertEqual(
            PlayerController.playbackFailureDetail(
                error: nil,
                eventDomain: nil,
                eventStatus: nil,
                eventComment: nil,
                ladderStep: PlaybackCompatibilityLadderStep(
                    cause: .blackFrames,
                    fallback: .none
                )
            ),
            "cause=black-frames · ladder=none",
            "a verdict with no rung left still has to be visible in the log"
        )
    }

    @MainActor
    func testAutomaticSubtitlesApplyTheServersPickInsteadOfRederivingIt() {
        // The Scary Movie shape, as the decision hands it over: the server ran
        // `select_tracks` and stamped `default` on exactly the track it chose,
        // so the muxer's own Italian default is already gone from the wire.
        // The client applies that answer and does not re-derive one.
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "ita", title: "Forced",
                default: false, forced: true, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "subrip", language: "ita", title: "Regular",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 2, codec: "subrip", language: "eng", title: "Forced",
                default: true, forced: false, text: true
            ),
            SubtitleTrack(
                index: 3, codec: "subrip", language: "eng", title: "Regular",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 4, codec: "subrip", language: "eng", title: "SDH",
                default: false, forced: false, text: true
            ),
        ]

        XCTAssertEqual(PlayerController.automaticSubtitleIndex(tracks), 2)

        // No pick at all — the server's Auto mode under matching audio, or an
        // operator's Off — selects nothing. The client has no fallback rule of
        // its own to reach past that with.
        let unpicked = tracks.map { track -> SubtitleTrack in
            var copy = track
            copy.default = false
            return copy
        }
        XCTAssertNil(PlayerController.automaticSubtitleIndex(unpicked))

        // Anything the server can choose is applied, including a track in
        // another language or with no language tag at all: those are its
        // rules — dual-audio anime, untagged eligibility, the subtitle mode —
        // and this client no longer keeps a second copy of them.
        var untagged = unpicked
        untagged[1] = SubtitleTrack(
            index: 1, codec: "subrip", language: nil, title: nil,
            default: true, forced: false, text: true
        )
        XCTAssertEqual(PlayerController.automaticSubtitleIndex(untagged), 1)
    }

    /// Pins every row of the standing subtitle rule: automatic selection never
    /// starts a burn, except a forced track, which may. Rows that return nil
    /// are the point — an encoder slot per play, H.264 SDR, HDR gone, is what
    /// the deleted `?? matching.first` tail used to buy.
    @MainActor
    func testAutomaticSubtitlePolicyPinsAllFourRowsOfTheSubtitleRule() {
        // Row 1 — a forced track selected by the server (the `default` wire
        // flag is its pick), whatever the codec. A forced PGS is the one burn
        // automatic selection is allowed to start, because a film whose foreign
        // dialogue is unsubtitled is not watchable at all.
        let forcedBitmap = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "Forced",
                default: true, forced: true, text: false
            ),
            SubtitleTrack(
                index: 1, codec: "subrip", language: "eng", title: "Regular",
                default: false, forced: false, text: true
            ),
        ]
        XCTAssertEqual(
            PlayerController.automaticSubtitleIndex(forcedBitmap),
            0,
            "forced-PGS is the one permitted automatic burn"
        )
        // Both forced signals reach the same carve-out: some muxes set only the
        // title.
        let titleOnlyForcedBitmap = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "Forced Narrative",
                default: true, forced: false, text: false
            ),
        ]
        XCTAssertTrue(PlayerController.isForcedSubtitle(titleOnlyForcedBitmap[0]))
        XCTAssertEqual(
            PlayerController.automaticSubtitleIndex(titleOnlyForcedBitmap),
            0
        )

        // Row 2 — default-flagged native text goes on through the free
        // rendition path: no encoder, no restart.
        let defaultText = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "English",
                default: true, forced: false, text: true
            ),
        ]
        XCTAssertEqual(
            PlayerController.automaticSubtitleIndex(defaultText),
            0
        )

        // Row 3 — the standard 4K disc remux: the only English track is a
        // default-flagged PGS. Cold start stays a copy.
        let defaultBitmapOnly = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "English",
                default: true, forced: false, text: false
            ),
        ]
        XCTAssertNil(
            PlayerController.automaticSubtitleIndex(defaultBitmapOnly),
            "a default-flagged bitmap track must never cold-start a burn transcode"
        )
        let defaultStyled = [
            SubtitleTrack(
                index: 0, codec: "ass", language: "eng", title: "Signs",
                default: true, forced: false, text: false
            ),
        ]
        XCTAssertNil(
            PlayerController.automaticSubtitleIndex(defaultStyled),
            "styled ASS cannot become a WebVTT rendition, so it burns — never automatically"
        )

        // Row 4 — merely the same language, under audio that already speaks it.
        // This is the deleted tail: an unflagged English track no longer
        // captions every English film, and an unflagged English PGS no longer
        // transcodes one. The audio language is what the real call site passes
        // (`audioLanguage: chosenAudio?.language`), and it is the server's own
        // `SubMode::Auto` rule: only the floor stays eligible when the audio
        // already speaks the preferred subtitle language. Japanese audio with
        // an unflagged English SRT is the opposite case and does get subtitles
        // — see `testAutomaticSubtitlesHonorTheServersAutoSubtitleMode`.
        let unflaggedText = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "English",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "subrip", language: "eng", title: "SDH",
                default: false, forced: false, text: true
            ),
        ]
        XCTAssertNil(
            PlayerController.automaticSubtitleIndex(unflaggedText)
        )
        let unflaggedBitmapOnly = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "English",
                default: false, forced: false, text: false
            ),
        ]
        XCTAssertNil(
            PlayerController.automaticSubtitleIndex(unflaggedBitmapOnly),
            "unflagged English PGS only: cold start must attach no encoder"
        )

        // Language policy belongs to the server. If it marks this Italian
        // native track as the selection, the client applies that answer.
        let italianDefault = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "ita", title: "Italiano",
                default: true, forced: false, text: true
            ),
        ]
        XCTAssertEqual(PlayerController.automaticSubtitleIndex(italianDefault), 0)
    }

    /// The no-overlap guard stays (two replacements share a `playback_id`), but
    /// intent that lands during one is now queued rather than dropped.
    func testASeekDuringAStreamChangeIsQueuedAndReplayedExactlyOnce() {
        var queue = PlayerReopenQueue()

        // Nothing in flight: the request opens immediately and queues nothing.
        let immediate = queue.request(10_000, changeInFlight: false)
        XCTAssertEqual(immediate?.positionMs, 10_000)
        XCTAssertNil(queue.pendingMs)

        // A burst of tvOS 30-second step-seeks landing during that change. Each
        // is remembered instead of vanishing, the newest wins, and none of them
        // starts a second, overlapping replacement.
        let firstStep = queue.request(40_000, changeInFlight: true)
        let secondStep = queue.request(70_000, changeInFlight: true)
        let thirdStep = queue.request(100_000, changeInFlight: true)
        XCTAssertNil(firstStep)
        XCTAssertNil(secondStep)
        XCTAssertNil(thirdStep)
        XCTAssertEqual(queue.pendingMs, 100_000)

        // Exactly one trailing reopen, at the position of the last press —
        // not the one the change started from.
        let trailing = queue.takePending()
        let secondTrailing = queue.takePending()
        XCTAssertEqual(trailing?.positionMs, 100_000)
        XCTAssertNil(secondTrailing, "the trailing reopen runs once, not once per request")

        // A track change naming the position already being opened must still
        // reopen: it is the session recipe that has to change, not the timeline.
        let trackChangeStart = queue.request(100_000, changeInFlight: false)
        let queuedTrackChange = queue.request(100_000, changeInFlight: true)
        let trackChangeTrailing = queue.takePending()
        XCTAssertEqual(trackChangeStart?.positionMs, 100_000)
        XCTAssertNil(queuedTrackChange)
        XCTAssertEqual(
            trackChangeTrailing?.positionMs,
            100_000,
            "a queued request at the same position still has to rebuild the session"
        )

        // A failed change, or a stopped player, drops the queue rather than
        // reopening a stream that is already gone.
        let orphaned = queue.request(5_000, changeInFlight: true)
        XCTAssertNil(orphaned)
        queue.clear()
        XCTAssertNil(queue.pendingMs)
        let afterClear = queue.takePending()
        XCTAssertNil(afterClear)
    }

    // MARK: - Bound same-session stall reopen (§7.3 / ADAPTIVE-QUALITY.md)

    private func stallIntent(
        previousSessionId: String = "session-a",
        requestId: String = "request-1"
    ) -> PlayerOpenIntent {
        .stallReopen(
            StallReopenTicket(previousSessionId: previousSessionId, requestId: requestId)
        )
    }

    private func createBody(height: Int? = nil) -> CreateSessionRequest {
        CreateSessionRequest(playbackId: "playback-1", height: height)
    }

    /// The whole wire shape of one recovery: the exact predecessor, the typed
    /// cause, and the ticket's own request id so a transport replay recovers
    /// the persisted answer instead of stepping the ladder again.
    func testAStallReopenNamesItsPredecessorAndCarriesTheTypedCause() {
        let body = PlayerController.applyOpenIntent(
            to: createBody(),
            intent: stallIntent(),
            currentSessionId: "session-a",
            selectedHeight: nil
        )

        XCTAssertEqual(body.previousSessionId, "session-a")
        XCTAssertEqual(body.reopenReason, "stall")
        XCTAssertEqual(body.requestId, "request-1")
        XCTAssertEqual(body.qualityAuto, true)
    }

    /// A seek, a quality change, or a recovery that finished first has already
    /// replaced the session the ticket names. The server refuses a create
    /// naming a session it no longer runs, so the binding is dropped rather
    /// than sent into a guaranteed 400.
    func testAStaleStallTicketReopensUnboundInsteadOfNamingADeadSession() {
        let body = PlayerController.applyOpenIntent(
            to: createBody(),
            intent: stallIntent(previousSessionId: "session-a"),
            currentSessionId: "session-b",
            selectedHeight: nil
        )

        XCTAssertNil(body.previousSessionId)
        XCTAssertNil(body.reopenReason)
        XCTAssertEqual(body.qualityAuto, true)
    }

    /// Direct play has no session to name at all.
    func testAStallTicketIsDroppedWhenNoSessionIsPlaying() {
        let body = PlayerController.applyOpenIntent(
            to: createBody(),
            intent: stallIntent(),
            currentSessionId: nil,
            selectedHeight: nil
        )

        XCTAssertNil(body.previousSessionId)
        XCTAssertNil(body.reopenReason)
    }

    /// The live defect this field exists for: a subtitle burn posts the source
    /// height as a promise about the output while the viewer is still on Auto.
    /// Without `quality_auto` the server reads that as a sticky manual pick and
    /// the session can never be stepped down again.
    func testAPromiseHeightUnderAutoStillDeclaresTheViewerChoseAuto() {
        let burn = PlayerController.applyOpenIntent(
            to: createBody(height: 2_160),
            intent: .normal,
            currentSessionId: "session-a",
            selectedHeight: nil
        )
        XCTAssertEqual(burn.height, 2_160)
        XCTAssertEqual(
            burn.qualityAuto,
            true,
            "a burn's promise height is not an answer to the quality menu"
        )

        let manual = PlayerController.applyOpenIntent(
            to: createBody(height: 720),
            intent: .normal,
            currentSessionId: "session-a",
            selectedHeight: 720
        )
        XCTAssertEqual(
            manual.qualityAuto,
            false,
            "an explicitly picked rung stays sticky across a stall"
        )
    }

    /// The client owns the bound the server deliberately does not implement:
    /// at or below the ladder floor the same rung comes back every time.
    func testTheFloorBudgetStopsRecoveryOnceReopensStopBuyingALowerRung() {
        var budget = StallReopenBudget()
        XCTAssertTrue(budget.allowsAnotherAttempt)

        // A real descent down the ladder never spends budget.
        budget.resolved(height: 720, previousHeight: 1_080, at: 600_000)
        budget.resolved(height: 480, previousHeight: 720, at: 605_000)
        budget.resolved(height: 360, previousHeight: 480, at: 610_000)
        XCTAssertTrue(budget.allowsAnotherAttempt)
        XCTAssertEqual(budget.floorAttempts, 0)

        // The floor is the predecessor's own rung, not 360: a starved prior
        // settles at MIN_HEIGHT and a sub-360 source resolves below the ladder.
        budget.resolved(height: 144, previousHeight: 144, at: 615_000)
        XCTAssertTrue(budget.allowsAnotherAttempt, "one retry is still worth taking")
        budget.resolved(height: 144, previousHeight: 144, at: 620_000)
        XCTAssertFalse(
            budget.allowsAnotherAttempt,
            "the server repeats the floor rung forever; only this bound ends it"
        )

        // The tight loop cannot buy itself more attempts: five seconds of
        // recovered playback rearms the stall detector, and that is exactly the
        // interval this bound has to survive.
        budget.observedStall(at: 625_000)
        XCTAssertFalse(budget.allowsAnotherAttempt)

        // Viewer intent — a seek, a quality change, a new title — retires it.
        budget.reset()
        XCTAssertTrue(budget.allowsAnotherAttempt)
    }

    /// The bound is on one starvation episode, not on the whole film. A blip
    /// ten minutes in must not leave the remaining hour with no automatic
    /// recovery at all.
    func testAMinuteOfRecoveredFilmStartsAFreshEpisode() {
        var budget = StallReopenBudget()
        budget.resolved(height: 144, previousHeight: 144, at: 600_000)
        budget.resolved(height: 144, previousHeight: 144, at: 606_000)
        XCTAssertFalse(budget.allowsAnotherAttempt)

        // Still the same episode.
        budget.observedStall(at: 640_000)
        XCTAssertFalse(budget.allowsAnotherAttempt)

        // A full minute of film later the link demonstrably recovered.
        budget.observedStall(at: 666_000)
        XCTAssertTrue(budget.allowsAnotherAttempt)
    }

    /// `StartResponse.height` is `0` for a remux of an unprobed source, and
    /// absent entirely from a server predating the field. Neither is evidence
    /// that a lower rung was bought, and reading them as progress would restore
    /// the unbounded loop the budget exists to close.
    func testAnUnstatedHeightIsNotEvidenceOfAStepDown() {
        var unprobed = StallReopenBudget()
        unprobed.resolved(height: 0, previousHeight: 0, at: 10_000)
        unprobed.resolved(height: 0, previousHeight: 0, at: 15_000)
        XCTAssertFalse(unprobed.allowsAnotherAttempt)

        var legacyServer = StallReopenBudget()
        legacyServer.resolved(height: nil, previousHeight: nil, at: 10_000)
        legacyServer.resolved(height: nil, previousHeight: nil, at: 15_000)
        XCTAssertFalse(legacyServer.allowsAnotherAttempt)

        // A step up is not a step down either.
        var stepUp = StallReopenBudget()
        stepUp.resolved(height: 720, previousHeight: 480, at: 10_000)
        XCTAssertEqual(stepUp.floorAttempts, 1)
    }

    /// The transition itself, not just the counter behind it: an exhausted
    /// floor budget turns the recovery arm of the stall state machine into the
    /// ordinary stall failure, and nothing else changes shape.
    func testAnExhaustedFloorBudgetTurnsRecoveryIntoTheOrdinaryStallFailure() {
        let stopped = PlayerController.stallRecoveryDecision(
            .reopen,
            transport: .serverSession,
            budgetAllowsAnotherAttempt: false,
            kind: .buffering
        )
        XCTAssertEqual(stopped, .stop(PlaybackStallKind.buffering.terminalState))

        // With budget left, the reopen stands.
        XCTAssertEqual(
            PlayerController.stallRecoveryDecision(
                .reopen,
                transport: .serverSession,
                budgetAllowsAnotherAttempt: true,
                kind: .buffering
            ),
            .reopen
        )

        // An offline package has no rung and no server; the ladder's floor
        // budget must not decide anything about it.
        XCTAssertEqual(
            PlayerController.stallRecoveryDecision(
                .reopen,
                transport: .offlineAsset,
                budgetAllowsAnotherAttempt: false,
                kind: .silent
            ),
            .reopen
        )

        // A decision that was already terminal keeps its own message.
        XCTAssertEqual(
            PlayerController.stallRecoveryDecision(
                .stop(PlaybackStallKind.silent.terminalState),
                transport: .serverSession,
                budgetAllowsAnotherAttempt: false,
                kind: .silent
            ),
            .stop(PlaybackStallKind.silent.terminalState)
        )
    }

    /// The two bounds landed independently — the ladder floor here, the
    /// rolling storm cap on `main` — and the order the merge chose between
    /// them is a behavioral decision, not a formatting one.
    ///
    /// `admit()` records a timestamp, so asking it first charges a rolling
    /// slot to a reopen the floor then refuses. Reverting to that order leaves
    /// the assertions below failing: the floor-stopped stall would consume a
    /// slot, and the unrelated stall a minute later would find the cap already
    /// two-thirds spent.
    ///
    /// (The test this comment documents is
    /// `testAFloorStoppedStallDoesNotSpendARollingReopenSlot`, below.)

    /// Stall kinds retain distinct diagnostics and viewer wording, but none
    /// synthesizes a decoder or network cause for the control plane.

    /// The server's seven hold reasons, in the viewer's words.
    ///
    /// A viewer reading `working_set` learns less than one reading a sentence,
    /// and a reason this client has never heard of is a newer server rather
    /// than a broken one — so it falls back to the generic line instead of
    /// showing the wire name or nothing at all.
    func testEveryHoldReasonHasSomethingAViewerCanRead() {
        for reason in ["demand", "time", "bytes", "global", "ahead", "working_set", "no_room"] {
            let notice = PlayerController.holdNotice(reason)
            // A sentence, not a token. `ahead` legitimately appears inside its
            // own sentence, so the test is that the viewer gets prose rather
            // than that a particular word is absent.
            XCTAssertTrue(notice.hasSuffix("."), "\(reason) is not a sentence")
            XCTAssertGreaterThan(notice.count, reason.count + 8,
                                 "\(reason) reads like its wire name")
            XCTAssertNotEqual(notice, reason)
        }
        XCTAssertEqual(PlayerController.holdNotice("a reason from a newer server"),
                       "Waiting for the server.")
        XCTAssertEqual(PlayerController.holdNotice(nil), "Waiting for the server.")
    }

    func testPlaybackBufferHoldsNameTheBufferLimit() {
        for reason in ["working_set", "no_room"] {
            XCTAssertEqual(PlayerController.holdNotice(reason),
                "The server’s playback buffer limit has been reached.")
        }
    }


    func testTimerOnlyStallsRemainUnknownToTheServer() {
        // A stationary clock identifies failed presentation, not its cause.
        // Actual AVPlayer item failures exercise the separate error ladder.
        for kind in [PlaybackStallKind.buffering, .silent, .delivery] {
            let evidence = PlayerController.stallEvidence(for: kind)
            XCTAssertEqual(evidence.decoderState, .unknown)
            XCTAssertNil(evidence.errorCode)
            XCTAssertNil(evidence.errorDetail)
            let bounded = evidence.bounded
            XCTAssertNotNil(bounded, "\(kind) produced evidence the wire discards")
            XCTAssertEqual(bounded?.decoderState, .unknown)
        }
    }

    func testAFloorStoppedStallDoesNotSpendARollingReopenSlot() {
        var storm = RecoveryReopenBudget()

        // The floor is exhausted, so this stall stops. It must cost the storm
        // cap nothing: no reopen was ever issued.
        XCTAssertEqual(
            PlayerController.boundedStallRecoveryDecision(
                .reopen,
                transport: .serverSession,
                budgetAllowsAnotherAttempt: false,
                kind: .buffering,
                reopenStorm: &storm,
                now: 100
            ),
            .stop(PlaybackStallKind.buffering.terminalState)
        )
        XCTAssertTrue(storm.reopenTimes.isEmpty, "a reopen that never happened is not a reopen")

        // All three rolling slots therefore remain for real reopens.
        for (index, at) in [101.0, 102.0, 103.0].enumerated() {
            XCTAssertEqual(
                PlayerController.boundedStallRecoveryDecision(
                    .reopen,
                    transport: .serverSession,
                    budgetAllowsAnotherAttempt: true,
                    kind: .buffering,
                    reopenStorm: &storm,
                    now: at
                ),
                .reopen,
                "rolling slot \(index + 1) of 3 must still be available"
            )
        }

        // And the storm cap still closes on the fourth, with the message that
        // belongs to the stall that hit it.
        XCTAssertEqual(
            PlayerController.boundedStallRecoveryDecision(
                .reopen,
                transport: .serverSession,
                budgetAllowsAnotherAttempt: true,
                kind: .delivery,
                reopenStorm: &storm,
                now: 104
            ),
            .stop(PlaybackStallKind.delivery.terminalState)
        )
    }

    /// A reach expansion the merge created and neither side had on its own:
    /// `main`'s server-truth delivery watchdog funnels into
    /// `retrySameDeliveryAfterStall`. So a wedge that AVPlayer never reported
    /// is bounded by the same floor and stops with its own message.
    ///
    /// What intent that reopen carries is no longer asserted here, because
    /// there is no longer a client function that decides it: A-04 deleted the
    /// `stallReopenIntent` minter. `retrySameDeliveryAfterStall` reopens with
    /// `intent: .sameDeliveryRepair`, which keeps the recovery budgets and
    /// carries no server ticket, so nothing this arm produces is
    /// `.stallReopen`. The wire it used to mint onto is untouched.
    func testTheDeliveryWatchdogIsBoundedByItsFloorAndStopsWithItsOwnMessage() {
        var storm = RecoveryReopenBudget()

        // With floor budget left, a watchdog-detected starvation reopens, and
        // that reopen is bound exactly like a buffering stall.
        XCTAssertEqual(
            PlayerController.boundedStallRecoveryDecision(
                .reopen,
                transport: .serverSession,
                budgetAllowsAnotherAttempt: true,
                kind: .delivery,
                reopenStorm: &storm,
                now: 200
            ),
            .reopen
        )
        // At the floor it stops with the delivery-specific message rather than
        // the generic buffering one, so the failure screen still names what
        // actually went wrong.
        let stopped = PlayerController.boundedStallRecoveryDecision(
            .reopen,
            transport: .serverSession,
            budgetAllowsAnotherAttempt: false,
            kind: .delivery,
            reopenStorm: &storm,
            now: 201
        )
        XCTAssertEqual(stopped, .stop(PlaybackStallKind.delivery.terminalState))
        XCTAssertNotEqual(
            PlaybackStallKind.delivery.terminalState.message,
            PlaybackStallKind.buffering.terminalState.message
        )

        // An offline package reaches this arm too and has no rung to step to;
        // the floor must stay out of its way.
        XCTAssertEqual(
            PlayerController.boundedStallRecoveryDecision(
                .reopen,
                transport: .offlineAsset,
                budgetAllowsAnotherAttempt: false,
                kind: .delivery,
                reopenStorm: &storm,
                now: 202
            ),
            .reopen
        )
    }

    /// A hold answers why the producer paused, which is a different question
    /// from whether this client may fetch bytes the server has already
    /// published. The stalls that ask the second question — a delivery wedge,
    /// and the buffering stall that is the same wedge read from the decoder's
    /// side — are not the server's to decide.
    func testAHoldDoesNotGetToDecideAStallThatOnlyAReopenCanFix() {
        // A delivery wedge is one by construction: the detector that names it
        // cannot fire on anything else, so no status reading rescues the hold.
        XCTAssertFalse(PlayerController.holdMayDecideStall(
            kind: .delivery, publishedEndMs: 200_000, fetchedEndMs: 150_000, runwaySeconds: 0
        ))
        XCTAssertFalse(PlayerController.holdMayDecideStall(
            kind: .delivery, publishedEndMs: 200_000, fetchedEndMs: 199_000, runwaySeconds: 55
        ))
        XCTAssertFalse(PlayerController.holdMayDecideStall(
            kind: .delivery, publishedEndMs: nil, fetchedEndMs: nil, runwaySeconds: nil
        ))

        // Ten seconds of published media unfetched with the runway gone is the
        // same freeze, reported by AVPlayer instead of by the server's clock.
        XCTAssertFalse(PlayerController.holdMayDecideStall(
            kind: .buffering, publishedEndMs: 200_000, fetchedEndMs: 190_000, runwaySeconds: 10
        ))
        XCTAssertFalse(
            PlayerController.holdMayDecideStall(
                kind: .buffering, publishedEndMs: 200_000, fetchedEndMs: 150_000, runwaySeconds: nil
            ),
            "an unknown runway is not evidence of health"
        )

        // A player holding substantial contiguous media has crossed the
        // supply boundary already. The monitor's play nudge and bounded native
        // recovery are not decisions a producer hold may postpone.
        XCTAssertFalse(PlayerController.holdMayDecideStall(
            kind: .buffering, publishedEndMs: 200_000, fetchedEndMs: 200_000, runwaySeconds: 22
        ))
        // A backlog under the pending threshold is the tail of a stream.
        XCTAssertTrue(PlayerController.holdMayDecideStall(
            kind: .buffering, publishedEndMs: 200_000, fetchedEndMs: 190_001, runwaySeconds: 0
        ))
        XCTAssertTrue(
            PlayerController.holdMayDecideStall(
                kind: .buffering, publishedEndMs: nil, fetchedEndMs: nil, runwaySeconds: 0
            ),
            "numbers the poll never carried cannot evidence a wedge"
        )

        // A silent freeze has bytes in hand and is starved of nothing, so
        // production cannot explain it. The HDR/native recovery owner keeps
        // the case without waiting for the producer.
        XCTAssertFalse(PlayerController.holdMayDecideStall(
            kind: .silent, publishedEndMs: 200_000, fetchedEndMs: 150_000, runwaySeconds: 0
        ))
        XCTAssertFalse(PlayerController.holdMayDecideStall(
            kind: .silent,
            publishedEndMs: 200_000,
            fetchedEndMs: 150_000,
            runwaySeconds: 0,
            durationMs: PlayerController.controlStallDeferralDeadlineMs
        ), "even a decoder hold cannot own the frozen picture past the absolute deadline")
    }

    /// The monitor normally samples every two seconds, but the control plane
    /// gets exactly the remainder of the twenty-second stall budget — not the
    /// remainder plus one scheduler tick.
    func testRecoveryMonitorWakesAtTheAbsoluteControlDeadline() {
        XCTAssertEqual(
            PlayerController.recoveryPollDelayMs(now: 100, deferredDeadline: nil),
            2_000
        )
        XCTAssertEqual(
            PlayerController.recoveryPollDelayMs(now: 100, deferredDeadline: 105),
            2_000,
            "a distant deadline preserves the normal health cadence"
        )
        XCTAssertEqual(
            PlayerController.recoveryPollDelayMs(now: 100, deferredDeadline: 100.250),
            250,
            "the last sleep lands on the absolute deadline"
        )
        XCTAssertEqual(
            PlayerController.recoveryPollDelayMs(now: 100, deferredDeadline: 100.000_1),
            1,
            "sub-millisecond remainders round late, never early"
        )
        XCTAssertEqual(
            PlayerController.recoveryPollDelayMs(now: 100, deferredDeadline: 99),
            0,
            "an expired verdict is handled without another cadence delay"
        )
    }

    /// The wedge signature is the server's own, and both of its thresholds are
    /// `DeliveryStarvationDetector`'s — so the reopen that drops its ticket and
    /// the watchdog that fires one read the same numbers.
    func testTheWedgeSignatureIsTheDeliveryDetectorsOwnThresholds() {
        func wedge(_ idle: Int?, published: Int? = 200_000, fetched: Int? = 190_000) -> Bool {
            PlayerController.isDeliveryWedge(
                kind: .buffering,
                deliveredIdleMs: idle,
                publishedEndMs: published,
                fetchedEndMs: fetched
            )
        }

        XCTAssertEqual(DeliveryStarvationDetector.deliveredIdleThresholdMs, 16_000)
        XCTAssertEqual(DeliveryStarvationDetector.pendingMediaThresholdMs, 10_000)

        XCTAssertTrue(wedge(16_000))
        XCTAssertFalse(wedge(15_999), "delivery silence one millisecond short is cadence")
        XCTAssertFalse(
            wedge(16_000, fetched: 190_001),
            "a backlog one millisecond short of the floor is a stream tail"
        )

        // A server predating the fields, or a session with no delivery yet,
        // says nothing about a wedge either way.
        XCTAssertFalse(wedge(nil))
        XCTAssertFalse(wedge(60_000, published: nil))
        XCTAssertFalse(wedge(60_000, fetched: nil))
    }

    /// The call site, not only the rule. In explicit lease mode the stall is
    /// itself what makes the server answer `hold`, so a hold allowed to decide
    /// a wedge leaves the loop no exit but the viewer backing out.
    @MainActor
    func testAHeldWedgeSpendsNothingAndSaysNothingSoTheReopenCanAnswer() {
        let controller = PlayerController()
        let wedge = PlaybackStallEvent(
            kind: .delivery, action: .reopen, positionMs: 40_000, durationMs: 19_000
        )

        for reason in ["demand", "time", "bytes", "global", "ahead", "working_set", "no_room"] {
            let decided = controller.applyStallVerdict(
                ControlAction(type: "hold", reason: reason), event: wedge
            )
            XCTAssertFalse(
                decided,
                "\(reason) vetoed the only thing that could clear the wedge"
            )
            XCTAssertEqual(
                controller.surface.surface.kind,
                .none,
                "\(reason) spent a viewer-facing surface on a stall it did not decide"
            )
            XCTAssertFalse(controller.isPlaybackBlocked)
        }

        // A silent freeze already received the monitor's one native play
        // reevaluation. Production cannot defer the decoder/attachment owner.
        let freeze = PlaybackStallEvent(
            kind: .silent, action: .reopen, positionMs: 40_000, durationMs: 19_000
        )
        let held = controller.applyStallVerdict(
            ControlAction(type: "hold", reason: "demand"), event: freeze
        )
        XCTAssertFalse(held)
        XCTAssertEqual(controller.surface.surface.kind, .none)
        XCTAssertFalse(controller.isPlaybackBlocked)

        let expired = PlaybackStallEvent(
            kind: .silent,
            action: .reopen,
            positionMs: 40_000,
            durationMs: PlayerController.controlStallDeferralDeadlineMs
        )
        XCTAssertFalse(controller.applyStallVerdict(
            ControlAction(type: "hold", reason: "demand"), event: expired
        ))
        XCTAssertFalse(controller.applyStallVerdict(
            ControlAction(type: "retry_resource", reason: "reader_failed", afterMs: 1_000),
            event: expired
        ), "a pacing verdict cannot restart the absolute stall clock")

        // A terminal verdict is untouched: it still decides, and the viewer
        // still reads the server's words rather than this client's guess.
        let ended = PlayerController()
        let stopped = ended.applyStallVerdict(
            ControlAction(type: "terminal", message: "The library moved."), event: wedge
        )
        XCTAssertTrue(stopped)
        XCTAssertTrue(ended.isPlaybackBlocked)
        XCTAssertEqual(ended.surface.surface.cls, .stopped)
        XCTAssertEqual(ended.surface.surface.source, "owner_stopped")
        XCTAssertEqual(ended.surface.surface.detail, "The library moved.")
        XCTAssertTrue(
            ended.surface.surface.playerStopped,
            "a blocking surface is only ever drawn over a player its owner stopped"
        )
    }

    /// Every timer-only presentation stall uses the same unticketed repair.
    /// The body retains Auto and the selected recipe while omitting the only
    /// field pair that authorizes the server to step quality down.
    func testPresentationStallRepairPreservesTheRecipeWithoutAQualityTicket() {
        let unbound = PlayerController.applyOpenIntent(
            to: createBody(height: 2_160),
            intent: .sameDeliveryRepair,
            currentSessionId: "session-a",
            selectedHeight: nil
        )
        XCTAssertNil(unbound.previousSessionId)
        XCTAssertNil(unbound.reopenReason)
        XCTAssertEqual(unbound.height, 2_160)
        XCTAssertEqual(unbound.qualityAuto, true, "the viewer is still on Auto")

        let manual = PlayerController.applyOpenIntent(
            to: createBody(height: 720),
            intent: .sameDeliveryRepair,
            currentSessionId: "session-a",
            selectedHeight: 720
        )
        XCTAssertNil(manual.previousSessionId)
        XCTAssertNil(manual.reopenReason)
        XCTAssertEqual(manual.height, 720)
        XCTAssertEqual(manual.qualityAuto, false, "manual quality remains sticky")

        // The server-truth delivery detector still distinguishes its message,
        // but does not change the request classification.
        XCTAssertTrue(PlayerController.isDeliveryWedge(
            kind: .delivery, deliveredIdleMs: nil, publishedEndMs: nil, fetchedEndMs: nil
        ))
        XCTAssertFalse(PlayerController.isDeliveryWedge(
            kind: .buffering, deliveredIdleMs: nil, publishedEndMs: nil, fetchedEndMs: nil
        ))
    }

    /// Dropping the ticket changes no recovery bound.
    func testAnUnticketedPresentationRepairStillGetsOneAttemptUnderTheSameBounds() {
        var recovery = SameDeliveryStallRecoveryState()
        XCTAssertEqual(recovery.next(for: .delivery), .reopen)
        XCTAssertEqual(
            recovery.next(for: .delivery),
            .stop(PlaybackStallKind.delivery.terminalState),
            "an unticketed reopen is still one reopen"
        )

        var storm = RecoveryReopenBudget()
        XCTAssertTrue(storm.admit(at: 300))
        XCTAssertTrue(storm.admit(at: 301.5))
        XCTAssertTrue(storm.admit(at: 303))
        XCTAssertFalse(storm.admit(at: 304.5))
    }

    /// One stall, one step. Whatever the drain loop replays after a bound
    /// reopen carries its own cause, so a queued viewer command cannot be
    /// reissued as a second step-down of the same recovery.
    func testATransportReplayCannotStepTheLadderDownTwice() {
        var queue = PlayerReopenQueue()
        let ticket = stallIntent()

        // The stall lands while a track change is in flight and is queued.
        XCTAssertNil(queue.request(30_000, intent: ticket, changeInFlight: true))
        XCTAssertEqual(queue.takePending(), PlayerReopenRequest(positionMs: 30_000, intent: ticket))

        // Nothing bound survives to be replayed a second time.
        XCTAssertNil(queue.takePending())

        // And the create built from that one ticket is idempotent: the same
        // request id, so a transport replay returns the answer already
        // persisted for it rather than resolving a second rung down.
        let first = PlayerController.applyOpenIntent(
            to: createBody(),
            intent: ticket,
            currentSessionId: "session-a",
            selectedHeight: nil
        )
        let replay = PlayerController.applyOpenIntent(
            to: createBody(),
            intent: ticket,
            currentSessionId: "session-a",
            selectedHeight: nil
        )
        XCTAssertEqual(first.requestId, replay.requestId)
    }

    /// A seek or track change racing a stall is deterministic: last writer
    /// wins, cause included. The viewer's command builds its own session, which
    /// supersedes the predecessor the stall ticket names — so carrying that
    /// binding forward would post a create the server is bound to refuse.
    func testAViewerCommandRacingAStallDropsTheStallBinding() {
        var queue = PlayerReopenQueue()

        // Stall first, then the viewer scrubs.
        XCTAssertNil(queue.request(30_000, intent: stallIntent(), changeInFlight: true))
        XCTAssertNil(queue.request(90_000, changeInFlight: true))
        XCTAssertEqual(queue.takePending(), PlayerReopenRequest(positionMs: 90_000))

        // The other order: a stall observed after the viewer's command is a
        // genuine recovery and keeps its binding.
        XCTAssertNil(queue.request(90_000, changeInFlight: true))
        XCTAssertNil(queue.request(30_000, intent: stallIntent(), changeInFlight: true))
        XCTAssertEqual(
            queue.takePending(),
            PlayerReopenRequest(positionMs: 30_000, intent: stallIntent())
        )
    }

    /// The residual #247 left on record: a retryable failure that fires after
    /// the claim was normalized replays as `400 invalid stall reopen` for the
    /// same `request_id`. Recovery is still wanted, so the identical recipe is
    /// re-posted unbound under a fresh identity.
    func testARefusedStallReopenFallsBackToAnUnboundCreate() throws {
        let bound = PlayerController.applyOpenIntent(
            to: createBody(height: 1_080),
            intent: stallIntent(),
            currentSessionId: "session-a",
            selectedHeight: nil
        )

        let retry = try XCTUnwrap(
            PlayerController.unboundStallRetry(for: bound, after: APIError.http(400))
        )
        XCTAssertNil(retry.previousSessionId)
        XCTAssertNil(retry.reopenReason)
        XCTAssertNotEqual(
            retry.requestId,
            bound.requestId,
            "the refused claim already consumed that identity"
        )
        // Everything about the delivery is unchanged; only the binding went.
        XCTAssertEqual(retry.height, 1_080)
        XCTAssertEqual(retry.qualityAuto, true)
        XCTAssertEqual(retry.playbackId, bound.playbackId)

        // Not a blanket retry: other statuses and unbound bodies keep the
        // existing restore-and-surface path.
        XCTAssertNil(PlayerController.unboundStallRetry(for: bound, after: APIError.http(503)))
        XCTAssertNil(PlayerController.unboundStallRetry(for: bound, after: APIError.http(404)))
        XCTAssertNil(
            PlayerController.unboundStallRetry(
                for: createBody(),
                after: APIError.http(400)
            ),
            "an ordinary create's 400 is not a stall-binding failure"
        )
    }

    /// A recovery reopen after the server's build changed names an Auto
    /// candidate the new catalog no longer has, and the server refuses it as
    /// stale (iPhone, 2026-12-18: 410, then 409 identity_absent). That one
    /// answer is retried once as unnamed Auto instead of failing playback.
    func testAStaleNamedAutoCandidateIsRetriedOnceAsUnnamedAuto() throws {
        func body(_ quality: QualitySelection) -> CreateSessionRequest {
            var body = createBody(height: 2_160)
            body.intent = MediaIntentEnvelope(lifetimeId: "player", recipeRevision: 2,
                destinationRevision: 1, transportRevision: 1,
                selection: MediaIntentSelection(quality: quality, codec: .auto, dynamicRange: .auto,
                    audioTrack: 1, audioOffsetMs: 0, subtitles: SubtitleSelection(mode: .off, track: nil)))
            body.qualityAuto = true
            return body
        }
        let named = body(.autoCandidate(height: 2_160, candidateId: "0a7ba9bab6fbdd31bab5e5e362a3fac7"))
        for code in PlayerController.staleCandidateCodes {
            let refusal = APIError.conflict(code: code, message: "not available here")
            let retry = try XCTUnwrap(PlayerController.staleCandidateRetry(for: named, after: refusal, routeReopen: false))
            XCTAssertEqual(retry.intent?.selection.quality, .auto)
            XCTAssertNil(retry.height, "the named candidate's height is not the server's to keep")
            XCTAssertEqual(retry.qualityAuto, true)
            XCTAssertNotEqual(retry.requestId, named.requestId)
            XCTAssertEqual(retry.playbackId, named.playbackId)
            XCTAssertEqual(retry.intent?.selection.audioTrack, 1)
        }
        let stale = APIError.conflict(code: "candidate_identity_absent", message: "not available here")
        // The viewer's own qualities are not replanned.
        XCTAssertNil(PlayerController.staleCandidateRetry(for: body(.auto), after: stale, routeReopen: false))
        XCTAssertNil(PlayerController.staleCandidateRetry(for: body(.original), after: stale, routeReopen: false))
        XCTAssertNil(PlayerController.staleCandidateRetry(for: body(.manual(height: 1_080)), after: stale, routeReopen: false))
        // Other conflicts and statuses keep the existing path.
        XCTAssertNil(PlayerController.staleCandidateRetry(
            for: named, after: APIError.conflict(code: "owner_changed", message: "moved"), routeReopen: false))
        // An Auto route switch keeps its still-playing incumbent instead.
        XCTAssertNil(PlayerController.staleCandidateRetry(for: named, after: stale, routeReopen: true))
        XCTAssertNil(PlayerController.staleCandidateRetry(for: named, after: APIError.http(409), routeReopen: false))
        XCTAssertNil(PlayerController.staleCandidateRetry(for: named, after: APIError.http(400), routeReopen: false))
    }

    func testRelativeSeeksAccumulateFromTheLatestTargetAndClampToTheFilm() {
        var state = PlayerSeekState()

        let first = state.relative(by: 10_000, observedMs: 60_000, durationMs: 120_000)
        let second = state.relative(by: 10_000, observedMs: 60_200, durationMs: 120_000)
        let third = state.relative(by: -10_000, observedMs: 60_400, durationMs: 120_000)

        XCTAssertEqual(first.target, 70_000)
        XCTAssertEqual(second.target, 80_000, "the old AVPlayer clock cannot swallow a second press")
        XCTAssertEqual(third.target, 70_000, "back steps from the optimistic target too")
        XCTAssertEqual(state.pendingMs, 70_000)

        XCTAssertFalse(
            state.markExecuted(generation: first.generation, targetMs: first.target),
            "a cancelled native seek cannot clear a newer target"
        )
        XCTAssertEqual(state.pendingMs, 70_000)
        XCTAssertTrue(state.markExecuted(generation: third.generation, targetMs: third.target))
        XCTAssertFalse(state.presentedVideo(positionMs: 70_400, generation: third.generation))
        XCTAssertTrue(state.presentedVideo(positionMs: 70_200, generation: third.generation))
        XCTAssertNil(state.pendingMs)

        XCTAssertEqual(
            state.absolute(-50_000, durationMs: 120_000).target,
            0
        )
        XCTAssertEqual(
            state.absolute(999_000, durationMs: 120_000).target,
            118_000
        )
    }

    func testPlayerInputRoutingMatchesTheSharedContract() throws {
        let fixture = try playerInputContractFixture()
        let inputNames = Set(
            try XCTUnwrap(fixture.routing["ten-foot"]?["transport"]).keys
        )
        XCTAssertEqual(
            inputNames,
            Set(PlayerContractInput.allCases.map(\.rawValue)),
            "the fixture's input names are the contract's raw values"
        )
        for surfaceName in ["ten-foot", "touch"] {
            let surface = try XCTUnwrap(PlayerInputSurface(rawValue: surfaceName))
            for (stateName, row) in try XCTUnwrap(fixture.routing[surfaceName]) {
                let state = try XCTUnwrap(PlayerInputState(rawValue: stateName))
                for (inputName, expected) in row {
                    let input = try XCTUnwrap(PlayerContractInput(rawValue: inputName))
                    XCTAssertEqual(
                        PlayerInputRouting.route(surface: surface, state: state, input: input).rawValue,
                        expected,
                        "\(surfaceName)/\(stateName)/\(inputName)"
                    )
                }
            }
        }
    }

    func testWatchPresentationRoutingMatchesSharedContract() throws {
        let fixture = try playerInputContractFixture()
        for presentation in PlayerPresentation.allCases {
            for chrome in PlayerChromePlacement.allCases {
                for surface in PlayerInputSurface.allCases {
                    for state in PlayerInputState.allCases {
                        for input in PlayerContractInput.allCases {
                            let expected = try XCTUnwrap(fixture.watch.routing[presentation.rawValue]?[chrome.rawValue]?[surface.rawValue]?[state.rawValue]?[input.rawValue])
                            let actual = PlayerInputRouting.routeWatch(surface: surface, state: state, input: input, presentation: presentation, chrome: chrome)
                            XCTAssertEqual(actual.rawValue, expected)
                            XCTAssertEqual(PlayerInputRouting.resolveWatch(actual, browserMounted: false).rawValue, expected == "return_browser" ? "exit" : expected)
                        }
                    }
                }
            }
        }
    }

    func testTheCloseControlLeavesThePlayerFromEveryState() throws {
        // The ✕ is `close`, not `back`. Routed through the touch table it
        // answered `hide` in `transport` — the state it is tapped from — so
        // the only way out of a film on an iPhone was to force-quit the app.
        let fixture = try playerInputContractFixture()
        XCTAssertEqual(
            Set(fixture.closeControl.steps.keys),
            Set(PlayerInputState.allCases.map(\.rawValue)),
            "close_control names every state and nothing else"
        )
        for state in PlayerInputState.allCases {
            let steps = PlayerInputRouting.closeSteps(state: state)
            XCTAssertEqual(
                steps.map(\.rawValue),
                fixture.closeControl.steps[state.rawValue],
                state.rawValue
            )
            XCTAssertEqual(steps.last, .exit, "\(state.rawValue) must end in exit")
            XCTAssertFalse(steps.contains(.hide), "\(state.rawValue) hides — that is the defect")
        }
    }

    func testTheCloseButtonsRunTheCloseControlAndNeverTheBackKey() throws {
        // The call site, not just the table: the iOS ✕ and the failure
        // view's Close both go through `closePlayer()`, which walks
        // `closeSteps`; neither routes `PlayerContractInput.back`, which the
        // touch table answers with `hide` while chrome is visible. The ✕
        // lives in `PlayerChrome`, whose `closePlayer` is the player's own.
        let testsDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        let playerSource = try String(
            contentsOf: testsDirectory
                .appendingPathComponent("../Sources/PlayerView.swift")
                .standardizedFileURL,
            encoding: .utf8
        )
        // Anchor on the player's own close button, the iOS-only one.
        let closeButton = try XCTUnwrap(
            playerSource.range(of: "#if os(iOS)\n    private var closeButton: some View {")
        )
        let closeButtonBody = playerSource[closeButton.upperBound...].prefix(250)
        XCTAssertTrue(closeButtonBody.contains("closePlayer()"), "the ✕ must run the close control")
        XCTAssertFalse(closeButtonBody.contains("PlayerInputRouting.route("), "the ✕ must not be routed as a key")
        XCTAssertFalse(closeButtonBody.contains("ContractInput.back"), "the ✕ must not be the back key")
        XCTAssertTrue(playerSource.contains("    let closePlayer: () -> Void\n"), "the chrome is handed the close control")
        XCTAssertTrue(
            try makePlayerChromeBody(playerSource).contains("            closePlayer: closePlayer\n"),
            "…and it is PlayerView's closePlayer()"
        )
        XCTAssertTrue(playerSource.contains("Button(\"Close\") { closePlayer() }"))
        let closePlayer = try XCTUnwrap(
            playerSource.range(of: "private func closePlayer() {")
        )
        let closePlayerBody = playerSource[closePlayer.upperBound...].prefix(300)
        XCTAssertTrue(closePlayerBody.contains("PlayerInputRouting.closeSteps(state: inputState())"))
        XCTAssertTrue(closePlayerBody.contains("applyPlayerInputOutcome(outcome"))
        XCTAssertFalse(
            playerSource.contains("let input = PlayerContractInput.back"),
            "nothing in PlayerView manufactures a back key press"
        )
    }

    func testAutoHideDelayMatchesTheContractTiming() throws {
        let fixture = try playerInputContractFixture()
        XCTAssertEqual(
            PlayerView.controlAutoHideDelayNanoseconds,
            UInt64(fixture.timings.hideAfterMs) * 1_000_000
        )
    }

    func testPreviewAccelerationMatchesTheContractLadder() throws {
        let fixture = try playerInputContractFixture()
        for step in fixture.steps.previewAcceleration {
            XCTAssertEqual(
                PlayerInputRouting.previewStepSeconds(repeatCount: step.fromRepeat),
                step.stepSeconds
            )
        }
    }

    func testTVHiddenControlsRevealWithoutSeeking() {
        for input in [
            PlayerContractInput.left, .right, .up, .down,
        ] {
            XCTAssertEqual(
                PlayerInputRouting.route(surface: .tenFoot, state: .hidden, input: input),
                .reveal
            )
        }
    }

    // MARK: - The playback surface contract

    private func playbackSurfaceContractFixture() throws -> PlaybackSurfaceContractFixture {
        let fixtureURL = try XCTUnwrap(
            Bundle(for: AppleClientTests.self).url(
                forResource: "playback-surface-contract",
                withExtension: "json"
            )
        )
        return try JSONDecoder().decode(
            PlaybackSurfaceContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
    }

    // MARK: - M5: the create "not yet" retry ladder
    //
    // The ladder is pure arithmetic, so it is tested here directly. What is
    // NOT testable without a device is the async sequence around it
    // (`createRetryingNotYet`): its watchdog, its late-session release and its
    // cancellation are listed in the PR's "Needs a Mac" section, unrun.

    func testCreateRetryLadderIsOneSecondTwoSecondsFourSecondsAndThenSpent() {
        XCTAssertEqual(PlaybackCreateRetry.backoffMs, [1_000, 2_000, 4_000])
        XCTAssertEqual(PlaybackCreateRetry.deadlineMs, 60_000)
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 0, elapsedMs: 0, isNotYet: true),
            .retry(delayMs: 1_000)
        )
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 1, elapsedMs: 1_000, isNotYet: true),
            .retry(delayMs: 2_000)
        )
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 2, elapsedMs: 3_000, isNotYet: true),
            .retry(delayMs: 4_000)
        )
        // Three rungs, not "4 s for ever": the ladder is a closed list and the
        // owner says so when it runs out.
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 3, elapsedMs: 7_000, isNotYet: true),
            .exhausted(reason: "ladder_spent")
        )
        // The backoff is a function of the attempt index, so it cannot restart:
        // asking for rung 1 again after twenty seconds still answers 2 s, and
        // the deadline is what bounds the wall clock.
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 1, elapsedMs: 20_000, isNotYet: true),
            .retry(delayMs: 2_000)
        )
    }

    func testCreateRetryDeadlineIsAbsoluteAndNeverSchedulesPastItself() {
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 0, elapsedMs: 60_000, isNotYet: true),
            .exhausted(reason: "deadline")
        )
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 0, elapsedMs: 59_999, isNotYet: true),
            .exhausted(reason: "deadline"),
            "a rung that could only START after the deadline is not scheduled"
        )
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 0, elapsedMs: 58_999, isNotYet: true),
            .retry(delayMs: 1_000),
            "a rung that still lands inside the deadline runs"
        )
        // A slow server spends the deadline on ONE attempt, and that is the
        // point of measuring from the first attempt rather than the last.
        XCTAssertEqual(
            PlaybackCreateRetry.step(attempt: 1, elapsedMs: 90_000, isNotYet: true),
            .exhausted(reason: "deadline")
        )
    }

    func testOnlyTheContractsNotYetCodesAreRetried() throws {
        let fixture = try playbackSurfaceContractFixture()
        let row = try XCTUnwrap(fixture.sources.first { $0.id == "create_503_not_yet" })
        XCTAssertEqual(
            PlaybackCreateRetry.codes,
            Set(try XCTUnwrap(row.codes)),
            "the retried codes are the fixture's row, not a second list"
        )
        for code in PlaybackCreateRetry.codes {
            let refusal = APIError.refused(
                status: 503,
                code: code,
                message: "the transcoder is still starting",
                positionMs: nil
            )
            XCTAssertTrue(PlaybackCreateRetry.isNotYet(refusal), code)
        }
        // Everything else keeps exactly the handling it had. A bodiless 503 is
        // not a "not yet" answer — the code is what says so, and AVFoundation
        // never had one (contract §2.2).
        for error in [
            APIError.http(503),
            APIError.http(401),
            APIError.refused(status: 503, code: "vod_disabled", message: "off", positionMs: nil),
            APIError.refused(status: 410, code: "media_owner_lost", message: "gone", positionMs: 90_000),
            APIError.transport("the network went away"),
        ] as [Error] {
            XCTAssertFalse(PlaybackCreateRetry.isNotYet(error))
            XCTAssertEqual(
                PlaybackCreateRetry.step(
                    attempt: 0,
                    elapsedMs: 0,
                    isNotYet: PlaybackCreateRetry.isNotYet(error)
                ),
                .fail,
                "a refusal no `create_503_not_yet` code claims is not retried at all"
            )
        }
    }

    /// One fixture event as Apple expresses it.
    ///
    /// Two of the fixture's shapes are not Apple's, and each is MAPPED rather
    /// than skipped:
    ///
    /// * generations and intents are names in the fixture and Ints here (see
    ///   `SurfaceIdentityMap`);
    /// * the four inert platform events are the web's and Android's spellings.
    ///   Apple's twins are `AVPlayerItem.status == .readyToPlay` (`canplay`),
    ///   `AVPlayer.timeControlStatus == .playing` (`playing` and
    ///   `timeControlStatus`) and the `isPlaying` flag changing
    ///   (`isPlayingChanged`). All four stay inert here, which is the whole
    ///   point of those cases: not one of them is presentation evidence.
    private static func surfaceEvent(
        _ raw: PlaybackSurfaceContractFixture.Event,
        ids: inout SurfaceIdentityMap
    ) -> PlaybackSurfaceModel.Event {
        if let inert = raw.inert { return .inert(inert) }
        if let attach = raw.attach { return .attach(ids.id(attach)) }
        if let retire = raw.retire { return .retire(ids.id(retire)) }
        if let hidden = raw.hidden { return .hidden(hidden) }
        if let presenting = raw.presenting {
            return .presenting(presenting, attached: ids.id(raw.attached))
        }
        if let owner = raw.observationUnavailable {
            return .observationUnavailable(owner: owner, attached: ids.id(raw.attached),
                                           intent: raw.intent == nil ? nil : ids.id(raw.intent))
        }
        if let source = raw.raise {
            return PlaybackSurfaceModel.raise(
                source: source,
                context: PlaybackSurfaceModel.Context(rawValue: raw.context ?? "") ?? .attached,
                attached: ids.id(raw.attached),
                intent: raw.intent == nil ? nil : ids.id(raw.intent),
                playerStopped: raw.playerStopped ?? false,
                actions: (raw.actions ?? []).compactMap { PlaybackFault.Action(rawValue: $0) },
                positionMs: raw.positionMs,
                title: raw.title,
                detail: raw.detail,
                observationOwner: raw.observationOwner
            )
        }
        if let settled = raw.intentSettled { return .intentSettled(ids.id(settled)) }
        if let superseded = raw.intentSuperseded { return .intentSuperseded(ids.id(superseded)) }
        if let success = raw.ownerSuccess { return .ownerSuccess(ids.id(success)) }
        if let action = raw.userAction {
            return .userAction(PlaybackFault.Action(rawValue: action) ?? .close)
        }
        if let requested = raw.playbackRequested { return .playbackRequested(requested) }
        if let paused = raw.systemPaused { return .systemPaused(paused) }
        return .tick
    }

    /// Replay one case and keep what the surface was, and what was logged, at
    /// each timestamp — events at the same `t` apply in listed order and the
    /// expectation is about the state after the last of them.
    private func runPlaybackSurfaceCase(
        _ item: PlaybackSurfaceContractFixture.Case
    ) -> [Int: PlaybackSurfaceSlot] {
        var model = PlaybackSurfaceModel()
        var ids = SurfaceIdentityMap()
        var slots: [Int: PlaybackSurfaceSlot] = [:]
        let origin = ContinuousClock.now
        for raw in item.events {
            // Every raise and every evidence sample names the generation it is
            // about. A case that stopped doing so would otherwise be mapped to
            // a generation that matches nothing and pass quietly.
            if raw.raise != nil || raw.presenting != nil {
                XCTAssertNotNil(
                    raw.attached,
                    "\(item.name) @\(raw.t): the fixture event names no attached generation"
                )
            }
            let entries = model.apply(
                Self.surfaceEvent(raw, ids: &ids),
                now: origin.advanced(by: .milliseconds(raw.t))
            )
            var slot = slots[raw.t] ?? PlaybackSurfaceSlot()
            slot.log.append(contentsOf: entries)
            slot.surface = model.surface
            slots[raw.t] = slot
        }
        return slots
    }

    func testPlaybackSurfaceModelRunsEveryContractCase() throws {
        let fixture = try playbackSurfaceContractFixture()
        XCTAssertFalse(fixture.cases.isEmpty, "the fixture is the contract; an empty one proves nothing")
        for item in fixture.cases {
            let slots = runPlaybackSurfaceCase(item)
            for expectation in item.expect {
                let place = "\(item.name) @\(expectation.at)"
                let slot = try XCTUnwrap(slots[expectation.at], "\(place): nothing happened")
                if let kind = expectation.surface {
                    XCTAssertEqual(slot.surface.kind.rawValue, kind, "\(place): surface kind")
                }
                if let cls = expectation.cls {
                    XCTAssertEqual(slot.surface.cls?.rawValue, cls, "\(place): fault class")
                }
                if let source = expectation.source {
                    XCTAssertEqual(slot.surface.source, source, "\(place): fault source")
                }
                if let actions = expectation.actions {
                    XCTAssertEqual(
                        slot.surface.actions.map(\.rawValue), actions, "\(place): actions"
                    )
                }
                if let title = expectation.title {
                    XCTAssertEqual(slot.surface.title, title, "\(place): title")
                }
                if let detail = expectation.detail {
                    XCTAssertEqual(slot.surface.detail, detail, "\(place): detail")
                }
                if expectation.declaresPositionMs {
                    XCTAssertEqual(
                        slot.surface.positionMs, expectation.positionMs, "\(place): position_ms"
                    )
                }
                if let inputFailed = expectation.inputFailed {
                    XCTAssertEqual(
                        slot.surface.entersFailedRouting,
                        inputFailed,
                        "\(place): the input contract's failed state"
                    )
                }
                if let error = expectation.error {
                    XCTAssertTrue(
                        slot.log.contains { $0.error?.rawValue == error },
                        "\(place): expected \(error), got \(slot.log.compactMap { $0.error?.rawValue })"
                    )
                }
                if let log = expectation.log {
                    XCTAssertEqual(slot.log.map(\.event.rawValue), log, "\(place): log")
                }
            }
        }
    }

    func testABlockingSurfaceIsNeverDrawnOverAPlayerNobodyStopped() throws {
        // The whole point, asserted independently of any one case: replay every
        // sequence and fail if a fault whose class is blocking ever covers the
        // picture without carrying the owner's stop.
        let fixture = try playbackSurfaceContractFixture()
        for item in fixture.cases {
            var model = PlaybackSurfaceModel()
            var ids = SurfaceIdentityMap()
            let origin = ContinuousClock.now
            for raw in item.events {
                model.apply(
                    Self.surfaceEvent(raw, ids: &ids),
                    now: origin.advanced(by: .milliseconds(raw.t))
                )
                guard model.surface.kind == .blocking, let fault = model.surface.fault else { continue }
                guard PlaybackSurfaceContract.rule(for: fault.cls).blocking == .always else { continue }
                XCTAssertTrue(
                    fault.playerStopped,
                    "\(item.name) @\(raw.t): \(fault.cls) blocked the picture without the owner stopping the player"
                )
            }
        }
    }

    func testReplayingAContractCaseGivesTheSameAnswer() throws {
        let fixture = try playbackSurfaceContractFixture()
        for item in fixture.cases {
            let first = runPlaybackSurfaceCase(item)
            let second = runPlaybackSurfaceCase(item)
            XCTAssertEqual(
                first.keys.sorted().map { "\($0):\(first[$0]!.surface.kind)/\(String(describing: first[$0]!.surface.cls))" },
                second.keys.sorted().map { "\($0):\(second[$0]!.surface.kind)/\(String(describing: second[$0]!.surface.cls))" },
                "\(item.name) is not deterministic"
            )
        }
    }

    func testTheSwiftSurfaceTablesAreTheFixtureVerbatim() throws {
        let fixture = try playbackSurfaceContractFixture()
        XCTAssertEqual(
            Set(fixture.classes.keys),
            Set(PlaybackFault.Class.allCases.map(\.rawValue)),
            "the transcription and the fixture disagree about which classes exist"
        )
        for (name, rule) in fixture.classes {
            let cls = try XCTUnwrap(PlaybackFault.Class(rawValue: name))
            let mine = PlaybackSurfaceContract.rule(for: cls)
            XCTAssertEqual(mine.severity.rawValue, rule.severity, name)
            let blocking: PlaybackSurfaceContract.Blocking
            if rule.blocking?.isAlways == true {
                blocking = .always
            } else if rule.blocking?.isWhileNotPresenting == true {
                blocking = .whileNotPresenting
            } else {
                blocking = .never
            }
            XCTAssertEqual(mine.blocking, blocking, name)
            XCTAssertEqual(mine.minMs, rule.minMs, name)
            XCTAssertEqual(mine.timedMs, rule.timedMs, name)
            XCTAssertEqual(mine.timerPausedWhileActions, rule.timerPausedWhileActions ?? false, name)
            XCTAssertEqual(mine.requiresPlayerStopped, rule.requiresPlayerStopped ?? false, name)
            XCTAssertEqual(mine.retiredBy.map(\.rawValue), rule.retiredBy, name)
            XCTAssertEqual(mine.title, rule.title, name)
            XCTAssertEqual(mine.defaultActions.map(\.rawValue), rule.defaultActions ?? [], name)
        }
        XCTAssertEqual(
            PlaybackSurfaceContract.sources.count,
            fixture.sources.count,
            "rows are evaluated in order, so a missing or extra row changes what wins"
        )
        for (mine, row) in zip(PlaybackSurfaceContract.sources, fixture.sources) {
            XCTAssertEqual(mine.id, row.id)
            XCTAssertEqual(mine.context?.rawValue ?? "any", row.context, row.id)
            XCTAssertEqual(mine.cls?.rawValue, row.cls, row.id)
            XCTAssertEqual(mine.codes, row.codes ?? [], row.id)
            XCTAssertEqual(mine.actions.map(\.rawValue), row.actions ?? [], row.id)
            XCTAssertEqual(mine.requiresPlayerStopped, row.requires?.playerStopped ?? false, row.id)
            XCTAssertEqual(mine.thenWhenStopped?.rawValue, row.thenWhenStopped, row.id)
            XCTAssertEqual(mine.carries, row.carries ?? [], row.id)
            XCTAssertEqual(mine.retryable, row.retryable ?? false, row.id)
            XCTAssertEqual(mine.retiredBy?.map(\.rawValue), row.retiredBy, row.id)
        }
        XCTAssertEqual(PlaybackSurfaceContract.timings.bufferingMinMs, fixture.timings.bufferingMinMs)
        XCTAssertEqual(PlaybackSurfaceContract.timings.holdNoticeMs, fixture.timings.holdNoticeMs)
        XCTAssertEqual(PlaybackSurfaceContract.timings.degradedNoticeMs, fixture.timings.degradedNoticeMs)
        XCTAssertEqual(PlaybackSurfaceContract.timings.refusedProgressMs, fixture.timings.refusedProgressMs)
        XCTAssertEqual(
            PlaybackSurfaceContract.timings.disagreementNoticeMs,
            fixture.timings.disagreementNoticeMs
        )
        XCTAssertEqual(PlaybackSurfaceContract.actions.map(\.rawValue), fixture.actions)
        for (severity, rank) in fixture.severityRank {
            let mine = try XCTUnwrap(PlaybackSurfaceContract.Severity(rawValue: severity))
            XCTAssertEqual(PlaybackSurfaceContract.severityRank[mine], rank, severity)
        }
        XCTAssertEqual(
            Set(fixture.contexts),
            Set(PlaybackSurfaceModel.Context.allCases.map(\.rawValue))
        )
        XCTAssertEqual(
            Set(fixture.kinds.keys),
            Set(PlaybackSurface.Kind.allCases.map(\.rawValue))
        )
    }

    func testTheInputContractsFailedStateIsOnlyAPromptOrATerminal() throws {
        // The cross product, pinned: a change to which surfaces enter `failed`
        // routing is a visible diff here. Deriving `.failed` from any blocking
        // surface — a full-screen `preparing`, say — fails this, which is the
        // mutation it exists to kill.
        let fixture = try playbackSurfaceContractFixture()
        let failedClasses = Set(fixture.inputFailedState.classes)
        XCTAssertEqual(failedClasses, ["exhausted", "stopped"])
        for cls in PlaybackFault.Class.allCases {
            for kind in PlaybackSurface.Kind.allCases {
                let fault = PlaybackFault(
                    cls: cls,
                    source: "cross_product",
                    attached: 1,
                    raisedAt: ContinuousClock.now,
                    actions: [.retry, .close],
                    playerStopped: true
                )
                let surface = PlaybackSurface(kind: kind, fault: kind == .none ? nil : fault)
                let expected = kind == .blocking && failedClasses.contains(cls.rawValue)
                XCTAssertEqual(surface.entersFailedRouting, expected, "\(kind) × \(cls)")
                for inputSurface in PlayerInputSurface.allCases {
                    XCTAssertEqual(
                        PlayerInputRouting.route(
                            surface: inputSurface,
                            state: surface.entersFailedRouting ? .failed : .transport,
                            input: .playPause
                        ),
                        expected ? .ignore : .togglePlay,
                        "\(inputSurface) × \(kind) × \(cls)"
                    )
                }
            }
        }
    }

    // MARK: - Reach: the raise sites the audit found missing

    /// Row 12, the important one. `waitingToPlayAtSpecifiedRate` used to drive
    /// a spinner of its own (`isPlaybackWaiting`), so the `buffering` class
    /// could never be drawn on this client and two things decided what covered
    /// the picture. The decision is pure so it is provable: a headless
    /// `AVPlayer` over a playlist URL nothing serves never reaches that
    /// status, and the last round's lesson is that a detector pinned by
    /// spelling is proved by nothing.
    func testAWaitBecomesTheRowItsContextDeclares() {
        func source(
            _ status: AVPlayer.TimeControlStatus,
            _ context: PlaybackSurfaceModel.Context,
            started: Bool = true,
            wantsPlayback: Bool = true,
            finished: Bool = false,
            blocked: Bool = false
        ) -> String? {
            PlayerController.mediaWaitSurfaceSource(
                timeControlStatus: status,
                context: context,
                started: started,
                wantsPlayback: wantsPlayback,
                finished: finished,
                blocked: blocked
            )
        }
        // Row 12 is declared for the `attached` context and nowhere else.
        XCTAssertEqual(source(.waitingToPlayAtSpecifiedRate, .attached), "media_waiting")
        // A wait before the first frame is the staged start it actually is.
        XCTAssertEqual(source(.waitingToPlayAtSpecifiedRate, .start), "client_preparing")
        // A change already has a `preparing` fault of its own.
        XCTAssertNil(source(.waitingToPlayAtSpecifiedRate, .change))
        // Nothing else is a wait.
        XCTAssertNil(source(.playing, .attached))
        XCTAssertNil(source(.paused, .attached))
        // And a wait nobody is waiting for is not one.
        XCTAssertNil(source(.waitingToPlayAtSpecifiedRate, .attached, started: false))
        XCTAssertNil(source(.waitingToPlayAtSpecifiedRate, .attached, wantsPlayback: false))
        XCTAssertNil(source(.waitingToPlayAtSpecifiedRate, .attached, finished: true))
        XCTAssertNil(
            source(.waitingToPlayAtSpecifiedRate, .attached, blocked: true),
            "a prompt the viewer has to answer is not covered by a spinner"
        )
        // Both rows exist in the shared table, in the context the adapter
        // raises them in, and both are progress rather than a prompt.
        for (id, context) in [("media_waiting", PlaybackSurfaceModel.Context.attached),
                              ("client_preparing", .start)] {
            guard case .success(let row) = PlaybackSurfaceContract.row(source: id, context: context),
                  let cls = row.cls
            else { return XCTFail("\(id) is not a row this client may raise in \(context)") }
            XCTAssertEqual(PlaybackSurfaceContract.rule(for: cls).severity, .progress, id)
            XCTAssertFalse(PlaybackSurfaceContract.rule(for: cls).requiresPlayerStopped, id)
        }
        XCTAssertEqual(
            PlaybackSurfaceContract.rule(for: .buffering).minMs,
            PlaybackSurfaceContract.timings.bufferingMinMs,
            "the 350 ms debounce is the reducer's, and the adapter must not keep a second one"
        )
    }

    /// A `media_waiting` fault IS the buffering surface, after the debounce and
    /// not before — the whole of what the legacy spinner could never produce.
    func testAMediaWaitIsDrawnAsBufferingOnceItHasLasted() {
        let origin = ContinuousClock.now
        var model = PlaybackSurfaceModel()
        model.apply(.attach(4), now: origin)
        model.apply(.presenting(false, attached: 4), now: origin)
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "media_waiting", context: .attached, attached: 4,
                title: "Buffering…", detail: "0s buffered"
            ),
            now: origin
        )
        XCTAssertEqual(model.kind, .none, "a wait shorter than the debounce draws nothing")
        model.apply(.tick, now: origin.advanced(by: .milliseconds(349)))
        XCTAssertEqual(model.kind, .none)
        model.apply(.tick, now: origin.advanced(by: .milliseconds(350)))
        XCTAssertEqual(model.kind, .blocking)
        XCTAssertEqual(model.currentFault?.cls, .buffering)
        XCTAssertEqual(model.surface.title, "Buffering…")
        XCTAssertFalse(
            model.entersFailedRouting,
            "a full-screen buffering covers pixels, not routing"
        )
        // And the picture coming back is what takes it down.
        model.apply(.presenting(true, attached: 4), now: origin.advanced(by: .seconds(1)))
        XCTAssertEqual(model.kind, .none)
    }

    /// One owner for the spinner pixel. The two legacy drawers are gone from
    /// both files, and the view has exactly one progress overlay.
    func testTheSpinnerPixelHasExactlyOneOwner() throws {
        let controller = try playerControllerSource()
        XCTAssertFalse(
            controller.contains("var isPlaybackWaiting"),
            "the legacy waiting flag is retired, not kept beside the presenter"
        )
        let view = try playerViewSource()
        XCTAssertFalse(view.contains("controller.isPlaybackWaiting"))
        XCTAssertFalse(
            view.contains("if controller.isChangingStream ||"),
            "the staged loading overlay is a `client_preparing` fault now"
        )
        XCTAssertEqual(
            view.components(separatedBy: "playbackProgressSurface").count - 1,
            2,
            "one full-screen progress overlay: one definition and one use"
        )
        XCTAssertTrue(
            view.contains("if let progress = controller.progressSurfaceRender, !findingNext {")
        )
    }

    /// The presenter's own clock. Without it nothing ever recomputes a surface
    /// while the film clock is stopped — which is exactly when a wait is drawn
    /// — because AVPlayer's periodic observer stops firing with it.
    func testThePresenterHasAClockThatSurvivesAStoppedFilmClock() throws {
        let source = try playerControllerSource()
        XCTAssertEqual(
            PlayerController.surfaceClockIntervalMs, 500,
            "the same 500 ms the web's playbackProgressTick uses"
        )
        XCTAssertLessThan(
            PlayerController.surfaceClockIntervalMs,
            PlaybackSurfaceContract.timings.bufferingMinMs * 2,
            "a clock coarser than the debounce could not draw a wait at all"
        )
        let start = try XCTUnwrap(source.range(of: "private func startSurfaceClock() {"))
        let end = try XCTUnwrap(
            source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex)
        )
        let body = String(source[start.upperBound..<end.lowerBound])
        XCTAssertTrue(body.contains("Task.sleep(for: .milliseconds(Self.surfaceClockIntervalMs))"))
        XCTAssertTrue(body.contains("self.surfaceClockTick(nowMs: PlaybackControlSession.monotonicMs())"),
                      "the wall clock delegates even when AVPlayer's film clock stops")
        let tickStart = try XCTUnwrap(source.range(of: "func surfaceClockTick(nowMs: Int) {"))
        let tickEnd = try XCTUnwrap(source.range(of: "\n    }\n", range: tickStart.upperBound..<source.endIndex))
        let tick = String(source[tickStart.upperBound..<tickEnd.lowerBound])
        XCTAssertTrue(tick.contains("present(.tick)"), "the delegated heartbeat feeds the reducer's clock")
        XCTAssertTrue(tick.contains("sampleSurfacePresentation(at: realPositionMs(), evidence: currentLocalVideoEvidence())"))
        // Both the timer and its delegated callback observe the player without
        // changing playback as an effect of the presenter's clock.
        for forbidden in ["player.pause()", "player.play()", "reopen(", "seek(", "prepare("] {
            XCTAssertFalse((body + tick).contains(forbidden), "the presenter's clock does not \(forbidden)")
        }
    }

    /// Row 14. The readiness deadline that still has a rung names its own row
    /// rather than borrowing the ladder's, and it is `recovering` — never a
    /// prompt — because the guard above it has already returned if no rung is
    /// left.
    func testTheReadinessDeadlineRaisesRowFourteenWhileARungRemains() throws {
        guard case .success(let row) = PlaybackSurfaceContract.row(
            source: "readiness_deadline_rungs_left", context: .start
        ) else { return XCTFail("row 14 is missing from the shared table") }
        XCTAssertEqual(row.cls, .recovering)
        XCTAssertFalse(row.requiresPlayerStopped)
        XCTAssertEqual(
            PlaybackSurfaceContract.rule(for: .recovering).severity, .progress,
            "never a prompt while a rung remains"
        )
        let source = try playerControllerSource()
        let start = try XCTUnwrap(
            source.range(of: "private func retryAfterReadinessTimeout(at position: Int) async -> Bool {")
        )
        let end = try XCTUnwrap(
            source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex)
        )
        let body = String(source[start.upperBound..<end.lowerBound])
        XCTAssertTrue(
            body.contains("guard fallback != .none else { return false }"),
            "the deadline only raises row 14 while a rung is actually left"
        )
        XCTAssertTrue(body.contains("source: \"readiness_deadline_rungs_left\""))
        XCTAssertFalse(
            body.contains("\"owner_recovery_step\""),
            "row 14 is the readiness deadline's own row, not the ladder's"
        )
    }

    /// Row 18. `log_only` maps to no class at all: the presenter emits the
    /// event and draws nothing, over any surface and in any context.
    func testALogOnlyRaiseEmitsItsEventAndNeverTouchesTheSurface() {
        let origin = ContinuousClock.now
        var model = PlaybackSurfaceModel()
        model.apply(.attach(9), now: origin)
        model.apply(.presenting(true, attached: 9), now: origin)
        let log = model.apply(
            PlaybackSurfaceModel.raise(
                source: "log_only", context: .attached, attached: 9,
                detail: "prepared_successor_abandoned:failed"
            ),
            now: origin
        )
        XCTAssertEqual(log.map(\.event), [.logOnly])
        XCTAssertEqual(log.first?.source, "log_only")
        XCTAssertEqual(log.first?.attached, 9)
        XCTAssertEqual(
            log.first?.detail, "prepared_successor_abandoned:failed",
            "one source id stands for three unrelated facts; the row has to say which"
        )
        XCTAssertEqual(model.kind, .none)
        XCTAssertTrue(model.faults.isEmpty, "log only means no fault, not an invisible one")

        // Over a blocking prompt it is still nothing but a log line.
        var prompted = PlaybackSurfaceModel()
        prompted.apply(.attach(2), now: origin)
        prompted.apply(
            PlaybackSurfaceModel.raise(
                source: "owner_exhausted", context: .start, attached: 2, playerStopped: true
            ),
            now: origin
        )
        XCTAssertEqual(prompted.currentFault?.cls, .exhausted)
        let quiet = prompted.apply(
            PlaybackSurfaceModel.raise(
                source: "log_only", context: .attached, attached: 2,
                detail: "control_exchange:transport:404:session_gone"
            ),
            now: origin
        )
        XCTAssertEqual(quiet.map(\.event), [.logOnly])
        XCTAssertEqual(prompted.currentFault?.cls, .exhausted, "the incumbent is untouched")
    }

    /// The controller half of row 18: the three Apple equivalents reach the
    /// presenter, they draw nothing, and one fact is one row rather than one
    /// per cadence tick.
    @MainActor
    func testTheRowEighteenSitesLogOnceAndDrawNothing() {
        let controller = PlayerController()
        let model = AppModel(startServices: false)
        defer { controller.stop() }
        XCTAssertFalse(
            controller.noteSurfaceLogOnly("prepared_successor_abandoned:failed"),
            "a player that never started has nothing to log against"
        )
        controller.start(
            model: model, itemId: 1, fileId: 1, startMs: 0,
            durationMs: 600_000, title: "Title"
        )
        XCTAssertTrue(controller.noteSurfaceLogOnly("prepared_successor_abandoned:failed"))
        XCTAssertFalse(
            controller.noteSurfaceLogOnly("prepared_successor_abandoned:failed"),
            "one fact, one row — a reporter that fails every cadence is not thirty posts"
        )
        XCTAssertTrue(controller.noteSurfaceLogOnly("control_exchange:transport:404:session_gone"))
        XCTAssertTrue(controller.noteSurfaceLogOnly("session_status_unavailable"))
        XCTAssertEqual(
            controller.surface.kind, .none,
            "row 18 is the row that draws nothing; the incumbent is untouched"
        )
    }

    /// Apple has no separate Keep waiting, and the branch that drew one was
    /// unreachable: `failureActions` strips `keep_waiting` whenever `retry` is
    /// present, and every blocking class's defaults include `retry`.
    func testAppleNeverDrawsKeepWaitingBesideTryAgain() throws {
        func surface(_ actions: [PlaybackFault.Action]) -> PlaybackSurface {
            PlaybackSurface(
                kind: .blocking,
                fault: PlaybackFault(
                    cls: .exhausted, source: "owner_exhausted", attached: 1,
                    raisedAt: ContinuousClock.now, actions: actions, playerStopped: true
                )
            )
        }
        let defaults = PlaybackSurfaceContract.rule(for: .exhausted).defaultActions
        XCTAssertTrue(defaults.contains(.keepWaiting) && defaults.contains(.retry))
        XCTAssertEqual(
            PlayerView.failureActions(for: surface(defaults)), [.retry, .close],
            "the class offers both; this client draws one, because they are one primitive"
        )
        // The `case .keepWaiting` arm is still load-bearing: a fault that
        // offers ONLY Keep waiting is drawn, and drawn as Try Again.
        XCTAssertEqual(
            PlayerView.failureActions(for: surface([.keepWaiting])), [.keepWaiting, .close]
        )
        XCTAssertEqual(PlayerView.failureFocusTarget(for: surface([.keepWaiting])), .retry)
        let view = try playerViewSource()
        XCTAssertFalse(
            view.contains("action == .keepWaiting ?"),
            "a label no viewer can reach is a lie about what this client offers"
        )
        XCTAssertTrue(
            view.contains("Button(\"Try Again\") {"),
            "both actions draw the one button they both are"
        )
    }

    /// The ruling of 2026-09-13, ported: a `buffering` fault is about a player
    /// that WANTS media, so a viewer who pauses makes it about nothing.
    ///
    /// `buffering` is the only class that names the reason, and the negative
    /// half is the point: a pause is a transport change, and a prompt is
    /// answered by the viewer. A reason that started spreading would take the
    /// only way out of a stalled playback away with it.
    func testOnlyBufferingIsRetiredByTheViewerNoLongerWantingPlayback() throws {
        let fixture = try playbackSurfaceContractFixture()
        let naming = fixture.classes
            .filter { $0.value.retiredBy.contains("playback_not_requested") }
            .keys
            .sorted()
        XCTAssertEqual(
            naming, ["buffering"],
            "the reason belongs to `buffering` and to nothing else"
        )
        let mine = PlaybackFault.Class.allCases.filter {
            PlaybackSurfaceContract.rule(for: $0).retiredBy.contains(.playbackNotRequested)
        }
        XCTAssertEqual(mine, [.buffering], "and the Swift transcription agrees")

        // The behaviour, class by class. Everything drawable is raised over one
        // generation, the viewer pauses, and only the wait goes.
        let origin = ContinuousClock.now
        var model = PlaybackSurfaceModel()
        model.apply(.attach(1), now: origin)
        model.apply(
            PlaybackSurfaceModel.raise(source: "media_waiting", context: .attached, attached: 1),
            now: origin
        )
        model.apply(
            PlaybackSurfaceModel.raise(source: "client_preparing", context: .start, attached: 1),
            now: origin
        )
        model.apply(
            PlaybackSurfaceModel.raise(source: "owner_recovery_step", context: .attached, attached: 1),
            now: origin
        )
        model.apply(
            PlaybackSurfaceModel.raise(source: "degraded_notice", context: .attached, attached: 1),
            now: origin
        )
        XCTAssertEqual(model.faults.count, 4)
        let cleared = model.apply(.playbackRequested(false), now: origin.advanced(by: .seconds(1)))
        XCTAssertEqual(
            cleared.map(\.event), [.cleared],
            "exactly one fault is retired by a pause"
        )
        XCTAssertEqual(cleared.first?.by, .playbackNotRequested)
        XCTAssertEqual(cleared.first?.source, "media_waiting")
        XCTAssertEqual(
            model.faults.map(\.source).sorted(),
            ["client_preparing", "degraded_notice", "owner_recovery_step"]
        )
        // And resuming raises nothing back: the raise sites decide that.
        XCTAssertTrue(
            model.apply(.playbackRequested(true), now: origin.advanced(by: .seconds(2))).isEmpty
        )
    }

    /// The negative half, at the surface rather than in the fault list: a pause
    /// under a blocking prompt leaves the prompt, and leaves it answerable.
    func testAPauseUnderAPromptLeavesThePromptAndItsActions() {
        let origin = ContinuousClock.now
        var model = PlaybackSurfaceModel()
        model.apply(.attach(1), now: origin)
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "owner_exhausted", context: .attached, attached: 1, playerStopped: true
            ),
            now: origin
        )
        model.apply(
            PlaybackSurfaceModel.raise(source: "media_waiting", context: .attached, attached: 1),
            now: origin
        )
        model.apply(.playbackRequested(false), now: origin.advanced(by: .seconds(1)))
        XCTAssertEqual(model.kind, .blocking)
        XCTAssertEqual(model.currentFault?.cls, .exhausted)
        XCTAssertTrue(model.entersFailedRouting)
        XCTAssertEqual(
            PlayerView.failureActions(for: model.surface), [.retry, .close],
            "the way out is still offered"
        )
        model.apply(.userAction(.close), now: origin.advanced(by: .seconds(2)))
        XCTAssertEqual(model.kind, .none, "and the viewer, not the transport, is what answers it")
    }

    /// §3.1 gives a progress fault two renders and the difference is the whole
    /// point of the class: the box covers the picture, the indicator sits
    /// beside one that is playing. An indicator drawn as the box is a modal
    /// spinner over a moving picture — the defect this contract exists to
    /// remove, and one this branch briefly reintroduced.
    func testAnIndicatorIsNeverDrawnAsTheBlockingBox() throws {
        func surface(_ kind: PlaybackSurface.Kind, _ cls: PlaybackFault.Class) -> PlaybackSurface {
            PlaybackSurface(
                kind: kind,
                fault: kind == .none ? nil : PlaybackFault(
                    cls: cls, source: "owner_recovery_step", attached: 1,
                    raisedAt: ContinuousClock.now, playerStopped: true
                )
            )
        }
        // The whole cross-product, so a render cannot be decided by the class
        // when the contract decides it by the kind.
        for cls in PlaybackFault.Class.allCases {
            let rule = PlaybackSurfaceContract.rule(for: cls)
            let asksTheViewer = rule.severity == .prompt || rule.severity == .terminal
            XCTAssertEqual(
                PlayerController.progressRender(for: surface(.indicator, cls)), .indicator,
                "\(cls) as an indicator is in-chrome, whatever class it is"
            )
            XCTAssertEqual(
                PlayerController.progressRender(for: surface(.blocking, cls)),
                asksTheViewer ? nil : .blocking,
                "\(cls) as a blocking surface is the box unless it asks the viewer something"
            )
            XCTAssertNil(PlayerController.progressRender(for: surface(.banner, cls)), "\(cls)")
            XCTAssertNil(PlayerController.progressRender(for: surface(.none, cls)), "\(cls)")
        }
        // …and they are two different views. The full-frame modal box belongs
        // to the blocking half alone.
        let view = try playerViewSource()
        XCTAssertTrue(
            view.contains("case .blocking: playbackProgressSurface")
                && view.contains("case .indicator: playbackProgressIndicator"),
            "the two kinds must not share a render"
        )
        func body(_ declaration: String) throws -> String {
            let start = try XCTUnwrap(view.range(of: declaration), "no \(declaration)")
            let end = try XCTUnwrap(
                view.range(of: "\n    }\n", range: start.upperBound..<view.endIndex)
            )
            return String(view[start.upperBound..<end.lowerBound])
        }
        let indicator = try body("private var playbackProgressIndicator: some View {")
        let blocking = try body("private var playbackProgressSurface: some View {")
        XCTAssertTrue(
            blocking.contains(".frame(maxWidth: .infinity, maxHeight: .infinity)"),
            "the blocking half covers the picture; that is what blocking means"
        )
        XCTAssertFalse(
            indicator.contains(".frame(maxWidth: .infinity, maxHeight: .infinity)"),
            "an indicator that fills the frame IS the blocking box, whatever it is called"
        )
        XCTAssertTrue(
            indicator.contains("alignment: .topTrailing"),
            "an in-chrome indicator sits in the chrome, not over the picture"
        )
        XCTAssertTrue(
            indicator.contains(".allowsHitTesting(false)"),
            "and it takes no tap and no focus from the chrome behind it"
        )
    }

    /// The owner's stop has one implementation, and `wantsPlayback` — which is
    /// also the presenter's `playback_requested` — has one owner-side writer.
    ///
    /// Five terminal stops used to spell `player.pause()`, `isPlaying` and
    /// `wantsPlayback` out by hand immediately before raising, so the claim
    /// that an owner stop could never retire a fault was simply false. It is
    /// true of the helper, and the helper is now the only one.
    func testTheOwnerStopsThePlayerInExactlyOnePlace() throws {
        let source = try playerControllerSource()
        XCTAssertFalse(
            source.contains("player.pause()\n        isPlaying = false\n        wantsPlayback = false"),
            "an owner stop written out by hand is a second implementation of §3.4"
        )
        // One explicit viewer stop survives in the centralized setter. The
        // lock screen, remote controls and on-screen toggle all route here.
        // The public entry point only stamps viewer origin and forwards; the
        // body that owns the stop is its `viewerOrigin:` overload, which the
        // route-change revocation also calls (as a non-viewer origin) so that
        // it cannot become a second stop.
        let viewerStop = "wantsPlayback = false\n            player.pause()\n            isPlaying = false"
        let entry = try XCTUnwrap(source.range(of: "func setPlaybackRequested(_ requested: Bool) {"))
        let entryEnd = try XCTUnwrap(
            source.range(of: "\n    }\n", range: entry.upperBound..<source.endIndex)
        )
        XCTAssertEqual(
            String(source[entry.upperBound..<entryEnd.lowerBound])
                .trimmingCharacters(in: .whitespacesAndNewlines),
            "setPlaybackRequested(requested, viewerOrigin: true)",
            "the public intent setter forwards to the one owner and does nothing else"
        )
        let setter = try XCTUnwrap(source.range(
            of: "private func setPlaybackRequested(_ requested: Bool, viewerOrigin: Bool) {"
        ))
        let setterEnd = try XCTUnwrap(
            source.range(of: "\n    }\n", range: setter.upperBound..<source.endIndex)
        )
        XCTAssertTrue(
            String(source[setter.upperBound..<setterEnd.lowerBound]).contains(viewerStop),
            "the one explicit viewer stop belongs to the centralized intent setter"
        )
        XCTAssertEqual(
            source.components(separatedBy: viewerStop).count - 1, 1,
            "the explicit viewer stop is spelled once, in the setter"
        )
        // The lock screen and remote controls reach the setter from inside
        // their own command targets — past `RemoteCommandOwner`'s current-owner
        // guard — rather than by a literal that could sit anywhere in the file.
        for (command, requested) in [
            ("commands.playCommand.addTarget", "true"),
            ("commands.pauseCommand.addTarget", "false"),
        ] {
            let target = try XCTUnwrap(source.range(of: command), "remote command vanished: \(command)")
            let targetEnd = try XCTUnwrap(
                source.range(of: "remoteTargets.append", range: target.upperBound..<source.endIndex),
                "\(command) is no longer followed by another registered target"
            )
            let slice = String(source[target.upperBound..<targetEnd.lowerBound])
            let setterCall = slice.range(of: "self.setPlaybackRequested(\(requested))")
            XCTAssertNotNil(
                setterCall,
                "\(command) no longer routes through the centralized intent setter"
            )
            // #506's ownership rule: a second or backgrounded controller must
            // refuse lock-screen play/pause while another controller owns Now
            // Playing. The guard has to sit in this target, ahead of the setter.
            let ownerGuard = slice.range(of: "RemoteCommandOwner.shared.isCurrent(self.remoteOwnerToken)")
            XCTAssertNotNil(
                ownerGuard,
                "\(command) acts without checking that this controller owns the remote commands"
            )
            if let ownerGuard, let setterCall {
                XCTAssertLessThan(
                    ownerGuard.lowerBound, setterCall.lowerBound,
                    "\(command) reaches the intent setter before its current-owner guard"
                )
            }
        }
        // Every remaining writer, named. One is the viewer, one is the end of
        // the film, one is teardown, one is the owner's single helper, and one
        // makes the visible intent agree after iOS ends an interruption without
        // granting automatic resume.
        let writers = source.components(separatedBy: "wantsPlayback = false").count - 1
        XCTAssertEqual(
            writers, 5,
            "another writer of the viewer's transport intent wants a reason in this test"
        )
        let interruption = try XCTUnwrap(source.range(
            of: "func handleAudioSessionEvent(_ event: PlaybackAudioSessionObserver.Event) {"
        ))
        let interruptionEnd = try XCTUnwrap(
            source.range(of: "\n    }\n", range: interruption.upperBound..<source.endIndex)
        )
        XCTAssertTrue(
            String(source[interruption.upperBound..<interruptionEnd.lowerBound])
                .contains("case .interruption(.stay):")
        )
        XCTAssertTrue(
            String(source[interruption.upperBound..<interruptionEnd.lowerBound])
                .contains("settleSystemHoldAsPause()"),
            "declined automatic resume is the fifth, explicitly owned intent transition"
        )
        let settle = try XCTUnwrap(source.range(of: "private func settleSystemHoldAsPause() {"))
        let settleEnd = try XCTUnwrap(
            source.range(of: "\n    }\n", range: settle.upperBound..<source.endIndex)
        )
        XCTAssertTrue(
            String(source[settle.upperBound..<settleEnd.lowerBound]).contains("wantsPlayback = false"),
            "the end of a system hold — declined resume or the viewer's own press — writes it in one place"
        )
        let start = try XCTUnwrap(source.range(
            of: "private func stopForBlockingSurface(revokingPlaybackIntent: Bool = false) {"
        ))
        let end = try XCTUnwrap(
            source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex)
        )
        let helper = String(source[start.upperBound..<end.lowerBound])
        XCTAssertTrue(helper.contains("player.pause()"))
        XCTAssertTrue(
            helper.contains("if revokingPlaybackIntent { wantsPlayback = false }"),
            "the owner revokes the viewer's intent only where it says it does"
        )
        XCTAssertTrue(
            helper.contains("present(.presenting(false"),
            "and the stop is presentation evidence"
        )
        // The five terminal stops, each reaching the helper AND declaring the
        // revocation rather than writing the flag out beside it.
        for site in [
            "case .stop(let terminal):",
            "let terminal = event.kind.terminalState",
            "func stopAfterRepeatedEarlyEnd(",
            "guard !establishedHDRRetryAttempted, !unchangedRetryRuledOut else {",
            "// AVPlayer's own error object is a generic fallback",
        ] {
            let open = try XCTUnwrap(source.range(of: site), "site vanished: \(site)")
            let before = String(source[..<open.lowerBound].suffix(400))
            let after = String(source[open.lowerBound...].prefix(700))
            XCTAssertTrue(
                (before + after).contains("stopForBlockingSurface(revokingPlaybackIntent: true)"),
                "\(site) stops the player without going through the one helper"
            )
        }
    }

    /// The benign case, pinned rather than asserted away: a terminal stop that
    /// DOES revoke the intent retires a wait still standing under it, and the
    /// prompt it raises is untouched.
    func testATerminalStopRetiresAStaleWaitAndKeepsItsOwnPrompt() {
        let origin = ContinuousClock.now
        var model = PlaybackSurfaceModel()
        model.apply(.attach(1), now: origin)
        model.apply(
            PlaybackSurfaceModel.raise(source: "media_waiting", context: .attached, attached: 1),
            now: origin
        )
        // What `stopForBlockingSurface(revokingPlaybackIntent: true)` does, in
        // the order it does it: the intent goes, then the evidence, then the
        // owner raises.
        let retired = model.apply(.playbackRequested(false), now: origin.advanced(by: .seconds(1)))
        XCTAssertEqual(retired.map(\.by), [.playbackNotRequested])
        model.apply(.presenting(false, attached: 1), now: origin.advanced(by: .seconds(1)))
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "owner_stopped", context: .attached, attached: 1, playerStopped: true
            ),
            now: origin.advanced(by: .seconds(1))
        )
        XCTAssertEqual(model.currentFault?.cls, .stopped)
        XCTAssertEqual(
            model.faults.count, 1,
            "the wait was about a player that wanted media; nothing does now"
        )
        XCTAssertTrue(model.entersFailedRouting)
    }

    // MARK: - The banner is not a dead end

    /// §3.1's `banner` is "a notice strip with **the fault's actions**", and
    /// `refused` is the class whose entire point is that the predecessor keeps
    /// playing while the change the viewer asked for did not. A sentence with
    /// no Try again is the outcome physical recipe (b) forbids.
    func testARefusedBannerOffersTheActionThatReIssuesTheChange() throws {
        let origin = ContinuousClock.now
        var model = PlaybackSurfaceModel()
        model.apply(.attach(1), now: origin)
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "change_failed", context: .change, attached: 1, intent: 7,
                title: "Playback could not start", detail: "the transcoder is busy"
            ),
            now: origin
        )
        let surface = model.surface
        XCTAssertEqual(surface.cls, .refused)
        XCTAssertEqual(surface.kind, .banner)
        XCTAssertEqual(
            PlayerView.renderedActions(for: surface), [.retry],
            "a refusal the viewer can answer is the whole of what this class offers"
        )
        XCTAssertEqual(
            PlayerView.bannerMessage(for: surface), "the transcoder is busy",
            "the server's own sentence, not the client's heading"
        )
        // And Close is NOT invented for it: the picture behind a banner is the
        // viewer's film, and a Close here ends playback that is fine.
        XCTAssertFalse(PlayerView.renderedActions(for: surface).contains(.close))
        XCTAssertEqual(
            PlayerView.failureActions(for: surface), [.retry, .close],
            "the guaranteed way out belongs to the full screen, and still does"
        )
        // One renderer and one label source, so Try Again cannot come to mean
        // two things.
        let view = try playerViewSource()
        XCTAssertEqual(
            view.components(separatedBy: "failureActionButton(action)").count - 1, 2,
            "the banner and the full screen draw actions through the same button"
        )
        XCTAssertTrue(view.contains("Self.renderedActions(for: surface)"))
        XCTAssertFalse(
            view.contains("Text(message)\n            .font"),
            "the banner is no longer a bare Text with no way out"
        )
    }

    /// §3.2's demotion keeps the fault's actions precisely so the viewer still
    /// gets the specific recovery when the buffer drains — and it rewrites the
    /// title, so the strip has to say the picture came back rather than repeat
    /// what failed.
    func testADemotedBannerSaysPlaybackRecoveredAndKeepsItsActions() {
        let origin = ContinuousClock.now
        var model = PlaybackSurfaceModel()
        model.apply(.attach(1), now: origin)
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "media_owner_lost_410", context: .attached, attached: 1,
                positionMs: 42_000, detail: "this stream is no longer running"
            ),
            now: origin
        )
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "owner_stopped", context: .attached, attached: 1, playerStopped: true
            ),
            now: origin
        )
        XCTAssertEqual(model.currentFault?.cls, .stopped, "the owner's stop promoted it")
        // …and then the picture moves anyway. §3.2: the picture wins.
        model.apply(.presenting(true, attached: 1), now: origin.advanced(by: .seconds(1)))
        let surface = model.surface
        XCTAssertEqual(surface.cls, .degraded)
        XCTAssertEqual(surface.kind, .banner)
        XCTAssertTrue(surface.isDemoted)
        XCTAssertEqual(
            PlayerView.bannerMessage(for: surface), PlaybackSurfaceModel.recoveredTitle,
            "the strip says the picture came back, not the thing that failed"
        )
        XCTAssertEqual(
            surface.detail, "this stream is no longer running",
            "and the failure sentence is still on the fault for the ledger"
        )
        XCTAssertEqual(
            PlayerView.renderedActions(for: surface), [.retry, .close],
            "the whole point of the demotion is that the fault's actions survive it"
        )
        // Both are the FAULT's, carried through the promotion to `stopped` and
        // then through the demotion — not a Close this banner invented. The
        // presenter does not second-guess the owner about what a fault offers;
        // §3.1 says actions are a property of the fault. `refused` above proves
        // the other half: a banner adds nothing of its own.
        XCTAssertEqual(surface.actions, [.retry, .close])
        XCTAssertEqual(surface.positionMs, 42_000, "and reopens where the viewer was")
    }

    /// One fault, one overlay. The banner was gated on "not blocked" rather
    /// than on the kind, so an `indicator` drew the in-chrome capsule AND the
    /// strip at once.
    func testAnIndicatorDrawsTheCapsuleAndNotTheBannerText() throws {
        let origin = ContinuousClock.now
        var model = PlaybackSurfaceModel()
        model.apply(.attach(1), now: origin)
        model.apply(.presenting(true, attached: 1), now: origin)
        // Raised a second into a run of presentation that began BEFORE it:
        // `recovering` retires on presentation that POSTDATES the raise, so a
        // rung raised in the same instant as the evidence is swept by it. An
        // indicator is what a rung over an already-moving picture looks like.
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "owner_recovery_step", context: .attached, attached: 1,
                detail: "Dolby Vision did not start. Retrying…"
            ),
            now: origin.advanced(by: .seconds(1))
        )
        let surface = model.surface
        XCTAssertEqual(surface.kind, .indicator, "the picture is presenting behind it")
        XCTAssertEqual(PlayerController.progressRender(for: surface), .indicator)
        // The view asks for the banner by KIND, and an indicator is not one.
        let view = try playerViewSource()
        let start = try XCTUnwrap(view.range(of: "private var playbackBannerSurface: PlaybackSurface? {"))
        let end = try XCTUnwrap(
            view.range(of: "\n    }\n", range: start.upperBound..<view.endIndex)
        )
        let body = String(view[start.upperBound..<end.lowerBound])
        XCTAssertTrue(
            body.contains("guard surface.kind == .banner else { return nil }"),
            "the strip is the banner kind and nothing else"
        )
        XCTAssertFalse(
            body.contains("isPlaybackBlocked"),
            "asking whether the viewer was blocked is what drew two overlays for one fault"
        )
        // Every kind, and exactly one render each.
        for cls in PlaybackFault.Class.allCases {
            for kind in PlaybackSurface.Kind.allCases {
                let probe = PlaybackSurface(
                    kind: kind,
                    fault: kind == .none ? nil : PlaybackFault(
                        cls: cls, source: "owner_recovery_step", attached: 1,
                        raisedAt: origin, detail: "why", playerStopped: true
                    )
                )
                let drawsBanner = kind == .banner
                let drawsProgress = PlayerController.progressRender(for: probe) != nil
                XCTAssertFalse(
                    drawsBanner && drawsProgress,
                    "\(kind) × \(cls) draws two overlays for one fault"
                )
            }
        }
    }

    /// The adapter, pinned — because the reducer cannot pin this.
    ///
    /// `.inert` returns before the reducer's switch, so a model test fed inert
    /// events can never fail however the adapter is mutated: it proves the
    /// reducer ignores them, not that the client never feeds a transport
    /// status in as evidence. That is a property of the ADAPTER, and the only
    /// way to hold it here is to pin the one call site, the way the
    /// black-frame stop is pinned.
    func testOnlyTheEvidenceSamplerEverFeedsAPresentingEvent() throws {
        let source = try playerControllerSource()
        // Two sites, and the second is not an exception to the rule but the
        // rest of it: the recovery owner's stop IS evidence, and a fault
        // raised before it is recorded is demoted by §3.2 and never recovers.
        XCTAssertEqual(
            source.components(separatedBy: "present(.presenting(").count - 1,
            2,
            "presentation evidence has two call sites: the evidence sampler, and the owner's stop"
        )
        let stopStart = try XCTUnwrap(
            source.range(of: "private func stopForBlockingSurface(revokingPlaybackIntent: Bool = false) {")
        )
        let stopEnd = try XCTUnwrap(
            source.range(of: "\n    }\n", range: stopStart.upperBound..<source.endIndex)
        )
        let stop = String(source[stopStart.upperBound..<stopEnd.lowerBound])
        XCTAssertTrue(
            stop.contains("present(.presenting(false"),
            "the owner's stop must record that the picture stopped presenting"
        )
        let start = try XCTUnwrap(
            source.range(of: "private func sampleSurfacePresentation(")
        )
        let end = try XCTUnwrap(
            source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex)
        )
        let body = String(source[start.upperBound..<end.lowerBound])
        XCTAssertTrue(
            body.contains("present(.presenting("),
            "the sampler must be one of the two call sites"
        )
        // The contract's evidence is the position delta and the rate, plus the
        // first-frame proof — never a transport status (§3.4).
        XCTAssertTrue(body.contains("evidence.frameReady"))
        XCTAssertFalse(body.contains("presentationSize"))
        XCTAssertFalse(body.contains("blackFrameWatchdog.presentedVideo"))
        XCTAssertTrue(body.contains("rate: player.rate"))
        // The decision the sampler defers to, pinned in the same breath: the
        // evidence is collected here and weighed there, and neither half may
        // name a transport status.
        let verdictStart = try XCTUnwrap(
            source.range(of: "nonisolated static func surfaceIsPresenting(")
        )
        let verdictEnd = try XCTUnwrap(
            source.range(of: "\n    }\n", range: verdictStart.upperBound..<source.endIndex)
        )
        let verdict = String(source[verdictStart.upperBound..<verdictEnd.lowerBound])
        XCTAssertTrue(verdict.contains("rate > 0"))
        XCTAssertTrue(verdict.contains("!isChangingStream"))
        for half in [body, verdict] {
            XCTAssertFalse(
                half.contains("timeControlStatus"),
                "a transport status is an event, not presentation proof"
            )
            XCTAssertFalse(
                half.contains("isPlaying"),
                "the published transport flag is not presentation proof either"
            )
        }
    }

    /// A3, pinned. The source-shape test above forbids the WORD; this one
    /// forbids the BEHAVIOUR, which is what actually matters. Swapping the
    /// position delta for the transport's own opinion of itself compiles,
    /// leaves every other test on both destinations green, and turns §4.3's
    /// disagreement detector into a detector of nothing: a player that reports
    /// itself playing over a frozen picture would keep publishing
    /// `presenting`, and §3.2 would demote every blocking fault raised over it
    /// to a banner the viewer cannot act on.
    func testPresentationEvidenceIsAMovingPositionAndNeverATransportStatus() {
        // Everything a presenting sample needs, except movement.
        XCTAssertFalse(
            PlayerController.surfaceIsPresenting(
                observedPosition: 42_000, lastSampleMs: 42_000,
                isChangingStream: false, rate: 1.0, picture: true
            ),
            "a rate over a position that has not moved is the disagreement, not presentation"
        )
        XCTAssertFalse(
            PlayerController.surfaceIsPresenting(
                observedPosition: 41_000, lastSampleMs: 42_000,
                isChangingStream: false, rate: 1.0, picture: true
            ),
            "a position that went backwards is not progress either"
        )
        // The same evidence, one millisecond of film later.
        XCTAssertTrue(
            PlayerController.surfaceIsPresenting(
                observedPosition: 42_001, lastSampleMs: 42_000,
                isChangingStream: false, rate: 1.0, picture: true
            )
        )
        // The first sample of an attachment has no predecessor to beat.
        XCTAssertTrue(
            PlayerController.surfaceIsPresenting(
                observedPosition: 0, lastSampleMs: nil,
                isChangingStream: false, rate: 1.0, picture: true
            )
        )
        // And none of the other three stops being necessary.
        XCTAssertFalse(PlayerController.surfaceIsPresenting(
            observedPosition: 42_001, lastSampleMs: 42_000,
            isChangingStream: true, rate: 1.0, picture: true
        ), "a stream still changing is not presenting whatever the position does")
        XCTAssertFalse(PlayerController.surfaceIsPresenting(
            observedPosition: 42_001, lastSampleMs: 42_000,
            isChangingStream: false, rate: 0, picture: true
        ))
        XCTAssertFalse(PlayerController.surfaceIsPresenting(
            observedPosition: 42_001, lastSampleMs: 42_000,
            isChangingStream: false, rate: 1.0, picture: false
        ))
    }

    func testApplePlatformEventsAreNeverPresentationEvidence() {
        // The Apple twin of `canplay_is_inert` / `isPlayingChanged_is_inert`:
        // the reducer's half. It proves an inert event moves nothing, not that
        // the adapter never feeds one in — the test above is what holds that.
        var model = PlaybackSurfaceModel()
        let origin = ContinuousClock.now
        model.apply(.attach(1), now: origin)
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "decoder_failed",
                context: .attached,
                attached: 1,
                playerStopped: true
            ),
            now: origin.advanced(by: .milliseconds(100))
        )
        XCTAssertEqual(model.kind, .blocking)
        for name in ["canplay", "playing", "isPlayingChanged", "timeControlStatus"] {
            model.apply(.inert(name), now: origin.advanced(by: .seconds(60)))
            XCTAssertEqual(model.kind, .blocking, name)
            XCTAssertEqual(model.currentFault?.cls, .stopped, name)
        }
    }

    func testSavedStartupFrameRetiresBlockingAtStationaryClock() {
        let destination = 1_424_363
        let atDestination = PlayerController.startupVideoFrameMatches(
            positionMs: destination - 29, clockMs: destination, destinationMs: destination
        )
        XCTAssertTrue(atDestination)
        XCTAssertFalse(PlayerController.startupVideoFrameMatches(
            positionMs: destination - 500, clockMs: destination, destinationMs: destination
        ))
        XCTAssertFalse(PlayerController.startupVideoFrameMatches(
            positionMs: destination + 700, clockMs: destination + 700, destinationMs: destination
        ))

        var surface = PlaybackSurfaceModel()
        let now = ContinuousClock.now
        surface.apply(.attach(1), now: now)
        surface.apply(
            PlaybackSurfaceModel.raise(source: "client_preparing", context: .start, attached: 1),
            now: now
        )
        XCTAssertEqual(surface.kind, .blocking)
        let presenting = PlayerController.surfaceIsPresenting(
            observedPosition: destination, lastSampleMs: destination,
            isChangingStream: false, rate: 1, picture: true, firstVideoFrame: atDestination
        )
        surface.apply(.presenting(presenting, attached: 1), now: now.advanced(by: .milliseconds(1)))
        XCTAssertTrue(surface.presenting)
        XCTAssertEqual(surface.kind, .none)

        XCTAssertFalse(PlayerController.surfaceIsPresenting(
            observedPosition: destination, lastSampleMs: destination,
            isChangingStream: false, rate: 1, picture: true
        ))
        XCTAssertFalse(PlayerController.surfaceIsPresenting(
            observedPosition: destination, lastSampleMs: destination,
            isChangingStream: false, rate: 0, picture: true, firstVideoFrame: atDestination
        ))
    }

    func testAPresentingSampleAfterAStopDemotesToABannerAndLogsTheDisagreement() {
        // Platform presentation can still outrun an owner stop after an
        // already-issued command. The picture wins, the fault keeps its
        // actions and data, and the ledger names the disagreement (§3.2).
        var model = PlaybackSurfaceModel()
        let origin = ContinuousClock.now
        model.apply(.attach(1), now: origin)
        model.apply(
            PlaybackSurfaceModel.raise(
                source: "decoder_failed",
                context: .attached,
                attached: 1,
                playerStopped: true,
                actions: [.retry, .close]
            ),
            now: origin.advanced(by: .milliseconds(100))
        )
        XCTAssertEqual(model.kind, .blocking)
        XCTAssertTrue(model.entersFailedRouting)

        let log = model.apply(.presenting(true, attached: 1), now: origin.advanced(by: .seconds(5)))

        XCTAssertEqual(model.kind, .banner)
        XCTAssertEqual(model.currentFault?.cls, .degraded)
        XCTAssertEqual(model.currentFault?.title, PlaybackSurfaceModel.recoveredTitle)
        XCTAssertEqual(model.currentFault?.actions, [.retry, .close])
        XCTAssertEqual(model.currentFault?.source, "decoder_failed", "the fault keeps its identity")
        XCTAssertTrue(model.currentFault?.demoted == true)
        XCTAssertFalse(model.entersFailedRouting, "a banner is not the input contract's failed state")
        XCTAssertEqual(log.map(\.event), [.disagreement])

        var history = PlaybackSurfaceHistory()
        let snapshot = PlaybackSurfaceHistory.PlayerSnapshot(
            rate: 0, positionMs: 90_000, presenting: false, sessionId: "s-1", attempt: "a-1"
        )
        history.record(
            PlaybackSurfaceLog(
                event: .raised, cls: .stopped, source: "decoder_failed", attached: 1, playerStopped: true
            ),
            atMs: 100,
            player: snapshot
        )
        for entry in log { history.record(entry, atMs: 5_000, player: snapshot) }
        XCTAssertEqual(history.entries.count, 1)
        XCTAssertTrue(history.entries[0].disagreed)
        XCTAssertTrue(history.ledgerSummary.contains("demoted"))
    }

    /// One mutation-killer per owner-stop site.
    ///
    /// The contract's whole thesis is that a blocking surface is drawn only
    /// over a player its recovery owner has already stopped. Five of the six
    /// Apple sites already paused before M2; `fail()` and the black-frame
    /// ladder gained theirs here. None of them can be exercised without a
    /// server and a device that cannot decode, so each is pinned in the source:
    /// remove the `player.pause()` from any one of them and this fails.
    func testEveryOwnerStopSiteStopsThePlayerBeforeItRaises() throws {
        let source = try playerControllerSource()
        // (the slice that must contain a stop, the raise that ends it)
        let sites: [(String, String)] = [
            ("case .stop(let terminal):", "source: \"owner_exhausted\""),
            ("let terminal = event.kind.terminalState", "source: \"owner_stopped\""),
            ("private func fail(_ error: Error) {", "source: \"auth_401_403\""),
            ("guard surface.presenting else {", "ladderSpent ? \"owner_exhausted\" : \"owner_stopped\""),
            ("func stopAfterRepeatedEarlyEnd(", "source: \"repeated_early_end\""),
            ("guard !establishedHDRRetryAttempted, !unchangedRetryRuledOut else {", "source: \"owner_stopped\""),
            ("private func handleBlackFrameDecodeFailure(at position: Int) async {", "source: \"black_frame_ladder_spent\""),
            ("private func expireResumeAttempt(at now: TimeInterval) {", "source: \"owner_exhausted\""),
            ("private func raiseCreateRetryExhausted() {", "source: \"owner_exhausted\""),
        ]
        // The census is closed: every `raiseOwnerFault(` call is one of the
        // sites above or `handleItemFailure` below. A new raise site fails
        // here until it is added to the census with its stop.
        let declarations = source.components(separatedBy: "private func raiseOwnerFault(").count - 1
        let raiseCalls = source.components(separatedBy: "raiseOwnerFault(").count - 1 - declarations
        XCTAssertEqual(
            raiseCalls, sites.count + 1,
            "a raiseOwnerFault( call site is missing from this census"
        )
        for (open, raise) in sites {
            let start = try XCTUnwrap(source.range(of: open), "site vanished: \(open)")
            let end = try XCTUnwrap(
                source.range(of: raise, range: start.upperBound..<source.endIndex),
                "raise vanished: \(raise)"
            )
            let block = String(source[start.lowerBound..<end.upperBound])
            XCTAssertTrue(
                block.contains("player.pause()") || block.contains("stopForBlockingSurface("),
                "\(open) raises \(raise) without stopping the player first"
            )
        }
        // `handleItemFailure`'s stop is further from its raise than a slice can
        // usefully bound, so it is pinned on its own: the pause is the line the
        // ladder's last rung falls through to.
        let failureStart = try XCTUnwrap(
            // Anchored on the name and first parameter only: the signature has
            // grown a parameter before (the finite item stream's `fatalError`)
            // and the pin is about the body, not the parameter list.
            source.range(of: "private func handleItemFailure(_ item: AVPlayerItem")
        )
        let failureRaise = try XCTUnwrap(
            source.range(of: "Self.mediaFailureSurfaceSource(", range: failureStart.upperBound..<source.endIndex)
        )
        let failureBlock = String(source[failureStart.lowerBound..<failureRaise.upperBound])
        XCTAssertTrue(
            failureBlock.contains("player.pause()")
                || failureBlock.contains("stopForBlockingSurface("),
            "handleItemFailure raises a terminal without stopping the player first"
        )
        // And the helper itself, so "stop" cannot quietly become "log".
        let helper = try XCTUnwrap(
            source.range(of: "private func stopForBlockingSurface(revokingPlaybackIntent: Bool = false) {")
        )
        let helperEnd = try XCTUnwrap(
            source.range(of: "\n    }\n", range: helper.upperBound..<source.endIndex)
        )
        let body = String(source[helper.upperBound..<helperEnd.lowerBound])
        XCTAssertTrue(body.contains("player.pause()"))
        XCTAssertTrue(body.contains("isPlaying = false"))
    }

    /// R1, pinned: a credential refusal beats context everywhere.
    ///
    /// The source table puts `auth_401_403` (context `any`) above
    /// `change_failed`, so a 401 during a pending change is a terminal with
    /// Sign in — not a banner about the destination. Because it maps to a
    /// blocking class, raising it without a stop draws NOTHING: the reducer
    /// answers `blocking_without_stop` and the viewer gets a frozen picture
    /// with no banner and no prompt. Both halves are asserted.
    func testACredentialRefusalDuringAPendingChangeIsATerminalWithSignIn() throws {
        for status in [401, 403] {
            let outcome = try XCTUnwrap(PlayerController.refusalSurfaceOutcome(for: APIError.http(status)))
            XCTAssertEqual(outcome.source, "auth_401_403")
            XCTAssertEqual(outcome.actions, [.signIn, .close])
            // Context does not demote it: the row is `any` and it is above
            // `change_failed` in the table.
            for context in PlaybackSurfaceModel.Context.allCases {
                XCTAssertEqual(
                    PlayerController.surfaceOutcome(
                        for: APIError.http(status), context: context, fallback: "change_failed"
                    ).source,
                    "auth_401_403",
                    context.rawValue
                )
                XCTAssertTrue(PlayerController.surfaceSourceIsBlocking("auth_401_403", context: context))
            }
        }

        // A notice can never carry it, because a notice never stopped anything.
        XCTAssertEqual(
            PlayerController.surfaceOutcome(
                for: APIError.http(401),
                context: .change,
                fallback: "change_failed",
                allowsBlocking: false
            ).source,
            "change_failed",
            "a caller that has not stopped the player may not be handed a blocking row"
        )

        // And the reducer's half, which is what makes it a blocker rather than
        // a wording problem: raised without the stop, nothing is drawn at all.
        var model = PlaybackSurfaceModel()
        let origin = ContinuousClock.now
        model.apply(.attach(1), now: origin)
        model.apply(.presenting(true, attached: 1), now: origin)
        let refused = model.apply(
            PlaybackSurfaceModel.raise(
                source: "auth_401_403", context: .change, attached: 1, playerStopped: false
            ),
            now: origin
        )
        XCTAssertEqual(refused.compactMap(\.error), [.blockingWithoutStop])
        XCTAssertEqual(model.kind, .none, "a refused blocking fault is not a surface — it is the absence of one")

        // This line is not test scaffolding: it is the event the shipped
        // `PlayerController.stopForBlockingSurface()` emits, and the reason it
        // has to. Raise the terminal while the model still believes the
        // picture is presenting and §3.2 demotes it to a "Playback recovered"
        // banner with no Sign in and no Close — irreversibly, because a
        // demoted fault is never promoted again. That is what shipped until
        // the owner's stop started recording its own evidence; the assertion
        // that it still does is in
        // `testOnlyTheEvidenceSamplerEverFeedsAPresentingEvent`, because the
        // controller half needs a decoding player no unit test has. The pair
        // below is the whole property: without the evidence, `degraded`.
        var demoting = model
        let demoted = demoting.apply(
            PlaybackSurfaceModel.raise(
                source: "auth_401_403", context: .change, attached: 1, playerStopped: true
            ),
            now: origin
        )
        XCTAssertEqual(demoted.compactMap(\.error), [])
        XCTAssertEqual(
            demoting.currentFault?.cls, .degraded,
            "a terminal raised over a picture the model still thinks is presenting is lost"
        )
        XCTAssertTrue(demoting.currentFault?.demoted == true, "and it is lost for good")

        model.apply(.presenting(false, attached: 1), now: origin)
        let raised = model.apply(
            PlaybackSurfaceModel.raise(
                source: "auth_401_403", context: .change, attached: 1, playerStopped: true
            ),
            now: origin
        )
        XCTAssertEqual(raised.compactMap(\.error), [])
        XCTAssertEqual(model.currentFault?.cls, .stopped)
        XCTAssertEqual(model.currentFault?.actions, [.signIn, .close])
        XCTAssertEqual(
            PlayerView.failureActions(for: model.surface),
            [.signIn, .close],
            "the viewer is offered the only thing that can work"
        )
        XCTAssertEqual(PlayerView.failureFocusTarget(for: model.surface), .signIn)
    }

    /// B4, pinned: a readiness verdict decides on the picture, not on whether
    /// an item happens to be attached.
    ///
    /// `seekWhenReady` throws `.timedOut` straight past
    /// `retryAfterReadinessTimeout`, so a rung can still be left when `fail()`
    /// runs. An item is attached and has never presented a frame: deciding on
    /// attachment leaves a red strip over a black screen that nothing can ever
    /// retire. Deciding on presentation stops the player and prompts.
    func testAFailureOverAPictureThatIsNotPresentingIsBlockingWhateverIsAttached() throws {
        let source = try playerControllerSource()
        let start = try XCTUnwrap(source.range(of: "private func fail(_ error: Error) {"))
        let end = try XCTUnwrap(source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex))
        let body = String(source[start.upperBound..<end.lowerBound])
        XCTAssertTrue(
            body.contains("guard surface.presenting else {"),
            "fail() must decide on the presenter's evidence, not on `player.currentItem != nil`"
        )
        XCTAssertFalse(
            body.contains("let hasItem = player.currentItem != nil"),
            "\"is an item attached\" is the question §2.2 indicts"
        )

        // The surfaces either side of that decision.
        var blocked = PlaybackSurfaceModel()
        let origin = ContinuousClock.now
        blocked.apply(.attach(1), now: origin)
        blocked.apply(
            PlaybackSurfaceModel.raise(
                source: "owner_stopped", context: .start, attached: 1, playerStopped: true
            ),
            now: origin
        )
        XCTAssertEqual(blocked.kind, .blocking)
        XCTAssertTrue(blocked.entersFailedRouting, "the recovery monitor is suppressed exactly as `failed` did")

        var banner = PlaybackSurfaceModel()
        banner.apply(.attach(1), now: origin)
        banner.apply(.presenting(true, attached: 1), now: origin)
        banner.apply(
            PlaybackSurfaceModel.raise(
                source: "change_failed", context: .change, attached: 1, intent: 7
            ),
            now: origin
        )
        XCTAssertEqual(banner.kind, .banner)
        XCTAssertFalse(banner.entersFailedRouting)
    }

    func testTheBlackFrameLadderStopsThePlayerBeforeItRaises() throws {
        // The ladder needs a device that cannot decode the picture, so the call
        // site is pinned in the source: the pause and the raise are one site,
        // and the raise is only legal after the stop.
        let source = try playerControllerSource()
        let start = try XCTUnwrap(
            source.range(of: "private func handleBlackFrameDecodeFailure(at position: Int) async {")
        )
        let end = try XCTUnwrap(
            source.range(of: "black_frame_ladder_spent", range: start.upperBound..<source.endIndex)
        )
        let block = String(source[start.lowerBound..<end.upperBound])
        XCTAssertTrue(
            // `stopForBlockingSurface()` IS the `player.pause()` §4.3 names: the
            // recovery owner's one obligation lives in that helper, and every
            // owner stop site calls it rather than pausing by hand.
            block.contains("stopForBlockingSurface()"),
            "the spent black-frame ladder must stop the player before it raises `exhausted`"
        )

        // And the presenter's half: without that stop the contract answers with
        // a fixture error and draws nothing at all.
        var model = PlaybackSurfaceModel()
        let origin = ContinuousClock.now
        model.apply(.attach(1), now: origin)
        let log = model.apply(
            PlaybackSurfaceModel.raise(
                source: "black_frame_ladder_spent",
                context: .start,
                attached: 1,
                playerStopped: false
            ),
            now: origin
        )
        XCTAssertEqual(log.compactMap(\.error), [.blockingWithoutStop])
        XCTAssertEqual(model.kind, .none)

        // With it, the viewer is told and offered a way out — which is what the
        // silent black picture never did.
        let raised = model.apply(
            PlaybackSurfaceModel.raise(
                source: "black_frame_ladder_spent",
                context: .start,
                attached: 1,
                playerStopped: true
            ),
            now: origin
        )
        XCTAssertEqual(raised.compactMap(\.error), [])
        XCTAssertEqual(model.kind, .blocking)
        XCTAssertEqual(model.currentFault?.cls, .exhausted)
        XCTAssertEqual(model.currentFault?.actions, [.close, .retry])
    }

    func testTheAdapterClassifiesEveryRefusalCodeTheServerSends() {
        XCTAssertEqual(
            PlayerController.refusalSurfaceOutcome(for: APIError.http(401))?.source,
            "auth_401_403"
        )
        XCTAssertEqual(
            PlayerController.refusalSurfaceOutcome(for: APIError.http(403))?.actions,
            [.signIn, .close]
        )
        for (code, source) in [
            ("vod_disabled", "vod_disabled"),
            ("vod_source_unsupported", "vod_source_unsupported"),
            ("vod_transcode_unavailable", "vod_transcode_unavailable"),
            ("vod_subtitle_burn_unavailable", "vod_subtitle_burn_unavailable"),
        ] {
            let error = APIError.refused(status: 503, code: code, message: "no", positionMs: nil)
            XCTAssertEqual(PlayerController.refusalSurfaceOutcome(for: error)?.source, source, code)
        }
        XCTAssertEqual(
            PlayerController.refusalSurfaceOutcome(
                for: APIError.conflict(code: "vod_source_rescan_required", message: "rescan")
            )?.source,
            "vod_source_rescan_required"
        )
        let lost = APIError.refused(
            status: 410, code: "media_owner_lost", message: "gone", positionMs: 92_000
        )
        XCTAssertEqual(PlayerController.refusalSurfaceOutcome(for: lost)?.source, "media_owner_lost_410")
        XCTAssertEqual(PlayerController.refusalSurfaceOutcome(for: lost)?.positionMs, 92_000)
        // Until M5 gives the Apple owner a create retry, a "still building"
        // 503 is the owner's own terminal outcome carrying the server's
        // sentence — not a `preparing` spinner with nothing behind it
        // (PLAYBACK-SURFACE-CONTRACT.md §3.3 row 6).
        let building = APIError.refused(
            status: 503, code: "startup_timeout", message: "Still building this stream.", positionMs: nil
        )
        XCTAssertNil(PlayerController.refusalSurfaceOutcome(for: building))
        XCTAssertEqual(
            PlayerController.surfaceOutcome(for: building, context: .start, fallback: "owner_stopped").source,
            "owner_stopped"
        )
        XCTAssertEqual(building.errorDescription, "Still building this stream.")
        // A row the context does not declare is never raised: the presenter
        // would answer `source_context_mismatch` and draw nothing at all.
        let disabled = APIError.refused(
            status: 503, code: "vod_disabled", message: "off", positionMs: nil
        )
        XCTAssertEqual(
            PlayerController.surfaceOutcome(for: disabled, context: .change, fallback: "change_failed").source,
            "change_failed"
        )
        XCTAssertEqual(
            PlayerController.surfaceOutcome(for: disabled, context: .start, fallback: "owner_stopped").source,
            "vod_disabled"
        )
        XCTAssertEqual(
            PlayerController.mediaFailureSurfaceSource(statusCode: 401, context: .attached),
            "auth_401_403"
        )
        XCTAssertEqual(
            PlayerController.mediaFailureSurfaceSource(statusCode: 404, context: .attached),
            "owner_stopped"
        )
        XCTAssertEqual(
            PlayerController.mediaFailureSurfaceSource(statusCode: nil, context: .start),
            "owner_stopped"
        )
    }

    func testA401WithARefusalBodyIsStillASessionExpiry() throws {
        let url = try XCTUnwrap(URL(string: "http://server.local/api/v1/files/1/hls"))
        let response = try XCTUnwrap(
            HTTPURLResponse(url: url, statusCode: 401, httpVersion: "HTTP/1.1", headerFields: nil)
        )
        let body = Data(#"{"code":"token_expired","message":"Sign in again."}"#.utf8)
        XCTAssertThrowsError(try PlurxAPI.check(response, data: body)) { error in
            XCTAssertTrue(
                AppModel.isSessionExpired(error),
                "a server that starts explaining its 401 must not stop logging the viewer out"
            )
            guard let api = error as? APIError, case .http(401) = api else {
                XCTFail("a 401 must stay status-shaped")
                return
            }
        }
        let forbidden = try XCTUnwrap(
            HTTPURLResponse(url: url, statusCode: 403, httpVersion: "HTTP/1.1", headerFields: nil)
        )
        XCTAssertThrowsError(try PlurxAPI.check(forbidden, data: body)) { error in
            XCTAssertTrue(AppModel.isSessionExpired(error))
        }
    }

    func testAnIdleExpiredSignInStillSignsOutAndKeepsItsReasonForTheLoginScreen() throws {
        _ = Session.shared.takeSessionExpiryNotice()
        let url = try XCTUnwrap(URL(string: "http://server.local/api/v1/me"))
        let response = try XCTUnwrap(
            HTTPURLResponse(url: url, statusCode: 401, httpVersion: "HTTP/1.1", headerFields: nil)
        )
        let expired = Data(
            #"{"code":"session_expired","message":"Signed out after 90 days of inactivity. Sign in again to continue.","idle_days":90}"#.utf8
        )
        XCTAssertThrowsError(try PlurxAPI.check(response, data: expired)) { error in
            XCTAssertTrue(AppModel.isSessionExpired(error), "an expired sign-in is still a sign-out")
            guard let api = error as? APIError, case .http(401) = api else {
                XCTFail("a 401 must stay status-shaped")
                return
            }
        }
        XCTAssertEqual(
            Session.shared.takeSessionExpiryNotice(),
            "Signed out after 90 days of inactivity. Sign in again to continue."
        )
        XCTAssertNil(Session.shared.takeSessionExpiryNotice(), "the reason is taken once")

        // Any other 401 carries no reason, and neither does a 403.
        let other = Data(#"{"code":"token_expired","message":"Sign in again."}"#.utf8)
        XCTAssertThrowsError(try PlurxAPI.check(response, data: other))
        XCTAssertNil(Session.shared.takeSessionExpiryNotice())
        let forbidden = try XCTUnwrap(
            HTTPURLResponse(url: url, statusCode: 403, httpVersion: "HTTP/1.1", headerFields: nil)
        )
        XCTAssertThrowsError(try PlurxAPI.check(forbidden, data: expired))
        XCTAssertNil(Session.shared.takeSessionExpiryNotice())
        XCTAssertNil(PlurxAPI.sessionExpiryMessage(status: 401, data: nil))
    }

    func testRefusalBodiesAreKeptWithoutDisturbingTheMatchersThatPredateThem() throws {
        let url = try XCTUnwrap(URL(string: "http://server.local/api/v1/files/1/hls"))

        func answer(_ status: Int, _ body: String?) throws -> Error? {
            let response = try XCTUnwrap(
                HTTPURLResponse(url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: nil)
            )
            do {
                try PlurxAPI.check(response, data: body.map { Data($0.utf8) })
                return nil
            } catch {
                return error
            }
        }

        // 409 keeps `.conflict` for every matcher written before the split.
        guard let conflict = try answer(409, #"{"code":"vod_reopen_required","message":"reopen"}"#),
              let api = conflict as? APIError,
              case .conflict(let code, let message) = api
        else { return XCTFail("a 409 with a body must still be a conflict") }
        XCTAssertEqual(code, "vod_reopen_required")
        XCTAssertEqual(message, "reopen")

        // A refusal the server explained is kept whole.
        guard let refused = try answer(
            503, #"{"code":"startup_timeout","message":"Still building this stream."}"#
        ), let api503 = refused as? APIError,
           case .refused(let status, let refusedCode, let refusedMessage, let positionMs) = api503
        else { return XCTFail("a typed 503 must become a refusal") }
        XCTAssertEqual(status, 503)
        XCTAssertEqual(refusedCode, "startup_timeout")
        XCTAssertEqual(refusedMessage, "Still building this stream.")
        XCTAssertNil(positionMs)

        // …including the recovery data a 410 carries.
        guard let lost = try answer(
            410, #"{"code":"media_owner_lost","message":"gone","film_position_ms":92000}"#
        ), let api410 = lost as? APIError,
           case .refused(_, _, _, let lostPosition) = api410
        else { return XCTFail("a 410 must carry its film position") }
        XCTAssertEqual(lostPosition, 92_000)

        // A bodiless or unparseable answer stays exactly what it was.
        guard let bodiless = try answer(503, nil), let bare = bodiless as? APIError,
              case .http(503) = bare
        else { return XCTFail("a bodiless 503 must stay `.http`") }
        guard let legacy = try answer(400, #"{"error":"bad request"}"#), let old = legacy as? APIError,
              case .http(400) = old
        else { return XCTFail("the legacy {error} body has no code and must stay `.http`") }
        XCTAssertNil(try answer(204, nil), "a 2xx is not an error")

        // And the two matchers that read a status keep reading one.
        let legacyCaps = Caps.capsDocument(
            hevc: false, av1: false, displayHDR: false, dolbyVision: false
        )
        XCTAssertTrue(PlurxAPI.shouldFallBackToLegacyDecision(
            after: APIError.http(404), caps: legacyCaps
        ))
        XCTAssertTrue(PlurxAPI.shouldFallBackToLegacyDecision(
            after: APIError.refused(status: 405, code: "gone", message: "no", positionMs: nil),
            caps: legacyCaps
        ))
        XCTAssertFalse(PlurxAPI.shouldFallBackToLegacyDecision(
            after: APIError.refused(status: 503, code: "x", message: "y", positionMs: nil),
            caps: legacyCaps
        ))
        // A bound stall reopen is the binding plus its typed reason, exactly as
        // `applyOpenIntent` stamps it; an Auto recovery's binding carries a
        // different reason and is not this matcher's case.
        var body = createBody()
        body.previousSessionId = "session-a"
        body.reopenReason = PlayerController.stallReopenReason
        XCTAssertNotNil(PlayerController.unboundStallRetry(for: body, after: APIError.http(400)))
        XCTAssertNotNil(PlayerController.unboundStallRetry(
            for: body,
            after: APIError.refused(status: 400, code: "vod_invalid_height", message: "no", positionMs: nil)
        ))
        XCTAssertNil(PlayerController.unboundStallRetry(for: body, after: APIError.http(404)))
        // The binding alone is not enough: an Auto recovery reopen carries the
        // same `previousSessionId` with a non-stall reason, and its 400 must
        // reach the caller's restore-and-surface path, not be retried unbound.
        var autoReopen = createBody()
        autoReopen.previousSessionId = "session-a"
        autoReopen.reopenReason = "auto"
        XCTAssertNil(PlayerController.unboundStallRetry(for: autoReopen, after: APIError.http(400)))
        XCTAssertNil(PlayerController.unboundStallRetry(
            for: autoReopen,
            after: APIError.refused(status: 400, code: "vod_invalid_height", message: "no", positionMs: nil)
        ))
    }

    func testPlaybackInfoRowsMatchTheSharedFieldList() throws {
        let fixtureURL = try XCTUnwrap(
            Bundle(for: AppleClientTests.self).url(
                forResource: "playback-info-fields",
                withExtension: "json"
            )
        )
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let fixture = try decoder.decode(
            PlaybackInfoFieldsFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
        XCTAssertEqual(PlaybackInfoPage.allCases.map(\.rawValue), fixture.pages.map(\.id))
        XCTAssertEqual(PlaybackInfoPage.allCases.map(\.label), fixture.pages.map(\.label))
        let diagnostics = try XCTUnwrap(fixture.pages.first { $0.id == "diagnostics" })
        XCTAssertEqual(PlaybackDiagnosticsGroup.allCases.map(\.rawValue), diagnostics.groups)

        let ours = applePlaybackInfoFields.filter { !$0.planned }
        let planned = applePlaybackInfoFields.filter(\.planned)
        XCTAssertEqual(ours.map(\.id), fixture.fields.map(\.id), "same rows, same order")
        XCTAssertEqual(planned.map(\.id), fixture.plannedFields.map(\.id))
        for (field, contract) in zip(ours + planned, fixture.fields + fixture.plannedFields) {
            XCTAssertEqual(field.label, contract.label, field.id)
            XCTAssertEqual(field.home.rawValue, contract.home, field.id)
            XCTAssertEqual(field.group?.rawValue, contract.group, field.id)
            XCTAssertEqual(Set(field.appliesTo.map(\.rawValue)), Set(contract.appliesTo), field.id)
            XCTAssertEqual(Set(field.summary.map(\.rawValue)), Set(contract.summary ?? []), field.id)
            XCTAssertEqual(field.foldsInto, contract.foldsInto, field.id)
            XCTAssertEqual(field.subRows, contract.subRows ?? [], field.id)
            XCTAssertEqual(field.measuredHere, contract.availableOn?.contains("apple") ?? true, field.id)
        }
    }

    func testPlayerRootCarriesTheRemoteAdapter() throws {
        let testsDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        let sourcesDirectory = testsDirectory
            .appendingPathComponent("../Sources", isDirectory: true)
            .standardizedFileURL
        let playerSource = try String(
            contentsOf: sourcesDirectory.appendingPathComponent("PlayerView.swift"),
            encoding: .utf8
        )
        let adapterSource = try String(
            contentsOf: sourcesDirectory.appendingPathComponent("PlayerRemoteAdapter.swift"),
            encoding: .utf8
        )

        XCTAssertTrue(playerSource.contains(".playerRemoteAdapter(\n            .root"))
        XCTAssertTrue(playerSource.contains("PlayerRevealSurface(state: inputState, apply: applyPlayerInputOutcome)"))
        XCTAssertTrue(adapterSource.contains("NativePlaybackRevealTarget"))
        XCTAssertTrue(playerSource.contains(".playerRemoteAdapter(\n            .timeline"))
        // The timeline is drawn by `PlayerChrome`; the state and the outcome
        // it routes through are the player's own operations.
        let chromeInputs = try makePlayerChromeBody(playerSource)
        XCTAssertTrue(chromeInputs.contains("            inputState: inputState,\n"))
        XCTAssertTrue(chromeInputs.contains("applyPlayerInputOutcome: { applyPlayerInputOutcome($0, input: $1) },"))
        let handlerSuffixes = ["MoveCommand", "ExitCommand", "PlayPauseCommand"]
        for token in handlerSuffixes.map({ ".on" + $0 }) {
            XCTAssertFalse(playerSource.contains(token), "PlayerView must not own \(token)")
            XCTAssertTrue(adapterSource.contains(token), "the adapter must own \(token)")
        }
        XCTAssertTrue(adapterSource.contains("PlayerInputRouting.route("))
    }

    func testThePlayerChromeIsItsOwnViewWithExplicitInputs() throws {
        // `PlayerView.body` copies its whole view value at each of its
        // modifiers in an unoptimised build, so the chrome is a separate
        // `View` (PlayerChromeStackTests measures the frame). Its inputs are
        // explicit: a struct holding a copy of `PlayerView` would carry
        // `@State` and `@FocusState` that SwiftUI never installs there.
        let source = try playerViewSource()
        let viewStart = try XCTUnwrap(source.range(of: "\nstruct PlayerView: View {\n"))
        let viewEnd = try XCTUnwrap(source.range(of: "\n}\n", range: viewStart.upperBound..<source.endIndex))
        let playerView = String(source[viewStart.upperBound..<viewEnd.lowerBound])
        let chromeStart = try XCTUnwrap(source.range(of: "\nprivate struct PlayerChrome: View {\n"))
        let chromeEnd = try XCTUnwrap(source.range(of: "\n}\n", range: chromeStart.upperBound..<source.endIndex))
        let chrome = String(source[chromeStart.upperBound..<chromeEnd.lowerBound])

        XCTAssertTrue(playerView.contains("makePlayerChrome()"))
        XCTAssertFalse(source.contains("PlayerChromeLayer"))
        for property in [
            "private var playerChrome", "private var fullPlayerChrome", "private var compactPlayerChrome",
            "private var playbackControls", "private var touchPlaybackRows", "private var tvTimeline",
            "private var playbackOptionItems", "private var settingsMenu", "private func markerButton",
        ] {
            XCTAssertFalse(playerView.contains(property), "\(property) belongs to PlayerChrome")
            XCTAssertTrue(chrome.contains(property), "\(property) belongs to PlayerChrome")
        }
        // "What was that?" leads the ten-foot row, and only that row.
        XCTAssertTrue(chrome.contains("""
                HStack(spacing: 8) {
                    #if os(tvOS)
                    SubtitleReplayButton(replay: startReplay, focus: $focusedControl)
                    #endif
                    skipBack30Button
        """))
        XCTAssertTrue(PlayerControl.replay.isTransportControl)
        XCTAssertTrue(PlayerControl.replay.isChromeControl, "focus returns to it when the chrome does")
        XCTAssertTrue(chrome.contains("@ObservedObject var controller: PlayerController"))
        XCTAssertTrue(chrome.contains("@ObservedObject var model: AppModel"))
        XCTAssertTrue(chrome.contains("@FocusState.Binding var focusedControl: PlayerControl?"))
        XCTAssertFalse(chrome.contains("@State "), "the chrome owns no state of its own")
        XCTAssertNil(
            chrome.range(of: #"(let|var) \w+: PlayerView[\s?!]"#, options: .regularExpression),
            "the chrome holds no copy of the player"
        )
    }

    func testTheStripIsNotThePanelAndTheInfoStateIsThePanelOnly() throws {
        // The pinned strip keeps the transport live and is not the `info`
        // state, so `transport × idle → hide` still applies under it. The
        // panel is the `info` state and holds the chrome.
        let source = try playerViewSource()
        XCTAssertTrue(source.contains("if showStats { return .info }"))
        XCTAssertTrue(source.contains("infoOpen: showStats,"))
        XCTAssertFalse(source.contains("statsMode != .mini"))
    }

    func testRevealDoesNotRestoreFocusToAMarkerThatIsNoLongerOffered() {
        XCTAssertEqual(
            PlayerView.revealFocusTarget(remembered: .marker, markerOffered: true),
            .marker
        )
        XCTAssertEqual(
            PlayerView.revealFocusTarget(remembered: .marker, markerOffered: false),
            .playPause
        )
        XCTAssertEqual(
            PlayerView.revealFocusTarget(remembered: .subtitles, markerOffered: false),
            .subtitles
        )
    }

    func testTheRevealSurfaceIsNotDrawnOverTheFailureView() throws {
        // The reveal surface is full-screen, focusable and carries the
        // remote adapter. Drawn beside the retry buttons it consumed every
        // direction, and `failed × up/down` is `ignore` — only Menu escaped.
        // Nor under the Up next card, whose buttons it would cover.
        let source = try playerViewSource()
        XCTAssertTrue(source.contains("if !controlsVisible && !controller.isPlaybackBlocked && upNext == nil {"))
    }

    func testATapThatMissesThePanelClosesIt() throws {
        // `info × tap_surface` is `close_info` on the touch table: the
        // picture's tap surface routes through the table, and while the panel
        // is open the state is `info`, so a tap beside the panel closes it
        // instead of pressing whatever is behind it.
        let source = try playerViewSource()
        XCTAssertTrue(source.contains("let input = PlayerContractInput.tapSurface"))
        XCTAssertTrue(source.contains("if showStats { return .info }"))
        XCTAssertTrue(source.contains("case .closeInfo:\n            dismissPlaybackInfo()"))
    }

    func testTheLockScreenRoutesThroughTheContract() throws {
        let source = try playerControllerSource()
        for input in [
            "routeRemote(.playPause)",
            "routeRemote(.skipBack, skipSeconds: seconds)",
            "routeRemote(.skipForward, skipSeconds: seconds)",
        ] {
            XCTAssertTrue(source.contains(input), "\(input) must go through the reducer")
        }
        XCTAssertTrue(try playerViewSource().contains("controller.remoteInput = { input, skipSeconds in"))
    }

    func testASystemSkipMovesByTheIntervalItAskedFor() throws {
        // "Rewind 30 seconds" is a skip command carrying 30. Both targets used
        // to ignore the event and move a fixed 10.
        XCTAssertEqual(RemoteSkipInterval.seconds(requested: 30), 30)
        XCTAssertEqual(RemoteSkipInterval.seconds(requested: 120), 120)
        XCTAssertEqual(RemoteSkipInterval.seconds(requested: nil), 10)
        XCTAssertEqual(RemoteSkipInterval.seconds(requested: 0), 10)
        XCTAssertEqual(RemoteSkipInterval.seconds(requested: -5), 10)
        XCTAssertEqual(RemoteSkipInterval.seconds(requested: .nan), 10)
        XCTAssertEqual(RemoteSkipInterval.seconds(requested: .infinity), 10)
        XCTAssertEqual(RemoteSkipInterval.seconds(requested: 1e18), 86_400, "an absurd distance cannot overflow the film clock")

        let source = try playerControllerSource()
        for command in ["commands.skipBackwardCommand.addTarget", "commands.skipForwardCommand.addTarget"] {
            let target = try XCTUnwrap(source.range(of: command), "remote command vanished: \(command)")
            let targetEnd = try XCTUnwrap(
                source.range(of: "remoteTargets.append", range: target.upperBound..<source.endIndex)
            )
            let slice = String(source[target.upperBound..<targetEnd.lowerBound])
            XCTAssertTrue(
                slice.contains("(event as? MPSkipIntervalCommandEvent)?.interval"),
                "\(command) no longer reads the interval the command carries"
            )
            XCTAssertFalse(slice.contains("seconds: 10") || slice.contains("seconds: -10"),
                           "\(command) moves a fixed distance again")
        }
        // The lock screen's route keeps the table's verdict and takes the distance.
        let view = try playerViewSource()
        XCTAssertTrue(view.contains("let seconds = skipSeconds ?? RemoteSkipInterval.buttonSeconds"))
    }

    func testTheServerStatusRowReadsServerStateRatherThanStalls() throws {
        let source = try sharedClientSource("PlayerPlaybackInfo.swift")
        XCTAssertTrue(source.contains("var reading = PlaybackServerJobState.reading(producerState: status.producerState,"))
        XCTAssertFalse(
            source.contains("healthLabel"),
            "the stall count is the Stalls row; the server status is server state"
        )
        XCTAssertEqual(PlaybackServerJobState.reading(producerState: "failed", suspended: nil, holdReason: nil)?.value, "Failed")
    }

    /// The body of `PlayerView.makePlayerChrome()`: where the chrome's inputs are wired.
    private func makePlayerChromeBody(_ source: String) throws -> String {
        let start = try XCTUnwrap(source.range(of: "private func makePlayerChrome() -> PlayerChrome {"))
        let end = try XCTUnwrap(source.range(of: "\n    }\n", range: start.upperBound..<source.endIndex))
        return String(source[start.upperBound..<end.lowerBound])
    }

    private func playerViewSource() throws -> String {
        try sharedClientSource("PlayerView.swift")
    }

    private func playerControllerSource() throws -> String {
        try sharedClientSource("PlayerController.swift")
    }


    private func sharedClientSource(_ name: String) throws -> String {
        let sourcesDirectory = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .appendingPathComponent("../Sources", isDirectory: true)
            .standardizedFileURL
        return try String(
            contentsOf: sourcesDirectory.appendingPathComponent(name),
            encoding: .utf8
        )
    }

    func testPlayerOptionsFollowTheSharedContractOrderAndSettingsFold() throws {
        let testsDirectory = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        let playerSource = try String(
            contentsOf: testsDirectory
                .appendingPathComponent("../Sources/PlayerView.swift")
                .standardizedFileURL,
            encoding: .utf8
        )
        let groupStart = try XCTUnwrap(playerSource.range(of: "private var playbackOptionGroup"))
        let groupEnd = try XCTUnwrap(
            playerSource.range(of: "private var compactControlRow", range: groupStart.upperBound..<playerSource.endIndex)
        )
        let group = String(playerSource[groupStart.lowerBound..<groupEnd.lowerBound])
        let controls = [
            "audioMenu", "subtitleMenu", "qualityMenu", "settingsMenu",
            "statsButton", "pictureInPictureButton",
        ]
        var previous = group.startIndex
        for control in controls {
            let range = try XCTUnwrap(group.range(of: control, range: previous..<group.endIndex))
            previous = range.upperBound
        }
        XCTAssertFalse(playerSource.contains("private var autoplayButton"))
        let settingsStart = try XCTUnwrap(playerSource.range(of: "private var settingsMenu"))
        let settingsEnd = try XCTUnwrap(
            playerSource.range(of: "private var autoplaySettingsButton", range: settingsStart.upperBound..<playerSource.endIndex)
        )
        let settings = String(playerSource[settingsStart.lowerBound..<settingsEnd.upperBound])
        // The touch settings button is the gear menu; its panel folds autoplay
        // and the reusable copy (PlayerOptionMenuControl, `.settings`).
        XCTAssertTrue(settings.contains("optionMenu(.settings)"))
        XCTAssertTrue(settings.contains("autoplaySettingsButton"))
        let menuStart = try XCTUnwrap(playerSource.range(of: "private struct PlayerOptionMenuControl"))
        let menuEnd = try XCTUnwrap(playerSource.range(of: "\n}\n#endif", range: menuStart.upperBound..<playerSource.endIndex))
        let menu = String(playerSource[menuStart.lowerBound..<menuEnd.lowerBound])
        XCTAssertTrue(menu.contains("case .settings:\n            Image(systemName: \"gearshape.fill\")"))
        XCTAssertTrue(menu.contains("optionMenuPanel(\"Playback settings\") {\n                PlayerAutoplaySettingButton"))
    }

    private func playerInputContractFixture() throws -> PlayerInputContractFixture {
        let fixtureURL = try XCTUnwrap(
            Bundle(for: AppleClientTests.self).url(
                forResource: "player-input-contract",
                withExtension: "json"
            )
        )
        return try JSONDecoder().decode(
            PlayerInputContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
    }

    func testLiveSeekTargetClearsOnlyAfterTheAttachedReopenPresentsAFrame() {
        var state = PlayerSeekState()
        let request = state.absolute(90_000, durationMs: 600_000)

        XCTAssertFalse(state.markExecuted(generation: request.generation, targetMs: 60_000))
        XCTAssertEqual(state.pendingMs, 90_000)
        XCTAssertFalse(
            state.presentedVideo(positionMs: 90_000, generation: request.generation),
            "a target-looking predecessor frame is not proof before execution"
        )
        XCTAssertTrue(state.markExecuted(generation: request.generation, targetMs: 90_000))
        XCTAssertEqual(state.pendingMs, 90_000, "open completion is not presentation")
        XCTAssertTrue(
            state.allowsStallRecovery,
            "a video output that never yields must not suppress the bounded recovery owner"
        )
        XCTAssertTrue(state.presentedVideo(positionMs: 90_000, generation: request.generation))
        XCTAssertNil(state.pendingMs)
    }

    func testAnUnexecutedCoalescingSeekDoesNotRaceStallRecovery() {
        var state = PlayerSeekState()
        _ = state.absolute(90_000, durationMs: 600_000)

        XCTAssertFalse(state.allowsStallRecovery)
    }

    @MainActor
    func testQualityAudioAndSubtitleCommandsCreateANewPresentationDestinationSynchronously() {
        let controller = PlayerController()

        controller.selectQuality(720)
        let quality = controller.pendingPlaybackIntentForTesting
        let qualityRecipe = controller.recipeRevision.desired
        XCTAssertEqual(quality.targetMs, 0)

        controller.selectOriginalQuality()
        XCTAssertGreaterThan(controller.recipeRevision.desired, qualityRecipe)
        let original = controller.pendingPlaybackIntentForTesting
        XCTAssertEqual(original.targetMs, 0)
        XCTAssertGreaterThan(original.generation, quality.generation)

        controller.selectAudio(2)
        let audio = controller.pendingPlaybackIntentForTesting
        XCTAssertEqual(audio.targetMs, 0)
        XCTAssertGreaterThan(audio.generation, original.generation)

        controller.selectSubtitle(7)
        let subtitle = controller.pendingPlaybackIntentForTesting
        XCTAssertEqual(subtitle.targetMs, 0)
        XCTAssertGreaterThan(subtitle.generation, audio.generation)
    }

    @MainActor
    func testNewerSeekAndPauseRetainTheRequestedRecipeUntilItActuallyAttaches() throws {
        var recipe = PlayerRecipeRevision()
        recipe.didAttach(recipe.desired)
        XCTAssertFalse(recipe.needsReopen)
        recipe.change()
        let quality = recipe.desired
        XCTAssertTrue(recipe.needsReopen)
        recipe.change()
        recipe.didAttach(quality)
        XCTAssertTrue(recipe.needsReopen, "an older same-position open cannot acknowledge the newer recipe")
        recipe.didAttach(recipe.desired)
        XCTAssertFalse(recipe.needsReopen)
        recipe.clear()
        XCTAssertTrue(recipe.needsReopen)

        let controller = PlayerController()
        controller.selectQuality(720)
        let generation = controller.recipeRevision.desired
        controller.seek(toMs: 90_000)
        controller.togglePlayPause()
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertEqual(controller.recipeRevision.desired, generation)
        XCTAssertTrue(controller.recipeRevision.needsReopen)
        XCTAssertEqual(controller.pendingPlaybackIntentForTesting.targetMs, 90_000)
        let source = try playerControllerSource()
        XCTAssertTrue(source.contains("if recipeRevision.needsReopen {\n                await reopen(at: target)"))
        XCTAssertTrue(source.contains("recipeRevision.didAttach(requestedRecipeRevision)"))
        XCTAssertFalse(source.contains("let resumesPlayback = wantsPlayback"),
                       "transport restoration after an await must read the live desired state")
    }

    func testPresentationRecoveryAndSubtitleReadinessKeepTheirExactOwners() throws {
        let source = try playerControllerSource()
        let monitor = try XCTUnwrap(source.range(of: "private func beginSeekPresentationMonitor"))
        let monitorEnd = try XCTUnwrap(source.range(of: "private func sampleSeekPresentationClocks", range: monitor.upperBound..<source.endIndex))
        let monitorSource = String(source[monitor.lowerBound..<monitorEnd.lowerBound])
        XCTAssertTrue(monitorSource.contains("consultControl: false"),
                      "the exhausted target deadline cannot transfer ownership to a deferral cancelled by the wrong clock")
        XCTAssertTrue(monitorSource.contains("!(self.seekPresentationBackgrounded && hasVideo)"))
        let readiness = try XCTUnwrap(source.range(of: "private func retryNativeSubtitleAfterReadiness"))
        let readinessEnd = try XCTUnwrap(source.range(of: "func playbackControlObservation", range: readiness.upperBound..<source.endIndex))
        let readinessSource = String(source[readiness.lowerBound..<readinessEnd.lowerBound])
        XCTAssertEqual(readinessSource.components(separatedBy: "expectedActionEpoch: actionEpoch").count - 1, 2)
        XCTAssertTrue(readinessSource.contains("self.selectedSubtitle == index"))
        XCTAssertTrue(source.contains("if applied, Self.subtitleMutationIsCurrent("),
                      "failed native disabling cannot settle a bitmap subtitle command")
    }

    func testInPlaceSubtitleSettlementRequiresItsExactExecutedGeneration() {
        var state = PlayerSeekState()
        let predecessor = state.selection(at: 20_000, durationMs: 600_000, inPlace: true)
        XCTAssertTrue(state.markExecuted(
            generation: predecessor.generation,
            targetMs: predecessor.target
        ))
        let successor = state.selection(at: 30_000, durationMs: 600_000, inPlace: true)

        XCTAssertFalse(state.presentedInPlace(
            generation: predecessor.generation,
            targetMs: predecessor.target
        ))
        XCTAssertTrue(state.markExecuted(
            generation: successor.generation,
            targetMs: successor.target
        ))
        XCTAssertTrue(state.presentedInPlace(
            generation: successor.generation,
            targetMs: successor.target
        ))
        XCTAssertNil(state.pendingMs)
    }

    func testInPlaceSubtitleMutationCannotSettleAnUnpresentedSeek() {
        for alreadyExecuted in [false, true] {
            var state = PlayerSeekState()
            let seek = state.absolute(90_000, durationMs: 600_000)
            if alreadyExecuted {
                XCTAssertTrue(state.markExecuted(generation: seek.generation, targetMs: seek.target))
            }
            let subtitle = state.selection(at: 12_000, durationMs: 600_000, inPlace: true)
            XCTAssertEqual(subtitle.target, 90_000)
            XCTAssertTrue(state.requiresMediaPresentation)
            XCTAssertTrue(state.markExecuted(generation: subtitle.generation, targetMs: subtitle.target))
            XCTAssertFalse(state.presentedInPlace(generation: subtitle.generation, targetMs: subtitle.target))
            XCTAssertEqual(state.pendingMs, 90_000)
            XCTAssertFalse(state.presentedVideo(positionMs: 12_000, generation: subtitle.generation))
            XCTAssertTrue(state.presentedVideo(positionMs: 90_000, generation: subtitle.generation))
        }
    }

    func testDelayedSubtitleACompletionCannotOverwriteNewerSelectionB() {
        let selectionA = 41
        let selectionB = 42

        XCTAssertFalse(PlayerController.subtitleMutationIsCurrent(
            expectedActionEpoch: selectionA,
            currentActionEpoch: selectionB
        ))
        XCTAssertTrue(PlayerController.subtitleMutationIsCurrent(
            expectedActionEpoch: selectionB,
            currentActionEpoch: selectionB
        ))
    }

    func testAudioOnlySeekRequiresAnAdvancingPostExecutionClock() {
        var state = PlayerSeekState()
        let request = state.absolute(30_000, durationMs: 600_000)
        XCTAssertTrue(state.markExecuted(generation: request.generation, targetMs: request.target, at: 100))
        state.observePlaybackClock(at: 100, rate: 1, isPlaying: true, generation: request.generation)
        XCTAssertFalse(state.presentedAudio(positionMs: 30_000, generation: request.generation))
        XCTAssertFalse(state.presentedAudio(positionMs: 30_000, generation: request.generation))
        XCTAssertFalse(state.presentedAudio(positionMs: 29_999, generation: request.generation))
        state.observePlaybackClock(at: 101, rate: 1, isPlaying: true, generation: request.generation)
        XCTAssertFalse(state.presentedAudio(positionMs: 120_000, generation: request.generation),
                       "an unrelated advancing clock is not destination presentation")
        XCTAssertTrue(
            state.presentedAudio(positionMs: 31_000, generation: request.generation),
            "a delayed healthy sample may advance beyond the landing tolerance"
        )
        XCTAssertNil(state.pendingMs)
    }

    func testDelayedAudioSamplesLandWithinTheElapsedActiveClockAndThenAdvance() {
        var state = PlayerSeekState()
        let request = state.absolute(30_000, durationMs: 600_000)
        XCTAssertTrue(state.markExecuted(generation: request.generation, targetMs: request.target, at: 100))
        state.observePlaybackClock(at: 100, rate: 1, isPlaying: true, generation: request.generation)

        // Actual one-second observer cadence: the first reported sample is
        // already a second beyond the seek target, not within 250 ms of it.
        state.observePlaybackClock(at: 101, rate: 1, isPlaying: true, generation: request.generation)
        XCTAssertFalse(state.presentedAudio(positionMs: 31_000, generation: request.generation))
        XCTAssertFalse(state.presentedAudio(positionMs: 30_900, generation: request.generation))
        state.observePlaybackClock(at: 102, rate: 1, isPlaying: true, generation: request.generation)
        XCTAssertTrue(state.presentedAudio(positionMs: 32_000, generation: request.generation))
    }

    func testPresentationLandingAllowanceHonorsRatePauseDeadlineAndGeneration() {
        var paused = PlayerSeekState()
        let pauseSeek = paused.absolute(30_000, durationMs: 600_000)
        XCTAssertTrue(paused.markExecuted(generation: pauseSeek.generation, targetMs: pauseSeek.target, at: 100))
        paused.observePlaybackClock(at: 100, rate: 1, isPlaying: false, generation: pauseSeek.generation)
        paused.observePlaybackClock(at: 105, rate: 1, isPlaying: false, generation: pauseSeek.generation)
        XCTAssertFalse(paused.presentedAudio(positionMs: 31_000, generation: pauseSeek.generation),
                       "five paused seconds cannot justify a one-second-forward landing")

        var fast = PlayerSeekState()
        let fastSeek = fast.absolute(30_000, durationMs: 600_000)
        XCTAssertTrue(fast.markExecuted(generation: fastSeek.generation, targetMs: fastSeek.target, at: 100))
        fast.observePlaybackClock(at: 100, rate: 2, isPlaying: true, generation: fastSeek.generation)
        fast.observePlaybackClock(at: 101, rate: 2, isPlaying: true, generation: fastSeek.generation)
        XCTAssertFalse(fast.presentedAudio(positionMs: 32_500, generation: fastSeek.generation))
        XCTAssertFalse(fast.presentedAudio(positionMs: 32_000, generation: fastSeek.generation))
        fast.observePlaybackClock(at: 102, rate: 2, isPlaying: true, generation: fastSeek.generation)
        XCTAssertTrue(fast.presentedAudio(positionMs: 34_000, generation: fastSeek.generation))

        let next = fast.absolute(60_000, durationMs: 600_000)
        XCTAssertTrue(fast.markExecuted(generation: next.generation, targetMs: next.target, at: 110))
        fast.observePlaybackClock(at: 110, rate: 1, isPlaying: true, generation: next.generation)
        fast.observePlaybackClock(at: 120, rate: 1, isPlaying: true, generation: next.generation)
        XCTAssertFalse(fast.presentedVideo(positionMs: 69_000, generation: next.generation),
                       "a late callback cannot grow the allowance past the eight-second deadline")
        XCTAssertFalse(fast.presentedVideo(positionMs: 60_000, generation: fastSeek.generation),
                       "the predecessor generation never gains authority from a matching clock")
        XCTAssertTrue(fast.presentedVideo(positionMs: 68_000, generation: next.generation))
    }

    func testDelayedVideoSampleAcceptsCurrentOutputButRejectsThePredecessorTimeline() {
        var state = PlayerSeekState()
        let request = state.absolute(90_000, durationMs: 600_000)
        XCTAssertTrue(state.markExecuted(generation: request.generation, targetMs: request.target, at: 100))
        state.observePlaybackClock(at: 100, rate: 1, isPlaying: true, generation: request.generation)
        state.observePlaybackClock(at: 101, rate: 1, isPlaying: true, generation: request.generation)
        XCTAssertFalse(state.presentedVideo(positionMs: 12_000, generation: request.generation))
        XCTAssertFalse(state.presentedVideo(positionMs: 93_000, generation: request.generation))
        XCTAssertTrue(state.presentedVideo(positionMs: 91_000, generation: request.generation))
    }

    func testPresentationAllowanceSurvivesALongPauseWithoutSpendingItsActiveWindow() {
        var state = PlayerSeekState()
        let request = state.absolute(30_000, durationMs: 600_000)
        XCTAssertTrue(state.markExecuted(generation: request.generation, targetMs: request.target, at: 100))
        state.observePlaybackClock(at: 100, rate: 1, isPlaying: false, generation: request.generation)
        state.observePlaybackClock(at: 200, rate: 1, isPlaying: true, generation: request.generation)
        state.observePlaybackClock(at: 201, rate: 1, isPlaying: true, generation: request.generation)
        XCTAssertFalse(state.presentedAudio(positionMs: 31_000, generation: request.generation))
        state.observePlaybackClock(at: 202, rate: 1, isPlaying: true, generation: request.generation)
        XCTAssertTrue(state.presentedAudio(positionMs: 32_000, generation: request.generation),
                      "resumed 1 Hz samples still settle after a long paused interval")
    }

    func testPresentationDeadlineCountsOnlyActiveDemandAndRejectsStaleGenerations() {
        var state = PlayerSeekState()
        let request = state.absolute(90_000, durationMs: 600_000)
        XCTAssertTrue(state.markExecuted(generation: request.generation, targetMs: request.target, at: 100))
        XCTAssertFalse(state.observePresentationDemand(at: 100, eligible: true, generation: request.generation))
        XCTAssertFalse(state.observePresentationDemand(at: 103, eligible: false, generation: request.generation))
        XCTAssertFalse(state.observePresentationDemand(at: 203, eligible: false, generation: request.generation),
                       "pause or background cannot spend the remaining budget")
        XCTAssertFalse(state.observePresentationDemand(at: 204, eligible: true, generation: request.generation))
        XCTAssertFalse(state.observePresentationDemand(at: 208.9, eligible: true, generation: request.generation))
        XCTAssertTrue(state.observePresentationDemand(at: 209, eligible: true, generation: request.generation))
        let next = state.absolute(120_000, durationMs: 600_000)
        XCTAssertTrue(state.markExecuted(generation: next.generation, targetMs: next.target, at: 210))
        XCTAssertFalse(state.observePresentationDemand(at: 250, eligible: true, generation: request.generation))
        XCTAssertFalse(state.observePresentationDemand(at: 210, eligible: true, generation: next.generation))
        XCTAssertFalse(state.observePresentationDemand(at: 217.9, eligible: true, generation: next.generation))
        XCTAssertTrue(state.observePresentationDemand(at: 218, eligible: true, generation: next.generation))
    }

    func testClearInvalidatesOutstandingSeekGenerations() {
        var state = PlayerSeekState()
        let request = state.absolute(90_000, durationMs: 600_000)

        state.clear()

        XCTAssertNil(state.pendingMs)
        XCTAssertFalse(
            state.markExecuted(generation: request.generation, targetMs: request.target),
            "a seek scheduled before stop() must not fire into the next playback"
        )
    }

    /// A preview is offered and never automatic.
    ///
    /// The eligibility rule was kind-agnostic, and a chapter-derived preview is
    /// `authored` — so the preference spelled "Auto-skip intro & credits"
    /// silently began skipping next week's footage. The button still appears;
    /// what is withheld is the seek nobody asked for.
    func testAPreviewIsNeverAutomaticWhateverItsProvenance() {
        let preview = Marker(
            kind: "preview",
            label: "Skip Preview",
            startMs: 1_200_000,
            endMs: 1_410_000,
            chapter: true,
            provenance: "authored"
        )
        XCTAssertFalse(preview.isAutoSkipEligible)

        var manual = preview
        manual.provenance = "manual"
        XCTAssertFalse(manual.isAutoSkipEligible)

        // Not a provenance rule: an older server sends no provenance at all.
        var bare = preview
        bare.provenance = nil
        XCTAssertFalse(bare.isAutoSkipEligible)

        // The kinds the preference actually names stay automatic.
        let credits = Marker(
            kind: "credits",
            label: "Skip Credits",
            startMs: 1_200_000,
            endMs: 1_410_000,
            chapter: true,
            provenance: "authored"
        )
        XCTAssertTrue(credits.isAutoSkipEligible)
    }

    func testSeekRoutePrefersTheNativeClockInsideTheAdvertisedWindow() {
        // Growing HLS session that began at film-time 60 s; the served
        // window currently spans item-local 0 s .. 90 s (film 60 s .. 150 s).
        // A backward or short forward scrub inside it must not pay a server
        // session teardown — it seeks the item's own clock, mapped by base.
        let route = PlayerController.seekRoute(
            targetMs: 100_000,
            baseMs: 60_000,
            usesDirectTimeline: false,
            isVOD: false,
            isChangingStream: false,
            seekableRangesMs: [0...90_000]
        )
        XCTAssertEqual(route, .native(itemMs: 40_000))
    }

    func testSeekRouteReopensOutsideTheAdvertisedWindow() {
        // Before the session's origin: that media was never in this playlist.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 30_000,
                baseMs: 60_000,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...90_000]
            ),
            .reopen
        )
        // Far past the frontier: not transcoded yet — only a reopen reaches it.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 600_000,
                baseMs: 60_000,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...90_000]
            ),
            .reopen
        )
        // No window yet (item still attaching, playlist unloaded): reopen.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 100_000,
                baseMs: 60_000,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: []
            ),
            .reopen
        )
    }

    func testSeekRouteHoldsBackFromTheLiveEdgeAndSnapsNearMisses() {
        // Inside the window but within the holdback of its end: land at the
        // holdback, where media already exists, instead of on the very edge.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 149_800,
                baseMs: 60_000,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...90_000],
                liveEdgeHoldbackMs: 1_500,
                liveEdgeSnapWindowMs: 2_500
            ),
            .native(itemMs: 88_500)
        )
        // Just past the edge (within the snap window): same landing — a
        // couple of seconds is not worth a whole server session.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 152_000,
                baseMs: 60_000,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...90_000],
                liveEdgeHoldbackMs: 1_500,
                liveEdgeSnapWindowMs: 2_500
            ),
            .native(itemMs: 88_500)
        )
        // Beyond the snap window: the reopen path owns it.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 153_000,
                baseMs: 60_000,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...90_000],
                liveEdgeHoldbackMs: 1_500,
                liveEdgeSnapWindowMs: 2_500
            ),
            .reopen
        )
        // A window narrower than the holdback offers no safe landing at all.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 60_500,
                baseMs: 60_000,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...1_000],
                liveEdgeHoldbackMs: 1_500,
                liveEdgeSnapWindowMs: 2_500
            ),
            .reopen
        )
    }

    func testSeekRouteSeeksInsideALaterRangeInsteadOfSnappingToAnEarlierEdge() {
        // Discontiguous windows: the target sits squarely inside the second
        // range and must seek there natively — not snap to the first range's
        // holdback merely because that edge's snap window also covers it.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 12_000,
                baseMs: 0,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...10_000, 11_000...90_000],
                liveEdgeHoldbackMs: 1_500,
                liveEdgeSnapWindowMs: 2_500
            ),
            .native(itemMs: 12_000)
        )
        // A target inside the interior gap between ranges reopens: that
        // media genuinely is not in the playlist, and only the live edge —
        // the greatest upper bound — earns the snap.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 10_300,
                baseMs: 0,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...10_000, 11_000...90_000],
                liveEdgeHoldbackMs: 1_500,
                liveEdgeSnapWindowMs: 2_500
            ),
            .reopen
        )
        // Just past the true live edge still snaps onto its holdback.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 91_000,
                baseMs: 0,
                usesDirectTimeline: false,
                isVOD: false,
                isChangingStream: false,
                seekableRangesMs: [0...10_000, 11_000...90_000],
                liveEdgeHoldbackMs: 1_500,
                liveEdgeSnapWindowMs: 2_500
            ),
            .native(itemMs: 88_500)
        )
    }

    func testSeekRouteKeepsVODAndDirectOnTheAbsoluteClockAndDefersToAChange() {
        // VOD and direct timelines are fully seekable and their local clock
        // is film time — the target passes through unmapped, whatever the
        // advertised ranges say.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 300_000,
                baseMs: 0,
                usesDirectTimeline: true,
                isVOD: true,
                isChangingStream: false,
                seekableRangesMs: []
            ),
            .native(itemMs: 300_000)
        )
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 300_000,
                baseMs: 0,
                usesDirectTimeline: false,
                isVOD: true,
                isChangingStream: false,
                seekableRangesMs: []
            ),
            .native(itemMs: 300_000)
        )
        // A change in flight owns the player; the reopen queue serializes
        // the seek behind it — even on a VOD timeline.
        XCTAssertEqual(
            PlayerController.seekRoute(
                targetMs: 300_000,
                baseMs: 0,
                usesDirectTimeline: true,
                isVOD: true,
                isChangingStream: true,
                seekableRangesMs: [0...600_000]
            ),
            .reopen
        )
    }

    func testStallDetectorIgnoresPausesAndRecoversOnlyAfterSustainedNoProgress() {
        var detector = PlaybackStallDetector()

        XCTAssertEqual(detector.sample(positionMs: 10_000, shouldMonitor: false, established: true, waitingRegime: false), .none)
        XCTAssertEqual(detector.sample(positionMs: 10_000, shouldMonitor: true, established: true, waitingRegime: false), .none)
        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: true, established: true, waitingRegime: false), .none)

        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: true, established: true, waitingRegime: false), .none)
        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: true, established: true, waitingRegime: false), .none)
        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: true, established: true, waitingRegime: false), .nudge)
        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: true, established: true, waitingRegime: false), .none)
        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: true, established: true, waitingRegime: false), .none)
        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: true, established: true, waitingRegime: false), .reopen)

        // A deliberate pause resets the wall-clock evidence rather than
        // letting it carry into the next press of Play.
        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: false, established: true, waitingRegime: false), .none)
        XCTAssertEqual(detector.sample(positionMs: 12_000, shouldMonitor: true, established: true, waitingRegime: false), .none)
    }

    func testDisplayCriteriaRequiresMatchingCurrentItemAndCurrentOpen() {
        XCTAssertEqual(
            DisplayCriteriaDecision.decide(
                matchingEnabled: true, itemIsCurrent: true, openIsCurrent: true,
                itemIsReady: true
            ),
            .apply
        )
        XCTAssertEqual(
            DisplayCriteriaDecision.decide(
                matchingEnabled: false, itemIsCurrent: true, openIsCurrent: true,
                itemIsReady: true
            ),
            .skip
        )
        XCTAssertEqual(
            DisplayCriteriaDecision.decide(
                matchingEnabled: true, itemIsCurrent: false, openIsCurrent: true,
                itemIsReady: true
            ),
            .skip
        )
        XCTAssertEqual(
            DisplayCriteriaDecision.decide(
                matchingEnabled: true, itemIsCurrent: true, openIsCurrent: false,
                itemIsReady: true
            ),
            .skip
        )
        XCTAssertEqual(
            DisplayCriteriaDecision.decide(
                matchingEnabled: true, itemIsCurrent: true, openIsCurrent: true,
                itemIsReady: false
            ),
            .skip,
            "a nil-before-loaded asset is retried from the item-ready observer"
        )
    }

    func testAudioInterruptionPolicyKeepsSystemSuspensionSeparateFromIntent() {
        XCTAssertEqual(
            PlaybackAudioSessionObserver.interruptionResponse(
                type: .began, options: [], wantsPlayback: true
            ),
            .suspend
        )
        XCTAssertEqual(
            PlaybackAudioSessionObserver.interruptionResponse(
                type: .ended, options: .shouldResume, wantsPlayback: true
            ),
            .resume
        )
        XCTAssertEqual(
            PlaybackAudioSessionObserver.interruptionResponse(
                type: .ended, options: .shouldResume, wantsPlayback: false
            ),
            .stay
        )
        XCTAssertEqual(
            PlaybackAudioSessionObserver.interruptionResponse(
                type: .ended, options: [], wantsPlayback: true
            ),
            .stay
        )
        XCTAssertEqual(
            PlaybackAudioSessionObserver.interruptionResponse(
                type: .began, options: [], wantsPlayback: false
            ),
            .ignore,
            "a viewer who already paused was not paused by the system (iPad Pro, 2026-10-04)"
        )
    }

    /// iPad Pro, 2026-10-04: paused for ten minutes, a `.began` and never an
    /// `.ended`; Play resumed the picture and "Paused — audio interrupted" stayed
    /// up for an hour. The viewer's press must end a hold iOS never ends.
    @MainActor
    func testViewerPlayEndsASystemHoldThatIOSNeverEnded() {
        let controller = PlayerController()
        controller.handleAudioSessionEvent(.interruption(.suspend))
        XCTAssertTrue(controller.systemPaused)
        controller.togglePlayPause()
        XCTAssertFalse(controller.systemPaused, "the viewer's Play is the end of the hold")
        XCTAssertTrue(controller.wantsPlayback, "one press under a hold is a resume, not a pause of stale intent")
    }

    @MainActor
    func testViewerPauseEndsASystemHoldAndALateEndChangesNothing() {
        let controller = PlayerController()
        controller.handleAudioSessionEvent(.interruption(.suspend))
        controller.setPlaybackRequested(false)
        XCTAssertFalse(controller.systemPaused)
        XCTAssertFalse(controller.wantsPlayback)
        controller.handleAudioSessionEvent(.interruption(.ignore))
        controller.handleAudioSessionEvent(.interruption(.stay))
        XCTAssertFalse(controller.systemPaused)
        XCTAssertFalse(controller.wantsPlayback)
    }

    @MainActor
    func testFiniteInterruptionWithoutResumeNeedsExactlyOnePlay() {
        let controller = PlayerController()
        XCTAssertTrue(controller.wantsPlayback)
        controller.handleAudioSessionEvent(.interruption(.suspend))
        XCTAssertTrue(controller.systemPaused)
        XCTAssertTrue(controller.wantsPlayback, "the interruption beginning does not revoke intent")

        controller.handleAudioSessionEvent(.interruption(.stay))
        XCTAssertFalse(controller.systemPaused)
        XCTAssertFalse(controller.wantsPlayback, "the UI must now offer Play for the paused transport")

        controller.togglePlayPause()
        XCTAssertTrue(controller.wantsPlayback, "one Play creates the resume request")
    }

    func testOnlyLosingTheOldAudioRouteRevokesPlaybackIntent() {
        XCTAssertTrue(PlaybackAudioSessionObserver.routeChangeRevokesIntent(
            reason: .oldDeviceUnavailable
        ))
        XCTAssertFalse(PlaybackAudioSessionObserver.routeChangeRevokesIntent(
            reason: .newDeviceAvailable
        ))
        XCTAssertFalse(PlaybackAudioSessionObserver.routeChangeRevokesIntent(
            reason: .categoryChange
        ))
    }

    func testSystemSuspensionCannotAccumulateStallRecoveryEvidence() {
        var detector = PlaybackStallDetector()
        for _ in 0..<3 {
            XCTAssertEqual(
                detector.sample(
                    positionMs: 10_000,
                    shouldMonitor: false,
                    established: true,
                    waitingRegime: false
                ),
                .none
            )
        }
        XCTAssertEqual(
            detector.sample(
                positionMs: 10_000,
                shouldMonitor: true,
                established: true,
                waitingRegime: false
            ),
            .none,
            "resuming starts a fresh evidence window rather than nudging immediately"
        )
    }

    func testPresentationProgressAgeKeepsUnavailableDistinctFromZero() {
        var detector = PlaybackStallDetector()
        XCTAssertNil(detector.progressAgeMs(at: 100))
        XCTAssertEqual(
            detector.sample(
                positionMs: 10_000,
                shouldMonitor: true,
                established: true,
                waitingRegime: false,
                observedAt: 100
            ),
            .none
        )
        XCTAssertNil(detector.progressAgeMs(at: 100))
        XCTAssertNil(detector.progressAgeMs(at: 102))
        XCTAssertEqual(
            detector.sample(
                positionMs: 12_000,
                shouldMonitor: true,
                established: true,
                waitingRegime: false,
                observedAt: 103
            ),
            .none
        )
        XCTAssertEqual(detector.progressAgeMs(at: 103), 0)
        _ = detector.sample(
            positionMs: 12_000,
            shouldMonitor: false,
            established: true,
            waitingRegime: false,
            observedAt: 104
        )
        XCTAssertNil(detector.progressAgeMs(at: 104))
    }

    @MainActor
    func testBufferingWaitHasABoundedRecoveryTimer() {
        var monitor = PlaybackRecoveryMonitor()
        let beganAt: TimeInterval = 1_000

        for check in 0...6 {
            let event = monitor.sample(
                positionMs: 30_000,
                timeControlStatus: .waitingToPlayAtSpecifiedRate,
                shouldMonitor: true,
                establishedPlayback: true,
                observedAt: beganAt + Double(check * 2)
            )
            if check == 3 {
                XCTAssertEqual(
                    event,
                    PlaybackStallEvent(
                        kind: .buffering,
                        action: .nudge,
                        positionMs: 30_000,
                        durationMs: 6_000
                    )
                )
            } else if check == 6 {
                XCTAssertEqual(
                    event,
                    PlaybackStallEvent(
                        kind: .buffering,
                        action: .reopen,
                        positionMs: 30_000,
                        durationMs: 12_000
                    )
                )
            } else {
                XCTAssertNil(event)
            }
        }

        XCTAssertEqual(monitor.progressDetector.lastPositionMs, 30_000)
    }

    @MainActor
    func testUnestablishedBufferingGetsALongerLeashThenABoundedReopen() {
        var monitor = PlaybackRecoveryMonitor()
        let beganAt: TimeInterval = 2_000

        // An unestablished item may be waiting on the server's publish gate,
        // so no nudge and no reopen through fourteen stagnant samples — the
        // established thresholds must not apply…
        for check in 0...14 {
            XCTAssertNil(monitor.sample(
                positionMs: 0,
                timeControlStatus: .waitingToPlayAtSpecifiedRate,
                shouldMonitor: true,
                establishedPlayback: false,
                observedAt: beganAt + Double(check * 2)
            ), "unexpected event at check \(check)")
        }
        // …but the clock was counting the whole time, not disarmed…
        XCTAssertEqual(monitor.progressDetector.lastPositionMs, 0)

        // …and the fifteenth stagnant sample reopens. Before this leash
        // existed the unestablished state had no detector at all, so a
        // recovery reopen that landed into continued starvation froze
        // forever with no error — the field failure this pins.
        let fired = monitor.sample(
            positionMs: 0,
            timeControlStatus: .waitingToPlayAtSpecifiedRate,
            shouldMonitor: true,
            establishedPlayback: false,
            observedAt: beganAt + 30
        )
        XCTAssertEqual(fired?.action, .reopen)
        XCTAssertEqual(fired?.kind, .buffering)

        // Establishment restores the short mid-playback ladder.
        for check in 0...6 {
            let event = monitor.sample(
                positionMs: 30_000,
                timeControlStatus: .waitingToPlayAtSpecifiedRate,
                shouldMonitor: true,
                establishedPlayback: true,
                observedAt: beganAt + Double(40 + check * 2)
            )
            if check == 6 {
                XCTAssertEqual(event?.kind, .buffering)
                XCTAssertEqual(event?.action, .reopen)
            }
        }
    }

    @MainActor
    func testEveryOpenedItemMustEstablishItsOwnBufferingRecoveryWindow() {
        var attachment = PlayerAttachmentRecoveryState()
        attachment.opened(at: 10_000)
        attachment.observe(positionMs: 14_999, playing: true)
        XCTAssertFalse(attachment.establishedPlayback)
        attachment.observe(positionMs: 15_000, playing: true)
        XCTAssertTrue(attachment.establishedPlayback)

        attachment.opened(at: 90_000)
        XCTAssertFalse(
            attachment.establishedPlayback,
            "a quality/audio/recovery open must not inherit the predecessor's gate"
        )

        var monitor = PlaybackRecoveryMonitor()
        for check in 0...7 {
            XCTAssertNil(monitor.sample(
                positionMs: 90_000,
                timeControlStatus: .waitingToPlayAtSpecifiedRate,
                shouldMonitor: true,
                establishedPlayback: attachment.establishedPlayback,
                observedAt: 3_000 + Double(check * 2)
            ))
        }
        // Counting, not disarmed: the unestablished leash is longer, not off.
        XCTAssertEqual(monitor.progressDetector.lastPositionMs, 90_000)

        attachment.observe(positionMs: 95_000, playing: true)
        XCTAssertTrue(attachment.establishedPlayback)
    }

    @MainActor
    func testSubthresholdStallIsHeldForTheNextProgressReport() {
        var monitor = PlaybackRecoveryMonitor()
        let beganAt: TimeInterval = 4_000

        for check in 0...4 {
            XCTAssertNotEqual(monitor.sample(
                positionMs: 30_000,
                timeControlStatus: .waitingToPlayAtSpecifiedRate,
                shouldMonitor: true,
                establishedPlayback: true,
                observedAt: beganAt + Double(check * 2)
            )?.action, .reopen)
        }
        XCTAssertNil(monitor.sample(
            positionMs: 31_000,
            timeControlStatus: .playing,
            shouldMonitor: true,
            establishedPlayback: true,
            observedAt: beganAt + 10
        ))

        var observations = PlaybackStallObservationState()
        observations.noteRecoveredStagnation(monitor.takeRecoveredStagnantDurationMs())
        XCTAssertEqual(
            observations.take(numberOfStalls: 1),
            PlaybackStallObservation(delta: 1, stagnantDurationMs: 10_000)
        )
        XCTAssertNil(observations.take(numberOfStalls: 1))
        XCTAssertEqual(
            observations.take(numberOfStalls: 3),
            PlaybackStallObservation(delta: 2, stagnantDurationMs: 0)
        )
    }

    @MainActor
    func testRegimeFlappingCannotResetTheStallClock() {
        // The exact field failure this pins: AVPlayer alternates between
        // `.playing` and `.waitingToPlayAtSpecifiedRate` faster than a
        // per-regime detector's threshold. The old split design zeroed each
        // leg on every crossing, so a real freeze never latched — sessions
        // died server-side as `idle` with no stall beacon ever sent.
        var monitor = PlaybackRecoveryMonitor()
        let beganAt: TimeInterval = 5_000
        var fired: PlaybackStallEvent?

        for check in 0...6 {
            let event = monitor.sample(
                positionMs: 42_000,
                timeControlStatus: check % 2 == 0
                    ? .waitingToPlayAtSpecifiedRate
                    : .playing,
                shouldMonitor: true,
                establishedPlayback: true,
                observedAt: beganAt + Double(check * 2)
            )
            if let event, event.action == .reopen { fired = event }
        }

        XCTAssertEqual(fired?.action, .reopen)
        XCTAssertEqual(fired?.positionMs, 42_000)
        // Half the stagnant samples were explicit waits; ambiguity routes to
        // transport recovery, never the codec/HDR ladder.
        XCTAssertEqual(fired?.kind, .buffering)
    }

    func testStallKindMajorityTiesGoToTransportRecovery() {
        XCTAssertTrue(PlaybackStallDetector.waitingMajority(
            waitingSamples: 3, stagnantChecks: 6
        ))
        XCTAssertTrue(PlaybackStallDetector.waitingMajority(
            waitingSamples: 6, stagnantChecks: 6
        ))
        XCTAssertFalse(PlaybackStallDetector.waitingMajority(
            waitingSamples: 2, stagnantChecks: 6
        ))
        XCTAssertFalse(PlaybackStallDetector.waitingMajority(
            waitingSamples: 0, stagnantChecks: 6
        ))
    }

    func testDeliveryStarvationRequiresServerTruthAndConfirmation() {
        var detector = DeliveryStarvationDetector()
        // Wedge shape: film clock frozen at 40_000, nothing buffered.
        func wedge(
            _ idle: Int?, published: Int? = 200_000, fetched: Int? = 150_000,
            eligible: Bool = true
        ) -> Bool {
            detector.observe(
                deliveredIdleMs: idle, publishedEndMs: published, fetchedEndMs: fetched,
                positionMs: 40_000, runwaySeconds: 0.5, eligible: eligible
            )
        }

        // Baseline sample establishes the position; healthy delivery cadence.
        XCTAssertFalse(wedge(6_000))
        XCTAssertFalse(wedge(6_000))
        // First qualifying poll only confirms; the second fires.
        XCTAssertFalse(wedge(16_000))
        XCTAssertTrue(wedge(18_000))

        // Playing out the tail of a finished stream can never qualify:
        // nothing is pending server-side.
        XCTAssertFalse(wedge(60_000, published: 200_000, fetched: 195_000))

        // Ineligible states (paused, change in flight, seek pending) reset
        // the confirmation count rather than accumulating across them.
        XCTAssertFalse(wedge(20_000, fetched: 100_000))
        XCTAssertFalse(wedge(22_000, fetched: 100_000, eligible: false))
        XCTAssertFalse(wedge(24_000, fetched: 100_000))

        // Absent server fields — an old server, or a session with no
        // delivery yet — never qualify.
        XCTAssertFalse(wedge(nil))
        XCTAssertFalse(wedge(30_000, published: nil, fetched: nil))

        // The delivery kind reaches the server beacon as its own reason.
        XCTAssertEqual(PlaybackStallKind.delivery.rawValue, "delivery")
        XCTAssertFalse(PlaybackStallKind.delivery.terminalState.message.isEmpty)
    }

    /// The build 63 field regression, pinned. Server-side evidence alone —
    /// "no completed delivery for 16+ s while published media is pending" —
    /// is ALSO what a healthy player with a full forward buffer looks like:
    /// `preferredForwardBufferDuration` is 60 s, so AVPlayer tops up and then
    /// stops fetching for a long stretch while the producer parks at the
    /// 180 s ahead-window cap. Build 63 fired on that and killed a healthy
    /// 2160p session every ~2.4 minutes. The film clock is the discriminator.
    func testDeliveryStarvationNeverFiresOnAHealthyBufferedPlayer() {
        var detector = DeliveryStarvationDetector()

        // A topped-up player: 55 s of runway, clock advancing 2 s per poll,
        // server delivery meter idle for far longer than the threshold and a
        // deep pending backlog (the ahead window is deliberately deep).
        var positionMs = 40_000
        var idleMs = 4_000
        for _ in 0..<40 {
            XCTAssertFalse(
                detector.observe(
                    deliveredIdleMs: idleMs,
                    publishedEndMs: 600_000,
                    fetchedEndMs: 420_000,
                    positionMs: positionMs,
                    runwaySeconds: 55,
                    eligible: true
                ),
                "a player whose clock is advancing is not starving"
            )
            positionMs += 2_000
            idleMs += 2_000
        }

        // Same server numbers, clock now frozen, buffer drained — that IS the
        // wedge, and it must still be caught promptly.
        XCTAssertFalse(detector.observe(
            deliveredIdleMs: idleMs, publishedEndMs: 600_000, fetchedEndMs: 420_000,
            positionMs: positionMs, runwaySeconds: 0, eligible: true
        ))
        XCTAssertFalse(detector.observe(
            deliveredIdleMs: idleMs, publishedEndMs: 600_000, fetchedEndMs: 420_000,
            positionMs: positionMs, runwaySeconds: 0, eligible: true
        ))
        XCTAssertTrue(detector.observe(
            deliveredIdleMs: idleMs, publishedEndMs: 600_000, fetchedEndMs: 420_000,
            positionMs: positionMs, runwaySeconds: 0, eligible: true
        ))
    }

    /// A frozen clock with media still in hand is a decode/render stall, not
    /// delivery starvation — the position ladder owns that case, and the
    /// delivery watchdog must not claim it.
    func testDeliveryStarvationIgnoresAFrozenClockThatStillHasBuffer() {
        var detector = DeliveryStarvationDetector()
        for _ in 0..<10 {
            XCTAssertFalse(detector.observe(
                deliveredIdleMs: 45_000, publishedEndMs: 600_000, fetchedEndMs: 420_000,
                positionMs: 90_000, runwaySeconds: 42, eligible: true
            ))
        }
    }

    func testRecoveryReopenBudgetBrakesAStorm() {
        var budget = RecoveryReopenBudget()

        // The observed storm: automatic reopens ~1.5 s apart. Three are
        // admitted, the fourth inside the rolling minute is refused.
        XCTAssertTrue(budget.admit(at: 100))
        XCTAssertTrue(budget.admit(at: 101.5))
        XCTAssertTrue(budget.admit(at: 103))
        XCTAssertFalse(budget.admit(at: 104.5))
        XCTAssertFalse(budget.admit(at: 150))

        // Outside the window the brake releases…
        XCTAssertTrue(budget.admit(at: 165))

        // …and an explicit viewer retry clears it entirely.
        budget.reset()
        XCTAssertTrue(budget.admit(at: 166))
        XCTAssertTrue(budget.admit(at: 166.5))
    }

    func testRepeatedBufferingRecoveryStopsWithNetworkSpecificState() {
        var recovery = SameDeliveryStallRecoveryState()

        XCTAssertEqual(recovery.next(for: .buffering), .reopen)
        let repeated = recovery.next(for: .buffering)
        XCTAssertEqual(repeated, .stop(PlaybackStallKind.buffering.terminalState))

        let terminal = PlaybackStallKind.buffering.terminalState
        XCTAssertFalse(terminal.message.isEmpty, "a spent ladder owes the viewer a sentence")
        // The transport half of this used to live on the struct, as two
        // constant `false`s the two `.stop` call sites copied into `isPlaying`
        // and `wantsPlayback` by hand. It lives in the owner's one stop helper
        // now — `stopForBlockingSurface(revokingPlaybackIntent: true)` — and
        // `testTheOwnerStopsThePlayerInExactlyOnePlace` pins that both sites
        // reach it, which is a stronger statement than two constants on a
        // struct nobody had to read.
        // The struct no longer carries a `failed` flag. Whether the viewer sees
        // a blocking surface is the fault class's answer now, and the stall
        // funnel's `.stop` raises `owner_exhausted` — `exhausted`, which the
        // contract will only draw over a player its owner has already stopped.
        // `testEveryOwnerStopSiteStopsThePlayerBeforeItRaises` pins that stop.
        XCTAssertEqual(
            PlaybackSurfaceContract.rule(for: .exhausted).blocking,
            .always
        )
        XCTAssertTrue(PlaybackSurfaceContract.rule(for: .exhausted).requiresPlayerStopped)
        XCTAssertEqual(
            terminal.message,
            "Playback could not resume after repeated buffering. Check the connection and try again."
        )
        XCTAssertNotEqual(terminal.message, PlaybackStallKind.silent.terminalState.message)
    }

    func testAppleSeekPresentationEndsTheDispatchedCommandOnce() throws {
        var measurement = ApplePlaybackSeekMeasurement()
        XCTAssertNil(measurement.dispatched(generation: 4, method: "remux", fileId: 42,
                                            attempt: "play-1", observedAt: 10))
        // An obsolete frame cannot settle this destination.
        XCTAssertNil(measurement.presented(generation: 3, observedAt: 10.2))
        let log = try XCTUnwrap(measurement.presented(generation: 4, observedAt: 10.684))
        XCTAssertEqual(log.event, "seek_resumed")
        XCTAssertEqual(log.ms, 684)
        XCTAssertEqual(log.method, "remux")
        XCTAssertEqual(log.fileId, 42)
        XCTAssertNil(measurement.presented(generation: 4, observedAt: 11))
        XCTAssertNil(measurement.abandoned())
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(log))
                                  as? [String: Any])
        XCTAssertEqual(object["file_id"] as? Int, 42)
        XCTAssertEqual(object["attempt"] as? String, "play-1")
        XCTAssertEqual(object["event"] as? String, "seek_resumed")
    }

    func testAppleSupersededSeekIsAbandonedBeforeTheSuccessorPresents() throws {
        var measurement = ApplePlaybackSeekMeasurement()
        XCTAssertNil(measurement.dispatched(generation: 1, method: "direct_play", fileId: 42,
                                            attempt: "play-1", observedAt: 10))
        let abandoned = try XCTUnwrap(measurement.dispatched(
            generation: 2, method: "transcode", fileId: 42, attempt: "play-1", observedAt: 10.1))
        XCTAssertEqual(abandoned.event, "seek_abandoned")
        XCTAssertEqual(abandoned.method, "direct_play")
        XCTAssertNil(abandoned.ms)
        // The cancelled predecessor monitor cannot abandon its successor.
        XCTAssertNil(measurement.abandoned(generation: 1))
        XCTAssertNil(measurement.presented(generation: 1, observedAt: 10.2))
        let resumed = try XCTUnwrap(measurement.presented(generation: 2, observedAt: 10.4))
        XCTAssertEqual(resumed.event, "seek_resumed")
        XCTAssertEqual(resumed.method, "transcode")
        XCTAssertEqual(resumed.ms, 300)
    }

    func testAppleClosedSeekIsAbandonedOnceAndCarriesNoDuration() throws {
        var measurement = ApplePlaybackSeekMeasurement()
        XCTAssertNil(measurement.dispatched(generation: 1, method: "remux", fileId: 42,
                                            attempt: "play-1", observedAt: 10))
        let log = try XCTUnwrap(measurement.abandoned())
        XCTAssertEqual(log.event, "seek_abandoned")
        XCTAssertNil(measurement.abandoned())
        XCTAssertNil(measurement.presented(generation: 1, observedAt: 12))
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(log))
                                  as? [String: Any])
        XCTAssertNil(object["ms"])
        XCTAssertEqual(object["file_id"] as? Int, 42)
    }

    func testAppleSameSeekRecoveryKeepsItsOriginalMonotonicClock() throws {
        var measurement = ApplePlaybackSeekMeasurement()
        XCTAssertNil(measurement.dispatched(generation: 1, method: "remux", fileId: 42,
                                            attempt: "play-1", observedAt: 10))
        XCTAssertNil(measurement.dispatched(generation: 1, method: "remux", fileId: 42,
                                            attempt: "play-1", observedAt: 12))
        XCTAssertEqual(try XCTUnwrap(measurement.presented(generation: 1, observedAt: 13)).ms, 3_000)
    }

    func testAppleSeekAwaitingItsDecisionBindsActualDeliveryWithoutRestartingItsClock() throws {
        for method in ["direct_play", "remux"] {
            var measurement = ApplePlaybackSeekMeasurement()
            XCTAssertNil(measurement.dispatched(generation: 1, method: nil, fileId: 42,
                                                attempt: "play-1", observedAt: 10))
            XCTAssertNil(measurement.presented(generation: 1, observedAt: 11))
            measurement.bindDelivery(generation: 2, method: "transcode")
            XCTAssertNil(measurement.presented(generation: 1, observedAt: 11.5))
            measurement.bindDelivery(generation: 1, method: method)
            measurement.bindDelivery(generation: 1, method: "transcode")
            let log = try XCTUnwrap(measurement.presented(generation: 1, observedAt: 13))
            XCTAssertEqual(log.method, method)
            XCTAssertEqual(log.ms, 3_000)
            XCTAssertNil(measurement.abandoned())
        }
        var unsent = ApplePlaybackSeekMeasurement()
        XCTAssertNil(unsent.dispatched(generation: 1, method: nil, fileId: 42,
                                      attempt: "play-1", observedAt: 10))
        XCTAssertNil(unsent.abandoned(), "a command closed before first attachment never reached a player")
    }

    func testAppleLiveProgressNamesItsMethodAndOfflineReplayOmitsIt() throws {
        let live = ProgressRequest(positionMs: 12_000, durationMs: 90_000, method: "remux")
        let liveObject = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(live))
                                      as? [String: Any])
        XCTAssertEqual(liveObject["method"] as? String, "remux")
        XCTAssertNil(liveObject["recordedAt"])
        let offline = ProgressRequest(positionMs: 12_000, durationMs: 90_000,
                                      recordedAt: 1_000, method: "remux")
        let offlineObject = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(offline))
                                         as? [String: Any])
        XCTAssertEqual(offlineObject["recordedAt"] as? Int, 1_000)
        XCTAssertNil(offlineObject["method"])
    }

    func testAppleTTFFWaitsForRealProgressAndReportsOnlyOnce() {
        var measurement = ApplePlaybackTTFFState()
        measurement.opened(at: 90_000, observedAt: 10)

        XCTAssertNil(measurement.observe(
            positionMs: 90_249,
            playing: true, evidence: .audioProgress,
            observedAt: 11
        ))
        XCTAssertNil(measurement.observe(
            positionMs: 90_500,
            playing: false, evidence: .audioProgress,
            observedAt: 11.5
        ))
        XCTAssertEqual(measurement.observe(
            positionMs: 90_500,
            playing: true, evidence: .audioProgress,
            observedAt: 12
        ), 2_000)
        XCTAssertNil(measurement.observe(
            positionMs: 91_000,
            playing: true, evidence: .audioProgress,
            observedAt: 13
        ))
    }

    func testAppleTTFFRebasesGrowingCopyOriginWithoutRestartingClock() {
        var measurement = ApplePlaybackTTFFState()
        measurement.opened(at: 90_000, observedAt: 10)

        measurement.rebasePosition(at: 88_000)

        XCTAssertNil(measurement.observe(
            positionMs: 88_249,
            playing: true, evidence: .audioProgress,
            observedAt: 11
        ))
        XCTAssertEqual(measurement.observe(
            positionMs: 88_250,
            playing: true, evidence: .audioProgress,
            observedAt: 12.5
        ), 2_500)
    }

    func testAppleTTFFRebasesBackwardSeekBeforeFirstProgress() {
        var measurement = ApplePlaybackTTFFState()
        measurement.opened(at: 90_000, observedAt: 10)

        measurement.rebasePosition(at: 10_000)

        XCTAssertEqual(measurement.observe(
            positionMs: 10_250,
            playing: true, evidence: .audioProgress,
            observedAt: 11
        ), 1_000)
    }

    func testAppleTTFFLogCarriesSessionJoinWithoutCapabilityData() throws {
        let payload = ApplePlaybackTTFFLog(
            ms: 684,
            method: "remux",
            title: "Fortune Feimster",
            fileId: 42,
            vcodec: "hevc",
            height: 2_160,
            encoder: "copy",
            sessionId: "session-17",
            attempt: "playback-9",
            reason: "resume"
        )
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(payload))
                as? [String: Any]
        )

        XCTAssertEqual(object["event"] as? String, "ttff")
        XCTAssertEqual(object["ms"] as? Int, 684)
        XCTAssertEqual(object["method"] as? String, "remux")
        XCTAssertEqual(object["session_id"] as? String, "session-17")
        XCTAssertEqual(object["attempt"] as? String, "playback-9")
        XCTAssertEqual(object["reason"] as? String, "resume")
        XCTAssertEqual(object["file_id"] as? Int, 42)
        XCTAssertEqual(object["height"] as? Int, 2_160)
        XCTAssertNil(object["url"])
        XCTAssertNil(object["token"])
    }

    #if DEBUG
    func testPhysicalAcceptanceLaunchPreservesLargeExplicitIDs() throws {
        let suite = "tv.plurx.acceptance-tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(Int32.max, forKey: "plurx.acceptance.fileId")
        defaults.set(Int32.max, forKey: "plurx.acceptance.itemId")
        let itemId = 2_213_361_592_683_154_835
        let fileId = Int(Int32.max) + 17
        let launch = try XCTUnwrap(PlaybackAcceptanceLaunch.current(
            defaults: defaults,
            arguments: ["plurx", "-plurx.acceptance.fileId", String(fileId),
                        "-plurx.acceptance.itemId", String(itemId)]
        ))
        XCTAssertEqual(launch.fileId, fileId)
        XCTAssertEqual(launch.itemId, itemId)
        XCTAssertEqual(launch.startMs, 0)
    }

    func testPhysicalAcceptanceLaunchRejectsMalformedExplicitIDs() throws {
        let suite = "tv.plurx.acceptance-tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(42, forKey: "plurx.acceptance.fileId")
        defaults.set(17, forKey: "plurx.acceptance.itemId")
        for value in ["invalid", "9223372036854775808"] {
            XCTAssertNil(PlaybackAcceptanceLaunch.current(
                defaults: defaults,
                arguments: ["plurx", "-plurx.acceptance.fileId", value]
            ))
            let launch = try XCTUnwrap(PlaybackAcceptanceLaunch.current(
                defaults: defaults,
                arguments: ["plurx", "-plurx.acceptance.itemId", value]
            ))
            XCTAssertEqual(launch.itemId, 0)
        }
        XCTAssertNil(PlaybackAcceptanceLaunch.current(
            defaults: defaults,
            arguments: ["plurx", "-plurx.acceptance.fileId"]
        ))
    }

    func testPhysicalDeviceAcceptanceLaunchReadsOnlyExplicitDebugDefaults() throws {
        let suite = "tv.plurx.acceptance-tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        XCTAssertNil(PlaybackAcceptanceLaunch.current(defaults: defaults))

        defaults.set(42, forKey: "plurx.acceptance.fileId")
        defaults.set(17, forKey: "plurx.acceptance.itemId")
        defaults.set(91_000, forKey: "plurx.acceptance.startMs")
        defaults.set(7_200_000, forKey: "plurx.acceptance.durationMs")
        defaults.set("Acceptance movie", forKey: "plurx.acceptance.title")
        defaults.set(480, forKey: "plurx.acceptance.height")
        defaults.set(true, forKey: "plurx.acceptance.probe")

        XCTAssertEqual(
            PlaybackAcceptanceLaunch.current(
                defaults: defaults,
                arguments: ["plurx", "-plurx.origin", "http://10.42.4.143:52773"]
            ),
            PlaybackAcceptanceLaunch(
                requestedOrigin: "http://10.42.4.143:52773",
                itemId: 17,
                fileId: 42,
                startMs: 91_000,
                durationMs: 7_200_000,
                title: "Acceptance movie",
                height: 480,
                probesEnabled: true
            )
        )

        let missingProxy = try XCTUnwrap(
            PlaybackAcceptanceLaunch.current(defaults: defaults, arguments: ["plurx"])
        )
        XCTAssertFalse(missingProxy.matchesActiveOrigins(
            model: "http://10.42.4.7:32400",
            session: "http://10.42.4.7:32400"
        ))
        let launch = try XCTUnwrap(PlaybackAcceptanceLaunch.current(
            defaults: defaults,
            arguments: ["plurx", "-plurx.origin", "http://10.42.4.143:52773"]
        ))
        XCTAssertTrue(launch.matchesActiveOrigins(
            model: "http://10.42.4.143:52773",
            session: "http://10.42.4.143:52773"
        ))
        XCTAssertFalse(launch.matchesActiveOrigins(
            model: "http://10.42.4.143:52773",
            session: "http://10.42.4.7:32400"
        ))
    }
    #endif

    func testApplePlaybackProbeCarriesRunwayAndNoCredentialSurface() throws {
        var snapshot = ApplePlaybackDiagnosticSnapshot()
        snapshot.positionMs = 90_000
        snapshot.runway = 6.25
        snapshot.timeControlStatus = "playing"
        let payload = ApplePlaybackProbeLog(
            method: "transcode",
            title: "Acceptance movie",
            fileId: 42,
            vcodec: "hevc",
            height: 480,
            encoder: "videotoolbox",
            sessionId: "session-17",
            attempt: "attempt-2",
            snapshot: snapshot
        )
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(payload))
                as? [String: Any]
        )

        XCTAssertEqual(object["event"] as? String, "playback_probe")
        XCTAssertEqual(object["file_id"] as? Int, 42)
        XCTAssertEqual(object["height"] as? Int, 480)
        XCTAssertEqual(object["session_id"] as? String, "session-17")
        XCTAssertEqual(object["attempt"] as? String, "attempt-2")
        let encodedSnapshot = try XCTUnwrap(object["snapshot"] as? [String: Any])
        XCTAssertEqual(encodedSnapshot["runway"] as? Double, 6.25)
        XCTAssertEqual(encodedSnapshot["time_control_status"] as? String, "playing")
        XCTAssertNil(object["url"])
        XCTAssertNil(object["token"])
    }

    func testAppleBufferingStallLogCarriesPositionMethodAndDuration() throws {
        var snapshot = ApplePlaybackDiagnosticSnapshot()
        snapshot.positionMs = 90_000
        snapshot.runway = 0.4
        snapshot.timeControlStatus = "waiting"
        snapshot.waitingReason = "AVPlayerWaitingToMinimizeStallsReason"
        snapshot.playbackBufferEmpty = true
        snapshot.mediaRequests = 17
        snapshot.bytesTransferred = 8_192
        snapshot.observedBitrateBps = 12_345_000
        let payload = ApplePlaybackStallLog(
            kind: .buffering,
            outcome: .reopen,
            positionMs: 90_000,
            durationMs: 12_000,
            method: "remux",
            title: "Fortune Feimster",
            fileId: 42,
            vcodec: "h264",
            encoder: "copy",
            sessionId: "session-17",
            attempt: "attempt-2",
            snapshot: snapshot
        )
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(payload))
                as? [String: Any]
        )

        XCTAssertEqual(object["event"] as? String, "stall")
        XCTAssertEqual(object["method"] as? String, "remux")
        XCTAssertEqual(object["ms"] as? Int, 12_000)
        XCTAssertEqual(object["file_id"] as? Int, 42)
        XCTAssertEqual(object["encoder"] as? String, "copy")
        XCTAssertEqual(object["session_id"] as? String, "session-17")
        XCTAssertEqual(object["attempt"] as? String, "attempt-2")
        XCTAssertEqual(object["reason"] as? String, "stall-buffering")
        let encodedSnapshot = try XCTUnwrap(object["snapshot"] as? [String: Any])
        XCTAssertEqual(encodedSnapshot["runway"] as? Double, 0.4)
        XCTAssertEqual(encodedSnapshot["time_control_status"] as? String, "waiting")
        XCTAssertEqual(encodedSnapshot["media_requests"] as? Int, 17)
        XCTAssertEqual(encodedSnapshot["observed_bitrate_bps"] as? Double, 12_345_000)
        XCTAssertEqual(
            object["detail"] as? String,
            "kind=buffering · position_ms=90000 · outcome=reopen"
        )
    }

    func testAppleObservedStallLogCarriesDeltaWithoutCapabilityData() throws {
        var snapshot = ApplePlaybackDiagnosticSnapshot()
        snapshot.positionMs = 90_000
        snapshot.runway = 8
        let payload = ApplePlaybackObservedStallLog(
            delta: 2,
            positionMs: 90_000,
            stagnantDurationMs: 8_000,
            method: "remux",
            title: "Fortune Feimster",
            fileId: 42,
            vcodec: "h264",
            encoder: "copy",
            sessionId: "session-17",
            attempt: "attempt-2",
            snapshot: snapshot
        )
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(payload))
                as? [String: Any]
        )

        XCTAssertEqual(object["event"] as? String, "stall")
        XCTAssertEqual(object["ms"] as? Int, 8_000)
        XCTAssertEqual(object["session_id"] as? String, "session-17")
        XCTAssertEqual(object["attempt"] as? String, "attempt-2")
        XCTAssertEqual(object["reason"] as? String, "self-recovered")
        XCTAssertEqual(
            object["detail"] as? String,
            "kind=access_log · position_ms=90000 · stall_delta=2 · outcome=self_recovered"
        )
        XCTAssertNil(object["url"])
        XCTAssertNil(object["token"])
    }

    func testAppleBufferedRunwayStopsAtTheFirstGap() {
        XCTAssertEqual(
            PlayerController.bufferedRunwaySeconds(
                playheadSeconds: 10,
                ranges: [0...15, 15.1...25]
            ),
            15,
            accuracy: 0.001,
            "timestamp rounding should not split one contiguous buffer"
        )
        XCTAssertEqual(
            PlayerController.bufferedRunwaySeconds(
                playheadSeconds: 10,
                ranges: [0...15, 18...30]
            ),
            5,
            accuracy: 0.001,
            "a later buffered island is not playable runway"
        )
        XCTAssertEqual(
            PlayerController.bufferedRunwaySeconds(
                playheadSeconds: 16,
                ranges: [0...15, 18...30]
            ),
            0,
            accuracy: 0.001
        )
    }

    func testPlaybackWaitPresentationSeparatesClientLoadedFromServerWaits() {
        XCTAssertEqual(
            PlaybackWaitPresentation.make(runwaySeconds: 0, httpWaitCount: 0),
            PlaybackWaitPresentation(
                title: "Buffering…",
                detail: "0.0 s client loaded · no server HTTP waits"
            )
        )
        XCTAssertEqual(
            PlaybackWaitPresentation.make(runwaySeconds: 3.25, httpWaitCount: 1),
            PlaybackWaitPresentation(
                title: "Buffering…",
                detail: "3.2 s client loaded · 1 server HTTP wait"
            )
        )
        XCTAssertEqual(
            PlaybackWaitPresentation.make(runwaySeconds: 0, httpWaitCount: nil).detail,
            "0.0 s client loaded · server wait state unavailable"
        )
        XCTAssertEqual(
            PlaybackWaitPresentation.make(
                runwaySeconds: 0, httpWaitCount: nil, source: "client_preparing"
            ).title,
            "Loading…",
            "a wait before the first frame is the open, not a stall"
        )
    }

    func testPlaybackWaitDetailIsLiveForWaitsAndOwnedByTheRaiserOtherwise() {
        func surface(_ source: String, title: String?, detail: String?) -> PlaybackSurface {
            PlaybackSurface(
                kind: .blocking,
                fault: PlaybackFault(
                    cls: source == "media_waiting" ? .buffering : .preparing,
                    source: source,
                    attached: 1,
                    intent: nil,
                    raisedAt: ContinuousClock.now,
                    positionMs: nil,
                    title: title,
                    detail: detail,
                    actions: [],
                    playerStopped: false
                )
            )
        }
        let live = "7.5 s client loaded · 1 server HTTP wait"
        let buffering = surface("media_waiting", title: "Buffering…", detail: "0.0 s client loaded · no server HTTP waits")
        XCTAssertEqual(PlaybackWaitPresentation.detail(for: buffering, live: live), live)
        XCTAssertEqual(
            PlaybackWaitPresentation.detail(for: buffering, live: nil),
            "0.0 s client loaded · no server HTTP waits",
            "with no live sample the raised sentence stands"
        )
        let loading = surface("client_preparing", title: "Loading…", detail: "0.0 s client loaded · server wait state unavailable")
        XCTAssertEqual(PlaybackWaitPresentation.detail(for: loading, live: live), live)
        let stagedOpen = surface("client_preparing", title: nil, detail: nil)
        XCTAssertFalse(PlaybackWaitPresentation.isWait(stagedOpen), "the bare staged open is not a wait")
        XCTAssertNil(PlaybackWaitPresentation.detail(for: stagedOpen, live: live))
    }

    #if os(tvOS)
    @MainActor
    func testUnnamedNativeAutoCanPrepareTheAuthoritativeCopyRecipe() throws {
        var negotiation = Decision(fileId: 42, method: "remux", playUrl: "/files/42/hls/sessions")
        negotiation.displayAwareAutoProtocol = "route-v1"
        var caps = Caps.capsDocument(hevc: true, av1: false, displayHDR: true, dolbyVision: true)
        caps.display.presentationTarget = PresentationTarget(widthPx: 3840, heightPx: 2160, revision: 1)
        let request = try XCTUnwrap(PlayerController.startupPreparationRequest(
            decision: negotiation, caps: caps, selection: .none, quality: .auto,
            startMs: 1_424_363, deviceSubtitlesOff: false, subtitleReadiness: .onDemand,
            routeV1: true, playbackId: UUID().uuidString
        ))

        XCTAssertEqual(request.intent?.selection.quality, .auto)
        XCTAssertEqual(request.copy, true)
        XCTAssertEqual(request.start, 1_424.363)
    }
    #endif

    func testStartupPreparationIsAClosedLocalFileResource() throws {
        let local = try PlaybackFileContext.local(42)
        XCTAssertEqual(try local.apiPath("hls/prepare-startup"), "files/42/hls/prepare-startup")
        XCTAssertThrowsError(try local.path("hls/prepare-startup", query: [URLQueryItem(name: "file", value: "7")]))
        XCTAssertThrowsError(try local.path("hls/prepare-startup/extra"))
        XCTAssertEqual(try local.apiPath("hls/startup-decision"), "files/42/hls/startup-decision")
        XCTAssertThrowsError(try local.path("hls/startup-decision/extra"))
        let session = try local.withSession("00000000-0000-4000-8000-000000000001")
        XCTAssertThrowsError(try session.path("hls/prepare-startup"))
        XCTAssertThrowsError(try session.path("hls/startup-decision"))
    }

    func testNativeStartupSeekRequiresTheRequestedItemClock() {
        XCTAssertTrue(PlayerController.initialItemSeekLanded(.finished(true), positionMs: 6_174, targetMs: 6_200))
        XCTAssertFalse(PlayerController.initialItemSeekLanded(.finished(true), positionMs: 5_172, targetMs: 6_200))
        XCTAssertFalse(PlayerController.initialItemSeekLanded(.finished(false), positionMs: 6_200, targetMs: 6_200))
        XCTAssertFalse(PlayerController.initialItemSeekLanded(.timedOut, positionMs: 6_200, targetMs: 6_200))
        XCTAssertFalse(PlayerController.initialItemSeekLanded(.cancelled, positionMs: 6_200, targetMs: 6_200))
    }

    func testLiveCopyRecoverySeeksPastThePrecedingKeyframe() {
        XCTAssertEqual(
            PlayerController.sessionAttachSeekMs(
                requestedStartMs: 10_500,
                mediaOriginMs: 10_000
            ),
            500
        )
        XCTAssertNil(PlayerController.sessionAttachSeekMs(
            requestedStartMs: 10_050,
            mediaOriginMs: 10_000
        ))
        XCTAssertNil(PlayerController.sessionAttachSeekMs(
            requestedStartMs: 10_000,
            mediaOriginMs: 10_000
        ))
        XCTAssertNil(PlayerController.sessionAttachSeekMs(
            requestedStartMs: 10_000,
            mediaOriginMs: 10_500
        ))
    }

    func testAppleSessionStatusDecodesFreezeAttributionFields() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        var status = try decoder.decode(
            PlaybackSessionStatus.self,
            from: Data(#"""
            {
                "id": "session-17",
                "progress_idle_ms": 11000,
                "startup_state": "presented",
                "presentation_progress_seen": true,
                "produced_end_ms": 141000,
                "served_end_ms": 125000,
                "staged_bytes": 4096,
                "playlist_target_ms": 16000,
                "served_revision": 9,
                "next_publication_in_ms": 4000,
                "pause_grace_remaining_ms": 178000,
                "retirement_reason": null,
                "advertised_bytes": 7340032,
                "grace_bytes": 1048576,
                "reserved_bytes": 16777216,
                "live_bytes": 8388608,
                "published_end_ms": 125000,
                "fetched_end_ms": 121000,
                "fetched_segment": 60,
                "first_retained_segment": 12,
                "playlist_shape": "sliding",
                "ahead_seconds": 4,
                "ahead_bytes": 8192,
                "readrate": 0.7,
                "suspend_count": 2,
                "last_request": "segment",
                "idle_seconds": 1
            }
            """#.utf8)
        )

        XCTAssertEqual(status.progressIdleMs, 11_000)
        XCTAssertEqual(status.startupState, "presented")
        XCTAssertEqual(status.presentationProgressSeen, true)
        XCTAssertEqual(status.producedEndMs, 141_000)
        XCTAssertEqual(status.servedEndMs, 125_000)
        XCTAssertEqual(status.stagedBytes, 4_096)
        XCTAssertEqual(status.playlistTargetMs, 16_000)
        XCTAssertEqual(status.servedRevision, 9)
        XCTAssertEqual(status.nextPublicationInMs, 4_000)
        XCTAssertEqual(status.pauseGraceRemainingMs, 178_000)
        XCTAssertNil(status.retirementReason)
        XCTAssertEqual(status.advertisedBytes, 7_340_032)
        XCTAssertEqual(status.graceBytes, 1_048_576)
        XCTAssertEqual(status.reservedBytes, 16_777_216)
        XCTAssertEqual(status.liveBytes, 8_388_608)
        XCTAssertEqual(status.publishedEndMs, 125_000)
        XCTAssertEqual(status.fetchedEndMs, 121_000)
        XCTAssertEqual(status.fetchedSegment, 60)
        XCTAssertEqual(status.firstRetainedSegment, 12)
        XCTAssertEqual(status.playlistShape, "sliding")
        XCTAssertEqual(status.aheadSeconds, 4)
        XCTAssertEqual(status.aheadBytes, 8_192)
        XCTAssertEqual(status.readrate, 0.7)
        XCTAssertEqual(status.suspendCount, 2)
        XCTAssertEqual(status.lastRequest, "segment")
        XCTAssertEqual(status.idleSeconds, 1)

        let snapshot = ApplePlaybackServerSnapshot(status, observedAgeMs: 2_345)
        let encoded = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot))
                as? [String: Any]
        )
        XCTAssertEqual(encoded["observed_age_ms"] as? Int, 2_345)
        XCTAssertEqual(encoded["progress_idle_ms"] as? Int, 11_000)
        XCTAssertEqual(encoded["playlist_shape"] as? String, "sliding")

        status.idleSeconds = Int.max
        XCTAssertEqual(ApplePlaybackServerSnapshot(status).lastRequestIdleMs, Int.max)
    }

    @MainActor
    func testGrowingHLSSessionStaysInsideTheServerRetentionContract() {
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/dev/null"))

        PlayerController.configureBuffering(item, growingHLS: true)
        XCTAssertEqual(
            item.preferredForwardBufferDuration,
            PlayerController.growingHLSForwardBufferSeconds
        )

        PlayerController.configureBuffering(item, growingHLS: false)
        XCTAssertEqual(
            item.preferredForwardBufferDuration,
            0,
            "direct and completed-VOD items keep AVPlayer's normal buffering policy"
        )
    }

    @MainActor
    func testAutomaticSubtitlesVetoANonForcedBitmapPick() {
        // A Blu-ray remux whose English subtitle is a non-forced PGS. Honoring
        // that pick would spawn a video encoder on every single play — the
        // exact bug this project exists to kill — so the client vetoes it and
        // leaves the viewer to ask for it by hand.
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "English",
                default: true, forced: false, text: false
            ),
            SubtitleTrack(
                index: 1, codec: "dvd_subtitle", language: "eng", title: "Commentary",
                default: false, forced: false, text: false
            ),
        ]

        XCTAssertNil(PlayerController.automaticSubtitleIndex(tracks))
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(0, in: tracks))
    }

    @MainActor
    func testAutomaticSubtitlesVetoAStyledAssPick() {
        // An anime MKV whose picked track is ASS: styled subtitles stay burns
        // because WebVTT cannot carry their authored presentation, so the veto
        // covers them too even though they are text.
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "ass", language: "eng", title: "Full Subtitles",
                default: true, forced: false, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "ssa", language: "eng", title: "Signs & Songs",
                default: false, forced: false, text: true
            ),
        ]

        XCTAssertNil(PlayerController.automaticSubtitleIndex(tracks))
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(0, in: tracks))
    }

    @MainActor
    func testAutomaticSubtitlesStillTakeAForcedBitmapTrackAtSourceHeight() {
        // Owner policy: automatic selection may never start a burn *except*
        // for a forced track, which burns at the source height so the picture
        // is not downgraded along with it.
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "Forced",
                default: true, forced: true, text: false
            ),
            SubtitleTrack(
                index: 1, codec: "hdmv_pgs_subtitle", language: "eng", title: "English",
                default: false, forced: false, text: false
            ),
        ]

        XCTAssertEqual(PlayerController.automaticSubtitleIndex(tracks), 0)
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(0, in: tracks))
        XCTAssertEqual(
            PlayerController.burnSessionHeight(
                burnSubtitle: 0, mode: "remux", selectedHeight: nil, sourceHeight: 2_160
            ),
            2_160,
            "an automatic forced burn keeps the source resolution"
        )
        XCTAssertEqual(
            PlayerController.burnSessionHeight(
                burnSubtitle: 0, mode: "remux", selectedHeight: 720, sourceHeight: 2_160
            ),
            720,
            "an explicit viewer rung still wins"
        )
        XCTAssertNil(PlayerController.burnSessionHeight(
            burnSubtitle: 0, mode: "transcode", selectedHeight: nil, sourceHeight: 2_160
        ))
        XCTAssertNil(PlayerController.burnSessionHeight(
            burnSubtitle: nil, mode: "remux", selectedHeight: nil, sourceHeight: 2_160
        ))
    }

    @MainActor
    func testHDRSubtitleGuardKeepsTheCurrentPictureForBurnOnlyTracks() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "English",
                default: false, forced: false, text: false
            ),
            SubtitleTrack(
                index: 1, codec: "ass", language: "jpn", title: "Signs",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 2, codec: "subrip", language: "eng", title: "English text",
                default: false, forced: false, text: true
            ),
        ]

        for range in ["dolby_vision", "hdr10", "hlg"] {
            XCTAssertTrue(PlayerController.subtitleBurnWouldDiscardHDR(
                0, tracks: tracks, deliveredRange: range
            ))
            XCTAssertTrue(PlayerController.subtitleBurnWouldDiscardHDR(
                1, tracks: tracks, deliveredRange: range
            ))
            XCTAssertFalse(PlayerController.subtitleBurnWouldDiscardHDR(
                2, tracks: tracks, deliveredRange: range
            ))
        }
        XCTAssertFalse(PlayerController.subtitleBurnWouldDiscardHDR(
            0, tracks: tracks, deliveredRange: "sdr"
        ))
        // An HDR10 encode the server can draw into keeps its grade; Dolby
        // Vision never does.
        XCTAssertFalse(PlayerController.subtitleBurnWouldDiscardHDR(
            0, tracks: tracks, deliveredRange: "hdr10", burnKeepsHDR10: true
        ))
        XCTAssertTrue(PlayerController.subtitleBurnWouldDiscardHDR(
            0, tracks: tracks, deliveredRange: "dolby_vision", burnKeepsHDR10: true
        ))
        XCTAssertFalse(PlayerController.subtitleBurnWouldDiscardHDR(
            nil, tracks: tracks, deliveredRange: "hdr10"
        ))
    }

    func testABurnKeepsHDR10OnlyInAnEncodeTheServerCanDrawInto() throws {
        func keeps(_ method: String, _ range: String, _ flag: String) throws -> Bool {
            let json = #"{"file_id":1,"method":"\#(method)","play_url":"/x","delivered_dynamic_range":"\#(range)"\#(flag)}"#
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            return try decoder.decode(Decision.self, from: Data(json.utf8)).burnKeepsHDR10
        }
        let able = #","subtitle_burn_keeps_hdr10":true"#
        XCTAssertTrue(try keeps("transcode", "hdr10", able))
        XCTAssertFalse(try keeps("remux", "hdr10", able))
        XCTAssertFalse(try keeps("transcode", "sdr", able))
        XCTAssertFalse(try keeps("transcode", "hdr10", ""))
        // The attached picture decides, not the plan it started from.
        XCTAssertTrue(PlayerController.burnKeepsHDR10(planKeeps: true, original: false, videoAction: "encode"))
        XCTAssertFalse(PlayerController.burnKeepsHDR10(planKeeps: true, original: false, videoAction: "copy"))
        XCTAssertFalse(PlayerController.burnKeepsHDR10(planKeeps: true, original: true, videoAction: nil))
    }

    @MainActor
    func testNonfatalPlaybackNoticeIsADegradedBannerThatNeverBlocks() {
        let controller = PlayerController()

        controller.showPlaybackNotice(PlayerController.hdrSubtitleNotice)

        XCTAssertEqual(controller.surface.surface.kind, .banner)
        XCTAssertEqual(controller.surface.surface.cls, .degraded)
        XCTAssertEqual(controller.surface.surface.source, "degraded_notice")
        XCTAssertEqual(controller.surface.surface.detail, PlayerController.hdrSubtitleNotice)
        XCTAssertFalse(controller.isPlaybackBlocked)
        XCTAssertFalse(
            controller.surface.surface.playerStopped,
            "a notice never claims the owner stopped anything"
        )

        // The five-second clock is the contract's, not a Task this controller
        // schedules for itself: the fault expires when a later event is
        // applied at or past its boundary. Driven from explicit instants so
        // the assertion does not depend on how long the lines above took.
        var timed = PlaybackSurfaceModel()
        let origin = ContinuousClock.now
        timed.apply(.attach(1), now: origin)
        timed.apply(
            PlaybackSurfaceModel.raise(
                source: "degraded_notice",
                context: .attached,
                attached: 1,
                detail: PlayerController.hdrSubtitleNotice
            ),
            now: origin
        )
        timed.apply(.tick, now: origin.advanced(by: .milliseconds(4_999)))
        XCTAssertEqual(timed.kind, .banner, "the notice is not due yet")
        timed.apply(.tick, now: origin.advanced(by: .seconds(5)))
        XCTAssertEqual(timed.kind, .none, "and it expires exactly on its boundary")
    }

    @MainActor
    func testEstablishedHDRRecoveryNeverChoosesTheSDRFallback() {
        XCTAssertTrue(PlayerController.shouldPreserveEstablishedHDRDelivery(
            deliveredRange: "hdr10", establishedPlayback: true
        ))
        XCTAssertTrue(PlayerController.shouldPreserveEstablishedHDRDelivery(
            deliveredRange: "dolby_vision", establishedPlayback: true
        ))
        XCTAssertFalse(PlayerController.shouldPreserveEstablishedHDRDelivery(
            deliveredRange: "hdr10", establishedPlayback: false
        ))
        XCTAssertFalse(PlayerController.shouldPreserveEstablishedHDRDelivery(
            deliveredRange: "sdr", establishedPlayback: true
        ))
    }

    @MainActor
    func testNativeClassificationComesFromTheServerWithACodecFallback() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        func track(_ json: String) throws -> SubtitleTrack {
            try decoder.decode(SubtitleTrack.self, from: Data(json.utf8))
        }

        // The server answers directly, and its answer wins — `text` is not the
        // same question, which is what has bitten every client that assumed it
        // was: ASS carries text and is still a burn.
        let styled = try track(
            #"{"index":0,"codec":"ass","default":false,"forced":false,"text":true,"native":false}"#
        )
        XCTAssertFalse(styled.isNativeHLS)
        XCTAssertTrue(styled.text)
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(0, in: [styled]))

        // A format this client's own list does not know is still native when
        // the server says so — one classifier, so the client cannot ask for a
        // session the server would refuse.
        let futureText = try track(
            #"{"index":1,"codec":"mov_text","default":false,"forced":false,"text":true,"native":true}"#
        )
        XCTAssertTrue(futureText.isNativeHLS)

        // A server predating the field degrades exactly as it does today.
        let legacy = try track(
            #"{"index":2,"codec":"subrip","default":false,"forced":false,"text":true}"#
        )
        XCTAssertNil(legacy.native)
        XCTAssertTrue(legacy.isNativeHLS)
        let legacyBitmap = try track(
            #"{"index":3,"codec":"hdmv_pgs_subtitle","default":false,"forced":false,"text":false}"#
        )
        XCTAssertFalse(legacyBitmap.isNativeHLS)

        // And the veto reads the same answer: a server-picked track the server
        // itself classifies burn-only is not auto-selected.
        var picked = styled
        picked.default = true
        XCTAssertNil(PlayerController.automaticSubtitleIndex([picked]))
    }

    @MainActor
    func testNativeSubtitleOptionsMatchTheServerRenditionNameNotTheOrdinal() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false
            ),
            SubtitleTrack(
                index: 1, codec: "subrip", language: "eng", title: "Forced",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 2, codec: "subrip", language: "eng", title: "SDH",
                default: false, forced: false, text: true
            ),
        ]
        // AVFoundation put a synthesized closed-caption-shaped entry ahead of
        // the authored renditions, so every ordinal is off by one.
        let options = [
            SubtitleRenditionOption(languageTag: "en", displayName: "English CC"),
            SubtitleRenditionOption(languageTag: "en", displayName: "English · Forced"),
            SubtitleRenditionOption(languageTag: "en", displayName: "English · SDH"),
        ]

        XCTAssertEqual(PlayerController.nativeSubtitleOrdinal(1, in: tracks), 0)
        XCTAssertEqual(
            PlayerController.nativeSubtitleOptionIndex(ordinal: 0, tracks: tracks, options: options),
            1,
            "the ordinal would have selected the phantom caption option"
        )
        XCTAssertEqual(
            PlayerController.nativeSubtitleOptionIndex(ordinal: 1, tracks: tracks, options: options),
            2
        )
        XCTAssertNil(
            PlayerController.nativeSubtitleOptionIndex(ordinal: 2, tracks: tracks, options: options)
        )
    }

    @MainActor
    func testSubtitleRenditionNamesReplicateTheServerRule() {
        func track(_ language: String?, _ title: String?) -> SubtitleTrack {
            SubtitleTrack(
                index: 0, codec: "subrip", language: language, title: title,
                default: false, forced: false, text: true
            )
        }

        XCTAssertEqual(
            PlayerController.subtitleRenditionName(track("eng", "Forced"), position: 2),
            "English · Forced"
        )
        XCTAssertEqual(
            PlayerController.subtitleRenditionName(track("ita", nil), position: 1),
            "Italian"
        )
        XCTAssertEqual(
            PlayerController.subtitleRenditionName(track(nil, "Commentary"), position: 0),
            "Commentary"
        )
        XCTAssertEqual(
            PlayerController.subtitleRenditionName(track(nil, "  "), position: 3),
            "Subtitle 4"
        )
        XCTAssertEqual(
            PlayerController.subtitleRenditionName(track("swe", nil), position: 0),
            "Swedish"
        )
        XCTAssertEqual(
            PlayerController.subtitleRenditionName(track("xyz", nil), position: 0),
            "xyz",
            "an unmapped tag passes through exactly as the server passes it"
        )
        XCTAssertEqual(PlayerController.subtitleLanguageTag("fra"), "fr")
        XCTAssertEqual(PlayerController.subtitleLanguageTag(nil), "und")
    }

    @MainActor
    func testSubtitleLanguageReplicasCoverTheWholeSharedAliasTable() {
        // The ten-language copy this replaced passed "dut"/"cze"/"gre"/"rum"
        // through untranslated, so name matching did nothing at all for them —
        // the population most exposed to a shifted ordinal.
        XCTAssertEqual(PlayerController.subtitleLanguageTag("dut"), "nl")
        XCTAssertEqual(PlayerController.subtitleLanguageTag("nld"), "nl")
        XCTAssertEqual(PlayerController.subtitleLanguageTag("cze"), "cs")
        XCTAssertEqual(PlayerController.subtitleLanguageTag("gre"), "el")
        XCTAssertEqual(PlayerController.subtitleLanguageTag("rum"), "ro")
        // Taken by length, not position: the Japanese group ends in "jp",
        // which is a country code and not a language subtag.
        XCTAssertEqual(PlayerController.subtitleLanguageTag("jpn"), "ja")
        XCTAssertEqual(PlayerController.subtitleLanguageTag("jp"), "ja")
        XCTAssertEqual(PlayerController.subtitleLanguageTag("EN"), "en")
        XCTAssertEqual(PlayerController.subtitleLanguageTag("xyz"), "xyz")
        XCTAssertEqual(PlayerController.subtitleLanguageTag("  "), "und")

        XCTAssertEqual(PlayerController.subtitleLanguageName("dut"), "Dutch")
        XCTAssertEqual(PlayerController.subtitleLanguageName("cze"), "Czech")
        XCTAssertEqual(PlayerController.subtitleLanguageName("ell"), "Greek")
        XCTAssertEqual(PlayerController.subtitleLanguageName("ron"), "Romanian")
        XCTAssertEqual(PlayerController.subtitleLanguageName("nob"), "Norwegian")

        // The alias table also decides which advertised rendition a track
        // resolves onto, so a "dut"-tagged track has to match a "nl" option.
        let dutch = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "dut", title: nil,
                default: false, forced: false, text: true
            ),
        ]
        XCTAssertEqual(
            PlayerController.nativeSubtitleOptionIndex(
                ordinal: 0,
                tracks: dutch,
                options: [
                    SubtitleRenditionOption(languageTag: "en", displayName: "English"),
                    SubtitleRenditionOption(languageTag: "nl", displayName: "Dutch"),
                ]
            ),
            1
        )
        XCTAssertEqual(PlayerController.languageSpellings("dut"), ["nl", "nld", "dut"])
        XCTAssertEqual(PlayerController.languageSpellings("eng"), ["en", "eng"])
        XCTAssertEqual(PlayerController.languageSpellings("xyz"), ["xyz"])
    }

    @MainActor
    func testRenditionNamesAreDeduplicatedTheWayTheMasterDeduplicatesThem() {
        // Two untitled English SRT tracks: RFC 8216 makes NAME unique, so the
        // server emits "English" and "English (2)". A replica that computes
        // only the base name resolves the second track onto the first — worse
        // than the ordinal guess the name matching replaced.
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: nil,
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "subrip", language: "eng", title: nil,
                default: false, forced: false, text: true
            ),
        ]

        XCTAssertEqual(
            PlayerController.subtitleRenditionNames(tracks),
            ["English", "English (2)"]
        )

        // A phantom closed-caption option shifts the ordinals as well, so
        // neither positional nor base-name matching can rescue this.
        let options = [
            SubtitleRenditionOption(languageTag: "en", displayName: "English CC"),
            SubtitleRenditionOption(languageTag: "en", displayName: "English"),
            SubtitleRenditionOption(languageTag: "en", displayName: "English (2)"),
        ]
        XCTAssertEqual(
            PlayerController.nativeSubtitleOptionIndex(ordinal: 0, tracks: tracks, options: options),
            1
        )
        XCTAssertEqual(
            PlayerController.nativeSubtitleOptionIndex(ordinal: 1, tracks: tracks, options: options),
            2,
            "the second English track must not resolve onto the first"
        )

        // Bitmap tracks are not advertised, so they take no name and shift no
        // ordinal; positions still come from the whole subtitle list.
        let mixed = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: nil,
                default: false, forced: false, text: false
            ),
            SubtitleTrack(
                index: 1, codec: "subrip", language: nil, title: nil,
                default: false, forced: false, text: true
            ),
        ]
        XCTAssertEqual(PlayerController.subtitleRenditionNames(mixed), ["Subtitle 2"])
        XCTAssertEqual(
            PlayerController.quotedAttributeValue("He said \"go\"\nnow"),
            "He said 'go' now"
        )
    }

    @MainActor
    func testForcedTitlesMatchOnWordBoundariesAndHonorNegation() {
        // A forced track is the veto's one exception, so it is the only path
        // by which automatic selection may start a burn: an over-eager title
        // test hands that exception to ordinary tracks.
        XCTAssertTrue(PlayerController.titleMarksForced("Forced"))
        XCTAssertTrue(PlayerController.titleMarksForced("English Forced"))
        XCTAssertTrue(PlayerController.titleMarksForced("forced (signs)"))
        XCTAssertFalse(PlayerController.titleMarksForced("Non-Forced"))
        XCTAssertFalse(PlayerController.titleMarksForced("non forced"))
        XCTAssertFalse(PlayerController.titleMarksForced("Not Forced"))
        XCTAssertFalse(PlayerController.titleMarksForced("Unforced"))
        XCTAssertFalse(PlayerController.titleMarksForced("Reinforced"))
        XCTAssertFalse(PlayerController.titleMarksForced("Full"))

        // The server picked this one, and the veto still refuses it: a title
        // that only mentions being *not* forced buys no exception.
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: "Non-Forced",
                default: true, forced: false, text: false
            ),
        ]
        XCTAssertFalse(PlayerController.isForcedSubtitle(tracks[0]))
        XCTAssertNil(
            PlayerController.automaticSubtitleIndex(tracks),
            "a \"Non-Forced\" PGS track must not auto-burn on every play"
        )

        var flagged = tracks[0]
        flagged.forced = true
        XCTAssertTrue(
            PlayerController.isForcedSubtitle(flagged),
            "the container disposition still stands on its own"
        )
        XCTAssertEqual(
            PlayerController.automaticSubtitleIndex([flagged]),
            0,
            "a genuinely forced pick keeps the burn carve-out"
        )
    }

    @MainActor
    func testCompatibilityFallbackKeepsPositionPauseAndTheNativeSelection() {
        // The failed item's clock reads 0, so the retry resumes from the last
        // position the periodic observer saw, not from the dead item.
        XCTAssertEqual(
            PlayerController.compatibilityRetryPositionMs(lastObservedMs: 777_000),
            777_000
        )
        XCTAssertEqual(PlayerController.compatibilityRetryPositionMs(lastObservedMs: -1), 0)

        // A failed item has already dropped the rate to 0, so only the
        // viewer's own intent may decide whether the retry plays.
        XCTAssertTrue(PlayerController.reopenResumesPlayback(
            wantsPlayback: true, hasCurrentItem: true
        ))
        XCTAssertFalse(
            PlayerController.reopenResumesPlayback(wantsPlayback: false, hasCurrentItem: true),
            "a paused viewer stays paused across the retry"
        )
        XCTAssertTrue(
            PlayerController.reopenResumesPlayback(wantsPlayback: false, hasCurrentItem: false),
            "the first attach has nothing to preserve and always starts"
        )

        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "Regular",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false
            ),
        ]
        let native = PlayerController.sessionSubtitleFields(
            selected: 0, tracks: tracks)
        XCTAssertEqual(native.native, 0, "the retry re-applies the native selection")
        XCTAssertNil(native.burn, "and never turns it into a burn")

        let bitmap = PlayerController.sessionSubtitleFields(
            selected: 1, tracks: tracks)
        XCTAssertEqual(bitmap.burn, 1)
        XCTAssertNil(bitmap.native)

        // There is no legacy arm left. A text track is a rendition on every
        // server this build can talk to, and the fallback that turned one into
        // a burn rested on evidence a failed master parse produces too: "this
        // create response carried no native query and this asset advertised no
        // subtitle group" meant "old server" only while old servers existed.
        let again = PlayerController.sessionSubtitleFields(
            selected: 0, tracks: tracks)
        XCTAssertEqual(again.native, 0, "a text track is never turned into a burn")
        XCTAssertNil(again.burn)

        let off = PlayerController.sessionSubtitleFields(
            selected: nil, tracks: tracks)
        XCTAssertNil(off.burn)
        XCTAssertNil(off.native)
    }

    @MainActor
    func testSelectSubtitleRoutingReopensOnceForABurnAndStaysInPlaceForNative() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "Forced",
                default: false, forced: true, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "subrip", language: "eng", title: "Regular",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 2, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false
            ),
        ]
        func route(_ index: Int?, activeBurn: Int? = nil) -> SubtitleSelectionRoute {
            PlayerController.subtitleSelectionRoute(
                for: index, tracks: tracks, activeBurn: activeBurn,
                isDirectPlayback: false
            )
        }

        XCTAssertEqual(route(0), .mediaSelection, "native → native stays in place")
        XCTAssertEqual(route(1), .mediaSelection)
        XCTAssertEqual(route(nil), .mediaSelection, "native → Off stays in place")
        XCTAssertEqual(route(2), .reopen, "entering a burn costs one reopen")
        XCTAssertEqual(
            route(1, activeBurn: 2),
            .reopen,
            "burn → native costs exactly one reopen, because the burn is in the frames"
        )
        XCTAssertEqual(route(nil, activeBurn: 2), .reopen)
    }

    @MainActor
    func testSubtitleSelectionChangedDuringOpenIsReconciledAfterwards() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "Forced",
                default: false, forced: true, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "subrip", language: "eng", title: "Regular",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 2, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false
            ),
        ]
        func reconcile(
            applied: Int?,
            current: Int?,
            activeBurn: Int? = nil,
            direct: Bool = false
        ) -> SubtitleSelectionRoute? {
            PlayerController.subtitleReconciliation(
                applied: applied,
                current: current,
                tracks: tracks,
                activeBurn: activeBurn,
                isDirectPlayback: direct
            )
        }

        XCTAssertNil(reconcile(applied: 0, current: 0), "the stream already matches the UI")
        XCTAssertEqual(reconcile(applied: 0, current: 1), .mediaSelection)
        XCTAssertEqual(reconcile(applied: 1, current: nil), .mediaSelection)
        XCTAssertEqual(reconcile(applied: nil, current: 2), .reopen)
        XCTAssertEqual(
            reconcile(applied: 2, current: nil, activeBurn: 2),
            .reopen,
            "leaving a burn always costs one reopen"
        )
        XCTAssertEqual(
            reconcile(applied: nil, current: 1, direct: true),
            .reopen,
            "P2-7: the first native selection creates the session"
        )
    }

    @MainActor
    func testDirectPlaySurvivesNativeTextTracksUntilTheFirstSelection() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "Regular",
                default: false, forced: false, text: true
            ),
        ]

        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: nil, tracks: tracks, activeBurn: nil, isDirectPlayback: true
            ),
            .mediaSelection,
            "Off keeps true direct play"
        )
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 0, tracks: tracks, activeBurn: nil, isDirectPlayback: true
            ),
            .reopen
        )
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 0, tracks: tracks, activeBurn: nil, isDirectPlayback: false
            ),
            .mediaSelection
        )

        // The session that boundary creates carries the native fields, never
        // a burn — that is what makes the one reopen worth paying.
        let fields = PlayerController.sessionSubtitleFields(
            selected: 0, tracks: tracks)
        XCTAssertEqual(fields.native, 0)
        XCTAssertNil(fields.burn)
    }


    @MainActor
    func testNativeSubtitleSwitchingUsesAVPlayerMediaSelectionWithoutAStreamReopen() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "Forced",
                default: true, forced: true, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false
            ),
            SubtitleTrack(
                index: 2, codec: "ass", language: "eng", title: "Styled",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 3, codec: "webvtt", language: "eng", title: "Regular",
                default: false, forced: false, text: true
            ),
        ]
        var selectedOrdinals: [Int?] = []

        XCTAssertTrue(PlayerController.applyNativeSubtitleSelection(
            3,
            tracks: tracks,
            select: { selectedOrdinals.append($0) }
        ))
        XCTAssertEqual(selectedOrdinals.count, 1)
        XCTAssertEqual(selectedOrdinals[0], 1, "bitmap/styled tracks are absent from HLS order")

        XCTAssertTrue(PlayerController.applyNativeSubtitleSelection(
            nil,
            tracks: tracks,
            select: { selectedOrdinals.append($0) }
        ))
        XCTAssertEqual(selectedOrdinals.count, 2)
        XCTAssertNil(selectedOrdinals[1], "Off deselects the AVPlayer option in place")

        XCTAssertFalse(PlayerController.applyNativeSubtitleSelection(
            1,
            tracks: tracks,
            select: { _ in XCTFail("PGS must use the burn/reopen fallback") }
        ))
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(1, in: tracks))
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(2, in: tracks))
        XCTAssertFalse(PlayerController.subtitleRequiresBurn(3, in: tracks))
    }

    /// Both halves of the Settings toggle, which is the only thing that reads
    /// `SubtitleReadiness`. `.onDemand` is the shipped default; `.instant` must
    /// keep answering exactly as the old `!hasNativeSubtitles` guard did.
    @MainActor
    func testSubtitleReadinessDecidesWhetherAPlayInvolvesTheServerAtAll() {
        // `.instant`: a native text track anywhere in the file is enough, and
        // it is enough before anyone has opened the subtitle menu.
        XCTAssertTrue(PlayerController.needsNativeSubtitleSession(
            hasNativeTextTrack: true,
            readiness: .instant,
            subtitlesInUse: false
        ))
        XCTAssertTrue(PlayerController.needsNativeSubtitleSession(
            hasNativeTextTrack: true,
            readiness: .instant,
            subtitlesInUse: true
        ))

        // `.onDemand`: the same file direct-plays until a native track is
        // actually asked for. This is the play the server never hears about.
        XCTAssertFalse(PlayerController.needsNativeSubtitleSession(
            hasNativeTextTrack: true,
            readiness: .onDemand,
            subtitlesInUse: false
        ))
        XCTAssertTrue(
            PlayerController.needsNativeSubtitleSession(
                hasNativeTextTrack: true,
                readiness: .onDemand,
                subtitlesInUse: true
            ),
            "once a text track is in use the reopen has to be a session, or there is nothing to select"
        )

        // No native text track: neither setting can invent renditions, so a
        // PGS-only or mov_text-only file direct-plays under both. This row is
        // why a bitmap track cannot cost a direct play.
        for readiness in SubtitleReadiness.allCases {
            XCTAssertFalse(PlayerController.needsNativeSubtitleSession(
                hasNativeTextTrack: false,
                readiness: readiness,
                subtitlesInUse: false
            ))
            XCTAssertFalse(PlayerController.needsNativeSubtitleSession(
                hasNativeTextTrack: false,
                readiness: readiness,
                subtitlesInUse: true
            ))
        }
    }

    /// A fresh install, and an install that has never touched the new control,
    /// must both direct-play first: `.onDemand` is the default Paul chose on
    /// 2026-08-02, so a play that never opens the subtitle menu never asks the
    /// server for a session.
    func testSubtitleReadinessDefaultsToDirectPlayFirstAndPersistsAChange() throws {
        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let fresh = SettingsStore(defaults: defaults)
        XCTAssertEqual(fresh.subtitleReadiness, .onDemand)

        // An unreadable or future value falls back to the default rather than
        // silently changing how titles open.
        defaults.set("something-else", forKey: "plurx.subtitleReadiness")
        XCTAssertEqual(SettingsStore(defaults: defaults).subtitleReadiness, .onDemand)

        fresh.subtitleReadiness = .instant
        XCTAssertEqual(SettingsStore(defaults: defaults).subtitleReadiness, .instant)
    }

    /// The Settings → Playback → Quality preference: Auto on a fresh install
    /// and for any value this build cannot read, and remembered across a
    /// relaunch under the same storage values the Android client uses.
    func testPlaybackQualityDefaultsToAutoAndPersistsARung() throws {
        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let fresh = SettingsStore(defaults: defaults)
        XCTAssertEqual(fresh.playbackQuality, .auto)

        defaults.set("8k", forKey: "plurx.playbackQuality")
        XCTAssertEqual(SettingsStore(defaults: defaults).playbackQuality, .auto)

        fresh.playbackQuality = .p720
        XCTAssertEqual(defaults.string(forKey: "plurx.playbackQuality"), "720")
        XCTAssertEqual(SettingsStore(defaults: defaults).playbackQuality, .p720)

        fresh.playbackQuality = .original
        XCTAssertEqual(defaults.string(forKey: "plurx.playbackQuality"), "original")
        XCTAssertEqual(SettingsStore(defaults: defaults).playbackQuality, .original)
    }

    /// Off until a person turns it on — the Android default — and remembered
    /// once they do.
    func testSkipIntrosAndCreditsDefaultsOffAndPersistsAChange() throws {
        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let fresh = SettingsStore(defaults: defaults)
        XCTAssertFalse(fresh.autoSkip)

        fresh.autoSkip = true
        XCTAssertTrue(SettingsStore(defaults: defaults).autoSkip)

        fresh.autoSkip = false
        XCTAssertFalse(SettingsStore(defaults: defaults).autoSkip)
    }

    /// The menu matches the Android client's, storage value for storage value,
    /// and each choice spells the `/decision` override the server actually
    /// parses: a bare height would read as Auto and silently do nothing for a
    /// direct or remux verdict, so every rung asks to *transcode* and leaves
    /// the height to the session create.
    func testPlaybackQualityChoicesMatchTheAndroidClientAndSpellTheDecisionOverride() {
        XCTAssertEqual(
            PlaybackQuality.allCases.map(\.rawValue),
            ["auto", "original", "2160", "1440", "1080", "720", "480", "360", "240", "144"]
        )
        XCTAssertEqual(
            PlaybackQuality.allCases.map(\.label),
            ["Auto", "Original", "4K · 2160p", "1440p", "1080p", "720p", "480p", "360p", "240p", "144p"]
        )
        XCTAssertEqual(
            PlaybackQuality.allCases.map(\.rungHeight),
            [nil, nil, 2_160, 1_440, 1_080, 720, 480, 360, 240, 144]
        )

        XCTAssertNil(PlaybackQuality.auto.decisionForce)
        XCTAssertEqual(PlaybackQuality.original.decisionForce, "original")
        for rung in PlaybackQuality.allCases where rung.rungHeight != nil {
            XCTAssertEqual(rung.decisionForce, "transcode", rung.rawValue)
        }

        // Auto adds nothing, so an ordinary play's request stays what it was.
        XCTAssertEqual(PlaybackQuality.auto.decisionQueryItems, [])
        XCTAssertEqual(
            PlaybackQuality.p1080.decisionQueryItems,
            [URLQueryItem(name: "force", value: "transcode")]
        )
        XCTAssertEqual(
            PlaybackQuality.original.decisionQueryItems,
            [URLQueryItem(name: "force", value: "original")]
        )
    }

    /// The rung a title starts on. Auto and Original name none — a rung under
    /// Original would force the transcode it exists to refuse — and a rung is
    /// snapped to the tallest advertised one at or below it, never an
    /// upscale, with no ladder at all falling back to server Auto.
    func testStartingHeightSnapsThePreferenceToTheAdvertisedLadder() {
        let ladder = [
            QualityRung(height: 1_080, totalKbps: 8_000, peakKbps: 12_000),
            QualityRung(height: 720, totalKbps: 4_000, peakKbps: 6_000),
            QualityRung(height: 480, totalKbps: 2_000, peakKbps: 3_000),
        ]

        XCTAssertNil(PlayerController.startingHeight(for: .auto, ladder: ladder))
        XCTAssertNil(PlayerController.startingHeight(for: .original, ladder: ladder))
        XCTAssertEqual(PlayerController.startingHeight(for: .p720, ladder: ladder), 720)
        XCTAssertEqual(
            PlayerController.startingHeight(for: .p2160, ladder: ladder),
            1_080,
            "a 1080p title under 4K plays at 1080p rather than being upscaled"
        )
        XCTAssertEqual(
            PlayerController.startingHeight(for: .p1440, ladder: ladder),
            1_080,
            "a rung the ladder dropped snaps down to the next advertised one"
        )
        XCTAssertNil(
            PlayerController.startingHeight(for: .p360, ladder: ladder),
            "nothing at or below the choice leaves the server's Auto rung"
        )
        XCTAssertNil(PlayerController.startingHeight(for: .p1080, ladder: []))
    }

    /// The automatic seek fires once per marker per playback, only while the
    /// preference is on and only for a marker the eligibility rule admits.
    /// Turning the preference on later still skips a marker it never had a
    /// chance at, and a preview keeps its button whatever the preference says.
    func testMarkerAutoSkipLedgerFiresOncePerMarkerAndOnlyWhenEligible() {
        let intro = Marker(
            kind: "intro", label: "Skip Intro", startMs: 1_000, endMs: 9_000,
            chapter: true, provenance: "authored"
        )
        let credits = Marker(
            kind: "credits", label: "Skip Credits", startMs: 80_000, endMs: 90_000,
            chapter: true, provenance: "authored"
        )
        let preview = Marker(
            kind: "preview", label: "Skip Preview", startMs: 90_000, endMs: 95_000,
            chapter: true, provenance: "authored"
        )
        let estimate = Marker(
            kind: "intro", label: "Skip Intro", startMs: 1_000, endMs: 9_000,
            chapter: false, provenance: "estimated"
        )
        var ledger = MarkerAutoSkipLedger()

        XCTAssertFalse(ledger.shouldSkip(intro, autoSkip: false))
        XCTAssertTrue(ledger.shouldSkip(intro, autoSkip: true), "off did not spend the intro")
        XCTAssertFalse(ledger.shouldSkip(intro, autoSkip: true), "one seek per marker")
        XCTAssertTrue(ledger.shouldSkip(credits, autoSkip: true))
        XCTAssertFalse(ledger.shouldSkip(preview, autoSkip: true))
        XCTAssertFalse(ledger.shouldSkip(estimate, autoSkip: true))

        // What the button reads: withheld exactly when the seek would fire.
        XCTAssertTrue(MarkerAutoSkipLedger.isAutomatic(intro, autoSkip: true))
        XCTAssertFalse(MarkerAutoSkipLedger.isAutomatic(intro, autoSkip: false))
        XCTAssertFalse(MarkerAutoSkipLedger.isAutomatic(preview, autoSkip: true))
        XCTAssertFalse(MarkerAutoSkipLedger.isAutomatic(estimate, autoSkip: true))

        // A new playback starts with a fresh ledger.
        var next = MarkerAutoSkipLedger()
        XCTAssertTrue(next.shouldSkip(intro, autoSkip: true))
    }

    func testNativeAppearanceSettingsPreserveTheExistingLookAndPersistChoices() throws {
        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let fresh = SettingsStore(defaults: defaults)
        XCTAssertEqual(fresh.theme, .noirr)
        XCTAssertEqual(fresh.appearance, .dark)

        defaults.set("future-theme", forKey: "plurx.theme")
        defaults.set("future-appearance", forKey: "plurx.appearance")
        XCTAssertEqual(SettingsStore(defaults: defaults).theme, .noirr)
        XCTAssertEqual(SettingsStore(defaults: defaults).appearance, .dark)

        fresh.theme = .terminal
        fresh.appearance = .light
        let restored = SettingsStore(defaults: defaults)
        XCTAssertEqual(restored.theme, .terminal)
        XCTAssertEqual(restored.appearance, .light)
    }

    func testNativeAppearanceChoicesMatchTheOtherNativeViewer() {
        XCTAssertEqual(ViewerTheme.allCases.map(\.label), ["Classic", "Terminal", "noirr", "Meridian", "Marquee"])
        XCTAssertEqual(
            ViewerAppearance.allCases.map(\.label),
            ["Auto (system)", "Light", "Dark"]
        )
        XCTAssertNil(ViewerAppearance.system.preferredColorScheme)
        XCTAssertEqual(ViewerAppearance.light.preferredColorScheme, .light)
        XCTAssertEqual(ViewerAppearance.dark.preferredColorScheme, .dark)
    }

    /// Which subtitle selections have to rebuild the stream. Under `.onDemand`
    /// the first native pick during direct play is a new member of that set —
    /// a raw file URL has no renditions to select — and it takes the same clean
    /// reopen a burn already takes, at `realPositionMs()`.
    @MainActor
    func testFirstSubtitleChoiceDuringDirectPlayRebuildsTheStreamOnceAndNoMore() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "English",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false
            ),
        ]

        // Direct play, nothing burned: the first native pick is the restart.
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 0, tracks: tracks, activeBurn: nil, isDirectPlayback: true
            ),
            .reopen
        )
        // Turning subtitles off during direct play restarts nothing — there was
        // never anything on.
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: nil, tracks: tracks, activeBurn: nil, isDirectPlayback: true
            ),
            .mediaSelection
        )
        // Once the copy session exists, every further text switch is free
        // again: this is the second-and-later selection, and it must not
        // reopen.
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 0, tracks: tracks, activeBurn: nil, isDirectPlayback: false
            ),
            .mediaSelection
        )

        // The pre-existing reasons are untouched: entering a burn, and leaving
        // one, still reopen whatever the delivery mode.
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 1, tracks: tracks, activeBurn: nil, isDirectPlayback: false
            ),
            .reopen
        )
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: nil, tracks: tracks, activeBurn: 1, isDirectPlayback: false
            ),
            .reopen
        )
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 0, tracks: tracks, activeBurn: 1, isDirectPlayback: false
            ),
            .reopen
        )
        // An index the decision never listed is treated as a burn, as before.
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 99, tracks: tracks, activeBurn: nil, isDirectPlayback: false
            ),
            .reopen
        )
    }

    /// The 23-`mov_text` MP4: every track is `text`, none is `native`. Before
    /// the server sent `native`, the codec list happened to agree — the point
    /// of this test is that the client now takes the server's answer, so the
    /// two can never disagree about which tracks are in the HLS master.
    func testServerNativeFlagDecidesRenditionsAndOverridesTheLocalCodecGuess() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase

        let movText = try decoder.decode(SubtitleTrack.self, from: Data(#"""
        {"index":0,"codec":"mov_text","language":"eng","title":"English",
         "default":true,"forced":false,"text":true,"native":false}
        """#.utf8))
        XCTAssertTrue(movText.text, "mov_text is extractable text")
        XCTAssertFalse(movText.isNativeHLS, "…and still cannot be an HLS rendition")

        // A server that predates the field decodes to nil and falls back to the
        // local codec check, which is what shipped.
        let legacy = try decoder.decode(SubtitleTrack.self, from: Data(#"""
        {"index":1,"codec":"subrip","language":"eng","default":false,
         "forced":false,"text":true}
        """#.utf8))
        XCTAssertNil(legacy.native)
        XCTAssertTrue(legacy.isNativeHLS)

        // And where the two could disagree, the server wins in both directions:
        // a codec this client has never heard of that the server can publish,
        // and a codec it would have published that the server will not.
        let serverSaysYes = try decoder.decode(SubtitleTrack.self, from: Data(#"""
        {"index":2,"codec":"stl","default":false,"forced":false,
         "text":true,"native":true}
        """#.utf8))
        XCTAssertTrue(serverSaysYes.isNativeHLS)
        let serverSaysNo = try decoder.decode(SubtitleTrack.self, from: Data(#"""
        {"index":3,"codec":"subrip","default":false,"forced":false,
         "text":true,"native":false}
        """#.utf8))
        XCTAssertFalse(serverSaysNo.isNativeHLS)
    }

    /// Ordinals and the §3.1 automatic policy must read the *same* notion of
    /// "can be a rendition", or a `mov_text` or ASS track silently shifts the
    /// rendition a viewer's pick resolves to and AVPlayer captions the wrong
    /// language.
    @MainActor
    func testTextButNotNativeTracksBurnAndNeverShiftARenditionOrdinal() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "mov_text", language: "eng", title: "English",
                default: true, forced: false, text: true, native: false
            ),
            SubtitleTrack(
                index: 1, codec: "ass", language: "eng", title: "Signs",
                default: false, forced: false, text: true, native: false
            ),
            SubtitleTrack(
                index: 2, codec: "subrip", language: "eng", title: "English SDH",
                default: false, forced: false, text: true, native: true
            ),
            SubtitleTrack(
                index: 3, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false, native: false
            ),
            SubtitleTrack(
                index: 4, codec: "webvtt", language: "fre", title: "Français",
                default: false, forced: false, text: true, native: true
            ),
        ]

        // Only the two native tracks are in the master, in source order. If
        // `text` were the test, the mov_text and ASS tracks would count too:
        // index 2 would resolve to rendition 2 and index 4 to rendition 3, of a
        // master that carries exactly two — so the viewer's pick would land on
        // the wrong track or on nothing at all.
        XCTAssertEqual(PlayerController.nativeSubtitleOrdinal(2, in: tracks), 0)
        XCTAssertEqual(PlayerController.nativeSubtitleOrdinal(4, in: tracks), 1)
        XCTAssertNil(PlayerController.nativeSubtitleOrdinal(0, in: tracks))
        XCTAssertNil(PlayerController.nativeSubtitleOrdinal(1, in: tracks))
        XCTAssertNil(PlayerController.nativeSubtitleOrdinal(3, in: tracks))

        // Text-but-not-native routes to burn rather than to a rendition that
        // would be answered with 400.
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(0, in: tracks))
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(1, in: tracks))
        XCTAssertFalse(PlayerController.subtitleRequiresBurn(2, in: tracks))

        // §3.1: a default-flagged `mov_text` track is not a permitted cold
        // start. Index 0 is default-flagged and English; taking it would ask
        // for a rendition the master does not contain. Nothing else here is
        // flagged, so automatic selection declines entirely — which is the
        // whole rule, not a failure. English audio, so the server's Auto mode
        // leaves only the floor eligible and the unflagged native SDH track is
        // not it.
        XCTAssertNil(PlayerController.automaticSubtitleIndex(tracks))

        // The same file with the native track flagged instead: now automatic
        // selection has something free to take.
        let flagged = [
            SubtitleTrack(
                index: 0, codec: "mov_text", language: "eng", title: "English",
                default: false, forced: false, text: true, native: false
            ),
            SubtitleTrack(
                index: 2, codec: "subrip", language: "eng", title: "English SDH",
                default: true, forced: false, text: true, native: true
            ),
        ]
        XCTAssertEqual(PlayerController.automaticSubtitleIndex(flagged), 2)

        // The forced carve-out is unchanged and still reaches a burn: a forced
        // `mov_text` track is dialogue the film needs, so it burns at source
        // height rather than being dropped.
        let forcedMovText = [
            SubtitleTrack(
                index: 0, codec: "mov_text", language: "eng", title: "Forced",
                default: true, forced: true, text: true, native: false
            ),
        ]
        XCTAssertEqual(
            PlayerController.automaticSubtitleIndex(forcedMovText),
            0
        )
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(0, in: forcedMovText))
    }

    func testOriginNormalizationAcceptsHostnamesAndRemovesTrailingSlashes() {
        XCTAssertEqual(AppModel.normalizeOrigin("  media-box:32400///  "), "http://media-box:32400")
        XCTAssertEqual(AppModel.normalizeOrigin("media-box"), "http://media-box:32400")
        XCTAssertEqual(AppModel.normalizeOrigin("10.42.1.20"), "http://10.42.1.20:32400")
        XCTAssertEqual(AppModel.normalizeOrigin("http://10.42.1.20"), "http://10.42.1.20:32400")
        XCTAssertEqual(AppModel.normalizeOrigin("https://media.example.test/"), "https://media.example.test")
        XCTAssertEqual(AppModel.normalizeOrigin("   "), "")
    }

    func testConnectionCodesAcceptServerAddressesAndRejectUnrelatedPayloads() {
        XCTAssertEqual(
            ConnectionCode.origin(from: "http://10.42.4.10:32400/"),
            "http://10.42.4.10:32400"
        )
        XCTAssertEqual(
            ConnectionCode.origin(
                from: "plurx://connect?origin=http%3A%2F%2Fmedia-box%3A32400"
            ),
            "http://media-box:32400"
        )
        XCTAssertNil(ConnectionCode.origin(from: "https://example.com/not-a-server-page"))
        XCTAssertNil(ConnectionCode.origin(from: "wifi password"))
    }

    func testSavedServerIdentityMatchesExactlyAndMigratesLegacyBonjourHosts() {
        let instanceId = "4f2cfb82-9162-4be0-a8bb-0123456789ab"
        XCTAssertTrue(AppModel.matchesSavedServer(
            candidateInstanceId: instanceId,
            expectedInstanceId: instanceId,
            savedOrigin: "http://old-address:32400"
        ))
        XCTAssertTrue(AppModel.matchesSavedServer(
            candidateInstanceId: instanceId,
            expectedInstanceId: nil,
            savedOrigin: "http://plurx-4f2cfb829162.local:32400"
        ))
        XCTAssertFalse(AppModel.matchesSavedServer(
            candidateInstanceId: "different-server",
            expectedInstanceId: instanceId,
            savedOrigin: "http://plurx-4f2cfb829162.local:32400"
        ))
    }

    func testSessionTokenMovesOutOfDefaultsAndSurvivesPreferenceReplacement() throws {
        final class MemoryTokenStore: TokenStoring {
            var value: String?
            func read() -> String? { value }
            func write(_ token: String) -> Bool { value = token; return true }
            func clear() { value = nil }
        }

        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let vault = MemoryTokenStore()

        defaults.set("legacy-token", forKey: "plurx.token")
        let migrated = SettingsStore(defaults: defaults, tokenVault: vault)
        XCTAssertEqual(migrated.token, "legacy-token")
        XCTAssertEqual(vault.value, "legacy-token")
        XCTAssertNil(defaults.string(forKey: "plurx.token"))

        defaults.removePersistentDomain(forName: suite)
        let restored = SettingsStore(defaults: defaults, tokenVault: vault)
        XCTAssertEqual(restored.token, "legacy-token")

        restored.clearToken()
        XCTAssertNil(restored.token)
    }

    /// Origin and bearer are written together or not at all. The failure this
    /// pins is a real one: killed between connecting to B and signing in, the
    /// old build relaunched holding server A's bearer next to server B's
    /// address, sent it in cleartext, and destroyed A's still-valid session the
    /// moment B answered 401.
    func testChangingTheServerClearsThePersistedTokenInTheSameWrite() throws {
        final class TokenStoreDouble: TokenStoring {
            var value: String?
            func read() -> String? { value }
            func write(_ token: String) -> Bool { value = token; return true }
            func clear() { value = nil }
        }

        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let vault = TokenStoreDouble()
        let settings = SettingsStore(defaults: defaults, tokenVault: vault)

        // Signed in to server A.
        settings.setServer(origin: "http://a:32400", instanceId: "server-a", token: nil)
        settings.token = "server-a-bearer"
        XCTAssertEqual(settings.token, "server-a-bearer")

        // Connect to B, then lose the process before the login can complete.
        settings.setServer(origin: "http://b:32400", instanceId: "server-b", token: nil)

        // A fresh launch reads storage: B's address, and nothing to authorize
        // with — so no `Authorization` header can be built for B at all.
        let relaunched = SettingsStore(defaults: defaults, tokenVault: vault)
        XCTAssertEqual(relaunched.origin, "http://b:32400")
        XCTAssertEqual(relaunched.instanceId, "server-b")
        XCTAssertNil(relaunched.token, "server A's bearer must never reach server B")
        XCTAssertNil(defaults.string(forKey: "plurx.token"))
        XCTAssertNil(vault.value)

        // The same instance rediscovered at a new address is a move, not a
        // change of identity: its own token travels with it, every time.
        relaunched.setServer(
            origin: "http://b2:32400", instanceId: "server-b", token: "server-b-bearer"
        )
        XCTAssertEqual(relaunched.token, "server-b-bearer")
        relaunched.setServer(
            origin: "http://b3:32400", instanceId: "server-b", token: "server-b-bearer"
        )
        XCTAssertEqual(relaunched.token, "server-b-bearer")

        // Leaving a server entirely takes address, identity, and bearer.
        relaunched.clearServer()
        XCTAssertEqual(relaunched.origin, "")
        XCTAssertNil(relaunched.instanceId)
        XCTAssertNil(relaunched.token)
        XCTAssertNil(vault.value)
    }

    /// The value of this test is that it *finishes*. `NetService` delivers every
    /// outcome — including its own `withTimeout:` expiry — through run-loop
    /// sources, so resolving from a cooperative-pool thread could never call
    /// back: the continuation leaked and `await` never returned, wedging the
    /// connect screen and saved-session recovery behind a permanent spinner.
    @MainActor
    func testBonjourResolutionOfAMissingServiceFailsInsteadOfHangingTheCaller() async {
        let resolver = BonjourResolver(
            name: "plurx-absent-\(UUID().uuidString)",
            type: PlurxClientDefaults.bonjourServiceType,
            domain: "local."
        )
        let started = Date()

        do {
            let origin = try await resolver.resolve(timeout: 1)
            XCTFail("a service that does not exist must not resolve; got \(origin)")
        } catch {
            XCTAssertTrue(
                error is ServerDiscoveryError,
                "resolution failure must surface as a discovery error, got \(error)"
            )
        }

        XCTAssertLessThan(
            Date().timeIntervalSince(started),
            5,
            "resolve must return on its own deadline rather than outlive the caller"
        )
    }

    func testBonjourOriginsHandleDnsNamesAndIpv6() {
        XCTAssertEqual(BonjourAddress.origin(host: "media-box.local.", port: 32400),
                       "http://media-box.local:32400")
        XCTAssertEqual(BonjourAddress.origin(host: "fe80::1", port: 32400),
                       "http://[fe80::1]:32400")
        XCTAssertEqual(BonjourAddress.origin(host: "fe80::1%en0", port: 32400),
                       "http://[fe80::1%25en0]:32400")
    }

    func testBonjourResolutionPrefersAFreshNumericAddress() {
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        XCTAssertEqual(
            "10.42.4.42".withCString { inet_pton(AF_INET, $0, &address.sin_addr) },
            1
        )
        let data = Data(bytes: &address, count: MemoryLayout<sockaddr_in>.size)
        XCTAssertEqual(BonjourAddress.numericHost(from: [data]), "10.42.4.42")
    }

    func testRelativeMediaURLCarriesTokenAndPreservesExistingQuery() throws {
        Session.shared.setCredentials(origin: "http://media-box:32400", token: "secret token")

        let url = try XCTUnwrap(Session.shared.mediaURL("/api/v1/files/42/direct?download=1"))
        let components = try XCTUnwrap(URLComponents(url: url, resolvingAgainstBaseURL: false))
        let query = Dictionary(uniqueKeysWithValues: (components.queryItems ?? []).map { ($0.name, $0.value) })

        XCTAssertEqual(components.scheme, "http")
        XCTAssertEqual(components.host, "media-box")
        XCTAssertEqual(components.port, 32400)
        XCTAssertEqual(query["download"], "1")
        XCTAssertEqual(query["token"], "secret token")
    }

    func testAuthorizationHeaderUsesTheCurrentSessionToken() throws {
        Session.shared.setCredentials(origin: "https://media.example.test", token: "bearer-token")
        var request = URLRequest(url: try XCTUnwrap(URL(string: "https://media.example.test/api/v1/me")))

        Session.shared.authorize(&request)

        XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer bearer-token")
    }

    func testConcurrentCredentialReadsNeverCombineTwoSessions() {
        let first = (origin: "https://first.example.test", token: "first-token")
        let second = (origin: "https://second.example.test", token: "second-token")
        let mismatchLock = NSLock()
        var mismatches = 0
        DispatchQueue.concurrentPerform(iterations: 10_000) { iteration in
            if iteration.isMultiple(of: 2) {
                Session.shared.setCredentials(origin: first.origin, token: first.token)
            } else {
                Session.shared.setCredentials(origin: second.origin, token: second.token)
            }
            let pair = Session.shared.credentials
            if !((pair.origin == first.origin && pair.token == first.token)
                || (pair.origin == second.origin && pair.token == second.token)) {
                mismatchLock.lock()
                mismatches += 1
                mismatchLock.unlock()
            }
        }
        XCTAssertEqual(mismatches, 0)
    }

    func testAutoHlsRequestLeavesHeightUnsetAndCreatesAnIdempotencyKey() throws {
        let request = CreateSessionRequest(playbackId: "player-1", start: 12.5)
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(request)) as? [String: Any]
        )

        XCTAssertEqual(json["playback_id"] as? String, "player-1")
        XCTAssertEqual(json["start"] as? Double, 12.5)
        XCTAssertEqual(json["presentation"] as? String, "vod")
        XCTAssertNotNil(json["request_id"] as? String)
        XCTAssertNil(json["height"])
        XCTAssertEqual(PlurxAPI.playbackPreparationTimeout, 180)
    }

    func testRetainOutputOffRidesTheCreateBodyOnlyWhenTheViewerTurnedItOff() throws {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        func object(_ request: CreateSessionRequest) throws -> [String: Any] {
            try XCTUnwrap(JSONSerialization.jsonObject(with: encoder.encode(request)) as? [String: Any])
        }
        let base = CreateSessionRequest(playbackId: "player-retain", start: 12.5)

        let byDefault = try object(PlayerController.applyRetention(to: base, retainOutput: true))
        XCTAssertNil(byDefault["overrides"])

        let off = try object(PlayerController.applyRetention(to: base, retainOutput: false))
        let overrides = try XCTUnwrap(off["overrides"] as? [String: Any])
        XCTAssertEqual(overrides["retain_output"] as? Bool, false)
        XCTAssertEqual(off["playback_id"] as? String, "player-retain")

        let body = try JSONSerialization.jsonObject(with: encoder.encode(RetainOutputRequest())) as? [String: Any]
        XCTAssertEqual(body?["retain_output"] as? Bool, false)
    }

    func testNativeSubtitleRequestDoesNotAskForBurnOrQualityChange() throws {
        let request = CreateSessionRequest(
            playbackId: "player-native-subs",
            start: 3_600,
            subtitleBurn: nil,
            nativeSubtitles: true,
            subtitle: 2,
            copy: true
        )
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(request)) as? [String: Any]
        )

        XCTAssertEqual(json["native_subtitles"] as? Bool, true)
        XCTAssertEqual(json["subtitle"] as? Int, 2)
        XCTAssertNil(json["subtitle_burn"])
        XCTAssertNil(json["height"], "subtitle selection must preserve Auto quality")
        XCTAssertEqual(json["copy"] as? Bool, true)
    }

    /// The field still serialises for a server that reads it, and this build
    /// no longer computes one. The server decides the grade a session would
    /// deliver without the burn and judges the burn against that; a client's
    /// claim about the grade was never evidence, and this client computed its
    /// claim from the decision's range rather than the session's anyway.
    func testSubtitleBurnAcknowledgementIsWireOnlyAndNeverComputed() throws {
        let request = CreateSessionRequest(
            playbackId: "player-sdr-burn",
            subtitleBurn: 2,
            subtitleBurnSDR: true
        )
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(request)) as? [String: Any]
        )
        XCTAssertEqual(json["subtitle_burn_sdr"] as? Bool, true)
    }

    func testAppleCapsKeepGenericHDRSeparateFromDolbyVision() {
        func dictionary(_ query: [URLQueryItem]) -> [String: String] {
            Dictionary(uniqueKeysWithValues: query.compactMap { item in
                item.value.map { (item.name, $0) }
            })
        }

        // This is the tvOS failure that used to become an SDR compatibility
        // transcode: HDR10 output made the client claim Dolby Vision too.
        let hdrOnly = dictionary(Caps.query(
            hevc: true,
            av1: false,
            displayHDR: true,
            dolbyVision: false
        ))
        XCTAssertEqual(hdrOnly["hdr"], "1")
        XCTAssertEqual(hdrOnly["hdr10t"], "1")
        XCTAssertEqual(hdrOnly["dv"], "0")
        XCTAssertEqual(hdrOnly["dvprofile"], "")
        XCTAssertEqual(hdrOnly["dvhls"], "1")
        XCTAssertEqual(hdrOnly["vcodec"], "h264,hevc")
        XCTAssertEqual(
            hdrOnly["container"],
            "mp4,mov,m4v,m4a,m4b,mp3,aac,flac,wav",
            "supported audiobook sources must stay on AVPlayer's direct range path"
        )

        let dolbyVision = dictionary(Caps.query(
            hevc: true,
            av1: true,
            displayHDR: true,
            dolbyVision: true
        ))
        XCTAssertEqual(dolbyVision["hdr"], "1")
        XCTAssertEqual(dolbyVision["hdr10t"], "1")
        XCTAssertEqual(dolbyVision["dv"], "1")
        XCTAssertEqual(dolbyVision["dvprofile"], "5,8")
        XCTAssertEqual(dolbyVision["dvhls"], "1")
        XCTAssertEqual(dolbyVision["vcodec"], "h264,hevc,av1")

        // A DV-capable display without the required hardware decoder is not a
        // playable DV path and must not be advertised as one.
        let noHEVC = dictionary(Caps.query(
            hevc: false,
            av1: false,
            displayHDR: true,
            dolbyVision: true
        ))
        XCTAssertEqual(noHEVC["hdr"], "1")
        XCTAssertEqual(noHEVC["hdr10t"], "0")
        XCTAssertEqual(noHEVC["dv"], "0")
        XCTAssertEqual(noHEVC["dvprofile"], "")

        // The runtime path still spells every field for old and new servers.
        let runtime = Dictionary(uniqueKeysWithValues: Caps.query().compactMap { item in
            item.value.map { (item.name, $0) }
        })
        print("PLURX_CAPABILITIES \(runtime)")
        XCTAssertNotNil(runtime["hdr"])
        XCTAssertNotNil(runtime["hdr10t"])
        XCTAssertNotNil(runtime["dv"])
        XCTAssertNotNil(runtime["dvprofile"])
        XCTAssertEqual(runtime["client"], "apple")
        XCTAssertNotEqual(runtime["device"], "")
        if runtime["dv"] == "1" {
            XCTAssertEqual(runtime["hdr"], "1")
            XCTAssertEqual(runtime["dvprofile"], "5,8")
            XCTAssertTrue(runtime["vcodec"]?.split(separator: ",").contains("hevc") == true)
        }
    }

    /// The dual-pipeline capability is a measured decision, and this pins it.
    ///
    /// It was `false` for a long time as a placeholder — nobody had measured
    /// it — and M5.5 ran on hardware on 2026-09-01: 20/20 clean commits in
    /// both the same-codec and the codec/HDR case on an iPhone 17 Pro Max and
    /// an Apple TV 4K (3rd generation), zero predecessor and zero post-commit
    /// stalls across eighty acknowledgements, with the corrective instrument
    /// pass repairing runway, boundary-qualified first frames, and per-trial
    /// wire counts.
    ///
    /// The server *reads* this field rather than inferring it from the
    /// platform, which is the whole point of the capability document, so this
    /// literal is the only thing standing between a measured `true` and a
    /// server that prepares nothing. A silent revert to `false` would look
    /// exactly like a quiet fleet.
    ///
    /// Declared for every Apple device, deliberately: Apple is the one
    /// platform where both recipes passed on both devices, so there is no
    /// failing case to carve out. The narrower bound today is the server's
    /// own `PREPARED_AXIS`, which prepares only a resolution change.
    /// One unreliable field must not cost the exchange.
    ///
    /// Two hazards from the same place — a near-instantaneous response makes
    /// AVFoundation's bytes-over-duration blow up. `Int64(_: Double)` **traps**
    /// above `Int64.max`, so an absurd rate would crash the app. One order down
    /// is worse because it is silent: the protocol caps `observedDownloadBps`
    /// at 1e13 and `PlaybackControlSnapshot.isValid` rejects the *whole
    /// snapshot*, so an over-cap rate stops the reporter sending anything and
    /// the session's control plane goes quiet until its lease expires.
    func testObservedDownloadBpsIsClampedRatherThanTrapping() {
        let ceiling: Int64 = 10_000_000_000_000
        XCTAssertEqual(
            PlayerController.observedDownloadBps(fromObservedBitrate: 8_000_000),
            8_000_000
        )
        XCTAssertEqual(
            PlayerController.observedDownloadBps(fromObservedBitrate: 1.5),
            2,
            "rounded, not truncated"
        )
        for absurd in [Double(Int64.max), .greatestFiniteMagnitude, 1e300, 2e13] {
            XCTAssertEqual(
                PlayerController.observedDownloadBps(fromObservedBitrate: absurd),
                ceiling,
                "\(absurd) must clamp rather than trap or invalidate the snapshot"
            )
        }
        // AVFoundation reports -1 for "no observation yet", and appends a fresh
        // event on every variant switch that reads -1 until data flows through
        // it. Absent is the honest answer: the server treats a missing value as
        // a refusal, and inventing one would let a prepared handoff fire on a
        // link nobody measured.
        for absent in [-1.0, 0.0, Double.nan, -.infinity, .infinity] {
            XCTAssertNil(PlayerController.observedDownloadBps(fromObservedBitrate: absent))
        }
    }

    func testDualPlayerPreparationFollowsTheAdvisoryDeveloperSwitch() {
        for hevc in [true, false] {
            for av1 in [true, false] {
                for displayHDR in [true, false] {
                    for enabled in [false, true] {
                        let capabilities = Caps.controlCapabilities(
                            hevc: hevc,
                            av1: av1,
                            displayHDR: displayHDR,
                            dolbyVision: displayHDR && hevc,
                            dualPlayerPreparation: enabled
                        )
                        XCTAssertEqual(
                            capabilities.dualPlayerPreparation,
                            enabled,
                            "hevc=\(hevc) av1=\(av1) hdr=\(displayHDR) enabled=\(enabled)"
                        )
                    }
                }
            }
        }
    }

    func testPreparedHandoffEnablementDefaultsOnAndPersistsExplicitOff() throws {
        let suite = "plurx-prepared-handoff-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let fresh = SettingsStore(defaults: defaults)
        XCTAssertTrue(fresh.preparedHandoffEnabled)
        fresh.preparedHandoffEnabled = false
        XCTAssertFalse(SettingsStore(defaults: defaults).preparedHandoffEnabled)
        fresh.preparedHandoffEnabled = true
        XCTAssertTrue(SettingsStore(defaults: defaults).preparedHandoffEnabled)
    }

    func testAppleCapsDocumentCoversTheProbeMatrixWithoutInventingAHeight() throws {
        for hevc in [false, true] {
            for displayHDR in [false, true] {
                for dolbyVision in [false, true] {
                    let document = Caps.capsDocument(
                        hevc: hevc,
                        av1: true,
                        displayHDR: displayHDR,
                        dolbyVision: dolbyVision
                    )
                    let expectedPresent = displayHDR ? ["sdr", "pq", "hlg"] : ["sdr"]
                    let entries = Dictionary(uniqueKeysWithValues: document.video.map {
                        ($0.codec, $0)
                    })

                    XCTAssertEqual(document.v, 2)
                    XCTAssertEqual(entries.keys.sorted(), hevc ? ["av1", "h264", "hevc"] : ["av1", "h264"])
                    XCTAssertTrue(document.video.allSatisfy { $0.maxHeight == nil })
                    XCTAssertTrue(document.video.allSatisfy { $0.present == expectedPresent })
                    XCTAssertEqual(document.display.hdr, displayHDR)
                    XCTAssertEqual(document.dvTransport, "hls")
                    XCTAssertEqual(
                        document.transports,
                        ["progressive", "hls", SharedPlaybackTimeline.capability, SplitHLSAudio.capability]
                    )
                    XCTAssertFalse(document.transports.contains { $0.hasPrefix("plurx-internal-relay-") })
                    XCTAssertEqual(document.progressiveHevcSampleEntries, hevc ? ["hvc1"] : nil)
                    XCTAssertEqual(document.learnedLimits, [])

                    let supportsDolbyVision = hevc && displayHDR && dolbyVision
                    XCTAssertEqual(document.display.dolbyVision, supportsDolbyVision)
                    XCTAssertEqual(entries["hevc"]?.dvProfiles, supportsDolbyVision ? [5, 8] : nil)
                    XCTAssertTrue(document.video.allSatisfy { !($0.dvProfiles ?? []).contains(7) })
                    XCTAssertNil(entries["h264"]?.dvProfiles)
                    XCTAssertNil(entries["av1"]?.dvProfiles)
                }
            }
        }

        let document = Caps.capsDocument(
            hevc: true,
            av1: true,
            displayHDR: true,
            dolbyVision: true
        )
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(document)) as? [String: Any]
        )
        XCTAssertEqual(json["v"] as? Int, 2)
        XCTAssertEqual(json["dv_transport"] as? String, "hls")
        XCTAssertEqual(json["progressive_hevc_sample_entries"] as? [String], ["hvc1"])
        XCTAssertEqual((json["learned_limits"] as? [Any])?.count, 0)
        XCTAssertNil(json["max_height"])

        let noHEVC = Caps.capsDocument(
            hevc: false, av1: true, displayHDR: false, dolbyVision: false
        )
        let noHEVCJSON = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(noHEVC)) as? [String: Any]
        )
        XCTAssertNil(noHEVCJSON["progressive_hevc_sample_entries"])
    }

    private func encodedDisplay(_ document: DeviceCaps) throws -> [String: Any] {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(document)) as? [String: Any]
        )
        return try XCTUnwrap(json["display"] as? [String: Any])
    }

    /// A chosen peak rides `display.max_nits` with `peak_source: "viewer"`;
    /// Auto sends neither key. Apple never sends a platform source.
    func testAppleCapsSendAViewerChosenPeakAndOmitBothKeysForAuto() throws {
        for peak in HDRDisplayPeak.allCases where peak != .auto {
            let nits = try XCTUnwrap(peak.nits)
            let display = try encodedDisplay(Caps.capsDocument(
                hevc: true, av1: false, displayHDR: true, dolbyVision: false, displayPeak: peak
            ))
            XCTAssertEqual(display["max_nits"] as? Int, nits)
            XCTAssertEqual(display["peak_source"] as? String, "viewer")
        }

        for document in [
            Caps.capsDocument(hevc: true, av1: false, displayHDR: true, dolbyVision: false, displayPeak: .auto),
            Caps.capsDocument(hevc: true, av1: false, displayHDR: true, dolbyVision: false),
        ] {
            let display = try encodedDisplay(document)
            XCTAssertNil(display["max_nits"])
            XCTAssertNil(display["peak_source"])
            XCTAssertNil(document.display.maxNits)
            XCTAssertNil(document.display.peakSource)
        }
    }

    func testHDRDisplayPeakStorageUsesAndroidsValuesAndFallsBackToAuto() throws {
        XCTAssertEqual(HDRDisplayPeak.allCases.map(\.storageValue),
                       ["auto", "400", "500", "600", "800", "1000", "1400", "1600", "2000", "2500", "3000", "4000", "5000"])
        XCTAssertEqual(HDRDisplayPeak.allCases.map(\.label),
                       ["Auto (unknown)", "400 nits", "500 nits", "600 nits", "800 nits", "1000 nits", "1400 nits",
                        "1600 nits", "2000 nits", "2500 nits", "3000 nits", "4000 nits", "5000 nits"])
        XCTAssertNil(HDRDisplayPeak.auto.nits)
        for peak in HDRDisplayPeak.allCases {
            XCTAssertEqual(HDRDisplayPeak.fromStorage(peak.storageValue), peak)
        }
        XCTAssertEqual(HDRDisplayPeak.fromStorage(nil), .auto)
        XCTAssertEqual(HDRDisplayPeak.fromStorage("700"), .auto)

        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        XCTAssertEqual(SettingsStore(defaults: defaults).hdrDisplayPeak, .auto)
        defaults.set("bright", forKey: "plurx.hdrDisplayPeak")
        XCTAssertEqual(SettingsStore(defaults: defaults).hdrDisplayPeak, .auto)
        SettingsStore(defaults: defaults).hdrDisplayPeak = .nits1000
        XCTAssertEqual(defaults.string(forKey: "plurx.hdrDisplayPeak"), "1000")
        XCTAssertEqual(SettingsStore(defaults: defaults).hdrDisplayPeak, .nits1000)
    }

    /// A playback keeps the peak admitted at its first decision, including
    /// "unknown", across later decisions; a changed setting is the next
    /// playback's.
    func testAdmittedDisplayPeakSurvivesASettingChangeDuringThePlayback() {
        func display(_ peak: HDRDisplayPeak) -> DisplayCaps {
            Caps.capsDocument(hevc: true, av1: false, displayHDR: true, dolbyVision: false, displayPeak: peak).display
        }

        // Admitted at 1000, then the viewer picks 4000 or Auto: still 1000.
        let admitted1000 = display(.nits1000)
        for changed in [HDRDisplayPeak.nits4000, .auto] {
            let redecided = display(changed).withPeak(from: admitted1000)
            XCTAssertEqual(redecided.maxNits, 1000)
            XCTAssertEqual(redecided.peakSource, .viewer)
        }

        // Admitted as unknown, then the viewer picks 600: still unknown.
        let admittedUnknown = display(.auto)
        let stillUnknown = display(.nits600).withPeak(from: admittedUnknown)
        XCTAssertNil(stillUnknown.maxNits)
        XCTAssertNil(stillUnknown.peakSource)

        // Nothing admitted yet (first decision, next playback): the setting applies.
        XCTAssertEqual(display(.nits600).withPeak(from: nil), display(.nits600))

        // Other display facts keep refreshing; only the peak is carried.
        let refreshed = DisplayCaps(hdr: false, dolbyVision: false, presentationTarget: PresentationTarget(widthPx: 3840, heightPx: 2160, revision: 2))
            .withPeak(from: admitted1000)
        XCTAssertFalse(refreshed.hdr)
        XCTAssertEqual(refreshed.presentationTarget?.revision, 2)
        XCTAssertEqual(refreshed.maxNits, 1000)
    }

    /// `playbackDecision` reads the peak from the settings the model was built
    /// with, not from standard defaults, and sends exactly that on the wire.
    @MainActor
    func testPlaybackDecisionSendsThePeakOfTheInjectedSettings() async throws {
        let one = try await peakDecision(setting: .nits1000)
        XCTAssertEqual(one.caps.display.maxNits, 1000)
        XCTAssertEqual(one.caps.display.peakSource, .viewer)
        XCTAssertEqual(one.sent["max_nits"] as? Int, 1000)
        XCTAssertEqual(one.sent["peak_source"] as? String, "viewer")

        let auto = try await peakDecision(setting: .auto)
        XCTAssertNil(auto.caps.display.maxNits)
        XCTAssertNil(auto.sent["max_nits"])
        XCTAssertNil(auto.sent["peak_source"])
    }

    /// A playback keeps the peak its first decision admitted: a setting of 1000
    /// does not replace an admitted 600, and an admitted unknown stays unknown.
    @MainActor
    func testPlaybackDecisionKeepsTheAdmittedPeakOverTheSetting() async throws {
        let admitted600 = DisplayCaps(hdr: true, dolbyVision: false, maxNits: 600, peakSource: .viewer)
        let kept = try await peakDecision(setting: .nits1000, admitted: admitted600)
        XCTAssertEqual(kept.caps.display.maxNits, 600)
        XCTAssertEqual(kept.sent["max_nits"] as? Int, 600)
        XCTAssertEqual(kept.sent["peak_source"] as? String, "viewer")

        let admittedUnknown = DisplayCaps(hdr: true, dolbyVision: false)
        let unknown = try await peakDecision(setting: .nits1000, admitted: admittedUnknown)
        XCTAssertNil(unknown.caps.display.maxNits)
        XCTAssertNil(unknown.caps.display.peakSource)
        XCTAssertNil(unknown.sent["max_nits"])
        XCTAssertNil(unknown.sent["peak_source"])
    }

    @MainActor
    func testPlaybackDecisionUsesThePeakCapturedAtPlay() async throws {
        let captured = Caps.snapshot(displayPeak: .nits600)
        let result = try await peakDecision(setting: .nits1000, initialCapabilities: captured)
        XCTAssertEqual(result.caps.display.maxNits, 600)
        XCTAssertEqual(result.sent["max_nits"] as? Int, 600)
    }

    #if os(tvOS)
    func testDisplaySwitchFailureRecognizesTheExternalDisplayErrorInTheChain() {
        let code = AVError.Code.noCompatibleAlternatesForExternalDisplay.rawValue
        let underlying = NSError(domain: AVFoundationErrorDomain, code: code)
        let wrapped = NSError(domain: NSURLErrorDomain, code: -1008, userInfo: [NSUnderlyingErrorKey: underlying])
        XCTAssertTrue(PlayerController.isExternalDisplayFailure(wrapped))
        XCTAssertFalse(PlayerController.isExternalDisplayFailure(NSError(domain: NSURLErrorDomain, code: code)))
        XCTAssertFalse(PlayerController.isExternalDisplayFailure(
            NSError(domain: AVFoundationErrorDomain, code: AVError.Code.decodeFailed.rawValue)
        ))
    }
    #endif

    @MainActor
    func testRetryBeforeFirstDecisionKeepsTheCapabilitiesCapturedAtPlay() async throws {
        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let transport = DecisionCaptureTransport()
        let settings = SettingsStore(defaults: defaults, tokenVault: PeakTestTokenStore(), persistentDomainName: suite)
        settings.hdrDisplayPeak = .nits1000
        let model = AppModel(startServices: false, settings: settings, makeAPI: { _ in
            var api = PlurxAPI(origin: "https://retry.peak.test"); api.testTransport = transport.session; return api
        })
        let controller = PlayerController()
        DecisionCaptureHTTP.bodies = []
        defer {
            controller.stop()
            model.discovery.stop()
            defaults.removePersistentDomain(forName: suite)
            DecisionCaptureHTTP.bodies = []
        }
        controller.start(
            model: model, itemId: 1, fileId: 1, startMs: 60_000, durationMs: 600_000, title: "Title",
            initialCapabilities: Caps.snapshot(displayPeak: .nits600)
        )
        // Activating the audio session has blocked the main thread for 3.7 s on
        // a busy CI simulator, so these waits only bound a hang.
        let firstDeadline = ContinuousClock.now + .seconds(30)
        while !controller.isPlaybackBlocked, ContinuousClock.now < firstDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(controller.isPlaybackBlocked)
        XCTAssertNil(controller.decision)
        controller.retryAfterPlaybackFailure()
        let retryDeadline = ContinuousClock.now + .seconds(30)
        while controller.decision == nil, ContinuousClock.now < retryDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertNotNil(controller.decision)
        let peaks = try DecisionCaptureHTTP.bodies.map { body in
            let json = try XCTUnwrap(JSONSerialization.jsonObject(with: body) as? [String: Any])
            let caps = try XCTUnwrap(json["caps"] as? [String: Any])
            let display = try XCTUnwrap(caps["display"] as? [String: Any])
            return try XCTUnwrap(display["max_nits"] as? Int)
        }
        XCTAssertEqual(peaks, [600, 600])

        let finalProgress = expectation(forNotification: DecisionCaptureHTTP.progressReported, object: nil)
        controller.stop()
        await fulfillment(of: [finalProgress], timeout: 30)
    }

    /// One `playbackDecision` through a stubbed transport; returns the caps it
    /// reports and the `display` object it actually POSTed.
    @MainActor
    private func peakDecision(
        setting: HDRDisplayPeak, admitted: DisplayCaps? = nil,
        initialCapabilities: CapabilitySnapshot? = nil
    ) async throws -> (caps: DeviceCaps, sent: [String: Any]) {
        let suite = "tv.plurx.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [DecisionCaptureHTTP.self]
        let transport = URLSession(configuration: configuration)
        DecisionCaptureHTTP.bodies = []
        defer {
            defaults.removePersistentDomain(forName: suite)
            transport.invalidateAndCancel()
            DecisionCaptureHTTP.bodies = []
        }
        let settings = SettingsStore(defaults: defaults, tokenVault: PeakTestTokenStore(), persistentDomainName: suite)
        settings.hdrDisplayPeak = setting
        let model = AppModel(startServices: false, settings: settings, makeAPI: { _ in
            var api = PlurxAPI(origin: "https://peak.test"); api.testTransport = transport; return api
        })
        defer { model.discovery.stop() }
        let result = try await Caps.PresentationContext.$admittedDisplay.withValue(admitted) {
            try await model.playbackDecision(fileId: 1, initialCapabilities: initialCapabilities)
        }
        let body = try XCTUnwrap(DecisionCaptureHTTP.bodies.first, "the decision request was not sent")
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: body) as? [String: Any])
        let caps = try XCTUnwrap(json["caps"] as? [String: Any])
        return (result.caps, try XCTUnwrap(caps["display"] as? [String: Any]))
    }

    func testAudioSinkClaimFollowsTheRouteAndNeverClaimsPassthrough() throws {
        let hdmi = AVAudioSession.Port.HDMI.rawValue
        let receiver = Caps.audioSinks(route: AudioRouteFacts(outputChannels: 8, port: hdmi), tvOS: false)
        let byCodec = Dictionary(uniqueKeysWithValues: receiver.map { ($0.codec, $0) })
        XCTAssertEqual(byCodec["aac"]?.maxChannels, 8)
        XCTAssertEqual(byCodec["eac3"]?.maxChannels, 8)
        XCTAssertEqual(byCodec["ac3"]?.maxChannels, 6)
        XCTAssertEqual(byCodec["mp3"]?.maxChannels, 2)
        XCTAssertTrue(byCodec["aac"]?.sampleRatesHz.contains(48_000) == true)
        XCTAssertTrue(byCodec["eac3"]?.sampleRatesHz.contains(48_000) == true)
        // AVPlayer decodes AC-3/E-AC-3 itself and sends LPCM or Dolby MAT, so
        // even a multichannel HDMI receiver is never a passthrough claim.
        XCTAssertEqual(byCodec["flac"]?.maxChannels, 8)
        XCTAssertEqual(byCodec["flac"]?.sampleRatesHz.contains(48_000), true)
        let ceilings = ["ac3": 6, "flac": 8, "mp3": 2]
        for sink in receiver {
            XCTAssertEqual(sink.evidence,
                           AudioSinkEvidence(decode: true, offload: false, passthrough: false,
                                             objects: false, decodeMaxChannels: ceilings[sink.codec],
                                             losslessEncodeLayouts: sink.codec == "flac" ? ["5.1(side)", "7.1"] : nil),
                           sink.codec)
            XCTAssertFalse(sink.passthrough, sink.codec)
            XCTAssertEqual(sink.passthrough, sink.evidence?.passthrough, sink.codec)
        }

        // Every build declares the server's lossless FLAC re-encode tested,
        // only at the two layouts the receipts cover; no other codec does.
        let tv = Caps.audioSinks(route: AudioRouteFacts(outputChannels: 8, port: hdmi), tvOS: true)
        XCTAssertEqual(tv.filter { $0.evidence?.losslessEncodeLayouts != nil }.map(\.codec), ["flac"])
        XCTAssertEqual(tv.first { $0.codec == "flac" }?.evidence?.losslessEncodeLayouts, ["5.1(side)", "7.1"])
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        let wire = try XCTUnwrap(JSONSerialization.jsonObject(
            with: encoder.encode(tv.first { $0.codec == "flac" }!)) as? [String: Any])
        XCTAssertEqual((wire["evidence"] as? [String: Any])?["lossless_encode_layouts"] as? [String], ["5.1(side)", "7.1"])

        // Only tvOS declares the object render, on its own 7.1.4 PCM sink,
        // which follows the route past FLAC's 8 channels up to 16.
        XCTAssertEqual(tv.filter { $0.evidence?.objectRenderLayouts != nil }.map(\.codec), ["pcm_s24le"])
        XCTAssertNil(receiver.first { $0.codec == "pcm_s24le" })
        let heights = Caps.audioSinks(route: AudioRouteFacts(outputChannels: 32, port: hdmi), tvOS: true)
        let pcm = try XCTUnwrap(heights.first { $0.codec == "pcm_s24le" })
        XCTAssertEqual(pcm.maxChannels, 16)
        XCTAssertEqual(pcm.sampleRatesHz, [48_000])
        XCTAssertEqual(pcm.evidence, AudioSinkEvidence(
            decode: true, offload: false, passthrough: false, objects: false,
            decodeMaxChannels: 16, objectRenderLayouts: ["7.1.4"]))
        XCTAssertEqual(tv.first { $0.codec == "pcm_s24le" }?.maxChannels, 8)
        let pcmWire = try XCTUnwrap(JSONSerialization.jsonObject(with: encoder.encode(pcm)) as? [String: Any])
        XCTAssertEqual((pcmWire["evidence"] as? [String: Any])?["object_render_layouts"] as? [String], ["7.1.4"])

        // Objects ride E-AC-3 only, and only when the route reports spatial
        // rendering.
        let spatial = Caps.audioSinks(route: AudioRouteFacts(outputChannels: 8, port: hdmi, spatial: true))
        XCTAssertEqual(spatial.filter { $0.evidence?.objects == true }.map(\.codec), ["eac3"])

        // Headphones, AirPlay and a phone speaker; an unreadable route floors
        // at stereo, never a guessed surround claim.
        for channels in [2, 1, 0] {
            let route = Caps.audioSinks(route: AudioRouteFacts(outputChannels: channels), tvOS: false)
            for sink in route {
                XCTAssertEqual(sink.evidence?.decodeMaxChannels, ceilings[sink.codec], sink.codec)
            }
            // The player folds the lossless surround sound to this output itself.
            XCTAssertEqual(route.first { $0.codec == "flac" }?.evidence?.losslessEncodeLayouts, ["5.1(side)", "7.1"])
            XCTAssertTrue(route.allSatisfy { $0.maxChannels == 2 && !$0.passthrough }, "\(channels)")
        }
        XCTAssertEqual(
            Caps.audioSinks(route: AudioRouteFacts(outputChannels: 16, port: hdmi))
                .first { $0.codec == "aac" }?.maxChannels,
            8
        )
    }

    /// The versioned spelling the server validates (caps.rs
    /// `validate_audio_sink_evidence`): `audio_sink_version: 2`, evidence on
    /// every entry, at least one way to reproduce each codec, the legacy flag
    /// equal to `evidence.passthrough`, objects only for truehd/eac3/dts.
    func testAudioSinkClaimIsSpelledAsTheVersionedEvidenceClaim() throws {
        let document = Caps.capsDocument(
            hevc: true, av1: false, displayHDR: false, dolbyVision: false,
            audioRoute: AudioRouteFacts(outputChannels: 6, port: AVAudioSession.Port.HDMI.rawValue, spatial: true)
        )
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(document)) as? [String: Any]
        )
        XCTAssertEqual(json["audio_sink_version"] as? Int, 2)
        let sinks = try XCTUnwrap(json["audio_sinks"] as? [[String: Any]])
        XCTAssertEqual(sinks.map { $0["codec"] as? String },
                       ["aac", "ac3", "eac3", "alac", "flac", "mp3"] + (Caps.isTVOS ? ["pcm_s24le"] : []))
        XCTAssertEqual(sinks.first?["max_channels"] as? Int, 6)
        XCTAssertNotNil(sinks.first?["sample_rates_hz"] as? [Int])
        for sink in sinks {
            let codec = try XCTUnwrap(sink["codec"] as? String)
            var fields = try XCTUnwrap(sink["evidence"] as? [String: Any], codec)
            let ceiling = ["ac3": 6, "flac": 8, "mp3": 2, "pcm_s24le": 16][codec]
            XCTAssertEqual(fields.removeValue(forKey: "decode_max_channels") as? Int, ceiling, codec)
            // Both platforms declare the FLAC receipt layouts (caps.rs requires a
            // decoded flac or alac sink for them); nothing else declares one.
            XCTAssertEqual(fields.removeValue(forKey: "lossless_encode_layouts") as? [String],
                           codec == "flac" ? ["5.1(side)", "7.1"] : nil, codec)
            // caps.rs requires a decoded pcm_s24le sink of 12+ channels.
            XCTAssertEqual(fields.removeValue(forKey: "object_render_layouts") as? [String],
                           codec == "pcm_s24le" ? ["7.1.4"] : nil, codec)
            let evidence = try XCTUnwrap(fields as? [String: Bool], codec)
            XCTAssertEqual(Set(evidence.keys), ["decode", "offload", "passthrough", "objects"], codec)
            XCTAssertTrue(evidence["decode"] == true || evidence["offload"] == true
                          || evidence["passthrough"] == true, codec)
            XCTAssertEqual(sink["passthrough"] as? Bool, evidence["passthrough"], codec)
            if evidence["objects"] == true {
                XCTAssertTrue(["truehd", "eac3", "dts"].contains(codec), codec)
            }
        }
        XCTAssertEqual(sinks.first { $0["codec"] as? String == "eac3" }
            .flatMap { ($0["evidence"] as? [String: Bool])?["objects"] }, true)

        // No route means the legacy contract: no claim, no version, no bytes.
        let legacy = Caps.capsDocument(hevc: true, av1: false, displayHDR: false, dolbyVision: false)
        XCTAssertTrue(legacy.audioSinks.isEmpty)
        XCTAssertNil(legacy.audioSinkVersion)
        let legacyJSON = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(legacy)) as? [String: Any]
        )
        XCTAssertNil(legacyJSON["audio_sink_version"])
    }

    func testDeviceAudioOutputNamesThePortChannelsAndSpatialOnlyWhenReported() {
        let route = AudioRouteFacts(outputChannels: 8, port: AVAudioSession.Port.HDMI.rawValue, spatial: true)
        let claim = Caps.audioSinks(route: route)
        XCTAssertEqual(route.outputText(channels: 2, sampleRate: 48_000), "HDMI · 2 ch · 48000 Hz · Spatial enabled")
        XCTAssertEqual(route.outputText(channels: 6, sampleRate: 44_100), "HDMI · 6 ch · 44100 Hz · Spatial enabled")
        XCTAssertEqual(claim, Caps.audioSinks(route: route))
        XCTAssertEqual(claim.first { $0.codec == "eac3" }?.maxChannels, 8)
        let speaker = AudioRouteFacts(outputChannels: 2, port: AVAudioSession.Port.builtInSpeaker.rawValue)
        XCTAssertEqual(speaker.outputText(channels: 0, sampleRate: .nan), "Built-in speaker")
        XCTAssertEqual(AudioRouteFacts(outputChannels: 0).outputText(channels: 2, sampleRate: 48_000), "No output")
    }

    func testDeliveryRequiresHLSDecodesAndDefaultsForOldResponses() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let required = try decoder.decode(
            Delivery.self,
            from: Data(#"{"mode":"remux","requires_hls":true}"#.utf8)
        )
        XCTAssertEqual(required.requiresHls, true)

        let legacy = try decoder.decode(
            Delivery.self,
            from: Data(#"{"mode":"remux"}"#.utf8)
        )
        XCTAssertNil(legacy.requiresHls)
    }

    func testDecisionPostFallsBackOnlyForTheMixedFleetStatuses() {
        let legacy = Caps.capsDocument(
            hevc: false, av1: false, displayHDR: false, dolbyVision: false
        )
        let constrained = Caps.capsDocument(
            hevc: true, av1: false, displayHDR: false, dolbyVision: false
        )
        XCTAssertTrue(PlurxAPI.shouldFallBackToLegacyDecision(after: APIError.http(400), caps: legacy))
        XCTAssertTrue(PlurxAPI.shouldFallBackToLegacyDecision(after: APIError.http(404), caps: legacy))
        XCTAssertTrue(PlurxAPI.shouldFallBackToLegacyDecision(after: APIError.http(405), caps: legacy))
        XCTAssertFalse(PlurxAPI.shouldFallBackToLegacyDecision(after: APIError.http(401), caps: legacy))
        XCTAssertFalse(PlurxAPI.shouldFallBackToLegacyDecision(after: APIError.http(500), caps: legacy))
        XCTAssertFalse(PlurxAPI.shouldFallBackToLegacyDecision(
            after: APIError.transport("offline"), caps: legacy
        ))
        for status in [400, 404, 405] {
            XCTAssertFalse(PlurxAPI.shouldFallBackToLegacyDecision(
                after: APIError.http(status), caps: constrained
            ), "a non-null sample-entry constraint must never be erased")
        }
        XCTAssertFalse(PlurxAPI.shouldFallBackToLegacyDecision(
            after: APIError.refused(
                status: 400, code: "invalid_capabilities", message: "invalid", positionMs: nil
            ),
            caps: legacy
        ))
    }

    func testSessionCreateCarriesTheCapabilitiesDocument() throws {
        let request = CreateSessionRequest(
            playbackId: "player-caps-v2",
            caps: Caps.capsDocument(
                hevc: true,
                av1: false,
                displayHDR: true,
                dolbyVision: false
            )
        )
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(request)) as? [String: Any]
        )
        let caps = try XCTUnwrap(json["caps"] as? [String: Any])
        XCTAssertEqual(caps["v"] as? Int, 2)
        XCTAssertEqual(caps["progressive_hevc_sample_entries"] as? [String], ["hvc1"])
        XCTAssertEqual((caps["display"] as? [String: Any])?["dolby_vision"] as? Bool, false)
    }

    func testSessionCreateRequestsHDR10OnlyForAnActualHDR10Transcode() throws {
        XCTAssertEqual(
            PlayerController.sessionHDR10Request(
                copy: false,
                deliveredRange: "HDR10",
                forcesSDR: false
            ),
            true
        )
        XCTAssertNil(PlayerController.sessionHDR10Request(
            copy: false,
            deliveredRange: "sdr",
            forcesSDR: false
        ))
        XCTAssertNil(PlayerController.sessionHDR10Request(
            copy: true,
            deliveredRange: "hdr10",
            forcesSDR: false
        ), "a copy create must not repeat a transcode-only HDR10 request")
        XCTAssertNil(PlayerController.sessionHDR10Request(
            copy: false,
            deliveredRange: "hdr10",
            forcesSDR: true
        ))

        let request = CreateSessionRequest(
            playbackId: "player-hdr10",
            hdr10: true,
            caps: Caps.capsDocument(
                hevc: true,
                av1: false,
                displayHDR: true,
                dolbyVision: false
            )
        )
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(request)) as? [String: Any]
        )
        XCTAssertEqual(json["hdr10"] as? Bool, true)
        XCTAssertNotNil(json["caps"])
    }

    func testCompatibilityRescueAndBurnNeverRepeatTheReplacedHDR10Plan() {
        for fallback in ["direct rescue", "remux rescue", "subtitle burn"] {
            XCTAssertNil(PlayerController.sessionHDR10Request(
                copy: false,
                deliveredRange: "hdr10",
                forcesSDR: true
            ), fallback)
        }
    }

    func testManualQualityTranscodePreservesDirectOrRemuxHDR10Decision() {
        // A selected height makes either original decision a non-copy create;
        // `/decision` is not repeated before this session request.
        for originalMode in ["direct", "remux"] {
            XCTAssertEqual(PlayerController.sessionHDR10Request(
                copy: false,
                deliveredRange: "hdr10",
                forcesSDR: false
            ), true, originalMode)
        }
    }

    func testPictureInPictureCommandStartsStopsAndWaitsForAvailability() {
        XCTAssertEqual(
            PictureInPictureController.command(isActive: false, isPossible: true),
            .start
        )
        XCTAssertEqual(
            PictureInPictureController.command(isActive: true, isPossible: false),
            .stop
        )
        XCTAssertEqual(
            PictureInPictureController.command(isActive: false, isPossible: false),
            .unavailable
        )
    }

    func testPictureInPictureUnavailablePathsStayReachable() {
        let waiting = PictureInPictureController.controlState(
            isSupported: true,
            isActive: false,
            isPossible: false,
            hasAttachedController: true
        )
        XCTAssertTrue(waiting.isButtonEnabled)
        XCTAssertEqual(waiting.command, .unavailable)
        XCTAssertEqual(waiting.messageOnTap, "Picture in Picture isn't ready yet.")

        let detachedWithStaleAvailability = PictureInPictureController.controlState(
            isSupported: true,
            isActive: false,
            isPossible: true,
            hasAttachedController: false
        )
        XCTAssertTrue(detachedWithStaleAvailability.isButtonEnabled)
        XCTAssertEqual(detachedWithStaleAvailability.command, .unavailable)
        XCTAssertEqual(
            detachedWithStaleAvailability.messageOnTap,
            "Picture in Picture isn't ready yet."
        )

        XCTAssertEqual(
            PlayerController.pictureInPictureUnavailableNotice(pgsOverlayIsActive: true),
            PlayerController.pgsOverlayExternalPlaybackNotice
        )
    }

    @MainActor
    func testPictureInPictureUnavailableMessageExpiresWithoutClearingARealFailure() async {
        let pictureInPicture = PictureInPictureController()

        pictureInPicture.showUnavailableMessage(
            "Picture in Picture isn't ready yet.",
            duration: .milliseconds(10)
        )
        XCTAssertEqual(
            pictureInPicture.errorMessage,
            "Picture in Picture isn't ready yet."
        )

        // A busy machine can run the expiry late; only its never running is a failure.
        for _ in 0..<1_000 where pictureInPicture.errorMessage != nil {
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertNil(pictureInPicture.errorMessage)

        pictureInPicture.showUnavailableMessage(
            "Picture in Picture isn't ready yet.",
            duration: .milliseconds(10)
        )
        pictureInPicture.showPersistentErrorMessage("AVKit failed to start PiP")

        try? await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(pictureInPicture.errorMessage, "AVKit failed to start PiP")
    }

    func testPGSOverlayRequiresConcreteMatchingTrack() {
        XCTAssertFalse(PlayerController.isPGSOverlayActive(
            overlayTrackIndex: nil,
            selectedSubtitle: nil
        ))
        XCTAssertFalse(PlayerController.isPGSOverlayActive(
            overlayTrackIndex: 4,
            selectedSubtitle: nil
        ))
        XCTAssertFalse(PlayerController.isPGSOverlayActive(
            overlayTrackIndex: 4,
            selectedSubtitle: 5
        ))
        XCTAssertTrue(PlayerController.isPGSOverlayActive(
            overlayTrackIndex: 4,
            selectedSubtitle: 4
        ))
    }

    func testPGSOverlayDisablesManualAndAutomaticPictureInPicture() {
        XCTAssertTrue(PlayerSurface.shouldAllowPictureInPicture(
            isTearingDown: false,
            pgsOverlayIsActive: false
        ))
        XCTAssertFalse(PlayerSurface.shouldAllowPictureInPicture(
            isTearingDown: false,
            pgsOverlayIsActive: true
        ))
        XCTAssertFalse(PlayerSurface.shouldAllowPictureInPicture(
            isTearingDown: true,
            pgsOverlayIsActive: false
        ))
    }

    /// `selectSubtitle` publishes the selection and awaits the control
    /// intent before `applySubtitleSelection` installs the overlay or the
    /// reopen sets `activeBurnedSubtitle`. The intent's mode therefore has to
    /// come from the selected track's route, with the applied presentation
    /// still describing the previous choice. A PGS overlay reported as
    /// `native` there is refused by the server ("the selected subtitle
    /// requires burn-in") and the viewer is told it could not be prepared.
    @MainActor
    func testPendingSubtitleSelectionReportsTheSelectedTracksRouteNotTheAppliedOne() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: "Text",
                default: false, forced: false, text: true
            ),
            SubtitleTrack(
                index: 1, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false, native: false, overlay: "pgs-v1"
            ),
            SubtitleTrack(
                index: 2, codec: "ass", language: "eng", title: "Styled",
                default: false, forced: false, text: true, native: false
            ),
            SubtitleTrack(
                index: 3, codec: "hdmv_pgs_subtitle", language: "eng", title: "PGS",
                default: false, forced: false, text: false, native: false, overlay: "pgs-v2"
            ),
        ]
        func mode(_ selected: Int?) -> SubtitleMode {
            PlayerController.subtitleIntentMode(selected: selected, tracks: tracks)
        }

        // The state the intent is reported in: the selection is published,
        // nothing about it is applied yet (no overlay track, no burn).
        XCTAssertFalse(PlayerController.isPGSOverlayActive(overlayTrackIndex: nil, selectedSubtitle: 1))
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 1, tracks: tracks, activeBurn: nil, isDirectPlayback: false, activeOverlay: nil
            ),
            .bitmapOverlay
        )
        XCTAssertEqual(mode(1), .overlay, "a recognised PGS overlay stays on the current item")

        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 2, tracks: tracks, activeBurn: nil, isDirectPlayback: false, activeOverlay: nil
            ),
            .reopen
        )
        XCTAssertEqual(PlayerController.sessionSubtitleFields(selected: 2, tracks: tracks).burn, 2)
        XCTAssertEqual(mode(2), .burn, "the reopen it leads to burns, so its intent must say so")

        // Leaving a burn: `activeBurnedSubtitle` still names the old track
        // until the reopen attaches, but the intent is the new choice.
        XCTAssertEqual(mode(0), .native)
        XCTAssertEqual(mode(nil), .off)

        // An overlay protocol this client does not speak keeps the burn route.
        XCTAssertEqual(mode(3), .burn)
    }

    /// A prepared successor is the session that plays after its commit, so
    /// its burn replaces the incumbent's, as `open()` does for its own create.
    func testPreparedCommitAdoptsTheSuccessorsBurn() throws {
        let source = try String(contentsOf: URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().appendingPathComponent("../Sources/PlayerController.swift")
            .standardizedFileURL, encoding: .utf8)
        let commit = try XCTUnwrap(source.range(of: "func commitPreparedSuccessor("))
        let body = source[commit.upperBound...]
        let session = try XCTUnwrap(body.range(of: "sessionId = action.sessionId"))
        let burn = try XCTUnwrap(body.range(of: "activeBurnedSubtitle = action.effectiveSelection.subtitleBurn"))
        XCTAssertLessThan(session.lowerBound, burn.lowerBound)
        let end = try XCTUnwrap(body.range(of: "\n    func "))
        XCTAssertLessThan(burn.lowerBound, end.lowerBound, "adopted inside the commit itself")
    }

    func testPGSOverlayMenuDistinguishesOverlayFromBurnIn() {
        let overlay = SubtitleTrack(
            index: 0,
            codec: "hdmv_pgs_subtitle",
            language: "eng",
            title: "PGS",
            default: false,
            forced: false,
            text: false,
            native: false,
            overlay: "pgs-v1"
        )
        let unknownOverlay = SubtitleTrack(
            index: 1,
            codec: "hdmv_pgs_subtitle",
            language: "eng",
            title: "PGS",
            default: false,
            forced: false,
            text: false,
            native: false,
            overlay: "pgs-v2"
        )

        XCTAssertEqual(
            PlayerView.subtitleLabel(overlay),
            "PGS  English  HDMV_PGS_SUBTITLE  Overlay"
        )
        XCTAssertFalse(PlayerView.subtitleLabel(overlay).contains("Burn-in"))
        XCTAssertEqual(
            PlayerView.subtitleLabel(unknownOverlay),
            "PGS  English  HDMV_PGS_SUBTITLE  Burn-in",
            "an unknown overlay protocol must retain the established burn/refusal route"
        )
    }

    func testAppDeclaresBackgroundAudioForPictureInPicture() {
        let modes = Bundle.main.object(forInfoDictionaryKey: "UIBackgroundModes") as? [String] ?? []
        XCTAssertTrue(modes.contains("audio"))
    }

    func testCopySessionCanPreserveNegotiatedDolbyVision() throws {
        let request = CreateSessionRequest(
            playbackId: "player-dv",
            copy: true,
            aac: false,
            preserveDolbyVision: true
        )
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(request)) as? [String: Any]
        )

        XCTAssertEqual(json["preserve_dolby_vision"] as? Bool, true)
    }

    func testPlayContextKeepsTheServerDurationForProgressReporting() {
        let context = PlayContext(itemId: 7, fileId: 11, startMs: 3_000,
                                  durationMs: 7_200_000, title: "Feature",
                                  overview: "A precise description.")

        XCTAssertEqual(context.durationMs, 7_200_000)
        XCTAssertEqual(context.overview, "A precise description.")
    }

    func testToneMappingPillRequiresActiveProcessingEvidence() {
        let generation = "11111111-1111-4111-8111-111111111111"
        let report = EffectiveProcessingReport(generation: generation, hdr10Enhanced: true,
            felContributed: false, appliedOperations: ["DisplayTargetMapping:600"])
        func pills(_ peak: Int? = nil, _ source: String? = nil,
                   _ processing: EffectiveProcessingReport? = nil, _ active: String? = nil,
                   toneMapped: Bool? = nil) -> [PlayerMetadataBadge] {
            PlayerView.playbackBadges(source: nil, audio: nil, delivered: "hdr10",
                effectiveProcessing: processing, activeGeneration: active,
                toneMapped: toneMapped, toneMapPeakNits: peak,
                toneMapPeakSource: source).filter { $0.kind == .toneMapping }
        }
        XCTAssertTrue(pills().isEmpty)
        XCTAssertTrue(pills(0, "cll").isEmpty)
        XCTAssertTrue(pills(1000, "unknown").isEmpty)
        XCTAssertEqual(pills(1000, "cll").map(\.mark), ["Tone mapping"])
        XCTAssertEqual(pills(toneMapped: true).map(\.mark), ["Tone mapping"])
        XCTAssertTrue(pills(1000, "cll", toneMapped: false).isEmpty)
        XCTAssertEqual(pills(nil, nil, report, generation, toneMapped: false).count, 1)
        XCTAssertEqual(pills(nil, nil, report, generation).map(\.accessibilityLabel), ["Cinema tone mapping active"])
        XCTAssertTrue(pills(nil, nil, report, "22222222-2222-4222-8222-222222222222").isEmpty)
        let enhancementOnly = EffectiveProcessingReport(generation: generation, hdr10Enhanced: true,
            felContributed: true, appliedOperations: ["PolynomialReshape"])
        XCTAssertTrue(pills(nil, nil, enhancementOnly, generation).isEmpty)
        XCTAssertEqual(pills(1000, "default", report, generation).count, 1)
        let sdr = EffectiveProcessingReport(generation: generation, hdr10Enhanced: false,
            felContributed: false, appliedOperations: ["Bt709Gamma24Conversion", "DisplayTargetMapping:100"], sdrProcessed: true)
        XCTAssertTrue(PlayerView.toneMappingActive(peakNits: nil, peakSource: nil,
            effectiveProcessing: sdr, activeGeneration: generation, delivered: "sdr"))
    }

    func testPlayerFactsSurfaceUsefulSourceInformation() {
        let source = SourceSummary(
            container: nil,
            videoCodec: "hevc",
            videoProfile: nil,
            width: nil,
            height: 2160,
            bitDepth: nil,
            hdr: nil,
            hdrFormat: "Dolby Vision · Profile 8",
            bitrate: nil,
            durationMs: nil
        )
        let audio = AudioTrack(
            index: 0,
            codec: "eac3",
            channels: 6,
            language: "eng",
            title: nil,
            default: true
        )

        XCTAssertEqual(
            PlayerView.playbackFacts(source: source, audio: audio),
            ["2160p", "Dolby Vision · Profile 8", "Dolby Digital Plus 5.1"]
        )
        XCTAssertEqual(
            PlayerView.playbackBadges(source: source, audio: audio).map(\.mark),
            ["2160P", "DV P8", "DD+ 5.1"]
        )
        XCTAssertEqual(
            PlayerView.playbackBadges(source: source, audio: audio).map(\.kind),
            [.resolution, .dynamicRange, .audio]
        )
        XCTAssertEqual(
            PlayerView.playbackBadges(source: source, audio: audio).map(\.tone),
            [.resolution, .dolbyVision, .audio]
        )
        #if os(tvOS)
        // The pills stay on the TV player, at a ten-foot size (Paul's ruling:
        // the information they carry must remain).
        XCTAssertEqual(PlayerMetadataBadgeMetrics.rowSpacing, 10)
        XCTAssertEqual(PlayerMetadataBadgeMetrics.horizontalPadding, 16)
        XCTAssertEqual(PlayerMetadataBadgeMetrics.verticalPadding, 9)
        XCTAssertEqual(PlayerMetadataBadgeMetrics.fontSize, 22)
        XCTAssertEqual(PlayerMetadataBadgeMetrics.iconSize, 24)
        XCTAssertEqual(PlayerMetadataBadgeMetrics.fontDesign, .default)
        #else
        XCTAssertLessThanOrEqual(PlayerMetadataBadgeMetrics.rowSpacing, 6)
        XCTAssertLessThanOrEqual(PlayerMetadataBadgeMetrics.horizontalPadding, 6)
        XCTAssertLessThanOrEqual(PlayerMetadataBadgeMetrics.verticalPadding, 2)
        #endif

        // Resolution tiers use both edges, so orientation ordering cannot turn
        // 1080p into 1920p and cropped scope masters retain their 4K tier.
        var orientationOrderedSource = source
        orientationOrderedSource.width = 1080
        orientationOrderedSource.height = 1920
        orientationOrderedSource.hdrFormat = nil
        XCTAssertEqual(
            PlayerView.playbackFacts(source: orientationOrderedSource, audio: nil),
            ["1080p"]
        )
        var scope4KSource = source
        scope4KSource.width = 3840
        scope4KSource.height = 1608
        scope4KSource.hdrFormat = nil
        XCTAssertEqual(
            PlayerView.playbackFacts(source: scope4KSource, audio: nil),
            ["2160p"]
        )

        XCTAssertEqual(PlayerView.playbackResolutionLabel(width: nil, height: 1_440), "1440p")
        XCTAssertEqual(PlayerView.playbackResolutionLabel(width: 720, height: 480), "480p")
        XCTAssertNil(PlayerView.playbackResolutionLabel(width: nil, height: nil))

        var mono = audio
        mono.channels = 1
        XCTAssertEqual(PlayerView.soundLabel(mono)?.mark, "DD+ MONO")
        XCTAssertEqual(
            PlayerView.soundLabel(mono)?.accessibilityLabel,
            "Dolby Digital Plus Mono"
        )
        var sixPointOne = audio
        sixPointOne.channels = 7
        XCTAssertEqual(PlayerView.soundLabel(sixPointOne)?.mark, "DD+ 6.1")
    }

    /// The three states of MEDIA-BADGES-PLAN §2.3 on one DV Profile 8 remux.
    /// The badge text always starts from what the *file* carries — that claim
    /// stays true either way — and the arrow says what is actually reaching the
    /// screen. Nothing here is allowed to influence a decision or a session
    /// request: this whole function is a readout.
    func testDynamicRangeBadgeNamesWhatIsDeliveredNotOnlyWhatTheFileCarries() throws {
        let dolbyVision = SourceSummary(
            container: "mkv", videoCodec: "hevc", videoProfile: nil,
            width: 3_840, height: 2_160, bitDepth: 10,
            hdr: "dolby_vision", hdrFormat: "Dolby Vision · Profile 8 (HDR10-compatible)",
            bitrate: nil, durationMs: nil
        )

        func badge(_ delivered: String?, displayHDR: Bool = true) throws -> PlayerMetadataBadge {
            try XCTUnwrap(PlayerView.dynamicRangeBadge(
                hdr: dolbyVision.hdr,
                hdrFormat: dolbyVision.hdrFormat,
                delivered: delivered,
                displayHDR: displayHDR
            ))
        }

        // Source-only: no session yet, or a server too old to report. Exactly
        // the rich source chip the web player draws.
        let sourceOnly = try badge(nil)
        XCTAssertEqual(sourceOnly.mark, "DV P8")
        XCTAssertEqual(sourceOnly.tone, .dolbyVision)
        XCTAssertFalse(sourceOnly.dimmed)

        // Lit: the copy session kept the RPUs and the display can show them.
        let lit = try badge("dolby_vision")
        XCTAssertEqual(lit.mark, "DV P8")
        XCTAssertEqual(
            lit.accessibilityLabel,
            "Dolby Vision · Profile 8 (HDR10-compatible)"
        )
        XCTAssertFalse(lit.dimmed)

        // Downgraded by the server: an unclaimed profile takes the strip path,
        // which delivers the compatible HDR10 base.
        let stripped = try badge("hdr10")
        XCTAssertEqual(stripped.mark, "DV P8")
        XCTAssertEqual(stripped.renderedMark, "HDR10")
        XCTAssertEqual(stripped.displayMark, "DV P8 → HDR10")
        XCTAssertEqual(stripped.accessibilityLabel, "Dolby Vision, playing as HDR10")
        XCTAssertTrue(stripped.dimmed, "only the unavailable DV half is subdued")

        // Downgraded by the transcode: a burn or a picked rung is H.264 8-bit.
        let transcoded = try badge("sdr")
        XCTAssertEqual(transcoded.displayMark, "DV P8 → SDR")
        XCTAssertTrue(transcoded.dimmed)

        // Downgraded by the display: delivered bits are necessary, not
        // sufficient. This is the whole of what the client is allowed to know
        // about rendering — no headroom polling, no variant introspection.
        let sdrPanel = try badge("dolby_vision", displayHDR: false)
        XCTAssertEqual(sdrPanel.displayMark, "DV P8 → SDR")
        XCTAssertTrue(sdrPanel.dimmed)

        // A plain HDR10 source keeps the terse base mark and reports its own
        // losses; an SDR source has no grade to report on at all.
        let hdr10 = try XCTUnwrap(PlayerView.dynamicRangeBadge(
            hdr: "hdr10", hdrFormat: "HDR10", delivered: "sdr", displayHDR: true
        ))
        XCTAssertEqual(hdr10.displayMark, "HDR10 → SDR")
        XCTAssertEqual(hdr10.accessibilityLabel, "HDR10, playing as SDR")
        XCTAssertEqual(hdr10.tone, .hdr)
        XCTAssertNil(PlayerView.dynamicRangeBadge(
            hdr: nil, hdrFormat: nil, delivered: "sdr", displayHDR: true
        ))
    }

    /// Atmos and DTS:X marks are the server's probe fact, never the title.
    func testObjectAudioMarksComeFromTheProbeFactAndNeverTheTitle() {
        func mark(_ codec: String, title: String?, objects: String?) -> String? {
            PlayerView.soundLabel(AudioTrack(index: 0, codec: codec, channels: 8, language: "eng", title: title,
                                             default: true, objectAudio: objects))?.mark
        }
        XCTAssertEqual(mark("truehd", title: nil, objects: "truehd_atmos"), "ATMOS 7.1")
        XCTAssertEqual(mark("eac3", title: nil, objects: "eac3_joc"), "ATMOS 7.1")
        XCTAssertEqual(mark("dts", title: nil, objects: "dts_x"), "DTS:X 7.1")
        XCTAssertEqual(mark("dts", title: "Dolby Atmos", objects: "none"), "DTS 7.1")
        XCTAssertEqual(mark("truehd", title: "Atmos", objects: nil), "TRUEHD 7.1")
    }

    /// The badge row as a whole: the dynamic-range chip is the only one this
    /// pass may touch. Resolution and audio stay source-only by design
    /// (MEDIA-BADGES-PLAN §9), and the defaulted arguments keep every
    /// pre-existing caller on the source-only path.
    func testDeliveredRangeChangesOnlyTheDynamicRangeBadge() {
        let source = SourceSummary(
            container: nil, videoCodec: "hevc", videoProfile: nil,
            width: nil, height: 2_160, bitDepth: nil,
            hdr: nil, hdrFormat: "Dolby Vision · Profile 7 (HDR10-compatible)",
            bitrate: nil, durationMs: nil
        )
        let audio = AudioTrack(
            index: 0, codec: "truehd", channels: 8,
            language: "eng", title: "English", default: true, objectAudio: "truehd_atmos"
        )

        XCTAssertEqual(
            PlayerView.playbackBadges(source: source, audio: audio).map(\.mark),
            ["2160P", "DV P7", "ATMOS 7.1"]
        )
        let downgraded = PlayerView.playbackBadges(
            source: source, audio: audio, delivered: "sdr", displayHDR: true
        )
        XCTAssertEqual(
            downgraded.map(\.displayMark),
            ["2160P", "DV P7 → SDR", "ATMOS 7.1"]
        )
        XCTAssertEqual(downgraded.map(\.dimmed), [false, true, false])
        XCTAssertEqual(
            downgraded.map(\.tone),
            [.resolution, .dolbyVision, .audio]
        )
        XCTAssertLessThanOrEqual(PlayerMetadataBadgeMetrics.dimmedOpacity, 0.5)
        XCTAssertGreaterThan(PlayerMetadataBadgeMetrics.dimmedOpacity, 0.2)
    }

    func testInitialHlsSessionCarriesTheDecisionsAudioTrack() {
        XCTAssertEqual(
            PlayerController.sessionAudioIndex(explicit: nil, plan: nil, selected: 2),
            2,
            "cold start must carry the track whose checkmark the decision supplied"
        )
        XCTAssertEqual(
            PlayerController.sessionAudioIndex(explicit: 3, plan: nil, selected: 2),
            3,
            "a viewer's manual selection must still win on a reopen"
        )
        XCTAssertNil(PlayerController.sessionAudioIndex(explicit: nil, plan: nil, selected: nil))
    }

    /// The playback-info panel says the same thing in a sentence, and prefers
    /// the server's own reason over anything the client could invent.
    func testDynamicRangePanelRowExplainsWhyTheGradeChanged() {
        let source = SourceSummary(
            container: nil, videoCodec: "hevc", videoProfile: nil,
            width: 3_840, height: 2_160, bitDepth: 10,
            hdr: "dolby_vision", hdrFormat: "Dolby Vision · Profile 7 (HDR10-compatible)",
            bitrate: nil, durationMs: nil
        )
        let reason = "Dolby Vision metadata removed for this device; compatible HDR base kept"

        XCTAssertEqual(
            PlayerView.dynamicRangeSummary(
                source: source, delivered: "dolby_vision",
                displayHDR: true, reasons: [reason]
            ),
            "Dolby Vision (delivered)"
        )
        XCTAssertEqual(
            PlayerView.dynamicRangeSummary(
                source: source, delivered: "hdr10", displayHDR: true, reasons: [reason]
            ),
            "HDR10 — \(reason)"
        )
        XCTAssertEqual(
            PlayerView.dynamicRangeSummary(
                source: source, delivered: "dolby_vision", displayHDR: false, reasons: [reason]
            ),
            "SDR — this display is not HDR"
        )
        XCTAssertEqual(
            PlayerView.dynamicRangeSummary(
                source: source, delivered: "sdr", displayHDR: true, reasons: ["Container not supported"]
            ),
            "SDR — tone-mapped from Dolby Vision"
        )
        // No session and no report: the rich source label, and nothing invented.
        XCTAssertEqual(
            PlayerView.dynamicRangeSummary(
                source: source, delivered: nil, displayHDR: true, reasons: nil
            ),
            "Dolby Vision · Profile 7 (HDR10-compatible)"
        )
        XCTAssertNil(PlayerView.dynamicRangeSummary(
            source: nil, delivered: nil, displayHDR: true, reasons: nil
        ))
    }

    func testRefitPlaybackReportKeepsFittedGainAndIdentityReasonDistinct() throws {
        XCTAssertEqual(PlayerPlaybackInfoSource.refitNote,
            "Held-out squared code error removed by the served mapping, relative to identity curves. A display may ignore this mapping.")
        let decoder = JSONDecoder()
        let fitted = try decoder.decode(DolbyVisionRefitPlaybackReport.self,
            from: Data(#"{"state":"fitted","gain":0.542}"#.utf8))
        XCTAssertEqual(fitted.label, "fitted, −54.2%")
        let identity = try decoder.decode(DolbyVisionRefitPlaybackReport.self,
            from: Data(#"{"state":"identity","reason":"platform choice is off"}"#.utf8))
        XCTAssertEqual(identity.label, "identity (platform choice is off)")
        XCTAssertNil(DolbyVisionRefitPlaybackReport(state: "future", gain: nil, reason: nil).label)
        XCTAssertEqual(DolbyVisionRefitPlaybackReport(state: "fitted", gain: .infinity, reason: nil).label, "fitted")
    }

    func testToneMapPeakSummaryKeepsPolicyDistinctFromSourceTruth() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let hardware = try decoder.decode(PlaybackSessionStatus.self,
            from: Data(#"{"id":"hardware","tone_mapped":true}"#.utf8))
        XCTAssertEqual(hardware.toneMapped, true)
        XCTAssertNil(hardware.toneMapPeakNits)
        let measured = try decoder.decode(PlaybackSessionStatus.self, from: Data(#"""
        {"id":"s1","tone_map_peak_nits":4000,"tone_map_peak_source":"cll"}
        """#.utf8))
        XCTAssertNil(measured.toneMapped)
        XCTAssertEqual(
            PlayerView.toneMapPeakSummary(measured),
            "Tone-map peak 4,000 nits · source MaxCLL"
        )

        let assumed = try decoder.decode(PlaybackSessionStatus.self, from: Data(#"""
        {"id":"s2","tone_map_peak_nits":1000,"tone_map_peak_source":"default"}
        """#.utf8))
        XCTAssertEqual(
            PlayerView.toneMapPeakSummary(assumed),
            "Tone-map peak 1,000 nits · policy default"
        )
    }

    /// Source grades collapse to the server's own vocabulary so that a source
    /// and `delivered_dynamic_range` compare by string equality. Files probed
    /// before `hdr` existed carry only the rich label, so both fields are read.
    func testSourceGradeCollapsesToTheServersVocabulary() {
        XCTAssertEqual(
            PlayerView.playbackBadges(source: nil, audio: nil).count,
            0
        )
        XCTAssertEqual(DynamicRange.source(hdr: "dolby_vision", hdrFormat: nil), "dolby_vision")
        XCTAssertEqual(
            DynamicRange.source(hdr: nil, hdrFormat: "Dolby Vision · Profile 5"),
            "dolby_vision"
        )
        XCTAssertEqual(DynamicRange.source(hdr: "hdr10", hdrFormat: "HDR10+"), "hdr10")
        XCTAssertEqual(DynamicRange.source(hdr: nil, hdrFormat: "HDR10+"), "hdr10")
        XCTAssertEqual(DynamicRange.source(hdr: nil, hdrFormat: "HLG"), "hlg")
        XCTAssertEqual(DynamicRange.source(hdr: "hlg", hdrFormat: nil), "hlg")
        XCTAssertNil(DynamicRange.source(hdr: nil, hdrFormat: nil))
        XCTAssertNil(DynamicRange.source(hdr: "sdr", hdrFormat: nil))
        XCTAssertNil(DynamicRange.source(hdr: "", hdrFormat: "  "))
    }

    /// The wire fields M4 consumes. Both are optional in Swift because both can
    /// be absent — an older server on the decision, and a session whose source
    /// row could not be read on the start response.
    func testDeliveredDynamicRangeDecodesFromBothResponses() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase

        let decision = try decoder.decode(Decision.self, from: Data(#"""
        {"file_id":6045,"method":"remux","play_url":"/api/v1/files/6045/direct",
         "preserve_dolby_vision":true,"delivered_dynamic_range":"dolby_vision"}
        """#.utf8))
        XCTAssertEqual(decision.deliveredDynamicRange, "dolby_vision")

        let session = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"s1","playlist_url":"/hls/s1/master.m3u8",
         "delivered_dynamic_range":"sdr"}
        """#.utf8))
        XCTAssertEqual(session.deliveredDynamicRange, "sdr")

        // An older server: the field is simply absent, and the badge falls back
        // to source-only rather than failing to decode.
        let legacy = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"s2","playlist_url":"/hls/s2/master.m3u8"}
        """#.utf8))
        XCTAssertNil(legacy.deliveredDynamicRange)
    }

    /// The profile rides beside the grade on both responses, and its absence
    /// decodes as absence rather than failing.
    ///
    /// `delivered_dynamic_range` answers `"dolby_vision"` for both a preserved
    /// Profile 7 and a converted one, so this field is the only thing that can
    /// tell them apart. A client that cannot decode a response over a missing
    /// optional field cannot play anything at all on an older server, which is
    /// why the legacy cases are here and not assumed.
    func testDeliveredDolbyVisionProfileDecodesFromBothResponses() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase

        let converted = try decoder.decode(Decision.self, from: Data(#"""
        {"file_id":6041,"method":"remux","play_url":"/api/v1/files/6041/direct",
         "preserve_dolby_vision":true,"delivered_dynamic_range":"dolby_vision",
         "delivered_dolby_vision_profile":8}
        """#.utf8))
        XCTAssertEqual(converted.deliveredDynamicRange, "dolby_vision")
        XCTAssertEqual(converted.deliveredDolbyVisionProfile, 8)

        // The case that fails silently: a session reporting a range and NO
        // profile. The legacy copy path serves the HDR10 base for a title the
        // decision said would be converted — the normal FIRST watch of a
        // converting title — and the controller clears the decision's profile
        // from exactly this.
        let fellBack = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"s3","playlist_url":"/hls/s3/master.m3u8",
         "delivered_dynamic_range":"hdr10"}
        """#.utf8))
        XCTAssertEqual(fellBack.deliveredDynamicRange, "hdr10")
        XCTAssertNil(fellBack.deliveredDolbyVisionProfile)

        let legacy = try decoder.decode(Decision.self, from: Data(#"""
        {"file_id":1,"method":"direct_play","play_url":"/direct"}
        """#.utf8))
        XCTAssertNil(legacy.deliveredDolbyVisionProfile)
    }

    /// The converted state: same grade, different profile, and NOTHING dims.
    func testAConvertedProfileSevenTitleKeepsBothHalvesLit() {
        let badge = PlayerView.dynamicRangeBadge(
            hdr: "dolby_vision",
            hdrFormat: "Dolby Vision · Profile 7 (HDR10-compatible)",
            delivered: "dolby_vision",
            displayHDR: true,
            deliveredDolbyVisionProfile: 8
        )
        // The dimmed source half means "this capability is unavailable". Here
        // the base layer is copied byte for byte and what reaches the device
        // IS Dolby Vision, so dimming it would say the opposite of what
        // happened.
        XCTAssertEqual(badge?.dimmed, false)
        XCTAssertEqual(badge?.mark, "DV P7")
        XCTAssertEqual(badge?.renderedMark, "DV P8")
        XCTAssertEqual(badge?.displayMark, "DV P7 → DV P8")
        XCTAssertEqual(
            badge?.accessibilityLabel,
            "Dolby Vision, playing as Dolby Vision Profile 8"
        )
    }

    /// A device that genuinely decodes this profile gets the stream untouched,
    /// so there is nothing to announce.
    func testAPreservedTitleAtItsOwnProfileGetsNoArrow() {
        let badge = PlayerView.dynamicRangeBadge(
            hdr: "dolby_vision",
            hdrFormat: "Dolby Vision · Profile 8 (HDR10-compatible)",
            delivered: "dolby_vision",
            displayHDR: true,
            deliveredDolbyVisionProfile: 8
        )
        XCTAssertNil(badge?.renderedMark)
        XCTAssertEqual(badge?.dimmed, false)
        XCTAssertEqual(badge?.mark, "DV P8")
    }

    /// Absent means "no answer", not "not Dolby Vision": an older server sends
    /// nothing and the badge is exactly what it was.
    func testAServerThatOmitsTheProfileGetsExactlyTodaysBadge() {
        let badge = PlayerView.dynamicRangeBadge(
            hdr: "dolby_vision",
            hdrFormat: "Dolby Vision · Profile 7 (HDR10-compatible)",
            delivered: "dolby_vision",
            displayHDR: true
        )
        XCTAssertNil(badge?.renderedMark)
        XCTAssertEqual(badge?.mark, "DV P7")
    }

    /// A row scanned before the profile columns existed carries the bare
    /// string with no number in it. Reading a number out of prose that does
    /// not have one is how a badge invents a conversion that never happened.
    func testARowWithNoProfileInItsLabelGetsNoArrow() {
        let badge = PlayerView.dynamicRangeBadge(
            hdr: "dolby_vision",
            hdrFormat: "Dolby Vision",
            delivered: "dolby_vision",
            displayHDR: true,
            deliveredDolbyVisionProfile: 8
        )
        XCTAssertNil(badge?.renderedMark)
        XCTAssertEqual(badge?.mark, "DV")
        XCTAssertNil(DynamicRange.dolbyVisionProfileNumber(in: "Dolby Vision"))
        XCTAssertEqual(
            DynamicRange.dolbyVisionProfileNumber(in: "Dolby Vision · Profile 7"),
            7
        )
    }

    /// The converted state must not swallow the real downgrade beside it: a
    /// forced rung re-encodes and reports no profile, and that half MUST dim.
    func testAForcedTranscodeStillDimsTheSourceHalf() {
        let badge = PlayerView.dynamicRangeBadge(
            hdr: "dolby_vision",
            hdrFormat: "Dolby Vision · Profile 7 (HDR10-compatible)",
            delivered: "sdr",
            displayHDR: true
        )
        XCTAssertEqual(badge?.dimmed, true)
        XCTAssertEqual(badge?.renderedMark, "SDR")
    }

    func testHlsMediaOriginPrefersTheActualKeyframeAndFallsBackCompatibly() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase

        let copied = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"copy","playlist_url":"/hls/copy/index.m3u8",
         "start_seconds":10.5,"media_origin_ms":10000,"vod":false}
        """#.utf8))
        XCTAssertEqual(copied.mediaOriginMs, 10_000)
        XCTAssertFalse(PlayerController.sessionMediaOriginIsExact(copied))

        var rollingZero = copied
        rollingZero.mediaOriginMs = 0
        XCTAssertFalse(PlayerController.sessionMediaOriginIsExact(rollingZero))
        XCTAssertEqual(
            PlayerController.sessionMediaOriginMs(copied, requestedStartMs: 10_500),
            10_000
        )

        let legacy = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"legacy","playlist_url":"/hls/legacy/index.m3u8",
         "start_seconds":10.5,"vod":false}
        """#.utf8))
        XCTAssertNil(legacy.mediaOriginMs)
        XCTAssertFalse(PlayerController.sessionMediaOriginIsExact(legacy))
        XCTAssertEqual(
            PlayerController.sessionMediaOriginMs(legacy, requestedStartMs: 10_500),
            10_500
        )

        let cached = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"cached","playlist_url":"/hls/cached/index.m3u8",
         "start_seconds":0,"media_origin_ms":123000,"vod":true}
        """#.utf8))
        XCTAssertTrue(PlayerController.sessionMediaOriginIsExact(cached))
        XCTAssertEqual(
            PlayerController.sessionMediaOriginMs(cached, requestedStartMs: 123_000),
            0
        )

        let invalid = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"invalid","playlist_url":"/hls/invalid/index.m3u8",
         "start_seconds":10.5,"media_origin_ms":-1,"vod":false}
        """#.utf8))
        XCTAssertEqual(
            PlayerController.sessionMediaOriginMs(invalid, requestedStartMs: 10_500),
            -1
        )
    }

    func testLiveRecoveryPresentationIsAPlayableHlsSession() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let recovery = try decoder.decode(HlsStart.self, from: Data(#"""
        {"session_id":"recovery","playlist_url":"/hls/recovery/index.m3u8","vod":false}
        """#.utf8))

        XCTAssertEqual(
            PlurxAPI.acceptHlsSessionPresentation(recovery).vod,
            false,
            "vod:false identifies live recovery; it does not make the HLS response unplayable"
        )
    }

    /// Servers from before the Apple DV transport hint can approve Profile 8
    /// as progressive direct play. AVPlayer then advances with audio while the
    /// video plane stays black. The client must losslessly repackage that same
    /// video as HLS and retain its DV metadata.
    func testLegacyDirectDolbyVisionIsNormalizedToPreservingHls() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let decision = try decoder.decode(Decision.self, from: Data(#"""
        {"file_id":5657,"method":"direct_play",
         "play_url":"/api/v1/files/5657/direct",
         "source":{"container":"mp4","video_codec":"hevc",
                   "hdr":"dolby_vision",
                   "hdr_format":"Dolby Vision · Profile 8 (HDR10-compatible)"}}
        """#.utf8))

        XCTAssertEqual(PlayerController.playbackMode(decision), "remux")
        XCTAssertTrue(PlayerController.shouldPreserveDolbyVision(decision))
    }

    /// The detail page had no dynamic-range badge at all, while Android and the
    /// web both did. It is source-only and stays that way: there is no session
    /// on a detail page to report a downgrade against.
    ///
    /// Since a767f5fe5 (docs/clients/CALM-LIBRARY-PAGES.md, "The item header
    /// describes the selected file") resolution, video codec, dynamic range
    /// and container are the header's coloured badges for every video file:
    /// an SDR file is labelled SDR rather than left blank, and the container
    /// closes the row.
    func testDetailBadgesCarryTheSourceDynamicRangeAfterTheCodec() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let item = try decoder.decode(
            Item.self,
            from: Data(#"{"id":6045,"kind":"movie","title":"Feature","year":1994}"#.utf8)
        )
        let file = try decoder.decode(MediaFile.self, from: Data(#"""
        {"id":11,"duration_ms":8520000,"container":"mkv","video_codec":"hevc",
         "width":3840,"height":2160,"hdr":"dolby_vision",
         "hdr_format":"Dolby Vision · Profile 8 (HDR10-compatible)"}
        """#.utf8))

        let badges = DetailView.itemMetadataBadges(
            item, file: file, durationMs: file.durationMs, includeSeries: false
        )
        XCTAssertEqual(
            badges.map(\.kind),
            [.year, .runtime, .resolution, .video, .dynamicRange, .container]
        )
        let range = try XCTUnwrap(badges.first { $0.kind == .dynamicRange })
        XCTAssertEqual(range.symbol, "sparkles")
        XCTAssertEqual(range.mark, "DV P8")
        XCTAssertEqual(
            range.accessibilityLabel,
            "Dolby Vision · Profile 8 (HDR10-compatible)"
        )
        let container = try XCTUnwrap(badges.last)
        XCTAssertEqual(container.kind, .container)
        XCTAssertEqual(container.mark, "MKV")

        // An SDR file is labelled SDR — never with the source HDR badge's
        // symbol or mark — and still closes on its container.
        let sdr = try decoder.decode(MediaFile.self, from: Data(#"""
        {"id":12,"duration_ms":8520000,"container":"mp4","video_codec":"h264","height":1080}
        """#.utf8))
        let sdrBadges = DetailView.itemMetadataBadges(
            item, file: sdr, durationMs: sdr.durationMs, includeSeries: false
        )
        XCTAssertEqual(
            sdrBadges.map(\.kind),
            [.year, .runtime, .resolution, .video, .dynamicRange, .container]
        )
        let sdrRange = try XCTUnwrap(sdrBadges.first { $0.kind == .dynamicRange })
        XCTAssertEqual(sdrRange.mark, "SDR")
        XCTAssertEqual(sdrRange.symbol, "sun.max")
        XCTAssertEqual(sdrBadges.last?.mark, "MP4")
    }

    func testSeasonEpisodeSummaryKeepsResolutionAndRichHDRCompact() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let item = try decoder.decode(Item.self, from: Data(#"""
        {"id":72,"kind":"episode","title":"The Target","season_number":1,
         "episode_number":1,
         "media":{"files":2,"bytes":80000000042,"video":"HEVC","height":2160,
                  "hdr":"dolby_vision",
                  "hdr_format":"Dolby Vision · Profile 7 (HDR10-compatible)",
                  "audio":"TrueHD 7.1","container":"MKV"}}
        """#.utf8))

        XCTAssertEqual(item.media?.height, 2160)
        XCTAssertEqual(item.media?.hdrFormat, "Dolby Vision · Profile 7 (HDR10-compatible)")
        let badges = try XCTUnwrap(posterCardEpisodeSummaryBadges(item))
        XCTAssertEqual(badges.map(\.kind), [.resolution, .dynamicRange])
        XCTAssertEqual(badges.map(\.mark), [nil, "DV P7"])
        XCTAssertEqual(badges.map(\.accessibilityLabel), [
            "4K", "Dolby Vision · Profile 7 (HDR10-compatible)",
        ])
        XCTAssertNil(posterCardEpisodeSummaryBadges(
            Item(id: 73, kind: "movie", title: "Not a season child")
        ))
    }

    func testEpisodeDetailMediaInfoUsesExistingFileAndAudioFields() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let item = try decoder.decode(
            Item.self,
            from: Data(#"{"id":72,"kind":"episode","title":"The Target","season_number":1,"episode_number":1}"#.utf8)
        )
        let file = try decoder.decode(MediaFile.self, from: Data(#"""
        {"id":11,"filename":"The.Target.S01E01.mkv","size":80000000000,
         "duration_ms":3540000,"container":"mkv","video_codec":"hevc",
         "video_profile":"Main 10","width":3840,"height":2160,"bit_depth":10,
         "hdr":"dolby_vision",
         "hdr_format":"Dolby Vision · Profile 7 (HDR10-compatible)",
         "bitrate":48200000,
         "audio_streams":[
           {"index":0,"codec":"truehd","channels":8,"language":"eng",
            "title":"English","default":true,"object_audio":"truehd_atmos"},
           {"index":1,"codec":"aac","channels":2,"language":"jpn",
            "default":false}
         ]}
        """#.utf8))

        let rows = DetailView.episodeMediaInfoRows(file)
        XCTAssertEqual(rows, [
            EpisodeMediaInfoRow(label: "Video", facts: [
                .init(value: "HEVC", label: "codec"),
                .init(value: "3840×2160", label: "4K"),
                .init(value: "Dolby Vision", label: "dynamic range"),
                .init(value: "10-bit", label: "depth"),
                .init(value: "48 Mb/s", label: "bitrate"),
            ]),
            EpisodeMediaInfoRow(label: "Audio", facts: [
                .init(value: "Dolby Atmos 7.1", label: "English"),
                .init(value: "AAC 2.0", label: "Japanese"),
            ]),
            EpisodeMediaInfoRow(label: "File", facts: [
                .init(value: "MKV", label: "container"),
                .init(value: "74.5 GB", label: "size"),
                .init(value: "59m", label: "duration"),
                .init(value: "The.Target.S01E01.mkv", label: "filename", emphasis: .wide),
            ]),
        ])
        XCTAssertLessThanOrEqual(
            EpisodeMediaInfoMetrics.maximumWidth,
            DetailLayoutMetrics.maximumBodyWidth
        )
        for availableWidth: CGFloat in [320, 744, 1_366] {
            let controller = UIHostingController(rootView: DetailViewportFrame {
                DetailBodyFrame {
                    EpisodeMediaInfoSection(rows: rows)
                }
            })
            let measured = controller.sizeThatFits(
                in: CGSize(width: availableWidth, height: 10_000)
            )
            XCTAssertLessThanOrEqual(measured.width, availableWidth + 0.5)
        }

        let badges = DetailView.itemMetadataBadges(
            item,
            file: file,
            durationMs: file.durationMs,
            includeSeries: false
        )
        XCTAssertEqual(badges.map(\.kind), [
            .episode, .runtime, .resolution, .video, .dynamicRange, .audio, .container,
        ])
        XCTAssertEqual(badges.first(where: { $0.kind == .audio })?.mark, "ATMOS 7.1")
        XCTAssertEqual(badges.first(where: { $0.kind == .audio })?.accessibilityLabel, "Dolby Atmos 7.1")
    }

    #if os(iOS)
    @MainActor
    func testEpisodeMediaInfoFactsWrapAtAccessibilityTextSizes() {
        let controller = UIHostingController(rootView:
            EpisodeMediaInfoSection(rows: [
                EpisodeMediaInfoRow(label: "Video", facts: [
                    .init(value: "HEVC", label: "codec"), .init(value: "3840×2160", label: "4K"),
                    .init(value: "HDR10", label: "dynamic range"), .init(value: "10-bit", label: "depth"),
                ]),
                EpisodeMediaInfoRow(label: "File", facts: [
                    .init(value: "Episode.With.A.Very.Long.File.Name.2160p.REMUX.mkv", label: "filename", emphasis: .wide),
                ]),
            ])
            .environment(\.sizeCategory, .accessibilityExtraExtraExtraLarge)
        )
        let measured = controller.sizeThatFits(
            in: CGSize(width: 320, height: 10_000)
        )
        XCTAssertLessThanOrEqual(measured.width, 320.5)
    }
    #endif

    func testPlayerOverlayAutoHidesWheneverItIsIdle() {
        XCTAssertFalse(PlayerView.shouldAutoHideControls(
            visible: true,
            playing: true,
            scrubbing: true,
            changingStream: false,
            optionMenuOpen: false,
            failed: false,
            infoOpen: false,
            previewPending: false
        ))
        XCTAssertFalse(PlayerView.shouldAutoHideControls(
            visible: true,
            playing: true,
            scrubbing: false,
            changingStream: false,
            optionMenuOpen: true,
            failed: false,
            infoOpen: false,
            previewPending: false
        ))
        XCTAssertTrue(PlayerView.shouldAutoHideControls(
            visible: true,
            playing: true,
            scrubbing: false,
            changingStream: false,
            optionMenuOpen: false,
            failed: false,
            infoOpen: false,
            previewPending: false
        ))
        XCTAssertFalse(PlayerView.shouldAutoHideControls(
            visible: false,
            playing: true,
            scrubbing: false,
            changingStream: false,
            optionMenuOpen: false,
            failed: false,
            infoOpen: false,
            previewPending: false
        ))
        XCTAssertFalse(PlayerView.shouldAutoHideControls(
            visible: true,
            playing: true,
            scrubbing: false,
            changingStream: false,
            optionMenuOpen: false,
            failed: false,
            infoOpen: false,
            previewPending: false,
            tearingDown: true
        ))
        for held in [
            (false, false, false, false),
            (true, true, false, false),
            (true, false, true, false),
            (true, false, false, true),
        ] {
            XCTAssertFalse(PlayerView.shouldAutoHideControls(
                visible: true,
                playing: held.0,
                scrubbing: false,
                changingStream: false,
                optionMenuOpen: false,
                failed: held.1,
                infoOpen: held.2,
                previewPending: held.3
            ))
        }
    }

    func testPlaybackInfoStaysVisibleAfterControlsAutoHide() {
        let visible = PlayerView.overlayVisibility(
            controlsVisible: false,
            playbackInfoVisible: true
        )

        XCTAssertFalse(visible.controls)
        XCTAssertTrue(visible.playbackInfo)
    }

    func testAnEpisodeEndingInPictureInPictureWithAutoplayPlaysTheNextOneThere() {
        XCTAssertEqual(PlayerView.upNextArrival(pictureInPicture: true, autoplay: true, playable: true), .playNow,
                       "nobody can see the card in PiP: autoplay goes straight on, as before the card")
        XCTAssertEqual(PlayerView.upNextArrival(pictureInPicture: true, autoplay: false, playable: true), .showCard,
                       "autoplay off: the card waits for the person's return")
        XCTAssertEqual(PlayerView.upNextArrival(pictureInPicture: true, autoplay: true, playable: false), .showCard,
                       "nothing playable yet: the card says why on return")
        XCTAssertEqual(PlayerView.upNextArrival(pictureInPicture: false, autoplay: true, playable: true), .showCard,
                       "on screen the card counts down itself")
    }

    func testNaturalPlaybackEndLooksForUpNextUnlessOffline() {
        XCTAssertNil(PlayerView.naturalEndAction(
            finished: false,
            offline: false
        ))
        // Autoplay off still raises the Up next card; it only holds the
        // countdown, so the lookup no longer depends on it.
        XCTAssertEqual(PlayerView.naturalEndAction(
            finished: true,
            offline: false
        ), .findNext)
        XCTAssertEqual(PlayerView.naturalEndAction(
            finished: true,
            offline: true
        ), .dismiss)
        XCTAssertNil(PlayerView.audiobookNaturalEndAction(
            finished: false,
            alreadyFinding: false
        ))
        XCTAssertNil(PlayerView.audiobookNaturalEndAction(
            finished: true,
            alreadyFinding: true
        ))
        XCTAssertEqual(PlayerView.audiobookNaturalEndAction(
            finished: true,
            alreadyFinding: false
        ), .findNext)
    }

    func testEarlyEndGetsOneReopenButCannotLoopAtTheSamePosition() {
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 0,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 120_000
        ), .reopen)
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 180_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 120_000
        ), .reopen)
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 0,
            itemDurationMs: 180_000,
            isGrowingPlaylist: true,
            endedAt: 178_000
        ), .reopen)
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 0,
            itemDurationMs: 180_000,
            isGrowingPlaylist: false,
            endedAt: 178_000
        ), .finish(durationMs: 180_000))
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 180_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 178_000
        ), .finish(durationMs: 180_000))
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 0,
            itemDurationMs: nil,
            isGrowingPlaylist: false,
            endedAt: 120_000
        ), .reopen)
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 0,
            itemDurationMs: nil,
            isGrowingPlaylist: false,
            endedAt: 120_000,
            previousUncorroboratedEndMs: 120_000
        ), .finish(durationMs: 120_000))
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 0,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 120_000,
            previousUncorroboratedEndMs: 120_000
        ), .stop, "a replacement that ends at the same live edge cannot make progress")
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 180_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 120_000,
            previousUncorroboratedEndMs: 120_000
        ), .stop, "a repeated end before the catalog duration must not reopen forever")
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 3_476_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 3_431_000,
            previousUncorroboratedEndMs: 3_431_000
        ), .finish(durationMs: 3_431_000), "a repeated end in the final 5% finishes at the real media boundary")
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 0,
            itemDurationMs: nil,
            isGrowingPlaylist: false,
            endedAt: 121_000,
            previousUncorroboratedEndMs: 120_000
        ), .reopen, "positional progress earns a fresh bounded retry")
    }

    func testEarlyEndThresholdBoundariesArePinned() {
        XCTAssertEqual(PlayerController.repeatedEndToleranceMs, 250)
        XCTAssertEqual(PlayerController.naturalEndToleranceMs, 15_000)
        XCTAssertEqual(PlayerController.gracefulRepeatedEndFraction, 0.95)

        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 200_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 100_249,
            previousUncorroboratedEndMs: 100_000
        ), .stop, "249 ms is still the same failed boundary")
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 200_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 100_250,
            previousUncorroboratedEndMs: 100_000
        ), .reopen, "250 ms of progress rearms the bounded retry")
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 200_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 185_000
        ), .finish(durationMs: 200_000), "the 15-second natural-end boundary is inclusive")
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 200_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 184_999
        ), .reopen)
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 1_000_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 950_000,
            previousUncorroboratedEndMs: 950_000
        ), .finish(durationMs: 950_000), "the final 5% repeated-end boundary is inclusive")
        XCTAssertEqual(PlayerController.endAction(
            knownDurationMs: 1_000_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 949_999,
            previousUncorroboratedEndMs: 949_999
        ), .stop)
    }

    @MainActor
    func testControllerRecordsRearmsAndAppliesTerminalEarlyEnds() {
        let controller = PlayerController()
        XCTAssertEqual(controller.prepareObservedEndAction(
            knownDurationMs: 200_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 100_000
        ), .reopen)
        XCTAssertEqual(controller.lastUncorroboratedEndMs, 100_000)

        controller.observeProgressPastEarlyEnd(100_249)
        XCTAssertEqual(controller.lastUncorroboratedEndMs, 100_000)
        controller.observeProgressPastEarlyEnd(100_250)
        XCTAssertNil(controller.lastUncorroboratedEndMs)

        XCTAssertEqual(controller.prepareObservedEndAction(
            knownDurationMs: 200_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 100_000
        ), .reopen)
        XCTAssertEqual(controller.prepareObservedEndAction(
            knownDurationMs: 200_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 100_000
        ), .stop)
        controller.stopAfterRepeatedEarlyEnd(
            at: 100_000,
            expectedDurationMs: 200_000,
            isGrowingPlaylist: true
        )
        XCTAssertNil(controller.lastUncorroboratedEndMs)
        XCTAssertEqual(controller.currentMs, 100_000)
        XCTAssertFalse(controller.wantsPlayback)
        XCTAssertTrue(controller.isPlaybackBlocked)
        XCTAssertFalse(controller.finished)
        XCTAssertEqual(controller.surface.surface.cls, .stopped)
        XCTAssertEqual(controller.surface.surface.source, "repeated_early_end")
        XCTAssertEqual(controller.surface.surface.title, PlayerController.earlyEndFailureTitle)
        XCTAssertEqual(controller.surface.surface.detail, PlayerController.repeatedEarlyEndMessage)
        XCTAssertTrue(controller.surface.surface.playerStopped)

        let nearEnd = PlayerController()
        XCTAssertEqual(nearEnd.prepareObservedEndAction(
            knownDurationMs: 3_476_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 3_431_000
        ), .reopen)
        XCTAssertEqual(nearEnd.prepareObservedEndAction(
            knownDurationMs: 3_476_000,
            itemDurationMs: nil,
            isGrowingPlaylist: true,
            endedAt: 3_431_000
        ), .finish(durationMs: 3_431_000))
        nearEnd.finishAfterObservedEnd(at: 3_431_000)
        XCTAssertEqual(nearEnd.currentMs, 3_431_000)
        XCTAssertFalse(nearEnd.wantsPlayback)
        XCTAssertTrue(nearEnd.finished)
        XCTAssertFalse(nearEnd.isPlaybackBlocked)
    }

    func testRepeatedEarlyEndTelemetryNamesTheTerminalBoundary() throws {
        let payload = ApplePlaybackEarlyEndLog(
            positionMs: 100_000,
            expectedDurationMs: 200_000,
            isGrowingPlaylist: true,
            message: PlayerController.repeatedEarlyEndMessage,
            method: "copy",
            title: "Episode",
            fileId: 42,
            vcodec: "hevc"
        )
        let object = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(payload)) as? [String: Any]
        )
        XCTAssertEqual(object["event"] as? String, "avplayer_early_end")
        XCTAssertEqual(object["level"] as? String, "error")
        XCTAssertEqual(object["file_id"] as? Int, 42)
        XCTAssertEqual(
            object["detail"] as? String,
            "position_ms=100000 · expected_duration_ms=200000 · growing=true · outcome=terminal"
        )
    }

    @MainActor
    func testNaturalEndActionRoutesDismissAndAutoplay() {
        var events: [String] = []
        PlayerNaturalEndAction.dismiss.perform(
            dismiss: { events.append("dismiss") },
            findNext: { events.append("next") }
        )
        PlayerNaturalEndAction.findNext.perform(
            dismiss: { events.append("dismiss") },
            findNext: { events.append("next") }
        )
        XCTAssertEqual(events, ["dismiss", "next"])
    }

    @MainActor
    func testPlayerFinishTearsDownBeforeDismissAndIsIdempotent() async {
        let lifecycle = PlayerLifecycleCoordinator()
        var events: [String] = []
        let dismissed = expectation(description: "dismissed after teardown")

        lifecycle.finish(
            teardown: { events.append("teardown") },
            completion: {
                events.append("dismiss")
                dismissed.fulfill()
            }
        )

        XCTAssertTrue(lifecycle.isTearingDown)
        XCTAssertEqual(events, ["teardown"])
        await fulfillment(of: [dismissed], timeout: 1)
        XCTAssertEqual(events, ["teardown", "dismiss"])

        let duplicateDismissed = expectation(description: "late completion delivered")
        lifecycle.finish(
            teardown: { events.append("duplicate teardown") },
            completion: {
                events.append("duplicate dismiss")
                duplicateDismissed.fulfill()
            }
        )
        lifecycle.teardown { events.append("disappear teardown") }
        await fulfillment(of: [duplicateDismissed], timeout: 1)
        XCTAssertEqual(
            events,
            ["teardown", "dismiss", "duplicate dismiss"],
            "a late caller's completion must run even though cleanup remains idempotent"
        )
    }

    @MainActor
    func testPlayerFinishCompletionSurvivesCoordinatorRelease() async {
        var lifecycle: PlayerLifecycleCoordinator? = PlayerLifecycleCoordinator()
        let completed = expectation(description: "completion survives owner release")
        lifecycle?.finish(teardown: {}, completion: { completed.fulfill() })
        lifecycle = nil
        await fulfillment(of: [completed], timeout: 1)
    }

    @MainActor
    func testPlayerStopReleasesTheCurrentItemEvenWhenRepeated() {
        let controller = PlayerController()
        let item = AVPlayerItem(url: URL(fileURLWithPath: "/dev/null"))
        controller.player.replaceCurrentItem(with: item)
        controller.showPlaybackNotice("Closing")

        controller.stop()

        XCTAssertNil(controller.player.currentItem)
        XCTAssertEqual(controller.surface.surface.kind, .none)
        XCTAssertFalse(controller.isPlaying)

        controller.stop()
        XCTAssertNil(controller.player.currentItem)
    }

    #if os(iOS)
    func testIOSSystemChromeWaitsForControlsAndPersistentContentToLeave() {
        for (controlsVisible, persistentContentVisible) in [
            (true, false),
            (false, true),
            (true, true),
        ] {
            let active = PlayerSystemOverlayPreferences.resolve(
                controlsVisible: controlsVisible,
                persistentContentVisible: persistentContentVisible
            )
            XCTAssertFalse(active.statusBarHidden)
            XCTAssertEqual(active.persistentOverlays, .automatic)
        }

        let idle = PlayerSystemOverlayPreferences.resolve(
            controlsVisible: false,
            persistentContentVisible: false
        )
        XCTAssertTrue(idle.statusBarHidden)
        XCTAssertEqual(idle.persistentOverlays, .hidden)

        XCTAssertFalse(
            PlayerSystemOverlayPreferences.restoredAfterPlayback.statusBarHidden
        )
        XCTAssertEqual(
            PlayerSystemOverlayPreferences.restoredAfterPlayback.persistentOverlays,
            .automatic
        )
    }

    @MainActor
    func testIOSPlayerSystemOverlayModifierReachesHostingController() {
        let preferences = PlayerSystemOverlayPreferences.resolve(
            controlsVisible: false,
            persistentContentVisible: false
        )
        let controller = UIHostingController(rootView:
            Color.clear.modifier(
                PlayerSystemOverlayModifier(preferences: preferences)
            )
        )
        controller.view.frame = CGRect(x: 0, y: 0, width: 1_024, height: 768)
        let window = UIWindow(frame: controller.view.frame)
        window.rootViewController = controller
        window.makeKeyAndVisible()
        controller.view.setNeedsLayout()
        controller.view.layoutIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))

        XCTAssertTrue(controller.prefersStatusBarHidden)
        XCTAssertTrue(controller.prefersHomeIndicatorAutoHidden)
        window.isHidden = true
    }
    #endif

    func testNowPlayingSummaryUsesLoadedOverviewAndHasAFallback() {
        XCTAssertEqual(
            PlayerView.nowPlayingSummary("  A family crosses the stars.\n"),
            "A family crosses the stars."
        )
        XCTAssertEqual(PlayerView.nowPlayingSummary("  "), "No description available.")
        XCTAssertEqual(PlayerView.nowPlayingSummary(nil), "No description available.")
    }

    func testPlayerFormatsTheReleaseDateLikeTheWebOverlay() {
        XCTAssertEqual(
            PlayerView.playbackDateLabel(airDate: "2026-06-10", year: 2025),
            "Jun 10, 2026"
        )
        XCTAssertEqual(PlayerView.playbackDateLabel(airDate: nil, year: 2025), "2025")
    }

    /// A chapterless file gets a duration-based end-credits estimate that the
    /// server marks `chapter: false` precisely so the UI can hedge
    /// (docs/ARCHITECTURE.md §6, docs/FEATURES.md). Rendering it exactly like a
    /// chapter-derived marker makes a guess read as a fact, so flattening the
    /// two presentations back together fails here — on both platforms.
    func testMarkerProvenanceControlsExactnessAndAutomaticEligibility() throws {
        let estimate = Marker(
            kind: "credits",
            label: "Skip Credits",
            startMs: 80_000,
            endMs: 90_000,
            chapter: false,
            provenance: "estimated",
            confidence: 250
        )
        let chapterDerived = Marker(
            kind: "credits",
            label: "Skip Credits",
            startMs: 80_000,
            endMs: 90_000,
            chapter: true
        )
        let olderServer = Marker(
            kind: "credits",
            label: "Skip Credits",
            startMs: 80_000,
            endMs: 90_000
        )
        let manual = Marker(
            kind: "credits",
            label: "Skip Credits",
            startMs: 80_000,
            endMs: 90_000,
            chapter: false,
            provenance: "manual",
            confidence: 1_000
        )
        let detected = Marker(
            kind: "credits",
            label: "Skip Credits",
            startMs: 80_000,
            endMs: 90_000,
            chapter: false,
            provenance: "detected",
            confidence: 1_000
        )

        XCTAssertTrue(PlayerMarkerButtonLabel.isEstimated(estimate))
        XCTAssertFalse(PlayerMarkerButtonLabel.isEstimated(chapterDerived))
        XCTAssertFalse(PlayerMarkerButtonLabel.isEstimated(manual))
        XCTAssertFalse(
            PlayerMarkerButtonLabel.isEstimated(olderServer),
            "a missing chapter flag is not evidence of an estimate"
        )
        XCTAssertFalse(estimate.isAutoSkipEligible)
        XCTAssertTrue(chapterDerived.isAutoSkipEligible)
        XCTAssertTrue(manual.isAutoSkipEligible)
        XCTAssertFalse(
            detected.isAutoSkipEligible,
            "M1-M4 has no configured detector confidence floor"
        )

        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let decoded = try decoder.decode(
            Marker.self,
            from: Data(
                #"{"kind":"credits","label":"Skip Credits","start_ms":80000,"end_ms":90000,"chapter":true,"provenance":"manual","confidence":1000,"generation":"g1","detector_version":"manual-v1"}"#.utf8
            )
        )
        XCTAssertEqual(decoded.provenance, "manual")
        XCTAssertEqual(decoded.confidence, 1_000)
        XCTAssertEqual(decoded.generation, "g1")
        XCTAssertEqual(decoded.detectorVersion, "manual-v1")
        XCTAssertTrue(decoded.isAutoSkipEligible)

        let hedged = PlayerMarkerButtonLabel.displayTitle(
            estimate.label,
            estimated: PlayerMarkerButtonLabel.isEstimated(estimate)
        )
        let exact = PlayerMarkerButtonLabel.displayTitle(
            chapterDerived.label,
            estimated: PlayerMarkerButtonLabel.isEstimated(chapterDerived)
        )

        XCTAssertNotEqual(hedged, exact, "an estimate must not read as a chapter marker")
        XCTAssertEqual(exact, "Skip Credits", "a chapter marker keeps today's label verbatim")
        XCTAssertEqual(
            PlayerMarkerButtonLabel.displayTitle(olderServer.label, estimated: false),
            "Skip Credits"
        )
        XCTAssertTrue(
            hedged.hasPrefix(PlayerMarkerButtonLabel.estimatedMark),
            "the hedge leads so a truncating accessibility size cannot drop it"
        )
        XCTAssertTrue(hedged.hasSuffix("Skip Credits"), "the action stays legible")

        XCTAssertEqual(
            PlayerMarkerButtonLabel.symbol(estimated: false),
            "forward.end.fill",
            "the exact marker keeps its solid glyph"
        )
        XCTAssertNotEqual(
            PlayerMarkerButtonLabel.symbol(estimated: true),
            PlayerMarkerButtonLabel.symbol(estimated: false),
            "the glyph is the second signal, for a viewer who reads the icon first"
        )

        XCTAssertEqual(
            PlayerMarkerButtonLabel.accessibilityLabel("Skip Credits", estimated: true),
            "Skip Credits, estimated",
            "VoiceOver reads neither the glyph nor the mark"
        )
        XCTAssertEqual(
            PlayerMarkerButtonLabel.accessibilityLabel("Skip Credits", estimated: false),
            "Skip Credits"
        )
    }

    func testPlayerQualityPillsBreakOntoLinesInsteadOfOutgrowingTheirWidth() {
        let pill = { (width: CGFloat) in CGSize(width: width, height: 18) }
        let sizes = [pill(60), pill(140), pill(50), pill(70), pill(170)]

        let unbounded = PlayerChromeFlow.lines(sizes: sizes, width: nil, spacing: 5)
        XCTAssertEqual(unbounded.map(\.indices), [[0, 1, 2, 3, 4]])
        XCTAssertEqual(unbounded.first?.width, 510)

        let portrait = PlayerChromeFlow.lines(sizes: sizes, width: 353, spacing: 5)
        XCTAssertEqual(portrait.map(\.indices), [[0, 1, 2, 3], [4]])
        XCTAssertEqual(portrait.map(\.width), [335, 170])
        XCTAssertTrue(portrait.allSatisfy { $0.width <= 353 })

        // A pill wider than the row still gets a line of its own rather than
        // being dropped or looping.
        let narrow = PlayerChromeFlow.lines(sizes: sizes, width: 100, spacing: 5)
        XCTAssertEqual(narrow.map(\.indices), [[0], [1], [2], [3], [4]])
        XCTAssertTrue(PlayerChromeFlow.lines(sizes: [], width: 100, spacing: 5).isEmpty)
    }

    #if os(iOS)
    /// Hosts `row` the way the player hosts its chrome (a leading `VStack`
    /// inside the padded root `ZStack`) and returns the chrome's frame.
    @MainActor
    private func playerChromeFrame<Row: View>(
        viewport: CGSize,
        padding: CGFloat,
        @ViewBuilder row: () -> Row
    ) -> CGRect {
        var chromeFrame: CGRect = .null
        let controller = UIHostingController(rootView:
            ZStack {
                Color.black
                VStack(alignment: .leading, spacing: 7) {
                    Text("Title")
                    row()
                }
                .frame(maxWidth: .infinity)
                .reportLayoutFrame()
                .padding(padding)
            }
            .onPreferenceChange(LayoutFramePreferenceKey.self) {
                chromeFrame = $0
            }
        )
        controller.view.frame = CGRect(origin: .zero, size: viewport)
        let window = UIWindow(frame: controller.view.frame)
        window.rootViewController = controller
        window.makeKeyAndVisible()
        controller.view.setNeedsLayout()
        controller.view.layoutIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
        window.isHidden = true
        return chromeFrame
    }

    @MainActor
    private func assertInsideViewport(
        _ frame: CGRect,
        viewport: CGSize,
        padding: CGFloat,
        _ message: String,
        line: UInt = #line
    ) {
        XCTAssertFalse(frame.isNull, message, line: line)
        XCTAssertGreaterThanOrEqual(frame.minX, padding - 0.5, message, line: line)
        XCTAssertLessThanOrEqual(frame.maxX, viewport.width - padding + 0.5, message, line: line)
    }

    /// The pills and option buttons are rigid; on a portrait phone their sum
    /// exceeds the screen. Each row must wrap inside the chrome instead of
    /// widening it, which is what pushed the close button and title off the
    /// display while the controls were up.
    @MainActor
    func testPortraitPhonePlaybackPillRowStaysInsideTheViewport() {
        let viewport = CGSize(width: 320, height: 568)
        let padding: CGFloat = 20
        let pill = { (kind: PlayerMetadataBadge.Kind, tone: PlayerMetadataBadge.Tone, mark: String) in
            PlayerMetadataBadge(kind: kind, tone: tone, mark: mark, accessibilityLabel: mark)
        }
        var dolbyVision = pill(.dynamicRange, .dolbyVision, "DV P7")
        dolbyVision.renderedMark = "DV P8"
        dolbyVision.dimmed = true
        let badges = [
            pill(.resolution, .resolution, "2160P"),
            dolbyVision,
            pill(.enhancement, .enhancement, "DYN"),
            pill(.audio, .audio, "DD 5.1"),
        ]

        // The player's own pill row, with the pending chip trailing it.
        assertInsideViewport(
            playerChromeFrame(viewport: viewport, padding: padding) {
                PlayerMetadataBadgeRow(badges: badges) {
                    PlayerMetadataBadgeView(
                        badge: pill(.enhancement, .enhancement, "Enhancement · qualifying")
                    )
                }
            },
            viewport: viewport, padding: padding, "quality pills"
        )

        // The player's own portrait option row at its fullest: eight buttons.
        assertInsideViewport(
            playerChromeFrame(viewport: viewport, padding: padding) {
                PlayerCompactOptionRow {
                    ForEach(0..<8, id: \.self) { _ in
                        Color.clear.frame(
                            width: IOSPlayerControlButtonStyle.width,
                            height: IOSPlayerControlButtonStyle.height
                        )
                    }
                }
            },
            viewport: viewport, padding: padding, "portrait option buttons"
        )

        // One item wider than the whole row still may not widen the chrome.
        assertInsideViewport(
            playerChromeFrame(viewport: viewport, padding: padding) {
                PlayerChromeFlow {
                    Color.clear.frame(width: 600, height: 18).fixedSize()
                }
            },
            viewport: viewport, padding: padding, "one over-wide item"
        )
    }

    @MainActor
    func testIPadPlaybackWideRowExpandsTheTimelineAcrossThePlayer() {
        let viewportWidth: CGFloat = 1_366
        let horizontalPadding: CGFloat = 20
        var timelineWidth: CGFloat = 0
        var rowFrame: CGRect = .null
        let controller = UIHostingController(rootView:
            PlayerTouchWideRow {
                Color.clear.frame(width: 132, height: 44)
            } timeline: {
                Color.clear
                    .frame(minWidth: 100, maxWidth: .infinity, minHeight: 44)
                    .reportLayoutWidth()
            } options: {
                Color.clear.frame(width: 300, height: 44)
            }
            .reportLayoutFrame()
            .padding(.horizontal, horizontalPadding)
            .onPreferenceChange(LayoutWidthPreferenceKey.self) {
                timelineWidth = $0
            }
            .onPreferenceChange(LayoutFramePreferenceKey.self) {
                rowFrame = $0
            }
        )

        controller.view.frame = CGRect(
            origin: .zero,
            size: CGSize(width: viewportWidth, height: 100)
        )
        let window = UIWindow(frame: controller.view.frame)
        window.rootViewController = controller
        window.makeKeyAndVisible()
        controller.view.setNeedsLayout()
        controller.view.layoutIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))

        XCTAssertFalse(rowFrame.isNull)
        XCTAssertEqual(
            rowFrame.width,
            viewportWidth - (2 * horizontalPadding),
            accuracy: 0.5
        )
        XCTAssertGreaterThan(timelineWidth, viewportWidth / 2)
        window.isHidden = true
    }

    @MainActor
    func testSkipMarkerRowUsesProductionContentAtEveryTouchWidthAndTextSize() {
        let horizontalPadding: CGFloat = 20
        let sizeCategories: [ContentSizeCategory] = [
            .large,
            .accessibilityExtraExtraExtraLarge,
        ]

        for sizeCategory in sizeCategories {
            var referenceButtonWidth: CGFloat?

            for viewportWidth: CGFloat in [320, 390, 430, 744, 1_024, 1_366] {
                var buttonFrame: CGRect = .null
                let controller = UIHostingController(rootView:
                    PlayerTrailingControlRow {
                        Button {} label: {
                            PlayerMarkerButtonLabel(title: "Skip Credits")
                        }
                        .buttonStyle(.borderedProminent)
                        .reportLayoutFrame()
                    }
                    .environment(\.sizeCategory, sizeCategory)
                    .padding(.horizontal, horizontalPadding)
                    .onPreferenceChange(LayoutFramePreferenceKey.self) {
                        buttonFrame = $0
                    }
                )

                controller.view.frame = CGRect(
                    origin: .zero,
                    size: CGSize(width: viewportWidth, height: 160)
                )
                let window = UIWindow(frame: controller.view.frame)
                window.rootViewController = controller
                window.makeKeyAndVisible()
                controller.view.setNeedsLayout()
                controller.view.layoutIfNeeded()
                RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))

                let context = "width: \(viewportWidth), size: \(sizeCategory)"
                XCTAssertFalse(buttonFrame.isNull, context)
                XCTAssertEqual(
                    buttonFrame.maxX,
                    viewportWidth - horizontalPadding,
                    accuracy: 0.5,
                    context
                )
                XCTAssertLessThanOrEqual(
                    buttonFrame.width,
                    viewportWidth - (2 * horizontalPadding) + 0.5,
                    context
                )
                if sizeCategory == .large {
                    XCTAssertLessThan(buttonFrame.width, 180, context)
                    if let referenceButtonWidth {
                        XCTAssertEqual(
                            buttonFrame.width,
                            referenceButtonWidth,
                            accuracy: 0.5,
                            context
                        )
                    } else {
                        referenceButtonWidth = buttonFrame.width
                    }
                }
                window.isHidden = true
            }
        }
    }

    /// The hedged content has to survive the same row the exact content does:
    /// pinned to the trailing edge, inside the viewport, and compact enough at
    /// every touch width and text size that the estimate is not paid for with a
    /// player control that no longer fits.
    @MainActor
    func testEstimatedSkipMarkerRowStaysCompactAtEveryTouchWidthAndTextSize() {
        let horizontalPadding: CGFloat = 20
        let sizeCategories: [ContentSizeCategory] = [
            .large,
            .accessibilityExtraExtraExtraLarge,
        ]

        func measure(
            estimated: Bool,
            sizeCategory: ContentSizeCategory,
            viewportWidth: CGFloat
        ) -> CGRect {
            var buttonFrame: CGRect = .null
            let controller = UIHostingController(rootView:
                PlayerTrailingControlRow {
                    Button {} label: {
                        PlayerMarkerButtonLabel(
                            title: "Skip Credits",
                            estimated: estimated
                        )
                    }
                    .buttonStyle(.borderedProminent)
                    .reportLayoutFrame()
                }
                .environment(\.sizeCategory, sizeCategory)
                .padding(.horizontal, horizontalPadding)
                .onPreferenceChange(LayoutFramePreferenceKey.self) {
                    buttonFrame = $0
                }
            )

            controller.view.frame = CGRect(
                origin: .zero,
                size: CGSize(width: viewportWidth, height: 160)
            )
            let window = UIWindow(frame: controller.view.frame)
            window.rootViewController = controller
            window.makeKeyAndVisible()
            controller.view.setNeedsLayout()
            controller.view.layoutIfNeeded()
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))
            window.isHidden = true
            return buttonFrame
        }

        for sizeCategory in sizeCategories {
            var referenceButtonWidth: CGFloat?

            for viewportWidth: CGFloat in [320, 390, 430, 744, 1_024, 1_366] {
                let context = "width: \(viewportWidth), size: \(sizeCategory)"
                let hedged = measure(
                    estimated: true,
                    sizeCategory: sizeCategory,
                    viewportWidth: viewportWidth
                )

                XCTAssertFalse(hedged.isNull, context)
                XCTAssertEqual(
                    hedged.maxX,
                    viewportWidth - horizontalPadding,
                    accuracy: 0.5,
                    context
                )
                XCTAssertLessThanOrEqual(
                    hedged.width,
                    viewportWidth - (2 * horizontalPadding) + 0.5,
                    context
                )

                guard sizeCategory == .large else { continue }

                let exact = measure(
                    estimated: false,
                    sizeCategory: sizeCategory,
                    viewportWidth: viewportWidth
                )
                XCTAssertGreaterThan(
                    hedged.width,
                    exact.width,
                    "the estimate has to be visible in the row it renders in: \(context)"
                )
                XCTAssertLessThanOrEqual(
                    hedged.width,
                    exact.width + 24,
                    "the hedge is a mark, not a second label: \(context)"
                )
                if let referenceButtonWidth {
                    XCTAssertEqual(
                        hedged.width,
                        referenceButtonWidth,
                        accuracy: 0.5,
                        context
                    )
                } else {
                    referenceButtonWidth = hedged.width
                }
            }
        }
    }
    #endif

    func testDetailViewportAndBodyNeverOutgrowTheirAvailableWidth() {
        for availableWidth: CGFloat in [320, 390, 430, 744, 1_366] {
            let controller = UIHostingController(rootView: DetailViewportFrame {
                DetailBodyFrame {
                    Text(String(repeating: "A wide detail overview. ", count: 20))
                        .fixedSize(horizontal: false, vertical: true)
                }
            })
            let measured = controller.sizeThatFits(
                in: CGSize(width: availableWidth, height: 10_000)
            )

            XCTAssertLessThanOrEqual(measured.width, availableWidth + 0.5)
        }
    }

    #if os(iOS)
    func testIOSExposesDownloadsAndUsesConservativeDefaults() {
        XCTAssertEqual(
            HomeLayoutPolicy.topLevelTabs,
            ["Home", "Libraries", "Search", "Downloads", "Settings"]
        )
        XCTAssertEqual(HomeLayoutPolicy.offlineLaunchTab, .downloads)
        XCTAssertEqual(OfflineQuality.standard.maximumHeight, 720)
        XCTAssertEqual(OfflineQuality.high.maximumHeight, 1_080)
        XCTAssertEqual(OfflineNetworkPolicy.wifiOnly.label, "Wi-Fi only")
    }

    func testPlayerOptionMenuPaletteStaysReadableInLightAndDarkAppearances() {
        for style in [UIUserInterfaceStyle.light, .dark] {
            let traits = UITraitCollection(userInterfaceStyle: style)
            let foreground = PlayerOptionMenuPalette.foreground.resolvedColor(with: traits)
            let secondary = PlayerOptionMenuPalette.secondaryForeground.resolvedColor(with: traits)
            let background = UIColor.systemBackground.resolvedColor(with: traits)

            XCTAssertGreaterThanOrEqual(
                contrastRatio(foreground, background),
                4.5,
                "primary labels must remain readable in \(style) mode"
            )
            XCTAssertGreaterThanOrEqual(
                contrastRatio(secondary, background),
                3,
                "section labels must remain readable in \(style) mode"
            )
        }
    }

    func testDetailBodyKeepsScrollableRowsAndActionsInsidePhoneInsets() throws {
        for viewportWidth: CGFloat in [393, 440] {
            let expectedBodyWidth = viewportWidth - (2 * screenHPad)
            var laidOutWidth: CGFloat = 0
            var laidOutFrame: CGRect = .null
            let controller = UIHostingController(rootView:
                DetailNavigationTestHost {
                    DetailViewportFrame {
                        DetailBodyFrame {
                            VStack(alignment: .leading, spacing: 12) {
                                ItemMetadataBadgeRow(badges: [
                                    ItemMetadataBadge(
                                        kind: .episode,
                                        symbol: "rectangle.stack.fill",
                                        mark: "S4 E3",
                                        accessibilityLabel: "Season 4, Episode 3"
                                    ),
                                    ItemMetadataBadge(
                                        kind: .runtime,
                                        symbol: "clock.fill",
                                        mark: "42 min",
                                        accessibilityLabel: "42 min"
                                    ),
                                    ItemMetadataBadge(
                                        kind: .resolution,
                                        symbol: "tv.fill",
                                        mark: "1080P",
                                        accessibilityLabel: "1080P"
                                    ),
                                    ItemMetadataBadge(
                                        kind: .video,
                                        symbol: "film.fill",
                                        mark: "H.264",
                                        accessibilityLabel: "H.264"
                                    ),
                                ])

                                Text("'Til Death Do You Part")
                                    .font(.largeTitle.bold())
                                    .lineLimit(nil)
                                    .multilineTextAlignment(.leading)
                                    .frame(maxWidth: .infinity, alignment: .leading)

                                PrimaryButton(title: "Resume · 0:44", action: {})
                            }
                            .reportLayoutWidth()
                            .reportLayoutFrame()
                        }
                    }
                }
                .dynamicTypeSize(.xxLarge)
                .onPreferenceChange(LayoutWidthPreferenceKey.self) {
                    laidOutWidth = $0
                }
                .onPreferenceChange(LayoutFramePreferenceKey.self) {
                    laidOutFrame = $0
                }
            )

            controller.view.frame = CGRect(
                origin: .zero,
                size: CGSize(width: viewportWidth, height: 800)
            )
            let window = UIWindow(frame: controller.view.frame)
            window.rootViewController = controller
            window.makeKeyAndVisible()
            controller.view.setNeedsLayout()
            controller.view.layoutIfNeeded()
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))

            XCTAssertFalse(laidOutFrame.isNull)
            XCTAssertLessThanOrEqual(laidOutWidth, expectedBodyWidth + 0.5)
            XCTAssertGreaterThanOrEqual(laidOutFrame.minX, screenHPad - 1)
            XCTAssertLessThanOrEqual(
                laidOutFrame.maxX,
                viewportWidth - screenHPad + 1
            )
            window.isHidden = true
        }
    }

    func testPhoneDetailUsesAnIntegratedHeroAndCompactControls() {
        XCTAssertEqual(DetailView.presentation(kind: "movie", compact: true), .calm)
        XCTAssertEqual(DetailView.presentation(kind: "episode", compact: false), .calm)
        XCTAssertEqual(DetailView.presentation(kind: "video", compact: true), .calm)
        XCTAssertEqual(DetailView.presentation(kind: "book", compact: true), .mobile)
        XCTAssertEqual(DetailView.presentation(kind: "book", compact: false), .standard)
        XCTAssertGreaterThanOrEqual(IOSDetailMetrics.compactHeroHeight, 260)
        XCTAssertLessThanOrEqual(IOSDetailMetrics.compactHeroHeight, 300)
        XCTAssertGreaterThanOrEqual(IOSDetailMetrics.primaryControlHeight, 44)
        XCTAssertLessThanOrEqual(IOSDetailMetrics.primaryControlHeight, 48)
        XCTAssertGreaterThanOrEqual(IOSDetailMetrics.secondaryControlHeight, 44)
        XCTAssertEqual(IOSDetailMetrics.iconControlSize, 46)
    }

    func testCompactDetailKeepsThePrimaryActionOnItsOwnRow() {
        XCTAssertTrue(
            IOSDetailActionLayout.stacksPrimaryAction(horizontalSizeClass: .compact),
            "phone Resume text and timestamp must not share width with secondary actions"
        )
        XCTAssertTrue(
            IOSDetailActionLayout.stacksPrimaryAction(horizontalSizeClass: nil),
            "an unresolved compact environment should choose the safe stacked layout"
        )
        XCTAssertFalse(
            IOSDetailActionLayout.stacksPrimaryAction(horizontalSizeClass: .regular),
            "iPad has enough width for the established single-row layout"
        )
    }

    func testPhoneMetadataUsesCompactTextWithoutMediaPictograms() {
        let badges = [
            ItemMetadataBadge(
                kind: .year,
                symbol: "calendar",
                mark: "2025",
                accessibilityLabel: "2025"
            ),
            ItemMetadataBadge(
                kind: .runtime,
                symbol: "clock.fill",
                mark: "1 hr 58 min",
                accessibilityLabel: "1 hr 58 min"
            ),
            ItemMetadataBadge(
                kind: .resolution,
                symbol: "4k.tv.fill",
                mark: nil,
                accessibilityLabel: "4K"
            ),
        ]

        XCTAssertEqual(
            badges.map(ItemMetadataBadgeRow.compactLabel(for:)),
            ["2025", "1h 58m", "4K"]
        )
        XCTAssertEqual(
            badges.map(ItemMetadataBadgeRow.usesStyledMediaBadge(_:)),
            [false, false, true]
        )
    }

    func testPhoneResumeProgressIsClampedAndRuntimeIsTerse() {
        XCTAssertEqual(DetailView.compactRuntimeLabel(7_080_000), "1h 58m")
        XCTAssertEqual(DetailView.resumeFraction(positionMs: -1, durationMs: 100), 0)
        XCTAssertEqual(DetailView.resumeFraction(positionMs: 25, durationMs: 100), 0.25)
        XCTAssertEqual(DetailView.resumeFraction(positionMs: 200, durationMs: 100), 1)
    }

    func testPhoneHomeUsesOneCompactContinueFeature() {
        let first = Item(id: 1, kind: "movie", title: "First")
        let second = Item(id: 2, kind: "movie", title: "Second")

        XCTAssertTrue(HomeLayoutPolicy.usesFeaturedHero)
        XCTAssertEqual(
            HomeLayoutPolicy.continueWatchingShelfItems([first, second], layout: .standard).map(\.id),
            [2]
        )
        XCTAssertLessThanOrEqual(HomeHeroMetrics.compactHeight, 250)
        XCTAssertGreaterThanOrEqual(HomeHeroMetrics.cornerRadius, 16)
    }

    @MainActor
    func testPhoneHomeHeroKeepsEqualInsetsOnBothEdges() {
        let backdrop = UIGraphicsImageRenderer(
            size: CGSize(width: 160, height: 90)
        ).image { context in
            UIColor.red.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 160, height: 90))
        }

        for viewportWidth: CGFloat in [320, 375, 402, 430] {
            var heroFrame: CGRect = .null
            var contentFrame: CGRect = .null
            let controller = UIHostingController(rootView:
                NavigationStack {
                    ScrollView {
                        LazyVStack(alignment: .leading) {
                            NavigationLink(value: 1) {
                                ZStack(alignment: .bottomLeading) {
                                    Image(uiImage: backdrop)
                                        .resizable()
                                        .aspectRatio(contentMode: .fill)
                                        .modifier(IOSHomeHeroArtworkLayout())
                                    VStack(alignment: .leading) {
                                        Text("CONTINUE")
                                        Text("Featured movie")
                                        Color.clear.frame(height: 3)
                                        Label("Resume", systemImage: "play.fill")
                                    }
                                    .background {
                                        GeometryReader { geometry in
                                            Color.clear.preference(
                                                key: HeroContentFramePreferenceKey.self,
                                                value: geometry.frame(in: .global)
                                            )
                                        }
                                    }
                                    .padding(16)
                                }
                                .modifier(IOSHomeHeroCardLayout())
                                .reportLayoutFrame()
                            }
                            .featuredButtonStyle()
                            .modifier(IOSHomeHeroLayout(compact: true))
                        }
                    }
                    .navigationDestination(for: Int.self) { _ in Color.clear }
                }
                .onPreferenceChange(LayoutFramePreferenceKey.self) {
                    heroFrame = $0
                }
                .onPreferenceChange(HeroContentFramePreferenceKey.self) {
                    contentFrame = $0
                }
            )

            controller.view.frame = CGRect(
                origin: .zero,
                size: CGSize(width: viewportWidth, height: HomeHeroMetrics.compactHeight)
            )
            let window = UIWindow(frame: controller.view.frame)
            window.rootViewController = controller
            window.makeKeyAndVisible()
            controller.view.setNeedsLayout()
            controller.view.layoutIfNeeded()
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.1))

            XCTAssertFalse(heroFrame.isNull)
            XCTAssertEqual(heroFrame.minX, HomeHeroMetrics.horizontalInset, accuracy: 0.5)
            XCTAssertEqual(
                heroFrame.maxX,
                viewportWidth - HomeHeroMetrics.horizontalInset,
                accuracy: 0.5
            )
            XCTAssertFalse(contentFrame.isNull)
            XCTAssertEqual(contentFrame.minX, heroFrame.minX + 16, accuracy: 0.5)
            XCTAssertEqual(contentFrame.maxX, heroFrame.maxX - 16, accuracy: 0.5)
            window.isHidden = true
        }
    }

    private func contrastRatio(_ foreground: UIColor, _ background: UIColor) -> CGFloat {
        let lighter = max(relativeLuminance(foreground), relativeLuminance(background))
        let darker = min(relativeLuminance(foreground), relativeLuminance(background))
        return (lighter + 0.05) / (darker + 0.05)
    }

    private func relativeLuminance(_ color: UIColor) -> CGFloat {
        var red: CGFloat = 0
        var green: CGFloat = 0
        var blue: CGFloat = 0
        var alpha: CGFloat = 0
        XCTAssertTrue(color.getRed(&red, green: &green, blue: &blue, alpha: &alpha))

        func linear(_ component: CGFloat) -> CGFloat {
            component <= 0.04045
                ? component / 12.92
                : pow((component + 0.055) / 1.055, 2.4)
        }

        return 0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue)
    }
    #endif

    func testEpisodeBreadcrumbLinksToTheShowAndSeasonInOrder() {
        let show = Item(id: 10, kind: "show", title: "Shameless")
        let season = Item(id: 20, kind: "season", title: "Season 1")

        XCTAssertEqual(
            [show, season].map(DetailBreadcrumb.destination(for:)),
            [.item(10), .item(20)]
        )
        XCTAssertGreaterThanOrEqual(DetailBreadcrumbMetrics.itemSpacing, 6)
        XCTAssertLessThanOrEqual(DetailBreadcrumbMetrics.verticalPadding, 4)
        XCTAssertLessThanOrEqual(DetailBreadcrumbMetrics.focusStrokeWidth, 1)
    }

    func testEpisodeCardRegionsKeepPlayAndDetailActionsSeparate() {
        XCTAssertEqual(DetailView.seriesChildStyle(for: "show"), .poster)
        XCTAssertEqual(DetailView.seriesChildStyle(for: "season"), .episode)
        XCTAssertEqual(
            episodeCardAction(for: .artwork, itemID: 72),
            .play
        )
        XCTAssertEqual(
            episodeCardAction(for: .copy, itemID: 72),
            .navigate(.item(72))
        )
        XCTAssertEqual(tvEpisodeCardSelectionAction(), .play)

        var item = Item(id: 72, kind: "episode", title: "The Target")
        item.episodeNumber = 3
        item.airDate = "2026-08-13T12:00:00Z"
        item.runtimeMs = 3_600_000
        item.resolution = 2_160
        item.watch = Watch(positionMs: 900_000, durationMs: 3_600_000, watched: false)
        XCTAssertEqual(episodeCardPlayAccessibilityLabel(item), "Play 3. The Target")
        XCTAssertEqual(
            episodeCardDetailsAccessibilityLabel(item),
            "View details for 3. The Target"
        )
        XCTAssertNotEqual(
            episodeCardPlayAccessibilityLabel(item),
            episodeCardDetailsAccessibilityLabel(item)
        )
        XCTAssertEqual(
            episodeCardPlayAccessibilityValue(item, isStarting: false),
            "In progress, 45m left"
        )
        XCTAssertEqual(
            episodeCardDetailsAccessibilityValue(item),
            "2026-08-13   1:00:00   45m left, 4K"
        )
        XCTAssertEqual(
            tvEpisodeCardAccessibilityValue(item, isStarting: false),
            "In progress, 45m left, 2026-08-13   1:00:00   45m left, 4K"
        )
        XCTAssertEqual(
            episodeCardPlayAccessibilityValue(item, isStarting: true),
            "Starting playback"
        )
        item.watch?.watched = true
        XCTAssertEqual(
            episodeCardPlayAccessibilityValue(item, isStarting: false),
            "Watched"
        )
        XCTAssertTrue(episodeCardIsStarting(startingEpisodeID: 72, itemID: 72))
        XCTAssertFalse(episodeCardIsStarting(startingEpisodeID: 73, itemID: 72))
    }

    #if os(tvOS)
    func testTVHomeStartsWithMediaRailsInsteadOfAFeaturedBillboard() {
        XCTAssertFalse(HomeLayoutPolicy.usesFeaturedHero)
        XCTAssertEqual(HomeLayoutPolicy.continueWatchingCopyStyle, .accentPanel)
        XCTAssertEqual(
            HomeLayoutPolicy.topLevelTabs,
            ["Home", "Libraries", "Search", "Settings"]
        )
        XCTAssertLessThanOrEqual(LandscapeAccentPanelMetrics.fillOpacity, 0.06)
        XCTAssertLessThanOrEqual(LandscapeAccentPanelMetrics.strokeOpacity, 0.18)
        XCTAssertLessThanOrEqual(LandscapeAccentPanelMetrics.strokeWidth, 0.5)
    }

    func testTVSeriesDetailKeepsCorrectArtworkRatioAndVisibleChildShelf() {
        XCTAssertEqual(
            TVSeriesDetailMetrics.posterHeight / TVSeriesDetailMetrics.posterWidth,
            1.5,
            accuracy: 0.001
        )
        XCTAssertLessThanOrEqual(
            TVSeriesDetailMetrics.headerHeight + 320,
            900,
            "the first row must begin inside the usable area below the tvOS tab bar"
        )
    }

    func testTVSeriesAndSeasonShelvesAcceptDirectionalFocusFromTheirHeaders() {
        let systemSectionType = String(
            reflecting: type(of: TVNavigationFocusSection(content: EmptyView()).body)
        )
        XCTAssertTrue(
            systemSectionType.contains("_FocusSectionModifier"),
            "the shared focus wrapper must apply SwiftUI's system focus section"
        )

        let mediaRowType = String(
            reflecting: type(of: MediaRow(title: "Seasons", items: []).body)
        )
        XCTAssertTrue(
            mediaRowType.contains("TVNavigationFocusSection"),
            "show and season MediaRow shelves must retain the directional focus wrapper"
        )

        let comingSoonType = String(
            reflecting: type(of: ComingSoonRow(entries: []).body)
        )
        XCTAssertTrue(
            comingSoonType.contains("TVNavigationFocusSection"),
            "Coming Soon must not become the unsectioned shelf below a sectioned Home row"
        )

        let detailType = String(reflecting: type(of: DetailView(itemId: 1).body))
        let focusWrapperCount = detailType.components(separatedBy: "TVNavigationFocusSection").count - 1
        XCTAssertGreaterThanOrEqual(
            focusWrapperCount,
            2,
            "both the series header and the playable-detail hero must remain focus sections"
        )
    }

    func testTVPlayableDetailUsesOneCinematicViewportAndUsefulMetadata() throws {
        XCTAssertEqual(DetailView.presentation(kind: "movie", compact: false), .tvPlayable)
        XCTAssertEqual(DetailView.presentation(kind: "episode", compact: false), .tvPlayable)
        XCTAssertEqual(DetailView.presentation(kind: "video", compact: false), .tvPlayable)
        XCTAssertEqual(DetailView.presentation(kind: "show", compact: false), .tvSeries)
        XCTAssertEqual(DetailView.presentation(kind: "season", compact: false), .tvSeries)
        XCTAssertLessThanOrEqual(
            TVPlayableDetailMetrics.heroHeight,
            720,
            "title, synopsis, and actions must remain visible below the tvOS tab bar"
        )
        XCTAssertGreaterThanOrEqual(TVPlayableDetailMetrics.copyWidth, 800)
        XCTAssertLessThanOrEqual(
            TVPlayableDetailMetrics.bottomInset,
            32,
            "the information group belongs against the lower television edge"
        )

        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let item = try decoder.decode(
            Item.self,
            from: Data(#"{"id":7,"kind":"episode","title":"Fray","year":2026,"season_number":4,"episode_number":2,"runtime_ms":3245000}"#.utf8)
        )
        let file = try decoder.decode(
            MediaFile.self,
            from: Data(#"{"id":11,"duration_ms":3245000,"container":"mkv","video_codec":"hevc","height":2160}"#.utf8)
        )

        XCTAssertEqual(
            DetailView.tvPlayableMetadata(item, file: file, durationMs: file.durationMs),
            "Season 4, Episode 2   ·   54 min   ·   4K   ·   HEVC"
        )
        XCTAssertEqual(
            DetailView.tvPlayableMetadataParts(item, file: file, durationMs: file.durationMs),
            ["Season 4, Episode 2", "54 min", "4K", "HEVC"]
        )
        let badges = DetailView.tvPlayableBadges(
            item,
            file: file,
            durationMs: file.durationMs
        )
        XCTAssertEqual(
            badges.map(\.symbol),
            ["rectangle.stack.fill", "clock.fill", "4k.tv.fill", "film.fill"]
        )
        XCTAssertEqual(badges.map(\.accessibilityLabel), [
            "Season 4, Episode 2", "54 min", "4K", "HEVC",
        ])
    }

    /// The capsule row became one quiet line carrying exactly the same facts,
    /// and a resumable title says how much is left in plain words.
    func testTVPlayableFactLineKeepsEveryBadgeFactOnOneLine() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let item = try decoder.decode(
            Item.self,
            from: Data(#"{"id":7,"kind":"episode","title":"Fray","year":2026,"season_number":4,"episode_number":2,"runtime_ms":3245000}"#.utf8)
        )
        let file = try decoder.decode(
            MediaFile.self,
            from: Data(#"{"id":11,"duration_ms":3245000,"container":"mkv","video_codec":"hevc","height":2160}"#.utf8)
        )
        let badges = DetailView.tvPlayableBadges(item, file: file, durationMs: file.durationMs)
        XCTAssertEqual(
            DetailView.tvPlayableFactLine(item, file: file, durationMs: file.durationMs),
            badges.map(\.accessibilityLabel).joined(separator: " · ")
        )
        XCTAssertEqual(
            DetailView.tvPlayableFactLine(item, file: file, durationMs: file.durationMs),
            "Season 4, Episode 2 · 54 min · 4K · HEVC"
        )
        XCTAssertEqual(
            DetailView.tvTimeLeftLabel(positionMs: 3_720_000, durationMs: 8_040_000),
            "1 hr 12 min left"
        )

        // A single-track, single-file title has no Audio button, so its
        // audio format must still be on the page: the fact line carries it.
        var oneTrack = file
        oneTrack.audioStreams = [
            AudioTrack(index: 0, codec: "eac3", channels: 6, language: "eng", title: nil, default: true)
        ]
        XCTAssertTrue(
            DetailView.tvPlayableFactLine(item, file: oneTrack, durationMs: oneTrack.durationMs)
                .contains("Dolby Digital Plus"),
            DetailView.tvPlayableFactLine(item, file: oneTrack, durationMs: oneTrack.durationMs)
        )
    }

    func testTVActionButtonsRemainReadableWithAndWithoutFocus() {
        for prominent in [false, true] {
            for focused in [false, true] {
                let foreground = TVReadableButtonStyle.foregroundColor(
                    prominent: prominent,
                    focused: focused
                )
                let background = TVReadableButtonStyle.backgroundColor(
                    prominent: prominent,
                    focused: focused
                )

                XCTAssertGreaterThanOrEqual(
                    contrastRatio(foreground, composited(background, over: Palette.bg)),
                    4.5,
                    "prominent=\(prominent), focused=\(focused)"
                )
            }
        }
        // White means focus: a focused button is solid `onBg` with `bg` ink,
        // and the accent never fills a button.
        XCTAssertEqual(
            contrastRatio(TVReadableButtonStyle.backgroundColor(prominent: true, focused: true), Palette.onBg),
            1,
            accuracy: 0.001
        )
        XCTAssertEqual(
            contrastRatio(TVReadableButtonStyle.foregroundColor(prominent: true, focused: true), Palette.bg),
            1,
            accuracy: 0.001
        )
    }

    func testTVShelfActionsRemainReadableWithAndWithoutFocus() {
        for focused in [false, true] {
            XCTAssertGreaterThanOrEqual(
                contrastRatio(
                    TVShelfActionButtonStyle.foregroundColor(focused: focused),
                    composited(TVShelfActionButtonStyle.backgroundColor(focused: focused), over: Palette.bg)
                ),
                4.5,
                "focused=\(focused)"
            )
        }
    }

    func testTVMediaCardFocusIsAWhiteRingOutsideTheCard() {
        XCTAssertEqual(TVMediaCardButtonStyle.ringWidth, 4)
        XCTAssertEqual(TVMediaCardButtonStyle.contentClearance, 6)
        XCTAssertEqual(TVMediaCardButtonStyle.focusScale, 1.06, accuracy: 0.001)
    }

    func testTVPlayerChromeIsLabelledPillsAndAnObviousTimelineFocus() {
        XCTAssertEqual(TVPlayerControlButtonStyle.height, 64)
        XCTAssertEqual(TVPlayerControlButtonStyle.minWidth, 64)
        XCTAssertEqual(TVPlayerControlButtonStyle.fontSize, 24)
        XCTAssertEqual(TVPlayerControlButtonStyle.iconSize, 26)
        XCTAssertEqual(TVPlayerChromeMetrics.titleFontSize, 48)
        XCTAssertEqual(TVPlayerChromeMetrics.subtitleFontSize, 27)
        XCTAssertEqual(TVPlayerChromeMetrics.timeFontSize, 27)
        XCTAssertEqual(TVPlayerChromeMetrics.timelineHeight, 8)
        XCTAssertEqual(TVPlayerChromeMetrics.focusedTimelineHeight, 14)
        XCTAssertEqual(TVPlayerChromeMetrics.knobSize, 30)
        XCTAssertGreaterThan(TVPlayerChromeMetrics.knobHaloSize, TVPlayerChromeMetrics.knobSize)
        XCTAssertEqual(PlayerView.tvShortValue("English 5.1"), "English 5.1")
        XCTAssertEqual(PlayerView.tvShortValue("A very long commentary track title").count, 12)
    }

    func testTVPlaybackInfoFitsTheSafeCanvasAtTenFootScale() {
        let layout = PlaybackInfoLayout.resolve(size: CGSize(width: 1920, height: 1080), safeTop: 0,
                                                regularWidth: true, compactHeight: false,
                                                television: true, videoAspect: nil)
        XCTAssertEqual(layout.panel.width, 1920 * PlaybackInfoLayout.televisionShare)
        XCTAssertLessThanOrEqual(layout.panel.maxX, 1920)
        XCTAssertLessThanOrEqual(layout.panel.maxY, 1080)
        #if os(tvOS)
        XCTAssertEqual(PlaybackInfoStyle.target, 66)
        #endif
    }

    func testPlaybackInfoResolutionKeepsUnknownDistinctFromAValidPicture() {
        XCTAssertNil(PlaybackInfoFormat.resolution(nil, nil))
        XCTAssertNil(PlaybackInfoFormat.resolution(0, 0))
        XCTAssertNil(PlaybackInfoFormat.resolution(1920, 0))
        XCTAssertEqual(PlaybackInfoFormat.resolution(1920, 1080), "1920×1080")
    }

    func testPlaybackInfoPreservesStoredModesAndAddsDetails() {
        XCTAssertEqual(PlaybackStatsMode.allCases.map(\.rawValue), ["mini", "standard", "details", "debug"])
        XCTAssertEqual(PlaybackStatsMode.defaultsKey, "plurx.playbackInfoMode")
    }

    func testShelfMetadataUsesMediaFactsInsteadOfLibraryCategory() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let episode = try decoder.decode(
            Item.self,
            from: Data(#"{"id":1,"kind":"episode","title":"Fray","season_number":4,"episode_number":2,"year":2026,"watch":{"position_ms":600000,"duration_ms":3240000}}"#.utf8)
        )
        let movie = try decoder.decode(
            Item.self,
            from: Data(#"{"id":2,"kind":"movie","title":"reference film F","year":2025,"resolution":2160,"watch":{"position_ms":300000,"duration_ms":7200000}}"#.utf8)
        )

        XCTAssertEqual(cardShelfMetadata(episode), "S4 E2  44m left")
        XCTAssertEqual(cardShelfMetadata(movie), "2025  115m left")
        XCTAssertEqual(resolutionLabel(movie.resolution), "4K")
        XCTAssertEqual(resolutionLabel(1_440), "1440p")
        XCTAssertEqual(resolutionLabel(width: 3_840, height: 1_600), "4K")
        XCTAssertFalse(cardShelfMetadata(movie).contains("4K"))
        XCTAssertFalse(cardShelfMetadata(episode).contains("TV"))
        XCTAssertFalse(cardShelfMetadata(movie).contains("Movies"))
    }

    func testMixedLandscapeShelfReservesEpisodeSubtitleLine() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let movie = try decoder.decode(
            Item.self,
            from: Data(#"{"id":1,"kind":"movie","title":"reference film F","year":2025}"#.utf8)
        )
        let episode = try decoder.decode(
            Item.self,
            from: Data(#"{"id":2,"kind":"episode","title":"Fray","show_title":"FROM","season_number":4,"episode_number":2}"#.utf8)
        )

        XCTAssertFalse(landscapeShelfNeedsEpisodeSubtitleLine([movie]))
        XCTAssertTrue(landscapeShelfNeedsEpisodeSubtitleLine([movie, episode]))
    }

    func testContinueWatchingUsesTwoRowsAndRightAlignedTimeCopy() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let episode = try decoder.decode(
            Item.self,
            from: Data(#"{"id":1,"kind":"episode","title":"Fray","show_title":"FROM","season_number":4,"episode_number":2,"watch":{"position_ms":600000,"duration_ms":3240000}}"#.utf8)
        )
        let movie = try decoder.decode(
            Item.self,
            from: Data(#"{"id":2,"kind":"movie","title":"reference film F","year":2025,"watch":{"position_ms":300000,"duration_ms":7200000}}"#.utf8)
        )

        XCTAssertEqual(continueWatchingDetail(episode), "S4 E2  Fray")
        XCTAssertEqual(continueWatchingTimeRemaining(episode), "44m left")
        XCTAssertEqual(continueWatchingDetail(movie), "2025")
        XCTAssertEqual(continueWatchingTimeRemaining(movie), "115m left")
    }

    /// Flattens a translucent fill over the surface it sits on, so contrast
    /// is measured against what the viewer actually sees.
    private func composited(_ color: Color, over base: Color) -> Color {
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
        var br: CGFloat = 0, bg: CGFloat = 0, bb: CGFloat = 0, ba: CGFloat = 0
        XCTAssertTrue(UIColor(color).getRed(&r, green: &g, blue: &b, alpha: &a))
        XCTAssertTrue(UIColor(base).getRed(&br, green: &bg, blue: &bb, alpha: &ba))
        return Color(
            red: Double(r * a + br * (1 - a)),
            green: Double(g * a + bg * (1 - a)),
            blue: Double(b * a + bb * (1 - a))
        )
    }

    private func contrastRatio(_ foreground: Color, _ background: Color) -> CGFloat {
        let lighter = max(relativeLuminance(foreground), relativeLuminance(background))
        let darker = min(relativeLuminance(foreground), relativeLuminance(background))
        return (lighter + 0.05) / (darker + 0.05)
    }

    private func relativeLuminance(_ color: Color) -> CGFloat {
        var red: CGFloat = 0
        var green: CGFloat = 0
        var blue: CGFloat = 0
        var alpha: CGFloat = 0
        XCTAssertTrue(UIColor(color).getRed(&red, green: &green, blue: &blue, alpha: &alpha))

        func linear(_ component: CGFloat) -> CGFloat {
            component <= 0.04045
                ? component / 12.92
                : pow((component + 0.055) / 1.055, 2.4)
        }

        return 0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue)
    }
    #endif

    func testNativeItemDecodesLibraryProvenanceAndSortFields() throws {
        let json = #"{"id":7,"library_id":12,"kind":"movie","title":"Feature","added_at":99,"updated_at":101}"#
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase

        let item = try decoder.decode(Item.self, from: Data(json.utf8))

        XCTAssertEqual(item.libraryId, 12)
        XCTAssertEqual(item.addedAt, 99)
        XCTAssertEqual(item.updatedAt, 101)
    }

    func testWatchFiltersMatchWebClientSemantics() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        func item(_ watch: String) throws -> Item {
            let json = "{\"id\":1,\"kind\":\"movie\",\"title\":\"Feature\",\"watch\":\(watch)}"
            return try decoder.decode(Item.self, from: Data(json.utf8))
        }
        let unwatched = try item("{\"position_ms\":0,\"watched\":false}")
        let progressing = try item("{\"position_ms\":4000,\"watched\":false}")
        let watched = try item("{\"position_ms\":0,\"watched\":true}")

        XCTAssertTrue(AppModel.matches(unwatched, filter: .unwatched))
        XCTAssertTrue(AppModel.matches(progressing, filter: .inProgress))
        XCTAssertTrue(AppModel.matches(watched, filter: .watched))
        XCTAssertFalse(AppModel.matches(progressing, filter: .unwatched))
    }

    /// A show has no watch row: the state lives on its episodes, which a
    /// library page does not contain. Before the server started attaching
    /// `rollup` to containers, a TV grid's "Watched" and "In progress" filtered
    /// to nothing at all and "Unwatched" listed finished series — this pins the
    /// three buckets the acceptance case asks for, on one page of shows.
    func testShowLibraryFiltersClassifyContainersFromTheirRollup() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        func show(_ id: Int, _ rollup: String) throws -> Item {
            try decoder.decode(Item.self, from: Data(
                "{\"id\":\(id),\"kind\":\"show\",\"title\":\"Series\",\"rollup\":\(rollup)}".utf8
            ))
        }
        let finished = try show(1, "{\"leaves\":24,\"watched\":24}")
        let halfWatched = try show(2, "{\"leaves\":24,\"watched\":11}")
        let untouched = try show(3, "{\"leaves\":24,\"watched\":0}")

        XCTAssertEqual(AppModel.watchState(of: finished), .watched)
        XCTAssertEqual(AppModel.watchState(of: halfWatched), .inProgress)
        XCTAssertEqual(AppModel.watchState(of: untouched), .unwatched)

        let page = [finished, halfWatched, untouched]
        XCTAssertEqual(page.filter { AppModel.matches($0, filter: .watched) }.map(\.id), [1])
        XCTAssertEqual(page.filter { AppModel.matches($0, filter: .inProgress) }.map(\.id), [2])
        XCTAssertEqual(page.filter { AppModel.matches($0, filter: .unwatched) }.map(\.id), [3])
        XCTAssertEqual(page.filter { AppModel.matches($0, filter: .all) }.count, 3)

        // A container the server could not roll up (no episodes yet) is not
        // silently called watched: an empty rollup falls through to `watch`.
        let empty = try show(4, "{\"leaves\":0,\"watched\":0}")
        XCTAssertEqual(AppModel.watchState(of: empty), .unwatched)

        // Leaves are untouched by any of this — they still answer from `watch`.
        let episode = try decoder.decode(Item.self, from: Data(
            #"{"id":5,"kind":"episode","title":"Fray","watch":{"position_ms":600000,"watched":false}}"#.utf8
        ))
        XCTAssertEqual(AppModel.watchState(of: episode), .inProgress)
    }

    /// After bootstrap, a rotated or revoked bearer has to end the session
    /// rather than degrade every screen to "Server returned 401" while the app
    /// still looks signed in. The classification is the testable half; the
    /// effect (`clearToken` + `.needLogin`) hangs off it in `noteAuthFailure`.
    func testRevokedTokenIsRecognizedAsAnExpiredSessionAndNothingElseIs() {
        XCTAssertTrue(AppModel.isSessionExpired(APIError.http(401)))
        XCTAssertTrue(AppModel.isSessionExpired(APIError.http(403)))
        XCTAssertFalse(AppModel.isSessionExpired(APIError.http(404)))
        XCTAssertFalse(AppModel.isSessionExpired(APIError.http(500)))
        XCTAssertFalse(AppModel.isSessionExpired(APIError.transport("The request timed out.")))
        XCTAssertFalse(AppModel.isSessionExpired(APIError.badURL))
        XCTAssertFalse(AppModel.isSessionExpired(CancellationError()))
        XCTAssertFalse(AppModel.isSessionExpired(URLError(.notConnectedToInternet)))
    }

    /// Posters are decoded to the cell that will draw them, not to their full
    /// raster. A 400×600 source through a 120-pixel ceiling comes back inside
    /// that ceiling with its aspect intact — the whole reason a tvOS
    /// `.extraLarge` grid stops decoding megabytes per cell.
    func testPosterArtworkDecodesDownToTheCellThatWillDrawIt() throws {
        let format = UIGraphicsImageRendererFormat.preferred()
        format.scale = 1
        let renderer = UIGraphicsImageRenderer(
            size: CGSize(width: 400, height: 600),
            format: format
        )
        let data = renderer.pngData { context in
            UIColor.red.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 400, height: 600))
        }

        let downsampled = try XCTUnwrap(AuthImageCache.downsample(data, maxPixelSize: 120))
        XCTAssertLessThanOrEqual(max(downsampled.size.width, downsampled.size.height), 120)
        XCTAssertGreaterThan(max(downsampled.size.width, downsampled.size.height), 60)
        XCTAssertLessThan(downsampled.size.width, downsampled.size.height)

        // Bytes that are not an image stay nil rather than becoming a blank
        // placeholder that never retries.
        XCTAssertNil(AuthImageCache.downsample(Data("not an image".utf8), maxPixelSize: 120))

        // Cache identity: the same path is a different picture on another
        // server, and the same picture is a different decode at another size.
        let poster = AuthImageCache.key(origin: "http://a:32400", path: "/i/7", maxPixelSize: 300)
        XCTAssertNotEqual(
            poster,
            AuthImageCache.key(origin: "http://b:32400", path: "/i/7", maxPixelSize: 300)
        )
        XCTAssertNotEqual(
            poster,
            AuthImageCache.key(origin: "http://a:32400", path: "/i/7", maxPixelSize: 900)
        )
        XCTAssertEqual(
            poster,
            AuthImageCache.key(origin: "http://a:32400", path: "/i/7", maxPixelSize: 300)
        )
    }

    func testArtworkCacheIdentityAndFreshnessFollowTheSourceURL() {
        XCTAssertNotEqual(
            AuthImageCache.sourceKey(origin: "http://a:32400", path: "/images/one.jpg"),
            AuthImageCache.sourceKey(origin: "http://a:32400", path: "/images/two.jpg")
        )
        XCTAssertNotEqual(
            AuthImageCache.sourceKey(origin: "http://a:32400", path: "/images/one.jpg"),
            AuthImageCache.sourceKey(origin: "http://b:32400", path: "/images/one.jpg")
        )
        XCTAssertEqual(
            AuthImageCache.sourceKey(origin: "http://a:32400", path: "https://cdn.test/a.jpg"),
            AuthImageCache.sourceKey(origin: "http://b:32400", path: "https://cdn.test/a.jpg")
        )

        let now = Date(timeIntervalSince1970: 2_000_000_000)
        XCTAssertTrue(
            AuthImageCache.isFresh(
                storedAt: now.addingTimeInterval(-AuthImageCache.freshAge),
                now: now
            )
        )
        XCTAssertFalse(
            AuthImageCache.isFresh(
                storedAt: now.addingTimeInterval(-AuthImageCache.freshAge - 1),
                now: now
            )
        )
    }

    func testArtworkHTTPFailureClassificationPreservesStaleFallbacks() {
        for status in [200, 204, 299] {
            XCTAssertEqual(AuthImageCache.classify(statusCode: status), .success)
        }
        for status in [401, 403, 404, 410] {
            XCTAssertEqual(AuthImageCache.classify(statusCode: status), .terminalFailure)
        }
        for status in [300, 400, 408, 429, 500, 502, 599] {
            XCTAssertEqual(AuthImageCache.classify(statusCode: status), .transientFailure)
        }
    }

    func testArtworkDiskCacheSurvivesRecreationAndExpiresOldEntries() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("plurx-artwork-tests-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let now = Date(timeIntervalSince1970: 2_000_000_000)
        let bytes = Data("persistent artwork".utf8)
        let first = AuthImageDiskCache(
            directory: directory,
            byteLimit: 10_000,
            maximumStaleAge: 30 * 24 * 60 * 60
        )
        await first.store(bytes, for: "http://server/images/poster.jpg", storedAt: now)

        // A new cache object models the next app process opening the same
        // Caches directory.
        let reopened = AuthImageDiskCache(
            directory: directory,
            byteLimit: 10_000,
            maximumStaleAge: 30 * 24 * 60 * 60
        )
        let persisted = await reopened.entry(
            for: "http://server/images/poster.jpg",
            now: now.addingTimeInterval(60)
        )
        XCTAssertEqual(persisted?.data, bytes)
        XCTAssertEqual(persisted?.storedAt, now)

        let expiredKey = "http://server/images/expired.jpg"
        await reopened.store(
            bytes,
            for: expiredKey,
            storedAt: now.addingTimeInterval(-(31 * 24 * 60 * 60))
        )
        let expired = await reopened.entry(for: expiredKey, now: now)
        XCTAssertNil(expired)
    }

    func testArtworkDiskCacheEvictsTheLeastRecentlyUsedEntryAtItsByteLimit() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("plurx-artwork-lru-tests-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let cache = AuthImageDiskCache(
            directory: directory,
            byteLimit: 3_000,
            maximumStaleAge: 30 * 24 * 60 * 60
        )
        let now = Date(timeIntervalSince1970: 2_000_000_000)
        let bytes = Data(repeating: 7, count: 1_200)
        await cache.store(bytes, for: "first", storedAt: now.addingTimeInterval(-3))
        await cache.store(bytes, for: "second", storedAt: now.addingTimeInterval(-2))
        _ = await cache.entry(for: "first", now: now.addingTimeInterval(-1))
        await cache.store(bytes, for: "third", storedAt: now)

        let first = await cache.entry(for: "first", now: now)
        let second = await cache.entry(for: "second", now: now)
        let third = await cache.entry(for: "third", now: now)
        XCTAssertNotNil(first)
        XCTAssertNil(second)
        XCTAssertNotNil(third)
        XCTAssertEqual(AuthImageDiskCache.token(for: "first").count, 64)
        XCTAssertNotEqual(
            AuthImageDiskCache.token(for: "first"),
            AuthImageDiskCache.token(for: "third")
        )
    }

    func testArtworkDiskCacheRejectsAnInflightStoreAfterClear() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("plurx-artwork-generation-tests-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let cache = AuthImageDiskCache(
            directory: directory,
            byteLimit: 10_000,
            maximumStaleAge: 30 * 24 * 60 * 60
        )
        let oldGeneration = await cache.currentGeneration()
        await cache.removeAll()

        let accepted = await cache.store(
            Data("old server artwork".utf8),
            for: "http://old-server/images/poster.jpg",
            generation: oldGeneration
        )

        XCTAssertFalse(accepted)
        let entry = await cache.entry(for: "http://old-server/images/poster.jpg")
        XCTAssertNil(entry)
    }

    func testArtworkCacheClearIsWiredToTheDiskCache() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("plurx-artwork-clear-tests-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let diskCache = AuthImageDiskCache(
            directory: directory,
            byteLimit: 10_000,
            maximumStaleAge: 30 * 24 * 60 * 60
        )
        let session = URLSession(configuration: .ephemeral)
        defer { session.invalidateAndCancel() }
        let cache = AuthImageCache(diskCache: diskCache, session: session)
        let source = "http://server/images/poster.jpg"
        await diskCache.store(Data("private artwork".utf8), for: source)

        cache.clear()

        var entry = await diskCache.entry(for: source)
        for _ in 0..<100 where entry != nil {
            try? await Task.sleep(nanoseconds: 10_000_000)
            entry = await diskCache.entry(for: source)
        }
        XCTAssertNil(entry)
    }

    func testArtworkDownloadCoalescingCancelsOnlyAfterTheLastWaiterLeaves() async {
        let coordinator = AuthImageDownloadCoordinator()
        let probe = ArtworkDownloadProbe()
        let key = "http://server/images/poster.jpg"
        let first = Task {
            await coordinator.download(key) { await probe.runUntilCancelled() }
        }

        var waiters = 0
        for _ in 0..<100 where waiters != 1 {
            waiters = await coordinator.waiterCount(for: key)
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(waiters, 1)

        let second = Task {
            await coordinator.download(key) { await probe.runUntilCancelled() }
        }
        for _ in 0..<100 where waiters != 2 {
            waiters = await coordinator.waiterCount(for: key)
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(waiters, 2)

        first.cancel()
        for _ in 0..<100 where waiters != 1 {
            waiters = await coordinator.waiterCount(for: key)
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        let afterFirstCancel = await probe.snapshot()
        XCTAssertEqual(waiters, 1)
        XCTAssertEqual(afterFirstCancel.cancellations, 0)

        second.cancel()
        let firstResult = await first.value
        let secondResult = await second.value
        let final = await probe.snapshot()
        if case .transientFailure = firstResult {} else {
            XCTFail("cancelled shared download should be transient")
        }
        if case .transientFailure = secondResult {} else {
            XCTFail("cancelled shared download should be transient")
        }
        XCTAssertEqual(final.starts, 1)
        XCTAssertEqual(final.cancellations, 1)
        let finalWaiters = await coordinator.waiterCount(for: key)
        XCTAssertEqual(finalWaiters, 0)
    }

    func testPluralServerLibraryKindsMapToNativeCollections() {
        XCTAssertEqual(AppModel.canonicalLibraryKind("movies"), "movie")
        XCTAssertEqual(AppModel.canonicalLibraryKind("shows"), "show")
        XCTAssertEqual(AppModel.canonicalLibraryKind("books"), "book")
        XCTAssertEqual(AppModel.canonicalLibraryKind("home"), "home")
        XCTAssertEqual(AppModel.canonicalLibraryKind("MOVIES"), "movie")
    }

    func testAudiobookDetailDecodesPartsChaptersAndSelectsTheResumePart() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let detail = try decoder.decode(ItemDetail.self, from: Data(#"""
        {
          "item":{"id":44,"kind":"audiobook","title":"The Long Book","runtime_ms":300000},
          "files":[
            {"id":440,"filename":"01.m4b","duration_ms":120000,"part_offset_ms":0,
             "container":"mov,mp4,m4a,3gp,3g2,mj2","audio_streams":[{"index":0,"codec":"aac","default":true}],
             "chapters":[{"index":0,"title":"Opening","start_ms":0,"end_ms":60000}]},
            {"id":441,"filename":"02.m4b","duration_ms":180000,"part_offset_ms":120000}
          ]
        }
        """#.utf8))

        XCTAssertTrue(detail.item.isAudiobook)
        XCTAssertTrue(detail.item.isPlayable)
        XCTAssertEqual(detail.files?.first?.audioStreams?.first?.codec, "aac")
        XCTAssertEqual(detail.files?.first?.chapters?.first?.title, "Opening")
        XCTAssertEqual(DetailView.playbackFile(in: detail, positionMs: 119_999)?.id, 440)
        XCTAssertEqual(DetailView.playbackFile(in: detail, positionMs: 120_000)?.id, 441)
    }

    func testAudiobookTimelineRoundTripsProgressAndAdvancesPastMissingParts() throws {
        let fixtureURL = try XCTUnwrap(
            Bundle(for: AppleClientTests.self).url(
                forResource: "native-api",
                withExtension: "json"
            )
        )
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let fixture = try decoder.decode(
            NativeAPIContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
        var files = try XCTUnwrap(fixture.audiobookDetail.files)

        let local = AudiobookTimeline.localPosition(
            globalPositionMs: 75_000,
            partOffsetMs: 60_000
        )
        XCTAssertEqual(local, 15_000)
        XCTAssertEqual(
            AudiobookTimeline.globalPosition(
                localPositionMs: local,
                partOffsetMs: 60_000
            ),
            75_000
        )

        files[1].available = false
        XCTAssertEqual(
            AudiobookTimeline.nextFile(after: files[0].id, in: files)?.id,
            files[2].id,
            "natural end skips an unavailable physical part"
        )
        XCTAssertNil(AudiobookTimeline.nextFile(after: files[2].id, in: files))
    }

    func testPosterSizesAreOrderedAndMatchTheWebChoices() {
        XCTAssertEqual(PosterSize.allCases.map(\.label), ["Small", "Medium", "Large", "Extra large"])
        XCTAssertLessThan(PosterSize.small.posterWidth, PosterSize.medium.posterWidth)
        XCTAssertLessThan(PosterSize.medium.posterWidth, PosterSize.large.posterWidth)
        XCTAssertLessThan(PosterSize.large.posterWidth, PosterSize.extraLarge.posterWidth)
    }

    func testCancelledURLRequestRemainsCancellationInsteadOfConnectionFailure() {
        let mapped = PlurxAPI.transportError(from: URLError(.cancelled))

        XCTAssertTrue(mapped is CancellationError)
        XCTAssertNil(AppModel.homeErrorMessage(for: mapped, hasCachedContent: false))
    }

    func testTransientRefreshFailureExposesRetryAlongsideCachedHome() {
        let failure = APIError.transport("The request timed out.")

        XCTAssertEqual(AppModel.homeErrorMessage(for: failure, hasCachedContent: true), "The request timed out.")
        XCTAssertNil(AppModel.homeErrorMessage(for: CancellationError(), hasCachedContent: true))
        XCTAssertEqual(
            AppModel.homeErrorMessage(for: failure, hasCachedContent: false),
            "The request timed out."
        )
    }

    // MARK: - PGS overlay: the shared seek, tick and manifest-response fixture
    //
    // tests/playback/pgs-overlay-cases.json is the same file the Android JVM
    // suite reads (PGSOverlayTest), so the two clients cannot drift apart on
    // when a seek refreshes, which cue is due, or which answers stop a poll.

    private func pgsOverlayCasesData() throws -> Data {
        let fixtureURL = try XCTUnwrap(
            Bundle(for: AppleClientTests.self).url(
                forResource: "pgs-overlay-cases",
                withExtension: "json"
            )
        )
        return try Data(contentsOf: fixtureURL)
    }

    private func pgsOverlayCasesFixture() throws -> PGSOverlayCasesFixture {
        let data = try pgsOverlayCasesData()
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(PGSOverlayCasesFixture.self, from: data)
    }

    private func pgsOverlayRange(_ bounds: [Int]?) -> Range<Int>? {
        guard let bounds else { return nil }
        return bounds[0]..<bounds[1]
    }

    /// The seek rows as Apple's seek applies them: `pgsOverlaySeeked(to:)`
    /// asks `shouldRefresh` with the published and in-flight ranges and no
    /// failure backoff, and keeps a window that already serves the position.
    /// `clear_now` is Android's alone: Apple's cues are timed layers on an
    /// `AVSynchronizedLayer` and cannot outlive their interval. The cue due is
    /// checked twice: in source time against the manifest, and in item time
    /// through `itemInterval`, the interval the renderer schedules, with a
    /// non-zero item base so a source/item mix-up cannot cancel out.
    func testPGSOverlaySeekCasesFromSharedFixture() throws {
        let fixture = try pgsOverlayCasesFixture()
        let cues = fixture.manifest.cues.map {
            pgsOverlayCue(id: $0.id, startMs: $0.startMs, endMs: $0.endMs)
        }
        let itemBaseMs = 5_000
        XCTAssertGreaterThanOrEqual(fixture.seekCases.count, 6)
        for seek in fixture.seekCases {
            let loaded = pgsOverlayRange(seek.loadedWindow)
            let loading = pgsOverlayRange(seek.loadingWindow)
            let refresh = PGSOverlayPolicy.shouldRefresh(
                sourceTimeMs: seek.toMs,
                loadedRange: loaded,
                loadingRange: loading
            )
            XCTAssertEqual(refresh, seek.expect.refresh, seek.name)
            let serving: Range<Int>?
            if refresh {
                serving = PGSOverlayPolicy.windowRange(
                    at: seek.toMs,
                    durationMs: fixture.manifest.durationMs
                )
            } else if let loaded,
                      !PGSOverlayPolicy.shouldRefresh(sourceTimeMs: seek.toMs, loadedRange: loaded) {
                serving = loaded
            } else {
                serving = loading
            }
            XCTAssertEqual(serving, pgsOverlayRange(seek.expect.window), seek.name)

            let dueInSourceTime = cues.first { $0.startMs <= seek.toMs && seek.toMs < $0.endMs }
            XCTAssertEqual(dueInSourceTime?.id, seek.expect.activeCue, "\(seek.name) in source time")
            let itemTimeMs = PGSOverlayPolicy.itemTimeMs(sourceTimeMs: seek.toMs, baseMs: itemBaseMs)
            XCTAssertEqual(itemTimeMs, seek.toMs - itemBaseMs)
            let dueInItemTime = cues.first {
                PGSOverlayPolicy.itemInterval(cue: $0, baseMs: itemBaseMs)?.contains(itemTimeMs) == true
            }
            XCTAssertEqual(dueInItemTime?.id, seek.expect.activeCue, "\(seek.name) in item time")
        }
    }

    /// The tick rows: a load that covers the position is never replaced, and
    /// a failed window is retried after 5 s and 30 s and then left for a seek.
    func testPGSOverlayTickCasesFromSharedFixture() throws {
        let fixture = try pgsOverlayCasesFixture()
        XCTAssertGreaterThanOrEqual(fixture.tickCases.count, 8)
        for tick in fixture.tickCases {
            XCTAssertEqual(
                PGSOverlayPolicy.shouldRefresh(
                    sourceTimeMs: tick.positionMs,
                    loadedRange: pgsOverlayRange(tick.loadedWindow),
                    loadingRange: pgsOverlayRange(tick.loadingWindow),
                    windowFailures: tick.windowFailures,
                    msSinceFailure: tick.msSinceFailure
                ),
                tick.expect.refresh,
                tick.name
            )
        }
    }

    // MARK: - PGS overlay: the controller's own tick, seek and failure paths
    //
    // These drive PlayerController through the calls production makes: the
    // periodic observer's `pgsOverlayPeriodicTick(currentMs:)`, `issueSeek`'s
    // `pgsOverlaySeeked(to:)`, and a reselection. Only the bytes (a fetcher)
    // and the backoff clock are supplied.

    @MainActor
    private final class PGSOverlayFakeFetch {
        struct Pending {
            let path: String
            let continuation: CheckedContinuation<Data, Error>
        }

        let manifest: PGSOverlayManifest
        private(set) var requests: [String] = []
        private var pending: [Pending] = []

        init(manifest: PGSOverlayManifest) { self.manifest = manifest }

        var fetcher: PGSOverlayFetcher {
            PGSOverlayFetcher(
                manifest: { [unowned self] _, _ in .ready(self.manifest) },
                object: { [unowned self] _, _, _, path in
                    try await withCheckedThrowingContinuation { continuation in
                        self.requests.append(path)
                        self.pending.append(Pending(path: path, continuation: continuation))
                    }
                }
            )
        }

        var pendingCount: Int { pending.count }

        func succeedAll() {
            let data = PGSOverlayFakeFetch.png()
            let all = pending
            pending = []
            all.forEach { $0.continuation.resume(returning: data) }
        }

        func failAll() {
            let all = pending
            pending = []
            all.forEach { $0.continuation.resume(throwing: URLError(.networkConnectionLost)) }
        }

        static func png() -> Data {
            let format = UIGraphicsImageRendererFormat()
            format.scale = 1
            return UIGraphicsImageRenderer(
                size: CGSize(width: 1, height: 1),
                format: format
            ).pngData { context in
                UIColor.white.setFill()
                context.fill(CGRect(x: 0, y: 0, width: 1, height: 1))
            }
        }
    }

    private func pgsOverlayControllerManifest() -> PGSOverlayManifest {
        let generation = String(repeating: "a", count: 64)
        func cue(_ id: String, _ start: Int, _ end: Int, _ letter: Character) -> PGSOverlayCue {
            PGSOverlayCue(
                id: id,
                startMs: start,
                endMs: end,
                canvasWidth: 1_920,
                canvasHeight: 1_080,
                objects: [PGSOverlayObject(
                    image: "overlay/\(generation)/objects/\(String(repeating: letter, count: 64)).png",
                    x: 0, y: 0, width: 1, height: 1
                )]
            )
        }
        return PGSOverlayManifest(
            schema: 1,
            generation: generation,
            fileId: 0,
            trackIndex: 3,
            kind: "pgs",
            timebase: "source_ms",
            durationMs: 600_000,
            cues: [cue("c2", 100_000, 104_000, "b"), cue("c6", 300_000, 302_000, "e")]
        )
    }

    private let pgsOverlayTracks = [SubtitleTrack(
        index: 3, codec: "hdmv_pgs_subtitle", language: "eng", title: nil,
        default: false, forced: false, text: false, overlay: "pgs-v1"
    )]

    /// Lets the controller's main-actor tasks run until `condition` holds.
    @MainActor
    private func pgsOverlaySettle(
        _ what: String,
        file: StaticString = #filePath,
        line: UInt = #line,
        until condition: () -> Bool
    ) async {
        for _ in 0..<2_000 {
            if condition() { return }
            await Task.yield()
        }
        XCTFail("never settled: \(what)", file: file, line: line)
    }

    @MainActor
    private func pgsOverlayController(
        _ fake: PGSOverlayFakeFetch,
        clock: @escaping () -> Int = { 0 }
    ) -> PlayerController {
        let controller = PlayerController()
        controller.pgsOverlayFetcherForTesting = fake.fetcher
        controller.pgsOverlayClockMs = clock
        return controller
    }

    /// The periodic tick while the window for an out-of-window seek is still
    /// loading. Before B3 the tick saw a position outside the *published*
    /// window and cancelled and restarted that load every second.
    @MainActor
    func testPGSOverlayTickDoesNotCancelCoveringLoad() async {
        let fake = PGSOverlayFakeFetch(manifest: pgsOverlayControllerManifest())
        let controller = pgsOverlayController(fake)
        controller.selectPGSOverlayForTesting(3, tracks: pgsOverlayTracks, atMs: 101_000)
        await pgsOverlaySettle("first window requested") { fake.pendingCount == 1 }
        fake.succeedAll()
        await pgsOverlaySettle("first window published") { controller.pgsOverlayWindow != nil }
        XCTAssertEqual(controller.pgsOverlayWindow?.sourceRange, 96_000..<191_000)

        // In-window seek: the published window already serves it.
        controller.pgsOverlaySeeked(to: 120_000)
        XCTAssertNil(controller.pgsOverlayLoadingRangeForTesting)
        XCTAssertEqual(fake.requests.count, 1)

        controller.pgsOverlaySeeked(to: 301_000)
        await pgsOverlaySettle("second window requested") { fake.pendingCount == 1 }
        XCTAssertEqual(fake.requests.count, 2)
        for second in 301...305 {
            controller.pgsOverlayPeriodicTick(currentMs: second * 1_000)
            await Task.yield()
        }
        XCTAssertEqual(fake.requests.count, 2, "a tick replaced the load that covers it")
        fake.succeedAll()
        await pgsOverlaySettle("second window published") {
            controller.pgsOverlayWindow?.sourceRange == 296_000..<391_000
        }
        XCTAssertNil(controller.pgsOverlayLoadingRangeForTesting)
    }

    /// Review finding: a load that finished after the viewer had moved to
    /// another track returned early and left its range behind, so reselecting
    /// the first track was a refresh the stale range said was covered, and
    /// nothing loaded.
    @MainActor
    func testPGSOverlayReselectionAfterAnAbandonedLoadLoadsAgain() async {
        let fake = PGSOverlayFakeFetch(manifest: pgsOverlayControllerManifest())
        let controller = pgsOverlayController(fake)
        controller.selectPGSOverlayForTesting(3, tracks: pgsOverlayTracks, atMs: 101_000)
        await pgsOverlaySettle("window requested") { fake.pendingCount == 1 }

        controller.publishSelectedSubtitleForTesting(5)
        fake.succeedAll()
        await pgsOverlaySettle("abandoned load returned its range") {
            controller.pgsOverlayLoadingRangeForTesting == nil
        }
        XCTAssertNil(controller.pgsOverlayWindow)

        controller.selectPGSOverlayForTesting(3, tracks: pgsOverlayTracks, atMs: 101_000)
        await pgsOverlaySettle("reselected window published") {
            controller.pgsOverlayWindow?.sourceRange == 96_000..<191_000
        }
    }

    /// One failed window: one notice, no refetch on the next ticks, silent
    /// retries after 5 s and 30 s, nothing after that until a seek, and the
    /// seek recovers.
    @MainActor
    func testPGSOverlayFailedWindowIsSaidOnceAndRetriedOnABoundedBackoff() async {
        var now = 0
        let fake = PGSOverlayFakeFetch(manifest: pgsOverlayControllerManifest())
        let controller = pgsOverlayController(fake, clock: { now })
        controller.selectPGSOverlayForTesting(3, tracks: pgsOverlayTracks, atMs: 101_000)
        await pgsOverlaySettle("window requested") { fake.pendingCount == 1 }
        fake.failAll()
        await pgsOverlaySettle("failure noticed") { controller.pgsOverlayNoticeCount == 1 }

        // Every tick is at a position whose window still holds c2, so a
        // refresh here always needs c2's image; only the clock moves.
        func tick(atClockMs clockMs: Int) async {
            now = clockMs
            controller.pgsOverlayPeriodicTick(currentMs: 101_500)
            for _ in 0..<20 { await Task.yield() }
        }

        await tick(atClockMs: 1_000)
        await tick(atClockMs: 2_000)
        XCTAssertEqual(fake.requests.count, 1, "a tick inside the backoff refetched")

        await tick(atClockMs: 5_000)
        await pgsOverlaySettle("first retry") { fake.pendingCount == 1 }
        XCTAssertEqual(fake.requests.count, 2)
        fake.failAll()
        await pgsOverlaySettle("first retry failed") {
            controller.pgsOverlayLoadingRangeForTesting == nil
        }
        await tick(atClockMs: 19_000)
        XCTAssertEqual(fake.requests.count, 2)
        await tick(atClockMs: 36_000)
        await pgsOverlaySettle("second retry") { fake.pendingCount == 1 }
        fake.failAll()
        await pgsOverlaySettle("second retry failed") {
            controller.pgsOverlayLoadingRangeForTesting == nil
        }
        await tick(atClockMs: 700_000)
        XCTAssertEqual(fake.requests.count, 3, "retried past the bounded backoff")
        XCTAssertEqual(controller.pgsOverlayNoticeCount, 1, "a retry said it again")

        controller.pgsOverlaySeeked(to: 101_500)
        await pgsOverlaySettle("seek reloads") { fake.pendingCount == 1 }
        fake.succeedAll()
        await pgsOverlaySettle("seek recovered") { controller.pgsOverlayWindow != nil }
        XCTAssertEqual(controller.pgsOverlayNoticeCount, 1)
    }

    func testPGSOverlayManifestResponsesFromSharedFixture() throws {
        let fixture = try pgsOverlayCasesFixture()
        // The bodies go to the reader byte for byte as the server would send
        // them, so they are taken from the raw file, not from a decoded copy.
        let raw = try XCTUnwrap(
            JSONSerialization.jsonObject(with: pgsOverlayCasesData()) as? [String: Any]
        )
        let bodies = try XCTUnwrap(raw["manifest_responses"] as? [[String: Any]])
            .map { $0["body"] as Any }
        XCTAssertEqual(bodies.count, fixture.manifestResponses.count)
        XCTAssertGreaterThanOrEqual(fixture.manifestResponses.count, 6)
        for (answer, rawBody) in zip(fixture.manifestResponses, bodies) {
            var headers = ["Content-Type": "application/json"]
            if let retryAfter = answer.retryAfter { headers["Retry-After"] = retryAfter }
            let http = try XCTUnwrap(HTTPURLResponse(
                url: try XCTUnwrap(URL(string: "http://plurx.test/api/v1/files/42/subs/3/overlay.json")),
                statusCode: answer.status,
                httpVersion: "HTTP/1.1",
                headerFields: headers
            ))
            let body = try JSONSerialization.data(withJSONObject: rawBody)
            do {
                switch try PlurxAPI.pgsOverlayManifestFetch(http, data: body) {
                case .ready(let manifest):
                    XCTAssertEqual(answer.expect.disposition, "ready", answer.name)
                    XCTAssertNoThrow(try manifest.validated(fileId: 42, trackIndex: 3), answer.name)
                case .preparing(let retryAfterMs):
                    XCTAssertEqual(answer.expect.disposition, "preparing", answer.name)
                    XCTAssertEqual(retryAfterMs, answer.expect.retryAfterMs, answer.name)
                }
            } catch {
                XCTAssertEqual(answer.expect.disposition, "terminal", answer.name)
                let notice = PGSOverlayPolicy.failureNotice(error)
                if let expected = answer.expect.notice {
                    XCTAssertEqual(notice, expected, answer.name)
                }
                XCTAssertTrue(notice.hasSuffix("Video playback was kept unchanged."), answer.name)
            }
        }
    }

    private func pgsOverlayManifest(cues: [PGSOverlayCue]) -> PGSOverlayManifest {
        PGSOverlayManifest(
            schema: 1,
            generation: String(repeating: "a", count: 64),
            fileId: 42,
            trackIndex: 3,
            kind: "pgs",
            timebase: "source_ms",
            durationMs: 10_000,
            cues: cues
        )
    }

    private func pgsOverlayCue(id: String, startMs: Int, endMs: Int) -> PGSOverlayCue {
        PGSOverlayCue(
            id: id,
            startMs: startMs,
            endMs: endMs,
            canvasWidth: 1_920,
            canvasHeight: 1_080,
            objects: []
        )
    }

    private func assertPGSOverlayManifestIsInvalid(
        _ manifest: PGSOverlayManifest,
        file: StaticString = #filePath,
        line: UInt = #line
    ) {
        XCTAssertThrowsError(
            try manifest.validated(fileId: 42, trackIndex: 3),
            file: file,
            line: line
        ) { error in
            XCTAssertEqual(error as? PGSOverlayError, .invalidManifest, file: file, line: line)
        }
    }

    func testPGSOverlayManifestRejectsOverlappingAndDuplicateCueStarts() {
        let first = pgsOverlayCue(id: "c1", startMs: 1_000, endMs: 3_000)

        for secondStartMs in [2_000, 1_000] {
            assertPGSOverlayManifestIsInvalid(pgsOverlayManifest(cues: [
                first,
                pgsOverlayCue(id: "c2", startMs: secondStartMs, endMs: 4_000),
            ]))
        }
    }

    func testPGSOverlayManifestRejectsZeroLengthCue() {
        assertPGSOverlayManifestIsInvalid(pgsOverlayManifest(cues: [
            pgsOverlayCue(id: "c1", startMs: 1_000, endMs: 1_000),
        ]))
    }

    func testPGSOverlayManifestAcceptsExactlyAdjacentCues() {
        let manifest = pgsOverlayManifest(cues: [
            pgsOverlayCue(id: "c1", startMs: 1_000, endMs: 2_000),
            pgsOverlayCue(id: "c2", startMs: 2_000, endMs: 3_000),
        ])

        XCTAssertNoThrow(try manifest.validated(fileId: 42, trackIndex: 3))
    }

    func testPGSOverlayManifestDecodesAndRejectsIdentityOrTraversalDrift() throws {
        let generation = String(repeating: "a", count: 64)
        let json = Data(#"""
        {
          "schema": 1,
          "generation": "\#(generation)",
          "file_id": 42,
          "track_index": 3,
          "kind": "pgs",
          "timebase": "source_ms",
          "duration_ms": 120000,
          "cues": [{
            "id": "c00000001",
            "start_ms": 1000,
            "end_ms": 2500,
            "canvas_width": 1920,
            "canvas_height": 1080,
            "objects": [{
              "image": "overlay/\#(generation)/objects/\#(generation).png",
              "x": 240,
              "y": 850,
              "width": 1440,
              "height": 180
            }]
          }]
        }
        """#.utf8)
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let manifest = try decoder.decode(PGSOverlayManifest.self, from: json)

        XCTAssertNoThrow(try manifest.validated(fileId: 42, trackIndex: 3))
        XCTAssertThrowsError(try manifest.validated(fileId: 41, trackIndex: 3))

        let escaped = PGSOverlayObject(
            image: "overlay/\(generation)/objects/../secret.png",
            x: 0, y: 0, width: 1, height: 1
        )
        XCTAssertNil(PGSOverlayManifest.objectHash(
            from: escaped.image,
            generation: generation
        ))

        let overflowGeometry = PGSOverlayObject(
            image: "overlay/\(generation)/objects/\(generation).png",
            x: Int.max,
            y: 0,
            width: Int.max,
            height: 1
        )
        let invalidGeometry = PGSOverlayManifest(
            schema: 1,
            generation: generation,
            fileId: 42,
            trackIndex: 3,
            kind: "pgs",
            timebase: "source_ms",
            durationMs: 120_000,
            cues: [PGSOverlayCue(
                id: "c1",
                startMs: 1_000,
                endMs: 2_000,
                canvasWidth: 1_920,
                canvasHeight: 1_080,
                objects: [overflowGeometry]
            )]
        )
        XCTAssertThrowsError(try invalidGeometry.validated(fileId: 42, trackIndex: 3))

        let dimensionDrift = PGSOverlayManifest(
            schema: 1,
            generation: generation,
            fileId: 42,
            trackIndex: 3,
            kind: "pgs",
            timebase: "source_ms",
            durationMs: 120_000,
            cues: [
                PGSOverlayCue(
                    id: "c1",
                    startMs: 1_000,
                    endMs: 2_000,
                    canvasWidth: 1_920,
                    canvasHeight: 1_080,
                    objects: [PGSOverlayObject(
                        image: "overlay/\(generation)/objects/\(generation).png",
                        x: 0, y: 0, width: 100, height: 50
                    )]
                ),
                PGSOverlayCue(
                    id: "c2",
                    startMs: 3_000,
                    endMs: 4_000,
                    canvasWidth: 1_920,
                    canvasHeight: 1_080,
                    objects: [PGSOverlayObject(
                        image: "overlay/\(generation)/objects/\(generation).png",
                        x: 0, y: 0, width: 101, height: 50
                    )]
                ),
            ]
        )
        XCTAssertThrowsError(try dimensionDrift.validated(fileId: 42, trackIndex: 3))
    }

    func testPGSOverlayUsesSourceTimeWithANonZeroItemBase() {
        XCTAssertEqual(
            [503, 202, 200].map { PGSOverlayPolicy.manifestDisposition($0) },
            [.preparing, .preparing, .ready]
        )
        XCTAssertEqual(PGSOverlayPolicy.retryAfterMs("2"), 2_000)
        XCTAssertEqual(PGSOverlayPolicy.retryAfterMs(nil), 1_000)
        XCTAssertEqual(
            PGSOverlayPolicy.periodicRefreshPosition(currentMs: 101_000, overlayIsActive: true),
            101_000
        )
        XCTAssertNil(PGSOverlayPolicy.periodicRefreshPosition(
            currentMs: 101_000,
            overlayIsActive: false
        ))
        XCTAssertEqual(PGSOverlayPolicy.itemTimeMs(sourceTimeMs: 93_500, baseMs: 90_000), 3_500)
        XCTAssertEqual(PGSOverlayPolicy.itemTimeMs(sourceTimeMs: 89_000, baseMs: 90_000), -1_000)
        XCTAssertEqual(
            PGSOverlayPolicy.windowRange(at: 95_000, durationMs: 120_000),
            90_000..<120_000
        )
        XCTAssertFalse(PGSOverlayPolicy.shouldRefresh(
            sourceTimeMs: 95_000,
            loadedRange: 90_000..<120_000
        ))
        XCTAssertTrue(PGSOverlayPolicy.shouldRefresh(
            sourceTimeMs: 101_000,
            loadedRange: 90_000..<120_000
        ))

        let duplicate = PGSOverlayObject(
            image: "same", x: 0, y: 0, width: 4_096, height: 2_160
        )
        let cue = PGSOverlayCue(
            id: "c1",
            startMs: 0,
            endMs: 1,
            canvasWidth: 4_096,
            canvasHeight: 2_160,
            objects: [duplicate, duplicate]
        )
        XCTAssertTrue(PGSOverlayPolicy.windowFitsDecodedBudget([cue]))
        XCTAssertFalse(PGSOverlayPolicy.windowFitsDecodedBudget([cue, PGSOverlayCue(
            id: "c2",
            startMs: 2,
            endMs: 3,
            canvasWidth: 4_096,
            canvasHeight: 2_160,
            objects: [PGSOverlayObject(
                image: "different", x: 0, y: 0, width: 4_096, height: 2_160
            ), PGSOverlayObject(
                image: "third", x: 0, y: 0, width: 4_096, height: 2_160
            )]
        )]))
    }

    func testPGSOverlayLayoutMaps1080pOnto4KAndLetterboxedDestinations() {
        let object = PGSOverlayObject(
            image: "ignored", x: 100, y: 800, width: 500, height: 200
        )
        XCTAssertEqual(
            PGSOverlayPolicy.objectFrame(
                object,
                canvasWidth: 1920,
                canvasHeight: 1080,
                destination: CGRect(x: 0, y: 0, width: 3840, height: 2160)
            ),
            CGRect(x: 200, y: 1600, width: 1000, height: 400)
        )

        let fourThree = PGSOverlayPolicy.objectFrame(
            object,
            canvasWidth: 1920,
            canvasHeight: 1080,
            destination: CGRect(x: 0, y: 0, width: 1024, height: 768)
        )
        XCTAssertEqual(fourThree.minX, 53.333, accuracy: 0.01)
        XCTAssertEqual(fourThree.minY, 522.667, accuracy: 0.01)
        XCTAssertEqual(fourThree.width, 266.667, accuracy: 0.01)
        XCTAssertEqual(fourThree.height, 106.667, accuracy: 0.01)

        let dvdObject = PGSOverlayObject(
            image: "ignored", x: 0, y: 400, width: 720, height: 80
        )
        let anamorphic = PGSOverlayPolicy.objectFrame(
            dvdObject,
            canvasWidth: 720,
            canvasHeight: 480,
            destination: CGRect(x: 0, y: 0, width: 1920, height: 1080)
        )
        XCTAssertEqual(anamorphic, CGRect(x: 150, y: 900, width: 1620, height: 180))
    }

    @MainActor
    func testPGSOverlaySelectionNeverBurnsOrReopensDirectVideo() {
        let overlay = SubtitleTrack(
            index: 0,
            codec: "hdmv_pgs_subtitle",
            language: "eng",
            title: "PGS",
            default: false,
            forced: false,
            text: false,
            native: false,
            overlay: "pgs-v1"
        )
        let native = SubtitleTrack(
            index: 1,
            codec: "subrip",
            language: "eng",
            title: "Text",
            default: false,
            forced: false,
            text: true,
            native: true,
            overlay: nil
        )
        let unknown = SubtitleTrack(
            index: 2,
            codec: "hdmv_pgs_subtitle",
            language: "eng",
            title: "Future",
            default: false,
            forced: false,
            text: false,
            native: false,
            overlay: "pgs-v2"
        )
        let tracks = [overlay, native, unknown]

        XCTAssertTrue(PlayerController.subtitleUsesOverlay(0, in: tracks))
        XCTAssertFalse(PlayerController.subtitleRequiresBurn(0, in: tracks))
        XCTAssertTrue(PlayerController.subtitleRequiresBurn(2, in: tracks))
        XCTAssertFalse(PlayerController.subtitleBurnWouldDiscardHDR(
            0,
            tracks: tracks,
            deliveredRange: "dolby_vision"
        ))
        let fields = PlayerController.sessionSubtitleFields(
            selected: 0,
            tracks: tracks)
        XCTAssertNil(fields.burn)
        XCTAssertNil(fields.native)
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 0,
                tracks: tracks,
                activeBurn: nil,
                isDirectPlayback: true
            ),
            .bitmapOverlay
        )
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: nil,
                tracks: tracks,
                activeBurn: nil,
                isDirectPlayback: true,
                activeOverlay: 0
            ),
            .bitmapOverlay
        )
        XCTAssertEqual(
            PlayerController.subtitleSelectionRoute(
                for: 1,
                tracks: tracks,
                activeBurn: nil,
                isDirectPlayback: true,
                activeOverlay: 0
            ),
            .reopen
        )
    }

    @MainActor
    func testPGSOverlayReattachesToAReplacementPlayerItem() throws {
        let format = UIGraphicsImageRendererFormat.preferred()
        format.scale = 1
        let image = UIGraphicsImageRenderer(
            size: CGSize(width: 2, height: 2),
            format: format
        ).image { context in
            UIColor.white.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 2, height: 2))
        }
        let object = PGSOverlayObject(
            image: "overlay", x: 0, y: 0, width: 2, height: 2
        )
        let cue = PGSOverlayCue(
            id: "c1",
            startMs: 10_000,
            endMs: 12_000,
            canvasWidth: 1920,
            canvasHeight: 1080,
            objects: [object]
        )
        let window = PGSOverlayWindow(
            revision: 7,
            generation: String(repeating: "a", count: 64),
            baseMs: 9_000,
            sourceRange: 9_000..<20_000,
            cues: [PGSOverlayRenderableCue(
                cue: cue,
                objects: [PGSOverlayRenderableObject(
                    object: object,
                    image: try XCTUnwrap(image.cgImage)
                )]
            )]
        )
        let first = AVPlayerItem(url: URL(string: "https://example.invalid/first.mp4")!)
        let second = AVPlayerItem(url: URL(string: "https://example.invalid/second.mp4")!)
        let surface = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 1920, height: 1080))

        surface.applyPGSOverlay(window, to: first)
        XCTAssertTrue(surface.hasPGSOverlay(revision: 7, item: first))
        XCTAssertEqual(surface.pgsOverlayNodeCount, 1)

        surface.applyPGSOverlay(window, to: second)
        XCTAssertFalse(surface.hasPGSOverlay(revision: 7, item: first))
        XCTAssertTrue(surface.hasPGSOverlay(revision: 7, item: second))
        XCTAssertEqual(surface.pgsOverlayNodeCount, 1)

        surface.applyPGSOverlay(nil, to: nil)
        XCTAssertEqual(surface.pgsOverlayNodeCount, 0)
    }

    /// A cue that finished playing must show again when the viewer seeks back
    /// into it, so its visibility animation outlives its own interval.
    @MainActor
    func testPGSOverlayCueStaysScheduledAfterItsIntervalForASeekBack() throws {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let image = UIGraphicsImageRenderer(size: CGSize(width: 2, height: 2), format: format).image { context in
            UIColor.white.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 2, height: 2))
        }
        let object = PGSOverlayObject(image: "overlay", x: 0, y: 0, width: 2, height: 2)
        let cue = PGSOverlayCue(id: "c1", startMs: 10_000, endMs: 12_000,
                                canvasWidth: 1920, canvasHeight: 1080, objects: [object])
        let window = PGSOverlayWindow(
            revision: 1, generation: String(repeating: "a", count: 64), baseMs: 9_000,
            sourceRange: 9_000..<20_000,
            cues: [PGSOverlayRenderableCue(cue: cue, objects: [
                PGSOverlayRenderableObject(object: object, image: try XCTUnwrap(image.cgImage))
            ])]
        )
        let item = AVPlayerItem(url: URL(string: "https://example.invalid/seek.mp4")!)
        let surface = PlayerSurfaceView(frame: CGRect(x: 0, y: 0, width: 1920, height: 1080))
        surface.applyPGSOverlay(window, to: item)
        let synchronized = try XCTUnwrap(surface.layer.sublayers?.compactMap { $0 as? AVSynchronizedLayer }.first)
        let node = try XCTUnwrap(synchronized.sublayers?.first)
        let visibility = try XCTUnwrap(node.animation(forKey: "pgs-visibility"))
        XCTAssertFalse(visibility.isRemovedOnCompletion)
        XCTAssertEqual(visibility.fillMode, .removed)
        XCTAssertEqual(visibility.beginTime - AVCoreAnimationBeginTimeAtZero, 1, accuracy: 0.0001)
        XCTAssertEqual(visibility.duration, 2, accuracy: 0.0001)
        XCTAssertEqual(node.opacity, 0)
    }

    // MARK: - Detail-screen track facts and pre-play selection (#288)

    /// Criterion 1: every subtitle track is listed with language, format, and
    /// its forced / SDH markers. A file with none says so rather than showing
    /// an empty box.
    func testSubtitleFactsListLanguageFormatAndMarkers() {
        let file = Self.trackFactsFile(
            subtitles: [
                SubtitleStream(
                    index: 0, codec: "subrip", language: "eng", title: "English",
                    default: true, forced: false, hearingImpaired: false
                ),
                SubtitleStream(
                    index: 1, codec: "hdmv_pgs_subtitle", language: "jpn", title: "Signs [Forced]",
                    default: false, forced: false, hearingImpaired: nil
                ),
                SubtitleStream(
                    index: 2, codec: "ass", language: nil, title: nil,
                    default: false, forced: false, hearingImpaired: true
                ),
            ]
        )

        let rows = TrackFacts.subtitleRows(file)
        XCTAssertEqual(rows.map(\.label), [
            "English · SubRip · English",
            "Japanese · PGS · Signs [Forced]",
            "Untagged · ASS",
        ])
        // The forced marker survives on the title alone — the container flag is
        // false on 1 — and SDH comes off the disposition on 2.
        XCTAssertEqual(rows.map(\.markers), [[], ["Forced"], ["SDH"]])
        XCTAssertEqual(rows.map(\.isServerDefault), [true, false, false])

        let none = Self.trackFactsFile(subtitles: [])
        XCTAssertTrue(TrackFacts.subtitleRows(none).isEmpty)
        XCTAssertEqual(
            TrackFacts.statusLine(none.playbackDefaults?.subtitle, isSubtitle: true),
            TrackFacts.noSubtitleTracksLine
        )
    }

    /// Criterion 2: all five `preferred_language_status` states are rendered,
    /// and `unknown` is "can't tell" — never folded into `missing`, which is a
    /// claim the server explicitly declined to make.
    func testEveryPreferredLanguageStatusIsWordedDistinctly() {
        func line(_ status: PreferredLanguageStatus, isSubtitle: Bool) -> String {
            TrackFacts.statusLine(
                PlaybackTrackDefault(
                    selectedIndex: 0,
                    preferredLanguage: "eng",
                    preferredLanguageStatus: status
                ),
                isSubtitle: isSubtitle
            ) ?? ""
        }

        let audio = PreferredLanguageStatus.allFive.map { line($0, isSubtitle: false) }
        let subtitle = PreferredLanguageStatus.allFive.map { line($0, isSubtitle: true) }
        XCTAssertEqual(Set(audio).count, 5, "each audio status needs its own sentence")
        XCTAssertEqual(Set(subtitle).count, 5, "each subtitle status needs its own sentence")

        XCTAssertEqual(line(.selected, isSubtitle: false), "English audio is selected.")
        XCTAssertEqual(line(.missing, isSubtitle: true), "No English subtitles.")
        // The example from the issue: the viewer learns both halves at once.
        XCTAssertEqual(line(.selected, isSubtitle: false), "English audio is selected.")

        let unknown = line(.unknown, isSubtitle: true)
        XCTAssertTrue(unknown.contains("Can't tell"), unknown)
        XCTAssertFalse(unknown.hasPrefix("No English"), unknown)
        XCTAssertNotEqual(unknown, line(.missing, isSubtitle: true))

        // An unrecognized future state decodes as "can't tell" for the same
        // reason: absence must not be claimed on a status this build cannot read.
        XCTAssertEqual(
            try JSONDecoder().decode(PreferredLanguageStatus.self, from: Data("\"invented\"".utf8)),
            .unknown
        )
        XCTAssertEqual(
            try JSONDecoder().decode(PreferredLanguageStatus.self, from: Data("\"no_tracks\"".utf8)),
            .noTracks
        )
    }

    /// Criterion 3: the choice reaches `/decision` as `audio=` and `subtitle=`,
    /// with `-1` for Off — and an unmade choice adds nothing at all, so an
    /// ordinary play still sends the request it always sent.
    func testDeletingAnEarlierAISubtitleRebindsDetailPlayToTheSavedProviderIdentity() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        func row(_ index: Int, _ language: String, id: String?, ai: Bool = false) throws -> SubtitleStream {
            var wire: [String: Any] = ["index": index, "codec": "webvtt", "language": language,
                                       "default": false, "forced": false]
            if let id { wire["track_id"] = id }
            if ai { wire["ai"] = true }
            return try decoder.decode(SubtitleStream.self, from: JSONSerialization.data(withJSONObject: wire))
        }
        let ai = String(repeating: "a", count: 64)
        let source = try row(1, "en", id: nil)
        let before = try [source, row(3, "en", id: ai, ai: true), row(4, "es", id: "provider:73")]
        let after = try [source, row(3, "es", id: "provider:73"), row(4, "es", id: "provider:99")]
        let deletion = ItemSubtitleChange.removed(trackId: ai, index: 3)
        XCTAssertEqual(deletion.selectedIndex(4, before: before, after: nil), PrePlaySelection.subtitleOff)
        let selected = PrePlaySelection(audioIndex: 2, subtitleIndex: deletion.selectedIndex(4, before: before, after: after))
        XCTAssertEqual(selected.subtitleIndex, 3)
        XCTAssertTrue(selected.queryItems.contains(URLQueryItem(name: "subtitle", value: "3")))
        XCTAssertEqual(deletion.selectedIndex(3, before: before, after: after), PrePlaySelection.subtitleOff)
        XCTAssertEqual(deletion.selectedIndex(1, before: before, after: after), 1)
        XCTAssertNil(deletion.selectedIndex(nil, before: before, after: after))
        XCTAssertEqual(deletion.selectedIndex(PrePlaySelection.subtitleOff, before: before, after: after), PrePlaySelection.subtitleOff)
        let legacy = try [source, row(3, "en", id: ai, ai: true), row(4, "es", id: nil)]
        XCTAssertEqual(deletion.selectedIndex(4, before: legacy, after: after), PrePlaySelection.subtitleOff)
    }

    func testPrePlaySelectionTravelsAsDecisionQueryParameters() {
        XCTAssertTrue(PrePlaySelection.none.queryItems.isEmpty)
        XCTAssertTrue(PrePlaySelection.none.isEmpty)

        let picked = PrePlaySelection(audioIndex: 2, subtitleIndex: 5)
        XCTAssertEqual(
            picked.queryItems.map { "\($0.name)=\($0.value ?? "")" },
            ["audio=2", "subtitle=5"]
        )

        let off = PrePlaySelection(audioIndex: nil, subtitleIndex: PrePlaySelection.subtitleOff)
        XCTAssertEqual(off.queryItems.map { "\($0.name)=\($0.value ?? "")" }, ["subtitle=-1"])
        XCTAssertFalse(off.isEmpty, "Off is a choice, not the absence of one")
    }

    /// Criterion 5: the plan carries the audio, so the session-create body uses
    /// `delivery.audio` rather than a client-side re-derivation — and a later
    /// in-player change still outranks the plan it was decided before.
    func testSessionAudioComesFromTheDeliveryPlanBeforeThePolicyDefault() {
        XCTAssertEqual(
            PlayerController.sessionAudioIndex(explicit: nil, plan: 3, selected: 0),
            3
        )
        XCTAssertEqual(
            PlayerController.sessionAudioIndex(explicit: 7, plan: 3, selected: 0),
            7
        )
        // No selection was requested, so no plan audio exists: unchanged.
        XCTAssertEqual(
            PlayerController.sessionAudioIndex(explicit: nil, plan: nil, selected: 0),
            0
        )
        XCTAssertNil(PlayerController.sessionAudioIndex(explicit: nil, plan: nil, selected: nil))
    }

    /// Criteria 3 and 4: a pre-play subtitle is what the first open applies. It
    /// outranks the device's Off setting and the never-auto-burn veto, because
    /// both of those govern *automatic* selection and this is the viewer.
    @MainActor
    func testPrePlaySubtitleChoiceOutranksAutomaticSelectionVetoes() {
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "subrip", language: "eng", title: nil,
                default: true, forced: false, text: true, native: true
            ),
            SubtitleTrack(
                index: 1, codec: "hdmv_pgs_subtitle", language: "jpn", title: nil,
                default: false, forced: false, text: false, native: false
            ),
        ]

        // Off in Settings does not overrule a choice made two screens later.
        XCTAssertEqual(
            PlayerController.initialSubtitleIndex(
                prePlay: 0,
                serverSelection: DecisionSelection(audioIndex: nil, subtitleIndex: 0),
                tracks: tracks,
                deviceSubtitlesOff: true
            ),
            0
        )
        // A bitmap track automatic selection would refuse is honored when the
        // viewer picks it by hand.
        XCTAssertEqual(
            PlayerController.initialSubtitleIndex(
                prePlay: 1,
                serverSelection: DecisionSelection(audioIndex: nil, subtitleIndex: 1),
                tracks: tracks,
                deviceSubtitlesOff: false
            ),
            1
        )
        // Off is honored as a choice, not read as "no choice made".
        XCTAssertNil(
            PlayerController.initialSubtitleIndex(
                prePlay: PrePlaySelection.subtitleOff,
                serverSelection: DecisionSelection(audioIndex: nil, subtitleIndex: nil),
                tracks: tracks,
                deviceSubtitlesOff: false
            )
        )
        // A server predating the selection contract sends no echo; the choice
        // still applies rather than silently reverting to the server's pick.
        XCTAssertEqual(
            PlayerController.initialSubtitleIndex(
                prePlay: 1,
                serverSelection: nil,
                tracks: tracks,
                deviceSubtitlesOff: false
            ),
            1
        )
        // With no pre-play choice, nothing about the existing path moves.
        XCTAssertEqual(
            PlayerController.initialSubtitleIndex(
                prePlay: nil,
                serverSelection: nil,
                tracks: tracks,
                deviceSubtitlesOff: false
            ),
            PlayerController.automaticSubtitleIndex(tracks)
        )
        XCTAssertNil(
            PlayerController.initialSubtitleIndex(
                prePlay: nil,
                serverSelection: nil,
                tracks: tracks,
                deviceSubtitlesOff: true
            )
        )
    }

    /// Criterion 6: a bitmap pre-play choice discloses the burn before playback
    /// starts. Text tracks that ride along as renditions cost nothing and say
    /// nothing.
    func testBitmapPrePlayChoiceDisclosesItsBurnInCost() {
        let file = Self.trackFactsFile(
            subtitles: [
                SubtitleStream(
                    index: 0, codec: "subrip", language: "eng", title: nil,
                    default: true, forced: false, hearingImpaired: nil
                ),
                SubtitleStream(
                    index: 1, codec: "hdmv_pgs_subtitle", language: "eng", title: nil,
                    default: false, forced: false, hearingImpaired: nil
                ),
                SubtitleStream(
                    index: 2, codec: "ass", language: "eng", title: nil,
                    default: false, forced: false, hearingImpaired: nil
                ),
            ]
        )

        XCTAssertNil(TrackFacts.burnInWarning(file, chosen: nil))
        XCTAssertNil(TrackFacts.burnInWarning(file, chosen: PrePlaySelection.subtitleOff))
        XCTAssertNil(TrackFacts.burnInWarning(file, chosen: 0))
        // Styled ASS contains text and still cannot be a WebVTT rendition, and
        // nothing can rescue it, so the burn is stated flatly.
        let styled = TrackFacts.burnInWarning(file, chosen: 2) ?? ""
        XCTAssertTrue(styled.contains("re-encode"), styled)
        XCTAssertFalse(styled.contains("Unless"), styled)
        // PGS has one escape the detail screen cannot see — the server's
        // `pgs-v1` overlay — so the cost is disclosed without claiming a burn
        // the server may avoid.
        let pgs = TrackFacts.burnInWarning(file, chosen: 1) ?? ""
        XCTAssertTrue(pgs.contains("re-encode"), pgs)
        XCTAssertTrue(pgs.hasPrefix("Unless"), pgs)
    }

    /// Criterion 7: the choice belongs to one playback. A selection recorded
    /// against one file is never spent on another's stream indices.
    func testPrePlaySelectionDoesNotLeakToAnotherFile() {
        let chosen = PrePlaySelection(audioIndex: 4, subtitleIndex: 2)

        XCTAssertEqual(TrackFacts.selection(chosen, carriedFrom: 11, to: 11), chosen)
        XCTAssertEqual(TrackFacts.selection(chosen, carriedFrom: 11, to: 12), .none)
        XCTAssertEqual(TrackFacts.selection(chosen, carriedFrom: nil, to: 12), .none)
        // Autoplay's next episode builds its own context and inherits nothing.
        XCTAssertEqual(
            PlayContext(itemId: 1, fileId: 2, startMs: 0, durationMs: 0, title: "Next").selection,
            .none
        )
    }

    /// Criterion 3, and review finding 2: "Start over" must carry the pre-play
    /// choice in *every* layout. The compact iPhone button built its own
    /// `PlayContext` by hand and omitted `selection:`, so a viewer who picked
    /// tracks and tapped Start over on an iPhone silently got the server
    /// defaults while the same tap honored the choice on iPad and tvOS. Both
    /// buttons now share `startOverContext`, which is what this pins.
    func testStartOverCarriesThePrePlaySelectionInEveryLayout() {
        let item = Item(id: 7, kind: "movie", title: "Feature")
        var file = MediaFile(id: 42)
        file.durationMs = 90_000
        let chosen = PrePlaySelection(audioIndex: 1, subtitleIndex: 3)

        let context = DetailView.startOverContext(
            item: item,
            file: file,
            durationMs: 90_000,
            files: [file],
            subtitle: nil,
            pendingSelection: chosen,
            pendingSelectionFileId: file.id
        )
        XCTAssertEqual(context.selection, chosen)
        XCTAssertEqual(context.fileId, 42)
        XCTAssertEqual(context.startMs, 0, "Start over still starts over")

        // The file-id guard governs this path like every other: a choice made
        // against another file is discarded rather than spent here.
        XCTAssertEqual(
            DetailView.startOverContext(
                item: item,
                file: file,
                durationMs: 90_000,
                files: [file],
                subtitle: nil,
                pendingSelection: chosen,
                pendingSelectionFileId: 41
            ).selection,
            .none
        )
    }

    /// Review finding 3: `/decision` emits its `selection` block whenever
    /// *either* parameter was sent, and the `subtitle_burn_in_blocked_by_hdr`
    /// it carries is computed from the **policy** subtitle against the
    /// **source** range. On an audio-only request that describes a burn the
    /// server never applied — `apply_selected_subtitle` is gated on
    /// `subtitle=` — so reading the flag there turned off a forced track the
    /// no-choice path starts happily.
    @MainActor
    func testAudioOnlyPrePlayChoiceDoesNotInheritThePolicySubtitleHDRRefusal() {
        // Forced PGS signs: the server's automatic pick, burn-only.
        let tracks = [
            SubtitleTrack(
                index: 0, codec: "hdmv_pgs_subtitle", language: "eng", title: nil,
                default: true, forced: true, text: false, native: false
            ),
        ]
        // HDR source, tone-mapped to SDR for an SDR-only device — so the burn
        // the client cares about costs nothing, and the signs must stay on.
        let refusedForThePolicyPick = DecisionSelection(
            audioIndex: 2,
            subtitleIndex: 0,
            subtitleRequiresBurnIn: true,
            subtitleBurnInBlockedByHdr: true
        )
        XCTAssertFalse(
            PlayerController.startingSubtitleBlockedByHDR(
                prePlaySubtitle: nil,
                wanted: 0,
                serverSelection: refusedForThePolicyPick,
                tracks: tracks,
                deliveredRange: "sdr"
            ),
            "an audio-only choice must not turn off the automatic subtitle"
        )
        // With a subtitle choice the server genuinely ruled on the burn, and
        // its refusal is the authority.
        XCTAssertTrue(
            PlayerController.startingSubtitleBlockedByHDR(
                prePlaySubtitle: 0,
                wanted: 0,
                serverSelection: refusedForThePolicyPick,
                tracks: tracks,
                deliveredRange: "sdr"
            )
        )
        // The client's own predicate is unchanged and still vetoes an
        // automatic burn that would actually replace HDR delivery.
        XCTAssertTrue(
            PlayerController.startingSubtitleBlockedByHDR(
                prePlaySubtitle: nil,
                wanted: 0,
                serverSelection: nil,
                tracks: tracks,
                deliveredRange: "hdr10"
            )
        )
    }

    /// Review finding 4: the SDH title sniff must be the server's, because the
    /// same track reading as SDH on the detail screen but not on the HLS
    /// rendition is two answers to one question. A bare `cc` substring also
    /// matched ordinary words.
    func testSDHTitleSniffMirrorsTheServerMarkerListWithoutOverMatching() {
        func markers(_ title: String?, hearingImpaired: Bool? = nil) -> [String] {
            TrackFacts.subtitleMarkers(
                SubtitleStream(
                    index: 0, codec: "subrip", language: "eng", title: title,
                    default: false, forced: false, hearingImpaired: hearingImpaired
                )
            )
        }

        // Every marker crates/plurxd/src/http/hls.rs `subtitle_characteristics`
        // recognizes, and nothing it does not.
        for title in ["SDH", "English (Closed Caption)", "closed-caption",
                      "Hard of Hearing", "Non Udenti"] {
            XCTAssertEqual(markers(title), ["SDH"], "\(title) is an SDH marker on the server")
        }
        // The words a bare `cc` used to swallow.
        for title in ["Tracce", "Piccadilly", "Soccer Commentary"] {
            XCTAssertEqual(markers(title), [], "\(title) is not an SDH claim")
        }
        // The container disposition still outranks any title.
        XCTAssertEqual(markers("English", hearingImpaired: true), ["SDH"])
    }

    /// The control summaries read from `playback_defaults` until the viewer
    /// overrides them, so the detail screen shows the server's answer first.
    func testTrackControlSummariesPreferTheViewerChoiceOverTheServerDefault() {
        let file = Self.trackFactsFile(
            audio: [
                AudioTrack(index: 0, codec: "eac3", channels: 6, language: "jpn", title: nil, default: true),
                AudioTrack(index: 1, codec: "aac", channels: 2, language: "eng", title: nil, default: false),
            ],
            subtitles: [
                SubtitleStream(
                    index: 0, codec: "subrip", language: "eng", title: nil,
                    default: true, forced: false, hearingImpaired: nil
                ),
            ],
            audioDefaultIndex: 0,
            subtitleDefaultIndex: 0
        )

        XCTAssertEqual(
            TrackFacts.audioSummary(file, chosen: nil),
            "Japanese · Dolby Digital Plus · 5.1"
        )
        XCTAssertEqual(TrackFacts.audioSummary(file, chosen: 1), "English · AAC · Stereo")
        XCTAssertEqual(TrackFacts.subtitleSummary(file, chosen: nil), "English · SubRip")
        XCTAssertEqual(
            TrackFacts.subtitleSummary(file, chosen: PrePlaySelection.subtitleOff),
            "Off"
        )

        // A file whose server default is Off reads Off, not the first track.
        let offByDefault = Self.trackFactsFile(
            subtitles: [
                SubtitleStream(
                    index: 0, codec: "subrip", language: "fra", title: nil,
                    default: false, forced: false, hearingImpaired: nil
                ),
            ],
            subtitleDefaultIndex: nil
        )
        XCTAssertEqual(TrackFacts.subtitleSummary(offByDefault, chosen: nil), "Off")
        XCTAssertEqual(TrackFacts.subtitleSummary(offByDefault, chosen: 0), "French · SubRip")
    }

    /// The Audio and Subtitles buttons say their current value on one short
    /// line; the full row stays in the panel and in VoiceOver.
    func testTrackButtonValuesAreShortAndFollowTheChoice() {
        let file = Self.trackFactsFile(
            audio: [
                AudioTrack(index: 0, codec: "eac3", channels: 6, language: "jpn", title: nil, default: true),
                AudioTrack(index: 1, codec: "aac", channels: nil, language: "eng", title: nil, default: false),
            ],
            subtitles: [
                SubtitleStream(
                    index: 0, codec: "subrip", language: "eng", title: nil,
                    default: true, forced: false, hearingImpaired: true
                ),
            ],
            audioDefaultIndex: 0,
            subtitleDefaultIndex: 0
        )
        XCTAssertEqual(TrackFacts.audioButtonValue(file, chosen: nil), "Japanese 5.1")
        XCTAssertEqual(TrackFacts.audioButtonValue(file, chosen: 1), "English AAC")
        XCTAssertEqual(TrackFacts.subtitleButtonValue(file, chosen: nil), "English SDH")
        XCTAssertEqual(TrackFacts.subtitleButtonValue(file, chosen: PrePlaySelection.subtitleOff), "Off")
        XCTAssertEqual(TrackFacts.buttonValue("Short"), "Short")
        let long = TrackFacts.buttonValue("Untagged Dolby Digital Plus Commentary")
        XCTAssertLessThanOrEqual(long.count, 22)
        XCTAssertTrue(long.hasSuffix("…"))
    }

    /// The shared fixture's track facts decode through the production models,
    /// which is the boundary that catches a server-side rename.
    func testSharedFixtureDecodesTrackFactsAndSelectionFields() throws {
        let fixtureURL = try XCTUnwrap(
            Bundle(for: AppleClientTests.self).url(
                forResource: "native-api",
                withExtension: "json"
            )
        )
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let fixture = try decoder.decode(
            NativeAPIContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )

        let file = try XCTUnwrap(fixture.itemDetail.files?.first)
        XCTAssertEqual(file.subtitleStreams?.map(\.index), [2])
        XCTAssertEqual(file.subtitleStreams?.first?.codec, "subrip")
        XCTAssertEqual(file.playbackDefaults?.audio?.selectedIndex, 1)
        XCTAssertEqual(file.playbackDefaults?.audio?.preferredLanguage, "eng")
        XCTAssertEqual(file.playbackDefaults?.audio?.preferredLanguageStatus, .selected)
        XCTAssertEqual(file.playbackDefaults?.subtitle?.selectedIndex, 2)
        XCTAssertEqual(file.playbackDefaults?.subtitle?.preferredLanguageStatus, .selected)
        XCTAssertEqual(TrackFacts.subtitleRows(file).map(\.isServerDefault), [true])
    }

    /// The whole `selection` block decodes, including the HDR refusal that
    /// criterion 6 forbids reporting as subtitles-on.
    func testDecisionSelectionBlockDecodesIncludingTheHDRRefusal() throws {
        let json = """
        {
          "file_id": 1, "method": "transcode", "play_url": "/x",
          "delivery": {"mode": "transcode", "sessions_url": "/s", "audio": 4},
          "selection": {
            "audio_index": 4,
            "subtitle_index": 3,
            "subtitle_requires_burn_in": true,
            "subtitle_burn_in_blocked_by_hdr": true
          }
        }
        """
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let decision = try decoder.decode(Decision.self, from: Data(json.utf8))

        XCTAssertEqual(decision.delivery?.audio, 4)
        XCTAssertEqual(decision.selection?.audioIndex, 4)
        XCTAssertEqual(decision.selection?.subtitleIndex, 3)
        XCTAssertEqual(decision.selection?.subtitleRequiresBurnIn, true)
        XCTAssertEqual(decision.selection?.subtitleBurnInBlockedByHdr, true)

        // An unselected request still decodes with no selection block at all.
        let plain = """
        {"file_id": 1, "method": "direct_play", "play_url": "/x"}
        """
        XCTAssertNil(try decoder.decode(Decision.self, from: Data(plain.utf8)).selection)
    }

    private static func trackFactsFile(
        audio: [AudioTrack] = [
            AudioTrack(index: 0, codec: "eac3", channels: 6, language: "eng", title: nil, default: true)
        ],
        subtitles: [SubtitleStream] = [],
        audioDefaultIndex: Int? = 0,
        subtitleDefaultIndex: Int? = 0
    ) -> MediaFile {
        var file = MediaFile(id: 1)
        file.audioStreams = audio
        file.subtitleStreams = subtitles
        file.playbackDefaults = PlaybackDefaults(
            audio: PlaybackTrackDefault(
                selectedIndex: audio.isEmpty ? nil : audioDefaultIndex,
                preferredLanguage: "eng",
                preferredLanguageStatus: audio.isEmpty ? .noTracks : .selected
            ),
            subtitle: PlaybackTrackDefault(
                selectedIndex: subtitles.isEmpty ? nil : subtitleDefaultIndex,
                preferredLanguage: "eng",
                preferredLanguageStatus: subtitles.isEmpty ? .noTracks : .selected
            )
        )
        return file
    }
}

private extension PreferredLanguageStatus {
    /// Named rather than derived: `CaseIterable` on a wire enum invites a sixth
    /// state to be added without anyone deciding how it should read.
    static let allFive: [PreferredLanguageStatus] =
        [.selected, .available, .missing, .unknown, .noTracks]
}

// MARK: - tests/playback/pgs-overlay-cases.json

private struct PGSOverlayCasesFixture: Decodable {
    struct Manifest: Decodable {
        struct Cue: Decodable {
            let id: String
            let startMs: Int
            let endMs: Int
        }
        let durationMs: Int
        let cues: [Cue]
    }

    struct SeekCase: Decodable {
        struct Expect: Decodable {
            let refresh: Bool
            let clearNow: Bool
            let activeCue: String?
            let window: [Int]?
        }
        let name: String
        let loadedWindow: [Int]?
        let loadingWindow: [Int]?
        let shownCue: String?
        let toMs: Int
        let expect: Expect
    }

    struct TickCase: Decodable {
        struct Expect: Decodable {
            let refresh: Bool
        }
        let name: String
        let positionMs: Int
        let loadedWindow: [Int]?
        let loadingWindow: [Int]?
        let windowFailures: Int
        let msSinceFailure: Int
        let expect: Expect
    }

    struct ManifestResponse: Decodable {
        struct Expect: Decodable {
            let disposition: String
            let retryAfterMs: Int?
            let notice: String?
        }
        let name: String
        let status: Int
        let retryAfter: String?
        let expect: Expect
    }

    let manifest: Manifest
    let seekCases: [SeekCase]
    let tickCases: [TickCase]
    let manifestResponses: [ManifestResponse]
}

final class RatingFormatTests: XCTestCase {
    func testAnnotationsDecodeAndEachSourceReadsOnItsOwnScale() throws {
        let json = #"{"ratings":[{"source":"imdb","value":8.1,"scale":10,"votes":214000},{"source":"rotten_tomatoes","value":94,"scale":100},{"source":"metacritic","value":81,"scale":100},{"source":"tmdb","value":78,"scale":100,"votes":3900}],"watchlist":true,"favorite":false}"#
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let a = try decoder.decode(ItemAnnotations.self, from: Data(json.utf8))
        XCTAssertEqual(a.watchlist, true)
        XCTAssertEqual(a.favorite, false)
        XCTAssertEqual((a.ratings ?? []).map(RatingFormat.text), ["8.1", "94%", "81", "78%"])
        XCTAssertEqual(RatingFormat.accessibility(a.ratings![0]), "IMDb 8.1, from 214000 votes")
    }

    func testRottenTomatoesTurnsPositiveAtSixty() {
        XCTAssertFalse(RatingFormat.rottenTomatoesPositive(59))
        XCTAssertTrue(RatingFormat.rottenTomatoesPositive(60))
    }
}

final class ServerLabelTests: XCTestCase {
    private func decode(_ json: String) throws -> ServerNode {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(ServerNode.self, from: Data(json.utf8))
    }

    func testTheServerNodeCarriesTheMachineNameAndTheServersLabel() throws {
        let node = try decode(#"{"hostname":"lab6","display_name":"lab6"}"#)
        XCTAssertEqual(node.displayName, "lab6")
        XCTAssertEqual(serverSettingsLabel(name: node.displayName, hostname: node.hostname), "lab6")
    }

    func testANodeWithoutAMachineNameShowsTheLabelAlone() throws {
        let node = try decode(#"{"display_name":"plurx"}"#)
        XCTAssertNil(node.hostname)
        XCTAssertEqual(serverSettingsLabel(name: node.displayName, hostname: node.hostname), "plurx")
    }

    func testAChosenNameKeepsTheAnsweringNodeVisible() {
        XCTAssertEqual(serverSettingsLabel(name: "Living Room", hostname: "lab6"), "Living Room · lab6")
        XCTAssertEqual(serverSettingsLabel(name: nil, hostname: "lab6"), "lab6")
        XCTAssertEqual(serverSettingsLabel(name: "Living Room", hostname: nil), "Living Room")
    }
}

extension AppleClientTests {
    func testMultiAudioInitialAttachmentBindsActualOrdinalBeforeCaptionChoice() {
        XCTAssertFalse(PlayerController.needsOrdinalBoundAudioSession(audioTrackCount: 1, explicitAudio: nil))
        XCTAssertTrue(PlayerController.needsOrdinalBoundAudioSession(audioTrackCount: 2, explicitAudio: nil))
        XCTAssertTrue(PlayerController.needsOrdinalBoundAudioSession(audioTrackCount: 1, explicitAudio: 0))
        XCTAssertEqual(PlayerController.sessionAudioIndex(explicit: nil, plan: 2, selected: 0), 2)
        XCTAssertEqual(PlayerController.sessionAudioIndex(explicit: 1, plan: 2, selected: 0), 1)
    }
}
