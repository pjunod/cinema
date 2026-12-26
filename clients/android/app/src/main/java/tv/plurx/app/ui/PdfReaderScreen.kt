package tv.plurx.app.ui

import android.graphics.Bitmap
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import okhttp3.ResponseBody
import tv.plurx.app.data.Net
import tv.plurx.app.data.Session
import java.io.File
import kotlin.coroutines.coroutineContext

internal const val MAX_PDF_READER_BYTES = 1_073_741_824L

private class LocalPdf(val file: File) {
    private val descriptor = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
    val renderer = try {
        PdfRenderer(descriptor).also { check(it.pageCount > 0) { "This PDF has no pages" } }
    } catch (failure: Exception) {
        descriptor.close()
        throw failure
    }
    val renderLock = Mutex()

    suspend fun close() {
        renderLock.withLock {
            try {
                renderer.close()
            } finally {
                descriptor.close()
                file.delete()
            }
        }
    }
}

private suspend fun downloadPdf(cacheDir: File, fileId: Long, expectedSize: Long): LocalPdf = withContext(Dispatchers.IO) {
    require(expectedSize in 1L..MAX_PDF_READER_BYTES) { "This PDF has an invalid or unsupported size" }
    val origin = Session.canonicalPrimaryOrigin() ?: error("Connect to a server first")
    val token = Session.token ?: error("Sign in before reading this PDF")
    val staleBefore = System.currentTimeMillis() - 24L * 60 * 60 * 1000
    cacheDir.listFiles()
        ?.filter { it.name.startsWith("plurx-reader-") && it.name.endsWith(".pdf") && it.lastModified() < staleBefore }
        ?.forEach(File::delete)
    val temporary = File.createTempFile("plurx-reader-", ".pdf", cacheDir)
    try {
        // The bearer stays inside Plurx. This client refuses redirects, so
        // a server response cannot forward it to another host.
        val response = Net.api(origin, Net.profileClient(token)).bookContent(fileId)
        if (response.code() != 200) error("Server returned ${response.code()} for this PDF")
        val body: ResponseBody = response.body() ?: error("The server sent an empty PDF")
        body.use { content ->
            content.byteStream().use { input ->
                temporary.outputStream().use { output ->
                    val buffer = ByteArray(64 * 1024)
                    var count = 0L
                    while (true) {
                        coroutineContext.ensureActive()
                        val read = input.read(buffer)
                        if (read < 0) break
                        count += read
                        if (count > MAX_PDF_READER_BYTES) error("This PDF exceeds Cinema's 1 GiB reader limit")
                        output.write(buffer, 0, read)
                    }
                }
            }
        }
        if (temporary.length() != expectedSize) error("The PDF changed since Cinema loaded this book. Refresh and try again")
        if (Session.canonicalPrimaryOrigin() != origin || Session.token != token) {
            error("The signed-in profile changed while opening this PDF")
        }
        LocalPdf(temporary)
    } catch (failure: Exception) {
        temporary.delete()
        throw failure
    }
}

@Composable
fun PdfReaderScreen(fileId: Long, expectedSize: Long, onExit: () -> Unit) {
    val context = LocalContext.current
    val loaded by produceState<Result<LocalPdf>?>(null, fileId, expectedSize) {
        // One file from one origin: held there, a change of origin is a change
        // of account.
        value = runCatching { Session.holdOrigin().use { downloadPdf(context.cacheDir, fileId, expectedSize) } }
    }
    val pdf = loaded?.getOrNull()
    DisposableEffect(pdf) {
        onDispose {
            if (pdf != null) CoroutineScope(Dispatchers.IO).launch { pdf.close() }
        }
    }
    BackHandler(onBack = onExit)

    var pageIndex by remember(fileId) { mutableIntStateOf(0) }
    // Opened on a foldable, two whole pages sit either side of the hinge
    // (docs/clients/ANDROID-FOLDABLES.md); otherwise one page, as before.
    val (readerNodeModifier, readerNode) = rememberNodeFold()
    val fold = readerNode?.span?.takeIf { it.axis == FoldAxis.Vertical }
    val twoUp = fold != null
    val spread by produceState<ReaderSpread?>(null, pdf, pageIndex, twoUp) {
        val document = pdf ?: return@produceState
        value = try {
            withContext(Dispatchers.IO) {
                document.renderLock.withLock {
                    readerSpread(pageIndex, document.renderer.pageCount, twoUp) { index ->
                        document.renderer.openPage(index).use { it.width > it.height }
                    }
                }
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            // A page the renderer cannot open is reported by the render below.
            ReaderSpread(listOf(pageIndex), SpreadLayout.Single)
        }
    }
    // Bitmaps travel with the spread they were rendered for: while the next
    // spread renders, the old bitmaps are never drawn under its layout or label.
    val rendered by produceState<RenderedSpread<Bitmap>?>(null, pdf, spread) {
        val document = pdf ?: return@produceState
        val shown = spread ?: return@produceState
        value = RenderedSpread(shown, try {
            Result.success(withContext(Dispatchers.IO) {
                document.renderLock.withLock {
                    val rendered = mutableListOf<Bitmap>()
                    try {
                        shown.pages.forEach { index -> rendered += renderPdfPage(document.renderer, index) }
                    } catch (failure: Exception) {
                        rendered.forEach(Bitmap::recycle)
                        throw failure
                    }
                    rendered
                }
            })
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            Result.failure(failure)
        })
    }
    val pages = renderedFor(rendered, spread)

    Column(Modifier.fillMaxSize().then(readerNodeModifier)) {
        Row(
            // Clear the status bar: under it Close and Next took no taps.
            Modifier.fillMaxWidth().windowInsetsPadding(tv.plurx.app.ui.components.safeDisplayInsets()).padding(12.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Button(onClick = onExit) { Text("Close") }
            Text(if (pdf == null) "PDF" else readerPageLabel(spread?.pages ?: listOf(pageIndex), pdf.renderer.pageCount))
            Button(
                onClick = { spread?.let { pageIndex = it.pages.last() + 1 } },
                enabled = pdf != null && spread != null && spread!!.pages.last() + 1 < pdf.renderer.pageCount,
            ) {
                Text("Next")
            }
        }
        when {
            loaded == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                CircularProgressIndicator()
            }
            pdf == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text(loaded?.exceptionOrNull()?.message ?: "Couldn't open this PDF", color = MaterialTheme.colorScheme.error)
            }
            else -> {
                val first = spread?.pages?.first() ?: pageIndex
                Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp), horizontalArrangement = Arrangement.Start) {
                    Button(onClick = { pageIndex = first - 1 }, enabled = first > 0) { Text("Previous") }
                }
                val shown = spread
                key(shown) {
                    when {
                        shown == null || pages == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            CircularProgressIndicator()
                        }
                        pages.isFailure -> Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally) {
                            Text("Cinema could not render this PDF page.", color = MaterialTheme.colorScheme.error)
                            if (first > 0) Button(onClick = { pageIndex = first - 1 }) { Text("Previous page") }
                        }
                        shown.layout == SpreadLayout.Single -> Box(
                            Modifier.fillMaxSize().verticalScroll(rememberScrollState()),
                            contentAlignment = Alignment.TopCenter,
                        ) {
                            PdfPage(pages.getOrThrow().first(), shown.pages.first())
                        }
                        // The hinge can go before the spread is recomputed without it.
                        fold == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            CircularProgressIndicator()
                        }
                        else -> PdfSpread(pages.getOrThrow(), shown, fold.start, fold.end)
                    }
                }
            }
        }
    }
}

/** One page at twice its PDF size, bounded as before: 800 to 2048 px wide, at most 4096 px tall. */
private fun renderPdfPage(renderer: PdfRenderer, pageIndex: Int): Bitmap {
    var bitmap: Bitmap? = null
    try {
        renderer.openPage(pageIndex).use { source ->
            val width = (source.width * 2).coerceIn(800, 2_048)
            val height = (source.height.toLong() * width / source.width)
                .coerceIn(1, 4_096).toInt()
            return Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).also { rendered ->
                bitmap = rendered
                source.render(rendered, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
            }
        }
    } catch (failure: Exception) {
        bitmap?.recycle()
        throw failure
    }
}

/** Pages rendered for one spread. */
internal data class RenderedSpread<B>(val spread: ReaderSpread, val pages: Result<List<B>>)

/** The rendered pages if they belong to [spread]; null while it is still rendering. */
internal fun <B> renderedFor(rendered: RenderedSpread<B>?, spread: ReaderSpread?): Result<List<B>>? =
    rendered?.takeIf { spread != null && it.spread == spread && it.pages.getOrNull()?.size.let { size -> size == null || size == spread.pages.size } }?.pages

/** How a spread sits around the hinge. */
internal enum class SpreadLayout {
    /** No hinge: one page, full width, scrolled, as the reader always drew it. */
    Single,

    /** An even page left of the hinge, the odd page after it right. */
    Pair,

    /** One page alone right of the hinge: page 1, like a book's first leaf. */
    Recto,

    /** One page alone left of the hinge: an even page with no portrait partner. */
    Verso,

    /** A landscape-shaped page, alone across both sides. */
    Across,
}

/** The zero-based pages shown together, in reading order, and how they sit. */
internal data class ReaderSpread(val pages: List<Int>, val layout: SpreadLayout)

/**
 * The spread that shows page [index].
 *
 * Two-up, pages pair the way a printed book does: page 1 alone on the right,
 * then 2-3, 4-5, so even page numbers are always on the left. A
 * landscape-shaped page is shown alone across both sides, and its portrait
 * partner alone on its own side, so the pairing after it does not shift.
 * [landscape] is asked only about the pages of this one spread.
 */
internal fun readerSpread(index: Int, pageCount: Int, twoUp: Boolean, landscape: (Int) -> Boolean): ReaderSpread {
    val page = index.coerceIn(0, (pageCount - 1).coerceAtLeast(0))
    if (!twoUp || pageCount <= 0) return ReaderSpread(listOf(page), SpreadLayout.Single)
    if (landscape(page)) return ReaderSpread(listOf(page), SpreadLayout.Across)
    if (page == 0) return ReaderSpread(listOf(0), SpreadLayout.Recto)
    val left = if (page % 2 == 1) page else page - 1
    val right = left + 1
    return when {
        right >= pageCount -> ReaderSpread(listOf(left), SpreadLayout.Verso)
        landscape(if (page == left) right else left) ->
            ReaderSpread(listOf(page), if (page == left) SpreadLayout.Verso else SpreadLayout.Recto)
        else -> ReaderSpread(listOf(left, right), SpreadLayout.Pair)
    }
}

/** "Page 1 of 214", or "Pages 62–63 of 214" for a pair. */
internal fun readerPageLabel(pages: List<Int>, pageCount: Int): String =
    if (pages.size > 1) "Pages ${pages.first() + 1}–${pages.last() + 1} of $pageCount"
    else "Page ${pages.first() + 1} of $pageCount"

/**
 * Two-up: each page fits whole on its side of the hinge ([foldStart] to
 * [foldEnd] in this reader's own coordinates), and one pinch zooms and pans
 * the spread together, 1x to 4x, as the single page does.
 */
@Composable
internal fun PdfSpread(bitmaps: List<Bitmap>, spread: ReaderSpread, foldStart: androidx.compose.ui.unit.Dp, foldEnd: androidx.compose.ui.unit.Dp) {
    var zoom by remember(spread) { mutableFloatStateOf(1f) }
    var pan by remember(spread) { mutableStateOf(Offset.Zero) }
    BoxWithConstraints(Modifier.fillMaxSize().clipToBounds()) {
        val width = constraints.maxWidth.toFloat()
        val height = constraints.maxHeight.toFloat()
        Box(
            Modifier
                .fillMaxSize()
                .pointerInput(spread) {
                    detectTransformGestures { _, panChange, zoomChange, _ ->
                        val next = (zoom * zoomChange).coerceIn(1f, 4f)
                        val maxX = width * (next - 1f) / 2f
                        val maxY = height * (next - 1f) / 2f
                        pan = Offset(
                            (pan.x + panChange.x).coerceIn(-maxX, maxX),
                            (pan.y + panChange.y).coerceIn(-maxY, maxY),
                        )
                        zoom = next
                    }
                }
                .graphicsLayer {
                    scaleX = zoom
                    scaleY = zoom
                    translationX = pan.x
                    translationY = pan.y
                },
        ) {
            @Composable
            fun Page(bitmap: Bitmap, page: Int, modifier: Modifier, alignment: Alignment) {
                Image(
                    bitmap = bitmap.asImageBitmap(),
                    contentDescription = "PDF page ${page + 1}",
                    modifier = modifier.padding(vertical = 8.dp),
                    alignment = alignment,
                    contentScale = ContentScale.Fit,
                )
            }
            if (spread.layout == SpreadLayout.Across) {
                Page(bitmaps.first(), spread.pages.first(), Modifier.fillMaxSize().padding(horizontal = 8.dp), Alignment.Center)
            } else {
                Row(Modifier.fillMaxSize()) {
                    Box(Modifier.width(foldStart).fillMaxHeight().padding(start = 8.dp, end = 4.dp)) {
                        if (spread.layout == SpreadLayout.Pair || spread.layout == SpreadLayout.Verso) {
                            Page(bitmaps.first(), spread.pages.first(), Modifier.fillMaxSize(), Alignment.CenterEnd)
                        }
                    }
                    Spacer(Modifier.width(foldEnd - foldStart))
                    Box(Modifier.weight(1f).fillMaxHeight().padding(start = 4.dp, end = 8.dp)) {
                        when (spread.layout) {
                            SpreadLayout.Pair -> Page(bitmaps.last(), spread.pages.last(), Modifier.fillMaxSize(), Alignment.CenterStart)
                            SpreadLayout.Recto -> Page(bitmaps.first(), spread.pages.first(), Modifier.fillMaxSize(), Alignment.CenterStart)
                            else -> Unit
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun PdfPage(bitmap: Bitmap, pageIndex: Int) {
    var zoom by remember(pageIndex) { mutableFloatStateOf(1f) }
    var pan by remember(pageIndex) { mutableStateOf(Offset.Zero) }
    BoxWithConstraints(Modifier.fillMaxWidth().clipToBounds()) {
        val width = constraints.maxWidth.toFloat()
        val height = width * bitmap.height / bitmap.width
        Image(
            bitmap = bitmap.asImageBitmap(),
            contentDescription = "PDF page ${pageIndex + 1}",
            modifier = Modifier
                .fillMaxWidth()
                .pointerInput(pageIndex, bitmap) {
                    detectTransformGestures { _, panChange, zoomChange, _ ->
                        val next = (zoom * zoomChange).coerceIn(1f, 4f)
                        val maxX = width * (next - 1f) / 2f
                        val maxY = height * (next - 1f) / 2f
                        pan = Offset(
                            (pan.x + panChange.x).coerceIn(-maxX, maxX),
                            (pan.y + panChange.y).coerceIn(-maxY, maxY),
                        )
                        zoom = next
                    }
                }
                .graphicsLayer {
                    scaleX = zoom
                    scaleY = zoom
                    translationX = pan.x
                    translationY = pan.y
                },
            contentScale = ContentScale.FillWidth,
        )
    }
}
