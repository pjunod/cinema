package tv.plurx.app.remote

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class RemoteLayoutTest {
    @Test fun shortWindowsGetTheOneViewRemote() {
        // A clamshell's cover screen either way up, half a phone's split screen.
        for ((width, height) in listOf(462 to 393, 393 to 462, 411 to 420, 480 to 360)) {
            assertEquals("$width x $height", RemoteLayout.Short, remoteLayout(width.dp, height.dp))
        }
    }

    @Test fun everyOtherWindowKeepsTheColumn() {
        // A phone, a clamshell open, a phone on its side, a book foldable open, a narrow short window.
        for ((width, height) in listOf(411 to 891, 408 to 997, 915 to 412, 852 to 883, 340 to 400, 462 to 481)) {
            assertEquals("$width x $height", RemoteLayout.Tall, remoteLayout(width.dp, height.dp))
        }
    }

    @Test fun camerasAtTheSideCanLeaveTooLittleForTheOneView() {
        assertEquals(RemoteLayout.Short, remoteLayout(462.dp, 393.dp, sideInsets = 56.dp))
        assertEquals(RemoteLayout.Tall, remoteLayout(393.dp, 462.dp, sideInsets = 56.dp))
    }

    @Test fun theCoverScreenGetsTheApprovedSizes() {
        // 462 x 393 less 16 dp margins, a 48 dp heading and the status line.
        val metrics = remotePadMetrics(430.dp, 280.dp)
        assertEquals(RemotePadMetrics(208.dp, 56.dp, 76.dp, 56.dp), metrics)
        assertEquals(RemoteFullPad, metrics)
    }

    @Test fun aCameraInsetSmallsTheGridBeforeThePad() {
        val metrics = remotePadMetrics(374.dp, 280.dp)
        assertEquals(48.dp, metrics.button)
        assertEquals(198.dp, metrics.pad)
        assertTrue(metrics.pad + RemoteBodyGap + metrics.gridWidth <= 374.dp)
    }

    @Test fun aShortBodyShrinksThePadButNotItsTargets() {
        val metrics = remotePadMetrics(430.dp, 170.dp)
        assertEquals(170.dp, metrics.pad)
        assertEquals(48.dp, metrics.arrow)
        assertTrue(metrics.arrow * 2 + metrics.select <= metrics.pad)
        val least = remotePadMetrics(430.dp, 40.dp)
        assertEquals(RemotePadMin, least.pad)
        assertTrue(least.arrow * 2 + least.select <= least.pad)
    }

    @Test fun everyShortWidthFitsPadAndGrid() {
        var width = RemoteShortMinWidth - 32.dp
        while (width <= 600.dp) {
            val metrics = remotePadMetrics(width, 300.dp)
            assertTrue("$width", metrics.pad + RemoteBodyGap + metrics.gridWidth <= width)
            width += 1.dp
        }
    }

    @Test fun whatStandsInForThePad() {
        assertEquals(RemotePanel.Control, remotePanel(controlling = false, tracksOpen = true, textWanted = true))
        assertEquals(RemotePanel.Tracks, remotePanel(controlling = true, tracksOpen = true, textWanted = true))
        assertEquals(RemotePanel.Text, remotePanel(controlling = true, tracksOpen = false, textWanted = true))
        assertEquals(RemotePanel.Pad, remotePanel(controlling = true, tracksOpen = false, textWanted = false))
    }
}
