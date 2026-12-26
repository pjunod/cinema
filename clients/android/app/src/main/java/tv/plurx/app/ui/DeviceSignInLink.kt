package tv.plurx.app.ui

import java.net.URI
import java.net.URLDecoder
import java.net.URLEncoder
import java.util.Locale

/** The QR payload and short code of QR sign-in (docs/features/DEVICE-SIGN-IN.md §3, §4). */
internal object DeviceSignInLink {
    private const val ALPHABET = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ"
    private const val ROUTE = "/link-device?"
    private const val CODE_LENGTH = 8

    data class Parsed(val origin: String, val code: String, val server: String)

    /** The eight characters of a typed or scanned code, or null when it is not one. */
    fun normalizeCode(raw: String): String? = raw.replace("-", "").replace(" ", "")
        .uppercase(Locale.ROOT)
        .takeIf { code -> code.length == CODE_LENGTH && code.all { it in ALPHABET } }

    /** `XXXX-XXXX`; anything that is not a code is shown as it came. */
    fun displayCode(raw: String): String =
        normalizeCode(raw)?.let { it.take(4) + "-" + it.drop(4) } ?: raw

    fun payload(origin: String, code: String, instanceId: String): String =
        origin.trimEnd('/') + "/#" + ROUTE + "code=" + (normalizeCode(code) ?: code) +
            "&server=" + URLEncoder.encode(instanceId, "UTF-8")

    fun parse(payload: String): Parsed? = runCatching {
        val uri = URI(payload.trim())
        val scheme = uri.scheme?.lowercase(Locale.ROOT)
        require(scheme == "http" || scheme == "https")
        require(uri.userInfo == null && !uri.host.isNullOrBlank() && uri.rawQuery == null)
        require(uri.rawPath.isNullOrEmpty() || uri.rawPath == "/")
        val fragment = requireNotNull(uri.rawFragment)
        require(fragment.startsWith(ROUTE))
        val values = fragment.removePrefix(ROUTE).split('&').mapNotNull { part ->
            val pieces = part.split('=', limit = 2)
            if (pieces.size != 2) null else pieces[0] to URLDecoder.decode(pieces[1], "UTF-8")
        }.toMap()
        val code = requireNotNull(normalizeCode(values.getValue("code")))
        val server = values.getValue("server")
        require(server.isNotBlank())
        // A web page on plain port 80 has no port in its address, while a bare
        // server address means Cinema's 32400 here, so name the 80.
        val port = if (uri.port == -1 && scheme == "http") ":80" else ""
        Parsed("$scheme://${uri.rawAuthority}$port", code, server)
    }.getOrNull()
}

/** What the approver may do with a scanned QR code. */
internal sealed interface DeviceSignInScan {
    data class Claim(val code: String) : DeviceSignInScan
    data class Refused(val message: String) : DeviceSignInScan
}

internal fun checkDeviceSignInScan(payload: String, instanceId: String?): DeviceSignInScan {
    val link = DeviceSignInLink.parse(payload)
        ?: return DeviceSignInScan.Refused("That isn't a Cinema sign-in code.")
    if (!link.server.equals(instanceId, ignoreCase = true)) {
        return DeviceSignInScan.Refused("This code is for a different server")
    }
    return DeviceSignInScan.Claim(link.code)
}
