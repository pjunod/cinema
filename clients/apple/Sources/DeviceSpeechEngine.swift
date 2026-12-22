import AVFAudio
import CoreMedia
import Foundation
import Speech

/// Apple's on-device recognizer (`SpeechAnalyzer` + `SpeechTranscriber`,
/// iOS/tvOS 26). There is deliberately no `SFSpeechRecognizer` path: it can
/// send audio to Apple, and these captions never leave the device.
enum DeviceSpeechSupport: Equatable {
    case installed(Locale)
    /// Supported, but the system language model has to be downloaded first.
    case downloadable(Locale)
    case unavailable(String)
}

struct DeviceSpeechInventory: Equatable {
    let apiPresent: Bool
    let available: Bool
    let supported: [String]
    let installed: [String]
}

enum DeviceSpeechError: LocalizedError {
    case unsupported, audio

    var errorDescription: String? {
        switch self {
        case .unsupported: return "On-device speech recognition is not available."
        case .audio: return "The caption audio could not be read."
        }
    }
}

enum DeviceSpeechEngine {
    static let osRequirement = "On-device captions need iOS 26 or tvOS 26."

    static func support(language: String) async -> DeviceSpeechSupport {
        guard #available(iOS 26, tvOS 26, *) else { return .unavailable(osRequirement) }
        guard SpeechTranscriber.isAvailable else {
            return .unavailable("This device cannot run Apple's on-device speech recognizer.")
        }
        var requested = Locale.Components(identifier: language)
        if Locale.current.language.languageCode?.identifier == language {
            requested.languageComponents.region = Locale.current.region
        }
        guard let locale = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(components: requested)) else {
            let name = Locale.current.localizedString(forLanguageCode: language) ?? language
            return .unavailable("Apple's on-device recognizer does not support \(name) here.")
        }
        switch await AssetInventory.status(forModules: [transcriber(locale)]) {
        case .installed: return .installed(locale)
        case .unsupported: return .unavailable("Apple offers no on-device model for this language.")
        default: return .downloadable(locale)
        }
    }

    /// Download the system language model. Only ever called from a viewer's
    /// own action.
    static func install(_ locale: Locale, progress: @escaping @MainActor (Double) -> Void) async throws {
        guard #available(iOS 26, tvOS 26, *) else { throw DeviceSpeechError.unsupported }
        guard let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber(locale)])
        else { return }
        let reporting = Task { @MainActor in
            while !Task.isCancelled {
                progress(request.progress.fractionCompleted)
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
        defer { reporting.cancel() }
        try await request.downloadAndInstall()
    }

    /// Words and their times, relative to the start of `wav`.
    static func transcribe(wav: Data, locale: Locale) async throws -> [DeviceWord] {
        guard #available(iOS 26, tvOS 26, *) else { throw DeviceSpeechError.unsupported }
        let module = transcriber(locale)
        let source = try DeviceCaptionAudio.buffer(wav: wav)
        guard source.frameLength > 0 else { return [] }
        guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [module]) else {
            throw DeviceSpeechError.unsupported
        }
        let buffer = try DeviceCaptionAudio.convert(source, to: format)
        // One analyzer per window; the model itself stays loaded between them.
        let analyzer = SpeechAnalyzer(modules: [module],
                                      options: .init(priority: .utility, modelRetention: .lingering))
        let collected = Task { () throws -> [DeviceWord] in
            var words: [DeviceWord] = []
            for try await result in module.results where result.isFinal {
                words.append(contentsOf: self.words(result.text))
            }
            return words
        }
        let (stream, input) = AsyncStream.makeStream(of: AnalyzerInput.self)
        input.yield(AnalyzerInput(buffer: buffer))
        input.finish()
        return try await drain(
            collected,
            feed: {
                guard let last = try await analyzer.analyzeSequence(stream) else { return false }
                try await analyzer.finalizeAndFinish(through: last)
                return true
            },
            abandon: { await analyzer.cancelAndFinishNow() })
    }

    /// Feed the recognizer and collect its words. The results are awaited only
    /// after `feed` says it finalized the input, which is what ends them; every
    /// other way out cancels the collector without waiting for it.
    static func drain(_ collected: Task<[DeviceWord], Error>,
                      feed: () async throws -> Bool,
                      abandon: @escaping @Sendable () async -> Void) async throws -> [DeviceWord] {
        do {
            return try await withTaskCancellationHandler {
                guard try await feed() else {
                    collected.cancel()
                    await abandon()
                    return []
                }
                try Task.checkCancellation()
                return try await collected.value
            } onCancel: {
                collected.cancel()
                Task { await abandon() }
            }
        } catch {
            collected.cancel()
            await abandon()
            throw error
        }
    }

    static func inventory() async -> DeviceSpeechInventory {
        guard #available(iOS 26, tvOS 26, *) else {
            return DeviceSpeechInventory(apiPresent: false, available: false, supported: [], installed: [])
        }
        let supported = await SpeechTranscriber.supportedLocales.map(\.identifier).sorted()
        let installed = await SpeechTranscriber.installedLocales.map(\.identifier).sorted()
        return DeviceSpeechInventory(apiPresent: true, available: SpeechTranscriber.isAvailable,
                                     supported: supported, installed: installed)
    }

    @available(iOS 26, tvOS 26, *)
    private static func transcriber(_ locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [],
                          attributeOptions: [.audioTimeRange])
    }

    @available(iOS 26, tvOS 26, *)
    private static func words(_ text: AttributedString) -> [DeviceWord] {
        var words: [DeviceWord] = []
        var leading = ""
        for run in text.runs {
            let value = String(text[run.range].characters)
            if let range = run.audioTimeRange, range.start.isNumeric, range.end.isNumeric {
                words.append(DeviceWord(startMs: Int(range.start.seconds * 1000),
                                        endMs: Int(range.end.seconds * 1000), text: leading + value))
                leading = ""
            } else if words.isEmpty {
                leading += value
            } else {
                // Spaces and punctuation carry no time of their own.
                words[words.count - 1].text += value
            }
        }
        return words
    }
}

/// The server's window is canonical 16 kHz mono 16-bit WAV.
enum DeviceCaptionAudio {
    static let sampleRate = 16_000.0

    /// The `data` chunk of a mono 16-bit 16 kHz WAV document.
    static func samples(wav: Data) throws -> Data {
        let bytes = [UInt8](wav)
        func word(_ at: Int) -> Int { Int(bytes[at]) | Int(bytes[at + 1]) << 8 }
        func long(_ at: Int) -> Int { word(at) | word(at + 2) << 16 }
        guard bytes.count >= 12, Array(bytes[0..<4]) == Array("RIFF".utf8),
              Array(bytes[8..<12]) == Array("WAVE".utf8) else { throw DeviceSpeechError.audio }
        var offset = 12
        var described = false
        while offset + 8 <= bytes.count {
            let id = String(decoding: bytes[offset..<offset + 4], as: UTF8.self)
            let size = long(offset + 4), body = offset + 8
            guard size >= 0, body + size <= bytes.count else { throw DeviceSpeechError.audio }
            if id == "fmt " {
                guard size >= 16, word(body) == 1, word(body + 2) == 1, long(body + 4) == Int(sampleRate),
                      word(body + 14) == 16 else { throw DeviceSpeechError.audio }
                described = true
            } else if id == "data" {
                guard described else { throw DeviceSpeechError.audio }
                return Data(bytes[body..<body + (size & ~1)])
            }
            offset = body + size + (size & 1)
        }
        throw DeviceSpeechError.audio
    }

    static func buffer(wav: Data) throws -> AVAudioPCMBuffer {
        let pcm = try samples(wav: wav)
        let frames = AVAudioFrameCount(pcm.count / 2)
        guard let format = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: sampleRate,
                                         channels: 1, interleaved: false),
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: max(1, frames)),
              let channel = buffer.int16ChannelData else { throw DeviceSpeechError.audio }
        buffer.frameLength = frames
        if frames > 0 {
            pcm.withUnsafeBytes { raw in
                if let base = raw.baseAddress { memcpy(channel[0], base, Int(frames) * 2) }
            }
        }
        return buffer
    }

    static func convert(_ buffer: AVAudioPCMBuffer, to format: AVAudioFormat) throws -> AVAudioPCMBuffer {
        if buffer.format == format { return buffer }
        let capacity = AVAudioFrameCount(Double(buffer.frameLength) * format.sampleRate / buffer.format.sampleRate) + 1024
        guard let converter = AVAudioConverter(from: buffer.format, to: format),
              let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity)
        else { throw DeviceSpeechError.audio }
        converter.primeMethod = .none
        var supplied = false
        var failure: NSError?
        let status = converter.convert(to: output, error: &failure) { _, state in
            if supplied { state.pointee = .endOfStream; return nil }
            supplied = true
            state.pointee = .haveData
            return buffer
        }
        guard status != .error, failure == nil else { throw DeviceSpeechError.audio }
        return output
    }
}
