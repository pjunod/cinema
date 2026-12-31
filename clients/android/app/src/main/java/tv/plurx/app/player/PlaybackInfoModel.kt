package tv.plurx.app.player

import java.util.Locale
import tv.plurx.app.data.PlaybackSessionStatus
import tv.plurx.app.data.SentStream
import tv.plurx.app.ui.PlaybackMethod
import tv.plurx.app.ui.components.DvInfoRow
import tv.plurx.app.ui.components.DvInfoRows
import tv.plurx.app.ui.components.dynamicRangeLabel
import tv.plurx.app.ui.components.objectAudioMark

/*
 * The playback-info page model (docs/clients/PLAYBACK-INFO-DESIGN.md §2): one
 * builder for the library player, the offline player and Live TV, on phones
 * and on Google TV. A surface changes container and navigation, never what is
 * drawn. Readings go in as [PlaybackInfoDetails]; [playbackInfoRows] offers a
 * row for each contract field that applies to the session kind, and
 * [buildPlaybackInfo] lays those rows out on their pages.
 */

/** What the player is doing, in the panel's one vocabulary (design §2.1). */
internal enum class InfoPhase(val word: String) {
    Starting("Starting"),
    Playing("Playing"),
    Paused("Paused"),
    Buffering("Buffering"),
    Ended("Ended"),
    Failed("Failed"),
}

/** The playback-method badge's four words (design §3.1): the shared badge's three, and Offline. */
internal enum class InfoMethod(val label: String) {
    DirectPlay(PlaybackMethod.DirectPlay.label),
    DirectStream(PlaybackMethod.DirectStream.label),
    Transcode(PlaybackMethod.Transcode.label),
    Offline("Offline"),
    ;

    companion object {
        fun of(details: PlaybackInfoDetails): InfoMethod = when (details.kind) {
            SessionKind.DirectPlay -> DirectPlay
            SessionKind.DirectStream -> DirectStream
            // A cached transcode is still a transcode; it is never Offline (design §5).
            SessionKind.Transcode, SessionKind.CachedTranscode -> Transcode
            // A Live TV plan that copies both tracks only repackages the channel.
            SessionKind.LiveTv -> if (details.liveCopiesBothTracks) DirectStream else Transcode
            SessionKind.Offline -> Offline
        }
    }
}

/** The file's picture, as the library row describes it. Null members are not known. */
internal data class SourcePicture(
    val width: Long? = null,
    val height: Long? = null,
    /** The ffmpeg codec name or the library's label ("hevc", "HEVC"). */
    val codec: String? = null,
    val profile: String? = null,
    val bitDepth: Long? = null,
    /** `dolby_vision`, `hdr10`, `hlg`, `sdr` or null. */
    val range: String? = null,
    /** The file itself is HDR10+ (`hdr_format`), which `range` cannot say: both are `hdr10`. */
    val hdr10plus: Boolean = false,
    val dolbyVisionProfile: Int? = null,
    /** The file's Dolby Vision level; the sent stream's description carries none. */
    val dolbyVisionLevel: Int? = null,
    val bitrateBps: Long? = null,
    val container: String? = null,
    val frameRate: Double? = null,
    val pixelAspect: String? = null,
    val displayAspect: String? = null,
)

/** The file's audio track the viewer selected. */
internal data class SourceAudioTrack(
    val index: Long? = null,
    val codec: String? = null,
    val channels: Int? = null,
    val bitrateBps: Long? = null,
    val language: String? = null,
    val title: String? = null,
    /** As [tv.plurx.app.data.AudioStream.object_audio]. */
    val objectAudio: String? = null,
)

/** Live TV readings: the live edge and what the tuner reports. */
internal data class LiveReadings(
    val liveEdgeMs: Long? = null,
    val signalStrength: Int? = null,
    val signalQuality: Int? = null,
    val symbolQuality: Int? = null,
    /** True when the attached stream's shape was checked against the source and differs. */
    val shapeDiffers: Boolean = false,
)

internal data class PlaybackInfoDetails(
    val kind: SessionKind,
    val title: String,
    val phase: InfoPhase,
    /** Elapsed time while starting, shown after the first second (design §3.1, reference §1.2). */
    val startingElapsedMs: Long? = null,
    /** What a start is waiting for, once the client knows it and 10 s have passed. */
    val waitingFor: String? = null,
    val fileId: Long? = null,
    /** The server's reasons for this method, as it gave them. */
    val reasons: List<String> = emptyList(),
    val position: String? = null,
    val clientLoadedSeconds: Double? = null,
    val presentationAgeMs: Long? = null,
    val statusAgeMs: Long? = null,
    val frames: String? = null,
    val sourceFile: String? = null,
    val source: SourcePicture? = null,
    val sourceAudio: SourceAudioTrack? = null,
    val sourceAudioTracks: Int = 0,
    /** The size the attached player presents the picture at; never the panel or viewport. */
    val playerSize: String? = null,
    /** Live TV only: the server's plan copies both video and audio (`video_action` and `audio_action` are `copy`). */
    val liveCopiesBothTracks: Boolean = false,
    /** What the player renders (`dolby_vision`, `hdr10`, `hlg`, `sdr`). */
    val renderedRange: String? = null,
    /** `delivered_hdr10plus`: only spells an `hdr10` [renderedRange] as HDR10 or HDR10+; absent changes nothing. */
    val deliveredHdr10Plus: String? = null,
    val streamPixelAspect: String? = null,
    /** The selected stream track as the player reports it ("English · Main mix"). */
    val playerAudio: String? = null,
    /** The output route as the device reports it ("HDMI · 8 ch"). */
    val deviceAudio: String? = null,
    /** This app's qualifier on that route, drawn under it, never inside the value. */
    val deviceAudioNote: String? = null,
    val deliveredAudio: tv.plurx.app.data.DeliveredAudio? = null,
    /** Track name or "Off"; null when the player has not said. */
    val subtitles: String? = null,
    /** Who draws the subtitle: the server burns it in, or the device draws it. */
    val subtitlesShownBy: String? = null,
    val toneMapNote: String? = null,
    val enhancementSummary: String? = null,
    val enhancement: List<String>? = null,
    val dvRows: DvInfoRows = DvInfoRows(),
    val hdr10plusRow: DvInfoRow? = null,
    val decoder: String? = null,
    /** Whether the open sound track is tunnelled; null while the player has none open. */
    val tunneled: Boolean? = null,
    /** The display's current mode ([displayOutputLabel]). */
    val displayOutput: String? = null,
    /** The HDR types the display reports ([displayHdrLabel]). */
    val displayHdr: String? = null,
    /** Total buffering interruptions; null when this player does not count them. */
    val stalls: Int? = null,
    /** Frames keep dropping; null when nothing was found, which is no claim that playback is fine. */
    val finding: FrameDropReading? = null,
    val observedRate: String? = null,
    val streamRate: String? = null,
    val startedIn: String? = null,
    val encoder: String? = null,
    val audioSync: String? = null,
    val build: String? = null,
    val transport: String? = null,
    val sessionId: String? = null,
    val sessionStatus: PlaybackSessionStatus? = null,
    /** The server status request failed; an earlier sample, if any, is drawn as stale. */
    val statusFailed: Boolean = false,
    /** Live TV's server session state word, as the status sent it. */
    val liveServerState: String? = null,
    /** Already checked against the session being played; see [SentStream.forSession]. */
    val sentStream: SentStream? = null,
    /**
     * The status a description comes from has answered (or its request
     * failed). Until then a missing description is pending, not missing.
     */
    val sentStreamAnswered: Boolean = false,
    /** Why no description is drawn, when one should exist; listed under Data availability. */
    val sentStreamGap: String? = null,
    val control: String? = null,
    val surfaceKind: String? = null,
    val surfaceClass: String? = null,
    val surfaceSource: String? = null,
    val surfaceIds: String? = null,
    val surfaceHistory: String? = null,
    /** [surfaceHistory] with its sources and player samples; the report's text for that row. */
    val surfaceHistoryRecord: String? = null,
    val preparedSwitch: PreparedSwitchReading? = null,
    val live: LiveReadings? = null,
)

internal data class InfoRow(
    val field: InfoField,
    val value: String?,
    val note: String? = null,
) {
    val id: String get() = this.field.id
    val label: String get() = this.field.label
}

/** A server sample older than this is drawn with its age (design §2.7, Stale). */
internal const val STATUS_STALE_MS = 6_000L

/**
 * One row for every contract field Android reads that applies to this session
 * kind, in fixture order. A field outside the kind's `applies_to` gets no row
 * at all; a row whose reading is missing has a null value and is not drawn.
 */
internal fun playbackInfoRows(details: PlaybackInfoDetails): List<InfoRow> {
    val status = details.sessionStatus
    // After a failed request the earlier sample is drawn as stale at once,
    // without waiting out the refresh interval (design §2.7, Failed).
    val stale = details.statusAgeMs?.takeIf { details.statusFailed || it > STATUS_STALE_MS }
        ?.let { " · ${it / 1_000} s ago" }.orEmpty()
    fun server(value: String?) = value?.let { it + stale }
    val sent = details.sentStream
    val activeSpeed = status?.active_encode_milli_realtime?.let { it / 1_000.0 }
    val speed = activeSpeed ?: status?.recent_speed ?: status?.speed
    val final = serverProducerCompleted(details)
    val fetchReserveNote = buildList {
        if (status?.suspended == true) add("Holding buffer")
        status?.resume_below_seconds?.let { add("releases below $it s") }
        status?.suspend_count?.let { add("$it suspends") }
    }.takeIf { it.isNotEmpty() }?.joinToString(" · ")
    val live = details.live
    fun value(id: String): Pair<String?, String?> = when (id) {
        "method" -> InfoMethod.of(details).label to null
        "reason" -> methodReason(details) to null
        "position" -> details.position to null
        "build" -> details.build to null
        "transport" -> details.transport to null
        "file_id" -> details.fileId?.takeIf { it > 0 }?.let { "#$it" } to null
        "session" -> details.sessionId to null
        "source_video" -> sourceCodecLabel(details.source) to null
        "source_resolution" -> details.source?.let { resolution(it.width, it.height) } to null
        "source_pixel_aspect" -> details.source?.pixelAspect to null
        "source_display_aspect" -> details.source?.displayAspect to null
        "source_bitrate" -> details.source?.bitrateBps?.takeIf { it > 0 }?.let(::formatBitrate) to null
        "container" -> details.source?.container?.let(::containerLabel) to null
        "source_audio" -> sourceAudioLabel(details.sourceAudio, details.sourceAudioTracks) to null
        "source_file" -> details.sourceFile to null
        "av_offset" -> (details.audioSync ?: "0 ms") to null
        "decode_resolution" -> details.playerSize to null
        "stream_frame" -> sent?.video?.let { resolution(it.width?.value, it.height?.value) } to null
        "stream_pixel_aspect" -> details.streamPixelAspect to null
        // The comparison's changed marker carries it; never a row of its own.
        "frame_comparison" -> null to null
        "aspect_comparison" -> (if (live?.shapeDiffers == true) "The sent shape differs from the source" else null) to null
        "stream_format" -> sent?.video?.let { video -> sentCodecLabel(video.codec?.value, video.profile?.value) } to null
        "device_audio" -> details.deviceAudio to details.deviceAudioNote
        "delivered_audio" -> details.deliveredAudio?.summary to details.deliveredAudio?.reason
        "dynamic_range" -> tv.plurx.app.data.Hdr10PlusDelivery.grade(details.renderedRange, details.deliveredHdr10Plus)
            ?.let(::dynamicRangeLabel) to details.toneMapNote
        "enhancement" -> details.enhancementSummary to details.enhancement?.joinToString("\n")
        "dv_metadata" -> details.dvRows.metadata?.value to details.dvRows.metadata?.note
        "display_target" -> details.dvRows.target?.value to details.dvRows.target?.note
        "hdr10plus_metadata" -> details.hdr10plusRow?.value to details.hdr10plusRow?.note
        "decode_audio" -> details.playerAudio to null
        "frames" -> details.frames to null
        "player_state" -> details.phase.word to null
        "decoder" -> details.decoder to null
        "tunnelling" -> details.tunneled?.let { if (it) "Yes" else "No" } to null
        "display_output" -> details.displayOutput to null
        "display_hdr" -> details.displayHdr to null
        "stalls" -> details.stalls?.coerceAtLeast(0)?.toString() to null
        "finding" -> details.finding?.let { "${FrameDropReading.SENTENCE}." } to details.finding?.suggestion
        "subtitles" -> details.subtitles to details.subtitlesShownBy
        "server_ready" -> server(serverReadyValue(status)) to null
        "ready_state" -> status?.server_ready_state?.replaceFirstChar { it.uppercase() } to null
        "ready_anchor" -> status?.server_ready_anchor_ms?.let { "$it ms" } to null
        "ready_end" -> status?.server_ready_end_ms?.let { "$it ms" } to null
        "later_ready" -> laterReadyValue(status) to null
        "http_wait" -> server(status?.http_wait_count?.let(::httpWaitValue)) to httpWaitNote(status)
        "client_loaded" -> details.clientLoadedSeconds?.let(::formatSeconds) to null
        "presentation" -> presentationValue(details.phase) to null
        "presentation_age" -> details.presentationAgeMs?.let { "$it ms" } to null
        "delivery_rate" -> server(status?.delivered_bps?.let(::formatBitrate)) to
            status?.delivered_idle_ms?.takeIf { it > 0 }?.let { "idle for $it ms" }
        "delivered" -> server(status?.delivered_bytes?.let(::formatBytes)) to null
        "delivery_idle" -> server(status?.delivered_idle_ms?.let { "$it ms" }) to null
        "status_age" -> details.statusAgeMs?.let { "$it ms" } to null
        "observed_rate" -> details.observedRate to null
        "stream_rate" -> details.streamRate to null
        "started_in" -> details.startedIn to null
        "status" -> serverJobState(details).let { server(it?.word) to it?.note }
        "encoder" -> (status?.encoder ?: details.encoder)?.takeIf { it.isNotBlank() && it != "pending" } to null
        "encode_speed" -> speed?.let { String.format(Locale.US, "%.2f×", it) + if (final) " · final" else stale } to
            if (activeSpeed == null && status?.recent_speed == null && status?.speed != null) "average" else null
        "production_actual" -> server(status?.production_ahead_seconds?.let { formatSeconds(it.toDouble()) }) to null
        "production_target" -> status?.production_target_seconds?.let { formatSeconds(it.toDouble()) } to status?.production_policy
        "producer_state" -> server(status?.producer_state) to null
        "fetch_reserve" -> server(status?.ahead_seconds?.let { formatSeconds(it.coerceAtLeast(0).toDouble()) }) to fetchReserveNote
        "ahead_bytes" -> status?.ahead_bytes?.let(::formatBytes) to null
        "produced" -> status?.out_time_ms?.let { tv.plurx.app.ui.components.formatTime(it) } to null
        "pacing" -> status?.readrate?.let { String.format(Locale.US, "%.2f×", it) } to null
        "held" -> status?.let { if (it.suspended == true) "Yes" else "No" } to null
        "hold_reason" -> status?.hold_reason to null
        "suspend_count" -> status?.suspend_count?.toString() to null
        "request_idle" -> status?.idle_seconds?.let { String.format(Locale.US, "%.1f s", it.toDouble()) } to null
        "last_request" -> status?.last_request to null
        "playlist" -> status?.playlist_shape to null
        "published_end" -> status?.published_end_ms?.let { "$it ms" } to null
        "fetched_end" -> status?.fetched_end_ms?.let { "$it ms" } to null
        "control" -> details.control to null
        "surface_kind" -> details.surfaceKind to null
        "surface_class" -> details.surfaceClass to null
        "surface_source" -> details.surfaceSource to null
        "surface_ids" -> details.surfaceIds to null
        "surface_history" -> details.surfaceHistory to null
        "switch_frames" -> details.preparedSwitch?.frames to null
        "switch_audio" -> details.preparedSwitch?.audio to null
        "switch_visible_in" -> details.preparedSwitch?.visibleIn to null
        "live_edge" -> live?.liveEdgeMs?.takeIf { it >= 0 }?.let { formatSeconds(it / 1_000.0) } to null
        // Reception comes from the server status: it ages like any server reading.
        "reception_strength" -> server(live?.signalStrength?.let { "$it%" }) to null
        "reception_quality" -> server(live?.signalQuality?.let { "$it%" }) to null
        "reception_symbol_quality" -> server(live?.symbolQuality?.let { "$it%" }) to null
        else -> null to null
    }
    return PlaybackInfoFields
        .filter { it.onAndroid && details.kind in it.appliesTo }
        .map { field ->
            val (rowValue, note) = value(field.id)
            InfoRow(field, rowValue?.takeIf { it.isNotBlank() }, note?.takeIf { it.isNotBlank() })
        }
}

// ---------------------------------------------------------------------------
// The pages.

internal enum class InfoTone { Plain, Muted, Changed, Ok, Warn, Bad, Info }

internal enum class InfoGlyph { Play, Pause, Clock, Warning, Info, Check, Swap, Download, Error }

/** A glyph and its word, so status is never colour alone (reference §2). */
/** A status word and its mark; [note] is drawn under the value on the line that shows it. */
internal data class InfoStatus(val word: String, val glyph: InfoGlyph, val tone: InfoTone, val note: String? = null)

internal sealed interface InfoLine {
    /** The contract fields this line draws; each field is drawn once, on its home page. */
    val fields: List<String>

    /** An Overview row that opens a topic. */
    data class Topic(
        val page: InfoPage,
        val title: String,
        val reading: String? = null,
        val second: String? = null,
        val secondTone: InfoTone = InfoTone.Plain,
        val status: InfoStatus? = null,
        val previous: String? = null,
        override val fields: List<String> = emptyList(),
        /** A warning on a line of its own under the reading. */
        val finding: String? = null,
        /** The line a television keeps room for, so that [finding] never moves another row. */
        val findingSpace: String? = null,
        /** False when the topic's page does not exist: the row is drawn but opens nothing (§4). */
        val opens: Boolean = true,
    ) : InfoLine

    /** A label and its value, with an optional note under the value. */
    data class Pair(
        val label: String,
        val value: String,
        val note: String? = null,
        val status: InfoStatus? = null,
        override val fields: List<String> = emptyList(),
    ) : InfoLine

    /** One comparison row: Source, then Sent; [changed] marks the Sent value with the arrow. */
    data class Compare(
        val label: String,
        val source: String?,
        val sent: String?,
        val changed: Boolean,
        override val fields: List<String> = emptyList(),
    ) : InfoLine

    /** A line of its own, such as the shape warning. */
    data class Statement(
        val text: String,
        val status: InfoStatus? = null,
        override val fields: List<String> = emptyList(),
        /** A second sentence under [text]. */
        val note: String? = null,
    ) : InfoLine
}

internal data class InfoGroup(
    val title: String?,
    val lines: List<InfoLine>,
    /** Column headings for a comparison: "Source" and "Sent" or "Planned", or one heading. */
    val columns: List<String> = emptyList(),
    val provenance: String? = null,
    val note: String? = null,
    /** Drawn above the title. Part of the group, so a television gains no focus stop. */
    val lead: InfoLine.Statement? = null,
)

internal data class InfoPageContent(val page: InfoPage, val groups: List<InfoGroup>)

internal data class InfoStripItem(val text: String, val status: InfoStatus? = null, val emphasis: String? = null, val droppable: Boolean = false)

internal data class PlaybackInfo(
    val title: String,
    val state: InfoStatus,
    val method: InfoStatus,
    /** One sentence; null when there is no reason to give. */
    val reason: String?,
    /** Overview first, then every topic page that has a reading, in contract order. */
    val pages: List<InfoPageContent>,
    val strip: List<InfoStripItem>,
    val dataAvailability: List<kotlin.Pair<String, String>>,
    /** Every reading, including those whose home is another page, for Share report. */
    val report: String,
) {
    val topics: List<InfoPage> get() = pages.map { it.page }
    fun page(page: InfoPage): InfoPageContent? = pages.firstOrNull { it.page == page }
}

internal fun buildPlaybackInfo(details: PlaybackInfoDetails): PlaybackInfo {
    val rows = playbackInfoRows(details)
    val byId = rows.associateBy { it.id }
    fun v(id: String) = byId[id]?.value
    fun n(id: String) = byId[id]?.note
    val kind = details.kind

    val picture = pictureComparison(details)
    val audio = audioComparison(details)

    val pages = mutableListOf<InfoPageContent>()
    val availability = dataAvailability(details)

    // Picture.
    val pictureGroups = buildList {
        picture?.let { add(it.group) }
        listOfNotNull(
            v("decode_resolution")?.let { InfoLine.Pair("Display size", it, fields = listOf("decode_resolution")) },
            v("dynamic_range")?.let { InfoLine.Pair("Rendered as", it, n("dynamic_range"), fields = listOf("dynamic_range")) },
        ).takeIf { it.isNotEmpty() }?.let { add(InfoGroup("Player", it)) }
        val dolby = buildList {
            v("enhancement")?.let { add(InfoLine.Pair("Enhancement", it, n("enhancement"), fields = listOf("enhancement"))) }
            addAll(subRows("dv_metadata", byId["dv_metadata"]))
            addAll(subRows("display_target", byId["display_target"]))
        }
        if (dolby.isNotEmpty()) add(InfoGroup("Dolby Vision", dolby))
        subRows("hdr10plus_metadata", byId["hdr10plus_metadata"]).takeIf { it.isNotEmpty() }?.let { add(InfoGroup("HDR10+", it)) }
        val shapeRows = listOf("source_pixel_aspect", "source_display_aspect", "stream_pixel_aspect")
        val square = listOfNotNull(v("source_pixel_aspect"), v("stream_pixel_aspect")).all { it == "1:1" }
        val shape = buildList {
            if (!square) shapeRows.forEach { id -> v(id)?.let { add(InfoLine.Pair(byId.getValue(id).label, it, fields = listOf(id))) } }
            v("aspect_comparison")?.let { add(InfoLine.Statement(it, InfoStatus("Warning", InfoGlyph.Warning, InfoTone.Warn), listOf("aspect_comparison"))) }
        }
        if (shape.isNotEmpty()) add(InfoGroup("Shape", shape))
    }

    // Audio and subtitles.
    val audioGroups = buildList {
        audio?.group?.let { add(it) }
        listOfNotNull(
            v("decode_audio")?.let { InfoLine.Pair("Selected track", it, fields = listOf("decode_audio")) },
            v("device_audio")?.let {
                InfoLine.Pair("Output route", it, listOfNotNull("Reported by the device", n("device_audio")).joinToString("\n"), fields = listOf("device_audio"))
            },
        ).takeIf { it.isNotEmpty() }?.let { add(InfoGroup("Player", it)) }
        listOfNotNull(
            v("subtitles")?.let { InfoLine.Pair("Track", it, fields = listOf("subtitles")) },
            n("subtitles")?.takeIf { v("subtitles") != null && v("subtitles") != "Off" }?.let { InfoLine.Pair("Shown by", it) },
        ).takeIf { it.isNotEmpty() }?.let { add(InfoGroup("Subtitles", it)) }
    }

    // Playback health.
    val buffering = details.phase == InfoPhase.Buffering
    val serverState = serverJobState(details)
    val healthGroups = buildList {
        listOfNotNull(
            v("client_loaded")?.let {
                InfoLine.Pair("Device buffer", it, "Media ahead of the playhead",
                    status = if (buffering) InfoStatus("Buffering", InfoGlyph.Warning, InfoTone.Warn) else null, fields = listOf("client_loaded"))
            },
            v("stalls")?.let { InfoLine.Pair("Buffering interruptions", it, fields = listOf("stalls")) },
            v("frames")?.let { InfoLine.Pair("Dropped frames", it, fields = listOf("frames")) },
            v("started_in")?.let { InfoLine.Pair("Started in", it, fields = listOf("started_in")) },
        ).takeIf { it.isNotEmpty() }?.let { add(InfoGroup("Player", it)) }
        listOfNotNull(
            v("observed_rate")?.let { InfoLine.Pair("Download rate", it, "Player estimate", fields = listOf("observed_rate")) },
            v("stream_rate")?.let { InfoLine.Pair("Stream bitrate", it, fields = listOf("stream_rate")) },
        ).takeIf { it.isNotEmpty() }?.let { add(InfoGroup("Network", it)) }
        listOfNotNull(
            v("status")?.let { InfoLine.Pair("State", it, n("status"), status = serverState, fields = listOf("status", "held", "hold_reason")) },
            v("server_ready")?.let { InfoLine.Pair("Ready on server", it, fields = listOf("server_ready", "ready_state")) },
            v("encoder")?.let { InfoLine.Pair("Encoder", it, fields = listOf("encoder")) },
            v("encode_speed")?.let { InfoLine.Pair("Encode speed", it, n("encode_speed"), fields = listOf("encode_speed")) },
        ).takeIf { it.isNotEmpty() }?.let { add(InfoGroup("Server", it)) }
        // The finding opens the page, above the first group (amendment §1).
        v("finding")?.takeIf { isNotEmpty() }?.let {
            set(0, first().copy(lead = InfoLine.Statement(it, InfoStatus("Warning", InfoGlyph.Warning, InfoTone.Warn), listOf("finding"), n("finding"))))
        }
    }

    // Live TV.
    val liveGroups = buildList {
        v("live_edge")?.let {
            add(InfoGroup("Live edge", listOf(InfoLine.Pair("Behind the live edge", it, "To the newest media; broadcast delay is unknown", fields = listOf("live_edge")))))
        }
        listOfNotNull(
            v("reception_strength")?.let { InfoLine.Pair("Signal strength", it, fields = listOf("reception_strength")) },
            v("reception_quality")?.let { InfoLine.Pair("Signal quality", it, fields = listOf("reception_quality")) },
            v("reception_symbol_quality")?.let { InfoLine.Pair("Symbol quality", it, fields = listOf("reception_symbol_quality")) },
        ).takeIf { it.isNotEmpty() }?.let { add(InfoGroup("Reception", it)) }
    }

    // Diagnostics: every other reading, by group; Data availability last.
    val diagnosticsGroups = buildList {
        DiagnosticsGroups.filter { it != "Data availability" }.forEach { group ->
            val lines = rows.filter { it.field.home == InfoPage.Diagnostics && it.field.group == group && it.field.foldsInto == null }
                .mapNotNull { row -> row.value?.let { InfoLine.Pair(row.label, it, row.note, fields = listOf(row.id)) } }
            if (lines.isNotEmpty()) add(InfoGroup(group, lines))
        }
        if (availability.isNotEmpty()) {
            add(InfoGroup("Data availability", availability.map { (label, why) -> InfoLine.Pair(label, why) }))
        }
    }

    // Overview topic rows (design §2.1), each opening a page that has a reading.
    val topicRows = buildList {
        if (pictureGroups.isNotEmpty() || details.phase == InfoPhase.Starting) {
            val reading = listOfNotNull(v("decode_resolution"), v("dynamic_range")).joinToString(" · ").ifEmpty { null }
            add(
                InfoLine.Topic(
                    InfoPage.Picture, "Player picture",
                    // The one sanctioned placeholder: Player picture while starting (§2.7, §4).
                    reading = reading ?: if (details.phase == InfoPhase.Starting) "Not reported" else null,
                    second = picture?.summary, secondTone = if (picture?.summaryChanged == true) InfoTone.Changed else InfoTone.Info,
                    previous = picture?.sourceSummary.takeIf { picture?.summaryChanged == true },
                    fields = listOf("decode_resolution", "dynamic_range", "source_resolution", "stream_frame"),
                ),
            )
        }
        val audioReading = audio?.reading ?: v("decode_audio")
        if (audioReading != null) {
            add(
                InfoLine.Topic(
                    InfoPage.Audio, "Audio", audioReading,
                    second = audio?.change, secondTone = InfoTone.Changed, previous = audio?.sourceSummary.takeIf { audio?.change != null },
                    fields = listOf("decode_audio", "source_audio", "delivered_audio"),
                ),
            )
        }
        v("subtitles")?.let { add(InfoLine.Topic(InfoPage.Audio, "Subtitles", it, fields = listOf("subtitles"))) }
        if (kind != SessionKind.Offline && healthGroups.isNotEmpty()) {
            val reading = listOfNotNull(
                v("client_loaded")?.let { "$it buffered" },
                v("stalls")?.let { if (it == "1") "1 interruption" else "$it interruptions" },
            ).joinToString(" · ").ifEmpty { null }
            add(
                InfoLine.Topic(
                    InfoPage.Health, "Playback health", reading,
                    status = if (buffering) InfoStatus("Buffering", InfoGlyph.Warning, InfoTone.Warn) else null,
                    finding = v("finding")?.let { FrameDropReading.SENTENCE },
                    findingSpace = FrameDropReading.SENTENCE.takeIf { "finding" in byId },
                    fields = listOf("client_loaded", "stalls", "finding"),
                ),
            )
        }
        if (kind == SessionKind.LiveTv && liveGroups.isNotEmpty()) {
            val reading = listOfNotNull(
                v("live_edge")?.let { "$it behind live" },
                v("reception_quality")?.let { "Signal quality $it" },
            ).joinToString(" · ").ifEmpty { null }
            add(InfoLine.Topic(InfoPage.Live, "Live edge and reception", reading, fields = listOf("live_edge", "reception_quality")))
        }
        add(InfoLine.Topic(InfoPage.Diagnostics, "Diagnostics"))
    }

    val method = InfoMethod.of(details)
    pages += InfoPageContent(InfoPage.Overview, listOf(InfoGroup(null, topicRows)))
    if (pictureGroups.isNotEmpty()) pages += InfoPageContent(InfoPage.Picture, pictureGroups)
    if (audioGroups.isNotEmpty()) pages += InfoPageContent(InfoPage.Audio, audioGroups)
    if (kind != SessionKind.Offline && healthGroups.isNotEmpty()) pages += InfoPageContent(InfoPage.Health, healthGroups)
    if (kind == SessionKind.LiveTv && liveGroups.isNotEmpty()) pages += InfoPageContent(InfoPage.Live, liveGroups)
    // Diagnostics too: with no reading and nothing missing, it is absent.
    if (diagnosticsGroups.isNotEmpty()) pages += InfoPageContent(InfoPage.Diagnostics, diagnosticsGroups)
    // Nothing links to an empty page (§4): a topic whose page is absent, such
    // as Player picture while starting, is drawn but opens nothing.
    val present = pages.map { it.page }.toSet()
    pages[0] = pages[0].copy(
        groups = pages[0].groups.map { group ->
            group.copy(lines = group.lines.map { line -> if (line is InfoLine.Topic && line.page !in present) line.copy(opens = false) else line })
        },
    )

    val strip = buildList {
        add(InfoStripItem(method.label, methodStatus(method)))
        listOfNotNull(v("decode_resolution"), v("dynamic_range")).joinToString(" · ").ifEmpty { null }?.let { add(InfoStripItem(it)) }
        v("client_loaded")?.let { add(InfoStripItem("Buffer", emphasis = it)) }
        (audio?.reading ?: v("delivered_audio") ?: v("decode_audio"))?.let { add(InfoStripItem(it, droppable = true)) }
        v("observed_rate")?.let { add(InfoStripItem(it, droppable = true)) }
    }

    // A line names only the fields that apply to this session kind.
    val applicable = byId.keys
    fun InfoLine.applicableFields(): InfoLine {
        val kept = fields.filter { it in applicable || it !in PlaybackInfoFieldsById }
        if (kept == fields) return this
        return when (this) {
            is InfoLine.Topic -> copy(fields = kept)
            is InfoLine.Pair -> copy(fields = kept)
            is InfoLine.Compare -> copy(fields = kept)
            is InfoLine.Statement -> copy(fields = kept)
        }
    }
    return PlaybackInfo(
        title = details.title,
        state = phaseStatus(details),
        method = methodStatus(method),
        reason = v("reason"),
        pages = pages.map { page ->
            page.copy(groups = page.groups.map { group -> group.copy(lines = group.lines.map { it.applicableFields() }) })
        },
        strip = strip,
        dataAvailability = availability,
        report = playbackInfoReport(details, rows, availability),
    )
}

/** The Overview header's state: a glyph and a word, with elapsed time while starting. */
internal fun phaseStatus(details: PlaybackInfoDetails): InfoStatus = when (details.phase) {
    InfoPhase.Starting -> InfoStatus(
        details.startingElapsedMs?.takeIf { it >= 1_000 }?.let { "Starting · ${it / 1_000} s" } ?: "Starting",
        InfoGlyph.Clock, InfoTone.Warn,
    )
    InfoPhase.Playing -> InfoStatus("Playing", InfoGlyph.Play, InfoTone.Ok)
    InfoPhase.Paused -> InfoStatus("Paused", InfoGlyph.Pause, InfoTone.Muted)
    InfoPhase.Buffering -> InfoStatus("Buffering", InfoGlyph.Warning, InfoTone.Warn)
    InfoPhase.Ended -> InfoStatus("Ended", InfoGlyph.Check, InfoTone.Muted)
    InfoPhase.Failed -> InfoStatus("Failed", InfoGlyph.Error, InfoTone.Bad)
}

/** The badge's glyph and colour role for each method word (design §3.1: ok, info, info, ok), as [tv.plurx.app.ui.PlaybackMethodBadge] draws them. */
internal fun methodStatus(method: InfoMethod): InfoStatus = when (method) {
    InfoMethod.DirectPlay -> InfoStatus(method.label, InfoGlyph.Check, InfoTone.Ok)
    InfoMethod.DirectStream -> InfoStatus(method.label, InfoGlyph.Swap, InfoTone.Info)
    InfoMethod.Transcode -> InfoStatus(method.label, InfoGlyph.Info, InfoTone.Info)
    InfoMethod.Offline -> InfoStatus(method.label, InfoGlyph.Download, InfoTone.Ok)
}

/**
 * The method's one sentence. A transcode gives the server's reasons and
 * nothing else; the other methods describe themselves, never a cause.
 */
internal fun methodReason(details: PlaybackInfoDetails): String? {
    val reasons = details.reasons.map { it.trim().trimEnd('.') }.filter { it.isNotEmpty() }.distinct()
    if (reasons.isNotEmpty()) return reasons.joinToString("; ").replaceFirstChar { it.uppercase() } + "."
    return when (details.kind) {
        SessionKind.DirectPlay -> "The original file is sent as stored."
        SessionKind.DirectStream -> "The file is repackaged for this player; the picture is not re-encoded."
        SessionKind.Offline -> "Playing the copy saved on this device. No server or network is involved."
        SessionKind.LiveTv -> if (details.liveCopiesBothTracks) "The channel is repackaged for this player; nothing is re-encoded." else null
        SessionKind.Transcode, SessionKind.CachedTranscode -> null
    }
}

/** The server's state in the suite's job words (reference §5). */
private fun serverProducerCompleted(details: PlaybackInfoDetails): Boolean =
    when (details.sessionStatus?.producer_state?.lowercase(Locale.US)) {
        "complete", "vod" -> true
        else -> false
    }

internal fun serverJobState(details: PlaybackInfoDetails): InfoStatus? {
    if (details.kind == SessionKind.LiveTv) {
        // The server's four phases (`session_phase_name`, live_tv.rs), read
        // as Apple and the web read them; any other word draws no row.
        return when (details.liveServerState?.lowercase(Locale.US)) {
            "starting" -> InfoStatus("Queued", InfoGlyph.Clock, InfoTone.Muted)
            "active" -> InfoStatus("Running", InfoGlyph.Play, InfoTone.Ok)
            "provisional" -> InfoStatus("Running", InfoGlyph.Play, InfoTone.Ok, note = "Plan not yet confirmed")
            "failed" -> InfoStatus("Failed", InfoGlyph.Error, InfoTone.Bad)
            else -> null
        }
    }
    val status = details.sessionStatus ?: return null
    val state = status.producer_state?.lowercase(Locale.US)
    return when {
        state == "failed" -> InfoStatus("Failed", InfoGlyph.Error, InfoTone.Bad)
        serverProducerCompleted(details) -> InfoStatus("Completed", InfoGlyph.Check, InfoTone.Ok)
        state == "waiting" -> InfoStatus("Queued", InfoGlyph.Clock, InfoTone.Muted)
        state == "held" || status.suspended == true -> InfoStatus(
            listOfNotNull("Paused", status.hold_reason?.takeIf { it.isNotBlank() }).joinToString(" · "),
            InfoGlyph.Pause, InfoTone.Warn,
        )
        state == "running" || state == "producing" -> InfoStatus("Running", InfoGlyph.Play, InfoTone.Ok)
        else -> null
    }
}

// ---------------------------------------------------------------------------
// Comparisons (design §2.2 and §2.3; docs/API.md §9.7).

internal data class PictureComparison(
    val group: InfoGroup,
    val summary: String?,
    val summaryChanged: Boolean,
    val sourceSummary: String?,
)

internal data class AudioComparison(
    val group: InfoGroup?,
    val reading: String?,
    val change: String?,
    val sourceSummary: String?,
)

/** "Sent" when the server sampled any value; "Planned" when everything is its plan. */
private fun sentHeading(sent: SentStream): String = if (sent.sampled) "Sent" else "Planned"

private fun provenance(sent: SentStream): String =
    if (sent.sampled) "Sent: reported by the server for this session" else "Planned: the server's plan; no sample yet"

private val FileKinds = setOf(SessionKind.DirectPlay, SessionKind.Offline)

internal fun pictureComparison(details: PlaybackInfoDetails): PictureComparison? {
    val source = details.source
    val sent = details.sentStream
    // Only a range the client was given: an unprobed file is not assumed SDR.
    val sourceRange = source?.range
    // The file's HDR10+ is only worth spelling once the sent side can answer
    // whether it survived; without that the source column reads as it always did.
    val sentPlus = sent?.video?.hdr10plus?.value?.let(tv.plurx.app.data.Hdr10PlusDelivery::normalized)
    val sourceSpelled = if (sentPlus != null && source?.hdr10plus == true && sourceRange == "hdr10") {
        tv.plurx.app.data.Hdr10PlusDelivery.HDR10_PLUS
    } else sourceRange
    val sourceCells = mapOf(
        "Resolution" to source?.let { resolution(it.width, it.height) },
        "Range" to sourceSpelled?.let { rangeLabel(it, source?.dolbyVisionProfile) },
        "Codec" to sourceCodecLabel(source),
        "Bitrate" to source?.bitrateBps?.takeIf { it > 0 }?.let(::formatBitrate),
        "Frame rate" to source?.frameRate?.let(::formatFrameRate),
        "Container" to source?.container?.let(::containerLabel),
    )
    val fields = mapOf(
        "Resolution" to listOf("source_resolution", "stream_frame", "frame_comparison"),
        "Range" to listOf("dynamic_range"),
        "Codec" to listOf("source_video", "stream_format"),
        "Bitrate" to listOf("source_bitrate"),
        "Frame rate" to emptyList(),
        "Container" to listOf("container"),
    )
    // The level is drawn beside the source's profile only, and never compared:
    // the sent side reports none, so its absence there is not a change.
    val rangeWithoutLevel = sourceCells["Range"]
    val shownSourceCells = sourceCells + ("Range" to rangeWithoutLevel?.let {
        it + dolbyVisionLevelSuffix(sourceRange, source?.dolbyVisionProfile, source?.dolbyVisionLevel)
    })
    if (details.kind in FileKinds || sent?.sendsFileUnchanged == true) {
        val lines = shownSourceCells.mapNotNull { (label, value) -> value?.let { InfoLine.Pair(label, it, fields = fields.getValue(label)) } }
        if (lines.isEmpty()) return null
        val verified = details.kind == SessionKind.DirectPlay && sent?.sendsFileUnchanged == true
        return PictureComparison(
            InfoGroup(null, lines, columns = listOf("File, sent unchanged")),
            summary = if (verified) "Original quality" else null,
            summaryChanged = false,
            sourceSummary = null,
        )
    }
    val video = sent?.video
    // A copy carries the file's values except those it reports itself; a video
    // copy can still change its signalling (Dolby Vision stripped to its HDR10
    // base, Profile 7 to 8.1), so its own planned range and profile win.
    val copy = video?.copies == true
    val sentProfile = video?.dolbyVisionProfile?.value?.toInt()
    fun sentOrSource(own: String?, sourceValue: String?): String? = own ?: if (copy) sourceValue else null
    val sentCells: Map<String, String?> = if (sent == null) emptyMap() else mapOf(
        "Resolution" to sentOrSource(video?.let { resolution(it.width?.value, it.height?.value) }, sourceCells["Resolution"]),
        "Range" to sentOrSource(
            video?.dynamicRange?.value?.let { rangeLabel(tv.plurx.app.data.Hdr10PlusDelivery.grade(it, sentPlus) ?: it, sentProfile) },
            sourceCells["Range"],
        ),
        "Codec" to sentOrSource(video?.let { sentCodecLabel(it.codec?.value, it.profile?.value) }, sourceCells["Codec"]),
        "Bitrate" to sentOrSource(video?.bitrateBps?.value?.let(::formatBitrate), sourceCells["Bitrate"]),
        "Frame rate" to sentOrSource(video?.frameRate?.value?.perSecond?.let(::formatFrameRate), sourceCells["Frame rate"]),
        "Container" to listOfNotNull(sent.packaging?.value?.let(::packagingLabel), sent.container?.value?.let(::containerLabel))
            .distinct().joinToString(" · ").ifEmpty { null },
    )
    val lines = sourceCells.keys.mapNotNull { label ->
        val left = sourceCells[label]
        val right = sentCells[label]
        if (left == null && right == null) null
        else InfoLine.Compare(label, shownSourceCells[label], right, changed = left != null && right != null && !sameValue(left, right), fields = fields.getValue(label))
    }
    if (lines.isEmpty()) return null
    val columns = if (sent != null) listOf("Source", sentHeading(sent)) else listOf("Source")
    val sourceShort = shortPicture(source?.height, source?.width, sourceSpelled, source?.dolbyVisionProfile)
    val sentShort = if (sent == null) null else shortPicture(
        video?.height?.value ?: if (copy) source?.height else null,
        video?.width?.value ?: if (copy) source?.width else null,
        video?.dynamicRange?.value?.let { tv.plurx.app.data.Hdr10PlusDelivery.grade(it, sentPlus) }
            ?: if (copy) tv.plurx.app.data.Hdr10PlusDelivery.grade(sourceRange, sentPlus) else null,
        if (video?.dynamicRange != null) sentProfile else if (copy) source?.dolbyVisionProfile else null,
    )
    val changed = sourceShort != null && sentShort != null && !sameValue(sourceShort, sentShort)
    val summary = when {
        changed -> "$sourceShort → $sentShort"
        sent != null && copy && lines.none { it.changed && it.label != "Container" } -> "Original quality"
        else -> null
    }
    return PictureComparison(
        InfoGroup(null, lines, columns = columns, provenance = sent?.let(::provenance)),
        summary = summary,
        summaryChanged = changed,
        sourceSummary = sourceShort,
    )
}

internal fun audioComparison(details: PlaybackInfoDetails): AudioComparison? {
    val track = details.sourceAudio
    // A description of another audio track than the one selected is not this one's.
    val sentAudio = details.sentStream?.audio?.takeIf { audio ->
        audio.sourceIndex == null || track?.index == null || audio.sourceIndex.value == track.index
    }
    val sourceCells = linkedMapOf(
        "Codec" to track?.codec?.let(::codecName),
        "Channels" to track?.channels?.takeIf { it > 0 }?.let(::channelsLabel),
        "Bitrate" to track?.bitrateBps?.takeIf { it > 0 }?.let(::formatBitrate),
        "Language" to track?.language?.let { languageName(it) ?: it },
        "Object audio" to objectAudioMark(track?.objectAudio)?.second,
    )
    val sourceSummary = listOfNotNull(sourceCells["Codec"], sourceCells["Channels"]).joinToString(" ").ifEmpty { null }
    if (details.kind in FileKinds || details.sentStream?.sendsFileUnchanged == true) {
        val lines = sourceCells.mapNotNull { (label, value) -> value?.let { InfoLine.Pair(label, it, fields = listOf("source_audio")) } }
        val reading = listOfNotNull(sourceCells["Language"], sourceSummary).joinToString(" · ").ifEmpty { null }
        return AudioComparison(
            lines.takeIf { it.isNotEmpty() }?.let { InfoGroup(null, it, columns = listOf("File, sent unchanged")) },
            reading = reading, change = null, sourceSummary = null,
        )
    }
    // A copy that names another codec is a different track of the same program
    // sent in place of the selected one: its own values, not the source's.
    val copy = sentAudio?.copies == true && sentAudio.codec?.value?.let { track?.codec == null || sameValue(codecName(it), codecName(track.codec)) } != false
    fun sentOrSource(own: String?, sourceValue: String?): String? = own ?: if (copy) sourceValue else null
    val sentCells = if (sentAudio == null) emptyMap() else mapOf(
        "Codec" to sentOrSource(sentAudio.codec?.value?.let(::codecName), sourceCells["Codec"]),
        "Channels" to sentOrSource(sentAudio.channels?.value?.toInt()?.let(::channelsLabel), sourceCells["Channels"]),
        "Bitrate" to sentOrSource(sentAudio.bitrateBps?.value?.let(::formatBitrate), sourceCells["Bitrate"]),
        "Language" to (sentAudio.language?.value?.let { languageName(it) ?: it } ?: sourceCells["Language"]),
        // A copy that says nothing about objects is no answer; an encode carries none, and another track says so itself.
        "Object audio" to (objectAudioMark(sentAudio.objectAudio?.value)?.second
            ?: "Not carried".takeIf { !copy && sourceCells["Object audio"] != null }),
    )
    val lines = sourceCells.keys.mapNotNull { label ->
        val left = sourceCells[label]
        val right = sentCells[label]
        if (left == null && right == null) null
        else InfoLine.Compare(label, left, right, changed = left != null && right != null && !sameValue(left, right), fields = listOf("source_audio", "delivered_audio"))
    }
    val sent = details.sentStream
    val heading = when {
        sent == null || sentAudio == null -> null
        copy -> "Original track"
        else -> sentHeading(sent)
    }
    val group = lines.takeIf { it.isNotEmpty() }?.let {
        InfoGroup(
            null, it,
            columns = listOfNotNull("Source", heading),
            provenance = if (sentAudio != null && !copy) provenance(sent) else null,
            note = details.deliveredAudio?.reason,
        )
    }
    val sentSummary = listOfNotNull(sentCells["Codec"], sentCells["Channels"]).joinToString(" ").ifEmpty { null }
    // The row shows what is sent (§2.1). Without a description of the sent
    // track: what the player reports was delivered, then what it decodes;
    // never the source track standing in for it.
    val reading = sentSummary?.let { listOfNotNull(sentCells["Language"], it).joinToString(" · ") }
        ?: details.deliveredAudio?.takeIf { it.kind in DeliveredKinds }?.summary ?: details.playerAudio
    // A change compares only what both sides report: "5.1 → AAC" compares
    // nothing (a channel count against a codec).
    val shared = listOf("Codec", "Channels").filter { sourceCells[it] != null && sentCells[it] != null }
    val from = shared.joinToString(" ") { sourceCells.getValue(it)!! }.ifEmpty { null }
    val to = shared.joinToString(" ") { sentCells.getValue(it)!! }.ifEmpty { null }
    val change = if (from != null && to != null && !sameValue(from, to)) "$from → $to" else null
    if (group == null && reading == null) return null
    return AudioComparison(group, reading, change, from)
}

/** Delivered-audio kinds that name what is sent; any other reads "Unavailable" and is no reading. */
private val DeliveredKinds = setOf("copy", "encode", "none")

/** One spelling of a value, for comparison: case and punctuation do not make a change. */
private fun sameValue(a: String, b: String): Boolean =
    a.lowercase(Locale.US).filter { it.isLetterOrDigit() } == b.lowercase(Locale.US).filter { it.isLetterOrDigit() }

// ---------------------------------------------------------------------------
// Data availability (design §2.6 and §2.7).

internal fun dataAvailability(details: PlaybackInfoDetails): List<kotlin.Pair<String, String>> = buildList {
    val kind = details.kind
    details.sentStreamGap?.let { add("Sent stream" to it) }
    // A copy or encode with no description of what is sent explains its
    // missing Sent column, once its status has answered without one or
    // failed; before that it is pending, not missing (§2.7).
    if (details.sentStreamGap == null && details.sentStream == null && kind !in FileKinds && details.sentStreamAnswered) {
        add("Sent stream" to "Not reported by the server for this session")
    }
    if (details.statusFailed) add("Server status" to "The last request failed")
    // Only after a switch: without one these readings do not exist at all, and
    // while its window is still open they are pending, not missing (§2.7).
    details.preparedSwitch?.takeIf { it.settled }?.let { switch ->
        listOf("switch_frames" to switch.frames, "switch_audio" to switch.audio, "switch_visible_in" to switch.visibleIn)
            .map { (id, value) -> PlaybackInfoFieldsById.getValue(id) to value }
            .filter { (field, value) -> value == null && kind in field.appliesTo }
            .forEach { (field, _) -> add(field.label to "Not measured at this switch") }
    }
    if (kind == SessionKind.Transcode && methodReason(details) == null) add("Reason" to "The server gave none")
    if (kind == SessionKind.LiveTv) {
        val live = details.live
        if (live?.signalStrength == null && live?.signalQuality == null && live?.symbolQuality == null) {
            add("Reception" to "This tuner reports no signal data")
        }
        if (details.stalls == null) add("Buffering interruptions" to "Not counted by the Live TV player")
    }
    // Readings the contract lists for this kind that no Android player exposes;
    // never one a page already draws under the same name (the file's and the
    // sent frame rate), and F+ curves only for a Dolby Vision source.
    val drawnOnPicture = pictureComparison(details)?.group?.lines.orEmpty().mapNotNull { line ->
        when (line) {
            is InfoLine.Compare -> line.label
            is InfoLine.Pair -> line.label
            else -> null
        }
    }.toSet()
    PlaybackInfoFields.filter { !it.onAndroid && kind in it.appliesTo && it.home != InfoPage.Diagnostics }
        .filter { it.label !in drawnOnPicture }
        .filter { it.id != "dv_refit" || details.source?.range?.startsWith("dolby") == true }
        .forEach { add(it.label to "Not exposed by this player") }
}

// ---------------------------------------------------------------------------
// Share report: every reading, including those whose home is another page. It
// never names what is playing, because a report is sent to other people: no
// title, and no File row, whose value is the library file's name.

/** The report's first line and the share sheet's subject. */
internal const val PLAYBACK_INFO_REPORT_HEADING = "Playback info"

private val REPORT_WITHHELD = setOf("source_file")

/**
 * The server titles a downloaded subtitle "OpenSubtitles · <release name>", and
 * a release name says which film it is. The panel shows it; a report must not.
 */
private fun reportedSubtitle(value: String): String =
    if ("OpenSubtitles · " in value) value.substringBefore("OpenSubtitles · ") + "OpenSubtitles" else value

internal fun playbackInfoReport(
    details: PlaybackInfoDetails,
    rows: List<InfoRow>,
    availability: List<kotlin.Pair<String, String>>,
): String = buildString {
    appendLine(PLAYBACK_INFO_REPORT_HEADING)
    InfoPage.entries.forEach { page ->
        val pageRows = rows.filter { it.field.home == page && it.value != null && it.id !in REPORT_WITHHELD }
        if (pageRows.isEmpty()) return@forEach
        appendLine()
        appendLine(page.label)
        pageRows.forEach { row ->
            // One line a row: the surface history is drawn on several.
            val text = when (row.id) {
                "surface_history" -> details.surfaceHistoryRecord ?: row.value
                "subtitles" -> row.value?.let(::reportedSubtitle)
                else -> row.value
            }
            append(row.label).append(": ").append(text?.replace("\n", "  |  "))
            row.note?.let { append(" (").append(it.replace('\n', ' ')).append(')') }
            appendLine()
        }
    }
    details.sentStream?.let { sent ->
        appendLine()
        appendLine("Sent stream (${if (sent.sampled) "sampled" else "planned"})")
        sent.packaging?.let { appendLine("Packaging: ${it.value}") }
        sent.container?.let { appendLine("Container: ${it.value}") }
        sent.video?.let { video ->
            appendLine(listOfNotNull(
                video.action?.value?.let { "Video $it" },
                video.codec?.value, video.profile?.value,
                resolution(video.width?.value, video.height?.value),
                video.dynamicRange?.value, video.dolbyVisionProfile?.value?.let { "Dolby Vision profile $it" },
                video.bitrateBps?.value?.let(::formatBitrate),
                video.frameRate?.value?.perSecond?.let(::formatFrameRate),
            ).joinToString(" · "))
        }
        sent.audio?.let { audio ->
            appendLine(listOfNotNull(
                audio.action?.value?.let { "Audio $it" },
                audio.codec?.value, audio.channels?.value?.let { "$it ch" },
                audio.bitrateBps?.value?.let(::formatBitrate), audio.language?.value,
            ).joinToString(" · "))
        }
    }
    if (availability.isNotEmpty()) {
        appendLine()
        appendLine("Data availability")
        availability.forEach { (label, why) -> appendLine("$label: $why") }
    }
}.trimEnd()

// ---------------------------------------------------------------------------
// Formats (contract `formats`).

internal fun formatSeconds(seconds: Double): String = String.format(Locale.US, "%.1f s", seconds.coerceAtLeast(0.0))

internal fun formatBytes(bytes: Long): String {
    val value = bytes.coerceAtLeast(0)
    return when {
        value >= 1_000_000_000 -> String.format(Locale.US, "%.1f GB", value / 1_000_000_000.0)
        value >= 1_000_000 -> String.format(Locale.US, "%.1f MB", value / 1_000_000.0)
        value >= 1_000 -> String.format(Locale.US, "%.1f KB", value / 1_000.0)
        else -> "$value B"
    }
}

internal fun formatFrameRate(perSecond: Double): String = String.format(Locale.US, "%.3f fps", perSecond)
    .replace(Regex("\\.?0+ fps$"), " fps")

private fun resolution(width: Long?, height: Long?): String? =
    if (width != null && height != null && width > 0 && height > 0) "$width×$height" else null

/** "4K", "1080p": the short size a viewer names a picture by. */
internal fun shortSize(height: Long?, width: Long?): String? = when {
    height == null || height <= 0 -> null
    (width ?: 0) >= 3_800 || height >= 2_100 -> "4K"
    else -> "${height}p"
}

private fun shortPicture(height: Long?, width: Long?, range: String?, dvProfile: Int?): String? {
    val size = shortSize(height, width)
    val rangeText = range?.takeIf { it != "sdr" }?.let { rangeLabel(it, dvProfile) }
    return listOfNotNull(size, rangeText).joinToString(" ").ifEmpty { null }
}

internal fun rangeLabel(range: String, dolbyVisionProfile: Int?): String =
    dynamicRangeLabel(range) + if (range == "dolby_vision" && dolbyVisionProfile != null) " $dolbyVisionProfile" else ""

/** " · level 6" after a Dolby Vision profile; empty when the file supplies no profile or level. */
private fun dolbyVisionLevelSuffix(range: String?, profile: Int?, level: Int?): String =
    if (range == "dolby_vision" && profile != null && level != null && level > 0) " · level $level" else ""

/** ffmpeg and library codec names as a viewer reads them. */
internal fun codecName(codec: String): String = when (codec.lowercase(Locale.US)) {
    "hevc", "h265" -> "HEVC"
    "h264", "avc", "avc1" -> "H.264"
    "av1" -> "AV1"
    "vp9" -> "VP9"
    "mpeg2video" -> "MPEG-2"
    "eac3" -> "E-AC-3"
    "ac3" -> "AC-3"
    "aac" -> "AAC"
    "truehd" -> "TrueHD"
    "dts" -> "DTS"
    "flac" -> "FLAC"
    "opus" -> "Opus"
    "mp3" -> "MP3"
    "pcm_s16le", "pcm_s24le" -> "PCM"
    else -> codec.uppercase(Locale.US)
}

private fun profileName(profile: String): String = when (profile.lowercase(Locale.US)) {
    "main10", "main 10" -> "Main 10"
    "main" -> "Main"
    "high" -> "High"
    else -> profile
}

private fun sentCodecLabel(codec: String?, profile: String?): String? =
    listOfNotNull(codec?.let(::codecName), profile?.let(::profileName)).joinToString(" ").ifEmpty { null }

private fun sourceCodecLabel(source: SourcePicture?): String? =
    source?.let { listOfNotNull(it.codec?.let(::codecName), it.profile?.takeIf { p -> p.isNotBlank() }?.let(::profileName)).joinToString(" ") }
        ?.ifEmpty { null }

internal fun containerLabel(container: String): String = when (container.lowercase(Locale.US)) {
    "mkv", "matroska", "matroska,webm" -> "Matroska"
    "mp4", "mov,mp4,m4a,3gp,3g2,mj2", "mov" -> "MP4"
    "fmp4" -> "fMP4"
    "mpegts", "ts" -> "MPEG-TS"
    "webm" -> "WebM"
    "avi" -> "AVI"
    else -> container.uppercase(Locale.US)
}

private fun packagingLabel(packaging: String): String = when (packaging) {
    "hls" -> "HLS"
    "progressive" -> "Progressive"
    "file" -> "File"
    else -> packaging
}

internal fun channelsLabel(channels: Int): String = when (channels) {
    1 -> "Mono"
    2 -> "2.0"
    6 -> "5.1"
    8 -> "7.1"
    else -> "$channels ch"
}

private fun sourceAudioLabel(track: SourceAudioTrack?, tracks: Int): String? {
    track ?: return null
    val base = listOfNotNull(
        track.codec?.let(::codecName),
        track.channels?.takeIf { it > 0 }?.let(::channelsLabel),
        track.language?.let { languageName(it) ?: it },
        objectAudioMark(track.objectAudio)?.second?.takeUnless { track.title?.contains(it.removePrefix("Dolby "), ignoreCase = true) == true },
        track.title?.takeIf { it.isNotBlank() },
    ).distinct().joinToString(" · ").ifEmpty { return null }
    val others = tracks - 1
    return if (others > 0) "$base · +$others track${if (others == 1) "" else "s"}" else base
}

private fun serverReadyValue(status: PlaybackSessionStatus?): String? = when (status?.server_ready_state?.lowercase(Locale.US)) {
    "ready" -> status.server_ready_seconds?.let(::formatSeconds)
    "missing" -> "0.0 s"
    else -> null
}

private fun laterReadyValue(status: PlaybackSessionStatus?): String? {
    val start = status?.server_next_ready_start_ms ?: return null
    val end = status.server_next_ready_end_ms ?: return null
    return "$start–$end ms (not current runway)"
}

private fun httpWaitValue(count: Long): String = "${count.coerceAtLeast(0)} active"

private fun httpWaitNote(status: PlaybackSessionStatus?): String? = buildList {
    status?.http_wait_oldest_ms?.let { add("oldest $it ms") }
    status?.http_wait_segment?.let { add("segment $it") }
}.takeIf { it.isNotEmpty() }?.joinToString(" · ")

private fun presentationValue(phase: InfoPhase): String = when (phase) {
    InfoPhase.Playing -> "Advancing"
    InfoPhase.Buffering, InfoPhase.Starting -> "Waiting"
    else -> phase.word
}

/** A server-written row with sub-rows ("In the file: …"), one Pair each. */
private fun subRows(id: String, row: InfoRow?): List<InfoLine> {
    val note = row?.note ?: return row?.value?.let { listOf(InfoLine.Pair(row.label, it, fields = listOf(id))) }.orEmpty()
    return note.lines().filter { it.isNotBlank() }.mapIndexed { index, line ->
        val split = line.indexOf(": ")
        val fields = if (index == 0) listOf(id) else emptyList()
        if (split > 0) InfoLine.Pair(line.take(split), line.substring(split + 2), fields = fields)
        else InfoLine.Statement(line, fields = fields)
    }
}
