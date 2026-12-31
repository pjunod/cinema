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
 * tunnelled passthrough played. A second sitting that evening added the
 * mono track whose failed open Media3 reported once and never retried.
 */
class TunnelingRecoveryTest {
    private val dts = AudioPathKind.passthrough(androidx.media3.common.C.ENCODING_DTS)
    private val eac3 = AudioPathKind.passthrough(androidx.media3.common.C.ENCODING_E_AC3)
    private val proved = mutableListOf<Pair<AudioPathKind, TunnelingEvidence>>()
    private var remembered = emptySet<AudioPathKind>()
    private val player = Any()
    private val worked = mutableListOf<AudioPathKind>()
    private fun recovery() = TunnelingRecovery(
        remembered = { remembered },
        proved = { kind, evidence -> proved += kind to evidence },
        worked = { worked += it },
    )

    private fun TunnelingRecovery.opened(
        kind: AudioPathKind,
        tunneled: Boolean,
        at: Long = 0,
        selector: Boolean = tunneled,
        withheld: Boolean = !tunneled,
        owner: Any = player,
    ) = trackOpened(owner, kind, tunneled, at, selectorTunneling = selector, withheld = withheld)

    @Test
    fun aFailedOpenIsNotTunnellingsWhenTheSelectionWasAlreadyUntunnelled() {
        remembered = setOf(eac3)
        fun blameAfter(selectedTunnelled: Boolean?): SinkBlame = recovery().run {
            tracksSelected(player, selectedTunnelled)
            assertTrue(anticipates(player, eac3, selectorTunneling = true))
            blamesSinkFailure(player, selectorTunneling = false, kind = eac3)
        }
        assertEquals(SinkBlame.None, blameAfter(selectedTunnelled = false))
        assertEquals(SinkBlame.Overtaken, blameAfter(selectedTunnelled = true))
        assertEquals("not known", SinkBlame.Overtaken, blameAfter(selectedTunnelled = null))
    }

    @Test
    fun aTunnelledTrackWhosePlayheadNeverMovesIsRetriedUntunnelledAndProvedOnlyByThatRetryPlaying() {
        val tunneling = recovery()
        assertNull(tunneling.opened(AudioPathKind.Decoded, tunneled = true))
        // The player says it is playing; the playhead stays at the start with
        // thirty seconds buffered. Media3's own "position advancing" callback
        // fires in this state, which is why it is not the evidence.
        tunneling.progress(player, positionMs = 0, playing = true, renderedFrames = 12)
        tunneling.progress(player, positionMs = 400, playing = true, renderedFrames = 12)
        assertEquals(AudioPathKind.Decoded, tunneling.blamesStall(player, true, 400, 30_000))
        tunneling.refuse(AudioPathKind.Decoded, TunnelingEvidence.Stall)
        tunneling.reopened(untunneledRetry = true)
        assertTrue(tunneling.refuses(AudioPathKind.Decoded))
        assertFalse(tunneling.refuses(dts))
        // The reopened track is untunnelled; nothing more is asked of the selector.
        assertNull(tunneling.opened(AudioPathKind.Decoded, tunneled = false))
        assertNull(tunneling.blamesStall(player, false, 0, 30_000))
        // Opening is not proof, nor is a playhead short of a second, nor a paused one.
        tunneling.progress(player, positionMs = 900, playing = true, renderedFrames = 12)
        tunneling.progress(player, positionMs = 5_000, playing = false, renderedFrames = 12)
        assertTrue(proved.isEmpty())
        tunneling.progress(player, positionMs = TUNNELED_START_PROGRESS_MS, playing = true, renderedFrames = 12)
        tunneling.progress(player, positionMs = 2_000, playing = true, renderedFrames = 36)
        assertEquals(listOf(AudioPathKind.Decoded to TunnelingEvidence.Stall), proved)
        // Once.
        tunneling.progress(player, positionMs = 9_000, playing = true, renderedFrames = 12)
        assertEquals(1, proved.size)
    }

    @Test
    fun aStalledTunnelledStartWhoseUntunnelledRetryCannotOpenIsRememberedAtOnce() {
        val truehd = AudioPathKind.passthrough(14)
        fun stalled() = recovery().also {
            it.opened(truehd, tunneled = true)
            it.progress(player, positionMs = 0, playing = true, renderedFrames = 12)
            assertEquals(truehd, it.blamesStall(player, true, 0, 30_000))
            it.refuse(truehd, TunnelingEvidence.Stall)
            it.reopened(untunneledRetry = true)
        }
        fun TunnelingRecovery.retryFailed(
            failure: AudioSinkFailure = AudioSinkFailure.InitFailed,
            blame: SinkBlame = SinkBlame.None,
            kind: AudioPathKind? = truehd,
            present: Boolean = true,
            routeChanged: Boolean = false,
        ) = also { retryCouldNotOpen(failure, blame, kind, present, routeChanged, route = "9") }
        fun TunnelingRecovery.stayedDown() = outputStayedDown(positionMs = 85, bufferedPositionMs = 30_000)
        // The AM9 Pro's sequence: the retry opens nothing, the rescue's track
        // opens and never plays, and the rescue stalls with media in hand.
        val box = stalled().retryFailed()
        box.abandonProof()
        box.reopened(untunneledRetry = false)
        box.opened(AudioPathKind.Decoded, tunneled = false)
        box.progress(player, positionMs = 85, playing = true, renderedFrames = 12)
        // A stall with nothing buffered may be the network's; the question stays open.
        assertNull(box.outputStayedDown(positionMs = 85, bufferedPositionMs = 500))
        assertEquals(truehd to "9", box.stayedDown())
        // Once.
        assertNull(box.stayedDown())
        assertEquals(truehd to "9", stalled().retryFailed(kind = null).stayedDown())
        // A passing fault: the rescue plays, so the output was not down, and
        // a stall later in that playback is an ordinary one.
        val passing = stalled().retryFailed()
        passing.abandonProof()
        passing.reopened(untunneledRetry = false)
        passing.opened(AudioPathKind.Decoded, tunneled = false)
        passing.progress(player, positionMs = TUNNELED_START_PROGRESS_MS, playing = true, renderedFrames = 12)
        passing.progress(player, positionMs = 2_000, playing = true, renderedFrames = 36)
        assertNull(passing.stayedDown())
        // Each part of the evidence is needed.
        assertNull(stalled().retryFailed(failure = AudioSinkFailure.WriteFailed).stayedDown())
        assertNull(stalled().retryFailed(blame = SinkBlame.Overtaken).stayedDown())
        assertNull(stalled().retryFailed(blame = SinkBlame.Tunneled).stayedDown())
        assertNull(stalled().retryFailed(kind = eac3).stayedDown())
        assertNull(stalled().retryFailed(present = false).stayedDown())
        assertNull(stalled().retryFailed(routeChanged = true).stayedDown())
        // No stalled start before it: an untunnelled open that fails says nothing.
        assertNull(recovery().retryFailed().stayedDown())
        // An output already down fails a tunnelled open as a sink failure, not
        // a stall; the retry failing after that blames nobody.
        val alreadyDown = recovery()
        assertEquals(SinkBlame.Tunneled, alreadyDown.blamesSinkFailure(player, true, eac3))
        alreadyDown.refuse(eac3, TunnelingEvidence.SinkFailure)
        alreadyDown.reopened(untunneledRetry = true)
        assertNull(alreadyDown.retryFailed(kind = eac3).stayedDown())
        // The retry opened its track, was paused before it could show
        // progress, and failed later: that is not a retry that opened nothing.
        val openedThenFailed = stalled()
        openedThenFailed.opened(truehd, tunneled = false)
        assertNull(openedThenFailed.retryFailed().stayedDown())
        // Anything but the retry itself ends the question before it is asked.
        val rescued = stalled()
        rescued.abandonProof()
        assertNull(rescued.retryFailed().stayedDown())
        // The controller notes the failed retry before it abandons the proof,
        // against the route the failure was judged on, and settles it at a stall.
        val source = java.io.File("src/main/java/tv/plurx/app/player/Controller.kt").readText()
        val noted = source.indexOf("if (currentRoute != null) tunneling.retryCouldNotOpen(")
        assertTrue(noted >= 0 && noted < source.indexOf("if (action != AudioSinkRecovery.UntunneledRetry) tunneling.abandonProof()"))
        assertTrue(source.contains("if (TunnelingMemory.remember(context, route, kind))"))
        assertTrue(source.substringAfter("private suspend fun onStall(").substringBefore("val positionMs = event.positionMs")
            .contains("rememberOutputTakenDown()"))
    }

    @Test
    fun whatPlaysAfterAFailedRetryProvesNothing() {
        // The untunnelled retry fails too and a transcode is opened on the same player.
        val failedAgain = recovery()
        assertEquals(SinkBlame.Tunneled, failedAgain.blamesSinkFailure(player, true, AudioPathKind.Decoded))
        failedAgain.refuse(AudioPathKind.Decoded, TunnelingEvidence.SinkFailure)
        failedAgain.reopened(untunneledRetry = true)
        failedAgain.abandonProof()
        failedAgain.reopened(untunneledRetry = false)
        failedAgain.opened(AudioPathKind.Decoded, tunneled = false)
        failedAgain.progress(player, 60_000, playing = true, renderedFrames = 12)
        assertTrue(proved.isEmpty())

        // The viewer changes the sound track before the retry has played.
        val switched = recovery()
        switched.opened(AudioPathKind.Decoded, tunneled = true)
        switched.refuse(switched.blamesStall(player, true, 0, 30_000), TunnelingEvidence.Stall)
        switched.reopened(untunneledRetry = true)
        switched.reopened(untunneledRetry = false)
        switched.opened(AudioPathKind.Decoded, tunneled = false)
        switched.progress(player, 60_000, playing = true, renderedFrames = 12)
        assertTrue(proved.isEmpty())

        // A retry that plays a different kind of sound than the one refused.
        val otherKind = recovery()
        otherKind.refuse(AudioPathKind.Decoded, TunnelingEvidence.SinkFailure)
        otherKind.reopened(untunneledRetry = true)
        otherKind.opened(dts, tunneled = false, withheld = false)
        otherKind.progress(player, 60_000, playing = true, renderedFrames = 12)
        assertTrue(proved.isEmpty())
    }

    @Test
    fun aStallIsNotBlamedOnTunnellingWithoutItsEvidence() {
        val tunneling = recovery()
        // No sound track yet: the stream has not delivered one.
        assertNull(tunneling.blamesStall(player, true, 0, 30_000))
        tunneling.opened(dts, tunneled = true, at = 60_000)
        // Too little media in hand: the wait may be the network's.
        assertNull(tunneling.blamesStall(player, true, 60_000, 60_000 + TUNNELED_START_MEDIA_IN_HAND_MS - 1))
        // The playhead is a second past where the track opened.
        assertNull(tunneling.blamesStall(player, true, 60_000 + TUNNELED_START_PROGRESS_MS, 90_000))
        // Tunnelling is not requested (a prepared successor never is).
        assertNull(tunneling.blamesStall(player, false, 60_000, 90_000))
        // The track belongs to another player: a successor that has not served yet.
        assertNull(tunneling.blamesStall(Any(), true, 60_000, 90_000))
        assertEquals(dts, tunneling.blamesStall(player, true, 60_000, 90_000))
        // Another player's playhead says nothing about this track.
        tunneling.progress(Any(), 70_000, playing = true, renderedFrames = 12)
        assertEquals(dts, tunneling.blamesStall(player, true, 60_000, 90_000))
        // Once the tunnelled playhead moved, later stalls of this kind are
        // something else, including on the new track a seek or a reopen makes.
        tunneling.progress(player, 61_000, playing = true, renderedFrames = 12)
        tunneling.progress(player, 62_000, playing = true, renderedFrames = 36)
        assertNull(tunneling.blamesStall(player, true, 61_000, 90_000))
        tunneling.reopened(untunneledRetry = false)
        tunneling.opened(dts, tunneled = true, at = 0)
        assertNull(tunneling.blamesStall(player, true, 0, 30_000))
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, true, dts))
        assertTrue(proved.isEmpty())
    }

    @Test
    fun aTunnelledStartIsOverdueOnItsOwnClock() {
        val tunneling = recovery()
        tunneling.opened(AudioPathKind.Decoded, tunneled = true)
        fun at(nowMs: Long, requested: Boolean = true, bufferedMs: Long = 12_000, owner: Any = player) =
            tunneling.startOverdue(owner, requested, selectorTunneling = true, 0, bufferedMs, nowMs)
        // The wait begins with media in hand, not with the first sample.
        assertNull(at(0, bufferedMs = 1_000))
        assertNull(at(5_000))
        assertNull(at(12_999))
        // Another player's question neither answers nor restarts it.
        assertNull(at(12_999, owner = Any()))
        assertEquals(AudioPathKind.Decoded, at(13_000))
        // Paused, the wait is over; playing again starts a new one.
        assertNull(at(14_000, requested = false))
        assertNull(at(15_000))
        assertNull(at(22_999))
        assertEquals(AudioPathKind.Decoded, at(23_000))
    }

    @Test
    fun aStartThatPlaysOrIsNotTunnelledIsNeverOverdue() {
        for (tunneled in listOf(true, false)) {
            val tunneling = recovery()
            tunneling.opened(AudioPathKind.Decoded, tunneled = tunneled)
            if (tunneled) {
                tunneling.progress(player, positionMs = 1_000, playing = true, renderedFrames = 24)
                tunneling.progress(player, positionMs = 1_500, playing = true, renderedFrames = 36)
            }
            for (now in 0L..60_000L step 1_000) {
                assertNull(tunneling.startOverdue(player, true, tunneled, 1_500, 30_000, now))
            }
        }
    }

    @Test
    fun onlyMedia3sStuckWhilePlayingIsATunnelledStartThatNeverMoved() {
        // Media3 wraps it: ExoPlaybackException "Unexpected runtime error".
        fun error(cause: Throwable?) = Exception("Unexpected runtime error", cause)
        fun stuck(type: Int) = androidx.media3.common.util.StuckPlayerException(type, 10_000)
        val playing = androidx.media3.common.util.StuckPlayerException.STUCK_PLAYING_NO_PROGRESS
        assertTrue(isStuckPlaying(error(stuck(playing))))
        assertTrue(isStuckPlaying(error(RuntimeException(stuck(playing)))))
        for (other in 0..4) if (other != playing) assertFalse(isStuckPlaying(error(stuck(other))))
        assertFalse(isStuckPlaying(error(null)))
    }

    /** AM9 Pro, 2026-12-30: a quality pressed during the freeze ended in "Playback stopped" or a longer freeze. */
    @Test
    fun aPendingQualityChangeDoesNotPutOffTheUntunnelledRetry() {
        val source = java.io.File("src/main/java/tv/plurx/app/player/Controller.kt").readText()
        val failed = source.substringAfter("private suspend fun handlePlayerError(")
        assertTrue(failed.indexOf("stuckTunneledStart(error)") in
            0 until failed.indexOf("stallGuard.defersPredecessorRecovery("))
        val overdue = source.substringAfter("private fun retryOverdueTunneledStart(").substringBefore("\n    }\n")
        assertFalse(overdue.contains("defersPredecessorRecovery"))
        assertTrue(overdue.contains("!stallGuard.requestPending"))
        // The sampling loop asks on every pass, whatever reset the stall tracker.
        assertTrue(source.substringAfter("stallWatchdogJob = scope.launch {")
            .substringBefore("openStallTracker.sample(").contains("retryOverdueTunneledStart(observedAtMs)"))
    }

    @Test
    fun aReopenForgetsTheOldTrackAndItsTimeline() {
        val tunneling = recovery()
        // Opened deep into the film; a remux reopen restarts the player's timeline at zero.
        tunneling.opened(AudioPathKind.Decoded, tunneled = true, at = 600_000)
        tunneling.reopened(untunneledRetry = false)
        assertNull(tunneling.blamesStall(player, true, 0, 30_000))
        tunneling.progress(player, 5_000, playing = true, renderedFrames = 12)
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, AudioPathKind.Decoded))
    }

    @Test
    fun aRememberedKindIsWithheldBeforeItsTrackOpensAndTheOtherKindStillTunnels() {
        remembered = setOf(AudioPathKind.Decoded)
        val tunneling = recovery()
        assertTrue(tunneling.refusesAny())
        // When the tracks are selected: a track that could never open tunnelled
        // (mono on the box) is not made to fail first.
        assertTrue(tunneling.anticipates(player, AudioPathKind.Decoded, selectorTunneling = true))
        assertFalse(tunneling.anticipates(player, AudioPathKind.Decoded, selectorTunneling = false))
        assertFalse(tunneling.anticipates(player, dts, selectorTunneling = true))
        // When the track opens: passthrough is untouched; decoded sound that
        // was predicted wrongly and opened tunnelled is stopped.
        assertNull(tunneling.opened(dts, tunneled = true))
        assertEquals(false, tunneling.opened(AudioPathKind.Decoded, tunneled = true))
        assertNull(tunneling.opened(AudioPathKind.Decoded, tunneled = false))
        // The viewer switches to a passthrough track: tunnelling comes back,
        // but only on a player it was turned off on.
        assertEquals(true, tunneling.opened(dts, tunneled = false, withheld = true))
        assertNull(tunneling.opened(dts, tunneled = false, withheld = false))
        assertTrue(proved.isEmpty())
        assertFalse(recovery().also { remembered = emptySet() }.refusesAny())
    }

    @Test
    fun aSoundTrackThatCannotOpenIsBlamedOnlyWhileTunnellingIsRequestedAndUnproven() {
        val tunneling = recovery()
        // Mono AAC on the box: the track never opened, so there is no track record.
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, AudioPathKind.Decoded))
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, false, AudioPathKind.Decoded))
        // A failure that does not say what it carried is blamed while nothing has tunnelled.
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, null))
        tunneling.opened(dts, tunneled = true)
        tunneling.progress(player, 2_000, playing = true, renderedFrames = 12)
        tunneling.progress(player, 3_000, playing = true, renderedFrames = 36)
        // This encoding has tunnelled, so its failures are not blamed on a failed tunnelled start.
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, true, dts))
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, true, null))
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, AudioPathKind.Decoded))
    }

    @Test
    fun aFailureOfUnknownKindRefusesBothForThisPlaybackAndProvesNeither() {
        val tunneling = recovery()
        tunneling.refuse(null, TunnelingEvidence.SinkFailure)
        tunneling.reopened(untunneledRetry = true)
        assertTrue(listOf(AudioPathKind.Decoded, dts, eac3).all(tunneling::refuses))
        tunneling.opened(AudioPathKind.Decoded, tunneled = false)
        tunneling.progress(player, 5_000, playing = true, renderedFrames = 12)
        assertTrue(proved.isEmpty())
    }

    @Test
    fun memoryIsPerSystemBuildAndAFailureMustBeCuredTwice() {
        val build = "vendor/box/box:14/UP1A/1:userdebug/test-keys"
        val stored = mapOf("tunneling-refused:decoded:9" to build, "tunneling-refused:${dts.wire}:9" to build,
            "tunneling-refused:${eac3.wire}:8" to build)
        assertEquals(setOf(AudioPathKind.Decoded, dts), TunnelingMemory.refusedOn(build, "9", stored))
        assertEquals(setOf(eac3), TunnelingMemory.refusedOn(build, "8", stored))
        // A system update may have repaired it: try tunnelling again.
        assertEquals(emptySet<AudioPathKind>(),
            TunnelingMemory.refusedOn("vendor/box/box:14/UP1A/2:userdebug/test-keys", "9", stored))
        assertEquals(emptySet<AudioPathKind>(), TunnelingMemory.refusedOn("", "9", stored))
        assertEquals(emptySet<AudioPathKind>(), TunnelingMemory.refusedOn(null, "9", stored))
        // One cured failure, a frozen clock or a track that would not open,
        // can be a passing fault that any reopen cures. It takes a second.
        assertFalse(TunnelingMemory.remembersAfter(suspectedBefore = false))
        assertTrue(TunnelingMemory.remembersAfter(suspectedBefore = true))
        // The kind of evidence does not shorten it: nothing here takes one.
        val memory = java.io.File("src/main/java/tv/plurx/app/player/TunnelingRecovery.kt").readText()
            .substringAfter("internal object TunnelingMemory")
        assertFalse(memory.contains("TunnelingEvidence"))
        assertTrue(memory.contains("remembersAfter(suspectedBefore = entries[key(SUSPECTED, kind, route)] == build)"))
        // An entry is for one output path.
        assertEquals("9", TunnelingMemory.routeKey(listOf(9)))
        assertEquals("8-9", TunnelingMemory.routeKey(listOf(9, 8, 9)))
        assertEquals("unknown", TunnelingMemory.routeKey(null))
        assertEquals("unknown", TunnelingMemory.routeKey(emptyList()))
    }

    @Test
    fun aFailedOpenIsBlamedOnTunnellingOnlyWhenItsSelectionRanTunnelled() {
        // Media3 tunnels only when one sound and one picture renderer both
        // can. A request alone is not tunnelling.
        val sound = RendererTunneling(sound = true, supported = true)
        val picture = RendererTunneling(sound = false, supported = true)
        assertTrue(tunnelingInEffect(listOf(sound, picture)))
        assertFalse(tunnelingInEffect(listOf(sound, picture.copy(supported = false))))
        assertFalse(tunnelingInEffect(listOf(sound.copy(supported = false), picture)))
        assertFalse(tunnelingInEffect(listOf(sound)))
        assertFalse(tunnelingInEffect(listOf(sound, sound, picture)))
        assertFalse(tunnelingInEffect(emptyList()))

        val tunneling = recovery()
        // A picture decoder without the feature: the open that failed was
        // not tunnelled, so an untunnelled retry would change nothing and
        // its "cure" would be remembered as this device refusing.
        tunneling.tracksSelected(player, tunneled = false)
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, true, AudioPathKind.Decoded))
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, true, null))
        tunneling.tracksSelected(player, tunneled = true)
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, AudioPathKind.Decoded))
        // Not known, or known only for another player: the request is all there is to go by.
        tunneling.tracksSelected(player, tunneled = null)
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, AudioPathKind.Decoded))
        tunneling.tracksSelected(Any(), tunneled = false)
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, AudioPathKind.Decoded))
    }

    @Test
    fun anOpenAlreadyUnderWayWhenAKnownRefusalWasAppliedIsOpenedAgainOnce() {
        remembered = setOf(AudioPathKind.Decoded)
        val tunneling = recovery()
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, false, AudioPathKind.Decoded))
        // The tracks are selected, the request is turned off, and the
        // tunnelled open that had already begun fails afterwards.
        assertTrue(tunneling.anticipates(player, AudioPathKind.Decoded, selectorTunneling = true))
        assertEquals(SinkBlame.Overtaken, tunneling.blamesSinkFailure(player, false, AudioPathKind.Decoded))
        assertEquals(SinkBlame.Overtaken, tunneling.blamesSinkFailure(player, false, null))
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(Any(), false, AudioPathKind.Decoded))
        // The reopen is untunnelled. Failing again is not tunnelling's doing.
        tunneling.reopened(untunneledRetry = true)
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, false, AudioPathKind.Decoded))
        // Nor is a failure after a track did open untunnelled.
        assertTrue(tunneling.anticipates(player, AudioPathKind.Decoded, selectorTunneling = true))
        assertNull(tunneling.opened(AudioPathKind.Decoded, tunneled = false))
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, false, AudioPathKind.Decoded))
        assertTrue(proved.isEmpty())
    }

    @Test
    fun tunnellingIsNotTurnedBackOnForTheKindItWasTurnedOffFor() {
        remembered = setOf(AudioPathKind.Decoded)
        val tunneling = recovery()
        assertTrue(tunneling.anticipates(player, AudioPathKind.Decoded, selectorTunneling = true))
        // The output route reads differently for a moment (a cable replugged),
        // so nothing is remembered for it when the track opens.
        remembered = emptySet()
        assertNull(tunneling.opened(AudioPathKind.Decoded, tunneled = false))
        // Another kind of sound is another matter.
        assertEquals(true, tunneling.opened(dts, tunneled = false, withheld = true))
        // A kind this playback refused itself is held the same way.
        val refusedHere = recovery()
        refusedHere.refuse(AudioPathKind.Decoded, TunnelingEvidence.Stall)
        refusedHere.reopened(untunneledRetry = true)
        assertNull(refusedHere.opened(AudioPathKind.Decoded, tunneled = false))
        assertEquals(true, refusedHere.opened(dts, tunneled = false, withheld = true))
    }

    @Test
    fun aTunnelledStartThatPlaysIsReportedOnceSoAnEarlierSuspicionCanBeDropped() {
        val tunneling = recovery()
        tunneling.opened(dts, tunneled = true)
        tunneling.progress(player, 500, playing = true, renderedFrames = 12)
        assertTrue(worked.isEmpty())
        tunneling.progress(player, 1_500, playing = true, renderedFrames = 12)
        tunneling.progress(player, 2_500, playing = true, renderedFrames = 36)
        tunneling.reopened(untunneledRetry = false)
        tunneling.opened(dts, tunneled = true)
        tunneling.progress(player, 5_000, playing = true, renderedFrames = 12)
        assertEquals(listOf(dts), worked)
        // An untunnelled track playing says nothing about tunnelling.
        tunneling.reopened(untunneledRetry = false)
        tunneling.opened(AudioPathKind.Decoded, tunneled = false)
        tunneling.progress(player, 9_000, playing = true, renderedFrames = 12)
        assertEquals(listOf(dts), worked)
    }

    @Test
    fun anAdvancingPlayheadWithAStaticPictureDoesNotProveTunnellingWorks() {
        val tunneling = recovery()
        tunneling.opened(dts, tunneled = true)
        tunneling.progress(player, 1_000, playing = true, renderedFrames = 12)
        tunneling.progress(player, 5_000, playing = true, renderedFrames = 12)
        assertTrue(worked.isEmpty())
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, dts))
        tunneling.progress(player, 6_000, playing = true, renderedFrames = 36)
        assertEquals(listOf(dts), worked)
        assertEquals(SinkBlame.None, tunneling.blamesSinkFailure(player, true, dts))
        assertEquals(SinkBlame.Tunneled, tunneling.blamesSinkFailure(player, true, eac3))
    }

    @Test
    fun aFailedOpenIsStillFailingUntilATrackOpensOrAnAttemptBegins() {
        // What the box did with a mono track, two times in three: Media3
        // reported the failed open once and never tried again.
        val tunneling = recovery()
        val ticket = tunneling.openFailing(player)
        assertTrue(tunneling.openStillFailing(player, ticket))
        assertFalse("another player's open", tunneling.openStillFailing(Any(), ticket))
        // Media3's own retry opened the track: the failure was a passing one.
        tunneling.opened(AudioPathKind.Decoded, tunneled = true)
        assertFalse(tunneling.openStillFailing(player, ticket))
        // A later report replaces an earlier one.
        val earlier = tunneling.openFailing(player)
        val later = tunneling.openFailing(player)
        assertFalse(tunneling.openStillFailing(player, earlier))
        assertTrue(tunneling.openStillFailing(player, later))
        // A reopen or a seek begins another attempt; the failure was the old one's.
        tunneling.reopened(untunneledRetry = false)
        assertFalse(tunneling.openStillFailing(player, later))
        // So does the failed playback Media3 raises itself, once it is answered.
        val answered = tunneling.openFailing(player)
        tunneling.refuse(AudioPathKind.Decoded, TunnelingEvidence.SinkFailure)
        assertFalse(tunneling.openStillFailing(player, answered))
        // And when it is answered by a route check, a rescue or a stop, none
        // of which begins an attempt at once: the wait must not answer again.
        val failed = tunneling.openFailing(player)
        tunneling.playbackFailed()
        assertFalse(tunneling.openStillFailing(player, failed))
    }

    @Test
    fun aFailedOpenLeftWhereItWasIsAnsweredAsTheFailedPlaybackItWouldHaveBecome() {
        val source = java.io.File("src/main/java/tv/plurx/app/player/Controller.kt").readText()
        // The notice arrives for the serving player only.
        assertTrue(source.contains(
            "override fun onAudioSinkError(eventTime: AnalyticsListener.EventTime, audioSinkError: Exception) {\n" +
                "                if (pipeline === player) noteSoundTrackOpenFailing(audioSinkError)"))
        val note = source.substringAfter("private fun noteSoundTrackOpenFailing(").substringBefore("\n    }\n")
        // Media3 has its time first, and its own outcome wins.
        // Its time starts when it can try again: after earlier outputs are released.
        assertTrue(note.contains("            AudioOutputReleases.process.awaitReleased(owner.playbackLooper)\n" +
            "            delay(SOUND_OPEN_RETRY_GRACE_MS)\n"))
        assertTrue(note.contains("if (owner !== player || !tunneling.openStillFailing(owner, ticket)) return@launch"))
        // A released controller answers nothing, and the answer is given once.
        assertTrue(note.contains("return@launch\n" +
            "            // The screen's scope outlives a released controller.\n" +
            "            if (!playbackControlBootstrapFence.isActive()) return@launch\n" +
            "            tunneling.playbackFailed()\n" +
            "            handleAudioSinkFailure("))
        // Media3 failing the playback takes the open over before any handler runs.
        assertTrue(source.contains(
            "        override fun onPlayerError(error: PlaybackException) {\n" +
                "            // Before anything is posted: this failure is now the outcome of\n" +
                "            // any open reported as failing, on every branch that handles it.\n" +
                "            tunneling.playbackFailed()\n"))
        // One handler decides, tunnelled or not: an untunnelled open that
        // stays failed (TrueHD on the box) must reach the transcode rescue.
        assertTrue(note.contains("handleAudioSinkFailure("))
        assertTrue(note.contains("PlaybackException.ERROR_CODE_AUDIO_TRACK_INIT_FAILED"))
        assertFalse(note.contains("retryUntunneled("))
    }

    @Test
    fun theControllerAsksTheRuleWhereverAPlaybackAttemptBeginsOrADeadlineFires() {
        val source = java.io.File("src/main/java/tv/plurx/app/player/Controller.kt").readText()
        // Every open and seek begins an attempt, including the stream
        // replacements that never reach `restartAt`.
        val begin = source.substringAfter("private fun beginPlaybackAttempt(").substringBefore("\n    }\n")
        assertTrue(begin.contains("tunneling.reopened(untunneledRetry = reason == UNTUNNELED_RETRY)"))
        assertEquals(1, Regex("tunneling\\.reopened\\(").findAll(source).count())
        // An open that carries a destination is watched by the presentation
        // deadline, not the stall tracker; both ask.
        val deadline = source.substringAfter("private fun sampleTargetPresentationDeadline()").substringBefore("\n    }\n")
        assertTrue(deadline.contains("tunnelingBlamedForStall()"))
        assertTrue(deadline.contains("targetPresentationDeadline.restartWait("))
        assertTrue(source.substringAfter("private suspend fun onStall(").substringBefore("\n    }\n")
            .contains("tunnelingBlamedForStall()"))
        // Positions are read on one timeline, not a rolling window's.
        assertFalse(source.contains("tunneling.progress(player, player.currentPosition"))
        assertTrue(source.contains("tunneled = config.tunneling,\n            positionMs = tunnelingClockMs(),"))
    }
}