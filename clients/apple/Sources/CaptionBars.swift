import AVFoundation
import UIKit

/// The Apple playback path has no frame-bound RPU offsets. Infer a lower
/// margin only from paired, sharp transitions in decoded, uncropped frames.
/// Ambiguous or unsupported frames always retain the full displayed raster.
struct CaptionBars {
    private(set) var inset: CGFloat = 0
    private var candidate: CGFloat = 0
    private var since = 0.0
    private var last = -Double.infinity

    mutating func observe(_ fraction: CGFloat, at time: Double) {
        guard time.isFinite, fraction > 0, fraction <= 0.25 else {
            self = CaptionBars()
            return
        }
        // Repeated display ticks for a paused frame give no extra evidence.
        // Discontinuities and smaller margins withdraw placement immediately.
        if time < last || time - last > 0.15 || fraction < candidate || fraction - candidate > 0.01 {
            inset = 0
            candidate = fraction
            since = time
        } else if time - since >= 0.25 {
            inset = candidate
        }
        last = time
    }

    /// Locked luma access to a decoded, uncropped frame whose display aspect
    /// matches `aspect` within 0.01. Nil when the frame cannot be read: an
    /// unsupported pixel format, a clean-rect or aspect mismatch, or too small.
    private struct LumaFrame {
        let base: UnsafeMutableRawPointer
        let pitch: Int, width: Int, height: Int, strideX: Int
        let black: UInt8
        let bgra: Bool

        /// 32 probes across one row: how many are bright (`black + 18`) and
        /// whether all are dark (`black + 3`). Nil for a packed pixel that is
        /// not opaque. The upper byte of little-endian high-aligned 10-bit
        /// luma is on the same 8-bit scale.
        func probes(row y: Int) -> (bright: Int, dark: Bool)? {
            let row = base.advanced(by: y * pitch).assumingMemoryBound(to: UInt8.self)
            var bright = 0
            var dark = true
            for column in 0..<32 {
                let offset = (2 * column + 1) * width / 64 * strideX
                if bgra {
                    // AVPlayer can deliver PQ as packed RGB. Require opaque
                    // pixels and a clear transition across all three channels.
                    guard row[offset + 3] == 255 else { return nil }
                    let b = row[offset], g = row[offset + 1], r = row[offset + 2]
                    if max(b, g, r) > 3 { dark = false }
                    if min(b, g, r) > 18 { bright += 1 }
                } else {
                    let sample = row[offset + strideX - 1]
                    if sample > black + 3 { dark = false }
                    if sample > black + 18 { bright += 1 }
                }
            }
            return (bright, dark)
        }

        static func read<T>(_ pixels: CVPixelBuffer, aspect: CGFloat, _ body: (LumaFrame) -> T) -> T? {
            let black: UInt8
            let format = CVPixelBufferGetPixelFormatType(pixels)
            let bgra = format == kCVPixelFormatType_32BGRA
            let strideX: Int
            switch format {
            case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange: (black, strideX) = (16, 1)
            case kCVPixelFormatType_420YpCbCr8BiPlanarFullRange: (black, strideX) = (0, 1)
            case kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange: (black, strideX) = (16, 2)
            case kCVPixelFormatType_420YpCbCr10BiPlanarFullRange: (black, strideX) = (0, 2)
            case kCVPixelFormatType_32BGRA: (black, strideX) = (0, 4)
            default: return nil
            }
            let w = CVPixelBufferGetWidth(pixels)
            let h = CVPixelBufferGetHeight(pixels)
            let display = CVImageBufferGetDisplaySize(pixels)
            guard w >= 128, h >= 128, display.height > 0,
                  abs(display.width / display.height - aspect) < 0.01,
                  CVImageBufferGetCleanRect(pixels) == CGRect(x: 0, y: 0, width: w, height: h),
                  CVPixelBufferLockBaseAddress(pixels, .readOnly) == kCVReturnSuccess else { return nil }
            defer { CVPixelBufferUnlockBaseAddress(pixels, .readOnly) }
            guard let base = bgra ? CVPixelBufferGetBaseAddress(pixels) : CVPixelBufferGetBaseAddressOfPlane(pixels, 0) else { return nil }
            let pitch = bgra ? CVPixelBufferGetBytesPerRow(pixels) : CVPixelBufferGetBytesPerRowOfPlane(pixels, 0)
            return body(LumaFrame(base: base, pitch: pitch, width: w, height: h, strideX: strideX, black: black, bgra: bgra))
        }
    }

    static func measure(_ pixels: CVPixelBuffer, aspect: CGFloat) -> CGFloat {
        LumaFrame.read(pixels, aspect: aspect) { frame -> CGFloat in
            let h = frame.height
            let step = max(1, h / 192)
            // At most 96 rows per edge, 32 probes per row.
            func edge(fromBottom: Bool) -> Int {
                for distance in stride(from: 0, through: h / 4, by: step) {
                    guard let row = frame.probes(row: fromBottom ? h - 1 - distance : distance) else { return 0 }
                    if !row.dark { return row.bright >= 8 ? distance : 0 }
                }
                return 0
            }
            let lower = edge(fromBottom: true)
            guard lower >= h / 24 else { return 0 }
            let upper = edge(fromBottom: false)
            guard abs(lower - upper) <= step else { return 0 }
            return CGFloat(min(lower, upper) - step) / CGFloat(h)
        } ?? 0
    }

    /// The Level 5 cross-check on one frame (§6.3), against the run's claimed
    /// area. Nil when the frame cannot be read, which is exactly when
    /// `measure` reads nothing from it either; `aspect` is the timeline
    /// frame's (§5). A row is bright by the detector's own rule: at least 8
    /// of 32 probes above `black + 18`.
    static func probe(_ pixels: CVPixelBuffer, aspect: CGFloat,
                      area: DVActiveAreaTimeline.Area?) -> CaptionHintProbe? {
        let result: CaptionHintProbe?? = LumaFrame.read(pixels, aspect: aspect) { frame -> CaptionHintProbe? in
            guard let area, !area.isZero, area.top > 0 || area.bottom > 0 else { return .empty }
            let h = frame.height
            let step = max(1, h / 192)
            // Soft matte edges and small offset errors stay out of the band.
            let margin = Int((Double(h) * 0.01).rounded(.up))
            let reach = Int((Double(h) * 0.05).rounded(.up))
            var probe = CaptionHintProbe.empty
            for (fraction, fromBottom) in [(area.bottom, true), (area.top, false)] where fraction > 0 {
                let band = Int((fraction * Double(h)).rounded())
                for distance in stride(from: 0, to: band - margin, by: step) {
                    guard let row = frame.probes(row: fromBottom ? h - 1 - distance : distance) else { return nil }
                    if row.bright >= 8 { probe.pictureInBand = true; break }
                }
                for distance in stride(from: band, to: min(h / 2, band + reach), by: step) {
                    guard let row = frame.probes(row: fromBottom ? h - 1 - distance : distance) else { return nil }
                    if row.bright >= 8 { probe.pictureAtEdge = true; break }
                }
            }
            return probe
        }
        return result ?? nil
    }
}

/// Own a separate output while literal captions are scheduled. Pulling the
/// controller's seek output here would consume its new-frame indication.
///
/// The single arbiter of generated caption placement. Besides the detector it
/// owns the item's Level 5 timeline, its trust state and the cross-check
/// (docs/clients/DV-LEVEL5-CAPTION-HINT.md §6.1): the hint's run boundaries
/// are scheduled on the synchronized caption layer only while the picture
/// confirms them, and the detector never stops.
@MainActor
final class CaptionBarMonitor: NSObject, AVPlayerItemOutputPullDelegate {
    private weak var item: AVPlayerItem?
    private weak var surface: PlayerSurfaceView?
    /// The analysis output asks AVFoundation for formats the CPU luma reader
    /// supports. Keep wide color enabled so the negotiated buffer can carry PQ.
    static let analysisOutputSettings: [String: any Sendable] = [
        kCVPixelBufferPixelFormatTypeKey as String: [
            kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
            kCVPixelFormatType_420YpCbCr10BiPlanarFullRange,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            kCVPixelFormatType_32BGRA,
        ],
        AVVideoAllowWideColorKey: true,
    ]

    private lazy var output = AVPlayerItemVideoOutput(outputSettings: Self.analysisOutputSettings)
    private var link: CADisplayLink?
    private var bars = CaptionBars()
    private var lastFrameTime: Double?
    private var lastAcquisition = 0.0
    private var lastRect = CGRect.zero
    private var pending: Task<Void, Never>?
    private var timeline: DVActiveAreaTimeline?
    private var baseMs = 0
    private var hint: CaptionHintSource?
    private var load: Task<Void, Never>?
    private var trust = CaptionHintTrust()
    /// Confirmation is earned per item and per (file, generation): a rebind
    /// of the same item to the same timeline keeps it, anything else starts
    /// over. Distrust is kept in the player's cache per (file, generation).
    private weak var trustItem: AVPlayerItem?
    private var trustIdentity: String?

    /// `hint` reads the item's timeline; `baseMs` is the source time at item
    /// zero, without the subtitle offset (§6.1).
    func bind(_ item: AVPlayerItem?, surface: PlayerSurfaceView, hint: CaptionHintSource? = nil, baseMs: Int = 0) {
        guard self.item !== item || (item == nil && link != nil) else {
            if let item, self.baseMs != baseMs || self.hint?.key != hint?.key {
                self.baseMs = baseMs
                trust.restart()
                if self.hint?.key != hint?.key { read(hint, for: item) }
            }
            return
        }
        if link != nil { stop() }
        guard let item else { return }
        self.item = item
        self.surface = surface
        self.baseMs = baseMs
        if trustItem !== item {
            trust = CaptionHintTrust()
            trustItem = item
            trustIdentity = nil
        }
        output.setDelegate(self, queue: .main)
        item.add(output)
        lastAcquisition = CACurrentMediaTime()
        let link = CADisplayLink(target: self, selector: #selector(sample))
        link.add(to: .main, forMode: .common)
        self.link = link
        NotificationCenter.default.addObserver(self, selector: #selector(jumped(_:)),
                                               name: AVPlayerItem.timeJumpedNotification, object: item)
        read(hint, for: item)
    }

    /// Read when the item binds and cancelled with it (§6.4). The player's
    /// cached copy is adopted at once, so a rebind after a seek keeps a
    /// confirmed hint; the request only revalidates it. A typed `404` this
    /// player already received is not asked again.
    private func read(_ hint: CaptionHintSource?, for item: AVPlayerItem) {
        load?.cancel()
        load = nil
        self.hint = hint
        adopt(hint?.cached)
        guard let hint, !hint.knownAbsent else { return }
        load = Task { [weak self, weak item] in
            let outcome = await hint.revalidate()
            guard let self, !Task.isCancelled, let item, self.item === item, self.hint?.key == hint.key else { return }
            self.load = nil
            switch outcome {
            case .keep: break
            case .replace(let timeline): if timeline != self.timeline { self.adopt(timeline) }
            case .drop: self.adopt(nil)
            }
        }
    }

    private func adopt(_ timeline: DVActiveAreaTimeline?) {
        self.timeline = timeline
        if let timeline, let key = hint?.key {
            let identity = key + "\u{0}" + timeline.generation
            if identity != trustIdentity {
                trustIdentity = identity
                if let reason = hint?.cache.distrustReason(key, generation: timeline.generation) {
                    trust = CaptionHintTrust(distrusted: reason)
                } else {
                    trust = CaptionHintTrust()
                }
            }
        }
        applyTrust()
    }

    /// Installs or removes the hint animations to match the trust state and
    /// tells Playback Info.
    private func applyTrust() {
        guard let surface else { return }
        surface.setCaptionHint(trust.installs ? timeline : nil)
        let mode: CaptionPlacementReport.Mode
        var distrust: String?
        switch trust.state {
        case _ where timeline == nil: mode = .detector
        case .distrusted(let reason): mode = .distrusted; distrust = reason
        case .confirmed: mode = .confirmed
        default: mode = .detector
        }
        surface.reportCaptionPlacement(CaptionPlacementReport(mode: mode, malformed: timeline?.malformed ?? 0,
                                                              distrust: distrust))
    }

    private func stop() {
        link?.invalidate()
        link = nil
        NotificationCenter.default.removeObserver(self)
        output.setDelegate(nil, queue: nil)
        if let item { item.remove(output) }
        load?.cancel()
        load = nil
        hint = nil
        timeline = nil
        reset()
        surface?.setCaptionHint(nil)
        surface?.reportCaptionPlacement(nil)
        item = nil
        surface = nil
    }

    nonisolated func outputMediaDataWillChange(_ sender: AVPlayerItemOutput) {
        Task { @MainActor [weak self] in
            self?.lastAcquisition = CACurrentMediaTime()
            self?.link?.isPaused = false
        }
    }

    @objc private nonisolated func jumped(_ notification: Notification) {
        Task { @MainActor [weak self] in self?.reset() }
    }

    /// A seek or a new video rect. The model inset returns to 0 so a stale
    /// detector inset cannot show in an unknown span while the detector
    /// rebuilds its evidence; installed hint animations still cover their
    /// spans (§6.3).
    private func reset() {
        pending?.cancel()
        pending = nil
        lastFrameTime = nil
        bars = CaptionBars()
        trust.restart()
        surface?.setCaptionInsets(.zero)
    }

    @objc private func sample(_ link: CADisplayLink) {
        guard let surface, let item else { stop(); return }
        let rect = surface.playerLayer.videoRect
        guard surface.playerLayer.player?.currentItem === item, !rect.isEmpty else { reset(); return }
        if rect != lastRect {
            reset()
            lastRect = rect
        }
        let time = output.itemTime(forHostTime: link.targetTimestamp)
        guard time.isNumeric else { reset(); return }
        if let lastFrameTime, abs(time.seconds - lastFrameTime) > 0.15 { reset() }
        guard pending == nil else { return }
        guard output.hasNewPixelBuffer(forItemTime: time) else {
            if link.timestamp - lastAcquisition > 0.5 {
                output.requestNotificationOfMediaDataChange(withAdvanceInterval: 0.05)
                link.isPaused = true
            }
            return
        }
        lastAcquisition = link.timestamp
        var stamp = CMTime.invalid
        guard let pixels = output.copyPixelBuffer(forItemTime: time, itemTimeForDisplay: &stamp),
              stamp.isNumeric, abs(stamp.seconds - time.seconds) <= 0.15 else { reset(); return }
        let displayTime = stamp.seconds
        lastFrameTime = displayTime
        let timeline = timeline
        let run = timeline?.run(atItemSeconds: displayTime, baseMs: baseMs)
        let hint = timeline.map { (aspect: $0.aspect, area: run?.area) }
        pending = Task { [weak self, weak surface] in
            let result = await Self.analyze(pixels, aspect: rect.width / rect.height, hint: hint)
            guard let self, !Task.isCancelled else { return }
            self.pending = nil
            guard let surface, surface.playerLayer.videoRect == rect,
                  surface.playerLayer.player?.currentItem === self.item else { self.reset(); return }
            self.observe(fraction: result.fraction, run: run, probe: result.probe,
                         hinted: timeline != nil && timeline?.generation == self.timeline?.generation, at: displayTime)
        }
    }

    /// One analysed frame: the detector first, then the cross-check against
    /// the detector's stable inset.
    private func observe(fraction: CGFloat, run: DVActiveAreaTimeline.Run?, probe: CaptionHintProbe?,
                         hinted: Bool, at time: Double) {
        bars.observe(fraction, at: time)
        surface?.setCaptionInsets(CaptionInsets(uniform: bars.inset))
        guard hinted else { return }
        let before = trust.state
        trust.observe(run: run, probe: probe, detector: bars.inset, at: time)
        guard trust.state != before else { return }
        if case .distrusted(let reason) = trust.state, let hint, let timeline {
            hint.cache.distrust(hint.key, generation: timeline.generation, reason: reason)
            hint.distrusted?(CaptionHintDistrust(key: hint.key, generation: timeline.generation,
                                                 reason: reason, itemSeconds: time))
        }
        applyTrust()
    }

    private nonisolated static func analyze(
        _ pixels: CVPixelBuffer, aspect: CGFloat, hint: (aspect: CGFloat, area: DVActiveAreaTimeline.Area?)?
    ) async -> (fraction: CGFloat, probe: CaptionHintProbe?) {
        let fraction = CaptionBars.measure(pixels, aspect: aspect)
        guard let hint else { return (fraction, nil) }
        return (fraction, CaptionBars.probe(pixels, aspect: hint.aspect, area: hint.area))
    }

    #if DEBUG
    /// Test seam: one analysed frame, as `sample` delivers it.
    func observeForTesting(_ pixels: CVPixelBuffer, aspect: CGFloat, at time: Double) {
        let run = timeline?.run(atItemSeconds: time, baseMs: baseMs)
        let probe = timeline.flatMap { CaptionBars.probe(pixels, aspect: $0.aspect, area: run?.area) }
        observe(fraction: CaptionBars.measure(pixels, aspect: aspect), run: run, probe: probe,
                hinted: timeline != nil, at: time)
    }

    /// Test seam: a timeline as the bind's read would adopt it.
    func adoptForTesting(_ timeline: DVActiveAreaTimeline?) {
        load?.cancel()
        load = nil
        adopt(timeline)
    }

    /// Test seam: the bind's revalidation, awaited.
    func settleForTesting() async { await load?.value }
    var timelineForTesting: DVActiveAreaTimeline? { timeline }

    func resetForTesting() { reset() }
    var trustStateForTesting: CaptionHintTrust.State { trust.state }
    #endif
}
