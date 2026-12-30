import Foundation
import XCTest
@testable import plurx

private final class SharedBrowseHTTP: URLProtocol {
    static var commitIndex: String?
    static var transportFailure: URLError?
    static var respond: ((URLRequest) throws -> (Int, [String: Any]))!
    static var requests: [URLRequest] = []
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        do {
            if let error = Self.transportFailure { throw error }
            Self.requests.append(request)
            let (status, object) = try Self.respond(request)
            let headers = Self.commitIndex.map { ["X-Plurx-Commit-Index": $0] }
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: headers)!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: try JSONSerialization.data(withJSONObject: object))
            client?.urlProtocolDidFinishLoading(self)
        } catch { client?.urlProtocol(self, didFailWithError: error) }
    }
    override func stopLoading() {}
}

/// B reads one sharing server for one request at a time: a second one that
/// reaches it while the first is out is refused as busy. Answers take a moment,
/// so requests sent together are seen together.
private final class SharedBusyHTTP: URLProtocol {
    static let lock = NSLock()
    static var out: [String: Int] = [:]
    static var mostAtOnce = 0, sent = 0, refuseFirst = 0
    static func reset(refuseFirst: Int = 0) { lock.withLock { out = [:]; mostAtOnce = 0; sent = 0; Self.refuseFirst = refuseFirst } }
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let server = request.url!.pathComponents[5]
        let refused: Bool = Self.lock.withLock {
            Self.sent += 1
            let taken = Self.out[server, default: 0] > 0 || Self.refuseFirst > 0
            if Self.refuseFirst > 0 { Self.refuseFirst -= 1 }
            Self.out[server, default: 0] += 1
            Self.mostAtOnce = max(Self.mostAtOnce, Self.out.values.filter { $0 > 0 }.count)
            return taken
        }
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.2) { [self] in
            Self.lock.withLock { Self.out[server, default: 1] -= 1 }
            let body: [String: Any] = refused ? ["code": "sharing_metadata_capacity", "message": "busy"]
                : ["items": [], "next_cursor": NSNull(), "catalogue_revision": 1, "scope_generation": 1, "catalogue_generation": 1]
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: refused ? 429 : 200, httpVersion: nil, headerFields: nil)!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: try! JSONSerialization.data(withJSONObject: body))
            client?.urlProtocolDidFinishLoading(self)
        }
    }
    override func stopLoading() {}
}

final class SharedLibraryTests: XCTestCase {
    private func busyClient() throws -> SharedLibraryClient {
        let config = URLSessionConfiguration.ephemeral; config.protocolClasses = [SharedBusyHTTP.self]
        return try SharedLibraryClient(testTransport: URLSession(configuration: config))
    }

    func testOneSharingServersReadsTakeTurnsAndServersLoadSideBySide() async throws {
        SharedBusyHTTP.reset()
        // Two screens, each with a client of its own.
        let one = try busyClient(), two = try busyClient()
        let second = SharedLibraryIdentity(importId: first.importId, serverId: first.serverId, catalogueEpoch: first.catalogueEpoch, libraryId: "7")
        async let a = one.page(first)
        async let b = two.page(second)
        async let c = one.page(other)
        _ = try await (a, b, c)
        XCTAssertEqual(SharedBusyHTTP.sent, 3, "none was refused and asked again")
        XCTAssertEqual(SharedBusyHTTP.mostAtOnce, 2, "the other server did not wait")
    }

    func testABusyRefusalIsAskedAgainAFewTimes() async throws {
        SharedBusyHTTP.reset(refuseFirst: 1)
        _ = try await busyClient().page(first)
        XCTAssertEqual(SharedBusyHTTP.sent, 2)
        SharedBusyHTTP.reset(refuseFirst: 99)
        do { _ = try await busyClient().page(first); XCTFail("a refusal was accepted") }
        catch { XCTAssertEqual((error as? APIError)?.refusalCode, "sharing_metadata_capacity") }
        XCTAssertEqual(SharedBusyHTTP.sent, 4)
    }

    func testActualWatchedWritesAdvanceAndRetireTheCommonAccountReceipt() async throws {
        SharedBrowseHTTP.commitIndex = "41"
        defer { SharedBrowseHTTP.commitIndex = nil; SharedBrowseHTTP.transportFailure = nil }
        SharedBrowseHTTP.respond = { request in
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertTrue(request.url!.path.hasSuffix("/watched"))
            return (200, ["updated": 1, "watch": ["watched": true, "position_ms": 0, "sequence": 1, "updated_at_ms": 1]])
        }
        let account = try client()
        let reference = first.reference("9223372036854775807")
        func floor() -> String? {
            var req = URLRequest(url: URL(string: "https://b.test/api/v1/libraries")!)
            Session.shared.authorize(&req)
            return ReadAfterHTTP.shared.prepare(for: req).request.value(forHTTPHeaderField: "X-Plurx-Read-After")
        }
        _ = try await account.setWatched(reference, watched: true); XCTAssertEqual(floor(), "41")
        SharedBrowseHTTP.commitIndex = nil
        _ = try await account.setWatched(reference, watched: true); XCTAssertNil(floor())
        SharedBrowseHTTP.commitIndex = "42"
        _ = try await account.setWatched(reference, watched: true); XCTAssertEqual(floor(), "42")
        SharedBrowseHTTP.transportFailure = URLError(.timedOut)
        do { _ = try await account.setWatched(reference, watched: true); XCTFail("accepted failed write") } catch {}
        XCTAssertNil(floor())
    }

    private let first = SharedLibraryIdentity(importId: "11111111-1111-4111-8111-111111111111", serverId: "22222222-2222-4222-8222-222222222222",
        catalogueEpoch: "33333333-3333-4333-8333-333333333333", libraryId: "9007199254740993")
    private let other = SharedLibraryIdentity(importId: "44444444-4444-4444-8444-444444444444", serverId: "55555555-5555-4555-8555-555555555555",
        catalogueEpoch: "66666666-6666-4666-8666-666666666666", libraryId: "9007199254740993")
    private let item = "9223372036854775807"
    private let revision = String(repeating: "a", count: 64)
    override func setUp() { SharedBrowseHTTP.requests = []; Session.shared.setCredentials(origin: "https://b.test", token: "fixture-bearer") }
    override func tearDown() { SharedBrowseHTTP.respond = nil; Session.shared.setCredentials(origin: "", token: nil) }
    private func client() throws -> SharedLibraryClient {
        let config = URLSessionConfiguration.ephemeral; config.protocolClasses = [SharedBrowseHTTP.self]
        return try SharedLibraryClient(testTransport: URLSession(configuration: config))
    }
    private func object<T: Encodable>(_ value: T) throws -> [String: Any] {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        return try JSONSerialization.jsonObject(with: encoder.encode(value)) as! [String: Any]
    }
    private func assignment(_ source: SharedLibraryIdentity) throws -> [String: Any] {
        var value = try object(source); value["source_name"] = source == first ? "Source A" : "Source C"; value["availability"] = "unverified"; return value
    }
    private func wireItem(_ source: SharedLibraryIdentity, id: String? = nil) throws -> [String: Any] {
        ["source": "shared", "reference": try object(source.reference(id ?? item)), "title": "Distinct Source title", "kind": "movie", "genres": []]
    }
    private func page(_ source: SharedLibraryIdentity, cursor: String?, ids: [String]) throws -> SharedLibraryPage {
        let wire: [String: Any] = ["items": try ids.map { try wireItem(source, id: $0) }, "next_cursor": cursor as Any? ?? NSNull(),
            "catalogue_revision": 2, "scope_generation": 3, "catalogue_generation": 4]
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(SharedLibraryPage.self, from: JSONSerialization.data(withJSONObject: wire))
    }
    private func detail(_ source: SharedLibraryIdentity) throws -> [String: Any] {
        ["item": try wireItem(source), "files": [["file_id": "9007199254740993", "revision": revision, "size": "9007199254740993",
            "reference": ["item": try object(source.reference(item)), "file_id": "9007199254740993", "revision": revision], "container": "mkv", "video_codec": "hevc"]],
         "watch": ["position_ms": 12000, "watched": false, "sequence": 1, "updated_at_ms": 1], "delivery_status": "unavailable"]
    }
    func testActualBOnlyBrowsePreservesPreciseIdsAndPerSourceFailure() async throws {
        SharedBrowseHTTP.respond = { request in
            XCTAssertEqual(request.url?.host, "b.test")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer fixture-bearer")
            if request.url!.path == "/api/v1/shared/libraries" { return (200, ["libraries": [try self.assignment(self.first), try self.assignment(self.other)]]) }
            if request.url!.path.contains(self.first.importId) { return (503, ["code": "sharing_source_unavailable", "message": "Source unavailable"]) }
            return (200, ["import_id": self.other.importId, "server_id": self.other.serverId, "catalogue_epoch": self.other.catalogueEpoch,
                "libraries": [["library_id": self.other.libraryId, "name": "Remote movies", "kind": "movie", "anime": false], ["library_id": "7", "name": "Unassigned", "kind": "movie", "anime": false]]])
        }
        let api = try client(); let assigned = try await api.assignments()
        XCTAssertEqual(assigned[0].libraryId, first.libraryId); XCTAssertNotEqual(assigned[0].id, assigned[1].id)
        do { _ = try await api.libraries([assigned[0]]); XCTFail("offline Source accepted") }
        catch { XCTAssertEqual((error as? APIError)?.refusalCode, "sharing_source_unavailable") }
        let working = try await api.libraries([assigned[1]])
        XCTAssertEqual(working.count, 1); XCTAssertEqual(working[0].identity, other)
        XCTAssertTrue(SharedBrowseHTTP.requests.allSatisfy { $0.url!.path.hasPrefix("/api/v1/shared/") })
    }
    /// `tests/sharing/protocol-cases.json` `assigned_libraries`, the rows Rust,
    /// web and Kotlin read too: `availability` is decoded as a plain string, so
    /// every row (B's `account_link_required` and a word added later alike) is
    /// listed as sent, and a link-required import's read keeps B's typed 409.
    func testFixtureAssignedLibrariesDecodeEveryAvailabilityWordAndKeepTheLinkRefusal() async throws {
        let url = try XCTUnwrap(Bundle(for: SharedLibraryTests.self).url(forResource: "protocol-cases", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let group = try XCTUnwrap(fixture["assigned_libraries"] as? [String: Any])
        let rows = try XCTUnwrap(group["rows"] as? [[String: Any]]).filter { ["client", "both"].contains($0["layer"] as? String) }
        XCTAssertTrue(rows.contains { $0["link_required"] as? Bool == true })
        let refusal = try XCTUnwrap(group["refusal"] as? [String: Any]), body = try XCTUnwrap(refusal["body"] as? [String: Any])
        let linkImport = try XCTUnwrap(rows.first { $0["link_required"] as? Bool == true }?["row"] as? [String: Any])["import_id"] as! String
        SharedBrowseHTTP.respond = { request in
            if request.url!.path == "/api/v1/shared/libraries" { return (200, ["libraries": rows.map { $0["row"]! }]) }
            XCTAssertTrue(request.url!.path.contains(linkImport))
            return (refusal["status"] as! Int, body)
        }
        let api = try client(); let assigned = try await api.assignments()
        XCTAssertEqual(assigned.map(\.availability), rows.map { ($0["row"] as! [String: Any])["availability"] as! String })
        let link = try XCTUnwrap(assigned.first { $0.importId == linkImport })
        do { _ = try await api.libraries([link]); XCTFail("link-required import read accepted") }
        catch { XCTAssertEqual((error as? APIError)?.refusalCode, body["code"] as? String) }
        // The Source group shows the link sentence and never reads a
        // link-required import's libraries.
        let (readable, linkRequired) = SharedPlexAccountLink.split(assigned)
        XCTAssertTrue(linkRequired)
        XCTAssertFalse(readable.contains { $0.importId == linkImport })
        XCTAssertEqual(readable.count, assigned.count - assigned.filter { $0.availability == SharedPlexAccountLink.availability }.count)
        XCTAssertEqual(SharedPlexAccountLink.split([link]).readable.count, 0)
        XCTAssertTrue(SharedPlexAccountLink.message.contains("Settings → Account"))
    }
    /// `tests/sharing/protocol-cases.json` `item_watch`, the rows Rust, web and
    /// Kotlin read too: a detail's `watch` with `sequence` 0 (the viewer's own
    /// Plex resume point, T4d), with or without a time and a duration, decodes
    /// and validates like Cinema's history, and the first beat follows it.
    func testFixtureItemWatchDecodesEverySequenceFromZero() async throws {
        let url = try XCTUnwrap(Bundle(for: SharedLibraryTests.self).url(forResource: "protocol-cases", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let group = try XCTUnwrap(fixture["item_watch"] as? [String: Any])
        let rows = try XCTUnwrap(group["rows"] as? [[String: Any]]).filter { ["client", "both"].contains($0["layer"] as? String) }
        XCTAssertTrue(rows.contains { (($0["watch"] as? [String: Any])?["sequence"] as? NSNumber)?.int64Value == 0 })
        let api = try client()
        for row in rows {
            let watch = try XCTUnwrap(row["watch"] as? [String: Any])
            SharedBrowseHTTP.respond = { _ in
                var detail = try self.detail(self.first)
                detail["watch"] = watch
                return (200, detail)
            }
            let result = try await api.detail(first.reference(item))
            let id = row["id"] as? String ?? ""
            XCTAssertEqual(result.watch?.sequence, (watch["sequence"] as? NSNumber)?.int64Value, id)
            XCTAssertEqual(result.watch?.positionMs, (watch["position_ms"] as? NSNumber)?.int64Value, id)
            XCTAssertEqual(result.watch?.watched, watch["watched"] as? Bool, id)
            XCTAssertEqual(result.watch?.durationMs, (watch["duration_ms"] as? NSNumber)?.int64Value, id)
            XCTAssertEqual(result.watch?.updatedAtMs, (watch["updated_at_ms"] as? NSNumber)?.int64Value, id)
            // The progress order seeds from the detail's sequence: the first
            // beat is the row's first_beat_sequence.
            var order = try SharedProgressOrder(sequence: result.watch?.sequence ?? 0)
            let beat = try order.beat(sessionId: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", positionMs: 1000, durationMs: 90000, watched: false)
            XCTAssertEqual(beat.sequence, (row["first_beat_sequence"] as? NSNumber)?.int64Value, id)
        }
    }
    func testCursorAdvancesAcrossDuplicatePageAndRejectsCrossSourceCollision() throws {
        var browse = SharedBrowseAccumulator()
        try browse.append(page(first, cursor: "opaque-1", ids: [item]), requestedCursor: nil, library: first)
        try browse.append(page(first, cursor: "opaque-2", ids: [item]), requestedCursor: "opaque-1", library: first)
        XCTAssertEqual(browse.items.count, 1); XCTAssertEqual(browse.nextCursor, "opaque-2")
        try browse.append(page(first, cursor: nil, ids: ["9007199254740993"]), requestedCursor: "opaque-2", library: first)
        XCTAssertEqual(browse.items.count, 2)
        XCTAssertNotEqual(try page(first, cursor: nil, ids: [item]).items[0].id, try page(other, cursor: nil, ids: [item]).items[0].id)
        XCTAssertThrowsError(try browse.append(page(other, cursor: nil, ids: [item]), requestedCursor: nil, library: first))
    }
    func testActualDetailHasDistinctStringFilesAndNoLocalDeliveryFallback() async throws {
        SharedBrowseHTTP.respond = { request in
            XCTAssertEqual(request.url?.path, "/api/v1/shared/imports/\(self.first.importId)/items/\(self.item)")
            return (200, try self.detail(self.first))
        }
        let api = try client(); let result = try await api.detail(first.reference(item))
        XCTAssertEqual(result.files[0].fileId, "9007199254740993"); XCTAssertEqual(result.item.reference.itemId, item)
        XCTAssertEqual(result.deliveryStatus, "unavailable"); XCTAssertEqual(result.watch?.positionMs, 12000)
        SharedBrowseHTTP.respond = { _ in (200, try self.detail(self.other)) }
        do { _ = try await api.detail(first.reference(item)); XCTFail("different Source accepted") } catch {}
        SharedBrowseHTTP.respond = { _ in
            var detail = try self.detail(self.first); var files = detail["files"] as! [[String: Any]]
            files[0]["file_id"] = 9007199254740993 as Int64; detail["files"] = files; return (200, detail)
        }
        do { _ = try await api.detail(first.reference(item)); XCTFail("numeric Source ID accepted") } catch {}
    }
    func testActualPageRouteQueryAndAccountChangeFence() async throws {
        SharedBrowseHTTP.respond = { request in
            XCTAssertEqual(request.url?.path, "/api/v1/shared/imports/\(self.first.importId)/libraries/\(self.first.libraryId)/items")
            let query = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)!.queryItems!
            XCTAssertEqual(query.first { $0.name == "q" }?.value, "A+B & 雪/?")
            XCTAssertEqual(query.first { $0.name == "cursor" }?.value, "opaque+=/")
            XCTAssertTrue(URLComponents(url: request.url!, resolvingAgainstBaseURL: false)!.percentEncodedQuery!.contains("opaque%2B"))
            return (200, ["items": [try self.wireItem(self.first)], "catalogue_revision": 1, "scope_generation": 1, "catalogue_generation": 1])
        }
        let api = try client(); let result = try await api.page(first, q: "A+B & 雪/?", cursor: "opaque+=/")
        XCTAssertEqual(result.items[0].reference.itemId, item)
        SharedBrowseHTTP.respond = { _ in
            Session.shared.setCredentials(origin: "https://b.test", token: "other-account")
            return (200, ["libraries": [try self.assignment(self.first)]])
        }
        do { _ = try await api.assignments(); XCTFail("changed account accepted") } catch {}
    }
    func testSavedChoiceAndPendingUserEditSurviveUnavailableReadiness() async throws {
        SharedBrowseHTTP.respond = { request in
            if request.url!.path == "/api/v1/sharing/status" { return (503, ["code": "sharing_authority_unavailable", "message": "Unknown readiness"]) }
            if request.httpMethod == "PUT" {
                let bytes: Data
                if let body = request.httpBody { bytes = body }
                else {
                    let stream = request.httpBodyStream!; stream.open(); defer { stream.close() }
                    var data = Data(); var buffer = [UInt8](repeating: 0, count: 1024)
                    while stream.hasBytesAvailable { let count = stream.read(&buffer, maxLength: buffer.count); if count <= 0 { break }; data.append(contentsOf: buffer.prefix(count)) }
                    bytes = data
                }
                let body = try JSONSerialization.jsonObject(with: bytes) as! [String: Any]
                XCTAssertEqual(body["enabled"] as? Bool, false); return (200, ["enabled": false])
            }
            return (200, ["enabled": true])
        }
        let api = try client(); var draft = SharedSharingDraft()
        draft.received(try await api.settings(), requestedAt: 0); XCTAssertTrue(draft.enabled)
        do { _ = try await api.management("status"); XCTFail("expected readiness failure") } catch {}
        XCTAssertTrue(draft.enabled)
        draft.choose(false); let requestRevision = draft.revision
        let saved = try await api.save(enabled: draft.enabled); XCTAssertFalse(saved)
        draft.choose(true); draft.received(false, requestedAt: requestRevision)
        XCTAssertTrue(draft.enabled, "in-flight acknowledgement overwrote user's newer choice")
    }
    func testSharedContinueWatchingKeepsFullSourceIdentityOrderAndRefusesOfflineMetadata() async throws {
        func group(_ source: SharedLibraryIdentity) -> [String: Any] {
            ["import_id": source.importId, "server_id": source.serverId, "catalogue_epoch": source.catalogueEpoch, "source_name": "Configured Source", "count": 2]
        }
        var offline = false
        SharedBrowseHTTP.respond = { request in
            if request.url!.path == "/api/v1/shared/libraries" { return (200, ["libraries": [try self.assignment(self.first), try self.assignment(self.other)]]) }
            if request.url!.path == "/api/v1/shared/continue-watching" { return (200, ["groups": [group(self.first), group(self.other)]]) }
            let source = request.url!.path.contains(self.first.importId) ? self.first : self.other
            var reply = group(source)
            reply["availability"] = offline ? "unavailable" : "online"
            reply["items"] = try [self.item, "9007199254740993"].map { id in
                ["item": try self.wireItem(source, id: id), "watch": ["position_ms": 12000, "duration_ms": 90000, "watched": false, "sequence": 7, "updated_at_ms": 8]] as [String: Any]
            }
            return (200, reply)
        }
        let api = try client(), assigned = try await api.assignments(), groups = try await api.continueGroups()
        let a = try await api.continueItems(groups[0], assigned: assigned)
        let c = try await api.continueItems(groups[1], assigned: assigned)
        XCTAssertEqual(a.items.map { $0.item.reference.itemId }, [item, "9007199254740993"])
        XCTAssertNotEqual(a.items[0].id, c.items[0].id)
        do { _ = try await api.continueItems(groups[0], assigned: [assigned[1]]); XCTFail("foreign assignment accepted") } catch {}
        offline = true
        do { _ = try await api.continueItems(groups[0], assigned: assigned); XCTFail("offline stale metadata accepted") } catch {}
    }

    private func pageReply(_ items: [[String: Any]], _ extra: [String: Any] = [:]) -> [String: Any] {
        ["items": items, "next_cursor": NSNull(), "catalogue_revision": 1, "scope_generation": 1, "catalogue_generation": 1]
            .merging(extra) { $1 }
    }
    private func queryItems(_ request: URLRequest) -> [String: String] {
        Dictionary(uniqueKeysWithValues: (URLComponents(url: request.url!, resolvingAgainstBaseURL: false)!.queryItems ?? [])
            .map { ($0.name, $0.value ?? "") })
    }
    func testDefaultPageRequestIsUnchangedAndSortAndShowSendTheServersValues() async throws {
        SharedBrowseHTTP.respond = { _ in (200, self.pageReply([])) }
        let api = try client()
        _ = try await api.page(first)
        XCTAssertEqual(queryItems(SharedBrowseHTTP.requests[0]), ["q": "", "limit": "60"])
        for (sort, show) in zip(SharedLibrarySort.allCases, SharedLibraryShow.allCases) {
            _ = try await api.page(first, sort: sort, show: show)
            XCTAssertEqual(queryItems(SharedBrowseHTTP.requests.last!),
                           ["q": "", "limit": "60", "sort": sort.rawValue, "show": show.rawValue])
        }
        XCTAssertEqual(SharedLibrarySort.allCases.map(\.rawValue), ["title", "added", "year", "resolution"])
        XCTAssertEqual(SharedLibraryShow.allCases.map(\.rawValue), ["all", "unwatched", "inprogress", "watched"])
    }
    func testNewServerPageCarriesTotalSortsResolutionSortTitleAndWatch() async throws {
        SharedBrowseHTTP.respond = { _ in
            var row = try self.wireItem(self.first)
            row["sort_title"] = "distinct source title"; row["resolution"] = 2160
            row["watch"] = ["position_ms": 5000, "duration_ms": NSNull(), "watched": false]
            return (200, self.pageReply([row], ["total": 41, "sorts": ["title", "added", "year", "resolution", "later"]]))
        }
        let api = try client()
        let page = try await api.page(first)
        XCTAssertEqual(page.total, 41); XCTAssertEqual(page.offeredSorts, SharedLibrarySort.allCases)
        XCTAssertEqual(page.items[0].sortTitle, "distinct source title"); XCTAssertEqual(page.items[0].resolution, 2160)
        XCTAssertEqual(page.items[0].watch, SharedLibraryItemWatch(positionMs: 5000, durationMs: nil, watched: false))
        var browse = SharedBrowseAccumulator()
        try browse.append(page, requestedCursor: nil, library: first)
        XCTAssertEqual(browse.total, 41); XCTAssertEqual(browse.offeredSorts, SharedLibrarySort.allCases)
    }
    func testAShowOffersItsSeasons() async throws {
        SharedBrowseHTTP.respond = { _ in
            (200, self.pageReply(try ["show", "season", "movie", "episode"].enumerated().map { index, kind in
                var row = try self.wireItem(self.first, id: String(index + 1)); row["kind"] = kind; return row
            }))
        }
        let page = try await client().page(first)
        XCTAssertEqual(page.items.map(\.hasChildren), [true, true, false, false])
    }
    func testOldServerPageWithoutTheNewFieldsStillDecodes() async throws {
        SharedBrowseHTTP.respond = { _ in (200, self.pageReply([try self.wireItem(self.first)])) }
        let api = try client()
        let page = try await api.page(first)
        XCTAssertNil(page.total); XCTAssertNil(page.sorts); XCTAssertNil(page.offeredSorts)
        let item = page.items[0]
        XCTAssertNil(item.sortTitle); XCTAssertNil(item.resolution); XCTAssertNil(item.watch); XCTAssertNil(item.presentation)
    }
    func testHistoryListsOmitCountersAndOtherListsMayNot() async throws {
        SharedBrowseHTTP.respond = { _ in (200, ["items": [], "next_cursor": NSNull(), "sorts": []]) }
        let api = try client()
        for show in [SharedLibraryShow.watched, .inprogress] {
            let page = try await api.page(first, show: show)
            XCTAssertNil(page.catalogueRevision); XCTAssertEqual(page.offeredSorts, [])
        }
        for show in [nil, SharedLibraryShow.all, .unwatched] {
            do { _ = try await api.page(first, show: show); XCTFail("accepted a list without counters") } catch {}
        }
        SharedBrowseHTTP.respond = { _ in (200, ["items": [], "next_cursor": "more"]) }
        do { _ = try await api.page(first, show: .watched); XCTFail("accepted a cursor without counters") } catch {}
    }
    func testCursorIsNotAdoptedAcrossAChangedSortShowOrSearch() async throws {
        SharedBrowseHTTP.respond = { request in
            (200, self.pageReply([], ["next_cursor": self.queryItems(request)["cursor"] == nil ? "c1" : "c2"]))
        }
        let api = try client()
        var browse = SharedBrowseAccumulator()
        try browse.append(try await api.page(first, sort: .year, show: .all), requestedCursor: nil, library: first)
        let changed = [
            try await api.page(first, sort: .added, show: .all, cursor: "c1"),
            try await api.page(first, sort: .year, show: .unwatched, cursor: "c1"),
            try await api.page(first, q: "x", sort: .year, show: .all, cursor: "c1"),
            try await api.page(first, cursor: "c1"),
        ]
        for page in changed { XCTAssertThrowsError(try browse.append(page, requestedCursor: "c1", library: first)) }
        try browse.append(try await api.page(first, sort: .year, show: .all, cursor: "c1"), requestedCursor: "c1", library: first)
        XCTAssertEqual(browse.nextCursor, "c2")
    }
    func testNewServerDetailKeepsEveryFileFactAndPresentation() async throws {
        SharedBrowseHTTP.respond = { _ in
            var reply = try self.detail(self.first)
            var item = reply["item"] as! [String: Any]
            item["presentation"] = ["runtime_ms": 7_200_000, "air_date": "2024-06-10", "tmdb_id": "9007199254740993", "imdb_id": "tt1234567",
                                    "ratings": [["source": "imdb", "value": 8.2, "scale": 10, "votes": 1200]]]
            var files = reply["files"] as! [[String: Any]]
            files[0].merge(["video_codec_tag": "dvhe", "video_profile": "Main 10", "field_order": "progressive", "width": 3840, "height": 2160,
                "bit_depth": 10, "hdr": "dolby_vision", "hdr_format": "Dolby Vision · Profile 7", "bitrate": 60_000_000,
                "max_cll": 1000, "max_fall": 400, "mastering_max_luminance": 4000, "luminance_source": "mastering",
                "dolby_vision": ["profile": 7, "level": 6, "bl_compat_id": 6, "el_present": true, "rpu_present": true],
                "audio_offset_ms": -40, "probed": true,
                "audio_streams": [["index": 1, "codec": "truehd", "channels": 8, "sample_rate": 48000, "language": "eng", "title": NSNull(), "default": true]],
                "subtitle_streams": [["index": 2, "codec": "subrip", "language": "eng", "title": "SDH", "default": false, "forced": false, "hearing_impaired": true]],
                "chapters": [["index": 0, "title": "One", "start_ms": 0, "end_ms": 1000]],
                "skip_regions": [["kind": "intro", "start_ms": 0, "end_ms": 1000]]]) { $1 }
            reply["item"] = item; reply["files"] = files; return (200, reply)
        }
        let api = try client()
        let detail = try await api.detail(first.reference(item))
        let file = detail.files[0]
        XCTAssertEqual(file.hdr, "dolby_vision"); XCTAssertEqual(file.hdrFormat, "Dolby Vision · Profile 7")
        XCTAssertEqual(file.videoCodecTag, "dvhe"); XCTAssertEqual(file.videoProfile, "Main 10"); XCTAssertEqual(file.fieldOrder, "progressive")
        XCTAssertEqual(file.bitDepth, 10); XCTAssertEqual(file.bitrate, 60_000_000)
        XCTAssertEqual([file.maxCll, file.maxFall, file.masteringMaxLuminance], [1000, 400, 4000])
        XCTAssertEqual(file.luminanceSource, "mastering")
        XCTAssertEqual(file.dolbyVision, SharedLibraryDolbyVision(profile: 7, level: 6, blCompatId: 6, elPresent: true, rpuPresent: true))
        XCTAssertEqual(file.audioOffsetMs, -40); XCTAssertEqual(file.probed, true)
        XCTAssertEqual(file.audioStreams?.first?.codec, "truehd"); XCTAssertEqual(file.audioStreams?.first?.sampleRate, 48000)
        XCTAssertEqual(file.subtitleStreams?.first?.hearingImpaired, true)
        XCTAssertEqual(file.chapters?.first?.endMs, 1000); XCTAssertEqual(file.skipRegions?.first?.kind, "intro")
        XCTAssertEqual(detail.item.presentation?.tmdbId, "9007199254740993")
        XCTAssertEqual(detail.item.presentation?.ratings.first, Rating(source: "imdb", value: 8.2, scale: 10, votes: 1200))
    }
    func testOldServerDetailWithoutTheNewFileFieldsStillDecodes() async throws {
        SharedBrowseHTTP.respond = { _ in (200, try self.detail(self.first)) }
        let api = try client()
        let detail = try await api.detail(first.reference(item))
        let file = detail.files[0]
        XCTAssertNil(file.hdr); XCTAssertNil(file.dolbyVision); XCTAssertNil(file.audioStreams); XCTAssertNil(file.subtitleStreams)
        XCTAssertNil(file.chapters); XCTAssertNil(file.skipRegions); XCTAssertNil(detail.item.presentation)
    }

    // MARK: The Encore grid

    private func row(_ source: SharedLibraryIdentity) -> SharedLibraryRow {
        SharedLibraryRow(identity: source, name: "Films", sourceName: "Juniper", kind: "movie")
    }
    private func wireTitles(_ ids: ClosedRange<Int>) throws -> [[String: Any]] {
        try ids.map { try wireItem(first, id: String($0)) }
    }

    @MainActor
    func testTheGridSendsItsSortAndShowAndKeepsTheFirstPagesCount() async throws {
        SharedBrowseHTTP.respond = { request in
            let query = self.queryItems(request)
            if query["cursor"] != nil { return (200, self.pageReply(try self.wireTitles(3...4))) }
            let extra: [String: Any] = query["show"] == "watched" ? [:] : ["total": 4, "sorts": ["title", "added", "year", "resolution"]]
            return (200, self.pageReply(try self.wireTitles(1...2), extra.merging(["next_cursor": "c1"]) { $1 }))
        }
        let api = try client()
        let grid = SharedLibraryGridState(library: row(first), parent: nil)
        await grid.load(using: { api })
        XCTAssertEqual(queryItems(SharedBrowseHTTP.requests[0]), ["q": "", "limit": "60"])
        XCTAssertEqual(grid.sortControl, .chip); XCTAssertEqual(grid.sortChoices, SharedLibrarySort.allCases)
        XCTAssertEqual(grid.shownTotal, 4)
        await grid.more()
        XCTAssertEqual(grid.items.count, 4); XCTAssertEqual(grid.shownTotal, 4, "a later page has no count")

        // Coming back to the page asks for nothing and keeps the list.
        let asked = SharedBrowseHTTP.requests.count, shown = grid.items.map(\.id)
        await grid.load(using: { api })
        XCTAssertEqual(SharedBrowseHTTP.requests.count, asked); XCTAssertEqual(grid.items.map(\.id), shown)

        grid.sort = .year; grid.show = .unwatched
        await grid.load(using: { api })
        XCTAssertEqual(queryItems(SharedBrowseHTTP.requests.last!)["sort"], "year")
        XCTAssertEqual(queryItems(SharedBrowseHTTP.requests.last!)["show"], "unwatched")
        XCTAssertNil(grid.shownTotal, "a filtered list has no count")
        XCTAssertEqual(grid.sortControl, .chip)

        grid.show = .watched
        await grid.load(using: { api })
        XCTAssertEqual(grid.sortControl, .none); XCTAssertNil(grid.shownTotal)
    }

    @MainActor
    func testTheGridReadsPastEmptyPagesBeforeItCallsAListEmpty() async throws {
        SharedBrowseHTTP.respond = { request in
            switch self.queryItems(request)["cursor"] {
            case nil: return (200, self.pageReply([], ["next_cursor": "c1"]))
            case "c1": return (200, self.pageReply([], ["next_cursor": "c2"]))
            default: return (200, self.pageReply(try self.wireTitles(1...1)))
            }
        }
        let api = try client()
        let grid = SharedLibraryGridState(library: row(first), parent: nil)
        grid.show = .unwatched
        XCTAssertTrue(grid.pending)
        await grid.load(using: { api })
        XCTAssertEqual(SharedBrowseHTTP.requests.count, 3); XCTAssertEqual(grid.items.count, 1); XCTAssertFalse(grid.pending)

        SharedBrowseHTTP.respond = { request in
            (200, self.pageReply([], self.queryItems(request)["cursor"] == nil ? ["next_cursor": "c1"] : [:]))
        }
        await grid.reload()
        XCTAssertEqual(SharedBrowseHTTP.requests.count, 5); XCTAssertTrue(grid.items.isEmpty); XCTAssertFalse(grid.pending)
        XCTAssertNil(grid.failure)
    }

    @MainActor
    func testAnOlderServersOneOrderIsSaidAndSeasonsOfferNeither() async throws {
        SharedBrowseHTTP.respond = { _ in (200, self.pageReply(try self.wireTitles(1...1), ["sorts": ["title"]])) }
        let api = try client()
        let older = SharedLibraryGridState(library: row(first), parent: nil)
        await older.load(using: { api })
        XCTAssertEqual(older.sortControl, .text)

        let seasons = SharedLibraryGridState(library: row(first), parent: first.reference("5"))
        seasons.sort = .year; seasons.show = .watched
        await seasons.load(using: { api })
        XCTAssertEqual(queryItems(SharedBrowseHTTP.requests.last!), ["q": "", "limit": "60"])
        XCTAssertEqual(seasons.sortControl, .none); XCTAssertFalse(seasons.choosable)
    }

    @MainActor
    func testAServerThatDoesNotAnswerIsToldApartAndCanBeTriedAgain() async throws {
        SharedBrowseHTTP.respond = { _ in (503, ["code": "sharing_source_unavailable", "message": "Source unavailable"]) }
        let api = try client()
        let grid = SharedLibraryGridState(library: row(first), parent: nil)
        await grid.load(using: { api })
        XCTAssertEqual(grid.failure?.unreachable, true); XCTAssertFalse(grid.pending)
        SharedBrowseHTTP.respond = { _ in (200, self.pageReply(try self.wireTitles(1...2))) }
        await grid.retry()
        XCTAssertNil(grid.failure); XCTAssertEqual(grid.items.count, 2)
    }
}
