import Foundation

/// The Live TV session as the shared playback info model reads it: the same
/// pages, rows and rules as the player, with the Live edge and reception
/// topic (design §2.6). Nothing here draws; `snapshot()` feeds
/// `PlaybackInfoModel.build`.
@MainActor
struct LiveTvPlaybackInfoSource {
    let channel: LiveTvChannel
    let programmeTitle: String?
    /// The attached session, the key a `sent_stream` must carry.
    let sessionId: String?
    let status: LiveTvStatus?
    let delivery: LiveTvDelivery?
    let player: LiveTvPlayerFacts
    let state: PlaybackInfoState
    var audioRoute: String? = AudioRouteFacts.current().displayText

    var plan: LiveTvDelivery? { status?.delivery ?? delivery }

    /// Copy of both tracks is a direct stream; any encode is a transcode. The
    /// reason is the plan's own words (the `reason` reading), never one made
    /// up here.
    var method: MarqueePlaybackMethod {
        // Before the plan arrives nothing is known about the delivery.
        guard let plan else { return MarqueePlaybackMethod(kind: .pending, reason: nil) }
        if plan.videoAction == "copy" && plan.audioAction == "copy" {
            return MarqueePlaybackMethod(kind: .directStream, reason: nil)
        }
        return MarqueePlaybackMethod(kind: .transcode, reason: nil)
    }

    var acceptedSentStream: SentStream? {
        guard let sessionId else { return nil }
        return SentStreamKey(kind: "live_tv", id: sessionId).accept(status?.sentStream)
    }

    func snapshot() -> PlaybackInfoSnapshot {
        var readings = [String: PlaybackInfoReading]()
        for field in PlaybackInfoModel.offered(.liveTv) {
            if let reading = reading(field.id) { readings[field.id] = reading }
        }
        var absences = [String: PlaybackInfoAbsence]()
        // Before the first status nothing is known about the tuner yet.
        if let status {
            if status.signal.map({ [$0.strengthPercent, $0.qualityPercent, $0.symbolQualityPercent].allSatisfy { $0 == nil } }) ?? true {
                absences["reception"] = .unsupported("this tuner reports no signal data")
            }
        } else {
            absences["reception"] = .pending
        }
        let source = plan?.source
        let observation = channel.sourceFormat.flatMap {
            $0.observedAt + 1_200 > Int64(player.asOf.timeIntervalSince1970) ? $0 : nil
        }
        let facts = PlaybackSourceFacts(
            width: source?.width ?? observation?.videoWidth,
            height: source?.height ?? observation?.videoHeight,
            dynamicRange: nil,
            videoCodec: source?.videoCodec,
            frameRate: source?.frameRate.flatMap { $0.num > 0 && $0.den > 0 ? Double($0.num) / Double($0.den) : nil }
        )
        return PlaybackInfoSnapshot(
            kind: .liveTv, title: programmeTitle ?? channel.title, state: state, method: method,
            readings: readings, absences: absences, source: facts, sent: acceptedSentStream
        )
    }

    private static func seconds(_ value: Double?) -> PlaybackInfoReading? {
        value.map { PlaybackInfoReading(value: String(format: "%.1f s", max(0, $0))) }
    }

    private static func percent(_ value: Int?) -> PlaybackInfoReading? {
        value.map { PlaybackInfoReading(value: "\($0)%") }
    }

    // swiftlint:disable:next cyclomatic_complexity
    func reading(_ id: String) -> PlaybackInfoReading? {
        let picture = LiveTvPictureInfo(delivery: plan, channel: channel, now: player.asOf)
        switch id {
        case "method":
            return PlaybackInfoReading(value: method.label)
        case "reason":
            return picture.reason.map { PlaybackInfoReading(value: $0) }
        case "build":
            return PlaybackInfoReading(value: PlayerPlaybackInfoSource.buildLabel)
        case "transport":
            return PlaybackInfoReading(value: "Segmented HLS · Apple AVPlayer")
        case "session":
            return sessionId.map { PlaybackInfoReading(value: $0) }
        case "source_video":
            return channel.sourceFormatDescription.map { PlaybackInfoReading(value: $0) }
        case "source_resolution":
            return picture.sourceFrame.map { PlaybackInfoReading(value: $0, note: picture.sourceNote) }
        case "source_pixel_aspect":
            return picture.sourcePixelAspect.map { PlaybackInfoReading(value: $0) }
        case "source_display_aspect":
            return picture.sourceDisplayAspect.map { PlaybackInfoReading(value: $0, note: "Derived from source frame and pixel aspect") }
        case "frame_comparison":
            return picture.frameComparison.map { PlaybackInfoReading(value: $0) }
        case "decode_resolution":
            return player.resolution.map { PlaybackInfoReading(value: $0) }
        case "device_audio":
            return audioRoute.map { PlaybackInfoReading(value: $0) }
        case "subtitles":
            return player.captionStatus.map { PlaybackInfoReading(value: $0) }
        case "player_state":
            return PlaybackInfoReading(value: state.word, tone: state.tone, symbol: state.symbol)
        case "client_loaded":
            return Self.seconds(player.bufferedSeconds)
        case "live_edge":
            return Self.seconds(player.behindEdgeSeconds)
        case "reception_strength":
            return Self.percent(status?.signal?.strengthPercent)
        case "reception_quality":
            return Self.percent(status?.signal?.qualityPercent)
        case "reception_symbol_quality":
            return Self.percent(status?.signal?.symbolQualityPercent)
        case "observed_rate":
            return player.observedBitrate.map { PlaybackInfoReading(value: PlaybackInfoFormat.bitrate(Int($0)), note: "Player estimate") }
        case "stalls":
            return player.stalls.map { PlaybackInfoReading(value: String($0)) }
        case "status":
            // Live TV publishes session phases. Translate only the phases
            // reported by session_phase_name into the shared job vocabulary.
            let job: String
            switch status?.state {
            case "starting": job = "waiting"
            case "active", "provisional": job = "running"
            case "failed": job = "failed"
            default: return nil
            }
            var reading = PlaybackServerJobState.reading(producerState: job, suspended: nil, holdReason: nil)
            if status?.state == "provisional" { reading?.note = "Plan not yet confirmed" }
            return reading
        case "encoder":
            guard plan?.videoAction == "encode", let encoder = status?.encoder,
                  !encoder.isEmpty, encoder != "pending" else { return nil }
            let owner = status?.ownerNodeId.isEmpty == false ? " on \(status!.ownerNodeId)" : ""
            return PlaybackInfoReading(value: encoder + owner)
        default:
            return nil
        }
    }
}
