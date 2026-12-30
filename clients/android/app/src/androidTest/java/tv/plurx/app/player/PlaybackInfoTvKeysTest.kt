package tv.plurx.app.player

import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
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
import androidx.compose.ui.test.SemanticsMatcher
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
 *
 * Nothing here assumes text metrics: expected rows and groups come from the
 * model, sub-pages from the panel's own "page N of M", and a scenario that
 * needs paging uses a fixture that pages with room to spare on a television's
 * 960 by 540 dp (checked under Robolectric with real text: Overview two pages
 * with its first row on screen, Diagnostics three), and first checks that it
 * did page. The marker skip chip is not part of this harness: that it is not
 * drawn while a panel is open is `PlayerScreen`'s gate, covered by reading.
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

    /** Overview rows in order, from the model. */
    private val rows get() = info.page(InfoPage.Overview)!!.groups.single().lines.filterIsInstance<InfoLine.Topic>()

    /** A reason long enough that Overview pages at the normal text size. */
    private val longOverview = details.copy(
        reasons = listOf(
            "This display cannot show the source's HDR10 picture, so the server tone maps it to SDR. " +
                "This player cannot decode the TrueHD 7.1 soundtrack, so the server encodes it as stereo AAC. " +
                "The network could not carry the source's 48 Mbit/s, so the server encodes the picture at a lower rate. " +
                "The English subtitles are an image format this player cannot draw, so the server burns them into the picture. " +
                "Together these make this session a transcode rather than a copy of the file.",
        ),
    )

    /** A full server status: Diagnostics pages at text size 1.3. */
    private val longDiagnostics = details.copy(
        sessionStatus = PlaybackSessionStatus(
            id = "session-42", encoder = "nvenc", recent_speed = 1.25, speed = 1.31, producer_state = "Producing",
            out_time_ms = 1_864_000, progress_idle_ms = 120, startup_state = "Playing", produced_end_ms = 1_900_000, served_end_ms = 1_880_000,
            staged_bytes = 48_000_000, playlist_target_ms = 6_000, served_revision = 812, last_segment_advanced_idle_ms = 900,
            next_publication_in_ms = 1_200, publication_deadline_remaining_ms = 4_000, maintenance_state = "Idle",
            rate_estimate_source = "Measured", estimate_active_speed = 1.28, advertised_bytes = 52_000_000, grace_bytes = 4_000_000,
            reserved_bytes = 8_000_000, live_bytes = 44_000_000, published_end_ms = 1_890_000, fetched_end_ms = 1_870_000,
            fetched_segment = 311, first_retained_segment = 290, playlist_shape = "Sliding", control_demand = "Normal", reported_position_ms = 1_864_000,
        ),
    )

    private fun assertPages(what: String) {
        assertTrue("premise: $what pages (the panel reports page ${subPage().first} of ${subPage().second})", subPage().second >= 2)
    }

    private fun host(fontScale: Float = 1f, opening: InfoPage = InfoPage.Overview) {
        navigator = PlaybackInfoNavigator(opening)
        panelOpen = true
        compose.setContent {
            val inputMode = LocalInputModeManager.current
            SideEffect { inputMode.requestInputMode(InputMode.Keyboard) }
            val infoButton = remember { FocusRequester() }
            // As PlayerScreen does (its focus ticket): Info takes focus once
            // the closed panel has left the composition, not during the key.
            var focusInfo by remember { mutableIntStateOf(0) }
            LaunchedEffect(focusInfo) { if (focusInfo > 0) infoButton.requestFocus() }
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
                                        focusInfo += 1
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
        val firstRow = rows.first()
        assertEquals("premise: the first row opens the first topic", topics.first(), firstRow.page)
        assertTrue(oneFocused("opened").startsWith(firstRow.title))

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
        assertTrue("focus is on the row of the topic left", oneFocused("Left to Overview").startsWith(firstRow.title))
    }

    @Test
    fun aTopicOpenedFromALaterRowStepsBackToTheRowOfThePageItLeaves() {
        host()
        val topics = info.topics.filter { it != InfoPage.Overview }
        val firstRow = rows.first()
        val laterRow = rows[1]
        assertEquals("premise: the first row opens the first topic", topics.first(), firstRow.page)
        assertTrue("premise: the second row opens a later topic", laterRow.page != firstRow.page)
        // Down to the second topic row and open it.
        press(Key.DirectionDown)
        assertTrue(oneFocused("Down on Overview").startsWith(laterRow.title))
        press(Key.DirectionCenter)
        assertEquals("Select opened the second row's topic", laterRow.page, navigator.page)
        press(Key.DirectionRight)
        press(Key.DirectionLeft)
        assertEquals(laterRow.page, navigator.page)
        oneFocused("Right then Left")
        // Left until Overview. On a television Left reaches Overview only
        // from the first topic, so focus lands on that page's row (design
        // §3), not on the row the viewer opened.
        repeat(info.topics.size) { if (navigator.page != InfoPage.Overview) press(Key.DirectionLeft) }
        assertEquals(InfoPage.Overview, navigator.page)
        val back = oneFocused("back on Overview")
        assertTrue("focus is on ${firstRow.title}, the row of the page left: $back", back.startsWith(firstRow.title))
        assertFalse("not the row opened", back.startsWith(laterRow.title))
    }

    @Test
    fun downAndUpPageALongTopicAndLandOnItsFirstAndLastGroup() {
        info = buildPlaybackInfo(longDiagnostics)
        host(fontScale = 1.3f, opening = InfoPage.Diagnostics)
        assertPages("Diagnostics")
        val (_, pages) = subPage()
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
    fun aPagedOverviewHasEveryRowReachable() {
        info = buildPlaybackInfo(longOverview)
        host()
        assertPages("Overview")
        val (_, pages) = subPage()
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
        info = buildPlaybackInfo(longOverview)
        host()
        assertPages("Overview")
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
    fun selectASecondRowThenAnImmediateDownStaysOnItsTopic() {
        host()
        val row = rows[1]
        assertTrue("premise: the second row opens a topic", row.opens)
        press(Key.DirectionDown)
        assertTrue(oneFocused("Down to ${row.title}").startsWith(row.title))
        // Select, one frame for the topic page to compose, then Down before
        // its first group has taken focus.
        compose.mainClock.autoAdvance = false
        compose.onRoot().performKeyInput { pressKey(Key.DirectionCenter) }
        compose.mainClock.advanceTimeByFrame()
        compose.onRoot().performKeyInput { pressKey(Key.DirectionDown) }
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        assertEquals("still on ${row.page}", row.page, navigator.page)
        oneFocused("Select then Down")
        val stops = compose.onAllNodes(SemanticsMatcher.keyIsDefined(SemanticsProperties.Focused) and hasAnyAncestor(hasTestTag(PANEL))).fetchSemanticsNodes()
        assertEquals(
            "the Down went to the page's first group, not past it",
            stops.minOf { it.boundsInRoot.top },
            focusedInPanel().fetchSemanticsNodes().single().boundsInRoot.top,
        )
    }

    @Test
    fun aGroupAppearingAboveTheFocusedOneLeavesFocusAlone() {
        // Before the server's status first answers, Diagnostics has no
        // Production group; the answer adds it above the page's last group.
        val before = buildPlaybackInfo(details.copy(sessionStatus = null))
        val after = buildPlaybackInfo(details)
        val beforeGroups = before.page(InfoPage.Diagnostics)!!.groups.map { it.title }
        val afterGroups = after.page(InfoPage.Diagnostics)!!.groups.map { it.title }
        val target = beforeGroups.last()!!
        val added = afterGroups.filter { it !in beforeGroups }
        assertTrue(
            "premise: a group appears above $target ($beforeGroups, then $afterGroups)",
            added.isNotEmpty() && added.all { afterGroups.indexOf(it) < afterGroups.indexOf(target) },
        )
        info = before
        host(opening = InfoPage.Diagnostics)
        assertEquals("premise: Diagnostics fits on one page", 1, subPage().second)
        var guard = 0
        while (oneFocused("Down to $target") != target && guard++ < 8) press(Key.DirectionDown)
        assertEquals(target, oneFocused("focused"))
        compose.runOnIdle { info = after }
        compose.waitForIdle()
        assertEquals("focus stayed where the viewer put it", target, oneFocused("after $added appeared"))
        // The new group is drawn above it, or the page split and it sits on
        // the sub-page before (the one focus is on stays shown).
        assertTrue(
            "$added drawn, or on another sub-page",
            added.all { compose.onAllNodes(androidx.compose.ui.test.hasContentDescription(it!!)).fetchSemanticsNodes().isNotEmpty() } || subPage().second >= 2,
        )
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
        info = buildPlaybackInfo(longDiagnostics)
        host(fontScale = 1.3f, opening = InfoPage.Diagnostics)
        assertPages("Diagnostics")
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

