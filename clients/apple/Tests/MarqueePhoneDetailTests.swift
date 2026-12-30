#if os(iOS)
import XCTest
import SwiftUI
import UIKit
@testable import plurx

/// Serves one item detail for the Marquee phone page; everything else is 404.
private final class MarqueePhoneDetailHTTP: URLProtocol {
    static var detail: Data?
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let isDetail = request.url?.path.hasSuffix("/items/\(MarqueePhoneDetailTests.itemID)") == true
        let body = isDetail ? (Self.detail ?? Data()) : Data("{}".utf8)
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: isDetail ? 200 : 404,
                                                              httpVersion: nil, headerFields: ["Content-Type": "application/json"])!,
                            cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: body)
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

/// The Marquee iPhone item page keeps what the calm page tells the viewer
/// (regression test for the Marquee phone page dropping the calm page's
/// unavailable-file notice and its `files.first` fallback).
@MainActor
final class MarqueePhoneDetailTests: XCTestCase {
    static let itemID = 4242

    override func setUp() {
        super.setUp()
        Session.shared.setCredentials(origin: "https://marquee-phone.test", token: "fixture-bearer")
    }

    override func tearDown() {
        MarqueePhoneDetailHTTP.detail = nil
        Session.shared.setCredentials(origin: "", token: nil)
        super.tearDown()
    }

    private func encoded(_ detail: ItemDetail) throws -> Data {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        return try encoder.encode(detail)
    }

    /// (a) A movie whose only file is unavailable: the rendered Marquee phone
    /// page shows `DetailView.unavailableFileNotice` where Play would be.
    func testMarqueePhonePageTellsTheViewerTheFileIsUnavailable() throws {
        let suite = "MarqueePhoneDetailTests.\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let detail = ItemDetail(
            item: Item(id: Self.itemID, kind: "movie", title: "Fixture Unavailable Film", year: 2026),
            files: [MediaFile(id: 77, filename: "fixture.mkv", available: false)]
        )
        MarqueePhoneDetailHTTP.detail = try encoded(detail)
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [MarqueePhoneDetailHTTP.self]
        let transport = URLSession(configuration: config)
        let model = AppModel(startServices: false, settings: SettingsStore(defaults: defaults),
                             makeAPI: { _ in PlurxAPI(origin: "https://marquee-phone.test", testTransport: transport) })
        model.phase = .ready
        model.layout = .marquee

        let probe = MarqueeFrameProbe()
        let root = DetailView(itemId: Self.itemID)
            .environmentObject(model)
            .environmentObject(RemoteNavigationCoordinator())
            .environmentObject(RemotePlaybackAdapter())
            .environmentObject(RemoteClientModel())
            .environmentObject(InvitationClientModel())
            .environment(\.horizontalSizeClass, .compact)
            .environment(\.marqueeFrameProbe, probe)
        let controller = UIHostingController(rootView: root)
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = scene.coordinateSpace.bounds
        window.windowLevel = .alert + 1
        window.rootViewController = controller
        window.makeKeyAndVisible()
        defer { window.isHidden = true }

        // Wait for the stubbed detail to load and the page to render.
        let deadline = Date().addingTimeInterval(5)
        while probe.frames()["marquee-file-unavailable"] == nil, Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        }
        let notice = try XCTUnwrap(probe.frames()["marquee-file-unavailable"],
                                   "The Marquee phone page must tell the viewer the file is unavailable")
        XCTAssertGreaterThan(notice.height, 0)
        XCTAssertLessThan(notice.minY, window.bounds.height, "The notice is on the first screen, where Play would be")
        XCTAssertFalse(DetailView.unavailableFileNotice.isEmpty)
    }

    /// (b) Nothing selected and `playbackFile(in:positionMs:)` finds nothing
    /// (an audiobook whose only part is unavailable): the page's file choice
    /// falls back to the first file, as the calm page's does.
    func testMarqueePhoneFileFallsBackToTheFirstFile() {
        let only = MediaFile(id: 31, filename: "part1.m4b", available: false)
        let detail = ItemDetail(item: Item(id: 9, kind: "audiobook", title: "Fixture Audiobook"), files: [only])
        XCTAssertNil(DetailView.playbackFile(in: detail, positionMs: 0), "Precondition: the playback choice finds nothing")
        XCTAssertEqual(DetailView.marqueePhoneFile(in: detail, selectedID: nil)?.id, 31)

        // A selection still wins, and the playback choice comes before the fallback.
        let films = ItemDetail(item: Item(id: 10, kind: "movie", title: "Fixture Film"),
                               files: [MediaFile(id: 1), MediaFile(id: 2)])
        XCTAssertEqual(DetailView.marqueePhoneFile(in: films, selectedID: 2)?.id, 2)
        XCTAssertEqual(DetailView.marqueePhoneFile(in: films, selectedID: nil)?.id, 1)
        XCTAssertNil(DetailView.marqueePhoneFile(in: ItemDetail(item: films.item, files: []), selectedID: nil))
    }
}
#endif
