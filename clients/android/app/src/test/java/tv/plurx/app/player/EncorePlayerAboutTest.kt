package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The words and the drag of Encore's About shelf, as the Apple clients have them (EncorePlayerAboutTests.swift). */
class EncorePlayerAboutTest {
    @Test fun anEpisodeIsNamedByItsOwnTitleWithItsShowInTheFacts() {
        val words = EncorePlayerAbout.text("The Crossing", "Harbor Lights   ·   S2E4", "Mar 4, 2024", 52 * 60_000L + 10_000, "  Mara takes the last boat.\n")
        assertEquals("The Crossing", words.title)
        assertEquals("Harbor Lights · S2 · E4 · Mar 4, 2024 · 52 min", words.facts)
        assertEquals("Mara takes the last boat.", words.synopsis)
    }

    @Test fun aFilmKeepsItsYearAndLength() {
        val words = EncorePlayerAbout.text("Night Ferry", null, "1998", 134 * 60_000L, "A crossing.")
        assertEquals("Night Ferry", words.title)
        assertEquals("1998 · 2 hr 14 min", words.facts)
    }

    @Test fun aTitleWithNothingKnownSaysSoAndShowsNoFacts() {
        val words = EncorePlayerAbout.text("Home video", " ", null, 0, " ")
        assertNull(words.facts)
        assertEquals(EncorePlayerAbout.MISSING, words.synopsis)
        assertEquals(EncorePlayerAbout.MISSING, EncorePlayerAbout.text("Home video", null, " ", 0, null).synopsis)
    }

    @Test fun theHeadingStillReadsTheSameContext() {
        assertEquals("Harbor Lights" to "S2 · E4 · The Crossing · 52 min", encorePlayerHeading("The Crossing", "Harbor Lights   ·   S2E4", null, 52 * 60_000L))
    }

    @Test fun runtimeRoundsToTheMinuteAndDropsAnEmptyRemainder() {
        assertNull(EncorePlayerAbout.runtime(0))
        assertNull(EncorePlayerAbout.runtime(20_000))
        assertEquals("1 min", EncorePlayerAbout.runtime(45_000))
        assertEquals("2 hr", EncorePlayerAbout.runtime(120 * 60_000L))
    }

    @Test fun theSheetFollowsTheHandAndStaysWithinItsHeight() {
        assertEquals(50f, EncorePlayerAbout.revealed(open = false, translation = -50f, height = 132f))
        assertEquals(132f, EncorePlayerAbout.revealed(open = false, translation = -500f, height = 132f))
        assertEquals(0f, EncorePlayerAbout.revealed(open = false, translation = 40f, height = 132f))
        assertEquals(100f, EncorePlayerAbout.revealed(open = true, translation = 32f, height = 132f))
    }

    @Test fun aDragSettlesWithTheHandAndASmallOneChangesNothing() {
        assertTrue(EncorePlayerAbout.settles(open = false, translation = -40f, predicted = -60f))
        assertFalse(EncorePlayerAbout.settles(open = true, translation = 40f, predicted = 90f))
        // A short pull with a flick behind it still means it.
        assertTrue(EncorePlayerAbout.settles(open = false, translation = -10f, predicted = -80f))
        assertFalse(EncorePlayerAbout.settles(open = false, translation = -6f, predicted = -9f))
        assertTrue(EncorePlayerAbout.settles(open = true, translation = 6f, predicted = 9f))
    }

    @Test fun theWordsTakeTheirOwnHeightUpToALimit() {
        assertEquals(90f, EncoreAboutSheetMetrics.height(natural = 90f, compact = false))
        assertEquals(240f, EncoreAboutSheetMetrics.height(natural = 400f, compact = false))
        assertEquals(132f, EncoreAboutSheetMetrics.height(natural = 400f, compact = true))
        // Before they are measured the drag still has somewhere to go.
        assertEquals(132f, EncoreAboutSheetMetrics.height(natural = 0f, compact = true))
    }

    @Test fun thePictureRisesWithTheWordsOnlyIntoEmptyScreen() {
        fun lift(revealed: Float, width: Float, height: Float, aspect: Float?, top: Float) = EncoreAboutSheetMetrics.lift(revealed, width, height, aspect, top)
        // A 16:9 picture upright is 225 tall with 322 empty above it.
        assertEquals(150f, lift(150f, 400f, 870f, 16f / 9, 120f))
        assertEquals(202.5f, lift(240f, 400f, 870f, 16f / 9, 120f), 0.001f)
        assertEquals(0f, lift(132f, 870f, 400f, 16f / 9, 64f))
        assertEquals(0f, lift(0f, 400f, 870f, 16f / 9, 120f))
        assertEquals(0f, lift(150f, 400f, 870f, null, 120f))
    }

    @Test fun aboutIsAMenuToBackATouchAndTheWaitButNotToASkipKey() {
        val menu = PlayerInputState.Menu
        for (surface in PlayerInputSurface.entries) {
            // Back and a touch on the picture close it and leave the controls; waiting does not hide them under it.
            for (input in listOf(PlayerContractInput.Back, PlayerContractInput.TapSurface)) {
                assertEquals(PlayerInputOutcome.CloseMenu, PlayerInputPolicy.route(surface, EncorePlayerAbout.routed(menu, aboutMenu = true, input), input))
            }
            assertEquals(PlayerInputOutcome.Ignore, PlayerInputPolicy.route(surface, EncorePlayerAbout.routed(menu, true, PlayerContractInput.Idle), PlayerContractInput.Idle))
            // A skip key seeks as it does over the controls, About open or not.
            for (input in listOf(PlayerContractInput.SkipBack, PlayerContractInput.SkipForward)) {
                assertEquals(PlayerInputPolicy.route(surface, PlayerInputState.Transport, input), PlayerInputPolicy.route(surface, EncorePlayerAbout.routed(menu, true, input), input))
                assertEquals(PlayerInputOutcome.Skip, PlayerInputPolicy.route(surface, EncorePlayerAbout.routed(menu, true, input), input))
                // Another menu over the picture still takes it, and so does a failure.
                assertEquals(menu, EncorePlayerAbout.routed(menu, aboutMenu = false, input))
                assertEquals(PlayerInputState.Failed, EncorePlayerAbout.routed(PlayerInputState.Failed, true, input))
            }
            // A television's Left and Right stay on the shelf: they are not a seek.
            for (input in listOf(PlayerContractInput.Left, PlayerContractInput.Right)) assertEquals(menu, EncorePlayerAbout.routed(menu, true, input))
        }
        // A companion's seek is taken as a skip key's is.
        assertEquals(PlayerInputState.Transport, EncorePlayerAbout.seeking(menu, aboutMenu = true))
        assertEquals(menu, EncorePlayerAbout.seeking(menu, aboutMenu = false))
        assertEquals(PlayerInputState.Info, EncorePlayerAbout.seeking(PlayerInputState.Info, true))
    }

    @Test fun aTelevisionsHandleSpeaksTheWordsItShows() {
        assertEquals(
            "Shown. The Crossing. Harbor Lights · S2 · E4. Mara takes the last boat.",
            EncorePlayerAbout.spoken(EncorePlayerAbout.Words("The Crossing", "Harbor Lights · S2 · E4", "Mara takes the last boat.")),
        )
        assertEquals("Shown. Home video. ${EncorePlayerAbout.MISSING}", EncorePlayerAbout.spoken(EncorePlayerAbout.Words("Home video", null, EncorePlayerAbout.MISSING)))
    }
}
