package tv.plurx.app.player

import android.media.AudioDeviceInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.CloseBehaviour

class ListeningModeTest {
    @Test fun closingStopsUnlessTheViewerChoseOtherwise() {
        OutputKind.entries.forEach { assertFalse(listenOnClose(CloseBehaviour.Stop, it)) }
        assertTrue(listenOnClose(CloseBehaviour.Headphones, OutputKind.Headphones))
        assertFalse("no headphones: stop as before", listenOnClose(CloseBehaviour.Headphones, OutputKind.Speaker))
        assertFalse(listenOnClose(CloseBehaviour.Headphones, OutputKind.Other))
        OutputKind.entries.forEach { assertTrue(listenOnClose(CloseBehaviour.Always, it)) }
        assertEquals(CloseBehaviour.Stop, CloseBehaviour.fromStorage(null))
    }

    @Test fun anAskedListenOutlivesClosingAndOpening() {
        assertEquals(ListenReason.Asked, listenAfterClose(ListenReason.Asked, CloseBehaviour.Stop, OutputKind.Speaker))
        assertEquals(ListenReason.Asked, listenAfterOpen(ListenReason.Asked))
    }

    @Test fun openingEndsTheListenAClosingBegan() {
        val closed = listenAfterClose(null, CloseBehaviour.Always, OutputKind.Speaker)
        assertEquals(ListenReason.Closed, closed)
        assertNull(listenAfterOpen(closed))
        assertNull(listenAfterClose(null, CloseBehaviour.Stop, OutputKind.Headphones))
    }

    @Test fun aTentOpensBedsideOnlyWhenRememberedAndLeavingEndsOnlyWhatItOpened() {
        assertNull(bedsideAfterPosture(null, propped = true, remembered = false))
        assertEquals(BedsideReason.Auto, bedsideAfterPosture(null, propped = true, remembered = true))
        assertNull(bedsideAfterPosture(BedsideReason.Auto, propped = false, remembered = true))
        assertEquals(BedsideReason.Manual, bedsideAfterPosture(BedsideReason.Manual, propped = false, remembered = true))
    }

    @Test fun headphonesAreToldApartWhereTheirTypeAllows() {
        listOf(AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_USB_HEADSET,
            AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, AudioDeviceInfo.TYPE_BLE_HEADSET, AudioDeviceInfo.TYPE_HEARING_AID,
        ).forEach { assertEquals(OutputKind.Headphones, outputKind(it)) }
        assertEquals(OutputKind.Speaker, outputKind(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER))
        listOf(AudioDeviceInfo.TYPE_BLE_SPEAKER, AudioDeviceInfo.TYPE_HDMI, AudioDeviceInfo.TYPE_AUX_LINE, AudioDeviceInfo.TYPE_BUS)
            .forEach { assertEquals(OutputKind.Other, outputKind(it)) }
    }

    @Test fun theRouteIsItsFirstDeviceOrTheMostSpecificConnected() {
        assertEquals(OutputKind.Speaker, mediaOutput(listOf(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, AudioDeviceInfo.TYPE_BLUETOOTH_A2DP), exact = true))
        assertEquals(OutputKind.Headphones, mediaOutput(listOf(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, AudioDeviceInfo.TYPE_WIRED_HEADPHONES), exact = false))
        assertEquals(OutputKind.Other, mediaOutput(listOf(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, AudioDeviceInfo.TYPE_BLE_SPEAKER), exact = false))
        assertEquals(OutputKind.Speaker, mediaOutput(emptyList(), exact = true))
        assertEquals("on the phone's speaker", outputPhrase(OutputKind.Speaker))
        assertEquals("in your headphones", outputPhrase(OutputKind.Headphones))
    }

    @Test fun foldOptionsAppearOnlyOnAFoldableAndNeverInADock() {
        assertEquals(emptyList<NightOption>(), nightOptions(hinge = false, coverWindow = true, docked = false))
        assertEquals(listOf(NightOption.Listen), nightOptions(hinge = true, coverWindow = false, docked = false))
        assertEquals(listOf(NightOption.Listen, NightOption.Bedside), nightOptions(true, coverWindow = true, docked = false))
        assertEquals(emptyList<NightOption>(), nightOptions(true, false, docked = true))
    }

    // The Razr's cover screen docks its transport, so it never hides: the
    // offer lives in it, not over the picture, propped or not.
    @Test fun nightOptionsGiveUpWidthDownToTheirTargets() {
        assertEquals(androidx.compose.ui.unit.Dp(64f), nightOptionSlot(androidx.compose.ui.unit.Dp(430f)))
        assertEquals(androidx.compose.ui.unit.Dp(56f), nightOptionSlot(androidx.compose.ui.unit.Dp(392f)))
        assertEquals(androidx.compose.ui.unit.Dp(48f), nightOptionSlot(androidx.compose.ui.unit.Dp(376f)))
        // Under 376 dp the buttons leave out their ±30 s skips, which frees the options' full width again.
        assertEquals(androidx.compose.ui.unit.Dp(64f), nightOptionSlot(androidx.compose.ui.unit.Dp(375f)))
        assertEquals(androidx.compose.ui.unit.Dp(64f), nightOptionSlot(androidx.compose.ui.unit.Dp(300f)))
    }

    @Test fun theTransportLeavesOutItsThirtySecondSkipsOnlyWhereTheyCannotFit() {
        val dp = { v: Float -> androidx.compose.ui.unit.Dp(v) }
        assertEquals(dp(280f), transportButtonsWidth(1f))
        assertEquals(dp(168f), transportButtonsWidth(1f, compact = true))
        assertFalse(transportCompact(dp(376f), sides = 2))
        assertTrue(transportCompact(dp(375f), sides = 2))
        assertFalse(transportCompact(dp(280f), sides = 0))
        assertTrue(transportCompact(dp(279f), sides = 0))
        // A compact row with both options still fits the narrowest phone width.
        assertTrue(transportButtonsWidth(1f, compact = true) + nightOptionSlot(dp(296f)) * 2 <= dp(296f))
    }

    @Test fun bedsideFromTheTransportIsRememberedOnlyWhenPropped() {
        val remembered = mutableListOf<Boolean>()
        try {
            nightPlayerOptions(listOf(NightOption.Bedside), propped = true) { remembered += it }.single().onClick()
            assertEquals(BedsideReason.Manual, PlaybackCarry.bedside)
            assertEquals(listOf(true), remembered)
            PlaybackCarry.bedside = null
            nightPlayerOptions(listOf(NightOption.Bedside), propped = false) { remembered += it }.single().onClick()
            assertEquals(BedsideReason.Manual, PlaybackCarry.bedside)
            assertEquals("unpropped, the memory is untouched", listOf(true), remembered)
        } finally {
            PlaybackCarry.bedside = null
        }
    }

    @Test fun aTimerSetOnTheCoverEntersBedside() {
        assertTrue(bedsideAfterTimer(SleepChoice.Minutes30, hinge = true, coverWindow = true, listening = false))
        assertFalse(bedsideAfterTimer(SleepChoice.Off, true, true, false))
        assertFalse(bedsideAfterTimer(SleepChoice.Minutes30, true, coverWindow = false, listening = false))
        assertFalse(bedsideAfterTimer(SleepChoice.Minutes30, true, true, listening = true))
        assertFalse(bedsideAfterTimer(SleepChoice.Minutes30, hinge = false, coverWindow = true, listening = false))
    }

    @Test fun bedsideDimsOverTheTimersLastTenMinutesAndMovesALittle() {
        assertEquals(0.5f, bedsideScrimAlpha(null))
        assertEquals(0.5f, bedsideScrimAlpha(BedsideDimMs))
        assertEquals(0.675f, bedsideScrimAlpha(BedsideDimMs / 2), 0.001f)
        assertEquals(0.85f, bedsideScrimAlpha(0), 0.001f)
        val shifts = (0 until 8).map { burnInShift(it * BurnInStepMs) }
        assertEquals("eight places in a loop", 8, shifts.toSet().size)
        assertTrue(shifts.all { (x, y) -> x in -4..4 && y in -4..4 })
        assertEquals(burnInShift(0), burnInShift(8 * BurnInStepMs))
        assertEquals(burnInShift(0), burnInShift(BurnInStepMs - 1))
    }

    @Test fun timeLeftReadsInMinutes() {
        assertEquals("29 min left", timeLeftLabel(0, 29 * 60_000L))
        assertEquals("1 min left", timeLeftLabel(0, 60_000))
        assertEquals("29 s left", timeLeftLabel(30_000, 59_999))
        assertNull(timeLeftLabel(0, 0))
    }

    @Test fun thePhoneIsSeenOpenByItsHingeWhereThereIsOne() {
        assertTrue(seenOpen(foldInWindow = true, sensor = true, angle = 180f))
        assertFalse("a stale fold, the hinge shut", seenOpen(foldInWindow = true, sensor = true, angle = 0f))
        assertFalse("no reading yet", seenOpen(foldInWindow = true, sensor = true, angle = null))
        assertTrue("no sensor: the window decides", seenOpen(foldInWindow = true, sensor = false, angle = null))
        assertFalse("the cover screen", seenOpen(foldInWindow = false, sensor = true, angle = 180f))
    }
}
