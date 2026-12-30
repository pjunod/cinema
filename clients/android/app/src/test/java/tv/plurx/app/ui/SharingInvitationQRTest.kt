package tv.plurx.app.ui

import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.EncodeHintType
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import com.google.zxing.qrcode.QRCodeWriter
import java.awt.image.BufferedImage
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import javax.imageio.ImageIO
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test
import tv.plurx.app.data.SharedSharingValidation

class SharingInvitationQRTest {
    @Test fun invitationPngRoundTripPreservesTheExactSecretAtTypicalAndMaximumSizes() {
        for (size in listOf(800, SHARING_QR_MEDIUM_BYTES, SHARING_QR_MEDIUM_BYTES + 1, SHARING_QR_MAX_BYTES)) {
            val prefix = "cinema-share-v1:"
            val invitation = prefix + "a".repeat(size - prefix.length)
            val matrix = sharingInvitationQR(invitation)
            val image = BufferedImage(matrix.width, matrix.height, BufferedImage.TYPE_INT_RGB)
            for (y in 0 until matrix.height) for (x in 0 until matrix.width) image.setRGB(x, y, if (matrix[x, y]) 0 else 0xFFFFFF)
            val png = ByteArrayOutputStream().also { assertTrue(ImageIO.write(image, "png", it)) }.toByteArray()
            val decodedImage = ImageIO.read(ByteArrayInputStream(png))
            val pixels = decodedImage.getRGB(0, 0, decodedImage.width, decodedImage.height, null, 0, decodedImage.width)
            val source = RGBLuminanceSource(decodedImage.width, decodedImage.height, pixels)
            assertEquals(invitation, sharingInvitationQRText(source))
        }
    }
    /** Each seed gives a four-node sized code that ZXing's finder search refuses with and without TRY_HARDER. */
    @Test fun savedFourNodeInvitationsDecodeWhenDataLooksLikeAFinderPattern() {
        val alphabet = ('A'..'Z') + ('a'..'z') + ('0'..'9') + '-' + '_'
        val prefix = "cinema-connect-v1:"
        for (seed in listOf(2, 25, 29, 40, 53, 69)) {
            val random = kotlin.random.Random(seed)
            val invitation = prefix + String(CharArray(2777 - prefix.length) { alphabet.random(random) })
            val matrix = sharingInvitationQR(invitation)
            val side = matrix.width * 6; val icon = qrIconModules((matrix.width - 8) / 2); val first = (matrix.width - icon) / 2
            for (cover in listOf(null, 0, 0xFFFFFF)) {
                val pixels = IntArray(side * side) {
                    val x = it % side / 6; val y = it / side / 6
                    if (cover != null && x in first until first + icon && y in first until first + icon) cover else if (matrix[x, y]) 0 else 0xFFFFFF
                }
                assertEquals("seed $seed", invitation, sharingInvitationQRText(RGBLuminanceSource(side, side, pixels)))
            }
        }
    }
    @Test fun uploadedInvertedInvitationsStillDecode() {
        val invitation = "cinema-share-v1:" + "abc123_-".repeat(40)
        val matrix = sharingInvitationQR(invitation)
        val side = matrix.width * 6
        val pixels = IntArray(side * side) { if (matrix[it % side / 6, it / side / 6]) 0xFFFFFF else 0 }
        assertEquals(invitation, sharingInvitationQRText(RGBLuminanceSource(side, side, pixels)))
    }
    /** `tests/sharing/protocol-cases.json` `invitation_qr`: the QR-only compact form restores the exact
     *  invitation text after an image round trip; a malformed or oversized one is refused. */
    @Test fun scannedCompactQrRestoresTheExactInvitationText() {
        val cases = Json.parseToJsonElement(checkNotNull(javaClass.classLoader?.getResource("protocol-cases.json")).readText())
            .jsonObject.getValue("invitation_qr").jsonObject
        fun rows(key: String) = cases.getValue(key).jsonArray.map { it.jsonObject }.also { assertTrue(it.isNotEmpty()) }
        fun JsonObject.text(key: String) = getValue(key).jsonPrimitive.content
        fun refused(id: String, qr: String) =
            assertTrue(id, runCatching { SharedSharingValidation.scannedInvitation(qr) }.exceptionOrNull() is IllegalArgumentException)
        for (row in rows("accepted")) {
            val matrix = QRCodeWriter().encode(row.text("qr"), BarcodeFormat.QR_CODE, 768, 768, mapOf(EncodeHintType.MARGIN to 4))
            val pixels = IntArray(matrix.width * matrix.height) { if (matrix[it % matrix.width, it / matrix.width]) 0 else 0xFFFFFF }
            val read = sharingInvitationQRText(RGBLuminanceSource(matrix.width, matrix.height, pixels))
            assertEquals(row.text("id"), row.text("invitation"), SharedSharingValidation.scannedInvitation(read))
            assertEquals(row.text("invitation"), SharedSharingValidation.scannedInvitation(row.text("invitation")))
            // Only a scan reads the compact form: the text path stays v1.
            assertFalse(SharedSharingValidation.invitation(row.text("qr")))
        }
        for (row in rows("refused")) refused(row.text("id"), row.text("qr"))
        val small = rows("accepted").first().text("qr"); val (head, tail) = small.split("\n")
        fun sized(length: Int) = head.dropLast(1) + " ".repeat(length - small.length) + "}\n" + tail
        assertTrue(SharedSharingValidation.scannedInvitation(sized(SHARING_QR_MAX_BYTES)).startsWith("cinema-connect-v1:"))
        refused("oversized", sized(SHARING_QR_MAX_BYTES + 1))
    }
    /** `invitation_qr.packed`: the small code a server's text draws still decodes with the Cinema icon's square
     *  covered, and a scan restores the invitation text; anything malformed is refused. */
    @Test fun packedQrDecodesUnderTheIconAndRestoresTheInvitationText() {
        val cases = Json.parseToJsonElement(checkNotNull(javaClass.classLoader?.getResource("protocol-cases.json")).readText())
            .jsonObject.getValue("invitation_qr").jsonObject.getValue("packed").jsonObject
        fun rows(key: String) = cases.getValue(key).jsonArray.map { it.jsonObject }.also { assertTrue(it.isNotEmpty()) }
        fun JsonObject.text(key: String) = getValue(key).jsonPrimitive.content
        for (row in rows("accepted")) for (cover in listOf(0, 0xFFFFFF)) {
            val matrix = sharingInvitationQR(row.text("qr"))
            if (row.text("id") == "four-nodes") assertEquals(101, matrix.width)
            val icon = qrIconModules(matrix.width - 8); val first = (matrix.width - icon) / 2; val side = matrix.width * 6
            assertEquals(1, icon % 2); assertTrue(icon <= (matrix.width - 8) / 5 + 1)
            val pixels = IntArray(side * side) {
                val x = it % side / 6; val y = it / side / 6
                if (x in first until first + icon && y in first until first + icon) cover else if (matrix[x, y]) 0 else 0xFFFFFF
            }
            val read = sharingInvitationQRText(RGBLuminanceSource(side, side, pixels))
            assertEquals(row.text("id"), row.text("scanned"), SharedSharingValidation.scannedInvitation(read))
            assertFalse(SharedSharingValidation.invitation(row.text("qr")))
        }
        for (row in rows("refused")) {
            assertTrue(row.text("id"), runCatching { SharedSharingValidation.scannedInvitation(row.text("qr")) }.exceptionOrNull() is IllegalArgumentException)
            assertNotNull(row.text("id"), runCatching { sharingInvitationQR(row.text("qr")) }.exceptionOrNull())
        }
    }
    @Test fun oversizedAndUnrelatedQrMaterialIsRefusedWithTextFallbackAvailable() {
        for (invalid in listOf("https://example.test", "cinema-share-v1:" + "a".repeat(SHARING_QR_MAX_BYTES), "cinema-share-v1:abc\n")) {
            assertNotNull(runCatching { sharingInvitationQR(invalid) }.exceptionOrNull())
        }
    }
}
