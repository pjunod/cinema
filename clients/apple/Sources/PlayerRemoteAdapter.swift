import SwiftUI
#if os(tvOS)
import UIKit.UIGestureRecognizerSubclass
#endif

#if os(tvOS)
/// The sole tvOS event adapter for the player. Move commands are installed only
/// on the hidden surface and timeline so transport directions remain owned by
/// SwiftUI's focus engine.
struct PlayerRemoteAdapter: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @EnvironmentObject private var playback: RemotePlaybackAdapter
    enum Scope {
        case root
        case surface
        case timeline
    }

    let scope: Scope
    let state: () -> PlayerInputState
    let apply: (PlayerInputOutcome, PlayerContractInput) -> Bool
    var timelineHold: PlayerTimelineHoldRepeater? = nil
    /// Set on the root of a player that takes a held Select. The surfaces
    /// inside it find it in the environment.
    var selectHold: PlayerSelectHold? = nil
    /// False while something other than the player's own chrome has the remote.
    var selectHoldAllowed: () -> Bool = { true }
    /// A press that may become a hold went down.
    var selectHoldBegan: () -> Void = {}
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.playerSelectHold) private var enclosingSelectHold

    @ViewBuilder
    func body(content: Content) -> some View {
        switch scope {
        case .root:
            content
                .onExitCommand { timelineHold?.cancel(); dispatch(.back) }
                .onPlayPauseCommand { timelineHold?.cancel(); dispatch(.playPause) }
                .onChange(of: scenePhase) { _, phase in
                    if phase != .active { timelineHold?.cancel(); selectHold?.reset() }
                }
                .onChange(of: state()) { _, state in
                    if state != .timeline && state != .scrub { timelineHold?.cancel() }
                    selectHold?.retire()
                }
                .onDisappear { timelineHold?.cancel(); selectHold?.reset() }
                .environment(\.playerSelectHold, selectHold)
                .background {
                    if let selectHold {
                        PlayerSelectHoldCapture(
                            hold: selectHold,
                            admits: {
                                scenePhase == .active && selectHoldAllowed()
                                    && PlayerSelectHoldTiming.isTimed(in: state())
                            },
                            began: selectHoldBegan,
                            held: { dispatch(.selectHold) },
                            // Hidden chrome has one answer to Select. It does
                            // not depend on the reveal target having fired.
                            hidden: { state() == .hidden },
                            unclaimed: { if state() == .hidden { _ = dispatch(.select) } }
                        )
                    }
                }
        case .surface:
            content
                .onTapGesture { dispatch(.select) }
                .onMoveCommand { direction in
                    guard let input = Self.input(for: direction) else { return }
                    dispatch(input)
                }
        case .timeline:
            // A focusable drawing with a tap gesture can receive directions
            // while dropping Siri Remote Select. Use native button activation
            // and keep the label-only style so the thin bar gains no bezel.
            Button {
                timelineHold?.cancel()
                if enclosingSelectHold?.deliversTap() ?? true { dispatch(.select) }
            } label: { content }
                .buttonStyle(PlaybackRevealButtonStyle())
                .focusEffectDisabled()
                .background {
                    if let timelineHold {
                        PlayerTimelineHoldCapture(
                            hold: timelineHold,
                            canBegin: { scenePhase == .active && (state() == .timeline || state() == .scrub) },
                            preview: { input in
                                guard scenePhase == .active,
                                      PlayerInputRouting.route(surface: .tenFoot, state: state(), input: input) == .preview
                                else { return false }
                                dispatch(input)
                                return true
                            }
                        )
                    }
                }
                .onMoveCommand { direction in
                    guard let input = Self.input(for: direction) else { return }
                    // Native repeat commands must not double-count the timer.
                    if timelineHold?.input == input { return }
                    timelineHold?.cancel()
                    dispatch(input)
                }
        }
    }

    static func input(for direction: MoveCommandDirection) -> PlayerContractInput? {
        switch direction {
        case .left: .left
        case .right: .right
        case .up: .up
        case .down: .down
        @unknown default: nil
        }
    }

    @discardableResult
    private func dispatch(_ input: PlayerContractInput) -> Bool {
        playback.physicalInput()
        navigation.physicalInput()
        return apply(
            PlayerInputRouting.route(surface: .tenFoot, state: state(), input: input),
            input
        )
    }
}

/// When one press of Select is a tap and when it is a hold.
///
/// A tap is delivered by the focused control on release, so a hold that was
/// taken has already happened by then and swallows it. One release arrives
/// twice, in no fixed order: as the control's activation, which is the thing
/// swallowed, and as the recognizer's end, which only observes it. Whichever
/// control had the press gets that one activation, even while it fades out
/// with the chrome. Swallowing it finishes the press; if no control was left
/// to activate, `released()` finishes it once the release has been handled.
///
/// A tap can also go unclaimed. A control that took focus while Select was
/// down (the reveal target, when a hold hid the chrome under the press) may
/// never fire for the press after it. `released()` says so, and the player
/// answers that tap itself.
struct PlayerSelectHoldTiming: Equatable {
    private enum Phase: Equatable {
        case idle
        case pressed(since: TimeInterval)
        case held
    }

    private var phase = Phase.idle
    /// A tap no control has acted on yet.
    private var unclaimed = false

    /// The states where a held Select is `select_hold` rather than a slow tap.
    /// A scrub has nothing to replay, so a slow Select commits it like any
    /// other. A menu, a panel and a failure keep the platform's press.
    static func isTimed(in state: PlayerInputState) -> Bool {
        switch state {
        case .hidden, .transport, .timeline: true
        case .scrub, .menu, .info, .failed: false
        }
    }

    /// A press went down. One that is not timed is an ordinary tap.
    mutating func began(at now: TimeInterval, timed: Bool) {
        phase = timed ? .pressed(since: now) : .idle
        unclaimed = timed
    }

    /// The hold duration passed. True once per press; `refuse()` undoes it.
    mutating func hold(at now: TimeInterval) -> Bool {
        guard case .pressed(let since) = phase,
              Int(((now - since) * 1_000).rounded()) >= SubtitleReplayRules.holdMs else { return false }
        phase = .held
        unclaimed = false
        return true
    }

    /// There was nothing to replay. The press is a slow tap after all.
    mutating func refuse() {
        if phase == .held { phase = .idle; unclaimed = true }
    }

    /// The focused control was activated. True when it is a tap to act on; a
    /// control activated without a press (accessibility) always is. A hold
    /// swallows one activation, its own release.
    mutating func deliversTap() -> Bool {
        defer { phase = .idle; unclaimed = false }
        return phase != .held
    }

    /// The press ended, or what it began on is gone. It can no longer become a
    /// hold; one that already did still swallows its release.
    mutating func retire() {
        if phase != .held { phase = .idle }
    }

    /// The release has reached every control it was going to. True when it
    /// was a tap and none of them acted on it.
    @discardableResult
    mutating func released() -> Bool {
        defer { unclaimed = false }
        if phase == .held { phase = .idle }
        return unclaimed
    }

    mutating func reset() { phase = .idle; unclaimed = false }
}

/// The player's one owner of a held Select.
@MainActor
final class PlayerSelectHold: ObservableObject {
    private var timing = PlayerSelectHoldTiming()
    private var press = 0

    func began(at now: TimeInterval, timed: Bool) { press &+= 1; timing.began(at: now, timed: timed) }
    /// `take` says whether the hold did anything. The press counts as held
    /// while it runs, because what it does may change the player's state.
    func hold(at now: TimeInterval, take: () -> Bool) {
        if timing.hold(at: now), !take() { timing.refuse() }
    }
    func deliversTap() -> Bool { timing.deliversTap() }
    func retire() { timing.retire() }
    /// The recognizer saw the press end. UIKit hands one release to the
    /// recognizer and to the control in the same event, so the next turn of
    /// the main queue is after both. `unclaimed` runs if the press was a tap
    /// that no control acted on.
    func ended(unclaimed: @escaping () -> Void = {}) {
        let press = press
        timing.retire()
        DispatchQueue.main.async { [weak self] in
            guard let self, self.press == press else { return }
            if self.timing.released() { unclaimed() }
        }
    }
    func reset() { timing.reset() }
}

private struct PlayerSelectHoldKey: EnvironmentKey { static let defaultValue: PlayerSelectHold? = nil }
extension EnvironmentValues {
    var playerSelectHold: PlayerSelectHold? {
        get { self[PlayerSelectHoldKey.self] }
        set { self[PlayerSelectHoldKey.self] = newValue }
    }
}

/// Keeps a control of the chrome from acting on the release of a press that
/// was a hold. The platform's button still owns the press and its look: this
/// goes inside the style that draws it, and changes only whether a release is
/// passed on. A recognizer cannot do it: SwiftUI's buttons ignore UIKit
/// cancelling their press, and one fading out with the chrome still fires.
struct PlayerHeldSelectButtonStyle: PrimitiveButtonStyle {
    func makeBody(configuration: Configuration) -> some View { Tap(configuration: configuration) }

    private struct Tap: View {
        let configuration: PrimitiveButtonStyle.Configuration
        @Environment(\.playerSelectHold) private var selectHold

        var body: some View {
            Button(role: configuration.role) {
                if selectHold?.deliversTap() ?? true { configuration.trigger() }
            } label: { configuration.label }
        }
    }
}

/// Observes Select on the player's window and leaves every press alone. What
/// a hold swallows is up to the controls, which ask `PlayerSelectHold`.
private struct PlayerSelectHoldCapture: UIViewRepresentable {
    let hold: PlayerSelectHold
    let admits: () -> Bool
    let began: () -> Void
    let held: () -> Bool
    let hidden: () -> Bool
    let unclaimed: () -> Void

    /// Reports every release: a long-press recognizer's action says nothing
    /// about a press too short to be one.
    final class Recognizer: UILongPressGestureRecognizer {
        var released: (_ cancelled: Bool) -> Void = { _ in }
        override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent) {
            super.pressesEnded(presses, with: event)
            if presses.contains(where: { $0.type == .select }) { released(false) }
        }
        override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent) {
            super.pressesCancelled(presses, with: event)
            if presses.contains(where: { $0.type == .select }) { released(true) }
        }
    }

    @MainActor
    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var owner: PlayerSelectHoldCapture
        private weak var view: UIView?
        private weak var window: UIWindow?
        private var recognizer: Recognizer?
        /// The chrome was hidden when the press went down, so no control of
        /// it can be what the press was for.
        private var pressedHidden = false
        init(_ owner: PlayerSelectHoldCapture) { self.owner = owner }

        func install(from view: UIView, on window: UIWindow?) {
            self.view = view
            guard self.window !== window else { return }
            stop()
            guard let window else { return }
            let recognizer = Recognizer(target: self, action: #selector(changed(_:)))
            recognizer.released = { [weak self] cancelled in
                guard let self else { return }
                if cancelled || !self.pressedHidden { self.owner.hold.ended() } else { self.owner.hold.ended(unclaimed: self.owner.unclaimed) }
            }
            recognizer.allowedPressTypes = [NSNumber(value: UIPress.PressType.select.rawValue)]
            recognizer.allowedTouchTypes = []
            recognizer.minimumPressDuration = Double(SubtitleReplayRules.holdMs) / 1_000
            recognizer.cancelsTouchesInView = false
            recognizer.delegate = self
            window.addGestureRecognizer(recognizer)
            self.recognizer = recognizer
            self.window = window
        }

        /// A dialog or sheet over the player has the remote, whatever state
        /// the player underneath is in.
        private var isCovered: Bool {
            var responder: UIResponder? = view
            while let current = responder {
                if let controller = current as? UIViewController { return controller.presentedViewController != nil }
                responder = current.next
            }
            return false
        }

        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive press: UIPress) -> Bool {
            let timed = !isCovered && owner.admits()
            owner.hold.began(at: press.timestamp, timed: timed)
            pressedHidden = timed && owner.hidden()
            if timed { owner.began() }
            return timed
        }

        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer,
                               shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer) -> Bool { true }

        func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            !isCovered && owner.admits()
        }

        @objc private func changed(_ recognizer: UILongPressGestureRecognizer) {
            // The release is the recognizer's own report: see `Recognizer`.
            if recognizer.state == .began {
                owner.hold.hold(at: ProcessInfo.processInfo.systemUptime, take: owner.held)
            }
        }

        func stop() {
            owner.hold.reset()
            if let recognizer { window?.removeGestureRecognizer(recognizer) }
            recognizer = nil
            window = nil
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }
    func makeUIView(context: Context) -> PlayerWindowProbeView {
        let view = PlayerWindowProbeView()
        view.isUserInteractionEnabled = false
        view.windowChanged = { [weak view, weak coordinator = context.coordinator] window in
            if let view { coordinator?.install(from: view, on: window) }
        }
        return view
    }
    func updateUIView(_ view: PlayerWindowProbeView, context: Context) {
        context.coordinator.owner = self
        context.coordinator.install(from: view, on: view.window)
    }
    static func dismantleUIView(_ view: PlayerWindowProbeView, coordinator: Coordinator) {
        view.windowChanged = nil
        coordinator.stop()
    }
}

/// Says which window it is in, for a recognizer that has to live on it.
private final class PlayerWindowProbeView: UIView {
    var windowChanged: ((UIWindow?) -> Void)?
    override func didMoveToWindow() {
        super.didMoveToWindow()
        windowChanged?(window)
    }
}

/// One repeat owner for a held timeline direction. The press recognizer owns
/// the initial hold delay; repeats only preview and stop as soon as that owner
/// releases, cancels, loses focus or can no longer preview.
@MainActor
final class PlayerTimelineHoldRepeater: ObservableObject {
    private(set) var input: PlayerContractInput?
    private var generation = 0
    private var task: Task<Void, Never>?
    private let wait: @MainActor () async throws -> Void

    init(wait: @escaping @MainActor () async throws -> Void = {
        try await Task.sleep(for: .milliseconds(150))
    }) { self.wait = wait }

    func begin(_ input: PlayerContractInput, preview: @escaping @MainActor (PlayerContractInput) -> Bool) {
        cancel()
        guard input == .left || input == .right else { return }
        self.input = input
        guard preview(input) else { cancel(); return }
        let owner = generation
        task = Task { @MainActor [weak self, wait] in
            while !Task.isCancelled {
                do { try await wait() } catch { return }
                guard let self, self.generation == owner, !Task.isCancelled else { return }
                guard preview(input) else { self.cancel(); return }
            }
        }
    }

    func cancel() {
        generation &+= 1
        task?.cancel()
        task = nil
        input = nil
    }
}

/// SwiftUI move commands have no release event. Observe a directional click
/// hold alongside the focused timeline's normal commands; a short click keeps
/// the ordinary single preview. The window recognizers are admitted only while
/// this timeline owns focus, and leave native focus and Select gestures alone.
private struct PlayerTimelineHoldCapture: UIViewRepresentable {
    let hold: PlayerTimelineHoldRepeater
    let canBegin: () -> Bool
    let preview: @MainActor (PlayerContractInput) -> Bool

    @MainActor
    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var owner: PlayerTimelineHoldCapture
        private weak var window: UIWindow?
        private var recognizers: [UILongPressGestureRecognizer] = []
        init(_ owner: PlayerTimelineHoldCapture) { self.owner = owner }

        func install(on window: UIWindow?) {
            guard self.window !== window else { return }
            stop()
            self.window = window
            for type in [UIPress.PressType.leftArrow, .rightArrow] {
                let recognizer = UILongPressGestureRecognizer(target: self, action: #selector(changed(_:)))
                recognizer.allowedPressTypes = [NSNumber(value: type.rawValue)]
                recognizer.allowedTouchTypes = []
                recognizer.minimumPressDuration = 0.35
                recognizer.cancelsTouchesInView = false
                recognizer.delaysTouchesBegan = false
                recognizer.delaysTouchesEnded = false
                recognizer.delegate = self
                window?.addGestureRecognizer(recognizer)
                recognizers.append(recognizer)
            }
        }

        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive press: UIPress) -> Bool {
            owner.canBegin()
        }

        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer,
                               shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer) -> Bool { true }

        @objc private func changed(_ recognizer: UILongPressGestureRecognizer) {
            let input: PlayerContractInput = recognizer.allowedPressTypes.first?.intValue == UIPress.PressType.leftArrow.rawValue ? .left : .right
            switch recognizer.state {
            case .began:
                guard owner.canBegin() else { return }
                owner.hold.begin(input) { [weak self] input in
                    guard let self, self.owner.canBegin() else { return false }
                    return self.owner.preview(input)
                }
            case .ended, .cancelled, .failed:
                if owner.hold.input == input { owner.hold.cancel() }
            default: break
            }
        }

        func stop() {
            owner.hold.cancel()
            for recognizer in recognizers { window?.removeGestureRecognizer(recognizer) }
            recognizers.removeAll()
            window = nil
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }
    func makeUIView(context: Context) -> PlayerWindowProbeView {
        let view = PlayerWindowProbeView()
        view.isUserInteractionEnabled = false
        view.windowChanged = { [weak coordinator = context.coordinator] in coordinator?.install(on: $0) }
        return view
    }
    func updateUIView(_ view: PlayerWindowProbeView, context: Context) {
        context.coordinator.owner = self
        context.coordinator.install(on: view.window)
    }
    static func dismantleUIView(_ view: PlayerWindowProbeView, coordinator: Coordinator) {
        view.windowChanged = nil
        coordinator.stop()
    }
}

/// The same adapter for the live surface. It is here rather than in
/// `LiveTvView.swift` because this file is the platform's one allowed home for
/// remote decoding — `scripts/player-input-fence` enforces that, and a second
/// place that turns a `MoveCommandDirection` into an action is a second answer
/// to what the remote does. Live TV routes through its own table because a
/// live stream has no timeline to scrub.
struct LiveTvRemoteAdapter: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @EnvironmentObject private var playback: RemotePlaybackAdapter
    enum Scope {
        case root
        case revealSurface
        /// A mounted transport row with explicit directional neighbours.
        case controls
        /// A region whose directions are moved by its own navigator: the
        /// guide grid, and the page's detail region (picture + programme
        /// actions). `onMoveCommand` takes every direction pressed inside it,
        /// so every focusable in such a region must have a key the navigator
        /// can move to — one without is a trap.
        case guide
    }

    let scope: Scope
    let state: () -> LiveTvInputState
    let apply: (LiveTvInputOutcome, LiveTvContractInput) -> Bool

    @ViewBuilder
    func body(content: Content) -> some View {
        switch scope {
        case .root:
            content
                .onExitCommand { dispatch(.back) }
                .onPlayPauseCommand { dispatch(.playPause) }
        case .controls:
            content
                .onExitCommand { dispatch(.back) }
                .onPlayPauseCommand { dispatch(.playPause) }
                .onMoveCommand { direction in
                    guard let input = Self.input(for: direction) else { return }
                    dispatch(input)
                }
        case .revealSurface:
            content
                .onTapGesture { dispatch(.select) }
                .onMoveCommand { direction in
                    guard let input = Self.input(for: direction) else { return }
                    dispatch(input)
                }
        case .guide:
            content.onMoveCommand { direction in
                guard let input = Self.input(for: direction) else { return }
                dispatch(input)
            }
        }
    }

    static func input(for direction: MoveCommandDirection) -> LiveTvContractInput? {
        switch direction {
        case .left: .left
        case .right: .right
        case .up: .up
        case .down: .down
        @unknown default: nil
        }
    }

    private func dispatch(_ input: LiveTvContractInput) {
        playback.physicalInput()
        navigation.physicalInput()
        _ = apply(
            LiveTvInputRouting.route(surface: .tenFoot, state: state(), input: input),
            input
        )
    }
}

extension View {
    func liveTvRemoteAdapter(
        _ scope: LiveTvRemoteAdapter.Scope,
        state: @escaping () -> LiveTvInputState,
        apply: @escaping (LiveTvInputOutcome, LiveTvContractInput) -> Bool
    ) -> some View {
        modifier(LiveTvRemoteAdapter(scope: scope, state: state, apply: apply))
    }

    /// The info panel owns paging only while a group inside it has focus.
    func playbackInfoDirections(_ move: @escaping (PlayerContractInput) -> Void) -> some View {
        onMoveCommand { direction in
            guard let input = PlayerRemoteAdapter.input(for: direction) else { return }
            move(input)
        }
    }

    func playerRemoteAdapter(
        _ scope: PlayerRemoteAdapter.Scope,
        state: @escaping () -> PlayerInputState,
        apply: @escaping (PlayerInputOutcome, PlayerContractInput) -> Bool,
        timelineHold: PlayerTimelineHoldRepeater? = nil,
        selectHold: PlayerSelectHold? = nil,
        selectHoldAllowed: @escaping () -> Bool = { true },
        selectHoldBegan: @escaping () -> Void = {}
    ) -> some View {
        modifier(PlayerRemoteAdapter(scope: scope, state: state, apply: apply, timelineHold: timelineHold,
                                     selectHold: selectHold, selectHoldAllowed: selectHoldAllowed,
                                     selectHoldBegan: selectHoldBegan))
    }
}
#endif

#if os(tvOS)
/// Owned browsing modal Exit uses the same physical-adapter home as playback.
struct RemoteChoiceExitAdapter: ViewModifier {
    let navigation: RemoteNavigationCoordinator
    func body(content: Content) -> some View {
        content.onExitCommand {
            navigation.physicalInput()
            navigation.closeModal()
        }
    }
}
#endif

#if os(tvOS)
import GameController

/// Observe hardware value changes without replacing focus-engine direction
/// handling. This catches a Siri Remote press at a stationary focus edge.
/// Forward the existing handler and restore it when observation is stopped.
struct RemotePhysicalInputTransitions {
    private var active: Set<String> = []
    mutating func reset(to current: Set<String> = []) { active = current }
    mutating func observe(_ current: Set<String>) -> Bool {
        let activated = !current.subtracting(active).isEmpty
        active = current
        return activated
    }
}

@MainActor
final class RemotePhysicalInputObserver: ObservableObject {
    private struct Subscription {
        let controller: GCController
        let handler: ((GCPhysicalInputProfile, GCControllerElement) -> Void)?
        let queue: DispatchQueue
    }
    private var subscriptions: [Subscription] = []
    private var connection: NSObjectProtocol?
    private var receive: () -> Void = {}
    func start(receive: @escaping () -> Void) {
        stop()
        self.receive = receive
        GCController.controllers().forEach(observe)
        connection = NotificationCenter.default.addObserver(forName: .GCControllerDidConnect, object: nil, queue: .main) { [weak self] note in
            guard let controller = note.object as? GCController else { return }
            MainActor.assumeIsolated { self?.observe(controller) }
        }
    }
    private func observe(_ controller: GCController) {
        guard !subscriptions.contains(where: { $0.controller === controller }) else { return }
        let previous = controller.physicalInputProfile.valueDidChangeHandler
        var transitions = RemotePhysicalInputTransitions()
        transitions.reset(to: Self.activeInputs(controller.physicalInputProfile))
        subscriptions.append(.init(controller: controller, handler: previous, queue: controller.handlerQueue))
        controller.handlerQueue = .main
        controller.physicalInputProfile.valueDidChangeHandler = { [weak self] profile, element in
            MainActor.assumeIsolated {
                if transitions.observe(Self.activeInputs(profile)) { self?.receive() }
            }
            previous?(profile, element)
        }
    }
    private static func activeInputs(_ profile: GCPhysicalInputProfile) -> Set<String> {
        var active: Set<String> = []
        var directionalButtons: Set<ObjectIdentifier> = []
        var directionalAxes: Set<ObjectIdentifier> = []
        for (name, pad) in profile.dpads {
            [pad.up, pad.down, pad.left, pad.right].forEach { directionalButtons.insert(ObjectIdentifier($0)) }
            [pad.xAxis, pad.yAxis].forEach { directionalAxes.insert(ObjectIdentifier($0)) }
            if pad.xAxis.value > 0.5 { active.insert(name + ":right") }
            if pad.xAxis.value < -0.5 { active.insert(name + ":left") }
            if pad.yAxis.value > 0.5 { active.insert(name + ":up") }
            if pad.yAxis.value < -0.5 { active.insert(name + ":down") }
        }
        for (name, button) in profile.buttons where !directionalButtons.contains(ObjectIdentifier(button)) {
            if button.isPressed { active.insert("button:" + name) }
        }
        for (name, axis) in profile.axes where !directionalAxes.contains(ObjectIdentifier(axis)) {
            if axis.value > 0.5 { active.insert("axis:" + name + ":positive") }
            if axis.value < -0.5 { active.insert("axis:" + name + ":negative") }
        }
        return active
    }
    func stop() {
        if let connection { NotificationCenter.default.removeObserver(connection) }
        connection = nil
        for subscription in subscriptions {
            subscription.controller.physicalInputProfile.valueDidChangeHandler = subscription.handler
            subscription.controller.handlerQueue = subscription.queue
        }
        subscriptions.removeAll()
        receive = {}
    }
}
#endif

#if os(tvOS)
/// Decode the category rail's Right at the adapter boundary, keeping the
/// selected category and entry request in the settings view.
private struct TVSettingsCategoryEntryAdapter: ViewModifier {
    let enterContent: () -> Void
    func body(content: Content) -> some View {
        content.onMoveCommand { direction in
            if direction == .right { enterContent() }
        }
    }
}
extension View {
    func tvSettingsCategoryEntry(_ enterContent: @escaping () -> Void) -> some View {
        modifier(TVSettingsCategoryEntryAdapter(enterContent: enterContent))
    }
}

/// Only the settings content pane owns this Back. The category rail remains
/// outside the adapter, retaining native root behavior and spatial movement.
private struct TVSettingsContentExitAdapter: ViewModifier {
    let returnToCategory: () -> Void
    func body(content: Content) -> some View {
        content.onExitCommand(perform: returnToCategory)
    }
}
extension View {
    func tvSettingsContentExit(_ returnToCategory: @escaping () -> Void) -> some View {
        modifier(TVSettingsContentExitAdapter(returnToCategory: returnToCategory))
    }
}
#endif

extension View {
    @ViewBuilder
    func remotePhysicalDirections() -> some View {
        #if os(tvOS)
        modifier(RemotePhysicalDirectionIntentAdapter())
        #else
        self
        #endif
    }
}
#if os(tvOS)
/// Observe arrow presses, including simulator keyboard-style input, while
/// returning ignored so SwiftUI's spatial focus engine retains movement.
private struct RemotePhysicalDirectionIntentAdapter: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    func body(content: Content) -> some View {
        content.onKeyPress(keys: [.upArrow, .downArrow, .leftArrow, .rightArrow], phases: [.down, .repeat]) { _ in
            navigation.physicalInput()
            return .ignored
        }
    }
}
#endif

#if os(tvOS)
private struct TVDiagnosticReportExitAdapter: ViewModifier {
    let close: () -> Void
    func body(content: Content) -> some View { content.onExitCommand(perform: close) }
}
private struct LeaveRootPageKey: EnvironmentKey { static let defaultValue: (() -> Void)? = nil }
extension EnvironmentValues {
    /// Moves focus from a tab's first page to the shell's own top bar; nil
    /// where the platform's tab bar does it.
    var leaveRootPage: (() -> Void)? {
        get { self[LeaveRootPageKey.self] }
        set { self[LeaveRootPageKey.self] = newValue }
    }
}

private struct TVRootPageExit: ViewModifier {
    @Environment(\.leaveRootPage) private var leave
    func body(content: Content) -> some View { content.onExitCommand(perform: leave) }
}

extension View {
    func tvDiagnosticReportExit(_ close: @escaping () -> Void) -> some View {
        modifier(TVDiagnosticReportExitAdapter(close: close))
    }

    /// Menu on the first page of a tab. It is attached inside the tab's
    /// navigation stack, under the page's own handlers: one outside the stack
    /// would take the press before a page or a panel could.
    func tvRootPageExit() -> some View { modifier(TVRootPageExit()) }

    /// Menu on a page that has somewhere to go back to. With no action the
    /// press goes on to whatever is outside this view.
    func tvPageExit(_ back: (() -> Void)?) -> some View {
        onExitCommand(perform: back)
    }

    /// The viewer navigation panel owns Menu only while its caller is expanded.
    func tvViewerNavigationPanelExit(_ close: @escaping () -> Void) -> some View {
        onExitCommand(perform: close)
    }
}
#endif

#if os(tvOS)
/// A hidden surface supplies bounded native focus neighbours. Moving to any
/// neighbour reveals controls; visible transport movement remains native.
struct LiveTvRevealSurface: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @EnvironmentObject private var playback: RemotePlaybackAdapter
    let state: () -> LiveTvInputState
    let apply: (LiveTvInputOutcome, LiveTvContractInput) -> Bool
    var identifier = "live-player-reveal"
    var body: some View {
        NativePlaybackRevealTarget(identifier: identifier, enabled: { state() == .fullscreenHidden },
                                   reveal: { dispatch(.select) }, direction: { direction in
            guard let input = LiveTvRemoteAdapter.input(for: direction) else { return }
            dispatch(input)
        })
    }
    private func dispatch(_ input: LiveTvContractInput) {
        guard state() == .fullscreenHidden else { return }
        playback.physicalInput(); navigation.physicalInput()
        _ = apply(LiveTvInputRouting.route(surface: .tenFoot, state: state(), input: input), input)
    }
}

struct PlayerRevealSurface: View {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @EnvironmentObject private var playback: RemotePlaybackAdapter
    let state: () -> PlayerInputState
    let apply: (PlayerInputOutcome, PlayerContractInput) -> Bool
    var identifier = "player-reveal"
    @Environment(\.playerSelectHold) private var selectHold
    var body: some View {
        NativePlaybackRevealTarget(identifier: identifier, enabled: { state() == .hidden },
                                   reveal: { if selectHold?.deliversTap() ?? true { dispatch(.select) } }, direction: { direction in
            guard let input = PlayerRemoteAdapter.input(for: direction) else { return }
            dispatch(input)
        })
    }
    private func dispatch(_ input: PlayerContractInput) {
        guard state() == .hidden else { return }
        playback.physicalInput(); navigation.physicalInput()
        _ = apply(PlayerInputRouting.route(surface: .tenFoot, state: state(), input: input), input)
    }
}

/// tvOS PlainButtonStyle still paints a focused bezel over a clear label.
/// Keep the native button/input semantics, but render only our clear label.
private struct PlaybackRevealButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { configuration.label }
}

private struct NativePlaybackRevealTarget: View {
    let identifier: String
    let enabled: () -> Bool
    let reveal: () -> Void
    let direction: (MoveCommandDirection) -> Void
    @FocusState private var focused: Bool

    var body: some View {
        Button { if enabled() { reveal() } } label: {
            Color.clear.contentShape(Rectangle()).frame(width: 120, height: 120)
        }
        .buttonStyle(PlaybackRevealButtonStyle())
        .focusEffectDisabled()
        .focused($focused)
        .accessibilityLabel("Show playback controls")
        .accessibilityIdentifier(identifier)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .defaultFocus($focused, true)
        .onMoveCommand { if enabled() { direction($0) } }
        .task { focused = true }
    }
}
#endif

#if os(tvOS)
/// Focus state belongs to the presented controls, not the covered browser.
struct NativePlaybackFocusRegion<Key: Hashable, Content: View>: View {
    @FocusState private var focused: Key?
    let preferred: Key
    let requested: Key?
    let changed: () -> Void
    @ViewBuilder let content: (FocusState<Key?>.Binding) -> Content
    var body: some View {
        content($focused)
            // Request entry once. A defaultFocus preference that follows the
            // observed control is reapplied during directional movement and
            // can make one press skip the adjacent control.
            .onAppear { focused = preferred }
            .onChange(of: requested) { _, value in
                // Requests are presentation intents, never native-focus
                // observations echoed back by the parent.
                if focused != value { focused = value }
            }
            .onChange(of: focused) { _, _ in changed() }
    }
}
#endif

extension View {
    @ViewBuilder
    func playbackControlFocus(_ binding: FocusState<String?>.Binding?, equals key: String) -> some View {
        if let binding { focused(binding, equals: key) } else { self }
    }
}

#if os(tvOS)
/// Back from inside a long collection moves focus to its toolbar instead of
/// leaving the screen. Back from the toolbar is outside this adapter, so the
/// native pop still happens there.
private struct RemoteContentBackAdapter: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.remoteNavigationScope) private var scope
    let target: String
    let reveal: () -> Void
    func body(content: Content) -> some View {
        content.onExitCommand {
            navigation.physicalInput()
            reveal()
            navigation.focusControl(scope: scope, key: target)
        }
    }
}
/// After Back, the toolbar returns Down to the title Back was pressed on,
/// whatever column sits beneath the focused tool. Other directions, and Down
/// when no return is pending, stay native.
private struct RemoteContentReturnAdapter: ViewModifier {
    @EnvironmentObject private var navigation: RemoteNavigationCoordinator
    @Environment(\.remoteNavigationScope) private var scope
    let target: String?
    let consumed: () -> Void
    func body(content: Content) -> some View {
        content.onMoveCommand { direction in
            guard direction == .down, let target else { return }
            navigation.physicalInput()
            navigation.focusControl(scope: scope, key: target)
            consumed()
        }
    }
}
extension View {
    func remoteContentReturn(to target: String?, consumed: @escaping () -> Void = {}) -> some View {
        modifier(RemoteContentReturnAdapter(target: target, consumed: consumed))
    }
    func remoteContentBack(to target: String, reveal: @escaping () -> Void = {}) -> some View {
        modifier(RemoteContentBackAdapter(target: target, reveal: reveal))
    }
}
#endif

/// A countdown never authorizes hiding from the state it saw before waiting.
/// Presentation ownership, pause and failure may all change during the delay.
@MainActor
enum PlaybackControlAutoHide {
    static func afterDelay(
        while eligible: () -> Bool,
        delay: () async throws -> Void = {
            try await Task.sleep(nanoseconds: LiveTvInputRouting.overlayAutoHideNanoseconds)
        }
    ) async -> Bool {
        guard eligible() else { return false }
        do { try await delay() } catch { return false }
        return !Task.isCancelled && eligible()
    }
}
