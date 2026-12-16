package tv.plurx.app.player

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.toArgb
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.viewerColors

/**
 * Contract §5 and `tv-player`: the heading's title and pill row sit on a band
 * that is opaque enough for every text/pill pair to reach 4.5:1 whatever the
 * video under it, measured over pure white and pure black frames.
 */
class MarqueePlayerHeadingContrastTest {
    private fun channel(value: Int): Double {
        val c = value / 255.0
        return if (c <= 0.04045) c / 12.92 else ((c + 0.055) / 1.055).pow(2.4)
    }

    private fun luminance(color: Color): Double {
        val argb = color.toArgb()
        return 0.2126 * channel(argb shr 16 and 0xFF) + 0.7152 * channel(argb shr 8 and 0xFF) + 0.0722 * channel(argb and 0xFF)
    }

    private fun ratio(a: Color, b: Color): Double {
        val la = luminance(a)
        val lb = luminance(b)
        return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)
    }

    @Test fun headingTextAndPillsHold45To1OverWhiteAndBlackVideo() {
        val failures = mutableListOf<String>()
        for (theme in ThemeId.entries) {
            val chrome = viewerColors(theme, dark = true)
            for ((videoName, video) in listOf("white" to Color.White, "black" to Color.Black)) {
                val band = chrome.background.copy(alpha = MarqueeHeadingBandAlpha).compositeOver(video)
                val pairs = listOf(
                    "title" to chrome.text.compositeOver(band),
                    "quality pill" to chrome.text.compositeOver(band),
                    "downgraded quality pill" to chrome.text.copy(alpha = 0.6f).compositeOver(band),
                )
                for ((name, ink) in pairs) {
                    val measured = ratio(ink, band)
                    if (measured < 4.5) failures += "$theme $name over $videoName video = ${"%.2f".format(measured)}:1"
                }
                // The method badge draws its label on its own opaque raised fill.
                val badge = chrome.surfaceHigh.compositeOver(band)
                val measured = ratio(chrome.text.compositeOver(badge), badge)
                if (measured < 4.5) failures += "$theme method badge over $videoName video = ${"%.2f".format(measured)}:1"
            }
        }
        assertTrue("Heading pairs under 4.5:1:\n" + failures.joinToString("\n"), failures.isEmpty())
    }
}
