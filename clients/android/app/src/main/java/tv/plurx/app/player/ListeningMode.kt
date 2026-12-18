package tv.plurx.app.player

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Build
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import tv.plurx.app.data.CloseBehaviour
import tv.plurx.app.ui.ClosingWatch
import tv.plurx.app.ui.FoldSeen
import tv.plurx.app.ui.LocalWindowFold
import tv.plurx.app.ui.hasHinge
import tv.plurx.app.ui.proppedLikeTent
import tv.plurx.app.ui.ClosedAngle
import tv.plurx.app.ui.ClosingMaxAngle
import tv.plurx.app.ui.ClosingWindowMs
import tv.plurx.app.ui.rememberHingeReader

/*
 * Closing a foldable, and listening with the picture off
 * (docs/clients/ANDROID-FOLDABLES.md, "Close it and keep listening").
 *
 * Closing the phone must never surprise someone who closes it to stop, so
 * keeping the sound is the viewer's choice: "Listen" for this video, or the
 * "When you close the phone" preference, Stop by default. Home, the lock
 * button with the phone open and switching apps are not closing and behave
 * as they always did.
 */

/** Why the picture is off. */
internal enum class ListenReason {
    /** The viewer chose Listen: it lasts until Watch, whatever the hinge does. */
    Asked,

    /** The phone was shut under the close preference: opening it brings the picture back. */
    Closed,
}

/** Why the bedside view is up. */
internal enum class BedsideReason {
    /** Chosen: it lasts until Watch. */
    Manual,

    /** Opened by propping the phone: leaving the tent ends it. */
    Auto,
}

/** Whether a close keeps the sound, given where the sound is going now. */
internal fun listenOnClose(behaviour: CloseBehaviour, output: OutputKind): Boolean = when (behaviour) {
    CloseBehaviour.Stop -> false
    CloseBehaviour.Headphones -> output == OutputKind.Headphones
    CloseBehaviour.Always -> true
}

/** A close: listening that is already on stays as it is; otherwise the preference decides. */
internal fun listenAfterClose(current: ListenReason?, behaviour: CloseBehaviour, output: OutputKind): ListenReason? =
    current ?: ListenReason.Closed.takeIf { listenOnClose(behaviour, output) }

/** Opening the phone ends a listen that closing began; one the viewer asked for stays. */
internal fun listenAfterOpen(current: ListenReason?): ListenReason? = current.takeUnless { it == ListenReason.Closed }

/** Propping and unpropping: a tent opens the bedside view only when remembered, and leaving it ends what it opened. */
internal fun bedsideAfterPosture(current: BedsideReason?, propped: Boolean, remembered: Boolean): BedsideReason? = when {
    propped && current == null && remembered -> BedsideReason.Auto
    !propped && current == BedsideReason.Auto -> null
    else -> current
}

/** Where the sound goes, as far as the viewer is concerned. */
internal enum class OutputKind { Headphones, Speaker, Other }

/**
 * One output device's kind. Wired, USB and Bluetooth headsets and hearing
 * aids are headphones. A Bluetooth LE speaker is told apart by its type; a
 * classic Bluetooth (A2DP) speaker or car kit is not: A2DP is one type for
 * all of them, and reading the device's class needs a Bluetooth permission
 * the app does not hold, so A2DP counts as headphones.
 */
internal fun outputKind(type: Int): OutputKind = when (type) {
    AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_USB_HEADSET,
    AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_BLE_HEADSET,
    AudioDeviceInfo.TYPE_HEARING_AID -> OutputKind.Headphones
    AudioDeviceInfo.TYPE_BUILTIN_SPEAKER, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER_SAFE,
    AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> OutputKind.Speaker
    else -> OutputKind.Other
}

/**
 * The media route's kind from its devices. [exact] lists are the route itself
 * (API 33); otherwise they are every connected output, and media goes to
 * headphones before any other device and to another device before the speaker.
 */
internal fun mediaOutput(types: List<Int>, exact: Boolean): OutputKind {
    val kinds = types.map(::outputKind)
    if (exact) return kinds.firstOrNull() ?: OutputKind.Speaker
    return when {
        OutputKind.Headphones in kinds -> OutputKind.Headphones
        OutputKind.Other in kinds -> OutputKind.Other
        else -> OutputKind.Speaker
    }
}

internal fun outputPhrase(output: OutputKind): String = when (output) {
    OutputKind.Headphones -> "in your headphones"
    OutputKind.Speaker -> "on the phone's speaker"
    OutputKind.Other -> "on the connected speaker"
}

private val ConnectionTypes = setOf(
    AudioDeviceInfo.TYPE_TELEPHONY, AudioDeviceInfo.TYPE_REMOTE_SUBMIX,
    AudioDeviceInfo.TYPE_BUILTIN_MIC, AudioDeviceInfo.TYPE_FM_TUNER, AudioDeviceInfo.TYPE_TV_TUNER, AudioDeviceInfo.TYPE_BUS,
)

/** The media route now. */
internal fun currentOutput(context: Context): OutputKind {
    val audio = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return OutputKind.Speaker
    return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        val media = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build()
        mediaOutput(audio.getAudioDevicesForAttributes(media).map { it.type }, exact = true)
    } else {
        mediaOutput(audio.getDevices(AudioManager.GET_DEVICES_OUTPUTS).map { it.type }.filter { it !in ConnectionTypes }, exact = false)
    }
}

/** What a player gives the picture-off mode to work on. */
internal interface ListenTarget {
    /** The picture off on purpose, the sound on (the controller's "listening"). */
    fun setListening(on: Boolean)

    /** Keep the media service attached so a later close can keep the sound. */
    fun holdBackground(hold: Boolean)
}

/**
 * Whether the phone is seen open: a fold in the window and, where the hinge
 * is read, a reading above shut. A fold the window last reported may be
 * stale, so with a sensor its reading decides, and none yet means not yet.
 */
internal fun seenOpen(foldInWindow: Boolean, sensor: Boolean, angle: Float?): Boolean =
    foldInWindow && (!sensor || angle != null && angle > ClosedAngle)

/**
 * Whether leaving the app may float the video. Image subtitles are drawn
 * outside it, and listening has no picture: Home keeps the sound alone.
 */
internal fun pictureCanFloat(imageSubtitles: Boolean, listen: ListenReason?): Boolean = !imageSubtitles && listen == null

/** The posture as the player sees it, and the hooks its lifecycle and the hinge call. */
internal class FoldNight {
    var hinge by mutableStateOf(false)
        internal set
    var propped by mutableStateOf(false)
        internal set

    /** Bumped on every start: the window is looked at afresh. */
    var starts by mutableIntStateOf(0)
        private set
    internal var close: () -> Unit = {}

    /**
     * Tells the player whether to listen, straight away. A close or an open
     * seen while the composition is paused may be undone before it runs
     * again, and an effect keyed on the value would then see no change.
     */
    internal var tell: () -> Unit = {}
    internal var pictureInPicture = false
    internal var coverWindow = false
    internal var foldInWindow = false

    /** Whether the hinge sensor is read for this screen. */
    internal var sensor = false
    internal val watch = ClosingWatch()
    private var started = true
    private var stoppedAtMs: Long? = null

    /** The hinge was already on its way shut at the stop, so the stop may prove to be a close. */
    private var closingAtStop = false

    /** Called before the player reacts to starting or stopping: a stop may be a close. */
    fun beforeForeground(started: Boolean, nowMs: Long = monotonicMs()) {
        if (started == this.started) return
        this.started = started
        if (started) {
            stoppedAtMs = null
            starts += 1
            return
        }
        stoppedAtMs = nowMs
        if (hinge && !pictureInPicture && watch.shut(nowMs)) close()
        // Locked or left with the phone open, shutting it afterwards starts nothing.
        closingAtStop = watch.angle.let { it != null && it < ClosingMaxAngle }
        watch.stopped()
    }

    /** A hinge reading as it arrives, or null when the sensor stops. */
    fun reading(degrees: Float?, nowMs: Long = monotonicMs()) {
        if (degrees == null) watch.angleGone() else watch.angle(degrees, nowMs)
        updatePropped()
        // The sensor may report the hinge shutting just after the screen went off.
        val stopped = stoppedAtMs
        if (!started && closingAtStop && stopped != null && nowMs - stopped <= ClosingWindowMs && hinge && !pictureInPicture && watch.shut(nowMs)) close()
        checkOpen()
    }

    internal fun updatePropped() {
        propped = hinge && proppedLikeTent(propped, watch.angle, coverWindow, foldInWindow)
    }

    /**
     * A listen that closing began ends once the phone is seen open again,
     * whether or not the window reported the fold moving while it was off.
     */
    internal fun checkOpen() {
        if (started && PlaybackCarry.listen == ListenReason.Closed && seenOpen(foldInWindow, sensor, watch.angle)) {
            PlaybackCarry.listen = listenAfterOpen(PlaybackCarry.listen)
            tell()
        }
    }
}

/**
 * The hinge, the tent and closing, for one player screen. Reads the sensor
 * only on a device with a hinge, and only while a cover-sized window or the
 * close preference needs it.
 */
@Composable
internal fun rememberFoldNight(
    target: ListenTarget,
    eligible: Boolean,
    coverWindow: Boolean,
    pictureInPicture: Boolean,
    behaviour: CloseBehaviour,
    bedsideOnTent: Boolean,
): FoldNight {
    val context = LocalContext.current
    val fold = LocalWindowFold.current
    if (fold != null) FoldSeen.seen = true
    val night = remember { FoldNight() }
    val hinge = eligible && (remember(context) { hasHinge(context) } || fold != null)
    night.hinge = hinge
    night.pictureInPicture = pictureInPicture
    night.coverWindow = coverWindow
    night.foldInWindow = fold != null
    night.sensor = rememberHingeReader(active = hinge && (coverWindow || behaviour != CloseBehaviour.Stop)) { night.reading(it) }
    night.updatePropped()
    val currentBehaviour by rememberUpdatedState(behaviour)
    val currentTarget by rememberUpdatedState(target)
    val currentEligible by rememberUpdatedState(eligible)

    // Applied at once, not from an effect: on a stop the composition is
    // already paused, and the controller must know before its own observer runs.
    night.tell = { currentTarget.setListening(currentEligible && PlaybackCarry.listen != null) }
    night.close = {
        PlaybackCarry.listen = listenAfterClose(PlaybackCarry.listen, currentBehaviour, currentOutput(context))
        night.tell()
    }

    // The fold as it is seen, and again after every start. A fold that leaves
    // the window just after moving toward shut, with the activity still on a
    // screen, is a close too: the phone went on to its cover screen.
    LaunchedEffect(fold?.state, pictureInPicture, hinge, night.starts) {
        if (!hinge) return@LaunchedEffect
        val now = monotonicMs()
        night.watch.fold(fold?.state, pictureInPicture, now)
        if (fold != null) night.checkOpen()
        else if (!pictureInPicture && night.watch.shut(now)) night.close()
    }
    // Picture in picture is a request for the picture.
    LaunchedEffect(pictureInPicture) { if (pictureInPicture) PlaybackCarry.listen = null }
    LaunchedEffect(night.propped, bedsideOnTent) {
        PlaybackCarry.bedside = bedsideAfterPosture(PlaybackCarry.bedside, night.propped, bedsideOnTent)
    }
    // The bedside view belongs to the cover screen; opening the phone leaves it.
    LaunchedEffect(coverWindow) { if (!coverWindow) PlaybackCarry.bedside = null }
    // Keyed on the target: a replaced player is told afresh.
    LaunchedEffect(target, eligible, PlaybackCarry.listen) { target.setListening(eligible && PlaybackCarry.listen != null) }
    LaunchedEffect(target, hinge, behaviour) { target.holdBackground(hinge && behaviour != CloseBehaviour.Stop) }
    return night
}
