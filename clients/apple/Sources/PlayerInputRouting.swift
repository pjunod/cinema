enum PlayerInputSurface: String, CaseIterable {
    case tenFoot = "ten-foot"
    case touch
}

enum PlayerInputState: String, CaseIterable {
    case hidden
    case transport
    case timeline
    case scrub
    case menu
    case info
    case failed
}

enum PlayerContractInput: String, CaseIterable {
    case left
    case right
    case up
    case down
    case select
    case selectHold = "select_hold"
    case back
    case playPause = "play_pause"
    case skipBack = "skip_back"
    case skipForward = "skip_forward"
    case tapSurface = "tap_surface"
    case idle
}

enum PlayerInputOutcome: String, CaseIterable {
    case reveal
    case focusRow = "focus_row"
    case focusMarkerOrIgnore = "focus_marker_or_ignore"
    case focusTransport = "focus_transport"
    case activate
    case togglePlay = "toggle_play"
    case skip
    case replay
    case preview
    case commit
    case cancel
    case cancelThenFocusTransport = "cancel_then_focus_transport"
    case cancelThenFocusMarkerOrIgnore = "cancel_then_focus_marker_or_ignore"
    case commitThenTogglePlay = "commit_then_toggle_play"
    case closeMenu = "close_menu"
    case closeInfo = "close_info"
    case menuFocus = "menu_focus"
    case hide
    case exit
    case returnBrowser = "return_browser"
    case toggleChrome = "toggle_chrome"
    case ignore
}

/// Pure transcription of `tests/playback/player-input-contract.json`.
/// Platform events never enter this file; adapters map them to the enums above.
enum PlayerPresentation: String, CaseIterable { case browser, fullscreen }
enum PlayerChromePlacement: String, CaseIterable { case overlay, inline }

enum PlayerInputRouting {
    static func routeWatch(surface: PlayerInputSurface, state: PlayerInputState,
                           input: PlayerContractInput, presentation: PlayerPresentation,
                           chrome: PlayerChromePlacement) -> PlayerInputOutcome {
        if input == .idle && chrome == .inline { return .ignore }
        if input == .back && ![.scrub, .menu, .info].contains(state) {
            if presentation == .browser { return .exit }
            return [.transport, .timeline].contains(state) ? .hide : .returnBrowser
        }
        return route(surface: surface, state: state, input: input)
    }

    static func resolveWatch(_ outcome: PlayerInputOutcome, browserMounted: Bool) -> PlayerInputOutcome {
        outcome == .returnBrowser && !browserMounted ? .exit : outcome
    }

    static func route(
        surface: PlayerInputSurface,
        state: PlayerInputState,
        input: PlayerContractInput
    ) -> PlayerInputOutcome {
        switch surface {
        case .tenFoot: tenFoot(state: state, input: input)
        case .touch: touch(state: state, input: input)
        }
    }

    /// `close_control` in the fixture: the ✕ is a button, not the `back` key.
    /// Routed through `back`, it hid the chrome in `transport`, closed the
    /// panel in `info`, cancelled in `scrub`, and exited in no state a viewer
    /// could tap it from — so a film could only be left by force-quitting the
    /// app. Every row closes what is open and then ends in `exit`.
    static func closeSteps(state: PlayerInputState) -> [PlayerInputOutcome] {
        switch state {
        case .hidden, .transport, .timeline, .failed: [.exit]
        case .scrub: [.cancel, .exit]
        case .menu: [.closeMenu, .exit]
        case .info: [.closeInfo, .exit]
        }
    }

    static func previewStepSeconds(repeatCount: Int) -> Double {
        if repeatCount >= 10 { return 60 }
        if repeatCount >= 5 { return 30 }
        return 10
    }

    private static func tenFoot(
        state: PlayerInputState,
        input: PlayerContractInput
    ) -> PlayerInputOutcome {
        switch state {
        case .hidden:
            switch input {
            case .left, .right, .up, .down, .select, .tapSurface: .reveal
            case .selectHold: .replay
            case .back: .exit
            case .playPause: .togglePlay
            case .skipBack, .skipForward: .skip
            case .idle: .ignore
            }
        case .transport:
            switch input {
            case .left, .right, .up, .down: .focusRow
            case .select: .activate
            case .selectHold: .replay
            case .back: .hide
            case .playPause: .togglePlay
            case .skipBack, .skipForward: .skip
            case .tapSurface: .ignore
            case .idle: .hide
            }
        case .timeline:
            switch input {
            case .left, .right: .preview
            case .up: .focusMarkerOrIgnore
            case .down: .focusTransport
            case .select, .playPause: .togglePlay
            case .selectHold: .replay
            case .back, .idle: .hide
            case .skipBack, .skipForward: .skip
            case .tapSurface: .ignore
            }
        case .scrub:
            switch input {
            case .left, .right: .preview
            case .up: .cancelThenFocusMarkerOrIgnore
            case .down: .cancelThenFocusTransport
            case .select: .commit
            case .back: .cancel
            case .playPause: .commitThenTogglePlay
            case .selectHold, .skipBack, .skipForward, .tapSurface, .idle: .ignore
            }
        case .menu:
            switch input {
            case .left, .right, .up, .down: .menuFocus
            case .select, .selectHold: .activate
            case .back, .tapSurface: .closeMenu
            case .playPause: .togglePlay
            case .skipBack, .skipForward, .idle: .ignore
            }
        case .info:
            switch input {
            case .left, .right, .up, .down: .menuFocus
            case .select, .selectHold: .activate
            case .back, .tapSurface: .closeInfo
            case .playPause: .togglePlay
            case .skipBack, .skipForward, .idle: .ignore
            }
        case .failed:
            switch input {
            case .left, .right: .focusRow
            case .select, .selectHold: .activate
            case .back: .exit
            case .up, .down, .playPause, .skipBack, .skipForward, .tapSurface, .idle: .ignore
            }
        }
    }

    private static func touch(
        state: PlayerInputState,
        input: PlayerContractInput
    ) -> PlayerInputOutcome {
        switch state {
        case .hidden:
            switch input {
            case .back: .exit
            case .playPause: .togglePlay
            case .skipBack, .skipForward: .skip
            case .tapSurface: .toggleChrome
            case .left, .right, .up, .down, .select, .selectHold, .idle: .ignore
            }
        case .transport:
            switch input {
            case .select: .activate
            case .back, .idle: .hide
            case .playPause: .togglePlay
            case .skipBack, .skipForward: .skip
            case .tapSurface: .toggleChrome
            case .selectHold, .left, .right, .up, .down: .ignore
            }
        case .timeline:
            switch input {
            case .back, .idle: .hide
            case .playPause: .togglePlay
            case .skipBack, .skipForward: .skip
            case .tapSurface: .toggleChrome
            case .left, .right, .up, .down, .select, .selectHold: .ignore
            }
        case .scrub:
            switch input {
            case .select: .commit
            case .back: .cancel
            case .playPause: .commitThenTogglePlay
            case .selectHold, .left, .right, .up, .down, .skipBack, .skipForward, .tapSurface, .idle: .ignore
            }
        case .menu:
            switch input {
            case .select: .activate
            case .back, .tapSurface: .closeMenu
            case .playPause: .togglePlay
            case .selectHold, .left, .right, .up, .down, .skipBack, .skipForward, .idle: .ignore
            }
        case .info:
            switch input {
            case .select: .activate
            case .back, .tapSurface: .closeInfo
            case .playPause: .togglePlay
            case .selectHold, .left, .right, .up, .down, .skipBack, .skipForward, .idle: .ignore
            }
        case .failed:
            switch input {
            case .select: .activate
            case .back: .exit
            case .selectHold, .left, .right, .up, .down, .playPause, .skipBack, .skipForward, .tapSurface, .idle: .ignore
            }
        }
    }
}
