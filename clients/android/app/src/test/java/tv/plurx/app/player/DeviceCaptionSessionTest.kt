package tv.plurx.app.player

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.currentTime
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException

@OptIn(ExperimentalCoroutinesApi::class)
class DeviceCaptionSessionTest {
    private class Backend : DeviceCaptionBackend {
        var support: DeviceSpeechSupport = DeviceSpeechSupport.Installed("en-US")
        var failure: Exception? = null
        var pressure = DeviceCaptionPressure.Normal
        val fetched = mutableListOf<DeviceCaptionWindow>()
        val installed = mutableListOf<String>()
        override suspend fun support(language: String) = support
        override suspend fun install(tag: String, progress: (Int) -> Unit) { progress(50); installed += tag }
        override suspend fun fetch(fileId: Long, audioIndex: Long, window: DeviceCaptionWindow): ByteArray {
            fetched += window
            failure?.let { throw it }
            return ByteArray(0)
        }
        override suspend fun transcribe(wav: ByteArray, tag: String) =
            listOf(DeviceWord(6_000, 6_500, " Window ${fetched.size}."))
        override fun pressure() = pressure
        override suspend fun languages() = listOf("de", "en")
    }

    private class Player {
        var position = 60_000L
        var live = true
        val notices = mutableListOf<String>()
    }

    private fun source(backend: Backend, player: Player, audio: Long = 1, language: String? = "en") =
        DeviceCaptionSession.Source(7, audio, language, { 7_200_000 },
            { DeviceCaptionSession.Sample(player.position, 1f, 0) }, { player.live }, backend, { player.notices += it })

    private fun TestScope.session() = DeviceCaptionSession(this) { currentTime }

    @Test
    fun captionsFollowThePlayersOwnPositionThroughASeek() = runTest {
        val backend = Backend(); val player = Player(); val captions = session()
        captions.configure(source(backend, player))
        captions.start()
        runCurrent()
        assertEquals(listOf(55_000L, 83_000L, 111_000L, 139_000L), backend.fetched.map { it.fromMs })
        player.position = 61_200
        advanceTimeBy(150); runCurrent()
        assertEquals("Window 1.", captions.text)
        player.position = 600_000
        captions.seek(600_000)
        runCurrent()
        assertEquals(595_000L, backend.fetched[4].fromMs)
        captions.retire()
    }

    @Test
    fun aFailingWindowIsRetriedThriceThenTurnsCaptionsOff() = runTest {
        val backend = Backend().apply { failure = IOException("no route") }
        val player = Player(); val captions = session()
        captions.configure(source(backend, player))
        captions.start()
        runCurrent()
        for ((delay, attempts) in listOf(1_000L to 2, 2_000L to 3, 4_000L to 4)) {
            advanceTimeBy(delay); runCurrent()
            assertEquals(attempts, backend.fetched.size)
        }
        assertFalse(captions.selected)
        assertEquals("Captions on this device stopped: no route", player.notices.last())
        captions.retire()
    }

    @Test
    fun aBusyServerIsAskedAgainAndARefusingRecognizerIsNot() = runTest {
        val backend = Backend().apply { failure = DeviceCaptionBusy(5) }
        val player = Player(); val captions = session()
        captions.configure(source(backend, player))
        captions.start()
        advanceTimeBy(5_001); runCurrent()
        assertEquals(2, backend.fetched.size)
        assertTrue(captions.selected)
        backend.failure = DeviceSpeechRefused("no word times.")
        advanceTimeBy(5_000); runCurrent()
        assertEquals(3, backend.fetched.size)
        assertFalse(captions.selected)
        captions.retire()
    }

    @Test
    fun onlyTheViewersChoiceDownloadsAModel() = runTest {
        val backend = Backend(); val player = Player(); val captions = session()
        captions.configure(source(backend, player))
        captions.start()
        runCurrent()
        backend.support = DeviceSpeechSupport.Downloadable("de-DE")
        captions.configure(source(backend, player, audio = 2, language = "de"))
        runCurrent()
        assertTrue(backend.installed.isEmpty())
        assertFalse(captions.selected)
        assertTrue(player.notices.last().contains("needs a model download"))
        captions.start()
        runCurrent()
        assertEquals(listOf("de-DE"), backend.installed)
        assertTrue(captions.selected)
        captions.retire()
    }

    @Test
    fun anUntaggedSoundtrackAsksWhichLanguageItSpeaks() = runTest {
        val backend = Backend(); val player = Player(); val captions = session()
        captions.configure(source(backend, player, language = null))
        runCurrent()
        assertEquals(listOf("de", "en"), captions.languages)
        assertNull(captions.support)
        captions.start()
        assertFalse(captions.selected)
        assertEquals("Choose the spoken language.", player.notices.last())
        captions.start("de")
        runCurrent()
        assertTrue(captions.selected)
        captions.retire()
    }

    @Test
    fun aRebuiltPlayerCarriesTheCaptionsOn() = runTest {
        val backend = Backend(); val player = Player(); val captions = session()
        captions.configure(source(backend, player))
        captions.start()
        runCurrent()
        player.live = false
        advanceTimeBy(1_000); runCurrent()
        val next = Player().apply { position = 61_200 }
        captions.configure(source(backend, next))
        advanceTimeBy(100); runCurrent()
        assertEquals("Window 1.", captions.text)
        assertEquals(4, backend.fetched.size)
        captions.retire()
    }

    @Test
    fun aCriticalThermalStatusPausesAndSaysSo() = runTest {
        val backend = Backend().apply { pressure = DeviceCaptionPressure.Paused }
        val player = Player(); val captions = session()
        captions.configure(source(backend, player))
        captions.start()
        runCurrent()
        assertTrue(backend.fetched.isEmpty())
        assertEquals("Captions paused while this device cools.", player.notices.last())
        captions.retire()
    }
}
