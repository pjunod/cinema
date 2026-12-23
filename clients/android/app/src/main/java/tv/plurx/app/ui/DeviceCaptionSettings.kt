package tv.plurx.app.ui

import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import tv.plurx.app.player.DeviceCaptionAudio
import tv.plurx.app.player.DeviceCaptionPressure
import tv.plurx.app.player.DeviceCaptionStats
import tv.plurx.app.player.DeviceRecognizerVerdict
import tv.plurx.app.player.DeviceSpeechEngine
import tv.plurx.app.player.DeviceSpeechInventory
import tv.plurx.app.player.DeviceSpeechSupport
import tv.plurx.app.player.devicePressure
import tv.plurx.app.ui.theme.Muted
import java.util.Locale

/**
 * Settings → Developer → On-device captions. Advisory: it says what this device
 * can do and times the recognizer on a fixed clip. Nothing here enables,
 * disables or gates captioning.
 */
@Composable
internal fun DeviceCaptionDeveloperRows() {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var inventory by remember { mutableStateOf<DeviceSpeechInventory?>(null) }
    var result by remember { mutableStateOf("") }
    var running by remember { mutableStateOf(false) }
    var refreshes by remember { mutableIntStateOf(0) }
    LaunchedEffect(refreshes) { inventory = DeviceSpeechEngine.inventory(context) }
    // The built-in clip is American English.
    val english = inventory?.let { DeviceSpeechEngine.choose(it, "en", "US") }

    fun measure() = scope.launch {
        running = true
        try {
            val tag = when (english) {
                is DeviceSpeechSupport.Installed -> english.tag
                is DeviceSpeechSupport.Downloadable -> {
                    result = "Downloading the language model"
                    DeviceSpeechEngine.install(context, english.tag) { result = "Downloading the language model ($it%)" }
                    english.tag
                }
                else -> return@launch
            }
            result = "Transcribing"
            val wav = DeviceSpeechEngine.clip(context)
            val audioMs = DeviceCaptionAudio.samples(wav).size / DeviceCaptionAudio.BYTES_PER_MS
            val began = System.nanoTime()
            // The same check captions require, so a failure here is remembered.
            val words = DeviceSpeechEngine.proof(context)
                .prove(again = true) { DeviceSpeechEngine.transcribe(context, wav, tag) }
            val elapsedMs = (System.nanoTime() - began) / 1_000_000
            DeviceCaptionStats.record(audioMs, elapsedMs)
            result = String.format(Locale.US, "%.1f s of audio in %.2f s: ", audioMs / 1000.0, elapsedMs / 1000.0) +
                words.joinToString("") { it.text }.trim()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            result = error.message ?: "The recognizer failed."
        } finally {
            running = false
            refreshes += 1
        }
    }
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) measure() else result = DeviceSpeechEngine.PERMISSION_REASON
    }

    Fact("Android API level (34 needed)", Build.VERSION.SDK_INT.toString())
    Fact("On-device recognizer", inventory?.let { if (it.recognizerPresent) "Present" else "Not present" })
    Fact("Recognizer check", when (DeviceSpeechEngine.proof(context).verdict()) {
        DeviceRecognizerVerdict.Proven -> "Transcribed the supplied clip"
        DeviceRecognizerVerdict.Refused -> "Failed; not offered on this recognizer version"
        null -> "Not run"
    })
    Fact("Microphone permission", if (DeviceSpeechEngine.permitted(context)) "Granted" else "Not granted")
    Fact("Thermal and power", when (devicePressure(context)) {
        DeviceCaptionPressure.Normal -> "Normal"
        DeviceCaptionPressure.Constrained -> "Constrained"
        DeviceCaptionPressure.Paused -> "Too hot"
    })
    Fact("Last realtime factor", DeviceCaptionStats.lastRealtimeFactor
        ?.let { String.format(Locale.US, "%.1f\u00D7", it) } ?: "Not measured")
    Fact("Installed languages", list(inventory?.installed))
    Fact("Languages to download", list(inventory?.let { it.pending + it.supported }))
    inventory?.problem?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
    Text(DeviceSpeechEngine.PERMISSION_REASON, style = MaterialTheme.typography.bodySmall, color = Muted)
    if (english is DeviceSpeechSupport.Installed || english is DeviceSpeechSupport.Downloadable) {
        PreferenceAction(
            when {
                running -> "Working"
                english is DeviceSpeechSupport.Downloadable -> "Download the English model and time it"
                else -> "Time transcription"
            },
            onClick = {
                if (running) Unit
                else if (DeviceSpeechEngine.permitted(context)) { measure(); Unit }
                else permission.launch(DeviceSpeechEngine.PERMISSION)
            },
        )
    }
    if (result.isNotEmpty()) Text(result, style = MaterialTheme.typography.bodySmall)
    Text("Transcribes an 11 second English clip shipped with the app, on this device. Nothing is sent anywhere.",
        style = MaterialTheme.typography.bodySmall, color = Muted)
}

@Composable
private fun Fact(label: String, value: String?) {
    Text(label, style = MaterialTheme.typography.bodyLarge)
    Text(value ?: "Checking", style = MaterialTheme.typography.bodySmall, color = Muted)
}

private fun list(values: List<String>?): String? =
    values?.let { if (it.isEmpty()) "None" else it.sorted().joinToString(", ") }
