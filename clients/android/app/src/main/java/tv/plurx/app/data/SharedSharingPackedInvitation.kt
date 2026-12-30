package tv.plurx.app.data

import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.util.Base64

/**
 * The packed form a server sends as `invitation_qr`: base32 of the invitation's own values, laid out as in
 * `crates/plurx-core/src/sharing_invitation_pack.rs`. A scan restores the v1 text, which the server then checks.
 */
internal object SharedSharingPackedInvitation {
    const val PREFIX = "CINEMA2:"
    /** The most alphanumeric characters one QR code holds. */
    private const val MAX_LENGTH = 4296
    private const val BASE32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"
    private const val BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"

    /** The invitation text, or null for anything but one well-formed packed invitation. */
    fun unpack(payload: String): String? {
        if (!payload.startsWith(PREFIX) || payload.length > MAX_LENGTH) return null
        val symbols = payload.substring(PREFIX.length).map { BASE32.indexOf(it) }
        if (symbols.any { it < 0 }) return null
        val bytes = regroup(symbols, 5, 8, fill = false)
        if (regroup(bytes, 8, 5, fill = true) != symbols) return null
        return try { Reader(bytes).invitation() } catch (_: IllegalArgumentException) { null } catch (_: CharacterCodingException) { null }
    }

    private fun regroup(input: List<Int>, from: Int, to: Int, fill: Boolean): List<Int> {
        val out = ArrayList<Int>(input.size * from / to + 1)
        var held = 0; var bits = 0
        for (value in input) {
            held = (held shl from) or value; bits += from
            while (bits >= to) { bits -= to; out += (held shr bits) and ((1 shl to) - 1) }
            held = held and ((1 shl bits) - 1)
        }
        if (fill && bits > 0) out += (held shl (to - bits)) and ((1 shl to) - 1)
        return out
    }

    private class Reader(private val bytes: List<Int>) {
        private var at = 0
        private fun take(count: Int): List<Int> {
            require(at + count <= bytes.size)
            return bytes.subList(at, at + count).also { at += count }
        }
        private fun byte() = take(1)[0]
        private fun raw(count: Int) = take(count).let { value -> ByteArray(count) { value[it].toByte() } }
        private fun string(): String {
            // A new decoder reports malformed input instead of replacing it.
            val value = Charsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(raw(byte()))).toString()
            require(value.none { it.isISOControl() })
            return value
        }
        private fun hex(value: List<Int>) = value.joinToString("") { it.toString(16).padStart(2, '0') }
        private fun uuid() = hex(take(16)).let { "${it.substring(0, 8)}-${it.substring(8, 12)}-${it.substring(12, 16)}-${it.substring(16, 20)}-${it.substring(20)}" }
        private fun encode(value: ByteArray) = Base64.getUrlEncoder().withoutPadding().encodeToString(value)
        private fun quoted(value: String) = "\"" + value.replace("\\", "\\\\").replace("\"", "\\\"") + "\""

        fun invitation(): String {
            val server = uuid(); val epoch = uuid(); val id = uuid(); val secret = encode(raw(32))
            val expiry = take(6).fold(0L) { sum, value -> (sum shl 8) or value.toLong() }
            val name = string(); val end = string(); val count = byte()
            require(count in 1..4)
            val endpoints = mutableListOf<String>(); val network = mutableListOf<String>()
            repeat(count) {
                val flags = byte(); require(flags <= 7)
                val ipv4 = take(4).joinToString(".")
                val ipv6 = if (flags and 1 == 0) "null" else quoted((listOf(0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0) + take(10))
                    .chunked(2).joinToString(":") { (high, low) -> ((high shl 8) or low).toString(16) })
                val port = if (flags and 2 == 0) 32443 else (byte() shl 8) or byte()
                val pin = hex(take(32)); val host = quoted(string() + end)
                endpoints += """{"ipv4":"$ipv4","ipv6":$ipv6,"ts_fqdn":$host,"port":$port,"spki_sha256":"$pin"}"""
                if (flags and 4 != 0) {
                    val length = byte()
                    val code = regroup(take((length * 6 + 7) / 8), 8, 6, fill = false).take(length).joinToString("") { BASE64[it].toString() }
                    network += """{"ts_fqdn":$host,"invite_url":"https://login.tailscale.com/admin/invite/$code"}"""
                }
            }
            require(at == bytes.size)
            val inner = """{"version":1,"server_id":"$server","catalogue_epoch":"$epoch","name":${quoted(name)},"endpoints":[${endpoints.joinToString(",")}],"invitation_id":"$id","secret":"$secret","expires_at_ms":$expiry}"""
            val text = "cinema-share-v1:" + encode(inner.toByteArray())
            if (network.isEmpty()) return text
            return "cinema-connect-v1:" + encode("""{"version":1,"invitation":"$text","network":[${network.joinToString(",")}]}""".toByteArray())
        }
    }
}
