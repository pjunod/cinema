package tv.plurx.app.player

import android.graphics.Bitmap
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.Density
import java.io.File
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.DeliveredAudio
import tv.plurx.app.data.PlaybackSessionStatus
import tv.plurx.app.data.SentAudio
import tv.plurx.app.data.SentSession
import tv.plurx.app.data.SentStream
import tv.plurx.app.data.SentValue
import tv.plurx.app.data.SentVideo
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * A test-only host that renders the real playback-info containers off-device
 * (docs/clients/PLAYBACK-INFO-DESIGN.md "Verify by looking"). Every case
 * renders on every run; with PLURX_SCREENSHOT_DIR set, each is also written
 * there as a PNG named for its surface, session kind, state and page.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
@OptIn(androidx.compose.ui.ExperimentalComposeUiApi::class)
class PlaybackInfoScreenshotTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val out: File? = System.getenv("PLURX_SCREENSHOT_DIR")?.let(::File)?.also { it.mkdirs() }

    private fun sampled(value: String) = SentValue(value, "sampled")
    private fun sampled(value: Long) = SentValue(value, "sampled")
    private fun planned(value: String) = SentValue(value, "planned")
    private fun planned(value: Long) = SentValue(value, "planned")

    private val source = SourcePicture(
        width = 3840, height = 2160, codec = "hevc", profile = "Main 10", bitDepth = 10, range = "dolby_vision",
        dolbyVisionProfile = 8, bitrateBps = 48_200_000, container = "matroska", frameRate = 24_000.0 / 1001,
    )
    private val sourceAudio = SourceAudioTrack(index = 1, codec = "truehd", channels = 8, language = "eng", title = "Atmos")
    private val status = PlaybackSessionStatus(
        id = "s-7f3a", encoder = "nvenc", recent_speed = 1.8, server_ready_state = "ready", server_ready_seconds = 42.0,
        producer_state = "Producing", production_ahead_seconds = 38, production_target_seconds = 60, ahead_seconds = 24,
        delivered_bps = 11_800_000, delivered_bytes = 412_000_000, playlist_shape = "EVENT", http_wait_count = 0,
    )

    private fun base(kind: SessionKind) = PlaybackInfoDetails(
        kind = kind,
        title = "The Long Way Home",
        phase = InfoPhase.Playing,
        fileId = 4182,
        position = "0:41:12 / 2:07:40",
        clientLoadedSeconds = 28.4,
        presentationAgeMs = 180,
        statusAgeMs = 900,
        frames = "3 / 59 280 frames",
        sourceFile = "The.Long.Way.Home.2160p.DV.mkv",
        source = source,
        sourceAudio = sourceAudio,
        sourceAudioTracks = 3,
        playerSize = "3840×2160",
        renderedRange = "dolby_vision",
        streamPixelAspect = "1:1",
        playerAudio = "English · Atmos",
        deviceAudio = "HDMI · 8 ch",
        subtitles = "Off",
        decoder = "c2.dolby.hevc.decoder",
        stalls = 0,
        observedRate = "62 Mb/s",
        streamRate = "48 Mb/s",
        startedIn = "1.4 s",
        build = "0.9.0 (412)",
        transport = "Continuous file · range requests · Android Media3",
        surfaceKind = "None",
    )

    private fun direct() = base(SessionKind.DirectPlay).copy(
        sentStream = SentStream(SentSession("direct_file", "4182"), packaging = planned("file")),
    )

    private fun directStream() = base(SessionKind.DirectStream).copy(
        reasons = emptyList(),
        sessionId = "s-1c90",
        transport = "Segmented HLS · Android Media3",
        sessionStatus = status.copy(id = "s-1c90", encoder = null),
        sentStream = SentStream(
            SentSession("hls", "s-1c90"), packaging = sampled("hls"), container = sampled("fmp4"),
            video = SentVideo(action = sampled("copy")),
            audio = SentAudio(action = sampled("encode"), sourceIndex = sampled(1L), codec = sampled("eac3"), channels = sampled(6L), bitrateBps = sampled(640_000L)),
        ),
        deliveredAudio = null,
    )

    private fun transcode() = base(SessionKind.Transcode).copy(
        reasons = listOf("This display does not decode Dolby Vision profile 8"),
        playerSize = "1920×1080",
        renderedRange = "sdr",
        toneMapNote = "Tone-map peak 1,000 nits · policy default",
        playerAudio = "English · AAC stereo",
        deviceAudio = "Speaker · 2 ch",
        decoder = "c2.android.avc.decoder",
        observedRate = "14 Mb/s",
        streamRate = "8.0 Mb/s",
        stalls = 1,
        encoder = "nvenc",
        sessionId = "s-7f3a",
        transport = "Segmented HLS · Android Media3",
        sessionStatus = status,
        sentStream = SentStream(
            SentSession("hls", "s-7f3a"), packaging = planned("hls"), container = planned("fmp4"),
            video = SentVideo(
                action = sampled("encode"), codec = sampled("h264"), profile = planned("High"), width = sampled(1920L), height = sampled(1080L),
                dynamicRange = planned("sdr"), bitrateBps = planned(8_000_000L),
            ),
            audio = SentAudio(action = planned("encode"), sourceIndex = planned(1L), codec = planned("aac"), channels = planned(2L), bitrateBps = planned(192_000L)),
        ),
        deliveredAudio = DeliveredAudio.fromJson(
            kotlinx.serialization.json.Json.parseToJsonElement(
                """{"action":{"kind":"encode","codec":"aac","channels":2,"bitrate_kbps":192},"reason":"This player cannot take TrueHD"}""",
            ),
        ),
    )

    private fun cached() = transcode().copy(kind = SessionKind.CachedTranscode, sessionStatus = status.copy(recent_speed = 3.4))

    private fun liveTv(reception: Boolean) = base(SessionKind.LiveTv).copy(
        title = "7.1 · Channel Seven HD",
        fileId = null,
        position = null,
        source = SourcePicture(width = 1920, height = 1080, codec = "mpeg2video", frameRate = 29.97, pixelAspect = "1:1", displayAspect = "16:9"),
        sourceAudio = SourceAudioTrack(channels = 6),
        sourceAudioTracks = 0,
        playerSize = "1280×720",
        renderedRange = null,
        playerAudio = "AC-3 · 5.1",
        frames = null,
        stalls = null,
        reasons = listOf("The active player did not claim the complete source video route"),
        transport = "Live HLS · Android Media3",
        sessionId = "cap-91",
        liveServerState = "active",
        encoder = "vaapi",
        sentStream = SentStream(
            SentSession("live_tv", "cap-91"), packaging = sampled("hls"), container = sampled("mpegts"),
            video = SentVideo(action = sampled("encode"), codec = sampled("h264"), width = sampled(1280L), height = sampled(720L), dynamicRange = sampled("sdr")),
            audio = SentAudio(action = sampled("copy")),
        ),
        live = if (reception) LiveReadings(liveEdgeMs = 6_200, signalStrength = 82, signalQuality = 91, symbolQuality = 100)
        else LiveReadings(liveEdgeMs = 6_200),
    )

    private fun offline() = base(SessionKind.Offline).copy(
        source = null,
        sourceAudio = null,
        sourceAudioTracks = 0,
        playerSize = "1920×1080",
        renderedRange = null,
        playerAudio = "English · Main mix",
        subtitles = "English",
        subtitlesShownBy = "Drawn by this device",
        transport = "Offline Media3 cache",
        observedRate = null,
        stalls = null,
    )

    /** A stand-in for the picture: the panel is judged over a frame, not a void. */
    @Composable
    private fun Frame(content: @Composable () -> Unit) {
        Box(
            Modifier.fillMaxSize().background(
                Brush.linearGradient(listOf(Color(0xFF1B2735), Color(0xFF5A4632), Color(0xFF0E1116))),
            ),
        ) { content() }
    }

    private data class Shot(
        val info: PlaybackInfo, val navigator: PlaybackInfoNavigator, val surface: InfoSurface, val theme: ThemeId,
        val fontScale: Float?, val strip: Boolean, val stripPinned: Boolean,
    )
    private var shown by mutableStateOf<Shot?>(null)
    private var hosted = false

    private fun capture(
        name: String,
        details: PlaybackInfoDetails,
        surface: InfoSurface,
        page: InfoPage = InfoPage.Overview,
        theme: ThemeId = ThemeId.Classic,
        fontScale: Float? = null,
        strip: Boolean = false,
        stripPinned: Boolean = false,
    ) {
        shown = Shot(buildPlaybackInfo(details), PlaybackInfoNavigator(page), surface, theme, fontScale, strip, stripPinned)
        if (!hosted) {
            hosted = true
            compose.setContent {
                val shot = shown ?: return@setContent
                val density = LocalDensity.current
                key(shot) {
                    // A television is a keyboard-mode device, where a clickable row
                    // can take focus; Robolectric starts in touch mode, which would
                    // draw a TV panel with nothing focused.
                    if (shot.surface == InfoSurface.Television) {
                        val inputMode = LocalInputModeManager.current
                        SideEffect { inputMode.requestInputMode(InputMode.Keyboard) }
                    }
                    CompositionLocalProvider(LocalDensity provides Density(density.density, shot.fontScale ?: density.fontScale)) {
                        PlurxTheme(shot.theme, Appearance.Dark) {
                            Frame {
                                if (shot.strip) PlaybackStatsStrip(shot.info, surface = shot.surface, onExpand = {}, onClose = {})
                                else PlaybackInfoHost(shot.info, shot.navigator, onClose = {}, surface = shot.surface, stripPinned = shot.stripPinned, onToggleStrip = {}, onPin = {})
                            }
                        }
                    }
                }
            }
        }
        compose.mainClock.advanceTimeBy(600)
        compose.waitForIdle()
        // The view tree drawn into a bitmap: Robolectric's paused looper never
        // delivers the draw callback captureToImage waits for.
        val root = compose.activity.window.decorView
        val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
        root.draw(android.graphics.Canvas(image))
        assertTrue(name, image.width > 0 && image.height > 0)
        out?.let { dir -> File(dir, "$name.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) } }
    }

    private val phonePages = listOf(InfoPage.Overview, InfoPage.Picture, InfoPage.Audio, InfoPage.Health, InfoPage.Diagnostics)

    @Test
    @Config(qualifiers = "w412dp-h915dp-port-xxhdpi")
    fun phone() {
        phonePages.forEach { capture("phone-transcode-${it.id}", transcode(), InfoSurface.Sheet, it) }
        capture("phone-direct-play-overview", direct(), InfoSurface.Sheet)
        capture("phone-direct-play-picture", direct(), InfoSurface.Sheet, InfoPage.Picture)
        capture("phone-direct-stream-overview", directStream(), InfoSurface.Sheet)
        capture("phone-direct-stream-audio", directStream(), InfoSurface.Sheet, InfoPage.Audio)
        capture("phone-cached-transcode-overview", cached(), InfoSurface.Sheet)
        capture("phone-live-tv-reception-overview", liveTv(true), InfoSurface.Sheet)
        capture("phone-live-tv-reception-live", liveTv(true), InfoSurface.Sheet, InfoPage.Live)
        capture("phone-live-tv-no-reception-overview", liveTv(false), InfoSurface.Sheet)
        capture("phone-live-tv-no-reception-diagnostics", liveTv(false), InfoSurface.Sheet, InfoPage.Diagnostics)
        capture("phone-offline-overview", offline(), InfoSurface.Sheet)
        capture("phone-starting-overview", transcode().copy(phase = InfoPhase.Starting, startingElapsedMs = 4_200, playerSize = null, renderedRange = null, sentStream = null, sessionStatus = null, clientLoadedSeconds = null, stalls = null, observedRate = null), InfoSurface.Sheet)
        capture("phone-buffering-overview", transcode().copy(phase = InfoPhase.Buffering, clientLoadedSeconds = 0.4, stalls = 3), InfoSurface.Sheet)
        capture("phone-buffering-health", transcode().copy(phase = InfoPhase.Buffering, clientLoadedSeconds = 0.4, stalls = 3), InfoSurface.Sheet, InfoPage.Health)
        capture("phone-finding-overview", direct().copy(finding = FrameDropReading(lowerQualityOffered = true)), InfoSurface.Sheet)
        capture("phone-finding-health", direct().copy(finding = FrameDropReading(lowerQualityOffered = true)), InfoSurface.Sheet, InfoPage.Health)
        capture("phone-failed-overview", transcode().copy(phase = InfoPhase.Failed, statusFailed = true, statusAgeMs = 14_000), InfoSurface.Sheet)
        capture("phone-large-font-overview", transcode(), InfoSurface.Sheet, fontScale = 1.5f)
        capture("phone-large-font-picture", transcode(), InfoSurface.Sheet, InfoPage.Picture, fontScale = 1.5f)
        capture("phone-marquee-overview", transcode(), InfoSurface.Sheet, theme = ThemeId.Marquee)
        capture("phone-marquee-picture", transcode(), InfoSurface.Sheet, InfoPage.Picture, theme = ThemeId.Marquee)
        capture("phone-strip", transcode(), InfoSurface.Sheet, strip = true)
    }

    @Test
    @Config(qualifiers = "w915dp-h412dp-land-xxhdpi")
    fun phoneLandscape() {
        capture("phone-landscape-transcode-overview", transcode(), InfoSurface.SideSheet)
        capture("phone-landscape-transcode-picture", transcode(), InfoSurface.SideSheet, InfoPage.Picture)
        capture("phone-landscape-strip", transcode(), InfoSurface.SideSheet, strip = true)
    }

    @Test
    @Config(qualifiers = "w960dp-h540dp-land-television-xhdpi")
    fun television() {
        listOf(InfoPage.Overview, InfoPage.Picture, InfoPage.Audio, InfoPage.Health, InfoPage.Diagnostics)
            .forEach { capture("tv-transcode-${it.id}", transcode(), InfoSurface.Television, it) }
        capture("tv-transcode-overview-strip-on", transcode(), InfoSurface.Television, stripPinned = true)
        capture("tv-direct-play-overview", direct(), InfoSurface.Television)
        capture("tv-direct-play-picture", direct(), InfoSurface.Television, InfoPage.Picture)
        capture("tv-direct-stream-overview", directStream(), InfoSurface.Television)
        capture("tv-cached-transcode-overview", cached(), InfoSurface.Television)
        capture("tv-live-tv-reception-overview", liveTv(true), InfoSurface.Television)
        capture("tv-live-tv-reception-live", liveTv(true), InfoSurface.Television, InfoPage.Live)
        capture("tv-live-tv-no-reception-overview", liveTv(false), InfoSurface.Television)
        capture("tv-live-tv-no-reception-diagnostics", liveTv(false), InfoSurface.Television, InfoPage.Diagnostics)
        capture("tv-offline-overview", offline(), InfoSurface.Television)
        capture("tv-starting-overview", transcode().copy(phase = InfoPhase.Starting, startingElapsedMs = 4_200, playerSize = null, renderedRange = null, sentStream = null, sessionStatus = null, clientLoadedSeconds = null, stalls = null, observedRate = null), InfoSurface.Television)
        capture("tv-buffering-overview", transcode().copy(phase = InfoPhase.Buffering, clientLoadedSeconds = 0.4, stalls = 3), InfoSurface.Television)
        capture("tv-finding-overview", direct().copy(finding = FrameDropReading(lowerQualityOffered = true)), InfoSurface.Television)
        capture("tv-finding-health", direct().copy(finding = FrameDropReading(lowerQualityOffered = true)), InfoSurface.Television, InfoPage.Health)
        capture("tv-failed-overview", transcode().copy(phase = InfoPhase.Failed, statusFailed = true, statusAgeMs = 14_000), InfoSurface.Television)
        capture("tv-marquee-overview", transcode(), InfoSurface.Television, theme = ThemeId.Marquee)
        capture("tv-strip", transcode(), InfoSurface.Television, strip = true)
        // Overview that outgrows the panel: a long reason, the Live row, the
        // strip toggle and a larger text size (review finding 8).
        val long = liveTv(true).copy(reasons = listOf("This display cannot show the channel's HDR10 picture, and this player cannot take its AC-3 5.1 soundtrack"), stalls = 2)
        capture("tv-live-tv-overview-large-text", long, InfoSurface.Television, fontScale = 1.3f)
    }
}
