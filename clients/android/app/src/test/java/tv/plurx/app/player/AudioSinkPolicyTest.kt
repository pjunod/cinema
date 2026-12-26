package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Test

class AudioSinkPolicyTest {
    @Test
    fun media3AudioTrackCodesAreClassifiedWithoutBroadeningCodecFailures() {
        assertEquals(AudioSinkFailure.InitFailed, audioSinkFailure(5001))
        assertEquals(AudioSinkFailure.WriteFailed, audioSinkFailure(5002))
        assertEquals(AudioSinkFailure.WriteFailed, audioSinkFailure(5003))
        assertEquals(AudioSinkFailure.OffloadInitFailed, audioSinkFailure(5004))
        assertEquals(AudioSinkFailure.None, audioSinkFailure(4001))
        assertEquals(AudioSinkFailure.None, audioSinkFailure(5005))
    }

    @Test
    fun absentOutputFailsWithoutSpendingEitherRecovery() {
        assertEquals(
            AudioSinkRecovery.FailDisconnected,
            action(AudioSinkFailure.InitFailed, present = false, changed = true),
        )
    }

    @Test
    fun changedRouteGetsOneNewDecisionBeforeAnyTranscodeRescue() {
        assertEquals(
            AudioSinkRecovery.ReSnapshotAndRetry,
            action(AudioSinkFailure.WriteFailed, changed = true),
        )
        assertEquals(
            AudioSinkRecovery.TranscodeRescue,
            action(AudioSinkFailure.InitFailed, changed = true, routeRetryUsed = true),
        )
        assertEquals(
            AudioSinkRecovery.Fail,
            action(AudioSinkFailure.InitFailed, changed = true, routeRetryUsed = true,
                transcodeUsed = true),
        )
    }

    @Test
    fun unchangedRouteRescuesInitializationOnceAndNeverRetriesAnEstablishedWrite() {
        assertEquals(AudioSinkRecovery.TranscodeRescue, action(AudioSinkFailure.InitFailed))
        assertEquals(AudioSinkRecovery.TranscodeRescue, action(AudioSinkFailure.OffloadInitFailed))
        assertEquals(AudioSinkRecovery.Fail, action(AudioSinkFailure.InitFailed, transcodeUsed = true))
        assertEquals(AudioSinkRecovery.Fail, action(AudioSinkFailure.WriteFailed))
        assertEquals(AudioSinkRecovery.Fail, action(AudioSinkFailure.None))
    }

    private fun action(
        failure: AudioSinkFailure,
        present: Boolean = true,
        changed: Boolean = false,
        routeRetryUsed: Boolean = false,
        transcodeUsed: Boolean = false,
        untunneled: Boolean = false,
    ): AudioSinkRecovery = audioSinkAction(
        failure = failure,
        outputDevicePresent = present,
        routeChangedSinceSnapshot = changed,
        sinkRetryUsed = routeRetryUsed,
        transcodeRescueAlreadyUsed = transcodeUsed,
        untunneledRetryAvailable = untunneled,
    )

    @Test
    fun aTunnelledSinkFailureIsRetriedUntunnelledBeforeAnyTranscode() {
        // The same media without tunnelling comes before replacing its sound.
        assertEquals(AudioSinkRecovery.UntunneledRetry, action(AudioSinkFailure.InitFailed, untunneled = true))
        // A write failure had no recovery at all; untunnelled playback is one.
        assertEquals(AudioSinkRecovery.UntunneledRetry, action(AudioSinkFailure.WriteFailed, untunneled = true))
        assertEquals(AudioSinkRecovery.Fail, action(AudioSinkFailure.WriteFailed))
        // Even after the transcode rescue was spent on something else.
        assertEquals(AudioSinkRecovery.UntunneledRetry,
            action(AudioSinkFailure.InitFailed, transcodeUsed = true, untunneled = true))
        // The retry turns tunnelling off, so the next failure takes the old ladder.
        assertEquals(AudioSinkRecovery.TranscodeRescue, action(AudioSinkFailure.InitFailed))
        // A missing output or a changed route still comes first, and offload is not tunnelling.
        assertEquals(AudioSinkRecovery.FailDisconnected,
            action(AudioSinkFailure.InitFailed, present = false, untunneled = true))
        assertEquals(AudioSinkRecovery.ReSnapshotAndRetry,
            action(AudioSinkFailure.InitFailed, changed = true, untunneled = true))
        assertEquals(AudioSinkRecovery.TranscodeRescue, action(AudioSinkFailure.OffloadInitFailed, untunneled = true))
    }
}
