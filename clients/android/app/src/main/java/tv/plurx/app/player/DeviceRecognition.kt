package tv.plurx.app.player

import android.speech.SpeechRecognizer
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.channels.WritableByteChannel
import kotlin.concurrent.thread
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

/*
 * One recognition of supplied audio, and the evidence that the recognizer used
 * that audio and not the microphone (docs/features/DEVICE-CAPTIONS.md). No
 * platform recognizer here, so tests can stand in for it.
 */

/** The recognizer is not using the audio it is given; it is not used again. */
internal class DeviceSpeechNotRead(message: String = NOT_READ) : DeviceSpeechRefused(message) {
    companion object {
        const val NOT_READ = "this device's recognizer did not read the supplied audio."
        const val WRONG_WORDS = "this device's recognizer did not transcribe the supplied clip."
        const val NO_ANSWER = "this device's recognizer did not finish transcribing the supplied clip in time."
        const val REFUSED_BEFORE = "This device's speech recognizer did not use the audio it was given."
    }
}

/**
 * The recognizer read the audio but had not answered by the deadline. A film
 * window is retried; the proof clip is refused.
 */
internal class DeviceRecognitionExpired : IOException("the recognizer did not answer in time")

/**
 * How long past its audio's own length a recognition may stay open. A
 * recognizer may read no faster than real time, so the audio's duration is the
 * floor; this covers starting it, loading its model on a slow television box,
 * and finishing the last words after the audio ends. Fifteen seconds is a
 * judgement, not a measurement on a device. It also bounds how long a
 * recognizer that ignores the supplied audio can listen.
 */
internal const val DEVICE_RECOGNITION_MARGIN_MS = 15_000L

internal interface DeviceRecognizerEvents {
    fun segment(text: String, parts: List<DeviceRecognizedPart>)
    fun end()
    fun results(text: String)
    fun error(code: Int)
}

/** One recognizer and the pipe it reads. */
internal interface DeviceRecognizerCall {
    /** The write end; must be interruptible. */
    val audio: WritableByteChannel
    fun start(tag: String, events: DeviceRecognizerEvents)

    /** Cancel and destroy the recognizer and close the pipe. */
    fun destroy()
}

internal interface DeviceRecognizerPort {
    /** What the pipe accepts with nobody reading it. */
    val pipeBytes: Int
    fun open(): DeviceRecognizerCall
}

/**
 * Writes the audio on its own thread and records how far it got. Bytes beyond
 * the pipe's buffer can only be accepted when the other end has read.
 */
internal class DeviceAudioFeed(private val audio: WritableByteChannel, private val pcm: ByteArray) {
    @Volatile var written = 0
        private set

    /** Everything was accepted. */
    @Volatile var complete = false
        private set

    private val writer = thread(start = false, name = "plurx-caption-audio", isDaemon = true) {
        try {
            // Closing the write end is what ends the session.
            audio.use {
                val buffer = ByteBuffer.wrap(pcm)
                while (buffer.position() < pcm.size) {
                    buffer.limit(minOf(pcm.size, buffer.position() + CHUNK))
                    it.write(buffer)
                    written = buffer.position()
                }
                complete = true
            }
        } catch (_: IOException) {
            // The recognizer stopped reading, or [stop] interrupted the write.
        }
    }

    fun start() = writer.start()

    /** Unblocks a write nobody is reading. */
    fun stop() = writer.interrupt()

    fun finished(withinMs: Long): Boolean {
        writer.join(withinMs)
        return !writer.isAlive
    }

    private companion object {
        const val CHUNK = 4_096
    }
}

/**
 * Words and their times for [pcm]. An answer counts only when the recognizer
 * provably read the audio:
 *
 * - all of it accepted: the result stands;
 * - part of it (more than the pipe holds): it read and gave up early, so the
 *   window is not transcribed and is retried;
 * - no more than the pipe holds: it may be listening to something else, so it
 *   is destroyed at once and refused.
 *
 * Nothing stays open past the audio's duration plus
 * [DEVICE_RECOGNITION_MARGIN_MS]: an unanswered recognition is destroyed, then
 * retried if the audio was read ([DeviceRecognitionExpired]) and refused if not.
 */
internal suspend fun deviceRecognition(
    port: DeviceRecognizerPort,
    pcm: ByteArray,
    tag: String,
    onFeed: (DeviceAudioFeed) -> Unit = {},
): List<DeviceWord> {
    // Trailing silence makes a short window large enough to prove anything.
    val audio = if (pcm.size < port.pipeBytes * 2) pcm.copyOf(port.pipeBytes * 2) else pcm
    val call = port.open()
    val feed = DeviceAudioFeed(call.audio, audio)
    val deadlineMs = audio.size / DeviceCaptionAudio.BYTES_PER_MS + DEVICE_RECOGNITION_MARGIN_MS
    try {
        return withTimeoutOrNull(deadlineMs) { suspendCancellableCoroutine { waiting ->
            val collector = DeviceRecognitionCollector(tag, audio.size / DeviceCaptionAudio.BYTES_PER_MS)
            fun fail(error: Exception) {
                if (waiting.isActive) waiting.resumeWithException(error)
            }
            fun consumed() = feed.written > port.pipeBytes
            fun settle(answer: () -> List<DeviceWord>) {
                if (!waiting.isActive) return
                when {
                    feed.complete -> try {
                        waiting.resume(answer())
                    } catch (error: DeviceSpeechRefused) {
                        fail(error)
                    }
                    consumed() -> fail(IOException("the recognizer stopped before reading all of the audio"))
                    else -> fail(DeviceSpeechNotRead())
                }
            }
            call.start(tag, object : DeviceRecognizerEvents {
                override fun segment(text: String, parts: List<DeviceRecognizedPart>) {
                    if (!waiting.isActive) return
                    // Words before any audio can have been read came from elsewhere.
                    if (!consumed() && (text.isNotBlank() || parts.isNotEmpty())) return fail(DeviceSpeechNotRead())
                    try {
                        collector.segment(text, parts)
                    } catch (error: DeviceSpeechRefused) {
                        fail(error)
                    }
                }

                override fun end() = settle { collector.words() }

                // A recognizer that ignores the segmented session answers once,
                // for the first utterance only.
                override fun results(text: String) = settle { collector.unsegmented(text) }

                override fun error(code: Int) {
                    val refused = recognitionRefusal(code)
                    when {
                        refused != null -> fail(refused)
                        // It never took the session, so it heard nothing: retry.
                        code in NOT_STARTED -> fail(IOException("the recognizer failed (error $code)"))
                        code == SpeechRecognizer.ERROR_NO_MATCH || code == SpeechRecognizer.ERROR_SPEECH_TIMEOUT ->
                            settle { collector.words() }
                        consumed() -> fail(IOException("the recognizer failed (error $code)"))
                        else -> fail(DeviceSpeechNotRead())
                    }
                }
            })
            feed.start()
            onFeed(feed)
        } } ?: throw if (feed.written > port.pipeBytes) DeviceRecognitionExpired() else DeviceSpeechNotRead()
    } finally {
        feed.stop()
        call.destroy()
    }
}

private val NOT_STARTED = setOf(
    SpeechRecognizer.ERROR_CLIENT, SpeechRecognizer.ERROR_RECOGNIZER_BUSY,
    SpeechRecognizer.ERROR_TOO_MANY_REQUESTS, SpeechRecognizer.ERROR_SERVER_DISCONNECTED,
)

/** Errors that would answer the same again. An on-device recognizer needs no network. */
internal fun recognitionRefusal(code: Int): DeviceSpeechRefused? = when (code) {
    SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> DeviceSpeechRefused(DeviceSpeechEngine.PERMISSION_REASON)
    SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED, SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE ->
        DeviceSpeechRefused("the recognizer no longer offers this language.")
    SpeechRecognizer.ERROR_NETWORK_TIMEOUT, SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_SERVER ->
        DeviceSpeechRefused("the on-device recognizer asked for the network.")
    else -> null
}

internal enum class DeviceRecognizerVerdict { Proven, Refused }

internal interface DeviceRecognizerBook {
    fun read(key: String): DeviceRecognizerVerdict?
    fun write(key: String, verdict: DeviceRecognizerVerdict)
}

/** One line a recognizer version, kept out of backups. */
internal class DeviceRecognizerFile(private val file: File) : DeviceRecognizerBook {
    private fun entries(): Map<String, String> = try {
        file.readLines().mapNotNull { line ->
            line.split('\t', limit = 2).takeIf { it.size == 2 }?.let { it[1] to it[0] }
        }.toMap()
    } catch (_: IOException) {
        emptyMap()
    }

    override fun read(key: String): DeviceRecognizerVerdict? =
        DeviceRecognizerVerdict.entries.firstOrNull { it.name == entries()[key] }

    override fun write(key: String, verdict: DeviceRecognizerVerdict) {
        val next = entries() + (key to verdict.name)
        try {
            file.writeText(next.entries.joinToString("") { "${it.value}\t${it.key}\n" })
        } catch (_: IOException) {
            // Not remembered: the check runs again, which is the safe direction.
        }
    }
}

/**
 * What is known about the installed recognizer version. A recognizer whose
 * version cannot be read is remembered for this process only.
 */
internal class DeviceRecognizerProof(
    private val book: DeviceRecognizerBook,
    private val unidentified: DeviceRecognizerBook = ForThisProcess,
    private val identity: () -> String?,
) {
    private fun target(): Pair<DeviceRecognizerBook, String> =
        identity()?.let { book to it } ?: (unidentified to "unidentified")

    fun verdict(): DeviceRecognizerVerdict? = target().let { (kept, key) -> kept.read(key) }

    private fun record(verdict: DeviceRecognizerVerdict) = target().let { (kept, key) -> kept.write(key, verdict) }

    /** Remember a recognizer caught not reading its audio. */
    suspend fun <T> checked(recognise: suspend () -> T): T = try {
        recognise()
    } catch (error: DeviceSpeechNotRead) {
        record(DeviceRecognizerVerdict.Refused)
        throw error
    }

    /** Recognize the bundled clip and require its words. [again] repeats a passed check. */
    suspend fun prove(again: Boolean = false, recognise: suspend () -> List<DeviceWord>): List<DeviceWord> {
        when (verdict()) {
            DeviceRecognizerVerdict.Refused -> throw DeviceSpeechNotRead(DeviceSpeechNotRead.REFUSED_BEFORE)
            DeviceRecognizerVerdict.Proven -> if (!again) return emptyList()
            null -> Unit
        }
        val words = try {
            checked(recognise)
        } catch (_: DeviceRecognitionExpired) {
            // Unlike a film window, the check is not retried: each try is
            // another stretch in which the recognizer could be listening.
            record(DeviceRecognizerVerdict.Refused)
            throw DeviceSpeechNotRead(DeviceSpeechNotRead.NO_ANSWER)
        }
        if (!deviceProofHeard(words)) {
            record(DeviceRecognizerVerdict.Refused)
            throw DeviceSpeechNotRead(DeviceSpeechNotRead.WRONG_WORDS)
        }
        record(DeviceRecognizerVerdict.Proven)
        return words
    }

    private object ForThisProcess : DeviceRecognizerBook {
        private val held = java.util.concurrent.ConcurrentHashMap<String, DeviceRecognizerVerdict>()
        override fun read(key: String) = held[key]
        override fun write(key: String, verdict: DeviceRecognizerVerdict) { held[key] = verdict }
    }
}

/**
 * The bundled clip (self-test.wav) says "And so, my fellow Americans, ask not
 * what your country can do for you". The first three are the fixture's own
 * expected words; the fourth keeps ordinary room talk from passing.
 */
internal fun deviceProofHeard(words: List<DeviceWord>): Boolean {
    val heard = words.joinToString(" ") { it.text }.lowercase().split(Regex("[^a-z]+")).toSet()
    return heard.containsAll(listOf("ask", "country", "you", "americans"))
}

/** Before any recognition: the check runs on English, which may need its model. */
internal suspend fun prepareDeviceProof(
    verdict: DeviceRecognizerVerdict?,
    mayDownload: Boolean,
    english: suspend () -> DeviceSpeechSupport,
    install: suspend (String) -> Unit,
) {
    if (verdict == DeviceRecognizerVerdict.Proven) return
    if (verdict == DeviceRecognizerVerdict.Refused) throw DeviceSpeechNotRead(DeviceSpeechNotRead.REFUSED_BEFORE)
    when (val support = english()) {
        is DeviceSpeechSupport.Installed -> Unit
        is DeviceSpeechSupport.Downloadable -> {
            if (!mayDownload) throw DeviceSpeechRefused(
                "checking this recognizer needs its English model. Choose Caption on this device to download it.")
            install(support.tag)
        }
        is DeviceSpeechSupport.Unavailable -> throw DeviceSpeechRefused(
            "this recognizer cannot be checked without English. ${support.reason}")
    }
}
