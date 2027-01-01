package tv.plurx.app.player

/**
 * Android's copy of the playback-info contract, `tests/playback/playback-info-fields.json`:
 * every field's page (`home`), Diagnostics group, session kinds (`applies_to`),
 * the places it may repeat (`summary`) and the reading it folds into. The
 * planned Live TV fields come last. `PlaybackInfoContractTest` compares every
 * key with the fixture, so a change there fails here until this follows.
 */
internal enum class SessionKind(val code: Char) {
    DirectPlay('D'),
    /** The contract's `remux`: the server repackages without re-encoding. */
    DirectStream('R'),
    Transcode('T'),
    CachedTranscode('C'),
    LiveTv('L'),
    Offline('O'),
    ;

    companion object {
        fun parse(codes: String): Set<SessionKind> = codes.map { code -> entries.single { it.code == code } }.toSet()
    }
}

/** The pages, in the contract's order; a surface changes container and navigation, never this. */
internal enum class InfoPage(val id: String, val label: String) {
    Overview("overview", "Overview"),
    Picture("picture", "Picture"),
    Audio("audio", "Audio and subtitles"),
    Health("health", "Playback health"),
    Live("live", "Live TV"),
    Diagnostics("diagnostics", "Diagnostics"),
}

internal enum class SummaryPlace { Overview, Strip }

/** The Diagnostics groups, in order (contract `pages[diagnostics].groups`). */
internal val DiagnosticsGroups = listOf(
    "Session", "Player", "Production", "Ready window", "Requests and delivery",
    "Surface", "Prepared switch", "Data availability",
)

internal data class InfoField(
    val id: String,
    val label: String,
    val home: InfoPage,
    val group: String?,
    val appliesTo: Set<SessionKind>,
    val summary: Set<SummaryPlace>,
    val foldsInto: String? = null,
    /** False when the contract's `available_on` leaves Android out: no Android player reads it. */
    val onAndroid: Boolean = true,
    /** One of the contract's `planned_fields`. */
    val planned: Boolean = false,
) {
    constructor(
        id: String, label: String, home: InfoPage, group: String?, appliesTo: String, summary: Set<SummaryPlace>,
        foldsInto: String? = null, onAndroid: Boolean = true, planned: Boolean = false,
    ) : this(id, label, home, group, SessionKind.parse(appliesTo), summary, foldsInto, onAndroid, planned)
}

internal val PlaybackInfoFields: List<InfoField> = listOf(
    InfoField("method", "Method", InfoPage.Overview, null, "DRTCLO", setOf(SummaryPlace.Strip)),
    InfoField("playback_mode", "Playback mode", InfoPage.Diagnostics, "Session", "DRTCL", setOf(), onAndroid = false),
    InfoField("position", "Position", InfoPage.Diagnostics, "Session", "DRTCLO", setOf()),
    InfoField("reason", "Reason", InfoPage.Overview, null, "DRTCLO", setOf()),
    InfoField("build", "Build", InfoPage.Diagnostics, "Session", "DRTCLO", setOf()),
    InfoField("transport", "Transport", InfoPage.Diagnostics, "Session", "DRTCLO", setOf()),
    InfoField("file_id", "File ID", InfoPage.Diagnostics, "Session", "DRTCO", setOf()),
    InfoField("session", "Session", InfoPage.Diagnostics, "Session", "DRTCL", setOf()),
    InfoField("switched", "Switched", InfoPage.Diagnostics, "Session", "TCL", setOf(), onAndroid = false),
    InfoField("source_video", "Original video", InfoPage.Picture, null, "DRTCLO", setOf(SummaryPlace.Overview)),
    InfoField("source_resolution", "Source frame", InfoPage.Picture, null, "DRTCLO", setOf(SummaryPlace.Overview)),
    InfoField("source_pixel_aspect", "Source pixel aspect", InfoPage.Picture, null, "DRTCLO", setOf()),
    InfoField("source_display_aspect", "Source display aspect", InfoPage.Picture, null, "DRTCLO", setOf()),
    InfoField("source_bitrate", "Source bitrate", InfoPage.Picture, null, "DRTCLO", setOf()),
    InfoField("container", "Container", InfoPage.Picture, null, "DRTCLO", setOf()),
    InfoField("source_audio", "Source audio track", InfoPage.Audio, null, "DRTCLO", setOf(SummaryPlace.Overview)),
    InfoField("source_file", "File", InfoPage.Diagnostics, "Session", "DRTC", setOf()),
    InfoField("av_offset", "AV offset", InfoPage.Diagnostics, "Player", "DRTCLO", setOf()),
    InfoField("decode_resolution", "Player display size", InfoPage.Picture, null, "DRTCLO", setOf(SummaryPlace.Overview, SummaryPlace.Strip)),
    InfoField("stream_frame", "Stream frame", InfoPage.Picture, null, "RTCL", setOf(SummaryPlace.Overview)),
    InfoField("stream_pixel_aspect", "Stream pixel aspect", InfoPage.Picture, null, "RTCL", setOf()),
    InfoField("frame_comparison", "Frame comparison", InfoPage.Picture, null, "RTCL", setOf()),
    InfoField("aspect_comparison", "Aspect comparison", InfoPage.Picture, null, "RTCL", setOf()),
    InfoField("stream_format", "Stream format", InfoPage.Picture, null, "RTCL", setOf(SummaryPlace.Overview)),
    InfoField("device_audio", "Device audio output", InfoPage.Audio, null, "DRTCLO", setOf()),
    InfoField("delivered_audio", "Delivered audio", InfoPage.Audio, null, "DRTCL", setOf(SummaryPlace.Overview, SummaryPlace.Strip)),
    InfoField("dynamic_range", "Dynamic range", InfoPage.Picture, null, "DRTCLO", setOf(SummaryPlace.Overview, SummaryPlace.Strip)),
    InfoField("enhancement", "Enhancement", InfoPage.Picture, null, "DRTC", setOf()),
    InfoField("dv_metadata", "Dolby Vision metadata", InfoPage.Picture, null, "DRTC", setOf()),
    InfoField("display_target", "Display target", InfoPage.Picture, null, "TC", setOf()),
    InfoField("hdr10plus_metadata", "HDR10+ metadata", InfoPage.Picture, null, "DRTC", setOf()),
    InfoField("dv_refit", "F+ curves", InfoPage.Picture, null, "RTC", setOf(), onAndroid = false),
    InfoField("decode_audio", "Stream audio track", InfoPage.Audio, null, "DRTCLO", setOf(SummaryPlace.Overview)),
    InfoField("frames", "Frames", InfoPage.Health, null, "DRTCL", setOf()),
    InfoField("frame_rate", "Frame rate", InfoPage.Picture, null, "DRTCL", setOf(), onAndroid = false),
    InfoField("player_state", "Player state", InfoPage.Overview, null, "DRTCLO", setOf()),
    InfoField("waiting_reason", "Waiting reason", InfoPage.Diagnostics, "Player", "DRTCLO", setOf(), onAndroid = false),
    InfoField("caption_placement", "Caption placement", InfoPage.Diagnostics, "Player", "DRTC", setOf(), onAndroid = false),
    InfoField("decoder", "Decoder", InfoPage.Diagnostics, "Player", "DRTCLO", setOf()),
    InfoField("tunnelling", "Tunnelling", InfoPage.Diagnostics, "Player", "DRTCLO", setOf()),
    InfoField("display_output", "Display output", InfoPage.Diagnostics, "Player", "DRTCLO", setOf()),
    InfoField("display_hdr", "Display HDR support", InfoPage.Diagnostics, "Player", "DRTCLO", setOf()),
    InfoField("stalls", "Buffering interruptions", InfoPage.Health, null, "DRTCL", setOf(SummaryPlace.Overview)),
    InfoField("finding", "Playback finding", InfoPage.Health, null, "DRTC", setOf(SummaryPlace.Overview)),
    InfoField("subtitles", "Subtitles", InfoPage.Audio, null, "DRTCLO", setOf(SummaryPlace.Overview)),
    InfoField("server_ready", "Ready on server", InfoPage.Health, null, "RTCL", setOf()),
    InfoField("ready_state", "Ready state", InfoPage.Health, null, "RTCL", setOf(), foldsInto = "server_ready"),
    InfoField("ready_anchor", "Ready anchor", InfoPage.Diagnostics, "Ready window", "RTCL", setOf()),
    InfoField("ready_end", "Ready end", InfoPage.Diagnostics, "Ready window", "RTCL", setOf()),
    InfoField("later_ready", "Later ready", InfoPage.Diagnostics, "Ready window", "RTCL", setOf()),
    InfoField("http_wait", "HTTP wait", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf()),
    InfoField("client_loaded", "Buffered on device", InfoPage.Health, null, "DRTCL", setOf(SummaryPlace.Overview, SummaryPlace.Strip)),
    InfoField("presentation", "Presentation", InfoPage.Diagnostics, "Player", "DRTCLO", setOf(), foldsInto = "player_state"),
    InfoField("presentation_age", "Last advance", InfoPage.Diagnostics, "Player", "DRTCLO", setOf()),
    InfoField("delivery_rate", "Server response rate", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf()),
    InfoField("delivered", "Server responses completed", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf()),
    InfoField("delivery_idle", "Delivery idle", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf()),
    InfoField("status_age", "Status sample age", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf()),
    InfoField("observed_rate", "Observed download rate", InfoPage.Health, null, "DRTCL", setOf(SummaryPlace.Strip)),
    InfoField("stream_rate", "Stream rate", InfoPage.Health, null, "DRTCL", setOf()),
    InfoField("transferred", "Transferred", InfoPage.Diagnostics, "Player", "DRTCL", setOf(), onAndroid = false),
    InfoField("requests", "Requests", InfoPage.Diagnostics, "Player", "DRTCL", setOf(), onAndroid = false),
    InfoField("started_in", "Started in", InfoPage.Health, null, "DRTCL", setOf()),
    InfoField("status", "Server state", InfoPage.Health, null, "RTCL", setOf()),
    InfoField("encoder", "Encoder", InfoPage.Health, null, "TCL", setOf()),
    InfoField("encode_speed", "Encode speed", InfoPage.Health, null, "TCL", setOf()),
    InfoField("production_actual", "Production actual", InfoPage.Diagnostics, "Production", "TL", setOf()),
    InfoField("production_target", "Production target", InfoPage.Diagnostics, "Production", "TL", setOf()),
    InfoField("producer_state", "Producer", InfoPage.Diagnostics, "Production", "TL", setOf()),
    InfoField("fetch_reserve", "Fetch reserve", InfoPage.Diagnostics, "Ready window", "RTCL", setOf()),
    InfoField("ahead_bytes", "Fetch reserve bytes", InfoPage.Diagnostics, "Ready window", "RTCL", setOf()),
    InfoField("produced", "Produced", InfoPage.Diagnostics, "Production", "TL", setOf()),
    InfoField("pacing", "Pacing", InfoPage.Diagnostics, "Production", "TL", setOf()),
    InfoField("held", "Held", InfoPage.Health, null, "RTCL", setOf(), foldsInto = "status"),
    InfoField("hold_reason", "Hold reason", InfoPage.Health, null, "RTCL", setOf(), foldsInto = "status"),
    InfoField("suspend_count", "Suspend count", InfoPage.Diagnostics, "Production", "TL", setOf()),
    InfoField("demand_window", "Demand window", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf(), onAndroid = false),
    InfoField("request_idle", "Request idle", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf()),
    InfoField("last_request", "Last request", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf()),
    InfoField("playlist", "Playlist", InfoPage.Diagnostics, "Requests and delivery", "RTCL", setOf()),
    InfoField("published_end", "Published end", InfoPage.Diagnostics, "Ready window", "RTCL", setOf()),
    InfoField("fetched_end", "Fetched end", InfoPage.Diagnostics, "Ready window", "RTCL", setOf()),
    InfoField("control", "Control", InfoPage.Diagnostics, "Session", "DRTCL", setOf()),
    InfoField("surface_kind", "Surface", InfoPage.Diagnostics, "Surface", "DRTCLO", setOf()),
    InfoField("surface_class", "Fault", InfoPage.Diagnostics, "Surface", "DRTCLO", setOf()),
    InfoField("surface_source", "Source", InfoPage.Diagnostics, "Surface", "DRTCLO", setOf()),
    InfoField("surface_ids", "Attached/intent", InfoPage.Diagnostics, "Surface", "DRTCLO", setOf()),
    InfoField("surface_history", "History", InfoPage.Diagnostics, "Surface", "DRTCLO", setOf()),
    InfoField("switch_frames", "Frames at the switch", InfoPage.Diagnostics, "Prepared switch", "DRTCL", setOf()),
    InfoField("switch_audio", "Audio at the switch", InfoPage.Diagnostics, "Prepared switch", "DRTCL", setOf()),
    InfoField("switch_visible_in", "Tap to new quality", InfoPage.Diagnostics, "Prepared switch", "DRTCL", setOf()),
    InfoField("live_edge", "Live edge", InfoPage.Live, null, "L", setOf(SummaryPlace.Overview), planned = true),
    InfoField("reception_strength", "Signal strength", InfoPage.Live, null, "L", setOf(), planned = true),
    InfoField("reception_quality", "Signal quality", InfoPage.Live, null, "L", setOf(SummaryPlace.Overview), planned = true),
    InfoField("reception_symbol_quality", "Symbol quality", InfoPage.Live, null, "L", setOf(), planned = true),
)

internal val PlaybackInfoFieldsById: Map<String, InfoField> = PlaybackInfoFields.associateBy { it.id }
