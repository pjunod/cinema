import AVKit
import SwiftUI
import UIKit

enum PictureInPictureCommand: Equatable {
    case start
    case stop
    case unavailable
}

struct PictureInPictureControlState: Equatable {
    let isButtonEnabled: Bool
    let command: PictureInPictureCommand
    let messageOnTap: String?
}

/// Owns the system Picture in Picture controller while PlayerView continues to
/// own the transport controls. Using the existing AVPlayerLayer avoids
/// reintroducing AVPlayerViewController's LIVE treatment for growing HLS
/// playlists.
@MainActor
final class PictureInPictureController: NSObject, ObservableObject,
                                        @preconcurrency AVPictureInPictureControllerDelegate {
    #if os(iOS)
    @Published private(set) var isSupported = AVPictureInPictureController.isPictureInPictureSupported()
    #else
    @Published private(set) var isSupported = false
    #endif
    @Published private(set) var isPossible = false
    @Published private(set) var isActive = false
    /// True from `willStart` until the start resolves either way.
    ///
    /// Automatic PiP begins as the app backgrounds, and iOS publishes
    /// `.inactive` before `.background`, so a caller that asks only `isActive`
    /// at the `.inactive` edge gets `false` for a window in which PiP is
    /// genuinely on its way. For Live TV that window was long enough to
    /// release the tuner before the PiP window it was starting for could
    /// appear — killing the one case automatic PiP exists for.
    @Published private(set) var isStarting = false
    @Published private(set) var errorMessage: String?

    private weak var playerLayer: AVPlayerLayer?
    private var controller: AVPictureInPictureController?
    private var possibleObservation: NSKeyValueObservation?
    private var activeObservation: NSKeyValueObservation?
    private var unavailableMessageTask: Task<Void, Never>?

    nonisolated static func command(isActive: Bool, isPossible: Bool) -> PictureInPictureCommand {
        if isActive { return .stop }
        return isPossible ? .start : .unavailable
    }

    /// The rendered control must remain reachable whenever this device supports
    /// PiP. Availability is an outcome of a tap, not permission to disable the
    /// only path that can explain why AVKit cannot start yet. Requiring the
    /// backing controller here also turns a stale published `isPossible` value
    /// after surface teardown into a visible unavailable result instead of a
    /// start message sent through a nil optional.
    nonisolated static func controlState(
        isSupported: Bool,
        isActive: Bool,
        isPossible: Bool,
        hasAttachedController: Bool
    ) -> PictureInPictureControlState {
        guard isSupported else {
            return PictureInPictureControlState(
                isButtonEnabled: false,
                command: .unavailable,
                messageOnTap: nil
            )
        }
        guard hasAttachedController else {
            return PictureInPictureControlState(
                isButtonEnabled: true,
                command: .unavailable,
                messageOnTap: "Picture in Picture isn't ready yet."
            )
        }
        let command = command(isActive: isActive, isPossible: isPossible)
        return PictureInPictureControlState(
            isButtonEnabled: true,
            command: command,
            messageOnTap: command == .unavailable
                ? "Picture in Picture isn't ready yet."
                : nil
        )
    }

    var controlState: PictureInPictureControlState {
        Self.controlState(
            isSupported: isSupported,
            isActive: isActive,
            isPossible: isPossible,
            hasAttachedController: controller != nil
        )
    }

    func attach(to playerLayer: AVPlayerLayer) {
        #if os(iOS)
        // An unsupported device legitimately has no PiP controller. Treat
        // that attached layer as settled too: updateUIView otherwise keeps
        // publishing isSupported=false and starves the initial playback task.
        guard self.playerLayer !== playerLayer else { return }
        detach()
        self.playerLayer = playerLayer
        isSupported = AVPictureInPictureController.isPictureInPictureSupported()
        guard isSupported else { return }

        let source = AVPictureInPictureController.ContentSource(playerLayer: playerLayer)
        let controller = AVPictureInPictureController(contentSource: source)
        controller.delegate = self
        #if os(iOS)
        controller.canStartPictureInPictureAutomaticallyFromInline = true
        #endif
        self.controller = controller

        possibleObservation = controller.observe(\.isPictureInPicturePossible,
                                                 options: [.initial, .new]) { [weak self] controller, _ in
            Task { @MainActor in
                guard let self, self.controller === controller else { return }
                self.isPossible = controller.isPictureInPicturePossible
                if self.isPossible { self.clearErrorMessage() }
            }
        }
        activeObservation = controller.observe(\.isPictureInPictureActive,
                                               options: [.initial, .new]) { [weak self] controller, _ in
            Task { @MainActor in
                guard let self, self.controller === controller else { return }
                self.isActive = controller.isPictureInPictureActive
            }
        }
        #endif
    }

    func allowAutomaticStart(_ allowed: Bool) {
        #if os(iOS)
        controller?.canStartPictureInPictureAutomaticallyFromInline = allowed
        #endif
    }

    func toggle() {
        clearErrorMessage()
        let state = controlState
        switch state.command {
        case .start:
            guard let controller else {
                showUnavailableMessage("Picture in Picture isn't ready yet.")
                return
            }
            controller.startPictureInPicture()
        case .stop:
            guard let controller else {
                showUnavailableMessage("Picture in Picture isn't ready yet.")
                return
            }
            controller.stopPictureInPicture()
        case .unavailable:
            showUnavailableMessage(state.messageOnTap)
        }
    }

    /// A tap while AVKit is not ready is useful feedback, not a playback
    /// failure. Give it the same bounded lifetime as the other nonfatal player
    /// notices so one retry cannot pin the banner and iOS system chrome.
    func showUnavailableMessage(_ message: String?, duration: Duration = .seconds(5)) {
        unavailableMessageTask?.cancel()
        unavailableMessageTask = nil
        errorMessage = message
        guard let message else { return }

        unavailableMessageTask = Task { [weak self] in
            do {
                try await Task.sleep(for: duration)
            } catch {
                return
            }
            guard let self, self.errorMessage == message else { return }
            self.errorMessage = nil
            self.unavailableMessageTask = nil
        }
    }

    /// AVKit's failure callback describes an attempted start, so unlike a
    /// not-yet-ready tap it remains until the player state changes.
    func showPersistentErrorMessage(_ message: String) {
        unavailableMessageTask?.cancel()
        unavailableMessageTask = nil
        errorMessage = message
    }

    private func clearErrorMessage() {
        unavailableMessageTask?.cancel()
        unavailableMessageTask = nil
        errorMessage = nil
    }

    private func stop() {
        if controller?.isPictureInPictureActive == true {
            controller?.stopPictureInPicture()
        }
    }

    func detach(resetPublishedState: Bool = true) {
        stop()
        possibleObservation = nil
        activeObservation = nil
        controller?.delegate = nil
        controller = nil
        playerLayer = nil
        if isStarting { isStarting = false }
        if resetPublishedState {
            if isPossible { isPossible = false }
            if isActive { isActive = false }
        }
    }

    func pictureInPictureControllerWillStartPictureInPicture(
        _ pictureInPictureController: AVPictureInPictureController
    ) {
        isStarting = true
    }

    func pictureInPictureControllerDidStartPictureInPicture(
        _ pictureInPictureController: AVPictureInPictureController
    ) {
        isStarting = false
        isActive = true
        clearErrorMessage()
    }

    func pictureInPictureControllerDidStopPictureInPicture(
        _ pictureInPictureController: AVPictureInPictureController
    ) {
        isStarting = false
        isActive = false
    }

    func pictureInPictureController(
        _ pictureInPictureController: AVPictureInPictureController,
        failedToStartPictureInPictureWithError error: Error
    ) {
        isStarting = false
        isActive = false
        showPersistentErrorMessage(
            "Picture in Picture couldn't start: \(error.localizedDescription)"
        )
    }

    func pictureInPictureController(
        _ pictureInPictureController: AVPictureInPictureController,
        restoreUserInterfaceForPictureInPictureStopWithCompletionHandler completionHandler: @escaping (Bool) -> Void
    ) {
        completionHandler(true)
    }
}

func backingPresentationSize(_ bounds: CGSize, scale: CGFloat) -> CGSize? {
    let size = CGSize(width: bounds.width * scale, height: bounds.height * scale)
    guard size.width >= 1, size.height >= 1, size.width <= 16384, size.height <= 16384 else { return nil }
    return size
}

/// A video-only AVPlayer surface. Unlike SwiftUI's `VideoPlayer`, this view
/// does not install a second transport overlay or participate in the tvOS
/// focus engine; PlayerView remains the sole owner of playback controls.
struct PlayerSurface: UIViewRepresentable {
    let player: AVPlayer
    var stagedPlayer: AVPlayer? = nil
    var surfaceChanged: ((PlayerSurfaceView, Bool) -> Void)? = nil
    let pictureInPicture: PictureInPictureController
    let pgsOverlay: PGSOverlayWindow?
    var captionWindow: CaptionRenderWindow? = nil
    /// The Level 5 timeline route for the playing file; nil leaves generated
    /// captions to the detector alone.
    var captionHint: CaptionHintSource? = nil
    var captionPlacementChanged: ((CaptionPlacementReport?) -> Void)? = nil
    var allowsAutomaticPictureInPicture = true
    let allowsPictureInPicture: Bool
    var presentationTargetChanged: ((Int?, Int?) -> Void)? = nil
    /// The share of the surface's width, from the trailing edge, that a panel
    /// covers. Captions of every kind move clear of it; the picture does not.
    var captionClearance: CGFloat = 0
    /// Actual height of visible Encore controls above the bottom safe area, in points.
    var bottomChromeHeight: CGFloat = 0

    nonisolated static func shouldAllowPictureInPicture(
        isTearingDown: Bool,
        pgsOverlayIsActive: Bool
    ) -> Bool {
        !isTearingDown && !pgsOverlayIsActive
    }

    func makeCoordinator() -> Coordinator {
        Coordinator(pictureInPicture: pictureInPicture)
    }

    func makeUIView(context: Context) -> PlayerSurfaceView {
        let view = PlayerSurfaceView()
        view.presentationTargetChanged = presentationTargetChanged
        view.pictureInPicture = pictureInPicture
        view.playerLayer.player = player
        view.stage(stagedPlayer)
        context.coordinator.surfaceChanged = surfaceChanged
        surfaceChanged?(view, true)
        view.applyPGSOverlay(pgsOverlay, to: player.currentItem)
        view.captionPlacementChanged = captionPlacementChanged
        view.applyCaptionHintSource(captionHint)
        view.applyCaptionWindow(captionWindow, to: player.currentItem)
        view.applyCaptionClearance(captionClearance, bottomChromeHeight: bottomChromeHeight, items: [player.currentItem, stagedPlayer?.currentItem])
        if allowsPictureInPicture {
            context.coordinator.pictureInPicture.attach(to: view.playerLayer)
            pictureInPicture.allowAutomaticStart(allowsAutomaticPictureInPicture)
        }
        return view
    }

    func updateUIView(_ view: PlayerSurfaceView, context: Context) {
        view.presentationTargetChanged = presentationTargetChanged
        view.reportPresentationTarget()
        if view.playerLayer.player !== player {
            view.playerLayer.player = player
        }
        view.stage(stagedPlayer)
        context.coordinator.surfaceChanged = surfaceChanged
        surfaceChanged?(view, true)
        view.applyPGSOverlay(pgsOverlay, to: player.currentItem)
        view.captionPlacementChanged = captionPlacementChanged
        view.applyCaptionHintSource(captionHint)
        view.applyCaptionWindow(captionWindow, to: player.currentItem)
        view.applyCaptionClearance(captionClearance, bottomChromeHeight: bottomChromeHeight, items: [player.currentItem, stagedPlayer?.currentItem])
        if allowsPictureInPicture {
            context.coordinator.pictureInPicture.attach(to: view.playerLayer)
            pictureInPicture.allowAutomaticStart(allowsAutomaticPictureInPicture)
        } else {
            context.coordinator.pictureInPicture.detach()
        }
    }

    static func dismantleUIView(_ view: PlayerSurfaceView, coordinator: Coordinator) {
        // SwiftUI is invalidating its observation graph while this callback
        // runs. Publishing from here violates Swift's exclusivity rules on
        // tvOS, so tear down the AVKit objects without notifying a view that
        // is already being destroyed. A surviving controller is reset by the
        // normal detach at the start of its next attachment.
        coordinator.pictureInPicture.detach(resetPublishedState: false)
        view.applyPGSOverlay(nil, to: nil)
        view.applyCaptionWindow(nil, to: nil)
        view.applyCaptionHintSource(nil)
        view.captionPlacementChanged = nil
        view.playerLayer.player = nil
        view.stage(nil)
        coordinator.surfaceChanged?(view, false)
        coordinator.surfaceChanged = nil
        view.presentationTargetChanged?(nil, nil)
        view.presentationTargetChanged = nil
        #if os(tvOS)
        PlaybackDisplayCriteria.activeManager()?.preferredDisplayCriteria = nil
        #endif
    }

    final class Coordinator {
        let pictureInPicture: PictureInPictureController
        var surfaceChanged: ((PlayerSurfaceView, Bool) -> Void)?

        init(pictureInPicture: PictureInPictureController) {
            self.pictureInPicture = pictureInPicture
        }
    }
}

/// Values read together on the main actor from the active (never staged) layer.
struct LocalVideoEvidence: Equatable {
    var bindingMatches: Bool
    var targetVisible: Bool
    var readyForDisplay: Bool

    static let unavailable = LocalVideoEvidence(
        bindingMatches: false, targetVisible: false, readyForDisplay: false)
    var frameReady: Bool { bindingMatches && targetVisible && readyForDisplay }
}

/// Where captions go while a panel covers the trailing part of the picture.
enum CaptionClearance {
    /// The part of the video rect left visible beside the panel.
    static func region(videoRect: CGRect, bounds: CGRect, clearance: CGFloat) -> CGRect {
        guard clearance > 0, !videoRect.isEmpty else { return videoRect }
        let edge = bounds.minX + bounds.width * (1 - clearance)
        let width = max(0, min(videoRect.maxX, edge) - videoRect.minX)
        return CGRect(x: videoRect.minX, y: videoRect.minY, width: width, height: videoRect.height)
    }

    /// The bitmap-subtitle canvas, scaled to the visible width at the
    /// picture's aspect and kept on the picture's bottom edge.
    static func bitmapFrame(videoRect: CGRect, region: CGRect) -> CGRect {
        guard videoRect.width > 0, videoRect.height > 0 else { return videoRect }
        let scale = min(region.width / videoRect.width, region.height / videoRect.height)
        let width = videoRect.width * scale, height = videoRect.height * scale
        return CGRect(x: region.midX - width / 2, y: region.maxY - height, width: width, height: height)
    }

    /// Leave authored cues alone where the controls fit in the letterbox. On edge-to-edge
    /// video the visible region ends at the top of the controls; the picture keeps its size.
    static func aboveControls(_ rect: CGRect, bottom: CGFloat?) -> CGRect {
        guard let bottom, !rect.isEmpty else { return rect }
        return CGRect(x: rect.minX, y: rect.minY, width: rect.width,
                      height: min(rect.height, max(0, bottom - rect.minY)))
    }

    /// The visible share of the picture's width, 0...1.
    static func visibleFraction(videoRect: CGRect, bounds: CGRect, clearance: CGFloat) -> CGFloat {
        guard clearance > 0, videoRect.width > 0 else { return 1 }
        let visible = region(videoRect: videoRect, bounds: bounds, clearance: clearance)
        return max(0, min(1, visible.width / videoRect.width))
    }

    /// Text style rules that centre AVFoundation's own captions in the
    /// visible share and keep their lines inside it. Empty when nothing is
    /// covered, so the viewer's caption style applies untouched. Never nil:
    /// MediaToolbox reads a nil markup array as an array and crashes
    /// (`CFArrayGetCount(NULL)` in `itemfig_setTextMarkupArray`) the moment
    /// a panel that moved the captions closes.
    static func textStyleRules(visibleFraction: CGFloat, visibleHeight: CGFloat = 1) -> [AVTextStyleRule] {
        guard visibleFraction < 1 || visibleHeight < 1 else { return [] }
        var attributes: [String: Any] = [:]
        if visibleFraction < 1 {
            attributes[kCMTextMarkupAttribute_WritingDirectionSizePercentage as String] = max(10, visibleFraction * 100 - 4)
            attributes[kCMTextMarkupAttribute_TextPositionPercentageRelativeToWritingDirection as String] = visibleFraction * 50
            attributes[kCMTextMarkupAttribute_Alignment as String] = kCMTextMarkupAlignmentType_Middle
        }
        if visibleHeight < 1 {
            attributes[kCMTextMarkupAttribute_OrthogonalLinePositionPercentageRelativeToWritingDirection as String] = max(0, visibleHeight * 100 - 8)
        }
        return AVTextStyleRule(textMarkupAttributes: attributes).map { [$0] } ?? []
    }
}

final class PlayerSurfaceView: UIView {
    private(set) var playerLayer = AVPlayerLayer()
    private var stagedLayer = AVPlayerLayer()
    weak var pictureInPicture: PictureInPictureController?
    var presentationTargetChanged: ((Int?, Int?) -> Void)?

    /// Both layers stay attached. Promotion changes visibility without moving
    /// an item or rebinding the target's already prepared display layer.
    func stage(_ player: AVPlayer?) {
        guard stagedLayer.player !== player else { return }
        stagedLayer.player = player
    }

    func canPromote(_ player: AVPlayer) -> Bool {
        window?.windowScene?.activationState == .foregroundActive
            && pictureInPicture?.isActive != true && pictureInPicture?.isStarting != true
            && stagedLayer.player === player && stagedLayer.isReadyForDisplay
    }

    @discardableResult
    func promote(_ player: AVPlayer) -> Bool {
        guard canPromote(player) else { return false }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let previous = playerLayer
        playerLayer = stagedLayer
        stagedLayer = previous
        playerLayer.opacity = 1
        stagedLayer.opacity = 0
        observeVideoRect()
        setNeedsLayout()
        CATransaction.commit()
        return true
    }

    private func observeVideoRect() {
        videoRectObservation = playerLayer.observe(\.videoRect, options: [.new]) {
            [weak self] _, _ in
            Task { @MainActor in self?.setNeedsLayout() }
        }
    }

    func videoEvidence(for expectedPlayer: AVPlayer, item expectedItem: AVPlayerItem) -> LocalVideoEvidence {
        let matches = playerLayer.player === expectedPlayer && expectedPlayer.currentItem === expectedItem
        return LocalVideoEvidence(
            bindingMatches: matches,
            targetVisible: visibleTargetSize != nil,
            readyForDisplay: matches && expectedItem.status == .readyToPlay && playerLayer.isReadyForDisplay
        )
    }

    private var visibleTargetSize: CGSize? {
        var ancestor: UIView? = self
        while let view = ancestor {
            guard !view.isHidden, view.alpha > 0 else { return nil }
            ancestor = view.superview
        }
        guard let window, window.windowScene?.activationState == .foregroundActive,
              !playerLayer.isHidden, playerLayer.opacity > 0,
              Self.finiteNonempty(playerLayer.frame), Self.finiteNonempty(bounds),
              Self.finiteNonempty(convert(bounds, to: window).intersection(window.bounds)),
              Self.finiteNonempty(playerLayer.frame.intersection(bounds)) else { return nil }
        return backingPresentationSize(bounds.size, scale: window.screen.scale)
    }

    private static func finiteNonempty(_ rect: CGRect) -> Bool {
        !rect.isEmpty && !rect.isNull && rect.origin.x.isFinite && rect.origin.y.isFinite
            && rect.width.isFinite && rect.height.isFinite
    }

    func reportPresentationTarget() {
        guard let size = visibleTargetSize else {
            presentationTargetChanged?(nil, nil)
            return
        }
        presentationTargetChanged?(Int(size.width.rounded()), Int(size.height.rounded()))
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateCaptionMonitor()
        reportPresentationTarget()
    }

    private struct OverlayNode {
        let layer: CALayer
        let object: PGSOverlayObject
        let cue: PGSOverlayCue
        let appearance: PGSAppearance
    }

    private let barMonitor = CaptionBarMonitor()
    private var captionInsets = CaptionInsets.zero
    private var captionLayer: AVSynchronizedLayer?
    /// Each cue's layer, text and visibility interval in item seconds.
    private var captionNodes: [(layer: CATextLayer, text: String, interval: Range<Double>)] = []
    /// The confirmed Level 5 timeline whose runs are scheduled on the cues.
    private var captionHint: DVActiveAreaTimeline?
    private var captionHintSource: CaptionHintSource?
    /// The last caption layout, for installing hint animations between passes.
    private var captionLayoutRect: CGRect?
    private var captionPlacement: CaptionPlacementReport?
    var captionPlacementChanged: ((CaptionPlacementReport?) -> Void)?
    private var captionWindow: CaptionRenderWindow?
    private weak var captionItem: AVPlayerItem?
    private var synchronizedLayer: AVSynchronizedLayer?
    private var overlayNodes: [OverlayNode] = []
    private var overlayRevision: Int?
    private weak var overlayItem: AVPlayerItem?
    private var videoRectObservation: NSKeyValueObservation?

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        isUserInteractionEnabled = false
        isAccessibilityElement = false
        playerLayer.videoGravity = .resizeAspect
        stagedLayer.videoGravity = .resizeAspect
        stagedLayer.opacity = 0
        layer.addSublayer(playerLayer)
        layer.addSublayer(stagedLayer)
        clipsToBounds = true
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) {
            (view: PlayerSurfaceView, _: UITraitCollection) in view.setNeedsLayout()
        }
        observeVideoRect()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        playerLayer.frame = bounds
        stagedLayer.frame = bounds
        reportPresentationTarget()
        let videoRect = playerLayer.videoRect
        let region = CaptionClearance.region(videoRect: videoRect, bounds: bounds, clearance: captionClearance)
        // Bitmap subtitles scale into the visible part of the picture, kept on
        // its bottom edge; text captions are placed inside it.
        let visible = CaptionClearance.aboveControls(region, bottom: controlsTop)
        synchronizedLayer?.frame = CaptionClearance.bitmapFrame(videoRect: videoRect, region: visible)
        if bottomChromeHeight > 0 || captionClearance > 0 {
            updateTextStyleRules(items: [playerLayer.player?.currentItem, stagedLayer.player?.currentItem])
        }
        layoutCaptions(videoRect: region)
        let destination = CGRect(origin: .zero, size: synchronizedLayer?.frame.size ?? videoRect.size)
        for node in overlayNodes {
            node.layer.frame = node.appearance.frame(for: node.object, in: node.cue, destination: destination)
        }
        CATransaction.commit()
    }

    private func updateCaptionMonitor() {
        barMonitor.bind(window != nil && !captionNodes.isEmpty ? captionItem : nil, surface: self,
                        hint: captionHintSource, baseMs: captionWindow?.baseMs ?? 0)
    }

    /// Where the caption monitor reads the bound item's Level 5 timeline.
    func applyCaptionHintSource(_ source: CaptionHintSource?) {
        let rebind = source?.key != captionHintSource?.key
        // The newest loader and callbacks always win; only a new file rebinds.
        captionHintSource = source
        if rebind { updateCaptionMonitor() }
    }

    /// The detector's model position. Hint animations override it only
    /// inside their spans.
    func setCaptionInsets(_ insets: CaptionInsets) {
        guard insets != captionInsets else { return }
        captionInsets = insets
        setNeedsLayout()
    }

    /// The monitor's trust decision: a confirmed timeline is scheduled on the
    /// existing caption nodes; nil removes every hint animation. Never by
    /// re-running `applyCaptionWindow`, which would rebuild the synchronized
    /// layer partway through a cue (§6.2).
    func setCaptionHint(_ timeline: DVActiveAreaTimeline?) {
        guard timeline != captionHint else { return }
        captionHint = timeline
        if timeline == nil { removeHintAnimations() } else { installHintAnimations() }
    }

    func reportCaptionPlacement(_ report: CaptionPlacementReport?) {
        guard report != captionPlacement else { return }
        captionPlacement = report
        // The monitor can unbind inside a SwiftUI update; publish after it.
        // The callback is captured now so a dismantled surface still
        // retracts its last report.
        let callback = captionPlacementChanged
        DispatchQueue.main.async { [weak self] in
            if let self, self.captionPlacement != report { return }
            callback?(report)
        }
    }

    private static let hintKeyPrefix = "caption-hint-"

    private func removeHintAnimations() {
        for node in captionNodes {
            for key in node.layer.animationKeys() ?? [] where key.hasPrefix(Self.hintKeyPrefix) {
                node.layer.removeAnimation(forKey: key)
            }
        }
    }

    /// One position animation per hinted run, clipped to each cue, at the
    /// frame `CaptionPlacement.layout` gives for that run's bottom inset.
    /// Unknown runs get none, so the detector's model position shows
    /// through. The values are absolute layer coordinates, so this runs
    /// again on every caption layout pass.
    private func installHintAnimations() {
        removeHintAnimations()
        guard let hint = captionHint, let window = captionWindow, let videoRect = captionLayoutRect else { return }
        let safeArea = captionSafeArea
        let scratch = CATextLayer()
        for node in captionNodes {
            var positions: [CGFloat: CGPoint?] = [:]
            for (index, span) in CaptionHintSchedule.spans(hint, baseMs: window.baseMs, cue: node.interval).enumerated() {
                let placed: CGPoint?
                if let known = positions[span.bottom] {
                    placed = known
                } else {
                    let picture = CaptionInsets(top: 0, bottom: span.bottom).picture(in: videoRect)
                    CaptionPlacement.layout(scratch, text: node.text, video: picture, raster: videoRect, safeArea: safeArea,
                                            traits: traitCollection, displayScale: windowScale)
                    // No visible picture: leave the model position alone.
                    placed = scratch.bounds.isEmpty ? nil : scratch.position
                    positions[span.bottom] = placed
                }
                guard let position = placed else { continue }
                let animation = CABasicAnimation(keyPath: "position")
                animation.fromValue = NSValue(cgPoint: position)
                animation.toValue = NSValue(cgPoint: position)
                animation.beginTime = AVCoreAnimationBeginTimeAtZero + span.start
                animation.duration = span.end - span.start
                // Outside the span the model (detector) position shows.
                animation.fillMode = .removed
                animation.isRemovedOnCompletion = false
                node.layer.add(animation, forKey: Self.hintKeyPrefix + String(index))
            }
        }
    }

    private var captionSafeArea: CGRect {
        // Oversized cues may widen into the margins, but never behind Playback Info.
        let display = captionLayer?.bounds ?? .zero
        let safe = CaptionClearance.region(videoRect: display.inset(by: safeAreaInsets),
                                           bounds: display, clearance: captionClearance)
        return CaptionClearance.aboveControls(safe, bottom: controlsTop)
    }

    func layoutCaptions(videoRect: CGRect) {
        // Unlike authored objects, generated text may use the display margins.
        captionLayer?.frame = bounds
        let safeArea = captionSafeArea
        let picture = captionInsets.picture(in: videoRect)
        for node in captionNodes {
            CaptionPlacement.layout(node.layer, text: node.text, video: picture, raster: videoRect, safeArea: safeArea,
                                    traits: traitCollection, displayScale: windowScale)
        }
        captionLayoutRect = videoRect
        if captionHint != nil { installHintAnimations() }
    }

    /// Literal text scheduled on AVPlayerItem time, including paused seeks.
    /// Positive subtitle offset delays captions; it never changes source/demand clocks.
    func applyCaptionWindow(_ window: CaptionRenderWindow?, to item: AVPlayerItem?) {
        guard let window, let item else {
            captionLayer?.removeFromSuperlayer(); captionLayer = nil
            captionNodes = []; captionWindow = nil; captionItem = nil; captionHint = nil
            updateCaptionMonitor()
            return
        }
        guard captionWindow != window || captionItem !== item else { return }
        captionLayer?.removeFromSuperlayer(); captionNodes = []
        captionWindow = window; captionItem = item
        // The new nodes take the hint on the next layout pass.
        let synchronized = AVSynchronizedLayer(playerItem: item)
        captionLayer = synchronized; layer.addSublayer(synchronized)
        for cue in window.cues {
            guard let interval = CaptionRenderWindow.itemInterval(cue, baseMs: window.baseMs, offsetMs: window.offsetMs) else { continue }
            let text = CATextLayer()
            text.alignmentMode = .center; text.isWrapped = true
            text.backgroundColor = UIColor.black.withAlphaComponent(0.7).cgColor
            text.opacity = 0
            text.actions = ["bounds": NSNull(), "position": NSNull(), "opacity": NSNull()]
            let visibility = CABasicAnimation(keyPath: "opacity")
            visibility.fromValue = 1; visibility.toValue = 1
            visibility.beginTime = AVCoreAnimationBeginTimeAtZero + Double(interval.lowerBound) / 1000
            visibility.duration = Double(interval.count) / 1000
            // AVSynchronizedLayer can revisit an interval on a seek. Keep the
            // animation for this window's lifetime and let model opacity hide
            // the text outside the cue. Replacing the window retires its layer.
            visibility.fillMode = .removed
            visibility.isRemovedOnCompletion = false
            text.add(visibility, forKey: "caption-visibility")
            synchronized.addSublayer(text)
            captionNodes.append((text, cue.text, Double(interval.lowerBound) / 1000 ..< Double(interval.upperBound) / 1000))
        }
        updateCaptionMonitor()
        setNeedsLayout()
    }

    #if DEBUG
    /// Test seam: the monitor this surface binds its caption item to.
    var captionMonitorForTesting: CaptionBarMonitor { barMonitor }
    var captionInsetsForTesting: CaptionInsets { captionInsets }
    #endif

    private var windowScale: CGFloat { window?.screen.scale ?? 2 }

    private(set) var captionClearance: CGFloat = 0
    private var bottomChromeHeight: CGFloat = 0
    private var controlsTop: CGFloat? {
        bottomChromeHeight > 0 ? bounds.maxY - safeAreaInsets.bottom - bottomChromeHeight : nil
    }
    private var styledItems: [ObjectIdentifier: CGSize] = [:]

    /// Moves captions clear of a panel over the trailing part of the picture.
    /// Text and bitmap captions this view draws are laid out in the visible
    /// region; captions AVFoundation draws itself (HLS WebVTT and in-band
    /// text) are positioned through the item's text style rules, reapplied
    /// to whichever item is current or staged, and cleared when the panel
    /// closes.
    func applyCaptionClearance(_ clearance: CGFloat, bottomChromeHeight: CGFloat = 0, items: [AVPlayerItem?]) {
        if clearance != captionClearance || bottomChromeHeight != self.bottomChromeHeight {
            captionClearance = clearance
            self.bottomChromeHeight = bottomChromeHeight
            setNeedsLayout()
        }
        updateTextStyleRules(items: items)
    }

    private func updateTextStyleRules(items: [AVPlayerItem?]) {
        let video = playerLayer.videoRect
        let width = CaptionClearance.visibleFraction(videoRect: video, bounds: bounds, clearance: captionClearance)
        let height = video.height > 0 ? CaptionClearance.aboveControls(video, bottom: controlsTop).height / video.height : 1
        let fraction = CGSize(width: width, height: height)
        var applied: [ObjectIdentifier: CGSize] = [:]
        for case let item? in items {
            let key = ObjectIdentifier(item)
            if styledItems[key] != fraction {
                item.textStyleRules = CaptionClearance.textStyleRules(visibleFraction: width, visibleHeight: height)
            }
            applied[key] = fraction
        }
        styledItems = applied
    }

    func applyPGSOverlay(_ window: PGSOverlayWindow?, to item: AVPlayerItem?) {
        guard let window, let item else {
            detachPGSOverlay()
            return
        }
        guard overlayRevision != window.revision || overlayItem !== item else {
            setNeedsLayout()
            return
        }

        detachPGSOverlay()
        overlayRevision = window.revision
        overlayItem = item

        let synchronized = AVSynchronizedLayer(playerItem: item)
        synchronized.masksToBounds = true
        synchronizedLayer = synchronized
        layer.addSublayer(synchronized)

        for renderable in window.cues {
            let cue = renderable.cue
            guard let interval = PGSOverlayPolicy.itemInterval(
                cue: cue,
                baseMs: window.baseMs
            ) else { continue }
            let itemStart = interval.lowerBound
            let itemEnd = interval.upperBound

            for object in renderable.objects {
                let imageLayer = CALayer()
                imageLayer.contents = object.image
                imageLayer.contentsGravity = .resize
                imageLayer.opacity = 0
                imageLayer.actions = [
                    "bounds": NSNull(),
                    "position": NSNull(),
                    "opacity": NSNull(),
                ]

                let visibility = CABasicAnimation(keyPath: "opacity")
                visibility.fromValue = 1
                visibility.toValue = 1
                visibility.beginTime = AVCoreAnimationBeginTimeAtZero
                    + Double(itemStart) / 1_000
                visibility.duration = Double(itemEnd - itemStart) / 1_000
                // A seek back revisits the interval, so the animation stays for
                // the window's lifetime, as it does for text captions above.
                visibility.fillMode = .removed
                visibility.isRemovedOnCompletion = false
                imageLayer.add(visibility, forKey: "pgs-visibility")
                synchronized.addSublayer(imageLayer)
                overlayNodes.append(OverlayNode(
                    layer: imageLayer,
                    object: object.object,
                    cue: cue,
                    appearance: window.appearance
                ))
            }
        }
        setNeedsLayout()
    }

    private func detachPGSOverlay() {
        synchronizedLayer?.removeFromSuperlayer()
        synchronizedLayer = nil
        overlayNodes.removeAll(keepingCapacity: false)
        overlayRevision = nil
        overlayItem = nil
    }

    /// Test seam for the item-replacement invariant. The renderer must never
    /// leave the predecessor item's synchronized layer attached.
    func hasPGSOverlay(revision: Int, item: AVPlayerItem) -> Bool {
        overlayRevision == revision && overlayItem === item && synchronizedLayer != nil
    }

    var pgsOverlayNodeCount: Int { overlayNodes.count }

    deinit { videoRectObservation = nil }

    #if os(tvOS)
    override var canBecomeFocused: Bool { false }
    #endif
}
