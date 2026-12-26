package tv.plurx.app.data

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.ResponseBody.Companion.toResponseBody
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.ui.UP_NEXT_LANDING_POLLS
import tv.plurx.app.ui.UpNextAfter
import tv.plurx.app.ui.UpNextTarget
import tv.plurx.app.ui.upNextPlace
import tv.plurx.app.ui.upNextRefreshed
import retrofit2.HttpException
import retrofit2.Response
import retrofit2.http.DELETE
import retrofit2.http.GET
import retrofit2.http.POST

/**
 * Binge plans' pure model over the shared fixtures in tests/contracts/binge/,
 * which the web and Apple clients derive from too (tests/web/binge-model.test.js
 * is the web's half). A change to a role, a status line, an Up next state or
 * a string fails here and in every client that reads them.
 */
class BingeTest {
    private fun text(name: String): String =
        checkNotNull(javaClass.classLoader?.getResource("binge/$name.json")) { "tests/contracts/binge/$name.json" }.readText()
    private fun fixture(name: String): BingeStatus = Net.json.decodeFromString(BingeStatus.serializer(), text(name))
    private val expected = Json.parseToJsonElement(text("expected")).jsonObject
    private val now = expected.getValue("now").jsonPrimitive.long
    private val viewer = BingeViewer(isAdmin = expected.getValue("viewer").jsonObject["is_admin"]?.jsonPrimitive?.booleanOrNull == true)
    private val shows = expected.getValue("shows").jsonObject
    private fun JsonElement?.textOrNull(): String? = if (this == null || this is JsonNull) null else jsonPrimitive.content

    @Test
    fun theCopyTableIsCopyJsonKeyForKey() {
        val copy = Json.parseToJsonElement(text("copy")).jsonObject.mapValues { it.value.jsonPrimitive.content }
        assertEquals(copy.keys.toList(), BingeCopy.table.keys.toList())
        assertEquals(copy, BingeCopy.table)
    }

    @Test
    fun everySharedFixtureDecodes() {
        for (name in shows.keys) fixture(name)
        val overview = Net.json.decodeFromString(BingeOverview.serializer(), text("overview"))
        assertEquals(listOf(41L, 45L), overview.plans.map { it.plan_id })
        assertEquals(listOf(100L, null), overview.plans.map { it.show })
        assertEquals(listOf(42L, 46L, 47L), overview.open_plans.map { it.plan_id })
        assertTrue(overview.open_plans.all { it.open && it.requested_by == null })
        assertEquals("inv-3", overview.local.invitations.single().id)
        val people = Net.json.decodeFromString(BingePeople.serializer(), text("people"))
        assertEquals(listOf("jo", "sam"), people.people.map { it.username })
        val invitations = Net.json.decodeFromString(BingeInvitations.serializer(), text("invitations"))
        assertEquals(3L, invitations.received.single().inviter)
        assertEquals(4L, invitations.sent.single().invitee)
        // A member's pause time and an episode's progress keep their values.
        val active = fixture("show-member-active")
        assertEquals(1765772800L, bingeSeconds(active.members.first().pauses_at))
        assertEquals(0.62, active.episodes.first { it.state == "downloading" }.progress!!, 1e-9)
        assertEquals(listOf(3L, null), active.episodes.first { it.reason == "waiting_for" }.waiting_for)
        assertFalse(fixture("show-unsupported").supported)
    }

    @Test
    fun aNewerCuratorsValuesSurviveDecodingAndDrawNothing() {
        val odd = Net.json.decodeFromString(
            BingeStatus.serializer(),
            """{"supported":true,"state":"hibernating","waiting":"moon","future":1,"episodes":[
                {"season":1,"episode":1,"state":"teleporting"},{"season":1,"episode":2,"state":"kept","reason":"mystery"}]}""",
        )
        assertEquals("hibernating", odd.state)
        assertEquals(BingeStatusLine(null, null), bingeStatusLine(odd))
        assertNull(bingeBadge(odd, 1, 1))
        assertNull(bingeBadge(odd, 1, 2))
        assertEquals(BingeRole.Outsider, bingeRole(odd, viewer))
    }

    @Test
    fun everyShowFixtureDerivesTheExpectedRoleLinesAndPauseNotice() {
        for ((name, element) in shows) {
            val want = element.jsonObject
            val status = fixture(name)
            assertEquals("$name: role", want.getValue("role").jsonPrimitive.content, bingeRole(status, viewer).wire)
            assertEquals("$name: join kind", want.getValue("join_kind").jsonPrimitive.content, bingeJoinKind(status))
            want["member_state"].textOrNull()?.let { assertEquals("$name: member state", it, bingeMemberState(status, viewer)) }
            assertEquals("$name: can_end", want.getValue("can_end").jsonPrimitive.content.toBoolean(), bingeCanEnd(status, viewer))
            assertEquals("$name: can_skip", want.getValue("can_skip").jsonPrimitive.content.toBoolean(), bingeCanSkip(status, viewer))
            val line = bingeStatusLine(status)
            assertEquals("$name: state line", want["state_line"].textOrNull(), line.state)
            assertEquals("$name: waiting line", want["waiting_line"].textOrNull(), line.waiting)
            assertEquals("$name: pause notice", want["pause"].textOrNull(), bingePauseNotice(status, viewer, now)?.text)
            (want["badges"] as? JsonObject)?.forEach { (key, value) ->
                val (season, episode) = key.split(":").map(String::toInt)
                val badge = bingeBadge(status, season, episode, null)
                assertEquals("$name: badge $key", value.textOrNull(), badge?.text)
                if (badge != null) assertTrue("$name: badge $key carries an icon, not colour alone", badge.icon.isNotEmpty())
            }
        }
    }

    private fun ref(element: JsonElement?): BingeFrom? = (element as? JsonObject)?.let {
        BingeFrom(it.getValue("season").jsonPrimitive.int, it.getValue("episode").jsonPrimitive.int)
    }

    @Test
    fun theSharedCasesSayWhenThePlanKnowsAnEpisodeTheLibraryDoesNot() {
        val rows = expected.getValue("up_next_missing").jsonArray.map { it.jsonObject }
        assertTrue(rows.isNotEmpty())
        for (row in rows) {
            val got = bingeUpNextMissing(
                fixture(row.getValue("show").jsonPrimitive.content), viewer, ref(row["after"]), ref(row["library"]), ref(row["landing"]),
            )
            assertEquals(row.getValue("name").jsonPrimitive.content, ref(row["missing"]), got)
        }
    }

    @Test
    fun theCardNamesAnEpisodeOnlyThePlanKnowsAndCannotSkipIt() {
        val status = fixture("show-member-active")
        val after = UpNextAfter(itemId = 7, showId = 1, season = 1, episode = 7)
        val card = upNextPlace(status, viewer, after, library = null)!!
        assertTrue(card.missing)
        assertTrue("never mistaken for a server item", card.episode.id < 0)
        val view = bingeUpNextState(status, UpNextFacts(season = 1, episode = 8, playable = false, missing = card.missing), viewer)
        assertEquals(UpNextState.Almost, view.state)
        assertEquals(62, view.pct)
        assertFalse("there is no item to skip yet", view.canSkip)
        assertNull(upNextPlace(fixture("show-none"), viewer, after, library = null))
    }

    @Test
    fun anEpisodeOnDiskAndNotScannedStaysOnTheCardForAFewPolls() {
        // Episode 7 is `ready` in the fixture: imported, not in the library.
        val status = fixture("show-member-active")
        val after = UpNextAfter(itemId = 6, showId = 1, season = 1, episode = 6)
        val library = UpNextTarget(Item(id = 8, kind = "episode", title = "Eight", season_number = 1, episode_number = 8), 1, null, after)
        var card = UpNextTarget(Item(id = -100_007, kind = "episode", title = "", season_number = 1, episode_number = 7), 1, null, after, missing = true)
        repeat(UP_NEXT_LANDING_POLLS) {
            card = upNextRefreshed(status, viewer, card, library)!!
            assertTrue("episode 8 must not start while 7 lands", card.missing)
        }
        assertEquals("it never landed", 8L, upNextRefreshed(status, viewer, card, library)?.episode?.id)
    }

    @Test
    fun everyShowFixtureGivesTheExpectedUpNextState() {
        for ((name, element) in shows) {
            val want = element.jsonObject.getValue("up_next").jsonObject
            val next = want.getValue("next").jsonObject
            val facts = UpNextFacts(
                season = next.getValue("season").jsonPrimitive.int,
                episode = next.getValue("episode").jsonPrimitive.int,
                playable = next.getValue("playable").jsonPrimitive.content.toBoolean(),
                offloaded = next["offloaded"]?.jsonPrimitive?.booleanOrNull == true,
            )
            val card = bingeUpNextState(fixture(name), facts, viewer)
            assertEquals("$name: state", want.getValue("state").jsonPrimitive.content, card.state.wire)
            assertEquals("$name: line", want.getValue("line").jsonPrimitive.content, card.line)
            assertEquals("$name: reason", want["reason"].textOrNull(), card.reason)
            assertEquals("$name: can skip", want.getValue("can_skip").jsonPrimitive.content.toBoolean(), card.canSkip)
            assertEquals("$name: the countdown runs only when ready", card.state == UpNextState.Ready, card.countdown)
        }
    }

    @Test
    fun aFailedOrSlowBingeReadLeavesTheCardReadyFromTheLibrary() {
        val playable = UpNextFacts(season = 1, episode = 2, playable = true)
        assertEquals(UpNextState.Ready, bingeUpNextState(null, playable, viewer).state)
        assertEquals(UpNextState.Ready, bingeUpNextState(BingeStatus(supported = false, reason = "upgrading"), playable, viewer).state)
        // A playable file is never held back by what the read says about it.
        val downloading = UpNextFacts(season = 1, episode = 8, playable = true)
        assertEquals(UpNextState.Ready, bingeUpNextState(fixture("show-member-active"), downloading, viewer).state)
    }

    @Test
    fun refusalsRenderAsThePlansErrorTableSays() {
        for (row in expected.getValue("errors").jsonArray.map { it.jsonObject }) {
            val op = BingeOp.entries.single { it.name.equals(row.getValue("op").jsonPrimitive.content.replace("_", ""), ignoreCase = true) }
            val status = row.getValue("status").jsonPrimitive.int
            val code = row["code"].textOrNull()
            val plan = bingeErrorPlan(status, code, "server words", op)
            val label = "${row["op"]} $status $code"
            assertEquals("$label: mode", row.getValue("mode").jsonPrimitive.content, plan.mode.name.lowercase())
            assertEquals("$label: text", row.getValue("text").jsonPrimitive.content, plan.text)
            assertEquals("$label: a toast closes the dialog, inline keeps it open", plan.mode == BingeErrorMode.Toast, plan.close)
        }
        assertTrue("the invitation is kept to try again", bingeErrorPlan(409, "no_open_plan", null, BingeOp.Accept).keep)
        assertEquals("from needs a season", bingeErrorPlan(400, null, "from needs a season", BingeOp.Start).text)
    }

    @Test
    fun aRefusalBodyReachesTheErrorTableThroughHttpException() {
        fun refused(status: Int, body: String) =
            HttpException(Response.error<Unit>(status, body.toResponseBody("application/json".toMediaType())))
        val conflict = bingeRefusal(refused(409, """{"code":"plan_exists","message":"this show already has a binge plan"}"""))
        assertTrue(conflict is RefusalException)
        assertEquals("plan_exists", (conflict as RefusalException).code)
        assertEquals(BingeCopy.text("err.plan_exists"), bingeErrorPlan(conflict, BingeOp.Start).text)
        // A 403 is matched on its status, whatever its code.
        assertEquals(BingeCopy.text("err.forbidden"), bingeErrorPlan(refused(403, "{}"), BingeOp.Leave).text)
        // No answer at all is the generic retry, inline.
        val offline = bingeErrorPlan(java.io.IOException("unreachable"), BingeOp.Start)
        assertEquals(BingeErrorMode.Inline, offline.mode)
        assertEquals(BingeCopy.text("err.generic"), offline.text)
        // A read that means "no binge UI here" is told apart from a failure.
        assertTrue(bingeQuietRefusal(refused(404, """{"code":"not_found","message":"show not found"}""")))
        assertTrue(bingeQuietRefusal(refused(409, """{"code":"no_external_ids","message":"no TMDB or IMDb id"}""")))
        assertFalse(bingeQuietRefusal(refused(502, """{"code":"curator_unreachable","message":"down"}""")))
    }

    @Test
    fun theRoutesMatchTheServerContract() {
        fun route(name: String): Pair<String, String> {
            val method = PlurxApi::class.java.declaredMethods.single { it.name == name }
            method.getAnnotation(GET::class.java)?.let { return "GET" to it.value }
            method.getAnnotation(POST::class.java)?.let { return "POST" to it.value }
            method.getAnnotation(DELETE::class.java)?.let { return "DELETE" to it.value }
            error("$name has no route")
        }
        assertEquals("GET" to "binge", route("bingeOverview"))
        assertEquals("GET" to "binge/shows/{id}", route("bingeShow"))
        assertEquals("GET" to "binge/people", route("bingePeople"))
        assertEquals("POST" to "binge/shows/{id}/start", route("bingeStart"))
        assertEquals("POST" to "binge/shows/{id}/join", route("bingeJoin"))
        assertEquals("POST" to "binge/shows/{id}/leave", route("bingeLeave"))
        assertEquals("POST" to "binge/shows/{id}/end", route("bingeEnd"))
        assertEquals("POST" to "binge/episodes/{id}/skip", route("bingeSkip"))
        assertEquals("DELETE" to "binge/episodes/{id}/skip", route("bingeUnskip"))
        assertEquals("GET" to "binge/invitations", route("bingeInvitations"))
        assertEquals("POST" to "binge/invitations/{id}/accept", route("bingeAccept"))
        assertEquals("POST" to "binge/invitations/{id}/decline", route("bingeDecline"))
        assertEquals("DELETE" to "binge/invitations/{id}", route("bingeTakeBack"))
    }

    @Test
    fun writeBodiesCarryWhatTheServerReads() {
        assertEquals(
            """{"from":{"season":2,"episode":3},"invite":[4,7]}""",
            Net.json.encodeToString(BingeStartBody.serializer(), BingeStartBody(BingeFrom(2, 3), listOf(4, 7))),
        )
        // No start point is left out (the server defaults to S1 E1); no invitees is an empty list.
        assertEquals("""{"invite":[]}""", Net.json.encodeToString(BingeStartBody.serializer(), BingeStartBody(null, emptyList())))
        assertEquals("""{"from":{"season":1,"episode":1}}""", Net.json.encodeToString(BingeFromBody.serializer(), BingeFromBody(BingeFrom(1, 1))))
    }

    @Test
    fun namesNeverGuessUnknownPeopleAreCountedKnownOnesNamed() {
        val status = fixture("show-member-active")
        assertEquals("sam", bingeNameText(bingeNames(status, listOf(3))))
        assertEquals("sam and mia", bingeNameText(bingeNames(status, listOf(3, 2))))
        assertNull(bingeNameText(bingeNames(status, listOf(null))))
        val people = Net.json.decodeFromString(BingePeople.serializer(), text("people")).people
        assertEquals("jo", bingeNameText(bingeNames(status, listOf(4), people)))
        assertEquals("a, b and c", bingeJoinNames(listOf("a", "b", "c")))
        assertEquals("Someone", bingePersonName(99, people))
    }

    @Test
    fun aSkipShowsOnTheRowAndSpecialsNeverShowBingeState() {
        val status = fixture("show-member-active")
        assertEquals("Skipped", bingeBadge(status, 1, 11, 1110)?.text)
        assertNull("season 0 never shows binge state", bingeBadge(status, 0, 1))
        assertEquals("binge:unskip", bingeSkipAction(status, viewer, 1110))
        assertEquals("binge:skip", bingeSkipAction(status, viewer, 1111))
        assertNull("only an active member skips", bingeSkipAction(fixture("show-member-paused"), viewer, 1111))
    }

    @Test
    fun aPauseIsAnnouncedAtMostThreeDaysAheadAndOnlyToTheMember() {
        val status = fixture("show-member-active")
        fun pausingAt(value: JsonElement) = status.copy(members = status.members.mapIndexed { i, m -> if (i == 0) m.copy(pauses_at = value) else m })
        assertNull(bingePauseNotice(pausingAt(JsonPrimitive(now + 4 * 86_400)), viewer, now))
        val iso = java.time.Instant.ofEpochSecond(now + 3_600).toString()
        assertEquals("You'll stop holding episodes in 1 day", bingePauseNotice(pausingAt(JsonPrimitive(iso)), viewer, now)?.text)
        assertNull(bingePauseNotice(fixture("show-outsider"), viewer, now))
        val paused = bingePauseNotice(fixture("show-member-paused"), viewer, now)
        assertEquals(BingeFrom(1, 3), (paused as BingePauseNotice.Paused).from)
    }

    @Test
    fun aStartCuratorAcceptedButThePollerHasNotAbsorbedIsStillStarting() {
        val status = fixture("show-start-accepted")
        assertTrue(status.local.starting.single().accepted)
        assertEquals(BingeRole.Starting, bingeRole(status, viewer))
        // Joined outranks a start; asked outranks it too.
        assertEquals(BingeRole.Member, bingeRole(status.copy(local = status.local.copy(joined = listOf(41))), viewer))
        assertEquals(BingeRole.Asked, bingeRole(status.copy(local = status.local.copy(asked = listOf(41))), viewer))
    }

    @Test
    fun onlySomeoneInThePlanIsToldToWaitForTheGroup() {
        val outsider = fixture("show-waiting-group-outsider")
        assertEquals(BingeRole.Outsider, bingeRole(outsider, viewer))
        assertEquals("Waiting for sam to catch up", bingeStatusLine(outsider).waiting)
        val facts = UpNextFacts(season = 1, episode = 10, playable = false)
        assertEquals(UpNextState.Unavailable, bingeUpNextState(outsider, facts, viewer).state)
        val asking = outsider.copy(local = outsider.local.copy(asked = listOf(41)))
        assertEquals(UpNextState.Group, bingeUpNextState(asking, facts, viewer).state)
    }

    @Test
    fun aReadOvertakenByANewerReadOfTheSameThingIsDropped() {
        val order = BingeReadOrder<Long>()
        val poll = order.issue(100)
        val reread = order.issue(100)
        val other = order.issue(101)
        assertTrue("the write's re-read lands", order.land(100, reread))
        assertTrue(order.overtaken(100, poll))
        assertFalse("the slower poll that started first is dropped", order.land(100, poll))
        assertTrue("another show is ordered on its own", order.land(101, other))
        val next = order.issue(100)
        assertTrue("a later poll lands again", order.land(100, next))
    }

    @Test
    fun anAdminOutsiderMayEndThePlanTheRequesterMayEndTheirOwn() {
        assertTrue(bingeCanEnd(fixture("show-outsider"), BingeViewer(isAdmin = true)))
        assertFalse("nothing open to end", bingeCanEnd(fixture("show-none"), BingeViewer(isAdmin = true)))
        assertTrue(bingeCanEnd(fixture("show-pending-approval"), viewer))
    }

    @Test
    fun theRailPutsInvitationsFirstAndLeavesOutShowsThisLibraryLacks() {
        val overview = Net.json.decodeFromString(BingeOverview.serializer(), text("overview"))
        val cards = bingeRailCards(overview)
        assertEquals(listOf(102L, 100L, 101L), cards.map { it.show })
        assertTrue(cards[0] is BingeRailCard.Invitation)
        assertTrue(cards[1] is BingeRailCard.Plan)
        assertTrue(cards[2] is BingeRailCard.OpenPlan)
        val people = Net.json.decodeFromString(BingePeople.serializer(), text("people")).people
        assertEquals(listOf("sam invited you to binge Severance"), bingeRailLines(cards[0], "Severance", overview.me, people))
        assertEquals(listOf("Binging · keeping 3 episodes ready", "Next S1 E7", "With sam and guest"), bingeRailLines(cards[1], "Show", overview.me, people))
        val held = overview.copy(plans = overview.plans.map { it.copy(waiting = "group", waiting_for = listOf(3)) })
        assertEquals("Waiting for sam to catch up", bingeRailLines(bingeRailCards(held)[1], "Show", overview.me, people).first())
        assertEquals(listOf("Open to join"), bingeRailLines(cards[2], "Pluribus", overview.me, people))
        assertTrue(bingeRailCards(BingeOverview(supported = false)).isEmpty())
        assertEquals(listOf("inv-inv-3", "plan-41", "open-42"), cards.map { it.id })
    }

    @Test
    fun openPlansAreTheOnesTheOwnerOpenedThatThePersonIsNotIn() {
        val overview = Net.json.decodeFromString(BingeOverview.serializer(), text("overview"))
        // 46 is asked, 47 is a show being started here; only 42 is left.
        assertEquals(listOf(42L), bingeOpenPlans(overview).map { it.plan_id })
        assertTrue(bingeOpenPlans(null).isEmpty())
        assertTrue(bingeOpenPlans(overview.copy(supported = false)).isEmpty())
        // An ended plan, one already in `plans`, joined or leaving is left out.
        val ended = overview.open_plans.first().copy(state = "ended")
        assertTrue(bingeOpenPlans(overview.copy(open_plans = listOf(ended))).isEmpty())
        val mine = overview.open_plans.first().copy(plan_id = 41)
        assertTrue(bingeOpenPlans(overview.copy(open_plans = listOf(mine))).isEmpty())
        val joined = overview.copy(local = overview.local.copy(joined = listOf(42)))
        assertTrue(bingeOpenPlans(joined).isEmpty())
        val leaving = overview.copy(local = overview.local.copy(leaving = listOf(42)))
        assertTrue(bingeOpenPlans(leaving).isEmpty())
        // A BingeOverview with no open_plans decodes to none.
        assertTrue(Net.json.decodeFromString(BingeOverview.serializer(), """{"plans":[]}""").open_plans.isEmpty())
    }


    @Test
    fun aShowWithAnInvitationAndAPlanGetsBothCardsKeyedApartAsOnTheWeb() {
        // The web draws every invitation, then every plan (data-binge-key
        // inv-… and plan-…); the rail once kept only the first card per show.
        val overview = BingeOverview(
            plans = listOf(BingeStatus(plan_id = 41, show = 100)),
            open_plans = listOf(BingeStatus(plan_id = 42, show = 100, state = "dormant", open = true)),
            local = BingeLocal(invitations = listOf(BingeInvitation(id = "9", show = 100, inviter = 3))),
        )
        val cards = bingeRailCards(overview)
        assertEquals(listOf("inv-9", "plan-41", "open-42"), cards.map { it.id })
        assertEquals(listOf(100L, 100L, 100L), cards.map { it.show })
        assertTrue(cards[0] is BingeRailCard.Invitation)
        assertTrue(cards[1] is BingeRailCard.Plan)
        assertTrue(cards[2] is BingeRailCard.OpenPlan)
    }

    @Test
    fun aTimeReadsEveryFormTheWebsDateParseReads() {
        assertEquals(1765772800L, bingeSeconds(JsonPrimitive(1765772800)))
        assertEquals(1765772800L, bingeSeconds(JsonPrimitive("2025-12-15T04:26:40Z")))
        assertEquals(1765772800L, bingeSeconds(JsonPrimitive("2025-12-15T05:26:40+01:00")))
        // No offset, and a bare date: read as UTC, whatever the device's zone.
        assertEquals(1765772800L, bingeSeconds(JsonPrimitive("2025-12-15T04:26:40")))
        assertEquals(1765756800L, bingeSeconds(JsonPrimitive("2025-12-15")))
        assertNull(bingeSeconds(JsonPrimitive("soon")))
        assertNull(bingeSeconds(JsonPrimitive("")))
    }

    @Test
    fun aPageHasABingeContextOnlyInsideAShowAndOutsideSpecials() {
        val show = Item(id = 100, kind = "show", title = "Severance")
        val season = Item(id = 110, kind = "season", title = "Season 1", season_number = 1, parent_id = 100)
        val episode = Item(id = 1111, kind = "episode", title = "Good News", season_number = 1, episode_number = 1, parent_id = 110)
        assertEquals(BingePageContext(100, "Severance", "show", 100, null, null), bingePageContext(ItemDetail(show)))
        assertEquals(100L, bingePageContext(ItemDetail(season, ancestors = listOf(show)))?.showId)
        val context = checkNotNull(bingePageContext(ItemDetail(episode, ancestors = listOf(show, season))))
        assertEquals(1, context.episode)
        assertEquals(1111L, context.itemId)
        assertNull(bingePageContext(ItemDetail(Item(id = 1, kind = "movie", title = "Heat"))))
        assertNull(bingePageContext(ItemDetail(season.copy(season_number = 0), ancestors = listOf(show))))
    }

    @Test
    fun aRailCardSaysWhatThePlanWaitsForAndWhoIsWatchingAlong() {
        assertEquals("Waiting for sam to catch up", bingeRailLine(fixture("show-waiting-group")))
        assertEquals("Binging · keeping 3 episodes ready", bingeRailLine(fixture("show-member-active")))
        val pending = fixture("show-pending-approval")
        assertEquals("This binge was declined", bingeRailLine(fixture("show-declined")))
        assertEquals("the approver is named", bingeStatusLine(pending).state, bingeRailLine(pending))
        fun person(id: Long?, name: String, state: String) = BingeMember(user_id = id, user = name, state = state)
        val plan = pending.copy(members = listOf(person(2, "mia", "active"), person(3, "sam", "active"), person(4, "jo", "paused"), person(null, "guest", "active")))
        assertEquals("With sam and guest", bingeRailWith(plan, 2))
        assertEquals(null, bingeRailWith(plan.copy(members = plan.members.take(1)), 2))
    }

    @Test
    fun thePersonTheGroupWaitsForIsNotToldToWaitForThemselves() {
        val next = UpNextFacts(season = 1, episode = 10, playable = false)
        val card = bingeUpNextState(fixture("show-waiting-group").copy(waiting_for = listOf(2)), next, viewer)
        assertEquals(UpNextState.Group, card.state)
        assertEquals(null, card.reason)
    }

    @Test
    fun anAlmostReadyCardSaysWhetherItPlaysByItself() {
        val next = UpNextFacts(season = 1, episode = 8, playable = false)
        val status = fixture("show-member-active")
        assertEquals("Plays by itself once it's ready.", bingeUpNextState(status, next, viewer, autoplay = true).reason)
        assertEquals("You can play it once it's ready.", bingeUpNextState(status, next, viewer).reason)
    }
}
