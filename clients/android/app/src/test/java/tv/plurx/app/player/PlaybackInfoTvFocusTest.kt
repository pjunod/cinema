package tv.plurx.app.player

import androidx.activity.ComponentActivity
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.isDisplayed
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import androidx.compose.ui.test.performCustomAccessibilityActionWithLabel
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.performKeyInput
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * Google TV focus in the playback-info panel (design §3, "Google TV"): the
 * panel opens with its first topic row focused, a topic page opens with its
 * first group focused, and Back to Overview returns focus to the topic left.
 * The panel runs in keyboard input mode, as on a television.
 */
@RunWith(RobolectricTestRunner::class)
// Native graphics measures text for real, so long values wrap and pages fill.
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi")
@OptIn(ExperimentalComposeUiApi::class)
class PlaybackInfoTvFocusTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val info = buildPlaybackInfo(
        PlaybackInfoDetails(
            kind = SessionKind.Transcode,
            title = "Fixture",
            phase = InfoPhase.Playing,
            reasons = listOf("This display cannot show HDR10"),
            clientLoadedSeconds = 12.0,
            source = SourcePicture(width = 3840, height = 2160, codec = "hevc", range = "hdr10"),
            sourceAudio = SourceAudioTrack(index = 1, codec = "truehd", channels = 8, language = "eng"),
            playerSize = "1920×1080",
            renderedRange = "sdr",
            playerAudio = "AAC · Stereo · English",
            subtitles = "Off",
            stalls = 0,
            build = "0.3.0 (65)",
        ),
    )

    /**
     * Two passes: a topic page's groups are composed during layout, and the
     * entry group asks for focus on the frame after, as on a device.
     */
    private fun settle() {
        repeat(2) {
            compose.mainClock.advanceTimeBy(200)
            compose.waitForIdle()
        }
    }

    @Test
    fun opensOnTheFirstTopicAndComesBackToTheTopicLeft() {
        val navigator = PlaybackInfoNavigator()
        compose.setContent {
            val inputMode = LocalInputModeManager.current
            SideEffect { inputMode.requestInputMode(InputMode.Keyboard) }
            PlurxTheme(ThemeId.Classic, Appearance.Dark) {
                PlaybackInfoHost(info, navigator, onClose = {}, surface = InfoSurface.Television, stripPinned = false, onToggleStrip = {}, onPin = {})
            }
        }
        settle()
        // Opening: the first topic row holds focus.
        compose.onNode(hasContentDescription("Player picture", substring = true)).assertIsFocused()

        // A topic page: focus moves into the page, onto its first group.
        compose.runOnIdle { navigator.open(InfoPage.Audio) }
        settle()
        val focusedOnPage = compose.onAllNodes(isFocused()).fetchSemanticsNodes()
        assertEquals("one focused element on the page", 1, focusedOnPage.size)
        assertFalse(
            "focus left the Overview rows",
            compose.onAllNodes(isFocused() and hasContentDescription("Player picture", substring = true)).fetchSemanticsNodes().isNotEmpty(),
        )

        // Back to Overview: focus returns to the topic that was open.
        compose.runOnIdle { navigator.backToOverview() }
        settle()
        compose.onNode(hasContentDescription("Audio,", substring = true)).assertIsFocused()
    }

    @Test
    fun aTopicPageOpenedDirectlyFocusesItsFirstGroup() {
        val navigator = PlaybackInfoNavigator(InfoPage.Audio)
        compose.setContent {
            val inputMode = LocalInputModeManager.current
            SideEffect { inputMode.requestInputMode(InputMode.Keyboard) }
            PlurxTheme(ThemeId.Classic, Appearance.Dark) {
                PlaybackInfoHost(info, navigator, onClose = {}, surface = InfoSurface.Television, stripPinned = false, onToggleStrip = {}, onPin = {})
            }
        }
        settle()
        assertEquals(1, compose.onAllNodes(isFocused()).fetchSemanticsNodes().size)
    }

    /**
     * The panel draws a focused row itself (design §3.1: one white fill). The
     * platform's focus indication must not add a second, narrower shade on it.
     */
    @Test
    fun aFocusedRowIsOneEvenFill() {
        host(PlaybackInfoNavigator(), info)
        for (row in listOf("Player picture", "Stats strip")) {
            compose.onNode(hasContentDescription(row, substring = true)).requestFocus()
            settle()
            val focused = compose.onNode(hasContentDescription(row, substring = true)).assertIsFocused().fetchSemanticsNode()
            val image = drawn()
            // An indication covers only the clickable part, 12 dp in from the
            // fill's ends, so compare both sides of its edges. The line runs
            // through the row's top padding, above the text and off the ring.
            val bounds = focused.boundsInWindow
            val y = (bounds.top + 4 * compose.density.density).toInt()
            val shades = listOf(bounds.left, bounds.right).flatMap { edge -> listOf(-4, 4).map { image.getPixel(edge.toInt() + it, y) } }
            assertEquals("$row: shades across the focused fill", 1, shades.toSet().size)
        }
    }

    /** The next row's hairline stays under the focused row, whose ring is whole. */
    @Test
    fun theNextRowsHairlineDoesNotCrossTheFocusRing() {
        host(PlaybackInfoNavigator(), info)
        val bounds = compose.onNode(hasContentDescription("Player picture", substring = true)).assertIsFocused().fetchSemanticsNode().boundsInWindow
        val image = drawn()
        // The 2 dp ring's last rows, where the hairline of the row below runs.
        val ring = (2..3).map { image.getPixel(bounds.center.x.toInt(), bounds.bottom.toInt() - it) }
        assertEquals("ring pixels along the bottom edge", setOf(android.graphics.Color.WHITE), ring.toSet())
    }

    private fun drawn(): android.graphics.Bitmap = compose.runOnIdle {
        val root = compose.activity.window.decorView
        android.graphics.Bitmap.createBitmap(root.width, root.height, android.graphics.Bitmap.Config.ARGB_8888)
            .also { root.draw(android.graphics.Canvas(it)) }
    }

    private var shown by mutableStateOf<PlaybackInfo?>(null)

    private lateinit var focusManager: androidx.compose.ui.focus.FocusManager

    private var textScale by androidx.compose.runtime.mutableFloatStateOf(1f)

    private fun host(navigator: PlaybackInfoNavigator, first: PlaybackInfo, fontScale: Float = 1f) {
        shown = first
        textScale = fontScale
        compose.setContent {
            val inputMode = LocalInputModeManager.current
            SideEffect { inputMode.requestInputMode(InputMode.Keyboard) }
            focusManager = androidx.compose.ui.platform.LocalFocusManager.current
            androidx.compose.runtime.CompositionLocalProvider(
                androidx.compose.ui.platform.LocalDensity provides androidx.compose.ui.unit.Density(androidx.compose.ui.platform.LocalDensity.current.density, textScale),
            ) {
                PlurxTheme(ThemeId.Classic, Appearance.Dark) {
                    shown?.let { PlaybackInfoHost(it, navigator, onClose = {}, surface = InfoSurface.Television, stripPinned = false, onToggleStrip = {}, onPin = {}) }
                }
            }
        }
        settle()
    }

    /** Moves focus as the player routes an arrow in the Info state: to the focus engine. */
    private fun move(direction: androidx.compose.ui.focus.FocusDirection) {
        compose.runOnIdle { focusManager.moveFocus(direction) }
        settle()
    }

    private fun focusedName(): String? = compose.onAllNodes(isFocused()).fetchSemanticsNodes().singleOrNull()
        ?.config?.let { it.getOrElseNullable(androidx.compose.ui.semantics.SemanticsProperties.ContentDescription) { null } }?.firstOrNull()

    private fun onSubPage(n: Int) = compose.onAllNodes(androidx.compose.ui.test.hasText("page $n of", substring = true)).fetchSemanticsNodes().isNotEmpty()

    /** Down until the page turns; returns the stop that was focused last on sub-page 1. */
    private fun downAcrossTheFirstBoundary(): String {
        assertTrue("the page has more than one sub-page", onSubPage(1))
        var previous: String? = null
        repeat(30) {
            if (onSubPage(2)) return checkNotNull(previous)
            previous = focusedName()
            move(androidx.compose.ui.focus.FocusDirection.Down)
        }
        error("never reached sub-page 2")
    }

    private val tall get() = base.copy(
        reasons = listOf("This display cannot show the HDR10 picture"),
        sourceAudio = SourceAudioTrack(index = 1, codec = "ac3", channels = 6, language = "eng"), playerAudio = "AAC · Stereo",
        subtitles = "Off", encoder = "libx264", decoder = "c2.android.avc.decoder", build = "0.3.0 (65)", transport = "HLS · Android Media3",
        sessionId = "session-1", fileId = 42, frames = "3 dropped of 4,210",
        // One more missing reading: Data availability must be tall enough to need its own page.
        sentStreamGap = "Not described",
    )

    private fun focusedCount() = compose.onAllNodes(isFocused()).fetchSemanticsNodes().size

    private val base = PlaybackInfoDetails(
        kind = SessionKind.Transcode, title = "Fixture", phase = InfoPhase.Playing,
        source = SourcePicture(width = 3840, height = 2160, codec = "hevc", range = "hdr10"),
        playerSize = "1920×1080", renderedRange = "sdr", clientLoadedSeconds = 12.0, stalls = 0,
    )

    @Test
    fun whenTheOpenTopicsPageGoesFocusLandsOnTheFirstRow() {
        val navigator = PlaybackInfoNavigator()
        val withAudio = buildPlaybackInfo(base.copy(sourceAudio = SourceAudioTrack(index = 1, codec = "aac", channels = 2, language = "eng"), playerAudio = "AAC · Stereo"))
        host(navigator, withAudio)
        compose.runOnIdle { navigator.open(InfoPage.Audio) }
        settle()
        // The Audio page's readings go: the panel falls back to Overview.
        compose.runOnIdle { shown = buildPlaybackInfo(base) }
        settle()
        assertEquals(InfoPage.Overview, navigator.page)
        compose.onNode(hasContentDescription("Player picture", substring = true)).assertIsFocused()
    }

    @Test
    fun aTopicOpenedThroughAnotherRowReturnsToTheFirstRow() {
        // Subtitles but no Audio reading: the Subtitles row opens the Audio
        // page, and there is no Audio row to come back to.
        val navigator = PlaybackInfoNavigator()
        val info = buildPlaybackInfo(base.copy(subtitles = "English"))
        assertTrue(info.pages.first().groups.first().lines.filterIsInstance<InfoLine.Topic>().none { it.title == "Audio" })
        host(navigator, info)
        compose.runOnIdle { navigator.open(InfoPage.Audio) }
        settle()
        compose.runOnIdle { navigator.backToOverview() }
        settle()
        compose.onNode(hasContentDescription("Player picture", substring = true)).assertIsFocused()
    }

    @Test
    fun whenTheFocusedGroupGoesFocusEntersThePageAgain() {
        // Diagnostics focused on Production, its third group; a new session
        // clears the server's readings and Production goes. Health cannot
        // tell nearest from first (Server's only neighbour is its first
        // group), so this page is used.
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        val producing = tall.copy(sessionStatus = tv.plurx.app.data.PlaybackSessionStatus(id = "session-1", producer_state = "Producing"))
        host(navigator, buildPlaybackInfo(producing))
        assertEquals("premise: Production sits between Player and Data availability", listOf("Session", "Player", "Production", "Data availability"), buildPlaybackInfo(producing).page(InfoPage.Diagnostics)!!.groups.map { it.title })
        compose.onNode(hasContentDescription("Production")).requestFocus()
        settle()
        compose.onNode(hasContentDescription("Production")).assertIsFocused()
        compose.runOnIdle { shown = buildPlaybackInfo(tall) }
        settle()
        assertEquals(InfoPage.Diagnostics, navigator.page)
        assertEquals("a group of the page holds focus", 1, focusedCount())
        // The nearest remaining group, the one after it (design §4), not the page's first.
        assertEquals("Data availability", focusedName())
    }

    @Test
    fun aStartingPanelFocusesItsFirstRowThoughItOpensNothing() {
        val navigator = PlaybackInfoNavigator()
        host(navigator, buildPlaybackInfo(PlaybackInfoDetails(kind = SessionKind.LiveTv, title = "Fixture", phase = InfoPhase.Starting)))
        compose.onNode(hasContentDescription("Player picture", substring = true)).assertIsFocused()
    }

    @Test
    fun aFindingThatComesOrGoesMovesNoRowPageOrFocus() {
        val finding = FrameDropReading(lowerQualityOffered = true)
        val navigator = PlaybackInfoNavigator()
        fun rows() = listOf("Player picture", "Audio,", "Subtitles", "Playback health", "Diagnostics", "Stats strip").mapNotNull { name ->
            compose.onAllNodes(hasContentDescription(name, substring = true)).fetchSemanticsNodes().firstOrNull()?.let { name to it.boundsInRoot }
        }
        host(navigator, buildPlaybackInfo(tall))
        // At each text size: the page Playback health is on, and what is on it.
        for (scale in listOf(1f, 1.3f, 1.6f)) {
            compose.runOnIdle { textScale = scale; shown = buildPlaybackInfo(tall) }
            settle()
            repeat(8) { if (focusedName()?.startsWith("Playback health") != true) move(androidx.compose.ui.focus.FocusDirection.Down) }
            assertTrue("$scale", focusedName()!!.startsWith("Playback health"))
            val before = rows()
            for (now in listOf(finding, null)) {
                compose.runOnIdle { shown = buildPlaybackInfo(tall.copy(finding = now)) }
                settle()
                assertEquals("$scale $now", before, rows())
                assertEquals("$scale $now", now != null, focusedName()!!.endsWith("warning, frames keep dropping during playback"))
                assertTrue("$scale $now", focusedName()!!.startsWith("Playback health"))
            }
            repeat(8) { move(androidx.compose.ui.focus.FocusDirection.Up) }
        }
        // The Health page gains the sentence, not a stop: focus stays on its first group.
        compose.runOnIdle { textScale = 1f; navigator.open(InfoPage.Health) }
        settle()
        assertEquals("Player", focusedName())
        compose.runOnIdle { shown = buildPlaybackInfo(tall.copy(finding = finding)) }
        settle()
        assertEquals("Player", focusedName())
        // One placed copy each; the page's measuring copies are never placed.
        for (text in listOf("Frames keep dropping during playback.", "Try a lower quality.")) {
            val nodes = compose.onAllNodes(androidx.compose.ui.test.hasText(text), useUnmergedTree = true)
            assertEquals(text, 1, nodes.fetchSemanticsNodes().indices.count { nodes[it].isDisplayed() })
        }
    }

    @Test
    fun anOverviewTallerThanThePanelBringsTheFocusedRowIntoView() {
        // Larger text and a long reason push the last rows past the panel:
        // Overview pages instead of scrolling (§3), and Down reaches every row.
        val navigator = PlaybackInfoNavigator()
        val long = tall.copy(reasons = listOf("This display cannot show the HDR10 picture, and this player cannot take the AC-3 5.1 soundtrack this file carries"))
        host(navigator, buildPlaybackInfo(long), fontScale = 1.6f)
        assertTrue("Overview pages", onSubPage(1))
        repeat(12) { if (focusedName() != "Stats strip") move(androidx.compose.ui.focus.FocusDirection.Down) }
        compose.onNode(hasContentDescription("Stats strip")).assertIsFocused()
        compose.onNode(hasContentDescription("Stats strip")).assertIsDisplayed()
        assertTrue("the strip row sits on a later page", onSubPage(2) || onSubPage(3))
        // Up from a later page's first row returns to the page before, on its last row.
        repeat(12) { if (!onSubPage(1)) move(androidx.compose.ui.focus.FocusDirection.Up) }
        assertTrue(onSubPage(1))
        assertEquals(1, focusedCount())
    }

    @Test
    fun pagingUpLandsOnTheLastGroupOfThePageBefore() {
        // At this text size Diagnostics holds Session and Player on its first
        // page and Data availability on its second.
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        host(navigator, buildPlaybackInfo(tall), fontScale = 1.3f)
        assertEquals("Session", focusedName())
        val lastOnFirst = downAcrossTheFirstBoundary()
        assertEquals("Player", lastOnFirst)
        assertEquals("Data availability", focusedName())
        move(androidx.compose.ui.focus.FocusDirection.Up)
        assertTrue(onSubPage(1))
        assertEquals("focus is on the last group of page 1, not the first", "Player", focusedName())
        assertEquals(1, focusedCount())
    }

    @Test
    fun aRewrapThatRepagesKeepsFocusOnTheSameGroup() {
        // Everything fits one page; focus on the last group. A value that
        // grows and rewraps (a Live TV reading changes each second) pushes
        // that group onto a second page: focus follows it there, once, and
        // does not snap back to the first group.
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        host(navigator, buildPlaybackInfo(tall), fontScale = 1.2f)
        assertFalse("one page", onSubPage(1))
        move(androidx.compose.ui.focus.FocusDirection.Down)
        move(androidx.compose.ui.focus.FocusDirection.Down)
        assertEquals("Data availability", focusedName())
        compose.runOnIdle { shown = buildPlaybackInfo(tall.copy(transport = "HLS · Android Media3 · fMP4 segments over HTTP/1.1 from the home server, relayed through the remote access tunnel")) }
        settle()
        assertTrue("the group moved to page 2", onSubPage(2))
        assertEquals("focus followed its group", "Data availability", focusedName())
        assertEquals(1, focusedCount())
        // Settled: further frames change nothing.
        settle()
        assertTrue(onSubPage(2))
        assertEquals("Data availability", focusedName())
    }

    @Test
    fun leftAndRightStepThroughTheTopicsWithNothingOutsideThePanel() {
        // Nothing outside the panel takes focus, so the focus engine finds no
        // destination: the edge routes turn the page all the same.
        val navigator = PlaybackInfoNavigator(InfoPage.Picture)
        val info = buildPlaybackInfo(tall)
        host(navigator, info)
        val next = info.topics[info.topics.indexOf(InfoPage.Picture) + 1]
        move(androidx.compose.ui.focus.FocusDirection.Right)
        assertEquals(next, navigator.page)
        assertEquals(1, focusedCount())
        move(androidx.compose.ui.focus.FocusDirection.Left)
        assertEquals(InfoPage.Picture, navigator.page)
        move(androidx.compose.ui.focus.FocusDirection.Left)
        assertEquals("Left from the first topic is Overview", InfoPage.Overview, navigator.page)
        assertEquals(1, focusedCount())
        // On Overview Left and Right do nothing.
        move(androidx.compose.ui.focus.FocusDirection.Left)
        assertEquals(InfoPage.Overview, navigator.page)
        assertEquals(1, focusedCount())
    }

    private fun press(key: androidx.compose.ui.input.key.Key) {
        compose.onRoot().performKeyInput { pressKey(key) }
        settle()
    }

    @Test
    fun rightOnTheLastTopicDownOnTheLastPageAndUpOnTheFirstDoNothing() {
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        val info = buildPlaybackInfo(tall)
        assertEquals(InfoPage.Diagnostics, info.topics.last())
        host(navigator, info, fontScale = 1.3f)
        assertEquals("Session", focusedName())
        move(androidx.compose.ui.focus.FocusDirection.Up)
        assertTrue(onSubPage(1))
        assertEquals("Up on page 1 keeps focus", "Session", focusedName())
        move(androidx.compose.ui.focus.FocusDirection.Right)
        assertEquals("Right on the last topic does not wrap", InfoPage.Diagnostics, navigator.page)
        assertEquals("Session", focusedName())
        repeat(4) { move(androidx.compose.ui.focus.FocusDirection.Down) }
        assertTrue(onSubPage(2))
        assertEquals("Down on the last page keeps focus", "Data availability", focusedName())
        assertEquals(1, focusedCount())
    }

    @Test
    fun anArrowWithNothingFocusedNeverStepsTheTopicOrParks() {
        // The turn nodes are not focus targets unless an edge stop sends a
        // move to one: a search from nothing focused finds real stops only.
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        host(navigator, buildPlaybackInfo(tall))
        compose.runOnIdle {
            focusManager.clearFocus()
            focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Down)
        }
        settle()
        assertEquals("the topic did not step", InfoPage.Diagnostics, navigator.page)
        assertEquals("a visible stop holds focus", 1, focusedCount())

        compose.runOnIdle { navigator.open(InfoPage.Overview, from = InfoPage.Diagnostics) }
        settle()
        compose.runOnIdle {
            focusManager.clearFocus()
            focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Down)
        }
        settle()
        assertEquals(InfoPage.Overview, navigator.page)
        assertEquals("focus is not parked on an invisible node", 1, focusedCount())
        // An arrow is not a true search from the root: with nothing focused,
        // Compose searches from the row last focused (Diagnostics), so Down
        // reached the row below it, and no arrow can be made to reach a turn
        // node from nothing. The focused row still answers the keys.
        assertEquals("Stats strip", focusedName())
        move(androidx.compose.ui.focus.FocusDirection.Up)
        assertTrue("Up moved on from Stats strip", focusedName().orEmpty().startsWith("Diagnostics"))

        // A one-dimensional search (Next) is not one from the root either:
        // with nothing focused it also starts from the stop last focused
        // (Session) and finds the next (Player). So no search this test can
        // make starts from the root; the turn nodes' guard (they take focus
        // only while the panel holds it) stays, and these checks show that
        // a search from nothing never steps the topic or parks focus.
        compose.runOnIdle { navigator.open(InfoPage.Diagnostics) }
        settle()
        assertEquals("Session", focusedName())
        compose.runOnIdle {
            focusManager.clearFocus()
            focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Next)
        }
        settle()
        assertEquals("the topic did not step", InfoPage.Diagnostics, navigator.page)
        assertEquals(1, focusedCount())
        assertEquals("Player", focusedName())
    }

    @Test
    fun aGroupAppearingAboveTheFocusedOneDoesNotMoveFocus() {
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        host(navigator, buildPlaybackInfo(base))
        assertEquals("Player", focusedName())
        move(androidx.compose.ui.focus.FocusDirection.Down)
        assertEquals("Data availability", focusedName())
        // Session readings arrive: a Session group appears above, first on the page.
        compose.runOnIdle { shown = buildPlaybackInfo(base.copy(sessionId = "session-1", transport = "HLS · Android Media3")) }
        settle()
        compose.onNode(hasContentDescription("Session")).assertExists()
        assertEquals("focus stayed where the viewer put it", "Data availability", focusedName())
        assertEquals(1, focusedCount())
    }

    @Test
    fun aKeyTargetThatMovesAfterTheViewerMovedDoesNotFlipThePage() {
        // Back on Overview at the Audio row; the viewer moves Up to Player
        // picture; then a longer reason pushes the Audio row onto page 2.
        val navigator = PlaybackInfoNavigator()
        val short = tall.copy(reasons = listOf("This display cannot show the HDR10 picture"))
        host(navigator, buildPlaybackInfo(short), fontScale = 1.3f)
        compose.runOnIdle { navigator.open(InfoPage.Audio) }
        settle()
        compose.runOnIdle { navigator.backToOverview() }
        settle()
        assertTrue(focusedName().orEmpty().startsWith("Audio"))
        move(androidx.compose.ui.focus.FocusDirection.Up)
        assertTrue(focusedName().orEmpty().startsWith("Player picture"))
        compose.runOnIdle {
            shown = buildPlaybackInfo(
                short.copy(reasons = listOf("This display cannot show the HDR10 picture, this player cannot take the AC-3 5.1 soundtrack, the network could not carry the original bitrate, and the subtitles are drawn into the picture, so the server encodes the picture, the sound and the subtitles together for this player on this connection, which is why this session is a transcode and not a copy")),
            )
        }
        val pages = mutableListOf<Int>()
        repeat(12) {
            compose.mainClock.advanceTimeBy(16)
            pages += navigator.subPage(InfoPage.Overview)
        }
        settle()
        assertTrue("premise: the Audio row moved off page 1", compose.onAllNodes(hasContentDescription("Audio", substring = true)).fetchSemanticsNodes().isEmpty())
        assertEquals("Overview never flipped to page 2: $pages", listOf(0), pages.distinct())
        assertTrue(focusedName().orEmpty().startsWith("Player picture"))
        assertEquals(1, focusedCount())
    }

    @Test
    fun whenTheFocusedRowGoesFocusMovesToTheNearestRow() {
        // Design §4: the nearest remaining row, here the one after it, not
        // the page's first row.
        val navigator = PlaybackInfoNavigator()
        host(navigator, buildPlaybackInfo(base.copy(subtitles = "English")))
        compose.onNode(hasContentDescription("Subtitles", substring = true)).requestFocus()
        settle()
        assertTrue(focusedName().orEmpty().startsWith("Subtitles"))
        compose.runOnIdle { shown = buildPlaybackInfo(base) }
        settle()
        assertTrue("focus on the row after it, not ${focusedName()}", focusedName().orEmpty().startsWith("Playback health"))
        assertEquals(1, focusedCount())
    }

    @Test
    fun selectOpensATopicAndAQuickDownStaysOnIt() {
        val navigator = PlaybackInfoNavigator()
        host(navigator, buildPlaybackInfo(tall))
        move(androidx.compose.ui.focus.FocusDirection.Down)
        assertTrue(focusedName().orEmpty().startsWith("Audio"))
        // Select, one frame for the Audio page to compose, then Down before
        // its first group has taken focus.
        compose.mainClock.autoAdvance = false
        compose.onRoot().performKeyInput { pressKey(androidx.compose.ui.input.key.Key.DirectionCenter) }
        compose.mainClock.advanceTimeByFrame()
        assertEquals("premise: the Audio page is composed", InfoPage.Audio, navigator.page)
        compose.onRoot().performKeyInput { pressKey(androidx.compose.ui.input.key.Key.DirectionDown) }
        compose.mainClock.autoAdvance = true
        settle()
        assertEquals("still on Audio, not Picture", InfoPage.Audio, navigator.page)
        assertEquals(1, focusedCount())
        assertEquals("the Down went to the page's entry, not past it", firstStopTop(), focusedTop())
    }

    private fun stops() = compose.onAllNodes(androidx.compose.ui.test.SemanticsMatcher.keyIsDefined(androidx.compose.ui.semantics.SemanticsProperties.Focused)).fetchSemanticsNodes()
    private fun firstStopTop() = stops().minOf { it.boundsInRoot.top }
    private fun focusedTop() = compose.onAllNodes(isFocused()).fetchSemanticsNodes().single().boundsInRoot.top

    @Test
    fun aReturnToAPagedOverviewOpensOnTheRowsPage() {
        // Diagnostics' row sits on Overview's page 2 at this size. Back on
        // Overview, page 2 is drawn from the first frame, never page 1 first.
        val navigator = PlaybackInfoNavigator()
        val long = tall.copy(reasons = listOf("This display cannot show the HDR10 picture, and this player cannot take the AC-3 5.1 soundtrack this file carries"))
        host(navigator, buildPlaybackInfo(long), fontScale = 1.6f)
        assertTrue("premise: Overview pages", onSubPage(1))
        assertTrue("premise: the Diagnostics row is not on page 1", compose.onAllNodes(hasContentDescription("Diagnostics", substring = true)).fetchSemanticsNodes().isEmpty())
        compose.runOnIdle { navigator.open(InfoPage.Diagnostics) }
        settle()
        compose.mainClock.autoAdvance = false
        compose.runOnIdle { navigator.backToOverview() }
        val frames = mutableListOf<String>()
        repeat(8) {
            compose.mainClock.advanceTimeByFrame()
            frames += when {
                compose.onAllNodes(hasContentDescription("Player picture", substring = true)).fetchSemanticsNodes().isNotEmpty() -> "page 1"
                compose.onAllNodes(hasContentDescription("Diagnostics,", substring = true)).fetchSemanticsNodes().isNotEmpty() -> "row"
                else -> "other"
            }
        }
        compose.mainClock.autoAdvance = true
        settle()
        assertFalse("page 1 drawn on the way back: $frames", "page 1" in frames)
        assertTrue(focusedName().orEmpty().startsWith("Diagnostics"))
        assertFalse(onSubPage(1))
        assertEquals(1, focusedCount())
    }

    @Test
    fun aTurnThatCanNoLongerHappenGivesFocusBack() {
        // Player is the last group of Diagnostics' first sub-page, so Down
        // goes to the turn node. The page turned another way (TalkBack's Next
        // page) after the route was set: the turn cannot happen, and focus
        // goes back to the group, not left on the invisible turn node.
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        host(navigator, buildPlaybackInfo(tall), fontScale = 1.3f)
        move(androidx.compose.ui.focus.FocusDirection.Down)
        assertEquals("Player", focusedName())
        compose.runOnIdle {
            navigator.setSubPage(1, InfoPage.Diagnostics)
            focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Down)
        }
        settle()
        assertEquals(InfoPage.Diagnostics, navigator.page)
        assertEquals("a visible group holds focus", 1, focusedCount())
        assertEquals("Player", focusedName())
        assertTrue(onSubPage(1))
    }

    @Test
    fun holdingDownThroughAPageTurnLandsOnTheNewPagesFirstGroup() {
        // One group per page at this size: Session, Player, Data availability.
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        host(navigator, buildPlaybackInfo(tall), fontScale = 1.6f)
        assertEquals("Session", focusedName())
        // A repeated Down arrives while focus waits for the new page.
        compose.runOnIdle {
            focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Down)
            focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Down)
        }
        settle()
        assertTrue("one page turned, not two", onSubPage(2) && !onSubPage(3))
        assertEquals("Player", focusedName())
        assertEquals(1, focusedCount())
    }

    @Test
    @OptIn(androidx.compose.ui.test.ExperimentalTestApi::class)
    fun talkBackCanTurnEveryPageAndTopicWithoutTheFocusEngine() {
        // A TalkBack user who does not drive focus uses the stop's actions.
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        host(navigator, buildPlaybackInfo(tall), fontScale = 1.3f)
        compose.onNode(hasContentDescription("Session")).performCustomAccessibilityActionWithLabel("Next page")
        settle()
        assertTrue(onSubPage(2))
        assertEquals("Data availability", focusedName())
        compose.onNode(hasContentDescription("Data availability")).performCustomAccessibilityActionWithLabel("Previous page")
        settle()
        assertTrue(onSubPage(1))
        assertEquals("Player", focusedName())
        compose.onNode(hasContentDescription("Player")).performCustomAccessibilityActionWithLabel("Previous topic")
        settle()
        assertTrue(navigator.page != InfoPage.Diagnostics)
        assertEquals(1, focusedCount())
    }

    @Test
    fun aTopicSteppedBackIntoOpensOnItsFirstPage() {
        val navigator = PlaybackInfoNavigator(InfoPage.Diagnostics)
        host(navigator, buildPlaybackInfo(tall), fontScale = 1.3f)
        repeat(2) { move(androidx.compose.ui.focus.FocusDirection.Down) }
        assertTrue(onSubPage(2))
        move(androidx.compose.ui.focus.FocusDirection.Left)
        move(androidx.compose.ui.focus.FocusDirection.Right)
        assertEquals(InfoPage.Diagnostics, navigator.page)
        assertTrue("opens on page 1", onSubPage(1))
        assertEquals("Session", focusedName())
    }
}

