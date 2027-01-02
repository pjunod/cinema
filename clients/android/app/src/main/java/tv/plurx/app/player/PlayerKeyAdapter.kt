package tv.plurx.app.player

import android.view.KeyEvent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import tv.plurx.app.ui.FormFactor

/** The player's only Android-key-code boundary. */
internal object PlayerKeyAdapter {
    fun contractInput(event: KeyEvent): PlayerContractInput? = when (event.keyCode) {
        KeyEvent.KEYCODE_DPAD_LEFT -> PlayerContractInput.Left
        KeyEvent.KEYCODE_DPAD_RIGHT -> PlayerContractInput.Right
        KeyEvent.KEYCODE_DPAD_UP -> PlayerContractInput.Up
        KeyEvent.KEYCODE_DPAD_DOWN -> PlayerContractInput.Down
        KeyEvent.KEYCODE_DPAD_CENTER,
        KeyEvent.KEYCODE_ENTER,
        -> PlayerContractInput.Select
        KeyEvent.KEYCODE_BACK -> PlayerContractInput.Back
        KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE,
        KeyEvent.KEYCODE_MEDIA_PLAY,
        KeyEvent.KEYCODE_MEDIA_PAUSE,
        -> PlayerContractInput.PlayPause
        KeyEvent.KEYCODE_MEDIA_REWIND -> PlayerContractInput.SkipBack
        KeyEvent.KEYCODE_MEDIA_FAST_FORWARD -> PlayerContractInput.SkipForward
        else -> null
    }
}

/**
 * Which routing table this device follows. A television is a ten-foot surface
 * whatever is plugged into it; a phone or tablet is touch, keyboard attached
 * or not.
 */
internal fun playerInputSurfaceFor(formFactor: FormFactor): PlayerInputSurface =
    if (formFactor == FormFactor.Television) PlayerInputSurface.TenFoot else PlayerInputSurface.Touch

/** The shipped preview-phase bridge used by online and offline players. */
internal fun Modifier.playerInputAdapter(
    surface: PlayerInputSurface = PlayerInputSurface.TenFoot,
    /** The state the input is routed in; a host may answer differently for a skip key (EncorePlayerAbout.routed). */
    state: (PlayerContractInput) -> PlayerInputState,
    apply: (PlayerInputOutcome, PlayerContractInput, Int) -> Boolean,
): Modifier = composed {
    var repeatedInput by remember { mutableStateOf<PlayerContractInput?>(null) }
    var repeatCount by remember { mutableIntStateOf(0) }
    val selectPress = remember { SelectPress() }
    this.onPreviewKeyEvent { event ->
        val native = event.nativeKeyEvent
        val input = PlayerKeyAdapter.contractInput(native) ?: return@onPreviewKeyEvent false
        fun route(routed: PlayerContractInput) = PlayerInputPolicy.route(surface, state(routed), routed)
        if (input == PlayerContractInput.Select) {
            repeatedInput = null
            repeatCount = 0
            val phase = when {
                native.action == KeyEvent.ACTION_UP && native.isCanceled -> SelectPhase.Canceled
                native.action == KeyEvent.ACTION_UP -> SelectPhase.Up
                native.action != KeyEvent.ACTION_DOWN -> return@onPreviewKeyEvent false
                native.repeatCount > 0 -> SelectPhase.Repeat
                else -> SelectPhase.Down
            }
            return@onPreviewKeyEvent selectPress.handle(
                phase, native.downTime, native.eventTime,
                select = route(PlayerContractInput.Select), hold = route(PlayerContractInput.SelectHold),
            ) { apply(route(it), it, 0) }
        }
        if (native.action == KeyEvent.ACTION_UP) {
            repeatedInput = null
            repeatCount = 0
            return@onPreviewKeyEvent false
        }
        if (native.action != KeyEvent.ACTION_DOWN) return@onPreviewKeyEvent false
        if (repeatedInput != input) {
            repeatedInput = input
            repeatCount = 0
        } else {
            repeatCount = native.repeatCount
        }
        apply(route(input), input, repeatCount)
    }
}

/** A focusable popup has its own window. Leave Back to Popup's dismiss handler. */
internal fun Modifier.playerPopupEscape(dismiss: () -> Unit): Modifier = onPreviewKeyEvent { event ->
    val native = event.nativeKeyEvent
    if (native.keyCode == KeyEvent.KEYCODE_ESCAPE && native.action == KeyEvent.ACTION_UP) {
        dismiss()
        true
    } else false
}

/** Keys that keep their meaning in the dark: Back leaves at once, volume is the system's. */
internal fun dimPassesKey(keyCode: Int): Boolean = keyCode == KeyEvent.KEYCODE_BACK ||
    keyCode == KeyEvent.KEYCODE_ESCAPE ||
    keyCode == KeyEvent.KEYCODE_VOLUME_UP ||
    keyCode == KeyEvent.KEYCODE_VOLUME_DOWN ||
    keyCode == KeyEvent.KEYCODE_VOLUME_MUTE

/**
 * The dark dock's keys, outside [playerInputAdapter]: while dark, the first
 * key (and its repeats and release) only brings the controls back; a key
 * while lit restarts the wait and goes on to the contract unchanged.
 */
internal fun Modifier.dockDimKeys(dimmer: DockDimmer): Modifier = onPreviewKeyEvent { event ->
    val native = event.nativeKeyEvent
    when {
        dimPassesKey(native.keyCode) -> false
        native.keyCode == dimmer.wakingKey -> {
            if (native.action == KeyEvent.ACTION_UP) dimmer.wakingKey = null
            true
        }
        dimmer.dimmed && native.action == KeyEvent.ACTION_DOWN -> {
            dimmer.wakingKey = native.keyCode
            dimmer.wake()
            true
        }
        else -> {
            if (native.action == KeyEvent.ACTION_DOWN) dimmer.touched()
            false
        }
    }
}

/** Select on the focused touchpad plays or pauses, once per press, on release. */
internal fun Modifier.playerPadSelect(toggle: () -> Unit): Modifier = onKeyEvent { event ->
    val native = event.nativeKeyEvent
    val select = native.keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER ||
        PlayerKeyAdapter.contractInput(native) == PlayerContractInput.Select
    if (select && native.action == KeyEvent.ACTION_UP) toggle()
    select
}
