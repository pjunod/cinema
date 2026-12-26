package tv.plurx.app.player

import android.Manifest
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.os.Build
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.os.PowerManager
import android.speech.ModelDownloadListener
import android.speech.RecognitionListener
import android.speech.RecognitionPart
import android.speech.RecognitionSupport
import android.speech.RecognitionSupportCallback
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.system.Os
import android.system.OsConstants
import androidx.annotation.RequiresApi
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import tv.plurx.app.data.PlurxApi
import java.io.File
import java.io.IOException
import java.nio.channels.WritableByteChannel
import java.util.Locale
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

internal data class DeviceSpeechInventory(
    val apiPresent: Boolean,
    val recognizerPresent: Boolean,
    val installed: List<String> = emptyList(),
    val pending: List<String> = emptyList(),
    val supported: List<String> = emptyList(),
    /** Why the recognizer could not be asked or used, or null. */
    val problem: String? = null,
    /** False once this recognizer version has failed the check: not offered again. */
    val offered: Boolean = true,
)

/**
 * The platform's on-device recognizer (`createOnDeviceSpeechRecognizer`), fed
 * the server's audio window through `EXTRA_AUDIO_SOURCE`. There is deliberately
 * no `createSpeechRecognizer` path: that one may send audio off the device, and
 * these captions never leave it. The app always supplies the film's audio and
 * never names the microphone as a source. A recognizer that ignored the
 * supplied audio could listen through the microphone instead; [deviceRecognition]
 * and [DeviceRecognizerProof] detect that and refuse the recognizer.
 *
 * Android 14 (API 34) is the floor: 31 has the on-device recognizer but no
 * supplied audio, and 33 takes supplied audio but reports no word times, so
 * nothing could be placed on the film clock.
 */
internal object DeviceSpeechEngine {
    const val OS_REQUIREMENT = "On-device captions need Android 14 or newer."
    const val NO_RECOGNIZER = "This device has no on-device speech recognizer."

    /**
     * Android requires this of `SpeechRecognizer` callers, including one that
     * supplies its own audio.
     */
    const val PERMISSION = Manifest.permission.RECORD_AUDIO
    const val PERMISSION_REASON =
        "Android's speech recognizer requires the microphone permission. plurx gives it the film's audio, not the microphone."

    fun permitted(context: Context): Boolean =
        context.checkSelfPermission(PERMISSION) == PackageManager.PERMISSION_GRANTED

    fun intent(tag: String?): Intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
        putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
        if (tag != null) putExtra(RecognizerIntent.EXTRA_LANGUAGE, tag)
    }

    suspend fun inventory(context: Context): DeviceSpeechInventory {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            return DeviceSpeechInventory(apiPresent = false, recognizerPresent = false, problem = OS_REQUIREMENT)
        }
        if (!SpeechRecognizer.isOnDeviceRecognitionAvailable(context)) {
            return DeviceSpeechInventory(apiPresent = true, recognizerPresent = false, problem = NO_RECOGNIZER)
        }
        if (proof(context).verdict() == DeviceRecognizerVerdict.Refused) {
            return DeviceSpeechInventory(true, true, problem = DeviceSpeechNotRead.REFUSED_BEFORE, offered = false)
        }
        return try {
            val value = query(context)
            DeviceSpeechInventory(true, true, value.installedOnDeviceLanguages,
                value.pendingOnDeviceLanguages, value.supportedOnDeviceLanguages)
        } catch (error: DeviceSpeechRefused) {
            DeviceSpeechInventory(true, true, problem = error.message)
        }
    }

    suspend fun support(context: Context, language: String): DeviceSpeechSupport =
        choose(inventory(context), language, Locale.getDefault().country)

    fun choose(inventory: DeviceSpeechInventory, language: String, region: String): DeviceSpeechSupport {
        inventory.problem?.let { return DeviceSpeechSupport.Unavailable(it, inventory.offered) }
        DeviceCaptionLanguage.tag(inventory.installed, language, region)?.let { return DeviceSpeechSupport.Installed(it) }
        DeviceCaptionLanguage.tag(inventory.pending + inventory.supported, language, region)
            ?.let { return DeviceSpeechSupport.Downloadable(it) }
        val name = languageName(language) ?: language
        return DeviceSpeechSupport.Unavailable("This device's on-device recognizer does not support $name.")
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private suspend fun query(context: Context): RecognitionSupport = withContext(Dispatchers.Main.immediate) {
        val recognizer = SpeechRecognizer.createOnDeviceSpeechRecognizer(context)
        try {
            suspendCancellableCoroutine { waiting ->
                recognizer.checkRecognitionSupport(intent(null), context.mainExecutor, object : RecognitionSupportCallback {
                    override fun onSupportResult(recognitionSupport: RecognitionSupport) {
                        if (waiting.isActive) waiting.resume(recognitionSupport)
                    }

                    override fun onError(error: Int) {
                        if (waiting.isActive) waiting.resumeWithException(
                            DeviceSpeechRefused("The recognizer could not list its languages (error $error)."))
                    }
                })
            }
        } finally {
            recognizer.destroy()
        }
    }

    /** Download the system language model. Only ever called from a viewer's own action. */
    suspend fun install(context: Context, tag: String, progress: (Int) -> Unit) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) throw DeviceSpeechRefused(OS_REQUIREMENT)
        withContext(Dispatchers.Main.immediate) {
            val recognizer = SpeechRecognizer.createOnDeviceSpeechRecognizer(context)
            try {
                suspendCancellableCoroutine<Unit> { waiting ->
                    recognizer.triggerModelDownload(intent(tag), context.mainExecutor, object : ModelDownloadListener {
                        override fun onProgress(completedPercent: Int) {
                            if (waiting.isActive) progress(completedPercent.coerceIn(0, 100))
                        }

                        override fun onSuccess() {
                            if (waiting.isActive) waiting.resume(Unit)
                        }

                        override fun onScheduled() {
                            if (waiting.isActive) waiting.resumeWithException(DeviceSpeechRefused(
                                "the system scheduled the download. Try again when it has finished."))
                        }

                        override fun onError(error: Int) {
                            if (waiting.isActive) waiting.resumeWithException(
                                DeviceSpeechRefused("the download failed (error $error)."))
                        }
                    })
                }
            } finally {
                recognizer.destroy()
            }
        }
    }

    /** Words and their times, relative to the start of [wav]. */
    suspend fun transcribe(context: Context, wav: ByteArray, tag: String): List<DeviceWord> {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) throw DeviceSpeechRefused(OS_REQUIREMENT)
        val pcm = DeviceCaptionAudio.samples(wav)
        if (pcm.isEmpty()) return emptyList()
        return withContext(Dispatchers.Main.immediate) {
            deviceRecognition(PlatformRecognizerPort(context), pcm, tag)
        }
    }

    /** The bundled speech clip the recognizer is checked and timed with. */
    suspend fun clip(context: Context): ByteArray =
        withContext(Dispatchers.IO) { context.assets.open("self-test.wav").use { it.readBytes() } }

    fun proof(context: Context): DeviceRecognizerProof = DeviceRecognizerProof(
        DeviceRecognizerFile(File(context.noBackupFilesDir, "device-caption-recognizers")),
    ) { recognizerIdentity(context) }

    /**
     * The system's on-device recognizer and its version, so a verdict is not
     * carried over to an updated one. Null when the device will not say.
     */
    private fun recognizerIdentity(context: Context): String? {
        val id = context.resources.getIdentifier("config_defaultOnDeviceSpeechRecognitionService", "string", "android")
        if (id == 0) return null
        val component = ComponentName.unflattenFromString(context.getString(id)) ?: return null
        val version = try {
            context.packageManager.getPackageInfo(component.packageName, 0).longVersionCode
        } catch (_: PackageManager.NameNotFoundException) {
            return null
        }
        return component.flattenToString() + "@" + version
    }
}

/** One platform recognizer fed through one pipe. Main thread only. */
@RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
private class PlatformRecognizerPort(private val context: Context) : DeviceRecognizerPort {
    // A Linux pipe holds sixteen pages unless someone enlarges it.
    override val pipeBytes: Int = 16 * Os.sysconf(OsConstants._SC_PAGESIZE).toInt()

    override fun open(): DeviceRecognizerCall {
        val (read, write) = ParcelFileDescriptor.createPipe()
        val recognizer = try {
            SpeechRecognizer.createOnDeviceSpeechRecognizer(context)
        } catch (error: RuntimeException) {
            read.close()
            write.close()
            throw error
        }
        return object : DeviceRecognizerCall {
            override val audio: WritableByteChannel = ParcelFileDescriptor.AutoCloseOutputStream(write).channel

            override fun start(tag: String, events: DeviceRecognizerEvents) {
                recognizer.setRecognitionListener(object : RecognitionListener {
                    override fun onSegmentResults(segmentResults: Bundle) =
                        events.segment(texts(segmentResults), parts(segmentResults))
                    override fun onEndOfSegmentedSession() = events.end()
                    override fun onResults(results: Bundle) = events.results(texts(results))
                    override fun onError(error: Int) = events.error(error)
                    override fun onReadyForSpeech(params: Bundle?) = Unit
                    override fun onBeginningOfSpeech() = Unit
                    override fun onRmsChanged(rmsdB: Float) = Unit
                    override fun onBufferReceived(buffer: ByteArray?) = Unit
                    override fun onEndOfSpeech() = Unit
                    override fun onPartialResults(partialResults: Bundle?) = Unit
                    override fun onEvent(eventType: Int, params: Bundle?) = Unit
                })
                recognizer.startListening(DeviceSpeechEngine.intent(tag).apply {
                    putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE, read)
                    putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_CHANNEL_COUNT, 1)
                    putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
                    putExtra(RecognizerIntent.EXTRA_AUDIO_SOURCE_SAMPLING_RATE, DeviceCaptionAudio.SAMPLE_RATE)
                    putExtra(RecognizerIntent.EXTRA_SEGMENTED_SESSION, RecognizerIntent.EXTRA_AUDIO_SOURCE)
                    putExtra(RecognizerIntent.EXTRA_REQUEST_WORD_TIMING, true)
                    putExtra(RecognizerIntent.EXTRA_ENABLE_FORMATTING, RecognizerIntent.FORMATTING_OPTIMIZE_QUALITY)
                    // Stored captions are not censored; neither are these.
                    putExtra(RecognizerIntent.EXTRA_MASK_OFFENSIVE_WORDS, false)
                })
            }

            override fun destroy() {
                recognizer.destroy()
                read.close()
                write.close()
            }
        }
    }

    private fun texts(results: Bundle): String =
        results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()

    private fun parts(results: Bundle): List<DeviceRecognizedPart> =
        results.getParcelableArrayList(SpeechRecognizer.RECOGNITION_PARTS, RecognitionPart::class.java)
            .orEmpty().map { DeviceRecognizedPart(it.timestampMillis, it.formattedText ?: it.rawText) }
}

internal data class DeviceRecognizedPart(val startMs: Long, val text: String)

/**
 * Turns a segmented session's results into timed words, or refuses when they
 * cannot be placed on the film clock. Android reports only where a word starts,
 * so it ends at the next word, or after [WORD_MS] when nothing follows sooner.
 */
internal class DeviceRecognitionCollector(tag: String, private val audioMs: Long) {
    private val spaced = DeviceCaptionLanguage.normalized(tag) !in setOf("ja", "zh", "th")
    private val heard = mutableListOf<DeviceRecognizedPart>()

    fun segment(text: String, parts: List<DeviceRecognizedPart>) {
        val timed = parts.filter { it.text.isNotBlank() }
        if (timed.isEmpty()) {
            if (text.isNotBlank()) throw DeviceSpeechRefused(NO_TIMES)
            return
        }
        // A segment with no times of its own would stack on the window's start.
        // As on Apple, untimed words are not placed: a later such segment is
        // dropped, and a first one of several words means no times at all.
        if (timed.all { it.startMs == 0L }) {
            if (heard.isNotEmpty()) return
            if (timed.size > 1) throw DeviceSpeechRefused(NO_TIMES)
        }
        // Times are promised from the start of the session. Past the audio or
        // going backwards means they are something else.
        var last = heard.lastOrNull()?.startMs ?: 0L
        for (part in timed) {
            if (part.startMs < last || part.startMs > audioMs) throw DeviceSpeechRefused(NO_TIMES)
            last = part.startMs
        }
        heard += timed
    }

    fun words(): List<DeviceWord> = heard.mapIndexed { index, part ->
        val next = heard.getOrNull(index + 1)?.startMs ?: audioMs
        DeviceWord(part.startMs, maxOf(part.startMs, minOf(next, part.startMs + WORD_MS)),
            if (spaced) " " + part.text.trim() else part.text.trim())
    }

    fun unsegmented(text: String): List<DeviceWord> {
        if (text.isNotBlank()) throw DeviceSpeechRefused(
            "this device's recognizer cannot transcribe a film soundtrack.")
        return words()
    }

    companion object {
        const val WORD_MS = 600L
        const val NO_TIMES = "this device's recognizer gives no usable word times."
    }
}

/** The server's window is canonical 16 kHz mono 16-bit WAV. */
internal object DeviceCaptionAudio {
    const val SAMPLE_RATE = 16_000
    const val BYTES_PER_MS = 32L

    /** The `data` chunk of a mono 16-bit 16 kHz WAV document. */
    fun samples(wav: ByteArray): ByteArray {
        fun byte(at: Int) = wav[at].toInt() and 255
        fun word(at: Int) = byte(at) or (byte(at + 1) shl 8)
        fun long(at: Int) = word(at).toLong() or (word(at + 2).toLong() shl 16)
        fun id(at: Int) = String(wav, at, 4, Charsets.US_ASCII)
        fun unreadable() = IOException("The caption audio could not be read.")
        if (wav.size < 12 || id(0) != "RIFF" || id(8) != "WAVE") throw unreadable()
        var offset = 12
        var described = false
        while (offset + 8 <= wav.size) {
            val size = long(offset + 4)
            val body = offset + 8
            if (size > wav.size - body) throw unreadable()
            if (id(offset) == "fmt ") {
                if (size < 16 || word(body) != 1 || word(body + 2) != 1 ||
                    long(body + 4) != SAMPLE_RATE.toLong() || word(body + 14) != 16
                ) throw unreadable()
                described = true
            } else if (id(offset) == "data") {
                if (!described) throw unreadable()
                return wav.copyOfRange(body, body + (size.toInt() and 1.inv()))
            }
            offset = body + size.toInt() + (size.toInt() and 1)
        }
        throw unreadable()
    }
}

/** The device's recognizer and this account's server. */
internal class LiveDeviceCaptionBackend(
    context: Context,
    private val api: () -> PlurxApi,
) : DeviceCaptionBackend {
    private val app = context.applicationContext

    override suspend fun support(language: String) = DeviceSpeechEngine.support(app, language)

    override suspend fun install(tag: String, progress: (Int) -> Unit) = DeviceSpeechEngine.install(app, tag, progress)

    private val proof = DeviceSpeechEngine.proof(app)

    override suspend fun prepareProof(mayDownload: Boolean, progress: (Int) -> Unit) =
        prepareDeviceProof(proof.verdict(), mayDownload,
            { DeviceSpeechEngine.support(app, "en") }, { DeviceSpeechEngine.install(app, it, progress) })

    override suspend fun prove() {
        if (proof.verdict() == DeviceRecognizerVerdict.Proven) return
        val english = DeviceSpeechEngine.support(app, "en") as? DeviceSpeechSupport.Installed
            ?: throw DeviceSpeechRefused("the recognizer cannot be checked without its English model.")
        val clip = DeviceSpeechEngine.clip(app)
        proof.prove { DeviceSpeechEngine.transcribe(app, clip, english.tag) }
    }

    override suspend fun fetch(fileId: Long, audioIndex: Long, window: DeviceCaptionWindow): ByteArray =
        deviceCaptionAudio(api().audioWindow(fileId, audioIndex, window.fromMs, window.durationMs), window)

    override suspend fun transcribe(wav: ByteArray, tag: String) =
        proof.checked { DeviceSpeechEngine.transcribe(app, wav, tag) }

    override fun pressure(): DeviceCaptionPressure = devicePressure(app)

    override suspend fun languages(): List<String> = DeviceSpeechEngine.inventory(app)
        .let { DeviceCaptionLanguage.codes(it.installed + it.pending + it.supported) }
}

internal fun devicePressure(context: Context): DeviceCaptionPressure {
    val power = context.getSystemService(PowerManager::class.java) ?: return DeviceCaptionPressure.Normal
    val thermal = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) power.currentThermalStatus else 0
    return DeviceCaptionPressure.from(thermal, power.isPowerSaveMode)
}

/** Read one window, never more than it can hold. */
internal suspend fun deviceCaptionAudio(
    response: retrofit2.Response<okhttp3.ResponseBody>,
    window: DeviceCaptionWindow,
): ByteArray = withContext(Dispatchers.IO) {
    if (!response.isSuccessful) {
        response.errorBody()?.close()
        throw when (response.code()) {
            401, 403 -> DeviceCaptionUnauthorized()
            503 -> DeviceCaptionBusy(response.headers()["Retry-After"]?.toLongOrNull() ?: 5)
            else -> DeviceCaptionFetchFailed(response.code())
        }
    }
    val limit = window.durationMs * DeviceCaptionAudio.BYTES_PER_MS + 4_096
    val body = response.body() ?: throw DeviceCaptionFetchFailed(response.code())
    body.use {
        val source = it.source()
        source.request(limit + 1)
        if (source.buffer.size > limit) throw DeviceCaptionFetchFailed(response.code())
        source.buffer.readByteArray()
    }
}
