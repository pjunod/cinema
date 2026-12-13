package tv.plurx.app.player

import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsNodeInteractionCollection
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.PlaybackSessionStatus
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * The Google TV playback-info panel driven by real D-pad key events, as the
 * player delivers them (design §2.6, input contract `info` state).
 *
 * Every key goes through the shipped root key adapter, `playerInputAdapter`,
 * with the outcomes applied as `PlayerScreen` applies them: an arrow in the
 * Info state is `menu_focus` and is left unconsumed for the focus engine;
 * Select is `activate`, left to the row's own click; Back is `close_info`,
 * which closes the panel and returns focus to the Info button. The Info button
 * sits outside the panel, so a move that escaped the panel would land on it.
 *
 * Runs in the `android_device` lane on its Android TV emulator. The panel is
 * drawn in its television layout whatever the device, so it is meaningful on
 * any emulator; larger text is applied through the density, not settings.
 */
@OptIn(ExperimentalComposeUiApi::class)
class PlaybackInfoTvKeysTest {
    @get:Rule
    val compose = createComposeRule()

    private lateinit var navigator: PlaybackInfoNavigator
    private var panelOpen by mutableStateOf(true)

    /** The overlay test's fixture, with the readings Diagnostics draws. */
    private val details = PlaybackInfoDetails(
        kind = SessionKind.Transcode,
        title = "Example feature film",
        phase = InfoPhase.Playing,
        fileId = 42,
        reasons = listOf("Source exceeds the selected output rung"),
        position = "0:31:04 / 2:03:04",
        clientLoadedSeconds = 12.3,
        frames = "2 / 12 342 frames",
        source = SourcePicture(width = 3840, height = 2160, codec = "hevc", range = "hdr10", bitrateBps = 48_000_000),
        sourceAudio = SourceAudioTrack(codec = "truehd", channels = 8, language = "eng"),
        playerSize = "1920×1080",
        renderedRange = "sdr",
        playerAudio = "AAC · Stereo · English",
        subtitles = "English · native",
        stalls = 2,
        encoder = "nvenc",
        decoder = "c2.android.avc.decoder",
        build = "0.3.0 (65)",
        transport = "HLS · Android Media3",
        sessionId = "session-42",
        sessionStatus = PlaybackSessionStatus(id = "session-42", encoder = "nvenc", recent_speed = 1.25, producer_state = "Producing"),
    )
    private var info by mutableStateOf(buildPlaybackInfo(details))

    private fun host(fontScale: Float = 1f, opening: InfoPage = InfoPage.Overview) {
        navigator = PlaybackInfoNavigator(opening)
        panelOpen = true
        compose.setContent {
            val inputMode = LocalInputModeManager.current
            SideEffect { inputMode.requestInputMode(InputMode.Keyboard) }
            val infoButton = remember { FocusRequester() }
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, fontScale)) {
                PlurxTheme(ThemeId.Classic, Appearance.Dark) {
                    Box(
                        Modifier
                            .fillMaxSize()
                            .focusable()
                            .playerInputAdapter(state = { if (panelOpen) PlayerInputState.Info else PlayerInputState.Transport }) { outcome, _, _ ->
                                when (outcome) {
                                    PlayerInputOutcome.CloseInfo -> {
                                        panelOpen = false
                                        infoButton.requestFocus()
                                        true
                                    }
                                    // menu_focus, activate, focus_row: the focus engine
                                    // or the row's click, exactly as PlayerScreen.
                                    else -> false
                                }
                            },
                    ) {
                        Button(
                            onClick = {
                                navigator = PlaybackInfoNavigator(InfoPage.Overview)
                                panelOpen = true
                            },
                            modifier = Modifier.padding(48.dp).focusRequester(infoButton).testTag("info-button"),
                        ) { Text("Info") }
                        if (panelOpen) {
                            PlaybackInfoHost(
                                info = info,
                                navigator = navigator,
                                onClose = { panelOpen = false },
                                modifier = Modifier.testTag(PANEL),
                                surface = InfoSurface.Television,
                                stripPinned = false,
                                onToggleStrip = {},
                                onPin = {},
                            )
                        }
                    }
                }
            }
        }
        compose.waitForIdle()
    }

    private fun press(key: Key) {
        compose.onRoot().performKeyInput { pressKey(key) }
        compose.waitForIdle()
    }

    private fun focusedInPanel(): SemanticsNodeInteractionCollection =
        compose.onAllNodes(isFocused() and hasAnyAncestor(hasTestTag(PANEL)))

    /**
     * Exactly one node inside the panel holds focus, and nothing outside it
     * (the Info button stands for the transport); returns its spoken name.
     */
    private fun oneFocused(step: String): String {
        val nodes = focusedInPanel().fetchSemanticsNodes()
        assertEquals("$step: nodes focused inside the panel", 1, nodes.size)
        assertFalse(
            "$step: focus is outside the panel",
            compose.onNodeWithTag("info-button").fetchSemanticsNode().config.getOrNull(SemanticsProperties.Focused) == true,
        )
        return nodes.single().config.getOrNull(SemanticsProperties.ContentDescription)?.firstOrNull()
            ?: nodes.single().config.getOrNull(SemanticsProperties.Text)?.firstOrNull()?.text
            ?: ""
    }

    /** "page 2 of 3" from the heading, or 1 of 1 when the page does not split. */
    private fun subPage(): Pair<Int, Int> {
        val heading = compose.onAllNodes(hasText("page ", substring = true) and hasAnyAncestor(hasTestTag(PANEL)))
            .fetchSemanticsNodes().firstOrNull()
            ?.config?.getOrNull(SemanticsProperties.Text)?.joinToString { it.text } ?: return 1 to 1
        val match = Regex("""page (\d+) of (\d+)""").find(heading) ?: return 1 to 1
        return match.groupValues[1].toInt() to match.groupValues[2].toInt()
    }

    @Test
    fun rightAndLeftStepThroughEveryTopicFromOverviewAndBack() {
        host()
        val topics = info.topics.filter { it != InfoPage.Overview }
        assertTrue("the fixture has topics to step through", topics.size >= 3)
        assertTrue(oneFocused("opened").startsWith("Player picture"))

        // On Overview, Left and Right do nothing and focus stays in the panel.
        press(Key.DirectionRight)
        assertEquals(InfoPage.Overview, navigator.page)
        press(Key.DirectionLeft)
        assertEquals(InfoPage.Overview, navigator.page)
        oneFocused("Left and Right on Overview")

        // Select opens the first topic; Right reaches every topic in order.
        press(Key.DirectionCenter)
        assertEquals(topics.first(), navigator.page)
        oneFocused("opened ${topics.first()}")
        topics.drop(1).forEach { topic ->
            press(Key.DirectionRight)
            assertEquals("Right steps to $topic", topic, navigator.page)
            oneFocused("Right to $topic")
        }
        // Right at the last topic does not wrap and does not leave the panel.
        press(Key.DirectionRight)
        assertEquals(topics.last(), navigator.page)
        oneFocused("Right at the last topic")

        // Left steps back through every topic, then to Overview, where focus
        // lands on the row of the topic just left.
        topics.reversed().drop(1).forEach { topic ->
            press(Key.DirectionLeft)
            assertEquals("Left steps to $topic", topic, navigator.page)
            oneFocused("Left to $topic")
        }
        press(Key.DirectionLeft)
        assertEquals(InfoPage.Overview, navigator.page)
        assertTrue("focus is on the row of the topic left", oneFocused("Left to Overview").startsWith("Player picture"))
    }

    @Test
    fun aTopicOpenedFromALaterRowStepsBothWaysAndComesBackToItsRow() {
        host()
        // Down to the second topic row, open it, then step out and back.
        press(Key.DirectionDown)
        val row = oneFocused("Down on Overview")
        press(Key.DirectionCenter)
        val opened = navigator.page
        assertTrue("Select opened a topic", opened != InfoPage.Overview)
        press(Key.DirectionRight)
        press(Key.DirectionLeft)
        assertEquals(opened, navigator.page)
        oneFocused("Right then Left")
        // Left until Overview: focus is back on a topic row, never nowhere.
        repeat(info.topics.size) { if (navigator.page != InfoPage.Overview) press(Key.DirectionLeft) }
        assertEquals(InfoPage.Overview, navigator.page)
        oneFocused("back on Overview")
        assertNotNull(row)
    }

    @Test
    fun downAndUpPageALongTopicAndLandOnItsFirstAndLastGroup() {
        // Larger text splits Diagnostics into sub-pages on any TV size.
        host(fontScale = 1.6f, opening = InfoPage.Diagnostics)
        val (_, pages) = subPage()
        assertTrue("Diagnostics splits at this text size (page 1 of $pages)", pages >= 2)
        oneFocused("opened Diagnostics")

        var current = 1
        var guard = 0
        while (current < pages && guard++ < 40) {
            val before = oneFocused("before Down on page $current")
            press(Key.DirectionDown)
            val after = oneFocused("Down on page $current")
            val (now, _) = subPage()
            if (now == current) {
                assertTrue("no dead press: Down on page $current moved from $before", after != before)
                continue
            }
            assertEquals("Down turns to the next page", current + 1, now)
            // Landed on the first group: Up turns straight back.
            val landed = oneFocused("landed on page $now")
            press(Key.DirectionUp)
            assertEquals("the stop Down landed on is the first on page $now", current, subPage().first)
            // And Up landed on the last group: Down turns forward again.
            val last = oneFocused("Up to page $current")
            press(Key.DirectionDown)
            assertEquals("the stop Up landed on ($last) is the last on page $current", now, subPage().first)
            assertEquals("back on the same first group", landed, oneFocused("Down again"))
            current = now
        }
        assertEquals("Down reached the last page", pages, current)
        // Down past the last page does nothing.
        repeat(6) { press(Key.DirectionDown) }
        assertEquals(pages, subPage().first)
        oneFocused("Down past the last page")
    }

    @Test
    fun backFromATopicClosesThePanelAndFocusesInfo() {
        // Design §2.6 and the input contract: Back closes from any depth and
        // returns focus to Info. Overview is reached with Left on a television.
        host()
        press(Key.DirectionCenter)
        assertTrue(navigator.page != InfoPage.Overview)
        press(Key.Back)
        assertFalse("Back closed the panel", panelOpen)
        assertTrue(focusedInPanel().fetchSemanticsNodes().isEmpty())
        assertTrue(
            "focus returned to Info",
            compose.onNodeWithTag("info-button").fetchSemanticsNode().config.getOrNull(SemanticsProperties.Focused) == true,
        )

        // Opened again with Select on Info, Back on Overview closes too.
        press(Key.DirectionCenter)
        assertTrue(panelOpen)
        assertEquals(InfoPage.Overview, navigator.page)
        oneFocused("reopened")
        press(Key.Back)
        assertFalse(panelOpen)
    }

    @Test
    fun overviewPagesAtLargeTextAndEveryRowIsReachable() {
        host(fontScale = 1.6f)
        val (_, pages) = subPage()
        assertTrue("Overview pages at this text size (page 1 of $pages)", pages >= 2)
        var guard = 0
        while (oneFocused("Overview Down") != "Stats strip" && guard++ < 30) press(Key.DirectionDown)
        assertEquals("Down reaches the last row, Stats strip", "Stats strip", oneFocused("last row"))
        assertEquals(pages, subPage().first)
        guard = 0
        while (subPage().first > 1 && guard++ < 30) press(Key.DirectionUp)
        assertEquals(1, subPage().first)
        oneFocused("back on page 1")
    }

    @Test
    fun upFromPageTwosFirstRowLandsOnPageOnesLastRow() {
        host(fontScale = 1.4f)
        assertTrue("Overview pages at this text size", subPage().second >= 2)
        var lastOnFirst = oneFocused("opened")
        var guard = 0
        while (subPage().first == 1 && guard++ < 20) {
            lastOnFirst = oneFocused("on page 1")
            press(Key.DirectionDown)
        }
        assertEquals(2, subPage().first)
        oneFocused("page 2's first row")
        press(Key.DirectionUp)
        assertEquals(1, subPage().first)
        assertEquals("Up lands on page 1's last row", lastOnFirst, oneFocused("Up to page 1"))
    }

    @Test
    fun selectAudioThenAnImmediateDownStaysOnAudio() {
        host()
        press(Key.DirectionDown)
        assertTrue(oneFocused("Down to Audio").startsWith("Audio"))
        // Both keys in one burst: Down arrives before the Audio page's first
        // group has taken focus.
        compose.onRoot().performKeyInput {
            pressKey(Key.DirectionCenter)
            pressKey(Key.DirectionDown)
        }
        compose.waitForIdle()
        assertEquals("still on Audio, not Picture", InfoPage.Audio, navigator.page)
        oneFocused("Select then Down")
    }

    @Test
    fun aGroupAppearingAboveTheFocusedOneLeavesFocusAlone() {
        info = buildPlaybackInfo(details.copy(sessionId = null, transport = null, build = null, decoder = null, encoder = null, sessionStatus = null))
        // Diagnostics: Session, Player, Data availability.
        host(opening = InfoPage.Diagnostics)
        var guard = 0
        while (oneFocused("Down to Data availability") != "Data availability" && guard++ < 6) press(Key.DirectionDown)
        assertEquals("Data availability", oneFocused("focused"))
        // The server's readings arrive: a Production group appears above it.
        compose.runOnIdle { info = buildPlaybackInfo(details) }
        compose.waitForIdle()
        compose.onNode(androidx.compose.ui.test.hasContentDescription("Production")).assertExists()
        assertEquals("focus stayed where the viewer put it", "Data availability", oneFocused("after Production appeared"))
    }

    @Test
    fun upLeftAndRightOnOverviewNeverStrandFocus() {
        host()
        val first = oneFocused("opened")
        press(Key.DirectionUp)
        assertEquals("Up from the first row stays", first, oneFocused("Up from the first row"))
        press(Key.DirectionDown)
        val second = oneFocused("Down")
        assertTrue(second != first)
        press(Key.DirectionLeft)
        press(Key.DirectionRight)
        assertEquals(InfoPage.Overview, navigator.page)
        assertEquals(second, oneFocused("Left and Right on a row"))
        press(Key.DirectionDown)
        assertTrue("one Down still moves focus", oneFocused("Down afterwards") != second)
    }

    @Test
    fun backOnALaterSubPageClosesThePanelAndFocusesInfo() {
        host(fontScale = 1.6f, opening = InfoPage.Diagnostics)
        assertTrue(subPage().second >= 2)
        var guard = 0
        while (subPage().first == 1 && guard++ < 20) press(Key.DirectionDown)
        assertTrue("on a later sub-page", subPage().first >= 2)
        press(Key.Back)
        assertFalse(panelOpen)
        assertTrue(focusedInPanel().fetchSemanticsNodes().isEmpty())
        assertTrue(compose.onNodeWithTag("info-button").fetchSemanticsNode().config.getOrNull(SemanticsProperties.Focused) == true)
    }

    private companion object {
        const val PANEL = "playback-info-panel"
    }
}

