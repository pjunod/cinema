package tv.plurx.app.data

import android.media.AudioDeviceInfo
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/**
 * The server's `delivered_audio` report on the HLS session create response:
 * what it hands this client for the selected audio track (copy or encode),
 * and why. Read leniently from the raw element so a malformed or newer shape
 * never fails the create response; unknown fields are ignored.
 */
data class DeliveredAudio(
    val kind: String,
    val codec: String?,
    val channels: Int?,
    val bitrateKbps: Int?,
    val reason: String?,
) {
    /** "Copy · EAC3 · 6 ch", "Encode · AAC · 2 ch · 160 kb/s", or "None". */
    val summary: String
        get() = when (kind) {
            "copy", "encode" -> listOfNotNull(
                kind.replaceFirstChar { it.uppercase() },
                codec?.uppercase(),
                channels?.let { "$it ch" },
                bitrateKbps?.takeIf { kind == "encode" }?.let { "$it kb/s" },
            ).joinToString(" · ")
            "none" -> "None"
            else -> "Unavailable"
        }

    companion object {
        fun fromJson(value: JsonElement?): DeliveredAudio? {
            val root = (value as? JsonObject) ?: return null
            val action = (root["action"] as? JsonObject) ?: return null
            val kind = action.text("kind")?.lowercase() ?: return null
            if (kind != "copy" && kind != "encode" && kind != "none") return null
            return DeliveredAudio(
                kind = kind,
                codec = action.text("codec"),
                channels = action.int("channels")?.takeIf { it > 0 },
                bitrateKbps = action.int("bitrate_kbps")?.takeIf { it > 0 },
                reason = root.text("reason")?.trim()?.takeIf { it.isNotEmpty() },
            )
        }

        private fun JsonObject.text(key: String): String? =
            (this[key] as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull?.takeIf { it.isNotBlank() }

        private fun JsonObject.int(key: String): Int? = (this[key] as? JsonPrimitive)?.intOrNull
    }
}

/**
 * The audio output the platform reported for the snapshotted route, shown as
 * "HDMI · 8 ch" or "Speaker · 2 ch". Null when no route is known. Channel
 * count is the device's largest reported channel count and is dropped when the
 * platform reports none; it is capability, not what the player negotiated.
 */
internal fun deviceAudioSummary(route: AudioOutputRoute?): String? {
    val devices = route?.devices?.takeIf { it.isNotEmpty() } ?: return null
    val device = devices.minByOrNull { audioOutputRank(it.type) }!!
    return listOfNotNull(audioOutputLabel(device.type), device.channels.takeIf { it > 0 }?.let { "$it ch" })
        .joinToString(" · ")
}

private fun audioOutputRank(type: Int): Int = when (type) {
    AudioDeviceInfo.TYPE_HDMI, AudioDeviceInfo.TYPE_HDMI_ARC, AudioDeviceInfo.TYPE_HDMI_EARC -> 0
    else -> 1
}

private fun audioOutputLabel(type: Int): String = when (type) {
    AudioDeviceInfo.TYPE_HDMI -> "HDMI"
    AudioDeviceInfo.TYPE_HDMI_ARC -> "HDMI ARC"
    AudioDeviceInfo.TYPE_HDMI_EARC -> "HDMI eARC"
    AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER_SAFE -> "Speaker"
    AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_WIRED_HEADSET -> "Wired headphones"
    AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_USB_ACCESSORY, AudioDeviceInfo.TYPE_USB_HEADSET -> "USB"
    AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, AudioDeviceInfo.TYPE_BLUETOOTH_SCO -> "Bluetooth"
    AudioDeviceInfo.TYPE_BLE_HEADSET, AudioDeviceInfo.TYPE_BLE_SPEAKER, AudioDeviceInfo.TYPE_BLE_BROADCAST -> "Bluetooth LE"
    AudioDeviceInfo.TYPE_LINE_ANALOG, AudioDeviceInfo.TYPE_LINE_DIGITAL -> "Line out"
    AudioDeviceInfo.TYPE_AUX_LINE -> "Aux"
    AudioDeviceInfo.TYPE_HEARING_AID -> "Hearing aid"
    else -> "Other output"
}
