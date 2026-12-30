package tv.plurx.app.ui

import android.app.Application
import android.graphics.Bitmap
import com.google.zxing.RGBLuminanceSource
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.diagnostics.diagnosticExportQR
import tv.plurx.app.remote.RemotePairingQr

/** Every QR code the app draws is drawn here, Cinema icon included, and read back. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class)
class BrandedQrTest {
    private fun check(text: String, bitmap: Bitmap, scale: Int = 12, low: Boolean = false) {
        val pixels = IntArray(bitmap.width * bitmap.height)
        bitmap.getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
        assertEquals(text, sharingInvitationQRText(RGBLuminanceSource(bitmap.width, bitmap.height, pixels)))
        // The mark's red dash sits a little below the center of every code.
        val size = bitmap.width / scale - 8; val icon = qrIconModules(if (low) size / 2 else size) * scale * 0.88f / 1024
        val dash = bitmap.getPixel((bitmap.width / 2 - 17 * icon).toInt(), (bitmap.height / 2 + 138 * icon).toInt())
        assertTrue(Integer.toHexString(dash), android.graphics.Color.red(dash) > 150 && android.graphics.Color.green(dash) < 120)
    }
    private val id = "6f1c2f7e-52a1-4f0e-9d55-0a1b2c3d4e5f"

    @Test fun signInAndDiagnosticCodesReadWithTheIcon() {
        val link = "http://10.42.4.14:32400/#/link-device?code=K7QM2XRD&server=$id"
        check(link, qrBitmap(link))
        val export = "http://10.42.4.20:49152/0123456789abcdef0123456789abcdef"
        check(export, diagnosticExportQR(export))
    }
    @Test fun pairingCodeReadsWithTheIcon() {
        val text = "cinema-remote://pair?server_instance_id=$id&owner_node_id=$id&session_id=$id&receiver_epoch=$id&challenge_id=$id#code=12345678"
        val matrix = qrMatrix(text); val size = matrix.width - 8
        val rows = JsonArray((0 until size).map { y -> JsonPrimitive(String(CharArray(size) { x -> if (matrix[x + 4, y + 4]) '1' else '0' })) })
        check(text, checkNotNull(RemotePairingQr.bitmap(JsonObject(mapOf("qr_modules" to rows)))))
    }
    @Test fun largerSharingCodesReadWithTheIcon() {
        for ((length, low) in listOf(800 to false, SHARING_QR_MEDIUM_BYTES to false, 2777 to true, SHARING_QR_MAX_BYTES to true)) {
            val text = "cinema-connect-v1:".let { it + "aB3_".repeat(750).take(length - it.length) }
            check(text, sharingInvitationBitmap(text), scale = 6, low = low)
        }
    }
}
