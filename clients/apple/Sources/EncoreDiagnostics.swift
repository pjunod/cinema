import Foundation

/// What the app measured, in words, for Encore's Diagnostics page.
enum EncoreDiagnostics {
    @MainActor static func blocks(_ handoff: Caps.PreparedHandoffTelemetry) -> [(title: String, lines: [String])] {
        var change = ["Last change: \(handoff.lastOutcome ?? "none yet")", "Server preparation: \(handoff.lastPreparation ?? "not sent")"]
        if let measured = handoff.lastSwitch {
            change += ["Frames at the switch: \(measured.frames)", "Audio at the switch: \(measured.audio)", "Time to the new quality: \(measured.visibleIn)"]
        }
        return [("Quality changes", change),
                ("What measuring a change needs", PreparedSwitchMeasurement.audioRequirements(accessLogAvailable: true).map {
                    "\($0.title): \($0.met ? "met" : "not met")"
                })]
    }
}
