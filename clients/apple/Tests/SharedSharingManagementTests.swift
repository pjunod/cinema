import Foundation
import XCTest
import UIKit
import SwiftUI
#if os(iOS)
import AVFoundation
#endif
@testable import plurx

private final class SharedManagementHTTP: URLProtocol {
    static var body = Data()
    static var status = 200
    static var requests: [URLRequest] = []
    static var routes: [String: Data] = [:]
    static var beforeResponse: (() -> Void)?
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        Self.requests.append(request); Self.beforeResponse?()
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: Self.status, httpVersion: nil, headerFields: nil)!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Self.routes[request.url!.path] ?? Self.body); client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

final class SharedSharingManagementTests: XCTestCase {
    override func tearDown() { SharedManagementHTTP.routes = [:]; SharedManagementHTTP.requests = []; SharedManagementHTTP.status = 200; SharedManagementHTTP.beforeResponse = nil; Session.shared.setCredentials(origin: "", token: nil) }
    private let uuid = "11111111-1111-4111-8111-111111111111"
    private let server = "22222222-2222-4222-8222-222222222222"
    private let epoch = "33333333-3333-4333-8333-333333333333"
    private let precise: Int64 = 9_007_199_254_740_993
    private func client() throws -> SharedSharingManagementClient {
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        let configuration = URLSessionConfiguration.ephemeral; configuration.protocolClasses = [SharedManagementHTTP.self]
        return try SharedSharingManagementClient(testTransport: URLSession(configuration: configuration))
    }
    private func requestJSON() throws -> [String: SharedPlaybackJSON] {
        let request = SharedManagementHTTP.requests.last!
        var bytes = request.httpBody ?? Data()
        if bytes.isEmpty, let stream = request.httpBodyStream {
            stream.open(); defer { stream.close() }; var buffer = [UInt8](repeating: 0, count: 4096)
            while true { let count = stream.read(&buffer, maxLength: buffer.count); if count <= 0 { break }; bytes.append(contentsOf: buffer.prefix(count)) }
        }
        return try JSONDecoder().decode([String: SharedPlaybackJSON].self, from: bytes)
    }
    private func exportWire() -> String { """
        {"exports":[{"grant":{"id":"\(uuid)","recipient_server_id":"\(server)","state":"pending","scope_generation":1,"credential_generation":1,"catalogue_generation":1,"mutation_generation":\(precise),"pending_expires_at_ms":1},"recipient_name":"Recipient B","invitation_id":"\(uuid)","claim_id":"\(epoch)","library_ids":["\(precise)"],"pairing_code":"1234567890abcdef"}],"next":null}
        """ }
    private func connectionWire(_ outcome: String?) -> Data {
        let rows = outcome.map { "[{\"ts_fqdn\":\"a.tail1.ts.net\",\"outcome\":\"\($0)\"}]" } ?? "null"
        return Data("{\"network\":[{\"ts_fqdn\":\"a.tail1.ts.net\",\"invite_url\":\"https://login.tailscale.com/admin/invite/code\"}],\"connected\":false,\"acceptance\":\(rows)}".utf8)
    }
    func testOnlyAnExplicitImportAsksCinemaToAcceptAndEachOutcomeKeepsOrDropsItsLink() async throws {
        let client = try client(), invitation = "cinema-connect-v1:AAAA"
        SharedManagementHTTP.body = connectionWire("accepted")
        let accepted = try await client.acceptConnection(invitation)
        XCTAssertEqual(try requestJSON()["accept"], .bool(true)); XCTAssertTrue(accepted.links.isEmpty)
        XCTAssertTrue(accepted.reasons(late: false).isEmpty); XCTAssertEqual(accepted.reasons(late: true).count, 1)
        SharedManagementHTTP.body = connectionWire("unexpected_device")
        let unexpected = try await client.acceptConnection(invitation)
        XCTAssertTrue(unexpected.links.isEmpty); XCTAssertEqual(unexpected.reasons(late: false).count, 1)
        SharedManagementHTTP.body = connectionWire("different_account")
        let refused = try await client.acceptConnection(invitation)
        XCTAssertEqual(refused.links.count, 1)
        XCTAssertTrue(try XCTUnwrap(refused.reasons(late: false).first).contains("different Tailscale account"))
        SharedManagementHTTP.body = connectionWire(nil)
        let probed = try await client.connection(invitation, probe: true)
        XCTAssertNil(try requestJSON()["accept"]); XCTAssertEqual(probed.links.count, 1); XCTAssertTrue(probed.reasons(late: true).isEmpty)
    }
    func testAServerThatPredatesAcceptanceIsAskedAgainWithoutIt() async throws {
        let client = try client()
        SharedManagementHTTP.status = 400; SharedManagementHTTP.body = Data("{\"code\":\"sharing_invalid_request\",\"message\":\"Invalid\"}".utf8)
        SharedManagementHTTP.beforeResponse = { [wire = connectionWire(nil)] in
            if SharedManagementHTTP.requests.count == 2 { SharedManagementHTTP.status = 200; SharedManagementHTTP.body = wire }
        }
        let fallback = try await client.acceptConnection("cinema-connect-v1:AAAA")
        XCTAssertEqual(SharedManagementHTTP.requests.count, 2); XCTAssertNil(try requestJSON()["accept"]); XCTAssertEqual(fallback.links.count, 1)
    }
    func testSavedInvitationQRCodeRoundTripsExactPayload() throws {
        let invitation = "cinema-share-v1:" + String(repeating: "Ab09_-", count: 120)
        let image = try XCTUnwrap(SharedSharingInvitationQR.image(for: invitation))
        let png = try XCTUnwrap(image.pngData())
        XCTAssertEqual(try SharedSharingInvitationQR.decode(png), invitation)
        XCTAssertEqual(image.scale, 1)
        XCTAssertGreaterThan(image.size.width, 256)
    }
    /// `tests/sharing/protocol-cases.json` `invitation_qr`: the QR-only compact form, read from an image and
    /// from a camera payload, restores the exact invitation text; a malformed or oversized one is refused.
    func testScannedCompactQRCodeRestoresTheExactInvitationText() throws {
        let url = try XCTUnwrap(Bundle(for: SharedSharingManagementTests.self).url(forResource: "protocol-cases", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let cases = try XCTUnwrap(fixture["invitation_qr"] as? [String: Any])
        let accepted = try XCTUnwrap(cases["accepted"] as? [[String: Any]]), refused = try XCTUnwrap(cases["refused"] as? [[String: Any]])
        XCTAssertFalse(accepted.isEmpty || refused.isEmpty)
        for row in accepted {
            let compact = try XCTUnwrap(row["qr"] as? String), invitation = try XCTUnwrap(row["invitation"] as? String)
            XCTAssertEqual(try SharedSharingInvitationQR.scanned(compact), invitation)
            XCTAssertEqual(try SharedSharingInvitationQR.scanned(invitation), invitation)
            let filter = CIFilter.qrCodeGenerator(); filter.message = Data(compact.utf8); filter.correctionLevel = "M"
            let code = try XCTUnwrap(filter.outputImage).transformed(by: CGAffineTransform(scaleX: 6, y: 6))
            let framed = code.composited(over: CIImage(color: .white).cropped(to: code.extent.insetBy(dx: -24, dy: -24)))
            let image = try XCTUnwrap(CIContext().createCGImage(framed, from: framed.extent))
            XCTAssertEqual(try SharedSharingInvitationQR.decode(XCTUnwrap(UIImage(cgImage: image).pngData())), invitation)
            // Only a scan reads the compact form: the text path stays v1.
            XCTAssertThrowsError(try SharedSharingInvitationQR.invitation(compact))
        }
        for row in refused { XCTAssertThrowsError(try SharedSharingInvitationQR.scanned(XCTUnwrap(row["qr"] as? String)), "\(row["id"] ?? "")") }
        let small = try XCTUnwrap(accepted[0]["qr"] as? String), parts = small.split(separator: "\n")
        func sized(_ bytes: Int) -> String { parts[0].dropLast() + String(repeating: " ", count: bytes - small.utf8.count) + "}\n" + parts[1] }
        XCTAssertNoThrow(try SharedSharingInvitationQR.scanned(sized(SharedSharingInvitationQR.maximumQRBytes)))
        XCTAssertThrowsError(try SharedSharingInvitationQR.scanned(sized(SharedSharingInvitationQR.maximumQRBytes + 1)))
    }
    /// `invitation_qr.packed`: the small code a server's text draws, read back from the finished image with the
    /// Cinema icon on it. A scan restores the invitation text; anything malformed is refused.
    func testPackedQRCodeWithTheCinemaIconRestoresTheInvitationText() throws {
        let url = try XCTUnwrap(Bundle(for: SharedSharingManagementTests.self).url(forResource: "protocol-cases", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let cases = try XCTUnwrap((fixture["invitation_qr"] as? [String: Any])?["packed"] as? [String: Any])
        let accepted = try XCTUnwrap(cases["accepted"] as? [[String: Any]]), refused = try XCTUnwrap(cases["refused"] as? [[String: Any]])
        XCTAssertFalse(accepted.isEmpty || refused.isEmpty)
        for row in accepted {
            let packed = try XCTUnwrap(row["qr"] as? String), scanned = try XCTUnwrap(row["scanned"] as? String)
            XCTAssertEqual(try SharedSharingInvitationQR.scanned(packed), scanned)
            let image = try XCTUnwrap(SharedSharingInvitationQR.image(for: packed))
            XCTAssertEqual(try SharedSharingInvitationQR.decode(XCTUnwrap(image.pngData())), scanned)
            if row["id"] as? String == "four-nodes" { XCTAssertEqual(image.size.width, CGFloat(101 * 12)) }
            XCTAssertThrowsError(try SharedSharingInvitationQR.invitation(packed))
        }
        for row in refused {
            let packed = try XCTUnwrap(row["qr"] as? String)
            XCTAssertThrowsError(try SharedSharingInvitationQR.scanned(packed), "\(row["id"] ?? "")")
            XCTAssertNil(SharedSharingInvitationQR.image(for: packed))
        }
        XCTAssertEqual(QRCodeImage.iconModules(93), 19)
    }
    func testThePackedCodeBelongsOnlyToTheInvitationItCameWith() throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        let draft = SharedSharingSecretDraft(); defer { draft.leave() }
        draft.edit(invitation: "cinema-share-v1:one", packedQR: "CINEMA2:A")
        XCTAssertEqual(draft.snapshot()?.packedQR, "CINEMA2:A")
        draft.edit(pairingCode: "0123456789abcdef"); XCTAssertEqual(draft.snapshot()?.packedQR, "CINEMA2:A")
        draft.edit(invitation: "cinema-share-v1:two"); XCTAssertNil(try XCTUnwrap(draft.snapshot()).packedQR)
        draft.edit(invitation: "cinema-share-v1:one", packedQR: "CINEMA2:A")
        XCTAssertTrue(draft.acceptInvitation("cinema-share-v1:three", ifRevision: try XCTUnwrap(draft.snapshot()).revision))
        XCTAssertNil(try XCTUnwrap(draft.snapshot()).packedQR)
    }
    #if os(iOS)
    @MainActor
    func testTheScannerRetriesACameraThatRefusesToStartAtFirst() async {
        struct Busy: Error {}
        var tries = 0
        let late = await QRCodeScannerStart.run(attempts: 5, pause: .zero) { tries += 1; if tries < 3 { throw Busy() }; return true }
        XCTAssertTrue(late); XCTAssertEqual(tries, 3)
        tries = 0
        let never = await QRCodeScannerStart.run(attempts: 5, pause: .zero) { tries += 1; throw Busy() }
        XCTAssertFalse(never); XCTAssertEqual(tries, 5)
        var restarts = QRCodeScannerStart.Restarts()
        XCTAssertEqual((0..<5).filter { _ in restarts.allow() }.count, 3)
        var ended = QRCodeScannerStart.Restarts(); ended.stopped = true
        XCTAssertFalse(ended.allow())
    }
    #endif
    func testInvitationQRRejectsUnrelatedOrAmbiguousImagesAndOversizedPayloads() throws {
        XCTAssertNil(SharedSharingInvitationQR.image(for: "https://example.test/invitation"))
        for whitespace in ["\n", "\r", "\r\n", "\t", " "] {
            XCTAssertThrowsError(try SharedSharingInvitationQR.invitation("cinema-share-v1:abc123" + whitespace))
            XCTAssertNil(SharedSharingInvitationQR.image(for: "cinema-share-v1:abc123" + whitespace))
        }
        for size in [SharedSharingInvitationQR.mediumQRBytes, SharedSharingInvitationQR.mediumQRBytes + 1] {
            let boundary = "cinema-share-v1:" + String(repeating: "a", count: size - 16)
            let png = try XCTUnwrap(SharedSharingInvitationQR.image(for: boundary)?.pngData())
            XCTAssertEqual(try SharedSharingInvitationQR.decode(png), boundary)
        }
        let largest = "cinema-share-v1:" + String(repeating: "a", count: SharedSharingInvitationQR.maximumQRBytes - 16)
        let largestPNG = try XCTUnwrap(SharedSharingInvitationQR.image(for: largest)?.pngData())
        XCTAssertEqual(try SharedSharingInvitationQR.decode(largestPNG), largest)
        XCTAssertNil(SharedSharingInvitationQR.image(for: largest + "a"))
        XCTAssertThrowsError(try SharedSharingInvitationQR.decode(Data("not an image".utf8)))
        XCTAssertThrowsError(try SharedSharingInvitationQR.decode(Data(repeating: 0, count: SharedSharingInvitationQR.maximumImageBytes + 1)))
        let first = try XCTUnwrap(SharedSharingInvitationQR.image(for: "cinema-share-v1:abc123"))
        let second = try XCTUnwrap(SharedSharingInvitationQR.image(for: "cinema-share-v1:def456"))
        let format = UIGraphicsImageRendererFormat(); format.scale = 1
        let composite = UIGraphicsImageRenderer(size: CGSize(width: first.size.width + second.size.width, height: first.size.height), format: format).image { _ in
            first.draw(at: .zero); second.draw(at: CGPoint(x: first.size.width, y: 0))
        }
        XCTAssertThrowsError(try SharedSharingInvitationQR.decode(XCTUnwrap(composite.pngData())))
    }
    func testDelayedQRReadCannotReplaceNewerEditOrRetiredAccountDraft() throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        let draft = SharedSharingSecretDraft()
        let request = try XCTUnwrap(draft.snapshot())
        draft.edit(invitation: "newer text")
        XCTAssertFalse(draft.acceptInvitation("cinema-share-v1:old", ifRevision: request.revision))
        XCTAssertEqual(draft.snapshot()?.invitation, "newer text")
        let current = try XCTUnwrap(draft.snapshot())
        XCTAssertTrue(draft.acceptInvitation("cinema-share-v1:ready", ifRevision: current.revision))
        let accountRequest = try XCTUnwrap(draft.snapshot())
        Session.shared.setCredentials(origin: "https://other.test", token: "other-token")
        XCTAssertFalse(draft.acceptInvitation("cinema-share-v1:late", ifRevision: accountRequest.revision))
        XCTAssertNil(draft.snapshot())
        let left = SharedSharingSecretDraft(); let leaveRequest = try XCTUnwrap(left.snapshot()); left.leave()
        XCTAssertFalse(left.acceptInvitation("cinema-share-v1:late", ifRevision: leaveRequest.revision))
    }
    #if os(iOS)
    @MainActor
    func testInvitationQRScanRequestsFirstCameraPermissionBeforeAvailability() async {
        var events: [String] = []
        let firstUse = await SharedSharingQRCameraPermission.prepare(status: .notDetermined,
            request: { events.append("request"); return true }, isCurrent: { true },
            available: { events.append("available"); return true })
        XCTAssertEqual(firstUse, .ready); XCTAssertEqual(events, ["request", "available"])
        let authorized = await SharedSharingQRCameraPermission.prepare(status: .authorized,
            request: { XCTFail("Already authorized camera must not request again"); return false },
            isCurrent: { true }, available: { true })
        XCTAssertEqual(authorized, .ready)
        for status in [AVAuthorizationStatus.denied, .restricted] {
            let denied = await SharedSharingQRCameraPermission.prepare(status: status,
                request: { XCTFail("Denied camera must not request again"); return true }, isCurrent: { true },
                available: { XCTFail("Denied camera must not consult scanner availability"); return true })
            XCTAssertEqual(denied, .denied)
        }
        let firstDenial = await SharedSharingQRCameraPermission.prepare(status: .notDetermined,
            request: { false }, isCurrent: { true },
            available: { XCTFail("Declined camera must not consult scanner availability"); return true })
        XCTAssertEqual(firstDenial, .denied)
        let unavailable = await SharedSharingQRCameraPermission.prepare(status: .authorized,
            isCurrent: { true }, available: { false })
        XCTAssertEqual(unavailable, .unavailable)
    }
    @MainActor
    func testInvitationQRCameraPermissionDiscardsStaleGrantAndDenial() async throws {
        for allowed in [true, false] {
            for mutation in 0..<4 {
                Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
                let draft = SharedSharingSecretDraft()
                let requested = try XCTUnwrap(draft.snapshot())
                let requestId = UUID(); var currentId = requestId
                let outcome = await SharedSharingQRCameraPermission.prepare(status: .notDetermined,
                    request: {
                        switch mutation {
                        case 0: draft.edit(invitation: "newer text")
                        case 1: draft.leave()
                        case 2: Session.shared.setCredentials(origin: "https://other.test", token: "other-token")
                        default: currentId = UUID()
                        }
                        return allowed
                    }, isCurrent: { currentId == requestId && draft.accepts(requested.revision) },
                    available: { XCTFail("Stale permission result must not present a scanner"); return true })
                XCTAssertNil(outcome)
                draft.leave()
            }
        }
    }
    #endif
    func testActualApprovalAndScopeBodiesPreserveExactIdsAndRequireEnteredCode() async throws {
        let client = try client(); SharedManagementHTTP.body = Data(exportWire().utf8)
        let page = try await client.exports(); let row = page.rows[0]
        XCTAssertEqual(row.grant.mutationGeneration, precise); XCTAssertEqual(row.libraryIds, [String(precise)])
        SharedManagementHTTP.requests = []
        do { try await client.approve(row, enteredCode: ""); XCTFail("approval without entered code") } catch {}
        XCTAssertTrue(SharedManagementHTTP.requests.isEmpty)
        SharedManagementHTTP.body = Data("{\"updated\":true}".utf8)
        try await client.approve(row, enteredCode: "1234567890abcdef")
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.host, "b.test")
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.path, "/api/v1/sharing/exports/\(uuid)/approve")
        let approval = try requestJSON(); XCTAssertEqual(approval["expected_mutation_generation"], .integer(precise)); XCTAssertEqual(approval["pairing_code"], .string("1234567890abcdef"))
        try await client.scope(row, libraries: [String(precise)])
        let scope = try requestJSON(); XCTAssertEqual(scope["library_ids"], .array([.string(String(precise))])); XCTAssertEqual(scope["expected_mutation_generation"], .integer(precise))
        SharedManagementHTTP.requests = []; SharedManagementHTTP.status = 409; SharedManagementHTTP.body = Data("{\"code\":\"sharing_conflict\",\"message\":\"Refresh generation\"}".utf8)
        do { try await client.scope(row, libraries: []); XCTFail("conflict accepted") } catch {}
        XCTAssertEqual(SharedManagementHTTP.requests.count, 1)
    }
    func testEndpointAndAssignmentReadsFailClosedAndMutationBodyIsBounded() async throws {
        let client = try client()
        let endpoint = SharedSharingEndpoint(ipv4: "100.64.1.2", ipv6: "fd7a:115c:a1e0::1", tsFqdn: "cinema.example.ts.net", port: 8443, spkiSha256: String(repeating: "a", count: 64))
        XCTAssertNoThrow(try endpoint.validate())
        XCTAssertThrowsError(try SharedSharingEndpoint(ipv4: "127.0.0.1", ipv6: nil, tsFqdn: endpoint.tsFqdn, port: 8443, spkiSha256: endpoint.spkiSha256).validate())
        let row = SharedSharingImportSummary(id: uuid, sourceServerId: server, catalogueEpoch: epoch, sourceName: "A", claimId: uuid, remoteGrantId: nil, state: "active", assignmentGeneration: precise, lifecycleGeneration: 3, endpointGeneration: 1, observedEndpointRevision: nil, endpoints: [endpoint])
        SharedManagementHTTP.body = Data("{\"state\":\"active\",\"import_id\":\"\(uuid)\",\"server_id\":\"\(server)\",\"catalogue_epoch\":\"\(epoch)\",\"lifecycle_generation\":3,\"expected_assignment_generation\":\(precise),\"assignments\":[{\"library_id\":\"\(precise)\",\"user_ids\":[\(precise)]}]}".utf8)
        let snapshot = try await client.assignments(row)
        XCTAssertEqual(snapshot.assignments[0].userIds, [precise])
        SharedManagementHTTP.body = Data("{\"updated\":true}".utf8)
        try await client.saveAssignments(snapshot, for: row, groups: snapshot.assignments)
        XCTAssertEqual(try requestJSON()["expected_assignment_generation"], .integer(precise))
        SharedManagementHTTP.requests = []
        let oversized = (0..<64).map { SharedSharingAssignmentGroup(libraryId: String($0), userIds: (0..<256).map { precise + Int64($0) }) }
        do { try await client.saveAssignments(snapshot, for: row, groups: oversized); XCTFail("oversized replacement sent") } catch {}
        XCTAssertTrue(SharedManagementHTTP.requests.isEmpty)
        SharedManagementHTTP.beforeResponse = { Session.shared.setCredentials(origin: "https://b.test", token: "replacement") }
        do { _ = try await client.endpoints(); XCTFail("old account response accepted") } catch {}
    }

    /// `tests/sharing/protocol-cases.json` `import_rows`: a row with a null
    /// pairing code is of an import kind the app does not manage, kept
    /// read-only beside the rows it manages; any other row that fails the
    /// Cinema shape still fails the whole list.
    func testImportListKeepsRowsTheAppCannotManageReadOnly() async throws {
        let url = try XCTUnwrap(Bundle(for: SharedSharingManagementTests.self).url(forResource: "protocol-cases", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let rows = try XCTUnwrap((fixture["import_rows"] as? [String: Any])?["rows"] as? [[String: Any]])
        func expected(_ value: String) -> [[String: Any]] { rows.filter { $0["expected"] as? String == value } }
        let managed = expected("managed"), unmanaged = expected("unmanaged"), failing = expected("error")
        XCTAssertFalse(managed.isEmpty || unmanaged.isEmpty || failing.isEmpty)
        XCTAssertTrue(unmanaged.allSatisfy { (($0["row"] as? [String: Any])?["pairing_code"]) is NSNull })
        let client = try client()
        SharedManagementHTTP.body = try JSONSerialization.data(withJSONObject: ["imports": (managed + unmanaged).map { $0["row"]! }])
        let list = try await client.imports()
        func importId(_ row: [String: Any]) -> String? { ((row["row"] as? [String: Any])?["import"] as? [String: Any])?["id"] as? String }
        XCTAssertEqual(list.managed.map(\.id), managed.compactMap(importId))
        XCTAssertEqual(list.unmanaged.count, unmanaged.count)
        for (row, kept) in zip(unmanaged, list.unmanaged) {
            let name = (row["id"] as? String) ?? ""
            XCTAssertEqual(kept.sourceName, row["source_name"] as? String, name)
            XCTAssertEqual(kept.state, row["state"] as? String, name)
            XCTAssertEqual(kept.id, importId(row), name)
        }
        // The managed row still validates exactly as before.
        XCTAssertNoThrow(try list.managed.first?.validate())
        // A Cinema row that fails its shape, or another kind's row without a
        // legible id, fails the list as it always has.
        for row in failing {
            SharedManagementHTTP.body = try JSONSerialization.data(withJSONObject: ["imports": [managed[0]["row"]!, row["row"]!]])
            do { _ = try await client.imports(); XCTFail("\((row["id"] as? String) ?? "") accepted") } catch {}
        }
        // A list whose rows repeat one import is not a list the app can trust.
        let unmanagedRow = try XCTUnwrap(unmanaged.first?["row"])
        SharedManagementHTTP.body = try JSONSerialization.data(withJSONObject: ["imports": [unmanagedRow, unmanagedRow]])
        do { _ = try await client.imports(); XCTFail("duplicate import rows accepted") } catch {}
    }

    func testAdminSourceLibraryReadBindsFullImportAndAcceptsOnlyExplicitEmptyScope() async throws {
        let client = try client()
        let row = SharedSharingImportSummary(id: uuid, sourceServerId: server, catalogueEpoch: epoch, sourceName: "A", claimId: uuid, remoteGrantId: uuid, state: "active", assignmentGeneration: precise, lifecycleGeneration: 3, endpointGeneration: 1, observedEndpointRevision: nil, endpoints: [])
        func wire(_ libraries: String, generation: Int64? = nil) -> String {
            "{\"state\":\"active\",\"import_id\":\"\(uuid)\",\"server_id\":\"\(server)\",\"catalogue_epoch\":\"\(epoch)\",\"lifecycle_generation\":3,\"expected_assignment_generation\":\(generation ?? precise),\"libraries\":\(libraries)}"
        }
        let libraries = "[{\"library_id\":\"\(precise)\",\"name\":\"Source library\",\"kind\":\"movies\",\"anime\":false}]"
        SharedManagementHTTP.body = Data(wire(libraries).utf8)
        let scope = try await client.sourceLibraries(row)
        XCTAssertEqual(scope.libraries[0].libraryId, String(precise))
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.path, "/api/v1/sharing/imports/\(uuid)/libraries")
        let escapedName = String(repeating: "\\u0000", count: 256)
        let maximumScope = "[" + (0..<64).map { "{\"library_id\":\"\($0)\",\"name\":\"\(escapedName)\",\"kind\":\"movies\",\"anime\":false}" }.joined(separator: ",") + "]"
        SharedManagementHTTP.body = Data(wire(maximumScope).utf8)
        let complete = try await client.sourceLibraries(row)
        XCTAssertEqual(complete.libraries.count, 64); XCTAssertEqual(complete.libraries.last?.libraryId, "63")
        SharedManagementHTTP.body = Data(wire("[]").utf8)
        let empty = try await client.sourceLibraries(row); XCTAssertTrue(empty.libraries.isEmpty)
        for corrupt in [wire(libraries, generation: precise + 1), wire(libraries).replacingOccurrences(of: server, with: uuid), wire(libraries).replacingOccurrences(of: "\"library_id\":\"\(precise)\"", with: "\"library_id\":\(precise)"), wire("[" + libraries.dropFirst().dropLast() + "," + libraries.dropFirst().dropLast() + "]")] {
            SharedManagementHTTP.body = Data(corrupt.utf8)
            do { _ = try await client.sourceLibraries(row); XCTFail("unbound/corrupt Source scope accepted") } catch {}
        }
        SharedManagementHTTP.body = Data(wire(libraries.replacingOccurrences(of: "Source library", with: String(repeating: "😀", count: 65))).utf8)
        do { _ = try await client.sourceLibraries(row); XCTFail("Source name byte bound ignored") } catch {}
        SharedManagementHTTP.status = 503; SharedManagementHTTP.body = Data("{}".utf8)
        do { _ = try await client.sourceLibraries(row); XCTFail("offline scope inferred as empty") } catch {}
        SharedManagementHTTP.status = 200; SharedManagementHTTP.body = Data(wire("[]").utf8)
        SharedManagementHTTP.beforeResponse = { Session.shared.setCredentials(origin: "https://b.test", token: "replacement") }
        do { _ = try await client.sourceLibraries(row); XCTFail("old login scope accepted") } catch {}
    }

    func testAssignmentMatrixRetainsOutsideScopeAndMissingViewersUntilExplicitEdit() throws {
        let row = SharedSharingImportSummary(id: uuid, sourceServerId: server, catalogueEpoch: epoch, sourceName: "A", claimId: uuid, remoteGrantId: uuid, state: "active", assignmentGeneration: precise, lifecycleGeneration: 3, endpointGeneration: 1, observedEndpointRevision: nil, endpoints: [])
        let existing = [SharedSharingAssignmentGroup(libraryId: String(precise), userIds: [precise]), SharedSharingAssignmentGroup(libraryId: "7", userIds: [])]
        let snapshot = SharedSharingAssignmentSnapshot(state: "active", importId: uuid, serverId: server, catalogueEpoch: epoch, lifecycleGeneration: 3, expectedAssignmentGeneration: precise, assignments: existing)
        let scope = SharedSharingSourceLibrariesSnapshot(state: "active", importId: uuid, serverId: server, catalogueEpoch: epoch, lifecycleGeneration: 3, expectedAssignmentGeneration: precise, libraries: [SharedSharingSourceLibrary(libraryId: "8", name: "Current", kind: "movies", anime: false)])
        var matrix = try SharedSharingAssignmentMatrix(row: row, assignments: snapshot, scope: scope, viewers: [SharedSharingViewer(id: 1, username: "Current viewer", isAdmin: false)])
        XCTAssertEqual(matrix.groups, existing)
        XCTAssertTrue(matrix.libraries.first { $0.id == String(precise) }!.outsideScope)
        XCTAssertTrue(matrix.viewers.contains { $0.id == precise })
        let requestRevision = matrix.revision
        try matrix.set(library: "8", viewer: 1, enabled: true)
        XCTAssertFalse(matrix.accepts(requestRevision))
        XCTAssertEqual(matrix.groups.prefix(2), existing[...])
        XCTAssertThrowsError(try matrix.set(library: "999", viewer: 1, enabled: true))
        XCTAssertThrowsError(try matrix.removeOutsideScope("8"))
        try matrix.removeOutsideScope(String(precise))
        XCTAssertFalse(matrix.groups.contains { $0.libraryId == String(precise) })
        XCTAssertTrue(matrix.groups.contains { $0.libraryId == "7" && $0.userIds.isEmpty })
    }

    func testEndpointMutationsPreserveExactGenerationsAndRequireExplicitNewPins() async throws {
        let client = try client()
        let endpoint = SharedSharingEndpoint(ipv4: "100.64.1.2", ipv6: nil, tsFqdn: "cinema.example.ts.net", port: 8443, spkiSha256: String(repeating: "a", count: 64))
        SharedManagementHTTP.body = Data("{\"updated\":true}".utf8)
        try await client.saveManifest(expectedRevision: 0, endpoints: [endpoint])
        XCTAssertEqual(SharedManagementHTTP.requests.last?.httpMethod, "PUT")
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.path, "/api/v1/sharing/endpoints")
        XCTAssertEqual(try requestJSON()["expected_revision"], .integer(0))
        try await client.saveManifest(expectedRevision: precise, endpoints: [endpoint])
        XCTAssertEqual(try requestJSON()["expected_revision"], .integer(precise))
        let row = SharedSharingImportSummary(id: uuid, sourceServerId: server, catalogueEpoch: epoch, sourceName: "A", claimId: uuid, remoteGrantId: uuid, state: "active", assignmentGeneration: 1, lifecycleGeneration: 3, endpointGeneration: precise, observedEndpointRevision: nil, endpoints: [endpoint])
        let replacement = SharedSharingEndpoint(ipv4: "100.64.1.3", ipv6: nil, tsFqdn: endpoint.tsFqdn, port: 8443, spkiSha256: String(repeating: "b", count: 64))
        SharedManagementHTTP.requests = []
        do { try await client.saveSourceEndpoints(row, endpoints: [replacement], confirmNewPins: false); XCTFail("new pin implicitly confirmed") } catch {}
        XCTAssertTrue(SharedManagementHTTP.requests.isEmpty)
        try await client.saveSourceEndpoints(row, endpoints: [replacement], confirmNewPins: true)
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.path, "/api/v1/sharing/imports/\(uuid)/endpoints")
        let wire = try requestJSON(); XCTAssertEqual(wire["expected_endpoint_generation"], .integer(precise)); XCTAssertEqual(wire["confirm_new_pins"], .bool(true))
        XCTAssertEqual(wire["endpoints"], .array([.object(["ipv4": .string(replacement.ipv4), "ipv6": .null, "ts_fqdn": .string(endpoint.tsFqdn), "port": .integer(8443), "spki_sha256": .string(replacement.spkiSha256)])]))
        SharedManagementHTTP.requests = []; SharedManagementHTTP.status = 409; SharedManagementHTTP.body = Data("{\"code\":\"sharing_conflict\",\"message\":\"Reload endpoint generation\"}".utf8)
        do { try await client.saveSourceEndpoints(row, endpoints: [endpoint], confirmNewPins: false); XCTFail("stale endpoint save accepted") } catch {}
        XCTAssertEqual(SharedManagementHTTP.requests.count, 1)
        SharedManagementHTTP.status = 200; SharedManagementHTTP.body = Data("{\"updated\":true}".utf8)
        SharedManagementHTTP.beforeResponse = { Session.shared.setCredentials(origin: "https://b.test", token: "replacement") }
        do { try await client.saveManifest(expectedRevision: precise, endpoints: [endpoint]); XCTFail("old account completion accepted") } catch {}
    }
    func testEndpointDraftRejectsPublicTargetsAndMalformedFieldsBeforeAnyRequest() async throws {
        let client = try client()
        let endpoint = SharedSharingEndpoint(ipv4: "100.127.255.254", ipv6: "fd7a:115c:a1e0::1", tsFqdn: "cinema.example.ts.net", port: 65535, spkiSha256: String(repeating: "a", count: 64))
        XCTAssertEqual(try SharedSharingEndpointFields(endpoint).validated(), endpoint)
        var fields = SharedSharingEndpointFields(endpoint); fields.port = "065535"; XCTAssertThrowsError(try fields.validated())
        fields = SharedSharingEndpointFields(endpoint); fields.ipv4 = "100.128.0.0"; XCTAssertThrowsError(try fields.validated())
        fields = SharedSharingEndpointFields(endpoint); fields.ipv6 = "fd00::1"; XCTAssertThrowsError(try fields.validated())
        fields = SharedSharingEndpointFields(endpoint); fields.tsFqdn = "cinema.ts.net"; XCTAssertThrowsError(try fields.validated())
        fields = SharedSharingEndpointFields(endpoint); fields.pin = String(repeating: "A", count: 64); XCTAssertThrowsError(try fields.validated())
        SharedManagementHTTP.requests = []
        for endpoints in [[], [SharedSharingEndpoint(ipv4: "127.0.0.1", ipv6: nil, tsFqdn: endpoint.tsFqdn, port: 8443, spkiSha256: endpoint.spkiSha256)]] {
            do { try await client.saveManifest(expectedRevision: 0, endpoints: endpoints); XCTFail("invalid endpoint mutation sent") } catch {}
        }
        XCTAssertTrue(SharedManagementHTTP.requests.isEmpty)
    }

    func testCurrentManagementAuthorizationRefusalsRetireAllDraftsWithoutChangingSession() async throws {
        let client = try client()
        for status in [401, 403] {
            let first = SharedSharingSecretDraft(); let second = SharedSharingSecretDraft()
            first.edit(invitation: "first-secret"); second.edit(pairingCode: "second-secret")
            let auth = Session.shared.playbackAuthorization
            SharedManagementHTTP.status = status; SharedManagementHTTP.body = status == 403 ? Data(repeating: 32, count: 131_073) : Data("{}".utf8)
            do { _ = try await client.endpoints(); XCTFail("refused authorization accepted") } catch {}
            XCTAssertNil(first.snapshot()); XCTAssertNil(second.snapshot())
            let unchanged = Session.shared.playbackAuthorization
            XCTAssertEqual(unchanged.generation, auth.generation); XCTAssertEqual(unchanged.token, auth.token); XCTAssertEqual(unchanged.origin, auth.origin)
            first.leave(); second.leave()
        }
    }
    func testOldAuthorizationRefusalCannotRetireNewAccountDraftAndLeaveRemovesRegistration() async throws {
        let old = try client(); let oldAuth = Session.shared.playbackAuthorization
        let left = SharedSharingSecretDraft(); left.edit(invitation: "retired-on-leave"); left.leave()
        func drainPresentation() async {
            let drained = expectation(description: "presentation queue drained")
            DispatchQueue.main.async { drained.fulfill() }; await fulfillment(of: [drained], timeout: 2)
        }
        await drainPresentation()
        let notificationLock = NSLock(); var notifications = 0
        let subscription = left.objectWillChange.sink { notificationLock.lock(); notifications += 1; notificationLock.unlock() }
        SharedSharingSecretDraft.retireAuthorization(generation: oldAuth.generation)
        await drainPresentation()
        let count = notificationLock.withLock { notifications }
        XCTAssertEqual(count, 0, "left draft still received registry invalidations"); subscription.cancel()
        var replacement: SharedSharingSecretDraft?
        SharedManagementHTTP.status = 401; SharedManagementHTTP.body = Data("{}".utf8)
        SharedManagementHTTP.beforeResponse = {
            Session.shared.setCredentials(origin: "https://b.test", token: "replacement")
            replacement = SharedSharingSecretDraft(); replacement?.edit(invitation: "new-account-secret")
        }
        do { _ = try await old.endpoints(); XCTFail("old account refusal accepted as current") } catch {}
        XCTAssertNil(left.snapshot()); XCTAssertEqual(replacement?.snapshot()?.invitation, "new-account-secret")
        SharedSharingSecretDraft.retireAuthorization(generation: oldAuth.generation)
        XCTAssertEqual(replacement?.snapshot()?.invitation, "new-account-secret")
        replacement?.leave()
    }

    func testActualInvitationImportRePairRotationAndExplicitDisconnectRoutes() async throws {
        let client = try client(); let token = "cinema-share-v1:Zml4dHVyZQ"
        SharedManagementHTTP.body = Data("{\"id\":\"\(uuid)\",\"invitation\":\"\(token)\",\"expires_at_ms\":1000}".utf8)
        _ = try await client.invite(libraries: [String(precise)], olderRecipient: true)
        XCTAssertEqual(try requestJSON()["older_recipient"], .bool(true))
        _ = try await client.invite(libraries: [String(precise)])
        XCTAssertNil(try requestJSON()["older_recipient"])
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.path, "/api/v1/sharing/invitations")
        XCTAssertEqual(try requestJSON()["library_ids"], .array([.string(String(precise))]))
        let wire = """
        {"import":{"id":"\(uuid)","source_server_id":"\(server)","catalogue_epoch":"\(epoch)","source_name":"Source A","claim_id":"\(uuid)","remote_grant_id":"44444444-4444-4444-8444-444444444444","state":"active","assignment_generation":2,"lifecycle_generation":4,"endpoint_generation":2,"observed_endpoint_revision":null,"endpoints":[{"ipv4":"100.64.1.2","ipv6":null,"ts_fqdn":"cinema.example.ts.net","port":8443,"spki_sha256":"\(String(repeating: "a", count: 64))"}]},"pairing_code":"1234567890abcdef"}
        """
        SharedManagementHTTP.body = Data(wire.utf8)
        let imported = try await client.importSource(invitation: token)
        XCTAssertEqual(try requestJSON()["invitation"], .string(token))
        _ = try await client.rePair(imported.import, invitation: token)
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.path, "/api/v1/sharing/imports/\(uuid)/re-pair")
        XCTAssertEqual(try requestJSON()["expected_lifecycle_generation"], .integer(4))
        _ = try await client.rotate(imported.import)
        XCTAssertEqual(try requestJSON(), [:])
        SharedManagementHTTP.body = Data(wire.replacingOccurrences(of: server, with: "44444444-4444-4444-8444-444444444444").utf8)
        do { _ = try await client.rePair(imported.import, invitation: token); XCTFail("re-pair changed Source identity") } catch {}
        SharedManagementHTTP.requests = []
        SharedManagementHTTP.body = Data("{\"disabled\":true}".utf8); try await client.disconnect(uuid)
        XCTAssertEqual(SharedManagementHTTP.requests.last?.httpMethod, "DELETE")
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.path, "/api/v1/sharing/imports/\(uuid)")
        SharedManagementHTTP.body = Data("{\"revoked\":true}".utf8); try await client.revoke(uuid)
        SharedManagementHTTP.body = Data("{\"cancelled\":true}".utf8); try await client.cancelInvitation(uuid)
        XCTAssertEqual(SharedManagementHTTP.requests.count, 3)
    }
    func testActualAuthorizationChangesNotifyOutsideLockAndRemovalStopsNotifications() {
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        var values: [UInt64] = []
        let observer = Session.shared.observeAuthorizationChanges { generation in
            let read = self.expectation(description: "cross-thread authorization read")
            DispatchQueue.global().async {
                XCTAssertEqual(Session.shared.playbackAuthorization.generation, generation)
                read.fulfill()
            }
            self.wait(for: [read], timeout: 2)
            values.append(generation)
        }
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        XCTAssertTrue(values.isEmpty)
        Session.shared.setCredentials(origin: "https://b.test", token: "new-token")
        XCTAssertEqual(values, [observer.generation + 1])
        Session.shared.removeAuthorizationObserver(observer.id)
        Session.shared.setCredentials(origin: "https://other.test", token: "other-token")
        XCTAssertEqual(values.count, 1)
    }
    func testTransientPairingSecretsRetireOnLogoutLeaveAndRegistrationRace() {
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        let draft = SharedSharingSecretDraft(); draft.edit(invitation: "secret", pairingCode: "1234567890abcdef")
        let revision = draft.snapshot()!.revision
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        XCTAssertTrue(draft.accepts(revision))
        Session.shared.setCredentials(origin: "https://b.test", token: nil)
        XCTAssertNil(draft.snapshot()); XCTAssertFalse(draft.accepts(revision))
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        XCTAssertNil(draft.snapshot())
        let leaving = SharedSharingSecretDraft(); leaving.edit(invitation: "other-secret"); leaving.leave()
        XCTAssertNil(leaving.snapshot())
        let raced = SharedSharingSecretDraft(beforeObserver: { Session.shared.setCredentials(origin: "https://b.test", token: "replacement") })
        XCTAssertNil(raced.snapshot())
        draft.leave(); raced.leave()
    }
    func testOlderAcknowledgementCannotClearNewerPairingEdit() {
        Session.shared.setCredentials(origin: "https://b.test", token: "b-token")
        let draft = SharedSharingSecretDraft(); defer { draft.leave() }
        draft.edit(invitation: "old-secret"); let old = draft.snapshot()!
        draft.edit(invitation: "new-secret"); draft.clear(ifRevision: old.revision)
        XCTAssertEqual(draft.snapshot()?.invitation, "new-secret"); XCTAssertFalse(draft.accepts(old.revision))
        draft.clear(ifRevision: draft.snapshot()!.revision); XCTAssertEqual(draft.snapshot()?.invitation, "")
    }
}

extension SharedSharingManagementTests {
    func testSharingLimitSaveSendsGenerationAndNeverReplaysConflict() async throws {
        let api = try client()
        let scope = SharedLimitScope(id: uuid, source: true)
        SharedManagementHTTP.body = Data(#"{"code":"stale","message":"Reload"}"#.utf8)
        SharedManagementHTTP.status = 409
        do {
            _ = try await api.savePlaybackLimits(.init(maxHeight: 720, allowHdr: false), for: scope, generation: UInt64(precise))
            XCTFail("A stale edit must not replace the latest policy.")
        } catch {
            XCTAssertEqual((error as? APIError)?.httpStatus, 409)
        }
        XCTAssertEqual(SharedManagementHTTP.requests.count, 1)
        let put = try XCTUnwrap(SharedManagementHTTP.requests.first)
        XCTAssertEqual(put.httpMethod, "PUT")
        XCTAssertEqual(put.url?.path, "/api/v1/sharing/exports/\(uuid)/limits")
        let data = try requestJSON()
        XCTAssertEqual(data["generation"], .integer(precise))
        XCTAssertEqual(data["limits"], .object(["max_height": .integer(720), "allow_hdr": .bool(false)]))
    }

    func testSharingLimitClearInheritsAndKeepsGenerationExact() async throws {
        let api = try client()
        let scope = SharedLimitScope(id: uuid, source: false)
        SharedManagementHTTP.body = Data(#"{"limits":null,"effective":{"max_height":1080},"generation":4,"source_limits":"unknown"}"#.utf8)
        let answer = try await api.savePlaybackLimits(nil, for: scope, generation: 3)
        XCTAssertEqual(answer.effective.maxHeight, 1080)
        XCTAssertNil(answer.limits)
        XCTAssertEqual(answer.generation, 4)
        XCTAssertEqual(SharedManagementHTTP.requests.last?.url?.path, "/api/v1/sharing/imports/\(uuid)/limits")
        XCTAssertEqual(try requestJSON(), ["generation": .integer(3), "limits": .null])
        do {
            _ = try await api.playbackLimits(.init(id: "../imports", source: false))
            XCTFail("Non-canonical identifiers cannot enter the management route.")
        } catch { XCTAssertEqual(SharedManagementHTTP.requests.count, 1) }
    }
}

#if DEBUG
extension SharedSharingManagementTests {
    @MainActor func testSharingLimitManagementScreens() async throws {
        guard let path = ProcessInfo.processInfo.environment["SHARED_LIMIT_PROOFS"] else { throw XCTSkip("Simulator screenshots") }
        let folder = URL(fileURLWithPath: path)
        let root = try JSONSerialization.jsonObject(with: Data(contentsOf: folder.appendingPathComponent("limits-fixtures.json"))) as! [String: Any]
        let api = try client()
        var routes = [String: Data]()
        func stub(_ path: String, _ body: Any) throws {
            routes["/api/v1/" + path] = try JSONSerialization.data(withJSONObject: body)
        }
        let libraries = [["id": 1, "name": "Movies", "kind": "movies"], ["id": 2, "name": "TV", "kind": "shows"]] as [[String: Any]]
        try stub("libraries", libraries)
        try stub("sharing/endpoints", ["manifest": NSNull()])
        try stub("sharing/limits", XCTUnwrap(root["defaults"]))
        var exports = [[String: Any]](), imports = [[String: Any]]()
        let people = ["dana", "rob", "maya", "tom", "alex"]
        for (offset, key) in people.enumerated() {
            let name = key.capitalized + "’s Cinema"
            let id = String(offset + 1) + uuid.dropFirst()
            let group = offset < 2 ? "exports" : "imports"
            let samples = try XCTUnwrap(root[group] as? [String: Any])
            try stub("sharing/\(group)/\(id)/limits", XCTUnwrap(samples[key]))
            let code = "1234567890abcdef"
            if offset < 2 {
                let grant: [String: Any] = ["id": id, "recipient_server_id": server, "state": "active", "scope_generation": 1,
                                            "credential_generation": 1, "catalogue_generation": 1, "mutation_generation": 1, "pending_expires_at_ms": 1]
                exports.append(["grant": grant, "recipient_name": name, "invitation_id": uuid, "claim_id": epoch,
                                "library_ids": offset == 0 ? ["1", "2"] : ["1"], "pairing_code": code])
            } else {
                let endpoint: [String: Any] = ["ipv4": "100.64.1.2", "ts_fqdn": "cinema.example.ts.net", "port": 8443,
                                               "spki_sha256": String(repeating: "a", count: 64)]
                let summary: [String: Any] = ["id": id, "source_server_id": server, "catalogue_epoch": epoch, "source_name": name,
                    "claim_id": uuid, "remote_grant_id": epoch, "state": "active", "assignment_generation": 2,
                    "lifecycle_generation": 3, "endpoint_generation": 2, "endpoints": [endpoint]]
                imports.append(["import": summary, "pairing_code": code])
                let source: [String: Any] = ["state": "active", "import_id": id, "server_id": server, "catalogue_epoch": epoch,
                                             "lifecycle_generation": 3, "expected_assignment_generation": 2]
                let movies: [String: Any] = ["library_id": "1", "name": "Movies", "kind": "movies", "anime": false]
                let tv: [String: Any] = ["library_id": "2", "name": "TV", "kind": "shows", "anime": false]
                var titles = source, groups = source
                titles["libraries"] = offset == 2 ? [movies, tv] : [movies]
                groups["assignments"] = [["library_id": "1", "user_ids": Array(1...[3, 1, 2][offset - 2])]]
                try stub("sharing/imports/\(id)/libraries", titles)
                try stub("sharing/imports/\(id)/assignments", groups)
            }
        }
        try stub("sharing/exports", ["exports": exports, "next": NSNull()])
        try stub("sharing/imports", ["imports": imports])
        SharedManagementHTTP.routes = routes
        for style in [UIUserInterfaceStyle.dark, .light] {
            try await captureLimits(SharedLimitSettings(client: api), name: "1", style: style, folder: folder)
            let rob = SharedLimitScope(id: "2" + uuid.dropFirst(), source: true)
            try await captureLimits(SharedSharingManagementView(page: .exports, client: api, expandedScope: rob),
                                    name: "2", style: style, folder: folder)
            try await captureLimits(SharedSharingManagementView(page: .imports, client: api),
                                    name: "3", style: style, folder: folder)
            let tom = SharedLimitScope(id: "4" + uuid.dropFirst(), source: false)
            try await captureLimits(SharedSharingManagementView(page: .imports, client: api, expandedScope: tom),
                                    name: "3-edit", style: style, folder: folder)
        }
        XCTAssertTrue(SharedManagementHTTP.requests.contains { $0.url?.path.hasSuffix("/assignments") == true })
        XCTAssertTrue(SharedManagementHTTP.requests.allSatisfy { $0.httpMethod == "GET" })
    }
}

@MainActor
func captureLimits<Content: View>(_ content: Content, name: String, style: UIUserInterfaceStyle, folder: URL) async throws {
    let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
    let window = UIWindow(windowScene: scene)
    window.windowLevel = .alert + 1
    defer { window.isHidden = true; window.rootViewController = nil }
    #if os(tvOS)
    let device = "atv"
    #else
    let device = UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "ios"
    #endif
    let mode = style == .dark ? "dark" : "light"
    let root = NavigationStack { content }
        .environmentObject(RemoteNavigationCoordinator())
        .tint(Palette.accent)
        .environment(\.colorScheme, style == .dark ? .dark : .light)
    let host = UIHostingController(rootView: root)
    host.overrideUserInterfaceStyle = style
    window.rootViewController = host
    window.makeKeyAndVisible()
    try await Task.sleep(for: .milliseconds(850))
    func capture(_ part: String) throws {
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        try XCTUnwrap(image.pngData()).write(to: folder.appendingPathComponent("\(device)-\(name)\(part)-\(mode).png"))
    }
    try capture("")
    func scroll(_ view: UIView) -> UIScrollView? {
        if let list = view as? UIScrollView, list.contentSize.height > list.bounds.height { return list }
        return view.subviews.lazy.compactMap { scroll($0) }.first
    }
    if let list = scroll(window) {
        let end = list.contentSize.height - list.bounds.height + list.adjustedContentInset.bottom
        var index = 0
        while list.contentOffset.y + 8 < end && index < 5 {
            index += 1
            list.setContentOffset(CGPoint(x: 0, y: min(end, list.contentOffset.y + list.bounds.height * 0.7)), animated: false)
            try await Task.sleep(for: .milliseconds(420))
            try capture("-\(index)")
        }
    }
}
#endif
