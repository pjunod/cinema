package tv.plurx.app.ui

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.unit.dp
import tv.plurx.app.player.TrackMenuHeading
import tv.plurx.app.player.TrackMenuSheet
import tv.plurx.app.data.Item
import tv.plurx.app.ui.components.FactState
import tv.plurx.app.ui.components.MediaFact
import tv.plurx.app.ui.components.PosterCard
import tv.plurx.app.ui.components.MediaFactChip
import tv.plurx.app.ui.components.MediaFactKind
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.AudioStream
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.SubtitleStream
import tv.plurx.app.data.Tag
import tv.plurx.app.data.ThemeId
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.TrackRow
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvOutlinedButton
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.components.audioStreamLabel
import tv.plurx.app.ui.components.subtitleStreamLabel
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * Audio and subtitle choices are drawn in the room's own text colour, so they
 * read in every theme, light and dark: the detail page's lists on the page,
 * the media chips above them, and the player's track menu (its own panel,
 * headings and selected row). In light mode the lists
 * were near-white on a near-white page.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w411dp-h891dp-port-xxhdpi")
class TrackListContrastTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val audio = AudioStream(index = 1, codec = "eac3", channels = 6, language = "eng", title = "Surround")
    private val subtitle = SubtitleStream(index = 3, codec = "subrip", language = "spa", title = "Spanish")
    private val file = MediaFileDto(id = 7, filename = "film.mkv", audio_streams = listOf(audio), subtitle_streams = listOf(subtitle))

    private data class Case(val theme: ThemeId, val dark: Boolean)

    private var shown by mutableStateOf<Case?>(null)

    private fun show(case: Case, content: @Composable () -> Unit) {
        if (shown == null) {
            shown = case
            compose.setContent { shown?.let { key(it) { PlurxTheme(it.theme, if (it.dark) Appearance.Dark else Appearance.Light) { content() } } } }
        } else shown = case
        compose.waitForIdle()
    }

    /**
     * WCAG contrast of the strongest ink in [node] against the ground drawn
     * just outside its top-left corner, read from the same frame.
     */
    private fun assertReadable(case: Case, what: String, node: androidx.compose.ui.semantics.SemanticsNode) {
        val root = compose.activity.window.decorView
        val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
        root.draw(android.graphics.Canvas(image))
        val box = node.boundsInRoot
        val back = Color(image.getPixel((box.left.toInt() - 3).coerceAtLeast(0), (box.top.toInt() - 3).coerceAtLeast(0))).luminance()
        var best = 1f
        for (x in box.left.toInt().coerceAtLeast(0) until box.right.toInt().coerceAtMost(image.width))
            for (y in box.top.toInt().coerceAtLeast(0) until box.bottom.toInt().coerceAtMost(image.height)) {
                val ink = Color(image.getPixel(x, y)).luminance()
                best = maxOf(best, (maxOf(ink, back) + 0.05f) / (minOf(ink, back) + 0.05f))
            }
        assertTrue("$case: \"$what\" has contrast $best against its ground", best >= 4.5f)
    }

    private fun assertTextReadable(case: Case, label: String) =
        assertReadable(case, label, compose.onNodeWithText(label, substring = true, useUnmergedTree = true).fetchSemanticsNode())

    @Test
    fun theDetailPagesTrackListsReadInEveryTheme() {
        for (theme in ThemeId.entries) for (dark in listOf(false, true)) {
            val case = Case(theme, dark)
            show(case) {
                Box(Modifier.fillMaxSize().background(Bg)) {
                    Column { TrackFactsSection(file, enabled = true, tracks = PreplayTracks(), subtitleNotice = null, onTracks = {}) }
                }
            }
            compose.onNodeWithText("Audio ·", substring = true).performClick()
            compose.onNodeWithText("Subtitles ·", substring = true).performClick()
            compose.waitForIdle()
            assertTextReadable(case, audioStreamLabel(audio))
            assertTextReadable(case, subtitleStreamLabel(subtitle))
        }
    }

    @Test
    fun theDetailPagesMediaChipsReadInEveryTheme() {
        val facts = listOf(
            MediaFact(MediaFactKind.Resolution, "4K"), MediaFact(MediaFactKind.Video, "HEVC"),
            MediaFact(MediaFactKind.DynamicRange, "Dolby Vision"), MediaFact(MediaFactKind.DynamicRange, "HDR10"),
            MediaFact(MediaFactKind.Audio, "TrueHD Atmos"), MediaFact(MediaFactKind.Container, "MKV"),
        )
        for (theme in ThemeId.entries) for (dark in listOf(false, true)) {
            val case = Case(theme, dark)
            show(case) {
                Box(Modifier.fillMaxSize().background(Bg)) {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        facts.forEach { MediaFactChip(it, ground = Bg) }
                    }
                }
            }
            facts.forEach { fact ->
                assertReadable(case, fact.label, compose.onNodeWithContentDescription(fact.accessibilityLabel).fetchSemanticsNode())
            }
        }
    }

    /** "This one is not on screen" is still text: Marquee may quieten it, not lose it. */
    @Test
    fun marqueesDowngradedFactsStillRead() {
        val off = MediaFact(MediaFactKind.DynamicRange, "Dolby Vision", state = FactState.Downgraded, activeLabel = "HDR10")
        val resolution = MediaFact(MediaFactKind.Resolution, "4K", state = FactState.Downgraded, activeLabel = "1080p")
        for (dark in listOf(false, true)) {
            val case = Case(ThemeId.Marquee, dark)
            show(case) {
                Box(Modifier.fillMaxSize().background(Bg)) {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        MediaFactChip(off, ground = Bg)
                        QualityPill(resolution, OnBg)
                    }
                }
            }
            for (fact in listOf(off, resolution)) {
                assertReadable(case, fact.label, compose.onNodeWithContentDescription(fact.accessibilityLabel).fetchSemanticsNode())
            }
        }
    }

    /** Material writes plain buttons in `primary`; Marquee's light gold is too pale for that. */
    @Test
    fun marqueesButtonsAndTagsRead() {
        for (dark in listOf(false, true)) {
            val case = Case(ThemeId.Marquee, dark)
            show(case) {
                Surface(Modifier.fillMaxSize(), color = Bg) {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        TvButton(onClick = {}) { Text("Filled") }
                        TvOutlinedButton(onClick = {}) { Text("Outlined") }
                        TvTextButton(onClick = {}) { Text("Plain") }
                        TagChip(Tag(id = 1, name = "Amber", color = "amber"))
                    }
                }
            }
            for (label in listOf("Filled", "Outlined", "Plain", "Amber")) assertTextReadable(case, label)
        }
    }

    /** An offloaded title dims its picture, never its name. */
    @Test
    fun marqueesOffloadedTitleStillReads() {
        val gone = Item(id = 9, kind = "movie", title = "Gone Film", offloaded = true)
        for (dark in listOf(false, true)) {
            val case = Case(ThemeId.Marquee, dark)
            // The title inherits its colour from the app's surface.
            show(case) { Surface(Modifier.fillMaxSize(), color = Bg) { Column(Modifier.padding(16.dp)) { PosterCard(gone) {} } } }
            assertTextReadable(case, "Gone Film")
        }
    }

    @Test
    fun thePlayersTrackMenuReadsInEveryTheme() {
        for (theme in ThemeId.entries) for (dark in listOf(false, true)) {
            val case = Case(theme, dark)
            show(case) {
                Box(Modifier.fillMaxSize().background(Color.Black)) {
                    TrackMenuSheet {
                        TrackMenuHeading("Audio")
                        TrackRow("English · E-AC-3 5.1", selected = true, enabled = true) {}
                        TrackRow("Japanese · AC3 5.1", selected = false, enabled = true) {}
                    }
                }
            }
            assertTextReadable(case, "Audio")
            // The selected row is the theme's accent. Terminal's light accent is
            // faithful Solarized and waived by design (scripts/contrast-allow.txt).
            if (!(theme == ThemeId.Terminal && !dark)) assertTextReadable(case, "English · E-AC-3 5.1")
            assertTextReadable(case, "Japanese · AC3 5.1")
        }
    }
}
