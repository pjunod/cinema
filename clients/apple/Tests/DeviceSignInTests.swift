import XCTest
@testable import plurx

final class DeviceSignInLinkTests: XCTestCase {
    private let instance = "4f2cfb82-9162-4be0-a8bb-0123456789ab"

    func testPayloadCarriesTheCodeAndServerInTheFragment() {
        let link = DeviceSignInLink(origin: "http://10.42.4.10:32400", code: "K7QM2XRD", server: instance)
        XCTAssertEqual(link.payload, "http://10.42.4.10:32400/#/link-device?code=K7QM2XRD&server=\(instance)")
        XCTAssertEqual(DeviceSignInLink.parse(link.payload), link)
        let secure = DeviceSignInLink(origin: "https://[fd00::1]:8443", code: "K7QM2XRD", server: instance)
        XCTAssertEqual(DeviceSignInLink.parse(secure.payload), secure)
    }

    func testParsingRejectsEverythingElse() {
        for payload in [
            "wifi password",
            "http://media-box:32400",
            "http://media-box:32400/#/link-device?code=K7QM2XRD",
            "http://media-box:32400/#/link-device?server=abc",
            "http://media-box:32400/#/link-device?code=K7QM2XR0&server=abc",
            "http://media-box:32400/#/other?code=K7QM2XRD&server=abc",
            "http://media-box:32400/page#/link-device?code=K7QM2XRD&server=abc",
            "http://user:secret@media-box/#/link-device?code=K7QM2XRD&server=abc",
            "plurx://media-box/#/link-device?code=K7QM2XRD&server=abc"
        ] {
            XCTAssertNil(DeviceSignInLink.parse(payload), payload)
        }
    }

    func testCodesAreNormalizedAndShownInTwoGroups() {
        XCTAssertEqual(DeviceSignInLink.normalizedCode(" k7qm-2x rd\n"), "K7QM2XRD")
        for bad in ["", "K7QM2XR", "K7QM2XRDD", "K7QM2XR0", "K7QM2XR1", "K7QM2XRI", "K7QM2XRO", "K7QM_2XRD"] {
            XCTAssertNil(DeviceSignInLink.normalizedCode(bad), bad)
        }
        XCTAssertEqual(DeviceSignInLink.displayCode("k7qm2xrd"), "K7QM-2XRD")
    }

    func testAScannedSignInCodeOnTheConnectScreenNamesItsServer() {
        XCTAssertEqual(
            ConnectionCode.origin(from: "http://media-box:32400/#/link-device?code=K7QM2XRD&server=\(instance)"),
            "http://media-box:32400"
        )
        XCTAssertEqual(
            ConnectionCode.origin(from: "https://cinema.example/#/link-device?code=K7QM2XRD&server=\(instance)"),
            "https://cinema.example"
        )
    }

    func testAScannedLinkWithNoPortMeansTheWebPort() {
        let link = "/#/link-device?code=K7QM2XRD&server=\(instance)"
        XCTAssertEqual(ConnectionCode.origin(from: "http://media-box" + link), "http://media-box:80")
        XCTAssertEqual(ConnectionCode.origin(from: "https://media-box" + link), "https://media-box")
        XCTAssertEqual(ConnectionCode.origin(from: "http://media-box:32400" + link), "http://media-box:32400")
        // A bare address keeps Cinema's default.
        XCTAssertEqual(ConnectionCode.origin(from: "http://media-box"), "http://media-box:32400")
    }

    func testRefusalsReadAsPlainSentences() {
        let message = DeviceSignInRefusal.message
        XCTAssertTrue(message(APIError.refused(status: 404, code: "sign_in_code_unknown", message: "x", positionMs: nil), .claim)
            .hasPrefix("No device is waiting"))
        XCTAssertTrue(message(APIError.refused(status: 429, code: "sign_in_code_backoff", message: "x", positionMs: nil), .claim)
            .hasPrefix("Too many wrong codes"))
        XCTAssertTrue(message(APIError.http(410), .decide).hasPrefix("That sign-in request expired"))
        XCTAssertTrue(message(APIError.http(404), .decide).hasPrefix("That sign-in request expired"))
        XCTAssertTrue(message(APIError.http(404), .claim).hasPrefix("This server can't"))
    }
}

final class DeviceSignInNearbyWireTests: XCTestCase {
    private func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(type, from: Data(json.utf8))
    }

    func testAStartAsksToBePromptedAndReadsItsNumber() throws {
        let body = try JSONSerialization.jsonObject(with: JSONEncoder().encode(DeviceSignInStartRequest(device: "Apple TV")))
        XCTAssertEqual((body as? [String: Any])?["nearby"] as? Bool, true)
        let start = #"{"id":"r","code":"K7QM-2XRD","secret":"s","expires_in":300,"interval":2"#
        XCTAssertEqual(try decode(DeviceSignInStart.self, start + #","match":47}"#).match, 47)
        XCTAssertNil(try decode(DeviceSignInStart.self, start + "}").match)
    }

    func testTheNearbyListingDecodes() throws {
        let list = try decode(DeviceSignInNearbyList.self,
            #"{"requests":[{"id":"a","device":"Apple TV","expires_in":120,"choices":[12,47,83]}],"poll_after":10}"#)
        XCTAssertEqual(list.requests, [DeviceSignInNearbyRequest(id: "a", device: "Apple TV", expiresIn: 120, choices: [12, 47, 83])])
        XCTAssertEqual(list.pollAfter, 10)
        XCTAssertNil(try decode(DeviceSignInNearbyList.self, #"{"requests":[],"poll_after":null}"#).pollAfter)
    }
}

#if !os(tvOS)
@MainActor
final class DeviceSignInNearbyMuteTests: XCTestCase {
    func testTheQuietLastsTenMinutes() throws {
        let name = "plurx-nearby-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        var date = Date(timeIntervalSince1970: 1_000_000)
        let controller = DeviceSignInNearbyController(defaults: defaults, now: { date })
        XCTAssertEqual(controller.muteRemaining, 0)
        // With nothing on the card there is nothing to turn away.
        controller.notMe()
        XCTAssertEqual(controller.muteRemaining, 0)
        defaults.set(date.timeIntervalSince1970 + 600, forKey: DeviceSignInNearbyController.mutedUntilKey)
        XCTAssertEqual(controller.muteRemaining, 600)
        date += 599
        XCTAssertEqual(controller.muteRemaining, 1)
        // The stamp is the device's, not the screen's.
        XCTAssertEqual(DeviceSignInNearbyController(defaults: defaults, now: { date }).muteRemaining, 1)
        date += 1
        XCTAssertEqual(controller.muteRemaining, 0)
        // A clock set back does not stretch the window.
        date -= 3_600
        XCTAssertEqual(controller.muteRemaining, 0)
    }
}
#endif

@MainActor
final class DeviceSignInAbandonmentTests: XCTestCase {
    private func decline(_ sent: XCTestExpectation) -> DeviceSignInAbandonment.Decline {
        { sent.fulfill() }
    }

    func testClosingAnUnansweredClaimDeclinesItOnce() async {
        let sent = expectation(description: "declined")
        let abandonment = DeviceSignInAbandonment()
        abandonment.claimed(decline: decline(sent))
        abandonment.close()
        abandonment.close()
        await fulfillment(of: [sent], timeout: 2)
    }

    func testAClaimThatAnswersAfterTheSheetClosedIsStillDeclined() async {
        let sent = expectation(description: "declined")
        let abandonment = DeviceSignInAbandonment()
        abandonment.close()
        abandonment.claimed(decline: decline(sent))
        await fulfillment(of: [sent], timeout: 2)
    }

    func testAnAnsweredClaimIsLeftAlone() async {
        let sent = expectation(description: "not declined")
        sent.isInverted = true
        let abandonment = DeviceSignInAbandonment()
        abandonment.claimed(decline: decline(sent))
        abandonment.answering()
        abandonment.close()
        await fulfillment(of: [sent], timeout: 0.2)
    }
}
