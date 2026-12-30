package tv.plurx.app.player

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import tv.plurx.app.data.RefusalException
import tv.plurx.app.data.StartupAllowance

/**
 * A shared initial Start's "not yet" retry class: the web's
 * (`shared-decision.js` `refusal`), narrower than Local's [CreateRetry.codes]
 * because B relays no other "not yet" code to a viewer. B answers one of
 * these only to a Start that sent the viewer's start clock, and keeps the
 * attempt for a re-post of the same `request_id` to rejoin.
 */
internal object SharedStartRetry {
    val codes: Set<String> = setOf("startup_timeout", "media_session_overloaded")

    fun isNotYet(error: Throwable): Boolean = (error as? RefusalException)?.code in codes
}

/** The ladder is spent: B kept answering "not yet" for the whole start. */
internal class SharedStartExhausted(val reason: String) :
    Exception("The sharing host took too long to prepare playback.")

/**
 * One initial Start sequence: Local's create ladder ([createRetryStep]: 1, 2,
 * 4 s inside one absolute 60 s from [now] at construction). Every attempt
 * carries the remaining clock as [StartupAllowance]. The backoff is the fixed
 * rungs, never B's `Retry-After`, so no answer can stretch or tighten the
 * sequence. Starts run through the same ladder share its one deadline, so a
 * direct play that falls back to HLS cannot double the bound.
 */
internal class SharedStartLadder(private val now: () -> Long) {
    private val began = now()

    suspend fun <T> run(attempt: suspend () -> T): T {
        var retries = 0
        while (true) {
            currentCoroutineContext().ensureActive()
            val remaining = (CreateRetry.DEADLINE_MS - (now() - began)).coerceAtLeast(0)
            // A spent clock posts nothing: B would only answer "not yet" at
            // once and hold the attempt for a rejoin that never comes.
            if (remaining == 0L) throw SharedStartExhausted("deadline")
            try {
                return withContext(StartupAllowance(remaining)) { attempt() }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Throwable) {
                when (val step = createRetryStep(retries, now() - began, SharedStartRetry.isNotYet(failure))) {
                    is CreateRetryStep.Fail -> throw failure
                    is CreateRetryStep.Exhausted -> throw SharedStartExhausted(step.reason)
                    is CreateRetryStep.Retry -> {
                        delay(step.delayMs.toLong())
                        retries += 1
                    }
                }
            }
        }
    }
}
