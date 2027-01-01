import XCTest
@testable import plurx

/// Answers a save of `refused` late and with an error, any other at once.
private final class SlowPreferences: URLProtocol {
    static var refused = ""
    static var saves: [String] = []
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        var body = Data(#"{"language":"eng","mode":"auto"}"#.utf8), status = 200, delay = 0.0
        if request.httpMethod == "PUT" {
            body = request.httpBody ?? request.httpBodyStream.map(Self.read) ?? Data()
            let mode = ((try? JSONSerialization.jsonObject(with: body)) as? [String: Any])?["mode"] as? String ?? ""
            Self.saves.append(mode)
            if mode == Self.refused { status = 500; delay = 0.4; body = Data("{}".utf8) }
        }
        DispatchQueue.global().asyncAfter(deadline: .now() + delay) { [self] in
            client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil,
                                                                  headerFields: ["Content-Type": "application/json"])!, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: body)
            client?.urlProtocolDidFinishLoading(self)
        }
    }
    override func stopLoading() {}
    private static func read(_ stream: InputStream) -> Data {
        stream.open()
        defer { stream.close() }
        var data = Data(), buffer = [UInt8](repeating: 0, count: 1024)
        while case let count = stream.read(&buffer, maxLength: buffer.count), count > 0 { data.append(buffer, count: count) }
        return data
    }
}

@MainActor
final class EncoreSubtitleSettingsTests: XCTestCase {
    private static let origin = "https://encore-subtitles.test"

    override func setUp() {
        super.setUp()
        SlowPreferences.saves = []
        SlowPreferences.refused = ""
        Session.shared.setCredentials(origin: Self.origin, token: "fixture-bearer")
    }
    override func tearDown() {
        Session.shared.setCredentials(origin: "", token: nil)
        super.tearDown()
    }

    private func settings() async throws -> (EncoreSubtitleSettings, AppModel) {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [SlowPreferences.self]
        let transport = URLSession(configuration: configuration)
        let store = SettingsStore(defaults: try XCTUnwrap(UserDefaults(suiteName: "EncoreSubtitleSettingsTests")))
        let model = AppModel(startServices: false, settings: store, makeAPI: { _ in PlurxAPI(origin: Self.origin, testTransport: transport) })
        let settings = EncoreSubtitleSettings()
        await settings.load(model)
        XCTAssertEqual(settings.preferences?.mode, "auto", settings.problem ?? "")
        return (settings, model)
    }

    /// The first choice fails after the second was made: the second stands.
    func testALateFailureLeavesTheNewerChoice() async throws {
        SlowPreferences.refused = "always"
        let (settings, model) = try await settings()
        let first = Task { await settings.choose(AISubtitlePreferences(language: "eng", mode: "always"), model: model) }
        await Task.yield()
        let second = Task { await settings.choose(AISubtitlePreferences(language: "eng", mode: "off"), model: model) }
        await first.value
        await second.value
        XCTAssertEqual(settings.preferences?.mode, "off")
        XCTAssertNil(settings.problem)
        XCTAssertEqual(SlowPreferences.saves, ["always", "off"], "One at a time, in the order they were chosen")
    }

    /// A choice that fails goes back to what was last saved, not to a choice
    /// that was never saved.
    func testAFailedChoiceGoesBackToTheSavedOne() async throws {
        let (settings, model) = try await settings()
        await settings.choose(AISubtitlePreferences(language: "eng", mode: "off"), model: model)
        SlowPreferences.refused = "always"
        await settings.choose(AISubtitlePreferences(language: "eng", mode: "always"), model: model)
        XCTAssertEqual(settings.preferences?.mode, "off")
        XCTAssertNotNil(settings.problem)
    }

    /// A choice made while another is being saved goes out against the new
    /// revision, not the one the server has already replaced.
    func testALaterChoiceKeepsItsValuesOnTheNewRevision() {
        func settings(revision: String, download: Bool, quality: String) -> AISubtitleSettings {
            AISubtitleSettings(version: 1, revision: revision, downloadMatch: download, translateText: false, fromAudio: true,
                               aheadOfTime: false, who: "everyone", quality: quality, readiness: nil)
        }
        let merged = settings(revision: "2", download: true, quality: "fast")
            .keepingChoices(of: settings(revision: "1", download: false, quality: "best"))
        XCTAssertEqual(merged.revision, "2")
        XCTAssertFalse(merged.downloadMatch)
        XCTAssertEqual(merged.quality, "best")
        XCTAssertTrue(merged.fromAudio)
    }

    func testTheSavedLanguageIsAlwaysOffered() {
        let offered = EncoreSubtitleSettings.languages(including: "swe")
        XCTAssertTrue(offered.contains { $0.id == "swe" })
        XCTAssertEqual(offered.count, Set(offered.map(\.id)).count)
        XCTAssertEqual(EncoreSubtitleSettings.languages(including: "eng").count, offered.count - 1)
    }
}
