package tv.plurx.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import tv.plurx.app.data.DeviceSignInClaim
import tv.plurx.app.data.DeviceSignInNearby
import tv.plurx.app.data.DeviceSignInNearbyList
import tv.plurx.app.data.refusalStatusOf

/* The signed-in side of the nearby prompt (docs/features/DEVICE-SIGN-IN.md,
 * "Nearby prompt"). Phones and tablets only; a television never shows the card. */

internal const val NEARBY_MUTE_MS = 10 * 60_000L
private const val NEARBY_WRONG_MS = 6_000L
private const val NEARBY_RETRY_MS = 30_000L
private const val NEARBY_WRONG_MESSAGE =
    "That number didn't match. Scan the code on that device instead."

/** How much of a "Not me" is left. A clock set back cannot stretch it. */
internal fun nearbyMuteRemaining(untilMs: Long, nowMs: Long): Long =
    (untilMs - nowMs).takeIf { it in 1..NEARBY_MUTE_MS } ?: 0L

internal sealed interface NearbySignInState {
    data object Hidden : NearbySignInState
    data class Offer(
        val request: DeviceSignInNearby,
        val busy: Boolean = false,
        val message: String? = null,
    ) : NearbySignInState
    data object WrongNumber : NearbySignInState
    /** The right number was picked; the approval screen is open. */
    data class Approve(val claim: DeviceSignInClaim) : NearbySignInState
}

/** The one card at a time, and what must not be offered on it again. */
internal class NearbySignIn(private val signIns: AuthGeneration, private val now: () -> Long) {
    val state = MutableStateFlow<NearbySignInState>(NearbySignInState.Hidden)
    private val closed = mutableSetOf<String>()
    private var listed = emptyList<DeviceSignInNearby>()
    private var mutedUntilMs = 0L

    fun muteUntil(epochMs: Long) {
        mutedUntilMs = maxOf(mutedUntilMs, epochMs)
    }

    fun mutedForMs(): Long = nearbyMuteRemaining(mutedUntilMs, now())

    /** The latest listing. A claim or approval under way is left alone. */
    fun offer(requests: List<DeviceSignInNearby>) {
        listed = requests
        val current = state.value
        val held = current as? NearbySignInState.Offer
        if (current != NearbySignInState.Hidden && (held == null || held.busy)) return
        val next = next()
        state.value = when {
            next == null -> NearbySignInState.Hidden
            next.id == held?.request?.id -> held.copy(request = next)
            else -> NearbySignInState.Offer(next)
        }
    }

    private fun next(): DeviceSignInNearby? =
        if (mutedForMs() > 0) null
        else listed.firstOrNull { it.id !in closed && it.choices.isNotEmpty() }

    private fun showNext() {
        state.value = next()?.let { NearbySignInState.Offer(it) } ?: NearbySignInState.Hidden
    }

    /**
     * Retires the offered request and shows the next listed one. With none
     * left the card goes quiet: returns when it may be offered again, or null
     * when it did not mute.
     */
    fun notMe(): Long? {
        val offer = state.value as? NearbySignInState.Offer ?: return null
        closed += offer.request.id
        showNext()
        if (state.value != NearbySignInState.Hidden) return null
        mutedUntilMs = now() + NEARBY_MUTE_MS
        return mutedUntilMs
    }

    suspend fun pick(
        number: Int,
        claim: suspend (String, Int) -> DeviceSignInClaim,
        wait: suspend (Long) -> Unit,
    ) {
        val offer = state.value as? NearbySignInState.Offer ?: return
        if (offer.busy) return
        val id = offer.request.id
        state.value = offer.copy(busy = true, message = null)
        val claimed = try {
            // Null: signed out or switched while the claim was out.
            signIns.fence { claim(id, number) } ?: return
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            when (refusalStatusOf(error)) {
                409 -> {
                    closed += id
                    state.value = NearbySignInState.WrongNumber
                    wait(NEARBY_WRONG_MS)
                    if (state.value == NearbySignInState.WrongNumber) showNext()
                }
                404 -> {
                    closed += id
                    state.value = NearbySignInState.Hidden
                }
                else -> state.value = offer.copy(message = deviceSignInError(error))
            }
            return
        }
        closed += id
        state.value = NearbySignInState.Approve(claimed)
    }

    /** The setting was turned off; an approval already open stays. */
    fun hideOffer() {
        if (state.value !is NearbySignInState.Approve) reset()
    }

    fun reset() {
        listed = emptyList()
        state.value = NearbySignInState.Hidden
    }
}

/**
 * Lists nearby sign-ins every `poll_after` seconds until the server says to
 * stop (null), no longer accepts this sign-in (401) or has no such route (404).
 * Cancel the caller to stop. Nothing is asked while "Not me" holds.
 */
internal suspend fun pollNearbySignIns(
    list: suspend () -> DeviceSignInNearbyList,
    mutedForMs: () -> Long,
    show: (List<DeviceSignInNearby>) -> Unit,
    wait: suspend (Long) -> Unit,
) {
    while (true) {
        val muted = mutedForMs()
        if (muted > 0) {
            wait(muted)
            continue
        }
        val answer = try {
            list()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            val status = refusalStatusOf(error)
            if (status == 401 || status == 404) break
            wait(NEARBY_RETRY_MS)
            continue
        }
        val after = answer.poll_after ?: break
        show(answer.requests)
        wait(after.coerceIn(1, 300) * 1_000)
    }
    show(emptyList())
}

@Composable
internal fun NearbySignInOverlay(vm: AppViewModel, enabled: Boolean) {
    val state by vm.nearbySignIn.collectAsStateWithLifecycle()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(vm, lifecycle, enabled) {
        if (!enabled) {
            vm.hideNearbyOffer()
            return@LaunchedEffect
        }
        lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) { vm.runNearbySignIn() }
    }
    when (val current = state) {
        NearbySignInState.Hidden -> Unit
        is NearbySignInState.Approve ->
            DeviceSignInApprover(vm, onClose = vm::closeNearbySignIn, offered = current.claim)
        is NearbySignInState.Offer -> NearbyCard {
            val device = current.request.device?.trim()?.take(80)?.takeIf { it.isNotEmpty() }
                ?: "another device"
            Text("Signing in on $device?", style = MaterialTheme.typography.titleMedium)
            Text("Pick the number shown on that device.")
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                current.request.choices.take(3).forEach { number ->
                    Button(
                        onClick = { vm.pickNearbyNumber(number) },
                        enabled = !current.busy,
                        modifier = Modifier.weight(1f),
                    ) { Text(number.toString(), style = MaterialTheme.typography.titleLarge) }
                }
            }
            current.message?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            TextButton(onClick = vm::muteNearbySignIn, enabled = !current.busy) { Text("Not me") }
        }
        NearbySignInState.WrongNumber -> NearbyCard { Text(NEARBY_WRONG_MESSAGE) }
    }
}

/** The look of the paired-screen suggestion in [tv.plurx.app.remote.RemoteRootOverlay]. */
@Composable
private fun NearbyCard(content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit) {
    Box(Modifier.fillMaxSize().navigationBarsPadding(), contentAlignment = Alignment.BottomCenter) {
        Card(Modifier.widthIn(max = 600.dp).fillMaxWidth().padding(18.dp)) {
            Column(Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp), content = content)
        }
    }
}
