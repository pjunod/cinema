package tv.plurx.app.setupcheck

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.media3.ui.PlayerView
import kotlinx.coroutines.delay
import tv.plurx.app.librarychannels.PictureOfThisSize
import tv.plurx.app.player.HdrPicture
import tv.plurx.app.player.PlayerContractInput
import tv.plurx.app.player.PlayerInputOutcome
import tv.plurx.app.player.PlayerInputPolicy
import tv.plurx.app.player.PlayerInputState
import tv.plurx.app.player.PlayerInputSurface
import tv.plurx.app.player.playerInputAdapter
import tv.plurx.app.ui.EncoreButton
import tv.plurx.app.ui.ImmersiveSurface
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.theme.OverPicture

/**
 * One clip over the whole screen. Keys follow the finite player's routing
 * (docs/clients/PLAYER-INPUT-CONTRACT.md). A clip has no timeline, and only a
 * whole one can be answered, so the skip keys are taken and do nothing.
 *
 * [onEnd] is called once, when the clip has an end; [onExit] leaves before it.
 */
@Composable
internal fun SetupClipView(check: SetupCheck, run: SetupClipRun, television: Boolean, onEnd: () -> Unit, onExit: () -> Unit) {
    val surface = if (television) PlayerInputSurface.TenFoot else PlayerInputSurface.Touch
    // A test picture starts with nothing over it. Sound covers nothing, so a
    // finger gets Stop at once; a remote has Back, which stops it in one press.
    var controls by remember { mutableStateOf(check.sound && !television) }
    var pokes by remember { mutableIntStateOf(0) }
    val surfaceFocus = remember { FocusRequester() }
    val controlFocus = remember { FocusRequester() }
    val ended by rememberUpdatedState(onEnd)

    ImmersiveSurface(active = true)
    val view = LocalView.current
    DisposableEffect(view) {
        view.keepScreenOn = true
        onDispose { view.keepScreenOn = false }
    }

    LaunchedEffect(run) {
        while (run.end == null) {
            run.sample()
            delay(SAMPLE_EVERY_MS)
        }
    }
    LaunchedEffect(run.end) { if (run.end != null) ended() }

    fun state() = if (controls) PlayerInputState.Transport else PlayerInputState.Hidden
    fun reveal() { controls = true; pokes++ }
    fun apply(outcome: PlayerInputOutcome): Boolean {
        when (outcome) {
            PlayerInputOutcome.Reveal -> reveal()
            PlayerInputOutcome.TogglePlay -> { run.togglePlay(); reveal() }
            PlayerInputOutcome.ToggleChrome -> if (controls) controls = false else reveal()
            PlayerInputOutcome.Hide -> controls = false
            PlayerInputOutcome.Exit -> onExit()
            // The buttons and the focus system take these.
            PlayerInputOutcome.FocusRow, PlayerInputOutcome.Activate -> { pokes++; return false }
            else -> Unit
        }
        return true
    }

    BackHandler { apply(PlayerInputPolicy.route(surface, state(), PlayerContractInput.Back)) }
    // Only a picture has something to uncover.
    LaunchedEffect(controls, pokes, run.playing) {
        if (controls && run.playing && !check.sound) {
            delay(PlayerInputPolicy.HIDE_AFTER_MS)
            apply(PlayerInputPolicy.route(surface, state(), PlayerContractInput.Idle))
        }
    }
    RequestInitialFocus(surfaceFocus, enabled = !controls, token = controls)
    if (television) RequestInitialFocus(controlFocus, enabled = controls, token = controls)

    Box(
        Modifier.fillMaxSize().background(Color.Black)
            .focusRequester(surfaceFocus).focusable()
            .playerInputAdapter(surface, { state() }) { outcome, _, _ -> apply(outcome) },
    ) {
        run.player?.takeUnless { check.sound }?.let { player ->
            HdrPicture(player)
            PictureOfThisSize {
                AndroidView(
                    factory = { PlayerView(it).apply { useController = false; this.player = player } },
                    onRelease = { it.player = null },
                    modifier = Modifier.fillMaxSize(),
                )
            }
        }
        Box(
            Modifier.fillMaxSize().focusProperties { canFocus = false }
                .clickable(remember { MutableInteractionSource() }, indication = null) {
                    apply(PlayerInputPolicy.route(surface, state(), PlayerContractInput.TapSurface))
                },
        )
        if (check.sound) Column(
            Modifier.align(Alignment.Center).safeDrawingPadding().padding(horizontal = 32.dp).padding(bottom = 72.dp).widthIn(max = 640.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp), horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(check.label, color = Color.White, fontSize = 22.sp, lineHeight = 28.sp, fontWeight = FontWeight.Bold, textAlign = TextAlign.Center)
            Text(check.cue, color = Color.White, fontSize = 16.sp, lineHeight = 23.sp, textAlign = TextAlign.Center)
        }
        if (controls) Column(
            Modifier.align(Alignment.BottomCenter).safeDrawingPadding().padding(horizontal = 24.dp, vertical = 27.dp)
                .background(Color.Black.copy(alpha = 0.8f), RoundedCornerShape(16.dp)).padding(16.dp).widthIn(max = 640.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp), horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            if (!check.sound) Text(check.cue, color = Color.White, fontSize = 14.sp, lineHeight = 19.sp, textAlign = TextAlign.Center, modifier = Modifier.fillMaxWidth())
            OverPicture {
                CompositionLocalProvider(LocalEncoreTouch provides !television) {
                    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        EncoreButton(if (run.playing) "Pause" else "Resume", { run.togglePlay(); pokes++ }, Modifier.focusRequester(controlFocus))
                        EncoreButton("Stop", onExit)
                    }
                }
            }
        }
    }
}

private const val SAMPLE_EVERY_MS = 500L
