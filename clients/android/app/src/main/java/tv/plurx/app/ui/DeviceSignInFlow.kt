package tv.plurx.app.ui

import java.io.IOException
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import retrofit2.HttpException
import tv.plurx.app.data.DeviceSignInClaim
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
    val match: Int? = null,
)

internal sealed interface DeviceSignInState {
    /** Nothing to offer; the password form stands alone. */
    data object Hidden : DeviceSignInState
    data class Waiting(
        val code: String,
        val qr: String?,
        val scanned: Boolean,
        /** Shown for the nearby prompt on another device; null when there is none. */
        val match: Int? = null,
    ) : DeviceSignInState
    /** No code could be had just now; another attempt is coming. */
    data object Retrying : DeviceSignInState
    data object Denied : DeviceSignInState
}

private const val FIRST_RETRY_MS = 30_000L
private const val MAX_RETRY_MS = 60_000L

/**
 * Orders the things that change who is signed in: a completed sign-in or a
 * change of server makes every answer still on its way out of date.
 */
internal class AuthGeneration {
    private var current = 0L

    fun advance() {
        current++
    }

    /** Runs [request]. Null, whether it succeeded or failed, when it was
     *  overtaken while it was out. */
    suspend fun <T : Any> fence(request: suspend () -> T): T? {
        val asked = current
        return try {
            request().takeIf { asked == current }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (asked == current) throw error
            null
        }
    }
}

/**
 * A claim binds the other device to this approver, so one whose caller has
 * gone before the answer is declined rather than left waiting. [scope] outlives
 * the caller.
 */
internal suspend fun claimOrDeny(
    scope: CoroutineScope,
    claim: suspend () -> DeviceSignInClaim,
    deny: suspend (String) -> Unit,
): DeviceSignInClaim {
    val request = scope.async { claim() }
    return try {
        request.await()
    } catch (cancelled: CancellationException) {
        scope.launch { runCatching { deny(request.await().id) } }
        throw cancelled
    }
}

/**
 * The new device's side of QR sign-in: start (or [resume]) a request and poll
 * it until it is approved, declined or cannot be served. An expired request is
 * replaced without a word, as is one the server no longer knows. A start that
 * is throttled or does not get through is tried again after 30 s, then every
 * 60 s; only a server without the route (404 on start) ends the offer. Cancel
 * the caller to stop. Returns the sign-in the approval produced, or null when
 * the panel has nothing more to wait for.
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
    var backoffMs = FIRST_RETRY_MS
    while (true) {
        val pending = held ?: try {
            start().also(keep)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            keep(null)
            val status = refusalStatusOf(error)
            if (status == 429 || (status != null && status >= 500) || error is IOException) {
                show(DeviceSignInState.Retrying)
                wait(backoffMs)
                backoffMs = MAX_RETRY_MS
                continue
            }
            // An older server (404), or an answer no retry will change.
            show(DeviceSignInState.Hidden)
            return null
        }
        held = null
        backoffMs = FIRST_RETRY_MS
        var scanned = false
        show(DeviceSignInState.Waiting(pending.code, pending.qr, scanned, pending.match))
        while (true) {
            wait(pending.intervalMs)
            val answer = try {
                poll(pending)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                // 404: the request is gone, so it is replaced like an
                // expired one. Start says whether the route is there at all.
                if (refusalStatusOf(error) == 404) break
                null
            }
            when (answer?.status) {
                "pending", "scanned" -> {
                    scanned = answer.status == "scanned"
                    show(DeviceSignInState.Waiting(pending.code, pending.qr, scanned, pending.match))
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
