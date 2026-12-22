package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.theme.VideoChrome

/*
 * The sleep timer (docs/clients/ANDROID-FOLDABLES.md, "Sleep timer").
 *
 * A pure state machine on the monotonic clock: a paused film keeps counting,
 * because the viewer who fell asleep is not watching the pause either. Its
 * one owner is [PlaybackCarry], above any one player, so it outlives a
 * replan and moving to the next episode, and dies with playback.
 */

/** What the viewer can choose. [EndOfItem] counts the item's own clock instead. */
internal enum class SleepChoice(val minutes: Int?) {
    Off(null), Minutes15(15), Minutes30(30), Minutes45(45), Minutes60(60), EndOfItem(null);

    /** [item] names what ends: "episode", "film" or "part". */
    fun label(item: String): String = when (this) {
        Off -> "Off"
        EndOfItem -> "End of this $item"
        else -> "$minutes minutes"
    }
}

internal sealed interface SleepTimer {
    data object Off : SleepTimer

    /** Counting down; [deadlineMs] is null for the end of the item. */
    data class Armed(val choice: SleepChoice, val deadlineMs: Long?) : SleepTimer

    /**
     * Touched during the fade: the volume is back and more time is offered.
     * Unanswered until [untilMs], the fade starts again.
     */
    data class Offer(val choice: SleepChoice, val untilMs: Long) : SleepTimer

    /** Stopped at the end of the item; holds autoplay until the viewer plays again. */
    data object Spent : SleepTimer
}

/** The volume to play at, and whether to pause now (then restore the volume). */
internal data class SleepStep(val timer: SleepTimer, val volume: Float, val stop: Boolean)

internal const val SleepFadeMs = 10_000L
internal const val SleepOfferMs = 60_000L

internal fun sleepTimerFor(choice: SleepChoice, nowMs: Long): SleepTimer = when {
    choice == SleepChoice.Off -> SleepTimer.Off
    choice == SleepChoice.EndOfItem -> SleepTimer.Armed(choice, null)
    else -> SleepTimer.Armed(choice, nowMs + choice.minutes!! * 60_000L)
}

/** What is left, or null when it cannot be known (an item without a duration). */
internal fun sleepRemainingMs(timer: SleepTimer, nowMs: Long, positionMs: Long, durationMs: Long): Long? = when (timer) {
    is SleepTimer.Armed -> timer.deadlineMs?.let { it - nowMs }
        ?: durationMs.takeIf { it > 0 }?.let { it - positionMs }
    else -> null
}

/** One sample: the fade over the last [SleepFadeMs], the stop at zero. */
internal fun sleepStep(timer: SleepTimer, nowMs: Long, positionMs: Long, durationMs: Long, playing: Boolean): SleepStep = when (timer) {
    SleepTimer.Off -> SleepStep(timer, 1f, false)
    SleepTimer.Spent -> SleepStep(if (playing) SleepTimer.Off else timer, 1f, false)
    is SleepTimer.Offer -> if (nowMs >= timer.untilMs) {
        // The offer went unanswered: fade again from full volume, then stop.
        SleepStep(SleepTimer.Armed(timer.choice, nowMs + SleepFadeMs), 1f, false)
    } else SleepStep(timer, 1f, false)
    is SleepTimer.Armed -> {
        val remaining = sleepRemainingMs(timer, nowMs, positionMs, durationMs)
        when {
            remaining == null -> SleepStep(timer, 1f, false)
            remaining <= 0 -> SleepStep(if (timer.deadlineMs == null) SleepTimer.Spent else SleepTimer.Off, 1f, true)
            remaining < SleepFadeMs -> SleepStep(timer, remaining.toFloat() / SleepFadeMs, false)
            else -> SleepStep(timer, 1f, false)
        }
    }
}

/** A touch while the sound fades: full volume and an offer of more time. */
internal fun sleepTouched(timer: SleepTimer, nowMs: Long, positionMs: Long, durationMs: Long): SleepTimer {
    if (timer !is SleepTimer.Armed) return timer
    val remaining = sleepRemainingMs(timer, nowMs, positionMs, durationMs) ?: return timer
    return if (remaining in 1 until SleepFadeMs) SleepTimer.Offer(timer.choice, nowMs + SleepOfferMs) else timer
}

/** Whether the item ending must not move on to the next one. */
internal val SleepTimer.holdsNext: Boolean
    get() = this == SleepTimer.Spent || this is SleepTimer.Armed && choice == SleepChoice.EndOfItem ||
        this is SleepTimer.Offer && choice == SleepChoice.EndOfItem

/** The choice the panel shows as selected. */
internal val SleepTimer.choice: SleepChoice
    get() = when (this) {
        is SleepTimer.Armed -> choice
        is SleepTimer.Offer -> choice
        SleepTimer.Off, SleepTimer.Spent -> SleepChoice.Off
    }

/** "Stops in 18 min", or null when nothing is counting down. */
internal fun sleepPillLabel(timer: SleepTimer, nowMs: Long, positionMs: Long, durationMs: Long, item: String): String? {
    if (timer is SleepTimer.Armed && timer.deadlineMs == null) return "Stops after this $item"
    val remaining = sleepRemainingMs(timer, nowMs, positionMs, durationMs) ?: return null
    val minutes = ((remaining + 59_999) / 60_000).coerceAtLeast(1)
    return "Stops in $minutes min"
}

/** What "End of this ..." names. */
internal fun sleepItemNoun(episode: Boolean, audio: Boolean): String = when {
    audio -> "part"
    episode -> "episode"
    else -> "film"
}

/** What one player gives the timer to work on. */
internal interface SleepTarget {
    val positionMs: Long
    val durationMs: Long
    val playing: Boolean
    var volume: Float

    /** A viewer's pause: progress is saved and the screen may sleep, as for any pause. */
    fun pause()
}

/** A player's length when it is the item's: on the film's own clock, final, and known. */
internal fun filmDurationMs(playerDurationMs: Long, filmClock: Boolean, dynamic: Boolean): Long? =
    playerDurationMs.takeIf { filmClock && !dynamic && it != androidx.media3.common.C.TIME_UNSET && it > 0 }

internal fun monotonicMs(): Long = android.os.SystemClock.elapsedRealtime()

/** Applies one step to the player: its volume, or the viewer's pause at full volume. */
internal fun SleepTarget.take(step: SleepStep) {
    PlaybackCarry.sleep = step.timer
    if (step.stop) {
        pause()
        volume = 1f
    } else if (volume != step.volume) {
        volume = step.volume
    }
}

/**
 * The item ended. A timer for the end of this item is spent here even when
 * the item's clock never reached the length it was given, so the volume
 * comes back and the next item waits for the viewer.
 */
internal fun sleepItemEnded(timer: SleepTimer): SleepStep =
    if (timer.choice == SleepChoice.EndOfItem) SleepStep(SleepTimer.Spent, 1f, true) else SleepStep(timer, 1f, false)

/**
 * Runs the timer for the player on screen. [PlaybackCarry] is held by the
 * screen around it ([HoldPlaybackCarry]). The sampler keeps running while the
 * activity is stopped: Compose pauses frames, not coroutines.
 */
@Composable
internal fun SleepTimerDriver(target: SleepTarget) {
    val current = rememberUpdatedState(target)
    DisposableEffect(Unit) {
        onDispose { if (PlaybackCarry.sleep != SleepTimer.Off) current.value.volume = 1f }
    }
    LaunchedEffect(Unit) {
        while (true) {
            val player = current.value
            val step = sleepStep(PlaybackCarry.sleep, monotonicMs(), player.positionMs, player.durationMs, player.playing)
            player.take(step)
            delay(if (step.volume < 1f) 100 else 500)
        }
    }
}

/** Observes every touch on the player without taking it. */
internal fun Modifier.sleepTimerTouches(target: () -> SleepTarget): Modifier = pointerInput(Unit) {
    awaitPointerEventScope {
        while (true) {
            awaitPointerEvent(PointerEventPass.Initial)
            val player = target()
            val next = sleepTouched(PlaybackCarry.sleep, monotonicMs(), player.positionMs, player.durationMs)
            if (next != PlaybackCarry.sleep) {
                PlaybackCarry.sleep = next
                player.volume = 1f
            }
        }
    }
}

/** The choices, as rows of the panel they sit in. */
@Composable
internal fun ColumnScope.SleepTimerRows(item: String, onChosen: (SleepChoice) -> Unit = {}) {
    val selected = PlaybackCarry.sleep.choice
    SleepChoice.entries.forEach { choice ->
        PanelRow(choice.label(item), selected = choice == selected) {
            PlaybackCarry.sleep = sleepTimerFor(choice, monotonicMs())
            onChosen(choice)
        }
    }
}

/** The timer's choices on their own, from a pill or a button. */
@Composable
internal fun SleepTimerPanel(item: String, onDismiss: () -> Unit, onChosen: (SleepChoice) -> Unit = {}) {
    PlayerPanelSurface("Sleep timer", onDismiss) {
        SleepTimerRows(item) { onChosen(it); onDismiss() }
    }
}

/** Shown while the timer offers more time after a touch in its fade. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SleepTimerOffer(modifier: Modifier = Modifier) {
    if (PlaybackCarry.sleep !is SleepTimer.Offer) return
    val chrome = VideoChrome
    Box(modifier.fillMaxWidth().windowInsetsPadding(stageInsets.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal)).padding(16.dp), contentAlignment = Alignment.TopCenter) {
        Column(
            Modifier.widthIn(max = 480.dp).background(chrome.background, MaterialTheme.shapes.medium).padding(16.dp)
                .semantics { liveRegion = LiveRegionMode.Polite },
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text("Sleep timer paused. Still watching?", color = chrome.text, style = MaterialTheme.typography.bodyMedium)
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                TvButton(onClick = { PlaybackCarry.sleep = sleepTimerFor(SleepChoice.Minutes15, monotonicMs()) }, modifier = Modifier.heightIn(min = 48.dp)) {
                    Text("15 more minutes")
                }
                TvButton(onClick = { PlaybackCarry.sleep = SleepTimer.Off }, modifier = Modifier.heightIn(min = 48.dp)) {
                    Text("Turn off timer")
                }
            }
        }
    }
}
