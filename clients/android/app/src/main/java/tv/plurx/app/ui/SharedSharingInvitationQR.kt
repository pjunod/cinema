package tv.plurx.app.ui

import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.EncodeHintType
import com.google.zxing.LuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.BitMatrix
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel
import tv.plurx.app.data.SharedSharingPackedInvitation
import tv.plurx.app.data.SharedSharingValidation

// Version 40, byte mode. An invitation for four serving nodes needs L correction; smaller ones keep M.
internal const val SHARING_QR_MEDIUM_BYTES = 2331
internal const val SHARING_QR_MAX_BYTES = 2953

internal fun sharingInvitationQR(text: String): BitMatrix {
    if (text.startsWith(SharedSharingPackedInvitation.PREFIX)) {
        requireNotNull(SharedSharingPackedInvitation.unpack(text)) { "Invalid Cinema sharing invitation" }
        // One pixel a module. The packed form is upper case, so ZXing uses QR's compact character mode, and medium
        // correction also covers the icon.
        return QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, 0, 0,
            mapOf(EncodeHintType.ERROR_CORRECTION to ErrorCorrectionLevel.M, EncodeHintType.MARGIN to 4))
    }
    require(SharedSharingValidation.invitation(text)) { "Invalid Cinema sharing invitation" }
    val size = text.toByteArray(Charsets.UTF_8).size
    require(size <= SHARING_QR_MAX_BYTES) { "Invitation is too large for one QR code" }
    val correction = if (size > SHARING_QR_MEDIUM_BYTES) ErrorCorrectionLevel.L else ErrorCorrectionLevel.M
    return QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, 768, 768,
        mapOf(EncodeHintType.ERROR_CORRECTION to correction, EncodeHintType.MARGIN to 4))
}

/** The width of the square the Cinema icon covers, in modules: a fifth of the code, and odd to sit on its center. */
internal fun sharingQRIconModules(size: Int): Int = size / 10 * 2 + 1

/**
 * The text of the one QR code in an uploaded image. Searching a dense code (four serving nodes, version 39) for finder
 * patterns can settle on data modules that look like one, so about one clean image in ten is refused. A saved
 * invitation is a clean, upright image and PURE_BARCODE reads it without that search; photos, screenshots with other
 * content and inverted codes fall through to the searches.
 */
internal fun sharingInvitationQRText(source: LuminanceSource): String {
    val harder = mapOf(DecodeHintType.TRY_HARDER to true)
    val attempts = listOf(source to mapOf(DecodeHintType.PURE_BARCODE to true), source to emptyMap(), source to harder)
    for ((image, hints) in attempts) {
        try { return readSharingQR(image, hints) } catch (_: ReaderException) { }
    }
    return readSharingQR(source.invert(), harder)
}

private fun readSharingQR(image: LuminanceSource, hints: Map<DecodeHintType, Any>): String =
    QRCodeReader().decode(BinaryBitmap(HybridBinarizer(image)), hints).text
