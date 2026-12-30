package tv.plurx.app.player

import androidx.compose.foundation.rememberScrollState

import androidx.compose.foundation.horizontalScroll

import android.content.Context
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Handler
import android.os.Looper
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.padding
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
 * foldable; Bedside on a cover-sized window, propped or not. A cover window's
 * transport is where both live: docked it never hides, so anything drawn over
 * the picture instead would never go away. A dock has no room for either:
 * there they are in the Settings panel.
 */
internal fun nightOptions(hinge: Boolean, coverWindow: Boolean, docked: Boolean): List<NightOption> = buildList {
    if (!hinge || docked) return@buildList
    add(NightOption.Listen)
    if (coverWindow) add(NightOption.Bedside)
}

/**
 * The options as transport buttons. Bedside chosen while the phone stands
 * propped like a tent is remembered, so later tents open the view by
 * themselves; chosen unpropped it touches nothing.
 */
internal fun nightPlayerOptions(
    options: List<NightOption>,
    propped: Boolean,
    onRememberBedside: (Boolean) -> Unit,
): List<PlayerOption> = options.map { option ->
    when (option) {
        NightOption.Listen -> PlayerOption(Icons.Filled.Headphones, "Listen with the picture off", "Listen") {
            PlaybackCarry.listen = ListenReason.Asked
        }
        NightOption.Bedside -> PlayerOption(Icons.Filled.Bedtime, "Bedside view", "Bedside") {
            PlaybackCarry.bedside = BedsideReason.Manual
            if (propped) onRememberBedside(true)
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
 * The listening view, the bedside view, the timer's choices and its offer of
 * more time, over the player's surface.
 */
@Composable
internal fun PlayerNightLayer(
    night: FoldNight,
    coverWindow: Boolean,
    playback: NightPlayback,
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
 * Bedside before them, Listen after, each its icon over its word like every
 * docked option ([DockOption]). The row of options beside the title has no
 * room for them at a cover screen's width. Each option takes what the row
 * leaves beside the buttons, from [NightOptionWidth] down to a 48 dp target
 * ([nightOptionSlot]), so neither is ever squeezed out on a narrow cover.
 * Where even 48 dp each would not leave room for all five buttons (a row
 * under 376 dp across, as on an upright cover), the buttons leave out their
 * ±30 s skips ([transportCompact]); without options the row does that only
 * once the five buttons alone no longer fit.
 */
@Composable
internal fun ButtonsBetween(options: List<PlayerOption>, buttons: @Composable (compact: Boolean) -> Unit) {
    val start = options.firstOrNull { it.label == "Bedside" }
    val end = options.firstOrNull { it.label == "Listen" }
    androidx.compose.foundation.layout.BoxWithConstraints(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        if (tv.plurx.app.ui.LocalEncoreTouch.current && transportCompact(maxWidth, sides = if (options.isEmpty()) 0 else 2)) {
            // Keep all four jumps in reach on a narrow cover. The two fold actions follow the transport.
            androidx.compose.foundation.layout.Row(Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
                buttons(false)
                options.forEach { DockOption(it, Modifier.width(NightOptionWidth)) }
            }
            return@BoxWithConstraints
        }
        if (options.isEmpty()) {
            buttons(transportCompact(maxWidth, sides = 0))
            return@BoxWithConstraints
        }
        val compact = transportCompact(maxWidth, sides = 2)
        val slot = nightOptionSlot(maxWidth, compact)
        androidx.compose.foundation.layout.Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            NightOptionButton(start, slot)
            androidx.compose.foundation.layout.Spacer(Modifier.weight(1f))
            buttons(compact)
            androidx.compose.foundation.layout.Spacer(Modifier.weight(1f))
            NightOptionButton(end, slot)
        }
    }
}

/** Each option's width in a buttons row [width] wide: what the buttons leave, 48 to 64 dp. */
internal fun nightOptionSlot(
    width: androidx.compose.ui.unit.Dp,
    compact: Boolean = transportCompact(width, sides = 2),
): androidx.compose.ui.unit.Dp =
    ((width - transportButtonsWidth(1f, compact)) / 2).coerceIn(DockTarget, NightOptionWidth)

/** Wide enough for "Bedside" under its icon at the label's size. */
internal val NightOptionWidth = 64.dp

@Composable
private fun NightOptionButton(option: PlayerOption?, width: androidx.compose.ui.unit.Dp) {
    if (option == null) {
        androidx.compose.foundation.layout.Spacer(Modifier.size(width, DockTarget))
        return
    }
    // The cover strip has a fixed height (CoverTransportHeight): past this
    // scale the word under the icon would be cut off, so it stops growing.
    val density = androidx.compose.ui.platform.LocalDensity.current
    androidx.compose.runtime.CompositionLocalProvider(
        androidx.compose.ui.platform.LocalDensity provides androidx.compose.ui.unit.Density(
            density.density, density.fontScale.coerceAtMost(NightLabelMaxFontScale),
        ),
    ) {
        DockOption(option, Modifier.width(width))
    }
}

/** The largest text scale at which a night option's word fits under its icon in the cover strip. */
internal const val NightLabelMaxFontScale = 1.25f
