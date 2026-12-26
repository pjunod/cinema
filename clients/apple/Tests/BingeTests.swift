import Foundation
import XCTest
@testable import plurx

/// Binge plans' pure model over the shared fixtures in
/// `tests/contracts/binge/`, which the web and Android clients derive from
/// too: a change to a role, a line, an Up next state or a string fails here
/// and in every client that reads them.
final class BingeTests: XCTestCase {
    static func fixtureData(_ name: String) throws -> Data {
        let url = try XCTUnwrap(Bundle(for: BingeTests.self).url(forResource: name, withExtension: "json", subdirectory: "binge"),
                                "tests/contracts/binge/\(name).json is a test resource")
        return try Data(contentsOf: url)
    }

    static func decode<T: Decodable>(_ type: T.Type, _ name: String) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(type, from: fixtureData(name))
    }

    static func status(_ name: String) throws -> BingeStatus { try decode(BingeStatus.self, name) }

    private struct Expected: Decodable {
        struct UpNext: Decodable {
            struct Next: Decodable { let season: Int; let episode: Int; let playable: Bool; let offloaded: Bool? }
            let next: Next
            let state: String
            let line: String
            let reason: String?
            let canSkip: Bool
        }
        struct Show: Decodable {
            let role: String
            let joinKind: String
            let memberState: String?
            let canEnd: Bool
            let canSkip: Bool
            let stateLine: String?
            let waitingLine: String?
            let pause: String?
            let badges: [String: String?]?
            let upNext: UpNext
        }
        struct Refusal: Decodable { let op: String; let status: Int; let code: String?; let mode: String; let text: String }
        struct Viewer: Decodable { let isAdmin: Bool }
        let now: Int
        let viewer: Viewer
        struct Missing: Decodable {
            let name: String
            let show: String
            let after: BingeEpisodeRef
            let library: BingeEpisodeRef?
            let landing: BingeEpisodeRef?
            let missing: BingeEpisodeRef?
        }
        let shows: [String: Show]
        let upNextMissing: [Missing]
        let errors: [Refusal]
    }

    private func expected() throws -> Expected {
        // `badges` maps keys to text or null, so it is read without key conversion.
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .custom { keys in
            let key = keys.last!
            if keys.count >= 2, keys[keys.count - 2].stringValue == "badges" { return key }
            let parts = key.stringValue.split(separator: "_")
            let camel = parts.enumerated().map { $0.offset == 0 ? String($0.element) : $0.element.capitalized }.joined()
            return AnyKey(camel)
        }
        return try decoder.decode(Expected.self, from: Self.fixtureData("expected"))
    }

    private struct AnyKey: CodingKey {
        var stringValue: String
        var intValue: Int? { nil }
        init(_ value: String) { stringValue = value }
        init?(stringValue: String) { self.stringValue = stringValue }
        init?(intValue: Int) { nil }
    }

    func testTheCopyTableIsCopyJSONKeyForKey() throws {
        let copy = try JSONDecoder().decode([String: String].self, from: Self.fixtureData("copy"))
        XCTAssertEqual(BingeCopy.table, copy)
    }

    func testEverySharedFixtureDecodes() throws {
        for name in ["show-none", "show-member-active", "show-member-paused", "show-outsider", "show-invited",
                     "show-starting", "show-waiting-group", "show-pending-approval", "show-unsupported",
                     "show-start-accepted", "show-waiting-group-outsider", "show-open", "show-open-joining",
                     "show-declined"] {
            XCTAssertNoThrow(try Self.status(name), name)
        }
        let overview = try Self.decode(BingeOverview.self, "overview")
        XCTAssertEqual(overview.plans?.count, 2)
        XCTAssertEqual(overview.openPlans?.map(\.planId), [42, 46, 47])
        XCTAssertEqual(overview.openPlans?.first?.open, true)
        XCTAssertNil(overview.openPlans?.first?.requestedBy, "an opened plan has no requester")
        XCTAssertEqual(overview.plans?.first?.members?.first?.pausesAt?.seconds, 1_765_772_800)
        XCTAssertEqual(overview.local?.invitations?.first?.id, "inv-3")
        let people = try Self.decode(BingePeopleAnswer.self, "people")
        XCTAssertEqual(people.people?.map(\.username), ["jo", "sam"])
        struct Invitations: Decodable { let received: [BingeInvitation]; let sent: [BingeInvitation] }
        let invitations = try Self.decode(Invitations.self, "invitations")
        XCTAssertEqual(invitations.received.first?.inviter, 3)
        XCTAssertEqual(invitations.sent.first?.invitee, 4)
    }

    func testANewerCuratorsValuesDecodeAsUnknownInsteadOfFailing() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let json = #"{"state":"hibernating","waiting":"moon","episodes":[{"season":1,"episode":1,"state":"teleporting"},{"season":1,"episode":2,"state":"kept","reason":"mystery"}],"members":[{"user_id":1,"state":"orbiting","pauses_at":"2025-12-20T00:00:00Z"}]}"#
        let status = try decoder.decode(BingeStatus.self, from: Data(json.utf8))
        XCTAssertEqual(status.state, .unknown)
        XCTAssertEqual(status.waiting, .unknown)
        XCTAssertEqual(status.members?.first?.state, .unknown)
        XCTAssertEqual(status.members?.first?.pausesAt?.seconds, 1_766_188_800)
        XCTAssertNil(bingeBadge(status, season: 1, episode: 1), "an unknown state renders no badge")
        XCTAssertNil(bingeBadge(status, season: 1, episode: 2), "an unknown reason renders no badge")
        XCTAssertEqual(bingeStatusLine(status).waiting, nil)
    }

    func testEveryShowFixtureDerivesTheExpectedRoleLinesPauseAndBadges() throws {
        let want = try expected()
        let viewer = BingeViewer(isAdmin: want.viewer.isAdmin)
        for (name, show) in want.shows {
            let status = try Self.status(name)
            XCTAssertEqual(bingeRole(status, viewer).rawValue, show.role, "\(name): role")
            XCTAssertEqual(bingeJoinKind(status).rawValue, show.joinKind, "\(name): join kind")
            if let memberState = show.memberState {
                XCTAssertEqual(bingeMemberState(status, viewer).rawValue, memberState, "\(name): member state")
            }
            XCTAssertEqual(bingeCanEnd(status, viewer), show.canEnd, "\(name): can end")
            XCTAssertEqual(bingeCanSkip(status, viewer), show.canSkip, "\(name): can skip")
            let line = bingeStatusLine(status)
            XCTAssertEqual(line.state, show.stateLine, "\(name): state line")
            XCTAssertEqual(line.waiting, show.waitingLine, "\(name): waiting line")
            XCTAssertEqual(bingePauseNotice(status, viewer, now: want.now)?.text, show.pause, "\(name): pause")
            for (key, text) in show.badges ?? [:] {
                let parts = key.split(separator: ":").compactMap { Int($0) }
                let badge = bingeBadge(status, season: parts[0], episode: parts[1])
                XCTAssertEqual(badge?.text, text, "\(name): badge \(key)")
                if let badge { XCTAssertFalse(badge.symbol.isEmpty, "\(name): \(key) carries a symbol, not colour alone") }
            }
        }
    }

    func testEveryShowFixtureGivesTheExpectedUpNextState() throws {
        let want = try expected()
        let viewer = BingeViewer(isAdmin: want.viewer.isAdmin)
        for (name, show) in want.shows {
            let next = show.upNext.next
            let card = bingeUpNextState(try Self.status(name),
                                        BingeUpNextFacts(season: next.season, episode: next.episode,
                                                         playable: next.playable, offloaded: next.offloaded ?? false),
                                        viewer)
            XCTAssertEqual(card.state.rawValue, show.upNext.state, "\(name): state")
            XCTAssertEqual(card.line, show.upNext.line, "\(name): line")
            XCTAssertEqual(card.reason, show.upNext.reason, "\(name): reason")
            XCTAssertEqual(card.canSkip, show.upNext.canSkip, "\(name): can skip")
            XCTAssertEqual(card.countdown, card.state == .ready, "\(name): only Ready counts down")
        }
    }

    func testTheSharedCasesSayWhenThePlanKnowsAnEpisodeTheLibraryDoesNot() throws {
        let want = try expected()
        XCTAssertFalse(want.upNextMissing.isEmpty)
        for row in want.upNextMissing {
            XCTAssertEqual(bingeUpNextMissing(try Self.status(row.show), BingeViewer(isAdmin: want.viewer.isAdmin),
                                              after: row.after, library: row.library, landing: row.landing), row.missing, row.name)
        }
    }

    func testTheCardNamesAnEpisodeOnlyThePlanKnowsAndCannotSkipIt() throws {
        let status = try Self.status("show-member-active")
        let after = UpNextTarget.After(itemId: 7, showId: 1, episode: BingeEpisodeRef(season: 1, episode: 7))
        let card = try XCTUnwrap(UpNextTarget.place(status, BingeViewer(), after: after, library: nil))
        XCTAssertTrue(card.missing)
        XCTAssertLessThan(card.item.id, 0, "never mistaken for a server item")
        let view = bingeUpNextState(status, card.facts, BingeViewer())
        XCTAssertEqual(view.state, .almost)
        XCTAssertEqual(view.pct, 62)
        XCTAssertFalse(view.canSkip, "there is no item to skip yet")
        // The end of a show with no plan is still the end.
        XCTAssertNil(UpNextTarget.place(try Self.status("show-none"), BingeViewer(), after: after, library: nil))
    }

    func testAnEpisodeOnDiskAndNotScannedStaysOnTheCardForAFewPolls() throws {
        let after = UpNextTarget.After(itemId: 6, showId: 1, episode: BingeEpisodeRef(season: 1, episode: 6))
        var item = Item(id: 8, kind: "episode", title: "Eight")
        item.seasonNumber = 1
        item.episodeNumber = 8
        let library = UpNextTarget(item: item, showId: 1, context: nil, playable: true, after: after)
        var waiting = Item(id: -100_007, kind: "episode", title: "")
        waiting.seasonNumber = 1
        waiting.episodeNumber = 7
        // Episode 7 is `ready` in the fixture: imported, not in the library.
        let status = try Self.status("show-member-active")
        var card = UpNextTarget(item: waiting, showId: 1, context: nil, playable: false, after: after, missing: true)
        for _ in 0..<UpNextTarget.landingPolls {
            card = try XCTUnwrap(card.refreshed(status, BingeViewer(), library: library))
            XCTAssertTrue(card.missing, "episode 8 must not start while 7 lands")
        }
        let given = try XCTUnwrap(card.refreshed(status, BingeViewer(), library: library))
        XCTAssertEqual(given.item.id, 8, "it never landed")
    }

    func testTheNewSharedRowsAreAmongTheExpectations() throws {
        // A shared row the fixture loop silently skipped would hide a regression.
        let shows = try expected().shows
        XCTAssertEqual(shows["show-start-accepted"]?.role, "starting")
        XCTAssertEqual(shows["show-waiting-group-outsider"]?.upNext.state, "unavailable")
    }

    func testAFailedOrSlowReadLeavesTheCardReadyFromTheLibrary() throws {
        let facts = BingeUpNextFacts(season: 1, episode: 2, playable: true)
        XCTAssertEqual(bingeUpNextState(nil, facts, BingeViewer()).state, .ready)
        XCTAssertEqual(bingeUpNextState(BingeStatus(supported: false, reason: "upgrading"), facts, BingeViewer()).state, .ready)
        // A playable file is never held back by what the read says about it.
        let downloading = try Self.status("show-member-active")
        XCTAssertEqual(bingeUpNextState(downloading, BingeUpNextFacts(season: 1, episode: 8, playable: true), BingeViewer()).state, .ready)
    }

    private func apiError(status: Int, code: String?) -> Error {
        switch status {
        case 409: return APIError.conflict(code: code ?? "", message: "server words")
        case 403, 404: return APIError.http(status)
        case 0: return APIError.transport("The network connection was lost.")
        default: return APIError.refused(status: status, code: code ?? "", message: "server words", positionMs: nil)
        }
    }

    func testRefusalsRenderAsThePlansErrorTableSays() throws {
        for row in try expected().errors {
            let op = try XCTUnwrap(BingeOp(rawValue: row.op))
            let plan = bingeErrorPlan(apiError(status: row.status, code: row.code), op: op)
            XCTAssertEqual(plan.mode.rawValue, row.mode, "\(row.op) \(row.status) \(row.code ?? ""): mode")
            XCTAssertEqual(plan.text, row.text, "\(row.op) \(row.status) \(row.code ?? ""): text")
            XCTAssertEqual(plan.close, row.mode == "toast", "\(row.op): a toast closes the dialog, inline keeps it open")
        }
        let accept = bingeErrorPlan(APIError.conflict(code: "no_open_plan", message: "x"), op: .accept)
        XCTAssertTrue(accept.keep, "the invitation is kept to try again")
        XCTAssertEqual(bingeErrorPlan(APIError.refused(status: 400, code: "bad_from", message: "from needs a season", positionMs: nil), op: .start).text,
                       "from needs a season")
    }

    /// The server's answers become these errors through `PlurxAPI.check`, so
    /// the table above is what a real refusal renders as. A 403 is matched on
    /// its status: `check` never reads a 403's body.
    func testServerRefusalsReachThePlanThroughCheck() throws {
        func error(_ status: Int, _ body: String?) -> Error {
            let response = HTTPURLResponse(url: URL(string: "http://binge.test/api/v1/binge/shows/1/start")!,
                                           statusCode: status, httpVersion: nil, headerFields: nil)!
            do { try PlurxAPI.check(response, data: body.map { Data($0.utf8) }); return APIError.badURL }
            catch { return error }
        }
        let planExists = error(409, #"{"code":"plan_exists","message":"This show already has a plan"}"#)
        XCTAssertEqual(bingeErrorPlan(planExists, op: .start).text, BingeCopy.text("err.plan_exists"))
        let unreachable = error(502, #"{"code":"curator_unreachable","message":"connection refused"}"#)
        XCTAssertEqual(bingeErrorPlan(unreachable, op: .start).text, BingeCopy.text("err.curator_unreachable"))
        let forbidden = error(403, #"{"code":"not_a_member","message":"not a member"}"#)
        XCTAssertEqual(bingeErrorPlan(forbidden, op: .leave).text, BingeCopy.text("err.forbidden"))
        XCTAssertEqual(bingeErrorPlan(error(404, nil), op: .takeBack).text, BingeCopy.text("err.not_pending"))
        XCTAssertTrue(bingeQuietRefusal(error(409, #"{"code":"no_external_ids","message":"no ids"}"#)))
        XCTAssertTrue(bingeQuietRefusal(error(404, #"{"code":"show","message":"no such show"}"#)))
        XCTAssertFalse(bingeQuietRefusal(unreachable))
    }

    func testNamesNeverGuessUnknownPeopleAreCountedKnownOnesNamed() throws {
        let status = try Self.status("show-member-active")
        XCTAssertEqual(bingeNameText(bingeNames(status, [3])), "sam")
        XCTAssertEqual(bingeNameText(bingeNames(status, [3, 2])), "sam and mia")
        XCTAssertNil(bingeNameText(bingeNames(status, [nil])))
        let people = try XCTUnwrap(Self.decode(BingePeopleAnswer.self, "people").people)
        XCTAssertEqual(bingeNameText(bingeNames(status, [4], people: people)), "jo")
        XCTAssertEqual(bingeJoinNames(["a", "b", "c"]), "a, b and c")
    }

    func testASkipShowsOnTheRowAndSeasonZeroNeverShowsBingeState() throws {
        let status = try Self.status("show-member-active")
        XCTAssertEqual(bingeBadge(status, season: 1, episode: 11, itemId: 1110)?.text, "Skipped")
        XCTAssertNil(bingeBadge(status, season: 0, episode: 1), "season 0 never shows binge state")
    }

    func testAPauseIsAnnouncedAtMostThreeDaysAheadAndOnlyToTheMember() throws {
        let now = try expected().now
        var status = try Self.status("show-member-active")
        status.members?[0].pausesAt = BingeTime(seconds: now + 4 * 86_400)
        XCTAssertNil(bingePauseNotice(status, BingeViewer(), now: now))
        status.members?[0].pausesAt = BingeTime(seconds: now + 3600)
        XCTAssertEqual(bingePauseNotice(status, BingeViewer(), now: now)?.text, "You'll stop holding episodes in 1 day")
        XCTAssertNil(bingePauseNotice(try Self.status("show-outsider"), BingeViewer(), now: now))
    }

    func testAnAdminOutsiderMayEndThePlanAndTheRequesterTheirOwn() throws {
        XCTAssertTrue(bingeCanEnd(try Self.status("show-outsider"), BingeViewer(isAdmin: true)))
        XCTAssertFalse(bingeCanEnd(try Self.status("show-none"), BingeViewer(isAdmin: true)), "nothing open to end")
        XCTAssertTrue(bingeCanEnd(try Self.status("show-pending-approval"), BingeViewer()))
    }

    func testTheStripOffersEachRoleItsOwnControls() throws {
        func keys(_ name: String, admin: Bool = false) throws -> [String] {
            BingeStripContent.make(try Self.status(name), viewer: BingeViewer(isAdmin: admin), people: [],
                                   showTitle: "Show", now: 1_765_600_000).keys
        }
        XCTAssertEqual(try keys("show-none"), ["binge:start"])
        XCTAssertEqual(try keys("show-starting"), ["binge:withdraw"])
        XCTAssertEqual(try keys("show-declined"), [], "a declined request is not asked again at once")
        // The poller may not have cleared the membership or the start yet.
        var declined = try Self.status("show-declined")
        declined.local?.joined = [41]
        XCTAssertEqual(bingeRole(declined, BingeViewer()), .noPlan)
        declined.local?.joined = []
        declined.local?.starting = try Self.status("show-start-accepted").localState.starting
        XCTAssertEqual(bingeRole(declined, BingeViewer()), .noPlan)
        declined.local?.starting = try Self.status("show-starting").localState.starting
        XCTAssertEqual(bingeRole(declined, BingeViewer()), .starting, "a request still on its way is a newer one")
        XCTAssertEqual(try keys("show-start-accepted"), ["binge:withdraw"], "an accepted start not yet absorbed offers only Withdraw")
        XCTAssertEqual(try keys("show-invited"), ["binge:accept", "binge:decline"])
        XCTAssertEqual(try keys("show-outsider"), ["binge:ask"])
        XCTAssertEqual(try keys("show-open"), ["binge:join"], "an opened plan is joined, not asked for")
        XCTAssertEqual(try keys("show-open-joining"), ["binge:withdraw"])
        XCTAssertEqual(try keys("show-outsider", admin: true), ["binge:ask", "binge:end"])
        XCTAssertEqual(try keys("show-member-active"), ["binge:take-back:inv-9", "binge:leave"])
        XCTAssertEqual(try keys("show-member-paused"), ["binge:pick-up", "binge:leave"])
        XCTAssertEqual(try keys("show-pending-approval"), ["binge:leave", "binge:end"])
        XCTAssertEqual(try keys("show-unsupported"), [])
        let paused = BingeStripContent.make(try Self.status("show-member-paused"), viewer: BingeViewer(), people: [],
                                            showTitle: "Show", now: 1_765_600_000)
        XCTAssertEqual(paused.actions.first?.label, "Pick up at S1 E3")
        XCTAssertEqual(paused.actions.first?.kind, .pickUp(BingeEpisodeRef(season: 1, episode: 3)))
        let joining = BingeStripContent.make(try Self.status("show-open-joining"), viewer: BingeViewer(), people: [], showTitle: "Show", now: 0)
        XCTAssertEqual(joining.lines.first?.text, "Joining…", "a join on an opened plan reads Joining, not Asked")
        XCTAssertEqual(BingeStripContent.make(try Self.status("show-open"), viewer: BingeViewer(), people: [], showTitle: "Show", now: 0)
            .actions.first?.label, "Join")
        let invited = BingeStripContent.make(try Self.status("show-invited"), viewer: BingeViewer(),
                                             people: [BingePerson(id: 3, username: "sam")], showTitle: "Severance", now: 0)
        XCTAssertEqual(invited.lines.first?.text, "sam invited you to binge Severance")
        let member = BingeStripContent.make(try Self.status("show-member-active"), viewer: BingeViewer(), people: [],
                                            showTitle: "Show", now: 1_765_600_000)
        XCTAssertEqual(member.chips, ["You · next S1 E7", "sam · next S1 E6", "guest · next S1 E5"])
        XCTAssertEqual(member.lines.last?.kind, .warning)
    }

    func testAnAcceptedStartStillSaysWhereItStarts() throws {
        let content = BingeStripContent.make(try Self.status("show-start-accepted"), viewer: BingeViewer(), people: [],
                                             showTitle: "Show", now: 1_765_600_000)
        XCTAssertEqual(content.lines.map(\.text), ["Asked · waiting for an answer", "Starting at S1 E1"],
                       "the web shows Starting at for any start not being withdrawn, accepted or not")
    }

    func testTimesReadAsTheWebsDateParseReadsThem() throws {
        let plus2 = try XCTUnwrap(TimeZone(secondsFromGMT: 7200))
        XCTAssertEqual(BingeTime.parse("2026-12-18T10:00:00Z"), 1_797_588_000)
        XCTAssertEqual(BingeTime.parse("2026-12-18T10:00:00.999Z"), 1_797_588_000, "milliseconds round down")
        XCTAssertEqual(BingeTime.parse("2026-12-18T12:00:00+02:00"), 1_797_588_000)
        XCTAssertEqual(BingeTime.parse("2026-12-18T12:00:00+0200"), 1_797_588_000)
        XCTAssertEqual(BingeTime.parse("2026-12-18T10:00Z"), 1_797_588_000, "seconds are optional")
        XCTAssertEqual(BingeTime.parse("2026-12-18"), 1_797_552_000, "a date alone is midnight UTC")
        XCTAssertEqual(BingeTime.parse("2026-12"), 1_796_083_200)
        XCTAssertEqual(BingeTime.parse("2026"), 1_767_225_600)
        XCTAssertEqual(BingeTime.parse("2026-12-18T12:00:00", timeZone: plus2), 1_797_588_000,
                       "a date and time with no offset is local time")
        XCTAssertEqual(BingeTime.parse("2026-12-18 12:00", timeZone: plus2), 1_797_588_000)
        XCTAssertNil(BingeTime.parse("2026-02-30"), "a day the month does not have is no time")
        XCTAssertNil(BingeTime.parse("2026-13-01"))
        XCTAssertNil(BingeTime.parse("next week"))
        XCTAssertNil(BingeTime.parse(""))
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let member = try decoder.decode(BingeMember.self, from: Data(#"{"user_id":1,"pauses_at":"2026-12-18"}"#.utf8))
        XCTAssertEqual(member.pausesAt?.seconds, 1_797_552_000, "a date-only pauses_at still warns")
    }

    func testAStripWriteGivesFocusBackToWhatWasPressed() {
        XCTAssertEqual(BingeStrip.focusAfterWrite(pressed: "binge:take-back:inv-9", keys: ["binge:take-back:inv-9", "binge:leave"], movedSince: false),
                       "binge:take-back:inv-9", "the control is still there")
        XCTAssertEqual(BingeStrip.focusAfterWrite(pressed: "binge:withdraw", keys: ["binge:start"], movedSince: false),
                       "binge:start", "the write took the control away: the strip's first")
        XCTAssertNil(BingeStrip.focusAfterWrite(pressed: "binge:withdraw", keys: ["binge:start"], movedSince: true),
                     "focus the person moved stays where they put it")
        XCTAssertNil(BingeStrip.focusAfterWrite(pressed: "binge:withdraw", keys: [], movedSince: false))
    }

    func testUpNextMovesFocusOnlyWhenTheFocusedButtonGoes() {
        let almost = ["upnext:skip", "upnext:close"], ready = ["upnext:play", "upnext:cancel"]
        XCTAssertFalse(UpNextCard.refocus(held: "upnext:close", last: "upnext:close", old: almost, new: almost),
                       "a poll that changes the line but keeps the button moves nothing")
        XCTAssertFalse(UpNextCard.refocus(held: nil, last: "upnext:close", old: almost, new: almost),
                       "focus the person took off the buttons is not pulled back")
        XCTAssertFalse(UpNextCard.refocus(held: nil, last: nil, old: almost, new: ready),
                       "nothing held focus: nothing to move")
        XCTAssertTrue(UpNextCard.refocus(held: nil, last: "upnext:close", old: almost, new: ready),
                      "the focused button is gone: focus moves to the first action")
        XCTAssertFalse(UpNextCard.refocus(held: "upnext:skip", last: "upnext:close", old: almost, new: ["upnext:skip"]))
    }

    func testARailCardSaysWhatThePlanWaitsForAndWhoIsWatchingAlong() throws {
        XCTAssertEqual(bingeRailLine(try Self.status("show-waiting-group")), "Waiting for sam to catch up")
        XCTAssertEqual(bingeRailLine(try Self.status("show-member-active")), "Binging · keeping 3 episodes ready")
        let pending = try Self.status("show-pending-approval")
        XCTAssertEqual(bingeRailLine(pending), bingeStatusLine(pending).state, "the approver is named")
        XCTAssertEqual(bingeRailLine(try Self.status("show-declined")), "This binge was declined")
        var plan = BingeStatus(supported: true)
        plan.members = [BingeMember(userId: 2, user: "mia", state: .active), BingeMember(userId: 3, user: "sam", state: .active),
                        BingeMember(userId: 4, user: "jo", state: .paused), BingeMember(userId: nil, user: "guest", state: .active)]
        XCTAssertEqual(bingeRailWith(plan, me: 2), "With sam and guest")
        plan.members = [BingeMember(userId: 2, user: "mia", state: .active)]
        XCTAssertNil(bingeRailWith(plan, me: 2))
    }

    func testAnAlmostReadyCardSaysWhetherItPlaysByItself() throws {
        let status = try Self.status("show-member-active")
        let next = BingeUpNextFacts(season: 1, episode: 8, playable: false)
        XCTAssertEqual(bingeUpNextState(status, next, BingeViewer(), autoplay: true).reason, "Plays by itself once it's ready.")
        XCTAssertEqual(bingeUpNextState(status, next, BingeViewer()).reason, "You can play it once it's ready.")
    }

    func testThePersonTheGroupWaitsForIsNotToldToWaitForThemselves() throws {
        var status = try Self.status("show-waiting-group")
        status.waitingFor = [2]
        let card = bingeUpNextState(status, BingeUpNextFacts(season: 1, episode: 10, playable: false), BingeViewer())
        XCTAssertEqual(card.state, .group)
        XCTAssertNil(card.reason)
    }

    @MainActor
    func testTheUpNextCardSaysWhatAutoplayWillDo() throws {
        let status = try Self.status("show-member-active")
        var item = Item(id: 8, kind: "episode", title: "Episode")
        item.seasonNumber = 1
        item.episodeNumber = 8
        let target = UpNextTarget(item: item, showId: nil, context: nil, playable: false)
        XCTAssertEqual(UpNextModel(target: target, autoplay: true, viewer: BingeViewer(), status: status).view.reason, "Plays by itself once it's ready.")
        XCTAssertEqual(UpNextModel(target: target, autoplay: false, viewer: BingeViewer(), status: status).view.reason, "You can play it once it's ready.")
    }

    func testTheHomeRailPutsInvitationsFirstThenPlansWithTheirOwnNextEpisode() throws {
        let overview = try Self.decode(BingeOverview.self, "overview")
        let people = try XCTUnwrap(Self.decode(BingePeopleAnswer.self, "people").people)
        let items = [100: Item(id: 100, kind: "show", title: "Show A"), 101: Item(id: 101, kind: "show", title: "Show B"),
                     102: Item(id: 102, kind: "show", title: "Show C")]
        let cards = BingeHomeModel.cards(overview, items: items, people: people, viewer: BingeViewer())
        XCTAssertEqual(cards.map(\.id), ["inv-inv-3", "plan-41", "open-42"], "a plan with no local show is left out")
        XCTAssertEqual(cards[0].line, "sam invited you to binge Show C")
        XCTAssertEqual(cards[1].line, "Binging · keeping 3 episodes ready")
        XCTAssertEqual(cards[1].next, "Next S1 E7")
        XCTAssertEqual(cards[1].company, "With sam and guest")
        var held = overview
        held.plans?[0].waiting = .group
        held.plans?[0].waitingFor = [3]
        XCTAssertEqual(BingeHomeModel.cards(held, items: items, people: people, viewer: BingeViewer())[1].line, "Waiting for sam to catch up")
        XCTAssertEqual(cards[2].kind, .open(planId: 42))
        XCTAssertEqual(cards[2].line, "Open to join")
        XCTAssertTrue(BingeHomeModel.cards(BingeOverview(supported: false), items: items, people: [], viewer: BingeViewer()).isEmpty)
    }

    func testOpenPlansAreOnlyThoseThePersonIsNotInOrStarting() throws {
        let overview = try Self.decode(BingeOverview.self, "overview")
        XCTAssertEqual(bingeOpenPlans(overview).map(\.planId), [42],
                       "46 is asked for, 47 is on a show being started")
        XCTAssertTrue(bingeOpenPlans(BingeOverview(supported: false, openPlans: overview.openPlans)).isEmpty)
        XCTAssertTrue(bingeOpenPlans(nil).isEmpty)
        var ended = overview
        ended.openPlans = [BingeStatus(planId: 60, state: .ended, open: true), BingeStatus(planId: 61, state: .active, open: true)]
        XCTAssertEqual(bingeOpenPlans(ended).map(\.planId), [61], "an ended plan is not offered")
        XCTAssertEqual(bingeStatusLine(BingeStatus(state: .dormant, open: true)).state, "Open binge · anyone can join")
        XCTAssertEqual(bingeStatusLine(BingeStatus(state: .dormant)).state, "Paused · nobody is watching right now")
    }

    func testHomeOrdersTheBingingRailWhereTheServerPutsIt() {
        let rows = HomeRows(layout: [HomeLayoutEntry(key: "next_up", kind: "builtin", rowId: nil),
                                     HomeLayoutEntry(key: "binging", kind: "builtin", rowId: nil)], rows: [:])
        XCTAssertEqual(HomeSectionOrder.sections(rows: rows), [.nextUp, .binging])
        XCTAssertTrue(HomeSectionOrder.standard.contains(.binging))
    }
}
