@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
@file:OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)

package tv.plurx.app.player

import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.TrackGroup
import androidx.media3.exoplayer.trackselection.ExoTrackSelection
import java.io.IOException
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test
import tv.plurx.app.player.ContinuousQualityFixtures.identity

/** A low-runway switch keeps the incumbent playing while its Prepare waits
 * for the target's readiness, and splices where the incumbent's pins end. */
class ContinuousSpliceTest {
    private val low = "b".repeat(64)
    private val high = "c".repeat(64)
    private fun row(height: Int, id: String, candidate: String) = buildJsonObject {
        put("candidate_id", candidate.repeat(32)); put("rendition_id", id); put("init_id", "d".repeat(64))
        put("codec", "avc1.640032"); put("width", if (height == 720) 1280 else 1920); put("height", height)
        put("timescale", 24); put("frame_ticks", 1); put("segment_ticks", 48); put("peak_bps", 1_000_000)
        put("playlist", "video/$id/index.m3u8")
    }
    private val lowRow = row(720, low, "1")
    private val highRow = row(1080, high, "2")
    private val family = buildJsonObject {
        put("version", 1); put("mode", "controlled"); put("family_id", "a".repeat(64)); put("master", "master.m3u8")
        put("video", JsonArray(listOf(lowRow, highRow)))
    }
    private val supported = setOf(low, high)
    private fun bytes(rendition: String, from: Long) = "$rendition:$from".toByteArray()
    private fun pin(rendition: String, from: Long) = buildJsonObject {
        put("artifact_id", ContinuousQualityMedia.digest(bytes(rendition, from))); put("rendition_id", rendition)
        put("timescale", 24); put("from_tick", from); put("through_tick", from + 48); put("byte_length", bytes(rendition, from).size)
    }
    private fun video(row: JsonObject, from: Long) = ContinuousQualityMedia.Resource("video", row, false, from / 48)

    /** The server's ledger. A Prepare supersedes every earlier owner, after
     * which their scheduling is an invalid transition. Readiness exists only
     * before [produced]; [slow] answers its Prepare after 9 s. */
    private class Schedule(private val scope: TestScope, private val slow: String, private val produced: Long = Long.MAX_VALUE) {
        class Tx(val id: String, val revision: Long, val target: String) {
            var superseded = false
            var everAppended = false
            var cancelRequested = false
            var firstPresentedTick: Long? = null
            var firstPresentedAtMs: Long? = null
            var state = "ready"
            val ready = mutableListOf<JsonObject>()
            val reserved = mutableListOf<JsonObject>()
            val appended = mutableListOf<JsonObject>()
            val disposed = mutableListOf<String>()
            fun json() = buildJsonObject {
                put("transaction_id", id); put("intent_revision", revision); put("target_rendition_id", target)
                put("state", if (superseded) "superseded" else state); put("intent_superseded", superseded)
                put("cancel_requested", cancelRequested); put("ever_appended", everAppended)
                firstPresentedTick?.let { put("first_presented_tick", it) }
                firstPresentedAtMs?.let { put("first_presented_at_ms", it) }
                put("ready", JsonArray(ready)); put("reserved", JsonArray(reserved)); put("appended", JsonArray(appended))
                put("disposed", JsonArray(disposed.map(::JsonPrimitive)))
            }
        }
        data class Command(val kind: String, val transaction: String?, val frontier: Long?, val startedMs: Long, var endedMs: Long = -1)
        val txs = mutableListOf<Tx>()
        val commands = mutableListOf<Command>()
        val invalid = mutableListOf<String>()
        private var sequence = 0L
        private var revision = 0L
        private var ledgerRevision = 0L
        private var inFlight = 0
        var maxInFlight = 0

        private fun window(tx: Tx, from: Long) {
            val start = from / 48 * 48
            for (at in listOf(start, start + 48)) {
                val pin = buildJsonObject {
                    val bytes = "${tx.target}:$at".toByteArray()
                    put("artifact_id", ContinuousQualityMedia.digest(bytes)); put("rendition_id", tx.target)
                    put("timescale", 24); put("from_tick", at); put("through_tick", at + 48); put("byte_length", bytes.size)
                }
                if (at < produced && pin !in tx.ready) tx.ready += pin
            }
        }

        suspend fun exchange(request: JsonObject): JsonObject {
            val transition = request.obj("transition")
            val operation = transition?.obj("operation")
            val windowed = request.obj("window")
            val kind = operation?.text("kind") ?: if (windowed != null) "window" else "snapshot"
            val id = transition?.text("transaction_id") ?: windowed?.text("transaction_id")
            val command = Command(kind, id, (windowed?.obj("frontier") ?: request.obj("frontier"))?.number("through_tick"),
                scope.testScheduler.currentTime)
            commands += command
            maxInFlight = maxOf(maxInFlight, ++inFlight)
            try {
                val tx = txs.singleOrNull { it.id == id }
                when (kind) {
                    "prepare" -> {
                        if (operation?.text("target_rendition_id") == slow) delay(9_000)
                        revision = requireNotNull(operation?.number("intent_revision"))
                        txs.forEach { it.superseded = true }
                        txs += Tx(requireNotNull(id), revision, requireNotNull(operation?.text("target_rendition_id"))).also {
                            window(it, requireNotNull(command.frontier))
                        }
                    }
                    "window" -> if (tx != null && !tx.superseded) window(tx, requireNotNull(command.frontier))
                    "scheduled" -> {
                        if (tx == null || tx.superseded) {
                            invalid += "scheduled on a superseded owner"
                            throw ContinuousQualityHttpFailure(409)
                        }
                        tx.reserved += operation!!.getValue("intervals").jsonArray.map { it.jsonObject }.filter { it !in tx.reserved }
                        tx.state = "scheduled"
                    }
                    "appended" -> {
                        val owner = requireNotNull(tx)
                        owner.appended += operation!!.getValue("intervals").jsonArray.map { it.jsonObject }
                        owner.everAppended = true
                        owner.state = "appended"
                    }
                    "presented" -> {
                        val owner = requireNotNull(tx)
                        owner.firstPresentedTick = requireNotNull(operation?.number("film_tick"))
                        owner.firstPresentedAtMs = requireNotNull(operation.number("observed_at_ms"))
                        owner.state = "presented"
                    }
                    "cancel_unappended" -> {
                        val owner = requireNotNull(tx)
                        check(!owner.everAppended)
                        owner.cancelRequested = true
                        owner.state = "cancelling"
                    }
                }
                if (transition != null) sequence = requireNotNull(transition.number("sequence"))
                val ledger = JsonObject(identity + mapOf("accepted_sequence" to JsonPrimitive(sequence),
                    "latest_intent_revision" to JsonPrimitive(revision), "transactions" to JsonArray(txs.map { it.json() })))
                return buildJsonObject {
                    identity.forEach { (key, value) -> put(key, value) }; put("revision", ++ledgerRevision); put("ledger", ledger)
                    if (transition != null) put("receipt", JsonObject(identity + mapOf(
                        "accepted_sequence" to JsonPrimitive(sequence), "transaction" to txs.single { it.id == id }.json())))
                }
            } finally {
                inFlight--
                command.endedMs = scope.testScheduler.currentTime
            }
        }
    }

    private class Setup(val schedule: Schedule, val protocol: ContinuousQualityProtocol, val track: ContinuousRenditionSelection,
        val reservations: ContinuousReservations, val media: ContinuousQualityMedia, val rendition: () -> Int)

    private suspend fun TestScope.setup(produced: Long = Long.MAX_VALUE, incumbent: String = low, initialAutomatic: Boolean = false): Setup {
        val schedule = Schedule(this, supported.single { it != incumbent }, produced)
        val protocol = ContinuousQualityProtocol(identity, schedule::exchange)
        val selection = ContinuousVideoSelection(family, protocol)
        // The playhead at 10 s: a switch now splices at 22 s, tick 528.
        val reservations = ContinuousReservations(family, protocol, selection, incumbent,
            playhead = { ContinuousReservations.Playhead(10_000, 1.0) }, elapsedMs = { testScheduler.currentTime }) { _, _ -> true }
        // 4 s of the incumbent is buffered: its frontier is tick 96.
        reservations.initial(96, initialAutomatic)
        fun format(height: Int) = Format.Builder().setSampleMimeType(MimeTypes.VIDEO_H264).setCodecs("avc1.640032")
            .setWidth(if (height == 720) 1280 else 1920).setHeight(height).build()
        val track = requireNotNull(selection.selection(ExoTrackSelection.Definition(TrackGroup(format(720), format(1080)), 0, 1)))
        val media = ContinuousQualityMedia("http://plurx.test", "/api/v1/hls/44444444-4444-4444-8444-444444444444/quality-schedule",
            family, protocol)
        return Setup(schedule, protocol, track, reservations, media) {
            track.updateSelectedTrack(0, 0, C.TIME_UNSET, mutableListOf(), emptyArray())
            track.selectedFormat.height
        }
    }

    @Test fun theIncumbentPlaysToTheBoundaryWhileTheTargetPrepares() = runTest {
        val s = setup()
        val change = async { s.reservations.change(high, 96, false, supported, 7) }
        runCurrent()
        // The incumbent was reserved window by window through the boundary
        // before the Prepare opened there.
        val prepare = s.schedule.commands.last()
        assertEquals("prepare", prepare.kind)
        assertEquals(528L, prepare.frontier)
        assertFalse(change.isCompleted)
        val incumbent = requireNotNull(s.schedule.txs.first { it.target == low }.id)
        assertTrue((96L until 528L step 48).all { from -> s.schedule.txs.first().reserved.contains(pin(low, from)) })

        // The Prepare is outstanding: every incumbent interval before the
        // boundary is admitted and authorized without a command.
        val sent = s.schedule.commands.size
        for (from in 96L until 528L step 48) {
            s.reservations.reserve(video(lowRow, from), null)
            assertEquals(setOf(incumbent), s.media.authorize(video(lowRow, from), bytes(low, from))?.transactionIds)
        }
        assertEquals(sent, s.schedule.commands.size)
        // An append fact waits behind the Prepare in the command order.
        val appended = launch { s.protocol.transition(incumbent, buildJsonObject {
            put("kind", "appended"); put("intervals", JsonArray(listOf(pin(low, 96))))
        }) }
        // Incumbent media at the boundary belongs after the splice.
        val late = async { runCatching { s.reservations.reserve(video(lowRow, 528), null) } }
        runCurrent()
        assertEquals(sent, s.schedule.commands.size)
        assertFalse(late.isCompleted)

        advanceTimeBy(9_001)
        assertTrue(change.await())
        appended.join()
        assertTrue(prepare.endedMs >= 9_000)
        assertTrue(s.schedule.commands.drop(sent).all { it.startedMs >= prepare.endedMs })
        assertEquals("appended", s.schedule.commands[sent].kind)
        assertEquals(1, s.schedule.maxInFlight)
        assertTrue(s.schedule.invalid.isEmpty())
        // The late incumbent load asked past the splice: it swapped the
        // rendition, and the load itself is stale.
        assertTrue(late.await().exceptionOrNull() is ContinuousStaleVideoLoad)
        assertEquals(1080, s.rendition())
        s.reservations.reserve(video(highRow, 528), null)
        assertNotNull(s.media.authorize(video(highRow, 528), bytes(high, 528)))
    }

    @Test fun theRenditionSwapsOnlyOnceTheIncumbentReachesTheBoundary() = runTest {
        val s = setup()
        val change = async { s.reservations.change(high, 96, false, supported) }
        runCurrent()
        assertFalse(s.reservations.exposed(video(lowRow, 432), pin(low, 432)))
        advanceTimeBy(9_001)
        assertTrue(change.await())
        // Ready, and the target owns the boundary, but the incumbent has not
        // reached it: future loads still follow the incumbent.
        assertTrue(s.schedule.txs.last().reserved.contains(pin(high, 528)))
        s.reservations.spliceReached()
        assertEquals(720, s.rendition())
        s.reservations.reserve(video(lowRow, 480), null)
        assertTrue(s.reservations.exposed(video(lowRow, 480), pin(low, 480)))
        s.reservations.spliceReached()
        assertEquals(1080, s.rendition())
        assertTrue(runCatching { s.reservations.reserve(video(lowRow, 528), null) }.exceptionOrNull() is ContinuousStaleVideoLoad)
        s.reservations.reserve(video(highRow, 528), null)
        assertEquals(1, s.schedule.maxInFlight)
        assertTrue(s.schedule.invalid.isEmpty())
    }

    @Test fun aManualSelectionOfTheArmedAutoTargetOwnsTheSpliceAndFailure() = runTest {
        val s = setup(incumbent = high, initialAutomatic = true)
        val incumbent = s.schedule.txs.single().id
        val initialPin = pin(high, 96)
        s.protocol.transition(incumbent, buildJsonObject {
            put("kind", "appended"); put("intervals", JsonArray(listOf(initialPin)))
        })
        s.protocol.transition(incumbent, buildJsonObject {
            put("kind", "presented"); put("artifact_id", initialPin.getValue("artifact_id"))
            put("film_tick", 96); put("observed_at_ms", 1)
        })
        assertTrue(s.reservations.change(low, 96, true, supported, request = -7))
        assertEquals(1080, s.rendition())
        val sent = s.schedule.commands.size
        assertTrue(s.reservations.change(low, 96, false, supported, request = 8))
        assertEquals(sent, s.schedule.commands.size)

        s.reservations.reserve(video(highRow, 480), null)
        assertTrue(s.reservations.exposed(video(highRow, 480), pin(high, 480)))
        s.reservations.spliceReached()
        assertEquals(720, s.rendition())
        assertEquals(C.SELECTION_REASON_MANUAL, s.track.getSelectionReason())

        val firstTarget = video(lowRow, 528)
        s.reservations.reserve(firstTarget, null)
        assertTrue(runCatching { s.media.authorize(firstTarget, byteArrayOf(0)) }.exceptionOrNull() is IOException)
        val retained = s.reservations.retainUnexposed(firstTarget)
        assertEquals(ContinuousReservations.Retained(lowRow, request = 8), retained)
        assertEquals(1080, s.rendition())
        assertEquals(C.SELECTION_REASON_ADAPTIVE, s.track.getSelectionReason())
    }

    @Test fun anIncumbentThatCannotReserveTheBoundaryRetainsTheCurrentRendition() = runTest {
        // The producer has the incumbent ready only before tick 288.
        val s = setup(produced = 288)
        val sent = s.schedule.commands.size
        assertFalse(s.reservations.change(high, 96, false, supported))
        assertTrue(s.schedule.commands.drop(sent).none { it.kind == "prepare" })
        assertEquals(720, s.rendition())
        assertTrue(s.reservations.recoverFailedChange() == null)
    }

    @Test fun aSeekDuringThePrepareLoadsTheTargetAtTheNewPosition() = runTest {
        val s = setup()
        val change = async { s.reservations.change(high, 96, false, supported) }
        runCurrent()
        // The viewer seeks to 200 s: the incumbent holds nothing there, and
        // its load waits for the Prepare rather than reserve after it.
        val seek = async { runCatching { s.reservations.reserve(video(lowRow, 4800), null) } }
        runCurrent()
        val sent = s.schedule.commands.size
        assertFalse(seek.isCompleted)
        advanceTimeBy(9_001)
        assertTrue(change.await())
        assertTrue(seek.await().exceptionOrNull() is ContinuousStaleVideoLoad)
        assertEquals(1080, s.rendition())
        s.reservations.reserve(video(highRow, 4800), null)
        val target = s.schedule.txs.last()
        assertEquals(high, target.target)
        assertTrue(target.reserved.contains(pin(high, 4800)))
        assertTrue(s.schedule.commands.drop(sent).none { it.transaction != null && it.transaction != target.id })
        assertEquals(1, s.schedule.maxInFlight)
        assertTrue(s.schedule.invalid.isEmpty())
    }
}
