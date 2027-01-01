package tv.plurx.app.ui

import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.dp
import java.io.File
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.*
import tv.plurx.app.player.SharedPlaybackInfoRows
import tv.plurx.app.player.sharedQualityRows
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.theme.PlurxTheme

/** Draw production Composables from T7's replies without starting a server or a player. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
@OptIn(androidx.compose.ui.ExperimentalComposeUiApi::class)
class SharedLimitsScreenshotTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()
    private val out = System.getenv("PLURX_SCREENSHOT_DIR")?.let(::File)
    private val data = limitsFixture()
    private val defaults = sharingJson.decodeFromJsonElement<SharedDefaults>(data.getValue("defaults"))
    private fun row(name: String, source: Boolean) = sharingJson.decodeFromJsonElement<ShareLimitsReply>(
        data.getValue(if (source) "exports" else "imports").jsonObject.getValue(name))
    private val server = "Maya’s Cinema"
    private val limited = sampleDecision("limited")
    private val fitted = sampleDecision("link_bound")
    private var shot by mutableStateOf("")
    private var mode by mutableStateOf(Appearance.Dark)
    private var played = false

    @Composable
    private fun Page(name: String) {
        val appearance = mode
        PlurxTheme(ThemeId.Classic, appearance) {
            Surface(Modifier.fillMaxSize()) {
                Column(Modifier.verticalScroll(rememberScrollState()).padding(20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    when (name) {
                        "01" -> OutlinedCard(Modifier.fillMaxWidth()) {
                            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                DefaultLimitFields(defaults) {}
                                TvButton(onClick = {}, enabled = false) { Text("Save limits") }
                            }
                        }
                        "02" -> {
                            Text("Libraries you are sharing", style = MaterialTheme.typography.headlineMedium)
                            Text("With other Cinemas. Each one sees only the libraries you choose.")
                            for ((id, who) in listOf("dana" to "Dana's Cinema", "rob" to "Rob's Cinema")) {
                                Text(who, style = MaterialTheme.typography.titleLarge)
                                ShareLimitsSummary(who, true, row(id, true))
                            }
                            HorizontalDivider()
                            val rob = row("rob", true)
                            ShareLimitsEditor("Rob's Cinema", true, rob, defaults, rob.limits, false, false, {}, {}, {})
                        }
                        "03" -> {
                            Text("Libraries shared with you", style = MaterialTheme.typography.headlineMedium)
                            Text("From other Cinemas. Choose who on this server can watch each one.")
                            for ((id, who) in listOf("maya" to server, "tom" to "Tom's Cinema", "alex" to "Alex's Cinema")) {
                                Text(who, style = MaterialTheme.typography.titleMedium)
                                ShareLimitsSummary(who, false, row(id, false))
                                HorizontalDivider()
                            }
                        }
                        "03-edit" -> {
                            val tom = row("tom", false)
                            Text("Libraries shared with you", style = MaterialTheme.typography.headlineMedium)
                            Text("Tom's Cinema", style = MaterialTheme.typography.titleLarge)
                            ShareLimitsSummary("Tom's Cinema", false, tom)
                            ShareLimitsEditor("Tom's Cinema", false, tom, defaults, tom.limits, false, false, {}, {}, {})
                        }
                        "04" -> {
                            listOf("The Salt Road" to sampleDecision("original").preview("Rob's Cinema", true),
                                "Harbour Lights" to limited.preview(server, true),
                                "Northern Line" to fitted.preview("Tom's Cinema", true),
                                "Glass Orchard" to refusalPreview("sharing_limits_not_offered", "Dana's Cinema")).forEach { (title, value) ->
                                Text(title, style = MaterialTheme.typography.titleLarge)
                                PlayPreviewCard(value) {}
                            }
                            PlayPreviewCard(null) {}
                            PlayPreviewCard(refusalPreview(null, server)) {}
                        }
                        "05" -> {
                            val share = row("maya", false)
                            Text("Movies", style = MaterialTheme.typography.headlineMedium)
                            Text(server)
                            LibraryLimitsHeading(share)
                            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                listOf(2160 to "Harbour Lights", 1080 to "Paper Kites", 2160 to "Low Tide", 720 to "The Long Field", 1080 to "Ember Street").forEachIndexed { index, (height, title) ->
                                    Column(Modifier.weight(1f)) {
                                        Box(Modifier.fillMaxWidth().aspectRatio(.68f).background(androidx.compose.ui.graphics.Brush.linearGradient(listOf(
                                            listOf(0xff5e83b8, 0xffd98a50, 0xff4c966f, 0xff758799, 0xffad5744)[index].let { androidx.compose.ui.graphics.Color(it) },
                                            androidx.compose.ui.graphics.Color(0xff202038)))).padding(5.dp)) {
                                            LimitPill(requireNotNull(deliveredBadge(height, "sdr", share)), accent = true)
                                        }
                                        Text(title)
                                        Text(server, style = MaterialTheme.typography.labelSmall)
                                    }
                                }
                            }
                        }
                        "06" -> {
                            Text("Quality", style = MaterialTheme.typography.titleLarge)
                            sharedQualityRows(limited, PlaybackQuality.Auto, server) {}.forEach {
                                EncoreRow(it.label, it.detail, enabled = it.enabled, onClick = { it.activate() })
                            }
                            HorizontalDivider()
                            Text("Playback info", style = MaterialTheme.typography.titleLarge)
                            SharedPlaybackInfoRows(limited.limitDecision(), limited.linkFit(), server)
                        }
                        else -> {
                            val television = name == "07-tv"
                            val modeManager = LocalInputModeManager.current
                            val primary = remember { FocusRequester() }
                            if (television) SideEffect { modeManager.requestInputMode(InputMode.Keyboard) }
                            Text(if (television) "Northern Line" else "Harbour Lights", style = MaterialTheme.typography.headlineLarge)
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                LimitPill("4K", accent = true)
                                LimitPill(if (television) "HDR10" else "Dolby Vision")
                                Text(if (television) "Shared by Tom" else "Shared by Maya")
                            }
                            TvButton(onClick = {}, modifier = Modifier.focusRequester(primary).then(if (television) Modifier else Modifier.fillMaxWidth())) { Text("Play") }
                            PlayPreviewCard(if (television) fitted.preview("Tom's Cinema", true) else limited.preview(server, true)) { played = true }
                            if (television) LaunchedEffect(Unit) { primary.requestFocus() }
                            Text(if (television) "Audio and subtitles" else "Version · Audio · Subtitles")
                        }
                    }
                }
            }
        }
    }

    private fun capture(vararg pages: String) {
        compose.setContent { key(shot, mode) { if (shot.isNotEmpty()) Page(shot) } }
        for (appearance in listOf(Appearance.Light, Appearance.Dark)) for (page in pages) {
            compose.runOnIdle { mode = appearance; shot = page }
            compose.mainClock.advanceTimeBy(600)
            compose.waitForIdle()
            val root = compose.activity.window.decorView
            val bitmap = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
            root.draw(android.graphics.Canvas(bitmap))
            out?.let { dir ->
                dir.mkdirs()
                File(dir, "$page-${appearance.name.lowercase()}.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
            }
            bitmap.recycle()
        }
    }

    @Test @Config(qualifiers = "w800dp-h1560dp-port-mdpi")
    fun sharedSurfaces() {
        capture("01", "02", "03", "03-edit", "04", "05", "06")
        compose.onNodeWithText("Original", substring = true).assertIsNotEnabled()
    }

    @Test @Config(qualifiers = "w412dp-h915dp-port-mdpi")
    fun phone() {
        capture("07-phone")
        compose.onNodeWithText("Play").assertIsEnabled()
        compose.onNodeWithText("Link:", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Version · Audio · Subtitles").assertIsDisplayed()
    }

    @Test @Config(qualifiers = "w960dp-h540dp-land-television-mdpi")
    fun tvFocusReachesOriginalAndEditors() {
        capture("07-tv")
        compose.onNodeWithText("Play").assertIsFocused().performKeyInput { pressKey(Key.DirectionDown) }
        compose.onNodeWithText("Play the original anyway").assertIsFocused().performKeyInput { pressKey(Key.DirectionCenter) }
        compose.runOnIdle { assertTrue(played); shot = "01" }
        compose.onAllNodesWithText("1080p", substring = true).onFirst().performScrollTo().performSemanticsAction(SemanticsActions.RequestFocus)
        compose.onAllNodesWithText("1080p", substring = true).onFirst().assertIsFocused().performKeyInput { pressKey(Key.DirectionCenter) }
        compose.onNodeWithText("4K").assertExists()
        // The popup owns a separate Android window. Verify entering it with
        // the remote, then choose the first advertised tier in that window.
        compose.onNodeWithText("4K").assertHasClickAction().performClick()
        compose.onNodeWithText("4K").assertDoesNotExist()
    }
}
