package tv.plurx.app.player

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import tv.plurx.app.data.PlaybackSessionStatus

/**
 * The server status poll's latest answer for one session, as the playback-info
 * panel reads it (design §2.7).
 *
 * A failed request keeps the last real sample: playback's own recovery reads
 * it too, and a completed session may disappear before the player finishes
 * its buffered tail. The failure is recorded beside it, so the panel draws the
 * sample with its age at once and one Data availability reason; with no
 * sample, the reason alone. The next answer clears the failure, and a new
 * session clears both. An answer or a failure for any session other than the
 * one being polled is late and is discarded.
 *
 * Each session's first answer also says whether it plays a finished
 * conversion: decided once per session id and kept across a new session, so a
 * transcode that finishes while it plays stays a transcode, and a rolled-back
 * predecessor keeps its own decision.
 */
internal class ServerStatusSample(private val now: () -> Long) {
    var sessionId: String? by mutableStateOf(null)
        private set
    var status: PlaybackSessionStatus? by mutableStateOf(null)
        private set
    var observedAtMs: Long? by mutableStateOf(null)
        private set
    var failed: Boolean by mutableStateOf(false)
        private set
    val ageMs: Long?
        get() = observedAtMs?.let { (now() - it).coerceAtLeast(0) }

    /** Per session id: whether its first answer was already a finished, admitted encode. */
    private val finishedAtFirstAnswer = mutableStateMapOf<String, Boolean>()

    /** True when [id]'s first answer was a finished, admitted encode; false before any answer. */
    fun finishedAtFirstAnswer(id: String?): Boolean = id != null && finishedAtFirstAnswer[id] == true

    /** Polling starts for [id]: nothing is known about it yet. */
    fun begin(id: String?) {
        sessionId = id
        clearSample()
    }

    /** Forget the sample and any failure, keeping the session polled. */
    fun clearSample() {
        status = null
        observedAtMs = null
        failed = false
    }

    /** A rolled-back predecessor's own sample, observed at [observedAtMs]. */
    fun restore(status: PlaybackSessionStatus?, observedAtMs: Long?) {
        this.status = status
        this.observedAtMs = observedAtMs
        failed = false
    }

    /** The server answered for [id]. Returns false, changing nothing, when the answer is late. */
    fun answered(id: String, observed: PlaybackSessionStatus?): Boolean {
        if (id != sessionId) return false
        if (observed != null && id !in finishedAtFirstAnswer) {
            finishedAtFirstAnswer[id] = observed.producer_state == "complete" && observed.admitted == true
        }
        status = observed
        observedAtMs = now()
        failed = false
        return true
    }

    /** The request for [id] failed. Returns false, changing nothing, when the failure is late. */
    fun failedRequest(id: String): Boolean {
        if (id != sessionId) return false
        failed = true
        return true
    }
}

/** The panel's view of [sample]: the player screen builds its details through this. */
internal fun PlaybackInfoDetails.withServerStatus(sample: ServerStatusSample): PlaybackInfoDetails =
    copy(sessionStatus = sample.status, statusAgeMs = sample.ageMs, statusFailed = sample.failed)
