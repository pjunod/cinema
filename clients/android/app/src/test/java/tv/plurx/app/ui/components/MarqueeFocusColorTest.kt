package tv.plurx.app.ui.components

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.viewerColors

/** Contract §5, "TV focus": white in both modes, never amber, and visible on either surface. */
class MarqueeFocusColorTest {
    private fun channel(value: Int): Double {
        val c = value / 255.0
        return if (c <= 0.04045) c / 12.92 else ((c + 0.055) / 1.055).pow(2.4)
    }

    private fun luminance(color: Color): Double {
        val argb = color.toArgb()
        return 0.2126 * channel(argb shr 16 and 0xFF) + 0.7152 * channel(argb shr 8 and 0xFF) + 0.0722 * channel(argb and 0xFF)
    }

    private fun ratio(a: Color, b: Color): Double = (max(luminance(a), luminance(b)) + 0.05) / (min(luminance(a), luminance(b)) + 0.05)

    @Test fun focusIsWhiteAndItsLabelReads() {
        assertEquals(Color.White, MarqueeFocusWhite)
        assertTrue(ratio(MarqueeFocusEdge, MarqueeFocusWhite) >= 4.5)
        for (dark in listOf(true, false)) {
            val colors = viewerColors(ThemeId.Marquee, dark)
            assertTrue("focus is not the accent", MarqueeFocusWhite != colors.accentFill && MarqueeFocusWhite != colors.accent)
            // The white ring reads against the dark background; the dark edge against the light one.
            val ground = colors.background
            assertTrue("dark=$dark", max(ratio(MarqueeFocusWhite, ground), ratio(MarqueeFocusEdge, ground)) >= 3.0)
        }
    }
}
