package tv.plurx.app.player

import android.media.AudioDeviceInfo
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import tv.plurx.app.data.AudioOutputDevice
import tv.plurx.app.data.AudioOutputRoute
import tv.plurx.app.data.DeliveredAudio
import tv.plurx.app.data.HlsStart
import tv.plurx.app.data.deviceAudioSummary

class DeliveredAudioTest {
    private fun parse(text: String) = DeliveredAudio.fromJson(Json.parseToJsonElement(text))

    @Test
    fun switchingConnectedStereoOutputsRefreshesInfoWithoutReopening() {
        val observation = MediaOutputObservation()
        val speaker = AudioOutputRoute(setOf(AudioOutputDevice(1, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, 2)))
        val headphones = AudioOutputRoute(setOf(AudioOutputDevice(2, AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, 2)))
        assertEquals(true, observation.update(speaker))
        assertEquals("Speaker · up to 2 ch", deviceAudioSummary(observation.route))
        assertEquals(true, observation.update(headphones))
        assertEquals("Bluetooth · up to 2 ch", deviceAudioSummary(observation.route))
        assertEquals(false, observation.update(headphones.copy()))
        assertNull(AudioRouteReopenState().decide("playing", emptyList(), emptyList()))
        assertEquals(true, observation.update(null))
        assertNull(deviceAudioSummary(observation.route))
    }

    @Test
    fun copyAndEncodeFormatLikeTheLedger() {
        assertEquals(
            "Copy · EAC3 · 6 ch",
            parse("""{"action":{"kind":"copy","codec":"eac3","channels":6},"reason":"Sink takes it"}""")?.summary,
        )
        val encode = parse(
            """{"action":{"kind":"encode","codec":"aac","channels":2,"bitrate_kbps":160,"sample_rate":48000,"layout":"5.1"},
               "downmix":{"x":1},"future":true,"reason":"Not carried"}""",
        )
        assertEquals("Encode · AAC · 2 ch · 160 kb/s", encode?.summary)
        assertEquals("Not carried", encode?.reason)
    }

    @Test
    fun noneAndMalformedReports() {
        assertEquals("None", parse("""{"action":{"kind":"none"},"reason":"Silent"}""")?.summary)
        assertNull(parse("""{"action":{"kind":"mystery"}}"""))
        assertNull(parse("""{"reason":"x"}"""))
        assertNull(parse("""[1]"""))
        assertNull(DeliveredAudio.fromJson(null))
    }

    @Test
    fun theCreateResponseKeepsItOptionalAndIgnoresUnknownFields() {
        val json = Json { ignoreUnknownKeys = true }
        val without = json.decodeFromString(HlsStart.serializer(), """{"session_id":"s","playlist_url":"/p.m3u8"}""")
        assertNull(DeliveredAudio.fromJson(without.delivered_audio))
        val with = json.decodeFromString(
            HlsStart.serializer(),
            """{"session_id":"s","playlist_url":"/p.m3u8","delivered_audio":{"action":{"kind":"copy","codec":"ac3","channels":6},"reason":"r"}}""",
        )
        assertEquals("Copy · AC3 · 6 ch", DeliveredAudio.fromJson(with.delivered_audio)?.summary)
    }

    @Test
    fun deviceAudioNamesOnlyAnUnambiguousActiveRouteAndLabelsCapacity() {
        assertNull(deviceAudioSummary(null))
        assertNull(deviceAudioSummary(AudioOutputRoute(emptySet())))
        val speaker = AudioOutputDevice(1, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, 2)
        val hdmi = AudioOutputDevice(2, AudioDeviceInfo.TYPE_HDMI, 8)
        assertNull(deviceAudioSummary(AudioOutputRoute(setOf(hdmi), activeMediaRoute = false)))
        assertNull(deviceAudioSummary(AudioOutputRoute(setOf(speaker, hdmi))))
        assertEquals("Speaker · up to 2 ch", deviceAudioSummary(AudioOutputRoute(setOf(speaker))))
        assertEquals("HDMI · up to 2 ch", deviceAudioSummary(AudioOutputRoute(setOf(hdmi.copy(channels = 2)))))
        assertEquals("HDMI · up to 8 ch", deviceAudioSummary(AudioOutputRoute(setOf(hdmi))))
        assertEquals("HDMI", deviceAudioSummary(AudioOutputRoute(setOf(hdmi.copy(channels = 0)))))
    }

    @Test
    fun theRowsCarryTheReasonAsItsNote() {
        val base = PlaybackInfoDetails(kind = SessionKind.Transcode, title = "t", phase = InfoPhase.Playing)
        val rows = playbackInfoRows(
            base.copy(
                deviceAudio = "HDMI · 8 ch",
                deliveredAudio = parse("""{"action":{"kind":"copy","codec":"eac3","channels":6},"reason":"Sink takes it"}"""),
            ),
        )
        assertEquals("HDMI · 8 ch", rows.single { it.id == "device_audio" }.value)
        val delivered = rows.single { it.id == "delivered_audio" }
        assertEquals("Copy · EAC3 · 6 ch", delivered.value)
        assertEquals("Sink takes it", delivered.note)
        val ids = rows.map { it.id }
        assertEquals(ids.indexOf("device_audio") + 1, ids.indexOf("delivered_audio"))
        // Nothing reported: the rows carry no value, so nothing is drawn, and no placeholder stands in.
        val bare = playbackInfoRows(base)
        assertNull(bare.single { it.id == "device_audio" }.value)
        assertNull(bare.single { it.id == "delivered_audio" }.value)
        // Offline never had a delivery: its row does not exist at all.
        assertNull(playbackInfoRows(base.copy(kind = SessionKind.Offline)).firstOrNull { it.id == "delivered_audio" })
    }
}
