package tv.plurx.app.data

import okhttp3.ResponseBody
import retrofit2.Response
import retrofit2.http.Body
import retrofit2.http.DELETE
import retrofit2.http.GET
import retrofit2.http.Header
import retrofit2.http.POST
import retrofit2.http.PUT
import retrofit2.http.Path
import retrofit2.http.Query
import retrofit2.http.QueryMap
import retrofit2.http.Streaming
import retrofit2.http.Url

/**
 * What the running start sequence still allows, carried in the coroutine
 * context so the session create it wraps sends it as
 * `X-Plurx-Startup-Remaining-Ms`: the server then answers inside it (never
 * waiting past its own 10 s clamp) instead of guessing.
 */
class StartupAllowance(val remainingMs: Long) :
    kotlin.coroutines.AbstractCoroutineContextElement(StartupAllowance) {
    companion object Key : kotlin.coroutines.CoroutineContext.Key<StartupAllowance>
}

/**
 * plurx native API (`/api/v1`). Base URL is `<origin>/api/v1/`, so paths are
 * relative. The bearer token is added by an OkHttp interceptor (see [Net]).
 */
interface PlurxApi {
    /** One bounded window of a soundtrack as 16 kHz mono WAV, for captions recognized on this device. */
    @Streaming @GET("files/{id}/audio-window")
    suspend fun audioWindow(@Path("id") id: Long, @Query("audio") audio: Long,
        @Query("from_ms") fromMs: Long, @Query("duration_ms") durationMs: Long): Response<ResponseBody>

    @Streaming @GET("files/{id}/ai-subtitles")
    suspend fun aiSubtitleOptions(@Path("id") id: Long, @Query("target") target: String? = null,
        @Query("audio_index") audioIndex: Long? = null): Response<ResponseBody>
    @Streaming @POST("files/{id}/ai-subtitles")
    suspend fun aiSubtitleStart(@Path("id") id: Long, @Body body: AISubtitleStart): Response<ResponseBody>
    @Streaming @GET("ai-subtitles/operations/{id}")
    suspend fun aiSubtitleOperation(@Path("id") id: String): Response<ResponseBody>
    @Streaming @PUT("ai-subtitles/operations/{id}/viewer")
    suspend fun aiSubtitleViewer(@Path("id") id: String, @Body body: AISubtitleViewer): Response<ResponseBody>
    @DELETE("ai-subtitles/operations/{id}/viewer")
    suspend fun aiSubtitleRelease(@Path("id") id: String, @Query("playback_id") playback: String): Response<Unit>
    @GET("files/{id}/subtitles/search")
    suspend fun aiSubtitleSearch(@Path("id") id: Long, @Query("language") language: String): AISubtitleSearch
    @POST("files/{id}/subtitles/download")
    suspend fun aiSubtitleDownload(@Path("id") id: Long, @Body body: AISubtitleDownload): AISubtitleDownloaded
    @GET("files/{id}/subtitles/{index}/timing")
    suspend fun aiSubtitleTiming(@Path("id") id: Long, @Path("index") index: Long,
        @Query("track_id") track: String): AISubtitleTiming
    @PUT("files/{id}/subtitles/{index}/timing")
    suspend fun saveAISubtitleTiming(@Path("id") id: Long, @Path("index") index: Long,
        @Query("track_id") track: String, @Body body: AISubtitleTiming): AISubtitleTiming
    @DELETE("files/{id}/subtitles/{index}")
    suspend fun aiSubtitleDelete(@Path("id") id: Long, @Path("index") index: Long,
        @Query("track_id") track: String): Response<Unit>
    @Streaming @GET("ai-subtitles/operations/{id}/cues")
    suspend fun aiSubtitleCues(@Path("id") id: String, @Query("from_ms") from: Long,
        @Query("to_ms") to: Long): Response<ResponseBody>
    @GET("ai-subtitles/preferences")
    suspend fun aiSubtitlePreferences(): AISubtitlePreferences
    @PUT("ai-subtitles/preferences")
    suspend fun saveAISubtitlePreferences(@Body body: AISubtitlePreferences): AISubtitlePreferences
    @GET("ai-subtitles/settings")
    suspend fun aiSubtitleSettings(): AISubtitleSettings
    @PUT("ai-subtitles/settings")
    suspend fun saveAISubtitleSettings(@Body body: AISubtitleSettingsWrite): AISubtitleSettings

    // Progressive caption responses are streamed and byte-bounded before decoding.
    @Streaming @GET("files/{id}/subtitle-translation/options")
    suspend fun captionOptions(@Path("id") id: Long): Response<ResponseBody>
    @Streaming @GET("files/{id}/subtitle-translation/assets")
    suspend fun captionAssets(@Path("id") id: Long, @Query("cursor") cursor: String): Response<ResponseBody>
    @Streaming @POST("files/{id}/subtitle-translation")
    suspend fun createCaptions(@Path("id") id: Long, @Body body: CaptionCreate): Response<ResponseBody>
    @Streaming @GET("subtitle-translation/operations/{id}")
    suspend fun captionOperation(@Path("id") id: String): Response<ResponseBody>
    @Streaming @PUT("subtitle-translation/operations/{id}/demands/{demand}")
    suspend fun captionDemand(@Path("id") id: String, @Path("demand") demand: String, @Body body: CaptionDemand): Response<ResponseBody>
    @Streaming @retrofit2.http.HTTP(method = "DELETE", path = "subtitle-translation/operations/{id}/demands/{demand}", hasBody = true)
    suspend fun releaseCaptions(@Path("id") id: String, @Path("demand") demand: String, @Body body: CaptionRelease): Response<ResponseBody>
    @Streaming @POST("subtitle-translation/operations/{id}/stop")
    suspend fun stopCaptions(@Path("id") id: String, @Body body: CaptionStop): Response<ResponseBody>
    @Streaming @POST("subtitle-translation/operations/{id}/retry")
    suspend fun retryCaptions(@Path("id") id: String, @Body body: CaptionRetry): Response<ResponseBody>
    @Streaming @POST("subtitle-translation/operations/{id}/retry")
    suspend fun retryCaptionRange(@Path("id") id: String, @Body body: CaptionRangeRetry): Response<ResponseBody>
    @Streaming @GET("subtitle-translation/operations/{id}/failed-ranges")
    suspend fun captionFailedRanges(@Path("id") id: String, @Query("cursor") cursor: String,
        @Header("x-translation-read-lease") lease: String): Response<ResponseBody>
    @Streaming @GET("subtitle-translation/assets/{id}/manifest")
    suspend fun captionManifest(@Path("id") id: String, @Query("position_ms") position: Long,
        @Header("x-translation-read-lease") lease: String? = null): Response<ResponseBody>
    @Streaming @GET("subtitle-translation/assets/{id}/segments")
    suspend fun captionSegments(@Path("id") id: String, @Query("cursor") cursor: String,
        @Header("x-translation-read-lease") lease: String): Response<ResponseBody>
    @Streaming @GET("subtitle-translation/assets/{id}/segments/{segment}")
    suspend fun captionSegment(@Path("id") id: String, @Path("segment") segment: String,
        @Header("x-translation-read-lease") lease: String): Response<ResponseBody>
    @Streaming @GET("subtitle-translation")
    suspend fun captionSettings(): Response<ResponseBody>
    @Streaming @PUT("subtitle-translation")
    suspend fun saveCaptionSettings(@Body body: CaptionSettingsWrite): Response<ResponseBody>
    @Streaming @GET("subtitle-translation/models")
    suspend fun captionModels(): Response<ResponseBody>
    @Streaming @POST("subtitle-transcription/models/{id}/{action}")
    suspend fun captionModelAction(@Path("id") id: String, @Path("action") action: String,
        @Body body: CaptionModelRequest): Response<ResponseBody>
    @Streaming @GET("subtitle-transcription/jobs/{id}")
    suspend fun captionModelJob(@Path("id") id: String): Response<ResponseBody>

    @Streaming @GET("files/{id}/subtitle-text-translation/options")
    suspend fun subtitleTextOptions(@Path("id") id: Long): Response<ResponseBody>
    @Streaming @GET("subtitle-text-translation/config")
    suspend fun subtitleTextConfig(): Response<ResponseBody>
    @Streaming @PUT("subtitle-text-translation/config")
    suspend fun saveSubtitleTextConfig(@Body body: SubtitleTextConfigWrite): Response<ResponseBody>
    @Streaming @GET("subtitle-text-translation/models")
    suspend fun subtitleTextModels(): Response<ResponseBody>
    @Streaming @POST("subtitle-text-translation/models/{action}")
    suspend fun subtitleTextModelAction(@Path("action") action: String, @Body body: SubtitleTextModelRequest): Response<ResponseBody>
    @Streaming @POST("files/{id}/subtitles/{index}/translation")
    suspend fun translateSubtitleText(@Path("id") id: Long, @Path("index") index: Long, @Body body: SubtitleTextRequest): Response<ResponseBody>
    @Streaming @GET("subtitle-text-translation/jobs/{id}")
    suspend fun subtitleTextJob(@Path("id") id: String): Response<ResponseBody>
    @Streaming @POST("subtitle-text-translation/jobs/{id}/retry")
    suspend fun retrySubtitleTextJob(@Path("id") id: String, @Body body: SubtitleTextRetry): Response<ResponseBody>
    @Streaming @POST("cluster/jobs/{id}/cancel")
    suspend fun cancelSubtitleTextJob(@Path("id") id: String): Response<ResponseBody>

    /** Opaque Shared caption reads have no Local ID or mutation method. */
    @Streaming @GET
    suspend fun sharedCaptionReadPath(@Url path: String): Response<ResponseBody>

    @GET("server")
    suspend fun server(): Server

    /** Signed in: the answering node's hostname and the server's label. */
    @GET("server/node")
    suspend fun serverNode(): ServerNode

    /** Signed-in only: the other ingresses a stream may be retried through. */
    @GET("cluster/ingress")
    suspend fun clusterIngress(): ClusterIngress

    @POST("auth/login")
    suspend fun login(@Body body: LoginReq): LoginResp

    @POST("auth/logout")
    suspend fun logout()

    /** The new device's half of QR sign-in; both are sent without a bearer. */
    @POST("auth/device-sign-ins")
    suspend fun startDeviceSignIn(@Body body: DeviceSignInStartReq): DeviceSignInStart

    @POST("auth/device-sign-ins/{id}/poll")
    suspend fun pollDeviceSignIn(@Path("id") id: String, @Body body: DeviceSignInPollReq): DeviceSignInPoll

    /** The approver's half, sent with the signed-in bearer. */
    @POST("auth/device-sign-ins/claim")
    suspend fun claimDeviceSignIn(@Body body: DeviceSignInClaimReq): DeviceSignInClaim

    @GET("auth/device-sign-ins/nearby")
    suspend fun nearbyDeviceSignIns(): DeviceSignInNearbyList

    /** A claim by the number picked on the nearby card. */
    @POST("auth/device-sign-ins/{id}/claim")
    suspend fun claimNearbyDeviceSignIn(@Path("id") id: String, @Body body: DeviceSignInNumberReq): DeviceSignInClaim

    @POST("auth/device-sign-ins/{id}/approve")
    suspend fun approveDeviceSignIn(@Path("id") id: String): Response<Unit>

    @POST("auth/device-sign-ins/{id}/deny")
    suspend fun denyDeviceSignIn(@Path("id") id: String): Response<Unit>

    @GET("me")
    suspend fun me(): User

    /** Signed-in only: which optional sections (Live TV, DVR, sharing, Library channels) are on. */
    @GET("features")
    suspend fun features(): Features

    @GET("libraries")
    suspend fun libraries(): List<Library>

    @GET("library-channels")
    suspend fun libraryChannels(
        @Query("management") management: Boolean = false,
        @Query("after") after: String? = null,
        @Query("limit") limit: Int = 100,
    ): List<LibraryChannel>

    @GET("library-channels/{id}")
    suspend fun libraryChannel(@Path("id") id: String): LibraryChannel

    @GET("library-channels/guide")
    suspend fun libraryChannelGuidePage(
        @Query("channel_ids") channelIds: String,
        @Query("start_ms") startMs: Long,
        @Query("end_ms") endMs: Long,
        @Query("cursor") cursor: String? = null,
    ): Response<List<LibraryChannelProgramme>>

    @POST("library-channels/subject-previews")
    suspend fun createSubjectPreview(@Body body: SubjectPreviewRequest): SubjectPreview

    @GET("library-channels/subject-previews/{id}")
    suspend fun subjectPreview(@Path("id") id: String, @Query("verdict") verdict: String = "match", @Query("cursor") cursor: String? = null): SubjectPreview

    @POST("library-channels/preview")
    suspend fun previewLibraryChannel(@Body body: LibraryChannelPreviewRequest): LibraryChannelPreview

    @POST("library-channels")
    suspend fun createLibraryChannel(@Body body: LibraryChannelDefinition): LibraryChannelMutation

    @PUT("library-channels/{id}")
    suspend fun updateLibraryChannel(@Path("id") id: String, @Body body: LibraryChannelUpdate): LibraryChannelMutation

    @DELETE("library-channels/{id}")
    suspend fun deleteLibraryChannel(
        @Path("id") id: String,
        @Query("expected_revision") revision: Long,
        @Query("request_id") requestId: String = java.util.UUID.randomUUID().toString(),
    )

    @PUT("library-channels/{id}/favourite")
    suspend fun setLibraryChannelFavourite(@Path("id") id: String, @Body body: LibraryChannelFavourite)

    @POST("library-channels/{id}/rebuild")
    suspend fun rebuildLibraryChannel(@Path("id") id: String, @Body body: LibraryChannelRebuild): LibraryChannelBuild

    @POST("library-channels/{id}/resolve")
    suspend fun resolveLibraryChannel(@Path("id") id: String): LibraryChannelResolved

    @POST("library-channels/{id}/sessions")
    suspend fun createLibraryChannelSession(
        @Path("id") id: String,
        @Body body: LibraryChannelSessionRequest,
    ): Response<LibraryChannelSession>

    @GET("developer/readiness")
    suspend fun developerReadiness(): DeveloperReadiness

    @GET("libraries/{id}/items")
    suspend fun libraryItems(
        @Path("id") id: Long,
        @Query("limit") limit: Int = 200,
        @Query("offset") offset: Int = 0,
        @Query("sort") sort: String = "title",
        /** `disk` (the server's default), `offloaded` or `everything`; null leaves it to the server. */
        @Query("presence") presence: String? = null,
    ): Page

    /** Admin: ask Curator to download an offloaded title again. */
    @POST("items/{id}/get-it-back")
    suspend fun getItBack(@Path("id") id: Long): Response<OffloadAnswer>

    /** What Curator reports for an offloaded title right now (never stored). */
    @GET("items/{id}/offload-status")
    suspend fun offloadStatus(@Path("id") id: Long): OffloadAnswer

    // Binge plans (docs/API.md, "binge"). Writes answer at once; what they did
    // shows in the next read, so every caller re-reads after one. A refusal is
    // `{code, message}`, read through `bingeRefusal`.

    /** The caller's plans and invitations for Home. */
    @GET("binge")
    suspend fun bingeOverview(): BingeOverview

    /** One show's plan, with the caller's own pending state. 404 / 409 `no_external_ids`: no binge UI. */
    @GET("binge/shows/{id}")
    suspend fun bingeShow(@Path("id") showId: Long): BingeStatus

    /** Who the caller may invite (and whose names invitations carry). */
    @GET("binge/people")
    suspend fun bingePeople(): BingePeople

    @POST("binge/shows/{id}/start")
    suspend fun bingeStart(@Path("id") showId: Long, @Body body: BingeStartBody)

    /** Ask to join the show's open plan, or pick up again after a pause. */
    @POST("binge/shows/{id}/join")
    suspend fun bingeJoin(@Path("id") showId: Long, @Body body: BingeFromBody)

    /** Leave the plan, or withdraw a start or an ask. */
    @POST("binge/shows/{id}/leave")
    suspend fun bingeLeave(@Path("id") showId: Long)

    @POST("binge/shows/{id}/end")
    suspend fun bingeEnd(@Path("id") showId: Long)

    @POST("binge/episodes/{id}/skip")
    suspend fun bingeSkip(@Path("id") episodeId: Long)

    /** Takes a skip back; Curator is told, and the episode waits for them again. */
    @DELETE("binge/episodes/{id}/skip")
    suspend fun bingeUnskip(@Path("id") episodeId: Long)

    @GET("binge/invitations")
    suspend fun bingeInvitations(): BingeInvitations

    @POST("binge/invitations/{id}/accept")
    suspend fun bingeAccept(@Path("id") invitationId: String, @Body body: BingeFromBody)

    @POST("binge/invitations/{id}/decline")
    suspend fun bingeDecline(@Path("id") invitationId: String)

    /** The inviter takes back a pending invitation: 204, or 404 when it is already answered. */
    @DELETE("binge/invitations/{id}")
    suspend fun bingeTakeBack(@Path("id") invitationId: String): Response<Unit>

    @GET("hubs")
    suspend fun hubs(): Hubs

    /** The reader's Home order, shortcuts and custom rows; 404 on a server without custom tags. */
    @GET("home/rows")
    suspend fun homeRows(): HomeRows

    /** Every library's newest titles, for Home's library rows and the Libraries page. */
    @GET("home/previews")
    suspend fun homePreviews(): HomePreviews

    /** The whole layout, hidden entries included, for Customize Home. */
    @GET("home/layout")
    suspend fun homeLayout(): HomeLayout

    @PUT("home/layout")
    suspend fun setHomeLayout(@Body body: HomeLayoutBody): Response<Unit>

    /** Back to the household default. */
    @DELETE("home/layout")
    suspend fun resetHomeLayout(): Response<Unit>

    @GET("items/{id}/tags")
    suspend fun itemTags(@Path("id") id: Long): ItemTags

    @GET("tags")
    suspend fun tags(): TagCatalog

    @PUT("items/{id}/tags")
    suspend fun setItemTags(@Path("id") id: Long, @Body body: TagIdsBody): ItemTags

    @POST("tags")
    suspend fun createTag(@Body body: TagCreateBody): Tag

    @GET("rows/{id}/items")
    suspend fun rowItems(
        @Path("id") id: Long,
        @Query("offset") offset: Int = 0,
        @Query("limit") limit: Int = 60,
    ): Page

    /** Scores and list flags, beside the item page rather than inside it. */
    @GET("items/{id}/annotations")
    suspend fun annotations(@Path("id") id: Long): ItemAnnotations

    /** `list` is `watchlist` or `favorite`. */
    @PUT("items/{id}/{list}")
    suspend fun addToList(@Path("id") id: Long, @Path("list") list: String)

    @DELETE("items/{id}/{list}")
    suspend fun removeFromList(@Path("id") id: Long, @Path("list") list: String)

    @GET("lists/{list}")
    suspend fun list(@Path("list") list: String, @Query("limit") limit: Int = 20): ItemList

    @GET("items/{id}")
    suspend fun item(@Path("id") id: Long): ItemDetail

    @GET("items/{id}/reading-state")
    suspend fun readingState(
        @Path("id") id: Long,
        @Query("file_id") fileId: Long,
    ): ReadingStateResponse

    @PUT("items/{id}/reading-state")
    suspend fun putReadingState(
        @Path("id") id: Long,
        @Body body: PutReadingStateRequest,
    ): ReadingState

    @DELETE("items/{id}/reading-state")
    suspend fun deleteReadingState(
        @Path("id") id: Long,
        @Query("file_id") fileId: Long,
    )

    @POST("files/{id}/publication")
    suspend fun openPublication(@Path("id") id: Long): OpenPublicationResponse

    @DELETE("publication/{session}")
    suspend fun closePublication(@Path("session") session: String)

    @Streaming
    @GET("files/{id}/content")
    suspend fun bookContent(@Path("id") id: Long): Response<ResponseBody>

    @GET("search")
    suspend fun search(@Query("q") query: String, @Query("limit") limit: Int = 200): SearchResponse

    /** One-time analysis request the Picture row's Prepare makes; 200 and 202 both mean accepted. */
    @POST("files/{id}/enhancements/prepare")
    suspend fun prepareEnhancements(@Path("id") id: Long, @Body body: PrepareEnhancementsBody = PrepareEnhancementsBody()): Response<ResponseBody>

    /** The Picture row for the device whose capabilities are in the body (the decision body). */
    @POST("files/{id}/picture")
    suspend fun picture(@Path("id") id: Long, @Body body: DecisionCapsReq): PictureResponse

    @GET("enhancement-work/{id}")
    suspend fun enhancementWork(@Path("id") id: String): EnhancementWork

    @POST("cluster/jobs/{id}/prioritize")
    suspend fun prioritizeClusterJob(@Path("id") id: String): Response<ResponseBody>

    @POST("cluster/jobs/{id}/cancel")
    suspend fun cancelClusterJob(@Path("id") id: String, @Body body: PrepareEnhancementsBody = PrepareEnhancementsBody()): Response<ResponseBody>

    @POST("items/{id}/scrobble")
    suspend fun markWatched(@Path("id") id: Long): MutationResult

    @POST("items/{id}/unscrobble")
    suspend fun markUnwatched(@Path("id") id: Long): MutationResult

    /** Legacy signatures retain precise Local IDs. Shared admission needs its own DTO adapter. */
    suspend fun decision(id: Long, caps: Map<String, String>): Decision =
        decisionForContext(PlaybackFileContext.local(id), caps)
    suspend fun decisionV2(id: Long, request: Map<String, String>, body: DecisionCapsReq, linkReceipt: String? = null): Decision =
        decisionV2ForContext(PlaybackFileContext.local(id), request, body, linkReceipt)
    suspend fun pgsOverlayManifest(id: Long, track: Long): Response<ResponseBody> =
        pgsOverlayManifestForContext(PlaybackFileContext.local(id), track)
    suspend fun pgsOverlayObject(id: Long, track: Long, generation: String, hash: String): Response<ResponseBody> =
        pgsOverlayObjectForContext(PlaybackFileContext.local(id), track, generation, hash)
    suspend fun createHlsSession(id: Long, body: CreateSessionReq, linkReceipt: String? = null): HlsStart =
        createHlsSessionForContext(PlaybackFileContext.local(id), body, linkReceipt)

    suspend fun decisionForContext(context: PlaybackFileContext, caps: Map<String, String>): Decision {
        context.localId() // Never decode a Shared answer into the Local numeric-ID model.
        return decisionPath(context.apiPath("decision"), caps)
    }
    suspend fun decisionV2ForContext(context: PlaybackFileContext, request: Map<String, String>, body: DecisionCapsReq, linkReceipt: String? = null): Decision {
        context.localId()
        return decisionV2Path(context.apiPath("decision"), request, body, linkReceipt)
    }
    suspend fun pgsOverlayManifestForContext(
        context: PlaybackFileContext, track: Long, hdrColors: Boolean = false,
    ): Response<ResponseBody> {
        context.localId()
        return pgsOverlayManifestPath(context.apiPath("subs/$track/overlay.json"), "pq".takeIf { hdrColors })
    }
    suspend fun pgsOverlayObjectForContext(context: PlaybackFileContext, track: Long, generation: String, hash: String): Response<ResponseBody> {
        context.localId()
        return pgsOverlayObjectPath(context.apiPath("subs/$track/overlay/$generation/objects/$hash.png"))
    }
    suspend fun createHlsSessionForContext(context: PlaybackFileContext, body: CreateSessionReq, linkReceipt: String? = null): HlsStart {
        context.localId()
        val remaining = kotlin.coroutines.coroutineContext[StartupAllowance]
            ?.remainingMs?.coerceAtLeast(0)?.toString()
        return createHlsSessionPath(context.apiPath("hls/sessions"), body, linkReceipt, remaining)
    }
    @GET
    suspend fun decisionPath(@Url path: String, @QueryMap caps: Map<String, String>): Decision
    @POST
    suspend fun decisionV2Path(@Url path: String, @QueryMap request: Map<String, String>, @Body body: DecisionCapsReq, @Header("X-Plurx-Link-Receipt") linkReceipt: String? = null): Decision
    @GET
    suspend fun pgsOverlayManifestPath(@Url path: String, @Query("colors") colors: String? = null): Response<ResponseBody>
    @GET
    suspend fun pgsOverlayObjectPath(@Url path: String): Response<ResponseBody>
    @POST
    suspend fun createHlsSessionPath(
        @Url path: String,
        @Body body: CreateSessionReq,
        @Header("X-Plurx-Link-Receipt") linkReceipt: String? = null,
        @Header("X-Plurx-Startup-Remaining-Ms") startupRemainingMs: String? = null,
    ): HlsStart

    @GET("hls/{session}/status")
    suspend fun hlsSessionStatus(@Path("session") session: String): PlaybackSessionStatus

    /** A progressive remux's status, by the `stream=` id this player supplied when it opened it. */
    @GET("stream/{id}/status")
    suspend fun progressiveStreamStatus(@Path("id") id: String): ProgressiveStreamStatus

    /**
     * Release a session the moment playback ends, instead of leaving its
     * encoder to the server's idle reaper (over a minute of a hardware slot
     * held for nobody). Idempotent and capability-authed server-side.
     */
    @DELETE("hls/{session}")
    suspend fun endHlsSession(@Path("session") session: String)

    /** Off-only: stop this running session keeping a reusable copy (204). */
    @POST("hls/{session}/retain-output")
    suspend fun retainHlsOutput(@Path("session") session: String, @Body body: RetainOutputReq)

    @POST("items/{id}/progress")
    suspend fun progress(@Path("id") id: Long, @Body body: ProgressReq)

    @GET("files/{id}/offline-options")
    suspend fun offlineOptions(
        @Path("id") id: Long,
        @Query("audio_lang") audioLanguage: String,
        @Query("subtitle_lang") subtitleLanguage: String,
    ): OfflineOptions

    @POST("files/{id}/offline-packages")
    suspend fun createOfflinePackage(
        @Path("id") id: Long,
        @Body body: CreateOfflinePackageReq,
    ): OfflinePackageStatus

    @GET("offline/packages/{id}")
    suspend fun offlinePackage(@Path("id") id: String): OfflinePackageStatus

    @PUT("offline/packages/{id}/lease")
    suspend fun putOfflineLease(
        @Path("id") id: String,
        @Body body: OfflineLeaseReq,
    ): OfflineLease

    @DELETE("offline/packages/{id}")
    suspend fun deleteOfflinePackage(@Path("id") id: String)

    @POST("offline/packages/{id}/complete")
    suspend fun completeOfflinePackage(@Path("id") id: String)

}
