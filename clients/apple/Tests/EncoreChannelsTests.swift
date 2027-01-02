import SwiftUI
import XCTest
@testable import plurx

/// The server as the channel editor sees it: one that only counts deletions.
private final class ChannelHTTP: URLProtocol {
    static let lock = NSLock()
    static var deletions: [String] = []
    static var session: URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [ChannelHTTP.self]
        return URLSession(configuration: configuration)
    }
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let deletes = request.httpMethod == "DELETE"
        if deletes { Self.lock.withLock { Self.deletions.append(request.url!.lastPathComponent) } }
        client?.urlProtocol(self, didReceive: HTTPURLResponse(url: request.url!, statusCode: deletes ? 204 : 404, httpVersion: nil, headerFields: [:])!, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: Data())
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

/// What Encore's Channels says and asks for, apart from any screen.
@MainActor
final class EncoreChannelsTests: XCTestCase {
    private let start: Int64 = 1_766_966_400_000

    private func channel(enabled: Bool = true, generation: String? = "g", favourite: Bool = false, build: String? = nil,
                         id: String = "harbor", name: String = "Harbor Nights") -> LibraryChannel {
        LibraryChannel(id: id, ownerUserId: 1, name: name, description: "", visibility: .shared, enabled: enabled, revision: 1,
                       recipe: LibraryChannelRecipe(), seed: [], activeGenerationId: generation, activeEpochMs: nil,
                       pendingGenerationId: nil, pendingEpochMs: nil, favourite: favourite, createdAtMs: 0, updatedAtMs: 0,
                       buildState: build)
    }

    private func programme(_ title: String = "The Long Tide", item: Int = 1, minutes: Int64 = 125, from: Int64 = 0, channel: String = "harbor") -> LibraryChannelProgramme {
        LibraryChannelProgramme(source: "local", channelId: channel, generationId: "g", cycle: 0, ordinal: UInt32(item),
                                startsAtMs: start + from * 60_000, endsAtMs: start + (from + minutes) * 60_000, itemId: item, fileId: item, title: title)
    }

    private func detail(_ json: String) throws -> ItemDetail {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(ItemDetail.self, from: Data(json.utf8))
    }

    private var episode: ItemDetail {
        get throws {
            try detail(#"""
            {"item":{"id":7,"kind":"episode","title":"Frost Line","season_number":1,"episode_number":7,"poster":"/still.png"},
             "files":[{"id":7,"available":false}],
             "ancestors":[{"id":5,"kind":"show","title":"Northfield","poster":"/show.png"},{"id":6,"kind":"season","title":"Season 1"}]}
            """#)
        }
    }

    // MARK: The row, from both kinds of channel

    func testAStationsRowSaysWhatItAlwaysHas() {
        let now = Int(start / 1_000)
        let station = LiveTvChannel(id: "4", guideNumber: "4", guideName: "Harbor One", favorite: true, drm: false, support: "ready",
                                    hd: nil, videoCodec: nil, audioCodec: nil)
        let airing = LiveTvAiring(now: LiveTvProgramme(start: now - 1_800, end: now + 1_800, title: "Evening Report"), next: nil, progress: 0.5)
        let row = EncoreChannelRowModel(live: station, airing: airing, now: now, watching: true)
        XCTAssertEqual(row.leading, .number("4"))
        XCTAssertEqual(row.title, "Evening Report")
        XCTAssertEqual(row.line, "Harbor One · \(liveTvTime(now - 1_800)) – \(liveTvTime(now + 1_800))")
        XCTAssertEqual(row.progress, 0.5)
        XCTAssertTrue(row.watching && row.favourite && row.enabled)
        XCTAssertFalse(row.locked)

        let silent = EncoreChannelRowModel(live: station, airing: .none, now: now, watching: false)
        XCTAssertEqual(silent.title, "Harbor One")
        XCTAssertEqual(silent.line, "No programme information")
        XCTAssertTrue(silent.enabled)

        let protected = LiveTvChannel(id: "9", guideNumber: "9", guideName: "Film", favorite: false, drm: true, support: "drm_unsupported",
                                      hd: nil, videoCodec: nil, audioCodec: nil)
        let locked = EncoreChannelRowModel(live: protected, airing: airing, now: now, watching: false)
        XCTAssertEqual(locked.title, "Film")
        XCTAssertEqual(locked.line, "Protected · not playable")
        XCTAssertTrue(locked.locked)
        XCTAssertFalse(locked.enabled)
    }

    func testALibraryChannelsRowNamesTheShowAndItsTimeLeft() throws {
        let title = EncoreChannelTitle(detail: try episode, fileId: 7)
        let on = programme("Frost Line", item: 7, minutes: 100)
        let row = EncoreChannelRowModel(library: channel(favourite: true), programme: on, title: title, nowMs: start + 28 * 60_000, watching: false)
        XCTAssertEqual(row.leading, .artwork("/show.png"), "An episode stands under its show's poster, not a cropped still")
        XCTAssertEqual(row.title, "Northfield · S1 · E7")
        XCTAssertEqual(row.line, "Harbor Nights · " + EncoreChannelText.times(on))
        XCTAssertEqual(row.timeLeft, "1 h 12 min left")
        XCTAssertEqual(row.progress ?? 0, 0.28, accuracy: 0.001)
        XCTAssertTrue(row.favourite && row.enabled)
        XCTAssertFalse(row.locked)
        XCTAssertEqual(title.guideName, "S1 · E7 · Frost Line")
        XCTAssertTrue(title.fileMissing)

        let waiting = EncoreChannelRowModel(library: channel(), programme: on, title: nil, nowMs: start, watching: true)
        XCTAssertEqual(waiting.title, "Frost Line", "The schedule's own name until the title is known")
        XCTAssertEqual(waiting.leading, .artwork(nil))
    }

    func testAChannelThatCannotBeWatchedSaysWhy() {
        let on = programme()
        for (subject, words) in [(channel(enabled: false), "Switched off"), (channel(generation: nil), "Getting ready"),
                                 (channel(generation: nil, build: "failed"), "Its schedule could not be made")] {
            let row = EncoreChannelRowModel(library: subject, programme: subject.enabled ? nil : on, title: nil, nowMs: start, watching: false)
            XCTAssertEqual(row.title, "Harbor Nights")
            XCTAssertEqual(row.line, words)
            XCTAssertFalse(row.enabled)
            XCTAssertNil(row.timeLeft)
        }
        XCTAssertTrue(EncoreChannelStatus(channel(), programme: nil).joinable, "A gap in the guide is not a channel that is not ready")
        XCTAssertTrue(EncoreChannelStatus(channel(), programme: on).joinable)
    }

    func testTimeLeftAndTheReasonAProgrammeDidNotPlay() {
        func left(_ minutes: Int64) -> String? { EncoreChannelText.timeLeft(endsAtMs: start + minutes * 60_000, nowMs: start) }
        XCTAssertEqual(left(34), "34 min left")
        XCTAssertEqual(left(60), "1 h left")
        XCTAssertEqual(left(100), "1 h 40 min left")
        XCTAssertNil(left(0))
        XCTAssertEqual(EncoreChannelText.timeLeft(endsAtMs: start + 1, nowMs: start), "1 min left")
        XCTAssertEqual(EncoreChannelText.failure(channel: "Harbor Nights", fileMissing: true, next: "Night Ferry", at: start),
                       "Its file is missing. Harbor Nights moves on to Night Ferry at \(liveTvTime(Int(start / 1_000))).")
        XCTAssertEqual(EncoreChannelText.failure(channel: "Harbor Nights", fileMissing: false, next: nil, at: nil), "", "No guessed reason")
        XCTAssertEqual([0, 1, 7].map(EncoreChannelText.count), ["No channels", "1 channel", "7 channels"])
    }

    func testThePageTellsLoadingFromNoneFromUnavailable() {
        func phase(_ loaded: Bool, _ channels: Int, _ message: String) -> EncoreChannelsState.Phase {
            EncoreChannelsState.phase(loaded: loaded, channels: channels, message: message)
        }
        XCTAssertEqual(phase(false, 0, "Choose a channel to join its schedule."), .loading)
        XCTAssertEqual(phase(true, 0, "No Library channels yet. An administrator can make the first one."), .empty)
        XCTAssertEqual(phase(true, 0, "Server returned 500"), .unavailable)
        XCTAssertEqual(phase(false, 3, ""), .ready)
    }

    // MARK: The guide's hours, the later programme and full screen

    func testTheGuideReadsItsHoursBeforeItShowsThemAndStaysWithinADay() async {
        let now = Int(start / 1_000), schedule = EncoreChannelsSchedule(now: now), first = LiveTvGridMetrics.window(now: now).start
        var asked: [Int64] = []
        schedule.connect { _, from, _ in
            asked.append(from)
            XCTAssertEqual(schedule.start, first, "The hours on show wait for the answer")
            return [self.programme("Later", item: 9, from: (from - self.start) / 60_000)]
        }
        await schedule.page(by: 1, now: now, ids: ["harbor"])
        XCTAssertEqual(schedule.start, first + EncoreChannelsSchedule.spanSeconds)
        XCTAssertEqual(asked, [Int64(schedule.start) * 1_000])
        XCTAssertFalse(schedule.followsNow)
        XCTAssertEqual(schedule.programmes.map(\.title), ["Later"])
        schedule.connect { _, _, _ in [] }
        for _ in 0..<30 { await schedule.page(by: 1, now: now, ids: ["harbor"]) }
        XCTAssertEqual(schedule.start, first + EncoreChannelsSchedule.reachSeconds)
        XCTAssertFalse(schedule.canPage(by: 1, now: now))
        await schedule.returnToNow(now, ids: ["harbor"])
        XCTAssertEqual(schedule.start, first)
        XCTAssertTrue(schedule.followsNow)
    }

    /// Two reads of the same hours, with the schedule rebuilt between them,
    /// answered the wrong way round.
    func testAnAnswerOvertakenByALaterReadChangesNothing() async {
        let now = Int(start / 1_000), schedule = EncoreChannelsSchedule(now: now), first = LiveTvGridMetrics.window(now: now).start
        var open: [CheckedContinuation<[LibraryChannelProgramme], Never>] = []
        schedule.connect { _, _, _ in await withCheckedContinuation { open.append($0) } }
        let older = Task { await schedule.page(by: 1, now: now, ids: ["harbor"]) }
        for _ in 0..<100 where open.count < 1 { await Task.yield() }
        let newer = Task { await schedule.page(by: 1, now: now, ids: ["harbor"]) }
        for _ in 0..<100 where open.count < 2 { await Task.yield() }
        XCTAssertEqual(open.count, 2)
        open[1].resume(returning: [programme("Rebuilt", item: 2, minutes: 60, from: 200)])
        await newer.value
        open[0].resume(returning: [programme("Old", item: 1, minutes: 60, from: 200)])
        await older.value
        XCTAssertEqual(schedule.programmes.map(\.title), ["Rebuilt"])
        XCTAssertEqual(schedule.start, first + EncoreChannelsSchedule.spanSeconds)
    }

    // MARK: Changing channel in full screen

    /// The waits of a channel change, ended by the test.
    @MainActor private final class Waits {
        private var parked: [(UInt64, CheckedContinuation<Void, Error>)] = []
        var lengths: [UInt64] { parked.map(\.0) }
        func wait(_ length: UInt64) async throws {
            try await withCheckedThrowingContinuation { parked.append((length, $0)) }
            try Task.checkCancellation()
        }
        func end() { let all = parked; parked = []; all.forEach { $0.1.resume() } }
    }

    func testAChannelChosenByNameReplacesAStepThatIsWaiting() async {
        let waits = Waits(), change = EncoreChannelChange(pause: waits.wait)
        var joined: [String] = []
        let join: (LibraryChannel) async -> Void = { joined.append($0.id) }
        change.step(to: channel(id: "b"), playing: "a", join: join)
        change.step(to: channel(id: "c"), playing: "a", join: join)
        await settle()
        XCTAssertEqual(change.target?.id, "c")
        change.select(channel(id: "d"), playing: "a", join: join)
        await settle()
        waits.end()
        await settle()
        XCTAssertEqual(joined, ["d"], "neither step starts")
        XCTAssertEqual(change.target?.id, nil, "its name goes a while after it is asked for")
    }

    func testAHeldStepStartsOnlyTheChannelItStopsOn() async {
        let waits = Waits(), change = EncoreChannelChange(pause: waits.wait)
        var joined: [String] = []
        for id in ["b", "c", "d"] { change.step(to: channel(id: id), playing: "a") { joined.append($0.id) } }
        await settle()
        waits.end()
        await settle()
        XCTAssertEqual(joined, ["d"])
        XCTAssertEqual(change.target?.id, "d", "named until its picture is up")
        waits.end()
        await settle()
        XCTAssertNil(change.target)
    }

    func testBackOnWhatIsPlayingAWaitingStepIsDroppedAndNothingStarts() async {
        let waits = Waits(), change = EncoreChannelChange(pause: waits.wait)
        var joined: [String] = []
        let join: (LibraryChannel) async -> Void = { joined.append($0.id) }
        for back in [{ change.step(to: self.channel(id: "a"), playing: "a", join: join) }, { change.select(self.channel(id: "a"), playing: "a", join: join) }] {
            change.step(to: channel(id: "b"), playing: "a", join: join)
            await settle()
            XCTAssertTrue(change.waits(watching: "a"))
            back()
            XCTAssertNil(change.target)
            XCTAssertFalse(change.waits(watching: "a"))
            waits.end()
            await settle()
        }
        XCTAssertEqual(joined, [])
    }

    func testTheChannelOnScreenIsStartedAgainWhenItsPictureBrokeOffOrAnotherIsBeingJoined() async {
        XCTAssertEqual(EncoreChannelChange.playing(watching: "a", busy: false, failed: false), "a")
        for (busy, failed) in [(false, true), (true, false)] {
            let change = EncoreChannelChange(pause: Waits().wait)
            var joined: [String] = []
            change.select(channel(id: "a"), playing: EncoreChannelChange.playing(watching: "a", busy: busy, failed: failed)) { joined.append($0.id) }
            await settle()
            XCTAssertEqual(joined, ["a"])
        }
    }

    func testTheControlsAreThePicturesAgainAsSoonAsTheChannelChosenPlays() async {
        let change = EncoreChannelChange(pause: Waits().wait)
        var joined: [String] = []
        change.select(channel(id: "b"), playing: "a") { joined.append($0.id) }
        await settle()
        XCTAssertEqual(joined, ["b"])
        XCTAssertTrue(change.waits(watching: "a"))
        XCTAssertNotNil(change.target, "still named for a moment")
        XCTAssertFalse(change.waits(watching: "b"))
        XCTAssertFalse(EncoreChannelControl.row(nil, changing: true).contains(.fromStart))
        XCTAssertTrue(EncoreChannelControl.row(nil, changing: true).contains(.playPause), "it keeps its place, and focus")
    }

    func testPauseWaitsWhileTheChannelOnScreenIsStartedAgain() async {
        let change = EncoreChannelChange(pause: Waits().wait)
        XCTAssertFalse(change.pauseWaits(watching: "a", busy: false))
        change.select(channel(id: "a"), playing: nil) { _ in }
        XCTAssertFalse(change.waits(watching: "a"), "the picture is no other channel's")
        XCTAssertTrue(change.pauseWaits(watching: "a", busy: true))
        XCTAssertFalse(change.pauseWaits(watching: "a", busy: false), "it plays, still named for a moment")
        change.select(channel(id: "b"), playing: "a") { _ in }
        XCTAssertTrue(change.pauseWaits(watching: "a", busy: false))
        await settle()
    }

    func testARebuiltScheduleReplacesTheOldOneOnlyWhereTheyOverlap() {
        let schedule = EncoreChannelsSchedule(now: Int(start / 1_000))
        schedule.merge([programme("Old", item: 1, minutes: 60), programme("Kept", item: 2, minutes: 60, from: 60),
                        programme("Other channel", item: 3, minutes: 60, channel: "kids")])
        schedule.merge([programme("New", item: 4, minutes: 60)])
        XCTAssertEqual(schedule.programmes.map(\.title), ["New", "Kept", "Other channel"])
        schedule.merge([])
        XCTAssertEqual(schedule.programmes.count, 3)
    }

    func testALaterProgrammeOffersPlayingItWatchingTheChannelAndItsPage() {
        var chosen: [String] = []
        func choices(onNow: String?, playable: Bool) -> [RemoteChoice] {
            EncoreChannelText.laterChoices(name: "Tin Stars", channel: channel(), onNow: onNow, left: "9 min left", library: "Movies", playable: playable,
                                           play: { chosen.append("play") }, watch: { chosen.append("watch") }, open: { chosen.append("open") })
        }
        let all = choices(onNow: "Salt Road", playable: true)
        XCTAssertEqual(all.map(\.label), ["Play now", "Watch Harbor Nights", "Open Tin Stars"])
        XCTAssertEqual(all.map(\.detail), ["It is in your library, so there is no wait", "On now: Salt Road · 9 min left", "Its page in Movies"])
        all.forEach { $0.choose() }
        XCTAssertEqual(chosen, ["play", "watch", "open"])
        XCTAssertEqual(choices(onNow: nil, playable: false).map(\.id), ["open"], "Nothing is offered that cannot be done")
    }

    #if os(iOS)
    /// Only the viewer's own Stop is said, and it never mentions a tuner.
    func testStopRemembersWhatWasStoppedAndWhen() async {
        let controller = LibraryChannelPlayerController.testingAttached(to: channel()), page = EncoreChannelsState()
        await page.stop(controller: controller)
        XCTAssertNil(page.stopped, "A page that lets a channel go has nothing to say")
        controller.testingWatch(channel(), resolved: LibraryChannelResolved(
            source: "local", channelId: channel().id, definitionRevision: 1, generationId: "g", occurrence: LibraryChannelOccurrence(cycle: 0, ordinal: 1),
            serverNowMs: start, startsAtMs: start, endsAtMs: start + 1, itemId: 1, fileId: 1, positionMs: 0,
            capabilities: LibraryChannelCapabilities(joinSchedule: true, watchFromStart: true, seekWhileFollowing: false, record: false)), title: "Salt Road")
        await page.stopWatching(controller: controller, at: Int(start / 1_000))
        XCTAssertNil(controller.watching)
        XCTAssertEqual(page.stopped?.channelId, channel().id)
        XCTAssertEqual(page.heldChannelId, channel().id)
        XCTAssertEqual(page.stopped.map { EncoreLiveLast.stopped("Harbor Nights", at: $0.at) },
                       "You stopped Harbor Nights at \(liveTvTime(Int(start / 1_000))).")
        page.joinStarted(true)
        XCTAssertNil(page.stopped, "Something plays again")
    }
    #endif

    func testMoreOffersWhatTheChannelAndItsViewerAllow() {
        var chosen: [String] = []
        let actions = EncoreChannelMenu.Actions(watch: { chosen.append("watch") }, favourite: { chosen.append("favorite") },
                                                edit: { chosen.append("edit") }, stop: { chosen.append("stop") })
        func ids(_ menu: EncoreChannelMenu) -> [String] { menu.choices(actions).map(\.id) }
        XCTAssertEqual(ids(EncoreChannelMenu(channel: channel(), joinable: true, onNow: "Salt Road")),
                       ["watch", "from-start", "favorite", "open", "refresh", "report"])
        XCTAssertFalse(ids(EncoreChannelMenu(channel: channel(), joinable: true, onNow: "Salt Road", startsOver: false)).contains("from-start"))
        var mine = channel()
        mine.canEdit = true
        let held = EncoreChannelMenu(channel: mine, joinable: true, onNow: "Salt Road", unheaded: true)
        XCTAssertEqual(ids(held), ["watch", "from-start", "favorite", "open", "edit", "favorites-only", "new", "refresh", "report"])
        held.choices(actions).filter { ["watch", "favorite", "edit"].contains($0.id) }.forEach { $0.choose() }
        XCTAssertEqual(chosen, ["watch", "favorite", "edit"])
        XCTAssertEqual(ids(EncoreChannelMenu(channel: mine, watching: true, joinable: true, onNow: "Salt Road",
                                             fullscreen: true, pictureInPicture: true)),
                       ["mute", "pip", "from-start", "favorite", "open", "edit", "stop", "report"], "Full screen keeps all but the channel list's own")
        XCTAssertEqual(ids(EncoreChannelMenu(channel: channel(), joining: true, joinable: true, onNow: "Salt Road", startsOver: false)),
                       ["favorite", "open", "stop", "refresh", "report"], "On its way it can be stopped, not watched")
        func guide(_ open: Bool?) -> String? {
            EncoreChannelMenu(channel: channel(), unheaded: true, guideOpen: open).choices(actions).first { $0.id == "guide" }?.label
        }
        XCTAssertEqual(guide(false), "Channel guide")
        XCTAssertEqual(guide(true), "On now", "The way back is under More too")
        XCTAssertNil(guide(nil), "A page with its own switch offers neither")
    }

    func testAPauseSaysNothingUntilTheChannelHasMovedOn() {
        func note(_ problem: LibraryChannelProblem?, paused: Bool) -> String? {
            EncoreChannelText.note(problem, paused: paused, channel: "Harbor Nights", next: nil)
        }
        XCTAssertNil(note(nil, paused: true), "The button says Resume live")
        XCTAssertEqual(note(.movedOnWhilePaused, paused: true), "Harbor Nights has moved on. Resume joins what is on now.")
        XCTAssertNil(note(.movedOnWhilePaused, paused: false))
        XCTAssertEqual(note(.endedEarly, paused: false), "Harbor Nights carries on shortly.")
        XCTAssertEqual(EncoreChannelText.note(.endedEarly, paused: false, channel: "Harbor Nights", next: (title: "Night Ferry", atMs: start)),
                       "Next: Night Ferry at \(liveTvTime(Int(start / 1_000)))")
        XCTAssertEqual(note(.favouriteNotSaved, paused: false), "Couldn't save your favorite. Try again.")
    }

    func testOnlyAJoinUnderWayTakesTheCountsPlace() {
        func status(_ message: String, busy: Bool = false) -> String { EncoreChannelText.status(message: message, busy: busy, channels: 7) }
        XCTAssertEqual(status("Joining Harbor Nights…", busy: true), "Joining Harbor Nights…")
        for message in ["Joining Harbor Nights…", "Server returned 500", "Paused — audio interrupted",
                        "Following live · seeking and watch history are off"] {
            XCTAssertEqual(status(message), "7 channels", message)
        }
        XCTAssertEqual(status("The request timed out.", busy: true), "7 channels")
    }

    func testAFailedJoinSaysOnlyWhatItsCodeSays() {
        func reason(_ code: String, _ message: String = "node n-7 generation g") -> String? {
            EncoreChannelText.failureReason(APIError.refused(status: 503, code: code, message: message, positionMs: nil))
        }
        XCTAssertEqual(reason("file_missing"), "Its file is missing.")
        XCTAssertEqual(reason("scheduled_media_unavailable"), "Its file is missing or has changed.")
        XCTAssertEqual(reason("channel_unavailable"), "This channel is switched off.")
        XCTAssertEqual(reason("channel_unavailable", "Turn channels on in Settings"), "Channels are switched off on your server.")
        XCTAssertEqual(reason("channel_empty"), "Nothing is scheduled on this channel.")
        XCTAssertEqual(reason("encoder_capacity"), "Your server is busy with other playback.")
        XCTAssertNil(reason("media_owner_lost"))
        XCTAssertNil(EncoreChannelText.failureReason(APIError.http(500)))
        XCTAssertNil(EncoreChannelText.note(.joinFailed(channel(), reason: nil), paused: false, channel: "Harbor Nights", next: nil),
                     "The picture's place says it")
        XCTAssertEqual(EncoreChannelText.failure(channel: "Harbor Nights", reason: reason("channel_empty"), fileMissing: false, next: nil, at: nil),
                       "Nothing is scheduled on this channel.")
    }

    func testEveryPageOnThePlayerTakesAFailedJoin() {
        let controller = LibraryChannelPlayerController.testingAttached(to: channel())
        let pages = [EncoreChannelsState(), EncoreChannelsState()]
        for page in pages {
            page.adoptFailedJoin(.joinFailed(channel(), reason: "Its file is missing."), controller: controller)
            XCTAssertEqual(page.failure?.reason, "Its file is missing.")
            XCTAssertEqual(page.failure?.title, "Harbor Nights")
        }
        pages[0].joinStarted(true)
        XCTAssertNil(pages[0].failure)
        pages[1].adoptFailedJoin(.favouriteNotSaved, controller: controller)
    }

    func testTheEditorNeverPrintsWhatWasThrown() {
        func said(_ error: Error) -> String { EncoreChannelText.editorFailure(error, "Couldn't save this channel.") }
        XCTAssertEqual(said(APIError.http(500)), "Couldn't save this channel.")
        XCTAssertEqual(said(APIError.transport("socket 61")), "Couldn't save this channel.")
        XCTAssertEqual(said(APIError.conflict(code: "channel_revision_changed", message: "revision 4")),
                       "This channel was changed somewhere else. Close this and open it again.")
        XCTAssertEqual(said(APIError.refused(status: 422, code: "channel_limit_exceeded", message: "limit 20", positionMs: nil)),
                       "You have as many channels as your server allows. Delete one first.")
    }

    #if os(tvOS)
    func testFullScreenOffersNoRecordAndItsBarDoesNotSeek() {
        func row(fromStart: Bool) -> [EncoreChannelControl] {
            EncoreChannelControl.row(LibraryChannelCapabilities(joinSchedule: true, watchFromStart: fromStart, seekWhileFollowing: false, record: true))
        }
        XCTAssertEqual(row(fromStart: true), [.playPause, .fromStart, .guide, .channels, .more])
        XCTAssertEqual(row(fromStart: false), [.playPause, .guide, .channels, .more])
        XCTAssertTrue(EncoreChannelInput.bar(.down))
        for input in [LiveTvContractInput.left, .right, .up, .select] { XCTAssertFalse(EncoreChannelInput.bar(input), "The bar only shows the time") }
    }

    func testUpAndDownChangeChannelWhileTheControlsAreHidden() {
        XCTAssertEqual(EncoreChannelInput.hidden(.up), .step(-1))
        XCTAssertEqual(EncoreChannelInput.hidden(.down), .step(1))
        for input in [LiveTvContractInput.left, .right, .select] { XCTAssertEqual(EncoreChannelInput.hidden(input), .reveal) }
        XCTAssertEqual(EncoreChannelInput.hidden(.back), .none)
        let channels = [channel(id: "a"), channel(enabled: false, id: "b"), channel(generation: nil, id: "c"), channel(id: "d")]
        func step(_ from: String?, _ delta: Int) -> String? {
            EncoreChannelInput.channel(from: from, by: delta, among: channels, programmes: [], nowMs: start)?.id
        }
        XCTAssertEqual(step("a", 1), "d", "Channels that cannot be watched are passed over")
        XCTAssertEqual(step("d", 1), "a")
        XCTAssertEqual(step("a", -1), "d")
        XCTAssertNil(EncoreChannelInput.channel(from: "a", by: 1, among: [channels[0]], programmes: [], nowMs: start), "The only channel is not joined again")
    }
    #endif

    // MARK: Looking titles up

    /// Answers when told to, and counts who asked.
    @MainActor private final class Library {
        var asked: [Int] = []
        var open: [Int: CheckedContinuation<ItemDetail, Error>] = [:]
        func read(_ id: Int) async throws -> ItemDetail {
            asked.append(id)
            return try await withCheckedThrowingContinuation { open[id] = $0 }
        }
        func answer(_ id: Int, _ result: Result<ItemDetail, Error>) { open.removeValue(forKey: id)?.resume(with: result) }
    }

    private func settle() async { for _ in 0..<20 { await Task.yield() } }

    func testOnlyRowsOnScreenAskAndNoTitleIsAskedForTwice() async throws {
        let library = Library(), titles = EncoreChannelTitles(), answer = try episode
        titles.connect(library.read)
        await settle()
        XCTAssertEqual(library.asked, [], "Nothing is asked for until a row shows it")

        // Five rows appear, two of them showing the same title.
        for id in [1, 2, 3, 4, 5, 5] { titles.enter(itemId: id, fileId: id) }
        await settle()
        XCTAssertEqual(library.asked, [1, 2, 3], "Three at a time")

        // The fourth scrolls away before its turn; one of the two fives stays.
        titles.leave(itemId: 4)
        titles.leave(itemId: 5)
        library.answer(1, .success(answer))
        library.answer(2, .failure(URLError(.badServerResponse)))
        library.answer(3, .success(answer))
        await settle()
        XCTAssertEqual(library.asked, [1, 2, 3, 5])
        XCTAssertNotNil(titles[1])
        XCTAssertNil(titles[2])
        library.answer(5, .success(answer))
        await settle()

        // Scrolling away and back asks for none of them again, failed or not.
        for id in [1, 2, 3, 5] { titles.leave(itemId: id); titles.enter(itemId: id, fileId: id) }
        await settle()
        XCTAssertEqual(library.asked, [1, 2, 3, 5])

        // A refresh forgives the failure, and the row that was dropped may return.
        titles.refresh()
        titles.enter(itemId: 2, fileId: 2)
        titles.enter(itemId: 4, fileId: 4)
        titles.enter(itemId: 1, fileId: 1)
        await settle()
        XCTAssertEqual(library.asked, [1, 2, 3, 5, 2, 4])
        library.answer(2, .success(answer))
        library.answer(4, .success(answer))
        await settle()
        XCTAssertNotNil(titles[2])
    }

    func testARowThatLeavesTheScreenLetsItsTitleGo() async {
        let library = Library(), titles = EncoreChannelTitles()
        titles.connect(library.read)
        let rows = (1...4).map { id in Task { await titles.hold(programme(item: id)) } }
        await settle()
        XCTAssertEqual(library.asked.count, 3)
        rows[3].cancel()
        await rows[3].value
        for id in 1...3 { library.answer(id, .failure(URLError(.timedOut))) }
        await settle()
        XCTAssertEqual(Set(library.asked), [1, 2, 3], "The fourth left before its turn")
        rows.forEach { $0.cancel() }
    }

    // MARK: The editor

    func testDeletingAChannelAsksFirst() throws {
        var deleted = 0, asking = false
        let button = EncoreDeleteChannelButton(channel: channel(), asking: Binding(get: { asking }, set: { asking = $0 })) { deleted += 1 }
        button.press()
        XCTAssertTrue(asking)
        XCTAssertEqual(deleted, 0)

        let host = UIHostingController(rootView: EncoreDeleteChannelButton(channel: channel(), asking: .constant(true)) { deleted += 1 })
        let window = UIWindow(frame: UIScreen.main.bounds)
        window.rootViewController = host
        window.makeKeyAndVisible()
        defer { window.isHidden = true }
        let deadline = Date().addingTimeInterval(20)
        while !(host.presentedViewController is UIAlertController), Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.05)) }
        let alert = try XCTUnwrap(host.presentedViewController as? UIAlertController)
        XCTAssertEqual(alert.title, "Delete Harbor Nights?")
        XCTAssertEqual(alert.message, "The channel and its schedule are removed for every viewer. Its titles stay in your library. This cannot be undone.")
        XCTAssertEqual(Set(alert.actions.compactMap(\.title)), ["Delete channel", "Keep"])
        XCTAssertEqual(deleted, 0)
    }

    #if os(iOS)
    /// The editor itself on its last step, where its delete button has just asked.
    private func editorAsking(_ channel: LibraryChannel) throws -> UIWindow {
        let model = AppModel(startServices: false, makeAPI: { _ in PlurxAPI(origin: "https://b.test", testTransport: ChannelHTTP.session) })
        let view = NavigationStack { LibraryChannelEditor(channel: channel, seed: nil, step: 2, confirmingDelete: true) {} }
            .environment(\.encoreLayout, true).environmentObject(model)
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.windowLevel = .alert + 1
        window.rootViewController = UIHostingController(rootView: view)
        window.makeKeyAndVisible()
        return window
    }

    private func answer(_ title: String, in window: UIWindow) async throws {
        func alert() -> UIAlertController? {
            var top = window.rootViewController
            while let next = top?.presentedViewController { top = next }
            return top as? UIAlertController
        }
        for _ in 0..<200 where alert() == nil { try await Task.sleep(for: .milliseconds(50)) }
        let asked = try XCTUnwrap(alert(), "the editor asks")
        let action = try XCTUnwrap(asked.actions.first { $0.title == title })
        // What a tap on the action does: the alert goes, and then the action runs.
        let choose = NSSelectorFromString("_dismissWithAction:")
        XCTAssertTrue(asked.responds(to: choose))
        asked.perform(choose, with: action)
        for _ in 0..<200 where alert() != nil { try await Task.sleep(for: .milliseconds(50)) }
        XCTAssertNil(alert(), title)
        try await Task.sleep(for: .milliseconds(300))
    }

    func testTheEditorDeletesOnceAndOnlyWhenAnswered() async throws {
        Session.shared.setCredentials(origin: "https://b.test", token: "viewer")
        defer { Session.shared.setCredentials(origin: "", token: nil) }
        ChannelHTTP.lock.withLock { ChannelHTTP.deletions = [] }
        func deleted() -> [String] { ChannelHTTP.lock.withLock { ChannelHTTP.deletions } }

        let kept = try editorAsking(channel(id: "kept"))
        defer { kept.isHidden = true }
        try await answer("Keep", in: kept)
        XCTAssertEqual(deleted(), [])

        let gone = try editorAsking(channel(id: "gone"))
        defer { gone.isHidden = true }
        XCTAssertEqual(deleted(), [], "asked, not yet answered")
        try await answer("Delete channel", in: gone)
        for _ in 0..<100 where deleted().isEmpty { try await Task.sleep(for: .milliseconds(50)) }
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(deleted(), ["gone"])
    }
    #endif
}
