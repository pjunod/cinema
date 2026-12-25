package tv.plurx.app.ui

import kotlin.coroutines.cancellation.CancellationException
import retrofit2.HttpException
import tv.plurx.app.data.DeviceSignInPoll
import tv.plurx.app.data.LoginResp
import tv.plurx.app.data.refusalStatusOf

/** A request this device is waiting on. Held in memory only: [secret] redeems it. */
internal data class PendingDeviceSignIn(
    val origin: String,
    val id: String,
    val code: String,
    val secret: String,
    val expiresAtMs: Long,
    val intervalMs: Long,
    val qr: String?,
)

internal sealed interface DeviceSignInState {
    /** Nothing to offer; the password form stands alone. */
    data object Hidden : DeviceSignInState
    data class Waiting(val code: String, val qr: String?, val scanned: Boolean) : DeviceSignInState
    data object Denied : DeviceSignInState
}

/**
 * The new device's side of QR sign-in: start (or [resume]) a request and poll
 * it until it is approved, declined or cannot be served. An expired request is
 * replaced without a word. Cancel the caller to stop. Returns the sign-in the
 * approval produced, or null when the panel has nothing more to wait for.
 */
internal suspend fun awaitDeviceSignIn(
    resume: PendingDeviceSignIn?,
    start: suspend () -> PendingDeviceSignIn,
    poll: suspend (PendingDeviceSignIn) -> DeviceSignInPoll,
    keep: (PendingDeviceSignIn?) -> Unit,
    show: (DeviceSignInState) -> Unit,
    now: () -> Long,
    wait: suspend (Long) -> Unit,
): LoginResp? {
    var held = resume?.takeIf { now() < it.expiresAtMs }
    while (true) {
        val pending = held ?: try {
            start().also(keep)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: Exception) {
            // An older server (404), too many requests (429), or no network.
            keep(null)
            show(DeviceSignInState.Hidden)
            return null
        }
        held = null
        var scanned = false
        show(DeviceSignInState.Waiting(pending.code, pending.qr, scanned))
        while (true) {
            wait(pending.intervalMs)
            val answer = try {
                poll(pending)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                // 404: this request, or the whole route, is not there.
                if (refusalStatusOf(error) == 404) {
                    keep(null)
                    show(DeviceSignInState.Hidden)
                    return null
                }
                null
            }
            when (answer?.status) {
                "pending", "scanned" -> {
                    scanned = answer.status == "scanned"
                    show(DeviceSignInState.Waiting(pending.code, pending.qr, scanned))
                }
                "approved" -> {
                    keep(null)
                    val token = answer.token
                    val user = answer.user
                    if (token != null && user != null) return LoginResp(token, user)
                    show(DeviceSignInState.Hidden)
                    return null
                }
                "denied" -> {
                    keep(null)
                    show(DeviceSignInState.Denied)
                    return null
                }
                "expired" -> break
                // A poll that did not get through is tried again while the
                // request can still be alive.
                else -> if (now() >= pending.expiresAtMs) break
            }
        }
        keep(null)
    }
}

/** A plain sentence for a claim, approval or refusal that did not go through. */
internal fun deviceSignInError(error: Throwable): String = when (refusalStatusOf(error)) {
    404 -> "That code isn't waiting to sign in. Check the code on the other screen."
    429 -> "Too many wrong codes. Wait a few minutes, then try again."
    410 -> "That sign-in request has expired or was already answered."
    null -> if (error is HttpException) "Couldn't finish. Try again."
    else "Couldn't reach the server. Check the network and try again."
    else -> "The server couldn't finish this sign-in. Try again."
}
