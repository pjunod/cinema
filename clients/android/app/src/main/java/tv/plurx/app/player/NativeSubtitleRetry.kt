@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import androidx.media3.common.C
import androidx.media3.common.Player
import androidx.media3.common.TrackGroup
import androidx.media3.common.Tracks
import androidx.media3.exoplayer.hls.HlsManifest
import androidx.media3.exoplayer.hls.playlist.HlsMultivariantPlaylist
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.coroutines.resume
import tv.plurx.app.data.SubTrack

internal fun HlsMultivariantPlaylist.storedSubtitleFormatId(trackId: String): String? =
    subtitles.singleOrNull { it.url?.getQueryParameter("track_id") == trackId }?.format?.id

internal fun Tracks.exactTextTrack(formatId: String): Pair<TrackGroup, Int>? =
    singleTextTrack { it == formatId }

/**
 * A sidecar attached to a directly played file. Media3 merges it with the file
 * and publishes every format as `<source index>:<configured id>`, so the
 * configured id never appears on its own there.
 */
internal fun Tracks.sidecarTextTrack(configuredId: String): Pair<TrackGroup, Int>? =
    singleTextTrack { id ->
        val source = id.substringBefore(':', missingDelimiterValue = "")
        source.isNotEmpty() && source.all(Char::isDigit) && id.substringAfter(':') == configuredId
    }

/** The attached rendition of a saved subtitle, by the identity its transport publishes. */
internal fun Player.storedTextTrack(track: SubTrack, directTransport: Boolean): Pair<TrackGroup, Int>? {
    val id = track.downloaded_subtitle_id
    if (directTransport) return currentTracks.sidecarTextTrack(downloadedCaptionId(track.index, id))
    if (id == null) return null
    val playlist = (currentManifest as? HlsManifest)?.multivariantPlaylist ?: return null
    return currentTracks.exactTextTrack(playlist.storedSubtitleFormatId(id) ?: return null)
}

private fun Tracks.singleTextTrack(matches: (String) -> Boolean): Pair<TrackGroup, Int>? =
    groups.asSequence().filter { it.type == C.TRACK_TYPE_TEXT }.flatMap { group ->
        (0 until group.length).asSequence().filter { group.getTrackFormat(it).id?.let(matches) == true }
            .map { group.mediaTrackGroup to it }
    }.singleOrNull()

/**
 * Wait for the playback thread to actually deselect text before reselecting.
 * Merely yielding the UI coroutine lets Media3 coalesce off/on and retain
 * already consumed empty HLS chunks. The item, video and audio stay attached.
 * Call on the player's application thread; a newer intent owns its own restore.
 */
internal suspend fun retryNativeTextRendition(
    player: Player,
    isCurrent: () -> Boolean,
    restore: () -> Unit,
) {
    if (!isCurrent()) return
    var listener: Player.Listener? = null
    try {
        withTimeoutOrNull(2_000) {
            suspendCancellableCoroutine<Unit> { continuation ->
                listener = object : Player.Listener {
                    override fun onTracksChanged(tracks: Tracks) {
                        if (!tracks.isTypeSelected(C.TRACK_TYPE_TEXT) && continuation.isActive) {
                            continuation.resume(Unit)
                        }
                    }
                }.also(player::addListener)
                player.trackSelectionParameters = player.trackSelectionParameters.buildUpon()
                    .clearOverridesOfType(C.TRACK_TYPE_TEXT)
                    .setTrackTypeDisabled(C.TRACK_TYPE_TEXT, true)
                    .build()
                if (!player.currentTracks.isTypeSelected(C.TRACK_TYPE_TEXT) && continuation.isActive) {
                    continuation.resume(Unit)
                }
            }
        }
    } finally {
        listener?.let(player::removeListener)
        // Timeout or cancellation must not strand the current intent disabled.
        if (isCurrent()) restore()
    }
}
