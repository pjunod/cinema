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

    static func measure(_ pixels: CVPixelBuffer, aspect: CGFloat) -> CGFloat {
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
        default: return 0
        }
        let w = CVPixelBufferGetWidth(pixels)
        let h = CVPixelBufferGetHeight(pixels)
        let display = CVImageBufferGetDisplaySize(pixels)
        guard w >= 128, h >= 128, display.height > 0,
              abs(display.width / display.height - aspect) < 0.01,
              CVImageBufferGetCleanRect(pixels) == CGRect(x: 0, y: 0, width: w, height: h),
              CVPixelBufferLockBaseAddress(pixels, .readOnly) == kCVReturnSuccess else { return 0 }
        defer { CVPixelBufferUnlockBaseAddress(pixels, .readOnly) }
        guard let base = bgra ? CVPixelBufferGetBaseAddress(pixels) : CVPixelBufferGetBaseAddressOfPlane(pixels, 0) else { return 0 }
        let pitch = bgra ? CVPixelBufferGetBytesPerRow(pixels) : CVPixelBufferGetBytesPerRowOfPlane(pixels, 0)
        let step = max(1, h / 192)
        // At most 96 rows per edge, 32 probes per row. The upper byte of
        // little-endian high-aligned 10-bit luma is on the same 8-bit scale.
        func edge(fromBottom: Bool) -> Int {
            for distance in stride(from: 0, through: h / 4, by: step) {
                let y = fromBottom ? h - 1 - distance : distance
                let row = base.advanced(by: y * pitch).assumingMemoryBound(to: UInt8.self)
                var bright = 0
                var dark = true
                for column in 0..<32 {
                    let offset = (2 * column + 1) * w / 64 * strideX
                    if bgra {
                        // AVPlayer can deliver PQ as packed RGB. Require opaque
                        // pixels and a clear transition across all three channels.
                        guard row[offset + 3] == 255 else { return 0 }
                        let b = row[offset], g = row[offset + 1], r = row[offset + 2]
                        if max(b, g, r) > 3 { dark = false }
                        if min(b, g, r) > 18 { bright += 1 }
                    } else {
                        let sample = row[offset + strideX - 1]
                        if sample > black + 3 { dark = false }
                        if sample > black + 18 { bright += 1 }
                    }
                }
                if !dark { return bright >= 8 ? distance : 0 }
            }
            return 0
        }
        let lower = edge(fromBottom: true)
        guard lower >= h / 24 else { return 0 }
        let upper = edge(fromBottom: false)
        guard abs(lower - upper) <= step else { return 0 }
        return CGFloat(min(lower, upper) - step) / CGFloat(h)
    }
}

/// Own a separate output while literal captions are scheduled. Pulling the
/// controller's seek output here would consume its new-frame indication.
@MainActor
final class CaptionBarMonitor: NSObject, AVPlayerItemOutputPullDelegate {
    private weak var item: AVPlayerItem?
    private weak var surface: PlayerSurfaceView?
    private lazy var output = AVPlayerItemVideoOutput(pixelBufferAttributes: nil)
    private var link: CADisplayLink?
    private var bars = CaptionBars()
    private var lastFrameTime: Double?
    private var lastAcquisition = 0.0
    private var lastRect = CGRect.zero
    private var pending: Task<Void, Never>?

    func bind(_ item: AVPlayerItem?, surface: PlayerSurfaceView) {
        guard self.item !== item || (item == nil && link != nil) else { return }
        if link != nil { stop() }
        guard let item else { return }
        self.item = item
        self.surface = surface
        output.setDelegate(self, queue: .main)
        item.add(output)
        lastAcquisition = CACurrentMediaTime()
        let link = CADisplayLink(target: self, selector: #selector(sample))
        link.add(to: .main, forMode: .common)
        self.link = link
        NotificationCenter.default.addObserver(self, selector: #selector(jumped(_:)),
                                               name: AVPlayerItem.timeJumpedNotification, object: item)
    }

    private func stop() {
        link?.invalidate()
        link = nil
        NotificationCenter.default.removeObserver(self)
        output.setDelegate(nil, queue: nil)
        if let item { item.remove(output) }
        reset()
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

    private func reset() {
        pending?.cancel()
        pending = nil
        lastFrameTime = nil
        bars = CaptionBars()
        surface?.setCaptionInset(0)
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
        pending = Task { [weak self, weak surface] in
            let fraction = await Self.analyze(pixels, aspect: rect.width / rect.height)
            guard let self, !Task.isCancelled else { return }
            self.pending = nil
            guard let surface, surface.playerLayer.videoRect == rect,
                  surface.playerLayer.player?.currentItem === self.item else { self.reset(); return }
            self.bars.observe(fraction, at: displayTime)
            surface.setCaptionInset(self.bars.inset)
        }
    }

    private nonisolated static func analyze(_ pixels: CVPixelBuffer, aspect: CGFloat) async -> CGFloat {
        CaptionBars.measure(pixels, aspect: aspect)
    }
}
