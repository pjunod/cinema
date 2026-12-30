package tv.plurx.app.livetv

import kotlinx.serialization.Serializable

/**
 * The programme guide, as the client sees it.
 *
 * Everything below the models is a pure function over a decoded guide, in the
 * same shape as [tv.plurx.app.player.PlayerInputPolicy]: a transcription the
 * JVM tests check against `tests/playback/live-tv-guide-cases.json`, never a
 * reader of that file at runtime. The web renderer and the Apple client answer
 * the same cases from the same fixture, so "what is on now" cannot mean two
 * different things on two clients.
 *
 * Wire names are snake_case verbatim, matching every other model in this
 * package; `Net.json` ignores unknown keys, so a server that grows a field
 * does not break an older build.
 */
@Serializable
data class LiveTvProgramme(
    val start: Long,
    val end: Long,
    val title: String,
    val episode_title: String? = null,
    val episode: String? = null,
    val synopsis: String? = null,
    val image_url: String? = null,
    val original_air_date: String? = null,
    /**
     * What a series rule matches on when the source supplies one. Absent for a
     * guide that carries neither an HDHomeRun `SeriesID` nor an XMLTV
     * `dd_progid`, which is why Record series also has a title mode — the
     * server decides which, and the rule says so.
     */
    val series_id: String? = null,
    /** The airing's own identifier. Diagnosis only: identity is `(channel, start)`. */
    val programme_id: String? = null,
    /**
     * XMLTV's `<new/>` marker and only that. An HDHomeRun row leaves it absent
     * rather than guessing, and "new episodes only" then falls back to the air
     * date on the server — this client never decides it.
     */
    val is_new: Boolean? = null,
    val filters: List<String> = emptyList(),
) {
    val seconds: Long get() = (end - start).coerceAtLeast(0)
}

@Serializable
data class LiveTvGuideChannel(
    val id: String,
    val guide_number: String,
    val affiliate: String? = null,
    val image_url: String? = null,
    val programmes: List<LiveTvProgramme> = emptyList(),
)

@Serializable
data class LiveTvGuideWindow(val start: Long, val end: Long)

@Serializable
data class LiveTvGuide(
    val source: String = "off",
    val freshness: String = "unavailable",
    val age_seconds: Long = 0,
    val fetched_at: Long? = null,
    val window: LiveTvGuideWindow = LiveTvGuideWindow(0, 0),
    val refresh_error: String? = null,
    val matched_channels: Int = 0,
    val lineup_channels: Int = 0,
    /**
     * When the owner's own refresh loop next intends to run, unix seconds.
     * Optional: an owner older than this contract says nothing, and the client
     * falls back to the contract's floor. Served even on an unavailable guide,
     * which still tells a client when asking again is worthwhile.
     */
    val next_refresh_at: Long? = null,
    val channels: List<LiveTvGuideChannel> = emptyList(),
) {
    /**
     * Off, empty, stale and erroring are all *rendered* states. A channel row
     * with no programme line is the degraded screen, not a failed one, and the
     * lineup and session start never consult any of this.
     */
    val hasProgrammes: Boolean get() = channels.any { it.programmes.isNotEmpty() }
}

/** What is on a channel now, what is next, and how far through we are. */
data class LiveTvAiring(
    val now: LiveTvProgramme? = null,
    val next: LiveTvProgramme? = null,
    /**
     * `null` exactly when nothing is on — a real hole in the guide is a state
     * to draw, not one to paper over with the programme that just ended.
     */
    val progress: Float? = null,
)

/** One positioned cell in the half-hour grid. */
data class LiveTvGridCell(
    val programme: LiveTvProgramme,
    val left: Float,
    val width: Float,
    val airing: Boolean,
    val clipped: Boolean,
)

data class LiveTvGridRow(
    val channel: LiveTvChannel,
    val cells: List<LiveTvGridCell>,
    /** The station's logo from the same guide the cells came from; null draws the callsign. */
    val logo: String? = null,
    /** What a row without programmes says, when it is not that the guide has none. */
    val note: String? = null,
)

data class LiveTvGridLayout(
    val rows: List<LiveTvGridRow>,
    val totalWidth: Float,
    /**
     * `null` when now falls outside the drawn window, so the red rule is
     * simply not drawn rather than clamped to an edge it does not mean.
     */
    val nowX: Float?,
)

/** Stable guide identity used by television focus; geometry and list indexes never identify a cell. */
data class LiveTvGuideFocusTarget(
    val channelId: String,
    val programmeStart: Long? = null,
    val channelHeader: Boolean = false,
)

data class LiveTvGuideFocusMove(
    val target: LiveTvGuideFocusTarget?,
    val anchorTime: Long?,
    val toolbarBoundary: Boolean = false,
)

enum class LiveTvGuideFocusDirection { Left, Right, Up, Down }

data class LiveTvChannelFilter(
    val query: String = "",
    val favoritesOnly: Boolean = false,
    val hideProtected: Boolean = false,
)

object LiveTvGuideReducer {
    const val SLOT_SECONDS: Long = 1800
    const val VISIBLE_SLOTS: Int = 8

    /**
     * How long to wait before asking for the guide again — the owner's clock,
     * not a cadence this client invented.
     *
     * A guide that names its `next_refresh_at` is asked again just after the
     * answer exists rather than just before it does, never faster than the
     * contract's floor and never slower than its ceiling — an owner whose
     * clock is skewed, or whose loop has stopped, must not park the grid for
     * hours. A guide that is `unavailable` and says nothing about when it comes
     * back is asked again sooner, because an owner with nothing to serve is
     * usually an owner about to have something.
     *
     * [fetched] is null when the read itself did not answer. That is paced as
     * `guide_poll_unavailable_s`, not as the floor: a read that failed carries
     * exactly the information an `unavailable` document with no
     * `next_refresh_at` carries — the guide is not there and the owner has said
     * nothing about when it will be — so the two are the same case and are
     * paced the same way. This is the ruled cross-client behaviour (F13), not a
     * local judgement: the web and Apple reducers answer it identically.
     */
    fun nextPollDelaySeconds(fetched: LiveTvGuide?, now: Long): Long {
        val floor = LiveTvInputPolicy.GUIDE_POLL_MIN_S
        val announced = fetched?.next_refresh_at
        if (announced != null) {
            val after = if (announced > Long.MAX_VALUE - LiveTvInputPolicy.GUIDE_POLL_AFTER_NEXT_REFRESH_S) {
                Long.MAX_VALUE
            } else {
                announced + LiveTvInputPolicy.GUIDE_POLL_AFTER_NEXT_REFRESH_S
            }
            return maxOf(after - now, floor).coerceAtMost(LiveTvInputPolicy.GUIDE_POLL_CEILING_S)
        }
        return if (fetched == null || fetched.freshness == "unavailable") {
            LiveTvInputPolicy.GUIDE_POLL_UNAVAILABLE_S
        } else {
            floor
        }
    }

    fun channel(guide: LiveTvGuide?, channelId: String): LiveTvGuideChannel? =
        guide?.channels?.firstOrNull { it.id == channelId }

    const val STATION_LOGO_MAX_LENGTH: Int = 512
    private val STATION_LOGO_AUTHORITY =
        Regex("""(?:[A-Za-z0-9.-]+|\[[0-9A-Fa-f:.]+])(?::([0-9]{1,5}))?""")

    /**
     * The station's logo address, or null for the callsign fallback.
     *
     * A transcription of the web's `stationLogoUrl`, checked against
     * `tests/playback/live-tv-guide-cases.json` `station_logo`, whose `rule`
     * is the specification. The station is matched by lineup id and the
     * guide's own HDHomeRun artwork is the only source. The rule is textual on
     * purpose: this is a third-party address inside a client that holds a
     * bearer token, and "whatever `java.net.URI` tolerates" is not the set the
     * other two clients accept. The accepted string is returned with its
     * scheme spelled `https://` and otherwise verbatim — Coil's fetcher
     * matches the scheme case-sensitively.
     */
    fun stationLogoUrl(guide: LiveTvGuide?, channelId: String): String? =
        guideArtworkUrl(channel(guide, channelId)?.image_url)

    /** A listing may reuse the station's image origin, never nominate a new one. */
    fun programmeArtworkUrl(value: String?, logo: String?): String? {
        val image = guideArtworkUrl(value) ?: return null
        val station = guideArtworkUrl(logo) ?: return null
        fun origin(url: String) = url.removePrefix("https://").takeWhile { it !in "/?#" }.lowercase().removeSuffix(":443")
        return image.takeIf { origin(image) == origin(station) }
    }

    /** Programme stills and station logos use the same cookieless HTTPS image loader. */
    fun guideArtworkUrl(value: String?): String? {
        if (value.isNullOrEmpty() || value.length > STATION_LOGO_MAX_LENGTH) return null
        if (value.any { it.code < 0x21 || it.code > 0x7e }) return null
        if (value.length < 8 || !value.substring(0, 8).equals("https://", ignoreCase = true)) return null
        val rest = value.substring(8)
        val cut = rest.indexOfFirst { it == '/' || it == '?' || it == '#' }
        val authority = STATION_LOGO_AUTHORITY.matchEntire(if (cut == -1) rest else rest.substring(0, cut))
            ?: return null
        val port = authority.groupValues[1]
        if (port.isNotEmpty() && port.toInt() > 65535) return null
        return "https://$rest"
    }

    /**
     * The start instant belongs to the programme that starts; the end instant
     * does not. Without that rule a viewer at exactly 8:30 sees two programmes
     * on air, and "what is on now" stops being a question with one answer.
     */
    fun airing(guide: LiveTvGuide?, channelId: String, now: Long): LiveTvAiring {
        val rows = channel(guide, channelId)?.programmes.orEmpty()
        var current: LiveTvProgramme? = null
        var next: LiveTvProgramme? = null
        for (row in rows) {
            if (row.start <= now && now < row.end) {
                current = row
                continue
            }
            if (row.start > now && (next == null || row.start < next.start)) next = row
        }
        val span = current?.seconds ?: 0
        val progress = if (current != null && span > 0) (now - current.start).toFloat() / span else null
        return LiveTvAiring(now = current, next = next, progress = progress)
    }

    /**
     * Positioned cells for the half-hour grid. Clips to the window, never
     * overlaps, and reports where the red now line goes. Geometry only: what a
     * cell looks like is the composable's business.
     */
    fun gridLayout(
        guide: LiveTvGuide?,
        channels: List<LiveTvChannel>,
        window: LiveTvGuideWindow,
        now: Long,
        slotSeconds: Long = SLOT_SECONDS,
        pxPerSlot: Float,
    ): LiveTvGridLayout {
        val slot = if (slotSeconds > 0) slotSeconds else SLOT_SECONDS
        val px = if (pxPerSlot > 0f) pxPerSlot else 240f
        fun scale(seconds: Long): Float = (seconds - window.start).toFloat() / slot * px
        // Named `entry`, not `channel`: shadowing the reducer's own `channel`
        // function with the loop variable reads as a call on the value, and is
        // the construct most likely to break under a rename nobody here can
        // compile.
        val rows = channels.map { entry ->
            val programmes = channel(guide, entry.id)?.programmes.orEmpty()
            val cells = programmes.mapNotNull { programme ->
                val start = maxOf(programme.start, window.start)
                val end = minOf(programme.end, window.end)
                if (end <= start) {
                    null
                } else {
                    LiveTvGridCell(
                        programme = programme,
                        left = scale(start),
                        width = scale(end) - scale(start),
                        airing = programme.start <= now && now < programme.end,
                        clipped = programme.start < window.start || programme.end > window.end,
                    )
                }
                // The grid composes a button per cell in a plain Box, not a
                // lazy row, and the guide is relayed third-party content whose
                // only server-side bound is the 2 MiB document cap. Without a
                // ceiling a feed of one-second programmes would compose tens of
                // thousands of buttons in one pass and hang the app.
            }.take(MAX_CELLS_PER_ROW)
            LiveTvGridRow(entry, cells, stationLogoUrl(guide, entry.id))
        }
        return LiveTvGridLayout(
            rows = rows,
            totalWidth = scale(window.end),
            nowX = if (now in window.start..window.end) scale(now) else null,
        )
    }

    /** Half-hour column headings across the window. */
    fun gridSlots(window: LiveTvGuideWindow, slotSeconds: Long = SLOT_SECONDS): List<Long> {
        val slot = if (slotSeconds > 0) slotSeconds else SLOT_SECONDS
        val out = mutableListOf<Long>()
        var at = window.start
        while (at < window.end) {
            out.add(at)
            at += slot
        }
        return out
    }

    /**
     * Where the guide's data stops on a channel — the hatched marker. `null`
     * when it runs past the window, which is the ordinary case.
     */
    fun guideEnds(guide: LiveTvGuide?, channelId: String, window: LiveTvGuideWindow): Long? {
        val rows = channel(guide, channelId)?.programmes.orEmpty()
        val last = rows.lastOrNull() ?: return window.start
        return if (last.end >= window.end) null else last.end
    }

    /** The window the grid draws, anchored to the current half hour. */
    /** As many cells as a four-hour window can meaningfully draw. */
    const val MAX_CELLS_PER_ROW: Int = 240

    fun window(now: Long, slotSeconds: Long = SLOT_SECONDS, slots: Int = VISIBLE_SLOTS): LiveTvGuideWindow {
        val slot = if (slotSeconds > 0) slotSeconds else SLOT_SECONDS
        // `Math.floorMod` is API 24 and `minSdk` is 23 with no core-library
        // desugaring, so opening the guide would have thrown NoSuchMethodError
        // on an API 23 device — and a JVM unit test cannot see that.
        val start = now - now.mod(slot)
        return LiveTvGuideWindow(start, start + slots * slot)
    }

    /**
     * Search matches the number, the callsign, and what is on now — typing
     * what you can see on screen should find the channel showing it.
     */
    fun filter(
        channels: List<LiveTvChannel>,
        guide: LiveTvGuide?,
        options: LiveTvChannelFilter,
        now: Long,
    ): List<LiveTvChannel> {
        val query = options.query.trim()
        return channels.filter { channel ->
            when {
                options.favoritesOnly && !channel.favorite -> false
                options.hideProtected && !channel.watchable -> false
                query.isEmpty() -> true
                else -> {
                    val title = airing(guide, channel.id, now).now?.title.orEmpty()
                    "${channel.guide_number} ${channel.guide_name} $title".contains(query, ignoreCase = true)
                }
            }
        }
    }

    /**
     * Which channel is ±1 from [current] in the visible order, wrapping. An
     * unknown current lands on the first, so channel-up from a channel that
     * was just filtered away still goes somewhere.
     */
    fun adjacent(visible: List<String>, current: String?, delta: Int): String? {
        if (visible.isEmpty()) return null
        val at = visible.indexOf(current)
        if (at < 0) return visible.first()
        return visible[(at + delta).mod(visible.size)]
    }

    /**
     * Resolve one D-pad move by channel/programme identity and UTC time.
     * Vertical movement preserves the original time anchor across short and
     * long programmes instead of repeatedly adopting each cell's midpoint.
     */
    fun moveGuideFocus(
        layout: LiveTvGridLayout,
        current: LiveTvGuideFocusTarget,
        anchorTime: Long?,
        direction: LiveTvGuideFocusDirection,
    ): LiveTvGuideFocusMove {
        val rowIndex = layout.rows.indexOfFirst { it.channel.id == current.channelId }
        if (rowIndex < 0) return LiveTvGuideFocusMove(null, anchorTime)
        val row = layout.rows[rowIndex]
        val cells = row.cells.sortedBy { it.programme.start }

        if (direction == LiveTvGuideFocusDirection.Left || direction == LiveTvGuideFocusDirection.Right) {
            if (current.channelHeader) {
                val first = cells.firstOrNull()
                return if (direction == LiveTvGuideFocusDirection.Right && first != null) {
                    val midpoint = programmeMidpoint(first.programme)
                    LiveTvGuideFocusMove(
                        LiveTvGuideFocusTarget(row.channel.id, first.programme.start),
                        midpoint,
                    )
                } else {
                    LiveTvGuideFocusMove(current, anchorTime)
                }
            }
            if (current.programmeStart == null) {
                return if (direction == LiveTvGuideFocusDirection.Left) {
                    LiveTvGuideFocusMove(
                        LiveTvGuideFocusTarget(row.channel.id, channelHeader = true),
                        anchorTime,
                    )
                } else {
                    LiveTvGuideFocusMove(current, anchorTime)
                }
            }
            val cellIndex = cells.indexOfFirst { it.programme.start == current.programmeStart }
            if (cellIndex < 0) return LiveTvGuideFocusMove(current, anchorTime)
            val next = cellIndex + if (direction == LiveTvGuideFocusDirection.Right) 1 else -1
            if (next < 0) {
                return LiveTvGuideFocusMove(
                    LiveTvGuideFocusTarget(row.channel.id, channelHeader = true),
                    anchorTime,
                )
            }
            val target = cells.getOrNull(next) ?: return LiveTvGuideFocusMove(current, anchorTime)
            return LiveTvGuideFocusMove(
                LiveTvGuideFocusTarget(row.channel.id, target.programme.start),
                programmeMidpoint(target.programme),
            )
        }

        val nextRowIndex = rowIndex + if (direction == LiveTvGuideFocusDirection.Down) 1 else -1
        if (nextRowIndex < 0) return LiveTvGuideFocusMove(null, anchorTime, toolbarBoundary = true)
        val nextRow = layout.rows.getOrNull(nextRowIndex)
            ?: return LiveTvGuideFocusMove(current, anchorTime)
        if (current.channelHeader) {
            return LiveTvGuideFocusMove(
                LiveTvGuideFocusTarget(nextRow.channel.id, channelHeader = true),
                anchorTime,
            )
        }
        if (nextRow.cells.isEmpty()) {
            return LiveTvGuideFocusMove(LiveTvGuideFocusTarget(nextRow.channel.id), anchorTime)
        }
        val anchor = anchorTime ?: current.programmeStart
        val target = anchor?.let { at ->
            nextRow.cells.firstOrNull { it.programme.start <= at && at < it.programme.end }
                ?: nextRow.cells.minByOrNull { kotlin.math.abs(programmeMidpoint(it.programme) - at) }
        } ?: nextRow.cells.first()
        return LiveTvGuideFocusMove(
            LiveTvGuideFocusTarget(nextRow.channel.id, target.programme.start),
            anchor ?: programmeMidpoint(target.programme),
        )
    }

    /** The row's cell at [at], or the nearest one; the row itself when the guide has nothing for it. */
    fun guideCellAt(row: LiveTvGridRow, at: Long): LiveTvGuideFocusTarget = LiveTvGuideFocusTarget(
        row.channel.id,
        (row.cells.firstOrNull { it.programme.start <= at && at < it.programme.end }
            ?: row.cells.minByOrNull { kotlin.math.abs(programmeMidpoint(it.programme) - at) })?.programme?.start,
    )

    /**
     * Where focus goes when new guide data removed the tile it was on: the
     * programme standing at the same time, or for a row that had no programmes
     * until now, the one on air. The same target when nothing was removed.
     */
    fun keptFocus(row: LiveTvGridRow, current: LiveTvGuideFocusTarget, anchorTime: Long?): LiveTvGuideFocusTarget {
        if (current.channelHeader || row.cells.any { it.programme.start == current.programmeStart }) return current
        val at = current.programmeStart?.let { anchorTime ?: it }
            ?: (row.cells.firstOrNull { it.airing } ?: row.cells.firstOrNull())?.programme?.start ?: return current
        return guideCellAt(row, at)
    }

    /**
     * Where a remote enters the guide: the cell it was [left] on, or what now
     * fills that hour; for a first visit, what is on the channel being watched,
     * or on the first channel.
     */
    fun guideArrival(
        layout: LiveTvGridLayout,
        left: LiveTvGuideFocusTarget?,
        anchorTime: Long?,
        watchingChannelId: String?,
    ): LiveTvGuideFocusTarget? {
        layout.rows.firstOrNull { it.channel.id == left?.channelId }?.let { row ->
            val start = left?.programmeStart
            return if (start == null || row.cells.any { it.programme.start == start }) left else guideCellAt(row, anchorTime ?: start)
        }
        val row = layout.rows.firstOrNull { it.channel.id == watchingChannelId } ?: layout.rows.firstOrNull() ?: return null
        val cell = row.cells.firstOrNull { it.airing } ?: row.cells.firstOrNull()
        return LiveTvGuideFocusTarget(row.channel.id, cell?.programme?.start)
    }

    private fun programmeMidpoint(programme: LiveTvProgramme): Long =
        programme.start + (programme.end - programme.start).coerceAtLeast(1) / 2
}
