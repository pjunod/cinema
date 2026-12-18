package tv.plurx.app.player

import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.Item
import tv.plurx.app.ui.FoldAxis
import tv.plurx.app.ui.FoldSpanDp
import tv.plurx.app.ui.FoldState

class PlayerStageTest {
    // Pixel 10 Pro Fold inner screen at 390 dpi: about 852 x 883 dp.
    private val book = FoldSpanDp(FoldState.Flat, FoldAxis.Vertical, 426.dp, 426.dp)
    private val table = FoldSpanDp(FoldState.HalfOpened, FoldAxis.Horizontal, 426.dp, 426.dp)

    private fun stage(
        width: Float,
        height: Float,
        fold: FoldSpanDp? = null,
        aspect: Float = 16f / 9f,
        television: Boolean = false,
        pip: Boolean = false,
        audioOnly: Boolean = false,
        shown: Boolean = true,
    ) = playerStage(width.dp, height.dp, fold, aspect, television, pip, audioOnly, shown)

    @Test
    fun halfFoldedOnATableThePictureKeepsTheTopHalf() {
        assertEquals(PlayerStage.Tabletop(pictureBottom = 426.dp, dockTop = 426.dp), stage(883f, 852f, table))
        // A hinge too near either edge leaves today's layout.
        assertEquals(PlayerStage.Overlay, stage(883f, 852f, table.copy(start = 700.dp, end = 700.dp), shown = false))
        assertEquals(PlayerStage.Overlay, stage(883f, 852f, table.copy(start = 100.dp, end = 100.dp), shown = false))
    }

    @Test
    fun aFlatHingeAcrossTheScreenIsNotTabletop() {
        // Opened flat and turned: no tabletop, but the panel fits.
        assertTrue(stage(883f, 852f, table.copy(state = FoldState.Flat)) is PlayerStage.Companion)
    }

    @Test
    fun openedFlatThePanelSplitsAtTheHinge() {
        val companion = stage(852f, 883f, book)
        assertEquals(PlayerStage.Companion(pictureHeight = (852f / (16f / 9f)).dp, splitStart = 426.dp, splitEnd = 426.dp), companion)
        // Hidden by the viewer: the overlay, with the panel still on offer.
        assertEquals(PlayerStage.Overlay, stage(852f, 883f, book, shown = false))
        assertTrue(companionFits(852.dp, 883.dp, 16f / 9f, television = false, pictureInPicture = false, audioOnly = false))
    }

    @Test
    fun withoutAHingeTheWindowAloneDecides() {
        // A tablet in portrait has room under the picture: the panel, split in half.
        assertEquals(PlayerStage.Companion((800f / (16f / 9f)).dp, 400.dp, 400.dp), stage(800f, 1280f))
        // A tablet in landscape and a phone in landscape do not.
        assertEquals(PlayerStage.Overlay, stage(1280f, 800f))
        assertEquals(PlayerStage.Overlay, stage(915f, 412f))
        // A compact phone in portrait never gets two columns.
        assertEquals(PlayerStage.Overlay, stage(412f, 915f))
    }

    @Test
    fun televisionPictureInPictureAndAudioKeepTheOverlay() {
        assertEquals(PlayerStage.Overlay, stage(960f, 540f, television = true))
        assertEquals(PlayerStage.Overlay, stage(852f, 883f, table, pip = true))
        assertEquals(PlayerStage.Overlay, stage(852f, 883f, book, audioOnly = true))
        assertFalse(companionFits(852.dp, 883.dp, 16f / 9f, television = true, pictureInPicture = false, audioOnly = false))
    }

    @Test
    fun theStageOnlyPadsThePicture() {
        val ltr = LayoutDirection.Ltr
        val tabletop = PlayerStage.Tabletop(426.dp, 426.dp).pictureInsets(852.dp)
        assertEquals(426.dp, tabletop.calculateBottomPadding())
        assertEquals(0.dp, tabletop.calculateTopPadding())
        assertEquals(PaddingValues(), PlayerStage.Overlay.pictureInsets(852.dp))
        // Info open in tabletop: the larger inset on each side wins.
        val both = combinedInsets(tabletop, PaddingValues(end = 364.dp))
        assertEquals(426.dp, both.calculateBottomPadding())
        assertEquals(364.dp, both.calculateEndPadding(ltr))
    }

    @Test
    fun dockedChromeNeverHidesAndBackLeaves() {
        assertEquals(PlayerInputOutcome.Exit, dockedOutcome(PlayerInputOutcome.Hide, PlayerContractInput.Back))
        assertEquals(PlayerInputOutcome.Ignore, dockedOutcome(PlayerInputOutcome.Hide, PlayerContractInput.Idle))
        assertEquals(PlayerInputOutcome.Ignore, dockedOutcome(PlayerInputOutcome.ToggleChrome, PlayerContractInput.TapSurface))
        assertEquals(PlayerInputOutcome.TogglePlay, dockedOutcome(PlayerInputOutcome.TogglePlay, PlayerContractInput.PlayPause))
        assertEquals(PlayerInputOutcome.CloseMenu, dockedOutcome(PlayerInputOutcome.CloseMenu, PlayerContractInput.Back))
    }

    @Test
    fun thePanelIsNeverEmpty() {
        val episode = Item(id = 4, title = "Low Water", kind = "episode", episode_number = 4, runtime_ms = 3_000_000)
        val season = CompanionSeason("Season 1", listOf(episode))
        assertEquals(CompanionContent.Season(season), companionContent(season, "Low Water", null, null))
        // A film, or a season that has not loaded: the overview the player has.
        assertEquals(
            CompanionContent.About("Harbour Lights", "2024 · 1h 52m", "A harbour pilot."),
            companionContent(null, "Harbour Lights", "2024 · 1h 52m", " A harbour pilot. "),
        )
        assertEquals(CompanionContent.About("Harbour Lights", null, null), companionContent(CompanionSeason("Season 1", emptyList()), "Harbour Lights", null, "  "))
        assertEquals("Playing · 29 min left", companionEpisodeLine(episode, playing = true, positionMs = 1_260_000, durationMs = 3_000_000))
        assertEquals("50m", companionEpisodeLine(episode, playing = false, positionMs = 0, durationMs = 0))
    }

    @Test
    fun aDockedTransportCannotBeHiddenByATimerFromAnotherStage() {
        // Started in the overlay; folded onto a table before the idle timer fired.
        val requested = androidx.compose.runtime.mutableStateOf(true)
        val docked = androidx.compose.runtime.mutableStateOf(false)
        var visible by DockedChrome(requested, docked)
        docked.value = true
        visible = false // the stale timer's Hide
        assertTrue(visible)
        // Unfolded: the overlay hides as the viewer's chrome says.
        docked.value = false
        assertFalse(visible)
        // Docked, the idle timer does not run; undocked it does again.
        assertFalse(idleHideArmed(playing = true, panelOpen = false, previewing = false, failed = false, docked = true))
        assertTrue(idleHideArmed(playing = true, panelOpen = false, previewing = false, failed = false, docked = false))
    }

    @Test
    fun theDockedTransportGrowsWithItsDock() {
        // Overlay: today's size.
        assertEquals(1f, PlayerStage.Overlay.transportScale(883.dp, 852.dp))
        // Pixel 10 Pro Fold on a table: a 426 dp dock, 883 dp wide — the largest.
        val table = PlayerStage.Tabletop(426.dp, 426.dp).transportScale(883.dp, 852.dp)
        assertEquals(TransportMaxScale, table, 0.001f)
        assertEquals(96f, 56f * table, 0.01f)
        assertEquals(68.dp, transportSkipSize(table))
        // A short dock stays at today's size.
        assertEquals(1f, PlayerStage.Tabletop(680.dp, 680.dp).transportScale(883.dp, 852.dp))
        // The companion's 426 dp column limits it by width.
        val companion = PlayerStage.Companion(479.dp, 426.dp, 426.dp).transportScale(852.dp, 883.dp)
        assertTrue(companion > 1.2f && companion < TransportMaxScale)
    }

    // A large clamshell's inner screen, half folded and upright: about 408 x 997 dp.
    private val upright = FoldSpanDp(FoldState.HalfOpened, FoldAxis.Horizontal, 498.dp, 498.dp)

    @Test
    fun anUprightClamshellWritesWhatIsPlayingAboveTheHinge() {
        val stage = stage(408f, 997f, upright) as PlayerStage.Tabletop
        assertTrue(stage.headingAboveHinge)
        assertTrue(stage.hasCompanion)
        assertEquals(498.dp, stage.hinge)
        assertEquals(498.dp, stage.dockTop)
        // The picture keeps its fitted size and the camera's margin above it.
        assertTrue(stage.pictureBottom >= fittedPictureHeight(408.dp, 997.dp, 16f / 9f) + UprightPictureMargin)
        assertEquals(498.dp + UprightTransportHeight, stage.companionTop)
        // Hidden by the viewer: the dock has the whole lower half.
        val hidden = stage(408f, 997f, upright, shown = false) as PlayerStage.Tabletop
        assertTrue(hidden.headingAboveHinge)
        assertFalse(hidden.hasCompanion)
        // A picture that fills the top half keeps it: the heading goes in the dock.
        val tall = stage(408f, 997f, upright, aspect = 9f / 16f) as PlayerStage.Tabletop
        assertFalse(tall.headingAboveHinge)
        assertEquals(498.dp, tall.pictureBottom)
        // Opened flat it is a phone in portrait, unchanged.
        assertEquals(PlayerStage.Overlay, stage(408f, 997f, upright.copy(state = FoldState.Flat)))
    }

    @Test
    fun aCoverScreenKeepsThePictureClearOfTheTransport() {
        val cover = stage(462f, 393f) as PlayerStage.Cover
        assertEquals(0.dp, cover.pictureTop)
        assertTrue(cover.pictureHeight + CoverTransportHeight <= 393.dp)
        assertTrue(cover.pictureHeight >= fittedPictureHeight(462.dp, 393.dp, 16f / 9f) * CoverMinPictureShare)
        assertFalse(cover.hasCompanion)
        // Cameras in the edge take their room first; too little left is the overlay.
        fun withCutout(top: Float, bottom: Float) = playerStage(
            462.dp, 420.dp, null, 16f / 9f, television = false, pictureInPicture = false, audioOnly = false,
            companionShown = true, cutoutTop = top.dp, cutoutBottom = bottom.dp,
        )
        val shifted = withCutout(24f, 0f) as PlayerStage.Cover
        assertEquals(24.dp, shifted.pictureTop)
        assertTrue(shifted.pictureTop + shifted.pictureHeight + CoverTransportHeight <= 420.dp)
        assertEquals(PlayerStage.Overlay, withCutout(0f, 80f))
        // A 4:3 picture fills the window, and audio has none to dock under.
        assertEquals(PlayerStage.Overlay, stage(462f, 393f, aspect = 4f / 3f))
        assertEquals(PlayerStage.Overlay, stage(462f, 393f, audioOnly = true))
    }

    @Test
    fun phonesAndTelevisionsNeverGetTheShortTransport() {
        assertTrue(shortWindow(462.dp, 393.dp, television = false))
        listOf(412f to 915f, 360f to 640f, 915f to 412f, 667f to 375f, 852f to 883f, 1280f to 800f).forEach { (width, height) ->
            assertFalse("$width x $height", shortWindow(width.dp, height.dp, television = false))
            assertFalse("$width x $height", stage(width, height) is PlayerStage.Cover)
        }
        assertFalse(shortWindow(462.dp, 393.dp, television = true))
        assertEquals(PlayerStage.Overlay, stage(462f, 393f, television = true))
        assertEquals(PlayerStage.Overlay, stage(462f, 393f, pip = true))
    }
}
