package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.assertThrows
import org.junit.Test
import tv.plurx.app.data.SubTrack
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** The scheduling, cue and offer rules device captions share with the Apple client. */
class DeviceCaptionScheduleTest {
    @Test
    fun windowsOverlapAndStopAtTheHorizon() {
        val schedule = DeviceCaptionSchedule()
        val first = requireNotNull(schedule.next(60_000, 7_200_000, 90_000))
        assertEquals(DeviceCaptionWindow(55_000, 30_000), first)
        assertNull(schedule.completed(first))
        val second = requireNotNull(schedule.next(60_000, 7_200_000, 90_000))
        assertEquals(DeviceCaptionWindow(83_000, 30_000), second)
        assertEquals(84_000L, schedule.completed(second))
        schedule.completed(requireNotNull(schedule.next(60_000, 7_200_000, 90_000)))
        schedule.completed(requireNotNull(schedule.next(60_000, 7_200_000, 90_000)))
        assertNull(schedule.next(60_000, 7_200_000, 90_000))
    }

    @Test
    fun aSeekKeepsOnlyWorkThatReachesTheDestination() {
        val schedule = DeviceCaptionSchedule()
        schedule.completed(DeviceCaptionWindow(0, 30_000))
        assertFalse(schedule.seek(10_000, null))
        assertFalse(schedule.seek(40_000, DeviceCaptionWindow(28_000, 30_000)))
        assertTrue(schedule.seek(600_000, DeviceCaptionWindow(28_000, 30_000)))
        assertEquals(DeviceCaptionWindow(595_000, 30_000), schedule.next(600_000, 7_200_000, 90_000))
    }

    @Test
    fun theEndOfTheFilmIsNotAskedForAgain() {
        val schedule = DeviceCaptionSchedule()
        val last = requireNotNull(schedule.next(95_000, 100_000, 90_000))
        assertEquals(DeviceCaptionWindow(90_000, 10_000), last)
        schedule.completed(last)
        assertNull(schedule.next(96_000, 100_000, 90_000))
    }

    @Test
    fun pressureShortensOrPausesTheHorizonAndSpeedWidensIt() {
        assertEquals(90_000L, DeviceCaptionSchedule.horizonMs(1f, DeviceCaptionPressure.from(0, false)))
        assertEquals(45_000L, DeviceCaptionSchedule.horizonMs(1f, DeviceCaptionPressure.from(3, false)))
        assertEquals(45_000L, DeviceCaptionSchedule.horizonMs(1f, DeviceCaptionPressure.from(0, true)))
        assertEquals(0L, DeviceCaptionSchedule.horizonMs(1f, DeviceCaptionPressure.from(4, false)))
        assertEquals(180_000L, DeviceCaptionSchedule.horizonMs(3f, DeviceCaptionPressure.Normal))
    }

    @Test
    fun wordsBecomeFilmTimedCuesAndTheOffsetMovesThem() {
        val window = DeviceCaptionWindow(100_000, 30_000)
        val cues = DeviceCaptionCues.cues(listOf(
            DeviceWord(1_000, 1_400, " Hello"), DeviceWord(1_400, 1_900, " there."),
            DeviceWord(2_000, 2_300, " Run"),
        ), window)
        assertEquals(listOf(
            DeviceCaptionCue(101_000, 102_000, "Hello there."), DeviceCaptionCue(102_000, 103_000, "Run"),
        ), cues)
        assertEquals("Hello there.", DeviceCaptionCues.textAt(cues, 101_000, 0))
        assertEquals("", DeviceCaptionCues.textAt(cues, 101_000, 250))
        assertEquals("Hello there.", DeviceCaptionCues.textAt(cues, 102_100, 250))
    }

    @Test
    fun aStoredTrackThatFitsIsAlwaysPreferred() {
        fun track(language: String?, forced: Boolean = false) = SubTrack(1, "subrip", language, forced = forced)
        assertTrue(DeviceCaptionLanguage.storedTrackFits(listOf(track("eng")), "en", "eng"))
        assertTrue(DeviceCaptionLanguage.storedTrackFits(listOf(track("fre")), "ja", "fra"))
        assertTrue(DeviceCaptionLanguage.storedTrackFits(listOf(track(null)), "ja", "eng"))
        assertFalse(DeviceCaptionLanguage.storedTrackFits(listOf(track("eng", forced = true)), "en", "eng"))
        assertFalse(DeviceCaptionLanguage.storedTrackFits(listOf(track("ger")), "en", "eng"))
        assertNull(DeviceCaptionLanguage.normalized("und"))
    }

    @Test
    fun theRecognizerTagPrefersTheViewersRegionAndSaysWhatIsMissing() {
        val inventory = DeviceSpeechInventory(true, true, installed = listOf("en-US"),
            supported = listOf("en-GB", "de-DE"))
        assertEquals(DeviceSpeechSupport.Installed("en-US"), DeviceSpeechEngine.choose(inventory, "en", "GB"))
        assertEquals(DeviceSpeechSupport.Downloadable("de-DE"), DeviceSpeechEngine.choose(inventory, "de", "US"))
        assertTrue(DeviceSpeechEngine.choose(inventory, "ja", "US") is DeviceSpeechSupport.Unavailable)
        assertEquals(DeviceSpeechSupport.Unavailable(DeviceSpeechEngine.NO_RECOGNIZER),
            DeviceSpeechEngine.choose(DeviceSpeechInventory(true, false, problem = DeviceSpeechEngine.NO_RECOGNIZER), "en", "US"))
    }

    @Test
    fun segmentsBecomeWordsOnlyWithSessionTimes() {
        val collector = DeviceRecognitionCollector("en-US", 30_000)
        collector.segment("hi there", listOf(DeviceRecognizedPart(500, "Hi"), DeviceRecognizedPart(900, "there.")))
        collector.segment("go", listOf(DeviceRecognizedPart(9_000, "Go.")))
        assertEquals(listOf(
            DeviceWord(500, 900, " Hi"), DeviceWord(900, 1_500, " there."), DeviceWord(9_000, 9_600, " Go."),
        ), collector.words())
        // Text with no word times, times that restart at each segment, and a
        // recognizer that ignores the segmented session cannot be placed.
        assertThrows(DeviceSpeechRefused::class.java) { collector.segment("late", emptyList()) }
        assertThrows(DeviceSpeechRefused::class.java) {
            collector.segment("again", listOf(DeviceRecognizedPart(100, "again")))
        }
        assertThrows(DeviceSpeechRefused::class.java) { collector.unsegmented("only the first words") }
        assertNull(DeviceSpeechEngine.recognitionFailure(android.speech.SpeechRecognizer.ERROR_NO_MATCH))
    }

    @Test
    fun onlyTheCanonicalWindowDocumentIsRead() {
        val pcm = byteArrayOf(1, 2, 3, 4)
        fun wav(rate: Int) = ByteBuffer.allocate(44 + pcm.size).order(ByteOrder.LITTLE_ENDIAN).apply {
            put("RIFF".toByteArray()); putInt(36 + pcm.size); put("WAVEfmt ".toByteArray()); putInt(16)
            putShort(1); putShort(1); putInt(rate); putInt(rate * 2); putShort(2); putShort(16)
            put("data".toByteArray()); putInt(pcm.size); put(pcm)
        }.array()
        assertEquals(pcm.toList(), DeviceCaptionAudio.samples(wav(16_000)).toList())
        assertThrows(IOException::class.java) { DeviceCaptionAudio.samples(wav(48_000)) }
        assertThrows(IOException::class.java) { DeviceCaptionAudio.samples(wav(16_000).copyOf(30)) }
    }
}
