package tv.plurx.app.player

import android.speech.SpeechRecognizer
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.channels.Pipe
import java.nio.channels.WritableByteChannel
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** The evidence that a recognizer used the audio it was given, behind a fake recognizer. */
@OptIn(ExperimentalCoroutinesApi::class)
class DeviceRecognitionTest {
    /** A pipe whose far end reads [reads] bytes and then stops. */
    private class Channel(private val reads: Int, private val buffer: Int) : WritableByteChannel {
        /** Nothing more will happen: all accepted and closed, or blocked. */
        val still = CountDownLatch(1)
        private var accepted = 0
        @Volatile private var open = true
        override fun write(source: ByteBuffer): Int {
            val room = reads + buffer - accepted
            if (room <= 0) {
                still.countDown()
                try { Thread.sleep(60_000) } catch (_: InterruptedException) { throw IOException("interrupted") }
            }
            val taken = minOf(room, source.remaining())
            source.position(source.position() + taken)
            accepted += taken
            return taken
        }
        override fun isOpen() = open
        override fun close() { open = false; still.countDown() }
    }

    private class Recognizer(val channel: WritableByteChannel) : DeviceRecognizerPort, DeviceRecognizerCall {
        override val pipeBytes = PIPE
        override val audio get() = channel
        lateinit var events: DeviceRecognizerEvents
        var destroyed = false
        override fun open() = this
        override fun start(tag: String, events: DeviceRecognizerEvents) { this.events = events }
        override fun destroy() { destroyed = true }
    }

    private fun TestScope.run(reads: Int, answer: DeviceRecognizerEvents.() -> Unit): Pair<Result<List<DeviceWord>>, Recognizer> {
        val channel = Channel(reads, PIPE)
        val recognizer = Recognizer(channel)
        val result = async { runCatching { deviceRecognition(recognizer, ByteArray(SIZE), "en-US") } }
        runCurrent()
        assertTrue(channel.still.await(5, TimeUnit.SECONDS))
        // The writer publishes its count just after the write that blocked it.
        Thread.sleep(20)
        recognizer.events.answer()
        runCurrent()
        return result.getCompleted() to recognizer
    }

    private fun DeviceRecognizerEvents.hello() {
        segment("hi", listOf(DeviceRecognizedPart(500, "hi")))
        end()
    }

    @Test
    fun aRecognizerThatReadEverythingIsBelieved() = runTest {
        val (result, recognizer) = run(SIZE) { hello() }
        assertEquals(listOf(DeviceWord(500, 1_100, " hi")), result.getOrThrow())
        assertTrue(recognizer.destroyed)
        assertEquals(emptyList<DeviceWord>(), run(SIZE) { error(SpeechRecognizer.ERROR_NO_MATCH) }.first.getOrThrow())
    }

    @Test
    fun anyAnswerWithoutReadingTheAudioRefusesTheRecognizer() = runTest {
        val answers = listOf<DeviceRecognizerEvents.() -> Unit>(
            { error(SpeechRecognizer.ERROR_NO_MATCH) },
            { error(SpeechRecognizer.ERROR_SPEECH_TIMEOUT) },
            { error(SpeechRecognizer.ERROR_AUDIO) },
            { end() },
            { results("somebody in the room") },
            { segment("somebody in the room", listOf(DeviceRecognizedPart(10, "somebody"))) },
        )
        for (answer in answers) {
            val (result, recognizer) = run(0, answer)
            assertTrue(result.toString(), result.exceptionOrNull() is DeviceSpeechNotRead)
            assertTrue(recognizer.destroyed)
        }
    }

    @Test
    fun anEarlyNoMatchAfterSomeReadingLeavesTheWindowUntranscribed() = runTest {
        for (code in listOf(SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT)) {
            assertTrue(run(PIPE) { error(code) }.first.exceptionOrNull() is IOException)
        }
    }

    @Test
    fun aShortWindowIsPaddedUntilReadingItCanBeProven() = runTest {
        // One kilobyte fits the pipe whole; an unread one must not look read.
        val channel = Channel(0, PIPE)
        val recognizer = Recognizer(channel)
        val result = async { runCatching { deviceRecognition(recognizer, ByteArray(1_024), "en-US") } }
        runCurrent()
        assertTrue(channel.still.await(5, TimeUnit.SECONDS))
        recognizer.events.error(SpeechRecognizer.ERROR_NO_MATCH)
        runCurrent()
        assertTrue(result.getCompleted().exceptionOrNull() is DeviceSpeechNotRead)
    }

    @Test
    fun networkAndServerErrorsAreRefusalsAndBusyIsNot() = runTest {
        for (code in listOf(SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT,
            SpeechRecognizer.ERROR_SERVER, SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS,
            SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE)) {
            val failure = run(SIZE) { error(code) }.first.exceptionOrNull()
            assertTrue("$code", failure is DeviceSpeechRefused && failure !is DeviceSpeechNotRead)
        }
        assertTrue(run(0) { error(SpeechRecognizer.ERROR_RECOGNIZER_BUSY) }.first.exceptionOrNull() is IOException)
        assertNull(recognitionRefusal(SpeechRecognizer.ERROR_NO_MATCH))
    }

    @Test
    fun cancellingUnblocksTheWriterNobodyReads() = runTest {
        val pipe = Pipe.open()
        val recognizer = Recognizer(pipe.sink())
        var feed: DeviceAudioFeed? = null
        val job = async { deviceRecognition(recognizer, ByteArray(4_000_000), "en-US") { feed = it } }
        runCurrent()
        assertTrue(!requireNotNull(feed).finished(200))
        job.cancel()
        runCurrent()
        assertTrue(requireNotNull(feed).finished(5_000))
        assertTrue(recognizer.destroyed)
        pipe.source().close()
    }

    /** A recognition nobody answers, after the far end read [reads] bytes. */
    private fun TestScope.unanswered(reads: Int, bytes: Int, deadlineMs: Long,
        recognise: suspend (suspend () -> List<DeviceWord>) -> List<DeviceWord> = { it() },
    ): Pair<Throwable?, Recognizer> {
        val channel = Channel(reads, PIPE)
        val recognizer = Recognizer(channel)
        val result = async { runCatching { recognise { deviceRecognition(recognizer, ByteArray(bytes), "en-US") } } }
        runCurrent()
        assertTrue(channel.still.await(5, TimeUnit.SECONDS))
        Thread.sleep(20)
        advanceTimeBy(deadlineMs - 1)
        runCurrent()
        assertTrue("still listening just before the deadline", !result.isCompleted && !recognizer.destroyed)
        advanceTimeBy(1)
        runCurrent()
        val done = result.isCompleted
        if (!done) result.cancel()
        assertTrue("still listening at the deadline", done)
        return result.getCompleted().exceptionOrNull() to recognizer
    }

    @Test
    fun aRecognitionNobodyAnswersEndsAtItsDeadline() = runTest {
        // Thirty seconds of audio, read no faster than real time, and the margin.
        val (read, first) = unanswered(SIZE, SIZE, 45_000)
        assertTrue("$read", read is IOException)
        assertTrue(first.destroyed)
        val (unread, second) = unanswered(0, SIZE, 45_000)
        assertTrue("$unread", unread is DeviceSpeechNotRead)
        assertTrue(second.destroyed)
    }

    @Test
    fun aProofClipNobodyAnswersIsRefusedEvenThoughItWasRead() = runTest {
        val proof = DeviceRecognizerProof(Book(), identity = { "vendor/.Recognizer@1" })
        // The bundled clip is eleven seconds.
        val (failure, recognizer) = unanswered(CLIP, CLIP, 26_000) { proof.prove(recognise = it) }
        assertTrue("$failure", failure is DeviceSpeechNotRead)
        assertTrue(recognizer.destroyed)
        assertEquals(DeviceRecognizerVerdict.Refused, proof.verdict())
    }

    private class Book : DeviceRecognizerBook {
        val held = mutableMapOf<String, DeviceRecognizerVerdict>()
        override fun read(key: String) = held[key]
        override fun write(key: String, verdict: DeviceRecognizerVerdict) { held[key] = verdict }
    }

    private val clip = listOf("And", "so", "my", "fellow", "Americans,", "ask", "not", "what", "your",
        "country", "can", "do", "for", "you.").map { DeviceWord(0, 0, " $it") }

    @Test
    fun aRecognizerVersionIsCheckedOnceAndARefusalSticks() = runTest {
        val book = Book()
        var version = "vendor/.Recognizer@1"
        var runs = 0
        val proof = DeviceRecognizerProof(book, identity = { version })
        proof.prove { runs++; clip }
        proof.prove { runs++; clip }
        assertEquals(1, runs)
        version = "vendor/.Recognizer@2"
        val wrong = runCatching { proof.prove { listOf(DeviceWord(0, 0, "ask your country if you like")) } }
        assertTrue(wrong.exceptionOrNull() is DeviceSpeechNotRead)
        assertEquals(DeviceRecognizerVerdict.Refused, proof.verdict())
        assertTrue(runCatching { proof.prove { runs++; clip } }.isFailure)
        assertEquals(1, runs)
        version = "vendor/.Recognizer@3"
        runCatching { proof.checked<Unit> { throw DeviceSpeechNotRead() } }
        assertEquals(DeviceRecognizerVerdict.Refused, proof.verdict())
        // A plain failure is not evidence against the recognizer.
        version = "vendor/.Recognizer@4"
        runCatching { proof.prove { throw IOException("busy") } }
        assertNull(proof.verdict())
    }

    @Test
    fun theCheckDownloadsEnglishOnlyOnTheViewersChoice() = runTest {
        val installed = mutableListOf<String>()
        suspend fun prepare(mayDownload: Boolean, support: DeviceSpeechSupport) = runCatching {
            prepareDeviceProof(null, mayDownload, { support }, { installed += it })
        }
        assertTrue(prepare(false, DeviceSpeechSupport.Downloadable("en-US")).isFailure)
        assertTrue(prepare(true, DeviceSpeechSupport.Unavailable("no English")).isFailure)
        assertTrue(installed.isEmpty())
        assertTrue(prepare(true, DeviceSpeechSupport.Downloadable("en-US")).isSuccess)
        assertEquals(listOf("en-US"), installed)
    }

    private companion object {
        const val PIPE = 65_536
        const val SIZE = 960_000
        const val CLIP = 352_000
    }
}
