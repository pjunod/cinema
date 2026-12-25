package tv.plurx.app.ui.theme

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.components.MarqueeFocusEdge
import tv.plurx.app.ui.components.MarqueeFocusWhite

/**
 * Contract §2: every Marquee text-on-surface pair the Android client draws,
 * measured with the WCAG 2.2 formula, in dark and light. Body text needs
 * 4.5:1; large text (24 px and up, here titles and TV tab labels) 3:1, but
 * every pair below is held to 4.5:1 because the same roles also carry body
 * text somewhere.
 */
class MarqueeContrastTest {
    private fun channel(value: Int): Double {
        val c = value / 255.0
        return if (c <= 0.04045) c / 12.92 else ((c + 0.055) / 1.055).pow(2.4)
    }

    private fun luminance(color: Color): Double {
        val argb = color.toArgb()
        return 0.2126 * channel(argb shr 16 and 0xFF) +
            0.7152 * channel(argb shr 8 and 0xFF) +
            0.0722 * channel(argb and 0xFF)
    }

    private fun ratio(a: Color, b: Color): Double {
        val la = luminance(a)
        val lb = luminance(b)
        return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)
    }

    private fun hex(color: Color) = "#%06X".format(color.toArgb() and 0xFFFFFF)

    private fun pairs(colors: ViewerColors): List<Triple<String, Color, Color>> = buildList {
        val grounds = listOf("bg" to colors.background, "surface" to colors.surface, "raised" to colors.surfaceHigh)
        val inks = listOf(
            "text" to colors.text, "text-2" to colors.muted, "accent-text" to colors.accent,
            "ok" to colors.good, "warn" to colors.warning, "danger" to colors.bad, "info" to colors.info,
        )
        for ((groundName, ground) in grounds) for ((inkName, ink) in inks) add(Triple("$inkName on $groundName", ink, ground))
        add(Triple("on-accent on accent", colors.onAccent, colors.accentFill))
        // TV focus is a white fill with near-black ink in both modes (MarqueeFocusColorTest pins the colours).
        add(Triple("focused label (edge ink on white fill)", MarqueeFocusEdge, MarqueeFocusWhite))
    }

    private fun assertPasses(mode: String, colors: ViewerColors, extra: List<Triple<String, Color, Color>> = emptyList()) {
        val failures = (pairs(colors) + extra).mapNotNull { (name, ink, ground) ->
            val measured = ratio(ink, ground)
            if (measured < 4.5) "$mode $name: ${hex(ink)} on ${hex(ground)} = ${"%.2f".format(measured)}:1" else null
        }
        assertTrue("Marquee pairs under 4.5:1:\n" + failures.joinToString("\n"), failures.isEmpty())
    }

    @Test fun darkPairsPass() = assertPasses("dark", viewerColors(ThemeId.Marquee, dark = true))

    @Test fun lightPairsPass() = assertPasses("light", viewerColors(ThemeId.Marquee, dark = false))

    @Test fun playerChromeOnItsBlackScrimPasses() {
        // The player draws on video black whatever the room setting, so it
        // reads the dark palette: badges and pills on the scrim and on raised.
        val video = Color(0xFF000000)
        val chrome = viewerColors(ThemeId.Marquee, dark = true)
        val extra = listOf("text" to chrome.text, "text-2" to chrome.muted, "ok" to chrome.good, "info" to chrome.info, "warn" to chrome.warning)
            .map { (name, ink) -> Triple("$name on video", ink, video) }
        assertPasses("player", chrome, extra)
    }

    @Test fun marqueeUsesTheContractValues() {
        val dark = viewerColors(ThemeId.Marquee, dark = true)
        val light = viewerColors(ThemeId.Marquee, dark = false)
        val expected = mapOf(
            "dark bg" to (dark.background to 0x0E0F13), "dark accent" to (dark.accentFill to 0xE8B04A),
            "dark on-accent" to (dark.onAccent to 0x16181D), "dark accent-text" to (dark.accent to 0xE8B04A),
            "light bg" to (light.background to 0xF7F8FA), "light accent" to (light.accentFill to 0xE0A12E),
            "light on-accent" to (light.onAccent to 0x16181D), "light accent-text" to (light.accent to 0x7A4F00),
        )
        expected.forEach { (name, pair) -> assertTrue(name, (pair.first.toArgb() and 0xFFFFFF) == pair.second) }
    }

    @Test fun fadedAndFilledTextPasses() {
        for (dark in listOf(true, false)) {
            val colors = viewerColors(ThemeId.Marquee, dark)
            assertTrue(colors.isMarquee)
            assertPasses("dark=$dark", colors, listOf(Triple("label on an accent badge", colors.accentBadgeInk, colors.accentFill)))
        }
        for (theme in ThemeId.entries - ThemeId.Marquee) for (dark in listOf(true, false)) {
            val colors = viewerColors(theme, dark)
            assertTrue("$theme $dark is not Marquee", !colors.isMarquee)
            assertTrue("$theme $dark keeps white badge ink", colors.accentBadgeInk == Color.White)
        }
    }

    @Test fun informationIsBlueInEveryPalette() {
        // Transcode and Direct Stream use this role; a red or amber accent there reads as a fault.
        for (theme in ThemeId.entries) for (dark in listOf(true, false)) {
            val info = viewerColors(theme, dark).info
            assertTrue("$theme $dark info ${hex(info)}", info.blue > info.red && info.blue > info.green)
        }
        // The player's badge and Playback info draw it on the dark palette.
        for (theme in ThemeId.entries) {
            val chrome = viewerColors(theme, dark = true)
            for (ground in listOf(chrome.background, chrome.surface, chrome.surfaceHigh)) {
                assertTrue("$theme info on ${hex(ground)}", ratio(chrome.info, ground) >= 4.5)
            }
        }
    }

    @Test fun otherPalettesKeepTheirAccentAndInk() {
        // The on-accent field must not move any existing palette: one accent
        // for fill and text, white ink, except Meridian dark's existing ink.
        for (theme in ThemeId.entries - ThemeId.Marquee) for (dark in listOf(true, false)) {
            val colors = viewerColors(theme, dark)
            assertTrue("$theme $dark fill", colors.accentFill == colors.accent)
            val ink = if (theme == ThemeId.Meridian && dark) Color(0xFF171205) else Color.White
            assertTrue("$theme $dark ink", colors.onAccent == ink)
            assertTrue("$theme $dark Material primary", colors.materialPrimary == colors.accentFill && colors.onMaterialPrimary == colors.onAccent)
        }
    }
}
