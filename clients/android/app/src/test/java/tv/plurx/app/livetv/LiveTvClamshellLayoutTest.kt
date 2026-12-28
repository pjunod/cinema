package tv.plurx.app.livetv

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme
import java.io.File

/**
 * Live TV on an upright clamshell: what is on is written whole between the
 * picture and the hinge, and the actions below it are full touch size. With
 * PLURX_SCREENSHOT_DIR set each case is also written there as a PNG.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w408dp-h997dp-port-xxhdpi")
class LiveTvClamshellLayoutTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun whatIsOnFitsAboveTheHingeAndTheActionsBelowIt() {
        val now = 1_800_000_000L
        val channel = LiveTvChannel(id = "5.1", guide_number = "5.1", guide_name = "KPIX-HD")
        val airing = LiveTvAiring(
            now = LiveTvProgramme(title = "The Late Harbour News With a Very Long Programme Name", start = now - 1200, end = now + 600),
            next = LiveTvProgramme(title = "Evening Tide", start = now + 600, end = now + 4200),
            progress = 0.66f,
        )
        var fontScale by mutableStateOf(1f)
        compose.setContent {
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, fontScale)) {
                PlurxTheme(ThemeId.Marquee, Appearance.Dark) {
                    Surface(color = MaterialTheme.colorScheme.background) { Column(Modifier.fillMaxSize()) {
                        val band = liveTvNowBand(498.dp, fontScale)
                        Box(Modifier.fillMaxWidth().height(498.dp - band).background(Color.Black))
                        LiveTvNowBand(channel, null, airing, "Recording", now, Modifier.fillMaxWidth().height(band).testTag("band"))
                        LiveTvPhoneCaption(
                            actionsOnly = true, channel = channel, airing = airing, now = now, muted = false, paused = false,
                            onTogglePause = {}, onToggleMute = {}, onInfo = {}, onCaptions = {}, onStop = {}, onPip = {},
                        )
                    } }
                }
            }
        }
        listOf(1f, 1.5f).forEach { scale ->
            fontScale = scale
            compose.waitForIdle()
            System.getenv("PLURX_SCREENSHOT_DIR")?.let { dir ->
                val root = compose.activity.window.decorView
                val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
                root.draw(android.graphics.Canvas(image))
                File(dir).mkdirs()
                File(dir, "live-tv-clamshell-$scale.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
            val band = compose.onNodeWithTag("band").fetchSemanticsNode().boundsInRoot
            val density = compose.activity.resources.displayMetrics.density
            assertEquals("the band ends at the hinge", 498 * density, band.bottom, 2f)
            fun bounds(key: SemanticsMatcher) = compose.onAllNodes(key, useUnmergedTree = true).fetchSemanticsNodes().map {
                Rect(it.positionInRoot, androidx.compose.ui.geometry.Size(it.size.width.toFloat(), it.size.height.toFloat()))
            }
            val written = bounds(SemanticsMatcher("text") { it.config.getOrNull(SemanticsProperties.Text) != null }).filter { it.top < band.bottom }
            val bar = bounds(SemanticsMatcher("progress") { it.config.getOrNull(SemanticsProperties.ProgressBarRangeInfo) != null }).single()
            assertTrue("at $scale only ${written.size} lines", written.size >= 3)
            written.forEach { assertTrue("at $scale $it runs into $bar", it.bottom <= bar.top) }
            assertTrue("at $scale the progress bar is cut: $bar", bar.height >= 4 * density - 1 && bar.bottom <= band.bottom)

            val actions = compose.onAllNodes(SemanticsMatcher("action") { it.config.getOrNull(SemanticsActions.OnClick) != null }).fetchSemanticsNodes()
            assertEquals(6, actions.size)
            actions.forEach {
                // The layout size: the touch area is grown to 48 dp whatever is drawn.
                assertTrue("at $scale ${it.size}", it.size.width >= 48 * density - 1 && it.size.height >= 48 * density - 1)
                assertTrue(it.boundsInRoot.top >= band.bottom)
            }
        }
    }
}
