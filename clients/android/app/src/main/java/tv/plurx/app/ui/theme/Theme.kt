package tv.plurx.app.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId

data class ViewerColors(
    val background: Color,
    val surface: Color,
    val surfaceHigh: Color,
    val outline: Color,
    val text: Color,
    val muted: Color,
    val accent: Color,
    val accentSecondary: Color,
    val good: Color,
    val warning: Color,
    val bad: Color,
    /**
     * Informational status: Direct Stream, Transcode and changed values. Every
     * palette names its own blue; the accent can be red or amber and would
     * read as a fault.
     */
    val info: Color,
    /**
     * The accent as a fill (Material `primary`) and the ink drawn on it.
     * [accent] stays the accent used as text, an outline or a progress mark.
     * Every palette but Marquee keeps one accent for both, with white ink,
     * except Meridian dark, whose ink was already dark; hard-coded white on
     * gold is the contrast trap the Meridian plan named.
     */
    val accentFill: Color = accent,
    val onAccent: Color = Color.White,
) {
    /**
     * Marquee holds every text pair at 4.5:1 (contract §2). Shared screens ask
     * this before fading text or washing a badge in its own colour, so the
     * stronger treatment never reaches another palette.
     */
    val isMarquee: Boolean get() = this == MarqueeDark || this == MarqueeLight

    /**
     * Material writes text and outlined buttons in `primary` as well as filling
     * with it. Marquee's light gold is too pale to be text, so there it is the
     * accent-text colour; TvButton asks for the gold fill by name.
     */
    val materialPrimary: Color get() = if (this == MarqueeLight) accent else accentFill
    val onMaterialPrimary: Color get() = if (this == MarqueeLight) Color.White else onAccent

    /** Ink on a solid [accentFill] badge or button: white, except on Marquee's gold. */
    val accentBadgeInk: Color get() = if (isMarquee) onAccent else Color.White
}

private val ClassicDark = ViewerColors(
    background = Color(0xFF0E0F13), surface = Color(0xFF171922),
    surfaceHigh = Color(0xFF1E2230), outline = Color(0xFF2A2F3E),
    text = Color(0xFFE8EAF0), muted = Color(0xFF9AA2B4),
    accent = Color(0xFF6EA8FE), accentSecondary = Color(0xFF8B7CF6),
    good = Color(0xFF4ADE80), warning = Color(0xFFFBBF24), bad = Color(0xFFF87171),
    info = Color(0xFF6EA8FE),
)

private val ClassicLight = ViewerColors(
    background = Color(0xFFF6F7F9), surface = Color.White,
    surfaceHigh = Color(0xFFEEF1F6), outline = Color(0xFFDDE2EA),
    text = Color(0xFF1A1D24), muted = Color(0xFF5B6472),
    accent = Color(0xFF2F6FE0), accentSecondary = Color(0xFF6D5BD0),
    good = Color(0xFF1A9D5A), warning = Color(0xFFB45309), bad = Color(0xFFD64550),
    info = Color(0xFF2F6FE0),
)

private val TerminalDark = ViewerColors(
    background = Color(0xFF050705), surface = Color(0xFF0B100B),
    surfaceHigh = Color(0xFF111A12), outline = Color(0xFF1E3020),
    text = Color(0xFFC9E8C0), muted = Color(0xFF7A9670),
    accent = Color(0xFF3FE170), accentSecondary = Color(0xFF2AA858),
    good = Color(0xFF3FE170), warning = Color(0xFFD9C25A), bad = Color(0xFFFF7066),
    info = Color(0xFF6CA8F0),
)

private val TerminalLight = ViewerColors(
    background = Color(0xFFEEE8D5), surface = Color(0xFFFDF6E3),
    surfaceHigh = Color(0xFFE6DFC8), outline = Color(0xFFD5CDB4),
    text = Color(0xFF073642), muted = Color(0xFF657B83),
    accent = Color(0xFF6E7F00), accentSecondary = Color(0xFF268BD2),
    good = Color(0xFF859900), warning = Color(0xFFB58900), bad = Color(0xFFDC322F),
    info = Color(0xFF1D5FBF),
)

private val NoirrDark = ViewerColors(
    background = Color(0xFF0A0A0C), surface = Color(0xFF101014),
    surfaceHigh = Color(0xFF16161B), outline = Color(0xFF29292E),
    text = Color(0xFFEDEDEF), muted = Color(0xFF9A9AA3),
    accent = Color(0xFFE5484D), accentSecondary = Color(0xFF8E1C22),
    good = Color(0xFF5FB582), warning = Color(0xFFD9A05B), bad = Color(0xFFFF7A66),
    info = Color(0xFF6CA8F0),
)

private val NoirrLight = ViewerColors(
    background = Color(0xFFF2EFE8), surface = Color(0xFFFAF8F2),
    surfaceHigh = Color.White, outline = Color(0xFFDEDAD2),
    text = Color(0xFF1A1A1E), muted = Color(0xFF5D5C63),
    accent = Color(0xFFC2343A), accentSecondary = Color(0xFF8E1C22),
    good = Color(0xFF35855C), warning = Color(0xFFA3742B), bad = Color(0xFFC96442),
    info = Color(0xFF1D5FBF),
)

private val MeridianDark = ViewerColors(
    background = Color(0xFF141416), surface = Color(0xFF1E1E21),
    surfaceHigh = Color(0xFF29292D), outline = Color(0xFFAAAAB2),
    text = Color(0xFFF5F5F6), muted = Color(0xFFAAAAB2),
    accent = Color(0xFFE5A00D), accentSecondary = Color(0xFFE5A00D),
    good = Color(0xFF52B788), warning = Color(0xFFF2C14E), bad = Color(0xFFEE7168),
    info = Color(0xFF6CA8F0),
    onAccent = Color(0xFF171205),
)
private val MeridianLight = ViewerColors(
    background = Color(0xFFF5F4F1), surface = Color.White,
    surfaceHigh = Color(0xFFEAE8E3), outline = Color(0xFF606068),
    text = Color(0xFF202024), muted = Color(0xFF606068),
    accent = Color(0xFF805600), accentSecondary = Color(0xFF805600),
    good = Color(0xFF246B49), warning = Color(0xFF805600), bad = Color(0xFFBD332D),
    info = Color(0xFF1D5FBF),
)

/*
 * Marquee — docs/clients/MARQUEE-DESIGN-CONTRACT.md §2, Cinema rows. Role map:
 * bg → background, surface → surface, raised → surfaceHigh, border → outline,
 * text → text, text-2 → muted, accent-text → accent, accent → accentFill,
 * on-accent → onAccent, ok/warn/danger/info → good/warning/bad/info.
 * text-3 has no slot here; its nearest role is text-2 (muted), so section
 * labels use muted. accentSecondary has no Marquee role and takes accent-text.
 * MarqueeContrastTest measures every text pair these values produce.
 */
internal val MarqueeDark = ViewerColors(
    background = Color(0xFF0E0F13), surface = Color(0xFF16181D),
    surfaceHigh = Color(0xFF1F2128), outline = Color(0xFF2D3039),
    text = Color(0xFFEEEFF2), muted = Color(0xFFB0B3BC),
    accent = Color(0xFFE8B04A), accentSecondary = Color(0xFFE8B04A),
    good = Color(0xFF4CC38A), warning = Color(0xFFF0B429), bad = Color(0xFFF2766B),
    accentFill = Color(0xFFE8B04A), onAccent = Color(0xFF16181D), info = Color(0xFF6CA8F0),
)
internal val MarqueeLight = ViewerColors(
    background = Color(0xFFF7F8FA), surface = Color(0xFFFFFFFF),
    surfaceHigh = Color(0xFFECEEF2), outline = Color(0xFFDCDFE5),
    text = Color(0xFF1B1D23), muted = Color(0xFF555A66),
    accent = Color(0xFF7A4F00), accentSecondary = Color(0xFF7A4F00),
    good = Color(0xFF18794E), warning = Color(0xFF8A5A00), bad = Color(0xFFC5312A),
    accentFill = Color(0xFFE0A12E), onAccent = Color(0xFF16181D), info = Color(0xFF1D5FBF),
)

internal fun viewerColors(theme: ThemeId, dark: Boolean): ViewerColors = when (theme) {
    ThemeId.Classic -> if (dark) ClassicDark else ClassicLight
    ThemeId.Terminal -> if (dark) TerminalDark else TerminalLight
    ThemeId.Noirr -> if (dark) NoirrDark else NoirrLight
    ThemeId.Meridian -> if (dark) MeridianDark else MeridianLight
    ThemeId.Marquee -> if (dark) MarqueeDark else MarqueeLight
}

private val LocalViewerColors = staticCompositionLocalOf { NoirrDark }
private val LocalVideoChromeColors = staticCompositionLocalOf { NoirrDark }

val Bg: Color
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current.background
val Surface: Color
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current.surface
val SurfaceHi: Color
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current.surfaceHigh
val Accent: Color
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current.accent
val OnBg: Color
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current.text
val Muted: Color
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current.muted
val Outline: Color
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current.outline
/** A caution: a fallback or a dropped layer that should be seen, not hidden. */
val Warning: Color
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current.warning
/** The whole current palette, for chrome that needs a role the getters above do not name. */
val Palette: ViewerColors
    @Composable @ReadOnlyComposable get() = LocalViewerColors.current
/**
 * The current theme's dark palette. Player chrome always sits on a black
 * scrim, so its status colours come from dark mode whatever the room setting.
 */
val VideoChrome: ViewerColors
    @Composable @ReadOnlyComposable get() = LocalVideoChromeColors.current

/** For controls that lie over a picture: the same roles, from the theme's dark palette whatever the room setting. */
@Composable
internal fun OverPicture(content: @Composable () -> Unit) =
    androidx.compose.runtime.CompositionLocalProvider(LocalViewerColors provides VideoChrome, content = content)

private fun typography(theme: ThemeId): Typography {
    val family = if (theme == ThemeId.Terminal) FontFamily.Monospace else FontFamily.SansSerif
    return Typography(
        headlineMedium = TextStyle(fontFamily = family, fontWeight = FontWeight.Bold, fontSize = 26.sp),
        titleLarge = TextStyle(fontFamily = family, fontWeight = FontWeight.Bold, fontSize = 22.sp),
        titleMedium = TextStyle(fontFamily = family, fontWeight = FontWeight.SemiBold, fontSize = 17.sp),
        bodyLarge = TextStyle(fontFamily = family, fontSize = 16.sp),
        bodyMedium = TextStyle(fontFamily = family, fontSize = 14.sp, lineHeight = 21.sp),
        labelLarge = TextStyle(fontFamily = family, fontWeight = FontWeight.SemiBold, fontSize = 14.sp),
        labelMedium = TextStyle(fontFamily = family, fontSize = 12.sp),
    )
}

@Composable
fun PlurxTheme(
    theme: ThemeId = ThemeId.Classic,
    appearance: Appearance = Appearance.System,
    content: @Composable () -> Unit,
) {
    val dark = when (appearance) {
        Appearance.System -> isSystemInDarkTheme()
        Appearance.Light -> false
        Appearance.Dark -> true
    }
    val colors = viewerColors(theme, dark)
    val scheme = if (dark) {
        darkColorScheme(
            primary = colors.materialPrimary, onPrimary = colors.onMaterialPrimary,
            secondary = colors.accentSecondary, secondaryContainer = colors.text, onSecondaryContainer = colors.background, background = colors.background,
            onBackground = colors.text, surface = colors.surface, onSurface = colors.text,
            surfaceVariant = colors.surfaceHigh, onSurfaceVariant = colors.muted,
            outline = colors.outline, error = colors.bad,
        )
    } else {
        lightColorScheme(
            primary = colors.materialPrimary, onPrimary = colors.onMaterialPrimary,
            secondary = colors.accentSecondary, secondaryContainer = colors.text, onSecondaryContainer = colors.background, background = colors.background,
            onBackground = colors.text, surface = colors.surface, onSurface = colors.text,
            surfaceVariant = colors.surfaceHigh, onSurfaceVariant = colors.muted,
            outline = colors.outline, error = colors.bad,
        )
    }
    val radius = if (theme == ThemeId.Terminal) 0.dp else if (theme == ThemeId.Noirr) 10.dp else 12.dp
    androidx.compose.runtime.CompositionLocalProvider(LocalViewerColors provides colors, LocalVideoChromeColors provides viewerColors(theme, dark = true)) {
        MaterialTheme(
            colorScheme = scheme,
            typography = typography(theme),
            shapes = Shapes(
                extraSmall = RoundedCornerShape(radius), small = RoundedCornerShape(radius),
                medium = RoundedCornerShape(radius), large = RoundedCornerShape(radius),
                extraLarge = RoundedCornerShape(radius),
            ),
            content = content,
        )
    }
}
