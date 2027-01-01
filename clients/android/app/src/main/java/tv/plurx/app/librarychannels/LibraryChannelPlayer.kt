@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.librarychannels

import android.content.Context
import android.os.SystemClock
import androidx.media3.common.MediaItem
import androidx.media3.common.MimeTypes
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import tv.plurx.app.data.Caps
import tv.plurx.app.data.CreateSessionReq
import tv.plurx.app.data.LibraryChannel
import tv.plurx.app.data.LibraryChannelFavourite
import tv.plurx.app.data.LibraryChannelProgramme
import tv.plurx.app.data.LibraryChannelResolved
import tv.plurx.app.data.LibraryChannelSessionRequest
import tv.plurx.app.data.Net
import tv.plurx.app.data.PlurxApi
import tv.plurx.app.data.Session
import tv.plurx.app.player.ClientSelection
import tv.plurx.app.player.CodecPolicy
import tv.plurx.app.player.DynamicCapabilities
import tv.plurx.app.player.DynamicRangePolicy
import tv.plurx.app.player.PlaybackControlSession
import tv.plurx.app.player.PlayerControlObservation
import tv.plurx.app.player.QualitySelection
import tv.plurx.app.player.SubtitleMode
import tv.plurx.app.player.SubtitleSelection
import tv.plurx.app.player.PlayerRole
import tv.plurx.app.player.PlurxPlayerBuilder
import tv.plurx.app.player.controlCapabilities
import java.util.UUID

/** What the page says while nothing plays: how many channels there are. */
internal fun scheduledChannels(count: Int): String =
    "$count scheduled ${if (count == 1) "channel" else "channels"} · guide times come from the server"

/**
 * What has gone wrong or moved, apart from the words in [LibraryChannelPlayerState.message].
 * The other layouts print the message; Encore says its own words from this.
 */
data class ChannelProblem(val kind: Kind, val channel: LibraryChannel? = null) {
    enum class Kind { JoinFailed, FavoriteNotSaved, EndedEarly, MovedOnWhilePaused }
}

data class LibraryChannelPlayerState(
    val channels: List<LibraryChannel> = emptyList(),
    val programmes: List<LibraryChannelProgramme> = emptyList(),
    val watching: LibraryChannel? = null,
    val resolved: LibraryChannelResolved? = null,
    val title: String? = null,
    val message: String = "Choose a channel to join its schedule.",
    val busy: Boolean = false,
    val paused: Boolean = false,
    val problem: ChannelProblem? = null,
    /** The channel a start under way is for. [watching] plays on until it does. */
    val joining: LibraryChannel? = null,
    /** Kept from one programme and channel to the next, until the channel stops. */
    val muted: Boolean = false,
    val stopped: LibraryChannelStopped? = null,
)

/** The channel that was stopped, which the list has as it is now, and when (Unix seconds) if it was the viewer who did. */
data class LibraryChannelStopped(val channelId: String, val at: Long?)

/**
 * Application-lifetime following controller. Library channels borrow the
 * finite-HLS transport, but never the finite-media progress/marker controller:
 * this is the fence that keeps a scheduled join out of resume and watch state.
 */
class LibraryChannelPlayer private constructor(context: Context) {
    private val appContext = context.applicationContext
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    val player: ExoPlayer = PlurxPlayerBuilder(appContext, PlayerRole.LibraryChannel).build(
        dataSource = OkHttpDataSource.Factory(Net.capabilityClient),
    )
    private val mutableState = MutableStateFlow(LibraryChannelPlayerState())
    val state: StateFlow<LibraryChannelPlayerState> = mutableState.asStateFlow()
    private var api: PlurxApi? = null
    private var profileOrigin: String? = null
    private var playbackId = UUID.randomUUID().toString()
    private var sessionId: String? = null
    private var tuneSequence = 0L
    private var boundary: Job? = null
    private var clockRefresh: Job? = null
    private var serverBaseMs = 0L
    private var monotonicBaseMs = 0L
    private val playbackControl = PlaybackControlSession(scope)
    private var controlCaps: DynamicCapabilities? = null
    private var mediaOriginMs = 0L
    private var mediaDurationMs = 0L

    init {
        // The tuned session's lease and control calls name one origin.
        scope.launch { Session.holdOriginWhile(mutableState.map { it.watching != null }) }
        player.addListener(object : Player.Listener {
            override fun onPlaybackStateChanged(playbackState: Int) {
                playbackControl.playerChanged()
                if (playbackState != Player.STATE_ENDED) return
                val current = mutableState.value
                val channel = current.watching ?: return
                // Another channel is being joined; this one's end changes nothing.
                if (current.busy) return
                if ((current.resolved?.ends_at_ms ?: 0) > serverNowMs()) {
                    mutableState.value = current.copy(
                        message = "This programme ended early. Waiting for its scheduled boundary.",
                        problem = ChannelProblem(ChannelProblem.Kind.EndedEarly, channel),
                    )
                } else {
                    rejoin(channel)
                }
            }

            override fun onPlayerError(error: PlaybackException) {
                playbackControl.playerChanged()
                // The picture that failed is the one a join under way replaces, and that join has its own end.
                if (mutableState.value.busy) return
                mutableState.value = mutableState.value.copy(
                    message = "This scheduled programme could not continue. Rejoin the channel to try again.",
                    problem = null,
                )
            }
        })
    }

    fun load(origin: String) {
        if (profileOrigin != origin || api == null) {
            stop(clearProfile = true)
            api = Net.api(origin)
            profileOrigin = origin
            playbackId = UUID.randomUUID().toString()
        }
        refresh()
    }

    fun refresh() {
        val client = api ?: return
        scope.launch {
            try {
                val allChannels = mutableListOf<LibraryChannel>()
                var after: String? = null
                do {
                    val page = client.libraryChannels(after = after)
                    allChannels += page
                    after = if (page.size == 100) page.lastOrNull()?.id else null
                } while (after != null)
                val channels = allChannels.sortedWith(
                    compareByDescending<LibraryChannel> { it.favourite }.thenBy { it.name.lowercase() },
                )
                val now = System.currentTimeMillis()
                val guide = loadGuide(client, channels.map { it.id }, now, now + 4 * 60 * 60 * 1_000)
                mutableState.value = mutableState.value.copy(
                    channels = channels,
                    programmes = guide,
                    // The one being watched is the list's too: its favorite changes while it plays.
                    watching = mutableState.value.watching?.let { was -> channels.firstOrNull { it.id == was.id } ?: was },
                    message = if (mutableState.value.watching != null) mutableState.value.message
                    else if (channels.isEmpty()) "No Library channels yet. An administrator can make the first one."
                    else scheduledChannels(channels.size),
                )
                pendingReturnChannelId?.let { pending ->
                    channels.firstOrNull { it.id == pending && it.enabled }?.let { channel ->
                        pendingReturnChannelId = null
                        tune(channel)
                    }
                }
            } catch (_: kotlinx.coroutines.CancellationException) {
            } catch (error: Exception) {
                mutableState.value = mutableState.value.copy(message = error.message ?: "Library channels are unavailable.")
            }
        }
    }

    private suspend fun loadGuide(client: PlurxApi, ids: List<String>, startMs: Long, endMs: Long): List<LibraryChannelProgramme> {
        val rows = mutableListOf<LibraryChannelProgramme>()
        ids.chunked(20).forEach { group ->
            var cursor: String? = null
            do {
                val response = client.libraryChannelGuidePage(group.joinToString(","), startMs, endMs, cursor)
                if (!response.isSuccessful) error("Guide request failed (${response.code()})")
                rows += response.body().orEmpty()
                cursor = response.headers()["X-Plurx-Next-Cursor"]
            } while (cursor != null)
        }
        return rows.sortedWith(compareBy<LibraryChannelProgramme> { it.starts_at_ms }.thenBy { it.channel_id })
    }

    fun tune(channel: LibraryChannel) { if (channel.enabled) rejoin(channel) }

    /** The channel being watched may have been switched off since; the server then says so. */
    private fun rejoin(channel: LibraryChannel) = tune(channel, retryOccurrenceChange = true)

    private fun tune(channel: LibraryChannel, retryOccurrenceChange: Boolean) {
        val client = api ?: return
        tuneSequence += 1
        val expected = tuneSequence
        mutableState.value = mutableState.value.copy(busy = true, joining = channel, stopped = null, message = "Joining ${channel.name}…", problem = null)
        scope.launch {
            try {
                val resolveStarted = SystemClock.elapsedRealtime()
                val resolved = client.resolveLibraryChannel(channel.id)
                recordServerClock(resolved.server_now_ms, resolveStarted)
                if (expected != tuneSequence) return@launch
                val capabilitySnapshot = Caps.snapshot(appContext)
                val caps = capabilitySnapshot.document
                controlCaps = controlCapabilities(capabilitySnapshot.legacyQuery)
                val response = client.createLibraryChannelSession(
                    channel.id,
                    LibraryChannelSessionRequest(
                        generation_id = resolved.generation_id,
                        occurrence = resolved.occurrence,
                        tune_sequence = expected,
                        playback = CreateSessionReq(
                            playback_id = playbackId,
                            request_id = UUID.randomUUID().toString(),
                            start = resolved.position_ms / 1_000.0,
                            native_subtitles = true,
                            caps = caps,
                        ),
                    ),
                )
                if (!response.isSuccessful) {
                    val responseText = runCatching { response.errorBody()?.string() }.getOrNull()
                    val failure = libraryChannelStartFailure(response.code(), responseText)
                    if (expected == tuneSequence && shouldRetryLibraryChannelStart(failure, retryOccurrenceChange)) {
                        tune(channel, retryOccurrenceChange = false)
                        return@launch
                    }
                    throw failure
                }
                val started = response.body()
                    ?: throw libraryChannelStartFailure(response.code(), null)
                if (expected != tuneSequence || started.library_channel.tune_sequence != expected) {
                    runCatching { client.endHlsSession(started.playback.session_id) }
                    return@launch
                }
                val before = sessionId
                sessionId = started.playback.session_id
                before?.let { runCatching { client.endHlsSession(it) } }
                // Stopped or tuned again meanwhile, and that has the new session to end.
                if (expected != tuneSequence) return@launch
                val title = mutableState.value.programmes.firstOrNull {
                    it.channel_id == channel.id && it.generation_id == resolved.generation_id &&
                        it.cycle == resolved.occurrence.cycle && it.ordinal == resolved.occurrence.ordinal
                }?.title ?: channel.name
                mutableState.value = mutableState.value.copy(
                    // The list may have been read again since the start was asked for.
                    watching = mutableState.value.channels.firstOrNull { it.id == channel.id } ?: channel,
                    resolved = resolved,
                    title = title,
                    busy = false, joining = null,
                    paused = false,
                    message = "Following live · seeking and watch history are off",
                    problem = null,
                )
                player.setMediaItem(
                    MediaItem.Builder().setUri(Session.url(started.playback.playlist_url))
                        .setMimeType(MimeTypes.APPLICATION_M3U8).build(),
                )
                player.prepare()
                player.playWhenReady = true
                mediaOriginMs = started.playback.media_origin_ms ?: resolved.position_ms
                mediaDurationMs = started.playback.duration_ms ?: 0L
                started.playback.control?.takeIf { it.isValid }?.let { bootstrap ->
                    playbackControl.begin(bootstrap = bootstrap, observe = ::controlObservation)
                } ?: playbackControl.end()
                scheduleBoundary(channel, resolved, expected)
                scheduleClockRefresh(channel, expected)
                scope.launch {
                    delay(2_000)
                    if (expected != tuneSequence) return@launch
                    val origin = started.playback.media_origin_ms ?: resolved.position_ms
                    val scheduledPosition = (serverNowMs() - resolved.starts_at_ms).coerceAtLeast(0)
                    val playerPosition = origin + player.currentPosition
                    if (scheduledPosition - playerPosition > 2_000) {
                        player.seekTo((scheduledPosition - origin).coerceAtLeast(0))
                    }
                }
            } catch (_: kotlinx.coroutines.CancellationException) {
            } catch (error: Exception) {
                if (expected == tuneSequence) {
                    mutableState.value = mutableState.value.copy(
                        busy = false, joining = null,
                        message = error.message ?: "The scheduled programme could not start.",
                        problem = ChannelProblem(ChannelProblem.Kind.JoinFailed, channel),
                    )
                }
            }
        }
    }

    fun togglePause() {
        val current = mutableState.value
        val channel = current.watching ?: return
        if (current.paused) {
            if ((current.resolved?.ends_at_ms ?: Long.MAX_VALUE) <= serverNowMs()) {
                if (!current.busy) rejoin(channel)
            } else {
                player.play()
                mutableState.value = current.copy(
                    paused = false,
                    message = "Following live · seeking and watch history are off",
                    problem = null,
                )
            }
        } else {
            player.pause()
            mutableState.value = current.copy(
                paused = true,
                message = "Paused. Resume rejoins server-now if the programme changes.",
            )
        }
        playbackControl.playerChanged()
    }

    fun toggleMute() {
        val current = mutableState.value
        if (current.watching == null) return
        player.volume = if (current.muted) 1f else 0f
        mutableState.value = current.copy(muted = !current.muted)
    }

    fun setFavourite(channel: LibraryChannel) {
        val client = api ?: return
        scope.launch {
            try {
                client.setLibraryChannelFavourite(channel.id, LibraryChannelFavourite(!channel.favourite))
                if (mutableState.value.problem?.kind == ChannelProblem.Kind.FavoriteNotSaved) {
                    mutableState.value = mutableState.value.copy(problem = null)
                }
                refresh()
            } catch (error: Exception) {
                mutableState.value = mutableState.value.copy(
                    message = error.message ?: "Favourite could not be saved.",
                    problem = ChannelProblem(ChannelProblem.Kind.FavoriteNotSaved, channel),
                )
            }
        }
    }

    /**
     * [byViewer] when it was asked for, and not a consequence of leaving the page or of something else that plays.
     * [chosenId] is the channel the viewer had already been shown a change to, where its join was not asked for yet.
     */
    fun stop(clearProfile: Boolean = false, byViewer: Boolean = false, chosenId: String? = null) {
        val was = mutableState.value
        val stopped = (chosenId ?: (was.joining ?: was.watching)?.id)?.let { LibraryChannelStopped(it, (System.currentTimeMillis() / 1000).takeIf { byViewer }) } ?: was.stopped
        tuneSequence += 1
        boundary?.cancel()
        boundary = null
        clockRefresh?.cancel()
        clockRefresh = null
        player.stop()
        playbackControl.end()
        player.clearMediaItems()
        player.volume = 1f
        val retiring = sessionId
        sessionId = null
        api?.let { client -> retiring?.let { id -> scope.launch { runCatching { client.endHlsSession(id) } } } }
        mutableState.value = LibraryChannelPlayerState(
            channels = if (clearProfile) emptyList() else was.channels,
            programmes = if (clearProfile) emptyList() else was.programmes,
            stopped = stopped.takeUnless { clearProfile },
        )
        if (clearProfile) {
            api = null
            profileOrigin = null
        }
    }

    private fun controlObservation(): PlayerControlObservation? {
        val capabilities = controlCaps ?: return null
        val duration = mediaDurationMs
        val position = (mediaOriginMs + player.currentPosition).coerceAtLeast(0L)
        return PlayerControlObservation(
            positionMs = position,
            durationMs = duration,
            bufferedFromMs = position,
            bufferedThroughMs = mediaOriginMs + player.bufferedPosition,
            rate = player.playbackParameters.speed.toDouble(),
            isPaused = !player.playWhenReady || mutableState.value.paused,
            isEnded = player.playbackState == Player.STATE_ENDED,
            isSeeking = false,
            hasStarted = player.playbackState == Player.STATE_READY,
            isLikelyToKeepUp = player.playbackState == Player.STATE_READY,
            errorCode = null,
            errorDetail = null,
            selection = ClientSelection(
                quality = QualitySelection.Auto,
                subtitle = SubtitleSelection(SubtitleMode.OFF),
                audioOffsetMs = 0,
                codec = CodecPolicy.AUTO,
                dynamicRange = DynamicRangePolicy.AUTO,
            ),
            capabilities = capabilities,
        )
    }

    private fun scheduleBoundary(channel: LibraryChannel, resolved: LibraryChannelResolved, expected: Long) {
        boundary?.cancel()
        boundary = scope.launch {
            delay((resolved.ends_at_ms - serverNowMs()).coerceAtLeast(0))
            if (expected != tuneSequence) return@launch
            if (mutableState.value.paused) {
                mutableState.value = mutableState.value.copy(
                    message = "The programme changed while paused. Resume to rejoin live.",
                    problem = ChannelProblem(ChannelProblem.Kind.MovedOnWhilePaused, channel),
                )
            } else rejoin(channel)
        }
    }

    private fun recordServerClock(serverNowMs: Long, requestStartedMs: Long) {
        val received = SystemClock.elapsedRealtime()
        serverBaseMs = serverNowMs + (received - requestStartedMs).coerceAtLeast(0) / 2
        monotonicBaseMs = received
    }

    private fun serverNowMs(): Long = if (serverBaseMs == 0L) System.currentTimeMillis()
    else serverBaseMs + (SystemClock.elapsedRealtime() - monotonicBaseMs).coerceAtLeast(0)

    private fun scheduleClockRefresh(channel: LibraryChannel, expected: Long) {
        clockRefresh?.cancel()
        val client = api ?: return
        clockRefresh = scope.launch {
            while (expected == tuneSequence) {
                delay(30_000)
                if (expected != tuneSequence || mutableState.value.paused) continue
                val started = SystemClock.elapsedRealtime()
                val fresh = runCatching { client.resolveLibraryChannel(channel.id) }.getOrNull() ?: continue
                recordServerClock(fresh.server_now_ms, started)
                val current = mutableState.value.resolved
                if (current == null || current.generation_id != fresh.generation_id || current.occurrence != fresh.occurrence) {
                    rejoin(channel)
                    return@launch
                }
                mutableState.value = mutableState.value.copy(resolved = fresh)
                scheduleBoundary(channel, fresh, expected)
            }
        }
    }

    companion object {
        @Volatile private var pendingReturnChannelId: String? = null
        fun returnToChannel(id: String) { pendingReturnChannelId = id }
        @Volatile private var instance: LibraryChannelPlayer? = null
        fun get(context: Context): LibraryChannelPlayer = instance ?: synchronized(this) {
            instance ?: LibraryChannelPlayer(context).also { instance = it }
        }
    }
}
