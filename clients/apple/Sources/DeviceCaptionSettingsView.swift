import SwiftUI

/// Settings → Developer → On-device captions. Advisory: it says what this
/// device can do and times the recognizer on a fixed clip. Nothing here
/// enables, disables or gates captioning.
struct DeviceCaptionSettingsView: View {
    @State private var inventory: DeviceSpeechInventory?
    @State private var english: DeviceSpeechSupport?
    @State private var realtime = DeviceCaptionStats.lastRealtimeFactor
    @State private var result = ""
    @State private var running = false

    var body: some View {
        Form {
            Section("This device") {
                row("Recognizer API (iOS/tvOS 26)", inventory.map { $0.apiPresent ? "Present" : "Not present" })
                row("Recognizer available", inventory.map { $0.available ? "Yes" : "No" })
                row("Thermal state", Self.thermal(ProcessInfo.processInfo.thermalState))
                row("Low Power Mode", ProcessInfo.processInfo.isLowPowerModeEnabled ? "On" : "Off")
                row("Last realtime factor", realtime.map { String(format: "%.1f\u{00D7}", $0) } ?? "Not measured")
                if case .unavailable(let reason) = english { Text(reason).font(.caption) }
            }
            Section("Timing on the built-in clip") {
                Button(buttonTitle) { Task { await measure() } }
                    .disabled(running || !canMeasure)
                if !result.isEmpty { Text(result).font(.caption) }
                Text("Transcribes an 11 second English clip shipped with the app, on this device. Nothing is sent anywhere.")
                    .font(.caption)
            }
            Section("Installed languages") {
                Text(Self.list(inventory?.installed)).font(.caption)
            }
            Section("Supported languages") {
                Text(Self.list(inventory?.supported)).font(.caption)
            }
        }
        .navigationTitle("On-device captions")
        .task { await refresh() }
    }

    private func row(_ label: String, _ value: String?) -> some View {
        LabeledContent(label, value: value ?? "Checking")
    }

    private var canMeasure: Bool {
        switch english {
        case .installed, .downloadable: return true
        default: return false
        }
    }

    private var buttonTitle: String {
        if running { return "Working" }
        if case .downloadable = english { return "Download the English model and time it" }
        return "Time transcription"
    }

    private func refresh() async {
        inventory = await DeviceSpeechEngine.inventory()
        english = await DeviceSpeechEngine.support(language: "en")
        realtime = DeviceCaptionStats.lastRealtimeFactor
    }

    private func measure() async {
        running = true
        defer { running = false }
        do {
            let locale: Locale
            switch english {
            case .installed(let value): locale = value
            case .downloadable(let value):
                result = "Downloading the language model"
                try await DeviceSpeechEngine.install(value) { fraction in
                    result = "Downloading the language model (\(Int(fraction * 100))%)"
                }
                locale = value
            default: return
            }
            guard let clip = Bundle.main.url(forResource: "self-test", withExtension: "wav") else {
                result = "The built-in clip is missing from this build."
                return
            }
            result = "Transcribing"
            let wav = try Data(contentsOf: clip)
            let audioMs = try DeviceCaptionAudio.samples(wav: wav).count / 32
            let began = ProcessInfo.processInfo.systemUptime
            let words = try await DeviceSpeechEngine.transcribe(wav: wav, locale: locale)
            let elapsed = ProcessInfo.processInfo.systemUptime - began
            DeviceCaptionStats.record(audioMs: audioMs, elapsed: elapsed)
            result = String(format: "%.1f s of audio in %.2f s: ", Double(audioMs) / 1000, elapsed)
                + words.map(\.text).joined()
        } catch {
            result = error.localizedDescription
        }
        await refresh()
    }

    private static func list(_ values: [String]?) -> String {
        guard let values else { return "Checking" }
        return values.isEmpty ? "None" : values.joined(separator: ", ")
    }

    private static func thermal(_ state: ProcessInfo.ThermalState) -> String {
        switch state {
        case .nominal: return "Nominal"
        case .fair: return "Fair"
        case .serious: return "Serious"
        case .critical: return "Critical"
        @unknown default: return "Unknown"
        }
    }
}
