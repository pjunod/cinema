import SwiftUI

extension DeliveredAudio {
    /// The session's `delivered_audio` describes the soundtrack it was opened
    /// with; after an in-master switch to another track it describes nothing
    /// being played.
    static func forSelection(_ delivered: DeliveredAudio?, openedWith opened: Int?, selected: Int?) -> DeliveredAudio? {
        if let opened, let selected, opened != selected { return nil }
        return delivered
    }
}

/// Whether each HLS session plays a finished conversion (design §2.7): a
/// whole-file (VOD) encode is a cached transcode only when its session's
/// first status answer is already a finished, admitted encode. VOD says how
/// the server encodes, not that it has finished. Decided once per session id
/// and kept across a new session, so a transcode that finishes while it plays
/// stays a transcode, a session reads as one before its first answer, and a
/// rolled-back predecessor keeps its own decision. The web and Android decide
/// the same way.
struct CachedTranscodeDecisions: Equatable {
    private var finishedAtFirstAnswer: [String: Bool] = [:]

    /// The server answered for `session`: only its first answer decides.
    mutating func answered(session: String, status: PlaybackSessionStatus) {
        guard finishedAtFirstAnswer[session] == nil else { return }
        finishedAtFirstAnswer[session] = status.producerState == "complete" && status.admitted == true
    }

    /// A whole-file encode whose session's first answer was finished and admitted.
    func isCached(session: String?, isVOD: Bool) -> Bool {
        guard isVOD, let session else { return false }
        return finishedAtFirstAnswer[session] == true
    }
}

/// The HLS status poll as the Playback info panel sees it (design §2.7). A
/// failed poll keeps the last sample for this session, now stale, so the
/// panel can show it with its age and say the request failed; a success
/// replaces it, and a different session starts from nothing. Playback's own
/// recovery reads `PlayerController.sessionStatus` and is unaffected.
struct PanelStatusPoll {
    let sessionId: String
    /// The last successful response for `sessionId`.
    var sample: PlaybackSessionStatus?
    var sampledAt: Date?
    /// The latest poll failed.
    var failed = false

    static func next(_ current: PanelStatusPoll?, session: String, status: PlaybackSessionStatus?,
                     now: Date) -> PanelStatusPoll {
        if let status {
            return PanelStatusPoll(sessionId: session, sample: status, sampledAt: now, failed: false)
        }
        var poll = current?.sessionId == session ? current! : PanelStatusPoll(sessionId: session)
        poll.failed = true
        return poll
    }

    /// The incumbent's state when a prepared switch is undone.
    static func restored(session: String?, latest: PlaybackSessionStatus?, lastSample: PlaybackSessionStatus?,
                         sampledAt: Date?) -> PanelStatusPoll? {
        guard let session, lastSample != nil || latest != nil else { return nil }
        return PanelStatusPoll(sessionId: session, sample: latest ?? lastSample,
                               sampledAt: sampledAt, failed: latest == nil)
    }
}

/// Adapts the attached on-demand player into the page model's snapshot. It
/// reads what the player and the server report and never computes a stand-in:
/// a reading this client does not have is absent (design §2.7).
@MainActor
struct PlayerPlaybackInfoSource {
    let controller: PlayerController
    let title: String
    /// When this playback was opened, for "Starting · 4 s".
    let openedAt: Date
    var now = Date()

    /// The session kind of the contract's `applies_to`.
    var kind: PlaybackSessionKind {
        let method = MarqueePlaybackMethod.classify(controller.methodLabel)
        switch method.kind {
        case .offline: return .offline
        case .directPlay: return .directPlay
        case .directStream: return .directStream
        // `classify` never answers pending: the player always has a verdict.
        case .transcode, .pending: return controller.isCachedTranscode ? .cachedTranscode : .transcode
        }
    }

    /// The description this session may draw: keyed to the HLS session, or,
    /// for direct play, to the decision's file. Anything else is discarded.
    var acceptedSentStream: SentStream? {
        switch kind {
        case .directPlay:
            guard let decision = controller.decision else { return nil }
            return SentStreamKey(kind: "direct_file", id: String(decision.fileId)).accept(decision.sentStream)
        case .directStream, .transcode, .cachedTranscode:
            guard let session = controller.currentSessionId,
                  let status = polledStatus, status.id == session else { return nil }
            let variant = controller.player.currentItem?.accessLog()?.events.last?.uri
            return SentStreamKey(kind: "hls", id: session,
                                 rendition: SentStreamKey.rendition(fromVariantURI: variant),
                                 audioSourceIndex: controller.selectedAudio)
                .accept(status.sentStream)
        case .liveTv, .offline:
            return nil
        }
    }

    var state: PlaybackInfoState {
        if controller.isPlaybackBlocked { return .failed(controller.surface.surface.fault?.detail) }
        if controller.finished { return .ended }
        let snapshot = controller.currentDiagnosticSnapshot
        // Starting ends at the first presented output and never returns for
        // this attachment: a seek, a reopen or a failure's reset of the TTFF
        // metric does not bring it back.
        if !controller.hasPresentedFirstOutput && kind != .offline {
            return .starting(elapsedSeconds: max(0, Int(now.timeIntervalSince(openedAt))), awaiting: nil)
        }
        if snapshot.timeControlStatus?.lowercased().contains("wait") == true { return .buffering }
        return controller.isPlaying ? .playing : .paused
    }

    func snapshot() -> PlaybackInfoSnapshot {
        let kind = self.kind
        var readings = [String: PlaybackInfoReading]()
        for field in PlaybackInfoModel.offered(kind) {
            if let reading = reading(field.id) { readings[field.id] = reading }
        }
        // Apple plays only HLS sessions and direct files (a remux decision
        // opens an HLS copy session), so there is no progressive status to
        // miss. A failed status poll is the one reason listed for the server's
        // readings, with or without an older sample on screen.
        var absences = [String: PlaybackInfoAbsence]()
        if kind.hasServerSession, let poll = currentPoll, poll.failed {
            absences["server_status"] = .failed(poll.sample == nil
                ? "the server's status request failed"
                : "the server's status request failed; the values shown are its last answer")
        }
        let decisionSource = controller.decision?.source
        let track = selectedAudioTrack
        let source = PlaybackSourceFacts(
            width: decisionSource?.width, height: decisionSource?.height,
            dynamicRange: decisionSource?.hdr, dolbyVisionProfile: decisionSource?.dvProfile,
            hdr10Plus: DynamicRange.sourceIsHDR10Plus(hdr: decisionSource?.hdr, hdrFormat: decisionSource?.hdrFormat),
            videoCodec: decisionSource?.videoCodec, videoProfile: decisionSource?.videoProfile,
            bitrateBps: decisionSource?.bitrate, frameRate: nil,
            container: decisionSource?.container,
            audioCodec: track?.codec, audioChannels: track?.channels,
            audioBitrateBps: nil, audioLanguage: track?.language, audioTitle: track?.title, audioObjects: track?.objectAudio
        )
        return PlaybackInfoSnapshot(
            kind: kind, title: title, state: state,
            method: MarqueePlaybackMethod.classify(controller.methodLabel),
            readings: readings, absences: absences, source: source, sent: acceptedSentStream
        )
    }

    // MARK: - Readings

    /// The panel's view of the poll, only for the session being played; a
    /// late answer for an earlier session is ignored.
    private var currentPoll: PanelStatusPoll? {
        guard let poll = controller.panelStatusPoll, poll.sessionId == controller.currentSessionId else { return nil }
        return poll
    }

    /// The last status sample for this session, fresh or stale.
    private var polledStatus: PlaybackSessionStatus? {
        currentPoll?.sample.flatMap { $0.id == controller.currentSessionId ? $0 : nil }
    }

    /// The sample's age: from the moment a poll fails (stale), else once it
    /// is older than its refresh interval.
    private var statusAge: Int? {
        guard let poll = currentPoll, poll.sample != nil, let sampledAt = poll.sampledAt else { return nil }
        let seconds = max(0, Int(now.timeIntervalSince(sampledAt)))
        if poll.failed { return seconds }
        return seconds > 10 ? seconds : nil
    }

    private var producerCompleted: Bool {
        ["completed", "complete", "done", "finished", "vod"].contains(polledStatus?.producerState?.lowercased() ?? "")
    }

    /// Readings built from the server's status sample. Once a poll fails they
    /// show that sample with its age, so a memory never reads as a measurement.
    static let statusReadings: Set<String> = [
        "ahead_bytes", "delivered", "delivery_idle", "delivery_rate", "dv_refit", "encode_speed", "encoder",
        "fetch_reserve", "fetched_end", "http_wait", "last_request", "later_ready", "pacing", "playlist",
        "produced", "producer_state", "production_actual", "production_target", "published_end",
        "ready_anchor", "ready_end", "request_idle", "server_ready", "status", "suspend_count",
    ]

    func reading(_ id: String) -> PlaybackInfoReading? {
        guard var reading = freshReading(id) else { return nil }
        if Self.statusReadings.contains(id), currentPoll?.failed == true, !reading.final, reading.ageSeconds == nil {
            reading.ageSeconds = statusAge
        }
        return reading
    }

    // swiftlint:disable:next cyclomatic_complexity function_body_length
    private func freshReading(_ id: String) -> PlaybackInfoReading? {
        let snapshot = controller.currentDiagnosticSnapshot
        let status = polledStatus
        let source = controller.decision?.source
        switch id {
        case "method":
            return PlaybackInfoReading(value: MarqueePlaybackMethod.classify(controller.methodLabel).label)
        case "position":
            let rate = controller.player.rate
            let rateClause = rate != 0 && rate != 1 ? String(format: " · %.1f×", rate) : ""
            return PlaybackInfoReading(value: "\(formatTime(controller.currentMs)) / \(formatTime(controller.knownDurationMs))\(rateClause)")
        case "reason":
            guard let reasons = controller.decision?.reasons, !reasons.isEmpty else { return nil }
            return PlaybackInfoReading(value: reasons.joined(separator: " · "))
        case "build":
            return PlaybackInfoReading(value: Self.buildLabel)
        case "transport":
            return PlaybackInfoReading(value: controller.currentSessionId == nil
                ? "Continuous file · range requests · Apple AVPlayer"
                : "Segmented HLS · Apple AVPlayer")
        case "file_id":
            return controller.decision.map { PlaybackInfoReading(value: "#\($0.fileId)") }
        case "session":
            return controller.currentSessionId.map { PlaybackInfoReading(value: $0) }
        case "source_video":
            guard let source else { return nil }
            let parts = [source.videoCodec?.uppercased(), source.videoProfile,
                         source.bitDepth.map { "\($0)-bit" }, source.hdrFormat ?? source.hdr?.uppercased()].compactMap { $0 }
            return parts.isEmpty ? nil : PlaybackInfoReading(value: parts.joined(separator: " · "))
        case "source_resolution":
            return PlaybackInfoFormat.resolution(source?.width, source?.height).map { PlaybackInfoReading(value: $0) }
        case "source_bitrate":
            return source?.bitrate.map { PlaybackInfoReading(value: PlaybackInfoFormat.bitrate($0)) }
        case "container":
            return source?.container.map { PlaybackInfoReading(value: $0.uppercased()) }
        case "source_audio":
            guard let track = selectedAudioTrack else { return nil }
            let extra = max(0, controller.audioTracks.count - 1)
            let text = [track.codec.uppercased(), PlaybackInfoFormat.channels(track.channels),
                        track.language?.uppercased(), Self.unsaidObjects(track), track.title].compactMap { $0 }.joined(separator: " · ")
            return PlaybackInfoReading(value: text + (extra > 0 ? " · +\(extra) tracks" : ""))
        case "av_offset":
            return Self.avOffsetReading(applied: controller.decision?.audioOffsetMs,
                                        declared: controller.decision?.declaredOffsetMs)
        case "decode_resolution":
            let size = controller.presentationSize
            return PlaybackInfoFormat.resolution(Int(size.width), Int(size.height)).map { PlaybackInfoReading(value: $0) }
        case "stream_frame", "stream_format":
            // Drawn as the comparison's Sent column from `sent_stream`.
            return nil
        case "device_audio":
            let route = AudioRouteFacts.currentOutputText()
            return route.isEmpty ? nil : PlaybackInfoReading(value: route, note: "Reported by the device")
        case "delivered_audio":
            let row = PlayerView.deliveredAudioRow(controller.deliveredAudioForSelectedTrack)
            return row.available ? PlaybackInfoReading(value: row.value, note: row.note) : nil
        case "dynamic_range":
            guard let range = PlayerView.dynamicRangeSummary(
                source: source, delivered: controller.deliveredRange, displayHDR: Caps.displayIsHDR,
                reasons: controller.decision?.reasons, deliveredHDR10Plus: controller.deliveredHDR10Plus,
                effectiveProcessing: controller.effectiveProcessing,
                activeGeneration: controller.effectiveProcessingGeneration) else { return nil }
            return PlaybackInfoReading(value: range, note: PlayerView.toneMapPeakSummary(status))
        case "enhancement":
            guard let summary = PlayerView.enhancementSummary(
                controller.playbackEnhancement, effectiveProcessing: controller.effectiveProcessing,
                activeGeneration: controller.effectiveProcessingGeneration,
                delivered: controller.deliveredRange) else { return nil }
            return PlaybackInfoReading(value: summary.value, lines: summary.lines)
        case "dv_metadata", "display_target":
            let rows = PlayerView.dvProvenanceRows(
                controller.playbackEnhancement, effectiveProcessing: controller.effectiveProcessing,
                activeGeneration: controller.effectiveProcessingGeneration, delivered: controller.deliveredRange)
            guard let row = id == "dv_metadata" ? rows.metadata : rows.target else { return nil }
            return PlaybackInfoReading(value: row.value, note: row.note)
        case "hdr10plus_metadata":
            guard let rows = controller.hdr10PlusRows,
                  let row = PlayerView.dvRow("hdr10plus_metadata", value: rows.delivered?.text, texts: rows.texts)
            else { return nil }
            return PlaybackInfoReading(value: row.value, note: row.note)
        case "dv_refit":
            return status?.dolbyVisionRefit?.label.map { PlaybackInfoReading(value: $0, note: Self.refitNote) }
        case "decode_audio":
            // The track's own words, never a rendition id ("a2").
            guard let index = controller.selectedSplitAudioIndex,
                  let track = controller.audioTracks.first(where: { $0.index == index }) else { return nil }
            return PlaybackInfoReading(value: Self.trackName(track))
        case "server_ready":
            // `ready_state` folds in here: one reading, drawn once.
            switch status?.serverReadyState?.lowercased() {
            case "missing":
                return PlaybackInfoReading(value: "0.0 s · Missing", tone: .danger, symbol: "exclamationmark.triangle.fill", ageSeconds: statusAge)
            case "ready":
                guard let seconds = status?.serverReadySeconds else { return nil }
                return PlaybackInfoReading(value: String(format: "%.1f s · Ready", max(0, seconds)), ageSeconds: statusAge)
            default:
                return nil
            }
        case "ready_anchor":
            return status?.serverReadyAnchorMs.map { PlaybackInfoReading(value: "\($0) ms") }
        case "ready_end":
            return status?.serverReadyEndMs.map { PlaybackInfoReading(value: "\($0) ms") }
        case "later_ready":
            guard let start = status?.serverNextReadyStartMs, let end = status?.serverNextReadyEndMs else { return nil }
            return PlaybackInfoReading(value: "\(start)–\(end) ms")
        case "http_wait":
            guard let count = status?.httpWaitCount else { return nil }
            let note = count > 0 ? [status?.httpWaitOldestMs.map { "oldest \($0) ms" },
                                    status?.httpWaitSegment.map { "segment \($0)" }].compactMap { $0 }.joined(separator: " · ") : nil
            return PlaybackInfoReading(value: "\(max(0, count)) active", note: note?.isEmpty == true ? nil : note)
        case "client_loaded":
            return snapshot.runway.map { PlaybackInfoReading(value: String(format: "%.1f s", $0)) }
        case "presentation_age":
            return controller.presentationProgressAgeMs.map { PlaybackInfoReading(value: "\($0) ms") }
        case "player_state":
            return PlaybackInfoReading(value: state.word)
        case "waiting_reason":
            return snapshot.waitingReason.map { PlaybackInfoReading(value: $0) }
        case "caption_placement":
            return controller.captionPlacement.map { PlaybackInfoReading(value: $0.value, note: $0.note) }
        case "stalls":
            return PlaybackStatsReadings.interruptionsText(accessLog: snapshot.accessStalls, player: controller.stalls)
                .map { PlaybackInfoReading(value: $0.text) }
        case "finding":
            return PictureLagSentence.reading(fallingBehind: controller.pictureKeepsFallingBehind,
                                              rungs: controller.qualityRungs.map(\.height),
                                              pictureHeight: Int(controller.presentationSize.height))
        case "subtitles":
            let subtitle = selectedSubtitleParts
            return PlaybackInfoReading(value: subtitle.name, note: subtitle.delivery)
        case "delivery_rate":
            guard let delivered = status?.deliveredBps else { return nil }
            let idle = (status?.deliveredIdleMs ?? 0) >= 1_000 ? " · idle" : ""
            return PlaybackInfoReading(value: PlaybackInfoFormat.bitrate(delivered) + idle, ageSeconds: statusAge)
        case "observed_rate":
            return snapshot.observedBitrateBps.map { PlaybackInfoReading(value: PlaybackInfoFormat.bitrate(Int($0)), note: "Player estimate") }
        case "stream_rate":
            return snapshot.indicatedBitrateBps.map { PlaybackInfoReading(value: PlaybackInfoFormat.bitrate(Int($0))) }
        case "delivered":
            return status?.deliveredBytes.map { PlaybackInfoReading(value: Self.byteCount($0)) }
        case "transferred":
            return snapshot.bytesTransferred.map { PlaybackInfoReading(value: Self.byteCount($0)) }
        case "requests":
            return snapshot.mediaRequests.map { PlaybackInfoReading(value: String($0)) }
        case "delivery_idle":
            return status?.deliveredIdleMs.map { PlaybackInfoReading(value: "\($0) ms") }
        case "status_age":
            guard polledStatus != nil, let sampledAt = currentPoll?.sampledAt else { return nil }
            return PlaybackInfoReading(value: "\(max(0, Int(now.timeIntervalSince(sampledAt) * 1_000))) ms")
        case "started_in":
            return controller.lastTTFFMs.map { PlaybackInfoReading(value: String(format: "%.1f s", Double($0) / 1_000)) }
        case "status":
            guard let status else { return nil }
            var reading = PlaybackServerJobState.reading(producerState: status.producerState,
                                                         suspended: status.suspended, holdReason: status.holdReason)
            reading?.ageSeconds = statusAge
            return reading
        case "encoder":
            return (status?.encoder ?? controller.encoder).map { PlaybackInfoReading(value: $0) }
        case "encode_speed":
            guard let status, let speed = PlaybackStatsReadings.encodeSpeedText(status) else { return nil }
            return PlaybackInfoReading(value: speed.text, ageSeconds: producerCompleted ? nil : statusAge, final: producerCompleted)
        case "production_actual":
            return status?.productionAheadSeconds.map { PlaybackInfoReading(value: String(format: "%.1f s", Double(max(0, $0)))) }
        case "production_target":
            return status?.productionTargetSeconds.map { PlaybackInfoReading(value: String(format: "%.1f s", Double(max(0, $0)))) }
        case "producer_state":
            return status?.producerState.map { PlaybackInfoReading(value: $0.replacingOccurrences(of: "_", with: " ").capitalized) }
        case "fetch_reserve":
            return status?.aheadSeconds.map { PlaybackInfoReading(value: String(format: "%.1f s", Double(max(0, $0)))) }
        case "ahead_bytes":
            return status?.aheadBytes.map { PlaybackInfoReading(value: Self.byteCount($0)) }
        case "produced":
            return status?.outTimeMs.map { PlaybackInfoReading(value: formatTime($0)) }
        case "pacing":
            return status?.readrate.map { PlaybackInfoReading(value: String(format: "%.2f×", $0)) }
        case "suspend_count":
            return status?.suspendCount.map { PlaybackInfoReading(value: String($0)) }
        case "request_idle":
            return status?.idleSeconds.map { PlaybackInfoReading(value: String(format: "%.1f s", Double($0))) }
        case "last_request":
            return status?.lastRequest.map { PlaybackInfoReading(value: $0) }
        case "playlist":
            return status?.playlistShape.map { PlaybackInfoReading(value: $0) }
        case "published_end":
            return status?.publishedEndMs.map { PlaybackInfoReading(value: "\($0) ms") }
        case "fetched_end":
            return status?.fetchedEndMs.map { PlaybackInfoReading(value: "\($0) ms") }
        case "control":
            return controller.playbackControlSummary.map { PlaybackInfoReading(value: $0) }
        case "surface_kind":
            // The Surface group appears only after a surface event (§2.6).
            guard surfaceEventSeen else { return nil }
            return PlaybackInfoReading(value: controller.surface.surface.kind.rawValue)
        case "surface_class":
            guard surfaceEventSeen else { return nil }
            guard let fault = controller.surface.surface.fault else { return PlaybackInfoReading(value: "None") }
            let demoted = fault.demoted ? " · demoted" : ""
            let stopped = fault.playerStopped ? " · owner stopped" : ""
            return PlaybackInfoReading(value: "\(fault.cls.rawValue)\(demoted)\(stopped)", note: fault.detail)
        case "surface_source":
            return controller.surface.surface.source.map { PlaybackInfoReading(value: $0) }
        case "surface_ids":
            guard let fault = controller.surface.surface.fault else { return nil }
            let intent = fault.intent.map { String($0) } ?? "—"
            let position = fault.positionMs.map { " · \($0) ms" } ?? ""
            return PlaybackInfoReading(value: "\(fault.attached) / \(intent)\(position)")
        case "surface_history":
            let summary = controller.surfaceHistory.ledgerSummary
            return summary.isEmpty ? nil : PlaybackInfoReading(value: summary)
        case "switch_frames", "switch_audio", "switch_visible_in":
            // The Prepared switch group exists only after a switch.
            let switchReading = controller.preparedSwitchReading
            guard switchReading != .unmeasured else { return nil }
            let value = id == "switch_frames" ? switchReading.frames
                : id == "switch_audio" ? switchReading.audio : switchReading.visibleIn
            return PlaybackInfoReading(value: value)
        default:
            return nil
        }
    }

    // MARK: - Shared values

    /// An offset the server did not report is unknown, never zero (§2.7).
    static func avOffsetReading(applied: Int?, declared: Int?) -> PlaybackInfoReading? {
        guard let applied else { return nil }
        let note = declared.flatMap { $0 != applied ? "Container declared \($0) ms" : nil }
        return PlaybackInfoReading(value: "\(applied) ms", note: note)
    }

    /// A surface fault now, or one recorded earlier in this playback.
    private var surfaceEventSeen: Bool {
        controller.surface.surface.fault != nil || !controller.surfaceHistory.entries.isEmpty
    }

    /// "English · TrueHD · 7.1 · Atmos".
    static func trackName(_ track: AudioTrack) -> String {
        [PlaybackInfoFormat.language(track.language), PlaybackInfoFormat.codec(track.codec),
         PlaybackInfoFormat.channels(track.channels), unsaidObjects(track), track.title].compactMap { $0 }.joined(separator: " · ")
    }

    /// The track's object audio, unless its own title already says it.
    static func unsaidObjects(_ track: AudioTrack) -> String? {
        guard let objects = track.objectAudioName else { return nil }
        let said = objects.replacingOccurrences(of: "Dolby ", with: "")
        return track.title?.localizedCaseInsensitiveContains(said) == true ? nil : objects
    }

    private var selectedAudioTrack: AudioTrack? {
        controller.audioTracks.first(where: { $0.index == controller.selectedAudio })
            ?? controller.audioTracks.first(where: { $0.default })
    }

    private var selectedSubtitleParts: (name: String, delivery: String?) {
        guard let index = controller.selectedSubtitle,
              let track = controller.subtitles.first(where: { $0.index == index })
        else { return ("Off", nil) }
        let delivery = track.isPGSOverlay
            ? "Drawn over the picture by this device"
            : (track.isNativeHLS ? "Drawn by this device" : "Burned into the picture by the server")
        return (track.title ?? track.language?.uppercased() ?? "Track \(index + 1)", delivery)
    }

    /// What the refit's figure measures, so a gain is not read as a quality
    /// score.
    static let refitNote = "Held-out squared code error removed by the served mapping, relative to identity curves. A display may ignore this mapping."

    static var buildLabel: String {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String
        switch (version, build) {
        case let (version?, build?) where version != build: return "\(version) (\(build))"
        case let (version?, _): return version
        case let (_, build?): return build
        default: return "development"
        }
    }

    static func byteCount(_ bytes: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file)
    }
}

/// Reading rules shared by the player adapter and its tests.
enum PlaybackStatsReadings {
    /// AVPlayer counts interruptions without saying why, so only the total is
    /// reported: this client measures no supply/decode split.
    static func interruptionsText(accessLog: Int?, player: Int?) -> (count: Int, text: String)? {
        (accessLog ?? player).map { ($0, String($0)) }
    }

    /// `activeEncodeMilliRealtime` is media published per wall time of active
    /// production, over at most the server's last 15 s (1000 = 1.0×). Ordinary
    /// finite transcodes report only this; `recent_speed` and `speed` remain
    /// the reading for a status that carries them without it.
    static func encodeSpeedText(_ status: PlaybackSessionStatus) -> (speed: Double, text: String)? {
        if let milli = status.activeEncodeMilliRealtime, milli >= 0 {
            let speed = Double(milli) / 1_000
            return (speed, String(format: "%.2f×", speed))
        }
        if let recent = status.recentSpeed { return (recent, String(format: "%.2f×", recent)) }
        if let average = status.speed { return (average, String(format: "%.2f× (avg)", average)) }
        return nil
    }
}

/// The suite's job words for the server's state (design §3.1, reference §5):
/// Queued · Running · Paused (with the hold reason) · Completed · Stalled ·
/// Failed, each with its glyph. `held` and `hold_reason` fold in here.
enum PlaybackServerJobState {
    static func reading(producerState: String?, suspended: Bool?, holdReason: String?) -> PlaybackInfoReading? {
        let raw = producerState?.lowercased().replacingOccurrences(of: "_", with: " ") ?? ""
        if raw == "failed" {
            return PlaybackInfoReading(value: "Failed", tone: .danger, symbol: "xmark.octagon.fill")
        }
        if raw == "complete" || raw == "vod" {
            return PlaybackInfoReading(value: "Completed", tone: .ok, symbol: "checkmark.circle.fill")
        }
        if suspended == true || raw == "held" || raw.contains("hold") || raw.contains("paus") || raw.contains("suspend") {
            let reason = holdReason.map { " · holding: \(holdDescription($0))" } ?? ""
            return PlaybackInfoReading(value: "Paused\(reason)", tone: .info, symbol: "pause.circle.fill")
        }
        switch raw {
        case let s where s.contains("fail") || s.contains("error"):
            return PlaybackInfoReading(value: "Failed", tone: .danger, symbol: "xmark.octagon.fill")
        case let s where s.contains("stall"):
            return PlaybackInfoReading(value: "Stalled", tone: .warn, symbol: "exclamationmark.triangle.fill")
        case let s where s.contains("complete") || s == "done" || s.contains("finish"):
            return PlaybackInfoReading(value: "Completed", tone: .ok, symbol: "checkmark.circle.fill")
        case let s where s.contains("queue") || s.contains("pending") || s.contains("start") || s.contains("wait"):
            return PlaybackInfoReading(value: "Queued", tone: .info, symbol: "clock")
        case "running", "producing":
            return PlaybackInfoReading(value: "Running", tone: .ok, symbol: "play.circle.fill")
        default:
            return nil
        }
    }

    private static func holdDescription(_ reason: String) -> String {
        switch reason {
        case "time": return "enough media ahead"
        case "bytes": return "fetch reserve full"
        case "global": return "server-wide reserve full"
        default: return reason.replacingOccurrences(of: "_", with: " ")
        }
    }
}
