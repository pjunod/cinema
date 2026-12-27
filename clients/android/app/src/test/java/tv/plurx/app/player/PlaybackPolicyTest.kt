package tv.plurx.app.player

import androidx.media3.common.PlaybackException
import org.junit.Assert.assertTrue
import org.junit.Assert.assertFalse
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import tv.plurx.app.data.HdrType
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.Rung

/**
 * The decisions this client still makes on its own. The subtitle contract —
 * routing, rendition ordinals, the server's automatic pick, and the session
 * body each arm posts — is `SubtitlePolicyTest`'s.
 */
class PlaybackPolicyTest {

    @Test
    fun onlyOriginalDirectDolbyVisionBytesUseTheDecisionEnhancement() {
        val enhancement = tv.plurx.app.data.PlaybackEnhancement(
            listOf(tv.plurx.app.data.EnhancementBadge.DYN), emptyList(),
        )
        assertEquals(enhancement, directPlaybackEnhancement("direct", "dolby_vision", enhancement))
        // Session delivery and compatibility recovery own their reports; neither
        // may inherit the direct plan's DYN claim, including a DV copy remux.
        assertNull(directPlaybackEnhancement("remux", "dolby_vision", enhancement))
        assertNull(directPlaybackEnhancement("transcode", "dolby_vision", enhancement))
        assertNull(directPlaybackEnhancement("direct", "hdr10", enhancement))
        assertNull(directPlaybackEnhancement("direct", "sdr", enhancement))
        assertNull(directPlaybackEnhancement("direct", "dolby_vision", null))
    }

    // ---- §5.3 force says what the menu means --------------------------------

    @Test
    fun forceSaysWhatTheMenuMeans() {
        assertEquals("auto", decisionForce(PlaybackQuality.Auto))
        assertEquals("original", decisionForce(PlaybackQuality.Original))
        // Every rung is a request to transcode; how tall is the create's job.
        assertEquals("transcode", decisionForce(PlaybackQuality.Q2160))
        assertEquals("transcode", decisionForce(PlaybackQuality.Q1080))
        assertEquals("transcode", decisionForce(PlaybackQuality.Q720))
        assertEquals("transcode", decisionForce(PlaybackQuality.Q480))
        assertEquals("transcode", decisionForce(PlaybackQuality.Q360))
    }

    // ---- §4.2 the fidelity-preserving rescue ladder ------------------------

    @Test
    fun dolbyVisionDirectPlayGetsAContainerRescueBeforeTheSdrLastResort() {
        assertEquals(
            PlaybackErrorAction.RetryAsDolbyVisionRemux,
            playbackErrorAction("direct", true, false, false),
        )
        assertEquals(
            PlaybackErrorAction.RetryAsCompatibilityTranscode,
            playbackErrorAction("remux", true, true, false),
        )
        assertEquals(
            PlaybackErrorAction.RetryAsCompatibilityTranscode,
            playbackErrorAction("direct", false, false, false),
        )
        // Once the compatibility transcode has been tried there is no lower
        // fidelity mode left, and retrying it would loop.
        assertEquals(PlaybackErrorAction.Fail, playbackErrorAction("remux", true, true, true))
        // A transcode that fails has nothing cheaper to fall back to; retrying
        // it would loop.
        assertEquals(PlaybackErrorAction.Fail, playbackErrorAction("transcode", true, false, false))
        assertEquals(PlaybackErrorAction.Fail, playbackErrorAction("transcode", false, true, true))
    }

    @Test
    fun establishedHdrRetriesTheSameDeliveryAndNeverFallsThroughToSdr() {
        assertEquals(
            PlaybackErrorAction.RetrySameHDRDelivery,
            playbackErrorAction(
                deliveryMode = "remux",
                preservesDolbyVision = false,
                remuxRescueAlreadyUsed = false,
                transcodeRescueAlreadyUsed = false,
                deliveredRange = "hdr10",
                establishedPlayback = true,
                sameHdrRetryAlreadyUsed = false,
            ),
        )
        assertEquals(
            PlaybackErrorAction.Fail,
            playbackErrorAction(
                deliveryMode = "remux",
                preservesDolbyVision = false,
                remuxRescueAlreadyUsed = false,
                transcodeRescueAlreadyUsed = false,
                deliveredRange = "hdr10",
                establishedPlayback = true,
                sameHdrRetryAlreadyUsed = true,
            ),
        )
    }

    @Test
    fun transportAndBufferFailuresNeverSpendTheCompatibilityLadder() {
        for (errorCode in listOf(1003, 2000, 2001, 2002, 2004, 3002, 3004, 4006)) {
            assertEquals(false, isCompatibilityPlaybackError(errorCode))
            assertEquals(
                PlaybackErrorAction.Fail,
                playbackErrorAction(
                    deliveryMode = "remux",
                    preservesDolbyVision = true,
                    remuxRescueAlreadyUsed = false,
                    transcodeRescueAlreadyUsed = false,
                    mediaCompatibilityFailure = isCompatibilityPlaybackError(errorCode),
                ),
            )
        }
    }

    @Test
    fun onlyContainerAndDecoderRejectionMayChangeTheEncode() {
        for (errorCode in listOf(3001, 3003, 4001, 4002, 4003, 4004, 4005)) {
            assertEquals(true, isCompatibilityPlaybackError(errorCode))
        }
    }

    // ---- §5.6 the menu is the server's ladder ------------------------------

    @Test
    fun theQualityMenuIsTheServersLadder() {
        // A 1080p source: the server drops every rung above it.
        val ladder = listOf(
            Rung(1080, total_kbps = 8_192),
            Rung(720, total_kbps = 4_096),
            Rung(480, total_kbps = 2_048),
            Rung(360, total_kbps = 896),
            Rung(240, total_kbps = 660),
            Rung(144, total_kbps = 260),
        )
        val options = qualityOptions(ladder)

        assertEquals(
            listOf(
                PlaybackQuality.Auto,
                PlaybackQuality.Original,
                PlaybackQuality.Q1080,
                PlaybackQuality.Q720,
                PlaybackQuality.Q480,
                PlaybackQuality.Q360,
                PlaybackQuality.Q240,
                PlaybackQuality.Q144,
            ),
            options.map { it.quality },
        )
        assertEquals("1080p · 8.2 Mbps", options[2].label)
        assertEquals("360p · 896 kbps", options[5].label)
        assertEquals("240p · 660 kbps", options[6].label)
        assertEquals("144p · 260 kbps", options[7].label)
    }

    @Test
    fun anOldServerWithoutALadderKeepsTheStoredEnumAsItsMenu() {
        assertEquals(PlaybackQuality.entries.map { it }, qualityOptions(emptyList()).map { it.quality })
    }

    /**
     * Seen on a device: after the box refused a title's sound and playback
     * fell back to a re-encode, the menu still offered Original. Picking it
     * rebuilt the controller, which asked for the refused bytes and failed
     * again. The refusal now lives with the presentation.
     */
    @Test
    fun aTitleWhoseOwnBytesTheDeviceRefusedNoLongerOffersOriginal() {
        val ladder = listOf(Rung(1080, total_kbps = 8_192), Rung(720, total_kbps = 4_096))
        assertEquals(
            listOf(PlaybackQuality.Auto, PlaybackQuality.Q1080, PlaybackQuality.Q720),
            qualityOptions(ladder, originalRefused = true).map { it.quality },
        )
        assertEquals(
            PlaybackQuality.entries.filterNot { it == PlaybackQuality.Original },
            qualityOptions(emptyList(), originalRefused = true).map { it.quality },
        )
        // A stored Original has no row then; focus falls to the first one.
        assertEquals(0, playerSettingsFocusIndex(PlaybackQuality.Original, qualityOptions(ladder, originalRefused = true)))

        val intent = PlaybackIntent(initialQuality = PlaybackQuality.Auto)
        assertEquals(false, intent.originalRefused)
        intent.noteOriginalRefused()
        assertEquals(true, intent.originalRefused)

        fun read(name: String): String {
            val path = "src/main/java/tv/plurx/app/player/$name"
            val module = generateSequence(java.io.File("").absoluteFile) { it.parentFile }
                .first { java.io.File(it, path).isFile }
            return java.io.File(module, path).readText()
        }
        val controller = read("Controller.kt")
        val rescue = controller.substringAfter("private fun retryAsCompatibilityTranscode(")
            .substringBefore("restartAt(position, \"fallback\")")
        assertTrue("the rescue is recorded on the presentation", rescue.contains("playbackIntent.noteOriginalRefused()"))
        assertTrue("a rebuilt controller starts in the rescue",
            controller.contains("private var forceCompatibilityTranscode = playbackIntent.originalRefused"))
        assertTrue("and has no second rescue to spend",
            controller.contains("private var compatibilityTranscodeUsed = playbackIntent.originalRefused"))
        assertTrue("its first catalogue is narrowed too",
            controller.contains("autoCandidatesFor(plan.qualityCandidates, forceCompatibilityTranscode)"))
        val screen = read("PlayerScreen.kt")
        assertEquals("both menus ask", 2,
            Regex("qualityOptions\\(plan\\.ladder, controller\\.originalRefused\\)").findAll(screen).count())
        // The frame-drop line only asks whether anything lower exists; it offers nothing.
        assertEquals("and no menu is built without asking", 2,
            Regex("(?<!lowerQualityOffered\\()qualityOptions\\(").findAll(screen).count())
        assertTrue("the record ends with the title",
            screen.contains("val playbackIntent = remember(itemId, fileId) {"))
        assertEquals("only the transcode rescue records it", 1,
            Regex("noteOriginalRefused\\(\\)").findAll(controller).count())
        assertTrue("a retained Original is withdrawn with it",
            rescue.contains("if (retainedQualityRequest == PlaybackQuality.Original) retainedQualityRequest = null"))
        val reroute = controller.substringAfter("AudioSinkRecovery.ReSnapshotAndRetry -> {")
            .substringBefore("replan(realPosition(), \"audio-route\"")
        assertTrue("a changed output gets a fresh decision", reroute.contains("playbackIntent.clearOriginalRefused()"))
        intent.clearOriginalRefused()
        assertEquals(false, intent.originalRefused)
    }

    // ---- Badges M3: what is actually on screen ------------------------------

    @Test
    fun aServerThatSaysNothingLeavesTheBadgeSourceOnly() {
        assertNull(renderedRange(null, null, null, setOf(HdrType.DOLBY_VISION)))
    }

    @Test
    fun anSdrPanelRendersSdrWhateverTheServerDelivers() {
        // The one case that needs no decoder at all: there is nowhere for the
        // extra range to go.
        assertEquals(SDR, renderedRange(DOLBY_VISION, null, null, emptySet()))
        assertEquals(SDR, renderedRange(HDR10, null, null, emptySet()))
        assertEquals(SDR, renderedRange(HLG, null, null, emptySet()))
    }

    @Test
    fun theDisplayGatesEachGradeSeparately() {
        // An HDR10-only panel is not a Dolby Vision panel; a DV panel is a PQ
        // panel and an HLG panel both.
        assertEquals(SDR, renderedRange(DOLBY_VISION, null, null, setOf(HdrType.HDR10)))
        assertEquals(DOLBY_VISION, renderedRange(DOLBY_VISION, null, null, setOf(HdrType.DOLBY_VISION)))
        assertEquals(HDR10, renderedRange(HDR10, null, null, setOf(HdrType.HDR10_PLUS)))
        assertEquals(SDR, renderedRange(HLG, null, null, setOf(HdrType.HDR10)))
        assertEquals(HLG, renderedRange(HLG, null, null, setOf(HdrType.HLG)))
    }

    @Test
    fun theDecoderWinsWhenItContradictsThePlan() {
        val dvPanel = setOf(HdrType.DOLBY_VISION, HdrType.HDR10)
        // Preserved DV that the device is in fact playing as its PQ base.
        assertEquals(HDR10, renderedRange(DOLBY_VISION, "video/hevc", COLOR_TRANSFER_ST2084, dvPanel))
        // The DV decoder engaged: a PQ transfer on a DV sample MIME is still DV.
        assertEquals(
            DOLBY_VISION,
            renderedRange(DOLBY_VISION, "video/dolby-vision", COLOR_TRANSFER_ST2084, dvPanel),
        )
        // An explicit SDR transfer contradicts an HDR plan outright.
        assertEquals(SDR, renderedRange(HDR10, "video/avc", COLOR_TRANSFER_SDR, dvPanel))
    }

    @Test
    fun silenceFromTheDecoderIsNotAContradiction() {
        val panel = setOf(HdrType.HDR10)
        // An HLS variant can publish no ColorInfo at all. Absence of evidence
        // must not become evidence of SDR — the server's answer stands.
        assertEquals(HDR10, renderedRange(HDR10, "video/hevc", null, panel))
        assertEquals(HDR10, renderedRange(HDR10, "video/hevc", COLOR_TRANSFER_UNSET, panel))
        assertEquals(HDR10, renderedRange(HDR10, null, null, panel))
    }

    private companion object {
        const val DOLBY_VISION = "dolby_vision"
        const val HDR10 = "hdr10"
        const val HLG = "hlg"
        const val SDR = "sdr"

        // Media3 `C.COLOR_TRANSFER_*` / `Format.NO_VALUE`, restated so the
        // table above reads as a table.
        const val COLOR_TRANSFER_SDR = 3
        const val COLOR_TRANSFER_ST2084 = 6
        const val COLOR_TRANSFER_UNSET = -1
    }

    @Test
    fun aDirectPlayWithNoShowablePictureIsACompatibilityFailure() {
        assertTrue(pictureUnreadable("direct", planHasPicture = true, trackGroups = 2, playableVideoGroups = 0))
        // Tracks not known yet, an audio plan, a picture the player can show,
        // and streams the server made are not this failure.
        assertFalse(pictureUnreadable("direct", planHasPicture = true, trackGroups = 0, playableVideoGroups = 0))
        assertFalse(pictureUnreadable("direct", planHasPicture = false, trackGroups = 1, playableVideoGroups = 0))
        assertFalse(pictureUnreadable("direct", planHasPicture = true, trackGroups = 2, playableVideoGroups = 1))
        assertFalse(pictureUnreadable("transcode", planHasPicture = true, trackGroups = 1, playableVideoGroups = 0))
        assertFalse(pictureUnreadable("remux", planHasPicture = true, trackGroups = 1, playableVideoGroups = 0))
    }
}

/**
 * Which class of failure Media3 reported, in the protocol's vocabulary.
 *
 * The classes are not decoration. A decoder error says this device cannot play
 * this recipe and a different rung might; a network error says nothing about
 * the recipe at all; a manifest error is about what the server produced.
 * Collapsing them to `unknown` hands the arbiter one word where it has to
 * choose between three different answers — which is exactly the ambiguity M5
 * exists to remove.
 */
class ControlErrorClassTest {

    @Test
    fun eachMedia3ErrorFamilyKeepsItsOwnAnswer() {
        assertEquals(
            ClientErrorCode.NETWORK,
            controlErrorCode(PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED),
        )
        assertEquals(ClientErrorCode.NETWORK, controlErrorCode(PlaybackException.ERROR_CODE_TIMEOUT))
        assertEquals(
            ClientErrorCode.MANIFEST,
            controlErrorCode(PlaybackException.ERROR_CODE_PARSING_MANIFEST_MALFORMED),
        )
        assertEquals(
            ClientErrorCode.DECODER,
            controlErrorCode(PlaybackException.ERROR_CODE_DECODING_FAILED),
        )
        assertEquals(
            ClientErrorCode.DECODER,
            controlErrorCode(PlaybackException.ERROR_CODE_AUDIO_TRACK_INIT_FAILED),
        )
        assertEquals(
            ClientErrorCode.DRM,
            controlErrorCode(PlaybackException.ERROR_CODE_DRM_UNSPECIFIED),
        )
    }

    /**
     * The parsing family splits, and getting it wrong tells the arbiter the
     * opposite of what this client believes. A malformed or unsupported
     * *container* is what drives the DV-remux and compatibility-transcode
     * ladder — the client is about to re-encode the file — so reporting it as
     * a manifest error would say the server produced a bad playlist.
     */
    @Test
    fun aBadContainerIsNotABadPlaylist() {
        for (code in listOf(
            PlaybackException.ERROR_CODE_PARSING_CONTAINER_MALFORMED,
            PlaybackException.ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED,
        )) {
            assertEquals(ClientErrorCode.MEDIA, controlErrorCode(code))
            // The same codes this client's own ladder calls a compatibility
            // failure. If these two ever disagree, one of them is lying to
            // somebody.
            assertEquals(true, isCompatibilityPlaybackError(code))
        }
        assertEquals(
            ClientErrorCode.MANIFEST,
            controlErrorCode(PlaybackException.ERROR_CODE_PARSING_MANIFEST_UNSUPPORTED),
        )
    }

    /**
     * An unrecognised code is `unknown` rather than a nearby guess. A wrong
     * class is worse than no class: the arbiter would act on it.
     */
    @Test
    fun anUnrecognisedCodeClaimsNothing() {
        assertEquals(ClientErrorCode.UNKNOWN, controlErrorCode(PlaybackException.ERROR_CODE_UNSPECIFIED))
        assertEquals(ClientErrorCode.UNKNOWN, controlErrorCode(999_999))
    }

    /**
     * Every class must survive the wire's own bounding, or the evidence is
     * dropped silently at the last step.
     */
    @Test
    fun everyClassSurvivesTheWiresBounding() {
        for (code in listOf(
            PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED,
            PlaybackException.ERROR_CODE_PARSING_MANIFEST_MALFORMED,
            PlaybackException.ERROR_CODE_DECODING_FAILED,
            PlaybackException.ERROR_CODE_UNSPECIFIED,
        )) {
            val observation = ClientObservation(
                decoderState = DecoderState.FAILED,
                errorCode = controlErrorCode(code),
                errorDetail = "detail",
            )
            val bounded = observation.bounded()
            assertEquals(controlErrorCode(code), bounded?.errorCode)
            assertEquals(DecoderState.FAILED, bounded?.decoderState)
        }
    }
}


/**
 * Ruling D3. The fallback is the branch the whole fleet takes, so the ask
 * bound is added to every real stall on every device — and the three platforms
 * carry the same pair of numbers, so a drift is visible here rather than
 * silent.
 */
class ControlAskBoundTest {

    @Test
    fun theAskBoundIsShortAndItsCapIsLonger() {
        assertEquals(1_500L, CONTROL_ASK_MS)
        assertEquals(3_000L, CONTROL_ASK_CAP_MS)
        assertTrue(CONTROL_ASK_CAP_MS > CONTROL_ASK_MS)
    }
}


/**
 * The verdict that ends the compatibility ladder before its last two rungs.
 *
 * The rule this pins is a carve-out, and a carve-out is the kind of thing a
 * later edit deletes as redundant: `terminalVerdict` deliberately outlives the
 * session that earned it, so without the transport check a dropped link would
 * inherit a sentence written about something else entirely.
 */
class LadderVerdictTest {

    private val terminal = ControlAction(type = "terminal", message = "Production stopped.")

    /** The case the slice exists for: a source the producer has ruled out. */
    @Test
    fun aTerminalVerdictEndsTheLadderForAMediaFailure() {
        assertEquals(
            terminal,
            ladderVerdict(
                errorCode = PlaybackException.ERROR_CODE_DECODING_FORMAT_UNSUPPORTED,
                verdict = terminal,
            ),
        )
    }

    /**
     * A dropped link keeps the client's own words. The verdict outlives its
     * session, so it may have been formed for a cause that has nothing to do
     * with why this socket died.
     */
    @Test
    fun aTransportFailureNeverBorrowsTheServersWords() {
        for (code in listOf(2000, 2001, 2002, 2003, 2004, 2007, 2008)) {
            assertNull(
                "transport code $code must not inherit a verdict",
                ladderVerdict(errorCode = code, verdict = terminal),
            )
        }
    }

    /**
     * A `hold` or a `retry_resource` on a dead item would leave the player
     * with nothing to render and no path forward. The ladder is the only
     * thing that can still produce a picture, so those keep walking it.
     */
    @Test
    fun onlyATerminalVerdictEndsTheLadder() {
        for (type in listOf("hold", "retry_resource", "none")) {
            assertNull(
                "a $type verdict must not end the ladder",
                ladderVerdict(
                    errorCode = PlaybackException.ERROR_CODE_DECODING_FAILED,
                    verdict = ControlAction(type = type, reason = "busy"),
                ),
            )
        }
    }

    @Test
    fun noVerdictKeepsTheLadderWalking() {
        assertNull(
            ladderVerdict(
                errorCode = PlaybackException.ERROR_CODE_DECODING_FAILED,
                verdict = null,
            ),
        )
    }

    // ---- M5 addition 3: BEHIND_LIVE_WINDOW on a finite timeline ------------
    //
    // UNRUN on the machine this was written on: there is no Android toolchain
    // there. See the PR's "Needs an Android toolchain or a device" list.

    // The predicate only; the recovery's EFFECTS (one seek, one prepare, the
    // per-attach budget, the re-arm on a committed prepared successor) are
    // `BehindLiveWindowRecoveryTest`.
    @Test
    fun behindLiveWindowRecoversOnceOnAFiniteTimeline() {
        assertEquals(
            PlaybackException.ERROR_CODE_BEHIND_LIVE_WINDOW,
            ERROR_CODE_BEHIND_LIVE_WINDOW,
        )
        assertTrue(
            behindLiveWindowRecovers(
                errorCode = ERROR_CODE_BEHIND_LIVE_WINDOW,
                live = false,
                used = 0,
            ),
        )
        assertFalse(
            "a second 1002 on the same attach is the recovery not having worked",
            behindLiveWindowRecovers(
                errorCode = ERROR_CODE_BEHIND_LIVE_WINDOW,
                live = false,
                used = 1,
            ),
        )
    }

    @Test
    fun aLiveItemKeepsTodaysFailAndNeverSeeksToTheDefaultPosition() {
        assertFalse(
            "seekToDefaultPosition is a live-edge policy the contract forbids",
            behindLiveWindowRecovers(
                errorCode = ERROR_CODE_BEHIND_LIVE_WINDOW,
                live = true,
                used = 0,
            ),
        )
    }

    @Test
    fun noOtherErrorCodeTakesTheBehindLiveWindowRecovery() {
        for (code in listOf(
            PlaybackException.ERROR_CODE_IO_BAD_HTTP_STATUS,
            PlaybackException.ERROR_CODE_DECODING_FAILED,
            PlaybackException.ERROR_CODE_PARSING_CONTAINER_MALFORMED,
            PlaybackException.ERROR_CODE_IO_NETWORK_CONNECTION_FAILED,
        )) {
            assertFalse(
                "code $code is not BEHIND_LIVE_WINDOW",
                behindLiveWindowRecovers(errorCode = code, live = false, used = 0),
            )
        }
        // …and 1002 is still whatever the ladder says it is: the recovery is an
        // addition above `playbackErrorAction`, not a change to it.
        assertEquals(
            PlaybackErrorAction.Fail,
            playbackErrorAction(
                deliveryMode = "transcode",
                preservesDolbyVision = false,
                remuxRescueAlreadyUsed = false,
                transcodeRescueAlreadyUsed = false,
                mediaCompatibilityFailure =
                    isCompatibilityPlaybackError(ERROR_CODE_BEHIND_LIVE_WINDOW),
            ),
        )
    }

    // ---- node failover is gated on the status the failure carried -----------

    @Test
    fun aConnectionLevelTransportFailureTriesAnotherNode() {
        // No response at all: refused, reset, timed out. Another ingress is
        // exactly what this is for.
        assertTrue(nodeFailoverEligible(2001, null))
        assertTrue(nodeFailoverEligible(2002, null))
        assertTrue(nodeFailoverEligible(2004, null))
    }

    @Test
    fun aServerErrorTriesAnotherNodeExceptWhenEveryNodeWouldSayIt() {
        assertTrue(nodeFailoverEligible(2004, 500))
        assertTrue(nodeFailoverEligible(2004, 502))
        assertTrue(nodeFailoverEligible(2004, 503))
        // 501 and 505 are statements about the build and the protocol, and
        // every node runs the same build.
        assertFalse(nodeFailoverEligible(2004, 501))
        assertFalse(nodeFailoverEligible(2004, 505))
    }

    @Test
    fun aClientErrorIsTerminalAndNeverWalksTheIngressList() {
        // The regression this closes: every one of these used to spend a full
        // player prepare per node before the viewer saw the same error.
        assertFalse(nodeFailoverEligible(2004, 401))
        assertFalse(nodeFailoverEligible(2004, 403))
        assertFalse(nodeFailoverEligible(2004, 404))
        assertFalse(nodeFailoverEligible(2004, 409))
        assertFalse(nodeFailoverEligible(2004, 410))
        assertFalse(nodeFailoverEligible(2004, 416))
    }

    @Test
    fun aNonTransportErrorIsNeverEligibleWhateverTheStatus() {
        // The allowlist still decides first; the status only narrows it.
        assertFalse(nodeFailoverEligible(3001, 500))
        assertFalse(nodeFailoverEligible(4001, null))
        assertFalse(nodeFailoverEligible(ERROR_CODE_BEHIND_LIVE_WINDOW, 503))
    }

    @Test
    fun a2xxOr3xxStatusIsNotAFailoverEither() {
        // Media3 raises 2004 for any non-2xx, but a status outside 5xx is the
        // same answer everywhere, so the `else` branch owns it.
        assertFalse(nodeFailoverEligible(2004, 304))
        assertFalse(nodeFailoverEligible(2004, 302))
    }
}

/**
 * The server retires a paused rolling session after 180 s. Before this the
 * viewer came back to "Playback stopped (…)" over a player nobody had touched;
 * the contract (§9.5) says stay paused and reopen at the saved position on Play.
 */
class PausedRetirementPolicyTest {
    @Test
    fun onlyAPausedRollingNonCompatibilityErrorParks() {
        assertTrue(parksPausedPlaybackError(false, rollingSession = true, compatibilityFailure = false))
        assertFalse(
            "a viewer who is watching keeps the ladder and its surface",
            parksPausedPlaybackError(true, rollingSession = true, compatibilityFailure = false),
        )
        assertFalse(
            "VOD and direct play stay alive while paused; their error is real",
            parksPausedPlaybackError(false, rollingSession = false, compatibilityFailure = false),
        )
        assertFalse(
            "a media rejection is a verdict, not a retired session",
            parksPausedPlaybackError(false, rollingSession = true, compatibilityFailure = true),
        )
    }

    @Test
    fun thePauseGraceRefusalIsRecognisedExactly() {
        assertTrue(isPauseGraceExpiry("transport:410:pause_grace_expired"))
        assertFalse(isPauseGraceExpiry("transport:410:media_session_ended"))
        assertFalse(isPauseGraceExpiry("transport:404:session_gone"))
        assertFalse(isPauseGraceExpiry("transport:none:-"))
    }

    @Test
    fun theReplacementOpensWhereTheViewerLeftIt() {
        val retired = PausedRetirement(sessionId = "s1", positionMs = 40_000)
        val clock = { 41_500L }
        assertEquals(90_000L, pausedRetirementReopenPositionMs(90_000, retired, clock))
        assertEquals(40_000L, pausedRetirementReopenPositionMs(null, retired, clock))
        assertEquals(
            "a still-attached player's own clock when nothing was saved",
            41_500L,
            pausedRetirementReopenPositionMs(null, retired.copy(positionMs = null), clock),
        )
        assertEquals(0L, pausedRetirementReopenPositionMs(null, retired.copy(positionMs = -5), clock))
    }
}

class EndedSessionPolicyTest {
    @Test
    fun aSeekAfterTheTitleEndedOpensASessionInsteadOfSeekingTheReleasedOne() {
        assertTrue(seeksInsideSession(sessionIsVod = true, endedByClient = false))
        assertFalse(seeksInsideSession(sessionIsVod = true, endedByClient = true))
        assertFalse(seeksInsideSession(sessionIsVod = false, endedByClient = false))
    }

    @Test
    fun onlyASeekBackLeavesTheEndOfAFinishedTitle() {
        val end = finishedTitleEndMs(playerEnded = true, positionMs = 30_023, durationMs = 30_000)
        assertEquals(30_000L, end)
        assertFalse(seekStaysAtEnd(end, null, 23))
        assertTrue("Forward has nothing left to play", seekStaysAtEnd(end, null, 40_023))
        assertTrue("the scrubber's end", seekStaysAtEnd(end, null, 30_000))
        assertFalse("a seek back is already on its way", seekStaysAtEnd(end, 23, 30_000))
        assertTrue("an earlier Forward that never presented", seekStaysAtEnd(end, 30_000, 30_000))
    }

    @Test
    fun onlyATitleThatReachedItsEndIsFinished() {
        assertNull(finishedTitleEndMs(playerEnded = false, positionMs = 30_000, durationMs = 30_000))
        assertNull("bytes that ran out early are not the end",
            finishedTitleEndMs(playerEnded = true, positionMs = 600_000, durationMs = 7_200_000))
        assertEquals(5_000L, finishedTitleEndMs(playerEnded = true, positionMs = 5_000, durationMs = 0))
        assertFalse(seekStaysAtEnd(null, null, 30_000))
    }

    @Test
    fun aLoadFailureOnTheEndedSessionReopensUnlessTheMediaWasRejected() {
        assertTrue(reopensEndedSession(endedByClient = true, compatibilityFailure = false))
        assertFalse(reopensEndedSession(endedByClient = true, compatibilityFailure = true))
        assertFalse(reopensEndedSession(endedByClient = false, compatibilityFailure = false))
    }
}
