package tv.plurx.app.ui

import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.common.BitMatrix
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel
import tv.plurx.app.data.SharedSharingValidation

// Version 40, byte mode. An invitation for four serving nodes needs L correction; smaller ones keep M.
internal const val SHARING_QR_MEDIUM_BYTES = 2331
internal const val SHARING_QR_MAX_BYTES = 2953

internal fun sharingInvitationQR(text: String): BitMatrix {
    require(SharedSharingValidation.invitation(text)) { "Invalid Cinema sharing invitation" }
    val size = text.toByteArray(Charsets.UTF_8).size
    require(size <= SHARING_QR_MAX_BYTES) { "Invitation is too large for one QR code" }
    val correction = if (size > SHARING_QR_MEDIUM_BYTES) ErrorCorrectionLevel.L else ErrorCorrectionLevel.M
    return QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, 768, 768,
        mapOf(EncodeHintType.ERROR_CORRECTION to correction, EncodeHintType.MARGIN to 4))
}
