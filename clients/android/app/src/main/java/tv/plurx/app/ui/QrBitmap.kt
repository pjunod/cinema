package tv.plurx.app.ui

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.common.BitMatrix
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel

/** One pixel a module, with a quiet zone of four. The icon needs medium correction. */
internal fun qrMatrix(text: String): BitMatrix = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, 0, 0,
    mapOf(EncodeHintType.ERROR_CORRECTION to ErrorCorrectionLevel.M, EncodeHintType.MARGIN to 4))

internal fun qrBitmap(text: String): Bitmap = brandedQrBitmap(qrMatrix(text))

/** The width of the square the icon covers, in modules: a fifth of the code, and odd to sit on its center. */
internal fun qrIconModules(size: Int): Int = size / 10 * 2 + 1

/**
 * Every QR code the app draws: a one-pixel-a-module [matrix] with its quiet zone, at [scale] pixels a module, with
 * `docs/brand/icon-master.svg` on its center. A code with [low] correction carries an icon half as wide.
 */
internal fun brandedQrBitmap(matrix: BitMatrix, scale: Int = 12, low: Boolean = false): Bitmap {
    val bitmap = Bitmap.createBitmap(matrix.width * scale, matrix.height * scale, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bitmap); canvas.drawColor(Color.WHITE)
    val paint = Paint().apply { color = Color.BLACK }
    for (y in 0 until matrix.height) for (x in 0 until matrix.width) if (matrix[x, y]) {
        canvas.drawRect((x * scale).toFloat(), (y * scale).toFloat(), ((x + 1) * scale).toFloat(), ((y + 1) * scale).toFloat(), paint)
    }
    val size = matrix.width - 8
    val width = (qrIconModules(if (low) size / 2 else size) * scale).toFloat(); val left = (bitmap.width - width) / 2
    paint.color = Color.WHITE; canvas.drawRect(left, left, left + width, left + width, paint)
    canvas.translate(left + width * 0.06f, left + width * 0.06f); canvas.scale(width * 0.88f / 1024, width * 0.88f / 1024)
    paint.isAntiAlias = true; paint.color = 0xFF0A0A0C.toInt(); canvas.drawRoundRect(0f, 0f, 1024f, 1024f, 205f, 205f, paint)
    paint.style = Paint.Style.STROKE; paint.strokeCap = Paint.Cap.ROUND
    paint.color = 0xFFEDEDEF.toInt(); paint.strokeWidth = 110f; canvas.drawArc(262f, 262f, 762f, 762f, 45f, 270f, false, paint)
    paint.color = 0xFFE5484D.toInt(); paint.strokeWidth = 48f; canvas.drawLine(445f, 650f, 545f, 650f, paint)
    return bitmap
}
