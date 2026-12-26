import SwiftUI
import UIKit

// The picture over the seek bar while a viewer scrubs
// (docs/server/SCRUB-PREVIEWS.md). The server says which tile belongs to a
// position; this file loads that tile's sheet and draws it above the knob.

/// `GET …/files/{id}/scrub-previews`.
struct ScrubManifest: Decodable, Equatable {
    let generation: String
    let intervalMs: Int
    let tileWidth: Int
    let tileHeight: Int
    let columns: Int
    let rows: Int
    let tileCount: Int
    let readyTiles: Int

    struct Cell: Equatable {
        let sheet: Int
        let column: Int
        let row: Int
    }

    /// There are tiles, and the numbers make sense to draw from.
    var isUsable: Bool {
        generation.range(of: "^[0-9a-f]{16}$", options: .regularExpression) != nil
            && intervalMs > 0 && (1...4096).contains(tileWidth) && (1...4096).contains(tileHeight)
            && (1...16).contains(columns) && (1...16).contains(rows)
            && readyTiles > 0 && readyTiles <= tileCount && tileCount <= 100_000
    }

    /// Where the tile of a position is, or nil when none has been made.
    func cell(atMs position: Int) -> Cell? {
        guard isUsable, position >= 0 else { return nil }
        let tile = min(position / intervalMs, tileCount - 1)
        guard tile < readyTiles else { return nil }
        let onSheet = tile % (columns * rows)
        return Cell(sheet: tile / (columns * rows), column: onSheet % columns, row: onSheet / columns)
    }
}

/// The tiles of the file being played. A seek never waits for it: the time is
/// shown at once, and a picture joins it when its sheet is here. One sheet is
/// loaded at a time, for the place the viewer is at by then.
@MainActor
final class ScrubPreviews: ObservableObject {
    struct Source {
        let key: String
        let manifest: () async throws -> ScrubManifest
        let sheet: (_ generation: String, _ index: Int) async throws -> Data
    }

    /// A decoded sheet is about 6 MB.
    static let sheetsKept = 4
    static let retryAfter: TimeInterval = 10
    /// An unfinished set grows while the server works on it.
    static let refreshAfter: TimeInterval = 15

    @Published private(set) var manifest: ScrubManifest?
    @Published private(set) var sheets: [Int: UIImage] = [:]
    private var source: Source?
    private var recent: [Int] = []
    private var failedAt: [Int: Date] = [:]
    private var askedAt = Date.distantPast
    private var wanted: Int?
    private var asking: Task<Void, Never>?
    private var loading: Task<Void, Never>?
    private let now: () -> Date

    init(now: @escaping () -> Date = Date.init) { self.now = now }

    /// Ask what the server has for this file. Asking also tells the server
    /// that somebody is watching it.
    func open(_ source: Source) {
        if self.source?.key != source.key { close() }
        self.source = source
        refresh()
    }

    func close() {
        asking?.cancel()
        loading?.cancel()
        (asking, loading, source, manifest, wanted) = (nil, nil, nil, nil, nil)
        (sheets, recent, failedAt, askedAt) = ([:], [], [:], .distantPast)
    }

    private func refresh() {
        guard let source, asking == nil, now().timeIntervalSince(askedAt) >= Self.refreshAfter else { return }
        if let manifest, manifest.readyTiles >= manifest.tileCount { return }
        askedAt = now()
        asking = Task { [weak self] in
            let answer = try? await source.manifest()
            guard let self, !Task.isCancelled else { return }
            self.asking = nil
            guard let answer, answer.isUsable else { return }
            // Another revision or recipe: the sheets held belong to the old one.
            if let old = self.manifest, old.generation != answer.generation {
                (self.sheets, self.recent, self.failedAt) = ([:], [], [:])
            }
            self.manifest = answer
        }
    }

    /// The viewer is considering this position; nil when they stopped.
    func consider(_ position: Int?) {
        guard let position else { wanted = nil; return }
        refresh()
        wanted = manifest?.cell(atMs: position)?.sheet
        load()
    }

    private func load() {
        guard let source, let manifest, let index = wanted, loading == nil else { return }
        if sheets[index] != nil {
            recent.removeAll { $0 == index }
            recent.append(index)
            return
        }
        if let failed = failedAt[index], now().timeIntervalSince(failed) < Self.retryAfter { return }
        loading = Task { [weak self] in
            let data = try? await source.sheet(manifest.generation, index)
            // Decoded off the main thread, so a new sheet never drops a frame.
            let image = await data.flatMap(UIImage.init(data:))?.byPreparingForDisplay()
            guard let self, !Task.isCancelled else { return }
            self.loading = nil
            if let image, self.manifest?.generation == manifest.generation {
                self.sheets[index] = image
                self.recent.append(index)
                if self.recent.count > Self.sheetsKept { self.sheets[self.recent.removeFirst()] = nil }
            } else {
                self.failedAt[index] = self.now()
            }
            self.load()
        }
    }
}

extension ScrubPreviews.Source {
    /// Tiles of a Local or Shared file, read as the signed-in viewer.
    init(model: AppModel, context: PlaybackFileContext) {
        self.init(key: context.sourceKey,
                  manifest: { try await model.scrubManifest(context: context) },
                  sheet: { try await model.scrubSheet(context: context, generation: $0, index: $1) })
    }
}

/// The picture and time above a scrub position. Fills its timeline as an
/// overlay and takes no part in layout, focus or touches.
struct ScrubPreviewTip: View {
    @ObservedObject var previews: ScrubPreviews
    let positionMs: Int
    let durationMs: Int
    /// The knob's centre stops this far short of each end of the bar.
    var knobInset: CGFloat = 0

    #if os(tvOS)
    static let box = CGSize(width: 426, height: 240)
    static let gap: CGFloat = 18
    #else
    static let box = CGSize(width: 192, height: 120)
    static let gap: CGFloat = 8
    #endif

    /// A tile at its own shape, as large as the box allows.
    static func size(of manifest: ScrubManifest) -> CGSize {
        let scale = min(box.width / CGFloat(manifest.tileWidth), box.height / CGFloat(manifest.tileHeight))
        return CGSize(width: (CGFloat(manifest.tileWidth) * scale).rounded(),
                      height: (CGFloat(manifest.tileHeight) * scale).rounded())
    }

    /// Over the knob, and kept over the bar at both ends when the bar has room.
    static func centre(fraction: Double, bar: CGFloat, inset: CGFloat, width: CGFloat) -> CGFloat {
        let knob = inset + min(max(fraction, 0), 1) * max(bar - 2 * inset, 0)
        guard bar > width else { return bar / 2 }
        return min(max(knob, width / 2), bar - width / 2)
    }

    var body: some View {
        GeometryReader { bar in
            let cell = previews.manifest?.cell(atMs: positionMs)
            let sheet = cell.flatMap { previews.sheets[$0.sheet] }
            let tile = previews.manifest.map(Self.size(of:)) ?? .zero
            VStack(spacing: 6) {
                if let sheet, let cell, let manifest = previews.manifest {
                    Image(uiImage: sheet)
                        .resizable()
                        .frame(width: tile.width * CGFloat(manifest.columns),
                               height: tile.height * CGFloat(manifest.rows))
                        .offset(x: -tile.width * CGFloat(cell.column), y: -tile.height * CGFloat(cell.row))
                        .frame(width: tile.width, height: tile.height, alignment: .topLeading)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(.white.opacity(0.35), lineWidth: 1))
                        .shadow(color: .black.opacity(0.5), radius: 10, y: 4)
                }
                Text(formatTime(positionMs))
                    .font(.system(.caption, design: .monospaced).weight(.semibold))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(Color(white: 0.1).opacity(0.94), in: Capsule())
            }
            .fixedSize()
            .frame(width: 0, height: 0, alignment: .bottom)
            .position(x: Self.centre(fraction: durationMs > 0 ? Double(positionMs) / Double(durationMs) : 0,
                                     bar: bar.size.width, inset: knobInset,
                                     width: sheet == nil ? 0 : tile.width),
                      y: -Self.gap)
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
        .onAppear { previews.consider(positionMs) }
        .onChange(of: positionMs) { _, position in previews.consider(position) }
        // The set may arrive while the viewer is holding still.
        .onChange(of: previews.manifest) { _, _ in previews.consider(positionMs) }
        .onDisappear { previews.consider(nil) }
    }
}
