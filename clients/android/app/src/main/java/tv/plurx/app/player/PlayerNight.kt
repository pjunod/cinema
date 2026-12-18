package tv.plurx.app.player

import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Handler
import android.os.Looper
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Bedtime
import androidx.compose.material.icons.filled.Headphones
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import tv.plurx.app.data.CloseBehaviour
import kotlinx.coroutines.delay
import tv.plurx.app.ui.theme.Muted

/*
 * Where the sleep timer, the bedside view and listening meet a player screen
 * (docs/clients/ANDROID-FOLDABLES.md). Both players, the library's and the
 * downloads', draw the same layer over their one video surface.
 */

/** The extra options a foldable's transport offers. */
internal enum class NightOption { Listen, Bedside }

/**
 * Which extra options the overlay and cover transports show. Listen on any
 * foldable; the moon on a cover-sized window while the phone is not propped
 * (propped, the labelled Bedside offer stands in for it). A dock has no room
 * for either: there they are in the Settings panel.
 */
internal fun nightOptions(hinge: Boolean, coverWindow: Boolean, propped: Boolean, docked: Boolean): List<NightOption> = buildList {
    if (!hinge || docked) return@buildList
    add(NightOption.Listen)
    if (coverWindow && !propped) add(NightOption.Bedside)
}

internal fun nightPlayerOptions(options: List<NightOption>): List<PlayerOption> = options.map { option ->
    when (option) {
        NightOption.Listen -> PlayerOption(Icons.Filled.Headphones, "Listen with the picture off", "Listen") {
            PlaybackCarry.listen = ListenReason.Asked
        }
        NightOption.Bedside -> PlayerOption(Icons.Filled.Bedtime, "Bedside view", "Bedside") {
            PlaybackCarry.bedside = BedsideReason.Manual
        }
    }
}

/** Whether a night view covers the transport. */
internal fun nightCovers(coverWindow: Boolean): Boolean =
    PlaybackCarry.listen != null || PlaybackCarry.bedside != null && coverWindow

/**
 * A sleep timer chosen on a foldable's cover screen enters the bedside view
 * and remembers it for the next tent; one chosen while listening does not.
 */
internal fun bedsideAfterTimer(choice: SleepChoice, hinge: Boolean, coverWindow: Boolean, listening: Boolean): Boolean =
    hinge && coverWindow && !listening && choice != SleepChoice.Off

/** The Settings panel's rows for the timer, Listen and the close preference. */
@Composable
internal fun ColumnScope.NightSettings(
    hinge: Boolean,
    item: String,
    behaviour: CloseBehaviour,
    onBehaviour: (CloseBehaviour) -> Unit,
    onTimerChosen: (SleepChoice) -> Unit,
    onDismiss: () -> Unit,
) {
    Text("Sleep timer", color = Muted, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(top = 12.dp))
    SleepTimerRows(item, onTimerChosen)
    if (!hinge) return
    Text("Listen", color = Muted, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(top = 12.dp))
    PanelRow("Listen with the picture off", PlaybackCarry.listen != null) {
        PlaybackCarry.listen = ListenReason.Asked
        onDismiss()
    }
    Text("When you close the phone", color = Muted, style = MaterialTheme.typography.labelMedium, modifier = Modifier.padding(top = 12.dp))
    CloseBehaviour.entries.forEach { choice ->
        PanelRow(choice.label, choice == behaviour) { onBehaviour(choice) }
    }
}

/** The media route, kept current while composed. */
@Composable
internal fun rememberOutput(): OutputKind {
    val context = LocalContext.current
    var output by remember { mutableStateOf(currentOutput(context)) }
    DisposableEffect(context) {
        val audio = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        val callback = object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) { output = currentOutput(context) }
            override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) { output = currentOutput(context) }
        }
        audio?.registerAudioDeviceCallback(callback, Handler(Looper.getMainLooper()))
        onDispose { audio?.unregisterAudioDeviceCallback(callback) }
    }
    return output
}

/** What a player shows of itself to the night views. */
internal class NightPlayback(
    val title: String,
    val series: String?,
    val artwork: String?,
    /** What "End of this ..." names: "episode", "film" or "part". */
    val item: String,
    val positionMs: Long,
    val durationMs: Long,
    val isPlaying: Boolean,
    val onPlayPause: () -> Unit,
    val onSeekBy: (Long) -> Unit,
)

/**
 * The listening view, the bedside view, the propped offer, the timer's
 * choices and its offer of more time, over the player's surface.
 */
@Composable
internal fun PlayerNightLayer(
    night: FoldNight,
    coverWindow: Boolean,
    playback: NightPlayback,
    transportShown: Boolean,
    onRememberBedside: (Boolean) -> Unit,
) {
    var timerOpen by remember { mutableStateOf(false) }
    val insets = stageInsets.asPaddingValues()
    val timer = PlaybackCarry.sleep
    val shown = PlaybackCarry.listen != null || PlaybackCarry.bedside != null && coverWindow
    val bedsideUp = PlaybackCarry.listen == null && PlaybackCarry.bedside != null && coverWindow
    val now = rememberNightNow(nightTicks(shown, bedsideUp, timer))
    val pill = sleepPillLabel(timer, now, playback.positionMs, playback.durationMs, playback.item)
    when {
        PlaybackCarry.listen != null -> ListeningView(
            output = rememberOutput(),
            artwork = playback.artwork,
            title = playback.title,
            series = playback.series,
            positionMs = playback.positionMs,
            durationMs = playback.durationMs,
            isPlaying = playback.isPlaying,
            timerLabel = pill,
            sideBySide = coverWindow,
            insets = insets,
            onBack10 = { playback.onSeekBy(-10_000) },
            onPlayPause = playback.onPlayPause,
            onForward10 = { playback.onSeekBy(10_000) },
            onWatch = { PlaybackCarry.listen = null },
            onTimer = { timerOpen = true },
        )
        PlaybackCarry.bedside != null && coverWindow -> BedsideView(
            clock = rememberBedsideClock(),
            title = listOfNotNull(playback.title, playback.series).joinToString("  ·  "),
            positionMs = playback.positionMs,
            durationMs = playback.durationMs,
            isPlaying = playback.isPlaying,
            timerLabel = pill,
            remainingMs = sleepRemainingMs(timer, now, playback.positionMs, playback.durationMs),
            shiftAtMs = now,
            insets = insets,
            onPlayPause = playback.onPlayPause,
            onTimer = { timerOpen = true },
            onWatch = {
                PlaybackCarry.bedside = null
                onRememberBedside(false)
            },
        )
        night.propped && transportShown -> Box(Modifier.fillMaxSize()) {
            BedsideOffer(
                onClick = {
                    PlaybackCarry.bedside = BedsideReason.Manual
                    onRememberBedside(true)
                },
                modifier = Modifier.align(Alignment.TopEnd)
                    .windowInsetsPadding(stageInsets.only(WindowInsetsSides.Top + WindowInsetsSides.End))
                    .padding(top = 12.dp, end = 12.dp),
            )
        }
    }
    if (timerOpen) {
        SleepTimerPanel(playback.item, onDismiss = { timerOpen = false }) { choice ->
            if (bedsideAfterTimer(choice, night.hinge, coverWindow, PlaybackCarry.listen != null) && PlaybackCarry.bedside == null) {
                PlaybackCarry.bedside = BedsideReason.Manual
                onRememberBedside(true)
            }
        }
    }
    SleepTimerOffer()
}

/**
 * Whether a night view needs the clock to move: a countdown on screen, or the
 * bedside view, which shifts against burn-in all night, timer or not.
 */
internal fun nightTicks(shown: Boolean, bedsideUp: Boolean, timer: SleepTimer): Boolean =
    shown && (bedsideUp || timer.countsDown)

/** Whether the timer counts down on the clock, paused or not. */
private val SleepTimer.countsDown: Boolean
    get() = this is SleepTimer.Armed && deadlineMs != null || this is SleepTimer.Offer

/**
 * The monotonic clock for a night view. A paused item recomposes
 * nothing, so this ticks by itself, and only while [ticking]: the pill reads
 * in minutes, the bedside scrim darkens over ten and the burn-in shift is
 * slower still, so every 5 s is enough.
 */
@Composable
private fun rememberNightNow(ticking: Boolean): Long {
    var now by remember(ticking) { mutableLongStateOf(monotonicMs()) }
    LaunchedEffect(ticking) {
        while (ticking) {
            delay(5_000)
            now = monotonicMs()
        }
    }
    return now
}

/**
 * The cover transport's buttons with the foldable's options at either end:
 * the moon before them, Listen after. The row of options beside the title has
 * no room for them at a cover screen's width.
 */
@Composable
internal fun ButtonsBetween(options: List<PlayerOption>, buttons: @Composable () -> Unit) {
    if (options.isEmpty()) {
        buttons()
        return
    }
    val start = options.firstOrNull { it.label == "Bedside" }
    val end = options.firstOrNull { it.label == "Listen" }
    androidx.compose.foundation.layout.Row(
        Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        NightOptionButton(start)
        androidx.compose.foundation.layout.Spacer(Modifier.weight(1f))
        buttons()
        androidx.compose.foundation.layout.Spacer(Modifier.weight(1f))
        NightOptionButton(end)
    }
}

@Composable
private fun NightOptionButton(option: PlayerOption?) {
    if (option == null) {
        androidx.compose.foundation.layout.Spacer(Modifier.size(48.dp))
        return
    }
    tv.plurx.app.ui.components.TvIconButton(onClick = option.onClick, modifier = option.modifier.size(48.dp)) {
        androidx.compose.material3.Icon(option.icon, contentDescription = option.description, tint = tv.plurx.app.ui.theme.VideoChrome.text)
    }
}
