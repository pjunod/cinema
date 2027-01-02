@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.player

import android.net.Uri
import androidx.media3.common.C
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.HttpDataSource
import androidx.media3.exoplayer.source.LoadEventInfo
import androidx.media3.exoplayer.source.MediaLoadData
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = android.app.Application::class)
class SharedMediaPolicyTest {
    private fun load(status: Int, body: String): LoadErrorHandlingPolicy.LoadErrorInfo {
        val spec = DataSpec(Uri.parse("https://b.test/api/v1/hls/movie/seg01.m4s"))
        val error = HttpDataSource.InvalidResponseCodeException(status, null, null, emptyMap(), spec, body.toByteArray())
        return LoadErrorHandlingPolicy.LoadErrorInfo(LoadEventInfo(1L, spec, 0L), MediaLoadData(C.DATA_TYPE_MEDIA), error, 2)
    }

    @Test fun onlyConfirmedTerminalAnswersCanRevokeTheBinding() {
        fun answer(status: Int, body: String) = requireNotNull(load(status, body).exception.deliveryAnswer())
        assertEquals(false, answer(410, """{"code":"session_ended"}""").terminal)
        assertEquals(false, answer(410, """{"code":"session_ended","persistence":"transient"}""").terminal)
        assertEquals(true, answer(410, """{"code":"sharing_revoked","persistence":"terminal"}""").terminal)
        assertEquals(true, answer(404, """{"code":"title_removed","persistence":"terminal"}""").terminal)
        assertEquals(false, answer(404, """{"code":"unrecognized","persistence":"terminal"}""").terminal)
    }

    @Test fun fragmentUsesLocalRetryExceptForReceiverPersistence() {
        val policy = SharedMediaPolicy()
        val failed = load(502, "")
        assertEquals(DefaultLoadErrorHandlingPolicy().getRetryDelayMsFor(failed), policy.getRetryDelayMsFor(failed))
        val reconnect = load(503, """{"code":"sharing_source_reconnecting","retry_after_ms":7351}""")
        assertEquals(7351L, policy.getRetryDelayMsFor(reconnect))
        assertEquals(C.TIME_UNSET, policy.getRetryDelayMsFor(load(410, """{"code":"session_ended"}""")))
        assertEquals(C.TIME_UNSET, policy.getRetryDelayMsFor(load(403, "")))
    }
}
