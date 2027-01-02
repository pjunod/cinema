import SwiftUI

/// The app's root. In Debug builds a simulator capture may ask for a
/// playback info fixture instead (`-playback-info-fixture <case>`); Release
/// has no seam.
struct AppRootView: View {
    var body: some View {
        #if DEBUG
        if let fixture = PlaybackInfoFixture.requested {
            PlaybackInfoFixtureView(fixture: fixture)
        } else {
            RootView()
        }
        #else
        RootView()
        #endif
    }
}

#if DEBUG
/// Fixture sessions for simulator visual evidence. Each is a snapshot fed
/// through the real `PlaybackInfoModel.build` and drawn by the real panel,
/// host and strip; only the picture is a drawing.
///
/// Launch arguments:
/// - `-playback-info-fixture <case>`: one of the raw values below.
/// - `-playback-info-page <page>`: the page to open (default Overview).
/// - `-playback-info-strip`: show the pinned strip with the panel closed.
/// - `-plurx.theme marquee`: the Marquee palette (a defaults argument).
enum PlaybackInfoFixture: String, CaseIterable {
    case directPlay = "direct-play"
    case directStream = "direct-stream"
    case transcode
    case cachedTranscode = "cached-transcode"
    case live
    case liveNoReception = "live-no-reception"
    case offline
    case starting
    case buffering
    case failed
    /// A transcode whose last status poll failed: the server's readings are
    /// its last answer, with their age, and Data availability says why.
    case staleStatus = "stale-status"
    /// The picture keeps falling behind and a lower quality can be chosen.
    case fallingBehind = "falling-behind"

    static var requested: PlaybackInfoFixture? {
        argument("-playback-info-fixture").flatMap(PlaybackInfoFixture.init(rawValue:))
    }

    static func argument(_ name: String) -> String? {
        let args = ProcessInfo.processInfo.arguments
        guard let index = args.firstIndex(of: name), index + 1 < args.count else { return nil }
        return args[index + 1]
    }

    static func flag(_ name: String) -> Bool { ProcessInfo.processInfo.arguments.contains(name) }

    private typealias V = SentStream.Value

    private static func r(_ value: String, note: String? = nil, lines: [String] = [],
                          tone: PlaybackInfoTone = .neutral, symbol: String? = nil) -> PlaybackInfoReading {
        PlaybackInfoReading(value: value, note: note, lines: lines, tone: tone, symbol: symbol)
    }

    var kind: PlaybackSessionKind {
        switch self {
        case .directPlay: return .directPlay
        case .directStream, .failed: return .directStream
        case .transcode, .starting, .buffering, .staleStatus, .fallingBehind: return .transcode
        case .cachedTranscode: return .cachedTranscode
        case .live, .liveNoReception: return .liveTv
        case .offline: return .offline
        }
    }

    private var methodLabel: String {
        switch kind {
        case .directPlay: return "Direct Play"
        case .directStream: return "Remux"
        case .transcode: return "Transcode · Dolby Vision is not supported by this display"
        case .cachedTranscode: return "Transcode · cached"
        case .liveTv: return "Transcode"
        case .offline: return "Offline"
        }
    }

    private var state: PlaybackInfoState {
        switch self {
        case .starting: return .starting(elapsedSeconds: 4, awaiting: nil)
        case .buffering: return .buffering
        case .failed: return .failed("The server stopped sending the stream.")
        default: return .playing
        }
    }

    private var title: String {
        switch kind {
        case .liveTv: return "Evening News"
        default: return "The Meridian Signal"
        }
    }

    private var source: PlaybackSourceFacts {
        if kind == .liveTv {
            return PlaybackSourceFacts(width: 1920, height: 1080, videoCodec: "mpeg2video", frameRate: 29.97,
                                       audioCodec: "ac3", audioChannels: 6, audioLanguage: "eng")
        }
        return PlaybackSourceFacts(width: 3840, height: 2160, dynamicRange: "dolby_vision", dolbyVisionProfile: 8,
                                   videoCodec: "hevc", videoProfile: "Main 10", bitrateBps: 62_400_000,
                                   frameRate: 23.976, container: "mkv", audioCodec: "truehd", audioChannels: 8,
                                   audioBitrateBps: 4_200_000, audioLanguage: "eng", audioTitle: "Atmos")
    }

    private var sent: SentStream? {
        switch self {
        case .directPlay:
            return SentStream(session: .init(kind: "direct_file", id: "4182"), packaging: V(value: "file", basis: .planned))
        case .directStream, .failed, .buffering:
            return SentStream(session: .init(kind: "hls", id: "s-7f2c"), packaging: V(value: "hls", basis: .planned),
                              container: V(value: "fmp4", basis: .planned),
                              video: .init(action: V(value: "copy", basis: .planned)),
                              audio: .init(action: V(value: "copy", basis: .planned), sourceIndex: V(value: 1, basis: .planned)))
        case .transcode, .cachedTranscode, .staleStatus, .fallingBehind:
            let basis: SentStream.Basis = self == .cachedTranscode ? .sampled : .planned
            return SentStream(session: .init(kind: "hls", id: "s-7f2c"), packaging: V(value: "hls", basis: basis),
                              container: V(value: "fmp4", basis: basis),
                              video: .init(action: V(value: "encode", basis: basis), codec: V(value: "hevc", basis: basis),
                                           profile: V(value: "Main 10", basis: basis),
                                           width: V(value: 3840, basis: basis), height: V(value: 2160, basis: basis),
                                           dynamicRange: V(value: "hdr10", basis: basis),
                                           bitrateBps: V(value: 24_000_000, basis: basis)),
                              audio: .init(action: V(value: "encode", basis: basis), sourceIndex: V(value: 1, basis: basis),
                                           codec: V(value: "eac3", basis: basis), channels: V(value: 6, basis: basis),
                                           bitrateBps: V(value: 640_000, basis: basis)))
        case .live, .liveNoReception:
            return SentStream(session: .init(kind: "live_tv", id: "lt-21"), packaging: V(value: "hls", basis: .sampled),
                              container: V(value: "mpegts", basis: .sampled),
                              video: .init(action: V(value: "encode", basis: .sampled), codec: V(value: "h264", basis: .sampled),
                                           width: V(value: 1280, basis: .sampled), height: V(value: 720, basis: .sampled),
                                           bitrateBps: V(value: 6_000_000, basis: .sampled),
                                           frameRate: V(value: .init(numerator: 60000, denominator: 1001), basis: .sampled)),
                              audio: .init(action: V(value: "copy", basis: .sampled)))
        case .starting, .offline:
            return nil
        }
    }

    private var readings: [String: PlaybackInfoReading] {
        var all: [String: PlaybackInfoReading] = [
            "method": Self.r(MarqueePlaybackMethod.classify(methodLabel).label),
            "position": Self.r("0:42:10 / 2:11:04"),
            "build": Self.r("Debug fixture"),
            "transport": Self.r(kind == .directPlay || kind == .offline
                                ? "Continuous file · range requests · Apple AVPlayer" : "Segmented HLS · Apple AVPlayer"),
            "source_video": Self.r("HEVC · Main 10 · 10-bit · Dolby Vision 8.1"),
            "source_resolution": Self.r("3840×2160"),
            "source_bitrate": Self.r("62.4 Mb/s"),
            "container": Self.r("MKV"),
            "source_audio": Self.r("TRUEHD · 7.1 · ENG · Atmos · +2 tracks"),
            "decode_resolution": Self.r(kind == .transcode || kind == .cachedTranscode ? "3840×2160" : "3840×2160"),
            "dynamic_range": Self.r(kind == .transcode || kind == .cachedTranscode ? "HDR10" : "Dolby Vision 8.1"),
            "device_audio": Self.r("HDMI · 8 channels"),
            "decode_audio": Self.r(kind == .transcode || kind == .cachedTranscode ? "E-AC-3 · 5.1 · English" : "TrueHD · 7.1 · English"),
            "subtitles": Self.r("English (SDH)", note: "Drawn by this device"),
            "player_state": Self.r(state.word, tone: state.tone, symbol: state.symbol),
            "client_loaded": Self.r(self == .buffering ? "0.4 s" : "34.2 s"),
            "stalls": Self.r(self == .buffering ? "2" : "0"),
            "started_in": Self.r("1.8 s"),
            "observed_rate": Self.r(self == .buffering ? "3.1 Mb/s" : "48.2 Mb/s", note: "Player estimate"),
            "stream_rate": Self.r("25.0 Mb/s"),
            "transferred": Self.r("1.42 GB"),
            "requests": Self.r("412"),
            "file_id": Self.r("#4182"),
            "surface_kind": Self.r("none"),
            "surface_class": Self.r("none"),
            "presentation_age": Self.r("0.3 s"),
        ]
        if kind.hasServerSession && kind != .liveTv {
            all["session"] = Self.r("s-7f2c")
            all["server_ready"] = Self.r("28.4 s · Ready")
            all["status"] = Self.r("Running", tone: .ok, symbol: "play.circle.fill")
            all["playlist"] = Self.r("Event · 412 segments")
            all["status_age"] = Self.r("820 ms")
            all["delivered"] = Self.r("1.38 GB")
            all["delivery_rate"] = Self.r("51.0 Mb/s")
        }
        if kind == .transcode || kind == .cachedTranscode {
            all["encoder"] = Self.r("VideoToolbox HEVC")
            all["encode_speed"] = Self.r(self == .cachedTranscode ? "3.1×" : "2.4×")
            all["production_actual"] = Self.r("61.0 s")
            all["production_target"] = Self.r("60.0 s")
            all["producer_state"] = Self.r("Running")
            all["reason"] = Self.r("Dolby Vision profile 8 is not supported by this display")
        }
        if kind == .liveTv {
            all = all.filter { ["method", "build", "transport", "decode_resolution", "device_audio", "subtitles",
                                "player_state", "client_loaded", "stalls", "observed_rate"].contains($0.key) }
            all["decode_resolution"] = Self.r("1280×720")
            all["session"] = Self.r("lt-21")
            all["source_video"] = Self.r("MPEG-2 · 1080i · 29.97 fps")
            all["source_resolution"] = Self.r("1920×1080", note: "Source probe")
            all["live_edge"] = Self.r("6.2 s")
            all["status"] = Self.r("Active", tone: .ok, symbol: "checkmark.circle.fill")
            all["encoder"] = Self.r("VideoToolbox H.264")
            all["reason"] = Self.r("Interlaced MPEG-2 is converted for this device")
            all["subtitles"] = Self.r("Off")
            if self == .live {
                all["reception_strength"] = Self.r("92%")
                all["reception_quality"] = Self.r("88%")
                all["reception_symbol_quality"] = Self.r("100%")
            }
        }
        if kind == .offline {
            all = all.filter { !["observed_rate", "stream_rate", "transferred", "requests"].contains($0.key) }
            all["transport"] = Self.r("Downloaded file · Apple AVPlayer")
        }
        if self == .fallingBehind {
            all["finding"] = PictureLagSentence.reading(fallingBehind: true, rungs: [1080], pictureHeight: 2160)
        }
        if self == .staleStatus {
            for id in PlayerPlaybackInfoSource.statusReadings { all[id]?.ageSeconds = 14 }
            all.removeValue(forKey: "status_age")
        }
        if self == .starting {
            return all.filter { ["method", "reason", "build", "transport", "player_state", "source_resolution",
                                 "source_video", "source_audio", "container", "source_bitrate"].contains($0.key) }
                .merging(["reason": Self.r("Dolby Vision profile 8 is not supported by this display")]) { $1 }
        }
        return all
    }

    var snapshot: PlaybackInfoSnapshot {
        var absences = [String: PlaybackInfoAbsence]()
        if self == .liveNoReception { absences["reception"] = .unsupported("this tuner reports no signal data") }
        if self == .staleStatus {
            absences["server_status"] = .failed("the server's status request failed; the values shown are its last answer")
        }
        return PlaybackInfoSnapshot(kind: kind, title: title, state: state,
                                    method: MarqueePlaybackMethod.classify(methodLabel),
                                    readings: readings, absences: absences, source: source, sent: sent)
    }
}

/// A fixture session in the real player containers.
struct PlaybackInfoFixtureView: View {
    let fixture: PlaybackInfoFixture
    @State private var navigation: PlaybackInfoNavigation
    @State private var panelOpen: Bool
    @State private var stripPinned: Bool
    @State private var frame = PlayerFrame()
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    #endif

    init(fixture: PlaybackInfoFixture) {
        self.fixture = fixture
        let page = PlaybackInfoFixture.argument("-playback-info-page").flatMap(PlaybackInfoPage.init(rawValue:)) ?? .overview
        _navigation = State(initialValue: PlaybackInfoNavigation(page: page))
        let strip = PlaybackInfoFixture.flag("-playback-info-strip")
        _panelOpen = State(initialValue: !strip)
        _stripPinned = State(initialValue: strip)
    }

    private var document: PlaybackInfoDocument { PlaybackInfoModel.build(fixture.snapshot) }

    private var layout: PlaybackInfoLayout {
        #if os(tvOS)
        PlaybackInfoLayout.resolve(size: frame.size, safeTop: 0, regularWidth: true, compactHeight: false,
                                   television: true, videoAspect: 16.0 / 9.0)
        #else
        PlaybackInfoLayout.resolve(size: frame.size, safeTop: frame.safeTop, regularWidth: horizontalSizeClass == .regular,
                                   compactHeight: verticalSizeClass == .compact, television: false,
                                   videoAspect: 16.0 / 9.0)
        #endif
    }

    var body: some View {
        // Measured on a safe-area-sized view the drawing cannot resize: the
        // picture below is given the measured size, so measuring the stack
        // that holds it would feed back.
        Color.clear
            .onGeometryChange(for: PlayerFrame.self) { proxy in
                PlayerFrame(size: CGSize(width: proxy.size.width + proxy.safeAreaInsets.leading + proxy.safeAreaInsets.trailing,
                                         height: proxy.size.height + proxy.safeAreaInsets.top + proxy.safeAreaInsets.bottom),
                            safeTop: proxy.safeAreaInsets.top)
            } action: { frame = $0 }
            .overlay { stage.ignoresSafeArea() }
    }

    private var stage: some View {
        ZStack(alignment: .topLeading) {
            Color.black
            picture
                .frame(width: frame.size.width, height: frame.size.height)
                .playbackInfoRefit(panelOpen
                                   ? PlaybackInfoRefit.fit(bounds: frame.size, videoAspect: 16.0 / 9.0, into: layout.pictureRegion)
                                   : .identity)
            if panelOpen {
                PlaybackInfoHost(layout: layout, document: document, navigation: $navigation,
                                 stripPinned: stripPinned,
                                 // Live TV has no strip (as in LiveTvView).
                                 onTogglePin: fixture.kind == .liveTv ? nil : { stripPinned.toggle() },
                                 onClose: { panelOpen = false })
            } else if stripPinned {
                PlaybackInfoStrip(items: document.strip, onExpand: { panelOpen = true }, onClose: { stripPinned = false })
                    #if os(tvOS)
                    .padding(.top, 60).padding(.trailing, 80)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                    #else
                    .padding(.horizontal, 64).padding(.top, frame.safeTop + 8)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    #endif
            }
        }
    }

    /// A drawn 16:9 picture with a caption laid out the way the surface lays
    /// out text captions: clear of a television panel.
    private var picture: some View {
        let video = PlaybackInfoRefit.aspectFit(aspect: 16.0 / 9.0, in: CGRect(origin: .zero, size: frame.size))
        #if os(tvOS)
        let clearance: CGFloat = panelOpen ? PlaybackInfoLayout.televisionShare : 0
        #else
        let clearance: CGFloat = 0
        #endif
        let region = CaptionClearance.region(videoRect: video, bounds: CGRect(origin: .zero, size: frame.size),
                                             clearance: clearance)
        let font = max(18, min(44, video.width / 32))
        return ZStack(alignment: .topLeading) {
            LinearGradient(colors: [Color(red: 0.12, green: 0.2, blue: 0.35), Color(red: 0.55, green: 0.32, blue: 0.2)],
                           startPoint: .topLeading, endPoint: .bottomTrailing)
                .overlay(Image(systemName: "mountain.2.fill").resizable().scaledToFit()
                    .foregroundStyle(.black.opacity(0.35)).padding(video.height * 0.2))
                .frame(width: video.width, height: video.height)
                .offset(x: video.minX, y: video.minY)
            Text("Captions stay clear of the panel")
                .font(.system(size: font, weight: .bold))
                .foregroundStyle(.white)
                .padding(.horizontal, 8)
                .background(.black.opacity(0.7))
                .frame(width: region.width * 0.88)
                .offset(x: region.minX + region.width * 0.06, y: video.maxY - font * 3)
        }
        .frame(width: frame.size.width, height: frame.size.height, alignment: .topLeading)
    }
}
#endif
