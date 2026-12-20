package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The cases are what a Ugoos AM9 Pro did on 2026-12-20: tunnelled playback
 * with sound the app decodes froze with the playhead at the start (stereo,
 * 5.1) or could not open its track (mono); untunnelled it played, and
 * tunnelled passthrough played.
 */
class TunnelingRecoveryTest {
    private val proved = mutableListOf<Pair<AudioPathKind, TunnelingEvidence>>()
    private var remembered = emptySet<AudioPathKind>()
    private val player = Any()
    private fun recovery() = TunnelingRecovery({ remembered }) { kind, evidence -> proved += kind to evidence }

    private fun TunnelingRecovery.opened(
        kind: AudioPathKind,
        tunneled: Boolean,
        at: Long = 0,
        selector: Boolean = tunneled,
        withheld: Boolean = !tunneled,
        owner: Any = player,
    ) = trackOpened(owner, kind, tunneled, at, selectorTunneling = selector, withheld = withheld)

    @Test
    fun aTunnelledTrackWhosePlayheadNeverMovesIsRetriedUntunnelledAndProvedOnlyByThatRetryPlaying() {
        val tunneling = recovery()
        assertNull(tunneling.opened(AudioPathKind.Decoded, tunneled = true))
        // The player says it is playing; the playhead stays at the start with
        // thirty seconds buffered. Media3's own "position advancing" callback
        // fires in this state, which is why it is not the evidence.
        tunneling.progress(player, positionMs = 0, playing = true)
        tunneling.progress(player, positionMs = 400, playing = true)
        assertEquals(AudioPathKind.Decoded, tunneling.blamesStall(player, true, 400, 30_000))
        tunneling.refuse(AudioPathKind.Decoded, TunnelingEvidence.Stall)
        tunneling.reopened(untunneledRetry = true)
        assertTrue(tunneling.refuses(AudioPathKind.Decoded))
        assertFalse(tunneling.refuses(AudioPathKind.Passthrough))
        // The reopened track is untunnelled; nothing more is asked of the selector.
        assertNull(tunneling.opened(AudioPathKind.Decoded, tunneled = false))
        assertNull(tunneling.blamesStall(player, false, 0, 30_000))
        // Opening is not proof, nor is a playhead short of a second, nor a paused one.
        tunneling.progress(player, positionMs = 900, playing = true)
        tunneling.progress(player, positionMs = 5_000, playing = false)
        assertTrue(proved.isEmpty())
        tunneling.progress(player, positionMs = TUNNELED_START_PROGRESS_MS, playing = true)
        assertEquals(listOf(AudioPathKind.Decoded to TunnelingEvidence.Stall), proved)
        // Once.
        tunneling.progress(player, positionMs = 9_000, playing = true)
        assertEquals(1, proved.size)
    }

    @Test
    fun whatPlaysAfterAFailedRetryProvesNothing() {
        // The untunnelled retry fails too and a transcode is opened on the same player.
        val failedAgain = recovery()
        assertTrue(failedAgain.blamesSinkFailure(selectorTunneling = true, kind = AudioPathKind.Decoded))
        failedAgain.refuse(AudioPathKind.Decoded, TunnelingEvidence.SinkFailure)
        failedAgain.reopened(untunneledRetry = true)
        failedAgain.abandonProof()
        failedAgain.reopened(untunneledRetry = false)
        failedAgain.opened(AudioPathKind.Decoded, tunneled = false)
        failedAgain.progress(player, 60_000, playing = true)
        assertTrue(proved.isEmpty())

        // The viewer changes the sound track before the retry has played.
        val switched = recovery()
        switched.opened(AudioPathKind.Decoded, tunneled = true)
        switched.refuse(switched.blamesStall(player, true, 0, 30_000), TunnelingEvidence.Stall)
        switched.reopened(untunneledRetry = true)
        switched.reopened(untunneledRetry = false)
        switched.opened(AudioPathKind.Decoded, tunneled = false)
        switched.progress(player, 60_000, playing = true)
        assertTrue(proved.isEmpty())

        // A retry that plays a different kind of sound than the one refused.
        val otherKind = recovery()
        otherKind.refuse(AudioPathKind.Decoded, TunnelingEvidence.SinkFailure)
        otherKind.reopened(untunneledRetry = true)
        otherKind.opened(AudioPathKind.Passthrough, tunneled = false, withheld = false)
        otherKind.progress(player, 60_000, playing = true)
        assertTrue(proved.isEmpty())
    }

    @Test
    fun aStallIsNotBlamedOnTunnellingWithoutItsEvidence() {
        val tunneling = recovery()
        // No sound track yet: the stream has not delivered one.
        assertNull(tunneling.blamesStall(player, true, 0, 30_000))
        tunneling.opened(AudioPathKind.Passthrough, tunneled = true, at = 60_000)
        // Too little media in hand: the wait may be the network's.
        assertNull(tunneling.blamesStall(player, true, 60_000, 60_000 + TUNNELED_START_MEDIA_IN_HAND_MS - 1))
        // The playhead is a second past where the track opened.
        assertNull(tunneling.blamesStall(player, true, 60_000 + TUNNELED_START_PROGRESS_MS, 90_000))
        // Tunnelling is not requested (a prepared successor never is).
        assertNull(tunneling.blamesStall(player, false, 60_000, 90_000))
        // The track belongs to another player: a successor that has not served yet.
        assertNull(tunneling.blamesStall(Any(), true, 60_000, 90_000))
        assertEquals(AudioPathKind.Passthrough, tunneling.blamesStall(player, true, 60_000, 90_000))
        // Another player's playhead says nothing about this track.
        tunneling.progress(Any(), 70_000, playing = true)
        assertEquals(AudioPathKind.Passthrough, tunneling.blamesStall(player, true, 60_000, 90_000))
        // Once the tunnelled playhead moved, later stalls of this kind are
        // something else, including on the new track a seek or a reopen makes.
        tunneling.progress(player, 61_000, playing = true)
        assertNull(tunneling.blamesStall(player, true, 61_000, 90_000))
        tunneling.reopened(untunneledRetry = false)
        tunneling.opened(AudioPathKind.Passthrough, tunneled = true, at = 0)
        assertNull(tunneling.blamesStall(player, true, 0, 30_000))
        assertFalse(tunneling.blamesSinkFailure(selectorTunneling = true, kind = AudioPathKind.Passthrough))
        assertTrue(proved.isEmpty())
    }

    @Test
    fun aReopenForgetsTheOldTrackAndItsTimeline() {
        val tunneling = recovery()
        // Opened deep into the film; a remux reopen restarts the player's timeline at zero.
        tunneling.opened(AudioPathKind.Decoded, tunneled = true, at = 600_000)
        tunneling.reopened(untunneledRetry = false)
        assertNull(tunneling.blamesStall(player, true, 0, 30_000))
        tunneling.progress(player, 5_000, playing = true)
        assertTrue(tunneling.blamesSinkFailure(selectorTunneling = true, kind = AudioPathKind.Decoded))
    }

    @Test
    fun aRememberedKindIsWithheldBeforeItsTrackOpensAndTheOtherKindStillTunnels() {
        remembered = setOf(AudioPathKind.Decoded)
        val tunneling = recovery()
        assertTrue(tunneling.refusesAny())
        // When the tracks are selected: a track that could never open tunnelled
        // (mono on the box) is not made to fail first.
        assertTrue(tunneling.anticipates(AudioPathKind.Decoded, selectorTunneling = true))
        assertFalse(tunneling.anticipates(AudioPathKind.Decoded, selectorTunneling = false))
        assertFalse(tunneling.anticipates(AudioPathKind.Passthrough, selectorTunneling = true))
        // When the track opens: passthrough is untouched; decoded sound that
        // was predicted wrongly and opened tunnelled is stopped.
        assertNull(tunneling.opened(AudioPathKind.Passthrough, tunneled = true))
        assertEquals(false, tunneling.opened(AudioPathKind.Decoded, tunneled = true))
        assertNull(tunneling.opened(AudioPathKind.Decoded, tunneled = false))
        // The viewer switches to a passthrough track: tunnelling comes back,
        // but only on a player it was turned off on.
        assertEquals(true, tunneling.opened(AudioPathKind.Passthrough, tunneled = false, withheld = true))
        assertNull(tunneling.opened(AudioPathKind.Passthrough, tunneled = false, withheld = false))
        assertTrue(proved.isEmpty())
        assertFalse(recovery().also { remembered = emptySet() }.refusesAny())
    }

    @Test
    fun aSoundTrackThatCannotOpenIsBlamedOnlyWhileTunnellingIsRequestedAndUnproven() {
        val tunneling = recovery()
        // Mono AAC on the box: the track never opened, so there is no track record.
        assertTrue(tunneling.blamesSinkFailure(selectorTunneling = true, kind = AudioPathKind.Decoded))
        assertFalse(tunneling.blamesSinkFailure(selectorTunneling = false, kind = AudioPathKind.Decoded))
        // A failure that does not say what it carried is blamed while nothing has tunnelled.
        assertTrue(tunneling.blamesSinkFailure(selectorTunneling = true, kind = null))
        tunneling.opened(AudioPathKind.Passthrough, tunneled = true)
        tunneling.progress(player, 2_000, playing = true)
        // Passthrough has tunnelled: its failures, and unexplained ones, are not tunnelling's.
        assertFalse(tunneling.blamesSinkFailure(selectorTunneling = true, kind = AudioPathKind.Passthrough))
        assertFalse(tunneling.blamesSinkFailure(selectorTunneling = true, kind = null))
        assertTrue(tunneling.blamesSinkFailure(selectorTunneling = true, kind = AudioPathKind.Decoded))
    }

    @Test
    fun aFailureOfUnknownKindRefusesBothForThisPlaybackAndProvesNeither() {
        val tunneling = recovery()
        tunneling.refuse(null, TunnelingEvidence.SinkFailure)
        tunneling.reopened(untunneledRetry = true)
        assertTrue(AudioPathKind.entries.all(tunneling::refuses))
        tunneling.opened(AudioPathKind.Decoded, tunneled = false)
        tunneling.progress(player, 5_000, playing = true)
        assertTrue(proved.isEmpty())
    }

    @Test
    fun memoryIsPerSystemBuildAndAnUnopenedTrackMustBeCuredTwice() {
        val build = "vendor/box/box:14/UP1A/1:userdebug/test-keys"
        val stored = mapOf(AudioPathKind.Decoded to build)
        assertEquals(setOf(AudioPathKind.Decoded), TunnelingMemory.refusedOn(build, stored::get))
        // A system update may have repaired it: try tunnelling again.
        assertEquals(emptySet<AudioPathKind>(),
            TunnelingMemory.refusedOn("vendor/box/box:14/UP1A/2:userdebug/test-keys", stored::get))
        assertEquals(emptySet<AudioPathKind>(), TunnelingMemory.refusedOn("", stored::get))
        assertEquals(emptySet<AudioPathKind>(), TunnelingMemory.refusedOn(null, stored::get))
        // A frozen clock cured by the retry is remembered at once; a track that
        // would not open can be a passing fault and needs a second playback.
        assertTrue(TunnelingMemory.remembersAfter(TunnelingEvidence.Stall, suspectedBefore = false))
        assertFalse(TunnelingMemory.remembersAfter(TunnelingEvidence.SinkFailure, suspectedBefore = false))
        assertTrue(TunnelingMemory.remembersAfter(TunnelingEvidence.SinkFailure, suspectedBefore = true))
        // An entry is for one output path.
        assertEquals("9", TunnelingMemory.routeKey(listOf(9)))
        assertEquals("8-9", TunnelingMemory.routeKey(listOf(9, 8, 9)))
        assertEquals("unknown", TunnelingMemory.routeKey(null))
        assertEquals("unknown", TunnelingMemory.routeKey(emptyList()))
    }
}
