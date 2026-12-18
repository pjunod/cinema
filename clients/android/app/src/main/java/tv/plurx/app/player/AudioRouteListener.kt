package tv.plurx.app.player

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.media3.common.util.UnstableApi
import androidx.media3.common.util.Util
import tv.plurx.app.data.AudioOutputRoute
import tv.plurx.app.data.Caps

internal class MediaOutputObservation {
    var route: AudioOutputRoute? = null
        private set

    fun update(current: AudioOutputRoute?): Boolean {
        if (current == route) return false
        route = current
        return true
    }
}

/**
 * Notifies [onRouteChange] on the main thread when the audio route may have
 * changed: an output device was added or removed, or the HDMI sink re-sent
 * its audio capabilities (`ACTION_HDMI_AUDIO_PLUG`, the broadcast Media3's
 * `AudioCapabilities` reads the sink's encodings from). These are the facts
 * `Caps.currentAudioSinkClaims` is computed from; the notification carries
 * none of them, it only says "read the claim again". Registration delivers
 * the current state once, which is harmless: an unchanged route gives an
 * equal claim and nothing reopens.
 */
@UnstableApi
internal class AudioRouteListener(
    context: Context,
    private val onRouteChange: () -> Unit,
) {
    private val appContext = context.applicationContext
    private val handler = Handler(Looper.getMainLooper())
    private val manager = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager

    private val deviceCallback = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>) {
            if (addedDevices.any { it.isSink }) onRouteChange()
        }

        override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>) {
            if (removedDevices.any { it.isSink }) onRouteChange()
        }
    }

    private val hdmiReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            onRouteChange()
        }
    }

    private var registered = false

    // Selecting an already connected output need not change device inventory.
    // API 33 exposes the media route. Check it only while the player owns
    // this listener, including pauses when there are no position callbacks.
    private val output = MediaOutputObservation()
    private val checkOutput = object : Runnable {
        override fun run() {
            if (!registered) return
            if (output.update(Caps.audioOutputRoute(appContext))) onRouteChange()
            if (registered) handler.postDelayed(this, 2_000L)
        }
    }

    fun register() {
        if (registered) return
        registered = true
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) handler.post(checkOutput)
        try {
            manager?.registerAudioDeviceCallback(deviceCallback, handler)
        } catch (_: Exception) {
        }
        try {
            Util.registerReceiverNotExported(
                appContext,
                hdmiReceiver,
                // Delivered on the main thread, like the device callback.
                IntentFilter(AudioManager.ACTION_HDMI_AUDIO_PLUG),
            )
        } catch (_: Exception) {
        }
    }

    fun unregister() {
        if (!registered) return
        registered = false
        handler.removeCallbacks(checkOutput)
        try {
            manager?.unregisterAudioDeviceCallback(deviceCallback)
        } catch (_: Exception) {
        }
        try {
            appContext.unregisterReceiver(hdmiReceiver)
        } catch (_: Exception) {
        }
    }
}
