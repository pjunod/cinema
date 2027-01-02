package tv.plurx.app.player

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import tv.plurx.app.data.SubTrack

/** What this device can do for one spoken language. */
internal sealed interface DeviceSpeechSupport {
    data class Installed(val tag: String) : DeviceSpeechSupport

    /** Supported, but the system language model has to be downloaded first. */
    data class Downloadable(val tag: String) : DeviceSpeechSupport

    /** [offered] false hides the menu entry: the recognizer failed its check. */
    data class Unavailable(val reason: String, val offered: Boolean = true) : DeviceSpeechSupport
}

/** The server has no CPU thread free; ask again. */
internal class DeviceCaptionBusy(val seconds: Long) : Exception("The server is busy.")

/** Sign-in no longer allows this read. */
internal class DeviceCaptionUnauthorized : Exception("Sign in again to use captions.")

internal class DeviceCaptionFetchFailed(status: Int) : Exception("The server refused the caption audio ($status).")

/** The recognizer cannot do this; asking again would answer the same. */
internal open class DeviceSpeechRefused(message: String) : Exception(message)

/** What the session needs from the outside, so tests can stand in for the recognizer and the server. */
internal interface DeviceCaptionBackend {
    suspend fun support(language: String): DeviceSpeechSupport
    suspend fun install(tag: String, progress: (Int) -> Unit)

    /** Whatever the recognizer check needs downloaded, before any recognition. */
    suspend fun prepareProof(mayDownload: Boolean, progress: (Int) -> Unit)

    /**
     * Check that the recognizer transcribes audio it is given, on the bundled
     * clip, unless this recognizer version already has. No film audio is
     * recognized before this returns.
     */
    suspend fun prove()
    suspend fun fetch(fileId: Long, audioIndex: Long, window: DeviceCaptionWindow): ByteArray
    suspend fun transcribe(wav: ByteArray, tag: String): List<DeviceWord>
    fun pressure(): DeviceCaptionPressure

    /** Spoken languages the recognizer offers, for a soundtrack that names none. */
    suspend fun languages(): List<String>
}

/** The last measured speed, for Settings → Developer. In memory only. */
internal object DeviceCaptionStats {
    /** Audio seconds transcribed per second of work; above 1 keeps up. */
    var lastRealtimeFactor: Double? = null
        private set

    fun record(audioMs: Long, elapsedMs: Long) {
        if (audioMs > 0 && elapsedMs > 0) lastRealtimeFactor = audioMs.toDouble() / elapsedMs
    }
}

/**
 * Captions for one playback, recognized on this device from audio windows
 * fetched ahead of the playhead. It never touches the player, the playback
 * session or the server's caption work, and its cues stay in memory here.
 *
 * It belongs to the screen, not to one controller: a quality change builds a
 * new controller, which rebinds its [Source] and the captions carry on.
 */
internal class DeviceCaptionSession(
    private val scope: CoroutineScope,
    private val now: () -> Long = { System.nanoTime() / 1_000_000 },
) {
    data class Sample(
        /** Where the viewer is: the destination while a seek is outstanding, the player's clock otherwise. */
        val positionMs: Long,
        val rate: Float,
        /** The audio offset the playing delivery applies (positive = later). */
        val audioOffsetMs: Long,
    )

    class Source(
        val fileId: Long,
        val audioIndex: Long,
        val language: String?,
        val durationMs: () -> Long,
        val sample: () -> Sample,
        val current: () -> Boolean,
        val backend: DeviceCaptionBackend,
        /** The player's notice banner. */
        val notify: (String) -> Unit,
    )

    var selected by mutableStateOf(false)
        private set

    /**
     * The language picked while Android was still asking for the microphone.
     * Only the permission answer reads it; nothing draws it.
     */
    var languageAwaitingPermission: String? = null

    /** The caption on screen now, or empty. */
    var text by mutableStateOf("")
        private set

    /** Why captions are not on screen right now, or null while they are. */
    var notice: String? = null
        private set

    /** What this device can do for the playing soundtrack; null until known or when it names no language. */
    var support by mutableStateOf<DeviceSpeechSupport?>(null)
        private set

    /** The menu is asking which language the soundtrack speaks. */
    var choosingLanguage by mutableStateOf(false)

    /** What that question offers. */
    var languages by mutableStateOf<List<String>>(emptyList())
        private set

    var source by mutableStateOf<Source?>(null)
        private set

    /** The first answer about this soundtrack has arrived. */
    var probed by mutableStateOf(false)
        private set

    private var started = true
    private var pictureInPicture = false

    /** Whether captions can be drawn: nothing is fetched or recognized while they cannot. */
    private val drawn = MutableStateFlow(true)

    private var schedule = DeviceCaptionSchedule()
    private var inFlight: DeviceCaptionWindow? = null
    private var cues: List<DeviceCaptionCue> = emptyList()
    private var chosenLanguage by mutableStateOf<String?>(null)

    /** Only the viewer's own choice may start a language model download. */
    private var mayDownload = false
    private var loop: Job? = null
    private var ticker: Job? = null
    private var probe: Job? = null
    private var generation = 0

    val language: String? get() = chosenLanguage ?: source?.language

    fun configure(next: Source) {
        val previous = source
        if (previous != null && previous.fileId == next.fileId && previous.audioIndex == next.audioIndex) {
            source = next
            // The window in flight belongs to the previous controller; what is
            // already transcribed is the same film and stays.
            if (selected) restart()
            return
        }
        val wasSelected = selected && previous?.fileId == next.fileId
        retire()
        source = next
        probe = scope.launch {
            // With no language tag only a device-wide refusal is worth showing.
            val value = next.backend.support(next.language ?: "en")
            if (source?.audioIndex != next.audioIndex) return@launch
            probed = true
            if (next.language != null || value is DeviceSpeechSupport.Unavailable) support = value
            if (next.language != null) return@launch
            val offered = next.backend.languages()
            if (source?.audioIndex == next.audioIndex) languages = offered
        }
        // A soundtrack change keeps captions on when the new one says what it
        // speaks; otherwise the viewer has to choose again.
        if (!wasSelected) return
        if (next.language != null) select(mayDownload = false)
        else say("This soundtrack names no language. Choose Caption on this device again.")
    }

    /**
     * The viewer's own choice to caption here. [language] is what they chose
     * when the soundtrack names none.
     */
    fun start(language: String? = null) {
        if (source == null) return
        if (language != null) chosenLanguage = language
        if (this.language == null) {
            // Cleared first so that asking again is said again.
            notice = null
            say("Choose the spoken language.")
            return
        }
        select(mayDownload = true)
    }

    private fun select(mayDownload: Boolean) {
        this.mayDownload = mayDownload
        selected = true
        ticker?.cancel()
        ticker = scope.launch {
            while (true) {
                drawn.first { it }
                render()
                delay(RENDER_MS)
            }
        }
        restart()
    }

    /** Captions cannot continue: stop showing them as selected and say why. */
    private fun stop(reason: String) {
        deselect()
        say(reason)
    }

    private fun refuse(error: Exception) {
        if (error is DeviceSpeechNotRead) {
            support = DeviceSpeechSupport.Unavailable(error.message.orEmpty(), offered = false)
        }
        stop("Captions on this device stopped: ${error.message}")
    }

    fun deselect() {
        generation += 1
        loop?.cancel(); loop = null
        ticker?.cancel(); ticker = null
        selected = false; text = ""; notice = null
        cues = emptyList(); schedule = DeviceCaptionSchedule(); inFlight = null
    }

    fun retire() {
        deselect()
        probe?.cancel(); probe = null
        source = null; support = null; chosenLanguage = null; choosingLanguage = false
        languages = emptyList(); mayDownload = false; probed = false
    }

    /** The activity is started (visible). */
    fun setStarted(value: Boolean) {
        started = value
        presentationChanged()
    }

    /** Captions are not drawn over a picture-in-picture window. */
    fun setPictureInPicture(value: Boolean) {
        pictureInPicture = value
        presentationChanged()
    }

    private fun presentationChanged() {
        val next = started && !pictureInPicture
        if (next == drawn.value) return
        drawn.value = next
        if (next) return
        text = ""
        // Cancel the window in flight; the new loop waits to be drawn. A model
        // download has none, and is left to finish.
        if (selected && inFlight != null) restart()
    }

    /** A viewer seek drops work that no longer reaches the destination. */
    fun seek(positionMs: Long) {
        if (!selected) return
        if (schedule.seek(positionMs, inFlight)) {
            cues = emptyList()
            text = ""
            restart()
        }
    }

    private fun say(message: String?) {
        if (message == notice) return
        notice = message
        if (message != null) source?.notify?.invoke(message)
    }

    private fun restart() {
        generation += 1
        loop?.cancel()
        inFlight = null
        val captured = generation
        loop = scope.launch { run(captured) }
    }

    private fun current(captured: Int): Boolean = captured == generation && source?.current?.invoke() == true

    private fun render() {
        val playing = source?.takeIf { selected && it.current() } ?: return
        val sample = playing.sample()
        text = DeviceCaptionCues.textAt(cues, sample.positionMs, sample.audioOffsetMs)
    }

    private suspend fun run(captured: Int) {
        val bound = source ?: return
        val spoken = language ?: return
        drawn.first { it }
        say("Preparing captions on this device")
        var value = bound.backend.support(spoken)
        if (!current(captured)) return
        support = value
        if (value is DeviceSpeechSupport.Downloadable) {
            if (!mayDownload) {
                stop("This soundtrack's language needs a model download. Choose Caption on this device to start it.")
                return
            }
            say("Downloading the language model")
            try {
                bound.backend.install(value.tag) { percent ->
                    if (generation == captured) say("Downloading the language model ($percent%)")
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                if (current(captured)) stop("The language model is not ready: ${error.message}")
                return
            }
            if (!current(captured)) return
            value = DeviceSpeechSupport.Installed(value.tag)
            support = value
            say("Preparing captions on this device")
        }
        if (value !is DeviceSpeechSupport.Installed) {
            if (value is DeviceSpeechSupport.Unavailable) stop(value.reason)
            return
        }
        drawn.first { it }
        if (!current(captured)) return
        try {
            bound.backend.prepareProof(mayDownload) { percent ->
                if (generation == captured) say("Downloading the English model to check the recognizer ($percent%)")
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (current(captured)) refuse(error)
            return
        }
        var failures = 0
        while (current(captured)) {
            drawn.first { it }
            val sample = bound.sample()
            val pressure = bound.backend.pressure()
            val horizon = DeviceCaptionSchedule.horizonMs(sample.rate, pressure)
            val next = schedule.next(sample.positionMs, bound.durationMs(), horizon)
            if (next == null) {
                if (pressure == DeviceCaptionPressure.Paused) say("Captions paused while this device cools.")
                delay(1_000)
                continue
            }
            inFlight = next
            if (schedule.covered?.contains(sample.positionMs) == false) say("Catching up on this device")
            try {
                bound.backend.prove()
                if (!current(captured)) return
                val audio = bound.backend.fetch(bound.fileId, bound.audioIndex, next)
                if (!current(captured)) return
                val began = now()
                val words = bound.backend.transcribe(audio, value.tag)
                if (!current(captured)) return
                DeviceCaptionStats.record(next.durationMs, now() - began)
                val seam = schedule.completed(next)
                cues = DeviceCaptionSchedule.merge(cues, DeviceCaptionCues.cues(words, next), seam)
                val floor = schedule.prune(bound.sample().positionMs)
                cues = cues.filter { it.endMs >= floor }
                inFlight = null
                failures = 0
                say(null)
                render()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                if (!current(captured)) return
                inFlight = null
                when (error) {
                    is DeviceCaptionBusy -> {
                        say("The server is busy. Captions will continue shortly.")
                        delay(error.seconds.coerceIn(1, 60) * 1_000)
                    }
                    is DeviceCaptionUnauthorized -> {
                        retire()
                        return
                    }
                    is DeviceSpeechRefused -> {
                        refuse(error)
                        return
                    }
                    else -> {
                        failures += 1
                        // Three retries, then say so.
                        if (failures > RETRY_MS.size) {
                            stop("Captions on this device stopped: ${error.message}")
                            return
                        }
                        delay(RETRY_MS[failures - 1])
                    }
                }
            }
        }
    }

    private companion object {
        const val RENDER_MS = 100L
        val RETRY_MS = longArrayOf(1_000, 2_000, 4_000)
    }
}

/** What a tap on the caption entry does. */
internal sealed interface DeviceCaptionTap {
    data object Stop : DeviceCaptionTap
    /** The device has not answered yet; in particular, ask for no permission. */
    data object Wait : DeviceCaptionTap
    data class Explain(val reason: String) : DeviceCaptionTap
    data object AskLanguage : DeviceCaptionTap
    data object RequestPermission : DeviceCaptionTap
    data object Start : DeviceCaptionTap
}

internal fun deviceCaptionTap(
    selected: Boolean,
    probed: Boolean,
    support: DeviceSpeechSupport?,
    /** The language picked in this tap, or null for the entry itself. */
    picked: String?,
    language: String?,
    permitted: Boolean,
): DeviceCaptionTap = when {
    selected && picked == null -> DeviceCaptionTap.Stop
    support is DeviceSpeechSupport.Unavailable -> DeviceCaptionTap.Explain(support.reason)
    !probed -> DeviceCaptionTap.Wait
    picked == null && language == null -> DeviceCaptionTap.AskLanguage
    !permitted -> DeviceCaptionTap.RequestPermission
    else -> DeviceCaptionTap.Start
}

/** After a refused permission request: "don't ask again" leaves only system settings. */
internal fun deviceCaptionPermissionNotice(canAskAgain: Boolean): String =
    if (canAskAgain) DeviceSpeechEngine.PERMISSION_REASON
    else "Allow the microphone permission for plurx in Android Settings, under Apps, to use device captions."

/** Only this account's own files with a soundtrack: a shared library's audio is not offered. */
internal fun deviceCaptionsEligible(hasSoundtrack: Boolean, shared: Boolean): Boolean = hasSoundtrack && !shared

/**
 * Device captions are offered only when no stored or server-generated track
 * serves this viewer; those are always preferred.
 */
internal fun offersDeviceCaptions(
    selected: Boolean,
    hasSource: Boolean,
    support: DeviceSpeechSupport?,
    serverCaptions: Boolean,
    storedAiTrack: Boolean,
    tracks: List<SubTrack>,
    deliveredRange: String?,
    spoken: String?,
    preferred: String?,
    burnKeepsHdr10: Boolean = false,
): Boolean {
    if (selected) return true
    if (!hasSource || serverCaptions || storedAiTrack) return false
    if ((support as? DeviceSpeechSupport.Unavailable)?.offered == false) return false
    val usable = tracks.filterNot { subtitleBurnWouldDiscardHdr(it, deliveredRange, burnKeepsHdr10) }
    return !DeviceCaptionLanguage.storedTrackFits(usable, spoken, preferred)
}
