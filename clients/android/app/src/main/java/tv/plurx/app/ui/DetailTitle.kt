package tv.plurx.app.ui

import android.graphics.Bitmap
import android.graphics.Paint
import android.graphics.Rect
import android.util.LruCache
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.toRect
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.createBitmap
import androidx.core.graphics.drawable.toBitmap
import coil.imageLoader
import coil.request.ImageRequest
import coil.request.SuccessResult
import coil.size.Scale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import tv.plurx.app.data.Item
import tv.plurx.app.ui.components.imageUrl
import tv.plurx.app.ui.theme.Bg

/** The largest a title logo is drawn. The height is also what the title reserves while one may arrive. */
internal fun titleLogoSize(formFactor: FormFactor): DpSize = when (formFactor) {
    FormFactor.Television -> DpSize(380.dp, 64.dp)
    FormFactor.Expanded -> DpSize(440.dp, 104.dp)
    FormFactor.Compact -> DpSize(300.dp, 76.dp)
}

/** From this text size on, the name is shown: a logo has one size and cannot grow with it. */
private const val LARGEST_LOGO_FONT_SCALE = 1.5f

/**
 * A movie or show page's title: the page's own [text], replaced by the
 * title's artwork logo once that is decoded and can be read here.
 *
 * The text decides the layout throughout and only its drawing changes, so
 * nothing moves when the logo lands and a screen reader always hears the
 * name. With no logo this adds nothing at all to the text; with one that
 * never loads, or could not be read on this background, the text stays.
 */
@Composable
internal fun DetailTitle(item: Item, size: DpSize, text: @Composable () -> Unit) {
    val url = imageUrl(item.logo?.takeIf { it.isNotEmpty() })
    if (url == null || LocalDensity.current.fontScale >= LARGEST_LOGO_FONT_SCALE) {
        text()
        return
    }
    val context = LocalContext.current
    val pixels = with(LocalDensity.current) { size.width.roundToPx() to size.height.roundToPx() }
    val key = Triple(url, pixels.first, pixels.second)
    val loaded by produceState(TitleLogos.measured.get(key), key) {
        value = TitleLogos.measured.get(key)
        if (value != null) return@produceState
        val request = ImageRequest.Builder(context).data(url)
            .size(pixels.first, pixels.second).scale(Scale.FIT)
            // Its pixels are read below, which a hardware bitmap refuses.
            .allowHardware(false)
            .build()
        val drawable = (context.imageLoader.execute(request) as? SuccessResult)?.drawable ?: return@produceState
        value = withContext(Dispatchers.Default) {
            val bitmap = drawable.toBitmap()
            TitleLogoInk.of(bitmap)?.let { TitleLogoArtwork(bitmap.asImageBitmap(), it) }
        }?.also { TitleLogos.measured.put(key, it) }
    }
    val ground = Bg.luminance().toDouble()
    val shown = remember(loaded, ground) { loaded?.takeIf { it.ink.isLegible(ground) }?.image }
    // Compose scales this by the system's animator setting, so "remove animations" ends it at once.
    val alpha by animateFloatAsState(if (shown == null) 0f else 1f, if (shown == null) snap() else tween(200), label = "title-logo")
    Box(Modifier.fillMaxWidth().heightIn(min = size.height), contentAlignment = Alignment.BottomStart) {
        // Faded where it is drawn, not with alpha: TalkBack skips a transparent node.
        Box(
            Modifier.drawWithContent {
                val name = if (shown == null) 1f else 1f - alpha
                if (name >= 1f) {
                    drawContent()
                } else if (name > 0f) {
                    drawIntoCanvas { it.saveLayer(this.size.toRect(), androidx.compose.ui.graphics.Paint().apply { this.alpha = name }) }
                    drawContent()
                    drawIntoCanvas { it.restore() }
                }
            },
        ) { text() }
        if (shown != null) {
            Image(
                shown,
                contentDescription = null,
                modifier = Modifier.sizeIn(maxWidth = size.width, maxHeight = size.height).alpha(alpha).testTag("title-logo"),
                alignment = Alignment.BottomStart,
                contentScale = ContentScale.Fit,
            )
        }
    }
}

internal class TitleLogoArtwork(val image: ImageBitmap, val ink: TitleLogoInk)

/** The last few logos, so a title scrolled away and back is drawn as it was left, without fading in again. */
internal object TitleLogos {
    /** By address and the largest width and height asked for. The address names the picture's version. */
    val measured = LruCache<Triple<String, Int, Int>, TitleLogoArtwork>(4)
}

/**
 * How bright a logo's visible pixels are.
 *
 * TMDB publishes logos for light and dark pages alike, so a wordmark may be
 * black on a dark theme or white on a light one. The rule is the Apple apps'
 * (TitleLogo.swift): a logo replaces the title only when at least half of its
 * ink stands out from the page background at 2:1.
 */
internal class TitleLogoInk private constructor(private val luminance: DoubleArray, private val weight: IntArray) {
    fun isLegible(ground: Double): Boolean {
        var total = 0L
        var readable = 0L
        for (index in luminance.indices) {
            total += weight[index]
            val ink = luminance[index]
            if ((maxOf(ink, ground) + 0.05) / (minOf(ink, ground) + 0.05) >= MINIMUM_CONTRAST) readable += weight[index]
        }
        return readable >= total * MINIMUM_SHARE
    }

    companion object {
        private const val MINIMUM_CONTRAST = 2.0
        private const val MINIMUM_SHARE = 0.5

        /** Pixels fainter than this are edges and glow rather than lettering. */
        private const val MINIMUM_ALPHA = 64
        private const val SAMPLE_SIDE = 96

        /** Null when nothing in the picture is visible. */
        fun of(bitmap: Bitmap): TitleLogoInk? {
            val scale = minOf(1f, SAMPLE_SIDE.toFloat() / maxOf(bitmap.width, bitmap.height, 1))
            val width = maxOf(1, (bitmap.width * scale).toInt())
            val height = maxOf(1, (bitmap.height * scale).toInt())
            val sample = createBitmap(width, height)
            android.graphics.Canvas(sample).drawBitmap(bitmap, null, Rect(0, 0, width, height), Paint(Paint.FILTER_BITMAP_FLAG))
            val pixels = IntArray(width * height)
            sample.getPixels(pixels, 0, width, 0, 0, width, height)
            val visible = pixels.filter { it ushr 24 >= MINIMUM_ALPHA }
            if (visible.isEmpty()) return null
            return TitleLogoInk(
                DoubleArray(visible.size) { ColorUtils.calculateLuminance(visible[it] or (0xFF shl 24)) },
                IntArray(visible.size) { visible[it] ushr 24 },
            )
        }
    }
}
