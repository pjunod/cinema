import Foundation
import XCTest
@testable import plurx

#if DEBUG
final class AcceptanceBootstrapTests: XCTestCase {
    func testAcceptanceBootstrapUsesArgumentBearerWithoutChangingVault() throws {
        final class Vault: TokenStoring {
            var value: String? = "saved-session"
            var reads = 0
            var writes = 0
            func read() -> String? { reads += 1; return value }
            func write(_ value: String) -> Bool { writes += 1; self.value = value; return true }
            func clear() { value = nil }
        }
        let name = "acceptance-bootstrap-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let vault = Vault()
        let settings = SettingsStore(defaults: defaults, tokenVault: vault)
        settings.instanceId = "saved-instance"
        let supplied = settings.acceptanceBootstrapCredentials(
            environment: [:], argumentDomain: ["plurx.token": "current-lab-session"])
        XCTAssertEqual(supplied?.token, "current-lab-session")
        XCTAssertEqual(supplied?.instanceId, "saved-instance")
        XCTAssertEqual(vault.value, "saved-session")
        XCTAssertEqual(vault.reads, 0)
        XCTAssertEqual(vault.writes, 0)
        let saved = settings.acceptanceBootstrapCredentials(
            environment: [:], argumentDomain: ["plurx.token": ""])
        XCTAssertEqual(saved?.token, "saved-session")
        XCTAssertEqual(saved?.instanceId, "saved-instance")
        let environment = settings.acceptanceBootstrapCredentials(
            environment: ["PLURX_LAB_BEARER": "lab-session", "PLURX_LAB_INSTANCE_ID": "lab-instance"],
            argumentDomain: ["plurx.token": "ignored-argument"])
        XCTAssertEqual(environment?.token, "lab-session")
        XCTAssertEqual(environment?.instanceId, "lab-instance")
        XCTAssertEqual(vault.reads, 1)
        vault.value = nil
        XCTAssertEqual(settings.acceptanceBootstrapCredentials(
            environment: [:], argumentDomain: ["plurx.token": "second-lab-session"])?.token, "second-lab-session")
        XCTAssertNil(vault.value)
        XCTAssertEqual(vault.writes, 0)
    }
}
#endif
