package tv.plurx.app.librarychannels

import kotlinx.serialization.Serializable
import tv.plurx.app.data.Net

@Serializable
private data class LibraryChannelErrorBody(
    val code: String? = null,
    val message: String? = null,
    val error: String? = null,
)

internal class LibraryChannelStartFailure(
    val status: Int,
    val code: String?,
    message: String,
) : Exception(message)

internal fun libraryChannelStartFailure(status: Int, responseBody: String?): LibraryChannelStartFailure {
    val body = responseBody?.let {
        runCatching { Net.json.decodeFromString<LibraryChannelErrorBody>(it) }.getOrNull()
    }
    val code = body?.code?.takeIf(String::isNotBlank)
    val detail = body?.message?.takeIf(String::isNotBlank)
        ?: body?.error?.takeIf(String::isNotBlank)
    val suffix = if (code == null) "HTTP $status" else "$code, HTTP $status"
    val message = if (detail == null) {
        "The scheduled programme could not start ($suffix)."
    } else {
        "$detail ($suffix)"
    }
    return LibraryChannelStartFailure(status, code, message)
}

internal fun shouldRetryLibraryChannelStart(
    failure: LibraryChannelStartFailure,
    retryOccurrenceChange: Boolean,
): Boolean = retryOccurrenceChange && failure.status == 409 && failure.code == "channel_occurrence_changed"

/**
 * Why a start was refused, in the viewer's words. The server's own name its
 * schedule and its files, so they are read only for their code; null when
 * there is nothing more to say than that it did not play.
 */
internal fun channelFailureReason(message: String): String? {
    val said = Regex("""^(.*) \((?:([a-z0-9_]+), )?HTTP \d+\)$""").find(message) ?: return null
    return when (said.groupValues[2]) {
        "file_missing" -> "Its file is missing."
        "scheduled_media_unavailable", "vod_source_rescan_required" -> "Its file is missing or has changed."
        "channel_unavailable" -> if ("Settings" in said.groupValues[1]) "Channels are switched off on your server." else "This channel is switched off."
        "channel_empty" -> "Nothing is scheduled on this channel."
        "channel_store_unavailable" -> "Your server can't read its channels right now."
        "encoder_capacity", "transcode_capacity_pending", "rolling_insufficient_capacity", "waiting_for_playback_capacity" -> "Your server is busy with other playback."
        else -> null
    }
}
