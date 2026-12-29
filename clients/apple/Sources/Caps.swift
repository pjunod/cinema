import AVFoundation
import Combine
import CoreMedia
import Foundation
import os
import UIKit
import VideoToolbox

struct DeviceCaps: Codable, Equatable {
    var v: Int = 2
    let client: ClientInfo
    let video: [VideoCaps]
    let audio: [String]
    /// The current route's reach per codec (AUDIO-RESOLVED-INDEPENDENTLY.md
    /// §3.1). Empty (encoded as `[]`) is the legacy contract: the server
    /// treats an empty list exactly like an absent one.
    var audioSinks: [AudioSinkClaim] = []
    /// `2` when `audioSinks` carries per-entry `evidence`; nil (omitted) for
    /// the legacy document, whose fields and bytes stay as they were.
    var audioSinkVersion: Int? = nil
    let containers: [String]
    let transports: [String]
    var progressiveHevcSampleEntries: [String]? = nil
    // Independent HLS/fMP4 transport claim; unknown is omitted.
    var hlsHevcSampleEntries: [String]? = nil
    /// Overlay protocols this client can draw. `PGSOverlay.swift` implements
    /// `pgs-v1`, so it is claimed unconditionally — the renderer is compiled
    /// in, not a runtime capability.
    var subtitleOverlays: [String] = [PGSOverlayPolicy.protocolName]
    let dvTransport: String
    var display: DisplayCaps
    var learnedLimits: [LearnedLimit] = []
}

struct AudioSinkClaim: Codable, Equatable {
    let codec: String
    let maxChannels: Int
    /// The legacy reading of `evidence.passthrough`, kept equal to it so a
    /// reader that predates the evidence reaches the same answer.
    let passthrough: Bool
    let sampleRatesHz: [Int]
    /// How this route reproduces `codec` (AUDIO-TRANSPORT-PARITY-PLAN.md §3.3).
    /// Present on every entry exactly when the document carries
    /// `audio_sink_version`; an older document omits it.
    var evidence: AudioSinkEvidence? = nil
}

/// The versioned audio-sink evidence. The server requires at least one of
/// `decode`, `offload` or `passthrough`, and `objects` only for a codec that
/// can carry object audio (TrueHD, E-AC-3 JOC, DTS:X).
struct AudioSinkEvidence: Codable, Equatable {
    let decode: Bool
    let offload: Bool
    let passthrough: Bool
    let objects: Bool
    /// A codec input ceiling stays constant when the same decoder mixes down
    /// for a smaller route. Leave unmeasured ceilings absent.
    var decodeMaxChannels: Int? = nil
    /// Layouts at which this build was qualified to play the server's own
    /// lossless re-encode of this codec in muxed fMP4. Only a device receipt
    /// adds one; absent keeps the server on the lossy ladder.
    var losslessEncodeLayouts: [String]? = nil
    /// Layouts at which this build was qualified to play the server's live
    /// object render of TrueHD Atmos (integer PCM in muxed fMP4). Only a
    /// device receipt adds one; absent keeps the server on the lossless bed.
    var objectRenderLayouts: [String]? = nil
}

/// What the active audio route can reproduce, read once per capability
/// snapshot so the claim and every session derived from it describe one route.
///
/// Every field is a property of the route, never of what is playing on it:
/// `AVAudioSession.renderingMode` would say Atmos only while Atmos content
/// plays, and a claim that followed it would reopen the session it caused.
struct AudioRouteFacts: Equatable {
    /// `AVAudioSession.maximumOutputNumberOfChannels`.
    let outputChannels: Int
    /// The first current output's `AVAudioSession.Port` raw value
    /// (`"HDMIOutput"`, `"Speaker"`, …), for diagnostics only; nil when the
    /// route has no output.
    var port: String? = nil
    /// Any current output reports `isSpatialAudioEnabled`: the renderer at the
    /// end of the route spatialises multichannel and object audio (an Atmos
    /// sound bar or receiver, spatial headphones).
    var spatial: Bool = false

    static func current() -> AudioRouteFacts {
        let session = AVAudioSession.sharedInstance()
        let outputs = session.currentRoute.outputs
        return AudioRouteFacts(
            outputChannels: session.maximumOutputNumberOfChannels,
            port: outputs.first?.portType.rawValue,
            spatial: outputs.contains { $0.isSpatialAudioEnabled }
        )
    }

    /// Only the panel reads the active format. It can change with the
    /// soundtrack and must never renegotiate the route that produced it.
    static func currentOutputText() -> String {
        let session = AVAudioSession.sharedInstance()
        return current().outputText(channels: session.outputNumberOfChannels, sampleRate: session.sampleRate)
    }

    func outputText(channels: Int, sampleRate: Double) -> String {
        guard let port else { return "No output" }
        var parts = [Self.portName(port)]
        if channels > 0 { parts.append("\(channels) ch") }
        if sampleRate.isFinite && (1...999_999).contains(sampleRate) {
            parts.append("\(Int(sampleRate.rounded())) Hz")
        }
        if spatial { parts.append("Spatial enabled") }
        return parts.joined(separator: " · ")
    }

    static func portName(_ raw: String) -> String {
        switch raw {
        case AVAudioSession.Port.HDMI.rawValue: return "HDMI"
        case AVAudioSession.Port.builtInSpeaker.rawValue: return "Built-in speaker"
        case AVAudioSession.Port.builtInReceiver.rawValue: return "Built-in receiver"
        case AVAudioSession.Port.headphones.rawValue: return "Headphones"
        case AVAudioSession.Port.bluetoothA2DP.rawValue: return "Bluetooth"
        case AVAudioSession.Port.bluetoothLE.rawValue: return "Bluetooth LE"
        case AVAudioSession.Port.bluetoothHFP.rawValue: return "Bluetooth HFP"
        case AVAudioSession.Port.airPlay.rawValue: return "AirPlay"
        case AVAudioSession.Port.usbAudio.rawValue: return "USB audio"
        case AVAudioSession.Port.lineOut.rawValue: return "Line out"
        case AVAudioSession.Port.carAudio.rawValue: return "CarPlay"
        case AVAudioSession.Port.displayPort.rawValue: return "DisplayPort"
        case AVAudioSession.Port.thunderbolt.rawValue: return "Thunderbolt"
        default: return raw
        }
    }
}

struct ClientInfo: Codable, Equatable {
    let kind: String
    let build: String
    let ua: String
}

struct VideoCaps: Codable, Equatable {
    let codec: String
    var profiles: [String]?
    var maxHeight: Int?
    var maxWidth: Int? = nil
    var maxFrameRate: DecoderFrameRate? = nil
    let present: [String]
    var dvProfiles: [Int]?
}

struct DecoderFrameRate: Codable, Equatable, Sendable {
    let numerator: Int
    let denominator: Int
}

struct PresentationTarget: Codable, Equatable, Sendable {
    let widthPx: Int
    let heightPx: Int
    let revision: UInt64
}

/// Where a peak came from. Apple only ever produces `.viewer`: the platform
/// reports EDR headroom, not a nit value, so there is nothing to derive.
/// `.platform` exists so the wire vocabulary matches the server's.
enum DisplayPeakSource: String, Codable, Equatable {
    case platform
    case viewer
}

struct DisplayCaps: Codable, Equatable {
    let hdr: Bool
    let dolbyVision: Bool
    var presentationTarget: PresentationTarget? = nil
    /// The display's peak luminance, `display.max_nits`. Both peak fields are
    /// nil (and so absent from the document) when the viewer chose Auto.
    var maxNits: Int? = nil
    var peakSource: DisplayPeakSource? = nil

    /// A live playback keeps the peak admitted at its first decision, even an
    /// unknown one, while other display facts refresh (Android's
    /// `DisplayCaps.withPeakFrom`). With nothing retained yet this playback
    /// has no admitted peak, so the current document stands.
    func withPeak(from retained: DisplayCaps?) -> DisplayCaps {
        guard let retained else { return self }
        var copy = self
        copy.maxNits = retained.maxNits
        copy.peakSource = retained.peakSource
        return copy
    }
}

/// Native learned limits are M6 work. The type mirrors the accepted document
/// so adding them later cannot tempt a second, almost-compatible wire shape.
struct LearnedLimit: Codable, Equatable {
    let identity: String
    let label: String
    let lost: Int
    let secs: Int
    let rate: Int
    let atMs: Int
}

/// One live probe result expressed in both protocols. A mixed-fleet fallback
/// must not re-read the display after the POST: the decision and every session
/// derived from it need one immutable description of the output route.
struct CapabilitySnapshot: Equatable {
    let document: DeviceCaps
    let legacyQuery: [URLQueryItem]
}

/// Runtime playback capabilities for this Apple device, sent to `/decision` so
/// the server only transcodes what AVPlayer/VideoToolbox genuinely can't take.
/// Apple's shape differs from Android's: AVPlayer direct-plays MP4/MOV/M4V (not
/// MKV/TS), plays AAC/AC3/E-AC3 (never DTS/TrueHD), and HEVC/AV1 ride hardware
/// decode where present — so MKV or DTS files come back as HLS instead.
enum Caps {
    // Request-local geometry survives suspension without a global "latest player".
    enum PresentationContext {
        @TaskLocal static var target: PresentationTarget?
        /// The display of this playback's first admitted decision. A later
        /// decision for the same playback takes its peak from here instead of
        /// Settings, so a changed setting applies to the next playback only.
        @TaskLocal static var admittedDisplay: DisplayCaps?
    }
    private static let logger = Logger(subsystem: "tv.plurx.app", category: "capabilities")

    static func capsDocument(displayPeak: HDRDisplayPeak) -> DeviceCaps {
        snapshot(displayPeak: displayPeak).document
    }

    /// Capture the four live probes once, then spell that exact state in both
    /// protocols (the legacy query has no peak). Output format can change while a POST is in flight on tvOS.
    ///
    /// `displayPeak` is the viewer's setting, passed by whoever owns the
    /// `SettingsStore` this client was built with, so an injected store is the
    /// one that is read.
    static func snapshot(displayPeak: HDRDisplayPeak) -> CapabilitySnapshot {
        let audioRoute = AudioRouteFacts.current()
        let hevc = VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC)
        let av1 = VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1)
        let displayHDR = displayIsHDR
        let dolbyVision = dolbyVisionIsAvailable
        let device = UIDevice.current.model
        var legacyQuery = query(
            hevc: hevc,
            av1: av1,
            displayHDR: displayHDR,
            dolbyVision: dolbyVision
        )
        legacyQuery.append(URLQueryItem(name: "client", value: "apple"))
        legacyQuery.append(URLQueryItem(name: "device", value: device))
        let snapshot = legacyQuery.map { "\($0.name)=\($0.value ?? "")" }.joined(separator: " ")
        logger.info("runtime playback capabilities: \(snapshot, privacy: .public) audio route channels=\(audioRoute.outputChannels, privacy: .public) port=\(audioRoute.port ?? "none", privacy: .public) spatial=\(audioRoute.spatial, privacy: .public)")
        return CapabilitySnapshot(
            document: capsDocument(
                hevc: hevc,
                av1: av1,
                displayHDR: displayHDR,
                dolbyVision: dolbyVision,
                audioRoute: audioRoute,
                hlsHevcSampleEntries: hlsHevcSampleEntries(),
                displayPeak: displayPeak
            ),
            legacyQuery: legacyQuery
        )
    }

    /// Pure spelling of caps v2. AVFoundation stays outside this half so an
    /// HDR10-only output and a Dolby Vision output are independently testable.
    static func capsDocument(
        hevc: Bool,
        av1: Bool,
        displayHDR: Bool,
        dolbyVision: Bool,
        audioRoute: AudioRouteFacts? = nil,
        hlsHevcSampleEntries: [String]? = nil,
        displayPeak: HDRDisplayPeak? = nil
    ) -> DeviceCaps {
        let supportsDolbyVision = hevc && displayHDR && dolbyVision
        let present = displayHDR ? ["sdr", "pq", "hlg"] : ["sdr"]
        var video = [VideoCaps(codec: "h264", present: present)]
        if hevc {
            video.append(VideoCaps(
                codec: "hevc",
                profiles: ["main", "main10"],
                present: present,
                dvProfiles: supportsDolbyVision ? [5, 8] : nil
            ))
        }
        if av1 {
            video.append(VideoCaps(codec: "av1", profiles: ["main"], present: present))
        }

        #if os(tvOS)
        let kind = "tvos"
        #else
        let kind = "ios"
        #endif

        return DeviceCaps(
            client: ClientInfo(
                kind: kind,
                build: String(
                    (Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "")
                        .prefix(48)
                ),
                ua: String(UIDevice.current.model.prefix(160))
            ),
            video: video,
            // AVPlayer handles these audio codecs; DTS / TrueHD are
            // deliberately out.
            audio: ["aac", "ac3", "eac3", "alac", "mp3"],
            audioSinks: audioRoute.map { audioSinks(route: $0) } ?? [],
            audioSinkVersion: audioRoute == nil ? nil : audioSinkVersion,
            // Audio containers belong here too: omitting M4B made a playable
            // audiobook enter the video HLS copy path and fail before its
            // first frame-equivalent audio sample on physical devices.
            containers: ["mp4", "mov", "m4v", "m4a", "m4b", "mp3", "aac", "flac", "wav"],
            transports: ["progressive", "hls", SharedPlaybackTimeline.capability, SplitHLSAudio.capability],
            // AVPlayer's progressive HEVC path is conservatively admitted
            // only for the hvc1 sample entry. HLS remains available for a
            // server-normalized copy whose progressive output uses another
            // label.
            progressiveHevcSampleEntries: hevc ? ["hvc1"] : nil,
            hlsHevcSampleEntries: hlsHevcSampleEntries,
            // AVPlayer accepts P5/P8, but a raw progressive MP4 can advance
            // with audio and report DV while rendering black. Preserved DV
            // therefore always rides the normalized copy-video HLS envelope.
            dvTransport: "hls",
            display: DisplayCaps(
                hdr: displayHDR,
                dolbyVision: supportsDolbyVision,
                // Only a viewer-chosen peak is ever sent; Auto sends neither key.
                maxNits: displayPeak?.nits,
                peakSource: displayPeak?.nits == nil ? nil : .viewer
            )
        )
    }

    // HLS supplies the playlist and fMP4 supplies the HEVC/AAC sample entries.
    // AVFoundation accepts the playlist MIME type alone. A codecs parameter
    // there makes the probe refuse combinations it accepts in the media type.
    static func hlsHevcSampleEntries(
        isPlayable: (String) -> Bool = AVURLAsset.isPlayableExtendedMIMEType
    ) -> [String] {
        guard isPlayable("application/vnd.apple.mpegurl") else { return [] }
        let codecs = ["hvc1.1.6.L93.B0", "hvc1.1.6.L120.B0", "hvc1.1.6.L153.B0",
                      "hvc1.2.4.L120.B0", "hvc1.2.4.L153.B0"]
        let supported = codecs.allSatisfy { codec in
            isPlayable("video/mp4; codecs=\"\(codec),mp4a.40.2\"")
        }
        return supported ? ["hvc1"] : []
    }

    /// The legacy query carries no display peak, so the setting is irrelevant here.
    static func query() -> [URLQueryItem] {
        snapshot(displayPeak: .auto).legacyQuery
    }

    /// The `audio_sink_version` this client speaks.
    static let audioSinkVersion = 2

    /// Pure, canonical spelling of the route claim: equal route facts give
    /// equal claims, and facts that differ only in what the claim does not
    /// say (the port's name, a stereo route read as 0 or 1 channel) give equal
    /// claims too, so comparing claims is how a route change is judged.
    ///
    /// AVPlayer decodes every listed codec itself and resamples what it
    /// decodes, so each one reaches the route's channel count (floored at
    /// stereo, capped at 7.1). tvOS and iOS never pass a bitstream through:
    /// AC-3/E-AC-3 leave the device as LPCM or Dolby MAT, so `passthrough` is
    /// false everywhere and `decode` true. Object audio is claimed for E-AC-3
    /// (JOC) only when the route reports spatial rendering. FLAC is claimed
    /// so the server's lossless rung can keep a TrueHD or DTS-HD MA bed
    /// sample-exact: AVPlayer decodes FLAC 5.1/7.1 in HLS fMP4 at full channel
    /// count on tvOS (Bedroom Apple TV receipt, AUDIO-CARRIER-QUALIFICATION.md),
    /// and FLAC itself stops at 8 channels. Only the tvOS build declares those
    /// two layouts as tested; iOS has no receipt and keeps the lossy ladder.
    /// The FLAC layout receipt is per platform build (see `audioSinks`), and
    /// so is the tvOS-only 7.1.4 PCM sink that receives the object render.
    #if os(tvOS)
    static let isTVOS = true
    #else
    static let isTVOS = false
    #endif

    static func audioSinks(route: AudioRouteFacts) -> [AudioSinkClaim] {
        audioSinks(route: route, tvOS: isTVOS)
    }

    static func audioSinks(route: AudioRouteFacts, tvOS: Bool) -> [AudioSinkClaim] {
        let channels = min(8, max(2, route.outputChannels))
        let decoded = [44_100, 48_000, 88_200, 96_000]
        let dolby = [32_000, 44_100, 48_000]
        func sink(_ codec: String, _ rates: [Int], decodeLimit: Int? = nil, objects: Bool = false,
                  tested: [String]? = nil) -> AudioSinkClaim {
            AudioSinkClaim(
                codec: codec, maxChannels: min(channels, decodeLimit ?? channels),
                passthrough: false, sampleRatesHz: rates,
                evidence: AudioSinkEvidence(
                    decode: true, offload: false, passthrough: false, objects: objects,
                    decodeMaxChannels: decodeLimit, losslessEncodeLayouts: tested
                )
            )
        }
        var sinks = [
            sink("aac", decoded),
            sink("ac3", dolby, decodeLimit: 6),
            sink("eac3", dolby, objects: route.spatial),
            sink("alac", decoded),
            sink("flac", decoded, decodeLimit: 8, tested: tvOS ? ["5.1(side)", "7.1"] : nil),
            sink("mp3", [32_000, 44_100, 48_000], decodeLimit: 2),
        ]
        if tvOS {
            // The server's object render: 7.1.4 integer PCM, which AVPlayer
            // plays at 12 and 16 channels and the Apple TV carries, heights
            // included, inside Dolby MAT (Bedroom Apple TV receipt,
            // AUDIO-CARRIER-QUALIFICATION.md). Unlike FLAC it is not capped at
            // 8, so it reports the route's own count up to 16; the server
            // plans the render only for a route of at least 12.
            sinks.append(AudioSinkClaim(
                codec: "pcm_s24le", maxChannels: min(16, max(2, route.outputChannels)),
                passthrough: false, sampleRatesHz: [48_000],
                evidence: AudioSinkEvidence(
                    decode: true, offload: false, passthrough: false, objects: false,
                    decodeMaxChannels: 16, objectRenderLayouts: ["7.1.4"]
                )
            ))
        }
        return sinks
    }

    /// Pure spelling of the wire capabilities. Keeping AVFoundation outside
    /// this half makes the important distinction regression-testable: a
    /// display may support HDR10 without supporting Dolby Vision.
    static func query(
        hevc: Bool,
        av1: Bool,
        displayHDR: Bool,
        dolbyVision: Bool
    ) -> [URLQueryItem] {
        var vcodec = ["h264"]
        if hevc { vcodec.append("hevc") }
        if av1 { vcodec.append("av1") }
        // AVPlayer handles these audio codecs; DTS / TrueHD are deliberately out.
        let acodec = ["aac", "ac3", "eac3", "alac", "mp3"]
        // Containers AVPlayer will direct-play from a progressive URL. Audio
        // containers matter here too: omitting M4B made a perfectly playable
        // audiobook enter the video-oriented HLS copy path and fail before
        // its first frame-equivalent audio sample on physical devices.
        let container = ["mp4", "mov", "m4v", "m4a", "m4b", "mp3", "aac", "flac", "wav"]
        let supportsDolbyVision = hevc && displayHDR && dolbyVision

        return [
            URLQueryItem(name: "vcodec", value: vcodec.joined(separator: ",")),
            URLQueryItem(name: "acodec", value: acodec.joined(separator: ",")),
            URLQueryItem(name: "container", value: container.joined(separator: ",")),
            URLQueryItem(name: "hdr", value: displayHDR ? "1" : "0"),
            // Legacy translation needs this per-codec fact to derive the same
            // HDR transcode target as v2's HEVC `present: ["pq"]` entry.
            URLQueryItem(name: "hdr10t", value: hevc && displayHDR ? "1" : "0"),
            // Generic HDR eligibility must not be promoted into a Dolby
            // Vision claim. On an HDR10-only output that overclaim makes the
            // server preserve DV metadata, AVPlayer rejects the stream, and
            // the compatibility retry needlessly tone-maps it all the way to
            // SDR. A conservative DV=0 lets the server expose the untouched
            // HDR10-compatible base instead.
            // Profile 5 and 8 are advertised explicitly so the server never
            // mistakes support for those delivery profiles as support for
            // Blu-ray Profile 7.
            URLQueryItem(name: "dv", value: supportsDolbyVision ? "1" : "0"),
            URLQueryItem(
                name: "dvprofile",
                value: supportsDolbyVision ? "5,8" : ""
            ),
            // AVPlayer's decoder accepts P5/P8 but raw progressive MP4 is not
            // a reliable DV delivery envelope: it can advance with audio and
            // report Dolby Vision while rendering black. Ask the server for a
            // copy-video HLS remux whenever it preserves DV. No samples are
            // re-encoded; the signaling/transport alone is normalized.
            URLQueryItem(name: "dvhls", value: "1"),
        ]
    }

    /// True when this device can present HDR to its current display — mirrors
    /// the server's tone-map-on-SDR rule.
    ///
    /// This is also the *whole* of what the dynamic-range badge is allowed to
    /// know about rendering (MEDIA-BADGES-PLAN.md §2.2): AVFoundation exposes
    /// nothing public about which HLS variant is active, and EDR-headroom
    /// polling is a stated non-goal. Read live rather than cached — an Apple TV
    /// whose output format changes in Settings changes this answer without the
    /// app relaunching.
    ///
    /// On iOS a captured screen (screen recording, mirroring, AirPlay screen
    /// sharing, Xcode's UI-test video) counts as SDR. While captured, AVPlayer
    /// refuses every `VIDEO-RANGE=PQ` variant with -11868
    /// (`noCompatibleAlternatesForExternalDisplay`), yet
    /// `eligibleForHDRPlayback` stays true. Claiming HDR then gets an HDR10 or
    /// Dolby Vision copy that cannot start. Measured on an iPhone Air on
    /// 2026-12-20: one build and the same masters played standalone and failed
    /// under UI-test recording. Mirroring to an HDR TV also reads as captured;
    /// SDR there is conservative but plays. tvOS is not gated: an Apple TV
    /// under the same recording played HDR10, and tvOS answers -11868 with its
    /// Match Content wait instead.
    static var displayIsHDR: Bool {
        presentsHDR(eligible: AVPlayer.eligibleForHDRPlayback, captured: ScreenCapture.shared.isCaptured)
    }

    /// Pure half of `displayIsHDR`, so the platform split is testable.
    nonisolated static func presentsHDR(eligible: Bool, captured: Bool) -> Bool {
        #if os(iOS)
        eligible && !captured
        #else
        eligible
        #endif
    }

    /// The format-specific signal is the only public API that can distinguish
    /// a Dolby Vision output from an HDR10-only one. Apple deprecated it in
    /// iOS/tvOS 26 in favor of generic HDR eligibility, but that replacement
    /// deliberately does not name a format. The old property remains present
    /// and display-aware on 26, so use its DV bit as a compatibility signal and
    /// still require `displayIsHDR` in `query` before making the wire claim.
    ///
    /// Do not replace this with `eligibleForHDRPlayback` alone: that promotes
    /// an HDR10-only HDMI path to Dolby Vision and can hand AVPlayer a stream
    /// its current display cannot present.
    /// The control protocol's view of this device, from the same primitives
    /// the `/decision` query is built from. Pure half separated for the same
    /// reason that one is: a display may take HDR10 without taking Dolby
    /// Vision, and that distinction should be regression-testable rather than
    /// only observable on hardware.
    static func controlCapabilities(
        hevc: Bool,
        av1: Bool,
        displayHDR: Bool,
        dolbyVision: Bool,
        dualPlayerPreparation: Bool
    ) -> DynamicCapabilities {
        var codecs: [CodecPolicy] = [.h264]
        if hevc { codecs.append(.hevc) }
        if av1 { codecs.append(.av1) }
        var ranges: [DynamicRangePolicy] = [.sdr]
        if displayHDR {
            ranges.append(.hdr10)
            ranges.append(.hlg)
        }
        // The same overclaim guard `query` applies: generic HDR eligibility is
        // not a Dolby Vision claim, and asserting one on an HDR10-only output
        // makes the server preserve DV metadata AVPlayer then rejects.
        if hevc && displayHDR && dolbyVision { ranges.append(.dolbyVision) }
        return DynamicCapabilities(
            platform: "apple",
            // The protocol's own ceiling. This client's capability query has
            // never declared a height, and a number it cannot actually back
            // would be a claim rather than a capability.
            maxHeight: PlaybackControl.maximumHeight,
            codecs: codecs,
            dynamicRanges: ranges,
            // Measured, not assumed. M5.5 ran on hardware on 2026-09-01: both
            // required devices — iPhone 17 Pro Max and Apple TV 4K (3rd
            // generation) — completed 20/20 clean commits in *both* the
            // same-codec and the codec/HDR case, with zero predecessor and
            // zero post-commit stalls across eighty acknowledgements, each
            // holding two live `AVPlayer` pipelines with both outputs
            // producing frames.
            //
            // The first instrument set was rejected and the corrective pass
            // repaired it: 132-second fixtures so the runway varies and is
            // never full at acknowledgement, a copied pixel buffer whose
            // presentation timestamp is required to fall at or beyond the
            // commit boundary, and per-trial wire counts off the shaping
            // proxy. First-frame latency then separated the two cases —
            // 24-160 ms same-codec against 163-279 ms codec/HDR — where the
            // original instrument had returned an identical 1-4 ms for both.
            //
            // The Developer switch is the operator's explicit opt-in. The
            // readiness rows remain advisory and never rewrite this value:
            // M6's bare boolean cannot express per-recipe confidence, while
            // the visible explanation can name both the measured cohort and
            // the current server-priming limitation. `PREPARED_AXIS` prepares
            // only a resolution change today, which is narrower than what the
            // Apple cohort proved.
            //
            // System-wide memory and hardware decoder-slot count are recorded
            // unanswered, which the instrument review explicitly allowed: this
            // says two logical pipelines coexist, not that a second hardware
            // decoder slot exists.
            dualPlayerPreparation: dualPlayerPreparation
        )
    }

    static func controlCapabilities() -> DynamicCapabilities {
        controlCapabilities(
            hevc: VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC),
            av1: VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1),
            displayHDR: displayIsHDR,
            dolbyVision: dolbyVisionIsAvailable,
            dualPlayerPreparation: SettingsStore().preparedHandoffEnabled
        )
    }

    /// What the last directed quality change actually did, for the developer
    /// tab to show. **Advisory, and never gating**: nothing in this client
    /// reads either value back, and neither one can refuse a change, disable
    /// the handoff switch, or alter a capability. The standing rule is that
    /// features are not gated in code; these two strings exist so an operator
    /// looking at a device can tell a decline from a timeout from a fallback
    /// without a packet capture.
    @MainActor
    final class PreparedHandoffTelemetry: ObservableObject {
        static let shared = PreparedHandoffTelemetry()

        /// `committed 412 ms`, `declined`, `timed out`, `fell back`, and the
        /// handful of ordinary early exits.
        @Published private(set) var lastOutcome: String?
        /// The newest `delivery.preparation` seen on the wire: `staging`,
        /// `offered`, `none` — or nil on a server or relay that does not send
        /// the field at all, which is not a refusal.
        @Published private(set) var lastPreparation: String?
        /// M3's three readings for the last committed switch, or nil before
        /// any. Advisory like everything else here: nothing reads them back,
        /// and an unmeasured window is never read as a failure.
        @Published private(set) var lastSwitch: PreparedSwitchMeasurement.Reading?

        func note(outcome: String) { lastOutcome = outcome }
        func note(preparation: String?) { lastPreparation = preparation }
        func note(switch reading: PreparedSwitchMeasurement.Reading) { lastSwitch = reading }
        /// Tests share one process with the app. Nothing in the app calls it.
        func reset() {
            lastOutcome = nil
            lastPreparation = nil
            lastSwitch = nil
        }
    }

    /// The display half of `snapshot`, spelled as its document spells it.
    static var displayHDRClaim: DisplayHDRSource.Claim {
        let hdr = displayIsHDR
        return .init(hdr: hdr, dolbyVision: hdr && dolbyVisionIsAvailable
            && VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC))
    }

    private static var dolbyVisionIsAvailable: Bool {
        return AVPlayer.availableHDRModes.contains(.dolbyVision)
    }
}

/// Whether the foreground window scene's screen is being captured. The flag is
/// kept by the main actor (UIKit state) and read under a lock, because
/// `Caps.snapshot` also runs off the main actor. With no active scene it reads
/// false, so the HDR claim falls back to plain eligibility.
final class ScreenCapture: @unchecked Sendable {
    static let shared = ScreenCapture()
    private let lock = NSLock()
    private var captured = false
    private var observers: [NSObjectProtocol] = []

    var isCaptured: Bool {
        if Thread.isMainThread { MainActor.assumeIsolated { refresh() } }
        lock.lock(); defer { lock.unlock() }
        return captured
    }

    /// Starts following capture changes. Called once when the app's scene appears.
    @MainActor func start() {
        guard observers.isEmpty else { return }
        refresh()
        let center = NotificationCenter.default
        let update: @Sendable (Notification) -> Void = { _ in
            MainActor.assumeIsolated { ScreenCapture.shared.refresh() }
        }
        #if os(iOS)
        observers.append(center.addObserver(forName: UIScreen.capturedDidChangeNotification, object: nil,
                                            queue: .main, using: update))
        #endif
        observers.append(center.addObserver(forName: UIScene.didActivateNotification, object: nil,
                                            queue: .main, using: update))
    }

    /// Reads the capture state on the main actor. Tests replace it to prove
    /// that `Caps.displayIsHDR` follows this cache.
    @MainActor var reader: () -> Bool = ScreenCapture.foregroundSceneIsCaptured {
        didSet { refresh() }
    }

    @MainActor private func refresh() {
        let value = reader()
        lock.lock(); captured = value; lock.unlock()
    }

    @MainActor static func foregroundSceneIsCaptured() -> Bool {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            .filter { $0.session.role == .windowApplication }
        let active = scenes.first { $0.activationState == .foregroundActive }
            ?? scenes.first { $0.activationState == .foregroundInactive }
        return active?.screen.isCaptured ?? false
    }
}
