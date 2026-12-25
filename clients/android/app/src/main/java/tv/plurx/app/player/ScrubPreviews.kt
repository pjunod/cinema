package tv.plurx.app.player

import android.graphics.BitmapFactory
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import java.io.IOException
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runInterruptible
import kotlinx.serialization.Serializable
import okhttp3.Request
import tv.plurx.app.data.Net
import tv.plurx.app.data.PlaybackFileContext
import tv.plurx.app.data.Session
import tv.plurx.app.ui.components.formatTime

// The picture over the seek bar while a viewer scrubs
// (docs/server/SCRUB-PREVIEWS.md). The server says which tile belongs to a
// position; this file loads that tile's sheet and draws it above the thumb.

/** `GET …/files/{id}/scrub-previews`. */
@Serializable
internal data class ScrubManifest(
    val generation: String,
    val interval_ms: Long,
    val tile_width: Int,
    val tile_height: Int,
    val columns: Int,
    val rows: Int,
    val tile_count: Int,
    val ready_tiles: Int,
) {
    /** One tile's place on one sheet. */
    data class Cell(val sheet: Int, val column: Int, val row: Int)

    /** There are tiles, and the numbers make sense to draw from. */
    val usable: Boolean
        get() = Regex("[0-9a-f]{16}").matches(generation) && interval_ms > 0 &&
            tile_width in 1..4096 && tile_height in 1..4096 && columns in 1..16 && rows in 1..16 &&
            ready_tiles in 1..tile_count && tile_count <= 100_000

    /** Where the tile of a position is, or null when none has been made. */
    fun cellAt(positionMs: Long): Cell? {
        if (!usable || positionMs < 0) return null
        val tile = (positionMs / interval_ms).coerceAtMost(tile_count - 1L).toInt()
        if (tile >= ready_tiles) return null
        val onSheet = tile % (columns * rows)
        return Cell(tile / (columns * rows), onSheet % columns, onSheet / columns)
    }
}

/** Where tiles come from: the server, or a test's own pictures. */
internal interface ScrubSource {
    suspend fun manifest(): ScrubManifest?
    suspend fun sheet(generation: String, index: Int): ImageBitmap?
}

/** Tiles of a Local or Shared file, read as the signed-in viewer. */
internal class ServerScrubSource(private val context: PlaybackFileContext) : ScrubSource {
    override suspend fun manifest() =
        read("scrub-previews") { Net.json.decodeFromString<ScrubManifest>(it.decodeToString()) }

    override suspend fun sheet(generation: String, index: Int) =
        read("scrub-previews/$generation/$index") {
            BitmapFactory.decodeByteArray(it, 0, it.size)?.asImageBitmap()
        }

    private suspend fun <T> read(resource: String, decode: (ByteArray) -> T?): T? = runInterruptible(Dispatchers.IO) {
        val request = Request.Builder().url(Session.url(context.path(resource))).build()
        Net.client.newCall(request).execute().use { response ->
            if (response.isSuccessful) response.body?.bytes()?.let(decode) else null
        }
    }
}

/**
 * The tiles of the file being played. A seek never waits for it: the time is
 * shown at once, and a picture joins it when its sheet is here. One sheet is
 * loaded at a time, for the place the viewer is at by then.
 */
@Stable
internal class ScrubPreviews(
    private val source: ScrubSource,
    private val scope: CoroutineScope,
    private val now: () -> Long = { System.nanoTime() / 1_000_000 },
) {
    var manifest by mutableStateOf<ScrubManifest?>(null)
        private set
    private val sheets = mutableStateMapOf<Int, ImageBitmap>()
    private val recent = ArrayDeque<Int>()
    private val failedAt = mutableMapOf<Int, Long>()
    private var askedAt: Long? = null
    private var wanted: Int? = null
    private var asking: Job? = null
    private var loading: Job? = null

    fun sheet(index: Int): ImageBitmap? = sheets[index]

    /**
     * Ask what the server has. Asking also tells it that somebody is watching
     * this file. An unfinished set grows, so it is asked about again.
     */
    fun refresh() {
        if (asking?.isActive == true || askedAt?.let { now() - it < RefreshMs } == true) return
        if (manifest?.let { it.ready_tiles >= it.tile_count } == true) return
        askedAt = now()
        asking = scope.launch {
            val answer = attempt { source.manifest() }?.takeIf { it.usable } ?: return@launch
            // Another revision or recipe: the sheets held belong to the old one.
            if (manifest?.generation != answer.generation) {
                sheets.clear(); recent.clear(); failedAt.clear()
            }
            manifest = answer
        }
    }

    /**
     * The viewer is considering this position; null when they stopped. Before
     * the first picture nothing has been asked, and scrubbing does not ask
     * either: that would compete with the start.
     */
    fun consider(positionMs: Long?) {
        if (positionMs == null) { wanted = null; return }
        if (askedAt != null) refresh()
        wanted = manifest?.cellAt(positionMs)?.sheet
        load()
    }

    private fun load() {
        val set = manifest ?: return
        val index = wanted ?: return
        if (loading?.isActive == true) return
        if (index in sheets) {
            recent.remove(index)
            recent.addLast(index)
            return
        }
        if (failedAt[index]?.let { now() - it < RetryMs } == true) return
        loading = scope.launch {
            val sheet = attempt { source.sheet(set.generation, index) }
            if (sheet != null && manifest?.generation == set.generation) {
                sheets[index] = sheet
                recent.addLast(index)
                if (recent.size > SheetsKept) sheets.remove(recent.removeFirst())
            } else {
                failedAt[index] = now()
            }
            loading = null
            load()
        }
    }

    /** Previews are decoration: whatever goes wrong, the time is still shown. */
    private suspend fun <T> attempt(read: suspend () -> T?): T? = try {
        read()
    } catch (stopped: CancellationException) {
        throw stopped
    } catch (_: IOException) {
        null
    } catch (_: IllegalArgumentException) {
        // A body that is not a manifest, or a file this session may no longer name.
        null
    }

    companion object {
        /** A decoded sheet is about 6 MB. */
        const val SheetsKept = 4
        const val RetryMs = 10_000L
        const val RefreshMs = 15_000L
    }
}

/** A tile at its own shape, as large as [box] allows. */
internal fun tileSize(manifest: ScrubManifest, box: DpSize): DpSize {
    val scale = minOf(box.width.value / manifest.tile_width, box.height.value / manifest.tile_height)
    return DpSize((manifest.tile_width * scale).dp, (manifest.tile_height * scale).dp)
}

/** Over the thumb, and kept over the bar at both ends when the bar has room. */
internal fun tipLeft(fraction: Float, bar: Int, width: Int): Int =
    if (width >= bar) (bar - width) / 2
    else (fraction.coerceIn(0f, 1f) * bar - width / 2f).roundToInt().coerceIn(0, bar - width)

/** Asks for the sheet a pending position needs, for as long as there is one. */
@Composable
internal fun ConsiderScrub(previews: ScrubPreviews?, positionMs: Long?) {
    // The manifest is a key too: it may arrive while the viewer holds still.
    LaunchedEffect(previews, positionMs, previews?.manifest) { previews?.consider(positionMs) }
}

/** The tile at [positionMs], or null while there is none to draw. */
@Composable
internal fun scrubTile(previews: ScrubPreviews?, positionMs: Long, box: DpSize): (@Composable () -> Unit)? {
    val manifest = previews?.manifest ?: return null
    val cell = manifest.cellAt(positionMs) ?: return null
    val sheet = previews.sheet(cell.sheet) ?: return null
    return {
        Canvas(Modifier.size(tileSize(manifest, box)).testTag(ScrubTileTag)) {
            // The sheet's own pixels say where a tile is, not the announced ones.
            val tile = IntSize(sheet.width / manifest.columns, sheet.height / manifest.rows)
            drawImage(
                sheet,
                srcOffset = IntOffset(cell.column * tile.width, cell.row * tile.height),
                srcSize = tile,
                dstSize = IntSize(size.width.roundToInt(), size.height.roundToInt()),
                filterQuality = FilterQuality.Medium,
            )
        }
    }
}

/**
 * The picture and time above a scrub position. Drawn over whatever is above
 * the bar and takes no part in layout, focus or touches. Where the window has
 * no room for a picture above the bar, the time is shown alone.
 */
@Composable
internal fun ScrubTip(previews: ScrubPreviews?, positionMs: Long, fraction: Float, box: DpSize, modifier: Modifier = Modifier) {
    val gap = with(LocalDensity.current) { 6.dp.roundToPx() }
    val tile = scrubTile(previews, positionMs, box)
    @Composable
    fun Tip(picture: (@Composable () -> Unit)?) {
        Column(
            Modifier.clearAndSetSemantics { },
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            picture?.let {
                val shape = RoundedCornerShape(8.dp)
                androidx.compose.foundation.layout.Box(
                    Modifier.clip(shape).background(Color.Black).border(1.dp, Color.White.copy(alpha = 0.35f), shape),
                ) { it() }
            }
            Text(
                formatTime(positionMs),
                color = Color.White,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                modifier = Modifier.background(Color.Black.copy(alpha = 0.7f), RoundedCornerShape(50)).padding(horizontal = 8.dp, vertical = 2.dp),
            )
        }
    }
    androidx.compose.ui.layout.Layout(
        contents = listOf({ Tip(tile) }, { Tip(null) }),
        modifier = modifier.testTag(ScrubTipTag),
    ) { (withPicture, timeOnly), constraints ->
        val free = Constraints()
        val whole = withPicture.first().measure(free)
        val time = timeOnly.first().measure(free)
        layout(constraints.minWidth, constraints.minHeight) {
            val above = coordinates?.positionInRoot()?.y ?: Float.MAX_VALUE
            val tip = if (whole.height + gap <= above) whole else time
            tip.place(tipLeft(fraction, constraints.minWidth, tip.width), -tip.height - gap)
        }
    }
}

internal const val ScrubTipTag = "player-scrub-tip"
internal const val ScrubTileTag = "player-scrub-tile"
