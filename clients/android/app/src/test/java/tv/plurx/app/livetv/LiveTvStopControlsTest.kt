package tv.plurx.app.livetv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Stopping and leaving Live TV are basic controls, not the last More items. */
class LiveTvStopControlsTest {
    private val screen = java.io.File("src/main/java/tv/plurx/app/livetv/LiveTvScreen.kt").readText()

    private fun body(name: String): String {
        val start = screen.indexOf("private fun $name(")
        val end = screen.indexOf("\n@Composable", start + 1).let { if (it < 0) screen.length else it }
        return screen.substring(start, end)
    }

    @Test
    fun theWideBrowserLeadsWithLeaveAndStop() {
        val wide = body("WideLiveTvBrowser")
        val leave = wide.indexOf("Text(\"‹ Leave\"")
        val stop = wide.indexOf("Text(\"■ Stop\"")
        val firstTab = wide.indexOf("LiveTvSegment(\"On now\"")
        assertTrue(leave in 0 until firstTab)
        assertTrue(stop in leave until firstTab)
        assertEquals(-1, wide.indexOf("DropdownMenuItem(text = { Text(\"Stop\") }"))
        assertEquals(-1, wide.indexOf("Text(\"Leave Live TV\")"))
    }

    @Test
    fun fullScreenControlsShowStopBesidePause() {
        val overlay = body("LiveTvOverlay")
        val pause = overlay.indexOf("Text(if (paused) \"Play live\" else \"Pause\", color = Color.White)")
        val stop = overlay.indexOf("Text(\"Stop\", color = Color.White)")
        val more = overlay.indexOf("Text(\"More\", color = Color.White)")
        assertTrue(pause in 0 until stop)
        assertTrue(stop < more)
        assertEquals(-1, overlay.indexOf("text = { Text(\"Stop\") }"))
    }
}
