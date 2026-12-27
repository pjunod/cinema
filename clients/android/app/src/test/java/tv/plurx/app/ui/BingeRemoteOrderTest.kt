package tv.plurx.app.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.BingeLocal
import tv.plurx.app.data.BingePageContext
import tv.plurx.app.data.BingeRole
import tv.plurx.app.data.BingeStarting
import tv.plurx.app.data.BingeStatus
import tv.plurx.app.data.BingeViewer
import tv.plurx.app.data.Net
import tv.plurx.app.data.bingeRole
import tv.plurx.app.data.bingeStripActions

/**
 * The binge strip's companion-remote keys per role: one list draws the strip
 * and orders the detail page's remote, so the two cannot disagree, and every
 * control has a key.
 */
class BingeRemoteOrderTest {
    private val viewer = BingeViewer()
    private val now = 1765600000L
    private fun fixture(name: String): BingeStatus = Net.json.decodeFromString(
        BingeStatus.serializer(),
        checkNotNull(javaClass.classLoader?.getResource("binge/$name.json")).readText(),
    )
    private fun keys(name: String, viewer: BingeViewer = this.viewer) = bingeStripActions(fixture(name), viewer, now)

    @Test fun everyRoleOffersItsOwnActions() {
        assertEquals(listOf("binge:start"), keys("show-none"))
        assertEquals(listOf("binge:withdraw"), keys("show-starting"))
        assertEquals("a declined request is not asked again at once", emptyList<String>(), keys("show-declined"))
        assertEquals("an accepted start not yet absorbed offers only Withdraw", listOf("binge:withdraw"), keys("show-start-accepted"))
        assertEquals(listOf("binge:ask"), keys("show-waiting-group-outsider"))
        assertEquals(listOf("binge:accept", "binge:decline"), keys("show-invited"))
        assertEquals(listOf("binge:take-back:inv-9", "binge:leave"), keys("show-member-active"))
        assertEquals(listOf("binge:pick-up", "binge:leave"), keys("show-member-paused"))
        assertEquals(listOf("binge:leave", "binge:end"), keys("show-pending-approval"))
        assertEquals(listOf("binge:ask"), keys("show-outsider"))
        assertEquals("an outsider on an opened plan joins at once", listOf("binge:join"), keys("show-open"))
        assertEquals(listOf("binge:withdraw"), keys("show-open-joining"))
        assertEquals(listOf("binge:ask", "binge:end"), keys("show-outsider", BingeViewer(isAdmin = true)))
        assertEquals(emptyList<String>(), keys("show-unsupported"))
        assertEquals(emptyList<String>(), bingeStripActions(null, viewer, now))
    }

    @Test fun pendingStatesOfferOnlyWhatIsSafe() {
        val leaving = BingeStatus(state = "active", local = BingeLocal(leaving = listOf(41)))
        assertEquals(emptyList<String>(), bingeStripActions(leaving, viewer, now))
        val withdrawn = BingeStatus(state = "none", local = BingeLocal(starting = listOf(BingeStarting(show = 100, leaving = true))))
        assertEquals(emptyList<String>(), bingeStripActions(withdrawn, viewer, now))
        val asked = BingeStatus(state = "active", local = BingeLocal(asked = listOf(41)))
        assertEquals(listOf("binge:withdraw"), bingeStripActions(asked, viewer, now))
        // A declined plan says so and offers no new start; an ended one does.
        assertEquals(emptyList<String>(), bingeStripActions(BingeStatus(state = "declined"), viewer, now))
        assertEquals(listOf("binge:start"), bingeStripActions(BingeStatus(state = "ended"), viewer, now))
        // The poller may not have cleared the membership or the start yet.
        val declined = fixture("show-declined")
        fun role(local: BingeLocal) = bingeRole(declined.copy(local = local), viewer)
        assertEquals(BingeRole.NoPlan, role(BingeLocal(joined = listOf(41))))
        assertEquals(BingeRole.NoPlan, role(BingeLocal(starting = listOf(BingeStarting(show = 100, accepted = true)))))
        assertEquals("a request still on its way is a newer one", BingeRole.Starting, role(BingeLocal(starting = listOf(BingeStarting(show = 100)))))
    }

    @Test fun theStripSitsAboveTheActionsExceptInMarqueeAndSkipIsTheLastAction() {
        val strip = listOf("binge:leave", "binge:end")
        assertEquals(
            listOf("detail:back", "binge:leave", "binge:end", "detail:play", "detail:watchlist", "detail:favorite"),
            detailActionKeys(marquee = false, play = true, startOver = false, lists = true, binge = strip, bingeIsStrip = true),
        )
        assertEquals(
            listOf("detail:back", "detail:play", "detail:watchlist", "detail:favorite", "binge:leave", "binge:end"),
            detailActionKeys(marquee = true, play = true, startOver = false, lists = true, binge = strip, bingeIsStrip = true),
        )
        assertEquals(
            listOf("detail:back", "detail:play", "detail:start-over", "binge:skip"),
            detailActionKeys(marquee = false, play = true, startOver = true, lists = false, binge = listOf("binge:skip"), bingeIsStrip = false),
        )
    }

    @Test fun aPageThatDrawsNoBackControlOffersTheRemoteNoBackStop() {
        assertEquals(
            listOf("detail:play", "detail:watchlist", "detail:favorite"),
            detailActionKeys(marquee = true, play = true, startOver = false, lists = true, binge = emptyList(), bingeIsStrip = true, back = false),
        )
    }

    @Test fun anEpisodePageOffersSkipNotTheStrip() {
        val member = fixture("show-member-active")
        val episode = BingeShowState(BingePageContext(100, "Severance", "episode", 1111, 1, 9), member)
        assertEquals(listOf("binge:skip"), bingeRemoteKeys(episode, viewer))
        val show = BingeShowState(BingePageContext(100, "Severance", "show", 100, null, null), member)
        assertEquals(listOf("binge:take-back:inv-9", "binge:leave"), bingeRemoteKeys(show, viewer))
        assertTrue(bingeRemoteKeys(null, viewer).isEmpty())
    }

    @Test fun theRailsCardsAreKeyedAsMediaCardRowNamesThem() {
        val overview = Net.json.decodeFromString(
            tv.plurx.app.data.BingeOverview.serializer(),
            checkNotNull(javaClass.classLoader?.getResource("binge/overview.json")).readText(),
        )
        val cards = tv.plurx.app.data.bingeRailCards(overview)
        val shows = cards.associate { it.show to tv.plurx.app.data.Item(id = it.show, kind = "show", title = "Show ${it.show}") }
        val home = BingeHome(overview, cards, shows, emptyList())
        // Invitations first, as drawn; MediaCardRow keys its cards
        // "row:<remoteKey>:item:<card id>", so a show with two cards has two keys.
        assertEquals(listOf("row:binging:item:inv-inv-3", "row:binging:item:plan-41", "row:binging:item:open-42"), bingeRailRemoteKeys(home))
        assertEquals(emptyList<String>(), bingeRailRemoteKeys(null))
    }
}
