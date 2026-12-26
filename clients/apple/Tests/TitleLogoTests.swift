import SwiftUI
import UIKit
import XCTest
@testable import plurx

@MainActor
final class TitleLogoTests: XCTestCase {
    private static let darkPage = TitleLogoInk.luminance(red: 14 / 255, green: 15 / 255, blue: 19 / 255)
    private static let lightPage = TitleLogoInk.luminance(red: 247 / 255, green: 248 / 255, blue: 250 / 255)

    /// Vertical bars standing in for lettering, on nothing.
    private func wordmark(_ colors: [UIColor], size: CGSize = CGSize(width: 400, height: 100)) -> UIImage {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        format.opaque = false
        return UIGraphicsImageRenderer(size: size, format: format).image { context in
            let slot = size.width / CGFloat(colors.count)
            for (index, color) in colors.enumerated() {
                color.setFill()
                context.fill(CGRect(x: slot * CGFloat(index), y: 0, width: slot * 0.6, height: size.height))
            }
        }
    }

    private func legible(_ colors: [UIColor]) throws -> (dark: Bool, light: Bool) {
        let ink = try XCTUnwrap(TitleLogoInk(wordmark(colors)))
        return (ink.isLegible(on: Self.darkPage), ink.isLegible(on: Self.lightPage))
    }

    func testALogoIsUsedOnlyWhereItCanBeRead() throws {
        let white = try legible([.white])
        XCTAssertTrue(white.dark)
        XCTAssertFalse(white.light)
        let black = try legible([.black])
        XCTAssertFalse(black.dark)
        XCTAssertTrue(black.light)
        let navy = try legible([UIColor(red: 0.03, green: 0.05, blue: 0.2, alpha: 1)])
        XCTAssertFalse(navy.dark)
        let red = try legible([.red])
        XCTAssertTrue(red.dark)
        XCTAssertTrue(red.light)
    }

    func testMostOfTheInkDecides() throws {
        XCTAssertTrue(try legible([.white, .white, .black]).dark, "a dark detail does not disqualify it")
        XCTAssertFalse(try legible([.black, .black, .black, .white]).dark, "one bright letter does not save it")
    }

    func testFaintGlowIsNotLettering() throws {
        let glowing = try legible([.black, UIColor.white.withAlphaComponent(0.15), UIColor.white.withAlphaComponent(0.15)])
        XCTAssertFalse(glowing.dark)
        XCTAssertNil(TitleLogoInk(wordmark([.clear])), "an empty picture is not a title")
    }

    func testTheItemCarriesAnOptionalLogo() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let with = try decoder.decode(Item.self, from: Data(#"{"id":1,"kind":"movie","title":"A","logo":"/api/v1/images/1-logo-c0.png?v=2"}"#.utf8))
        XCTAssertEqual(with.logo, "/api/v1/images/1-logo-c0.png?v=2")
        let without = try decoder.decode(Item.self, from: Data(#"{"id":1,"kind":"movie","title":"A"}"#.utf8))
        XCTAssertNil(without.logo)
    }

    // MARK: - The view

    private final class Observed { var heights: [CGFloat] = []; var frame = CGRect.zero }

    private func show(logo: String?, artwork: UIImage?, observed: Observed,
                      textSize: DynamicTypeSize = .large) throws -> UIImage {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 360, height: 400)
        window.windowLevel = .alert + 1
        let view = VStack(alignment: .leading, spacing: 0) {
            DetailTitle(title: "Heat", logo: logo, size: TitleLogoSize.compact, load: { path, _ in
                try? await Task.sleep(for: .milliseconds(200))
                guard let artwork, let ink = TitleLogoInk(artwork) else { return nil }
                return TitleLogoArtwork(path: path, image: artwork, ink: ink)
            }) {
                // Green, so a pixel tells the text from a white logo.
                Text("Heat").font(.system(size: 40, weight: .heavy)).foregroundStyle(Color(red: 0, green: 1, blue: 0))
            }
            .background(GeometryReader { geometry in
                Color.clear
                    .onAppear { observed.heights.append(geometry.size.height); observed.frame = geometry.frame(in: .global) }
                    .onChange(of: geometry.size.height) { _, height in observed.heights.append(height) }
            })
            Spacer(minLength: 0)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Color.black)
        .ignoresSafeArea()
        .environment(\.dynamicTypeSize, textSize)
        let controller = UIHostingController(rootView: view)
        controller.overrideUserInterfaceStyle = .dark
        window.rootViewController = controller
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        RunLoop.main.run(until: Date().addingTimeInterval(1.2))
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        return UIGraphicsImageRenderer(bounds: window.bounds, format: format).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
    }

    /// Counts of clearly white and clearly green pixels.
    private func ink(in image: UIImage) throws -> (white: Int, green: Int) {
        let source = try XCTUnwrap(image.cgImage)
        var pixels = [UInt8](repeating: 0, count: source.width * source.height * 4)
        try pixels.withUnsafeMutableBytes { buffer in
            let context = try XCTUnwrap(CGContext(
                data: buffer.baseAddress, width: source.width, height: source.height, bitsPerComponent: 8,
                bytesPerRow: source.width * 4, space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
            context.draw(source, in: CGRect(x: 0, y: 0, width: source.width, height: source.height))
        }
        var white = 0, green = 0
        for offset in stride(from: 0, to: pixels.count, by: 4) where pixels[offset + 1] > 200 {
            if pixels[offset] > 200 && pixels[offset + 2] > 200 { white += 1 }
            else if pixels[offset] < 110 && pixels[offset + 2] < 110 { green += 1 }
        }
        return (white, green)
    }

    func testTheLogoReplacesTheTextWithoutMovingAnything() throws {
        let observed = Observed()
        let drawn = try ink(in: show(logo: "/logo", artwork: wordmark([.white]), observed: observed))
        XCTAssertGreaterThan(drawn.white, 5_000)
        XCTAssertEqual(drawn.green, 0, "the text is hidden behind the logo")
        XCTAssertEqual(Set(observed.heights), [TitleLogoSize.compact.height], "one height from first paint on")
    }

    func testTheTextStaysWhenTheLogoFailsOrCannotBeRead() throws {
        for artwork in [nil, wordmark([.black])] {
            let observed = Observed()
            let drawn = try ink(in: show(logo: "/logo", artwork: artwork, observed: observed))
            XCTAssertGreaterThan(drawn.green, 300)
            XCTAssertEqual(drawn.white, 0)
            XCTAssertEqual(Set(observed.heights).count, 1)
        }
    }

    func testAccessibilityTextSizesKeepTheText() throws {
        for size in [DynamicTypeSize.accessibility1, .accessibility5] {
            let observed = Observed()
            let drawn = try ink(in: show(logo: "/logo", artwork: wordmark([.white]), observed: observed, textSize: size))
            XCTAssertGreaterThan(drawn.green, 300)
            XCTAssertEqual(drawn.white, 0)
            XCTAssertLessThan(observed.frame.width, 200, "no room is kept for a logo")
        }
        let largest = try ink(in: show(logo: "/logo", artwork: wordmark([.white]), observed: Observed(), textSize: .xxxLarge))
        XCTAssertGreaterThan(largest.white, 5_000, "the ordinary sizes still show it")
    }

    func testATitleWithoutALogoIsLaidOutAsItsTextAlone() throws {
        let observed = Observed()
        let drawn = try ink(in: show(logo: nil, artwork: nil, observed: observed))
        XCTAssertGreaterThan(drawn.green, 300)
        XCTAssertLessThan(observed.frame.height, TitleLogoSize.compact.height)
        XCTAssertLessThan(observed.frame.width, 200, "no reserved width")
    }
}
