@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.content.Context
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.Timeline
import androidx.media3.common.TrackGroup
import androidx.media3.exoplayer.RendererCapabilities
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.mediacodec.MediaCodecAdapter
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.TrackGroupArray
import androidx.media3.exoplayer.trackselection.DefaultTrackSelector
import androidx.media3.exoplayer.trackselection.TrackSelector
import androidx.media3.exoplayer.upstream.DefaultBandwidthMeter
import java.lang.reflect.Proxy
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** Media3's own selector over the app's sound renderer: what the playback thread is told to open. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class RefusedTunnelingSelectionTest {
    private val context: Context = RuntimeEnvironment.getApplication()
    private val trueHd = Format.Builder().setSampleMimeType(MimeTypes.AUDIO_TRUEHD).setChannelCount(6).setSampleRate(48_000).build()
    private val eac3 = trueHd.buildUpon().setSampleMimeType(MimeTypes.AUDIO_E_AC3).build()
    private val picture = Format.Builder().setSampleMimeType(MimeTypes.VIDEO_H264).setWidth(1_920).setHeight(1_080).build()

    /** An output that takes every coded format as it is. */
    private val sink = Proxy.newProxyInstance(javaClass.classLoader, arrayOf(AudioSink::class.java)) { _, method, _ ->
        when (method.returnType) {
            Boolean::class.javaPrimitiveType -> method.name == "supportsFormat"
            Int::class.javaPrimitiveType -> 0
            Long::class.javaPrimitiveType -> 0L
            Float::class.javaPrimitiveType -> 0f
            androidx.media3.exoplayer.audio.AudioOffloadSupport::class.java ->
                androidx.media3.exoplayer.audio.AudioOffloadSupport.DEFAULT_UNSUPPORTED
            else -> null
        }
    } as AudioSink

    private val video = object : RendererCapabilities {
        override fun getName() = "video"
        override fun getTrackType() = C.TRACK_TYPE_VIDEO
        override fun supportsFormat(format: Format) = if (MimeTypes.isVideo(format.sampleMimeType))
            RendererCapabilities.create(C.FORMAT_HANDLED, RendererCapabilities.ADAPTIVE_SEAMLESS, RendererCapabilities.TUNNELING_SUPPORTED)
            else RendererCapabilities.create(C.FORMAT_UNSUPPORTED_TYPE)
        override fun supportsMixedMimeTypeAdaptation() = RendererCapabilities.ADAPTIVE_NOT_SUPPORTED
    }

    /** Whether each of picture and sound is configured tunnelled when [sound] is selected. */
    private fun tunnels(sound: Format, refused: Set<String>): List<Boolean?> {
        val renderer = PlurxAudioRenderer(context, MediaCodecAdapter.Factory.getDefault(context),
            MediaCodecSelector.DEFAULT, true, null, null, sink) { it.sampleMimeType in refused }
        val selector = DefaultTrackSelector(context)
        selector.init(TrackSelector.InvalidationListener { }, DefaultBandwidthMeter.Builder(context).build())
        selector.setParameters(selector.buildUponParameters().setTunnelingEnabled(true))
        val result = selector.selectTracks(arrayOf(video, renderer.capabilities),
            TrackGroupArray(TrackGroup(picture), TrackGroup(sound)), MediaSource.MediaPeriodId(Any()), Timeline.EMPTY)
        assertNotNull("the picture is still selected", result.selections[0])
        assertNotNull("the sound is still selected", result.selections[1])
        return result.rendererConfigurations.map { it?.tunneling }
    }

    @Test
    fun aRememberedKindOfSoundIsNeverSelectedTunnelled() {
        assertEquals(listOf(true, true), tunnels(trueHd, refused = emptySet()))
        assertEquals(listOf(false, false), tunnels(trueHd, refused = setOf(MimeTypes.AUDIO_TRUEHD)))
    }

    @Test
    fun anotherKindOfSoundKeepsTunnelling() {
        assertEquals(listOf(true, true), tunnels(eac3, refused = setOf(MimeTypes.AUDIO_TRUEHD)))
    }

    /** Sound the player itself takes here without a decoder; this environment's output passes nothing through. */
    private val pcm = trueHd.buildUpon().setSampleMimeType(MimeTypes.AUDIO_RAW).setChannelCount(2)
        .setPcmEncoding(C.ENCODING_PCM_16BIT).build()

    /** What the sound renderer of a player built for [role] answers about tunnelling [pcm], now and later. */
    private fun offeredBy(role: PlayerRole, refusals: TunnelingRefusals = TunnelingRefusals(), use: (() -> Int) -> Unit) {
        val player = PlurxPlayerBuilder(context, role)
            .build(androidx.media3.datasource.okhttp.OkHttpDataSource.Factory(okhttp3.OkHttpClient()), tunnelingRefusals = refusals)
        try {
            val sound = (0 until player.rendererCount).map(player::getRenderer).single { it.trackType == C.TRACK_TYPE_AUDIO }
            use {
                val support = sound.capabilities.supportsFormat(pcm)
                assertEquals(C.FORMAT_HANDLED, RendererCapabilities.getFormatSupport(support))
                RendererCapabilities.getTunnelingSupport(support)
            }
        } finally {
            player.release()
        }
    }

    /** The memory is one object for the process; the next test starts without what this one wrote. */
    @After
    fun forgetWhatThisTestRemembered() {
        TunnelingMemory::class.java.getDeclaredField("entries").apply { isAccessible = true }.set(TunnelingMemory, emptyMap<String, String>())
        context.getSharedPreferences("cinema-playback-device", Context.MODE_PRIVATE).edit().clear().commit()
    }

    @Test
    @Config(qualifiers = "television")
    fun theBuiltPlayerReadsWhatTheDeviceRemembersForItsPresentOutput() = offeredBy(PlayerRole.Finite) { offered ->
        assertEquals(RendererCapabilities.TUNNELING_SUPPORTED, offered())
        TunnelingMemory.remember(context, "another-output", AudioPathKind.Decoded)
        assertEquals(RendererCapabilities.TUNNELING_SUPPORTED, offered())
        TunnelingMemory.remember(context, TunnelingMemory.currentRoute(context), AudioPathKind.Decoded)
        assertEquals(RendererCapabilities.TUNNELING_NOT_SUPPORTED, offered())
    }

    /** The viewer goes to another kind of sound, which tunnels again, and comes back: nothing is remembered yet. */
    @Test
    @Config(qualifiers = "television")
    fun theBuiltPlayerReadsWhatItsOwnPlaybackRefused() {
        val refusals = TunnelingRefusals()
        val recovery = TunnelingRecovery(remembered = { emptySet() }, proved = { _, _ -> }, here = refusals)
        offeredBy(PlayerRole.Finite, refusals) { offered ->
            recovery.refuse(AudioPathKind.passthrough(C.ENCODING_E_AC3), TunnelingEvidence.Stall)
            assertEquals("another kind", RendererCapabilities.TUNNELING_SUPPORTED, offered())
            recovery.refuse(AudioPathKind.Decoded, TunnelingEvidence.Stall)
            assertEquals(RendererCapabilities.TUNNELING_NOT_SUPPORTED, offered())
        }
        offeredBy(PlayerRole.Finite) { offered ->
            assertEquals("another playback", RendererCapabilities.TUNNELING_SUPPORTED, offered())
        }
        val unknown = TunnelingRefusals().apply { refuse(null) }
        offeredBy(PlayerRole.Finite, unknown) { offered ->
            assertEquals("a failure that did not say", RendererCapabilities.TUNNELING_NOT_SUPPORTED, offered())
        }
        val controller = java.io.File("src/main/java/tv/plurx/app/player/Controller.kt").readText()
        assertTrue(controller.contains("here = builtPlayer.tunnelingRefusals,"))
        assertTrue(controller.contains("tunnelingRefusals = tunnelingRefusals,"))
        assertTrue(controller.contains("videoDecoderEvidence, tunnelingRefusals)"))
    }

    /** A quality picked while a tunnelled start is frozen rebuilds the player for the untunnelled retry. */
    @Test
    @Config(qualifiers = "television")
    fun aPlayerRebuiltForTheSamePlaybackKeepsWhatItRefused() {
        val refusals = TunnelingRefusals()
        fun recovery() = TunnelingRecovery(remembered = { emptySet() }, proved = { _, _ -> }, here = refusals)
        recovery().refuse(AudioPathKind.Decoded, TunnelingEvidence.Stall)
        assertTrue(recovery().refuses(AudioPathKind.Decoded))
        offeredBy(PlayerRole.Finite, refusals) { offered ->
            assertEquals(RendererCapabilities.TUNNELING_NOT_SUPPORTED, offered())
        }
        val screen = java.io.File("src/main/java/tv/plurx/app/player/PlayerScreen.kt").readText()
        assertTrue(screen.contains("val tunnelingRefusals = remember(itemId, fileId) { TunnelingRefusals() }"))
        assertTrue(screen.contains("buildPlayer(context, vm, plan.isAudioOnly, tunnelingRefusals)"))
        val controller = java.io.File("src/main/java/tv/plurx/app/player/Controller.kt").readText()
        assertTrue(controller.contains("PlayerRole.Finite, tunnelingRefusals)"))
    }

    @Test
    fun aPlayerThatNeverTunnelsDoesNotLookTheRefusalUp() {
        TunnelingMemory.remember(context, TunnelingMemory.currentRoute(context), AudioPathKind.Decoded)
        // Not a television, and a successor on any device.
        listOf(PlayerRole.Finite, PlayerRole.Successor).forEach { role ->
            offeredBy(role) { offered -> assertEquals(role.name, RendererCapabilities.TUNNELING_SUPPORTED, offered()) }
        }
    }
}
