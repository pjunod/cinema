package tv.plurx.app.player

import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.ClientInfo
import tv.plurx.app.data.CreateSessionReq
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.DisplayCaps
import tv.plurx.app.data.Delivery
import tv.plurx.app.data.PlaybackQuality
import tv.plurx.app.data.ReopenReason
import tv.plurx.app.data.SubTrack
import tv.plurx.app.data.SubtitleReadiness
import tv.plurx.app.data.VideoEntry

/**
 * The subtitle contract, exercised where it is decidable: which arm a
 * selection lands in, the body that arm posts, the rendition ordinal, and the
 * one veto over the server's automatic pick.
 */
class SubtitlePolicyTest {
    @Test
    fun audioRouteRecomputesSubtitleCarriageAndPreservesSelection() {
        val direct = PlaybackMediaRecipe(PlaybackQuality.Original, "direct", audioIndex = 2,
            subtitleIndex = 7, subtitleDelivery = SubtitleDelivery.Plan, audioOffsetMs = 0)
        fun route(mode: String, track: SubTrack, range: String = "sdr") =
            direct.forAudioRoute(mode, false, true, track, SubtitleReadiness.OnDemand, true, range)
        val native = requireNotNull(route("remux", srt(7)))
        assertEquals(PlaybackMediaTransport.HlsCopy, native.desiredTransport)
        assertEquals(SubtitleDelivery.NativeSession, native.subtitleDelivery)
        assertEquals(direct.audioIndex, native.audioIndex)
        assertEquals(direct.subtitleIndex, native.subtitleIndex)
        assertEquals(SubtitleDelivery.Burn, route("remux", ass(7))?.subtitleDelivery)
        assertNull(route("remux", ass(7), "hdr10"))
        assertEquals(PlaybackMediaTransport.HlsTranscode, route("transcode", srt(7))?.desiredTransport)
    }

    private val decisionCaps = DeviceCaps(
        v = 2,
        client = ClientInfo("android", "53", "test device"),
        video = listOf(VideoEntry(codec = "hevc", present = listOf("sdr", "pq"))),
        audio = listOf("aac"),
        containers = listOf("mp4"),
        transports = listOf("progressive", "hls"),
        display = DisplayCaps(hdr = true, dolby_vision = false),
    )

    private fun srt(index: Long, language: String? = "eng", default: Boolean = false, forced: Boolean = false, title: String? = null) =
        SubTrack(index = index, codec = "subrip", language = language, title = title, default = default, forced = forced, text = true, native = true)

    private fun pgs(index: Long, language: String? = "eng", default: Boolean = false, forced: Boolean = false, title: String? = null) =
        SubTrack(index = index, codec = "hdmv_pgs_subtitle", language = language, title = title, default = default, forced = forced, text = false, native = false)

    private fun pgsOverlay(index: Long, default: Boolean = false) =
        SubTrack(
            index = index,
            codec = "hdmv_pgs_subtitle",
            default = default,
            text = false,
            native = false,
            overlay = "pgs-v1",
        )

    private fun ass(index: Long, language: String? = "jpn", default: Boolean = false) =
        SubTrack(index = index, codec = "ass", language = language, default = default, text = true, native = false)

    // ---- routing -----------------------------------------------------------

    @Test
    fun androidDvDeliveryChoosesOneTransportForEveryPlanAndSubtitleRoute() {
        data class Case(
            val mode: String,
            val requiresHls: Boolean,
            val subtitles: SubtitleDelivery,
            val expected: PlaybackMediaTransport,
        )

        listOf(
            Case("direct", false, SubtitleDelivery.Plan, PlaybackMediaTransport.Direct),
            Case("remux", false, SubtitleDelivery.Plan, PlaybackMediaTransport.ProgressiveRemux),
            Case("remux", true, SubtitleDelivery.Plan, PlaybackMediaTransport.HlsCopy),
            Case("remux", true, SubtitleDelivery.BitmapOverlay, PlaybackMediaTransport.HlsCopy),
            Case("remux", false, SubtitleDelivery.NativeSession, PlaybackMediaTransport.HlsCopy),
            Case("remux", true, SubtitleDelivery.Burn, PlaybackMediaTransport.HlsTranscode),
            Case("transcode", false, SubtitleDelivery.Plan, PlaybackMediaTransport.HlsTranscode),
        ).forEach { case ->
            assertEquals(
                case.toString(),
                case.expected,
                desiredPlaybackTransport(case.mode, case.requiresHls, case.subtitles),
            )
        }
    }

    @Test
    fun androidDvDeliveryOmittedWireRequirementKeepsProgressiveCompatibility() {
        val delivery = Json.decodeFromString<Delivery>("""{"mode":"remux"}""")
        assertFalse(delivery.requires_hls)
        assertEquals(
            PlaybackMediaTransport.ProgressiveRemux,
            desiredPlaybackTransport(delivery.mode, delivery.requires_hls, SubtitleDelivery.Plan),
        )
    }

    @Test
    fun androidDvDeliveryRequiredHlsSurvivesStartSeekTracksAndRecoveryBodies() {
        val base = PlaybackMediaRecipe(
            quality = PlaybackQuality.Auto,
            mode = "remux",
            requiresHls = true,
            audioIndex = 0,
            subtitleIndex = null,
            subtitleDelivery = SubtitleDelivery.Plan,
            audioOffsetMs = 0,
        )
        val cases = listOf(
            base,
            base.copy(audioIndex = 2, audioOffsetMs = 250),
            base.copy(subtitleIndex = 4, subtitleDelivery = SubtitleDelivery.NativeSession),
            base.copy(subtitleIndex = null, subtitleDelivery = SubtitleDelivery.Plan),
        )

        cases.forEachIndexed { index, recipe ->
            val body = playbackSessionBody(
                playbackId = "pb",
                requestId = "rq-$index",
                startSeconds = index * 30.0,
                recipe = recipe,
                aac = true,
                preserveDolbyVision = true,
                sourceHeight = 2160,
                previousSessionId = "previous".takeIf { index == cases.lastIndex },
                reopenReason = ReopenReason.Stall.takeIf { index == cases.lastIndex },
                controlSequence = index.toLong(),
            )
            assertEquals(true, body.copy)
            assertEquals(true, body.aac)
            assertEquals(true, body.preserve_dolby_vision)
            assertEquals(index * 30.0, body.start)
            assertEquals(recipe.audioIndex?.toInt(), body.audio)
            assertEquals(recipe.audioOffsetMs.takeIf { it != 0L }, body.audio_offset_ms)
            assertEquals(index.toLong(), body.control_sequence)
            if (recipe.subtitleDelivery == SubtitleDelivery.NativeSession) {
                assertEquals(true, body.native_subtitles)
                assertEquals(recipe.subtitleIndex?.toInt(), body.subtitle)
            } else {
                assertNull(body.native_subtitles)
                assertNull(body.subtitle)
            }
        }
    }

    @Test
    fun androidDvDeliveryPreparedSuccessorAdoptsItsActualHlsTransport() {
        assertEquals(
            PreparedTransportAdoption(PlaybackMediaTransport.HlsCopy, "remux", true),
            preparedTransportAdoption("source"),
        )
        assertEquals(
            PreparedTransportAdoption(PlaybackMediaTransport.HlsTranscode, "transcode", false),
            preparedTransportAdoption("server_selected"),
        )
    }

    @Test
    fun offReturnsToThePlanAndOnlyLeavingABurnReopens() {
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Plan, reopen = false),
            subtitleRoute(null, "direct", SubtitleDelivery.Plan),
        )
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Plan, reopen = false),
            subtitleRoute(null, "remux", SubtitleDelivery.Plan),
        )
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Plan, reopen = true),
            subtitleRoute(null, "remux", SubtitleDelivery.NativeSession),
        )
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Plan, reopen = true),
            subtitleRoute(null, "transcode", SubtitleDelivery.Burn),
        )
    }

    @Test
    fun nativeTextOnDirectPlayStaysOnThePlansOwnStream() {
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Plan, reopen = false),
            subtitleRoute(srt(1), "direct", SubtitleDelivery.Plan),
        )
    }

    @Test
    fun nativeTextOnRemuxAndTranscodeOpensANativeSession() {
        assertEquals(
            SubtitleRoute(SubtitleDelivery.NativeSession, reopen = true),
            subtitleRoute(srt(1), "remux", SubtitleDelivery.Plan),
        )
        assertEquals(
            SubtitleRoute(SubtitleDelivery.NativeSession, reopen = true),
            subtitleRoute(srt(1), "transcode", SubtitleDelivery.Plan),
        )
    }

    @Test
    fun switchingBetweenTwoTextTracksDoesNotCreateANewSession() {
        // The acceptance criterion of §5.4, in both places it has to hold:
        // two renditions of one live session, and two embedded tracks of one
        // directly-played file.
        assertFalse(subtitleRoute(srt(3), "remux", SubtitleDelivery.NativeSession).reopen)
        assertFalse(subtitleRoute(srt(3), "transcode", SubtitleDelivery.NativeSession).reopen)
        assertFalse(subtitleRoute(srt(3), "direct", SubtitleDelivery.Plan).reopen)
    }

    @Test
    fun aBitmapTrackBurnsEverywhereAndStyledTextOnlyOffDirectPlay() {
        for (mode in listOf("direct", "remux", "transcode")) {
            // A picture is a picture on every route. Media3 does not draw PGS
            // or VobSub out of the container, so direct play is no exception.
            assertEquals(
                "burn expected for a bitmap track on $mode",
                SubtitleDelivery.Burn,
                subtitleRoute(pgs(2), mode, SubtitleDelivery.Plan).delivery,
            )
        }
        // Styled text is not. On direct play the demuxer already has the
        // track and the player can render it, so it stays in the plan — this
        // case used to pay a full re-encode for cues the container was
        // carrying, because the route asked "can this be a rendition" before
        // it asked "is there a container to read it from".
        assertEquals(
            "an embedded ASS track on direct play rides the plan's own stream",
            SubtitleDelivery.Plan,
            subtitleRoute(ass(4), "direct", SubtitleDelivery.Plan).delivery,
        )
        assertFalse(
            "and costs no new session",
            subtitleRoute(ass(4), "direct", SubtitleDelivery.Plan).reopen,
        )
        // Off direct play there is no container to read from and no rendition
        // the master can publish, so the burn is what is left.
        for (mode in listOf("remux", "transcode")) {
            assertEquals(
                "burn expected for a styled track on $mode",
                SubtitleDelivery.Burn,
                subtitleRoute(ass(4), mode, SubtitleDelivery.Plan).delivery,
            )
        }
    }

    @Test
    fun recognizedPgsOverlayNeverBurnsOrReopensPlanVideo() {
        for (mode in listOf("direct", "remux", "transcode")) {
            assertEquals(
                SubtitleRoute(SubtitleDelivery.BitmapOverlay, reopen = false),
                subtitleRoute(pgsOverlay(2), mode, SubtitleDelivery.Plan),
            )
            assertFalse(subtitleBurnWouldDiscardHdr(pgsOverlay(2), "dolby_vision"))
        }
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Plan, reopen = false),
            subtitleRoute(null, "direct", SubtitleDelivery.BitmapOverlay),
        )
        assertEquals(
            SubtitleRoute(SubtitleDelivery.BitmapOverlay, reopen = false),
            subtitleRoute(pgsOverlay(3), "direct", SubtitleDelivery.BitmapOverlay),
        )
        assertEquals(
            SubtitleRoute(SubtitleDelivery.BitmapOverlay, reopen = true),
            subtitleRoute(pgsOverlay(3), "remux", SubtitleDelivery.NativeSession),
        )
        assertEquals(
            SubtitleRoute(SubtitleDelivery.NativeSession, reopen = true),
            subtitleRoute(srt(4), "remux", SubtitleDelivery.BitmapOverlay),
        )
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Burn, reopen = true),
            subtitleRoute(pgs(5), "direct", SubtitleDelivery.BitmapOverlay),
        )
    }

    @Test
    fun unknownOverlayVersionRetainsLegacyBurnAndHdrGuard() {
        val future = pgs(2).copy(overlay = "pgs-v2")
        assertEquals(
            SubtitleDelivery.Burn,
            subtitleRoute(future, "direct", SubtitleDelivery.Plan).delivery,
        )
        assertTrue(subtitleBurnWouldDiscardHdr(future, "hdr10"))
    }

    @Test
    fun changingTheBurntTrackIsAlwaysANewSession() {
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Burn, reopen = true),
            subtitleRoute(pgs(5), "remux", SubtitleDelivery.Burn),
        )
    }

    // ---- Settings → Playback → "Subtitle switching" -------------------------

    @Test
    fun instantSubtitleSwitchingOnlyEverDecidesRemuxAndTranscodePlays() {
        // Direct play already has the file's text tracks in the demuxer, so a
        // session would buy nothing under either setting.
        assertFalse(subtitlesReadyFromFirstFrame(SubtitleReadiness.Instant, "direct", hasNativeTrack = true))
        assertTrue(subtitlesReadyFromFirstFrame(SubtitleReadiness.Instant, "remux", hasNativeTrack = true))
        assertTrue(subtitlesReadyFromFirstFrame(SubtitleReadiness.Instant, "transcode", hasNativeTrack = true))
        // Nothing a session could publish.
        assertFalse(subtitlesReadyFromFirstFrame(SubtitleReadiness.Instant, "remux", hasNativeTrack = false))
        // The default is today's behaviour on every plan.
        for (mode in listOf("direct", "remux", "transcode")) {
            assertFalse(subtitlesReadyFromFirstFrame(SubtitleReadiness.OnDemand, mode, hasNativeTrack = true))
        }
    }

    @Test
    fun instantSubtitleSwitchingOpensTheFirstSessionWithRenditions() {
        // Cold start, nothing selected: the plan session is already the
        // native-rendition session, so the first selection is in place.
        val coldStart = subtitleRoute(
            null, "remux", SubtitleDelivery.Plan,
            readiness = SubtitleReadiness.Instant, hasNativeTrack = true,
        )
        assertEquals(SubtitleDelivery.NativeSession, coldStart.delivery)
        assertFalse(
            subtitleRoute(
                srt(1), "remux", SubtitleDelivery.NativeSession,
                readiness = SubtitleReadiness.Instant, hasNativeTrack = true,
            ).reopen,
        )
        // Off again stays on the session — turning subtitles back on must not
        // cost a second restart.
        assertEquals(
            SubtitleRoute(SubtitleDelivery.NativeSession, reopen = false),
            subtitleRoute(
                null, "transcode", SubtitleDelivery.NativeSession,
                readiness = SubtitleReadiness.Instant, hasNativeTrack = true,
            ),
        )
    }

    @Test
    fun instantSubtitleSwitchingChangesNothingWhereItCannotHelp() {
        // Direct play: the plan, exactly as under the default.
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Plan, reopen = false),
            subtitleRoute(
                null, "direct", SubtitleDelivery.Plan,
                readiness = SubtitleReadiness.Instant, hasNativeTrack = true,
            ),
        )
        // A file with only bitmap tracks: no rendition to keep ready.
        assertEquals(
            SubtitleRoute(SubtitleDelivery.Plan, reopen = false),
            subtitleRoute(
                null, "remux", SubtitleDelivery.Plan,
                readiness = SubtitleReadiness.Instant, hasNativeTrack = false,
            ),
        )
        // The default keeps the on-demand shape: plan first, one reopen on
        // the first selection. Same answers as the untouched call above.
        assertEquals(
            subtitleRoute(null, "remux", SubtitleDelivery.Plan),
            subtitleRoute(
                null, "remux", SubtitleDelivery.Plan,
                readiness = SubtitleReadiness.OnDemand, hasNativeTrack = true,
            ),
        )
    }

    @Test
    fun anInstantSessionWithNothingSelectedAdvertisesRenditionsOnly() {
        // What the cold-start create posts under "Instant": the master with
        // every native track, no initial selection, no burn, the video copied.
        // `native_subtitles` without `subtitle` is the shape hls.rs answers
        // with a bare `master.m3u8`.
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 0.0,
            delivery = SubtitleDelivery.NativeSession, subtitleIndex = null,
            copyableVideo = true, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 1080,
        )
        assertEquals(true, body.native_subtitles)
        assertNull(body.subtitle)
        assertNull(body.subtitle_burn)
        assertEquals(true, body.copy)
        assertNull(body.height)
    }

    // ---- ordinal mapping ---------------------------------------------------

    @Test
    fun renditionOrdinalCountsNativeTracksOnlyWithBitmapAndStyledInterleaved() {
        val tracks = listOf(
            pgs(0, language = "eng"),   // not advertised
            srt(1, language = "eng"),   // rendition 0
            ass(2, language = "jpn"),   // not advertised
            srt(3, language = "ita"),   // rendition 1
            pgs(4, language = "fra"),   // not advertised
            srt(5, language = "spa"),   // rendition 2
        )
        assertNull(nativeSubtitleOrdinal(0, tracks))
        assertEquals(0, nativeSubtitleOrdinal(1, tracks))
        assertNull(nativeSubtitleOrdinal(2, tracks))
        assertEquals(1, nativeSubtitleOrdinal(3, tracks))
        assertNull(nativeSubtitleOrdinal(4, tracks))
        assertEquals(2, nativeSubtitleOrdinal(5, tracks))
        assertNull(nativeSubtitleOrdinal(9, tracks))
    }

    @Test
    fun anOlderServerWithoutTheNativeFieldStillOrdersRenditionsTheSameWay() {
        // `native` absent: bitmap is excluded by `text`, ASS by the codec list.
        val tracks = listOf(
            SubTrack(index = 0, codec = "hdmv_pgs_subtitle", text = false, native = null),
            SubTrack(index = 1, codec = "subrip", text = true, native = null),
            SubTrack(index = 2, codec = "ass", text = true, native = null),
            SubTrack(index = 3, codec = "webvtt", text = true, native = null),
        )
        assertEquals(0, nativeSubtitleOrdinal(1, tracks))
        assertEquals(1, nativeSubtitleOrdinal(3, tracks))
        assertNull(nativeSubtitleOrdinal(2, tracks))
        assertEquals(SubtitleDelivery.Burn, subtitleRoute(tracks[2], "remux", SubtitleDelivery.Plan).delivery)
    }

    // ---- automatic selection and its one veto ------------------------------

    @Test
    fun aServerDefaultedNonForcedBitmapTrackDoesNotAutoBurn() {
        assertNull(autoSubtitleSelection(listOf(srt(0), pgs(1, default = true))))
        assertNull(autoSubtitleSelection(listOf(ass(2, default = true))))
        assertEquals(3L, autoSubtitleSelection(listOf(pgsOverlay(3, default = true))))
    }

    @Test
    fun aServerDefaultedForcedBitmapTrackDoesAutoBurn() {
        assertEquals(1L, autoSubtitleSelection(listOf(srt(0), pgs(1, default = true, forced = true))))
        // Disposition says nothing; the title does. The server reads both, so
        // this client has to as well or the two disagree about the carve-out.
        assertEquals(
            1L,
            autoSubtitleSelection(listOf(srt(0), pgs(1, default = true, title = "Italian Forced"))),
        )
    }

    @Test
    fun aForcedAutoBurnRunsAtSourceHeight() {
        val body = subtitleSessionBody(
            playbackId = "p", requestId = "r", startSeconds = 0.0,
            delivery = SubtitleDelivery.Burn, subtitleIndex = 1,
            copyableVideo = true, aac = false, preserveDolbyVision = true,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
        )
        assertEquals(2160, body.height)
        assertEquals(1, body.subtitle_burn)
        assertNull("a burn is never a copy", body.copy)
        assertNull(body.native_subtitles)
    }

    @Test
    fun hdrSubtitleGuardKeepsTheCurrentPictureForBurnOnlyTracks() {
        for (range in listOf("dolby_vision", "hdr10", "hlg")) {
            assertTrue(subtitleBurnWouldDiscardHdr(pgs(0), range))
            assertTrue(subtitleBurnWouldDiscardHdr(ass(1), range))
            assertFalse(subtitleBurnWouldDiscardHdr(srt(2), range))
        }
        assertFalse(subtitleBurnWouldDiscardHdr(pgs(0), "sdr"))
        assertFalse(subtitleBurnWouldDiscardHdr(pgs(0), null))
        assertFalse(subtitleBurnWouldDiscardHdr(null, "hdr10"))
    }

    @Test
    fun aBurnIntoAnHdr10EncodeKeepsHdr10WhenTheServerCan() {
        assertFalse(subtitleBurnWouldDiscardHdr(pgs(0), "hdr10", burnKeepsHdr10 = true))
        assertTrue(subtitleBurnWouldDiscardHdr(pgs(0), "dolby_vision", burnKeepsHdr10 = true))
        fun asks(mode: String, rescue: Boolean = false) = sessionHDR10Request(
            decisionMode = mode, deliveredDynamicRange = "hdr10", compatibilityTranscode = rescue,
            delivery = SubtitleDelivery.Burn, burnKeepsHdr10 = true,
        )
        assertTrue(asks("transcode"))
        assertFalse(asks("remux"))
        assertFalse(asks("transcode", rescue = true))
    }

    @Test
    fun aBurnIntoAnHdr10EncodeKeepsTheChosenRung() {
        fun height(quality: PlaybackQuality, hdr10: Boolean) = bindDecisionPlan(
            body = subtitleSessionBody(
                playbackId = "pb", requestId = "burn", startSeconds = 0.0,
                delivery = SubtitleDelivery.Burn, subtitleIndex = 1, copyableVideo = false,
                aac = false, preserveDolbyVision = false, audioIndex = null, audioOffsetMs = 0,
                quality = quality, sourceHeight = 2160,
            ),
            caps = decisionCaps, requestHDR10 = hdr10, quality = quality,
        ).height
        assertEquals(1080, height(PlaybackQuality.Q1080, hdr10 = true))
        assertNull(height(PlaybackQuality.Auto, hdr10 = true))
        assertEquals("an SDR burn keeps its promise", 2160, height(PlaybackQuality.Q1080, hdr10 = false))
    }

    @Test
    fun everySessionCarriesTheSubtitleColourChoice() {
        val burn = CreateSessionReq(playback_id = "pb", request_id = "r", subtitle_burn = 1)
        assertEquals(true, burn.withSubtitleColors(true).subtitle_burn_pq)
        assertNull(burn.withSubtitleColors(false).subtitle_burn_pq)
        assertEquals(true, burn.copy(subtitle_burn = null).withSubtitleColors(true).subtitle_burn_pq)
    }

    @Test
    fun aCopiedPictureStillRefusesABurnUnderAnHdr10Plan() {
        fun keeps(mode: String, quality: PlaybackQuality, action: String?) =
            burnKeepsHdr10Now(planKeeps = true, deliveryMode = mode, quality = quality, videoAction = action)
        assertTrue(keeps("transcode", PlaybackQuality.Auto, "encode"))
        assertFalse(keeps("remux", PlaybackQuality.Auto, null))
        assertFalse(keeps("transcode", PlaybackQuality.Original, null))
        assertFalse(keeps("transcode", PlaybackQuality.Auto, "copy"))
    }

    @Test
    fun theServersOwnPickIsAppliedWithoutRederivingPolicy() {
        // Two English tracks, the second flagged: policy is the server's, so
        // "first English" must not win over "the one it stamped".
        val tracks = listOf(srt(0), srt(1, default = true))
        assertEquals(1L, autoSubtitleSelection(tracks))
        // Nothing stamped means nothing shown, even with a perfectly eligible
        // track sitting there — that is the server saying no.
        assertNull(autoSubtitleSelection(listOf(srt(0), srt(1))))
        assertNull(autoSubtitleSelection(emptyList()))
    }

    @Test
    fun forcedDetectionMatchesTheServersWordBoundaryRule() {
        assertTrue(titleMarksForced("Forced"))
        assertTrue(titleMarksForced("English (Forced)"))
        assertTrue(titleMarksForced("SDH · forced"))
        assertFalse(titleMarksForced("Non-Forced"))
        assertFalse(titleMarksForced("not forced"))
        assertFalse(titleMarksForced("Unforced"))
        assertFalse(titleMarksForced("Reinforced"))
        assertFalse(titleMarksForced("English"))
        assertTrue(titleMarksForced("unforced but also forced"))
    }

    // ---- request bodies ----------------------------------------------------

    @Test
    fun aNativeSessionOnARemuxVerdictCopiesTheVideo() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 12.5,
            delivery = SubtitleDelivery.NativeSession, subtitleIndex = 3,
            copyableVideo = true, aac = true, preserveDolbyVision = true,
            audioIndex = 1, audioOffsetMs = -250,
            quality = PlaybackQuality.Q720, sourceHeight = 2160,
        )
        assertEquals(true, body.native_subtitles)
        assertEquals(3, body.subtitle)
        assertNull("subtitle_burn must stay absent on the free path", body.subtitle_burn)
        assertEquals(true, body.copy)
        assertEquals(true, body.aac)
        assertEquals(true, body.preserve_dolby_vision)
        // A copy has no rung to honour; naming one would be a promise the
        // session is not going to keep.
        assertNull(body.height)
        assertEquals(12.5, body.start!!, 0.0)
        assertEquals(1, body.audio)
        assertEquals(-250L, body.audio_offset_ms)
    }

    @Test
    fun aNativeSessionOnATranscodeVerdictKeepsTodaysVideoRecipe() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 0.0,
            delivery = SubtitleDelivery.NativeSession, subtitleIndex = 2,
            copyableVideo = false, aac = true, preserveDolbyVision = true,
            audioIndex = null, audioOffsetMs = 0,
            quality = PlaybackQuality.Q1080, sourceHeight = 2160,
        )
        assertEquals(true, body.native_subtitles)
        assertEquals(2, body.subtitle)
        assertNull(body.copy)
        assertNull(body.aac)
        assertNull(body.preserve_dolby_vision)
        assertEquals(1080, body.height)
        assertNull(body.audio)
        assertNull(body.audio_offset_ms)
    }

    @Test
    fun aPlanSessionCarriesNoSubtitleFieldsAtAll() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.Plan, subtitleIndex = null,
            copyableVideo = false, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 1080,
        )
        assertNull(body.native_subtitles)
        assertNull(body.subtitle)
        assertNull(body.subtitle_burn)
        assertNull("Auto is the server's rung to choose", body.height)
    }

    @Test
    fun overlayCarriesNoSubtitleSessionFields() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.BitmapOverlay, subtitleIndex = 3,
            copyableVideo = true, aac = false, preserveDolbyVision = true,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
        )
        assertNull(body.native_subtitles)
        assertNull(body.subtitle)
        assertNull(body.subtitle_burn)
    }

    // ---- unifying the server row and the embedded row ----------------------

    @Test
    fun embeddedTracksMapOneForOneWhenTheDemuxerSurfacedThemAll() {
        val tracks = listOf(pgs(0, "eng"), srt(1, "eng"), srt(2, "ita"))
        val embedded = listOf("en", "en", "it")
        assertEquals(0, embeddedTextTrackIndex(0, tracks, embedded))
        assertEquals(1, embeddedTextTrackIndex(1, tracks, embedded))
        assertEquals(2, embeddedTextTrackIndex(2, tracks, embedded))
    }

    @Test
    fun embeddedTracksSurviveARefusedTrackShiftingEveryPosition() {
        // The renderer refused the French PGS track, so raw position is off by
        // one from there on — and off-by-one here means the Italian row plays
        // the first Italian track's neighbour.
        val tracks = listOf(pgs(0, "fra"), srt(1, "eng"), srt(2, "ita"), srt(3, "ita"))
        val embedded = listOf("en", "it", "it")
        assertEquals(0, embeddedTextTrackIndex(1, tracks, embedded))
        assertEquals(1, embeddedTextTrackIndex(2, tracks, embedded))
        assertEquals(2, embeddedTextTrackIndex(3, tracks, embedded))
        assertNull("the refused track resolves to nothing", embeddedTextTrackIndex(0, tracks, embedded))
    }

    @Test
    fun embeddedLookupMatchesUntaggedTracksAmongUntaggedTracks() {
        val tracks = listOf(srt(0, language = null), srt(1, "eng"), srt(2, language = null))
        val embedded = listOf(null, "en", null)
        assertEquals(0, embeddedTextTrackIndex(0, tracks, embedded))
        assertEquals(1, embeddedTextTrackIndex(1, tracks, embedded))
        assertEquals(2, embeddedTextTrackIndex(2, tracks, embedded))
    }

    @Test
    fun embeddedLookupRefusesTracksThatArentThere() {
        // An index the decision never listed.
        assertNull(embeddedTextTrackIndex(7, listOf(srt(1)), listOf("en")))
        // Two English tracks in the decision, one in the player: the second
        // has nowhere to land, and landing it on the first would show the
        // wrong cues under a row that claims to be the other track.
        assertNull(embeddedTextTrackIndex(1, listOf(srt(0), srt(1)), listOf("en")))
    }

    // ---- stall reopen fields and quality_auto -----------------------------------

    @Test
    fun stallReopenCarriesPreviousSessionIdAndReopenReason() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.Plan, subtitleIndex = null,
            copyableVideo = false, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
            previousSessionId = "prev-session-42",
            reopenReason = ReopenReason.Stall,
        )
        assertEquals("prev-session-42", body.previous_session_id)
        assertEquals(ReopenReason.Stall, body.reopen_reason)
    }

    @Test
    fun decisionPlanBindingRepeatsCapsAndRequestsOnlyAnHdr10Transcode() {
        val transcode = bindDecisionPlan(
            body = subtitleSessionBody(
                playbackId = "pb", requestId = "hdr", startSeconds = 0.0,
                delivery = SubtitleDelivery.Plan, subtitleIndex = null,
                copyableVideo = false, aac = false, preserveDolbyVision = false,
                audioIndex = null, audioOffsetMs = 0,
                quality = PlaybackQuality.Auto, sourceHeight = 2160,
            ),
            caps = decisionCaps,
            requestHDR10 = sessionHDR10Request(
                decisionMode = "transcode",
                deliveredDynamicRange = "hdr10",
                compatibilityTranscode = false,
                delivery = SubtitleDelivery.Plan,
            ),
        )
        assertEquals(decisionCaps, transcode.caps)
        assertEquals(true, transcode.hdr10)

        val sdr = bindDecisionPlan(transcode, decisionCaps, requestHDR10 = false)
        assertNull(sdr.hdr10)
        val copy = bindDecisionPlan(transcode.copy(copy = true), decisionCaps, requestHDR10 = true)
        assertNull(copy.hdr10)
    }

    @Test
    fun compatibilityRescueAndBurnNeverRepeatTheReplacedHdr10Plan() {
        for (mode in listOf("direct", "remux")) {
            val requestHDR10 = sessionHDR10Request(
                decisionMode = mode,
                deliveredDynamicRange = "hdr10",
                compatibilityTranscode = true,
                delivery = SubtitleDelivery.Plan,
            )
            val rescue = bindDecisionPlan(
                body = subtitleSessionBody(
                    playbackId = "pb", requestId = "rescue-$mode", startSeconds = 0.0,
                    delivery = SubtitleDelivery.Plan, subtitleIndex = null,
                    copyableVideo = false, aac = false, preserveDolbyVision = false,
                    audioIndex = null, audioOffsetMs = 0,
                    quality = PlaybackQuality.Auto, sourceHeight = 2160,
                ),
                caps = decisionCaps,
                requestHDR10 = requestHDR10,
            )
            assertNull(rescue.hdr10)
        }
        assertFalse(
            sessionHDR10Request(
                decisionMode = "transcode",
                deliveredDynamicRange = "hdr10",
                compatibilityTranscode = false,
                delivery = SubtitleDelivery.Burn,
            ),
        )
    }

    @Test
    fun ordinarySeekOmitsStallFields() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.Plan, subtitleIndex = null,
            copyableVideo = false, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
        )
        assertNull("no previous_session_id on a seek", body.previous_session_id)
        assertNull("no reopen_reason on a seek", body.reopen_reason)
    }

    @Test
    fun autoBurnSendsQualityAutoTrue() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.Burn, subtitleIndex = 1,
            copyableVideo = false, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
        )
        assertEquals(true, body.quality_auto)
        assertNull("an existing transcode keeps the server's Auto rung", body.height)
        // The acknowledgement is gone from the wire on this side. The server
        // computes the grade the session would deliver without the burn and
        // decides for itself; a client's claim about that grade was never
        // evidence about it, and requiring one is what refused every web burn
        // on an HDR source.
        assertNull("the client no longer asserts the delivered grade", body.subtitle_burn_sdr)
    }

    @Test
    fun otherwiseCopyableAutoBurnPreservesSourceHeight() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.Burn, subtitleIndex = 1,
            copyableVideo = true, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
        )
        assertEquals(2160, body.height)
        assertEquals(true, body.quality_auto)
        assertNull("and never did on this path either", body.subtitle_burn_sdr)
    }

    @Test
    fun explicitQualityBurnSendsQualityAutoFalse() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.Burn, subtitleIndex = 1,
            copyableVideo = false, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Q720, sourceHeight = 2160,
        )
        assertEquals(false, body.quality_auto)
    }

    @Test
    fun autoPlanSessionWithoutBurnSendsQualityAutoTrue() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.Plan, subtitleIndex = null,
            copyableVideo = false, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
        )
        assertEquals(true, body.quality_auto)
    }

    @Test
    fun qualityAutoIsFalseForAutoPlanWithExplicitRung() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq", startSeconds = 4.0,
            delivery = SubtitleDelivery.NativeSession, subtitleIndex = 2,
            copyableVideo = false, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Q1080, sourceHeight = 2160,
        )
        assertEquals(false, body.quality_auto)
    }

    @Test
    fun originalCopySessionExplicitlyRefusesLegacyAutoInferenceOnTheWire() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq-original", startSeconds = 4.0,
            delivery = SubtitleDelivery.NativeSession, subtitleIndex = 2,
            copyableVideo = true, aac = false, preserveDolbyVision = true,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Original, sourceHeight = 2160,
        )
        val encoded = Json.encodeToString(body)

        assertEquals(true, body.copy)
        assertNull(body.height)
        assertEquals(false, body.quality_auto)
        assertTrue(encoded.contains("\"quality_auto\":false"))
    }

    @Test
    fun stallReopenWithBurnSendsQualityAutoAndStallFields() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq-stall", startSeconds = 4.0,
            delivery = SubtitleDelivery.Burn, subtitleIndex = 1,
            copyableVideo = false, aac = false, preserveDolbyVision = false,
            audioIndex = 0, audioOffsetMs = 0,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
            previousSessionId = "prev-session-99",
            reopenReason = ReopenReason.Stall,
        )
        assertEquals("prev-session-99", body.previous_session_id)
        assertEquals(ReopenReason.Stall, body.reopen_reason)
        assertEquals(true, body.quality_auto)
    }

    @Test
    fun presentationStallRepairPreservesRecipeWithoutQualityReductionTicket() {
        val body = subtitleSessionBody(
            playbackId = "pb", requestId = "rq-repair", startSeconds = 18.310,
            delivery = SubtitleDelivery.Burn, subtitleIndex = 1,
            copyableVideo = true, aac = false, preserveDolbyVision = false,
            audioIndex = 2, audioOffsetMs = 125,
            quality = PlaybackQuality.Auto, sourceHeight = 2160,
        )

        assertNull(body.previous_session_id)
        assertNull(body.reopen_reason)
        assertEquals(true, body.quality_auto)
        assertEquals(2160, body.height)
        assertEquals(2, body.audio)
        assertEquals(1, body.subtitle_burn)
        assertEquals(125L, body.audio_offset_ms)
    }

    // ---- qualityAuto helper tests -------------------------------------------

    @Test
    fun qualityAutoIsTrueForAutoBurn() {
        assertEquals(true, qualityAuto(PlaybackQuality.Auto, SubtitleDelivery.Burn))
    }

    @Test
    fun qualityAutoIsFalseForManualBurn() {
        assertEquals(false, qualityAuto(PlaybackQuality.Q720, SubtitleDelivery.Burn))
    }

    @Test
    fun qualityAutoIsTrueForAutoPlan() {
        assertEquals(true, qualityAuto(PlaybackQuality.Auto, SubtitleDelivery.Plan))
    }

    @Test
    fun qualityAutoIsTrueForAutoNativeSession() {
        assertEquals(true, qualityAuto(PlaybackQuality.Auto, SubtitleDelivery.NativeSession))
    }

    @Test
    fun qualityAutoIsFalseForOriginalPlan() {
        assertEquals(false, qualityAuto(PlaybackQuality.Original, SubtitleDelivery.Plan))
    }

    @Test
    fun qualityAutoIsFalseForOriginalBurn() {
        // Original is not Auto; it is its own special mode that does not need
        // the flag because the server already treats Original specially.
        assertEquals(false, qualityAuto(PlaybackQuality.Original, SubtitleDelivery.Burn))
    }

    @Test
    fun heightPromiseDistinguishesCopyableBurnFromExistingTranscode() {
        assertEquals(
            2160,
            sessionHeight(PlaybackQuality.Auto, SubtitleDelivery.Burn, 2160, copyableVideo = true),
        )
        assertNull(
            sessionHeight(PlaybackQuality.Auto, SubtitleDelivery.Burn, 2160, copyableVideo = false),
        )
        assertEquals(
            2160,
            sessionHeight(PlaybackQuality.Q720, SubtitleDelivery.Burn, 2160, copyableVideo = false),
        )
        assertEquals(
            2160,
            sessionHeight(PlaybackQuality.Original, SubtitleDelivery.Plan, 2160, copyableVideo = false),
        )
        assertNull(
            sessionHeight(PlaybackQuality.Auto, SubtitleDelivery.Plan, 2160, copyableVideo = false),
        )
        assertEquals(
            720,
            sessionHeight(
                PlaybackQuality.Q720,
                SubtitleDelivery.NativeSession,
                2160,
                copyableVideo = false,
            ),
        )
        // An unknown source height leaves the promise unmade rather than
        // inventing a rung the server would then snap.
        assertNull(
            sessionHeight(
                PlaybackQuality.Original,
                SubtitleDelivery.Burn,
                null,
                copyableVideo = false,
            ),
        )
    }

    @Test
    fun languageNormalizationBridgesTheTwoSpellings() {
        assertEquals(normalizedLanguage("eng"), normalizedLanguage("en"))
        assertEquals(normalizedLanguage("jpn"), normalizedLanguage("ja"))
        assertEquals(normalizedLanguage("pt-BR"), normalizedLanguage("por"))
        assertNull(normalizedLanguage("und"))
        assertNull(normalizedLanguage(null))
        assertNull(normalizedLanguage("  "))
    }
}
