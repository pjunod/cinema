#if os(tvOS) || os(iOS)
import Network
import Foundation

final class TVNavigationServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "tv-navigation-fixture")

    private let itemCount: Int
    private let includeShows: Bool
    private let playableTitles: Bool
    private let playableShared: Bool
    private var failSearch: Bool
    private let homeTitles: Bool
    private let activeDvrRecording: Bool
    private let guideChannelCount: Int
    private let titleBackdrop: Bool
    private let titleLogo: Bool
    /// A lineup that looks like one: twelve stations with formats, synopses
    /// and programmes of different lengths. `news` is the one that tunes.
    private let liveLineup: Bool
    /// Home's title is an episode that plays, with two audio tracks, two
    /// subtitles and a quality ladder.
    private let playableEpisode: Bool
    private var failHome = false
    private var failConnection = false
    func setHomeFailure(_ value: Bool) { queue.sync { failHome = value } }
    func setConnectionFailure(_ value: Bool) { queue.sync { failConnection = value } }

    func allowSearchSuccess() { queue.sync { failSearch = false } }
    private var requestCounts: [String: Int] = [:]
    /// The reader state of movie 1, as the long-press menu changes it.
    private var movieWatched = false
    private var movieListed = false
    private let epoch = Int64(Date().timeIntervalSince1970 * 1000)
    // Stay beyond the 240-second native case budget, including authentication and focus setup.
    private let channelProgrammeDurationMs: Int64 = 600_000

    var requests: [String] { queue.sync { requestCounts.keys.sorted() } }
    func requestCount(_ path: String) -> Int { queue.sync { requestCounts[path, default: 0] } }

    init(itemCount: Int = 416, includeShows: Bool = false, failSearch: Bool = false, playableTitles: Bool = false, playableShared: Bool = false, homeTitles: Bool = false, guideChannelCount: Int = 2, activeDvrRecording: Bool = false, titleBackdrop: Bool = false, titleLogo: Bool = false, liveLineup: Bool = false, playableEpisode: Bool = false) throws {
        self.itemCount = itemCount
        self.includeShows = includeShows
        self.failSearch = failSearch
        self.playableTitles = playableTitles
        self.playableShared = playableShared
        self.homeTitles = homeTitles
        self.guideChannelCount = guideChannelCount
        self.titleBackdrop = titleBackdrop
        self.titleLogo = titleLogo
        self.liveLineup = liveLineup
        self.playableEpisode = playableEpisode
        self.activeDvrRecording = activeDvrRecording
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: .any)
        listener = try NWListener(using: parameters)
    }

    func start() throws -> String {
        listener.newConnectionHandler = { [weak self] connection in
            guard let self else { connection.cancel(); return }
            connection.start(queue: self.queue)
            self.receive(connection, buffered: Data())
        }
        let ready = DispatchSemaphore(value: 0)
        listener.stateUpdateHandler = { [weak self] state in
            switch state {
            case .ready, .failed:
                self?.listener.stateUpdateHandler = nil
                ready.signal()
            default: break
            }
        }
        listener.start(queue: queue)
        guard ready.wait(timeout: .now() + 5) == .success, let port = listener.port else {
            listener.cancel()
            throw URLError(.cannotConnectToHost)
        }
        return "http://127.0.0.1:\(port.rawValue)"
    }

    func stop() { listener.cancel() }

    private func receive(_ connection: NWConnection, buffered: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] chunk, _, complete, error in
            guard let self else { connection.cancel(); return }
            var data = buffered
            data.append(chunk ?? Data())
            guard let request = String(data: data, encoding: .utf8), request.contains("\r\n\r\n") else {
                if complete || error != nil { connection.cancel() }
                else { self.receive(connection, buffered: data) }
                return
            }
            let path = request.split(separator: " ").dropFirst().first.map(String.init) ?? "/"
            let headers = request.components(separatedBy: "\r\n\r\n")[0]
            let lengthLine = headers.components(separatedBy: "\r\n").first { $0.lowercased().hasPrefix("content-length:") }
            let length = Int(lengthLine?.split(separator: ":").last?.trimmingCharacters(in: .whitespaces) ?? "0") ?? 0
            let headerEnd = data.range(of: Data("\r\n\r\n".utf8))!.upperBound
            if data.count < headerEnd + length {
                self.receive(connection, buffered: data)
                return
            }
            let requestBody = (try? JSONSerialization.jsonObject(with: data.suffix(length))) as? [String: Any] ?? [:]
            let plainPath = URLComponents(string: "http://fixture" + path)?.path ?? path
            self.requestCounts[plainPath, default: 0] += 1
            self.requestCounts[String(request.prefix(while: { $0 != " " })) + " " + plainPath, default: 0] += 1
            if plainPath == "/fixture.mp4" || plainPath == sharedBase + "/direct" {
                self.serveVideo(connection, headers: headers)
                return
            }
            if plainPath == "/api/v1/images/title-logo.png" || plainPath == "/api/v1/images/title-backdrop.png" {
                let name = String(plainPath.split(separator: "/").last!.dropLast(4))
                let asset = Bundle(for: TVNavigationServer.self).url(forResource: name, withExtension: "png")!
                let body = try! Data(contentsOf: asset)
                var response = Data("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n".utf8)
                response.append(body)
                connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
                return
            }
            if plainPath == "/api/v1/live-tv/sessions/fixture-live/master.m3u8" || (plainPath.hasPrefix("/api/v1/live-tv/sessions/fixture-live/navigation-live") && plainPath.hasSuffix(".ts")) {
                let filename = plainPath.hasSuffix("master.m3u8") ? "navigation-live.m3u8" : String(plainPath.split(separator: "/").last!)
                let ext = (filename as NSString).pathExtension
                let asset = Bundle(for: TVNavigationServer.self).url(forResource: (filename as NSString).deletingPathExtension, withExtension: ext)!
                let body = try! Data(contentsOf: asset)
                let mime = ext == "ts" ? "video/mp2t" : "application/vnd.apple.mpegurl"
                var response = Data("HTTP/1.1 200 OK\r\nContent-Type: \(mime)\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n".utf8)
                response.append(body)
                connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
                return
            }
            switch String(request.prefix(while: { $0 != " " })) + " " + plainPath {
            case "POST /api/v1/items/1/scrobble": self.movieWatched = true
            case "POST /api/v1/items/1/unscrobble": self.movieWatched = false
            case "PUT /api/v1/items/1/watchlist": self.movieListed = true
            case "DELETE /api/v1/items/1/watchlist": self.movieListed = false
            default: break
            }
            let body = self.response(path, requestBody: requestBody)
            let status = (plainPath == "/api/v1/search" && self.failSearch) || (plainPath == "/api/v1/hubs" && self.failHome) || (plainPath == "/api/v1/me" && self.failConnection) ? "500 Internal Server Error" : "200 OK"
            var response = Data("HTTP/1.1 \(status)\r\nContent-Type: application/json\r\nContent-Length: \(body.count)\r\nConnection: close\r\n\r\n".utf8)
            response.append(body)
            connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
        }
    }

    private func serveVideo(_ connection: NWConnection, headers: String) {
        let url = Bundle(for: TVNavigationServer.self).url(forResource: "navigation", withExtension: "mp4")!
        let video = try! Data(contentsOf: url)
        let rangeLine = headers.components(separatedBy: "\r\n").first { $0.lowercased().hasPrefix("range:") }
        var start = 0
        var end = video.count - 1
        if let rangeLine, let range = rangeLine.components(separatedBy: "bytes=").last {
            let bounds = range.split(separator: "-", omittingEmptySubsequences: false)
            start = Int(bounds[0]) ?? 0
            if bounds.count > 1, let requestedEnd = Int(bounds[1]) { end = min(end, requestedEnd) }
        }
        guard start >= 0, start <= end else { connection.cancel(); return }
        let body = video.subdata(in: start..<(end + 1))
        let status = rangeLine == nil ? "200 OK" : "206 Partial Content"
        let contentRange = rangeLine == nil ? "" : "Content-Range: bytes \(start)-\(end)/\(video.count)\r\n"
        var response = Data("HTTP/1.1 \(status)\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\n\(contentRange)Content-Length: \(body.count)\r\nConnection: close\r\n\r\n".utf8)
        response.append(body)
        connection.send(content: response, completion: .contentProcessed { _ in connection.cancel() })
    }

    private func recording(id: String, state: String) -> [String: Any] {
        ["id": id, "origin": "manual", "channel_id": "news", "guide_number": "12.1", "channel_name": "Evening News",
         "airing_start": epoch / 1000 + 300, "airing_end": epoch / 1000 + 3900,
         "capture_start": epoch / 1000 + 300, "capture_end": epoch / 1000 + 3900,
         "title": "Fixture " + id + " recording", "state": state, "attempt": 0, "gap_s": 0, "late_start_s": 0,
         "bytes": 0, "created_at_ms": epoch, "updated_at_ms": epoch]
    }

    private func programme(title: String, ordinal: Int, start: Int64, end: Int64) -> [String: Any] {
        ["source": "local", "channel_id": "fixture-channel", "generation_id": "g", "cycle": 0,
         "ordinal": ordinal, "starts_at_ms": start, "ends_at_ms": end, "item_id": 1, "file_id": 1, "title": title]
    }

    private var sharedBase: String { "/api/v1/shared/imports/11111111-1111-4111-8111-111111111111/files/" + String(repeating: "L", count: 236) }
    private var sharedReference: [String: Any] {
        ["import_id": "11111111-1111-4111-8111-111111111111", "server_id": "22222222-2222-4222-8222-222222222222", "catalogue_epoch": "33333333-3333-4333-8333-333333333333", "library_id": "1", "item_id": "1"]
    }
    private var sharedBinding: [String: Any] {
        ["item": sharedReference, "file_id": "5", "revision": String(repeating: "a", count: 64), "lifecycle_generation": 3]
    }
    private var sharedItem: [String: Any] {
        ["source": "shared", "reference": sharedReference, "title": "Shared fixture title", "kind": "movie", "genres": [], "overview": (0..<4).map { "Shared synopsis part \($0 + 1). " + String(repeating: "A readable shared story. ", count: 8) + ($0 == 3 ? "FINAL SHARED SYNOPSIS LINE" : "") }.joined(separator: "\n\n")]
    }

    private func response(_ target: String, requestBody: [String: Any]) -> Data {
        let url = URLComponents(string: "http://fixture" + target)!
        let path = url.path
        let user: [String: Any] = ["id": 1, "username": "fixture"]
        let value: Any
        switch path {
        case "/api/remote/v1/receivers":
            value = ["version": "cinema.remote.v1", "receiver_id": "44444444-4444-4444-8444-444444444444", "receiver_secret": String(repeating: "A", count: 43), "receivers": [], "unavailable_nodes": []]
        case "/api/remote/v1/grants":
            value = ["version": "cinema.remote.v1", "grants": [["id": "55555555-5555-4555-8555-555555555555", "receiver_id": "44444444-4444-4444-8444-444444444444", "name": "Fixture phone", "created_at": 1]]]
        case "/api/v1/auth/login": value = ["token": "fixture-only", "user": user]
        case "/api/v1/me": value = user
        case "/api/v1/ai-subtitles/preferences": value = ["language": "eng", "mode": "auto"]
        case "/api/v1/server": value = ["name": "Library fixture", "instance_id": "library-fixture"]
        case "/api/v1/hubs":
            value = ["recently_added": playableEpisode
                ? [["id": 10003, "library_id": 2, "kind": "episode", "title": "The Crossing", "show_title": "Harbor Lights", "season_number": 2, "episode_number": 4]]
                : homeTitles ? [["id": 1, "library_id": 1, "kind": "movie", "title": "A Movie 0"]] : []]
        case "/api/v1/libraries":
            var libraries: [[String: Any]] = [["id": 1, "name": "Movies", "kind": "movie"]]
            if includeShows { libraries.append(["id": 2, "name": "Shows", "kind": "show"]) }
            value = libraries
        case "/api/v1/libraries/2/items":
            value = ["items": [["id": 10001, "library_id": 2, "kind": "show", "title": "Fixture show"]], "total": 1]
        case "/api/v1/items/1":
            let paragraphs = (0..<4).map { index in
                "Synopsis section \(index + 1). " + String(repeating: "A synthetic sentence for television reading. ", count: 5)
                + (index == 3 ? "FINAL SYNOPSIS LINE." : "")
            }
            value = ["item": ["id": 1, "library_id": 1, "kind": "movie", "title": "A Movie 0", "watch": ["watched": movieWatched],
                              "overview": paragraphs.joined(separator: "\n\n")], "files": playableTitles ? [["id": 1, "filename": "fixture.mp4", "duration_ms": 120000, "container": "mp4", "video_codec": "h264", "width": 640, "height": 360]] : []]
        case "/api/v1/items/10001":
            value = ["item": ["id": 10001, "library_id": 2, "kind": "show", "title": "Fixture show"],
                     "files": [], "children": [["id": 10002, "library_id": 2, "kind": "season",
                                                   "title": "Fixture season", "season_number": 1]]]
        case "/api/v1/items/10002":
            value = ["item": ["id": 10002, "library_id": 2, "kind": "season", "title": "Fixture season"],
                     "files": [], "children": [["id": 10003, "library_id": 2, "kind": "episode",
                                                   "title": "Fixture episode", "season_number": 1, "episode_number": 1]]]
        case "/api/v1/items/10003" where playableEpisode:
            value = ["item": ["id": 10003, "library_id": 2, "kind": "episode", "title": "The Crossing", "show_title": "Harbor Lights",
                              "season_number": 2, "episode_number": 4, "overview": "A synthetic episode."],
                     "files": [["id": 2, "filename": "crossing.mp4", "duration_ms": 120000, "container": "mp4", "video_codec": "h264", "width": 3840, "height": 2160]]]
        case "/api/v1/items/10003":
            value = ["item": ["id": 10003, "library_id": 2, "kind": "episode", "title": "Fixture episode",
                              "overview": "Synthetic episode information without starting playback."], "files": []]
        case "/api/v1/items/1/scrobble", "/api/v1/items/1/unscrobble": value = ["ok": true, "updated": 1]
        case "/api/v1/lists/watchlist":
            value = ["items": movieListed ? [["id": 1, "library_id": 1, "kind": "movie", "title": "A Movie 0"]] : []]
        case "/api/v1/search":
            value = ["results": [["id": 1, "library_id": 1, "kind": "movie", "title": "A Movie 0"]]]
        case "/api/v1/shared/libraries":
            value = ["libraries": [["import_id": "11111111-1111-4111-8111-111111111111", "server_id": "22222222-2222-4222-8222-222222222222", "catalogue_epoch": "33333333-3333-4333-8333-333333333333", "library_id": "1", "source_name": "Fixture Source", "availability": "online"]]]
        case "/api/v1/shared/continue-watching": value = ["groups": []]
        case "/api/v1/shared/imports/11111111-1111-4111-8111-111111111111/libraries":
            value = ["import_id": "11111111-1111-4111-8111-111111111111", "server_id": "22222222-2222-4222-8222-222222222222", "catalogue_epoch": "33333333-3333-4333-8333-333333333333", "libraries": [["library_id": "1", "name": "Shared fixture movies", "kind": "movie", "anime": false]]]
        case "/api/v1/shared/imports/11111111-1111-4111-8111-111111111111/libraries/1/items":
            value = ["items": playableShared ? [sharedItem] : [], "catalogue_revision": 1, "scope_generation": 1, "catalogue_generation": 1]
        case "/api/v1/shared/imports/11111111-1111-4111-8111-111111111111/items/1":
            value = ["item": sharedItem, "delivery_status": "available", "lifecycle_generation": 3,
                     "files": [["file_id": "5", "revision": String(repeating: "a", count: 64), "file_base": sharedBase,
                                "reference": sharedBinding, "size": "100000", "duration_ms": 120000, "container": "mp4", "video_codec": "h264", "width": 640, "height": 360]]]
        case sharedBase + "/decision":
            value = ["file_id": "5", "reference": sharedBinding, "method": "direct_play", "play_url": sharedBase + "/direct",
                     "delivery": ["mode": "direct", "url": sharedBase + "/direct"],
                     "source": ["container": "mp4", "hdr": "sdr"], "audio": [], "subtitles": [], "delivered_dynamic_range": "sdr"]
        case sharedBase + "/hls/sessions":
            let media = Bundle(for: TVNavigationServer.self).url(forResource: "navigation", withExtension: "mp4")!
            value = ["presentation": "direct", "session_id": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                     "url": sharedBase + "/direct?session=aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "length": (try! Data(contentsOf: media)).count, "mime": "video/mp4"]
        case "/api/v1/dvr/status":
            value = ["enabled": true, "owner_node_id": "fixture", "root": "fixture", "floor_bytes": 0,
                     "slots": ["max": 2, "reserve": 0, "recording": 0], "pad_start_s": 0, "pad_end_s": 0, "reminder_lead_s": 30]
        case "/api/v1/dvr/overview":
            value = ["version": 1, "server_now_ms": epoch, "availability": "complete", "runtime_supported": true,
                     "observation_age_ms": 0, "counts": ["recording": activeDvrRecording ? 1 : 0, "attention": 0], "active_truncated": false, "active": []]
        case "/api/v1/dvr/schedule":
            value = ["conflicts": 0, "rows": [recording(id: "scheduled", state: "scheduled")]]
        case "/api/v1/dvr/recordings":
            value = ["rows": [recording(id: "saved", state: "done")]]
        case "/api/v1/dvr/recordings/scheduled":
            value = recording(id: "scheduled", state: "scheduled")
        case "/api/v1/dvr/recordings/scheduled/events":
            value = ["rows": [["recording_id": "scheduled", "sequence": 1, "event_id": "event-1", "kind": "scheduled", "occurred_at_ms": epoch]], "history_complete": true]
        case "/api/v1/dvr/rules":
            value = [["id": "rule-1", "owner_user_id": 1, "priority": 1, "name": "Fixture series rule",
                      "match_mode": "title", "match_value": "Fixture", "new_only": false, "keep_mode": "all",
                      "keep_value": 0, "pad_start_s": 0, "pad_end_s": 0, "enabled": true, "created_at_ms": epoch, "updated_at_ms": epoch]]
        case "/api/v1/dvr/attention": value = ["rows": [], "total": 0]
        case "/api/v1/dvr/reminders": value = []
        case "/api/v1/live-tv/channels/news/sessions":
            value = ["session_id": "fixture-live", "playlist_url": "/api/v1/live-tv/sessions/fixture-live/master.m3u8", "live": true,
                     "channel": liveLineup ? lineupChannel(Self.lineup[0]) : ["id": "news", "guide_number": "12.1", "guide_name": "Evening News", "favorite": false, "drm": false, "support": "ready"]]
        case "/api/v1/live-tv/sessions/fixture-live/status":
            value = ["state": "active", "owner_node_id": "fixture", "encoder": "copy", "output_height": 360]
        case "/api/v1/live-tv/guide" where liveLineup: value = lineupGuide
        case "/api/v1/live-tv/channels" where liveLineup:
            value = ["channels": Self.lineup.map(lineupChannel), "freshness": "fresh", "age_seconds": 0]
        case "/api/v1/live-tv/guide" where guideChannelCount > 2:
            // Keep the current programme stable across a wall-clock half-hour boundary.
            let slot = Int(epoch / 1000) - 60
            value = ["source": "fixture", "freshness": "fresh", "age_seconds": 0,
                     "window": ["start": slot - 3600, "end": slot + 21600],
                     "channels": (0..<guideChannelCount).map { index in
                         ["id": "guide-\(index)", "guide_number": "\(100 + index)",
                          "programmes": (-2..<12).map { offset in
                              ["start": slot + offset * (index % 4 == 0 ? 7200 : 1800),
                               "end": slot + (offset + 1) * (index % 4 == 0 ? 7200 : 1800),
                               "title": "Programme \(index) slot \(offset)",
                               "synopsis": "A representative programme description for the full channel guide."] as [String: Any]
                          }] as [String: Any]
                     }]
        case "/api/v1/live-tv/channels" where guideChannelCount > 2:
            value = ["channels": (0..<guideChannelCount).map { index in
                ["id": "guide-\(index)", "guide_number": "\(100 + index)",
                 "guide_name": "Guide station \(index)", "favorite": false, "drm": false, "support": "ready"] as [String: Any]
            }, "freshness": "fresh", "age_seconds": 0]
        case "/api/v1/live-tv/guide":
            value = ["source": "fixture", "freshness": "fresh", "age_seconds": 0,
                     "window": ["start": epoch / 1000 - 3600, "end": epoch / 1000 + 7200],
                     "channels": [["id": "news", "guide_number": "12.1", "programmes": [["start": epoch / 1000 - 300, "end": epoch / 1000 + 3300, "title": "Fixture evening news"]]]]]
        case "/api/v1/live-tv/channels":
            value = ["channels": [["id": "news", "guide_number": "12.1", "guide_name": "Evening News", "favorite": false, "drm": false, "support": "ready"],
                                   ["id": "film", "guide_number": "27", "guide_name": "Film", "favorite": false, "drm": false, "support": "ready"]],
                     "freshness": "fresh", "age_seconds": 0]
        case "/api/v1/library-channels":
            let recipe: [String: Any] = ["version": 1, "library_ids": [1], "kinds": ["movie"],
                "genres_any": [], "tags_any": [], "keywords_any": [], "include_item_ids": [1],
                "include_show_ids": [], "exclude_item_ids": [], "exclude_show_ids": [],
                "ordering": "release_order", "include_specials": false, "auto_refresh": true, "match_all_in_scope": true]
            value = [["id": "fixture-channel", "owner_user_id": 1, "name": "Fixture channel",
                      "description": "Synthetic navigation video", "visibility": "personal", "enabled": true,
                      "revision": 1, "recipe": recipe, "seed": [0], "active_generation_id": "g",
                      "active_epoch_ms": epoch, "favourite": false, "created_at_ms": epoch,
                      "updated_at_ms": epoch, "source": "local"]]
        case "/api/v1/library-channels/guide":
            value = [programme(title: "On now fixture", ordinal: 0, start: epoch - 1000, end: epoch + channelProgrammeDurationMs - 1000),
                     programme(title: "Future fixture", ordinal: 1, start: epoch + channelProgrammeDurationMs - 1000, end: epoch + 2 * channelProgrammeDurationMs - 1000)]
        case "/api/v1/library-channels/fixture-channel/resolve":
            value = ["source": "local", "channel_id": "fixture-channel", "definition_revision": 1,
                     "generation_id": "g", "occurrence": ["cycle": 0, "ordinal": 0], "server_now_ms": epoch,
                     "starts_at_ms": epoch - 1000, "ends_at_ms": epoch + channelProgrammeDurationMs - 1000, "item_id": 1, "file_id": 1,
                     "position_ms": 1000, "capabilities": ["join_schedule": true, "watch_from_start": true,
                                                          "seek_while_following": false, "record": false]]
        case "/api/v1/files/2/decision":
            value = ["file_id": 2, "method": "direct_play", "play_url": "/fixture.mp4",
                     "delivery": ["mode": "direct", "url": "/fixture.mp4"],
                     "source": ["container": "mp4", "hdr": "sdr", "width": 3840, "height": 2160],
                     "audio": [["index": 1, "codec": "aac", "channels": 6, "language": "eng", "title": "Surround", "default": true],
                               ["index": 2, "codec": "aac", "channels": 2, "language": "fre", "title": "Stereo", "default": false]],
                     "subtitles": [["index": 3, "codec": "subrip", "language": "eng", "default": false, "forced": false, "text": true, "native": true],
                                   ["index": 4, "codec": "subrip", "language": "spa", "default": false, "forced": false, "text": true, "native": true]],
                     "ladder": [["height": 1080, "total_kbps": 8000, "peak_kbps": 10000], ["height": 720, "total_kbps": 4000, "peak_kbps": 6000]]]
        case "/api/v1/files/2/hls/sessions":
            value = ["session_id": "fixture-episode", "playlist_url": "/fixture.mp4", "vod": true, "height": 2160, "duration_ms": 120000]
        case "/api/v1/files/1/decision":
            value = ["file_id": 1, "method": "direct_play", "play_url": "/fixture.mp4"]
        case "/api/v1/library-channels/fixture-channel/sessions":
            value = ["playback": ["session_id": "fixture", "playlist_url": "/fixture.mp4", "duration_ms": channelProgrammeDurationMs,
                                  "media_origin_ms": 1000],
                     "library_channel": ["channel_id": "fixture-channel", "generation_id": "g", "cycle": 0,
                                         "ordinal": 0, "tune_sequence": requestBody["tune_sequence"] ?? 1,
                                         "starts_at_ms": epoch - 1000, "ends_at_ms": epoch + channelProgrammeDurationMs - 1000]]
        case "/api/v1/libraries/1/items":
            let query = Dictionary(uniqueKeysWithValues: (url.queryItems ?? []).map { ($0.name, $0.value ?? "") })
            let offset = Int(query["offset"] ?? "0") ?? 0
            let limit = Int(query["limit"] ?? "200") ?? 200
            var items: [[String: Any]] = (0..<itemCount).map { id in
                let letter = String(UnicodeScalar(65 + min(25, id * 26 / itemCount))!)
                let title = "\(letter) Movie \(id)"
                return ["id": id + 1, "library_id": 1, "kind": "movie", "title": title,
                        "sort_title": title.lowercased(), "year": 2000 + id / 16,
                        "watch": ["watched": id == 0 && movieWatched]]
            }
            if query["sort"] == "year" { items.reverse() }
            value = ["items": Array(items.dropFirst(offset).prefix(limit)), "total": items.count]
        default: value = [:]
        }
        return try! JSONSerialization.data(withJSONObject: path == "/api/v1/items/1" ? withTitleArtwork(value) : value)
    }

    private struct Station { let id, number, name: String; let slots: [(half: Int, title: String)] }
    private static let lineup: [Station] = [
        .init(id: "news", number: "4", name: "Harbor One", slots: [(2, "Evening Report"), (1, "Coast Weather"), (3, "The Long Pier"), (2, "Late Report")]),
        .init(id: "two", number: "5", name: "Harbor Two", slots: [(1, "Garden Hour"), (2, "Antiques Afloat"), (2, "Night Kitchen"), (3, "Quiet Water")]),
        .init(id: "coast", number: "7", name: "North Coast", slots: [(3, "Lighthouse Keepers"), (1, "Tide Table"), (2, "Salt Road"), (2, "Harbor Lights")]),
        .init(id: "lake", number: "9", name: "Lakeside", slots: [(1, "Regional News"), (1, "Markets"), (4, "Match Night: Rovers at Lakeside"), (2, "Highlights")]),
        .init(id: "classic", number: "12", name: "Cinema Classic", slots: [(4, "The Glass Station"), (4, "Night Ferry")]),
        .init(id: "arts", number: "14", name: "City Arts", slots: [(2, "Studio Visit"), (3, "Quartet in Winter"), (3, "The Paper Theatre")]),
        .init(id: "open", number: "21", name: "Open Country", slots: [(1, "Hedgerow"), (1, "Farm Notes"), (2, "Upland"), (4, "River Year")]),
        .init(id: "film", number: "27", name: "Film", slots: [(4, "Seven Days North"), (4, "Paper Lanterns")]),
        .init(id: "kids", number: "32", name: "Kids Club", slots: [(1, "Bolt and Button"), (1, "Moon Garage"), (1, "Pocket Zoo"), (1, "Bedtime Bus"), (4, "Quiet Hours")]),
        .init(id: "science", number: "40", name: "Science Now", slots: [(2, "Deep Field"), (2, "Small Machines"), (2, "Ice Core"), (2, "Deep Field")]),
        .init(id: "world", number: "52", name: "World Report", slots: [(1, "Headlines"), (1, "Briefing"), (2, "Correspondents"), (4, "World Tonight")]),
        .init(id: "music", number: "60", name: "Late Music", slots: [(3, "Live from the Pier"), (3, "After Hours"), (2, "Slow Radio")]),
    ]
    private func lineupChannel(_ station: Station) -> [String: Any] {
        ["id": station.id, "guide_number": station.number, "guide_name": station.name, "favorite": station.id == "news" || station.id == "arts",
         "drm": false, "support": "ready", "hd": true, "video_codec": "mpeg2video", "audio_codec": "ac3",
         "source_format": ["video_width": 1920, "video_height": 1080, "scan": "interlaced", "audio_channels": 6, "audio_layout": "5.1", "observed_at": epoch]]
    }
    private var lineupGuide: [String: Any] {
        let slot = Int(epoch / 1000) / 1800 * 1800 - 1800
        return ["source": "fixture", "freshness": "fresh", "age_seconds": 0, "window": ["start": slot - 3600, "end": slot + 21600],
                "channels": Self.lineup.map { station -> [String: Any] in
                    var at = slot
                    var programmes: [[String: Any]] = []
                    for _ in 0..<3 {
                        for entry in station.slots {
                            programmes.append(["start": at, "end": at + entry.half * 1800, "title": entry.title,
                                               "synopsis": "A synthetic description of \(entry.title), written for the fixture guide and long enough to need more than one line on a television."])
                            at += entry.half * 1800
                        }
                    }
                    return ["id": station.id, "guide_number": station.number, "programmes": programmes]
                }]
    }

    private func withTitleArtwork(_ value: Any) -> Any {
        guard var page = value as? [String: Any], var item = page["item"] as? [String: Any] else { return value }
        if titleBackdrop { item["backdrop"] = "/api/v1/images/title-backdrop.png?v=1" }
        if titleLogo { item["logo"] = "/api/v1/images/title-logo.png?v=1" }
        page["item"] = item
        return page
    }
}
#endif
