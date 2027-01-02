@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import androidx.media3.common.C
import androidx.media3.datasource.HttpDataSource
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import tv.plurx.app.data.SharedDeliveryAnswer

internal fun Throwable.deliveryAnswer(): SharedDeliveryAnswer? {
    val http = generateSequence(this) { it.cause }.take(8)
        .filterIsInstance<HttpDataSource.InvalidResponseCodeException>().firstOrNull() ?: return null
    return SharedDeliveryAnswer.decode(http.responseCode, http.responseBody)
}

/** Keep Media3's load and queued samples alive during a Receiver outage.
 * The common film-clock budget takes over if playback stops advancing. */
internal class SharedMediaPolicy : DefaultLoadErrorHandlingPolicy() {
    override fun getRetryDelayMsFor(loadErrorInfo: LoadErrorHandlingPolicy.LoadErrorInfo): Long {
        val answer = loadErrorInfo.exception.deliveryAnswer()
        if (answer != null && (answer.terminal || answer.retired)) return C.TIME_UNSET
        if (answer?.reconnecting == true) return answer.retryAfterMs ?: 500L
        return super.getRetryDelayMsFor(loadErrorInfo)
    }
}
