package tv.plurx.app.player

import java.io.IOException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*

/** One serialized demand owner for video and the shared AAC projection. It
 * schedules accepted immutable intervals before publishing future selection.
 * Queue and renderer acknowledgements are deliberately supplied separately. */
internal class ContinuousReservations(
    family: JsonObject,
    private val protocol: ContinuousQualityProtocol,
    private val selection: ContinuousVideoSelection,
    initialRendition: String,
    /** The sampled playhead a switch splices ahead of; none splices at the frontier. */
    private val playhead: () -> Playhead? = { null },
    private val elapsedMs: () -> Long = { System.nanoTime() / 1_000_000 },
    private val cancelUnexposed: (String, JsonObject) -> Boolean = { _, _ -> false },
) {
    data class Playhead(val positionMs: Long, val rate: Double)
    private val family = Json.parseToJsonElement(family.toString()).jsonObject.also { require(ContinuousQualityWire.family(it)) }
    private val video = this.family.getValue("video").jsonArray.map { it.jsonObject }
    private val lock = Mutex()
    private var wanted = video.single { it.text("rendition_id") == initialRendition }
    private var transaction: String? = null
    private var automatic = false
    /** The previous choice was restored, or never left, after [failedRow] failed. [cancelProven]
     * says whether the target was also proven cancelled before any exposure;
     * either way the change that asked for it is over. */
    data class Retained(val failedRow: JsonObject, val request: Long, val cancelProven: Boolean = true)
    private data class Previous(val row: JsonObject, val automatic: Boolean, val request: Long)
    private var optionalPrevious: Previous? = null
    private data class FailedChange(val row: JsonObject, val previous: Previous, val through: Long,
        val transaction: String?, val wasPresented: Boolean)
    private var failedChange: FailedChange? = null
    /** Changes cancelled while they waited for this owner. Each changed
     * nothing, so the previous choice stands; they are written without the
     * lock because their callers never held it. A directed change (positive
     * request) and an Auto decision (negative request) can both be waiting,
     * so each kind keeps its own record. Within a kind only the newest can
     * still settle anything: a newer tap supersedes the older change, and a
     * newer Auto decision takes a new request the controller matches. */
    private val unreached = ConcurrentHashMap<Boolean, Retained>()
    /** One choice owns the splice at a time, from its first incumbent
     * reservation to its settlement. [lock] stays the reservation lane: a
     * choice holds it only to reserve one incumbent window, to open its
     * Prepare, and to settle the answer, never across the readiness wait. */
    private val choices = Mutex()
    /** From its Prepare until the swap, a switch holds every load the
     * incumbent's pins before [through] do not cover. [answered] completes
     * once the Prepare's answer is settled; [released] once the hold ends. */
    private class Hold(val incumbent: String, val through: Long) {
        val answered = CompletableDeferred<Unit>()
        val released = CompletableDeferred<Unit>()
    }
    private data class Switch(val next: JsonObject, val automatic: Boolean, val transaction: String, val previous: Previous,
        val wasPresented: Boolean, val frontier: Long, val hold: Hold)
    private sealed interface Step {
        data class Done(val applied: Boolean) : Step
        object Reserved : Step
        class Opened(val switch: Switch, val outcome: Deferred<Result<JsonObject>>) : Step
    }
    @Volatile private var held: Hold? = null
    /** An answered switch whose incumbent has not reached its boundary yet. */
    private var splice: Switch? = null
    /** Renditions left at a swap, by boundary: their loads at or past it are stale. */
    private val retired = ConcurrentHashMap<String, Long>()
    private val exposedThrough = AtomicLong(-1)

    suspend fun initial(through: Long, automatic: Boolean) = lock.withLock {
        this.automatic = automatic
        reserveWindow(through)
    }

    /** The caller must establish actual supported formats before a new target
     * is prepared. This retains the previous choice when that proof is absent.
     * [through] is the incumbent's buffered frontier. True once the target is
     * ready and its splice armed; the swap follows when the incumbent's
     * exposed media reaches the splice boundary. */
    suspend fun change(rendition: String, through: Long, automatic: Boolean, supported: Set<String>, request: Long = 0): Boolean {
        val next = video.singleOrNull { it.text("rendition_id") == rendition } ?: return false
        if (rendition !in supported) return false
        // A change that ends without an answer must still reach recovery,
        // which reports it settled. One cancelled while another choice owned
        // the splice recorded nothing, so recovery reported nothing and the
        // caller's uncertain change stayed pending, holding Auto, for the
        // rest of the title.
        try { choices.lock() } catch (cancelled: CancellationException) {
            unreachedChange(next, request)
            throw cancelled
        }
        return try { choose(next, through, automatic, request) } finally { choices.unlock() }
    }

    private fun unreachedChange(next: JsonObject, request: Long) {
        unreached.merge(request < 0, Retained(next, request)) { old, new ->
            if (Math.abs(new.request) >= Math.abs(old.request)) new else old
        }
    }

    private suspend fun choose(next: JsonObject, through: Long, automatic: Boolean, request: Long): Boolean = coroutineScope {
        val started = elapsedMs()
        var step: Step = Step.Reserved
        // Each turn of the lane reserves one incumbent window, so pinned loads
        // interleave, and the boundary follows the moving playhead.
        while (step == Step.Reserved) step = try { lock.withLock { open(next, through, automatic, request, started, this) } }
            catch (cancelled: CancellationException) {
                // Nothing was prepared: the previous choice stands.
                unreachedChange(next, request)
                throw cancelled
            }
        when (val opened = step) {
            is Step.Done -> opened.applied
            is Step.Opened -> settle(opened)
            Step.Reserved -> false
        }
    }

    /** One lane turn. Reserves the incumbent window by window from its
     * frontier to the splice boundary; with that covered, opens the Prepare at
     * the boundary in the same turn as its hold, without awaiting its answer.
     * A boundary the incumbent cannot reserve keeps the current choice. */
    private suspend fun open(next: JsonObject, through: Long, automatic: Boolean, request: Long, started: Long,
        scope: CoroutineScope): Step {
        splice?.let { ready ->
            if (ready.next == next) {
                // The existing reservation serves the new choice; keep the incumbent for rollback.
                splice = ready.copy(automatic = automatic, previous = ready.previous.copy(request = request))
                this.automatic = automatic
                return Step.Done(true)
            }
            // A newer choice abandons a ready splice that has not swapped. The
            // incumbent stays wanted; a reservation it needs re-prepares it,
            // which supersedes the abandoned target.
            splice = null
            wanted = ready.previous.row
            this.automatic = ready.previous.automatic
            transaction = null
            release(ready.hold)
        }
        val incumbent = requireNotNull(wanted.text("rendition_id"))
        val boundary = boundary(through)
        val at = unreserved(incumbent, through, boundary)
        if (at != null) {
            if (elapsedMs() - started > PREPARATION_MS) return Step.Done(false)
            try { reserveWindow(at) } catch (cancelled: CancellationException) { throw cancelled }
            catch (_: Exception) { return Step.Done(false) }
            // No ready samples there yet: the incumbent cannot carry the switch.
            return if (unreserved(incumbent, through, boundary) == at) Step.Done(false) else Step.Reserved
        }
        val previous = Previous(wanted, this.automatic, request)
        val wasPresented = protocol.ledger?.get("transactions")?.jsonArray.orEmpty().any {
            it.jsonObject.text("target_rendition_id") == incumbent && it.jsonObject.number("first_presented_tick") != null
        }
        optionalPrevious = null
        failedChange = null
        // Refresh server ordering before allocating intent after a restored or
        // uncertain request; the protocol serializes and replays pending work.
        val revision = try {
            protocol.snapshot()
            requireNotNull(protocol.ledger?.number("latest_intent_revision"))
        } catch (cancelled: CancellationException) { throw cancelled } catch (_: Exception) { return Step.Done(false) }
        if (revision == ContinuousQualityWire.MAX_SAFE_INTEGER) return Step.Done(false)
        val id = ContinuousQualityWire.newId()
        val hold = Hold(incumbent, boundary).also { held = it }
        val operation = buildJsonObject {
            put("kind", "prepare"); put("intent_revision", revision + 1); put("target_rendition_id", requireNotNull(next.text("rendition_id")))
        }
        // Started undispatched, the Prepare takes its place in the protocol's
        // command order before this turn ends; its readiness wait runs after
        // the lane is free, while pinned incumbent loads keep playing.
        val outcome = scope.async(start = CoroutineStart.UNDISPATCHED) {
            try { Result.success(protocol.transition(id, operation, frontier(next, boundary))) }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { Result.failure(error) }
        }
        return Step.Opened(Switch(next, automatic, id, previous, wasPresented, through, hold), outcome)
    }

    /** The answer, in the lane. Facts the pump recorded while the Prepare
     * owned the protocol's order were queued ahead of this turn and flush first. */
    private suspend fun settle(opened: Step.Opened): Boolean {
        val switch = opened.switch
        val answer = try { opened.outcome.await() } catch (cancelled: CancellationException) {
            withContext(NonCancellable) { lock.withLock { fail(switch) } }
            throw cancelled
        }
        try { lock.lock() } catch (cancelled: CancellationException) {
            withContext(NonCancellable) { lock.withLock { fail(switch) } }
            throw cancelled
        }
        try {
            answer.getOrThrow()
            requireLive(transaction(switch.transaction))
            wanted = switch.next
            automatic = switch.automatic
            transaction = switch.transaction
            splice = switch
            // The target owns the boundary before any load can ask for it;
            // future loads still follow the incumbent until the swap.
            reserveWindow(switch.hold.through, publish = false)
            if (maxOf(switch.frontier, exposedThrough.get()) >= switch.hold.through) commit(switch)
            return true
        } catch (error: Exception) {
            // The attachment pump owns restoration after a failed or cancelled
            // answer; it must replay the uncertain request before a higher intent.
            fail(switch)
            throw error
        } finally {
            switch.hold.answered.complete(Unit)
            lock.unlock()
        }
    }

    private fun fail(switch: Switch) {
        if (splice === switch) splice = null
        failedChange = FailedChange(switch.next, switch.previous, switch.frontier, switch.transaction, switch.wasPresented)
        wanted = switch.previous.row
        automatic = switch.previous.automatic
        transaction = null
        release(switch.hold)
    }

    /** The swap, in the lane: the incumbent covers the boundary (or a load
     * past its pins, a seek, asked for more). Future loads follow the target;
     * incumbent loads at or past the boundary are stale and fall back to it,
     * and the superseded owner's unexposed pins become disposable. */
    private fun commit(switch: Switch) {
        if (!selection.publishReserved(switch.hold.through, switch.automatic)) {
            fail(switch)
            throw IOException("Continuous target has no reserved selection")
        }
        splice = null
        val previous = requireNotNull(switch.previous.row.text("rendition_id"))
        if (switch.next != switch.previous.row) {
            retired[previous] = switch.hold.through
            if (switch.wasPresented) optionalPrevious = switch.previous
        }
        retired.remove(requireNotNull(switch.next.text("rendition_id")))
        release(switch.hold)
    }

    private fun release(hold: Hold) {
        if (held === hold) held = null
        hold.answered.complete(Unit)
        hold.released.complete(Unit)
    }

    /** A loader exposed [interval]. True when a ready splice is now due. */
    fun exposed(resource: ContinuousQualityMedia.Resource, interval: JsonObject): Boolean {
        if (resource.role != "video" || resource.initialization) return false
        val through = interval.number("through_tick") ?: return false
        exposedThrough.set(through)
        val hold = held ?: return false
        return hold.answered.isCompleted && through >= hold.through
    }

    /** Swaps a ready splice once the incumbent's exposed media reached it. */
    suspend fun spliceReached() = lock.withLock {
        val ready = splice ?: return@withLock
        if (exposedThrough.get() >= ready.hold.through) commit(ready)
    }

    /** The incumbent's pins before a held boundary carry playback until the
     * swap; their superseded owner must not dispose them as unexposed. */
    fun protects(pin: JsonObject): Boolean {
        val hold = held ?: return false
        return pin.text("rendition_id") == hold.incumbent && (pin.number("from_tick") ?: return false) < hold.through
    }

    /** The incumbent's frontier, or the segment boundary one preparation
     * answer past the playhead, whichever is later: the incumbent never runs
     * dry while the Prepare is outstanding. */
    private fun boundary(frontier: Long): Long {
        val sample = playhead() ?: return frontier
        if (sample.positionMs < 0) return frontier
        val rate = if (sample.rate.isFinite()) maxOf(1.0, sample.rate) else 1.0
        val timescale = requireNotNull(wanted.number("timescale"))
        val segment = requireNotNull(wanted.number("segment_ticks"))
        return try {
            val aheadMs = Math.addExact(sample.positionMs, Math.ceil(PREPARATION_MS * rate).toLong())
            val unit = Math.multiplyExact(1000L, segment)
            val segments = Math.addExact(Math.multiplyExact(aheadMs, timescale), unit - 1) / unit
            maxOf(frontier, minOf(Math.multiplyExact(segments, segment), ContinuousQualityWire.MAX_SAFE_INTEGER / segment * segment))
        } catch (_: ArithmeticException) { frontier }
    }

    /** The first tick in [from, through) no undisposed pin of [rendition], from any transaction, covers. */
    private fun unreserved(rendition: String, from: Long, through: Long): Long? {
        var at = from
        while (at < through) {
            val pin = videoPins(rendition).firstOrNull { contains(it, at) } ?: return at
            at = requireNotNull(pin.number("through_tick"))
        }
        return null
    }

    suspend fun recoverFailedChange(): Retained? = lock.withLock {
        // One report per call; the pump's successive passes drain the rest.
        unreached.keys.firstNotNullOfOrNull { unreached.remove(it) }?.let { return@withLock it }
        val failed = failedChange ?: return@withLock null
        protocol.settlePending()
        protocol.snapshot()
        val tx = protocol.ledger?.get("transactions")?.jsonArray.orEmpty().map { it.jsonObject }
            .singleOrNull { it.text("transaction_id") == failed.transaction }
        val proof = tx ?: buildJsonObject {
            put("target_rendition_id", failed.row.getValue("rendition_id")); put("reserved", JsonArray(emptyList()))
        }
        val unexposed = failed.wasPresented && (tx == null || tx["ever_appended"]?.wireBoolean() == false &&
            tx.getValue("appended").jsonArray.isEmpty()) && cancelUnexposed(failed.transaction.orEmpty(), proof)
        if (unexposed && tx != null && tx["cancel_requested"]?.wireBoolean() != true) protocol.transition(requireNotNull(failed.transaction),
            buildJsonObject { put("kind", "cancel_unappended"); put("completed", JsonArray(emptyList())) })
        // A restorative prepare may have been acknowledged only on replay.
        // Reuse that live owner rather than allocating another intent on each
        // retry, or when the incumbent loader already restored the same choice.
        val existing = protocol.ledger?.get("transactions")?.jsonArray.orEmpty().map { it.jsonObject }
            .singleOrNull { it.text("transaction_id") == transaction &&
                it["intent_revision"] == protocol.ledger?.get("latest_intent_revision") &&
                it["target_rendition_id"] == failed.previous.row["rendition_id"] &&
                it["intent_superseded"]?.wireBoolean() == false && it["cancel_requested"]?.wireBoolean() == false &&
                it.getValue("ready").jsonArray.isNotEmpty() }
        if (existing == null) prepare(failed.previous.row, failed.through)
        reserveWindow(failed.through)
        failedChange = null
        // The previous rendition is restored on every path that reaches here,
        // so the change is always reported settled. Returning nothing when the
        // cancel was unproven left the controller's Auto preparation or
        // directed change pending for the rest of the session.
        Retained(failed.row, failed.previous.request, cancelProven = unexposed)
    }

    /** Pinned loads need no command and pass at once, even while a Prepare
     * owns the command order. Any other load waits, off the lane, for the
     * switch holding it: an incumbent load past its pins at an answered splice
     * swaps it, and is then stale. */
    suspend fun reserve(resource: ContinuousQualityMedia.Resource, bytes: ByteArray?) {
        if (resource.initialization) return
        while (true) {
            val hold = held
            if (resource.role == "video") {
                val through = resource.videoFrontier()
                if (pinned(resource.rendition, through, hold)) return
                if (hold != null) {
                    if (!hold.answered.isCompleted) { hold.answered.await(); continue }
                    lock.withLock {
                        val ready = splice
                        if (ready != null && ready.hold === hold) commit(ready) else if (held === hold) release(hold)
                    }
                    continue
                }
                val done = lock.withLock {
                    if (held != null) return@withLock false
                    if (pinned(resource.rendition, through, null)) return@withLock true
                    if (resource.rendition != wanted.text("rendition_id")) throw ContinuousStaleVideoLoad()
                    reserveWindow(through)
                    true
                }
                if (done) return
            } else {
                val payload = bytes ?: throw IOException("Continuous audio clock bytes missing")
                val artifact = ContinuousQualityMedia.digest(payload)
                if (audioPinned(resource, artifact)) return
                if (hold != null) { hold.released.await(); continue }
                val done = lock.withLock {
                    if (held != null) return@withLock false
                    if (audioPinned(resource, artifact)) return@withLock true
                    val entry = ContinuousFragmentClock.videoEntry(ContinuousFragmentClock.firstDecodeTick(payload),
                        requireNotNull(resource.row.number("timescale")), requireNotNull(wanted.number("timescale")),
                        requireNotNull(wanted.number("segment_ticks")))
                    // Video ready may already cover this entry while its AAC pin was
                    // disposed. Renew the shared projection even in that case.
                    if (transaction == null) prepare(wanted, entry)
                    protocol.window(requireNotNull(transaction), frontier(wanted, entry))
                    reserveWindow(entry)
                    true
                }
                if (done) return
            }
        }
    }

    private fun pinned(rendition: String, through: Long, hold: Hold?): Boolean = hasVideoPin(rendition, through) &&
        retired[rendition]?.let { through >= it } != true &&
        // Incumbent media at or past a held boundary belongs after the splice.
        !(hold != null && rendition == hold.incumbent && through >= hold.through)

    private fun audioPinned(resource: ContinuousQualityMedia.Resource, artifact: String): Boolean =
        (protocol.ledger?.get("shared_audio_reserved") as? JsonArray).orEmpty().any {
            it.jsonObject.text("artifact_id") == artifact && it.jsonObject.text("rendition_id") == resource.rendition
        }

    /** Restores only a previously presented choice with zero target exposure.
     * A partial extraction or uncertain committed append cannot use this path. */
    suspend fun retainUnexposed(resource: ContinuousQualityMedia.Resource): Retained? = lock.withLock {
        val previous = optionalPrevious ?: return@withLock null
        if (resource.initialization || resource.role != "video" || resource.rendition != wanted.text("rendition_id")) return@withLock null
        protocol.settlePending()
        val tx = current()
        if (tx["ever_appended"]?.wireBoolean() != false || tx.getValue("appended").jsonArray.isNotEmpty()) return@withLock null
        val id = requireNotNull(transaction)
        if (!cancelUnexposed(id, tx)) return@withLock null
        val failedRow = wanted
        protocol.transition(id, buildJsonObject { put("kind", "cancel_unappended"); put("completed", JsonArray(emptyList())) })
        // Once cancelled, future loads must never republish that target, even
        // if the restorative control request loses its acknowledgment.
        optionalPrevious = null
        wanted = previous.row
        automatic = previous.automatic
        transaction = null
        retired.remove(requireNotNull(wanted.text("rendition_id")))
        prepare(wanted, resource.videoFrontier())
        reserveWindow(resource.videoFrontier())
        Retained(failedRow, previous.request)
    }

    private suspend fun prepare(row: JsonObject, through: Long): JsonObject {
        require(through in 0..ContinuousQualityWire.MAX_SAFE_INTEGER)
        // Refresh server ordering before allocating intent after a restored or
        // uncertain request; the protocol serializes and replays pending work.
        protocol.snapshot()
        val revision = requireNotNull(protocol.ledger?.number("latest_intent_revision"))
        if (revision == ContinuousQualityWire.MAX_SAFE_INTEGER) throw IOException("Continuous intent revision bound")
        val id = ContinuousQualityWire.newId()
        transaction = id
        protocol.transition(id, buildJsonObject {
            put("kind", "prepare"); put("intent_revision", revision + 1); put("target_rendition_id", requireNotNull(row.text("rendition_id")))
        }, frontier(row, through))
        return current().also { requireLive(it) }
    }

    private suspend fun reserveWindow(through: Long, publish: Boolean = true) {
        if (transaction == null) prepare(wanted, through)
        var ready = current().also { requireLive(it) }
        if (ready.getValue("ready").jsonArray.none { contains(it.jsonObject, through) }) {
            protocol.window(requireNotNull(transaction), frontier(wanted, through))
            ready = current().also { requireLive(it) }
        }
        if (ready.getValue("ready").jsonArray.any { it.jsonObject["artifact_id"] in ready.getValue("disposed").jsonArray }) {
            ready = prepare(wanted, through)
        }
        val reservations = ready.getValue("reserved").jsonArray
        val missing = ready.getValue("ready").jsonArray.map { it.jsonObject }.filter { pin ->
            reservations.none { sameInterval(it.jsonObject, pin) }
        }.map { pin -> JsonObject(pin.filterKeys { it in INTERVAL_FIELDS }) }
        if (missing.isNotEmpty()) protocol.transition(requireNotNull(transaction), buildJsonObject {
            put("kind", "scheduled"); put("intervals", JsonArray(missing))
        })
        if (!hasVideoPin(requireNotNull(wanted.text("rendition_id")), through) || publish && !selection.publishReserved(through, automatic)) {
            throw IOException("Continuous target has no reserved selection")
        }
    }

    private fun current(): JsonObject = transaction(transaction)
    private fun transaction(id: String?): JsonObject = (protocol.ledger?.get("transactions") as? JsonArray)?.map { it.jsonObject }
        ?.singleOrNull { it.text("transaction_id") == id } ?: throw IOException("Continuous transaction missing")
    private fun requireLive(tx: JsonObject) {
        if (tx["intent_superseded"]?.wireBoolean() != false || tx["cancel_requested"]?.wireBoolean() != false ||
            tx.getValue("ready").jsonArray.isEmpty()) throw IOException("Continuous target retained current")
    }
    private fun hasVideoPin(rendition: String, through: Long): Boolean = videoPins(rendition).any { contains(it, through) }
    private fun videoPins(rendition: String): List<JsonObject> = (protocol.ledger?.get("transactions") as? JsonArray).orEmpty().flatMap { item ->
        val tx = item.jsonObject
        tx.getValue("reserved").jsonArray.map { it.jsonObject }.filter { pin ->
            pin.text("rendition_id") == rendition && pin["artifact_id"] !in tx.getValue("disposed").jsonArray
        }
    }
    private fun contains(pin: JsonObject, tick: Long) = requireNotNull(pin.number("from_tick")) <= tick && tick < requireNotNull(pin.number("through_tick"))
    private fun frontier(row: JsonObject, through: Long) = buildJsonObject { put("timescale", requireNotNull(row.number("timescale"))); put("through_tick", through) }
    private fun sameInterval(a: JsonObject, b: JsonObject) = INTERVAL_FIELDS.all { a[it] == b[it] }
    companion object {
        private val INTERVAL_FIELDS = setOf("artifact_id", "rendition_id", "timescale", "from_tick", "through_tick", "byte_length")
        /** The longest an outstanding Prepare owns the attachment's serialized
         * command order: the server answers every quality-schedule request,
         * ready or refused, within its 12,000 ms request deadline (readiness
         * waits until 3 s before it), the optional-preparation bound of
         * CONTINUOUS-QUALITY-BUILD.md §5.4. A switch splices that far past the
         * playhead, and reserving the incumbent there has the same budget. */
        const val PREPARATION_MS = 12_000L
        /** The longest one change can take: reserving the incumbent through its
         * splice (the preparation budget, plus at most one window exchange
         * still in flight when that budget runs out), then the Prepare's own
         * exchange. Callers bound a change by this, never by one exchange. */
        const val CHANGE_BOUND_MS = PREPARATION_MS + 2 * ContinuousProfileHttp.EXCHANGE_TIMEOUT_MS
    }
}
