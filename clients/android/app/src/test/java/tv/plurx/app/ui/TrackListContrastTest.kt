package tv.plurx.app.ui

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.test.junit4.createAndroidComposeRule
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
import tv.plurx.app.data.ThemeId
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.TrackRow
import tv.plurx.app.ui.components.audioStreamLabel
import tv.plurx.app.ui.components.subtitleStreamLabel
import tv.plurx.app.ui.theme.Bg
import tv.plurx.app.ui.theme.PlurxTheme
import tv.plurx.app.ui.theme.Surface

/**
 * Audio and subtitle choices are drawn in the room's own text colour, so they
 * read in every theme, light and dark: the detail page's lists on the page,
 * and the player's track menu rows on its panel. In light mode the lists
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

    /** WCAG contrast of the strongest ink in [label]'s text against [ground]. */
    private fun assertReadable(case: Case, label: String, ground: Color) {
        val node = compose.onNodeWithText(label, substring = true, useUnmergedTree = true).fetchSemanticsNode()
        val root = compose.activity.window.decorView
        val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
        root.draw(android.graphics.Canvas(image))
        val box = node.boundsInRoot
        val back = ground.luminance()
        var best = 1f
        for (x in box.left.toInt().coerceAtLeast(0) until box.right.toInt().coerceAtMost(image.width))
            for (y in box.top.toInt().coerceAtLeast(0) until box.bottom.toInt().coerceAtMost(image.height)) {
                val ink = Color(image.getPixel(x, y)).luminance()
                best = maxOf(best, (maxOf(ink, back) + 0.05f) / (minOf(ink, back) + 0.05f))
            }
        assertTrue("$case: \"$label\" has contrast $best against its ground", best >= 4.5f)
    }

    @Test
    fun theDetailPagesTrackListsReadInEveryTheme() {
        for (theme in ThemeId.entries) for (dark in listOf(false, true)) {
            val case = Case(theme, dark)
            var ground = Color.Unspecified
            show(case) {
                ground = Bg
                Box(Modifier.fillMaxSize().background(Bg)) {
                    Column { TrackFactsSection(file, enabled = true, tracks = PreplayTracks(), subtitleNotice = null, onTracks = {}) }
                }
            }
            compose.onNodeWithText("Audio", substring = true).performClick()
            compose.onNodeWithText("Subtitles", substring = true).performClick()
            compose.waitForIdle()
            assertReadable(case, audioStreamLabel(audio), ground)
            assertReadable(case, subtitleStreamLabel(subtitle), ground)
        }
    }

    @Test
    fun thePlayersTrackMenuRowsReadInEveryTheme() {
        for (theme in ThemeId.entries) for (dark in listOf(false, true)) {
            val case = Case(theme, dark)
            var ground = Color.Unspecified
            show(case) {
                ground = Surface
                Column(Modifier.fillMaxSize().background(Surface)) {
                    TrackRow("English · E-AC-3 5.1", selected = false, enabled = true) {}
                }
            }
            assertReadable(case, "English · E-AC-3 5.1", ground)
        }
    }
}
