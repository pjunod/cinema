@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.livetv

import android.app.Activity
import android.content.Context
import android.os.SystemClock
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import tv.plurx.app.data.Session
import tv.plurx.app.player.PlayerRole
import tv.plurx.app.player.PlurxPlayerBuilder
import tv.plurx.app.player.DisplayModeMatchResult
import tv.plurx.app.player.DisplayModeMatcher
import tv.plurx.app.player.PlaybackClientLog
import tv.plurx.app.player.postPlaybackClientLog
import tv.plurx.app.player.logDisplayModeResult

/** One live-edge rewind per attached session; a new attach resets the budget. */
internal class LiveEdgeRecovery {
    private var used = false
    fun attached() { used = false }
    fun reserve(): Boolean {
        if (used) return false
        used = true
        return true
    }
}

/** A refused tune's offer; never a capability or a saved account preference. */
data class LiveTvCapacityOffer(val generation: Long, val watchable: List<LiveTvWatchable>)

internal fun liveTvCapacityOffer(error: Exception?, generation: Long): LiveTvCapacityOffer? =
    (error as? LiveTvFailure)?.takeIf {
        it.code == "tuner_capacity" && it.ownerDecided == true && it.watchable.isNotEmpty()
    }?.let { LiveTvCapacityOffer(generation, it.watchable) }

/** A row can offer only a unique, playable entry from this profile's lineup. */
internal fun liveTvWatchableChoices(
    offer: LiveTvCapacityOffer?,
    channels: List<LiveTvChannel>,
): List<Pair<LiveTvWatchable, LiveTvChannel>> = offer?.watchable.orEmpty()
    .distinctBy { it.channelId }.mapNotNull { row ->
        val channel = channels.singleOrNull { it.id == row.channelId } ?: return@mapNotNull null
        if (!channel.watchable || channel.guide_number != row.guideNumber) null else row to channel
    }

internal fun liveTvCapacityChoice(
    current: LiveTvCapacityOffer?,
    expected: LiveTvCapacityOffer,
    row: LiveTvWatchable,
    generation: Long,
    channels: List<LiveTvChannel>,
    busy: Boolean,
    playing: Boolean,
): LiveTvChannel? {
    if (current !== expected || expected.generation != generation || busy || playing) return null
    return liveTvWatchableChoices(current, channels).firstOrNull { it.first == row }?.second
}

/** The channel that was stopped, and when if it was the viewer who did. [released] once the server has confirmed that its tuner is free. */
data class LiveTvStopped(val channel: LiveTvChannel, val at: Long?, val released: Boolean = false)

data class LiveTvPlayerState(
    val channels: List<LiveTvChannel> = emptyList(),
    val title: String = "Live TV",
    val message: String = "Select a channel to watch live.",
    val busy: Boolean = false,
    val playing: Boolean = false,
    val paused: Boolean = false,
    val muted: Boolean = false,
    val capacityOffer: LiveTvCapacityOffer? = null,
    /**
     * A second, independent read. It never gates the lineup and never gates a
     * start: a screen that waited on it would be a screen that cannot tune
     * while a guide host is slow.
     */
    val guide: LiveTvGuide? = null,
    val watching: LiveTvChannel? = null,
    val stopped: LiveTvStopped? = null,
    val status: LiveTvStatus? = null,
    /** The session [status] was read for; playback info checks `sent_stream` against it. */
    val statusSession: String? = null,
    /** When [status] was read (elapsed realtime), so playback info can draw its age. */
    val statusObservedAtMs: Long? = null,
)

/** Dedicated live player: no VOD controller, watch progress, queue or timeline. */
class LiveTvPlayer private constructor(context: Context) {
    private val context = context.applicationContext
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val hints = LiveTvStartHintStore(this.context)
    private var lease: LiveTvLease? = null
    private var api: LiveTvApi? = null
    private var profile: Pair<String, String>? = null
    private var serial = 0L
    private var heartbeat: Job? = null
    private var guideRefresh: Job? = null
    private var channelChange: Job? = null
    private val remoteChannels = tv.plurx.app.remote.RemoteChannelAdmission()
    internal val remoteOwnerToken = java.util.UUID.randomUUID().toString()
    internal fun cancelRemoteChannelGesture() { remoteChannels.retire() }
    internal suspend fun admitRemoteChannel(channel: LiveTvChannel, permitted: () -> Boolean): tv.plurx.app.remote.RemoteOutcome = remoteChannels.run(LiveTvInputPolicy.CHANNEL_COALESCE_MS, permitted) {
        if (!permitted() || api == null || lease == null || !channel.watchable || mutableState.value.channels.none { it == channel }) false
        else { watch(channel, remoteInvocation = true); true }
    }
    private var tuneJob: Job? = null
    private var displayModeActivity: Activity? = null
    private var displayModeMatcher: DisplayModeMatcher? = null
    private var displayModeOwner: Long? = null
    /**
     * Set by the screen while, and only while, the activity is genuinely in
     * picture-in-picture — the one case where the video is still on screen and
     * its tuner is still in use, so the ordinary "the screen went away, drop
     * the tuner" rules must consult this first.
     *
     * There is no in-app dock on Android in this effort. Saying there was
     * would tell a reader that a path nobody wrote is covered here.
     */
    @Volatile private var retain = false
    private val mutableState = MutableStateFlow(LiveTvPlayerState())
    val state = mutableState.asStateFlow()
    init {
        // The tuned session's lease and control calls name one origin.
        scope.launch { Session.holdOriginWhile(mutableState.map { it.watching != null }) }
    }
    /** Snapshot state: the screen's hosts follow a replaced or released player. */
    var player: ExoPlayer? by mutableStateOf(null)
        private set

    fun load(origin: String, token: String) {
        val mine = ++serial
        detach()
        mutableState.value = LiveTvPlayerState(busy = true, message = "Loading channels…")
        scope.launch {
            try {
                lease?.stop()?.await()
                if (mine != serial) return@launch
                val identity = origin to token
                if (profile != identity || api == null) {
                    val next = LiveTvApi(origin, token, context)
                    api = next
                    lease = LiveTvLease(next, hints, scope)
                    profile = identity
                }
                val lineup = api!!.lineup()
                if (mine != serial) return@launch
                mutableState.value = LiveTvPlayerState(channels = lineup.channels,
                    message = if (lineup.channels.isEmpty()) "No channels. Check the saved tuner in Settings → Live TV and the device's channel scan."
                    else "Select a channel · lineup ${lineup.freshness}")
                startGuideRefresh(origin, token)
                resumeIfRecent(mine)
            } catch (error: Exception) { if (mine == serial) fail(error) }
        }
    }

    /** Refresh lineup and guide without touching the active decoder or lease. */
    fun refresh() {
        val expectedProfile = profile ?: return
        val client = api ?: return
        mutableState.value = mutableState.value.copy(busy = true, message = "Refreshing channels…")
        scope.launch {
            try {
                val lineup = client.lineup()
                if (profile != expectedProfile) return@launch
                val now = System.currentTimeMillis() / 1000
                val from = now - now.mod(LiveTvGuideReducer.SLOT_SECONDS)
                val guide = runCatching { client.guide(from = from, hours = 6) }.getOrNull()
                if (profile != expectedProfile) return@launch
                val latest = mutableState.value
                val channels = lineup.channels.map { channel ->
                    if (latest.watching?.id == channel.id) latest.watching else channel
                }
                mutableState.value = latest.copy(
                    channels = channels,
                    guide = guide ?: latest.guide,
                    busy = false,
                    message = if (lineup.channels.isEmpty()) {
                        "No channels. Check the saved tuner in Settings → Live TV and the device's channel scan."
                    } else {
                        "Channels refreshed · lineup ${lineup.freshness}"
                    },
                )
            } catch (error: Exception) {
                if (profile == expectedProfile) {
                    mutableState.value = mutableState.value.copy(busy = false, message = message(error))
                }
            }
        }
    }

    fun watch(channel: LiveTvChannel, compatibilityRetry: Boolean = false, remoteInvocation: Boolean = false) {
        if (!remoteInvocation) cancelRemoteChannelGesture()
        if (!channel.watchable) return
        val api = api ?: return
        val lease = lease ?: return
        val mine = ++serial
        detach()
        mutableState.value = mutableState.value.copy(busy = true, playing = false, title = channel.title,
            watching = channel, stopped = null, status = null, capacityOffer = null, message = "Starting ${channel.title}…")
        val launched = scope.launch(start = CoroutineStart.LAZY) {
            try {
                val started = lease.start(channel.id).await() ?: return@launch
                if (mine != serial) return@launch
                attach(channel, started, mine, api, lease, compatibilityRetry)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                if (mine == serial) {
                    stopWithMessage(message(error), capacityFailure = error as? LiveTvFailure)
                }
            }
        }
        tuneJob = launched
        launched.invokeOnCompletion {
            if (tuneJob === launched) tuneJob = null
        }
        launched.start()
    }

    /**
     * Everything a live session needs once it exists: the decoder, the error
     * listener, the media item and the heartbeat.
     *
     * A fresh start and a resume both arrive here, which is exactly what makes
     * "rejoin the session the viewer left" the same thing as "tune it" rather
     * than a second, thinner playback path that drifts.
     */
    private suspend fun attach(
        channel: LiveTvChannel,
        started: LiveTvStarted,
        mine: Long,
        api: LiveTvApi,
        lease: LiveTvLease,
        compatibilityRetry: Boolean,
    ): Boolean {
        val delivery = started.delivery
        val outputIsProgressive = delivery?.deinterlace == true ||
            delivery?.source?.field_order?.lowercase() in setOf("progressive", "unknown")
        val rate = delivery?.output?.frame_rate
            ?.takeIf { outputIsProgressive && it.num > 0 && it.den > 0 }
            ?.let { it.num.toDouble() / it.den.toDouble() }
        val matcher = displayModeMatcher
        val owner = displayModeOwner
        if (!compatibilityRetry && matcher != null && owner != null) {
            val result = awaitLiveTvDisplayMode(
                mine = mine,
                currentSerial = { serial },
                ownerIsCurrent = {
                    matcher === displayModeMatcher && owner == displayModeOwner && matcher.isOwner(owner)
                },
                match = { matcher.match(owner, rate, tv.plurx.app.data.Session.displayModeMatch) },
                cleanup = { lease.stopIfCurrent(started).await() },
            ) ?: return false
            logDisplayModeResult(result)
            postPlaybackClientLog(
                scope,
                PlaybackClientLog(
                    level = "info",
                    event = "playback_display_mode",
                    message = "Android Live TV display-mode decision",
                    method = "live",
                    detail = result.detail(),
                    ua = "Android Media3",
                    sessionId = started.session_id,
                ),
            )
        }
        if (mine != serial) {
            lease.stopIfCurrent(started).await()
            return false
        }
        val output = PlurxPlayerBuilder(context, PlayerRole.LiveTv).build(
            dataSource = OkHttpDataSource.Factory(api.mediaClient),
        )
        player = output
        val watchdog = LiveTvWatchdog()
        val diagnosticGeneration = tv.plurx.app.data.Session.playbackAuthorization().generation
        val diagnostics = LiveTvTerminalDiagnostics(SystemClock::elapsedRealtime)
        fun reportTerminal(
            trigger: LiveTvTerminalTrigger,
            action: LiveTvTerminalAction,
            error: Throwable? = null,
            observedAt: Long = SystemClock.elapsedRealtime(),
            playing: Boolean = output.isPlaying,
            playbackState: Int = output.playbackState,
            positionMs: Long = output.currentPosition,
        ) {
            // A diagnostic must never prevent the existing Stop/retry action.
            runCatching {
                diagnostics.terminal(trigger, action, observedAt, playing, playbackState, positionMs, error)
                    ?.let { tv.plurx.app.diagnostics.DiagnosticRuntime.playback(it,diagnosticGeneration); postPlaybackClientLog(scope, it) }
            }
        }
        val liveEdgeRecovery = LiveEdgeRecovery().also { it.attached() }
        fun reportLiveEdge(outcome: String) {
            postPlaybackClientLog(
                scope,
                PlaybackClientLog(
                    level = if (outcome == "recovered") "info" else "warn",
                    event = "live_tv_behind_live_window",
                    message = "Android Live TV live-edge recovery",
                    method = "live",
                    detail = "outcome=$outcome",
                    ua = "Android Media3",
                    sessionId = started.session_id,
                ),
            )
        }
        // Both of these tear the player down, and they arrive from
        // inside ExoPlayer's own listener iteration. Releasing a player
        // re-entrantly from its callback is not a documented-safe
        // operation, so the teardown is posted: `Dispatchers.Main`
        // rather than the scope's `Main.immediate`, which would run it
        // inline and change nothing.
        output.addListener(object : Player.Listener {
            override fun onRenderedFirstFrame() {
                if (mine == serial) diagnostics.firstFrame()
            }
            override fun onPlayerError(error: PlaybackException) {
                if (mine != serial) return
                val code = liveTvPlaybackErrorCode(error.errorCode)
                val observedAt = SystemClock.elapsedRealtime()
                val playing = output.isPlaying
                val playbackState = output.playbackState
                val positionMs = output.currentPosition
                scope.launch(Dispatchers.Main) {
                    if (mine != serial) return@launch
                    if (error.errorCode == PlaybackException.ERROR_CODE_BEHIND_LIVE_WINDOW) {
                        val outcome = when {
                            lease.current !== started || watchdog.expired -> "lease_lost"
                            !liveEdgeRecovery.reserve() -> "spent"
                            !api.playlistIsLive(started.session_id) -> "session_gone"
                            lease.current !== started || watchdog.expired || mine != serial -> "lease_lost"
                            else -> "recovered"
                        }
                        reportLiveEdge(outcome)
                        if (outcome == "recovered") {
                            output.seekToDefaultPosition()
                            output.prepare()
                            return@launch
                        }
                    }
                    if (mine == serial && code == "codec_unsupported" && !compatibilityRetry) {
                        reportTerminal(LiveTvTerminalTrigger.PLAYER_ERROR, LiveTvTerminalAction.COMPATIBILITY_RETRY,
                            error, observedAt, playing, playbackState, positionMs)
                        retryCompatible(channel, api, lease, LiveTvCompatibility(
                            failed_video = true, failed_audio = true, failed_container = true,
                        ))
                    } else if (mine == serial) {
                        reportTerminal(LiveTvTerminalTrigger.PLAYER_ERROR, LiveTvTerminalAction.STOPPED,
                            error, observedAt, playing, playbackState, positionMs)
                        stopWithMessage(liveTvMessage(code))
                    }
                }
            }
            override fun onPlaybackStateChanged(playbackState: Int) {
                if (mine != serial || playbackState != Player.STATE_ENDED) return
                val observedAt = SystemClock.elapsedRealtime()
                val playing = output.isPlaying
                val positionMs = output.currentPosition
                scope.launch(Dispatchers.Main) {
                    if (mine == serial) {
                        reportTerminal(LiveTvTerminalTrigger.PLAYER_ENDED, LiveTvTerminalAction.STOPPED,
                            observedAt = observedAt, playing = playing, playbackState = playbackState,
                            positionMs = positionMs)
                        stopWithMessage(liveTvMessage("stream_failed"))
                    }
                }
            }
        })
        output.setMediaItem(MediaItem.Builder().setUri(api.playbackUrl(started))
            .setMimeType(MimeTypes.APPLICATION_M3U8)
            .setLiveConfiguration(MediaItem.LiveConfiguration.Builder().setMaxOffsetMs(8_000).build())
            .build())
        output.prepare()
        output.play()
        mutableState.value = mutableState.value.copy(playing = true, busy = false, paused = false, muted = false, message = "Playing live")
        heartbeat = scope.launch {
            try {
                while (mine == serial) {
                    delay(5_000)
                    if (mine != serial) break
                    val counters = output.videoDecoderCounters
                    counters?.ensureUpdated()
                    val renderedFrames = counters?.renderedOutputBufferCount ?: 0
                    diagnostics.decoderSample(renderedFrames, output.isPlaying)
                    if (diagnosticGeneration == tv.plurx.app.data.Session.playbackAuthorization().generation) {
                        val facts=mutableMapOf("state" to kotlinx.serialization.json.JsonPrimitive(if (output.isPlaying) "playing" else "waiting"))
                        counters?.renderedOutputBufferCount?.takeIf { it >= 0 }?.let { facts["frame_count"]=kotlinx.serialization.json.JsonPrimitive(it.toString()) }
                        counters?.droppedBufferCount?.takeIf { it >= 0 }?.let { facts["dropped_frames"]=kotlinx.serialization.json.JsonPrimitive(it.toString()) }
                        tv.plurx.app.diagnostics.DiagnosticRuntime.record("playback","sample",facts,diagnosticGeneration)
                    }
                    if (watchdog.observe(renderedFrames, output.isPlaying)) {
                        lease.touchHint()
                        api.keepalive(started.session_id)
                        if (mine != serial) break
                        val status = api.status(started.session_id)
                        if (status.state != "active") throw LiveTvFailure("stream_failed")
                        if (mine == serial) {
                            val observed = status.channel
                            val current = mutableState.value
                            mutableState.value = current.copy(
                                status = status,
                                statusSession = started.session_id,
                                statusObservedAtMs = android.os.SystemClock.elapsedRealtime(),
                                watching = observed?.takeIf { it.id == current.watching?.id }
                                    ?: current.watching,
                                channels = if (observed == null) current.channels else current.channels.map {
                                    if (it.id == observed.id) observed else it
                                },
                            )
                            expireSourceFormats(System.currentTimeMillis() / 1000)
                        }
                    } else if (watchdog.expired) {
                        reportTerminal(LiveTvTerminalTrigger.NO_PROGRESS, LiveTvTerminalAction.STOPPED)
                        stopWithMessage("Live TV stopped after the 30-second no-progress budget. Select a channel to resume.")
                    }
                }
            } catch (error: Exception) {
                if (mine == serial && error is LiveTvFailure &&
                    error.code == "source_format_changed" && !compatibilityRetry) {
                    reportTerminal(LiveTvTerminalTrigger.LEASE_ERROR, LiveTvTerminalAction.COMPATIBILITY_RETRY, error)
                    retryCompatible(channel, api, lease, null)
                } else if (mine == serial) {
                    reportTerminal(LiveTvTerminalTrigger.LEASE_ERROR, LiveTvTerminalAction.STOPPED, error)
                    stopWithMessage(message(error))
                }
            }
        }
        return true
    }

    /**
     * The open-time step of §3.16: a hint from a run that ended unexpectedly is
     * handed straight back to the owner, and a session the viewer never meant
     * to leave comes back through [attach] — the same path a successful start
     * uses — instead of the channel list.
     *
     * It never auto-tunes (guardrail §4.6). If the owner says the session
     * ended, was retired, or is still activating, this returns quietly and the
     * list the lineup already produced is what the viewer sees.
     */
    private suspend fun resumeIfRecent(expected: Long) {
        val client = api ?: return
        val holder = lease ?: return
        if (expected != serial) return
        val resumed = try {
            holder.resumeIfRecent()
        } catch (error: Exception) {
            if (error is kotlinx.coroutines.CancellationException) throw error
            null
        } ?: return
        if (expected != serial) {
            // A profile change or a press overtook the resume. The session is
            // the lease's now, and stopping is what hands it back.
            runCatching { holder.stop().await() }
            return
        }
        val mine = ++serial
        detach()
        val channel = mutableState.value.channels.firstOrNull { it.id == resumed.channel.id }
            ?: resumed.channel
        mutableState.value = mutableState.value.copy(
            busy = true, playing = false, title = channel.title, watching = channel,
            status = null, message = "Rejoining ${channel.title}…",
        )
        try {
            attach(channel, resumed, mine, client, holder, compatibilityRetry = false)
        } catch (error: Exception) {
            if (mine == serial) { fail(error); stopWithMessage(message(error)) }
        }
    }

    private fun retryCompatible(
        channel: LiveTvChannel,
        api: LiveTvApi,
        lease: LiveTvLease,
        compatibility: LiveTvCompatibility?,
    ) {
        val mine = ++serial
        detach()
        mutableState.value = mutableState.value.copy(
            busy = true, playing = false, watching = channel, status = null,
            message = if (compatibility == null)
                "The broadcast changed format. Selecting a fresh route once…"
            else "The original route was rejected. Retrying once with a compatible conversion…",
        )
        scope.launch {
            try {
                lease.stop().await()
                if (mine != serial) return@launch
                if (compatibility != null) api.retryCompatibility(compatibility)
                watch(channel, compatibilityRetry = true)
            } catch (_: Exception) {
                if (mine == serial) {
                    mutableState.value = mutableState.value.copy(
                        busy = false, watching = null,
                        message = "Cleanup is unconfirmed; retry Stop before opening another channel.",
                    )
                }
            }
        }
    }

    /** Explicit choice starts normally; it never stops another viewer or recording. */
    fun watchOffered(expected: LiveTvCapacityOffer, row: LiveTvWatchable) {
        val latest = mutableState.value
        val channel = liveTvCapacityChoice(latest.capacityOffer, expected, row, serial,
            latest.channels, latest.busy, latest.playing) ?: return
        // A failed cleanup still owns its old capability. The ordinary lease
        // path must confirm that release before any replacement can be offered.
        if (player != null || lease?.current != null) return
        watch(channel)
    }

    fun requestRemotePlaying(requested: Boolean): Boolean {
        val output = player ?: return false
        if (!mutableState.value.playing || mutableState.value.busy) return false
        if (requested) output.play() else output.pause()
        mutableState.value = mutableState.value.copy(paused = !requested)
        return true
    }

    fun togglePause() {
        val output = player ?: return
        val paused = output.playWhenReady
        if (paused) output.pause() else output.play()
        mutableState.value = mutableState.value.copy(paused = paused, message = if (paused)
            "Paused. The tuner is released after the no-progress budget; resuming has no rewind guarantee." else "Playing live")
    }
    fun toggleMute() {
        val output = player ?: return
        val muted = output.volume > 0
        output.volume = if (muted) 0f else 1f
        mutableState.value = mutableState.value.copy(muted = muted)
    }
    fun stop(clearProfile: Boolean = false, byViewer: Boolean = true) {
        mutableState.value.watching?.let { channel ->
            mutableState.value = mutableState.value.copy(stopped = LiveTvStopped(channel, (System.currentTimeMillis() / 1000).takeIf { byViewer }))
        }
        stopWithMessage("Live TV stopped. Select a channel to resume.", clearProfile)
    }

    /** Bind only while this activity owns the Live TV surface. */
    fun bindDisplayMode(activity: Activity) {
        if (displayModeActivity === activity && displayModeMatcher != null) return
        displayModeOwner?.let { owner -> displayModeMatcher?.reset(owner) }
        displayModeActivity = activity
        displayModeMatcher = DisplayModeMatcher(activity)
        displayModeOwner = displayModeMatcher?.claimOwner()
    }

    private fun resetDisplayModeForNextStart() {
        val matcher = displayModeMatcher ?: return
        displayModeOwner?.let(matcher::reset)
        displayModeOwner = matcher.claimOwner()
    }

    fun unbindDisplayMode(activity: Activity) {
        if (displayModeActivity !== activity) return
        if (tuneJob?.isActive == true) {
            // An unbound window cannot finish a tune it no longer owns. Bump
            // both generations: cancellation alone would stop the waiter but
            // could leave the lease's independently scoped start publishing a
            // capability after this coroutine disappeared.
            ++serial
            tuneJob?.cancel()
            val cleanup = lease?.stop()
            scope.launch { runCatching { cleanup?.await() } }
        }
        displayModeOwner?.let { owner -> displayModeMatcher?.reset(owner) }
        displayModeOwner = null
        displayModeMatcher = null
        displayModeActivity = null
    }
    private fun stopWithMessage(
        message: String, clearProfile: Boolean = false, capacityFailure: LiveTvFailure? = null,
    ) {
        val mine = ++serial
        detach()
        resetDisplayModeForNextStart()
        mutableState.value = mutableState.value.copy(
            busy = false, playing = false, message = message,
            capacityOffer = if (clearProfile) null else liveTvCapacityOffer(capacityFailure, mine),
            // A released tuner is not "Watching". Carrying `watching` forward
            // left the list row labelled and the grid cell highlighted for a
            // session that no longer exists.
            watching = null,
            status = null,
            channels = if (clearProfile) emptyList() else mutableState.value.channels,
            // And a guide belongs to the profile whose lineup it was matched
            // against: keeping it across a sign-out rendered one account's
            // programme text over the next account's screen.
            guide = if (clearProfile) null else mutableState.value.guide,
            stopped = if (clearProfile) null else mutableState.value.stopped,
        )
        scope.launch {
            try {
                lease?.stop()?.await()
                if (mine == serial) mutableState.value = mutableState.value.copy(stopped = mutableState.value.stopped?.copy(released = true))
                if (mine == serial && clearProfile) {
                    // The loop captured `api` in a local, so nulling the field
                    // did not stop it: after a sign-out it kept issuing
                    // authenticated guide reads with the previous profile's
                    // bearer token every twenty minutes, for the life of the
                    // process.
                    endGuideRefresh()
                    api = null; profile = null; lease = null
                }
            } catch (_: Exception) {
                if (mine == serial) mutableState.value = mutableState.value.copy(message = "Owner cleanup is unconfirmed. Retry Stop before opening another channel.", capacityOffer = null)
                // Preserve the old immutable profile and capability for retry.
            }
        }
    }
    /** A message for the viewer that is not a failure of the stream. */
    fun report(message: String) {
        mutableState.value = mutableState.value.copy(message = message)
    }

    /**
     * Ends the guide refresh loop. Separate from [detach] because stopping a
     * session does not end the guide — only losing the profile does.
     */
    private fun endGuideRefresh() {
        guideRefresh?.cancel(); guideRefresh = null
    }

    private fun detach() {
        tuneJob?.cancel(); tuneJob = null
        heartbeat?.cancel(); heartbeat = null
        channelChange?.cancel(); channelChange = null
        val output = player
        player = null
        output?.release()
    }
    private fun fail(error: Exception) { mutableState.value = mutableState.value.copy(busy = false, playing = false, message = message(error)) }
    private fun message(error: Exception): String = when {
        error is LiveTvFailure && error.code == "tuner_capacity" -> liveTvMessage(error.code)
        error is LiveTvFailure -> error.message.orEmpty()
        else -> liveTvMessage("stream_failed")
    }

    /**
     * The one predicate every teardown path asks. It is here rather than in
     * the screen because the screen is exactly the thing that is going away
     * when it matters.
     */
    fun setRetained(retained: Boolean) {
        // Set only by the picture-in-picture listener and by a confirmed
        // `enterPictureInPictureMode`. There is no in-app dock on Android in
        // this effort — the KDoc on `retain` used to claim one, which would
        // have led a reader to believe an untested path was covered here.

        retain = retained
    }

    /** True when a lifecycle event may release the tuner. */
    fun mayRelease(): Boolean = !retain

    /** Stop, unless something is still showing the picture. */
    fun stopUnlessRetained() {
        if (mayRelease()) stop(byViewer = false)
    }

    /**
     * A held channel key is one tuner start, not ten. Superseding requests
     * cancel rather than queue, so a channel-surf ends in exactly one start.
     */
    fun requestChannel(channel: LiveTvChannel) {
        cancelRemoteChannelGesture()
        channelChange?.cancel()
        channelChange = scope.launch {
            delay(LiveTvInputPolicy.CHANNEL_COALESCE_MS)
            watch(channel)
        }
    }

    /**
     * The guide poll, on the owner's clock rather than a cadence of this
     * client's own: every answer carries `next_refresh_at`, and the next read
     * is scheduled just after the owner intends to have a new answer. It lives
     * on the controller's scope beside the heartbeat rather than in a
     * `LaunchedEffect` on the screen, so leaving the screen — or entering
     * picture-in-picture — cannot forget the guide.
     */
    private fun startGuideRefresh(origin: String, token: String) {
        guideRefresh?.cancel()
        val api = this.api ?: return
        guideRefresh = scope.launch {
            while (true) {
                // A guide that will not load leaves a working screen: rows fall
                // back to number and callsign and nothing else changes.
                // Check before the request, not only before the state write:
                // suppressing the write still left the request itself going out
                // under credentials the viewer has signed out of.
                if (profile != origin to token) return@launch
                val now = System.currentTimeMillis() / 1000
                val from = now - now.mod(LiveTvGuideReducer.SLOT_SECONDS)
                val fetched = runCatching { api.guide(from = from, hours = 6) }.getOrNull()
                if (profile != origin to token) return@launch
                fetched?.let { mutableState.value = mutableState.value.copy(guide = it) }
                delay(
                    LiveTvGuideReducer.nextPollDelaySeconds(
                        fetched, System.currentTimeMillis() / 1000,
                    ) * 1_000L,
                )
            }
        }
    }

    fun airing(channel: LiveTvChannel, now: Long = System.currentTimeMillis() / 1000): LiveTvAiring =
        LiveTvGuideReducer.airing(mutableState.value.guide, channel.id, now)

    /** The station's logo address from the guide, or null for the callsign. */
    fun stationLogo(channel: LiveTvChannel): String? =
        LiveTvGuideReducer.stationLogoUrl(mutableState.value.guide, channel.id)

    /** Drop observations at 20 minutes or the programme that owned them, whichever ends first. */
    fun expireSourceFormats(now: Long) {
        val latest = mutableState.value
        fun fresh(channel: LiveTvChannel): LiveTvChannel {
            val observed = channel.measuredSource?.observed_at ?: return channel
            val programmeEnd = LiveTvGuideReducer.channel(latest.guide, channel.id)?.programmes
                ?.firstOrNull { it.start <= observed && observed < it.end }?.end
            val ttlEnd = if (observed > Long.MAX_VALUE - 20 * 60) Long.MAX_VALUE else observed + 20 * 60
            val expiry = minOf(ttlEnd, programmeEnd ?: Long.MAX_VALUE)
            return if (now < expiry) channel else channel.copy(source_format = null)
        }
        mutableState.value = latest.copy(
            channels = latest.channels.map(::fresh),
            watching = latest.watching?.let(::fresh),
        )
    }

    companion object {
        @Volatile private var instance: LiveTvPlayer? = null
        fun get(context: Context): LiveTvPlayer = instance ?: synchronized(this) {
            instance ?: LiveTvPlayer(context).also { instance = it }
        }
    }
}

/**
 * The display handshake is allowed to suspend, but ownership is not.
 * Recheck both the channel serial and window generation before any player is
 * constructed; cancellation performs the same exact-session cleanup.
 */
internal suspend fun awaitLiveTvDisplayMode(
    mine: Long,
    currentSerial: () -> Long,
    ownerIsCurrent: () -> Boolean,
    match: suspend () -> DisplayModeMatchResult,
    cleanup: suspend () -> Unit,
): DisplayModeMatchResult? = try {
    val result = match()
    if (mine == currentSerial() && ownerIsCurrent()) {
        result
    } else {
        cleanup()
        null
    }
} catch (cancelled: CancellationException) {
    withContext(NonCancellable) { cleanup() }
    throw cancelled
}

internal fun liveTvPlaybackErrorCode(code: Int): String = when (code) {
    PlaybackException.ERROR_CODE_DECODER_INIT_FAILED,
    PlaybackException.ERROR_CODE_DECODER_QUERY_FAILED,
    PlaybackException.ERROR_CODE_DECODING_FAILED,
    PlaybackException.ERROR_CODE_DECODING_FORMAT_EXCEEDS_CAPABILITIES,
    PlaybackException.ERROR_CODE_DECODING_FORMAT_UNSUPPORTED -> "codec_unsupported"
    else -> "stream_failed"
}
