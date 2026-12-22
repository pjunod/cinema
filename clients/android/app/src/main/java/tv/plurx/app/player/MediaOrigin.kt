@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.HttpDataSource
import androidx.media3.datasource.TransferListener
import tv.plurx.app.data.HlsStart
import kotlin.math.roundToLong

internal const val MEDIA_ORIGIN_HEADER = "X-Plurx-Media-Origin-Ms"

/** Resolve an HLS item's local-time-zero point onto the source timeline. */
internal fun sessionMediaOriginMs(hls: HlsStart): Long = when {
    hls.vod -> 0L
    hls.media_origin_ms != null -> hls.media_origin_ms
    hls.start_seconds.isFinite() ->
        (hls.start_seconds * 1_000.0).roundToLong().coerceAtLeast(0L)
    else -> 0L
}

internal data class SessionPlaybackTimeline(
    val baseMs: Long,
    val attachPositionMs: Long,
)

/**
 * Map a session onto ExoPlayer's local timeline, from its origin alone.
 *
 * A media origin is a media origin whether it came from a create response or
 * from a `prepare` action's `media_origin_ms`, and a prepared successor has no
 * [HlsStart] to read — it has the one number the server sent. Taking the raw
 * origin is what lets both callers share this rather than compute it twice and
 * eventually disagree.
 */
internal fun sessionPlaybackTimeline(
    mediaOriginMs: Long,
    isVod: Boolean,
    requestedStartMs: Long,
): SessionPlaybackTimeline = SessionPlaybackTimeline(
    baseMs = mediaOriginMs,
    attachPositionMs = if (isVod) requestedStartMs.coerceAtLeast(0L)
        else successorAttachPositionMs(mediaOriginMs, requestedStartMs),
)

/** Map a freshly-created HLS session onto ExoPlayer's local timeline. */
internal fun sessionPlaybackTimeline(
    hls: HlsStart,
    requestedStartMs: Long,
): SessionPlaybackTimeline = sessionPlaybackTimeline(
    mediaOriginMs = sessionMediaOriginMs(hls),
    isVod = hls.vod,
    requestedStartMs = requestedStartMs,
)

/**
 * Where to attach a prepared successor so its picture is the incumbent's.
 *
 * The successor's session-relative zero maps to [mediaOriginMs] on the source
 * timeline, and [filmPositionMs] is where the viewer actually is — so the
 * difference is the local position to prime, and a successor whose origin is
 * already past the playhead starts at zero rather than negative.
 */
internal fun successorAttachPositionMs(
    mediaOriginMs: Long,
    filmPositionMs: Long,
): Long {
    val film = filmPositionMs.coerceAtLeast(0L)
    return if (mediaOriginMs < 0 && film > Long.MAX_VALUE + mediaOriginMs) Long.MAX_VALUE
        else (film - mediaOriginMs).coerceAtLeast(0L)
}

/**
 * The successor's contiguous runway, back in film time.
 *
 * The inverse of [successorAttachPositionMs]: the player reports its own local
 * clock, and every number the protocol carries is film time.
 */
internal fun successorFilmPositionMs(
    mediaOriginMs: Long,
    playerPositionMs: Long,
): Long {
    val local = playerPositionMs.coerceAtLeast(0L)
    return if (mediaOriginMs > 0 && local > Long.MAX_VALUE - mediaOriginMs) Long.MAX_VALUE
        else (mediaOriginMs + local).coerceAtLeast(0L)
}

/**
 * The title duration on the same film clock as [realMediaPositionMs].
 *
 * The control protocol clamps the reported playhead to this duration and reads
 * a playhead near it as the title's end, so it must be film time. Media3's own
 * `duration` is film time only when the player timeline starts at film zero
 * (direct play, film-local VOD). A live or copy-HLS session that began at a
 * resume point has a player timeline that starts at its media origin, and its
 * `duration` is the length of that window: clamping a film position of 4:16 to
 * a two-minute window reported the viewer at 2:06, and a processed upgrade
 * staged its successor two minutes behind them. The title duration from the
 * plan is used when known; an unknown duration is 0, which does not clamp.
 */
internal fun filmDurationMs(
    titleDurationMs: Long,
    playerDurationMs: Long,
    playerTimelineIsFilm: Boolean,
): Long = when {
    playerTimelineIsFilm && playerDurationMs > 0 -> playerDurationMs
    titleDurationMs > 0 -> titleDurationMs
    else -> 0L
}

/** Resolve the player's local clock through the active delivery regime. */
internal fun realMediaPositionMs(
    playerPositionMs: Long,
    directTransport: Boolean,
    sessionIsVod: Boolean,
    progressiveTransport: Boolean,
    progressiveOriginMs: Long,
    sessionBaseMs: Long,
    rollingWindowOffsetMs: Long = 0L,
): Long {
    val local = playerPositionMs.coerceAtLeast(0L)
    return when {
        directTransport || sessionIsVod -> local
        progressiveTransport -> progressiveOriginMs.coerceAtLeast(0L) + local
        else -> successorFilmPositionMs(sessionBaseMs, positionInRollingPeriodMs(playerPositionMs, rollingWindowOffsetMs))
    }
}

/**
 * The inverse of [realMediaPositionMs]: where a FILM position sits on the
 * player's own timeline.
 *
 * M5's `BEHIND_LIVE_WINDOW` recovery reads the last real position in film time
 * — which is the number every other part of this client speaks — and then has
 * to hand `ExoPlayer.seekTo` a number in the player's. Doing that subtraction
 * at the call site is how the two timelines got confused in the first place
 * (see the progressive-remux finding in the contract's §6).
 */
internal fun playerLocalPositionMs(
    filmPositionMs: Long,
    directTransport: Boolean,
    sessionIsVod: Boolean,
    progressiveTransport: Boolean,
    progressiveOriginMs: Long,
    sessionBaseMs: Long,
    rollingWindowOffsetMs: Long = 0L,
): Long {
    val film = filmPositionMs.coerceAtLeast(0L)
    return when {
        directTransport || sessionIsVod -> film
        progressiveTransport -> (film - progressiveOriginMs.coerceAtLeast(0L)).coerceAtLeast(0L)
        else -> successorAttachPositionMs(rollingWindowOriginMs(sessionBaseMs, rollingWindowOffsetMs), film)
    }
}

internal fun rollingWindowOriginMs(sessionBaseMs: Long, windowOffsetMs: Long): Long {
    val offset = windowOffsetMs.coerceAtLeast(0L)
    return if (sessionBaseMs > Long.MAX_VALUE - offset) Long.MAX_VALUE else sessionBaseMs + offset
}

/** Media3 can still be presenting a frame from before the current window. */
internal fun positionInRollingPeriodMs(windowPositionMs: Long, windowOffsetMs: Long): Long =
    rollingWindowOriginMs(windowPositionMs, windowOffsetMs).coerceAtLeast(0L)

internal fun mediaOriginMsFromHeaders(headers: Map<String, List<String>>): Long? =
    headers.entries
        .firstOrNull { (name, _) -> name.equals(MEDIA_ORIGIN_HEADER, ignoreCase = true) }
        ?.value
        ?.firstNotNullOfOrNull { value -> value.toLongOrNull()?.takeIf { it >= 0L } }

/**
 * What this client can pull off the wire, measured over the time it is actually
 * pulling.
 *
 * Separated from [ProgressiveMediaOrigin] because it has no Media3 in it, and
 * the arithmetic is the whole of what was wrong: the previous window divided
 * bytes by *wall clock*, and an HLS player with a full buffer fetches a segment
 * in a burst and then idles for seconds. A window opened during one burst is
 * closed by the first byte of the next, so its denominator is mostly idle time
 * — the number that reached the server oscillated between roughly the link
 * speed and near zero, and the low readings are the ones a floor sees.
 *
 * An average that includes the idle between segments answers roughly "what is
 * this stream's bitrate", not what the link can pull while active. Idle time is
 * therefore not counted: the window closes after a second of transfer, however
 * long that second takes to accumulate. The server retains this as advisory
 * telemetry; missing or low estimates do not gate prepared handoff.
 *
 * Not thread-safe on its own; [ProgressiveMediaOrigin] holds its monitor,
 * because Media3 calls a transfer listener from its loader threads.
 */
internal class ThroughputWindow(
    private val windowNanos: Long = 1_000_000_000L,
    /**
     * Longer than any real fetch, and the bound on how wrong a missing
     * `onTransferEnd` can make this.
     *
     * A transfer that starts and never ends leaves the clock running, and every
     * later window then accrues wall time — which is precisely the average this
     * class exists to stop reporting, except silently, permanently, and with no
     * recovery short of a new stream. `TransferListener` is attached to a
     * factory, so a wrapping data source anywhere in the chain is enough to
     * lose the pairing. This turns that from a permanent wrong answer into one
     * blip.
     */
    private val staleTransferNanos: Long = 30_000_000_000L,
) {
    /**
     * How many transfers are open. Media3 fetches a playlist and a segment
     * concurrently, so this is a count rather than a flag: the link is busy
     * while any of them is, and the clock must not start twice or stop early.
     */
    private var inFlight = 0
    private var busySinceNanos = 0L
    private var activeNanos = 0L
    private var bytes = 0L
    /**
     * Volatile because the reader is the main thread and every writer is a
     * Media3 loader thread. Published rather than locked: the arithmetic below
     * runs under [ProgressiveMediaOrigin]'s monitor, and there is no reason for
     * the thread that draws frames to wait on a thread that fetches bytes just
     * to read one number.
     */
    @Volatile
    private var bitsPerSecond: Long? = null

    /** A new stream. The rate belongs to the one that produced it. */
    fun begin() {
        inFlight = 0
        busySinceNanos = 0L
        activeNanos = 0L
        bytes = 0L
        bitsPerSecond = null
    }

    fun transferStarted(nowNanos: Long) {
        // A start arriving while a clock has been running longer than any real
        // fetch means an end this class never saw. Reset rather than go on
        // accruing.
        if (inFlight > 0 && nowNanos - busySinceNanos > staleTransferNanos) {
            inFlight = 0
        }
        if (inFlight == 0) busySinceNanos = nowNanos
        inFlight += 1
    }

    fun bytesTransferred(count: Int, nowNanos: Long) {
        if (count <= 0) return
        // A byte arriving with no open transfer is a listener call this class
        // did not see the start of. Counting it against a clock that was never
        // started would divide by zero-or-nonsense, so the transfer is adopted
        // from here instead.
        if (inFlight == 0) transferStarted(nowNanos)
        bytes += count
        close(nowNanos)
    }

    fun transferEnded(nowNanos: Long) {
        if (inFlight == 0) return
        inFlight -= 1
        if (inFlight > 0) return
        activeNanos += (nowNanos - busySinceNanos).coerceAtLeast(0L)
        busySinceNanos = 0L
        close(nowNanos)
    }

    /**
     * The last completed window's rate, or null before one has completed.
     *
     * Null is not a placeholder: the server reads a client that reports no
     * throughput as one it may not offer a preparation to, which is the honest
     * answer before anything has been measured.
     */
    fun bitsPerSecond(): Long? = bitsPerSecond

    private fun close(nowNanos: Long) {
        val open = if (inFlight > 0) (nowNanos - busySinceNanos).coerceAtLeast(0L) else 0L
        val elapsed = activeNanos + open
        if (elapsed < windowNanos) return
        bitsPerSecond = (bytes * 8.0 / (elapsed / 1_000_000_000.0))
            .toLong()
            .coerceIn(0L, PlaybackControl.MAX_OBSERVED_DOWNLOAD_BPS)
        // The next window starts now and inherits nothing. An open transfer
        // keeps its clock running from this instant rather than from its own
        // start, or its first second would be counted twice.
        bytes = 0L
        activeNanos = 0L
        if (inFlight > 0) busySinceNanos = nowNanos
    }
}

/**
 * Tracks the true source origin of the currently requested progressive remux.
 *
 * Media3 opens the response on a loader thread, so the value is volatile. The
 * expected URI is an epoch: a late response from the stream replaced by a seek
 * cannot overwrite the new item's fallback or resolved origin.
 */
internal class ProgressiveMediaOrigin : TransferListener {
    @Volatile
    private var expectedUri: String? = null

    @Volatile
    private var originMs: Long = 0L

    private val throughput = ThroughputWindow()

    fun begin(uri: String, requestedOriginMs: Long) {
        synchronized(this) {
            expectedUri = uri
            originMs = requestedOriginMs.coerceAtLeast(0L)
            // The rate belongs to the stream that produced it. This object
            // lives for the controller's life while `begin` runs on every
            // stream change, so without this reset the first exchange of a
            // replacement — the only exchange the server's replacement seam
            // reads — reports the *predecessor's* rate, and the first window
            // to close after the switch divides leftover old-stream bytes plus
            // new-stream bytes by a span that includes the reconnect gap,
            // producing a number belonging to neither.
            throughput.begin()
        }
    }

    fun currentOriginMs(): Long = originMs

    /**
     * Read without the monitor. The value is published volatile by the window,
     * and the reader is the main thread — blocking it on a loader thread to
     * fetch one `Long?` is a cost with nothing on the other side of it.
     */
    fun currentObservedBitsPerSecond(): Long? = throughput.bitsPerSecond()

    internal fun acceptResponse(uri: String, headers: Map<String, List<String>>): Boolean {
        val resolved = mediaOriginMsFromHeaders(headers) ?: return false
        synchronized(this) {
            if (uri != expectedUri) return false
            originMs = resolved
        }
        return true
    }

    override fun onTransferInitializing(
        source: DataSource,
        dataSpec: DataSpec,
        isNetwork: Boolean,
    ) = Unit

    override fun onTransferStart(
        source: DataSource,
        dataSpec: DataSpec,
        isNetwork: Boolean,
    ) {
        if (!isNetwork) return
        synchronized(this) { throughput.transferStarted(System.nanoTime()) }
        val http = source as? HttpDataSource ?: return
        acceptResponse(dataSpec.uri.toString(), http.responseHeaders)
    }

    override fun onBytesTransferred(
        source: DataSource,
        dataSpec: DataSpec,
        isNetwork: Boolean,
        bytesTransferred: Int,
    ) {
        if (!isNetwork || bytesTransferred <= 0) return
        synchronized(this) { throughput.bytesTransferred(bytesTransferred, System.nanoTime()) }
    }

    override fun onTransferEnd(
        source: DataSource,
        dataSpec: DataSpec,
        isNetwork: Boolean,
    ) {
        if (!isNetwork) return
        synchronized(this) { throughput.transferEnded(System.nanoTime()) }
    }

    /** Test seam: the window, drivable without Media3's types or a clock. */
    internal fun throughputWindowForTest(): ThroughputWindow = throughput
}

/**
 * A whole-title attachment ending is the title's end, whatever the container
 * header claims. A bounded range ends the title only once it reaches the
 * title clock's duration; ENDLIST alone is insufficient.
 */
internal fun sharedTitleEnded(isVod: Boolean, filmPositionMs: Long, titleDurationMs: Long?): Boolean =
    isVod || titleDurationMs?.takeIf { it > 0 }?.let { filmPositionMs >= it - 1_000L } == true

/** Current player-local seek window expressed on the title clock. */
internal fun sharedSeekableFilmRange(originMs: Long, itemDurationMs: Long?, seekable: Boolean): LongRange? =
    itemDurationMs?.takeIf { seekable && it > 0 && (originMs <= 0 || it <= Long.MAX_VALUE - originMs) }
        ?.let { duration ->
            val from = originMs.coerceAtLeast(0L)
            successorFilmPositionMs(originMs, duration).takeIf { it > from }?.let { from..it }
        }


/** Shared descriptors may complete a range without becoming whole-title VOD. */
internal fun sharedFilmLocalVod(start: HlsStart): Boolean = start.vod && (start.media_origin_ms ?: 0L) == 0L
internal fun sharedMediaOriginMs(start: HlsStart): Long =
    sessionMediaOriginMs(start.copy(vod = sharedFilmLocalVod(start)))
