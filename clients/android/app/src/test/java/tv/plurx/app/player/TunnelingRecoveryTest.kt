package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The cases are what a Ugoos AM9 Pro did on 2026-12-20: tunnelled playback
 * with sound the app decodes froze at the start (stereo, 5.1) or could not
 * open its track (mono); untunnelled it played, and tunnelled passthrough
 * played.
 */
class TunnelingRecoveryTest {
    private val remembered = mutableListOf<AudioPathKind>()
    private fun recovery(known: Set<AudioPathKind> = emptySet()) = TunnelingRecovery(known) { remembered += it }

    @Test
    fun aTunnelledTrackWhoseClockNeverStartsIsRetriedUntunnelledAndThenRemembered() {
        val tunneling = recovery()
        assertNull(tunneling.trackOpened(AudioPathKind.Decoded, tunneled = true, positionMs = 0, selectorTunneling = true, withheld = false))
        // Twenty-three frames, a full buffer, and a playhead that never moved.
        assertEquals(AudioPathKind.Decoded, tunneling.blamesStall(selectorTunneling = true, positionMs = 0, bufferedPositionMs = 17_000))
        tunneling.refuse(AudioPathKind.Decoded)
        assertTrue(remembered.isEmpty())
        // The reopened track is untunnelled; nothing more is asked of the selector.
        assertNull(tunneling.trackOpened(AudioPathKind.Decoded, tunneled = false, positionMs = 0, selectorTunneling = false, withheld = true))
        assertNull(tunneling.blamesStall(selectorTunneling = false, positionMs = 0, bufferedPositionMs = 17_000))
        // Only its running clock shows tunnelling was the cause.
        tunneling.clockStarted()
        assertEquals(listOf(AudioPathKind.Decoded), remembered)
    }

    @Test
    fun aRetryThatNeverPlaysIsNotRemembered() {
        val tunneling = recovery()
        tunneling.trackOpened(AudioPathKind.Decoded, tunneled = true, positionMs = 0, selectorTunneling = true, withheld = false)
        tunneling.refuse(tunneling.blamesStall(true, 0, 17_000))
        tunneling.trackOpened(AudioPathKind.Decoded, tunneled = false, positionMs = 0, selectorTunneling = false, withheld = true)
        assertTrue(remembered.isEmpty())
        assertEquals(setOf(AudioPathKind.Decoded), tunneling.refusedKinds)
    }

    @Test
    fun aStallIsNotBlamedOnTunnellingWithoutItsEvidence() {
        val tunneling = recovery()
        // No sound track yet: the stream has not delivered one.
        assertNull(tunneling.blamesStall(true, 0, 17_000))
        tunneling.trackOpened(AudioPathKind.Passthrough, tunneled = true, positionMs = 60_000, selectorTunneling = true, withheld = false)
        // Too little media in hand: the wait may be the network's.
        assertNull(tunneling.blamesStall(true, 60_000, 60_000 + TUNNELED_START_MEDIA_IN_HAND_MS - 1))
        // The playhead moved: a clock is running whether or not it was reported.
        assertNull(tunneling.blamesStall(true, 60_000 + TUNNELED_START_PROGRESS_MS, 90_000))
        // Tunnelling is not requested (a prepared successor never is).
        assertNull(tunneling.blamesStall(false, 60_000, 90_000))
        assertEquals(AudioPathKind.Passthrough, tunneling.blamesStall(true, 60_000, 90_000))
        // Once the tunnelled clock ran, later stalls of this kind are something else,
        // including after a seek opens a new track.
        tunneling.clockStarted()
        assertNull(tunneling.blamesStall(true, 60_000, 90_000))
        tunneling.trackOpened(AudioPathKind.Passthrough, tunneled = true, positionMs = 600_000, selectorTunneling = true, withheld = false)
        assertNull(tunneling.blamesStall(true, 600_000, 630_000))
        assertFalse(tunneling.blamesSinkFailure(selectorTunneling = true, kind = AudioPathKind.Passthrough))
        assertTrue(remembered.isEmpty())
    }

    @Test
    fun aRememberedKindIsWithheldWhenItsTrackOpensAndTheOtherKindStillTunnels() {
        val tunneling = recovery(known = setOf(AudioPathKind.Decoded))
        // Passthrough is untouched.
        assertNull(tunneling.trackOpened(AudioPathKind.Passthrough, tunneled = true, positionMs = 0, selectorTunneling = true, withheld = false))
        // Decoded sound opens tunnelled once, and the selector is told to stop.
        assertEquals(false, tunneling.trackOpened(AudioPathKind.Decoded, tunneled = true, positionMs = 0, selectorTunneling = true, withheld = false))
        assertNull(tunneling.trackOpened(AudioPathKind.Decoded, tunneled = false, positionMs = 0, selectorTunneling = false, withheld = true))
        // The viewer switches to a passthrough track: tunnelling comes back,
        // but only on a player this turned it off on.
        assertEquals(true, tunneling.trackOpened(AudioPathKind.Passthrough, tunneled = false, positionMs = 0, selectorTunneling = false, withheld = true))
        assertNull(tunneling.trackOpened(AudioPathKind.Passthrough, tunneled = false, positionMs = 0, selectorTunneling = false, withheld = false))
        assertTrue(remembered.isEmpty())
    }

    @Test
    fun aSoundTrackThatCannotOpenWhileTunnellingIsRetriedOnce() {
        val tunneling = recovery()
        // Mono AAC on the box: the track never opened, so there is no track record.
        assertTrue(tunneling.blamesSinkFailure(selectorTunneling = true, kind = AudioPathKind.Decoded))
        tunneling.refuse(AudioPathKind.Decoded)
        // The retry turned the selector off; a second failure is not tunnelling's.
        assertFalse(tunneling.blamesSinkFailure(selectorTunneling = false, kind = AudioPathKind.Decoded))
        tunneling.trackOpened(AudioPathKind.Decoded, tunneled = false, positionMs = 0, selectorTunneling = false, withheld = true)
        tunneling.clockStarted()
        assertEquals(listOf(AudioPathKind.Decoded), remembered)
    }

    @Test
    fun aFailureOfUnknownKindRefusesBothForThisPlaybackAndRemembersNeither() {
        val tunneling = recovery()
        assertTrue(tunneling.blamesSinkFailure(selectorTunneling = true, kind = null))
        tunneling.refuse(null)
        assertEquals(AudioPathKind.entries.toSet(), tunneling.refusedKinds)
        tunneling.trackOpened(AudioPathKind.Decoded, tunneled = false, positionMs = 0, selectorTunneling = false, withheld = true)
        tunneling.clockStarted()
        assertTrue(remembered.isEmpty())
    }

    @Test
    fun aRememberedRefusalLastsOnlyForTheSystemBuildItWasLearnedOn() {
        val stored = mapOf(AudioPathKind.Decoded to "vendor/box/box:14/UP1A/1:userdebug/test-keys")
        assertEquals(setOf(AudioPathKind.Decoded),
            TunnelingMemory.refusedOn("vendor/box/box:14/UP1A/1:userdebug/test-keys", stored::get))
        // A system update may have repaired it: try tunnelling again.
        assertEquals(emptySet<AudioPathKind>(),
            TunnelingMemory.refusedOn("vendor/box/box:14/UP1A/2:userdebug/test-keys", stored::get))
        assertEquals(emptySet<AudioPathKind>(), TunnelingMemory.refusedOn("", stored::get))
        assertEquals(emptySet<AudioPathKind>(), TunnelingMemory.refusedOn(null, stored::get))
    }
}
